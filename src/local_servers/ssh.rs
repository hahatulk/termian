use super::{files::Share, Config, Protocol, SshFingerprints};
use anyhow::{Context, Result};
use futures::StreamExt;
use russh::{
    keys,
    server::{self, Msg, Session},
    Channel, ChannelId, ChannelMsg,
};
use russh_sftp::protocol::{
    Attrs, Data, File, FileAttributes, Handle, Name, OpenFlags, Status, StatusCode, Version,
};
use std::{
    collections::HashMap,
    io::{Read, Seek, SeekFrom, Write},
    path::PathBuf,
    sync::Arc,
};

#[derive(Clone)]
pub(super) struct Server {
    config: Arc<server::Config>,
    key: Arc<keys::PublicKey>,
    share: Option<Share>,
    shell: bool,
    uploads: bool,
}
impl Server {
    pub fn new(c: &mut Config, share: Option<Share>) -> Result<(Self, SshFingerprints)> {
        let host = {
            let passphrase = std::mem::take(&mut c.host_passphrase);
            keys::load_secret_key(
                c.host_key.as_deref().context("Select a server host key.")?,
                (!passphrase.is_empty()).then_some(passphrase.as_str()),
            )
            .context(crate::language::text(
                "Could not open the server host key. Check the key file and passphrase.",
            ))?
        };
        let key = keys::load_public_key(
            c.client_key
                .as_deref()
                .context("Select an authorized client public key.")?,
        )
        .context("Invalid client public key.")?;
        let fingerprints = SshFingerprints {
            host: host
                .public_key()
                .fingerprint(keys::HashAlg::Sha256)
                .to_string(),
            authorized_client: key.fingerprint(keys::HashAlg::Sha256).to_string(),
        };
        Ok((
            Self {
                config: Arc::new(server::Config {
                    keys: vec![host],
                    max_auth_attempts: 3,
                    ..Default::default()
                }),
                key: Arc::new(key),
                share,
                shell: c.protocol == Protocol::Ssh,
                uploads: c.uploads,
            },
            fingerprints,
        ))
    }
    pub async fn serve(self, stream: tokio::net::TcpStream) -> Result<()> {
        let config = self.config.clone();
        server::run_stream(
            config,
            stream,
            Connection {
                server: self,
                channel: None,
                opened: false,
                size: (80, 24),
            },
        )
        .await?
        .await?;
        Ok(())
    }
}
struct Connection {
    server: Server,
    channel: Option<Channel<Msg>>,
    opened: bool,
    size: (u16, u16),
}
impl server::Handler for Connection {
    type Error = russh::Error;
    async fn auth_publickey(
        &mut self,
        user: &str,
        key: server::VerifiedPublicKey<'_>,
    ) -> Result<server::Auth, Self::Error> {
        Ok(
            if user == "termian" && self.server.key.key_data() == key.public_key.key_data() {
                server::Auth::Accept
            } else {
                server::Auth::reject()
            },
        )
    }
    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: server::ChannelOpenHandle,
        _: &mut Session,
    ) -> Result<(), Self::Error> {
        if !self.opened {
            self.opened = true;
            self.channel = Some(channel);
            reply.accept().await;
        }
        Ok(())
    }
    async fn subsystem_request(
        &mut self,
        id: ChannelId,
        name: &str,
        s: &mut Session,
    ) -> Result<(), Self::Error> {
        if name == "sftp" && !self.server.shell {
            if let (Some(ch), Some(share)) = (self.channel.take(), self.server.share.clone()) {
                s.channel_success(id)?;
                tokio::spawn(russh_sftp::server::run(
                    ch.into_stream(),
                    Files {
                        share,
                        uploads: self.server.uploads,
                        handles: Default::default(),
                    },
                ));
                return Ok(());
            }
        }
        s.channel_failure(id)
    }
    async fn pty_request(
        &mut self,
        id: ChannelId,
        _: &str,
        w: u32,
        h: u32,
        _: u32,
        _: u32,
        _: &[(russh::Pty, u32)],
        s: &mut Session,
    ) -> Result<(), Self::Error> {
        if self.server.shell && self.channel.is_some() {
            self.size = (w.clamp(1, 1000) as u16, h.clamp(1, 1000) as u16);
            s.channel_success(id)
        } else {
            s.channel_failure(id)
        }
    }
    async fn shell_request(&mut self, id: ChannelId, s: &mut Session) -> Result<(), Self::Error> {
        if !self.server.shell {
            return s.channel_failure(id);
        }
        let Some(mut channel) = self.channel.take() else {
            return s.channel_failure(id);
        };
        let Ok(mut shell) = crate::session::server_shell(self.size.0, self.size.1) else {
            return s.channel_failure(id);
        };
        let mut events = shell.take_events().unwrap();
        let remote = s.handle();
        s.channel_success(id)?;
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    msg=channel.wait()=>match msg{
                        Some(ChannelMsg::Data{data})=>shell.write_raw(data.to_vec()),
                        Some(ChannelMsg::WindowChange{col_width,row_height,..})=>shell.resize(col_width.clamp(1,1000) as u16,row_height.clamp(1,1000) as u16),
                        None|Some(ChannelMsg::Close|ChannelMsg::Eof)=>break,_=>{}
                    },
                    msg=events.next()=>match msg{
                        Some(crate::session::SessionEvent::Output(data))=>if remote.data(id,data).await.is_err(){break;},
                        Some(crate::session::SessionEvent::Closed(reason))=>{let _=remote.exit_status_request(id,u32::from(reason.is_some())).await;break;}
                        None=>break,_=>{}
                    }
                }
            }
            drop(shell);
            let _ = remote.eof(id).await;
            let _ = remote.close(id).await;
        });
        Ok(())
    }
}

enum Item {
    File(std::fs::File),
    Dir(PathBuf, std::vec::IntoIter<String>),
}
struct Files {
    share: Share,
    uploads: bool,
    handles: HashMap<String, Item>,
}
type SResult<T> = std::result::Result<T, StatusCode>;
impl Files {
    fn add(&mut self, id: u32, item: Item) -> SResult<Handle> {
        if self.handles.len() >= 64 {
            return Err(StatusCode::Failure);
        }
        let handle = uuid::Uuid::new_v4().to_string();
        self.handles.insert(handle.clone(), item);
        Ok(Handle { id, handle })
    }
    fn path(raw: &str) -> SResult<PathBuf> {
        Share::path(raw).map_err(|_| StatusCode::PermissionDenied)
    }
    fn attrs(&self, p: &std::path::Path) -> SResult<FileAttributes> {
        let m = self.share.meta(p).map_err(|_| StatusCode::NoSuchFile)?;
        Ok(FileAttributes {
            size: Some(m.len()),
            permissions: Some(if m.is_dir() {
                if self.uploads && !m.permissions().readonly() {
                    0o40755
                } else {
                    0o40555
                }
            } else {
                0o100444
            }),
            mtime: m
                .modified()
                .ok()
                .and_then(|v| v.into_std().duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as u32),
            ..Default::default()
        })
    }
    fn file(&mut self, h: &str) -> SResult<&mut std::fs::File> {
        match self.handles.get_mut(h) {
            Some(Item::File(f)) => Ok(f),
            _ => Err(StatusCode::Failure),
        }
    }
    fn ok(id: u32) -> Status {
        Status {
            id,
            status_code: StatusCode::Ok,
            error_message: String::new(),
            language_tag: String::new(),
        }
    }
}
impl russh_sftp::server::Handler for Files {
    type Error = StatusCode;
    fn unimplemented(&self) -> StatusCode {
        StatusCode::OpUnsupported
    }
    async fn init(&mut self, _: u32, _: HashMap<String, String>) -> SResult<Version> {
        Ok(Version::new())
    }
    async fn realpath(&mut self, id: u32, path: String) -> SResult<Name> {
        let p = Self::path(&path)?;
        self.attrs(&p)?;
        let name = if p == std::path::Path::new(".") {
            "/".into()
        } else {
            format!("/{}", p.to_string_lossy().replace('\\', "/"))
        };
        Ok(Name {
            id,
            files: vec![File::dummy(name)],
        })
    }
    async fn stat(&mut self, id: u32, path: String) -> SResult<Attrs> {
        Ok(Attrs {
            id,
            attrs: self.attrs(&Self::path(&path)?)?,
        })
    }
    async fn lstat(&mut self, id: u32, path: String) -> SResult<Attrs> {
        self.stat(id, path).await
    }
    async fn mkdir(&mut self, id: u32, path: String, _: FileAttributes) -> SResult<Status> {
        if !self.uploads {
            return Err(StatusCode::PermissionDenied);
        }
        let path = Self::path(&path)?;
        if path.file_name().is_none() {
            return Err(StatusCode::PermissionDenied);
        }
        self.share
            .create_directory(&path)
            .map_err(|err| match err.kind() {
                std::io::ErrorKind::NotFound => StatusCode::NoSuchFile,
                std::io::ErrorKind::PermissionDenied => StatusCode::PermissionDenied,
                _ => StatusCode::Failure,
            })?;
        Ok(Self::ok(id))
    }

    async fn opendir(&mut self, id: u32, path: String) -> SResult<Handle> {
        let path = Self::path(&path)?;
        let names = self.share.list(&path).map_err(|_| StatusCode::NoSuchFile)?;
        self.add(id, Item::Dir(path, names.into_iter()))
    }
    async fn readdir(&mut self, id: u32, handle: String) -> SResult<Name> {
        loop {
            let Some(Item::Dir(path, names)) = self.handles.get_mut(&handle) else {
                return Err(StatusCode::Failure);
            };
            let path = path.clone();
            let batch: Vec<_> = names.take(64).collect();
            if batch.is_empty() {
                return Err(StatusCode::Eof);
            }
            let files: Vec<_> = batch
                .into_iter()
                .filter_map(|n| Some(File::new(n.clone(), self.attrs(&path.join(n)).ok()?)))
                .collect();
            if !files.is_empty() {
                return Ok(Name { id, files });
            }
        }
    }
    async fn open(
        &mut self,
        id: u32,
        path: String,
        flags: OpenFlags,
        _: FileAttributes,
    ) -> SResult<Handle> {
        if self.handles.len() >= 64 {
            return Err(StatusCode::Failure);
        }
        let create = flags.intersects(
            OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::TRUNCATE | OpenFlags::APPEND,
        );
        if create && !(self.uploads && flags.contains(OpenFlags::CREATE | OpenFlags::WRITE)) {
            return Err(StatusCode::PermissionDenied);
        }
        let f = self
            .share
            .open(&Self::path(&path)?, create)
            .map_err(|_| StatusCode::PermissionDenied)?;
        self.add(id, Item::File(f))
    }
    async fn fstat(&mut self, id: u32, handle: String) -> SResult<Attrs> {
        Ok(Attrs {
            id,
            attrs: FileAttributes::from(
                &self
                    .file(&handle)?
                    .metadata()
                    .map_err(|_| StatusCode::Failure)?,
            ),
        })
    }
    async fn read(&mut self, id: u32, handle: String, offset: u64, len: u32) -> SResult<Data> {
        let f = self.file(&handle)?;
        f.seek(SeekFrom::Start(offset))
            .map_err(|_| StatusCode::Failure)?;
        let mut data = vec![0; len.min(65536) as usize];
        let n = f.read(&mut data).map_err(|_| StatusCode::Failure)?;
        if n == 0 {
            return Err(StatusCode::Eof);
        }
        data.truncate(n);
        Ok(Data { id, data })
    }
    async fn write(
        &mut self,
        id: u32,
        handle: String,
        offset: u64,
        data: Vec<u8>,
    ) -> SResult<Status> {
        let f = self.file(&handle)?;
        f.seek(SeekFrom::Start(offset))
            .and_then(|_| f.write_all(&data))
            .map_err(|_| StatusCode::Failure)?;
        Ok(Self::ok(id))
    }
    async fn close(&mut self, id: u32, handle: String) -> SResult<Status> {
        self.handles.remove(&handle).ok_or(StatusCode::Failure)?;
        Ok(Self::ok(id))
    }
}
