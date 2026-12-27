use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, Read},
    net::{IpAddr, Ipv6Addr, SocketAddr, SocketAddrV6, TcpStream, ToSocketAddrs, UdpSocket},
    path::Path,
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

pub type Result<T> = std::result::Result<T, String>;

pub fn validate_host(host: &str) -> Result<&str> {
    let host = host.trim();
    let host = host
        .strip_prefix('[')
        .and_then(|v| v.strip_suffix(']'))
        .unwrap_or(host);
    if host.is_empty()
        || host.len() > 253
        || host.starts_with('-')
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-:%_".contains(&b))
    {
        return Err("Enter one hostname or IP address.".into());
    }
    Ok(host)
}

pub fn resolve(host: &str, port: u16) -> Result<Vec<SocketAddr>> {
    let host = validate_host(host)?;
    let addresses = if let Some((ip, zone)) = host.split_once('%') {
        let ip: Ipv6Addr = ip.parse().map_err(|_| "Invalid scoped IPv6 address.")?;
        let index = zone
            .parse::<u32>()
            .ok()
            .or_else(|| {
                netdev::get_interfaces()
                    .into_iter()
                    .find(|i| i.name == zone || i.friendly_name.as_deref() == Some(zone))
                    .map(|i| i.index)
            })
            .filter(|n| *n != 0)
            .ok_or("Unknown IPv6 interface.")?;
        vec![SocketAddr::V6(SocketAddrV6::new(ip, port, 0, index))]
    } else {
        (host, port)
            .to_socket_addrs()
            .map_err(|e| e.to_string())?
            .take(16)
            .collect()
    };
    if addresses.is_empty() {
        return Err("No addresses found.".into());
    }
    Ok(addresses)
}

pub fn numeric(a: SocketAddr) -> String {
    match a {
        SocketAddr::V6(s) if s.scope_id() != 0 => format!("{}%{}", s.ip(), s.scope_id()),
        _ => a.ip().to_string(),
    }
}

pub fn ports(input: &str) -> Result<Vec<u16>> {
    let mut list = BTreeSet::new();
    for field in input.split(',') {
        let (a, b) = field.trim().split_once('-').unwrap_or((field, field));
        let parse = |s: &str| {
            s.trim()
                .parse::<u16>()
                .ok()
                .filter(|n| *n != 0)
                .ok_or("Ports must be between 1 and 65535.")
        };
        let (a, b) = (parse(a)?, parse(b)?);
        if a > b || u32::from(b) - u32::from(a) >= 256 {
            return Err("Select at most 256 ports.".into());
        }
        list.extend(a..=b);
        if list.len() > 256 {
            return Err("Select at most 256 ports.".into());
        }
    }
    Ok(list.into_iter().collect())
}

pub fn tcp(
    host: &str,
    ports: Vec<u16>,
    stop: &AtomicBool,
    mut report: impl FnMut(SocketAddr, String),
) -> Result<()> {
    let addrs = resolve(host, 0)?;
    for mut addr in addrs {
        if addr.ip().is_unspecified() || addr.ip().is_multicast() {
            return Err("Select a unicast address.".into());
        }
        for &port in &ports {
            if stop.load(Ordering::Relaxed) {
                return Ok(());
            }
            addr.set_port(port);
            let result = match TcpStream::connect_timeout(&addr, Duration::from_millis(650)) {
                Ok(_) => "Open".into(),
                Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => "Refused".into(),
                Err(e) if e.kind() == io::ErrorKind::TimedOut => "Timeout".into(),
                Err(e) => e.to_string(),
            };
            report(addr, result);
        }
    }
    Ok(())
}

pub fn wake(mac: &str, destination: &str, port: u16) -> Result<()> {
    if port == 0 {
        return Err("Enter a nonzero UDP port.".into());
    }
    let bytes = mac
        .trim()
        .split([':', '-'])
        .map(|p| {
            if p.len() == 2 {
                u8::from_str_radix(p, 16).ok()
            } else {
                None
            }
        })
        .collect::<Option<Vec<_>>>()
        .filter(|v| v.len() == 6 && v[0] & 1 == 0 && v.iter().any(|b| *b != 0))
        .ok_or("Enter a unicast MAC address with six octets.")?;
    let addr = resolve(destination, port)?[0];
    let sock = UdpSocket::bind(if addr.is_ipv4() {
        "0.0.0.0:0"
    } else {
        "[::]:0"
    })
    .map_err(|e| e.to_string())?;
    if addr.is_ipv4() {
        sock.set_broadcast(true).map_err(|e| e.to_string())?;
    }
    let mut packet = vec![255; 6];
    for _ in 0..16 {
        packet.extend_from_slice(&bytes);
    }
    sock.send_to(&packet, addr).map_err(|e| e.to_string())?;
    Ok(())
}

fn output(mut command: Command, stop: &AtomicBool, seconds: u64) -> Result<String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let mut child = command
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    let pipe = child.stdout.take().unwrap();
    let reader = std::thread::spawn(move || {
        let mut data = Vec::new();
        pipe.take(2 * 1024 * 1024).read_to_end(&mut data)?;
        Ok::<_, io::Error>(data)
    });
    let deadline = Instant::now() + Duration::from_secs(seconds);
    loop {
        if stop.load(Ordering::Relaxed) || Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(if stop.load(Ordering::Relaxed) {
                "Cancelled."
            } else {
                "Command timed out."
            }
            .into());
        }
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            let data = reader
                .join()
                .map_err(|_| "Output reader stopped.")?
                .map_err(|e| e.to_string())?;
            if !status.success() {
                return Err(format!("Network command exited with {status}."));
            }
            return Ok(String::from_utf8_lossy(&data).into_owned());
        }
        std::thread::sleep(Duration::from_millis(40));
    }
}

#[cfg(windows)]
fn system(program: &str) -> Command {
    Command::new(
        std::path::PathBuf::from(
            std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into()),
        )
        .join("System32")
        .join(program),
    )
}

#[derive(Clone)]
pub struct Hop {
    pub ttl: u8,
    pub addr: Option<IpAddr>,
    pub line: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Family {
    Auto,
    V4,
    V6,
}
impl Family {
    pub fn accepts(self, addr: SocketAddr) -> bool {
        match self {
            Self::Auto => true,
            Self::V4 => addr.is_ipv4(),
            Self::V6 => addr.is_ipv6(),
        }
    }
}

pub fn trace(host: &str, family: Family, stop: &AtomicBool) -> Result<Vec<Hop>> {
    let addr = resolve(host, 0)?
        .into_iter()
        .filter(|a| family.accepts(*a))
        .find(|a| {
            !a.ip().is_unspecified()
                && !a.ip().is_multicast()
                && !matches!(a.ip(), IpAddr::V4(v) if v.is_broadcast())
        })
        .ok_or("No unicast address for the selected IP family.")?;
    #[cfg(windows)]
    let mut cmd = system("tracert.exe");
    #[cfg(target_os = "macos")]
    let mut cmd = Command::new(if addr.is_ipv6() {
        "/usr/sbin/traceroute6"
    } else {
        "/usr/sbin/traceroute"
    });
    #[cfg(not(any(windows, target_os = "macos")))]
    let mut cmd = Command::new("traceroute");
    #[cfg(windows)]
    cmd.args([
        "-d",
        "-h",
        "30",
        "-w",
        "800",
        if addr.is_ipv6() { "-6" } else { "-4" },
    ]);
    #[cfg(not(windows))]
    cmd.args(["-n", "-m", "30", "-q", "1", "-w", "1"]);
    #[cfg(not(any(windows, target_os = "macos")))]
    cmd.arg(if addr.is_ipv6() { "-6" } else { "-4" });
    cmd.arg(numeric(addr));
    let text = output(cmd, stop, 85)?;
    let hops: Vec<_> = text
        .lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            let ttl = words
                .next()?
                .parse::<u8>()
                .ok()
                .filter(|n| (1..=30).contains(n))?;
            let addr = words.find_map(|w| {
                w.trim_matches(['[', ']', '(', ')'])
                    .split('%')
                    .next()?
                    .parse()
                    .ok()
            });
            Some(Hop {
                ttl,
                addr,
                line: line.trim().into(),
            })
        })
        .collect();
    if hops.is_empty() {
        return Err("Traceroute returned no hops.".into());
    }
    Ok(hops)
}

#[derive(Clone)]
pub struct Node {
    pub iface: String,
    pub ip: String,
    pub name: String,
    pub layer: &'static str,
    pub state: String,
    pub severity: u8,
}
struct Peer {
    iface: String,
    ip: IpAddr,
    mac: String,
    state: String,
}

#[cfg(any(windows, target_os = "linux"))]
fn peers(stop: &AtomicBool) -> Result<Vec<Peer>> {
    #[cfg(windows)]
    let mut cmd = system("WindowsPowerShell\\v1.0\\powershell.exe");
    #[cfg(windows)]
    cmd.args(["-NoProfile","-NonInteractive","-Command","[Console]::OutputEncoding=[Text.UTF8Encoding]::new($false); ConvertTo-Json -Compress -InputObject @(Get-NetNeighbor | Select-Object @{n='iface';e={[string]$_.InterfaceIndex}},@{n='dst';e={$_.IPAddress}},@{n='lladdr';e={$_.LinkLayerAddress}},@{n='status';e={[string]$_.State}})"]);
    #[cfg(target_os = "linux")]
    let mut cmd = Command::new("ip");
    #[cfg(target_os = "linux")]
    cmd.args(["-j", "neigh", "show"]);
    let json: serde_json::Value =
        serde_json::from_str(output(cmd, stop, 10)?.trim_start_matches('\u{feff}'))
            .map_err(|e| e.to_string())?;
    Ok(json
        .as_array()
        .ok_or("Invalid neighbour table.")?
        .iter()
        .filter_map(|p| {
            Some(Peer {
                iface: p.get("dev").or_else(|| p.get("iface"))?.as_str()?.into(),
                ip: p["dst"].as_str()?.split('%').next()?.parse().ok()?,
                mac: p["lladdr"].as_str().unwrap_or("").into(),
                state: p["status"]
                    .as_str()
                    .or_else(|| p["state"].get(0)?.as_str())
                    .unwrap_or("Unknown")
                    .into(),
            })
        })
        .collect())
}

#[cfg(target_os = "macos")]
fn peers(stop: &AtomicBool) -> Result<Vec<Peer>> {
    let mut rows = Vec::new();
    for (program, args) in [("/usr/sbin/arp", "-an"), ("/usr/sbin/ndp", "-an")] {
        let mut cmd = Command::new(program);
        cmd.arg(args);
        for line in output(cmd, stop, 10)?.lines() {
            let w: Vec<_> = line.split_whitespace().collect();
            let (ip, iface, mac) = if program.ends_with("arp") && w.len() >= 6 {
                (w[1].trim_matches(['(', ')']), w[5], w[3])
            } else if w.len() >= 3 {
                (w[0], w[2], w[1])
            } else {
                continue;
            };
            if let Ok(ip) = ip.split('%').next().unwrap_or("").parse() {
                rows.push(Peer {
                    iface: iface.into(),
                    ip,
                    mac: mac.into(),
                    state: if mac.contains("incomplete") {
                        "Incomplete"
                    } else {
                        "Cached"
                    }
                    .into(),
                });
            }
        }
    }
    Ok(rows)
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
fn peers(_: &AtomicBool) -> Result<Vec<Peer>> {
    Ok(Vec::new())
}

pub fn topology(stop: &AtomicBool) -> Result<(Vec<Node>, Vec<String>)> {
    let mut warnings = Vec::new();
    let mut nodes = Vec::new();
    let neighbors = peers(stop).unwrap_or_else(|e| {
        warnings.push(format!("Neighbour table: {e}"));
        Vec::new()
    });
    for iface in netdev::get_interfaces()
        .into_iter()
        .filter(|i| i.is_up() && !i.is_loopback())
    {
        let label = iface
            .friendly_name
            .clone()
            .unwrap_or_else(|| iface.name.clone());
        let index = iface.index.to_string();
        let mut seen = BTreeSet::new();
        let mut push = |ip: IpAddr, name: String, layer, state: String, severity| {
            if ip.is_multicast()
                || ip.is_unspecified()
                || ip.is_loopback()
                || matches!(ip, IpAddr::V4(v) if v.is_broadcast())
                || !seen.insert(ip)
            {
                return;
            }
            let ip = if matches!(ip,IpAddr::V6(v) if v.is_unicast_link_local()) {
                format!("{ip}%{index}")
            } else {
                ip.to_string()
            };
            nodes.push(Node {
                iface: label.clone(),
                ip,
                name,
                layer,
                state,
                severity,
            });
        };
        for ip in iface
            .ipv4
            .iter()
            .map(|n| IpAddr::V4(n.addr()))
            .chain(iface.ipv6.iter().map(|n| IpAddr::V6(n.addr())))
        {
            push(ip, label.clone(), "Interface", "Up".into(), 0);
        }
        if let Some(g) = &iface.gateway {
            for ip in g
                .ipv4
                .iter()
                .copied()
                .map(IpAddr::V4)
                .chain(g.ipv6.iter().copied().map(IpAddr::V6))
            {
                push(ip, "Gateway".into(), "Gateway", "Configured".into(), 0);
            }
        }
        if iface.is_tun()
            || iface.is_point_to_point()
            || !iface.is_physical()
            || ["vpn", "tun", "wireguard", "tailscale", "proxy"]
                .iter()
                .any(|n| label.to_lowercase().contains(n))
        {
            warnings.push(format!(
                "{label}: neighbour discovery skipped on virtual or tunnel interface."
            ));
            continue;
        }
        let rows: Vec<_> = neighbors
            .iter()
            .filter(|n| n.iface == iface.name || n.iface == index)
            .collect();
        let mut macs = BTreeMap::new();
        for row in &rows {
            if !row.mac.is_empty() {
                *macs.entry(&row.mac).or_insert(0usize) += 1;
            }
        }
        let mut guarded = false;
        for row in rows {
            if macs.get(&row.mac).copied().unwrap_or(0) > 8 {
                guarded = true;
                continue;
            }
            let state = row.state.to_ascii_lowercase();
            let severity = if ["failed", "unreachable", "incomplete"]
                .iter()
                .any(|s| state.contains(s))
            {
                2
            } else if state == "probe" || state == "delay" {
                1
            } else {
                0
            };
            push(
                row.ip,
                if row.mac.is_empty() {
                    "Neighbour".into()
                } else {
                    row.mac.clone()
                },
                "Neighbour",
                row.state.clone(),
                severity,
            );
        }
        for ip in iface.dns_servers {
            push(ip, "DNS server".into(), "DNS", "Configured".into(), 0);
        }
        if guarded {
            warnings.push(format!(
                "{label}: repeated link-layer addresses suppressed (possible proxy ARP/NDP)."
            ));
        }
    }
    if nodes.is_empty() {
        warnings.push("No active network interfaces found.".into());
    }
    Ok((nodes, warnings))
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub fn local_leases() -> Result<Vec<Node>> {
    #[cfg(target_os = "macos")]
    let path = Path::new("/var/db/dhcpd_leases");
    #[cfg(target_os = "linux")]
    let path = Path::new("/var/lib/misc/dnsmasq.leases");
    if !path.try_exists().map_err(|e| e.to_string())? {
        return Err("No local DHCP lease file. Import a lease file from your DHCP server.".into());
    }
    read_leases(path)
}

pub fn read_leases(path: &Path) -> Result<Vec<Node>> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    if !file.metadata().map_err(|e| e.to_string())?.is_file() {
        return Err("Select a DHCP lease file.".into());
    }
    let mut text = String::new();
    file.take(1_048_577)
        .read_to_string(&mut text)
        .map_err(|e| e.to_string())?;
    if text.len() > 1_048_576 {
        return Err("Lease file exceeds 1 MiB.".into());
    }
    let now = std::time::UNIX_EPOCH
        .elapsed()
        .map_err(|e| e.to_string())?
        .as_secs();
    parse_leases(&text, now)
}

fn parse_leases(text: &str, now: u64) -> Result<Vec<Node>> {
    let mut leases = BTreeMap::new();
    let mut record = None;
    for line in text.lines() {
        let line = line.trim();
        if line == "{" {
            record = Some(("", "*", None));
            continue;
        }
        let (address, host, expiry, server) = if let Some((address, name, expiry)) = record.as_mut()
        {
            if line != "}" {
                match line.split_once('=') {
                    Some(("ip_address", value)) => *address = value,
                    Some(("name", value)) => *name = value,
                    Some(("lease", value)) => {
                        *expiry = value
                            .strip_prefix("0x")
                            .and_then(|hex| u64::from_str_radix(hex, 16).ok())
                            .or_else(|| value.parse::<u64>().ok())
                    }
                    _ => {}
                }
                continue;
            }
            let Some((address, name, Some(expiry))) = record.take() else {
                continue;
            };
            if expiry == 0 {
                continue;
            }
            (address, name, expiry, "bootpd")
        } else {
            let mut fields = line.split_ascii_whitespace();
            let Some(expiry) = fields.next().and_then(|s| s.parse::<u64>().ok()) else {
                continue;
            };
            let (Some(_), Some(address), Some(host), Some(_)) =
                (fields.next(), fields.next(), fields.next(), fields.next())
            else {
                continue;
            };
            (address, host, expiry, "dnsmasq")
        };
        if expiry != 0 && expiry <= now {
            continue;
        }
        let Ok(ip) = address.parse::<IpAddr>() else {
            continue;
        };
        if ip.is_loopback()
            || ip.is_multicast()
            || ip.is_unspecified()
            || matches!(ip, IpAddr::V4(v) if v.is_broadcast())
        {
            continue;
        }
        leases.insert(
            ip,
            Node {
                iface: server.into(),
                ip: ip.to_string(),
                name: validate_host(host).unwrap_or("DHCP client").into(),
                layer: "DHCP",
                state: "Leased, reachability unknown".into(),
                severity: 0,
            },
        );
        if leases.len() > 4096 {
            return Err("More than 4096 leases.".into());
        }
    }
    if leases.is_empty() {
        return Err("No current DHCP leases found.".into());
    }
    Ok(leases.into_values().collect())
}

#[test]
fn leases_exclude_expired_entries_and_merge_duplicate_addresses() {
    let rows = parse_leases(
        "10 * 192.0.2.1 old *\n0 * 192.0.2.2 * *\n15 * 192.0.2.2 new *\n20 1 2001:db8::1 * *",
        10,
    )
    .unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].name, "new");
    assert_eq!(rows[1].name, "DHCP client");
    let apple = "{\n\tip_address=192.0.2.3\n\tlease=0x10\n\tname=tablet\n}\n";
    assert!(parse_leases(apple, 16).is_err());
    let clients = parse_leases(apple, 15).unwrap();
    assert_eq!(clients[0].name, "tablet");
    assert_eq!(clients[0].iface, "bootpd");
    assert!(parse_leases("duid 00:01\n0 * invalid name *", 1).is_err());
}

pub fn save_xlsx(nodes: &[Node], path: &Path) -> Result<()> {
    let mut book = rust_xlsxwriter::Workbook::new();
    let sheet = book.add_worksheet();
    for (r, fields) in std::iter::once(["Interface", "Name", "IP", "Layer", "State", "Severity"])
        .chain(nodes.iter().map(|n| {
            [
                n.iface.as_str(),
                &n.name,
                &n.ip,
                n.layer,
                &n.state,
                ["Normal", "Warning", "Error"][usize::from(n.severity.min(2))],
            ]
        }))
        .enumerate()
    {
        for (c, v) in fields.into_iter().enumerate() {
            sheet
                .write_string(r as u32, c as u16, v)
                .map_err(|e| e.to_string())?;
        }
    }
    let bytes = book.save_to_buffer().map_err(|e| e.to_string())?;
    export(path, &bytes)
}

pub fn export(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    let mut temp =
        tempfile::NamedTempFile::new_in(path.parent().ok_or("Missing destination folder.")?)
            .map_err(|e| e.to_string())?;
    temp.write_all(bytes)
        .and_then(|_| temp.as_file().sync_all())
        .map_err(|e| e.to_string())?;
    temp.persist(path).map_err(|e| e.error.to_string())?;
    Ok(())
}
