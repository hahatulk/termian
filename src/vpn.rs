use crate::{language::text as tr, profile::ConnectionStep, store::Store};
use serde::{Deserialize, Serialize};
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering},
    Arc, LazyLock, Mutex, OnceLock,
};
use std::time::{Duration, Instant};
use uuid::Uuid;

#[cfg(target_os = "macos")]
mod system;
#[cfg(all(target_os = "macos", feature = "macos-vpn-provider"))]
pub use engine::{configure, PacketEngine};
mod engine;
mod network;
mod profile;
mod proxy;
mod wireguard;
pub mod terminal;
pub use engine::check_passphrase;
pub use profile::{import_ovpn, import_wireguard, Profile};
pub use crate::session::route::ProxyKind;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tunnel {
    pub id: Uuid,
    pub name: String,
    pub profile: Profile,
    pub endpoint: String,
    pub inside: String,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Status {
    Down,
    Starting,
    Up,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Check,
    Test,
    Connect,
    Disconnect,
}

#[derive(Default, Clone, PartialEq, Eq)]
pub struct Usage {
    pub sessions: usize,
    pub manual: bool,
    pub owned: bool,
    pub status: Option<Status>,
    pub message: Option<Result<String, String>>,
}

#[derive(Default)]
struct State {
    usage: Usage,
    failed: Option<(Instant, String)>,
    watching: bool,
}

type Progress = tokio::sync::broadcast::Sender<ConnectionStep>;

fn log_line(event: &str, message: &str) -> ConnectionStep {
    ConnectionStep {
        status: if event == "DATA" { tr("Configuring VPN encryption…") } else { message }.into(),
        line: format!("VPN  {}  {event}  {message}", chrono::Local::now().format("%H:%M:%S%.3f")),
    }
}

struct Slot {
    progress: Progress,
    tunnel: Arc<Tunnel>,
    state: Mutex<State>,
    waiting: AtomicUsize,
    driver: Box<dyn Driver>,
}

trait Driver: Send + Sync {
    fn network(&self) -> Option<Arc<network::Network>> {
        None
    }
    fn status(&self, profile: &Profile) -> Result<Status, String>;
    fn start(&self, profile: &Profile, progress: Progress) -> Result<(), String>;
    fn stop(&self, profile: &Profile) -> Result<(), String>;
}

pub(crate) struct Catalog {
    store: Store,
    slots: Mutex<Vec<Arc<Slot>>>,
}

static CATALOG: OnceLock<Result<Arc<Catalog>, String>> = OnceLock::new();
static CLOSING: AtomicBool = AtomicBool::new(false);
static CHANGED: LazyLock<tokio::sync::watch::Sender<()>> = LazyLock::new(|| tokio::sync::watch::channel(()).0);

pub fn changes() -> tokio::sync::watch::Receiver<()> {
    CHANGED.subscribe()
}

pub(crate) fn init(catalog: Result<Arc<Catalog>, String>) {
    let _ = CATALOG.set(catalog);
}

fn catalog() -> Result<&'static Catalog, String> {
    CATALOG.get().ok_or_else(missing)?.as_deref().map_err(Clone::clone)
}

pub(crate) fn read_profiles(settings: &serde_json::Value) -> Result<Vec<Tunnel>, String> {
    let mut profiles = Vec::new();
    for (key, value) in settings.as_object().into_iter().flatten() {
        let Some(id) = key.strip_prefix(crate::sync::VPN_PREFIX) else { continue };
        let tunnel = Tunnel::deserialize(value).map_err(|_| tr("Cannot read the VPN profiles."))?;
        if id != tunnel.id.to_string() || matches!(tunnel.profile, Profile::Previous { .. }) {
            return Err(tr("Cannot read the VPN profiles.").into());
        }
        validate(&tunnel, profiles.iter())?;
        profiles.push(tunnel);
    }
    Ok(profiles)
}

impl Catalog {
    pub(crate) fn load(base: &Store) -> Result<Arc<Self>, String> {
        let store = base.at(base.path().with_file_name("vpn.bin"));
        let tunnels = store
            .read_data::<Vec<Tunnel>>()
            .map_err(|_| tr("Cannot read the VPN profiles.").to_owned())?
            .unwrap_or_default();
        let mut slots: Vec<Arc<Slot>> = Vec::new();
        for tunnel in tunnels {
            validate(&tunnel, slots.iter().map(|s| s.tunnel.as_ref()))?;
            slots.push(Slot::new(tunnel));
        }
        Ok(Arc::new(Self { store, slots: Mutex::new(slots) }))
    }

    pub(crate) fn export(&self, vault: &mut crate::vault::Vault) -> Vec<Arc<Tunnel>> {
        let tunnels: Vec<_> = self.slots.lock().unwrap().iter().map(|s| s.tunnel.clone()).collect();
        for tunnel in &tunnels {
            if !matches!(tunnel.profile, Profile::Previous { .. }) {
                let key = format!("{}{}", crate::sync::VPN_PREFIX, tunnel.id);
                vault.foreign["settings"][key] = serde_json::json!(tunnel.as_ref());
            }
        }
        tunnels
    }

    pub(crate) fn with_profiles<T>(
        &self,
        vault: &mut crate::vault::Vault,
        operation: impl FnOnce(&mut crate::vault::Vault) -> Result<T, String>,
    ) -> Result<T, String> {
        let mut staged = vault.clone();
        let before = self.export(&mut staged);
        let result = operation(&mut staged)?;
        let mut profiles = read_profiles(&staged.foreign["settings"])?;
        if let Some(settings) = staged.foreign.get_mut("settings").and_then(serde_json::Value::as_object_mut) {
            settings.retain(|key, _| !key.starts_with(crate::sync::VPN_PREFIX));
        }
        let mut slots = self.slots.lock().unwrap();
        if !slots.iter().map(|s| &s.tunnel).eq(&before) {
            return Err(tr("Settings changed during the operation. Check the changes and try again.").into());
        }
        let mut next = Vec::new();
        for slot in slots.iter() {
            if let Some(i) = profiles.iter().position(|t| t.id == slot.tunnel.id) {
                let profile = profiles.remove(i);
                next.push(if profile == *slot.tunnel { slot.clone() } else { Slot::new(profile) });
            } else if matches!(slot.tunnel.profile, Profile::Previous { .. }) {
                next.push(slot.clone());
            }
        }
        next.extend(profiles.into_iter().map(Slot::new));
        if !slots.iter().map(|s| &s.tunnel).eq(next.iter().map(|s| &s.tunnel)) {
            for old in next.iter().filter(|s| matches!(s.tunnel.profile, Profile::Previous { .. })) {
                validate(&old.tunnel, next.iter().filter(|s| !Arc::ptr_eq(s, old)).map(|s| s.tunnel.as_ref()))?;
            }
            self.commit(&mut slots, next)?;
        }
        *vault = staged;
        Ok(result)
    }

    fn commit(&self, slots: &mut Vec<Arc<Slot>>, next: Vec<Arc<Slot>>) -> Result<(), String> {
        for slot in slots.iter().filter(|s| !next.iter().any(|n| Arc::ptr_eq(s, n))) {
            if Arc::strong_count(slot) > 1
                || !slot.state.try_lock().is_ok_and(|s| !s.usage.manual && !s.usage.owned && s.usage.sessions == 0)
            {
                return Err(tr("Disconnect this VPN and close its sessions first.").into());
            }
        }
        self.store
            .save_data(&next.iter().map(|s| s.tunnel.as_ref()).collect::<Vec<_>>())
            .map_err(|_| tr("Cannot save the VPN profiles."))?;
        *slots = next;
        CHANGED.send_replace(());
        Ok(())
    }
}

fn missing() -> String {
    tr("Select a VPN tunnel on this device.").into()
}

fn validate<'a>(tunnel: &Tunnel, others: impl Iterator<Item = &'a Tunnel>) -> Result<(), String> {
    if tunnel.name.is_empty() || tunnel.name.len() > 256 || tunnel.name.chars().any(char::is_control) {
        return Err(tr("Enter a tunnel name.").into());
    }
    for other in others {
        if other.id == tunnel.id
            || other.profile.same(&tunnel.profile)
            || other.name.to_lowercase() == tunnel.name.to_lowercase()
        {
            return Err(tr("This tunnel name or VPN account is already in use.").into());
        }
    }
    for value in [&tunnel.endpoint, &tunnel.inside] {
        if !value.is_empty() {
            probe_address(value)?;
        }
    }
    if tunnel.profile.supported() {
        tunnel.profile.validate()?;
    }
    if matches!(tunnel.profile, Profile::Proxy { .. }) && !tunnel.inside.is_empty() && probe_address(&tunnel.inside)?.port() == 0 {
        return Err(tr("Enter an IP and port to test the proxy.").into());
    }
    Ok(())
}

pub fn tunnels() -> Result<Vec<(Arc<Tunnel>, Option<Usage>)>, String> {
    Ok(catalog()?
        .slots
        .lock()
        .unwrap()
        .iter()
        .map(|slot| {
            let usage = slot.state.try_lock().ok().map(|s| s.usage.clone());
            #[cfg(target_os = "macos")]
            let usage = usage.map(|mut usage| {
                system::usage(slot, &mut usage);
                usage
            });
            (slot.tunnel.clone(), usage)
        })
        .collect())
}

pub fn save(id: Uuid, replacement: Option<Tunnel>) -> Result<(), String> {
    if replacement.as_ref().is_some_and(|t| t.id != id || !t.profile.supported()) {
        return Err(missing());
    }
    let catalog = catalog()?;
    let mut slots = catalog.slots.lock().unwrap();
    let mut next = slots.clone();
    let index = next.iter().position(|s| s.tunnel.id == id).unwrap_or(next.len());
    next.retain(|s| s.tunnel.id != id);
    if let Some(tunnel) = replacement {
        validate(&tunnel, next.iter().map(|s| s.tunnel.as_ref()))?;
        next.insert(index, Slot::new(tunnel));
    }
    catalog.commit(&mut slots, next)
}

fn find(id: Uuid) -> Result<Arc<Slot>, String> {
    catalog()?.slots.lock().unwrap().iter().find(|s| s.tunnel.id == id).cloned().ok_or_else(missing)
}

fn probe_address(value: &str) -> Result<SocketAddr, String> {
    let address = value
        .parse::<IpAddr>()
        .map(|ip| SocketAddr::new(ip, 0))
        .or_else(|_| value.parse::<SocketAddr>().ok().filter(|a| a.port() != 0).ok_or(()));
    address
        .ok()
        .filter(|a| !a.ip().is_unspecified() && !a.ip().is_multicast())
        .ok_or_else(|| tr("Enter an IP address or IP:port.").into())
}

fn probe(value: &str) -> Result<(), String> {
    if value.is_empty() {
        return Ok(());
    }
    let address = probe_address(value)?;
    let reached = if address.port() == 0 {
        matches!(crate::ping::echo_addr(address), crate::ping::Reply::Echo(_))
    } else {
        TcpStream::connect_timeout(&address, Duration::from_secs(4)).is_ok()
    };
    if reached {
        Ok(())
    } else {
        Err(tr("No reply from the VPN test address.").into())
    }
}

impl Slot {
    fn new(tunnel: Tunnel) -> Arc<Self> {
        let driver: Box<dyn Driver> = match tunnel.profile {
            Profile::Proxy { .. } => Box::new(proxy::Client::default()),
            _ => Box::new(engine::Client::default()),
        };
        Arc::new(Self {
            tunnel: Arc::new(tunnel),
            state: Mutex::default(),
            progress: tokio::sync::broadcast::channel(64).0,
            waiting: AtomicUsize::new(0),
            driver,
        })
    }

    fn status(&self, state: &mut State) -> Result<Status, String> {
        state.usage.status = None;
        let status = self.driver.status(&self.tunnel.profile);
        if matches!(status, Ok(Status::Down) | Err(_)) {
            state.usage.owned = false;
            state.usage.manual = false;
            state.usage.status = Some(Status::Down);
        }
        let status = status?;
        state.usage.status = Some(status);
        Ok(status)
    }

    fn wait(&self, state: &mut State, target: Status, seconds: u64, observed: bool) -> Result<(), String> {
        let until = Instant::now() + Duration::from_secs(seconds);
        loop {
            if CLOSING.load(Ordering::Acquire)
                || (observed && self.progress.receiver_count() == 0 && self.waiting.load(Ordering::Acquire) == 0)
            {
                return Err(tr("Disconnected").into());
            }
            let status = self.status(state)?;
            if target == Status::Up && status == Status::Down {
                return Err(match self.tunnel.profile {
                    Profile::OpenVpn { .. } => tr("Termian could not start OpenVPN."),
                    _ => tr("Could not establish the VPN connection."),
                }
                .into());
            }
            if status == target {
                return Ok(());
            }
            if Instant::now() >= until {
                return Err(tr("VPN connection timed out.").into());
            }
            std::thread::sleep(Duration::from_millis(400));
        }
    }

    fn ensure(&self, state: &mut State, requested: Instant, observed: bool) -> Result<(), String> {
        #[cfg(target_os = "macos")]
        if system::uses_wireguard(self) {
            return Err(tr("WireGuard is active on this Mac. Choose Connect directly to use the system tunnel.").into());
        }
        if let Some((at, error)) = &state.failed {
            if requested <= *at {
                return Err(error.clone());
            }
        }
        let status = self.status(state)?;
        match status {
            Status::Down => {
                self.driver.start(&self.tunnel.profile, self.progress.clone())?;
                state.usage.owned = true;
            }
            Status::Starting | Status::Up => {}
        }
        if status != Status::Up {
            self.wait(state, Status::Up, 60, observed)?;
        }
        Ok(())
    }

    fn stop_if_idle(&self, state: &mut State) -> Result<(), String> {
        if self.waiting.load(Ordering::Acquire) != 0
            || state.usage.sessions != 0
            || state.usage.manual
            || !state.usage.owned
        {
            return Ok(());
        }
        if self.status(state)? == Status::Down {
            return Ok(());
        }
        self.driver.stop(&self.tunnel.profile)?;
        self.wait(state, Status::Down, 15, false)?;
        state.usage.owned = false;
        Ok(())
    }

    fn watch(self: &Arc<Self>, state: &mut State) {
        if state.watching || !state.usage.owned {
            return;
        }
        state.watching = true;
        let slot = Arc::downgrade(self);
        std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_secs(1));
            let Some(slot) = slot.upgrade() else { break };
            let mut state = slot.state.lock().unwrap();
            if !state.usage.owned || CLOSING.load(Ordering::Acquire) {
                state.watching = false;
                break;
            }
            match slot.status(&mut state) {
                Ok(Status::Up) => continue,
                Ok(_) => state.usage.message = None,
                Err(error) => state.usage.message = Some(Err(error)),
            }
            state.watching = false;
            drop(state);
            CHANGED.send_replace(());
            break;
        });
    }

    fn connect(self: &Arc<Self>, state: &mut State, requested: Instant, observed: bool) -> Result<(), String> {
        if CLOSING.load(Ordering::Acquire) {
            return Err(tr("Disconnected").into());
        }
        if let Err(error) = self.ensure(state, requested, observed) {
            let error = self.stop_if_idle(state).err().unwrap_or(error);
            state.failed = Some((Instant::now(), error.clone()));
            state.usage.message = Some(Err(error.clone()));
            return Err(error);
        }
        state.failed = None;
        state.usage.message = None;
        self.watch(state);
        Ok(())
    }

    fn action(self: &Arc<Self>, action: Action) -> Result<(), String> {
        let requested = Instant::now();
        let needs_vpn = matches!(action, Action::Test | Action::Connect);
        if needs_vpn {
            self.waiting.fetch_add(1, Ordering::AcqRel);
        }
        let mut state = self.state.lock().unwrap();
        if needs_vpn {
            self.waiting.fetch_sub(1, Ordering::AcqRel);
        }
        let result = (|| match action {
            Action::Check => {
                self.status(&mut state)?;
                if self.tunnel.endpoint.is_empty() {
                    use crate::ping::{check, Reply};
                    if matches!(self.tunnel.profile, Profile::Proxy { .. }) {
                        proxy::check(&self.tunnel.profile)?;
                        return Ok(tr("VPN endpoint reachable."));
                    }
                    let server = self.tunnel.profile.server();
                    let host = crate::session::route::endpoint(server, 0).map_or(server, |(host, _)| host);
                    match check(host, 0).0 {
                        Reply::Echo(_) => {}
                        Reply::Unresolved => return Err(tr("Could not resolve host").into()),
                        _ => return Err(tr("No ping reply from the VPN server. Try a TCP test address.").into()),
                    }
                } else {
                    probe(&self.tunnel.endpoint)?;
                }
                Ok(tr("VPN endpoint reachable."))
            }
            Action::Test => {
                if matches!(self.tunnel.profile, Profile::Proxy { .. }) && self.tunnel.inside.is_empty() {
                    return Err(tr("Enter an IP and port to test the proxy.").into());
                }
                self.connect(&mut state, requested, false)?;
                let test = if self.tunnel.inside.is_empty() {
                    Ok(())
                } else {
                    let addr = probe_address(&self.tunnel.inside)?;
                    if self.driver.network().is_some_and(|net| {
                        matches!(
                            net.check(&addr.ip().to_string(), addr.port(), addr.port() != 0).0,
                            crate::ping::Reply::Echo(_) | crate::ping::Reply::SshPort(_)
                        )
                    }) {
                        Ok(())
                    } else {
                        Err(tr("No reply from the VPN test address.").to_owned())
                    }
                };
                self.stop_if_idle(&mut state)?;
                test?;
                Ok(tr("VPN connection test passed."))
            }
            Action::Connect => {
                if matches!(self.tunnel.profile, Profile::Proxy { .. }) {
                    proxy::check(&self.tunnel.profile)?;
                }
                self.connect(&mut state, requested, false)?;
                state.usage.manual = true;
                Ok(tr(if matches!(self.tunnel.profile, Profile::Proxy { .. }) { "Connected" } else { "VPN connected manually." }))
            }
            Action::Disconnect => {
                state.usage.manual = false;
                self.stop_if_idle(&mut state)?;
                Ok(if state.usage.sessions != 0 { tr("VPN is still in use.") } else { tr("Disconnected") })
            }
        })();
        state.usage.message = Some(result.clone().map(str::to_owned));
        result.map(|_| ())
    }

    fn acquire(self: Arc<Self>, observed: bool) -> Result<Lease, String> {
        let requested = Instant::now();
        self.waiting.fetch_add(1, Ordering::AcqRel);
        let mut state = self.state.lock().unwrap();
        self.waiting.fetch_sub(1, Ordering::AcqRel);
        self.connect(&mut state, requested, observed)?;
        state.usage.sessions += 1;
        drop(state);
        Ok(Lease { network: self.driver.network(), slot: self, relay: None })
    }

    fn release(&self) {
        let mut state = self.state.lock().unwrap();
        state.usage.sessions -= 1;
        if state.usage.sessions == 0 && !state.usage.manual && matches!(&state.usage.message, Some(Ok(_))) {
            state.usage.message = None;
        }
        if let Err(error) = self.stop_if_idle(&mut state) {
            state.usage.message = Some(Err(error));
        }
    }
}

pub struct Lease {
    slot: Arc<Slot>,
    network: Option<Arc<network::Network>>,
    relay: Option<(tokio::task::JoinHandle<()>, Arc<Mutex<String>>)>,
}

impl Lease {
    pub(crate) fn name(&self) -> &str {
        &self.slot.tunnel.name
    }

    pub fn desktop(&mut self, profile: &mut crate::profile::Profile) -> std::io::Result<()> {
        use crate::profile::{GatewayMode, Protocol};
        use std::io;
        let rdp = profile.protocol == Protocol::Rdp;
        let (host, port) = if rdp && profile.gateway_mode != GatewayMode::Disabled {
            let endpoint = profile.gateway_endpoint().map_err(io::Error::other)?;
            let url = url::Url::parse(&format!("https://{endpoint}")).map_err(io::Error::other)?;
            profile.gateway_mode = GatewayMode::Always;
            (url.host_str().ok_or(io::ErrorKind::InvalidInput)?.to_owned(), url.port().unwrap_or(443))
        } else {
            (profile.host.clone(), profile.port)
        };
        profile.vpn_relay = Some(self.listen(Some((host, port, rdp)))?);
        Ok(())
    }

    pub fn desktop_status(&self) -> Option<String> {
        let (_, status) = self.relay.as_ref()?;
        let status = status.lock().unwrap();
        (!status.is_empty()).then(|| status.clone())
    }

    fn listen(&mut self, destination: Option<(String, u16, bool)>) -> std::io::Result<(u16, String)> {
        use std::io;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let network = self.network.clone().ok_or(io::ErrorKind::NotConnected)?;
        let _entered = network::RUNTIME.enter();
        let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let listener = tokio::net::TcpListener::from_std(listener)?;
        let token = Uuid::new_v4().simple().to_string();
        let endpoint = (listener.local_addr()?.port(), token.clone());
        let status = Arc::new(Mutex::new(String::new()));
        let progress = status.clone();
        let task = network::RUNTIME.spawn(async move {
            let mut tasks = tokio::task::JoinSet::new();
            loop {
                let mut local = tokio::select! {
                    result=listener.accept()=>match result {Ok((socket,_))=>socket,Err(_)=>break},
                    _=tasks.join_next(),if !tasks.is_empty()=>continue,
                };
                if tasks.len() >= 16 {
                    continue;
                }
                let (network, destination, token) = (network.clone(), destination.clone(), token.clone());
                let progress = progress.clone();
                tasks.spawn(async move {
                    let Some((host, port, rdp)) = destination else {
                        let _ = terminal::serve(local, &network, &token).await;
                        return;
                    };
                    let auth = async {
                        if rdp {
                            use base64::{engine::general_purpose::STANDARD, Engine};
                            let expected =
                                format!("Proxy-Authorization: Basic {}", STANDARD.encode(format!("termian:{token}")));
                            let mut request = Vec::new();
                            while request.len() < 4096 && !request.ends_with(b"\r\n\r\n") {
                                request.push(local.read_u8().await?);
                            }
                            Ok::<_, io::Error>(
                                request.starts_with(b"CONNECT ")
                                    && request.ends_with(b"\r\n\r\n")
                                    && request
                                        .split(|&b| b == b'\n')
                                        .any(|line| line.strip_suffix(b"\r") == Some(expected.as_bytes())),
                            )
                        } else {
                            let mut bytes = [0; 32];
                            local.read_exact(&mut bytes).await?;
                            Ok(bytes == token.as_bytes())
                        }
                    };
                    if !matches!(tokio::time::timeout(Duration::from_secs(3), auth).await, Ok(Ok(true))) {
                        let mut status = progress.lock().unwrap();
                        if status.is_empty() {
                            *status = "VPN relay: authentication failed".into();
                        }
                        return;
                    }
                    let started = Instant::now();
                    let mut stage = String::from(if network.is_proxy() { "Proxy CONNECT" } else { "VPN DNS" });
                    *progress.lock().unwrap() = stage.clone();
                    let connect = network.connect_traced(&host, port, |ip| {
                        let family = if ip.is_ipv4() { "IPv4" } else { "IPv6" };
                        stage = format!("VPN TCP {family} :{port}");
                        *progress.lock().unwrap() = stage.clone();
                    });
                    let result = tokio::time::timeout(Duration::from_secs(15), connect).await;
                    let elapsed = started.elapsed().as_millis();
                    let mut remote = match result {
                        Ok(Ok(remote)) => remote,
                        Ok(Err(error)) => {
                            *progress.lock().unwrap() = format!("{stage} · {elapsed} ms · {error}");
                            return;
                        }
                        Err(_) => {
                            *progress.lock().unwrap() = format!("{stage} · timeout ({elapsed} ms)");
                            return;
                        }
                    };
                    *progress.lock().unwrap() = format!("{stage} · {elapsed} ms · OK");
                    if rdp {
                        if let Err(error) = local.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n").await {
                            *progress.lock().unwrap() = format!("VPN relay · HTTP CONNECT: {error}");
                            return;
                        }
                    }
                    if let Err(error) = tokio::io::copy_bidirectional(&mut local, &mut remote).await {
                        *progress.lock().unwrap() = format!("{stage} · I/O: {error}");
                    }
                });
            }
        });
        self.relay = Some((task, status));
        Ok(endpoint)
    }

    pub async fn connect(&self, host: &str, port: u16) -> std::io::Result<tokio::io::DuplexStream> {
        self.network.as_ref().ok_or(std::io::ErrorKind::NotConnected)?.connect(host, port).await
    }

    pub fn check(&self, host: &str, port: u16) -> (crate::ping::Reply, Option<IpAddr>) {
        self.network.as_ref().map_or((crate::ping::Reply::Unavailable, None), |net| net.check(host, port, false))
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        if let Some((relay, _)) = self.relay.take() {
            relay.abort();
        }
        let slot = self.slot.clone();
        std::thread::spawn(move || {
            slot.release();
            CHANGED.send_replace(());
        });
    }
}

pub fn acquire(id: Option<Uuid>) -> Result<Option<Lease>, String> {
    let Some(id) = id else { return Ok(None) };
    let slot = find(id)?;
    let lease = slot.acquire(false);
    CHANGED.send_replace(());
    lease.map(Some)
}

pub(crate) fn sync_proxy(id: Uuid) -> Result<(ureq::Proxy, Lease), String> {
    let mut lease = acquire(Some(id))?.ok_or_else(missing)?;
    let (port, token) = lease.listen(None).map_err(|error| error.to_string())?;
    let proxy = ureq::Proxy::new(format!("socks5://termian:{token}@127.0.0.1:{port}"))
        .map_err(|error| error.to_string())?;
    Ok((proxy, lease))
}

pub async fn acquire_logged(id: Uuid, mut log: impl FnMut(ConnectionStep)) -> Result<Lease, String> {
    let slot = find(id)?;
    log(log_line(slot.tunnel.profile.protocol(), tr("Connecting to VPN…")));
    let mut updates = slot.progress.subscribe();
    let mut task = network::RUNTIME.spawn_blocking(move || {
        let result = slot.acquire(true);
        CHANGED.send_replace(());
        result
    });
    let mut started = false;
    let result = loop {
        tokio::select! {
            biased;
            Ok(line) = updates.recv() => {
                started = true;
                log(line);
            }
            result = &mut task => break result,
        }
    };
    let lease = result.map_err(|_| tr("Could not establish the VPN connection."))??;
    if lease.network.is_none() {
        return Err(tr("Disconnected").into());
    }
    log(log_line("CONNECTED", if started { tr("VPN tunnel ready.") } else { tr("Using the active VPN tunnel.") }));
    Ok(lease)
}

pub fn run(id: Uuid, action: Action) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    let result = system::run(find(id)?, action);
    #[cfg(not(target_os = "macos"))]
    let result = find(id)?.action(action);
    CHANGED.send_replace(());
    result
}

pub fn shutdown() {
    CLOSING.store(true, Ordering::Release);
    #[cfg(target_os = "macos")]
    system::shutdown();
    if let Ok(catalog) = catalog() {
        let slots = catalog.slots.lock().unwrap().clone();
        for slot in slots {
            let mut state = slot.state.lock().unwrap();
            if state.usage.owned {
                let _ = slot.driver.stop(&slot.tunnel.profile);
                state.usage.owned = false;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{mpsc, Barrier};

    struct Fake {
        up: AtomicBool,
        starts: AtomicUsize,
        stopped: mpsc::Sender<()>,
    }

    impl Driver for Arc<Fake> {
        fn status(&self, _: &Profile) -> Result<Status, String> {
            Ok(if self.up.load(Ordering::SeqCst) { Status::Up } else { Status::Down })
        }
        fn start(&self, _: &Profile, _: Progress) -> Result<(), String> {
            self.starts.fetch_add(1, Ordering::SeqCst);
            assert!(!self.up.swap(true, Ordering::SeqCst));
            Ok(())
        }
        fn stop(&self, _: &Profile) -> Result<(), String> {
            assert!(self.up.swap(false, Ordering::SeqCst));
            self.stopped.send(()).unwrap();
            Ok(())
        }
    }

    fn fixture() -> (Arc<Slot>, Arc<Fake>, mpsc::Receiver<()>) {
        let (stopped, rx) = mpsc::channel();
        let driver = Arc::new(Fake { up: AtomicBool::new(false), starts: AtomicUsize::new(0), stopped });
        let tunnel = Tunnel {
            id: Uuid::new_v4(),
            name: "Shared".into(),
            endpoint: String::new(),
            inside: String::new(),
            profile: Profile::OpenVpn {
                config: "client\ndev tun\nremote vpn.invalid\n<ca>\nsample\n</ca>\n".into(),
                username: "test".into(),
                password: "pass".into(),
                passphrase: None,
            },
        };
        let slot = Arc::new(Slot {
            tunnel: Arc::new(tunnel),
            driver: Box::new(driver.clone()),
            progress: tokio::sync::broadcast::channel(64).0,
            waiting: AtomicUsize::new(0),
            state: Mutex::default(),
        });
        (slot, driver, rx)
    }

    #[test]
    fn concurrent_connections_test_and_manual_use_share_one_start() {
        let (slot, driver, stopped) = fixture();
        let barrier = Arc::new(Barrier::new(8));
        let threads: Vec<_> = (0..8)
            .map(|_| {
                let slot = slot.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    slot.acquire(false).unwrap()
                })
            })
            .collect();
        let leases: Vec<_> = threads.into_iter().map(|t| t.join().unwrap()).collect();
        assert_eq!(slot.state.lock().unwrap().usage.sessions, 8);
        for action in [Action::Test, Action::Connect, Action::Connect, Action::Disconnect] {
            slot.action(action).unwrap();
        }
        assert_eq!(driver.starts.load(Ordering::SeqCst), 1);
        assert!(stopped.try_recv().is_err());
        drop(leases);
        stopped.recv_timeout(Duration::from_secs(3)).unwrap();
        assert_eq!(slot.state.lock().unwrap().usage.sessions, 0);
        assert!(!driver.up.load(Ordering::SeqCst));
    }

    #[test]
    fn manual_use_outlives_sessions_and_leaves_external_connections_alone() {
        let (slot, driver, stopped) = fixture();
        let session = slot.clone().acquire(false).unwrap();
        slot.action(Action::Connect).unwrap();
        let mut changed = changes();
        drop(session);
        while slot.state.lock().unwrap().usage.sessions != 0 {
            futures::executor::block_on(changed.changed()).unwrap();
        }
        assert!(driver.up.load(Ordering::SeqCst));
        slot.action(Action::Disconnect).unwrap();
        stopped.recv_timeout(Duration::from_secs(3)).unwrap();
        driver.up.store(true, Ordering::SeqCst);
        for action in [Action::Test, Action::Connect, Action::Disconnect] {
            slot.action(action).unwrap();
        }
        assert_eq!(driver.starts.load(Ordering::SeqCst), 1);
        assert!(driver.up.load(Ordering::SeqCst));
        assert!(stopped.try_recv().is_err());
    }

    #[tokio::test]
    async fn manual_connection_shows_disconnected_after_the_tunnel_exits() {
        let (slot, driver, _) = fixture();
        slot.action(Action::Connect).unwrap();
        let mut changed = changes();
        driver.up.store(false, Ordering::SeqCst);
        tokio::time::timeout(Duration::from_secs(4), async {
            while slot.state.lock().unwrap().usage.manual {
                changed.changed().await.unwrap();
            }
        })
        .await
        .unwrap();
        let state = slot.state.lock().unwrap();
        assert_eq!(state.usage.status, Some(Status::Down));
        assert!(state.usage.message.is_none());
    }

    #[test]
    fn endpoint_check_does_not_dial_and_test_releases_its_connection_on_error() {
        let (mut slot, driver, stopped) = fixture();
        let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let tunnel = Arc::get_mut(&mut Arc::get_mut(&mut slot).unwrap().tunnel).unwrap();
        tunnel.endpoint = addr.clone();
        tunnel.inside = addr;
        slot.action(Action::Check).unwrap();
        assert_eq!(driver.starts.load(Ordering::SeqCst), 0);
        assert!(slot.action(Action::Test).is_err());
        stopped.try_recv().unwrap();
        listener.set_nonblocking(true).unwrap();
        listener.accept().unwrap();
        assert_eq!(listener.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
        drop(listener);
        assert!(slot.action(Action::Test).is_err());
        stopped.try_recv().unwrap();
        assert!(!driver.up.load(Ordering::SeqCst));
        assert!(slot.wait(&mut State::default(), Status::Up, 0, false).is_err());
    }

    #[test]
    fn local_profiles_are_encrypted_and_duplicate_accounts_are_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let base = Store::new(dir.path().join("vault.bin"), [7; 32]);
        init(Catalog::load(&base));
        let (slot, _, _) = fixture();
        let t = slot.tunnel.as_ref();
        save(t.id, Some(t.clone())).unwrap();
        let store = base.at(dir.path().join("vpn.bin"));
        let bytes = std::fs::read(store.path()).unwrap();
        assert!(!bytes.windows(t.name.len()).any(|b| b == t.name.as_bytes()));
        assert!(store.read_data::<Vec<Tunnel>>().unwrap().unwrap() == vec![t.clone()]);
        let alias = Tunnel { id: Uuid::new_v4(), name: "Second".into(), ..t.clone() };
        assert!(save(alias.id, Some(alias)).is_err());
        save(t.id, None).unwrap();
        assert!(acquire(Some(t.id)).is_err());
        assert!(tunnels().unwrap().is_empty());
    }
}
