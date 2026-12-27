use serde::Deserialize;
use std::{
    io::{self, Read},
    path::PathBuf,
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    Scp,
    Ftp,
    ExplicitFtps,
    ImplicitFtps,
    Smb,
    Nfs,
    S3,
}

impl Protocol {
    pub const ALL: [Self; 7] = [
        Self::Scp,
        Self::Ftp,
        Self::ExplicitFtps,
        Self::ImplicitFtps,
        Self::Smb,
        Self::Nfs,
        Self::S3,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Scp => "SCP",
            Self::Ftp => "FTP",
            Self::ExplicitFtps => "Explicit FTPS",
            Self::ImplicitFtps => "Implicit FTPS",
            Self::Smb => "SMB",
            Self::Nfs => "NFS",
            Self::S3 => "S3",
        }
    }

    pub fn backend(self) -> Option<&'static str> {
        match self {
            Self::Ftp | Self::ExplicitFtps | Self::ImplicitFtps => Some("ftp"),
            Self::Smb => Some("smb"),
            Self::S3 => Some("s3"),
            Self::Scp | Self::Nfs => None,
        }
    }

    fn command(self, operation: &str) -> Command {
        let mut cmd = helper("rclone");
        cmd.args([operation, "--ask-password=false", "--stats=0"]);
        if self.backend() == Some("ftp") {
            cmd.args([
                if self == Self::ImplicitFtps {
                    "--ftp-tls=true"
                } else {
                    "--ftp-tls=false"
                },
                if self == Self::ExplicitFtps {
                    "--ftp-explicit-tls=true"
                } else {
                    "--ftp-explicit-tls=false"
                },
                "--ftp-no-check-certificate=false",
                "--no-check-certificate=false",
            ]);
        }
        cmd
    }
}

#[derive(Deserialize)]
struct Remote {
    name: String,
    #[serde(rename = "type")]
    backend: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Entry {
    pub name: String,
    pub is_dir: bool,
}

pub enum Action {
    Remotes(Protocol),
    Browse {
        protocol: Protocol,
        endpoint: String,
        path: String,
    },
    Transfer {
        protocol: Protocol,
        endpoint: String,
        remote: String,
        local: PathBuf,
        upload: bool,
    },
}

pub enum Output {
    Remotes(Vec<String>),
    Entries(Vec<Entry>),
    Listing(String),
    Transferred,
}

fn helper(name: &str) -> Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut cmd = Command::new(format!("{name}.exe"));
        cmd.creation_flags(0x0800_0000);
        cmd
    }
    #[cfg(target_os = "macos")]
    {
        let mut cmd = Command::new(name);
        let path = std::env::var_os("PATH").unwrap_or_default();
        if let Ok(path) = std::env::join_paths(
            std::env::split_paths(&path)
                .filter(|path| !path.as_os_str().is_empty())
                .chain([
                    PathBuf::from("/opt/homebrew/bin"),
                    PathBuf::from("/usr/local/bin"),
                ]),
        ) {
            cmd.env("PATH", path);
        }
        cmd
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    Command::new(name)
}

fn valid_name(name: &str) -> bool {
    name.as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphanumeric)
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b' ' | b'.' | b'_' | b'-'))
        && !(cfg!(windows) && name.len() == 1)
}

fn remote_path(
    protocol: Protocol,
    endpoint: &str,
    path: &str,
    file: bool,
) -> Result<String, &'static str> {
    if path.chars().any(char::is_control) {
        return Err("The remote path contains a control character.");
    }
    match protocol {
        Protocol::Scp => {
            let valid = |part: &str| {
                part.as_bytes()
                    .first()
                    .is_some_and(u8::is_ascii_alphanumeric)
                    && part
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
            };
            let valid_host = endpoint.split_once('@').map_or_else(
                || valid(endpoint),
                |(user, host)| valid(user) && valid(host),
            );
            if !valid_host {
                return Err("Enter an SSH host or alias, optionally preceded by user@.");
            }
            if !path.starts_with('/')
                || !path
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'/' | b'.' | b'_' | b'-'))
            {
                return Err("Enter an absolute SCP path using letters, numbers, slashes, dots, underscores or hyphens.");
            }
            Ok(format!("{endpoint}:{path}"))
        }
        Protocol::Nfs => {
            let parsed =
                url::Url::parse(endpoint).map_err(|_| "Enter an nfs:// server and export URL.")?;
            if !endpoint.starts_with("nfs://")
                || !parsed.has_host()
                || !parsed.username().is_empty()
                || parsed.password().is_some()
                || parsed.fragment().is_some()
                || endpoint.chars().any(char::is_control)
                || endpoint
                    .split('/')
                    .nth(2)
                    .is_some_and(|host| host.contains(['@', '[', ']']))
                || !parsed.path().starts_with('/')
            {
                return Err("Enter an nfs:// server and export URL without credentials.");
            }
            let (export, options) = endpoint.split_once('?').unwrap_or((endpoint, ""));
            if !options.is_empty()
                && !options.split('&').all(|option| {
                    option
                        .split_once('=')
                        .is_some_and(|(name, value)| match name {
                            "version" => matches!(value, "3" | "4"),
                            "nfsport" | "mountport" => {
                                value.parse::<u16>().is_ok_and(|port| port != 0)
                            }
                            _ => false,
                        })
                })
            {
                return Err("NFS URL options are version, nfsport and mountport.");
            }
            if path.contains(['?', '#', '%', '\\']) || export.contains(['%', '\\']) {
                return Err("The NFS path contains unsupported URL characters.");
            }
            let path = path.trim_start_matches('/');
            let separator = if file && parsed.path() == "/" && !path.contains('/') {
                "//"
            } else {
                "/"
            };
            let remote = format!("{}{separator}{path}", export.trim_end_matches('/'));
            Ok(if options.is_empty() {
                remote
            } else {
                format!("{remote}?{options}")
            })
        }
        _ if valid_name(endpoint) => Ok(format!("{endpoint}:{}", path.trim_start_matches('/'))),
        _ => Err("Select a configured rclone remote."),
    }
}

const OUTPUT_LIMIT: usize = 4 * 1024 * 1024;

fn run(mut cmd: Command, cancelled: &AtomicBool, capture: bool) -> Result<Vec<u8>, String> {
    let name = cmd.get_program().to_string_lossy().into_owned();
    cmd.stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(if capture {
            Stdio::piped()
        } else {
            Stdio::null()
        });
    let mut child = cmd.spawn().map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            format!("Install {name} and add it to Termian's PATH.")
        } else {
            format!("Could not start {name}: {}", error.kind())
        }
    })?;
    let reader = child.stdout.take().map(|stdout| {
        std::thread::spawn(move || {
            let mut output = Vec::new();
            stdout
                .take((OUTPUT_LIMIT + 1) as u64)
                .read_to_end(&mut output)
                .map(|_| output)
        })
    });
    let started = Instant::now();
    let status = loop {
        if cancelled.load(Ordering::Relaxed)
            || (capture && started.elapsed() > Duration::from_secs(60))
        {
            let _ = child.kill();
            let _ = child.wait();
            return Err(if cancelled.load(Ordering::Relaxed) {
                "Operation canceled."
            } else {
                "The listing timed out."
            }
            .into());
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("Could not wait for {name}."));
            }
        }
    };
    let output = match reader {
        Some(reader) => reader
            .join()
            .ok()
            .and_then(Result::ok)
            .ok_or("Could not read the listing.")?,
        None => Vec::new(),
    };
    if output.len() > OUTPUT_LIMIT {
        return Err("The listing exceeds 4 MiB.".into());
    }
    if !status.success() {
        return Err(format!(
            "{name} exited with {status}. Check the address, authentication and permissions."
        ));
    }
    Ok(output)
}

pub fn execute(action: Action, cancelled: &AtomicBool) -> Result<Output, String> {
    match action {
        Action::Remotes(protocol) => {
            let mut cmd = protocol.command("listremotes");
            cmd.arg("--json");
            let output = run(cmd, cancelled, true)?;
            let remotes: Vec<Remote> = serde_json::from_slice(&output)
                .map_err(|_| "Could not read the configured rclone remotes.")?;
            let mut names: Vec<_> = remotes
                .into_iter()
                .filter(|remote| {
                    Some(remote.backend.as_str()) == protocol.backend() && valid_name(&remote.name)
                })
                .map(|remote| remote.name)
                .collect();
            names.sort_unstable();
            Ok(Output::Remotes(names))
        }
        Action::Browse {
            protocol,
            endpoint,
            path,
        } => {
            let remote = remote_path(protocol, &endpoint, &path, false)?;
            if protocol == Protocol::Nfs {
                let mut cmd = helper("nfs-ls");
                cmd.arg(remote);
                let bytes = run(cmd, cancelled, true)?;
                return Ok(Output::Listing(
                    String::from_utf8_lossy(&bytes).into_owned(),
                ));
            }
            if protocol.backend().is_none() {
                return Err("This protocol does not support browsing.".into());
            }
            let mut cmd = protocol.command("lsjson");
            cmd.args(["--no-modtime", "--no-mimetype", "--", &remote]);
            let bytes = run(cmd, cancelled, true)?;
            let mut entries: Vec<Entry> = serde_json::from_slice(&bytes)
                .map_err(|_| "Could not read the remote directory.")?;
            entries.retain(|entry| {
                !entry.name.is_empty()
                    && !matches!(entry.name.as_str(), "." | "..")
                    && !entry.name.contains('/')
                    && !entry.name.chars().any(char::is_control)
            });
            entries
                .sort_unstable_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.cmp(&b.name)));
            Ok(Output::Entries(entries))
        }
        Action::Transfer {
            protocol,
            endpoint,
            remote,
            local,
            upload,
        } => {
            if remote.trim_matches('/').is_empty() || remote.ends_with('/') {
                return Err("Enter a remote file path.".into());
            }
            let remote = remote_path(protocol, &endpoint, &remote, true)?;
            if !local.is_absolute() {
                return Err("Select an absolute local file path.".into());
            }
            let staging = if upload {
                if !local.is_file() {
                    return Err("Select a local file to upload.".into());
                }
                None
            } else {
                if !matches!(std::fs::symlink_metadata(&local), Err(e) if e.kind() == io::ErrorKind::NotFound)
                {
                    return Err("Choose a local file name that does not exist.".into());
                }
                let parent = local.parent().ok_or("Select a local file path.")?;
                Some(
                    tempfile::tempdir_in(parent)
                        .map_err(|_| "Could not prepare the download in the selected folder.")?,
                )
            };
            let transfer_path = staging.as_ref().map(|dir| dir.path().join("download"));
            let source = transfer_path.as_deref().unwrap_or(&local);
            let mut cmd = match protocol {
                Protocol::Scp => {
                    let mut cmd = helper("scp");
                    cmd.args(["-O", "-B", "-oStrictHostKeyChecking=yes", "--"]);
                    cmd
                }
                Protocol::Nfs => helper("nfs-cp"),
                _ => {
                    let mut cmd = protocol.command("copyto");
                    cmd.arg("--");
                    cmd
                }
            };
            if upload {
                cmd.arg(source).arg(&remote);
            } else {
                cmd.arg(&remote).arg(source);
            }
            run(cmd, cancelled, false)?;
            if !upload {
                if !std::fs::symlink_metadata(source).is_ok_and(|meta| meta.is_file()) {
                    return Err("The download did not produce a file.".into());
                }
                std::fs::hard_link(source, &local)
                    .map_err(|_| "Could not save the download. Check for an existing file or choose a filesystem that supports hard links.")?;
            }
            Ok(Output::Transferred)
        }
    }
}
