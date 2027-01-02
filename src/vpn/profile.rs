use super::{tr, Deserialize, Serialize};
use crate::session::route::valid_hostname;
use std::{io::Read, path::Path};
use zeroize::{Zeroize, Zeroizing};

pub(super) const MAX_CONFIG: usize = 1024 * 1024;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum Profile {
    OpenVpn {
        config: String,
        username: String,
        password: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        passphrase: Option<String>,
    },
    WireGuard {
        wireguard: String,
    },
    Proxy {
        proxy: super::ProxyKind,
        server: String,
        username: String,
        password: String,
    },
    L2tp {
        server: String,
        username: String,
        password: String,
        secret: String,
        default_route: bool,
    },
    Previous {
        name: String,
        protocol: String,
        service: String,
        adapter: Option<String>,
    },
}

impl Drop for Profile {
    fn drop(&mut self) {
        match self {
            Self::OpenVpn { config, username, password, passphrase } => {
                passphrase.zeroize();
                config.zeroize();
                username.zeroize();
                password.zeroize();
            }
            Self::WireGuard { wireguard } => wireguard.zeroize(),
            Self::Proxy { username, password, .. } => {
                username.zeroize();
                password.zeroize();
            }
            Self::L2tp { username, password, secret, .. } => {
                username.zeroize();
                password.zeroize();
                secret.zeroize();
            }
            Self::Previous { .. } => {}
        }
    }
}

fn invalid() -> String {
    tr("Choose a self-contained OpenVPN client file with a remote server and inline certificates.").into()
}

fn credentials() -> String {
    tr("Check the VPN username and password.").into()
}

pub(super) fn validate_passphrase(value: &str) -> Result<(), String> {
    if value.is_empty() {
        return Err(tr("Enter the passphrase of this key").into());
    }
    if value.len() >= 128 || value.chars().any(char::is_control) {
        return Err(tr("Use a single-line passphrase of at most 127 bytes.").into());
    }
    Ok(())
}

pub(super) fn encrypted_key(pem: &str) -> bool {
    pem.lines().any(|line| {
        let line = line.trim();
        line == "-----BEGIN ENCRYPTED PRIVATE KEY-----"
            || line.strip_prefix("Proc-Type:").is_some_and(|value| value.trim() == "4,ENCRYPTED")
    })
}

struct Parsed {
    config: Zeroizing<String>,
    allow_cbc: bool,
    has_remote: bool,
    login: bool,
    encrypted_key: bool,
    inline: Option<(String, String)>,
}

fn parse(source: &str) -> Result<Parsed, String> {
    if source.len() > MAX_CONFIG || source.is_empty() || source.contains('\0') {
        return Err(invalid());
    }
    let mut output = Parsed {
        config: Zeroizing::new(String::new()),
        allow_cbc: false,
        has_remote: false,
        login: false,
        encrypted_key: false,
        inline: None,
    };
    let mut client = false;
    let mut tls = false;
    let mut trust = false;
    let mut ciphers = None;
    let mut authenticated = true;
    let aes_cbc = |name: &str| matches!(name.trim_matches(['"', '\'']), "AES-128-CBC" | "AES-192-CBC" | "AES-256-CBC");
    let mut tun = false;
    let mut lines = source.trim_start_matches('\u{feff}').lines().enumerate();
    while let Some((number, raw)) = lines.next() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with(['#', ';']) {
            continue;
        }
        if line.len() > 250 || line.chars().any(|c| c.is_control() && c != '\t') {
            return Err(invalid());
        }
        let unsupported = || format!("{} {}", tr("Unsupported OpenVPN option on line"), number + 1);
        if let Some(tag) = line.strip_prefix('<').and_then(|s| s.strip_suffix('>')) {
            if !matches!(
                tag,
                "ca" | "cert"
                    | "key"
                    | "extra-certs"
                    | "tls-auth"
                    | "tls-crypt"
                    | "tls-crypt-v2"
                    | "pkcs12"
                    | "crl-verify"
                    | "peer-fingerprint"
                    | "auth-user-pass"
            ) {
                return Err(unsupported());
            }
            let end = format!("</{tag}>");
            let mut contents = Zeroizing::new(String::new());
            loop {
                let (_, part) = lines.next().ok_or_else(invalid)?;
                if part.trim() == end {
                    break;
                }
                if part.contains("</") || part.contains('\r') || part.contains('\x1a') || part.len() > 250 {
                    return Err(invalid());
                }
                contents.push_str(part);
                contents.push('\n');
            }
            if contents.trim().is_empty() {
                return Err(invalid());
            }
            if tag == "auth-user-pass" {
                let mut values = contents.lines();
                let user = values.next().ok_or_else(credentials)?;
                let password = values.next().ok_or_else(credentials)?;
                if values.next().is_some() || output.inline.is_some() {
                    return Err(credentials());
                }
                output.inline = Some((user.into(), password.into()));
                output.login = true;
                continue;
            }
            output.encrypted_key |= tag == "key" && encrypted_key(&contents);
            trust |= matches!(tag, "ca" | "pkcs12" | "peer-fingerprint");
            output.config.push_str(line);
            output.config.push('\n');
            output.config.push_str(&contents);
            output.config.push_str(&end);
            output.config.push('\n');
            continue;
        }
        let mut words = line.split_ascii_whitespace();
        let option = words.next().ok_or_else(invalid)?;
        match option {
            "client" => client = true,
            "tls-client" => tls = true,
            "remote" => {
                let server = words.next().ok_or_else(invalid)?.trim_matches(['"', '\'']);
                if !valid_hostname(server) {
                    return Err(invalid());
                }
                output.has_remote = true;
            }
            "dev" => {
                let name = words.next().ok_or_else(unsupported)?;
                if !name.starts_with("tun")
                    || name.len() > 64
                    || !name.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.'))
                {
                    return Err(unsupported());
                }
                tun = true;
            }
            "peer-fingerprint" if words.next().is_some() => trust = true,
            "auth-user-pass" => {
                output.login = true;
                continue;
            }
            "askpass" | "verb" | "mute" | "mute-replay-warnings" => continue,
            "ignore-unknown-option" if line == "ignore-unknown-option block-outside-dns" => continue,
            "setenv" if line == "setenv opt block-outside-dns" => {
                if !cfg!(windows) {
                    continue;
                }
            }
            "block-outside-dns" | "register-dns" if !cfg!(windows) => continue,
            "ca" | "cert" | "key" | "pkcs12" | "tls-auth" | "tls-crypt" | "tls-crypt-v2" => return Err(invalid()),
            "cipher" => {
                output.allow_cbc = words.next().is_some_and(aes_cbc);
            }
            "data-ciphers" | "data-ciphers-fallback" | "ncp-ciphers" => {
                let list = words.next().unwrap_or_default();
                ciphers = Some(ciphers.unwrap_or(false) || list.split(':').any(aes_cbc));
            }
            "auth" => {
                authenticated &= matches!(
                    words.next().map(|name| name.trim_matches(['"', '\''])),
                    Some("SHA1" | "SHA224" | "SHA256" | "SHA384" | "SHA512")
                );
            }
            "proto"
            | "proto-force"
            | "port"
            | "rport"
            | "lport"
            | "nobind"
            | "bind"
            | "pull"
            | "resolv-retry"
            | "connect-retry"
            | "connect-retry-max"
            | "connect-timeout"
            | "remote-random"
            | "remote-random-hostname"
            | "persist-key"
            | "persist-tun"
            | "auth-nocache"
            | "remote-cert-tls"
            | "remote-cert-ku"
            | "remote-cert-eku"
            | "verify-x509-name"
            | "tls-version-min"
            | "tls-version-max"
            | "tls-cipher"
            | "tls-ciphersuites"
            | "tls-cert-profile"
            | "tls-timeout"
            | "key-direction"
            | "reneg-sec"
            | "keepalive"
            | "ping"
            | "ping-restart"
            | "ping-exit"
            | "explicit-exit-notify"
            | "tun-mtu"
            | "tun-mtu-extra"
            | "mssfix"
            | "fragment"
            | "sndbuf"
            | "rcvbuf"
            | "redirect-gateway"
            | "redirect-private"
            | "route"
            | "route-ipv6"
            | "route-metric"
            | "route-nopull"
            | "route-gateway"
            | "dhcp-option"
            | "pull-filter"
            | "ifconfig"
            | "ifconfig-ipv6"
            | "topology"
            | "float"
            | "fast-io"
            | "tcp-nodelay"
            | "block-ipv6"
            | "block-outside-dns"
            | "register-dns"
            | "disable-dco"
            | "allow-compression"
            | "comp-lzo"
            | "compress"
            | "auth-retry"
            | "session-timeout" => {}
            _ => return Err(unsupported()),
        }
        output.config.push_str(line);
        output.config.push('\n');
    }
    if !(client || tls) || !trust || !tun || !output.has_remote {
        return Err(invalid());
    }
    output.allow_cbc = authenticated && ciphers.unwrap_or(output.allow_cbc);
    if output.login {
        output.config.push_str("auth-user-pass\n");
    }
    Ok(output)
}

fn read_config(path: &Path, extension: &str, invalid: fn() -> String) -> Result<Zeroizing<String>, String> {
    if !path.extension().is_some_and(|s| s.eq_ignore_ascii_case(extension)) || !path.is_file() {
        return Err(invalid());
    }
    let mut source = Zeroizing::new(String::new());
    std::fs::File::open(path)
        .and_then(|f| f.take(MAX_CONFIG as u64 + 1).read_to_string(&mut source))
        .map_err(|_| invalid())?;
    Ok(source)
}

pub fn import_wireguard(path: &Path) -> Result<Profile, String> {
    let mut source = read_config(path, "conf", super::wireguard::invalid)?;
    super::wireguard::Config::parse(&source)?;
    Ok(Profile::WireGuard { wireguard: std::mem::take(&mut *source) })
}

pub fn import_ovpn(path: &Path) -> Result<Profile, String> {
    let source = read_config(path, "ovpn", invalid)?;
    let mut parsed = parse(&source)?;
    let (username, password) = parsed.inline.unwrap_or_default();
    Ok(Profile::OpenVpn {
        config: std::mem::take(&mut *parsed.config),
        username,
        password,
        passphrase: parsed.encrypted_key.then(String::new),
    })
}

impl Profile {
    pub fn protocol(&self) -> &'static str {
        match self {
            Self::WireGuard { .. } => "WireGuard",
            Self::OpenVpn { .. } => "OpenVPN",
            Self::Proxy { proxy, .. } => proxy.name(),
            _ => "VPN",
        }
    }

    pub fn supported(&self) -> bool {
        matches!(self, Self::OpenVpn { .. } | Self::WireGuard { .. } | Self::Proxy { .. })
    }

    pub(super) fn validate(&self) -> Result<(), String> {
        match self {
            Self::WireGuard { wireguard } => super::wireguard::Config::parse(wireguard).map(|_| ()),
            Self::Proxy { .. } => super::proxy::validate(self),
            Self::OpenVpn { .. } => self.input().map(|_| ()),
            _ => Err(super::missing()),
        }
    }

    pub fn server(&self) -> &str {
        match self {
            Self::WireGuard { wireguard } => super::wireguard::endpoint(wireguard),
            Self::Proxy { server, .. } | Self::L2tp { server, .. } => server,
            Self::OpenVpn { config, .. } => {
                let mut inline = false;
                for line in config.lines() {
                    if line.starts_with("</") {
                        inline = false;
                    } else if line.starts_with('<') {
                        inline = true;
                    } else if !inline {
                        let mut words = line.split_ascii_whitespace();
                        if words.next() == Some("remote") {
                            return words.next().unwrap_or_default().trim_matches(['"', '\'']);
                        }
                    }
                }
                ""
            }
            Self::Previous { .. } => "",
        }
    }

    pub(super) fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::WireGuard { wireguard }, Self::WireGuard { wireguard: b }) => wireguard == b,
            (Self::Proxy { proxy, server, username, .. }, Self::Proxy { proxy: p, server: b, username: u, .. }) => {
                proxy == p && server.eq_ignore_ascii_case(b) && username == u
            }
            (Self::L2tp { server, username, .. }, Self::L2tp { server: b, username: u, .. }) => {
                server.eq_ignore_ascii_case(b) && username == u
            }
            (Self::OpenVpn { config, username, .. }, Self::OpenVpn { config: b, username: u, .. }) => {
                config == b && username == u
            }
            _ => false,
        }
    }

    pub(super) fn input(&self) -> Result<(Zeroizing<String>, bool), String> {
        let valid = |v: &str| !v.is_empty() && v.len() <= 240 && !v.chars().any(char::is_control);
        match self {
            Self::OpenVpn { config, username, password, passphrase } => {
                let mut parsed = parse(config)?;
                if parsed.inline.is_some() || parsed.encrypted_key != passphrase.is_some() {
                    return Err(invalid());
                }
                if let Some(value) = passphrase {
                    validate_passphrase(value)?;
                }
                if parsed.login || !username.is_empty() || !password.is_empty() {
                    if [username, password].into_iter().any(|v| !valid(v) || v.len() >= 128 || v.contains("</")) {
                        return Err(credentials());
                    }
                    if !parsed.login {
                        parsed.config.push_str("auth-user-pass\n");
                    }
                }
                Ok((parsed.config, parsed.allow_cbc))
            }
            _ => Err(super::missing()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLIENT: &str = "client\ndev tun\nremote vpn.invalid 1194 udp\n<ca>\nsample\n</ca>\n";

    #[test]
    fn wireguard_import_checks_routes_keys_and_sections() {
        use base64::{engine::general_purpose::STANDARD, Engine};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("client.conf");
        let text = format!(
            "[Interface]\nPrivateKey = {}\nAddress = 192.0.2.2/32, 2001:db8::2/128\nDNS = 192.0.2.53\n\
             [Peer]\nPublicKey = {}\nEndpoint = [2001:db8::1]:51820 # peer\nAllowedIPs = 192.0.2.0/24, ::/0\n",
            STANDARD.encode(rand10::random::<[u8; 32]>()),
            STANDARD.encode(rand10::random::<[u8; 32]>()),
        );
        std::fs::write(&path, &text).unwrap();
        let profile = import_wireguard(&path).unwrap();
        assert_eq!(profile.server(), "[2001:db8::1]:51820");
        let saved = serde_json::to_vec(&profile).unwrap();
        assert!(serde_json::from_slice::<Profile>(&saved).unwrap() == profile);
        for invalid in [
            text.replace("/24", "/33"),
            text.replace("PrivateKey = ", "PrivateKey = !"),
            text.replace("[Peer]", "PostUp = false\n[Peer]"),
            format!("{text}[Peer]\n"),
        ] {
            std::fs::write(&path, invalid).unwrap();
            assert!(import_wireguard(&path).is_err());
        }
    }

    #[test]
    fn import_keeps_inline_identity_and_separates_login_from_config() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("client.ovpn");
        let text = format!(
            "\u{feff}# client\n{CLIENT}<key>\nsample\n</key>\n<auth-user-pass>\nuser\npass phrase\n</auth-user-pass>\n"
        );
        std::fs::write(&path, text.replace('\n', "\r\n")).unwrap();
        let profile = import_ovpn(&path).unwrap();
        let Profile::OpenVpn { config, username, password, passphrase } = &profile else { panic!() };
        assert!(passphrase.is_none());
        assert_eq!(profile.server(), "vpn.invalid");
        assert_eq!(username, "user");
        assert_eq!(password, "pass phrase");
        assert!(!config.contains(password));
        assert!(config.contains("<key>\nsample\n</key>"));
        let saved = serde_json::to_vec(&profile).unwrap();
        let restored: Profile = serde_json::from_slice(&saved).unwrap();
        assert!(restored == profile);
        assert!(restored.input().unwrap().0.ends_with("auth-user-pass\n"));
    }

    #[test]
    fn named_tun_devices_survive_import_and_revalidation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("client.ovpn");
        for device in ["tunrw", "tun0"] {
            let text = CLIENT.replace("dev tun", &format!("dev {device}"));
            std::fs::write(&path, &text).unwrap();
            let profile = import_ovpn(&path).unwrap();
            assert_eq!(profile.input().unwrap().0.as_str(), text);
        }
    }

    #[test]
    fn encrypted_keys_require_a_separate_passphrase_and_keep_the_original_pem() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("client.ovpn");
        for key in [
            "-----BEGIN ENCRYPTED PRIVATE KEY-----\nsample\n-----END ENCRYPTED PRIVATE KEY-----",
            "-----BEGIN RSA PRIVATE KEY-----\nProc-Type: 4,ENCRYPTED\nsample\n-----END RSA PRIVATE KEY-----",
        ] {
            let text = format!(
                "{CLIENT}askpass other.txt\n<key>\n{key}\n</key>\n<auth-user-pass>\nuser\nlogin\n</auth-user-pass>\n"
            );
            std::fs::write(&path, text).unwrap();
            let mut profile = import_ovpn(&path).unwrap();
            assert!(profile.input().is_err());
            for value in ["two\nlines", "bad\0value", &"a".repeat(128), "key password"] {
                let Profile::OpenVpn { passphrase: Some(passphrase), .. } = &mut profile else { panic!() };
                *passphrase = value.into();
                assert_eq!(profile.input().is_ok(), value == "key password");
            }
            let saved = serde_json::to_vec(&profile).unwrap();
            let restored: Profile = serde_json::from_slice(&saved).unwrap();
            assert!(restored == profile);
            let (input, _) = restored.input().unwrap();
            assert!(input.contains(key));
            assert!(input.ends_with("auth-user-pass\n") && !input.contains("login"));
            assert!(!input.contains("askpass") && !input.contains("key password"));
        }
    }

    #[test]
    fn passphrase_check_opens_the_embedded_key_without_vpn_credentials() {
        use crate::vpn::check_passphrase;
        use openssl::{pkey::PKey, rsa::Rsa, symm::Cipher};

        let key = PKey::from_rsa(Rsa::generate(2048).unwrap()).unwrap();
        let phrase = "тестовая фраза";
        let cipher = Cipher::aes_256_cbc();
        for pem in [
            key.private_key_to_pem_pkcs8_passphrase(cipher, phrase.as_bytes()).unwrap(),
            key.rsa().unwrap().private_key_to_pem_passphrase(cipher, phrase.as_bytes()).unwrap(),
        ] {
            let config = format!("{CLIENT}auth-user-pass\n<key>\n{}</key>\n", String::from_utf8(pem).unwrap());
            let parsed = parse(&config).unwrap();
            assert!(parsed.encrypted_key && parsed.login);
            check_passphrase(&parsed.config, phrase).unwrap();
            for wrong in ["", "incorrect", "invalid\n", "bad\0value", &"x".repeat(128)] {
                assert!(check_passphrase(&parsed.config, wrong).is_err());
            }
            check_passphrase(&parsed.config, phrase).unwrap();
        }
        assert!(check_passphrase(CLIENT, phrase).is_err());
        assert!(check_passphrase("<key>\n-----BEGIN ENCRYPTED PRIVATE KEY-----\n</key>\n", phrase).is_err());
    }

    #[test]
    fn openvpn_rejects_external_files_commands_and_incomplete_profiles() {
        for option in [
            "plugin other",
            "config other.ovpn",
            "script-security 2",
            "up command",
            "down command",
            "management localhost 2000",
            "key client.key",
            "ca ca.crt",
            "dev tap",
            "dev tap0",
            "dev",
            "dev tun/other",
            "<cert>\nunfinished",
            "<cert>\n</cert> extra\nup command\n</cert>",
            "<cert>\ntext\rup command\n</cert>",
        ] {
            assert!(parse(&format!("{CLIENT}{option}\n")).is_err(), "{option}");
        }
        for missing in ["client\n", "dev tun\n", "remote vpn.invalid 1194 udp\n", "<ca>\nsample\n</ca>\n"] {
            assert!(parse(&CLIENT.replace(missing, "")).is_err());
        }
        assert!(parse("").is_err());
        assert!(parse(&format!("{CLIENT}#{}", "a".repeat(MAX_CONFIG))).is_err());
        assert!(parse(&format!("{CLIENT}<key>\n{}\n</key>", "x".repeat(256))).is_err());
    }

    #[test]
    fn only_explicit_authenticated_aes_cbc_enables_legacy_ciphers() {
        let input = |options: &str| {
            Profile::OpenVpn {
                config: format!("{CLIENT}{options}\n"),
                username: String::new(),
                password: String::new(),
                passphrase: None,
            }
            .input()
            .unwrap()
        };
        for cipher in ["AES-128-CBC", "AES-192-CBC", "AES-256-CBC"] {
            assert!(input(&format!("cipher {cipher}\nauth SHA256")).1);
            assert!(input(&format!("data-ciphers AES-128-GCM:{cipher}")).1);
        }
        assert!(input("cipher AES-256-CBC").1);
        for options in [
            "cipher AES-256-CBC\ndata-ciphers AES-128-GCM",
            "ncp-ciphers AES-256-GCM\ncipher AES-256-CBC",
            "cipher AES-256-CBC\ndata-ciphers-fallback AES-128-GCM",
            "auth none\ncipher AES-256-CBC",
            "cipher AES-256-GCM",
            "cipher none",
            "<cert>\ncipher AES-256-CBC\n</cert>",
        ] {
            assert!(!input(options).1, "{options}");
        }
    }

    #[test]
    fn openvpn_revalidates_saved_options_and_credentials() {
        let login = |config: &str, password: &str| {
            Profile::OpenVpn {
                config: format!("{config}auth-user-pass\n"),
                username: "user".into(),
                password: password.into(),
                passphrase: None,
            }
            .input()
        };
        assert!(login(CLIENT, "value").is_ok());
        assert!(login(&format!("{CLIENT}plugin other\n"), "value").is_err());
        for password in ["", "one\ntwo", "one\rtwo", "</auth-user-pass>", "one\x1atwo"] {
            assert!(login(CLIENT, password).is_err());
        }
    }

    #[test]
    fn l2tp_never_generates_a_system_connection() {
        let profile = Profile::L2tp {
            server: "vpn.invalid".into(),
            username: "test".into(),
            password: "pass".into(),
            secret: "shared".into(),
            default_route: true,
        };
        assert!(profile.input().is_err());
    }

    #[test]
    fn system_profile_requires_local_setup() {
        let profile: Profile = serde_json::from_str(r#"{"name":"old","protocol":"L2TP","service":"old"}"#).unwrap();
        assert!(profile.input().is_err());
    }
}
