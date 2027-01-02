use anyhow::{bail, ensure, Context, Result};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    Rdp,
    Vnc,
}

pub use crate::desktop_host::VncTransport;

impl VncTransport {
    pub fn label(self) -> &'static str {
        match self {
            Self::Unencrypted => "Unencrypted",
            Self::Tls => "Direct TLS",
            Self::VeNCrypt => "VeNCrypt (X.509)",
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Default, PartialEq, Eq)]
pub enum GatewayMode {
    #[default]
    Disabled,
    Always,
    Detect,
}

impl GatewayMode {
    fn number(self) -> u8 {
        match self {
            Self::Disabled => 0,
            Self::Always => 1,
            Self::Detect => 2,
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Default, PartialEq, Eq)]
pub enum AudioMode {
    Client,
    Server,
    #[default]
    Disabled,
}

impl AudioMode {
    fn number(self) -> u8 {
        match self {
            Self::Client => 0,
            Self::Server => 1,
            Self::Disabled => 2,
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Default, PartialEq, Eq)]
pub enum MonitorMode {
    #[default]
    Logical,
    AllPhysical,
    SelectedPhysical,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Default)]
pub struct RemoteApp {
    pub enabled: bool,
    pub properties: BTreeMap<String, (char, String)>,
}

impl RemoteApp {
    pub fn property(&self, name: &str) -> &str {
        self.properties.get(name).map(|(_, value)| value.as_str()).unwrap_or_default()
    }

    pub fn program(&self) -> &str {
        let program = self.property("remoteapplicationprogram");
        if program.trim().is_empty() {
            self.property("alternate shell")
        } else {
            program
        }
    }

    pub fn directory(&self) -> &str {
        let directory = self.property("remoteapplicationworkingdir");
        if directory.is_empty() {
            self.property("shell working directory")
        } else {
            directory
        }
    }
}

fn remote_app_field(name: &str, ty: char) -> bool {
    matches!((name, ty),
        ("remoteapplicationprogram" | "remoteapplicationcmdline" | "remoteapplicationname"
         | "remoteapplicationicon" | "remoteapplicationfile" | "remoteapplicationguid"
         | "remoteapplicationfileextensions"
         | "remoteapplicationworkingdir" | "alternate shell" | "shell working directory", 's')
        | ("remoteapplicationexpandcmdline" | "remoteapplicationexpandworkingdir"
           | "disableremoteappcapscheck", 'i')
    )
}

#[derive(serde::Serialize, serde::Deserialize, Clone)]
pub struct Profile {
    pub protocol: Protocol,
    pub host: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vpn_relay: Option<(u16, String)>,
    pub port: u16,
    pub user: String,
    pub domain: String,
    pub gateway: String,
    pub gateway_mode: GatewayMode,
    pub separate_gateway_account: bool,
    pub gateway_user: String,
    pub gateway_domain: String,
    pub entra_id: String,
    pub card: bool,
    pub clipboard: bool,
    pub vnc_transport: VncTransport,
    pub audio: AudioMode,
    pub relative: bool,
    pub drive: Option<PathBuf>,
    #[serde(default)]
    pub auto_resolution: bool,
    pub width: u16,
    pub height: u16,
    pub monitors: u16,
    pub monitor_mode: MonitorMode,
    pub selected_monitors: Vec<u32>,
    pub remote_app: RemoteApp,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub enum DesktopEvent {
    RememberRdpCertificate([u8; 32]),
    Closed(Option<String>),
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, PartialEq, Eq, Default)]
pub enum Transfer {
    #[default]
    Idle,
    Waiting,
    Ready,
    Failed,
    Unavailable,
}

#[derive(serde::Serialize, serde::Deserialize, Default, Clone, PartialEq, Eq)]
pub struct TabControls {
    pub transfer: Transfer,
    pub folder: Option<String>,
    pub folder_pending: bool,
    pub folder_failed: bool,
    pub clipboard_failed: bool,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, PartialEq, Eq)]
#[repr(C)]
pub struct UsbId {
    pub vendor: u16,
    pub product: u16,
    pub bus: u8,
    pub address: u8,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy)]
pub enum UsbRequest {
    Refresh,
    Attach(UsbId),
    Detach(UsbId),
}

#[derive(serde::Serialize, serde::Deserialize, Clone)]
pub struct UsbDevice {
    pub id: UsbId,
    pub label: String,
    pub redirected: bool,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Default)]
pub struct UsbDevices {
    pub items: Vec<UsbDevice>,
    pub can_attach: bool,
    pub error: Option<String>,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct DesktopKey {
    pub scan: u16,
    pub label: String,
    pub left: f32,
    pub width: f32,
    pub row: u8,
    pub tall: bool,
    pub pressed: bool,
    pub lit: bool,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy)]
pub enum DesktopShortcut {
    Copy,
    Cut,
    Paste,
    AltTab,
    CtrlAltDel,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub enum TabInput {
    Pointer(u16, u16, u8, bool, i16),
    Key {
        name: String,
        physical: Option<String>,
        text: Option<String>,
        down: bool,
        ctrl: bool,
        shift: bool,
        alt: bool,
        platform: bool,
    },
    Modifiers(bool, bool, bool),
    Shortcut(DesktopShortcut),
    Active(bool),
    Resize(u16, u16),
    Upload(Option<PathBuf>),
    PasteText,
    PasteFile,
    ShareFolder(Option<PathBuf>),
    Usb(UsbRequest),
    Direct(bool),
    Keyboard(bool),
    Tap(u16),
    Trust(bool),
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct ConnectionStep {
    pub status: String,
    pub line: String,
}

#[cfg(not(target_os = "android"))]
pub struct ConnectionLog {
    pub status: String,
    pub lines: Vec<String>,
}

#[cfg(not(target_os = "android"))]
impl ConnectionLog {
    pub fn new(vpn: bool) -> Self {
        let status = crate::language::text(if vpn { "Connecting to VPN…" } else { "Connecting…" }).to_owned();
        Self { lines: vec![status.clone()], status }
    }

    pub fn push(&mut self, step: ConnectionStep) {
        self.status = step.status;
        self.lines.push(step.line);
    }

    pub fn finish(&mut self, message: &str) {
        let tr = crate::language::text;
        if message == "Disconnected" || message == tr("Disconnected") {
            self.status = tr("Disconnected").into();
            self.lines.push(self.status.clone());
        } else {
            self.status = tr("Connection failed").into();
            for line in message.lines() {
                if !line.starts_with('+') || !self.lines.iter().any(|entry| entry == line) {
                    self.lines.push(line.to_owned());
                }
            }
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
pub enum TabOutput {
    Progress(ConnectionStep),
    Certificate([u8; 32]),
    Image(usize, usize),
    Controls(TabControls),
    Usb(UsbDevices),
    Keyboard(Vec<DesktopKey>),
    Closed(String),
}

#[cfg(not(target_os = "android"))]
#[derive(serde::Serialize, serde::Deserialize)]
pub enum WindowInput {
    Log(ConnectionStep),
    Failed(String),
    Connect(u64, Box<DesktopRequest>),
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct DesktopRequest {
    pub label: String,
    pub language: crate::language::Language,
    pub rdp_pin: Option<[u8; 32]>,
    pub profile: Profile,
    pub password: String,
    pub gateway_password: String,
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            protocol: Protocol::Rdp,
            host: String::new(),
            vpn_relay: None,
            port: 3389,
            user: String::new(),
            domain: String::new(),
            gateway: String::new(),
            gateway_mode: GatewayMode::default(),
            separate_gateway_account: false,
            gateway_user: String::new(),
            gateway_domain: String::new(),
            entra_id: String::new(),
            card: false,
            clipboard: false,
            vnc_transport: VncTransport::default(),
            audio: AudioMode::default(),
            relative: false,
            drive: None,
            auto_resolution: false,
            width: 1920,
            height: 1080,
            monitors: 1,
            monitor_mode: MonitorMode::default(),
            selected_monitors: Vec::new(),
            remote_app: RemoteApp::default(),
        }
    }
}

impl Profile {
    pub fn dynamic_resolution(&self) -> bool {
        self.auto_resolution && self.protocol == Protocol::Rdp
            && self.monitor_mode == MonitorMode::Logical && self.monitors == 1
            && !self.remote_app.enabled
    }

    pub fn valid_desktop_size(width: u16, height: u16, monitors: u16) -> bool {
        (1..=4).contains(&monitors)
            && (320..=8192).contains(&width)
            && (200..=4096).contains(&height)
            && u64::from(width) * u64::from(height) * u64::from(monitors) <= 16_777_216
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            !self.host.is_empty() && self.port != 0,
            "Enter a host and port."
        );
        ensure!(
            self.host.parse::<std::net::IpAddr>().is_ok()
                || self
                    .host
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'.' | b'_')),
            "Invalid host name."
        );
        for value in [
            &self.user,
            &self.domain,
            &self.gateway,
            &self.gateway_user,
            &self.gateway_domain,
            &self.entra_id,
        ] {
            ensure!(
                !value.chars().any(char::is_control),
                "Invalid control character in connection settings."
            );
        }
        ensure!(
            self.protocol == Protocol::Vnc || self.monitor_mode != MonitorMode::Logical
                || Self::valid_desktop_size(self.width, self.height, self.monitors),
            "Desktop size exceeds the supported range."
        );
        ensure!(
            (self.monitor_mode != MonitorMode::SelectedPhysical || !self.selected_monitors.is_empty())
                && self.selected_monitors.len() <= 16
                && self.selected_monitors.iter().enumerate().all(|(i, id)| !self.selected_monitors[..i].contains(id)),
            "Select between 1 and 16 different monitors."
        );
        ensure!(
            self.remote_app.properties.iter().all(|(name, (ty, value))|
                remote_app_field(name, *ty) && !value.chars().any(|c| matches!(c, '\r' | '\n' | '\0'))
            ),
            "Invalid RemoteApp setting."
        );
        Ok(())
    }

    pub fn validate_connection(&self) -> Result<()> {
        self.validate()?;
        ensure!(
            self.protocol != Protocol::Rdp || !self.remote_app.enabled || !self.remote_app.program().trim().is_empty(),
            "Enter the published RemoteApp program."
        );
        if self.protocol == Protocol::Rdp && self.gateway_mode != GatewayMode::Disabled {
            self.gateway_endpoint()?;
            ensure!(
                self.entra_id.is_empty() && !self.card,
                "Gateway connections use password authentication."
            );
            ensure!(
                !self.separate_gateway_account || !self.gateway_user.trim().is_empty(),
                "Enter the RD Gateway username."
            );
        }
        Ok(())
    }

    pub fn gateway_endpoint(&self) -> Result<String> {
        let address = self.gateway.trim();
        ensure!(!address.is_empty(), "Enter the RD Gateway address.");
        let endpoint = url::Url::parse(&format!("https://{address}"))
            .context("Invalid RD Gateway address.")?;
        ensure!(
            !address.contains('@') && endpoint.path() == "/" && !address.ends_with('/')
                && endpoint.query().is_none() && endpoint.fragment().is_none(),
            "Invalid RD Gateway address."
        );
        let host = endpoint.host_str().context("Missing RD Gateway address.")?;
        Ok(match endpoint.port() {
            Some(port) if port != 0 => format!("{host}:{port}"),
            Some(_) => bail!("Invalid RD Gateway port."),
            None => host.to_owned(),
        })
    }

    pub fn gateway_account(&self) -> String {
        if self.gateway_domain.is_empty() || self.gateway_user.contains(['\\', '@']) {
            self.gateway_user.clone()
        } else {
            format!("{}\\{}", self.gateway_domain, self.gateway_user)
        }
    }

    pub fn import(path: &Path) -> Result<Self> {
        let mut bytes = Vec::new();
        std::fs::File::open(path)?
            .take(262145)
            .read_to_end(&mut bytes)?;
        Self::decode(&bytes)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        ensure!(bytes.len() <= 262144, "RDP file is too large.");
        let text = if let Some(b) = bytes.strip_prefix(&[0xff, 0xfe]) {
            ensure!(b.len() % 2 == 0, "Invalid UTF-16 RDP file.");
            String::from_utf16(
                &b.chunks_exact(2)
                    .map(|p| u16::from_le_bytes([p[0], p[1]]))
                    .collect::<Vec<_>>(),
            )?
        } else {
            std::str::from_utf8(bytes)?
                .trim_start_matches('\u{feff}')
                .to_owned()
        };
        Self::parse(&text)
    }

    fn parse(text: &str) -> Result<Self> {
        let mut profile = Self::default();
        let mut gateway_method = None;
        let mut same_gateway_account = None;
        let mut multimon = None;
        let mut logical_count = None;
        for line in text.lines() {
            let mut fields = line.splitn(3, ':');
            let (Some(key), Some(ty), Some(value)) = (fields.next(), fields.next(), fields.next()) else {
                continue;
            };
            let key = key.trim().to_ascii_lowercase();
            match (key.as_str(), ty) {
                ("full address", "s") => {
                    let u = url::Url::parse(&format!("rdp://{value}"))?;
                    ensure!(
                        u.username().is_empty()
                            && u.password().is_none()
                            && u.path().is_empty()
                            && u.query().is_none()
                            && u.fragment().is_none(),
                        "Invalid RDP address."
                    );
                    profile.host = u
                        .host_str()
                        .context("Missing host")?
                        .trim_matches(['[', ']'])
                        .into();
                    if let Some(port) = u.port() {
                        profile.port = port;
                    }
                }
                ("server port", "i") => profile.port = value.parse()?,
                ("username", "s") => profile.user = value.into(),
                ("domain", "s") => profile.domain = value.into(),
                ("gatewayhostname", "s") => profile.gateway = value.into(),
                ("gatewayusagemethod", "i") => gateway_method = Some(value.trim()),
                ("promptcredentialonce", "i") => same_gateway_account = Some(value.trim() == "1"),
                ("gatewayusername", "s") => profile.gateway_user = value.into(),
                ("gatewaydomain", "s") => profile.gateway_domain = value.into(),
                ("dynamic resolution", "i") => profile.auto_resolution = value.trim() == "1",
                ("desktopwidth", "i") => profile.width = value.parse()?,
                ("desktopheight", "i") => profile.height = value.parse()?,
                ("redirectclipboard", "i") => profile.clipboard = value == "1",
                ("audiomode", "i") => profile.audio = match value.trim() {
                    "0" => AudioMode::Client,
                    "1" => AudioMode::Server,
                    "2" => AudioMode::Disabled,
                    _ => bail!("Invalid RDP audio mode."),
                },
                ("use multimon", "i") => multimon = Some(value.trim() == "1"),
                ("selectedmonitors", "s") => profile.selected_monitors = if value.trim().is_empty() {
                    Vec::new()
                } else {
                    value.split([',', ';']).map(|id| id.trim().parse()).collect::<Result<_, _>>()?
                },
                ("termian monitors", "i") => logical_count = Some(value.parse()?),
                ("termian relative mouse", "i") => profile.relative = value == "1",
                ("remoteapplicationmode", "i") => profile.remote_app.enabled = value.trim() == "1",
                (name, "s") if remote_app_field(name, 's') => {
                    profile.remote_app.properties.insert(key, ('s', value.into()));
                }
                (name, "i") if remote_app_field(name, 'i') => {
                    let _: i32 = value.trim().parse()?;
                    profile.remote_app.properties.insert(key, ('i', value.into()));
                }
                _ => {}
            }
        }
        profile.gateway_mode = match gateway_method {
            Some("0" | "4") => GatewayMode::Disabled,
            Some("1") => GatewayMode::Always,
            Some("2") => GatewayMode::Detect,
            Some(_) => bail!("This RD Gateway mode cannot be imported."),
            None if !profile.gateway.is_empty() => GatewayMode::Always,
            None => GatewayMode::Disabled,
        };
        profile.separate_gateway_account =
            !same_gateway_account.unwrap_or(profile.gateway_user.is_empty());
        profile.monitors = logical_count.unwrap_or(1);
        if multimon.unwrap_or(!profile.selected_monitors.is_empty()) {
            if !profile.selected_monitors.is_empty() {
                profile.monitor_mode = MonitorMode::SelectedPhysical;
            } else if logical_count.is_none() {
                profile.monitor_mode = MonitorMode::AllPhysical;
            }
        }
        profile.validate()?;
        Ok(profile)
    }

    pub fn export(&self, path: &Path) -> Result<()> {
        std::fs::write(path, self.export_text()?)?;
        Ok(())
    }

    pub fn export_text(&self) -> Result<String> {
        self.validate()?;
        if self.protocol != Protocol::Rdp {
            bail!("Select RDP to export an RDP file.");
        }
        let host = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        Ok(self.encode(&host))
    }

    fn encode(&self, host: &str) -> String {
        use std::fmt::Write as _;
        let multimon = self.monitor_mode != MonitorMode::Logical || self.monitors > 1;
        let mut content = format!(
            "full address:s:{host}:{}\r\nusername:s:{}\r\ndomain:s:{}\r\ngatewayhostname:s:{}\r\ngatewayusagemethod:i:{}\r\npromptcredentialonce:i:{}\r\ngatewayusername:s:{}\r\ngatewaydomain:s:{}\r\ndesktopwidth:i:{}\r\ndesktopheight:i:{}\r\nuse multimon:i:{}\r\ntermian relative mouse:i:{}\r\nredirectclipboard:i:{}\r\naudiomode:i:{}\r\n",
            self.port,
            self.user,
            self.domain,
            self.gateway,
            self.gateway_mode.number(),
            u8::from(!self.separate_gateway_account),
            self.gateway_user,
            self.gateway_domain,
            self.width,
            self.height,
            u8::from(multimon),
            u8::from(self.relative),
            u8::from(self.clipboard),
            self.audio.number(),
        );
        if self.dynamic_resolution() {
            content.push_str("dynamic resolution:i:1\r\n");
        }
        if self.monitor_mode == MonitorMode::Logical {
            let _ = write!(content, "termian monitors:i:{}\r\n", self.monitors);
        }
        if (self.monitor_mode == MonitorMode::SelectedPhysical || !multimon)
            && !self.selected_monitors.is_empty()
        {
            let ids = self.selected_monitors.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
            let _ = write!(content, "selectedmonitors:s:{ids}\r\n");
        }
        if self.remote_app.enabled || !self.remote_app.properties.is_empty() {
            let mode = u8::from(self.remote_app.enabled);
            let _ = write!(content, "remoteapplicationmode:i:{mode}\r\n");
            for (name, (ty, value)) in &self.remote_app.properties {
                let _ = write!(content, "{name}:{ty}:{value}\r\n");
            }
        }
        content
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monitor_selection_round_trips_in_file_order() {
        let p = Profile::parse(
            "full address:s:desktop.test\r\nselectedmonitors:s:2, 0,1\r\nuse multimon:i:1\r\n",
        ).unwrap();
        assert!(p.monitor_mode == MonitorMode::SelectedPhysical);
        assert_eq!(p.selected_monitors, [2, 0, 1]);
        let encoded = p.encode(&p.host);
        assert!(encoded.contains("selectedmonitors:s:2,0,1\r\n"));
        assert_eq!(Profile::parse(&encoded).unwrap().selected_monitors, p.selected_monitors);
    }

    #[test]
    fn dynamic_resolution_requires_one_logical_desktop() {
        let mut p = Profile::parse("full address:s:desktop.test\ndynamic resolution:i:1\n").unwrap();
        assert!(Profile::parse(&p.encode(&p.host)).unwrap().dynamic_resolution());
        p.remote_app.enabled = true;
        assert!(!p.dynamic_resolution());
        p.remote_app.enabled = false;
        p.monitor_mode = MonitorMode::AllPhysical;
        assert!(!p.encode(&p.host).contains("dynamic resolution"));
    }

    #[test]
    fn unqualified_multimon_uses_all_displays() {
        let p = Profile::parse("full address:s:desktop.test\nuse multimon:i:1\n").unwrap();
        assert!(p.monitor_mode == MonitorMode::AllPhysical);
        let encoded = p.encode(&p.host);
        assert!(!encoded.contains("termian monitors"));
        assert!(Profile::parse(&encoded).unwrap().monitor_mode == MonitorMode::AllPhysical);

        let p = Profile::parse("full address:s:desktop.test\ntermian monitors:i:3\nuse multimon:i:1\n").unwrap();
        assert!(p.monitor_mode == MonitorMode::Logical);
        assert_eq!(p.monitors, 3);
    }

    #[test]
    fn remote_app_gateway_and_audio_round_trip_without_password_fields() {
        let p = Profile::parse(concat!(
            "full address:s:desktop.test\n",
            "remoteapplicationmode:i:1\n",
            "remoteapplicationprogram:s:||Editor\n",
            "remoteapplicationcmdline:s:--label=:i:1\n",
            "remoteapplicationexpandcmdline:i:1\n",
            "gatewayusagemethod:i:2\n",
            "gatewayhostname:s:gateway.test:443\n",
            "gatewayusername:s:gateway-user\n",
            "gatewaydomain:s:WORKGROUP\n",
            "promptcredentialonce:i:0\n",
            "gatewaypassword:s:ignored\n",
            "password 51:b:00\n",
            "audiomode:i:1\n",
        )).unwrap();
        let encoded = p.encode(&p.host);
        assert!(!encoded.contains("password"));
        assert!(encoded.contains("audiomode:i:1\r\n"));
        assert!(encoded.contains("gatewayusagemethod:i:2\r\n"));
        let restored = Profile::parse(&encoded).unwrap();
        assert!(restored.gateway_mode == GatewayMode::Detect);
        assert_eq!(restored.gateway_account(), "WORKGROUP\\gateway-user");
        assert_eq!(restored.gateway_endpoint().unwrap(), "gateway.test");
        assert!(restored.separate_gateway_account);
        assert!(restored.audio == AudioMode::Server);
        assert!(restored.remote_app.enabled);
        assert_eq!(restored.remote_app.property("remoteapplicationprogram"), "||Editor");
        assert_eq!(restored.remote_app.properties, p.remote_app.properties);
    }
}
