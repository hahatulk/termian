//! Byte streams behind terminal tabs: a local shell (PTY) or an SSH shell.
//! SSH login questions (unknown host key, password, keyboard-interactive)
//! arrive as `SessionEvent::Login` and are answered with `Session::answer`,
//! so the UI can show them on the connection screen.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use futures::channel::mpsc::{unbounded, UnboundedReceiver, UnboundedSender};
use futures::future::BoxFuture;
use futures::{SinkExt, StreamExt};
use futures::channel::mpsc::{Receiver, Sender};
use russh::client::{self, Handle, KeyboardInteractiveAuthResponse};
use russh::keys::{
    load_secret_key, HashAlg, PrivateKeyWithHashAlg, PublicKey,
    PublicKeyOrCertificate,
};
use russh::ChannelMsg;
use tokio::sync::Mutex;

use crate::login::{Answer, HostKeyDecision, HostKeyInfo, LoginEvent, Stage};

pub(crate) mod route;
mod tcp;
mod tasks;
pub use tasks::{Execution,TaskResult};
pub use tcp::tcp;
#[cfg(not(target_os = "android"))]
mod openssh;
#[cfg(not(target_os = "android"))]
pub use openssh::{openssh, openssh_available};
pub use route::SshRoute;

#[derive(Debug, PartialEq)]
pub enum SessionEvent {
    Output(Vec<u8>),
    /// SSH login progress and questions; the shell output follows `Stage::Ready`.
    Login(LoginEvent),
    /// The session ended; `Some` carries the reason when it failed.
    Closed(Option<String>),
    /// «Detect OS» found the host's system (`debian`, `ubuntu`, ...).
    Os(String),
    /// Existing shell history, oldest first; never terminal output.
    History(Vec<String>),
}

#[derive(Default)]
pub(crate) struct ServerState {
    #[cfg(not(target_os = "android"))]
    vpn: std::sync::OnceLock<crate::vpn::Lease>,
    version: std::sync::Mutex<Option<String>>,
    pub routes: std::sync::Mutex<std::collections::HashMap<u32, (String, u16)>>,
}
pub(crate) type ChannelTask = Box<dyn FnOnce(Arc<Handle<Verifier>>,Arc<ServerState>)->BoxFuture<'static,()> + Send>;
#[derive(Clone)]
pub struct Channels(Arc<dyn Fn(ChannelTask) + Send + Sync>);
impl Channels {
    pub(crate) fn new(send: impl Fn(ChannelTask) + Send + Sync + 'static) -> Self {
        Self(Arc::new(send))
    }
    pub(crate) fn spawn(&self, task: ChannelTask) {
        (self.0)(task)
    }
}

enum Input {
    Channel(ChannelTask),
    Recover(crate::assistant::report::Recovery, futures::channel::oneshot::Sender<bool>),
    Report(futures::channel::oneshot::Sender<Option<crate::assistant::report::Report>>),
    Cpu(futures::channel::oneshot::Sender<Option<u8>>),
    Data { bytes: Vec<u8>, raw: bool },
    Answer(Answer),
    Explorer(crate::remote_fs::explorer::Task),
    Files(crate::remote_fs::Attachment),
    Browse(Option<String>, futures::channel::oneshot::Sender<crate::remote_fs::FolderListing>),
    TextFile(String, crate::editor_file::Request, futures::channel::oneshot::Sender<crate::editor_file::Reply>),
    Resize(u16, u16),
    Close,
}

#[derive(Default, Debug)]
pub struct Traffic {
    sent: std::sync::atomic::AtomicU64,
    received: std::sync::atomic::AtomicU64,
}
impl Traffic {
    pub fn bytes(&self) -> (u64, u64) {
        use std::sync::atomic::Ordering::Relaxed;
        (self.sent.load(Relaxed), self.received.load(Relaxed))
    }
}
/// A running session. Dropping it closes the connection.
pub struct Session {
    counters: Arc<Traffic>,
    username: Arc<std::sync::OnceLock<String>>,
    input: UnboundedSender<Input>,
    events: Option<Receiver<SessionEvent>>,
    server_child: Option<ServerChild>,
    #[cfg(not(target_os = "android"))]
    local_vpn: Option<crate::vpn::Lease>,
}

type SharedChild = std::sync::Arc<std::sync::Mutex<Box<dyn portable_pty::Child + Send + Sync>>>;

struct ServerChild(SharedChild);

impl Drop for ServerChild {
    fn drop(&mut self) {
        let mut child = self.0.lock().unwrap();
        if matches!(child.try_wait(), Ok(None)) {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Session {
    #[cfg(not(target_os = "android"))]
    pub fn local_vpn_name(&self) -> Option<&str> {
        self.local_vpn.as_ref().map(crate::vpn::Lease::name)
    }

    #[cfg(not(target_os = "android"))]
    pub fn release_local_vpn(&mut self) {
        self.local_vpn.take();
    }

    pub fn channels(&self) -> Channels {
        let input = self.input.clone();
        Channels::new(move |task| {
            let _ = input.unbounded_send(Input::Channel(task));
        })
    }
    pub fn username(&self) -> Option<&str> {
        self.username.get().map(String::as_str)
    }
    pub fn traffic(&self) -> (u64, u64) {
        self.counters.bytes()
    }
    pub fn recover(&self, step: crate::assistant::report::Recovery) -> futures::channel::oneshot::Receiver<bool> {
        let (reply, result) = futures::channel::oneshot::channel();
        let _ = self.input.unbounded_send(Input::Recover(step, reply));
        result
    }

    pub fn assistant_report(&self) -> futures::channel::oneshot::Receiver<Option<crate::assistant::report::Report>> {
        let (reply, result) = futures::channel::oneshot::channel();
        let _ = self.input.unbounded_send(Input::Report(reply));
        result
    }

    pub fn cpu_usage(&self) -> futures::channel::oneshot::Receiver<Option<u8>> {
        let (reply, result) = futures::channel::oneshot::channel();
        let _ = self.input.unbounded_send(Input::Cpu(reply));
        result
    }

    pub fn files(&self) -> crate::remote_fs::RemoteFs {
        let (remote, attachment) = crate::remote_fs::RemoteFs::attached();
        let _ = self.input.unbounded_send(Input::Files(attachment));
        remote
    }

    pub fn explore(&self, action: crate::remote_fs::explorer::Action) -> UnboundedReceiver<crate::remote_fs::explorer::Event> {
        let (events, rx) = unbounded();
        let _ = self.input.unbounded_send(Input::Explorer(crate::remote_fs::explorer::Task { action, events }));
        rx
    }

    pub fn browse(&self, path: Option<String>) -> futures::channel::oneshot::Receiver<crate::remote_fs::FolderListing> {
        let (reply, result) = futures::channel::oneshot::channel();
        let _ = self.input.unbounded_send(Input::Browse(path, reply));
        result
    }

    pub fn text_file(&self, path: String, save: Option<(String, String)>) -> futures::channel::oneshot::Receiver<crate::editor_file::Reply> {
        let (reply, result) = futures::channel::oneshot::channel();
        let request = crate::editor_file::Request { access: crate::editor_file::Access::User, save };
        let _ = self.input.unbounded_send(Input::TextFile(path, request, reply));
        result
    }

    pub fn editor_file(&self, path: String) -> impl Fn(crate::editor_file::Request) -> crate::editor_file::Reply + Send + 'static {
        let input = self.input.clone();
        move |request| {
            let offline = || "The original SSH connection is closed.".to_string();
            let (reply, result) = futures::channel::oneshot::channel();
            input.unbounded_send(Input::TextFile(path.clone(), request, reply)).map_err(|_| offline())?;
            futures::executor::block_on(result).map_err(|_| offline())?
        }
    }

    pub fn write(&self, bytes: &[u8]) {
        let _ = self.input.unbounded_send(Input::Data { bytes: bytes.to_vec(), raw: false });
    }

    pub fn run_command(&self, command: &str) {
        self.write(&crate::terminal::paste_bytes(command, false));
        self.write(b"\r");
    }

    pub fn write_raw(&self, bytes: Vec<u8>) {
        let _ = self.input.unbounded_send(Input::Data { bytes, raw: true });
    }

    /// Answers the pending login question.
    pub fn answer(&self, answer: Answer) {
        let _ = self.input.unbounded_send(Input::Answer(answer));
    }

    /// Session output; can be taken once.
    pub fn take_events(&mut self) -> Option<Receiver<SessionEvent>> {
        self.events.take()
    }

    pub fn resize(&self, columns: u16, rows: u16) {
        let _ = self.input.unbounded_send(Input::Resize(columns.max(1), rows.max(1)));
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.input.unbounded_send(Input::Close);
    }
}

#[derive(Clone)]
struct EventTx(Sender<SessionEvent>);

impl EventTx {
    fn send(&self, event: SessionEvent) -> Result<(), futures::channel::mpsc::SendError> {
        futures::executor::block_on(self.0.clone().send(event))
    }
}

fn channels() -> (UnboundedSender<Input>, UnboundedReceiver<Input>, EventTx, Session) {
    let (input, input_rx) = unbounded();
    let (events_tx, events) = futures::channel::mpsc::channel(32);
    (
        input.clone(),
        input_rx,
        EventTx(events_tx),
        Session {
            counters: Default::default(), username: Default::default(), input, events: Some(events), server_child: None,
            #[cfg(not(target_os = "android"))]
            local_vpn: None,
        },
    )
}

/// A finished session's output, replayed read-only (Logs).
pub fn replay(data: Vec<u8>) -> Session {
    let (_, _, events, session) = channels();
    let _ = events.send(SessionEvent::Output(data));
    session
}

// ------------------------------------------------------------------ local --

/// Starts the user's login shell, or `shell` («Local Terminal Path»), with
/// `term` as `TERM`.
pub fn local_shell(shell: Option<&str>, term: &str, columns: u16, rows: u16, import_history: bool) -> Result<Session, String> {
    let mut command = match shell.filter(|s| !s.trim().is_empty()) {
        Some(shell) => {
            let mut command = portable_pty::CommandBuilder::new(shell.trim());
            if !cfg!(windows) {
                command.arg("-l"); // a login shell, as the default program is
            }
            if let Some(home) = dirs::home_dir() {
                command.cwd(home);
            }
            command
        }
        None => portable_pty::CommandBuilder::new_default_prog(),
    };
    command.env("TERM", term);
    #[cfg(unix)]
    let history_shell = import_history.then(|| shell.filter(|s| !s.trim().is_empty()).map(|s| s.trim().to_owned()).unwrap_or_else(|| command.get_shell()));
    #[cfg(not(unix))]
    let history_shell = { let _ = import_history; None };
    #[cfg(not(target_os = "android"))]
    {
        let vpn = crate::vpn::terminal::attach(&mut command)?;
        let mut session = local_command_with_history(command, columns, rows, history_shell, false)?;
        session.local_vpn = vpn;
        Ok(session)
    }
    #[cfg(target_os = "android")]
    local_command_with_history(command, columns, rows, history_shell, false)
}

pub fn local_command(command: portable_pty::CommandBuilder, columns: u16, rows: u16) -> Result<Session, String> {
    local_command_with_history(command, columns, rows, None, false)
}

#[cfg(not(target_os = "android"))]
pub(crate) fn server_shell(columns: u16, rows: u16) -> Result<Session, String> {
    local_command_with_history(portable_pty::CommandBuilder::new_default_prog(), columns, rows, None, true)
}

fn local_command_with_history(command: portable_pty::CommandBuilder, columns: u16, rows: u16, history_shell: Option<String>, server: bool) -> Result<Session, String> {
    use portable_pty::{native_pty_system, PtySize};
    let size = |cols: u16, rows: u16| PtySize { rows, cols, pixel_width: 0, pixel_height: 0 };
    let pair = native_pty_system().openpty(size(columns, rows)).map_err(|e| e.to_string())?;
    let mut command = command;
    if command.get_env("TERM").is_none() {
        command.env("TERM", "xterm-256color");
    }
    let mut child = Some(pair.slave.spawn_command(command).map_err(|e| e.to_string())?);
    let server_child = server.then(|| std::sync::Arc::new(std::sync::Mutex::new(child.take().unwrap())));
    let guard = server_child.clone().map(ServerChild);
    drop(pair.slave);
    let mut reader = pair.master.try_clone_reader().map_err(|e| e.to_string())?;
    let mut writer = pair.master.take_writer().map_err(|e| e.to_string())?;
    let (_, input_rx, events_tx, mut session) = channels();
    session.server_child = guard;
    if let Some(path) = history_shell {
        let events = events_tx.clone();
        std::thread::spawn(move || {
            if let Some(commands) = crate::shell_history::local(&path) {
                let _ = events.send(SessionEvent::History(commands));
            }
        });
    }

    std::thread::spawn(move || {
        let mut buffer = [0u8; 8192];
        loop {
            match reader.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if events_tx.send(SessionEvent::Output(buffer[..n].to_vec())).is_err() {
                        break;
                    }
                }
            }
        }
        let status = if let Some(child) = server_child {
            loop {
                match child.lock().unwrap().try_wait() {
                    Ok(None) => {}
                    result => break result.ok().flatten(),
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        } else {
            child.unwrap().wait().ok()
        };
        let reason = status.filter(|s| !s.success()).map(|s| format!("Process exited with code {}", s.exit_code()));
        let _ = events_tx.send(SessionEvent::Closed(reason));
    });

    let master = pair.master;
    std::thread::spawn(move || {
        for input in futures::executor::block_on_stream(input_rx) {
            match input {
                Input::Data { bytes, .. } => {
                    if writer.write_all(&bytes).and_then(|_| writer.flush()).is_err() {
                        break;
                    }
                }
                Input::Resize(cols, rows) => {
                    let _ = master.resize(size(cols, rows));
                }
                Input::Answer(_)
                | Input::TextFile(..)
                | Input::Browse(..)
                | Input::Explorer(..)
                | Input::Files(..)
                | Input::Cpu(_)
                | Input::Report(_)
                | Input::Recover(..)
                | Input::Channel(_) => {}
                Input::Close => break,
            }
        }
        // Dropping the master hangs up the shell.
    });
    Ok(session)
}

// ----------------------------------------------------------------- serial --

/// Translates a serial line in a legacy charset: device bytes to UTF-8 for
/// the terminal (keeping a split character for the next read), keys back.
pub struct Charset {
    encoding: &'static encoding_rs::Encoding,
    decoder: encoding_rs::Decoder,
}

impl Charset {
    pub fn new(encoding: &'static encoding_rs::Encoding) -> Self {
        Self { encoding, decoder: encoding.new_decoder_without_bom_handling() }
    }

    pub fn decode(&mut self, bytes: &[u8]) -> Vec<u8> {
        if self.encoding == encoding_rs::UTF_8 {
            return bytes.to_vec();
        }
        let mut text = String::with_capacity(bytes.len() * 3);
        let _ = self.decoder.decode_to_string(bytes, &mut text, false);
        text.into_bytes()
    }

    pub fn encode(&self, bytes: &[u8]) -> Vec<u8> {
        if self.encoding == encoding_rs::UTF_8 {
            return bytes.to_vec();
        }
        self.encoding.encode(&String::from_utf8_lossy(bytes)).0.into_owned()
    }
}

/// Opens a listed serial port with the legacy settings (raw mode, 140 ms
/// reads, 2 s writes). Only ports the system lists can be opened.
pub fn serial(options: &crate::serial::SerialOptions) -> Result<Session, String> {
    use crate::serial::{FlowControl, Parity};
    options.validate()?;
    if !crate::serial::list_ports().contains(&options.path) {
        return Err(crate::language::text("Serial port is not connected or was not found by the operating system").into());
    }
    let invalid = |e: String| std::io::Error::new(std::io::ErrorKind::InvalidInput, e);
    let mut port = serial2::SerialPort::open(&options.path, |mut settings: serial2::Settings| {
        settings.set_raw();
        settings.set_baud_rate(options.baud_rate)?;
        settings.set_char_size(serial2::CharSize::try_from(options.data_bits).map_err(|e| invalid(e.to_string()))?);
        settings.set_stop_bits(serial2::StopBits::try_from(options.stop_bits).map_err(|e| invalid(e.to_string()))?);
        settings.set_parity(match options.parity {
            Parity::None => serial2::Parity::None,
            Parity::Odd => serial2::Parity::Odd,
            Parity::Even => serial2::Parity::Even,
        });
        settings.set_flow_control(match options.flow_control {
            FlowControl::RtsCts => serial2::FlowControl::RtsCts,
            FlowControl::XonXoff => serial2::FlowControl::XonXoff,
            FlowControl::None | FlowControl::DsrDtr => serial2::FlowControl::None,
        });
        Ok(settings)
    })
    .map_err(|e| ui_format!("Unable to open serial port {}: {e}", "Не удалось открыть последовательный порт {}: {e}", options.path, e = e))?;
    port.set_read_timeout(std::time::Duration::from_millis(140)).map_err(|e| e.to_string())?;
    port.set_write_timeout(std::time::Duration::from_secs(2)).map_err(|e| e.to_string())?;
    let encoding = crate::serial::encoding(&options.charset).ok_or("unsupported charset")?;
    let port = std::sync::Arc::new(port);
    let (_, input_rx, events_tx, session) = channels();
    let closed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));

    let (reader, stop) = (port.clone(), closed.clone());
    std::thread::spawn(move || {
        let mut charset = Charset::new(encoding);
        let mut buffer = [0u8; 4096];
        let reason = loop {
            if stop.load(std::sync::atomic::Ordering::Relaxed) {
                break None;
            }
            match reader.read(&mut buffer) {
                Ok(0) => continue,
                Ok(n) => {
                    if events_tx.send(SessionEvent::Output(charset.decode(&buffer[..n]))).is_err() {
                        break None;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::TimedOut || e.kind() == std::io::ErrorKind::WouldBlock => continue,
                Err(e) => break Some(format!("Connection closed with error: {e}")),
            }
        };
        let _ = events_tx.send(SessionEvent::Closed(reason));
    });
    std::thread::spawn(move || {
        let charset = Charset::new(encoding);
        for input in futures::executor::block_on_stream(input_rx) {
            match input {
                Input::Data { bytes, raw } => {
                    let bytes = if raw { bytes } else { charset.encode(&bytes) };
                    if port.write_all(&bytes).is_err() {
                        break;
                    }
                }
                Input::Close => break,
                Input::Resize(..)
                | Input::Answer(_)
                | Input::TextFile(..)
                | Input::Browse(..)
                | Input::Explorer(..)
                | Input::Files(..)
                | Input::Cpu(_)
                | Input::Report(_)
                | Input::Recover(..)
                | Input::Channel(_) => {}
            }
        }
        closed.store(true, std::sync::atomic::Ordering::Relaxed);
    });
    Ok(session)
}

// -------------------------------------------------------------------- ssh --

#[derive(Clone, Debug, PartialEq)]
pub struct SshTarget {
    pub host: String,
    pub port: u16,
    /// Asked for in the terminal when missing.
    pub username: Option<String>,
    /// Trusted host keys; new keys are added after the user confirms.
    pub known_hosts: PathBuf,
    /// Private key files to offer, in order; missing files are skipped.
    pub identity_files: Vec<PathBuf>,
    /// Saved password, tried once before asking.
    pub password: Option<String>,
    /// Private key from the Keychain (and its passphrase), offered first.
    pub key: Option<LoginKey>,
    pub options: SshOptions,
}

/// A Keychain key as SSH login offers it: with its certificate, when it has one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoginKey {
    pub private_key: String,
    pub passphrase: Option<String>,
    pub certificate: Option<String>,
}

impl LoginKey {
    pub fn new(private_key: impl Into<String>, passphrase: Option<String>) -> Self {
        Self { private_key: private_key.into(), passphrase, certificate: None }
    }

    /// `None` for a key without its private part.
    pub fn from_vault(key: &crate::vault::SshKey) -> Option<Self> {
        Some(Self { certificate: key.certificate.clone(), ..Self::new(key.private_key.clone()?, key.passphrase.clone()) })
    }
}

/// Settings → Terminal values a connection uses.
#[derive(Clone, Debug, PartialEq)]
pub struct SshOptions {
    pub vpn: Option<uuid::Uuid>,
    pub gateway: Option<Result<Box<SshTarget>, String>>,
    pub tmux: Option<String>,
    /// «Terminal emulation type», sent with the PTY request.
    pub term: String,
    /// «Keepalive Interval» in seconds; 0 sends none, as in legacy.
    pub keepalive: u32,
    /// «Post-Quantum Key Exchange»: offer `mlkem768x25519-sha256` first.
    pub pqc_kex: bool,
    /// «Detect OS»: find the system of a saved host that has none yet.
    pub detect_os: bool,
    /// «Import shell history»: read existing bash/zsh/fish history after login.
    pub import_history: bool,
    /// «Verbose (-v)» on the failed connection screen: `debug1:` lines in the log.
    pub verbose: bool,
    /// The host's «Environment Variable» list, sent before the shell starts.
    pub env: Vec<(String, String)>,
    /// The host's «Agent Forwarding»: the server may use the local SSH agent.
    pub agent_forwarding: bool,
    /// The host's charset; `None` is UTF-8.
    pub charset: Option<String>,
    pub route: SshRoute,
}

impl Default for SshOptions {
    fn default() -> Self {
        Self {
            vpn: None,
            gateway: None,
            tmux: None,
            term: "xterm-256color".into(),
            keepalive: crate::terminal_settings::TerminalSettings::default().keep_alive,
            pqc_kex: true,
            detect_os: false,
            import_history: false,
            verbose: false,
            env: Vec::new(),
            agent_forwarding: false,
            charset: None,
            route: SshRoute::default(),
        }
    }
}

impl SshOptions {
    pub fn from_vault(vault: &crate::vault::Vault) -> Self {
        let terminal = &vault.terminal;
        Self { term: terminal.emulation().to_owned(), keepalive: terminal.keep_alive, pqc_kex: terminal.pqc_kex, detect_os: false, import_history: terminal.shell_history_import, verbose: false, ..Self::default() }
    }

    /// Key exchanges to offer: russh's order, without the hybrid
    /// post-quantum one when it is turned off.
    pub fn kex(&self) -> Vec<russh::kex::Name> {
        russh::Preferred::default().kex.iter().copied().filter(|name| self.pqc_kex || *name != russh::kex::MLKEM768X25519_SHA256).collect()
    }

    fn config(&self) -> client::Config {
        let keepalive = (self.keepalive > 0).then(|| Duration::from_secs(self.keepalive as u64));
        client::Config {
            keepalive_interval: keepalive,
            keepalive_max: 3,
            preferred: russh::Preferred { kex: self.kex().into(), ..russh::Preferred::default() },
            ..Default::default()
        }
    }
}

impl SshTarget {
    /// Port 22, the user's default OpenSSH keys, and the native client's known_hosts.
    pub fn new(host: &str, username: Option<String>) -> Self {
        let home = dirs::home_dir().unwrap_or_default();
        let bracketed = host.strip_prefix('[').and_then(|s| s.split_once(']')).and_then(|(ip, suffix)| {
            ip.parse::<std::net::Ipv6Addr>().ok()?;
            let port = if suffix.is_empty() { 22 } else { suffix.strip_prefix(':')?.parse().ok()? };
            Some((ip.to_owned(), port))
        });
        let (host, port) = bracketed.unwrap_or_else(|| match host.rsplit_once(':') {
            Some((h, p)) if !h.contains(':') && p.parse::<u16>().is_ok() => (h.to_owned(), p.parse().unwrap()),
            _ => (host.to_owned(), 22),
        });
        Self {
            host,
            port,
            username,
            known_hosts: crate::known_hosts::default_path(),
            identity_files: ["id_ed25519", "id_ecdsa", "id_rsa"].iter().map(|f| home.join(".ssh").join(f)).collect(),
            password: None,
            key: None,
            options: SshOptions::default(),
        }
    }
}

impl SshTarget {
    /// A saved host: its address and port, user and saved password.
    /// A saved host with the credentials it logs in with (its identity's, if set).
    pub fn for_host(host: &crate::vault::Host, vault: &crate::vault::Vault) -> Self {
        let (username, password, key) = vault.credentials(host);
        let mut target = Self {
            password,
            key: key.and_then(LoginKey::from_vault),
            ..Self::new(&host.address, username)
        };
        if let Some(port) = host.port { target.port = port; }
        let settings = &host.settings;
        target.options.vpn = settings.vpn;
        if settings.card.tmux {
            target.options.tmux = Some(format!("termian-{}", uuid::Uuid::new_v4().simple()));
        }
        target.options.gateway = if settings.card.gateway_missing {
            Some(Err("Choose a new jump host or clear the missing gateway.".into()))
        } else {
            settings.gateway.map(|id| {
                let hop = vault.host(id).filter(|h| {
                    h.id != host.id && h.settings.desktop.is_none() && h.settings.gateway.is_none()
                        && !h.settings.card.gateway_missing && h.settings.route.jumps.trim().is_empty()
                }).ok_or("Select a directly accessible SSH jump host.")?;
                let mut gateway = Self::for_host(hop, vault);
                gateway.options.tmux = None;
                Ok(Box::new(gateway))
            })
        };
        target.options.env = settings.env.iter().map(|v| (v.name.clone(), v.value.clone())).collect();
        target.options.agent_forwarding = settings.agent_forwarding;
        target.options.charset = settings.charset.clone();
        target.options.route = settings.route.clone();
        if !settings.route.identity_files.is_empty() {
            let home = dirs::home_dir();
            target.identity_files = settings.route.identity_files.iter().filter_map(|file| {
                if let Some(relative) = file.strip_prefix("~/") { Some(home.as_ref()?.join(relative)) }
                else { Some(PathBuf::from(file)) }
            }).filter(|path| path.is_absolute()).collect();
        }
        target
    }
}

/// Parses what a user types into the quick-connect field:
/// `host`, `user@host`, `host:port`, optionally prefixed with `ssh `.
pub fn parse_destination(input: &str) -> Option<SshTarget> {
    let input = input.trim();
    let input = input.strip_prefix("ssh ").map(str::trim).unwrap_or(input);
    if input.is_empty() || input.contains(char::is_whitespace) {
        return None;
    }
    let (user, host) = match input.rsplit_once('@') {
        Some((user, host)) if !user.is_empty() && !host.is_empty() => (Some(user.to_owned()), host),
        Some(_) => return None,
        None => (None, input),
    };
    Some(SshTarget::new(host, user))
}

const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const PASSWORD_ATTEMPTS: usize = 3;

pub fn ssh(target: SshTarget, columns: u16, rows: u16) -> Session {
    let (_, input_rx, events_tx, session) = channels();
    let traffic = session.counters.clone();
    let username = session.username.clone();
    std::thread::spawn(move || {
        let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
            Ok(runtime) => runtime,
            Err(error) => {
                let _ = events_tx.send(SessionEvent::Closed(Some(error.to_string())));
                return;
            }
        };
        let result = runtime.block_on(run_ssh(target, traffic, username, input_rx, events_tx.clone(), (columns, rows)));
        let _ = events_tx.send(SessionEvent::Closed(result.err()));
    });
    session
}

/// Where login questions go; the UI answers them on the connection screen.
pub(crate) trait Prompter: Send {
    fn event(&mut self, event: LoginEvent);
    fn ask<'a>(&'a mut self, prompt: &'a str, echo: bool) -> BoxFuture<'a, Option<String>>;
    fn host_key(&mut self, info: HostKeyInfo) -> BoxFuture<'_, HostKeyDecision>;

    /// Credentials of an identity picked on the Username question, once.
    fn take_identity(&mut self) -> Option<(Option<String>, Option<LoginKey>)> {
        None
    }

    fn log(&mut self, line: String) {
        self.event(LoginEvent::Log(line));
    }
}

pub(crate) type SharedPrompter = Arc<Mutex<dyn Prompter>>;

/// Forwards login events through `emit` and waits for answers on `answers`.
pub(crate) struct EventPrompter<F: FnMut(LoginEvent) + Send> {
    pub emit: F,
    pub answers: UnboundedReceiver<Answer>,
    /// Password and key of an identity picked for the username.
    pub picked: Option<(Option<String>, Option<LoginKey>)>,
}

impl<F: FnMut(LoginEvent) + Send> Prompter for EventPrompter<F> {
    fn event(&mut self, event: LoginEvent) {
        (self.emit)(event);
    }

    fn ask<'a>(&'a mut self, prompt: &'a str, echo: bool) -> BoxFuture<'a, Option<String>> {
        Box::pin(async move {
            (self.emit)(LoginEvent::Prompt { text: prompt.trim().to_owned(), echo });
            match self.answers.next().await {
                Some(Answer::Text(text)) => text,
                Some(Answer::Identity { username, password, key }) => {
                    self.picked = Some((password, key));
                    Some(username)
                }
                _ => None,
            }
        })
    }

    fn take_identity(&mut self) -> Option<(Option<String>, Option<LoginKey>)> {
        self.picked.take()
    }

    fn host_key(&mut self, info: HostKeyInfo) -> BoxFuture<'_, HostKeyDecision> {
        Box::pin(async move {
            (self.emit)(LoginEvent::HostKey(info));
            match self.answers.next().await {
                Some(Answer::HostKey(decision)) => decision,
                _ => HostKeyDecision::Reject,
            }
        })
    }
}

pub(crate) struct Verifier {
    host: String,
    port: u16,
    known_hosts: PathBuf,
    io: SharedPrompter,
    /// Remote port forwarding: where connections the server sends back go.
    pub(crate) forward_to: Option<(String, u16)>,
    /// The server's version line, recorded once a channel opens.
    server_id: Arc<ServerState>,
    _jump: Option<Handle<Verifier>>,
    /// «Agent Forwarding»: agent channels the server opens go to `SSH_AUTH_SOCK`.
    #[cfg(unix)]
    agent: bool,
}

fn key_label(key: &PublicKey) -> String {
    crate::vault::key_kind(key.algorithm().as_str())
}

impl client::Handler for Verifier {
    type Error = russh::Error;

    async fn channel_open_confirmation(&mut self, _: russh::ChannelId, _: u32, _: u32, session: &mut client::Session) -> Result<(), Self::Error> {
        let mut id = self.server_id.version.lock().unwrap();
        if id.is_none() {
            *id = Some(String::from_utf8_lossy(session.remote_sshid()).into_owned());
        }
        Ok(())
    }

    async fn server_channel_open_forwarded_tcpip(
        &mut self,
        channel: russh::Channel<client::Msg>,
        _: &str,
        connected_port: u32,
        _: &str,
        _: u32,
        reply: client::ChannelOpenHandle,
        _: &mut client::Session,
    ) -> Result<(), Self::Error> {
        let Some((host, port)) = self.forward_to.clone().or_else(|| self.server_id.routes.lock().unwrap().get(&connected_port).cloned())
        else {
            reply.reject(russh::ChannelOpenFailure::AdministrativelyProhibited).await;
            return Ok(());
        };
        reply.accept().await;
        tokio::spawn(async move {
            if let Ok(mut local) = tokio::net::TcpStream::connect((host.as_str(), port)).await {
                let mut remote = channel.into_stream();
                let _ = tokio::io::copy_bidirectional(&mut local, &mut remote).await;
            }
        });
        Ok(())
    }

    async fn server_channel_open_agent_forward(&mut self, channel: russh::Channel<client::Msg>, reply: client::ChannelOpenHandle, _: &mut client::Session) -> Result<(), Self::Error> {
        #[cfg(unix)]
        if let Some(socket) = std::env::var_os("SSH_AUTH_SOCK").filter(|_| self.agent) {
            reply.accept().await;
            tokio::spawn(async move {
                if let Ok(mut local) = tokio::net::UnixStream::connect(socket).await {
                    let mut remote = channel.into_stream();
                    let _ = tokio::io::copy_bidirectional(&mut local, &mut remote).await;
                }
            });
            return Ok(());
        }
        // Without a local agent (or on Windows, where it is a named pipe) the request is refused.
        #[cfg(not(unix))]
        let _ = channel;
        reply.reject(russh::ChannelOpenFailure::AdministrativelyProhibited).await;
        Ok(())
    }

    async fn check_server_key(&mut self, server_key: &PublicKeyOrCertificate) -> Result<bool, Self::Error> {
        let key: PublicKey = match server_key {
            PublicKeyOrCertificate::PublicKey { key, .. } => key.clone(),
            PublicKeyOrCertificate::Certificate(certificate) => certificate.public_key().clone().into(),
        };
        let fingerprint = key.fingerprint(HashAlg::Sha256).to_string();
        let info = HostKeyInfo {
            host: self.host.clone(),
            port: self.port,
            algorithm: key_label(&key),
            fingerprint: fingerprint.trim_start_matches("SHA256:").to_owned(),
        };
        let mut io = self.io.lock().await;
        io.event(LoginEvent::Stage(Stage::Verifying));
        io.log(ui_format!("Server host key: {} {fingerprint}", "Ключ сервера: {} {fingerprint}", info.algorithm, fingerprint = fingerprint));
        match crate::known_hosts::check(&self.host, self.port, &key, &self.known_hosts) {
            Ok(crate::known_hosts::Trust::Match) => {
                io.log(crate::language::text("Host key matches a known_hosts entry").into());
                return Ok(true);
            }
            Ok(crate::known_hosts::Trust::Changed(line)) => {
                io.log(ui_format!("Host key differs from known_hosts line {line}", "Ключ хоста отличается от записи в строке {line} файла known_hosts", line = line));
                io.event(LoginEvent::HostKeyChanged(info));
                return Ok(false);
            }
            Ok(crate::known_hosts::Trust::Unknown) => {}
            Err(error) => {
                let message = ui_format!("Cannot read known_hosts: {error}", "Не удалось прочитать known_hosts: {error}", error = error);
                io.log(message.clone());
                return Err(std::io::Error::new(error.kind(), message).into());
            }
        }
        match io.host_key(info).await {
            HostKeyDecision::Reject => Ok(false),
            HostKeyDecision::Once => {
                io.log(crate::language::text("Host key accepted for this session").into());
                Ok(true)
            }
            HostKeyDecision::Save => {
                match crate::known_hosts::learn(&self.host, self.port, &key, &self.known_hosts) {
                    Ok(()) => io.log(ui_format!("Permanently added '{}' to the list of known hosts", "Хост «{}» добавлен в список известных хостов", self.host)),
                    Err(error) => return Err(error.into()),
                }
                Ok(true)
            }
        }
    }
}

async fn run_ssh(
    target: SshTarget,
    traffic: Arc<Traffic>,
    username: Arc<std::sync::OnceLock<String>>,
    mut input: UnboundedReceiver<Input>,
    events: EventTx,
    size: (u16, u16),
) -> Result<(), String> {
    // Answers go to the login; everything else waits for the shell.
    let (answer_tx, answers) = unbounded();
    let (shell_tx, shell_input) = unbounded();
    let latest_size = Arc::new(std::sync::Mutex::new(size));
    let router_size = latest_size.clone();
    tokio::spawn(async move {
        while let Some(item) = input.next().await {
            let sent = match item {
                Input::Answer(answer) => answer_tx.unbounded_send(answer).is_ok(),
                Input::Resize(cols, rows) => {
                    *router_size.lock().unwrap() = (cols, rows);
                    shell_tx.unbounded_send(Input::Resize(cols, rows)).is_ok()
                }
                Input::Close => {
                    let _ = shell_tx.unbounded_send(Input::Close);
                    break;
                }
                other => shell_tx.unbounded_send(other).is_ok(),
            };
            if !sent {
                break;
            }
        }
    });

    let emit_events = events.clone();
    let prompter = Arc::new(Mutex::new(EventPrompter {
        emit: move |event| {
            let _ = emit_events.send(SessionEvent::Login(event));
        },
        answers,
        picked: None,
    }));
    let server_id = Arc::<ServerState>::default();
    let (handle, user) = open(&target, prompter.clone(), None, server_id.clone()).await?;
    let _ = username.set(user);
    let handle = Arc::new(handle);
    let channel = handle.channel_open_session().await.map_err(|e| e.to_string())?;
    let (cols, rows) = *latest_size.lock().unwrap();
    // Servers may refuse variables they do not accept (AcceptEnv); that is not an error.
    for (name, value) in &target.options.env {
        let _ = channel.set_env(false, name.as_str(), value.as_str()).await;
    }
    if target.options.agent_forwarding {
        let _ = channel.agent_forward(false).await;
    }
    channel.request_pty(true, &target.options.term, cols as u32, rows as u32, 0, 0, &[]).await.map_err(|e| e.to_string())?;
    if let Some(name)=&target.options.tmux {
        if !name.bytes().all(|c|c.is_ascii_alphanumeric()||c==b'-'){return Err("Invalid tmux name.".into())}
        channel.exec(true,format!("exec tmux new-session -A -s {name}")).await.map_err(|e|e.to_string())?;
    } else {channel.request_shell(true).await.map_err(|e| e.to_string())?;}
    prompter.lock().await.event(LoginEvent::Stage(Stage::Ready));
    if target.options.detect_os {
        let (handle, events, server_id) = (handle.clone(), events.clone(), server_id.clone());
        tokio::spawn(async move {
            let version = server_id.version.lock().unwrap().clone().unwrap_or_default();
            if let Some(os) = detect_os(&handle, &version).await {
                let _ = events.send(SessionEvent::Os(os.to_owned()));
            }
        });
    }
    let history = target.options.import_history.then(|| {
        let (handle, events) = (handle.clone(), events.clone());
        tokio::spawn(async move {
            if let Some(commands) = read_shell_history(&handle).await {
                let _ = events.send(SessionEvent::History(commands));
            }
        })
    });
    let charset = target.options.charset.as_deref().and_then(crate::serial::encoding).map(Charset::new);
    let result = pump(server_id,traffic,channel, shell_input, events, charset, handle.clone()).await;
    if let Some(history) = history { history.abort(); }
    drop(handle);
    result
}

/// Legacy `osTypesMap`, in its order: the first name found wins.
const OS_TYPES: [(&str, &str); 28] = [
    ("raspbian", "raspbian"),
    ("centos", "centos"),
    ("darwin", "osx"),
    ("ubuntu", "ubuntu"),
    ("openbsd", "openbsd"),
    ("netbsd", "netbsd"),
    ("freebsd", "freebsd"),
    ("suse", "suse"),
    ("fedora", "fedora"),
    ("mageia", "mageia"),
    ("arch", "arch"),
    ("gentoo", "gentoo"),
    ("debian", "debian"),
    ("linux", "linux"),
    ("android", "android"),
    ("mikrotik", "routeros"),
    ("routeros", "routeros"),
    ("redhat", "redhat"),
    ("red", "redhat"),
    ("msys_nt", "windows"),
    ("win", "windows"),
    ("windows", "windows"),
    ("cisco", "cisco"),
    ("gloria-ops-agent", "gloria_ops_agent"),
    ("rocky", "rocky"),
    ("almalinux", "alma"),
    ("alpine", "alpine"),
    ("amazon", "amazon"),
];

const DETECT_OS_SCRIPT: &str = "HISTFILE=; SA_OS_TYPE=\"Linux\" REAL_OS_NAME=`uname` if [ \"$REAL_OS_NAME\" != \"$SA_OS_TYPE\" ] ; then echo `uname` else DISTRIB_ID=\\\"`cat /etc/*release`\\\" echo $DISTRIB_ID; fi; exit; ";
const DETECT_OS_FISH_SCRIPT: &str = "if set name (uname) = \"Linux\"     cat /etc/*release else     uname end ";
const DETECT_ROUTEROS_SCRIPT: &str = ":put [/system resource get platform] ";

/// The system named in the server's version line (`getOsFromSoftwareVersion`).
pub fn os_from_version(version: &str) -> Option<&'static str> {
    let version = version.to_lowercase();
    OS_TYPES.iter().find(|(name, _)| version.contains(name)).map(|(_, os)| *os)
}

/// The system in the detection script's output (`parseOS`): a bare name such
/// as `Darwin`, or `NAME=` of `/etc/os-release`.
pub fn parse_os(output: &str) -> Option<&'static str> {
    let output = output.trim();
    let exact = |name: &str| OS_TYPES.iter().find(|(n, _)| *n == name.to_lowercase()).map(|(_, os)| *os);
    if let Some(os) = exact(output) {
        return Some(os);
    }
    for word in output.replace("Linux\n", "").split_whitespace() {
        let word = word.replace('"', "");
        if let Some(("NAME", name)) = word.split_once('=') {
            if let Some(os) = exact(name) {
                return Some(os);
            }
        }
    }
    output.to_lowercase().contains("msys_nt").then_some("windows")
}

/// The detection script for a login shell (`getDetectOSScriptByShellType`);
/// a shell that cannot `echo` is taken for RouterOS.
fn detect_script(shell: &str) -> &'static str {
    let shell = shell.trim();
    if shell.is_empty() || !shell.contains('/') {
        DETECT_ROUTEROS_SCRIPT
    } else if shell.contains("fish") {
        DETECT_OS_FISH_SCRIPT
    } else {
        DETECT_OS_SCRIPT
    }
}

/// Runs `command` on its own channel. Failed, oversized or timed-out replies
/// are discarded, not forwarded into the terminal or session log.
async fn exec(handle: &Handle<Verifier>, command: &str) -> Option<String> {
    let deadline = tokio::time::Instant::now() + crate::shell_history::TIMEOUT;
    let mut channel = tokio::time::timeout_at(deadline, handle.channel_open_session()).await.ok()?.ok()?;
    let result = tokio::time::timeout_at(deadline, async {
        channel.exec(true, command).await.ok()?;
        let mut output = Vec::new();
        let mut success = false;
        while let Some(message) = channel.wait().await {
            match message {
                ChannelMsg::Data { data } => {
                    if output.len() + data.len() > crate::shell_history::MAX_OUTPUT { return None; }
                    output.extend_from_slice(&data);
                }
                ChannelMsg::ExitStatus { exit_status } => success = exit_status == 0,
                ChannelMsg::ExitSignal { .. } => return None,
                ChannelMsg::Close => break,
                _ => {}
            }
        }
        success.then(|| String::from_utf8(output).ok()).flatten()
    }).await.ok().flatten();
    let _ = tokio::time::timeout(Duration::from_secs(1), channel.close()).await;
    result
}

async fn read_shell_history(handle: &Handle<Verifier>) -> Option<Vec<String>> {
    let path = exec(handle, "echo $SHELL").await?;
    let shell = crate::shell_history::Shell::from_path(&path)?;
    let command = shell.remote_command(&path)?;
    Some(shell.parse(&exec(handle, &command).await?))
}

/// Legacy `getOS`: the version line first, then the script for the login shell.
async fn detect_os(handle: &Handle<Verifier>, version: &str) -> Option<&'static str> {
    if let Some(os) = os_from_version(version) {
        return Some(os);
    }
    let shell = exec(handle, "echo $SHELL").await.unwrap_or_default();
    parse_os(&exec(handle, detect_script(&shell)).await?)
}

/// Opens an authenticated SSH connection, asking `io` whatever login needs.
#[cfg(test)]
pub(crate) async fn connect(target: &SshTarget, io: SharedPrompter) -> Result<Handle<Verifier>, String> {
    connect_with_username(target, io).await.map(|(handle, _)| handle)
}

#[cfg(test)]
pub(crate) async fn connect_with_username(target: &SshTarget, io: SharedPrompter) -> Result<(Handle<Verifier>, String), String> {
    open(target, io, None, Arc::default()).await
}

/// [`connect`] that also accepts connections the server forwards back (remote forwarding).
pub(crate) async fn connect_forwarding(target: &SshTarget, io: SharedPrompter, forward_to: Option<(String, u16)>) -> Result<Handle<Verifier>, String> {
    open(target, io, forward_to, Arc::default()).await.map(|(handle, _)| handle)
}

#[cfg(target_os = "macos")]
async fn connect_macos_tcp<T, F>(
    addresses: impl IntoIterator<Item = std::net::SocketAddr>,
    mut dial: impl FnMut(std::net::SocketAddr) -> F,
    waiting: impl std::future::Future<Output = ()>,
) -> std::io::Result<T>
where
    F: std::future::Future<Output = std::io::Result<T>>,
{
    use std::net::IpAddr;

    let mut waiting = Some(waiting);
    let mut addresses = addresses.into_iter().collect::<Vec<_>>();
    let mut last = std::io::Error::new(
        std::io::ErrorKind::InvalidInput,
        "could not resolve to any addresses",
    );
    loop {
        let mut retry = Vec::new();
        for endpoint in addresses {
            match dial(endpoint).await {
                Ok(stream) => return Ok(stream),
                Err(error) => {
                    if error.raw_os_error() == Some(libc::EHOSTUNREACH)
                        && match endpoint.ip().to_canonical() {
                            IpAddr::V4(ip) => ip.is_private() || ip.is_link_local(),
                            IpAddr::V6(ip) => ip.is_unique_local() || ip.is_unicast_link_local(),
                        }
                    {
                        retry.push(endpoint);
                    }
                    last = error;
                }
            }
        }
        if retry.is_empty() {
            return Err(last);
        }
        if let Some(notify) = waiting.take() {
            notify.await;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
        addresses = retry;
    }
}

pub(crate) async fn open(
    target: &SshTarget,
    io: SharedPrompter,
    forward_to: Option<(String, u16)>,
    server_id: Arc<ServerState>,
) -> Result<(Handle<Verifier>, String), String> {
    let mut jumps = Vec::new();
    if let Some(gateway) = &target.options.gateway {
        let mut hop = *gateway.clone()?;
        hop.known_hosts = target.known_hosts.clone();
        hop.options.keepalive = target.options.keepalive;
        hop.options.pqc_kex = target.options.pqc_kex;
        jumps.push(hop);
    }
    if !target.options.route.jumps.trim().is_empty() {
        for entry in target.options.route.jumps.split(',') {
            let (user, host, port) = route::jump(entry.trim()).ok_or(crate::language::text("Invalid SSH jump host. Use [user@]host[:port]."))?;
            if jumps.len() == route::MAX_JUMPS {
                return Err(crate::language::text("SSH supports at most eight jump hosts.").into());
            }
            let username = user.map(str::to_owned).or_else(|| {
                std::env::var(if cfg!(windows) { "USERNAME" } else { "USER" }).ok()
                    .filter(|user| route::valid_username(user))
            }).ok_or(crate::language::text("Enter a username for the SSH jump host."))?;
            let mut hop = SshTarget::new(host, Some(username));
            hop.port = port;
            hop.known_hosts = target.known_hosts.clone();
            hop.options.keepalive = target.options.keepalive;
            hop.options.pqc_kex = target.options.pqc_kex;
            hop.options.verbose = target.options.verbose;
            jumps.push(hop);
        }
    }
    let mut tunnels = jumps.iter().chain(std::iter::once(target)).filter_map(|t| t.options.vpn);
    if let Some(id) = tunnels.next() {
        #[cfg(target_os = "android")]
        return Err(crate::language::text("This host requires a desktop VPN tunnel.").into());
        #[cfg(not(target_os = "android"))]
        {
            if tunnels.any(|other| other != id) {
                return Err(crate::language::text("Select the same VPN for the host and its SSH gateway.").into());
            }
            let mut prompt = io.lock().await;
            let lease = crate::vpn::acquire_logged(id, |step| prompt.event(LoginEvent::Vpn(step.line))).await?;
            server_id.vpn.set(lease).map_err(|_| crate::language::text("Could not establish the VPN connection."))?;
        }
    }
    let proxy = jumps.first().map(|h|h.options.route.proxy.trim()).filter(|p|!p.is_empty()).unwrap_or(target.options.route.proxy.trim());
    let mut jump = None;
    for hop in &jumps {
        let (handle, _) = open_hop(hop, io.clone(), None, Arc::default(), jump, proxy, &server_id).await?;
        jump = Some(handle);
    }
    open_hop(target, io, forward_to, server_id.clone(), jump, proxy, &server_id).await
}

async fn open_hop(
    target: &SshTarget,
    io: SharedPrompter,
    forward_to: Option<(String, u16)>,
    server_id: Arc<ServerState>,
    jump: Option<Handle<Verifier>>,
    proxy: &str,
    transport: &ServerState,
) -> Result<(Handle<Verifier>, String), String> {
    let address = route::authority(&target.host, target.port);
    {
        let mut io = io.lock().await;
        io.event(LoginEvent::Stage(Stage::Connecting));
        io.log(ui_format!("Connecting to {address}", "Подключение к {address}", address = address));
        if target.options.verbose {
            io.log(format!("debug1: Connecting to host {} port {} using russh", target.host, target.port));
            io.log(format!("debug1: Post-quantum key exchange {}", if target.options.pqc_kex { "offered first" } else { "off" }));
            io.log(format!("debug1: Identity files: {}", target.identity_files.len() + usize::from(target.key.is_some())));
        }
    }
    let connect = async {
        if let Some(jump) = jump.as_ref() {
            let channel = jump.channel_open_direct_tcpip(target.host.as_str(), target.port.into(), "127.0.0.1", 0).await
                .map_err(|error| ui_format!("Jump host could not open a channel to {address}: {error}", "Промежуточный хост не смог открыть канал к {address}: {error}", address = address, error = error))?;
            return Ok::<Box<dyn route::Transport>, String>(Box::new(channel.into_stream()));
        }
        let via = (!proxy.is_empty()).then(|| route::proxy_address(proxy)).transpose().map_err(|e| e.to_string())?;
        let destination = (target.host.as_str(), target.port);
        let (host, port) = via.map_or(destination, |(_, host, port)| (host, port));
        #[cfg(not(target_os = "android"))]
        if let Some(vpn) = transport.vpn.get() {
            let stream = vpn.connect(host, port).await.map_err(|e| e.to_string())?;
            if let Some((kind, _, _)) = via {
                return route::negotiate_proxy(stream, kind, host, None, Some(destination)).await.map_err(|e| e.to_string());
            }
            return Ok(Box::new(stream));
        }
        let stream = {
            #[cfg(target_os = "macos")]
            {
                let addresses = tokio::net::lookup_host((host, port)).await.map_err(|error| error.to_string())?;
                connect_macos_tcp(addresses, tokio::net::TcpStream::connect, async {
                    io.lock().await.log(crate::language::text(
                        "macOS could not reach the local address. If prompted, allow Termian to access the local network. Check System Settings > Privacy & Security > Local Network.",
                    ).to_owned());
                }).await
            }
            #[cfg(not(target_os = "macos"))]
            { tokio::net::TcpStream::connect((host, port)).await }
        }.map_err(|error| error.to_string())?;
        let _ = stream.set_nodelay(true);
        if let Some((kind, _, _)) = via {
            return route::negotiate_proxy(stream, kind, host, None, Some(destination)).await.map_err(|e| e.to_string());
        }
        Ok(Box::new(stream))
    };
    let stream = tokio::time::timeout(CONNECT_TIMEOUT, connect)
        .await
        .map_err(|_| ui_format!("ssh: connect to host {address}: timed out", "SSH: время ожидания подключения к {address} истекло", address = address))?
        .map_err(|error| ui_format!("ssh: connect to host {address}: {error}", "SSH: ошибка подключения к {address}: {error}", address = address, error = error))?;
    io.lock().await.log(crate::language::text("TCP connection established").into());
    if target.options.verbose {
        io.lock().await.log(format!("debug1: Connection established to {address}, starting the SSH handshake"));
    }

    let config = target.options.config();
    let verifier = Verifier {
        host: target.host.clone(),
        port: target.port,
        known_hosts: target.known_hosts.clone(),
        io: io.clone(),
        forward_to,
        server_id,
        _jump: jump,
        #[cfg(unix)]
        agent: target.options.agent_forwarding,
    };
    let mut handle = client::connect_stream(Arc::new(config), stream, verifier).await.map_err(|error| match error {
        russh::Error::UnknownKey => crate::language::text("Host key verification failed.").to_string(),
        other => ui_format!("SSH handshake failed: {other}", "Ошибка согласования SSH: {other}", other = other),
    })?;

    let username = match target.username.clone().filter(|u| !u.is_empty()) {
        Some(user) => user,
        None => io.lock().await.ask("Username", true).await.ok_or(crate::language::text("Authentication cancelled."))?,
    };
    {
        let mut io = io.lock().await;
        io.event(LoginEvent::Stage(Stage::Authenticating));
        io.log(ui_format!("Authenticating as '{username}'", "Вход под именем «{username}»", username = username));
    }
    // An identity picked for the username brings its own credentials.
    let picked = io.lock().await.take_identity().map(|(password, key)| SshTarget { password, key, ..target.clone() });
    authenticate(&mut handle, &username, picked.as_ref().unwrap_or(target), &io).await?;
    io.lock().await.log(crate::language::text("Authentication succeeded").into());
    Ok((handle, username))
}

async fn authenticate(
    handle: &mut Handle<Verifier>,
    user: &str,
    target: &SshTarget,
    io: &SharedPrompter,
) -> Result<(), String> {
    let failed = |e: russh::Error| e.to_string();
    if handle.authenticate_none(user).await.map_err(failed)?.success() {
        return Ok(());
    }
    if let Some(LoginKey { private_key, passphrase, certificate }) = &target.key {
        io.lock().await.log(crate::language::text("Offering the key from the Keychain").into());
        let key = match crate::keys::decode(private_key, passphrase.as_deref()) {
            Ok(key) => Some(key),
            Err(crate::keys::KeyCheck::NeedsPassphrase) => {
                let typed = io.lock().await.ask(crate::language::text("Passphrase for the Keychain key"), false).await;
                typed.and_then(|p| crate::keys::decode(private_key, Some(&p)).ok())
            }
            Err(_) => None,
        };
        let certificate = certificate.as_deref().and_then(crate::keys::parse_certificate);
        if let (Some(key), Some(certificate)) = (&key, certificate) {
            io.lock().await.log(crate::language::text("Offering the certificate of the Keychain key").into());
            if handle.authenticate_openssh_cert(user, Arc::new(key.clone()), certificate).await.map_err(failed)?.success() {
                io.lock().await.log(crate::language::text("Authenticated with the Keychain certificate").into());
                return Ok(());
            }
        }
        if let Some(key) = key {
            let hash = handle.best_supported_rsa_hash().await.ok().flatten().flatten();
            if handle.authenticate_publickey(user, PrivateKeyWithHashAlg::new(Arc::new(key), hash)).await.map_err(failed)?.success() {
                io.lock().await.log(crate::language::text("Authenticated with the Keychain key").into());
                return Ok(());
            }
        }
    }
    for path in target.identity_files.iter().filter(|p| p.is_file()) {
        io.lock().await.log(ui_format!("Offering public key {}", "Предлагаем открытый ключ {}", path.display()));
        let key = match load_secret_key(path, None) {
            Ok(key) => key,
            Err(_) => {
                let prompt = ui_format!("Passphrase for key '{}'", "Парольная фраза для ключа «{}»", path.display());
                let Some(passphrase) = io.lock().await.ask(&prompt, false).await else { continue };
                match load_secret_key(path, Some(&passphrase)) {
                    Ok(key) => key,
                    Err(_) => continue,
                }
            }
        };
        let hash = handle.best_supported_rsa_hash().await.ok().flatten().flatten();
        let result = handle.authenticate_publickey(user, PrivateKeyWithHashAlg::new(Arc::new(key), hash)).await;
        if result.map_err(failed)?.success() {
            io.lock().await.log(crate::language::text("Authenticated with public key").into());
            return Ok(());
        }
    }
    if let Some(password) = &target.password {
        io.lock().await.log(crate::language::text("Trying the saved password").into());
        if handle.authenticate_password(user, password).await.map_err(failed)?.success() {
            return Ok(());
        }
        io.lock().await.log(crate::language::text("The saved password was not accepted").into());
    }
    for _ in 0..PASSWORD_ATTEMPTS {
        let prompt = ui_format!("{user}@{}'s password", "Пароль для {user}@{}", target.host, user = user);
        let password = io.lock().await.ask(&prompt, false).await.ok_or(crate::language::text("Authentication cancelled."))?;
        if handle.authenticate_password(user, &password).await.map_err(failed)?.success() {
            return Ok(());
        }
        if keyboard_interactive(handle, user, io).await? {
            return Ok(());
        }
        io.lock().await.log(crate::language::text("Permission denied, please try again").into());
    }
    Err(ui_format!("{user}@{}: Permission denied.", "{user}@{}: доступ запрещён.", target.host, user = user))
}

async fn keyboard_interactive(handle: &mut Handle<Verifier>, user: &str, io: &SharedPrompter) -> Result<bool, String> {
    let mut response =
        handle.authenticate_keyboard_interactive_start(user, None).await.map_err(|e| e.to_string())?;
    loop {
        match response {
            KeyboardInteractiveAuthResponse::Success => return Ok(true),
            KeyboardInteractiveAuthResponse::Failure { .. } => return Ok(false),
            KeyboardInteractiveAuthResponse::InfoRequest { instructions, prompts, .. } => {
                let mut io = io.lock().await;
                if !instructions.is_empty() {
                    io.log(instructions);
                }
                let mut answers = Vec::new();
                for prompt in prompts {
                    answers.push(io.ask(&prompt.prompt, prompt.echo).await.ok_or(crate::language::text("Authentication cancelled."))?);
                }
                drop(io);
                response =
                    handle.authenticate_keyboard_interactive_respond(answers).await.map_err(|e| e.to_string())?;
            }
        }
    }
}

/// Copies shell output to the terminal and keystrokes to the shell until either side closes.
/// How a session that was running ends when the network or server goes away
/// without closing the shell; the tab reconnects after it («Autoreconnect»).
pub const CONNECTION_LOST: &str = "Connection lost";

/// When to reconnect a lost session, as the legacy reconnect queue paces it:
/// six attempts, then a 30-second pause before the next six.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Backoff {
    left: u8,
}

impl Default for Backoff {
    fn default() -> Self {
        Self { left: Self::ATTEMPTS }
    }
}

impl Backoff {
    const ATTEMPTS: u8 = 6;

    /// The wait before the next attempt.
    pub fn next_delay(&mut self) -> Duration {
        if self.left == 0 {
            self.left = Self::ATTEMPTS - 1;
            Duration::from_secs(30)
        } else {
            self.left -= 1;
            Duration::from_secs(2)
        }
    }
}

fn cpu_usage(samples: &str) -> Option<u8> {
    fn counters(line: &str) -> Option<(u64, u64)> {
        let mut fields = line.split_whitespace();
        if fields.next()? != "cpu" { return None; }
        let mut total = 0u64;
        let mut idle = 0u64;
        for index in 0..8 {
            let ticks = fields.next()?.parse::<u64>().ok()?;
            total = total.checked_add(ticks)?;
            if matches!(index, 3 | 4) { idle += ticks; }
        }
        Some((total, idle))
    }
    let mut lines = samples.lines();
    let (total, idle) = counters(lines.next()?)?;
    let (end, rest) = counters(lines.next()?)?;
    let elapsed = end.checked_sub(total)?;
    let busy = elapsed.checked_sub(rest.checked_sub(idle)?)?;
    (elapsed > 0).then(|| (busy as f64 * 100.0 / elapsed as f64).round() as u8)
}

#[test]
fn cpu_usage_excludes_idle_wait_and_duplicate_guest_ticks() {
    assert_eq!(cpu_usage("cpu 10 0 0 30 0 0 0 0 5 0\ncpu 12 0 1 36 1 0 0 0 7 0"), Some(30));
    assert_eq!(cpu_usage("cpu 1 0 0 1 0 0 0 0\ncpu 1 0 0 1 0 0 0 0"), None);
    assert_eq!(cpu_usage("cpu invalid"), None);
}

async fn pump(
    state: Arc<ServerState>,
    traffic: Arc<Traffic>,
    channel: russh::Channel<client::Msg>,
    mut input: UnboundedReceiver<Input>,
    events: EventTx,
    mut charset: Option<Charset>,
    handle: Arc<Handle<Verifier>>,
) -> Result<(), String> {
    let (mut reader, writer) = channel.split();
    loop {
        tokio::select! {
            message = reader.wait() => match message {
                Some(ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. }) => {
                    traffic.received.fetch_add(data.len() as u64,std::sync::atomic::Ordering::Relaxed);
                    let data = match charset.as_mut() {
                        Some(charset) => charset.decode(&data),
                        None => data.to_vec(),
                    };
                    for block in data.chunks(32 * 1024) {
                        if events.0.clone().send(SessionEvent::Output(block.to_vec())).await.is_err() { return Ok(()); }
                    }
                }
                Some(ChannelMsg::ExitStatus { exit_status }) if exit_status != 0 => {
                    return Err(format!("Remote shell exited with code {exit_status}"));
                }
                Some(ChannelMsg::Close | ChannelMsg::Eof) => return Ok(()),
                // The channel went away without the shell closing it.
                None => return Err(CONNECTION_LOST.into()),
                _ => {}
            },
            item = input.next() => match item {
                Some(Input::Data { bytes, raw }) => {
                    let bytes = match (charset.as_ref(), raw) {
                        (Some(charset), false) => charset.encode(&bytes).into(),
                        _ => bytes,
                    };
                    let count=bytes.len();
                    writer.data_bytes(bytes).await.map_err(|e| format!("{CONNECTION_LOST}: {e}"))?;
                    traffic.sent.fetch_add(count as u64,std::sync::atomic::Ordering::Relaxed);
                }
                Some(Input::Resize(cols, rows)) => {
                    let _ = writer.window_change(cols as u32, rows as u32, 0, 0).await;
                }
                Some(Input::Channel(task))=>{tokio::spawn(task(handle.clone(),state.clone()));}
                Some(Input::Recover(step, reply)) => {
                    let handle = handle.clone();
                    tokio::spawn(async move {
                        let verified = step.current() && exec(&handle, step.command()).await.is_some();
                        let _ = reply.send(verified);
                    });
                }
                Some(Input::Report(reply)) => {
                    let handle = handle.clone();
                    tokio::spawn(async move {
                        let data = exec(&handle, crate::assistant::report::COLLECT).await;
                        let _ = reply.send(data.as_deref().and_then(crate::assistant::report::Report::parse));
                    });
                }
                Some(Input::Cpu(reply)) => {
                    let handle = handle.clone();
                    tokio::spawn(async move {
                        let samples = exec(&handle, "head -n 1 /proc/stat && sleep 1 && head -n 1 /proc/stat").await;
                        let _ = reply.send(samples.as_deref().and_then(cpu_usage));
                    });
                }
                Some(Input::Files(attachment)) => {
                    tokio::spawn(attachment.run(handle.clone()));
                }
                Some(Input::Explorer(task)) => {
                    let handle = handle.clone();
                    tokio::spawn(async move { task.run(&handle, &std::env::temp_dir()).await });
                }
                Some(Input::Browse(path, reply)) => {
                    let handle = handle.clone();
                    tokio::spawn(async move {
                        let listing = crate::remote_fs::browse(&handle, path);
                        let result = tokio::time::timeout(Duration::from_secs(30), listing).await
                            .unwrap_or_else(|_| Err("SFTP read timed out.".into()));
                        let _ = reply.send(result);
                    });
                }
                Some(Input::TextFile(path, request, reply)) => {
                    let handle = handle.clone();
                    tokio::spawn(async move {
                        let writing = request.save.is_some();
                        let operation = crate::remote_fs::text_file(&handle, path, request);
                        let result = if writing {
                            operation.await
                        } else {
                            tokio::time::timeout(Duration::from_secs(30), operation).await
                                .unwrap_or_else(|_| Err("SFTP read timed out.".into()))
                        };
                        let _ = reply.send(result);
                    });
                }
                Some(Input::Answer(_)) => {}
                Some(Input::Close) | None => {
                    let _ = writer.close().await;
                    return Ok(());
                }
            },
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn bounded_output_delivers_bytes_in_order_and_closes() {
        let (_, _, events, mut session) = channels();
        let mut rx = session.take_events().unwrap();
        let producer = std::thread::spawn(move || {
            for n in 0..128 {
                events.send(SessionEvent::Output(vec![n; 4096])).unwrap();
            }
            events.send(SessionEvent::Closed(None)).unwrap();
        });
        futures::executor::block_on(async {
            for n in 0..128 {
                assert!(matches!(rx.next().await, Some(SessionEvent::Output(bytes)) if bytes == [n; 4096]));
            }
            assert!(matches!(rx.next().await, Some(SessionEvent::Closed(None))));
            assert!(rx.next().await.is_none());
        });
        producer.join().unwrap();
    }

    #[test]
    fn ipv6_keeps_the_configured_port() {
        let mut host = crate::vault::tests::host(1, "db", None);
        host.address = "2001:db8::1".into();
        host.port = Some(2222);
        for target in [SshTarget::for_host(&host, &Default::default()), SshTarget::new("[2001:db8::1]:2222", None)] {
            assert_eq!((target.host.as_str(), target.port), ("2001:db8::1", 2222));
        }
    }

    #[test]
    fn a_saved_host_carries_its_environment_agent_and_charset() {
        use crate::vault::{EnvVar, Host, HostSettings, Vault};
        let mut host = crate::vault::tests::host(1, "db", None);
        host.settings = HostSettings { agent_forwarding: true, charset: Some("windows-1251".into()), env: vec![EnvVar { name: "LANG".into(), value: "ru_RU.CP1251".into() }], ..HostSettings::default() };
        let target = SshTarget::for_host(&host, &Vault::default());
        assert_eq!(target.options.env, [("LANG".to_owned(), "ru_RU.CP1251".to_owned())]);
        assert!(target.options.agent_forwarding);
        assert_eq!(target.options.charset.as_deref(), Some("windows-1251"));
        let plain = SshTarget::for_host(&Host { settings: HostSettings::default(), ..host }, &Vault::default());
        assert_eq!((plain.options.env.len(), plain.options.agent_forwarding, plain.options.charset), (0, false, None));
    }

    fn collect_until(session: &mut Session, needle: &str) -> String {
        let mut seen = Vec::new();
        futures::executor::block_on(async {
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            while std::time::Instant::now() < deadline {
                let next = tokio_timeout(session.events.as_mut().unwrap()).await;
                match next {
                    Some(SessionEvent::Output(bytes)) => {
                        seen.extend(bytes);
                        if String::from_utf8_lossy(&seen).contains(needle) {
                            break;
                        }
                    }
                    Some(SessionEvent::Login(event)) => {
                        let text = match event {
                            LoginEvent::HostKey(info) => format!("<hostkey {} {}>", info.algorithm, info.fingerprint),
                            LoginEvent::Prompt { text, echo } => format!("<prompt {text} echo={echo}>"),
                            LoginEvent::HostKeyChanged(_) => "<changed>".into(),
                            LoginEvent::Stage(stage) => format!("<stage {stage:?}>"),
                            LoginEvent::Log(line) | LoginEvent::Vpn(line) => format!("<log {line}>"),
                        };
                        seen.extend(text.bytes());
                        if String::from_utf8_lossy(&seen).contains(needle) {
                            break;
                        }
                    }
                    Some(SessionEvent::Closed(reason)) => {
                        seen.extend(format!("<closed {reason:?}>").bytes());
                        break;
                    }
                    Some(SessionEvent::Os(os)) => {
                        seen.extend(format!("<os {os}>").bytes());
                        if String::from_utf8_lossy(&seen).contains(needle) {
                            break;
                        }
                    }
                    Some(SessionEvent::History(_)) => {}
                    None => continue,
                }
            }
        });
        String::from_utf8_lossy(&seen).into_owned()
    }

    /// Waits up to 100 ms for the next event without needing a runtime.
    async fn tokio_timeout(events: &mut Receiver<SessionEvent>) -> Option<SessionEvent> {
        let timer = futures::FutureExt::fuse(async_sleep(Duration::from_millis(100)));
        let next = futures::FutureExt::fuse(events.next());
        futures::pin_mut!(timer, next);
        futures::select! { event = next => event, _ = timer => None }
    }

    async fn async_sleep(duration: Duration) {
        let (tx, rx) = futures::channel::oneshot::channel::<()>();
        std::thread::spawn(move || {
            std::thread::sleep(duration);
            let _ = tx.send(());
        });
        let _ = rx.await;
    }

    #[cfg(unix)]
    #[test]
    fn local_command_output_reaches_the_terminal() {
        let mut command = portable_pty::CommandBuilder::new("/bin/sh");
        command.args(["-c", "read line; echo got:$line"]);
        let mut session = local_command(command, 80, 24).unwrap();
        session.write(b"ping\r");
        let output = collect_until(&mut session, "got:ping");
        assert!(output.contains("got:ping"), "{output:?}");
    }

    pub(crate) mod server {
        use super::*;
        use std::io::{Read, Seek, SeekFrom, Write};
        use russh::keys::ssh_key::private::Ed25519Keypair;
        use russh::keys::PrivateKey;
        use russh::server::{self, Auth, Msg, Session as ServerSession};
        use russh::{Channel, ChannelId};
        use russh_sftp::protocol::{Attrs, Data, File, FileAttributes, Handle, Name, OpenFlags, Status, StatusCode, Version};

        pub const PASSWORD: &str = "s3cret";

        pub fn host_key() -> PrivateKey {
            PrivateKey::from(Ed25519Keypair::from_seed(&[7; 32]))
        }

        /// Accepts `PASSWORD`, echoes shell input back with a prefix and,
        /// when `root` is set, serves that directory over SFTP.
        #[derive(Default)]
        struct Echo {
            fault: Option<SftpFault>,
            rsa_user_key: Option<PublicKey>,
            root: Option<std::path::PathBuf>,
            channel: Option<Channel<Msg>>,
            sftp: std::collections::HashSet<ChannelId>,
            #[cfg(windows)]
            modes: Modes,
        }

        /// SFTP over a local directory: listings, file reads and writes,
        /// folders, renames and deletes, enough for the SFTP tab.
        #[cfg(windows)]
        type Modes = Arc<std::sync::Mutex<std::collections::HashMap<std::path::PathBuf, u32>>>;

        #[derive(Clone, Copy, PartialEq, Eq)]
        pub enum SftpFault {
            PublicDirectory,
            MissingAttributes,
            DenyMode,
            ReadWindow { start: u64, end: u64 },
        }

        struct Files {
            fault: Option<SftpFault>,
            #[cfg(windows)]
            modes: Modes,
            root: std::path::PathBuf,
            listed: std::collections::HashSet<String>,
            open: std::collections::HashMap<String, std::fs::File>,
            next: u32,
        }

        fn ok(id: u32) -> Status {
            Status { id, status_code: StatusCode::Ok, error_message: "Ok".into(), language_tag: "en".into() }
        }

        fn failed(_: std::io::Error) -> StatusCode {
            StatusCode::Failure
        }

        impl Files {
            fn local(&self, path: &str) -> std::path::PathBuf {
                self.root.join(path.trim_start_matches('/'))
            }

            fn attrs(&self, path: &std::path::Path) -> Result<FileAttributes, StatusCode> {
                let attrs = std::fs::symlink_metadata(path).map(|m| FileAttributes::from(&m)).map_err(|_| StatusCode::NoSuchFile)?;
                #[cfg(windows)]
                let attrs = {
                    let mut attrs = attrs;
                    if let Some(mode) = self.modes.lock().unwrap().get(path) {
                        attrs.permissions = attrs.permissions.map(|p| (p & !0o777) | mode);
                    }
                    attrs
                };
                if self.fault == Some(SftpFault::PublicDirectory) && attrs.is_dir() {
                    return Ok(FileAttributes { permissions: attrs.permissions.map(|p| p | 0o055), ..attrs });
                }
                Ok(attrs)
            }

            fn file(&mut self, handle: &str) -> Result<&mut std::fs::File, StatusCode> {
                self.open.get_mut(handle).ok_or(StatusCode::Failure)
            }
        }

        impl russh_sftp::server::Handler for Files {
            type Error = StatusCode;

            fn unimplemented(&self) -> StatusCode {
                StatusCode::OpUnsupported
            }

            async fn init(&mut self, _: u32, _: std::collections::HashMap<String, String>) -> Result<Version, StatusCode> {
                Ok(Version::new())
            }

            async fn realpath(&mut self, id: u32, _: String) -> Result<Name, StatusCode> {
                Ok(Name { id, files: vec![File::dummy("/")] })
            }

            async fn opendir(&mut self, id: u32, path: String) -> Result<Handle, StatusCode> {
                if !self.local(&path).is_dir() {
                    return Err(StatusCode::NoSuchFile);
                }
                self.listed.remove(&path);
                Ok(Handle { id, handle: path })
            }

            async fn readdir(&mut self, id: u32, handle: String) -> Result<Name, StatusCode> {
                if !self.listed.insert(handle.clone()) {
                    return Err(StatusCode::Eof);
                }
                let mut files = Vec::new();
                for item in std::fs::read_dir(self.local(&handle)).map_err(|_| StatusCode::NoSuchFile)?.flatten() {
                    files.push(File::new(item.file_name().to_string_lossy(), self.attrs(&item.path())?));
                }
                Ok(Name { id, files })
            }

            async fn open(&mut self, id: u32, path: String, flags: OpenFlags, attrs: FileAttributes) -> Result<Handle, StatusCode> {
                let mut options = std::fs::OpenOptions::new();
                #[cfg(unix)]
                std::os::unix::fs::OpenOptionsExt::mode(&mut options, attrs.permissions.unwrap_or(0o666));
                #[cfg(windows)]
                if let Some(mode) = attrs.permissions { self.modes.lock().unwrap().insert(self.local(&path), mode); }
                let file = options
                    .create_new(flags.contains(OpenFlags::EXCLUDE))
                    .read(flags.contains(OpenFlags::READ))
                    .write(flags.contains(OpenFlags::WRITE))
                    .create(flags.contains(OpenFlags::CREATE))
                    .truncate(flags.contains(OpenFlags::TRUNCATE))
                    .open(self.local(&path))
                    .map_err(|_| StatusCode::NoSuchFile)?;
                self.next += 1;
                let handle = format!("file{}", self.next);
                self.open.insert(handle.clone(), file);
                Ok(Handle { id, handle })
            }

            async fn read(&mut self, id: u32, handle: String, offset: u64, len: u32) -> Result<Data, StatusCode> {
                if let Some(SftpFault::ReadWindow { start, end }) = self.fault {
                    if offset < start || offset.saturating_add(u64::from(len)) > end {
                        return Err(StatusCode::PermissionDenied);
                    }
                }
                let mut data = vec![0; len as usize];
                let file = self.file(&handle)?;
                file.seek(SeekFrom::Start(offset)).map_err(failed)?;
                let read = file.read(&mut data).map_err(failed)?;
                if read == 0 {
                    return Err(StatusCode::Eof);
                }
                data.truncate(read);
                Ok(Data { id, data })
            }

            async fn write(&mut self, id: u32, handle: String, offset: u64, data: Vec<u8>) -> Result<Status, StatusCode> {
                let file = self.file(&handle)?;
                file.seek(SeekFrom::Start(offset)).map_err(failed)?;
                file.write_all(&data).map_err(failed)?;
                Ok(ok(id))
            }

            async fn fstat(&mut self, id: u32, handle: String) -> Result<Attrs, StatusCode> {
                let meta = self.file(&handle)?.metadata().map_err(failed)?;
                Ok(Attrs { id, attrs: FileAttributes::from(&meta) })
            }

            async fn fsetstat(&mut self, id: u32, handle: String, attrs: FileAttributes) -> Result<Status, StatusCode> {
                if let Some(size) = attrs.size {
                    self.file(&handle)?.set_len(size).map_err(failed)?;
                }
                Ok(ok(id))
            }


            async fn setstat(&mut self, id: u32, path: String, attrs: FileAttributes) -> Result<Status, StatusCode> {
                if self.fault == Some(SftpFault::DenyMode) { return Err(StatusCode::PermissionDenied); }
                #[cfg(unix)]
                if let Some(mode) = attrs.permissions {
                    use std::os::unix::fs::PermissionsExt;
                    std::fs::set_permissions(self.local(&path), std::fs::Permissions::from_mode(mode & 0o7777)).map_err(failed)?;
                }
                #[cfg(windows)]
                if let Some(mode) = attrs.permissions { self.modes.lock().unwrap().insert(self.local(&path), mode); }
                Ok(ok(id))
            }

            async fn mkdir(&mut self, id: u32, path: String, attrs: FileAttributes) -> Result<Status, StatusCode> {
                let mut builder = std::fs::DirBuilder::new();
                #[cfg(unix)]
                std::os::unix::fs::DirBuilderExt::mode(&mut builder, attrs.permissions.unwrap_or(0o777));
                builder.create(self.local(&path)).map_err(failed)?;
                #[cfg(windows)]
                if let Some(mode) = attrs.permissions { self.modes.lock().unwrap().insert(self.local(&path), mode); }
                Ok(ok(id))
            }

            async fn rmdir(&mut self, id: u32, path: String) -> Result<Status, StatusCode> {
                std::fs::remove_dir(self.local(&path)).map_err(failed)?;
                Ok(ok(id))
            }

            async fn remove(&mut self, id: u32, path: String) -> Result<Status, StatusCode> {
                std::fs::remove_file(self.local(&path)).map_err(failed)?;
                Ok(ok(id))
            }

            async fn rename(&mut self, id: u32, from: String, to: String) -> Result<Status, StatusCode> {
                std::fs::rename(self.local(&from), self.local(&to)).map_err(failed)?;
                Ok(ok(id))
            }

            async fn stat(&mut self, id: u32, path: String) -> Result<Attrs, StatusCode> {
                let meta = std::fs::metadata(self.local(&path)).map_err(|_| StatusCode::NoSuchFile)?;
                Ok(Attrs { id, attrs: FileAttributes::from(&meta) })
            }

            async fn lstat(&mut self, id: u32, path: String) -> Result<Attrs, StatusCode> {
                if self.fault == Some(SftpFault::MissingAttributes) && path.ends_with("/keep") { return Err(StatusCode::PermissionDenied); }
                Ok(Attrs { id, attrs: self.attrs(&self.local(&path))? })
            }

            async fn close(&mut self, id: u32, handle: String) -> Result<Status, StatusCode> {
                self.open.remove(&handle);
                Ok(ok(id))
            }
        }

        impl server::Handler for Echo {
            type Error = russh::Error;

            async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
                Ok(if user == "root" && password == PASSWORD { Auth::Accept } else { Auth::reject() })
            }

            async fn auth_publickey(&mut self, user: &str, key: server::VerifiedPublicKey<'_>) -> Result<Auth, Self::Error> {
                let accepted = self.rsa_user_key.as_ref().is_some_and(|k| k.key_data() == key.public_key.key_data())
                    || key.public_key.to_openssh().is_ok_and(|k| k.starts_with(crate::keys::tests::PLAIN_PUBLIC));
                Ok(if user == "root" && accepted { Auth::Accept } else { Auth::reject() })
            }

            async fn auth_openssh_certificate(&mut self, user: &str, certificate: &russh::keys::Certificate) -> Result<Auth, Self::Error> {
                let accepted = certificate.valid_principals().iter().any(|p| p == user) && certificate.key_id() == "termian-test";
                Ok(if user == "root" && accepted { Auth::Accept } else { Auth::reject() })
            }

            async fn channel_open_session(
                &mut self,
                channel: Channel<Msg>,
                reply: server::ChannelOpenHandle,
                _: &mut ServerSession,
            ) -> Result<(), Self::Error> {
                self.channel = Some(channel);
                reply.accept().await;
                Ok(())
            }

            async fn subsystem_request(
                &mut self,
                channel: ChannelId,
                name: &str,
                session: &mut ServerSession,
            ) -> Result<(), Self::Error> {
                match (name, self.root.clone(), self.channel.take()) {
                    ("sftp", Some(root), Some(stream)) => {
                        session.channel_success(channel)?;
                        self.sftp.insert(channel);
                        let files = Files { root, fault: self.fault, #[cfg(windows)] modes: self.modes.clone(), listed: Default::default(), open: Default::default(), next: 0 };
                        tokio::spawn(russh_sftp::server::run(stream.into_stream(), files));
                    }
                    _ => session.channel_failure(channel)?,
                }
                Ok(())
            }

            #[allow(clippy::too_many_arguments)]
            async fn pty_request(
                &mut self,
                channel: ChannelId,
                term: &str,
                cols: u32,
                rows: u32,
                _: u32,
                _: u32,
                _: &[(russh::Pty, u32)],
                session: &mut ServerSession,
            ) -> Result<(), Self::Error> {
                session.data(channel, format!("pty {term} {cols}x{rows}\r\n").into_bytes())?;
                session.channel_success(channel)
            }

            async fn exec_request(&mut self, channel: ChannelId, data: &[u8], session: &mut ServerSession) -> Result<(), Self::Error> {
                let reply: &[u8] = match data {
                    b"echo $SHELL" => b"/bin/bash\n",
                    script if script.starts_with(b"env BASH_ENV=/dev/null '/bin/bash' ") => b"__TERMIAN_HISTORY_BEGIN__\n  1 __TERMIAN_HISTORY__ fixture-history-command\n__TERMIAN_HISTORY_END__\n",
                    script if script.starts_with(b"HISTFILE=;") => b"PRETTY_NAME=\"Ubuntu 24.04 LTS\" NAME=\"Ubuntu\" VERSION_ID=\"24.04\"\n",
                    _ => b"",
                };
                // `fail:` scripts exit 1 with the rest as output (key export errors).
                let (reply, status) = match data.strip_prefix(b"fail:") {
                    Some(message) => (message, 1),
                    None => (reply, 0),
                };
                session.channel_success(channel)?;
                session.data(channel, reply.to_vec())?;
                session.exit_status_request(channel, status)?;
                session.eof(channel)?;
                session.close(channel)
            }

            async fn shell_request(&mut self, channel: ChannelId, session: &mut ServerSession) -> Result<(), Self::Error> {
                session.data(channel, b"welcome\r\n".to_vec())?;
                session.channel_success(channel)
            }

            async fn channel_open_direct_tcpip(
                &mut self,
                channel: Channel<Msg>,
                host: &str,
                port: u32,
                _: &str,
                _: u32,
                reply: server::ChannelOpenHandle,
                _: &mut ServerSession,
            ) -> Result<(), Self::Error> {
                // Local and dynamic forwarding: connect to the asked address from here.
                self.sftp.insert(channel.id());
                let address = format!("{host}:{port}");
                reply.accept().await;
                tokio::spawn(async move {
                    if let Ok(mut target) = tokio::net::TcpStream::connect(address).await {
                        let mut stream = channel.into_stream();
                        let _ = tokio::io::copy_bidirectional(&mut target, &mut stream).await;
                    }
                });
                Ok(())
            }

            async fn tcpip_forward(&mut self, address: &str, port: &mut u32, session: &mut ServerSession) -> Result<bool, Self::Error> {
                // Remote forwarding: listen here and send each connection back to the client.
                let Ok(listener) = tokio::net::TcpListener::bind((address, *port as u16)).await else { return Ok(false) };
                *port = u32::from(listener.local_addr().map(|a| a.port()).unwrap_or(0));
                let (handle, address, bound) = (session.handle(), address.to_owned(), *port);
                tokio::spawn(async move {
                    while let Ok((mut socket, peer)) = listener.accept().await {
                        let Ok(channel) = handle.channel_open_forwarded_tcpip(address.clone(), bound, peer.ip().to_string(), u32::from(peer.port())).await else { break };
                        tokio::spawn(async move {
                            let mut stream = channel.into_stream();
                            let _ = tokio::io::copy_bidirectional(&mut socket, &mut stream).await;
                        });
                    }
                });
                Ok(true)
            }

            async fn data(&mut self, channel: ChannelId, data: &[u8], session: &mut ServerSession) -> Result<(), Self::Error> {
                if self.sftp.contains(&channel) {
                    return Ok(()); // the SFTP task reads this channel itself
                }
                match data {
                    b"exit" => {
                        session.exit_status_request(channel, 0)?;
                        session.eof(channel)?;
                        session.close(channel)
                    }
                    b"drop" => session.disconnect(russh::Disconnect::ByApplication, "gone", ""),
                    _ => session.data(channel, [b"echo:".as_slice(), data].concat()),
                }
            }
        }

        /// Starts a one-connection server on a free port.
        pub fn start() -> u16 {
            start_with(None, None)
        }

        pub fn start_with_sftp(root: std::path::PathBuf) -> u16 {
            start_with(Some(root), None)
        }

        pub(super) fn start_with(root: Option<std::path::PathBuf>, rsa_user_key: Option<PublicKey>) -> u16 {
            start_with_fault(root, rsa_user_key, None)
        }

        pub fn start_with_fault(root: Option<std::path::PathBuf>, rsa_user_key: Option<PublicKey>, fault: Option<SftpFault>) -> u16 {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            listener.set_nonblocking(true).unwrap();
            std::thread::spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
                runtime.block_on(async move {
                    let listener = tokio::net::TcpListener::from_std(listener).unwrap();
                    let config = Arc::new(server::Config {
                        keys: vec![host_key()],
                        auth_rejection_time: Duration::from_millis(10),
                        ..Default::default()
                    });
                    let (socket, _) = listener.accept().await.unwrap();
                    let running = server::run_stream(config, socket, Echo { root, rsa_user_key, fault, #[cfg(windows)] modes: Default::default(), channel: None, sftp: Default::default() }).await.unwrap();
                    let _ = running.await;
                });
            });
            port
        }
    }

    fn target_for(port: u16, known_hosts: PathBuf) -> SshTarget {
        target(port, known_hosts)
    }

    fn target(port: u16, known_hosts: PathBuf) -> SshTarget {
        SshTarget {
            host: "127.0.0.1".into(),
            port,
            username: Some("root".into()),
            known_hosts,
            identity_files: vec![],
            password: None,
            key: None,
            options: SshOptions::default(),
        }
    }

    #[cfg(unix)]
    #[test]
    fn local_shell_imports_fixture_history_only_when_enabled_without_executing_it() {
        use std::os::unix::fs::PermissionsExt;
        for enabled in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let home = dir.path().to_str().unwrap().replace('\'', "'\\''");
            let path = dir.path().join("bash");
            std::fs::write(&path, format!("#!/bin/sh\nexport HOME='{home}'\nif [ \"$1\" = -l ]; then\n  printf 'fixture-prompt\\n'\n  while IFS= read -r line; do printf 'echo:%s\\n' \"$line\"; done\nelse\n  touch \"$HOME/import-read\"\n  exec /bin/bash \"$@\"\nfi\n")).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
            let script = format!("touch '{home}/must-not-exist'");
            let history = dir.path().join(".bash_history");
            std::fs::write(&history, format!("{script}\n")).unwrap();
            let mut session = local_shell(path.to_str(), "xterm", 80, 24, enabled).unwrap();
            let mut commands = Vec::new();
            let mut output = String::new();
            futures::executor::block_on(async {
                for _ in 0..20 {
                    match tokio_timeout(session.events.as_mut().unwrap()).await {
                        Some(SessionEvent::History(batch)) => commands = batch,
                        Some(SessionEvent::Output(bytes)) => output.push_str(&String::from_utf8_lossy(&bytes)),
                        _ => {}
                    }
                    if enabled && !commands.is_empty() && output.contains("fixture-prompt") { break; }
                }
            });
            assert!(output.contains("fixture-prompt"));
            assert!(!output.contains("must-not-exist"));
            assert_eq!(commands, if enabled { vec![script.clone()] } else { vec![] });
            assert_eq!(dir.path().join("import-read").exists(), enabled);
            assert!(!dir.path().join("must-not-exist").exists());
            assert_eq!(std::fs::read_to_string(history).unwrap(), format!("{script}\n"));
            session.write(b"still-alive\n");
            assert!(collect_until(&mut session, "echo:still-alive").contains("echo:still-alive"));
        }
    }

    #[test]
    fn ssh_imports_history_separately_from_terminal_output_only_when_enabled() {
        for enabled in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let mut target = target(server::start(), dir.path().join("known_hosts"));
            target.password = Some(server::PASSWORD.into());
            target.options.import_history = enabled;
            let mut session = ssh(target, 80, 24);
            collect_until(&mut session, "<hostkey");
            session.answer(Answer::HostKey(HostKeyDecision::Once));
            let mut output = String::new();
            let mut commands = Vec::new();
            futures::executor::block_on(async {
                for _ in 0..20 {
                    match tokio_timeout(session.events.as_mut().unwrap()).await {
                        Some(SessionEvent::History(batch)) => commands = batch,
                        Some(SessionEvent::Output(bytes)) => output.push_str(&String::from_utf8_lossy(&bytes)),
                        _ => {}
                    }
                    if enabled && !commands.is_empty() && output.contains("welcome") { break; }
                }
            });
            assert!(output.contains("welcome"));
            assert!(!output.contains("fixture-history-command"));
            assert_eq!(commands, if enabled { vec!["fixture-history-command".to_owned()] } else { vec![] });
            session.write(b"still-alive");
            assert!(collect_until(&mut session, "echo:still-alive").contains("echo:still-alive"));
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn openssh_runs_a_shell_with_the_termian_known_hosts_file() {
        let dir = tempfile::tempdir().unwrap();
        let target = target(server::start(), dir.path().join("known hosts"));
        if !openssh_available(&target) { return; }
        crate::known_hosts::learn(&target.host, target.port, server::host_key().public_key(), &target.known_hosts).unwrap();
        let mut session = openssh(&target, 80, 24).unwrap();
        let prompt = collect_until(&mut session, "password:");
        assert!(prompt.contains("password:"), "{prompt}");
        session.write(format!("{}\n", server::PASSWORD).as_bytes());
        let greeting = collect_until(&mut session, "welcome");
        assert!(greeting.contains("welcome"), "{greeting}");
    }

    #[test]
    fn ssh_shell_through_two_jump_hosts() {
        let dir = tempfile::tempdir().unwrap();
        let first = server::start();
        let second = server::start();
        let mut target = target(server::start(), dir.path().join("known_hosts"));
        target.options.route.jumps = format!("root@127.0.0.1:{first}, root@127.0.0.1:{second}");
        target.password = Some(server::PASSWORD.into());
        let mut session = ssh(target, 80, 24);
        for port in [first, second] {
            let question = collect_until(&mut session, "<hostkey");
            assert!(question.contains(&format!("Connecting to 127.0.0.1:{port}")), "{question}");
            assert!(question.contains("<hostkey"), "{question}");
            session.answer(Answer::HostKey(HostKeyDecision::Once));
            loop {
                let question = collect_until(&mut session, "<prompt");
                assert!(question.contains("<prompt"), "{question}");
                if question.contains("password echo=false") {
                    session.answer(Answer::Text(Some(server::PASSWORD.into())));
                    break;
                }
                assert!(question.contains("Passphrase for key"), "{question}");
                session.answer(Answer::Text(Some(String::new())));
            }
        }
        let question = collect_until(&mut session, "<hostkey");
        assert!(question.contains("<hostkey"), "{question}");
        session.answer(Answer::HostKey(HostKeyDecision::Once));
        let output = collect_until(&mut session, "welcome");
        assert!(output.contains("welcome"), "{output}");
        session.write(b"through-jumps");
        let output = collect_until(&mut session, "echo:through-jumps");
        assert!(output.contains("echo:through-jumps"), "{output}");
    }

    #[test]
    fn terminal_settings_reach_the_connection() {
        let dir = tempfile::tempdir().unwrap();
        let mut target = target(server::start(), dir.path().join("known_hosts"));
        target.password = Some(server::PASSWORD.into());
        target.options = SshOptions { term: "xterm-16color".into(), keepalive: 5, pqc_kex: false, ..SshOptions::default() };
        assert!(!target.options.kex().contains(&russh::kex::MLKEM768X25519_SHA256));
        assert!(SshOptions::default().kex().contains(&russh::kex::MLKEM768X25519_SHA256));
        assert_eq!(target.options.config().keepalive_interval, Some(Duration::from_secs(5)));
        assert_eq!(SshOptions::default().config().keepalive_interval, Some(Duration::from_secs(20)));
        assert_eq!(SshOptions { keepalive: 0, ..Default::default() }.config().keepalive_interval, None);
        let mut session = ssh(target, 80, 24);
        collect_until(&mut session, "<hostkey");
        session.answer(Answer::HostKey(HostKeyDecision::Once));
        let output = collect_until(&mut session, "welcome");
        assert!(output.contains("pty xterm-16color 80x24"), "without the post-quantum exchange too: {output:?}");
    }

    #[test]
    fn the_os_is_read_as_the_legacy_detector_reads_it() {
        assert_eq!(os_from_version("SSH-2.0-OpenSSH_9.2p1 Debian-2+deb12u3"), Some("debian"));
        assert_eq!(os_from_version("SSH-2.0-OpenSSH_9.6p1 Ubuntu-3ubuntu13"), Some("ubuntu"));
        assert_eq!(os_from_version("SSH-2.0-OpenSSH_9.8"), None);
        assert_eq!(parse_os("Darwin\n"), Some("osx"));
        assert_eq!(parse_os("FreeBSD"), Some("freebsd"));
        assert_eq!(parse_os("PRETTY_NAME=\"Debian GNU/Linux 12 (bookworm)\" NAME=\"Debian GNU/Linux\" ID=debian"), Some("debian"));
        assert_eq!(parse_os("NAME=\"CentOS Linux\" VERSION=\"7\""), Some("centos"));
        assert_eq!(parse_os("MSYS_NT-10.0"), Some("windows"));
        assert_eq!(parse_os("something else"), None);
        assert_eq!(detect_script("/usr/bin/fish"), DETECT_OS_FISH_SCRIPT);
        assert_eq!(detect_script("/bin/bash"), DETECT_OS_SCRIPT);
        assert_eq!(detect_script("bad command \"echo\""), DETECT_ROUTEROS_SCRIPT);
    }

    #[test]
    fn an_identity_picked_for_the_username_supplies_its_password() {
        let dir = tempfile::tempdir().unwrap();
        let mut target = target(server::start(), dir.path().join("known_hosts"));
        target.username = None;
        let mut session = ssh(target, 80, 24);
        collect_until(&mut session, "<hostkey");
        session.answer(Answer::HostKey(HostKeyDecision::Once));
        collect_until(&mut session, "<prompt Username");
        session.answer(Answer::Identity { username: "root".into(), password: Some(server::PASSWORD.into()), key: None });
        let output = collect_until(&mut session, "welcome");
        assert!(!output.contains("<prompt"), "no password question after picking an identity: {output:?}");
    }

    #[test]
    fn detects_the_os_of_a_host_after_login() {
        let dir = tempfile::tempdir().unwrap();
        let mut target = target(server::start(), dir.path().join("known_hosts"));
        target.password = Some(server::PASSWORD.into());
        target.options.detect_os = true;
        let mut session = ssh(target, 80, 24);
        collect_until(&mut session, "<hostkey");
        session.answer(Answer::HostKey(HostKeyDecision::Once));
        let output = collect_until(&mut session, "<os ");
        assert!(output.contains("welcome") && output.contains("<os ubuntu>"), "{output:?}");
    }

    #[test]
    fn reconnects_six_times_then_pauses() {
        let mut backoff = Backoff::default();
        let delays: Vec<u64> = (0..14).map(|_| backoff.next_delay().as_secs()).collect();
        assert_eq!(delays, [2, 2, 2, 2, 2, 2, 30, 2, 2, 2, 2, 2, 30, 2]);
    }

    #[test]
    fn a_lost_connection_is_told_apart_from_exit() {
        for (command, expected) in [("exit", "<closed None>".to_owned()), ("drop", format!("<closed Some(\"{CONNECTION_LOST}\")>"))] {
            let dir = tempfile::tempdir().unwrap();
            let mut target = target(server::start(), dir.path().join("known_hosts"));
            target.password = Some(server::PASSWORD.into());
            let mut session = ssh(target, 80, 24);
            collect_until(&mut session, "<hostkey");
            session.answer(Answer::HostKey(HostKeyDecision::Once));
            collect_until(&mut session, "welcome");
            session.write(command.as_bytes());
            let output = collect_until(&mut session, "<closed");
            assert!(output.contains(&expected), "{command}: {output:?}");
        }
    }

    #[test]
    fn a_saved_password_logs_in_without_asking() {
        let dir = tempfile::tempdir().unwrap();
        let mut target = target(server::start(), dir.path().join("known_hosts"));
        target.password = Some(server::PASSWORD.into());
        let mut session = ssh(target, 80, 24);
        collect_until(&mut session, "<hostkey");
        session.answer(Answer::HostKey(HostKeyDecision::Once));
        let output = collect_until(&mut session, "welcome");
        assert!(!output.contains("<prompt"), "no password question: {output:?}");
    }

    #[test]
    fn the_keychain_key_logs_in_and_its_passphrase_is_asked_when_missing() {
        let dir = tempfile::tempdir().unwrap();
        let mut target = target(server::start(), dir.path().join("known_hosts"));
        target.key = Some(LoginKey::new(crate::keys::tests::PLAIN, None));
        let mut session = ssh(target, 80, 24);
        collect_until(&mut session, "<hostkey");
        session.answer(Answer::HostKey(HostKeyDecision::Once));
        let output = collect_until(&mut session, "welcome");
        assert!(!output.contains("<prompt"), "{output:?}");

        // A key the server does not accept falls through to the password.
        let mut target = target_for(server::start(), dir.path().join("known_hosts2"));
        target.key = Some(LoginKey::new(crate::keys::tests::ENCRYPTED, None));
        let mut session = ssh(target, 80, 24);
        collect_until(&mut session, "<hostkey");
        session.answer(Answer::HostKey(HostKeyDecision::Once));
        let output = collect_until(&mut session, "echo=false>");
        assert!(output.contains("<prompt Passphrase for the Keychain key"), "{output:?}");
        session.answer(Answer::Text(Some(crate::keys::tests::PASSPHRASE.into())));
        assert!(collect_until(&mut session, "echo=false>").contains("password"));
    }

    #[test]
    fn rsa_key_authenticates_over_ssh() {
        let dir = tempfile::tempdir().unwrap();
        let pair = crate::keys::generate(crate::keys::KeyAlgorithm::Rsa(2048), "").unwrap();
        let port = server::start_with(None, Some(PublicKey::from_openssh(&pair.public_key).unwrap()));
        let mut target = target(port, dir.path().join("known_hosts"));
        target.key = Some(LoginKey::new(pair.private_key, None));
        let mut session = ssh(target, 80, 24);
        collect_until(&mut session, "<hostkey");
        session.answer(Answer::HostKey(HostKeyDecision::Once));
        assert!(collect_until(&mut session, "welcome").contains("welcome"));
    }

    #[test]
    fn the_keychain_certificate_is_offered_before_the_bare_key() {
        let dir = tempfile::tempdir().unwrap();
        let mut target = target(server::start(), dir.path().join("known_hosts"));
        target.key = Some(LoginKey { certificate: Some(crate::keys::tests::PLAIN_CERTIFICATE.into()), ..LoginKey::new(crate::keys::tests::PLAIN, None) });
        let mut session = ssh(target, 80, 24);
        collect_until(&mut session, "<hostkey");
        session.answer(Answer::HostKey(HostKeyDecision::Once));
        let output = collect_until(&mut session, "welcome");
        assert!(output.contains("Authenticated with the Keychain certificate"), "{output:?}");
    }

    #[test]
    fn generated_encrypted_key_prompts_only_when_passphrase_was_not_saved() {
        let dir = tempfile::tempdir().unwrap();
        let key = crate::keys::generate(crate::keys::KeyAlgorithm::Ed25519, "generated passphrase").unwrap();
        for saved in [false, true] {
            let mut target = target_for(server::start(), dir.path().join(format!("known-{saved}")));
            target.key = Some(LoginKey::new(key.private_key.clone(), saved.then(|| "generated passphrase".into())));
            target.password = Some(server::PASSWORD.into());
            let mut session = ssh(target, 80, 24);
            collect_until(&mut session, "<hostkey");
            session.answer(Answer::HostKey(HostKeyDecision::Once));
            if !saved {
                let output = collect_until(&mut session, "echo=false>");
                assert!(output.contains("<prompt Passphrase for the Keychain key"), "{output:?}");
                session.answer(Answer::Text(Some("generated passphrase".into())));
            }
            let output = collect_until(&mut session, "welcome");
            assert!(!output.contains("generated passphrase"), "passphrase must not leak");
            if saved { assert!(!output.contains("<prompt"), "{output:?}"); }
        }
    }

    #[test]
    fn a_wrong_saved_password_falls_back_to_asking() {
        let dir = tempfile::tempdir().unwrap();
        let mut target = target(server::start(), dir.path().join("known_hosts"));
        target.password = Some("stale".into());
        let mut session = ssh(target, 80, 24);
        collect_until(&mut session, "<hostkey");
        session.answer(Answer::HostKey(HostKeyDecision::Once));
        assert!(collect_until(&mut session, "echo=false>").contains("<prompt root@127.0.0.1's password"));
    }

    #[test]
    fn draft_uses_the_terminal_connection() {
        let dir = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let remote = root.path().join("Cargo.toml");
        std::fs::write(&remote, b"tokio").unwrap();
        let mut target = target(server::start_with_sftp(root.path().to_owned()), dir.path().join("known_hosts"));
        target.password = Some(server::PASSWORD.into());
        let mut s = ssh(target, 80, 24);
        collect_until(&mut s, "<hostkey");
        s.answer(Answer::HostKey(HostKeyDecision::Once));
        collect_until(&mut s, "welcome");
        let channels = s.channels();
        let draft = crate::draft::Draft::new(dir.path(), s.username().unwrap(), "/Cargo.toml").unwrap();
        let sync = |publish| futures::executor::block_on(draft.sync(&channels, publish)).unwrap();
        sync(false).unwrap();
        assert!(!draft.changed());
        std::fs::write(&draft.path, b"axum").unwrap();
        std::fs::write(&remote, b"another version").unwrap();
        sync(false).unwrap();
        assert_eq!(std::fs::read(&draft.path).unwrap(),b"axum");
        assert!(sync(true).unwrap_err().contains("original has changed"));
        assert_eq!(std::fs::read(&remote).unwrap(), b"another version");
        std::fs::write(&remote, b"tokio").unwrap();
        sync(true).unwrap();
        assert!(!draft.changed());
        assert_eq!(std::fs::read(&remote).unwrap(),b"axum");
    }

    #[test]
    fn plain_tcp_and_telnet_exchange_bytes_on_loopback() {
        use std::io::{Read, Write};
        for telnet in [false, true] {
            let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let port = listener.local_addr().unwrap().port();
            let task = std::thread::spawn(move || {
                let (mut socket, _) = listener.accept().unwrap();
                socket.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
                if telnet {
                    socket.write_all(&[255, 251]).unwrap();
                    socket.write_all(&[1]).unwrap();
                    let mut reply = [0; 3];
                    socket.read_exact(&mut reply).unwrap();
                    assert_eq!(reply, [255, 253, 1]);
                }
                socket.write_all(b"welcome").unwrap();
                let mut line = vec![0; if telnet { 4 } else { 3 }];
                socket.read_exact(&mut line).unwrap();
                assert_eq!(line, if telnet { &b"ok\r\n"[..] } else { &b"ok\r"[..] });
            });
            let mut s = tcp("127.0.0.1".into(), port, telnet, None);
            assert!(collect_until(&mut s, "welcome").contains("welcome"));
            s.write(b"ok\r");
            task.join().unwrap();
        }
    }


    #[test]
    fn missing_vpn_blocks_ssh_jump_and_tcp_before_dial() {
        let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let dir = tempfile::tempdir().unwrap();
        let vpn = Some(uuid::Uuid::new_v4());
        let mut direct = target(port, dir.path().join("known_hosts"));
        let mut via = direct.clone();
        direct.options.vpn = vpn;
        assert!(!openssh_available(&direct));
        via.options.gateway = Some(Ok(Box::new(direct.clone())));
        for mut session in [ssh(direct, 80, 24), ssh(via, 80, 24), tcp("127.0.0.1".into(), port, false, vpn)] {
            let result = collect_until(&mut session, "<closed");
            assert!(result.contains("VPN") && result.contains("<closed"), "{result}");
        }
        assert_eq!(listener.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
    }

    #[test]
    fn explorer_changes_files_on_the_terminal_connection() {
        use crate::remote_fs::{explorer::{job, Action, Event}, Operation};
        use crate::transfer::Direction;
        let root = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        let port = server::start_with_sftp(root.path().to_owned());
        let mut session = ssh(target(port, state.path().join("known_hosts")), 80, 24);
        assert!(collect_until(&mut session, "<hostkey").contains("<hostkey"));
        session.answer(Answer::HostKey(HostKeyDecision::Once));
        assert!(collect_until(&mut session, "echo=false>").contains("echo=false>"));
        session.answer(Answer::Text(Some(server::PASSWORD.into())));
        assert!(collect_until(&mut session, "welcome").contains("welcome"));
        let run = |op| futures::executor::block_on(async {
            let mut events = session.explore(op);
            let mut _control = None;
            let mut results = Vec::new();
            while let Some(event) = events.next().await {
                match event {
                    Event::Progress(_) => {}
                    Event::Control(c) => _control = Some(c),
                    Event::Conflict(path, tx) => { assert_eq!(path, "/dir/item"); tx.send(false).unwrap(); }
                    Event::Retry(error) => panic!("{error}"),
                    Event::Results(items) => results = items,
                    Event::Done(outcome) => return outcome.map(|_|results),
                }
            }
            panic!("disconnected")
        });
        run(Action::Create("/item".into())).unwrap();
        std::fs::write(root.path().join("item"), b"sample").unwrap();
        assert!(run(Action::Create("/item".into())).is_err());
        run(Action::Change(vec![Operation::MakeDir("/dir".into())])).unwrap();
        let item = || job(Direction::Download, "/".into(), "/dir".into(), "item".into(), false);
        run(Action::Copy(vec![item()])).unwrap();
        assert!(run(Action::Copy(vec![item()])).is_err());
        assert_eq!(run(Action::Search("/".into(), "item".into())).unwrap().len(), 2);
        assert_eq!(run(Action::Usage("/dir".into())).unwrap()[0].1.size, 6);
        for name in ["test.zip", "test.tar.gz"] {
            run(Action::Compress(vec![item()], format!("/{name}"))).unwrap();
            run(Action::Extract(vec![job(Direction::Download, "/".into(), String::new(), name.into(), false)])).unwrap();
            assert_eq!(std::fs::read(root.path().join(format!("{name}.unpacked/item"))).unwrap(), b"sample");
        }
        run(Action::Change(vec![Operation::Remove { path: "/dir".into(), is_dir: true }])).unwrap();
        assert!(!root.path().join("dir").exists());
    }

    #[test]
    fn ssh_asks_to_trust_new_host_then_password_then_runs_shell() {
        let dir = tempfile::tempdir().unwrap();
        let known_hosts = dir.path().join("known_hosts");
        let mut target = target(server::start(), known_hosts.clone());
        target.username = None;
        let mut session = ssh(target, 100, 30);

        let output = collect_until(&mut session, "<hostkey");
        assert!(output.contains("<stage Connecting>") && output.contains("<stage Verifying>"), "{output:?}");
        assert!(output.contains("<hostkey ED25519 "), "{output:?}");
        session.answer(Answer::HostKey(HostKeyDecision::Save));
        let mut login = crate::login::LoginState::default();
        for (prompt, echo, input) in [("Username", true, "root"), ("root@127.0.0.1's password", false, server::PASSWORD)] {
            let expected = format!("<prompt {prompt} echo={echo}>");
            let output = collect_until(&mut session, &expected);
            assert!(output.contains(&expected), "{output:?}");
            login.apply(LoginEvent::Prompt { text: prompt.into(), echo });
            login.input.push_str(input);
            let typed = login.take_text_answer().unwrap();
            session.answer(login.answer(typed).unwrap());
            assert!(login.question.is_none());
        }
        let output = collect_until(&mut session, "welcome");
        assert!(output.contains("<stage Ready>"), "{output:?}");
        assert!(output.contains("pty xterm-256color 100x30"), "{output:?}");
        assert!(!output.contains(server::PASSWORD), "password must not leak");

        session.run_command("printf first\r\nprintf second");
        session.write(b"ls");
        let output = collect_until(&mut session, "echo:ls");
        assert!(output.contains("echo:printf first\rprintf secondecho:\recho:ls"), "{output:?}");
        assert!(std::fs::read_to_string(&known_hosts).unwrap().contains("ssh-ed25519"));
    }

    #[test]
    fn ssh_refuses_a_changed_host_key() {
        let dir = tempfile::tempdir().unwrap();
        let known_hosts = dir.path().join("known_hosts");
        let port = server::start();
        let other = russh::keys::PrivateKey::from(russh::keys::ssh_key::private::Ed25519Keypair::from_seed(&[8; 32]));
        crate::known_hosts::learn("127.0.0.1", port, other.public_key(), &known_hosts).unwrap();

        let mut session = ssh(target(port, known_hosts), 80, 24);
        let output = collect_until(&mut session, "<closed");
        assert!(output.contains("<changed>"), "{output:?}");
        assert!(output.contains("Host key verification failed"), "{output:?}");
        assert!(!output.contains("<hostkey"), "a changed key is never offered for trust: {output:?}");
    }

    #[test]
    fn declining_the_host_key_closes_the_session() {
        let dir = tempfile::tempdir().unwrap();
        let mut session = ssh(target(server::start(), dir.path().join("known_hosts")), 80, 24);
        collect_until(&mut session, "<hostkey");
        session.answer(Answer::HostKey(HostKeyDecision::Reject));
        assert!(collect_until(&mut session, "<closed").contains("Host key verification failed"));
        assert!(!dir.path().join("known_hosts").exists());
    }

    #[test]
    fn continue_trusts_the_key_without_saving_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut session = ssh(target(server::start(), dir.path().join("known_hosts")), 80, 24);
        collect_until(&mut session, "<hostkey");
        session.answer(Answer::HostKey(HostKeyDecision::Once));
        collect_until(&mut session, "echo=false>");
        session.answer(Answer::Text(Some(server::PASSWORD.into())));
        assert!(collect_until(&mut session, "welcome").contains("welcome"));
        assert!(!dir.path().join("known_hosts").exists());
    }

    #[test]
    fn unreachable_host_reports_the_error() {
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let dir = tempfile::tempdir().unwrap();
        let mut session = ssh(target(port, dir.path().join("kh")), 80, 24);
        let output = collect_until(&mut session, "<closed");
        assert!(output.contains(&format!("connect to host 127.0.0.1:{port}")), "{output:?}");
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn retries_only_the_unreachable_local_address() {
        use std::{cell::Cell, future::ready, io::Error, net::SocketAddr};

        let local: SocketAddr = "10.0.0.1:22".parse().unwrap();
        let refused: SocketAddr = "10.0.0.2:22".parse().unwrap();
        let public: SocketAddr = "192.0.2.1:22".parse().unwrap();
        let notice = Cell::new(0);
        let mut attempts = Vec::new();
        let result = connect_macos_tcp(
            [local, refused, public],
            |endpoint| {
                let allowed = endpoint == local && attempts.contains(&local);
                attempts.push(endpoint);
                ready(if allowed {
                    Ok(endpoint)
                } else {
                    Err(Error::from_raw_os_error(if endpoint == refused {
                        libc::ECONNREFUSED
                    } else {
                        libc::EHOSTUNREACH
                    }))
                })
            },
            async { notice.set(notice.get() + 1) },
        )
        .await
        .unwrap();
        assert_eq!(result, local);
        assert_eq!(attempts, [local, refused, public, local]);
        assert_eq!(notice.get(), 1);
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn unreachable_local_address_respects_the_connection_deadline() {
        use std::{cell::Cell, future::ready, io::Error};

        let attempts = Cell::new(0);
        let result = tokio::time::timeout(
            Duration::from_millis(20),
            connect_macos_tcp(
                ["[fd00::1]:22".parse().unwrap()],
                |_| {
                    attempts.set(attempts.get() + 1);
                    ready(Err::<(), _>(Error::from_raw_os_error(libc::EHOSTUNREACH)))
                },
                async {},
            ),
        )
        .await;
        assert!(result.is_err());
        assert_eq!(attempts.get(), 1);
    }

    #[test]
    fn parses_quick_connect_input() {
        let t = parse_destination("ssh root@10.0.0.1:2001").unwrap();
        assert_eq!((t.username.as_deref(), t.host.as_str(), t.port), (Some("root"), "10.0.0.1", 2001));
        assert_eq!(parse_destination("example.com").unwrap().username, None);
        assert!(parse_destination("").is_none());
        assert!(parse_destination("two words").is_none());
        assert!(parse_destination("@host").is_none());
    }

    #[test]
    fn parses_host_with_port() {
        let t = SshTarget::new("example.com:2001", None);
        assert_eq!((t.host.as_str(), t.port), ("example.com", 2001));
        assert_eq!(SshTarget::new("example.com", None).port, 22);
    }

    #[test]
    fn serial_charsets_translate_both_ways() {
        let mut cp1251 = Charset::new(crate::serial::encoding("windows-1251").unwrap());
        assert_eq!(cp1251.decode(&[0xcf, 0xf0, 0xe8]), "При".as_bytes());
        assert_eq!(cp1251.encode("да".as_bytes()), [0xe4, 0xe0]);
        let mut sjis = Charset::new(crate::serial::encoding("Shift_JIS").unwrap());
        let mut out = sjis.decode(&[0x82]);
        out.extend(sjis.decode(&[0xa0]));
        assert_eq!(out, "あ".as_bytes(), "a character split between reads");
        let mut utf8 = Charset::new(encoding_rs::UTF_8);
        assert_eq!(utf8.decode(b"\x1b[0m ok"), b"\x1b[0m ok");
    }

    #[test]
    fn a_port_the_system_does_not_list_is_refused() {
        let options = crate::serial::SerialOptions { path: "/dev/not-a-port".into(), ..Default::default() };
        assert!(serial(&options).err().unwrap().contains("not found"));
    }
}
