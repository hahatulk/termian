use crate::ping::Reply;
use futures::{Sink, Stream};
use super::engine::PacketEngine;
use crate::session::route::Transport;
use openvpn_rust_bindings::TunSettings;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::{LazyLock, Weak};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, watch};
use tokio::time::timeout;
use tokio_smoltcp::device::{AsyncDevice, DeviceCapabilities};
use tokio_smoltcp::smoltcp::{iface, phy, wire::*};
use tokio_smoltcp::{Net, NetConfig};

pub(super) static RUNTIME: LazyLock<tokio::runtime::Runtime> =
    LazyLock::new(|| tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap());

struct Device {
    caps: DeviceCapabilities,
    engine: Weak<PacketEngine>,
    packets: mpsc::Receiver<Vec<u8>>,
}

impl AsyncDevice for Device {
    fn capabilities(&self) -> &DeviceCapabilities {
        &self.caps
    }
}

impl Stream for Device {
    type Item = io::Result<Vec<u8>>;
    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.packets.poll_recv(cx).map(|p| p.map(Ok))
    }
}

impl Sink<Vec<u8>> for Device {
    type Error = io::Error;
    fn poll_ready(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
    fn start_send(self: Pin<&mut Self>, packet: Vec<u8>) -> io::Result<()> {
        self.engine.upgrade().ok_or(io::ErrorKind::NotConnected)?.send_packet(&packet);
        Ok(())
    }
    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
    fn poll_close(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

struct Link {
    local: IpAddr,
    net: Net,
    packets: mpsc::Sender<Vec<u8>>,
}

pub(super) struct Network {
    links: Vec<Link>,
    proxy: Option<super::Profile>,
    dns: Vec<SocketAddr>,
    closed: watch::Sender<bool>,
}

impl Network {
    pub fn proxy(profile: super::Profile) -> Self {
        Self { links: Vec::new(), proxy: Some(profile), dns: Vec::new(), closed: watch::channel(false).0 }
    }

    pub fn new(settings: TunSettings, engine: Weak<PacketEngine>) -> Option<Self> {
        let _entered = RUNTIME.enter();
        let mut links = Vec::new();
        let addresses = [settings.addr4.map(|(ip, _)| IpAddr::V4(ip)), settings.addr6.map(|(ip, _)| IpAddr::V6(ip))];
        for local in addresses.into_iter().flatten().filter(|ip| !ip.is_unspecified() && !ip.is_multicast()) {
            let mut caps = DeviceCapabilities::default();
            caps.medium = phy::Medium::Ip;
            caps.max_transmission_unit = settings.mtu.unwrap_or(1500).clamp(576, 65535) as usize;
            let (packets, rx) = mpsc::channel(512);
            let device = Device { caps, engine: engine.clone(), packets: rx };
            let mut config = iface::Config::new(HardwareAddress::Ip);
            config.random_seed = rand10::random();
            let cidr = IpCidr::new(local.into(), if local.is_ipv4() { 32 } else { 128 });
            let net = Net::new(device, NetConfig::new(config, cidr, vec![local.into()]));
            links.push(Link { local, net, packets });
        }
        if links.is_empty() {
            return None;
        }
        Some(Self { links, proxy: None, dns: settings.dns, closed: watch::channel(false).0 })
    }

    pub fn is_proxy(&self) -> bool {
        self.proxy.is_some()
    }

    pub fn close(&self) {
        self.closed.send_replace(true);
    }

    pub fn receive(&self, packet: &[u8]) -> bool {
        let v4 = match packet.first().map(|b| b >> 4) {
            Some(4) => true,
            Some(6) => false,
            _ => return false,
        };
        self.links.iter().find(|l| l.local.is_ipv4() == v4).is_some_and(|l| l.packets.try_send(packet.to_vec()).is_ok())
    }

    fn link(&self, ip: IpAddr) -> io::Result<&Link> {
        self.links.iter().find(|l| l.local.is_ipv4() == ip.is_ipv4()).ok_or(io::ErrorKind::NetworkUnreachable.into())
    }

    async fn resolve(&self, name: &str) -> io::Result<IpAddr> {
        use dns_parser::{Builder, Packet, QueryClass, QueryType, RData};
        let name = name.trim_matches(['[', ']']).trim_end_matches('.');
        if let Ok(ip) = name.parse() {
            return Ok(ip);
        }
        if name.len() > 253 || name.split('.').any(|p| p.is_empty() || p.len() >= 63) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        if self.dns.is_empty() {
            return Err(io::Error::other(
                crate::language::text("The VPN server did not supply any DNS servers.").to_owned(),
            ));
        }
        let mut failure = "NetworkUnreachable".to_owned();
        for server in &self.dns {
            let Ok(link) = self.link(server.ip()) else { continue };
            let socket = link.net.udp_bind((link.local, 0).into()).await?;
            for target in &self.links {
                let id = rand10::random();
                let mut builder = Builder::new_query(id, true);
                let kind = if target.local.is_ipv4() { QueryType::A } else { QueryType::AAAA };
                builder.add_question(name, false, kind, QueryClass::IN);
                let request = builder.build().map_err(|_| io::ErrorKind::InvalidInput)?;
                socket.send_to(&request, *server).await?;
                let mut data = [0; 4096];
                let (n, peer) = match timeout(Duration::from_secs(2), socket.recv_from(&mut data)).await {
                    Ok(Ok(response)) => response,
                    Ok(Err(error)) => {
                        failure = error.to_string();
                        continue;
                    }
                    Err(_) => {
                        failure = "timeout (2 s)".into();
                        continue;
                    }
                };
                failure = "InvalidData".into();
                if peer != *server {
                    continue;
                }
                let Ok(reply) = Packet::parse(&data[..n]) else { continue };
                if reply.header.id != id || reply.header.query || reply.header.truncated {
                    continue;
                }
                failure =
                    format!("{kind:?} · RCODE={:?} · answers={}", reply.header.response_code, reply.answers.len());
                for answer in reply.answers {
                    match answer.data {
                        RData::A(ip) if target.local.is_ipv4() => return Ok(ip.0.into()),
                        RData::AAAA(ip) if target.local.is_ipv6() => return Ok(ip.0.into()),
                        _ => {}
                    }
                }
            }
        }
        Err(io::Error::other(format!("{}: {failure}", crate::language::text("Could not resolve host"))))
    }

    pub async fn connect(&self, host: &str, port: u16) -> io::Result<tokio::io::DuplexStream> {
        self.connect_traced(host, port, |_| {}).await
    }

    pub(super) async fn connect_traced(
        &self,
        host: &str,
        port: u16,
        resolved: impl FnOnce(IpAddr),
    ) -> io::Result<tokio::io::DuplexStream> {
        let mut closed = self.closed.subscribe();
        if *closed.borrow() {
            return Err(io::ErrorKind::NotConnected.into());
        }
        let mut stream = tokio::select! {
            _ = closed.changed()=> return Err(io::ErrorKind::NotConnected.into()),
            result = async {
                if let Some(proxy) = &self.proxy {
                    return super::proxy::connect(proxy, host, port).await;
                }
                let ip = self.resolve(host).await?;
                resolved(ip);
                let stream = self.link(ip)?.net.tcp_connect((ip,port).into()).await?;
                Ok(Box::new(stream) as Box<dyn Transport>)
            }=>result?,
        };
        let (client, mut peer) = tokio::io::duplex(128 * 1024);
        RUNTIME.spawn(async move {
            tokio::select! {
                _ = closed.changed()=>(),
                _ = tokio::io::copy_bidirectional(&mut stream,&mut peer)=>(),
            }
        });
        Ok(client)
    }

    pub fn check(&self, host: &str, port: u16, tcp_only: bool) -> (Reply, Option<IpAddr>) {
        RUNTIME.block_on(self.probe(host, port, tcp_only))
    }

    pub async fn probe(&self, host: &str, port: u16, tcp_only: bool) -> (Reply, Option<IpAddr>) {
        if *self.closed.borrow() {
            return (Reply::Unavailable, None);
        }
        if let Some(proxy) = &self.proxy {
            if port == 0 {
                return (Reply::Unavailable, None);
            }
            let start = Instant::now();
            let reply = match super::proxy::connect(proxy, host, port).await {
                Ok(_) => Reply::SshPort(start.elapsed().as_secs_f64() * 1000.),
                Err(_) => Reply::NoReply,
            };
            return (reply, host.parse().ok());
        }
        let Ok(ip) = self.resolve(host).await else { return (Reply::Unresolved, None) };
        let Ok(link) = self.link(ip) else { return (Reply::Unavailable, None) };
        if !tcp_only {
            let start = Instant::now();
            if let Ok(Ok(())) = timeout(Duration::from_millis(1200), link.echo(ip)).await {
                return (Reply::Echo(Some(start.elapsed().as_secs_f64() * 1000.)), Some(ip));
            }
        }
        if port != 0 {
            let start = Instant::now();
            if let Ok(Ok(_)) = timeout(Duration::from_secs(4), link.net.tcp_connect((ip, port).into())).await {
                return (Reply::SshPort(start.elapsed().as_secs_f64() * 1000.), Some(ip));
            }
        }
        (Reply::NoReply, Some(ip))
    }
}

impl Link {
    async fn echo(&self, ip: IpAddr) -> io::Result<()> {
        let ident = rand10::random();
        let seq_no = rand10::random();
        let caps = phy::ChecksumCapabilities::default();
        let data = &rand10::random::<[u8; 16]>();
        let payload_len = data.len() + 8;
        let mut buf = [0; 2048];
        match (self.local, ip) {
            (IpAddr::V4(src_addr), IpAddr::V4(dst_addr)) => {
                let sock = self.net.raw_socket(IpVersion::Ipv4, IpProtocol::Icmp).await?;
                let mut req = vec![0; 20 + payload_len];
                Ipv4Repr { src_addr, dst_addr, next_header: IpProtocol::Icmp, payload_len, hop_limit: 64 }
                    .emit(&mut Ipv4Packet::new_unchecked(&mut req), &caps);
                Icmpv4Repr::EchoRequest { ident, seq_no, data }
                    .emit(&mut Icmpv4Packet::new_unchecked(&mut req[20..]), &caps);
                sock.send(&req).await?;
                loop {
                    let n = sock.recv(&mut buf).await?;
                    if let Ok(p) = Ipv4Packet::new_checked(&buf[..n]) {
                        if p.src_addr() == dst_addr
                            && p.payload().first() == Some(&0)
                            && p.payload().get(4..) == Some(&req[24..])
                        {
                            return Ok(());
                        }
                    }
                }
            }
            (IpAddr::V6(src_addr), IpAddr::V6(dst_addr)) => {
                let sock = self.net.raw_socket(IpVersion::Ipv6, IpProtocol::Icmpv6).await?;
                let mut req = vec![0; 40 + payload_len];
                Ipv6Repr { src_addr, dst_addr, next_header: IpProtocol::Icmpv6, payload_len, hop_limit: 64 }
                    .emit(&mut Ipv6Packet::new_unchecked(&mut req));
                Icmpv6Repr::EchoRequest { ident, seq_no, data }.emit(
                    &src_addr,
                    &dst_addr,
                    &mut Icmpv6Packet::new_unchecked(&mut req[40..]),
                    &caps,
                );
                sock.send(&req).await?;
                loop {
                    let n = sock.recv(&mut buf).await?;
                    if let Ok(p) = Ipv6Packet::new_checked(&buf[..n]) {
                        if p.src_addr() == dst_addr
                            && p.payload().first() == Some(&129)
                            && p.payload().get(4..) == Some(&req[44..])
                        {
                            return Ok(());
                        }
                    }
                }
            }
            _ => Err(io::ErrorKind::NetworkUnreachable.into()),
        }
    }
}
