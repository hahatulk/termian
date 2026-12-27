use super::*;
use crate::editor_file::{self, Access, Reply, Request, LIMIT};
use russh_sftp::{
    client::fs::{File, Metadata},
    protocol::OpenFlags,
};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

#[derive(Clone)]
pub struct EditorFile {
    commands: std::sync::Weak<UnboundedSender<Command>>,
    path: String,
}

impl RemoteFs {
    pub fn editor_file(&self, path: String) -> EditorFile {
        EditorFile {
            commands: Arc::downgrade(&self.commands),
            path,
        }
    }
}

impl EditorFile {
    pub fn request(&self, req: Request) -> Reply {
        let offline = || "The original SSH connection is closed.".to_string();
        let (reply, result) = futures::channel::oneshot::channel();
        self.commands
            .upgrade()
            .ok_or_else(offline)?
            .unbounded_send(Command::Work(Work::Editor {
                path: self.path.clone(),
                req,
                reply,
            }))
            .map_err(|_| offline())?;
        futures::executor::block_on(result).map_err(|_| offline())?
    }
}

pub(super) async fn run(
    handle: &russh::client::Handle<crate::session::Verifier>,
    session: &SftpSession,
    path: String,
    req: Request,
) -> Reply {
    if req.access == Access::User {
        return access(session, &path, req, false).await;
    }
    let prefix = match req.access {
        Access::Sudo => "sudo -n --",
        Access::Doas => "doas -n",
        Access::User => unreachable!(),
    };
    let flags = if req.save.is_none() { " -R" } else { "" };
    let channel = handle
        .channel_open_session()
        .await
        .map_err(|e| e.to_string())?;
    channel.exec(true, format!("for p in /usr/lib/openssh/sftp-server /usr/libexec/openssh/sftp-server /usr/libexec/sftp-server /usr/lib/ssh/sftp-server; do if test -x \"$p\"; then exec {prefix} \"$p\"{flags}; fi; done; exit 127")).await.map_err(|e| e.to_string())?;
    let admin = SftpSession::new(channel.into_stream()).await.map_err(|_| "Could not start the privileged SFTP server. Check the host's sudo/doas policy and OpenSSH installation.".to_string())?;
    let result = access(&admin, &path, req, true).await;
    let _ = admin.close().await;
    result
}

async fn access(sftp: &SftpSession, path: &str, req: Request, elevated: bool) -> Reply {
    if elevated {
        let parts: Vec<_> = path.split('/').skip(1).collect();
        if !path.starts_with('/') || parts.iter().any(|p| matches!(*p, "" | "." | "..")) {
            return Err("Select an absolute remote path.".into());
        }
        let mut dir = "/".to_string();
        for part in &parts {
            let m = sftp
                .symlink_metadata(dir.as_str())
                .await
                .map_err(|e| e.to_string())?;
            if !m.file_type().is_dir()
                || m.uid != Some(0)
                || !m.permissions.is_some_and(|p| p & 0o022 == 0)
            {
                return Err("Elevated editing requires root-owned directories without group or public write access.".into());
            }
            dir = join(&dir, part);
        }
    }
    let meta = sftp
        .symlink_metadata(path)
        .await
        .map_err(|e| e.to_string())?;
    if !meta.file_type().is_file()
        || elevated && (meta.uid != Some(0) || !meta.permissions.is_some_and(|p| p & 0o6022 == 0))
    {
        return Err("Select a regular file with safe ownership and permissions.".into());
    }
    let flags = if req.save.is_some() {
        OpenFlags::READ | OpenFlags::WRITE
    } else {
        OpenFlags::READ
    };
    let mut file = sftp
        .open_with_flags(path, flags)
        .await
        .map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    (&mut file)
        .take(LIMIT as u64 + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(|e| e.to_string())?;
    let original = editor_file::decode(bytes)?;
    let Some((expected, text)) = req.save else {
        return Ok(Some(original));
    };
    editor_file::check(&original, &expected, &text)?;
    let backup = if elevated {
        let dir = crate::files::parent(path).ok_or("Missing parent directory.")?;
        let name = join(&dir, &format!(".termian-backup-{}", uuid::Uuid::new_v4()));
        let mut copy = sftp
            .open_with_flags_and_attributes(
                name.as_str(),
                OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE,
                Metadata {
                    permissions: Some(0o600),
                    ..Default::default()
                },
            )
            .await
            .map_err(|e| e.to_string())?;
        let result = async {
            copy.write_all(original.as_bytes())
                .await
                .map_err(|e| e.to_string())?;
            copy.flush().await.map_err(|e| e.to_string())?;
            copy.close().await.map_err(|e| e.to_string())
        }
        .await;
        if let Err(e) = result {
            let _ = sftp.remove_file(name.as_str()).await;
            return Err(e);
        }
        Some(name)
    } else {
        None
    };
    let recovery = || {
        backup
            .as_ref()
            .map(|p| format!(" Original copy: {p}"))
            .unwrap_or_default()
    };
    let result = match store(&mut file, &text).await {
        Ok(()) => Ok(None),
        Err(error) => {
            if let Err(e) = store(&mut file, &original).await {
                return Err(format!(
                    "Save failed: {error}. Restore failed: {e}.{}",
                    recovery()
                ));
            }
            Err(error)
        }
    };
    file.close()
        .await
        .map_err(|e| format!("Could not confirm file close: {e}.{}", recovery()))?;
    if let Some(name) = backup {
        sftp.remove_file(name.as_str())
            .await
            .map_err(|e| format!("Could not remove backup {name}: {e}"))?;
    }
    result
}

async fn store(file: &mut File, text: &str) -> Result<(), String> {
    file.rewind().await.map_err(|e| e.to_string())?;
    file.write_all(text.as_bytes())
        .await
        .map_err(|e| e.to_string())?;
    file.flush().await.map_err(|e| e.to_string())?;
    file.set_metadata(Metadata {
        size: Some(text.len() as u64),
        ..Default::default()
    })
    .await
    .map_err(|e| e.to_string())?;
    file.sync_all().await.map_err(|e| e.to_string())
}
