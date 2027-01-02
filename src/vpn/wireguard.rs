use super::{network::RUNTIME, tr};
use base64::{engine::general_purpose::STANDARD, Engine};
use boringtun::{
    noise::{Tunn, TunnResult},
    x25519::{PublicKey, StaticSecret},
};
use ipnet::IpNet;
use openvpn_rust_bindings::{CoreEvent, EngineEvents, Route, TunSettings};
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::UdpSocket;
use tokio::sync::{mpsc, watch};
use zeroize::Zeroizing;

pub(super) fn invalid() -> String {
    tr("Choose a WireGuard .conf with one interface and one peer. Scripts are not supported.")
        .into()
}

fn lines(source: &str) -> impl Iterator<Item = &str> {
    source
        .trim_start_matches('\u{feff}')
        .lines()
        .map(|line| line.split('#').next().unwrap_or_default().trim())
        .filter(|line| !line.is_empty())
}

pub(super) fn endpoint(source: &str) -> &str {
    lines(source)
        .filter_map(|line| line.split_once('='))
        .find(|(k, _)| k.trim().eq_ignore_ascii_case("Endpoint"))
        .map_or("", |(_, value)| value.trim())
}

fn key(value: &str) -> Result<Zeroizing<[u8; 32]>, String> {
    let mut bytes = Zeroizing::new([0u8; 32]);
    if STANDARD.decode_slice(value, &mut *bytes) != Ok(32) || *bytes == [0; 32] {
        return Err(invalid());
    }
    Ok(bytes)
}

fn network(value: &str) -> Result<IpNet, String> {
    let value = value.trim();
    if let Ok(ip) = value.parse::<IpAddr>() {
        return Ok(ip.into());
    }
    value.parse().map_err(|_| invalid())
}

pub(super) struct Config {
    private: Zeroizing<[u8; 32]>,
    public: [u8; 32],
    shared: Option<Zeroizing<[u8; 32]>>,
    remote: (String, u16),
    listen: u16,
    keepalive: Option<u16>,
    settings: TunSettings,
    allowed: Vec<IpNet>,
}

impl Config {
    pub(super) fn parse(source: &str) -> Result<Self, String> {
        if source.len() > super::profile::MAX_CONFIG {
            return Err(invalid());
        }
        let (mut private, mut public, mut shared, mut remote) = (None, None, None, None);
        let mut settings = TunSettings::default();
        let mut allowed = Vec::new();
        let mut listen = None;
        let mut keepalive = None;
        let mut section = "";
        for line in lines(source) {
            if line.eq_ignore_ascii_case("[Interface]") && section.is_empty() {
                section = "interface";
                continue;
            }
            if line.eq_ignore_ascii_case("[Peer]") && section == "interface" {
                section = "peer";
                continue;
            }
            let (field, value) = line.split_once('=').ok_or_else(invalid)?;
            let value = value.trim();
            match (section, field.trim().to_ascii_lowercase().as_str()) {
                ("interface", "privatekey") if private.is_none() => private = Some(key(value)?),
                ("interface", "listenport") if listen.is_none() => {
                    listen = Some(value.parse().map_err(|_| invalid())?)
                }
                ("interface", "mtu") if settings.mtu.is_none() => {
                    let mtu = value.parse::<u16>().map_err(|_| invalid())?;
                    if !(576..=65475).contains(&mtu) {
                        return Err(invalid());
                    }
                    settings.mtu = Some(mtu);
                }
                ("interface", "address") => {
                    for part in value.split(',') {
                        let net = network(part)?;
                        if net.addr().is_unspecified() || net.addr().is_multicast() {
                            return Err(invalid());
                        }
                        match net {
                            IpNet::V4(ip) if settings.addr4.is_none() => {
                                settings.addr4 = Some((ip.addr(), ip.prefix_len()))
                            }
                            IpNet::V6(ip) if settings.addr6.is_none() => {
                                settings.addr6 = Some((ip.addr(), ip.prefix_len()))
                            }
                            _ => return Err(invalid()),
                        }
                    }
                }
                ("interface", "dns") => {
                    for part in value.split(',').map(str::trim) {
                        if let Ok(ip) = part.parse::<IpAddr>() {
                            if ip.is_unspecified() || ip.is_multicast() {
                                return Err(invalid());
                            }
                            settings.dns.push(SocketAddr::new(ip, 53));
                        } else if crate::session::route::valid_hostname(part) && part.len() <= 253 {
                            settings.domains.push(part.to_owned());
                        } else {
                            return Err(invalid());
                        }
                    }
                }
                ("peer", "publickey") if public.is_none() => public = Some(*key(value)?),
                ("peer", "presharedkey") if shared.is_none() => shared = Some(key(value)?),
                ("peer", "persistentkeepalive") if keepalive.is_none() => {
                    keepalive = Some(if value.eq_ignore_ascii_case("off") {
                        0
                    } else {
                        value.parse().map_err(|_| invalid())?
                    });
                }
                ("peer", "endpoint") if remote.is_none() => {
                    let (host, port) =
                        crate::session::route::endpoint(value, 0).ok_or_else(invalid)?;
                    if host.len() > 253 {
                        return Err(invalid());
                    }
                    remote = Some((host.to_owned(), port));
                }
                ("peer", "allowedips") => {
                    for part in value.split(',') {
                        let net = network(part)?.trunc();
                        match net {
                            IpNet::V4(ip) => settings.routes4.push(Route {
                                address: ip.addr(),
                                prefix: ip.prefix_len(),
                                metric: None,
                            }),
                            IpNet::V6(ip) => settings.routes6.push(Route {
                                address: ip.addr(),
                                prefix: ip.prefix_len(),
                                metric: None,
                            }),
                        }
                        allowed.push(net);
                    }
                }
                _ => return Err(invalid()),
            }
        }
        if !(settings.addr4.is_some() && !settings.routes4.is_empty()
            || settings.addr6.is_some() && !settings.routes6.is_empty())
        {
            return Err(invalid());
        }
        settings.block4 =
            settings.addr4.is_none() && settings.routes4.iter().any(|r| r.prefix == 0);
        settings.block6 =
            settings.addr6.is_none() && settings.routes6.iter().any(|r| r.prefix == 0);
        if settings.block4 {
            settings.routes4.clear();
        }
        if settings.block6 {
            settings.routes6.clear();
        }
        settings.mtu.get_or_insert(1420);
        Ok(Self {
            private: private.ok_or_else(invalid)?,
            public: public.ok_or_else(invalid)?,
            shared,
            remote: remote.ok_or_else(invalid)?,
            keepalive: keepalive.filter(|&k| k != 0),
            listen: listen.unwrap_or(0),
            allowed,
            settings,
        })
    }

    async fn run(
        self,
        mut packets: mpsc::Receiver<Vec<u8>>,
        events: &dyn EngineEvents,
    ) -> io::Result<()> {
        let remote = tokio::net::lookup_host((self.remote.0.as_str(), self.remote.1))
            .await?
            .next()
            .ok_or(io::ErrorKind::AddrNotAvailable)?;
        let socket =
            UdpSocket::bind((if remote.is_ipv4() { "0.0.0.0" } else { "::" }, self.listen)).await?;
        socket.connect(remote).await?;
        let mut tunnel = Tunn::new(
            StaticSecret::from(*self.private),
            PublicKey::from(self.public),
            self.shared.map(|v| *v),
            self.keepalive,
            rand10::random::<u32>() >> 8,
            None,
        );
        let mut settings = Some(self.settings);
        let mut input = vec![0; 65536];
        let mut output = vec![0; 65536];
        let mut timer = tokio::time::interval(Duration::from_millis(250));
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        let allowed = |ip: IpAddr| self.allowed.iter().any(|net| net.contains(&ip));
        if let TunnResult::WriteToNetwork(packet) =
            tunnel.format_handshake_initiation(&mut output, false)
        {
            socket.send(packet).await?;
        } else {
            return Err(io::ErrorKind::InvalidData.into());
        }
        loop {
            let mut result = tokio::select! {
                _ = tokio::time::sleep_until(deadline), if settings.is_some() => return Err(io::ErrorKind::TimedOut.into()),
                _ = timer.tick() => {
                    let result = tunnel.update_timers(&mut output);
                    if matches!(result, TunnResult::Err(_)) {
                        return Err(io::ErrorKind::ConnectionAborted.into());
                    }
                    result
                }
                data = packets.recv() => {
                    let Some(data) = data else { return Ok(()) };
                    if !Tunn::dst_address(&data).is_some_and(allowed) {
                        continue;
                    }
                    tunnel.encapsulate(&data, &mut output)
                }
                size = socket.recv(&mut input) => tunnel.decapsulate(Some(remote.ip()), &input[..size?], &mut output),
            };
            loop {
                match result {
                    TunnResult::WriteToNetwork(packet) => {
                        socket.send(packet).await?;
                        result = tunnel.decapsulate(None, &[], &mut output);
                    }
                    TunnResult::WriteToTunnelV4(packet, src) if allowed(src.into()) => {
                        events.packet(packet);
                        break;
                    }
                    TunnResult::WriteToTunnelV6(packet, src) if allowed(src.into()) => {
                        events.packet(packet);
                        break;
                    }
                    _ => break,
                }
            }
            if tunnel.time_since_last_handshake().is_some() {
                if let Some(mut settings) = settings.take() {
                    settings.remote = Some(remote.ip());
                    events.tun_up(Ok(settings));
                    events.event(CoreEvent {
                        error: false,
                        fatal: false,
                        name: "CONNECTED".into(),
                        info: String::new(),
                    });
                }
            }
        }
    }
}

pub struct Session {
    tx: mpsc::Sender<Vec<u8>>,
    pending: Mutex<Option<(Config, mpsc::Receiver<Vec<u8>>)>>,
    stop: watch::Sender<bool>,
    events: Arc<dyn EngineEvents>,
}

impl Session {
    pub(super) fn new(source: &str, events: Arc<dyn EngineEvents>) -> Result<Self, String> {
        let (tx, rx) = mpsc::channel(512);
        Ok(Self {
            tx,
            pending: Mutex::new(Some((Config::parse(source)?, rx))),
            stop: watch::channel(false).0,
            events,
        })
    }

    pub(super) fn send_packet(&self, packet: &[u8]) -> bool {
        packet.len() <= 65475 && self.tx.try_send(packet.to_vec()).is_ok()
    }

    pub(super) fn connect(&self) -> Result<(), &'static str> {
        let (config, rx) = self.pending.lock().unwrap().take().ok_or("Disconnected")?;
        let mut stopped = self.stop.subscribe();
        let result = RUNTIME.block_on(async {
            tokio::select! {
                _ = stopped.wait_for(|v| *v) => Ok(()),
                result = config.run(rx, self.events.as_ref()) => result,
            }
        });
        self.events.tun_down();
        result.map_err(|error| match error.kind() {
            io::ErrorKind::TimedOut => "VPN connection timed out.",
            _ => "Could not establish the VPN connection.",
        })
    }

    pub(super) fn stop(&self) {
        self.stop.send_replace(true);
    }
}
