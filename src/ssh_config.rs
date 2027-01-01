use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;

use crate::known_hosts::host_glob;
use crate::session::{route, SshRoute};
use crate::vault::{Host, HostSettings};

const MAX_BYTES: u64 = 1024 * 1024;
const MAX_HOSTS: usize = 512;

#[derive(Default)]
struct Config {
    host: Option<String>,
    user: Option<String>,
    port: Option<u16>,
    jump: Option<String>,
    agent: Option<bool>,
    identities: Vec<String>,
}

enum Setting {
    Host(String),
    User(String),
    Port(u16),
    Jump(String),
    Agent(bool),
    Identity(String),
}

#[derive(Default)]
struct Block {
    patterns: Vec<String>,
    settings: Vec<Setting>,
}

impl Block {
    fn applies(&self, alias: &str) -> bool {
        if self.patterns.is_empty() {
            return true;
        }
        let mut found = false;
        for pattern in &self.patterns {
            if let Some(negative) = pattern.strip_prefix('!') {
                if host_glob(negative.as_bytes(), alias.as_bytes()) {
                    return false;
                }
            } else if host_glob(pattern.as_bytes(), alias.as_bytes()) {
                found = true;
            }
        }
        found
    }
}

pub fn read(path: &Path) -> Result<Vec<Host>, String> {
    let file = std::fs::File::open(path).map_err(|error| error.to_string())?;
    if !file
        .metadata()
        .map_err(|error| error.to_string())?
        .is_file()
    {
        return Err("Select a regular SSH config file.".into());
    }
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err("SSH config exceeds 1 MiB.".into());
    }
    parse(std::str::from_utf8(&bytes).map_err(|_| "SSH config must be UTF-8.")?)
}

fn tokens(value: &str) -> Option<Vec<String>> {
    let mut tokens = Vec::new();
    let mut token = String::new();
    let mut quote = None;
    let mut chars = value.chars().peekable();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (None, '#') => break,
            (None, '\'' | '"') => quote = Some(c),
            (Some(q), c) if q == c => quote = None,
            (_, '\\')
                if chars
                    .peek()
                    .is_some_and(|c| matches!(c, '\\' | '\'' | '"' | '#' | ' ')) =>
            {
                token.push(chars.next().unwrap());
            }
            (None, c) if c.is_whitespace() => {
                if !token.is_empty() {
                    tokens.push(std::mem::take(&mut token));
                }
            }
            (_, c) => token.push(c),
        }
    }
    if quote.is_some() {
        return None;
    }
    if !token.is_empty() {
        tokens.push(token);
    }
    Some(tokens)
}

pub(crate) fn parse(text: &str) -> Result<Vec<Host>, String> {
    let mut blocks = vec![Block::default()];
    let mut aliases = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for (index, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let invalid = || format!("Invalid SSH config value on line {}.", index + 1);
        let boundary = line
            .find(|c: char| c.is_whitespace() || c == '=')
            .ok_or_else(invalid)?;
        let name = line[..boundary].to_ascii_lowercase();
        let value = line[boundary..]
            .trim_start()
            .strip_prefix('=')
            .unwrap_or_else(|| line[boundary..].trim_start());
        let values = tokens(value).ok_or_else(invalid)?;
        if name == "host" {
            if values.is_empty() {
                return Err(invalid());
            }
            for alias in &values {
                if route::valid_hostname(alias) && seen.insert(alias.to_ascii_lowercase()) {
                    if aliases.len() == MAX_HOSTS {
                        return Err("SSH config exceeds 512 host aliases.".into());
                    }
                    aliases.push(alias.clone());
                }
            }
            blocks.push(Block {
                patterns: values,
                settings: Vec::new(),
            });
            continue;
        }
        let [value] = values.as_slice() else {
            return Err(invalid());
        };
        let setting = match name.as_str() {
            "hostname" if route::valid_hostname(value) => Setting::Host(value.clone()),
            "user" if route::valid_username(value) => Setting::User(value.clone()),
            "port" => Setting::Port(
                value
                    .parse::<u16>()
                    .ok()
                    .filter(|&p| p > 0)
                    .ok_or_else(invalid)?,
            ),
            "proxyjump"
                if value.eq_ignore_ascii_case("none")
                    || value.split(',').all(|hop| route::jump(hop).is_some()) =>
            {
                Setting::Jump(value.clone())
            }
            "forwardagent" if value.eq_ignore_ascii_case("yes") => Setting::Agent(true),
            "forwardagent" if value.eq_ignore_ascii_case("no") => Setting::Agent(false),
            "identityfile"
                if !value.contains(['%', ';'])
                    && !value.contains("${")
                    && (Path::new(value).is_absolute() || value.starts_with("~/")) =>
            {
                Setting::Identity(value.clone())
            }
            "serveraliveinterval" | "serveralivecountmax" | "loglevel" => continue,
            "hostname" | "user" | "proxyjump" | "forwardagent" | "identityfile" => {
                return Err(invalid())
            }
            _ => {
                return Err(format!(
                    "Unsupported SSH config directive on line {}.",
                    index + 1
                ))
            }
        };
        blocks.last_mut().unwrap().settings.push(setting);
    }
    if aliases.is_empty() {
        return Err("SSH config has no named Host entries.".into());
    }
    let mut configs = BTreeMap::new();
    for alias in &aliases {
        let mut cfg = Config::default();
        for setting in blocks
            .iter()
            .filter(|block| block.applies(alias))
            .flat_map(|block| &block.settings)
        {
            match setting {
                Setting::Host(value) => {
                    cfg.host.get_or_insert_with(|| value.clone());
                }
                Setting::User(value) => {
                    cfg.user.get_or_insert_with(|| value.clone());
                }
                Setting::Port(value) => {
                    cfg.port.get_or_insert(*value);
                }
                Setting::Jump(value) => {
                    cfg.jump.get_or_insert_with(|| value.clone());
                }
                Setting::Agent(value) => {
                    cfg.agent.get_or_insert(*value);
                }
                Setting::Identity(path) if !cfg.identities.contains(path) => {
                    cfg.identities.push(path.clone())
                }
                Setting::Identity(_) => {}
            }
        }
        configs.insert(alias.to_ascii_lowercase(), cfg);
    }

    aliases
        .into_iter()
        .map(|label| {
            let cfg = &configs[&label.to_ascii_lowercase()];
            let mut jumps = Vec::new();
            if let Some(chain) = cfg
                .jump
                .as_deref()
                .filter(|value| !value.eq_ignore_ascii_case("none"))
            {
                for hop in chain.split(',') {
                    if jumps.len() == route::MAX_JUMPS {
                        return Err("SSH supports at most eight jump hosts.".into());
                    }
                    let (user, host, port) =
                        route::jump(hop).ok_or("Invalid SSH ProxyJump value.")?;
                    let named = configs.get(&host.to_ascii_lowercase());
                    let host_name = named.and_then(|c| c.host.as_deref()).unwrap_or(host);
                    let username = user.or_else(|| named.and_then(|c| c.user.as_deref()));
                    let address = hop.rsplit('@').next().unwrap_or_default();
                    let explicit = if address.starts_with('[') {
                        address
                            .split_once(']')
                            .is_some_and(|(_, tail)| !tail.is_empty())
                    } else {
                        address.contains(':') && address.parse::<std::net::Ipv6Addr>().is_err()
                    };
                    let port = if explicit {
                        port
                    } else {
                        named.and_then(|c| c.port).unwrap_or(port)
                    };
                    let address = route::authority(host_name, port);
                    jumps
                        .push(username.map_or(address.clone(), |user| format!("{user}@{address}")));
                }
            }
            Ok(Host {
                id: 0,
                address: cfg.host.clone().unwrap_or_else(|| label.clone()),
                label,
                os: None,
                group: None,
                username: cfg.user.clone(),
                tags: Vec::new(),
                port: cfg.port,
                password: None,
                key: None,
                identity: None,
                settings: HostSettings {
                    agent_forwarding: cfg.agent.unwrap_or(false),
                    route: SshRoute {
                        jumps: jumps.join(", "),
                        identity_files: cfg.identities.clone(),
                        ..SshRoute::default()
                    },
                    ..HostSettings::default()
                },
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imports_named_hosts_with_defaults_and_resolved_jump_aliases() {
        let hosts = parse(concat!(
            "Host !private edge jump\n User operator\n",
            "Host edge\n HostName=edge.invalid # test\n ProxyJump jump\n IdentityFile \"~/key file\"\n",
            "Host jump\n HostName jump.invalid\n Port 2200\n",
            "Host *\n User fallback\n ForwardAgent no\n",
        )).unwrap();
        assert_eq!(hosts.len(), 2);
        assert_eq!(hosts[0].address, "edge.invalid");
        assert_eq!(hosts[0].username.as_deref(), Some("operator"));
        assert_eq!(hosts[0].settings.route.identity_files, ["~/key file"]);
        assert_eq!(hosts[0].settings.route.jumps, "operator@jump.invalid:2200");
        assert_eq!(hosts[1].port, Some(2200));
    }

    #[test]
    fn rejects_directives_it_cannot_apply() {
        for input in [
            "ProxyCommand nc",
            "Include other",
            "Match exec id",
            "UserKnownHostsFile none",
        ] {
            assert!(parse(&format!("Host test.invalid\n{input}")).is_err());
        }
    }
}
