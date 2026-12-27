use super::{files::Share, password_matches};
use anyhow::{ensure, Result};
use std::{
    io,
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    time::{sleep, timeout, timeout_at, Instant},
};
use zeroize::Zeroizing;

const IDLE_TIMEOUT: Duration = Duration::from_secs(60);

async fn line(control: &mut BufReader<TcpStream>) -> Result<Option<Zeroizing<Vec<u8>>>> {
    let mut line = Zeroizing::new(Vec::new());
    loop {
        let buf = control.fill_buf().await?;
        if buf.is_empty() {
            return Ok(None);
        }
        let end = buf.iter().position(|&b| b == b'\n');
        let n = end.map_or(buf.len(), |i| i + 1);
        ensure!(line.len() + n <= 4096, "FTP command is too long.");
        line.extend_from_slice(&buf[..n]);
        control.consume(n);
        if end.is_some() {
            line.pop();
            if line.ends_with(b"\r") {
                line.pop();
            }
            return Ok(Some(line));
        }
    }
}

async fn reply(control: &mut BufReader<TcpStream>, message: &str) -> io::Result<()> {
    timeout(
        IDLE_TIMEOUT,
        control.get_mut().write_all(message.as_bytes()),
    )
    .await?
}

fn path(share: &Share, cwd: &Path, arg: &str) -> io::Result<PathBuf> {
    let mut result = if arg.starts_with('/') {
        PathBuf::new()
    } else {
        cwd.to_path_buf()
    };
    let mut parts = arg.split('/').filter(|part| !part.is_empty()).peekable();
    while let Some(part) = parts.next() {
        match part {
            "." => {}
            ".." => {
                result.pop();
            }
            _ => {
                result.push(Share::path(part)?);
                if !share.meta(&result)?.is_dir() && parts.peek().is_some() {
                    return Err(io::ErrorKind::NotADirectory.into());
                }
            }
        }
    }
    Ok(result)
}

async fn data(listener: TcpListener, peer: IpAddr) -> Result<TcpStream> {
    timeout(Duration::from_secs(10), async {
        loop {
            let (stream, address) = listener.accept().await?;
            if address.ip() == peer {
                return Ok(stream);
            }
        }
    })
    .await?
}

async fn listing(stream: &mut TcpStream, share: &Share, dir: &Path, command: &str) -> Result<()> {
    for (name, is_dir) in share.entries(dir)? {
        if name.chars().any(char::is_control) {
            continue;
        }
        let entry = if command == "NLST" {
            format!("{name}\r\n")
        } else {
            let meta = share.meta(&dir.join(&name))?;
            let size = if is_dir { 0 } else { meta.len() };
            if command == "MLSD" {
                let kind = if is_dir { "dir" } else { "file" };
                format!("type={kind};size={size}; {name}\r\n")
            } else {
                let kind = if is_dir { "dr-xr-xr-x" } else { "-r--r--r--" };
                let time: chrono::DateTime<chrono::Utc> = meta.modified()?.into_std().into();
                let date = time.format("%b %d %Y");
                format!("{kind} 1 termian termian {size:>12} {date} {name}\r\n")
            }
        };
        timeout(IDLE_TIMEOUT, stream.write_all(entry.as_bytes())).await??;
    }
    Ok(())
}

async fn download(stream: &mut TcpStream, file: std::fs::File, ascii: bool) -> Result<()> {
    let mut file = tokio::fs::File::from_std(file);
    let mut buf = vec![0; 64 * 1024];
    let mut converted = Vec::new();
    let mut cr = false;
    loop {
        let n = timeout(IDLE_TIMEOUT, file.read(&mut buf)).await??;
        if n == 0 {
            if cr {
                timeout(IDLE_TIMEOUT, stream.write_all(b"\r\0")).await??;
            }
            return Ok(());
        }
        let bytes = if ascii {
            converted.clear();
            for &byte in &buf[..n] {
                if cr && byte != b'\n' {
                    converted.extend_from_slice(b"\r\0");
                }
                cr = byte == b'\r';
                if byte == b'\n' {
                    converted.extend_from_slice(b"\r\n");
                } else if !cr {
                    converted.push(byte);
                }
            }
            &converted
        } else {
            &buf[..n]
        };
        timeout(IDLE_TIMEOUT, stream.write_all(bytes)).await??;
    }
}

pub(super) async fn session(stream: TcpStream, share: &Share, password: &str) -> Result<()> {
    let local = stream.local_addr()?;
    let peer = stream.peer_addr()?.ip();
    let mut control = BufReader::new(stream);
    let mut authenticated = false;
    let mut user = false;
    let mut ascii = true;
    let auth_deadline = Instant::now() + Duration::from_secs(30);
    let mut cwd = PathBuf::new();
    let mut passive = None;
    reply(&mut control, "220 Termian FTP ready\r\n").await?;
    loop {
        let deadline = if authenticated {
            Instant::now() + IDLE_TIMEOUT
        } else {
            auth_deadline
        };
        let Some(line) = timeout_at(deadline, self::line(&mut control)).await?? else {
            break;
        };
        let Ok(line) = std::str::from_utf8(&line) else {
            reply(&mut control, "501 Commands must use UTF-8\r\n").await?;
            continue;
        };
        let (command, arg) = line.split_once(' ').unwrap_or((line, ""));
        let command = command.to_ascii_uppercase();
        let response = match command.as_str() {
            "QUIT" => {
                reply(&mut control, "221 Goodbye\r\n").await?;
                break;
            }
            "USER" if !authenticated => {
                user = arg == "termian";
                "331 Password required\r\n"
            }
            "PASS" if !authenticated => {
                if !user || !password_matches(password, arg.as_bytes()) {
                    sleep(Duration::from_secs(1)).await;
                    reply(&mut control, "530 Login failed\r\n").await?;
                    break;
                }
                authenticated = true;
                "230 Logged in\r\n"
            }
            "FEAT" => {
                "211-Features\r\n EPSV\r\n MLST type*;size*;\r\n SIZE\r\n UTF8\r\n211 End\r\n"
            }
            _ if !authenticated => "530 Log in first\r\n",
            "SYST" => "215 UNIX Type: L8\r\n",
            "TYPE" if arg.eq_ignore_ascii_case("I") || arg.eq_ignore_ascii_case("A") => {
                ascii = arg.eq_ignore_ascii_case("A");
                "200 Type accepted\r\n"
            }
            "NOOP" => "200 OK\r\n",
            "OPTS" if arg.eq_ignore_ascii_case("UTF8 ON") => "200 UTF-8 enabled\r\n",
            "PWD" => {
                let dir = cwd
                    .to_string_lossy()
                    .replace('\\', "/")
                    .replace('"', "\"\"");
                reply(
                    &mut control,
                    &format!("257 \"/{dir}\" is the current directory\r\n"),
                )
                .await?;
                continue;
            }
            "CWD" | "CDUP" => {
                let arg = if command == "CDUP" { ".." } else { arg };
                match path(share, &cwd, arg).and_then(|path| {
                    let dir = if path.as_os_str().is_empty() {
                        Path::new(".")
                    } else {
                        &path
                    };
                    if share.meta(dir)?.is_dir() {
                        Ok(path)
                    } else {
                        Err(io::ErrorKind::NotADirectory.into())
                    }
                }) {
                    Ok(path) => {
                        cwd = path;
                        "250 Directory changed\r\n"
                    }
                    Err(_) => "550 Directory unavailable\r\n",
                }
            }
            "SIZE" if ascii => "550 SIZE requires binary mode\r\n",
            "SIZE" | "MLST" => {
                let info = path(share, &cwd, arg).and_then(|path| {
                    let entry = if path.as_os_str().is_empty() {
                        Path::new(".")
                    } else {
                        &path
                    };
                    Ok((share.meta(entry)?, path))
                });
                match info {
                    Ok((meta, _)) if command == "SIZE" && meta.is_file() => {
                        reply(&mut control, &format!("213 {}\r\n", meta.len())).await?;
                        continue;
                    }
                    Ok((meta, path)) if command == "MLST" => {
                        let name = path.to_string_lossy().replace('\\', "/");
                        let facts = if meta.is_dir() {
                            "type=dir;".to_owned()
                        } else {
                            format!("type=file;size={};", meta.len())
                        };
                        reply(
                            &mut control,
                            &format!("250-File information\r\n {facts} /{name}\r\n250 End\r\n"),
                        )
                        .await?;
                        continue;
                    }
                    _ => "550 Path unavailable\r\n",
                }
            }
            "PASV" | "EPSV" => {
                passive = None;
                if command == "EPSV" && !arg.is_empty() && arg != "1" {
                    reply(&mut control, "522 Use IPv4 EPSV\r\n").await?;
                    continue;
                }
                let Ok(listener) = TcpListener::bind(SocketAddr::new(local.ip(), 0)).await else {
                    reply(&mut control, "425 Cannot open data listener\r\n").await?;
                    continue;
                };
                let port = listener.local_addr()?.port();
                let message = if command == "PASV" {
                    let IpAddr::V4(ip) = local.ip() else { break };
                    let [a, b, c, d] = ip.octets();
                    format!(
                        "227 Entering Passive Mode ({a},{b},{c},{d},{},{})\r\n",
                        port >> 8,
                        port & 255
                    )
                } else {
                    format!("229 Entering Extended Passive Mode (|||{port}|)\r\n")
                };
                passive = Some(listener);
                reply(&mut control, &message).await?;
                continue;
            }
            "LIST" | "NLST" | "MLSD" | "RETR" => {
                let Some(listener) = passive.take() else {
                    reply(&mut control, "425 Use PASV or EPSV first\r\n").await?;
                    continue;
                };
                let (dir, file) = if command == "RETR" {
                    let file = path(share, &cwd, arg).and_then(|path| share.open(&path, false));
                    let Ok(file) = file else {
                        reply(&mut control, "550 File unavailable\r\n").await?;
                        continue;
                    };
                    (PathBuf::new(), Some(file))
                } else {
                    let dir = path(share, &cwd, arg).map(|p| {
                        if p.as_os_str().is_empty() {
                            PathBuf::from(".")
                        } else {
                            p
                        }
                    });
                    let Ok(dir) = dir else {
                        reply(&mut control, "550 Directory unavailable\r\n").await?;
                        continue;
                    };
                    if !share.meta(&dir).is_ok_and(|meta| meta.is_dir()) {
                        reply(&mut control, "550 Directory unavailable\r\n").await?;
                        continue;
                    }
                    (dir, None)
                };
                reply(&mut control, "150 Opening data connection\r\n").await?;
                match data(listener, peer).await {
                    Ok(mut stream) => {
                        let outcome = match file {
                            Some(file) => download(&mut stream, file, ascii).await,
                            None => listing(&mut stream, share, &dir, &command).await,
                        };
                        drop(stream);
                        if outcome.is_ok() {
                            "226 Transfer complete\r\n"
                        } else {
                            "426 Transfer interrupted\r\n"
                        }
                    }
                    Err(_) => "425 Cannot open data connection\r\n",
                }
            }
            _ => "502 Command not supported\r\n",
        };
        reply(&mut control, response).await?;
    }
    Ok(())
}
