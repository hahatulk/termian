use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{Read, Seek, Write};
use std::path::Path;

pub const LIMIT: usize = 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Access {
    User,
    Sudo,
    Doas,
}

#[derive(Serialize, Deserialize)]
pub struct Request {
    pub access: Access,
    pub save: Option<(String, String)>,
}

pub type Reply = Result<Option<String>, String>;

pub fn digest(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.as_bytes()))
}

pub fn decode(bytes: Vec<u8>) -> Result<String, String> {
    if bytes.len() > LIMIT || bytes.contains(&0) {
        return Err("Select a UTF-8 text file of at most 1 MiB.".into());
    }
    String::from_utf8(bytes).map_err(|_| "The file is not UTF-8.".into())
}

pub fn check(original: &str, expected: &str, text: &str) -> Result<(), String> {
    if digest(original) != expected {
        return Err("The file changed on disk. Save was cancelled.".into());
    }
    if text.len() > LIMIT || text.contains('\0') {
        return Err("Text exceeds 1 MiB or contains a null character.".into());
    }
    Ok(())
}

pub fn local(path: &Path, req: Request) -> Reply {
    if req.access != Access::User {
        return Err("Elevation is available only on remote hosts.".into());
    }
    let io = |e: std::io::Error| e.to_string();
    if !path.symlink_metadata().map_err(io)?.is_file() {
        return Err("Select a regular file.".into());
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(req.save.is_some());
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let mut file = options.open(path).map_err(io)?;
    let meta = file.metadata().map_err(io)?;
    if !meta.is_file() {
        return Err("Select a regular file.".into());
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes()
            & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
            != 0
        {
            return Err("Select a file without a reparse point.".into());
        }
    }
    let mut bytes = Vec::new();
    Read::by_ref(&mut file)
        .take(LIMIT as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(io)?;
    let original = decode(bytes)?;
    let Some((expected, text)) = req.save else {
        return Ok(Some(original));
    };
    check(&original, &expected, &text)?;
    let mut store = |text: &str| -> std::io::Result<()> {
        file.rewind()?;
        file.write_all(text.as_bytes())?;
        file.set_len(text.len() as u64)?;
        file.sync_all()
    };
    if let Err(error) = store(&text) {
        return match store(&original) {
            Ok(()) => Err(error.to_string()),
            Err(e) => Err(format!("Save failed: {error}. Restore failed: {e}")),
        };
    }
    Ok(None)
}
