use anyhow::{ensure, Context, Result};
use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
use cap_std::fs::{Dir, OpenOptions};
use std::{
    io,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt},
    net::{TcpStream, UdpSocket},
};

#[derive(Clone)]
pub(super) struct Share(Arc<Dir>);
impl Share {
    pub fn new(path: &Path) -> Result<Self> {
        Ok(Self(Arc::new(Dir::open_ambient_dir(
            path,
            cap_std::ambient_authority(),
        )?)))
    }
    pub fn path(raw: &str) -> io::Result<PathBuf> {
        let mut path = PathBuf::new();
        for part in raw.split('/').filter(|p| !p.is_empty() && *p != ".") {
            if !crate::files::valid_local_name(part) || part.chars().any(char::is_control) {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            path.push(part);
        }
        Ok(if path.as_os_str().is_empty() {
            PathBuf::from(".")
        } else {
            path
        })
    }
    pub fn meta(&self, path: &Path) -> io::Result<cap_std::fs::Metadata> {
        let meta = self.0.symlink_metadata(path)?;
        if !meta.is_file() && !meta.is_dir() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(meta)
    }
    pub fn list(&self, path: &Path) -> io::Result<Vec<String>> {
        Ok(self
            .entries(path)?
            .into_iter()
            .map(|(name, _)| name)
            .collect())
    }

    pub(super) fn entries(&self, path: &Path) -> io::Result<Vec<(String, bool)>> {
        let mut names = Vec::new();
        for entry in self.0.read_dir(path)? {
            let entry = entry?;
            let ty = entry.file_type()?;
            if !ty.is_dir() && !ty.is_file() {
                continue;
            }
            if let Ok(name) = entry.file_name().into_string() {
                if crate::files::valid_local_name(&name) {
                    names.push((name, ty.is_dir()));
                }
            }
            if names.len() > 32768 {
                return Err(io::Error::other("Directory exceeds 32768 entries."));
            }
        }
        names.sort();
        Ok(names)
    }
    pub fn create_directory(&self, path: &Path) -> io::Result<()> {
        #[cfg(unix)]
        {
            use cap_std::fs::{DirBuilder, DirBuilderExt};
            self.0.create_dir_with(path, DirBuilder::new().mode(0o700))
        }
        #[cfg(not(unix))]
        self.0.create_dir(path)
    }

    pub fn open(&self, path: &Path, create: bool) -> io::Result<std::fs::File> {
        let mut opt = OpenOptions::new();
        opt.follow(FollowSymlinks::No);
        if create {
            opt.write(true).create_new(true);
        } else {
            opt.read(true);
        }
        #[cfg(unix)]
        {
            use cap_std::fs::OpenOptionsExt;
            opt.mode(0o600).custom_flags(libc::O_NONBLOCK);
        }
        let file = self.0.open_with(path, &opt)?.into_std();
        if !file.metadata()?.is_file() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(file)
    }
}
enum ByteRange {
    Full,
    Partial { first: u64, last: u64 },
    Unsatisfiable,
}

fn byte_range(header: &str, len: u64) -> ByteRange {
    fn number(text: &str) -> Option<u64> {
        if text.is_empty() || !text.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        Some(text.parse().unwrap_or(u64::MAX))
    }
    let Some((unit, range)) = header.split_once('=') else {
        return ByteRange::Full;
    };
    if !unit.eq_ignore_ascii_case("bytes") {
        return ByteRange::Full;
    }
    let Some((start, end)) = range.split_once('-') else {
        return ByteRange::Full;
    };
    if start.is_empty() {
        return match number(end) {
            None => ByteRange::Full,
            Some(0) => ByteRange::Unsatisfiable,
            Some(_) if len == 0 => ByteRange::Unsatisfiable,
            Some(count) => ByteRange::Partial {
                first: len.saturating_sub(count),
                last: len - 1,
            },
        };
    }
    let Some(first) = number(start) else {
        return ByteRange::Full;
    };
    let last = if end.is_empty() {
        u64::MAX
    } else {
        let Some(last) = number(end) else {
            return ByteRange::Full;
        };
        if last < first {
            return ByteRange::Full;
        }
        last
    };
    if first >= len {
        ByteRange::Unsatisfiable
    } else {
        ByteRange::Partial {
            first,
            last: last.min(len - 1),
        }
    }
}

fn directory_page(share: &Share, path: &Path) -> io::Result<String> {
    use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
    use std::fmt::Write;
    let title = crate::language::text("Shared folder");
    let mut html = format!(
        "<!doctype html><meta charset=\"utf-8\"><title>{title}</title><h1>{title}</h1><ul>"
    );
    if path != Path::new(".") {
        html.push_str("<li><a href=\"../\">../</a></li>");
    }
    for (name, dir) in share.entries(path)? {
        if name.chars().any(char::is_control) {
            continue;
        }
        let label = name
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        let suffix = if dir { "/" } else { "" };
        write!(
            html,
            "<li><a href=\"./{}{suffix}\">{label}{suffix}</a></li>",
            utf8_percent_encode(&name, NON_ALPHANUMERIC)
        )
        .unwrap();
        if html.len() > 4 * 1024 * 1024 {
            return Err(io::Error::other("Directory listing too large."));
        }
    }
    html.push_str("</ul>");
    Ok(html)
}

pub async fn http(mut stream: TcpStream, share: &Share, port: u16, browse: bool) -> Result<()> {
    const TIMEOUT: Duration = Duration::from_secs(60);
    let mut request = Vec::new();
    tokio::time::timeout(TIMEOUT, async {
        let mut buf = [0; 1024];
        while !request.windows(4).any(|s| s == b"\r\n\r\n") {
            let n = stream.read(&mut buf).await?;
            ensure!(n != 0 && request.len() + n <= 8192, "Invalid HTTP headers.");
            request.extend_from_slice(&buf[..n]);
        }
        Ok::<(), anyhow::Error>(())
    })
    .await??;
    let mut lines = std::str::from_utf8(&request)?.split("\r\n");
    let mut first = lines.next().unwrap_or("").split_ascii_whitespace();
    let method = first.next().unwrap_or("");
    let uri = first.next().unwrap_or("");
    let expected = format!("127.0.0.1:{port}");
    let mut host = false;
    let mut denied = false;
    let mut range = None;
    let mut ignore_range = method != "GET";
    for line in lines.take_while(|s| !s.is_empty()) {
        let (key, value) = line.split_once(':').context("Invalid header.")?;
        if key.eq_ignore_ascii_case("host") {
            denied |=
                host || !(value.trim() == expected || port == 80 && value.trim() == "127.0.0.1");
            host = true;
        }
        if key.eq_ignore_ascii_case("range") {
            ignore_range |= range.replace(value.trim()).is_some();
        }
        if key.eq_ignore_ascii_case("if-range") {
            ignore_range = true;
        }
        if key.eq_ignore_ascii_case("origin")
            && value.trim() != format!("http://{expected}")
            && !(port == 80 && value.trim() == "http://127.0.0.1")
        {
            denied = true;
        }
    }
    let path = if host && !denied && matches!(method, "HEAD" | "GET") && uri.starts_with('/') {
        let uri = uri.split('?').next().unwrap_or("");
        percent_encoding::percent_decode_str(uri)
            .decode_utf8()
            .ok()
            .and_then(|s| Share::path(&s).ok())
    } else {
        None
    };
    if let Some(dir) = path
        .as_deref()
        .filter(|p| browse && share.meta(p).is_ok_and(|m| m.is_dir()))
    {
        if !uri.split('?').next().unwrap_or("").ends_with('/') {
            let encoded: Vec<_> = dir
                .components()
                .filter_map(|part| match part {
                    std::path::Component::Normal(name) => Some(
                        percent_encoding::utf8_percent_encode(
                            name.to_str()?,
                            percent_encoding::NON_ALPHANUMERIC,
                        )
                        .to_string(),
                    ),
                    _ => None,
                })
                .collect();
            let location = if encoded.is_empty() {
                "/".to_owned()
            } else {
                format!("/{}/", encoded.join("/"))
            };
            stream.write_all(format!("HTTP/1.1 302 Found\r\nLocation: {location}\r\nConnection: close\r\nContent-Length: 0\r\n\r\n").as_bytes()).await?;
            return Ok(());
        }
        let page = match directory_page(share, dir) {
            Ok(page) => page,
            Err(_) => {
                stream
                    .write_all(
                        b"HTTP/1.1 403 Forbidden\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
                    )
                    .await?;
                return Ok(());
            }
        };
        let len = page.len();
        stream.write_all(format!("HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {len}\r\nContent-Security-Policy: default-src 'none'; frame-ancestors 'none'; base-uri 'none'\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nCache-Control: no-store\r\n\r\n").as_bytes()).await?;
        if method == "GET" {
            tokio::time::timeout(TIMEOUT, stream.write_all(page.as_bytes())).await??;
        }
        return Ok(());
    }
    let file = path.and_then(|p| share.open(&p, false).ok());
    let Some(file) = file else {
        stream
            .write_all(b"HTTP/1.1 404 Not Found\r\nConnection: close\r\nContent-Length: 0\r\n\r\n")
            .await?;
        return Ok(());
    };
    let len = file.metadata()?.len();
    let selection = range
        .filter(|_| !ignore_range)
        .map_or(ByteRange::Full, |v| byte_range(v, len));
    let (status, first, count, content_range) = match selection {
        ByteRange::Full => ("200 OK", 0, len, String::new()),
        ByteRange::Partial { first, last } => (
            "206 Partial Content",
            first,
            last - first + 1,
            format!("Content-Range: bytes {first}-{last}/{len}\r\n"),
        ),
        ByteRange::Unsatisfiable => {
            stream.write_all(format!("HTTP/1.1 416 Range Not Satisfiable\r\nConnection: close\r\nContent-Range: bytes */{len}\r\nContent-Length: 0\r\n\r\n").as_bytes()).await?;
            return Ok(());
        }
    };
    stream.write_all(format!("HTTP/1.1 {status}\r\nConnection: close\r\nAccept-Ranges: bytes\r\n{content_range}Content-Length: {count}\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment\r\nX-Content-Type-Options: nosniff\r\nCache-Control: no-store\r\n\r\n").as_bytes()).await?;
    if method == "GET" && count > 0 {
        let mut file = tokio::fs::File::from_std(file);
        if first != 0 {
            file.seek(io::SeekFrom::Start(first)).await?;
        }
        let mut reader = file.take(count);
        let mut buf = vec![0; 64 * 1024];
        loop {
            let n = tokio::time::timeout(TIMEOUT, reader.read(&mut buf)).await??;
            if n == 0 {
                break;
            }
            tokio::time::timeout(TIMEOUT, stream.write_all(&buf[..n])).await??;
        }
    }
    Ok(())
}

struct IncomingFile {
    dir: Share,
    temp: String,
    file: Option<std::fs::File>,
}

impl IncomingFile {
    fn new(share: &Share, path: &Path) -> io::Result<Self> {
        let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
        let dir = if parent.as_os_str().is_empty() {
            share.clone()
        } else {
            Share(Arc::new(share.0.open_dir(parent)?))
        };
        let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
        match dir.0.symlink_metadata(Path::new(name)) {
            Ok(_) => return Err(io::ErrorKind::AlreadyExists.into()),
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            Err(_) => {}
        }
        let temp = format!(".termian-{}.part", uuid::Uuid::new_v4());
        let file = Some(dir.open(Path::new(&temp), true)?);
        Ok(Self { dir, temp, file })
    }

    fn finish(&mut self, path: &Path) -> io::Result<()> {
        self.file.take().unwrap().sync_all()?;
        self.dir.0.hard_link(
            &self.temp,
            &self.dir.0,
            path.file_name().ok_or(io::ErrorKind::InvalidInput)?,
        )
    }
}

impl Drop for IncomingFile {
    fn drop(&mut self) {
        drop(self.file.take());
        let _ = self.dir.0.remove_file(&self.temp);
    }
}

async fn tftp_upload(sock: &UdpSocket, share: &Share, path: &Path) -> Result<()> {
    use std::io::Write;
    const EXISTS: &[u8] = b"\x00\x05\x00\x06File already exists\x00";
    let mut incoming = match IncomingFile::new(share, path) {
        Ok(f) => f,
        Err(e) => {
            sock.send(if e.kind() == io::ErrorKind::AlreadyExists {
                EXISTS
            } else {
                b"\x00\x05\x00\x02Cannot create file\x00"
            })
            .await?;
            return Ok(());
        }
    };
    let mut packet = [0; 517];
    let mut ack = [0, 4, 0, 0];
    for block in 1..=u16::MAX {
        let mut received = None;
        for _ in 0..4 {
            sock.send(&ack).await?;
            let Ok(size) =
                tokio::time::timeout(Duration::from_secs(2), sock.recv(&mut packet)).await
            else {
                continue;
            };
            let n = size?;
            if packet[..n].starts_with(&[0, 5]) {
                return Ok(());
            }
            if (4..=516).contains(&n)
                && packet[..2] == [0, 3]
                && packet[2..4] == block.to_be_bytes()
            {
                received = Some(n);
                break;
            }
        }
        let Some(n) = received else {
            return Ok(());
        };
        if block == u16::MAX && n == 516 {
            sock.send(b"\x00\x05\x00\x03File too large\x00").await?;
            return Ok(());
        }
        if incoming
            .file
            .as_mut()
            .unwrap()
            .write_all(&packet[4..n])
            .is_err()
        {
            sock.send(b"\x00\x05\x00\x03Write failed\x00").await?;
            return Ok(());
        }
        ack[2..].copy_from_slice(&block.to_be_bytes());
        if n < 516 {
            if let Err(e) = incoming.finish(path) {
                sock.send(if e.kind() == io::ErrorKind::AlreadyExists {
                    EXISTS
                } else {
                    b"\x00\x05\x00\x02Cannot publish file\x00"
                })
                .await?;
                return Ok(());
            }
            drop(incoming);
            sock.send(&ack).await?;
            let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
            while let Ok(Ok(n)) = tokio::time::timeout_at(deadline, sock.recv(&mut packet)).await {
                if (4..516).contains(&n)
                    && packet[..2] == [0, 3]
                    && packet[2..4] == block.to_be_bytes()
                {
                    sock.send(&ack).await?;
                }
            }
            return Ok(());
        }
    }
    Ok(())
}

pub async fn tftp(socket: UdpSocket, share: Share, uploads: bool) -> Result<()> {
    let limit = Arc::new(tokio::sync::Semaphore::new(8));
    let mut buf = [0; 1024];
    loop {
        let (n, peer) = socket.recv_from(&mut buf).await?;
        let Ok(permit) = limit.clone().try_acquire_owned() else {
            continue;
        };
        let share = share.clone();
        let req = buf[..n].to_vec();
        tokio::spawn(async move {
            let _permit = permit;
            let result = async {
                let sock = UdpSocket::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
                sock.connect(peer).await?;
                let mut parts = req.get(2..).unwrap_or_default().split(|b| *b == 0);
                let name = parts
                    .next()
                    .and_then(|s| std::str::from_utf8(s).ok())
                    .unwrap_or("");
                let upload = req.starts_with(&[0, 2]);
                if (!upload && !req.starts_with(&[0, 1]))
                    || name.is_empty()
                    || req.last() != Some(&0)
                    || !parts
                        .next()
                        .is_some_and(|s| s.eq_ignore_ascii_case(b"octet"))
                {
                    sock.send(b"\0\x05\0\x04Expected octet transfer\0").await?;
                    return Ok::<_, anyhow::Error>(());
                }
                if upload {
                    if !uploads {
                        sock.send(b"\0\x05\0\x02Uploads disabled\0").await?;
                    } else if let Ok(path) = Share::path(name) {
                        tftp_upload(&sock, &share, &path).await?;
                    } else {
                        sock.send(b"\0\x05\0\x02Invalid file name\0").await?;
                    }
                    return Ok(());
                }
                let Some(file) = Share::path(name)
                    .ok()
                    .and_then(|p| share.open(&p, false).ok())
                else {
                    sock.send(b"\0\x05\0\x01File unavailable\0").await?;
                    return Ok(());
                };
                if file.metadata()?.len() >= 65535 * 512 {
                    sock.send(b"\0\x05\0\x03File too large\0").await?;
                    return Ok(());
                }
                let mut file = tokio::io::BufReader::new(tokio::fs::File::from_std(file));
                for block in 1..=u16::MAX {
                    let mut data = vec![0, 3];
                    data.extend(block.to_be_bytes());
                    (&mut file).take(512).read_to_end(&mut data).await?;
                    let mut ack = [0; 8];
                    let mut ok = false;
                    for _ in 0..4 {
                        sock.send(&data).await?;
                        if matches!(
                            tokio::time::timeout(Duration::from_secs(2), sock.recv(&mut ack)).await,
                            Ok(Ok(4))
                        ) && ack[..4] == [0, 4, (block >> 8) as u8, block as u8]
                        {
                            ok = true;
                            break;
                        }
                    }
                    if !ok || data.len() < 516 {
                        break;
                    }
                }
                Ok(())
            }
            .await;
            drop(result);
        });
    }
}
