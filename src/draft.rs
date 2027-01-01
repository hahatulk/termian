use crate::{
    remote_fs::open_sftp,
    session::{Channels, TaskResult},
};
use russh_sftp::{
    client::{
        fs::{File, Metadata},
        SftpSession,
    },
    protocol::OpenFlags,
};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

#[derive(Clone, Debug, PartialEq)]
pub struct Draft {
    pub remote: String,
    pub path: PathBuf,
    folder: PathBuf,
}
impl Draft {
    pub fn new(base: &Path, endpoint: &str, remote: &str) -> Result<Self, String> {
        let name =
            remote.rsplit('/').next().filter(|n| crate::files::valid_local_name(n)).ok_or("Invalid file name")?;
        let key = format!("{:x}", Sha256::digest(format!("{endpoint}\0{remote}").as_bytes()));
        let folder = base.join(key);
        Ok(Self { remote: remote.into(), path: folder.join("work").join(name), folder })
    }
    fn baseline(&self) -> PathBuf {
        self.folder.join("original")
    }
    pub fn changed(&self) -> bool {
        let hash = |p: &Path| -> std::io::Result<_> {
            let mut h = Sha256::new();
            std::io::copy(&mut std::fs::File::open(p)?, &mut h)?;
            Ok(h.finalize())
        };
        hash(&self.path).ok() != hash(&self.baseline()).ok()
    }
    fn lock(&self) -> anyhow::Result<std::fs::File> {
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        let work = self.folder.join("work");
        for dir in [self.folder.parent().unwrap(), &self.folder, &work] {
            anyhow::ensure!(!dir.is_symlink(), "Unsafe draft directory.");
            builder.create(dir)?;
        }
        let lock = self.folder.join("lock");
        anyhow::ensure!(!lock.is_symlink(), "Unsafe draft lock.");
        let file = std::fs::OpenOptions::new().create(true).truncate(false).read(true).write(true).open(lock)?;
        file.try_lock().map_err(|_| anyhow::anyhow!("Another operation is using this draft."))?;
        Ok(file)
    }
    pub fn discard(&self) {
        let Ok(_lock) = self.lock() else { return };
        let _ = std::fs::remove_file(&self.path);
        let _ = std::fs::remove_file(self.baseline());
    }
    async fn open(&self, sftp: &SftpSession) -> anyhow::Result<()> {
        let path = self.path.clone();
        let base = self.baseline();
        let folder = self.folder.join("work");
        if path.try_exists()? {
            anyhow::ensure!(
                base.is_file() && !path.is_symlink() && !base.is_symlink(),
                "Missing original or unsafe local draft."
            );
            if self.changed() {
                return Ok(());
            }
        }
        let attrs = sftp.symlink_metadata(&self.remote).await?;
        anyhow::ensure!(attrs.file_type().is_file(), "Select a regular file.");
        let mut file = sftp.open(&self.remote).await?;
        let mut original = tempfile::NamedTempFile::new_in(&self.folder)?;
        let mut data = tokio::fs::File::from_std(original.reopen()?);
        tokio::io::copy(&mut file, &mut data).await?;
        data.flush().await?;
        drop(data);
        let working = tempfile::NamedTempFile::new_in(&folder)?;
        std::fs::copy(original.path(), working.path())?;
        original.as_file_mut().sync_all()?;
        original.persist(base)?;
        working.persist(path)?;
        Ok(())
    }
    async fn publish(&self, sftp: &SftpSession) -> anyhow::Result<()> {
        let attrs = sftp.symlink_metadata(&self.remote).await?;
        anyhow::ensure!(
            attrs.file_type().is_file() && !self.path.is_symlink() && !self.baseline().is_symlink(),
            "Select a regular file."
        );
        let mut file = sftp.open_with_flags(&self.remote, OpenFlags::READ | OpenFlags::WRITE).await?;
        let snapshot = tempfile::NamedTempFile::new_in(&self.folder)?;
        std::fs::copy(&self.path, snapshot.path())?;
        let original = self.baseline();
        anyhow::ensure!(
            matches_file(&mut file, &original).await?,
            "The original has changed. The draft was not uploaded."
        );
        let backup = self.folder.join(format!("backup-{}", uuid::Uuid::new_v4()));
        std::fs::copy(&original, &backup)?;
        std::fs::OpenOptions::new().write(true).open(&backup)?.sync_all()?;
        if let Err(e) = save(&mut file, snapshot.path()).await {
            save(&mut file, &backup).await.map_err(|restore| {
                anyhow::anyhow!("Upload failed: {e}. Restore failed: {restore}. Local backup retained.")
            })?;
            return Err(e);
        }
        file.close().await?;
        let mut check = sftp.open(&self.remote).await?;
        anyhow::ensure!(
            matches_file(&mut check, snapshot.path()).await?,
            "Could not verify the uploaded file. Local backup retained."
        );
        snapshot.persist(self.baseline())?;
        Ok(())
    }
    pub fn sync(&self, channels: &Channels, publish: bool) -> TaskResult<()> {
        let draft = self.clone();
        let (tx, rx) = futures::channel::oneshot::channel();
        channels.spawn(Box::new(move |handle, _| {
            Box::pin(async move {
                let result = async {
                    let _lock = draft.lock().map_err(|e| e.to_string())?;
                    let sftp = open_sftp(&handle).await?;
                    if publish { draft.publish(&sftp).await } else { draft.open(&sftp).await }
                        .map_err(|e| e.to_string())
                }
                .await;
                let _ = tx.send(result);
            })
        }));
        rx
    }
}
async fn matches_file(file: &mut File, path: &Path) -> anyhow::Result<bool> {
    file.rewind().await?;
    let mut local = tokio::fs::File::open(path).await?;
    let mut a = vec![0; 65536];
    let mut b = vec![0; 65536];
    loop {
        let n = file.read(&mut a).await?;
        if n == 0 {
            return Ok(local.read(&mut b).await? == 0);
        }
        if local.read_exact(&mut b[..n]).await.is_err() || a[..n] != b[..n] {
            return Ok(false);
        }
    }
}
async fn save(file: &mut File, path: &Path) -> anyhow::Result<()> {
    file.rewind().await?;
    let n = tokio::io::copy(&mut tokio::fs::File::open(path).await?, file).await?;
    file.flush().await?;
    file.set_metadata(Metadata { size: Some(n), ..Default::default() }).await?;
    anyhow::ensure!(matches_file(file, path).await?, "Write verification failed.");
    Ok(())
}
