use super::{network::Network, tr, Lease};
use crate::ping::Reply;
use crate::session::route::valid_hostname;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, Ipv6Addr, Shutdown, TcpStream};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::time::timeout;

pub(crate) fn attach(command: &mut portable_pty::CommandBuilder) -> Result<Option<Lease>, String> {
    let Some(Ok(catalog)) = super::CATALOG.get() else { return Ok(None) };
    let slots = catalog.slots.lock().unwrap();
    let mut selected = None;
    for slot in slots.iter() {
        let state = slot.state.try_lock().map_err(|_| tr("Connecting to VPN…"))?;
        if state.usage.manual && selected.replace(slot.clone()).is_some() {
            return Err(tr("Keep only one VPN connected manually before opening a local terminal.").into());
        }
    }
    drop(slots);
    let Some(slot) = selected else { return Ok(None) };
    let mut state = slot.state.try_lock().map_err(|_| tr("Connecting to VPN…"))?;
    if !state.usage.manual {
        return Err(tr("Disconnected").into());
    }
    let network = slot.driver.network().ok_or_else(|| tr("Disconnected"))?;
    state.usage.sessions += 1;
    drop(state);
    let mut lease = Lease { slot, network: Some(network), relay: None };
    let (port, token) = lease.listen(None).map_err(|e| e.to_string())?;
    let proxy = format!("socks5h://termian:{token}@127.0.0.1:{port}");
    for key in ["ALL_PROXY", "all_proxy", "HTTP_PROXY", "http_proxy", "HTTPS_PROXY", "https_proxy"] {
        command.env(key, &proxy);
    }
    for key in ["NO_PROXY", "no_proxy"] {
        command.env(key, "localhost,127.0.0.1,::1");
    }
    command.env("TERMIAN_VPN_CLIENT", std::env::current_exe().map_err(|e| e.to_string())?);
    command.env("TERMIAN_VPN_SSH", r#"ProxyCommand="$TERMIAN_VPN_CLIENT" --vpn-connect %h %p"#);
    command.env("TERMIAN_VPN_PORT", port.to_string());
    command.env("TERMIAN_VPN_TOKEN", token);
    super::CHANGED.send_replace(());
    Ok(Some(lease))
}

async fn destination(socket: &mut tokio::net::TcpStream, token: &str) -> io::Result<(bool, String, u16)> {
    let denied = || io::Error::from(io::ErrorKind::PermissionDenied);
    let socks = match socket.read_u8().await? {
        5 => true,
        0 => false,
        _ => return Err(denied()),
    };
    if socks {
        let mut methods = vec![0; socket.read_u8().await? as usize];
        socket.read_exact(&mut methods).await?;
        if !methods.contains(&2) {
            socket.write_all(&[5, 255]).await?;
            return Err(denied());
        }
        socket.write_all(&[5, 2]).await?;
        let mut auth = [0; 10];
        socket.read_exact(&mut auth).await?;
        if &auth != b"\x01\x07termian\x20" {
            return Err(denied());
        }
    }
    let mut supplied = [0; 32];
    socket.read_exact(&mut supplied).await?;
    if supplied != token.as_bytes() {
        return Err(denied());
    }
    let kind = if socks {
        socket.write_all(&[1, 0]).await?;
        let mut header = [0; 4];
        socket.read_exact(&mut header).await?;
        if header[..3] != [5, 1, 0] {
            return Err(denied());
        }
        header[3]
    } else {
        3
    };
    let host = match kind {
        1 => Ipv4Addr::from(socket.read_u32().await?).to_string(),
        4 => Ipv6Addr::from(socket.read_u128().await?).to_string(),
        3 => {
            let mut name = vec![0; socket.read_u8().await? as usize];
            socket.read_exact(&mut name).await?;
            let host = String::from_utf8(name).map_err(|_| denied())?;
            if socks && host.starts_with('[') && host.ends_with(']') {
                host[1..host.len() - 1].parse::<Ipv6Addr>().map_err(|_| denied())?.to_string()
            } else {
                host
            }
        }
        _ => return Err(denied()),
    };
    let port = socket.read_u16().await?;
    if !valid_hostname(&host) || (socks && port == 0) {
        return Err(denied());
    }
    Ok((socks, host, port))
}

pub(super) async fn serve(mut local: tokio::net::TcpStream, network: &Network, token: &str) -> io::Result<()> {
    let (socks, host, port) = timeout(Duration::from_secs(3), destination(&mut local, token)).await??;
    if port == 0 {
        if network.is_proxy() {
            return local.write_all(b"proxy").await;
        }
        let (reply, address) = timeout(Duration::from_secs(10), network.probe(&host, 0, false)).await?;
        let result = match (reply, address) {
            (Reply::Echo(Some(ms)), Some(ip)) => format!("reply from {ip}: time={ms:.2} ms"),
            (Reply::Unresolved, _) => "unresolved".into(),
            (Reply::NoReply, _) => "timeout".into(),
            _ => "disconnected".into(),
        };
        return local.write_all(result.as_bytes()).await;
    }
    let mut remote = match timeout(Duration::from_secs(15), network.connect(&host, port)).await {
        Ok(Ok(stream)) => stream,
        _ => {
            if socks {
                local.write_all(&[5, 5, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
            }
            return Err(io::ErrorKind::NotConnected.into());
        }
    };
    if socks {
        local.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
    }
    tokio::io::copy_bidirectional(&mut local, &mut remote).await?;
    Ok(())
}

fn request(host: &str, port: u16) -> io::Result<TcpStream> {
    let invalid = || io::Error::from(io::ErrorKind::InvalidInput);
    let relay = std::env::var("TERMIAN_VPN_PORT").ok().and_then(|v| v.parse::<u16>().ok()).ok_or_else(invalid)?;
    let token = std::env::var("TERMIAN_VPN_TOKEN").map_err(|_| invalid())?;
    if token.len() != 32 || !valid_hostname(host) || host.len() > 255 {
        return Err(invalid());
    }
    let mut socket = TcpStream::connect((Ipv4Addr::LOCALHOST, relay))?;
    socket.write_all(&[0])?;
    socket.write_all(token.as_bytes())?;
    socket.write_all(&[host.len() as u8])?;
    socket.write_all(host.as_bytes())?;
    socket.write_all(&port.to_be_bytes())?;
    Ok(socket)
}

pub fn command(mode: &str) -> io::Result<bool> {
    let args: Vec<_> = std::env::args().skip(2).collect();
    if mode == "--vpn-connect" {
        let [host, port] = args.as_slice() else { return Ok(false) };
        let Some(port) = port.parse::<u16>().ok().filter(|p| *p != 0) else { return Ok(false) };
        let mut socket = request(host, port)?;
        let mut tx = socket.try_clone()?;
        std::thread::spawn(move || {
            let _ = io::copy(&mut io::stdin().lock(), &mut tx);
            let _ = tx.shutdown(Shutdown::Write);
        });
        let mut output = io::stdout().lock();
        let mut buf = [0; 16384];
        let mut received = false;
        loop {
            let n = socket.read(&mut buf)?;
            if n == 0 {
                return Ok(received);
            }
            output.write_all(&buf[..n])?;
            output.flush()?;
            received = true;
        }
    }
    let (host, count) = match args.as_slice() {
        [host] => (host, None),
        [flag, n, host] if flag == "-c" => (host, Some(n.parse::<u32>().map_err(|_| io::ErrorKind::InvalidInput)?)),
        _ => {
            eprintln!("ping [-c count] host");
            return Ok(false);
        }
    };
    let mut received = false;
    for sequence in 0..count.unwrap_or(u32::MAX) {
        let start = std::time::Instant::now();
        let socket = request(host, 0)?;
        socket.set_read_timeout(Some(Duration::from_secs(12)))?;
        let mut result = String::new();
        socket.take(128).read_to_string(&mut result)?;
        if result.starts_with("reply from ") {
            received = true;
        } else if result != "timeout" {
            let message = match result.as_str() {
                "unresolved" => "unknown host",
                "proxy" => "TCP proxies do not support ICMP",
                _ => "VPN disconnected",
            };
            eprintln!("ping: {host}: {message}");
            return Ok(false);
        }
        println!("icmp_seq={sequence} {result}");
        if count != Some(sequence + 1) {
            std::thread::sleep(Duration::from_secs(1).saturating_sub(start.elapsed()));
        }
    }
    Ok(received)
}
