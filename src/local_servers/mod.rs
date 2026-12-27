mod files;
mod ftp;
mod nfs;
mod ssh;
mod telnet;
mod vnc;

use anyhow::{ensure, Context, Result};
use std::{
    net::Ipv4Addr,
    path::PathBuf,
    sync::{mpsc, Arc},
    thread,
    time::Duration,
};
use tokio::{
    net::TcpListener,
    sync::{oneshot, Semaphore},
};
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Protocol {
    Sftp,
    Ssh,
    Http,
    Tftp,
    Vnc,
    Nfs,
    Ftp,
    Telnet,
}
impl Protocol {
    pub fn label(self) -> &'static str {
        match self {
            Self::Sftp => "SFTP",
            Self::Ssh => "SSH shell",
            Self::Http => "HTTP",
            Self::Tftp => "TFTP",
            Self::Vnc => "VNC",
            Self::Nfs => "NFSv3",
            Self::Ftp => "FTP",
            Self::Telnet => "Telnet",
        }
    }
    pub fn port(self) -> u16 {
        match self {
            Self::Sftp => 2022,
            Self::Ssh => 2222,
            Self::Http => 8080,
            Self::Tftp => 6969,
            Self::Vnc => 5900,
            Self::Nfs => 2049,
            Self::Ftp => 2121,
            Self::Telnet => 2323,
        }
    }
    pub fn folder(self) -> bool {
        matches!(self, Self::Sftp | Self::Http | Self::Tftp | Self::Nfs | Self::Ftp)
    }
    pub fn allows_lan(self) -> bool {
        matches!(self, Self::Ftp | Self::Sftp | Self::Ssh)
    }
}

pub struct Config {
    pub protocol: Protocol,
    pub port: u16,
    pub lan_address: Option<Ipv4Addr>,
    pub folder: Option<PathBuf>,
    pub host_key: Option<PathBuf>,
    pub host_passphrase: Zeroizing<String>,
    pub client_key: Option<PathBuf>,
    pub uploads: bool,
    pub browse: bool,
    pub display: Option<u32>,
    pub vnc_control: bool,
    pub password: Zeroizing<String>,
}
pub struct SshFingerprints {
    pub host: String,
    pub authorized_client: String,
}

pub struct Service {
    stop: Option<oneshot::Sender<()>>,
    pub events: mpsc::Receiver<Result<Option<SshFingerprints>, String>>,
    worker: Option<thread::JoinHandle<()>>,
}
impl Service {
    pub fn start(config: Config) -> Result<Self> {
        ensure!(config.port != 0, "Choose a port between 1 and 65535.");
        if let Some(address) = config.lan_address {
            ensure!(config.protocol.allows_lan(), "This protocol is available on loopback only.");
            ensure!(
                address.is_private() || address.is_link_local(),
                "Enter a private or link-local IPv4 address assigned to this computer."
            );
        }
        if config.vnc_control {
            ensure!(
                config.protocol == Protocol::Vnc && config.lan_address.is_none(),
                "VNC desktop control requires a loopback listener."
            );
            vnc::check_control_permission()?;
        }
        if matches!(config.protocol, Protocol::Ftp | Protocol::Telnet) {
            ensure!(
                (12..=128).contains(&config.password.len())
                    && config.password.bytes().all(|b| b.is_ascii_graphic()),
                "Enter a password of 12 to 128 printable ASCII characters without spaces."
            );
        }
        let (stop, stopped) = oneshot::channel();
        let (tx, events) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("local-server".into())
            .spawn(move || {
                let result = (|| -> Result<()> {
                    let rt = tokio::runtime::Builder::new_multi_thread()
                        .worker_threads(2)
                        .enable_all()
                        .build()?;
                    rt.block_on(async {
                        tokio::select! {biased;_=stopped=>Ok(()),r=serve(config,&tx)=>r}
                    })?;
                    rt.shutdown_timeout(Duration::from_secs(2));
                    Ok(())
                })();
                if let Err(e) = result {
                    let _ = tx.send(Err(e.to_string()));
                }
            })?;
        Ok(Self {
            stop: Some(stop),
            events,
            worker: Some(worker),
        })
    }
}
impl Drop for Service {
    fn drop(&mut self) {
        if let Some(tx) = self.stop.take() {
            let _ = tx.send(());
        }
        if let Some(t) = self.worker.take() {
            let _ = t.join();
        }
    }
}

async fn serve(
    mut config: Config,
    status: &mpsc::Sender<Result<Option<SshFingerprints>, String>>,
) -> Result<()> {
    let addr = (config.lan_address.unwrap_or(Ipv4Addr::LOCALHOST), config.port);
    let share = if config.protocol.folder() {
        Some(files::Share::new(
            config
                .folder
                .as_deref()
                .context("Select a folder to share.")?,
        )?)
    } else {
        None
    };
    if config.protocol == Protocol::Nfs {
        use nfsserve::tcp::{NFSTcp, NFSTcpListener};
        let server = NFSTcpListener::bind(
            &format!("{}:{}", addr.0, addr.1),
            nfs::Export::new(share.unwrap()),
        )
        .await?;
        let _ = status.send(Ok(None));
        return Ok(server.handle_forever().await?);
    }
    if config.protocol == Protocol::Tftp {
        let socket = tokio::net::UdpSocket::bind(addr).await?;
        let _ = status.send(Ok(None));
        return files::tftp(socket, share.unwrap(), config.uploads).await;
    }
    let (ssh, fingerprints) = if matches!(config.protocol, Protocol::Ssh | Protocol::Sftp) {
        let (server, fingerprints) = ssh::Server::new(&mut config, share.clone())?;
        (Some(server), Some(fingerprints))
    } else {
        (None, None)
    };
    let display = if config.protocol == Protocol::Vnc {
        ensure!(
            config.password.len() == 8 && config.password.bytes().all(|b| b.is_ascii_graphic()),
            "VNC requires exactly eight printable ASCII password characters."
        );
        Some(vnc::display_id(config.display)?)
    } else {
        None
    };
    let password = Arc::new(config.password);
    let listener = TcpListener::bind(addr).await?;
    let limit = Arc::new(Semaphore::new(if config.protocol == Protocol::Vnc {
        1
    } else {
        8
    }));
    let _ = status.send(Ok(fingerprints));
    loop {
        let (stream, _) = listener.accept().await?;
        let Ok(permit) = limit.clone().try_acquire_owned() else {
            continue;
        };
        let (ssh, share, password) = (ssh.clone(), share.clone(), password.clone());
        tokio::spawn(async move {
            let _permit = permit;
            match config.protocol {
                Protocol::Http => {
                    let _ = files::http(stream, &share.unwrap(), addr.1, config.browse).await;
                }
                Protocol::Vnc => {
                    if vnc::session(
                        stream,
                        &password,
                        display.expect("VNC display"),
                        config.vnc_control,
                    )
                        .await
                        .is_err()
                    {
                        tokio::time::sleep(Duration::from_secs(1)).await;
                    }
                }
                Protocol::Ftp => {
                    let _ = ftp::session(stream, &share.unwrap(), &password).await;
                }
                Protocol::Telnet => {
                    let _ = telnet::session(stream, &password).await;
                }
                Protocol::Sftp | Protocol::Ssh => {
                    let _ = ssh.unwrap().serve(stream).await;
                }
                _ => {}
            }
        });
    }
}

fn password_matches(expected: &str, supplied: &[u8]) -> bool {
    bool::from(expected.as_bytes().ct_eq(supplied))
}
