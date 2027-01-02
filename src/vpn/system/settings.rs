use openvpn_rust_bindings::TunSettings;
use serde::Serialize;
use std::net::{IpAddr, Ipv4Addr};

#[derive(Serialize)]
pub(super) struct Settings {
    remote: IpAddr,
    mtu: u16,
    block4: bool,
    block6: bool,
    v4: Option<Ipv4Addr>,
    mask: Option<Ipv4Addr>,
    v6: Option<std::net::Ipv6Addr>,
    prefix: Option<u8>,
    routes4: Vec<(Ipv4Addr, Ipv4Addr)>,
    routes6: Vec<(std::net::Ipv6Addr, u8)>,
    excludes4: Vec<(Ipv4Addr, Ipv4Addr)>,
    excludes6: Vec<(std::net::Ipv6Addr, u8)>,
    dns: Vec<IpAddr>,
    domains: Vec<String>,
    split: Vec<String>,
}

fn mask(prefix: u8) -> Ipv4Addr {
    u32::MAX
        .checked_shl(32 - u32::from(prefix))
        .unwrap_or_default()
        .into()
}

impl Settings {
    pub(super) fn new(s: TunSettings) -> Option<Self> {
        let remote = s.remote?;
        if (s.addr4.is_none() || s.block4) && (s.addr6.is_none() || s.block6)
            || s.dns.iter().any(|a| a.port() != 53)
        {
            return None;
        }
        let mut routes4: Vec<_> = s
            .routes4
            .iter()
            .map(|r| (r.address, mask(r.prefix)))
            .collect();
        let mut routes6: Vec<_> = s.routes6.iter().map(|r| (r.address, r.prefix)).collect();
        if s.redirect.ipv4 || s.block4 {
            routes4.push((Ipv4Addr::UNSPECIFIED, mask(0)));
        }
        if s.redirect.ipv6 || s.block6 {
            routes6.push((std::net::Ipv6Addr::UNSPECIFIED, 0));
        }
        let mut excludes4: Vec<_> = s
            .excludes4
            .iter()
            .map(|r| (r.address, mask(r.prefix)))
            .collect();
        let mut excludes6: Vec<_> = s.excludes6.iter().map(|r| (r.address, r.prefix)).collect();
        match remote {
            IpAddr::V4(ip) => excludes4.push((ip, mask(32))),
            IpAddr::V6(ip) => excludes6.push((ip, 128)),
        }
        let dns: Vec<_> = s.dns.iter().map(|s| s.ip()).collect();
        for server in &dns {
            match server {
                IpAddr::V4(ip) => routes4.push((*ip, mask(32))),
                IpAddr::V6(ip) => routes6.push((*ip, 128)),
            }
        }
        let addr4 = s
            .addr4
            .or_else(|| s.block4.then_some((Ipv4Addr::new(192, 0, 2, 1), 32)));
        let addr6 = s.addr6.or_else(|| {
            s.block6.then_some((
                std::net::Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1),
                128,
            ))
        });
        Some(Self {
            remote,
            mtu: s.mtu.unwrap_or(1500),
            block4: s.block4,
            block6: s.block6,
            v4: addr4.map(|a| a.0),
            mask: addr4.map(|a| mask(a.1)),
            v6: addr6.map(|a| a.0),
            prefix: addr6.map(|a| a.1),
            routes4,
            routes6,
            excludes4,
            excludes6,
            dns,
            domains: s.domains,
            split: s.split_domains,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_routes_keep_server_outside_tunnel() {
        let settings = TunSettings::parse("remote 192.0.2.10\naddr4 192.0.2.2/24\nredirect4\ndns 192.0.2.53\nsplit internal\nexclude4 198.51.100.0/24").unwrap();
        let plan = Settings::new(settings).unwrap();
        assert_eq!(plan.mask, Some(Ipv4Addr::new(255, 255, 255, 0)));
        assert_eq!(plan.excludes4[1], (Ipv4Addr::new(192, 0, 2, 10), mask(32)));
        assert!(plan.routes4.contains(&(Ipv4Addr::UNSPECIFIED, mask(0))));
        assert!(plan
            .routes4
            .contains(&(Ipv4Addr::new(192, 0, 2, 53), mask(32))));
        assert_eq!(plan.split, ["internal"]);
    }

    #[test]
    fn ipv6_split_tunnel_does_not_replace_the_default_route() {
        let settings = TunSettings::parse(
            "remote 2001:db8::1\naddr6 2001:db8:1::2/64\nroute6 2001:db8:2::/48\nblock4",
        )
        .unwrap();
        let plan = Settings::new(settings).unwrap();
        assert_eq!(plan.routes6, [("2001:db8:2::".parse().unwrap(), 48)]);
        assert_eq!(plan.excludes6, [("2001:db8::1".parse().unwrap(), 128)]);
        assert_eq!(plan.prefix, Some(64));
        assert!(plan.block4 && !plan.block6);
        assert!(plan.v4.is_some());
        assert_eq!(plan.routes4, [(Ipv4Addr::UNSPECIFIED, mask(0))]);
    }
}
