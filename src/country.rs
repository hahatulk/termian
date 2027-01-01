use flate2::read::GzDecoder;
use std::collections::HashMap;
use std::io::Read;
use std::net::IpAddr;
use std::sync::LazyLock;

fn decode(data: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::new();
    GzDecoder::new(data)
        .read_to_end(&mut bytes)
        .expect("country ranges");
    bytes
}

static IPV4: LazyLock<Vec<u8>> =
    LazyLock::new(|| decode(include_bytes!("../assets/country/ipv4.gz")));
static IPV6: LazyLock<Vec<u8>> =
    LazyLock::new(|| decode(include_bytes!("../assets/country/ipv6.gz")));

fn lookup<const N: usize>(data: &[u8], address: &[u8]) -> Option<u8> {
    let (rows, _) = data.as_chunks::<N>();
    let end = rows.partition_point(|row| &row[..N - 1] <= address);
    let flag = rows.get(end.checked_sub(1)?)?[N - 1];
    (flag != u8::MAX).then_some(flag)
}

pub fn flag(ip: IpAddr) -> Option<u8> {
    match ip.to_canonical() {
        IpAddr::V4(ip) => {
            let [a, b, ..] = ip.octets();
            if ip.is_private()
                || ip.is_loopback()
                || ip.is_link_local()
                || ip.is_documentation()
                || a == 0
                || a >= 224
                || a == 100 && (64..128).contains(&b)
                || a == 198 && (18..=19).contains(&b)
            {
                return None;
            }
            lookup::<5>(&IPV4, &ip.octets())
        }
        IpAddr::V6(ip) => {
            let [a, b, ..] = ip.segments();
            if !(0x2000..0x4000).contains(&a) || (a, b) == (0x2001, 0xdb8) || a & 0xfff0 == 0x3ff0 {
                return None;
            }
            lookup::<17>(&IPV6, &ip.octets())
        }
    }
}

fn name(address: &str) -> &str {
    let value = address.trim();
    value
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(value)
}

#[derive(Default)]
pub struct Countries {
    names: HashMap<String, u8>,
    cache: Option<crate::store::Store>,
    dirty: bool,
}

impl Countries {
    pub fn load(store: &crate::store::Store, vault: uuid::Uuid) -> Self {
        let path = store
            .path()
            .with_file_name("host-countries")
            .join(format!("{vault}.bin"));
        let cache = store.at(path);
        let Ok(saved) = cache.read_data::<HashMap<String, u8>>() else {
            return Self::default();
        };
        let mut names = saved.unwrap_or_default();
        names.retain(|_, index| *index < 249);
        Self {
            names,
            cache: Some(cache),
            dirty: false,
        }
    }

    pub fn save(&mut self, hosts: &[crate::vault::Host]) {
        if !self.dirty {
            return;
        }
        if let Some(cache) = &self.cache {
            let current: std::collections::HashSet<_> =
                hosts.iter().map(|h| name(&h.address)).collect();
            self.names
                .retain(|address, _| current.contains(address.as_str()));
            if cache.save_data(&self.names).is_ok() {
                self.dirty = false;
            }
        }
    }

    pub fn get(&self, address: &str) -> Option<u8> {
        let address = name(address);
        match address.parse() {
            Ok(ip) => flag(ip),
            Err(_) => self.names.get(address).copied(),
        }
    }

    pub fn known_host(&self, names: &str) -> Option<u8> {
        names.split(',').find_map(|value| {
            let address = value
                .strip_prefix('[')
                .and_then(|s| s.rsplit_once("]:"))
                .filter(|(_, port)| port.parse::<u16>().is_ok())
                .map_or(value, |(host, _)| host);
            self.get(address)
        })
    }

    pub fn resolved(&mut self, address: &str, ip: IpAddr) {
        let address = name(address);
        if address.parse::<IpAddr>().is_ok() {
            return;
        }
        let index = flag(ip);
        self.dirty |= self.names.get(address).copied() != index;
        match index {
            Some(index) => self.names.insert(address.to_owned(), index),
            None => self.names.remove(address),
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boundaries_and_gaps() {
        let data = [1, 0, 7, 1, 4, 255, 2, 0, 3];
        assert_eq!(lookup::<3>(&data, &[0, 255]), None);
        assert_eq!(lookup::<3>(&data, &[1, 0]), Some(7));
        assert_eq!(lookup::<3>(&data, &[1, 3]), Some(7));
        assert_eq!(lookup::<3>(&data, &[1, 4]), None);
        assert_eq!(lookup::<3>(&data, &[2, 0]), Some(3));
    }

    #[test]
    fn flags_match_the_atlas() {
        let count = include_str!("../assets/country/flags.tsv").lines().count();
        for (bytes, width) in [(&*IPV4, 5), (&*IPV6, 17)] {
            assert_eq!(bytes.len() % width, 0);
            assert!(bytes
                .chunks_exact(width)
                .all(|row| row[width - 1] == 255 || usize::from(row[width - 1]) < count));
            assert!(bytes
                .chunks_exact(width)
                .map(|row| &row[..width - 1])
                .is_sorted());
        }
        let mut countries = Countries::default();
        for ip in [
            "localhost",
            "[::1]",
            "192.0.2.1",
            "::ffff:10.1.1.1",
            "2001:db8::1",
            "fe80::1",
        ] {
            assert_eq!(countries.get(ip), None);
        }
        let ip = IPV4
            .chunks_exact(5)
            .find(|row| row[4] != 255 && row[0] > 1)
            .unwrap();
        let addr = IpAddr::from([ip[0], ip[1], ip[2], ip[3]]);
        countries.resolved("host.test", addr);
        assert_eq!(countries.get("host.test"), Some(ip[4]));
        assert_eq!(countries.known_host("alias,[host.test]:2222"), Some(ip[4]));
        countries.resolved("host.test", "::1".parse().unwrap());
        assert_eq!(countries.get("host.test"), None);
    }
}
