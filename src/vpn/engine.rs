use super::{log_line, network::Network, tr, Driver, Profile, Progress, Status};
use openssl::pkey::{PKey, Private};
use openvpn_rust_bindings::{CoreEvent, Credentials, Engine, EngineConfig, EngineEvents, SignRequest, TunSettings};
use std::ops::Range;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use zeroize::{Zeroize, Zeroizing};

#[derive(Default)]
pub(super) struct Client(Mutex<Option<Session>>);

struct Session {
    core: Arc<PacketEngine>,
    events: Arc<Events>,
}

struct Events {
    progress: Progress,
    core: OnceLock<Weak<PacketEngine>>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    network: Option<Arc<Network>>,
    connected: bool,
    ended: bool,
    error: Option<&'static str>,
}

impl State {
    fn close(&mut self) {
        if let Some(network) = self.network.take() {
            network.close();
        }
        self.connected = false;
    }
}

fn error(name: &str, detail: &str) -> &'static str {
    match name {
        "AUTH_FAILED" if detail.contains("cipher") => "OpenVPN and the server have no common cipher.",
        "AUTH_FAILED" | "NEED_CREDS" | "DYNAMIC_CHALLENGE" => "The VPN server rejected the login.",
        "CERT_VERIFY_FAIL" | "SSL_CA_MD_TOO_WEAK" | "SSL_CA_KEY_TOO_SMALL" => {
            "OpenVPN could not verify the server certificate."
        }
        "CONNECTION_TIMEOUT" => "VPN connection timed out.",
        "TRANSPORT_ERROR" | "RECONNECTING" => "OpenVPN could not reach the server.",
        "TUN_SETUP_FAILED" | "TUN_ERROR" => "OpenVPN could not set up the private tunnel.",
        s if s.starts_with("TLS_") => "The OpenVPN TLS handshake failed.",
        _ if detail.contains("cert") => "OpenVPN could not read a certificate in the .ovpn file.",
        _ if detail.contains("cipher") => "OpenVPN does not support a cipher or hash in the .ovpn file.",
        _ if detail.contains("tls-auth") || detail.contains("tls-crypt") => {
            "Check the tls-auth or tls-crypt key in the .ovpn file."
        }
        _ => "OpenVPN rejected the settings in the .ovpn file.",
    }
}

impl Events {
    fn report(&self, event: &str, message: &str) {
        if self.progress.receiver_count() > 0 {
            let _ = self.progress.send(log_line(event, message));
        }
    }
}

impl EngineEvents for Events {
    fn event(&self, event: CoreEvent) {
        let stage = match event.name.as_str() {
            "RESOLVE" => Some("Resolving the VPN server address…"),
            "WAIT" | "WAIT_PROXY" => Some("Waiting for the VPN server…"),
            "CONNECTING" => Some("Negotiating TLS…"),
            "AUTH_PENDING" => Some("Waiting for authentication…"),
            "GET_CONFIG" => Some("Requesting tunnel settings…"),
            "ASSIGN_IP" => Some("Configuring the tunnel address…"),
            "ADD_ROUTES" => Some("Processing VPN routes…"),
            "RECONNECTING"
            | "TRANSPORT_ERROR"
            | "TUN_ERROR"
            | "AUTH_FAILED"
            | "NEED_CREDS"
            | "DYNAMIC_CHALLENGE"
            | "CERT_VERIFY_FAIL"
            | "SSL_CA_MD_TOO_WEAK"
            | "SSL_CA_KEY_TOO_SMALL"
            | "CONNECTION_TIMEOUT"
            | "TUN_SETUP_FAILED"
            | "TLS_VERSION_MIN"
            | "TLS_ALERT_PROTOCOL_VERSION"
            | "TLS_ALERT_UNKNOWN_CA"
            | "TLS_ALERT_MISC"
            | "TLS_ALERT_HANDSHAKE_FAILURE"
            | "TLS_ALERT_CERTIFICATE_EXPIRED"
            | "TLS_ALERT_CERTIFICATE_REVOKED"
            | "TLS_ALERT_BAD_CERTIFICATE"
            | "TLS_ALERT_UNSUPPORTED_CERTIFICATE"
            | "TLS_SIGALG_DISALLOWED_OR_UNSUPPORTED" => Some(error(&event.name, &event.info)),
            _ => None,
        };
        if let Some(message) = stage {
            self.report(&event.name, tr(message));
        }
        let mut state = self.state.lock().unwrap();
        if event.name == "CONNECTED" {
            state.connected = state.network.is_some();
        } else if event.fatal || event.name == "RECONNECTING" {
            state.error.get_or_insert(error(&event.name, &event.info));
            state.close();
        }
    }

    fn tun_up(&self, settings: Result<TunSettings, String>) {
        let network = settings.ok().and_then(|s| {
            let family = match (s.addr4, s.addr6) {
                (Some(_), Some(_)) => "IPv4 + IPv6",
                (Some(_), None) => "IPv4",
                (None, Some(_)) => "IPv6",
                _ => return None,
            };
            self.report("TUN", &format!("{family}   MTU: {}   DNS: {}", s.mtu.unwrap_or(1500), s.dns.len()));
            Network::new(s, self.core.get()?.clone())
        });
        let mut state = self.state.lock().unwrap();
        state.close();
        state.network = network.map(Arc::new);
        if state.network.is_none() {
            state.error = Some("Could not establish the VPN connection.");
        }
    }

    fn tun_down(&self) {
        self.state.lock().unwrap().close();
    }

    fn packet(&self, packet: &[u8]) -> bool {
        self.state.lock().unwrap().network.as_ref().is_some_and(|net| net.receive(packet))
    }

    fn log(&self, line: &str) {
        let line = line.trim();
        if line.starts_with("SSL Handshake:") {
            let version = line.rsplit_once(", cipher: ").and_then(|(_, desc)| desc.split_whitespace().nth(1));
            self.report(
                match version {
                    Some("TLSv1.3") => "TLS 1.3",
                    Some("TLSv1.2") => "TLS 1.2",
                    _ => "TLS",
                },
                tr("TLS handshake complete."),
            );
        } else if line.starts_with("PROTOCOL OPTIONS:") {
            for option in line.lines() {
                let Some(cipher) = option.trim().strip_prefix("data channel: cipher ") else { continue };
                match cipher.split(',').next() {
                    Some(
                        name @ ("AES-128-GCM" | "AES-192-GCM" | "AES-256-GCM" | "CHACHA20-POLY1305" | "AES-128-CBC"
                        | "AES-192-CBC" | "AES-256-CBC"),
                    ) => self.report("DATA", name),
                    _ => {}
                }
            }
        } else if line == "Session is ACTIVE" {
            self.report("SESSION", tr("Control channel established."));
        } else if line == "Sending PUSH_REQUEST to server..." {
            self.report("PUSH_REQUEST", tr("Waiting for the server configuration…"));
        }
    }

    fn sign(&self, _: SignRequest) -> Result<String, String> {
        Err("External keys are not supported.".into())
    }
}

fn key_error() -> String {
    tr("OpenVPN could not read the private key. Check its passphrase.").into()
}

fn read_key(input: &str, passphrase: &str) -> Result<(Range<usize>, PKey<Private>), String> {
    let start = input.find("<key>\n").ok_or_else(key_error)? + "<key>\n".len();
    let end = start + input[start..].find("</key>").ok_or_else(key_error)?;
    let pem = &input[start..end];
    if !super::profile::encrypted_key(pem) {
        return Err(key_error());
    }
    let key = PKey::private_key_from_pem_passphrase(pem.as_bytes(), passphrase.as_bytes()).map_err(|_| key_error())?;
    Ok((start..end, key))
}

pub fn check_passphrase(config: &str, passphrase: &str) -> Result<(), String> {
    super::profile::validate_passphrase(passphrase)?;
    read_key(config, passphrase).map(|_| ())
}

fn unlock_key(input: &mut String, passphrase: &str) -> Result<(), String> {
    let (range, key) = read_key(input, passphrase)?;
    let pem = Zeroizing::new(key.private_key_to_pem_pkcs8().map_err(|_| key_error())?);
    input.replace_range(range, std::str::from_utf8(&pem).map_err(|_| key_error())?);
    Ok(())
}

pub enum PacketEngine {
    OpenVpn(Engine),
    WireGuard(super::wireguard::Session),
}

impl PacketEngine {
    pub fn send_packet(&self, packet: &[u8]) -> bool {
        match self {
            Self::OpenVpn(core) => core.send_packet(packet),
            Self::WireGuard(core) => core.send_packet(packet),
        }
    }

    pub fn connect(&self) -> Result<(), &'static str> {
        match self {
            Self::OpenVpn(core) => core.connect().map_err(|e| error(&e.status, &e.message)),
            Self::WireGuard(core) => core.connect(),
        }
    }

    pub fn stop(&self) {
        match self {
            Self::OpenVpn(core) => core.stop(),
            Self::WireGuard(core) => core.stop(),
        }
    }
}

pub fn configure(profile: &Profile, events: Arc<dyn EngineEvents>) -> Result<(Arc<PacketEngine>, &'static str), String> {
    if let Profile::WireGuard { wireguard } = profile {
        let session = super::wireguard::Session::new(wireguard, events)?;
        return Ok((Arc::new(PacketEngine::WireGuard(session)), "UDP"));
    }
    let Profile::OpenVpn { username, password, passphrase, .. } = profile else { return Err(super::missing()) };
    let (mut input, allow_non_preferred_ciphers) = profile.input()?;
    if let Some(passphrase) = passphrase {
        unlock_key(&mut input, passphrase)?;
    }
    let core = Engine::new(events).map_err(|_| tr("Termian could not start OpenVPN."))?;
    let mut config = EngineConfig {
        allow_non_preferred_ciphers,
        profile: std::mem::take(&mut *input),
        conn_timeout_secs: 45,
        gui_version: "Termian".into(),
        ..Default::default()
    };
    let eval = core.eval(&config);
    config.profile.zeroize();
    let eval = eval.map_err(|e| tr(error(&e.status, &e.message)))?;
    let transport = match eval.remote_proto.to_ascii_lowercase().as_str() {
        "udp" | "udp4" | "udp6" => "UDP",
        "tcp" | "tcp4" | "tcp6" | "tcp-client" | "tcp4-client" | "tcp6-client" => "TCP",
        _ => "OpenVPN",
    };
    if eval.external_pki {
        return Err(tr("OpenVPN rejected the settings in the .ovpn file.").into());
    }
    if !eval.autologin || !username.is_empty() {
        core.provide_credentials(&Credentials {
            username: username.clone(),
            password: Zeroizing::new(password.clone()),
            ..Default::default()
        })
        .map_err(|_| tr("Check the VPN username and password."))?;
    }
    Ok((Arc::new(PacketEngine::OpenVpn(core)), transport))
}

impl Session {
    fn start(profile: &Profile, progress: Progress) -> Result<Self, String> {
        let events = Arc::new(Events { progress, core: OnceLock::new(), state: Mutex::default() });
        events.report(profile.protocol(), tr("Checking the VPN profile…"));
        let (core, transport) = configure(profile, events.clone())?;
        events.core.set(Arc::downgrade(&core)).unwrap();
        events.report(transport, tr("Opening the VPN connection…"));
        let session = Self { core: core.clone(), events: events.clone() };
        std::thread::spawn(move || {
            let result = core.connect();
            let mut state = events.state.lock().unwrap();
            if let Err(e) = result {
                state.error.get_or_insert(e);
            }
            state.close();
            state.ended = true;
        });
        Ok(session)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.events.state.lock().unwrap().close();
        self.core.stop();
    }
}

impl Driver for Client {
    fn status(&self, profile: &Profile) -> Result<Status, String> {
        if !matches!(profile, Profile::OpenVpn { .. } | Profile::WireGuard { .. }) {
            return Err(super::missing());
        }
        let mut guard = self.0.lock().unwrap();
        let Some(session) = guard.as_ref() else { return Ok(Status::Down) };
        let state = session.events.state.lock().unwrap();
        let result = if let Some(message) = state.error {
            Err(tr(message).to_owned())
        } else if state.ended {
            Ok(Status::Down)
        } else if state.connected {
            return Ok(Status::Up);
        } else {
            return Ok(Status::Starting);
        };
        drop(state);
        guard.take();
        result
    }

    fn start(&self, profile: &Profile, progress: Progress) -> Result<(), String> {
        *self.0.lock().unwrap() = Some(Session::start(profile, progress)?);
        Ok(())
    }

    fn stop(&self, _: &Profile) -> Result<(), String> {
        self.0.lock().unwrap().take();
        Ok(())
    }

    fn network(&self) -> Option<Arc<Network>> {
        let guard = self.0.lock().unwrap();
        let state = guard.as_ref()?.events.state.lock().unwrap();
        if state.connected {
            state.network.clone()
        } else {
            None
        }
    }
}
