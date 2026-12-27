use super::files::Share;
use nfsserve::{
    nfs::*,
    vfs::{DirEntry, NFSFileSystem, ReadDirResult, VFSCapabilities},
};
use std::{
    collections::HashMap,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::Mutex,
};

pub(super) struct Export {
    share: Share,
    ids: Mutex<(Vec<PathBuf>, HashMap<PathBuf, u64>)>,
}
impl Export {
    pub fn new(share: Share) -> Self {
        let root = PathBuf::from(".");
        Self {
            share,
            ids: Mutex::new((vec![root.clone()], HashMap::from([(root, 1)]))),
        }
    }
    fn path(&self, id: u64) -> Result<PathBuf, nfsstat3> {
        self.ids
            .lock()
            .unwrap()
            .0
            .get(usize::try_from(id).unwrap_or(0).wrapping_sub(1))
            .cloned()
            .ok_or(nfsstat3::NFS3ERR_STALE)
    }
    fn id(&self, p: &Path) -> Result<u64, nfsstat3> {
        let mut ids = self.ids.lock().unwrap();
        if let Some(id) = ids.1.get(p) {
            return Ok(*id);
        }
        if ids.0.len() >= 65536 {
            return Err(nfsstat3::NFS3ERR_NOSPC);
        }
        let id = ids.0.len() as u64 + 1;
        ids.0.push(p.into());
        ids.1.insert(p.into(), id);
        Ok(id)
    }
}
#[async_trait::async_trait]
impl NFSFileSystem for Export {
    fn root_dir(&self) -> u64 {
        1
    }
    fn capabilities(&self) -> VFSCapabilities {
        VFSCapabilities::ReadOnly
    }
    async fn lookup(&self, dir: u64, name: &filename3) -> Result<u64, nfsstat3> {
        let path = self.path(dir)?;
        if !self
            .share
            .meta(&path)
            .map_err(|_| nfsstat3::NFS3ERR_STALE)?
            .is_dir()
        {
            return Err(nfsstat3::NFS3ERR_NOTDIR);
        }
        let name = std::str::from_utf8(&name.0).map_err(|_| nfsstat3::NFS3ERR_INVAL)?;
        if name == "." {
            return Ok(dir);
        }
        if name == ".." {
            return if dir == 1 {
                Ok(1)
            } else {
                self.id(path.parent().unwrap_or(Path::new(".")))
            };
        }
        if !crate::files::valid_local_name(name) {
            return Err(nfsstat3::NFS3ERR_INVAL);
        }
        let path = path.join(name);
        self.share
            .meta(&path)
            .map_err(|_| nfsstat3::NFS3ERR_NOENT)?;
        self.id(&path)
    }
    async fn getattr(&self, id: u64) -> Result<fattr3, nfsstat3> {
        let meta = self
            .share
            .meta(&self.path(id)?)
            .map_err(|_| nfsstat3::NFS3ERR_STALE)?;
        let time = meta
            .modified()
            .ok()
            .and_then(|t| t.into_std().duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| nfstime3 {
                seconds: d.as_secs().min(u32::MAX as u64) as u32,
                nseconds: d.subsec_nanos(),
            })
            .unwrap_or_default();
        Ok(fattr3 {
            ftype: if meta.is_dir() {
                ftype3::NF3DIR
            } else {
                ftype3::NF3REG
            },
            mode: if meta.is_dir() { 0o555 } else { 0o444 },
            nlink: 1,
            size: meta.len(),
            used: meta.len(),
            fileid: id,
            fsid: 1,
            mtime: time,
            ctime: time,
            ..Default::default()
        })
    }
    async fn read(&self, id: u64, offset: u64, count: u32) -> Result<(Vec<u8>, bool), nfsstat3> {
        let mut f = self
            .share
            .open(&self.path(id)?, false)
            .map_err(|_| nfsstat3::NFS3ERR_ACCES)?;
        let size = f.metadata().map_err(|_| nfsstat3::NFS3ERR_IO)?.len();
        f.seek(SeekFrom::Start(offset))
            .map_err(|_| nfsstat3::NFS3ERR_IO)?;
        let mut bytes = Vec::new();
        f.take(u64::from(count.min(1024 * 1024)))
            .read_to_end(&mut bytes)
            .map_err(|_| nfsstat3::NFS3ERR_IO)?;
        let eof = offset.saturating_add(bytes.len() as u64) >= size;
        Ok((bytes, eof))
    }
    async fn readdir(&self, id: u64, start: u64, max: usize) -> Result<ReadDirResult, nfsstat3> {
        let dir = self.path(id)?;
        let mut result = ReadDirResult::default();
        let mut ready = start == 0;
        for name in self.share.list(&dir).map_err(|_| nfsstat3::NFS3ERR_ACCES)? {
            let fileid = self.id(&dir.join(&name))?;
            if !ready {
                ready = fileid == start;
                continue;
            }
            if result.entries.len() >= max.min(256) {
                return Ok(result);
            }
            result.entries.push(DirEntry {
                fileid,
                name: name.as_bytes().into(),
                attr: self.getattr(fileid).await?,
            });
        }
        if !ready {
            return Err(nfsstat3::NFS3ERR_BAD_COOKIE);
        }
        result.end = true;
        Ok(result)
    }
    async fn setattr(&self, _: u64, _: sattr3) -> Result<fattr3, nfsstat3> {
        Err(nfsstat3::NFS3ERR_ROFS)
    }
    async fn write(&self, _: u64, _: u64, _: &[u8]) -> Result<fattr3, nfsstat3> {
        Err(nfsstat3::NFS3ERR_ROFS)
    }
    async fn create(&self, _: u64, _: &filename3, _: sattr3) -> Result<(u64, fattr3), nfsstat3> {
        Err(nfsstat3::NFS3ERR_ROFS)
    }
    async fn create_exclusive(&self, _: u64, _: &filename3) -> Result<u64, nfsstat3> {
        Err(nfsstat3::NFS3ERR_ROFS)
    }
    async fn mkdir(&self, _: u64, _: &filename3) -> Result<(u64, fattr3), nfsstat3> {
        Err(nfsstat3::NFS3ERR_ROFS)
    }
    async fn remove(&self, _: u64, _: &filename3) -> Result<(), nfsstat3> {
        Err(nfsstat3::NFS3ERR_ROFS)
    }
    async fn rename(&self, _: u64, _: &filename3, _: u64, _: &filename3) -> Result<(), nfsstat3> {
        Err(nfsstat3::NFS3ERR_ROFS)
    }
    async fn symlink(
        &self,
        _: u64,
        _: &filename3,
        _: &nfspath3,
        _: &sattr3,
    ) -> Result<(u64, fattr3), nfsstat3> {
        Err(nfsstat3::NFS3ERR_ROFS)
    }
    async fn readlink(&self, _: u64) -> Result<nfspath3, nfsstat3> {
        Err(nfsstat3::NFS3ERR_INVAL)
    }
}
