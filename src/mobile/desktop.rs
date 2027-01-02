use super::*;
use crate::{
    desktop_host::rdp_account,
    profile::{AudioMode, GatewayMode, Profile, Protocol},
    rdp_trust::RdpTrust,
    vault::IdentityKind,
    viewer::Remote,
};
use jni::objects::JIntArray;

pub(super) struct Tab {
    pub remote: Remote,
    pub assistant: assistant::Assistant,
    pub archive: Archive,
}

fn configure_rdp(
    p: &mut Profile,
    resolution: Option<Resolution>,
    args: &Value,
) -> Result<(), String> {
    p.auto_resolution = resolution == Some(Resolution::Auto);
    if let Some(Resolution::Fixed(size)) = resolution {
        (p.width, p.height) = size;
    }
    if let Some(size) = args["size"].as_str().filter(|s| !s.is_empty()) {
        p.auto_resolution = size == "Auto";
        if !p.auto_resolution {
            (p.width, p.height) = size
                .split_once('x')
                .and_then(|(w, h)| Some((w.trim().parse().ok()?, h.trim().parse().ok()?)))
                .ok_or("Invalid display size or monitor count.")?;
        }
    }
    p.monitors = args["monitors"]
        .as_u64()
        .unwrap_or(1)
        .try_into()
        .map_err(|_| "Invalid display size or monitor count.")?;
    p.audio = match text(args, "audio") {
        "Client" => AudioMode::Client,
        "Server" => AudioMode::Server,
        _ => AudioMode::Disabled,
    };
    p.relative = args["relative"] == true;
    p.gateway = text(args, "gateway").trim().to_owned();
    if !p.gateway.is_empty() {
        p.gateway_mode = if args["detect"] == true {
            GatewayMode::Detect
        } else {
            GatewayMode::Always
        };
        p.gateway_user = text(args, "gatewayUser").trim().to_owned();
        p.gateway_domain = text(args, "gatewayDomain").trim().to_owned();
        p.separate_gateway_account = !p.gateway_user.is_empty();
    }
    if !text(args, "program").trim().is_empty() {
        p.remote_app.enabled = true;
        for (field, property) in [
            ("program", "remoteapplicationprogram"),
            ("arguments", "remoteapplicationcmdline"),
            ("directory", "remoteapplicationworkingdir"),
        ] {
            p.remote_app
                .properties
                .insert(property.into(), ('s', text(args, field).to_owned()));
        }
    }
    Ok(())
}

pub(super) fn import_rdp(args: &Value) -> Result<Value, String> {
    let bytes = Zeroizing::new(
        STANDARD
            .decode(text(args, "data"))
            .map_err(|_| "Could not read the selected item.")?,
    );
    let p = Profile::decode(&bytes).map_err(|e| e.to_string())?;
    if p.monitor_mode != crate::profile::MonitorMode::Logical {
        return Err("Select logical monitors for Android.".into());
    }
    let gateway = p.gateway_mode != GatewayMode::Disabled;
    let separate = gateway && p.separate_gateway_account;
    let app = &p.remote_app;
    Ok(json!({
        "address":p.host,"port":p.port,"user":p.user,"domain":p.domain,
        "size":if p.dynamic_resolution() {"Auto".to_owned()} else {format!("{}x{}",p.width,p.height)},
        "monitors":p.monitors,"audio":p.audio,"relative":p.relative,"clipboard":p.clipboard,
        "gateway":if gateway {p.gateway.as_str()} else {""},"detect":p.gateway_mode==GatewayMode::Detect,
        "gatewayUser":if separate {p.gateway_user.as_str()} else {""},
        "gatewayDomain":if separate {p.gateway_domain.as_str()} else {""},
        "program":if app.enabled {app.program()} else {""},
        "arguments":if app.enabled {app.property("remoteapplicationcmdline")} else {""},
        "directory":if app.enabled {app.directory()} else {""}
    }))
}

pub(super) fn export_rdp(args: &Value) -> Result<Value, String> {
    let mut p = Profile {
        host: text(args, "address").trim().trim_matches(['[', ']']).into(),
        port: text(args, "port")
            .parse()
            .map_err(|_| "Enter a host and port.")?,
        user: text(args, "user").trim().into(),
        domain: text(args, "domain").trim().into(),
        clipboard: args["clipboard"] == true,
        ..Profile::default()
    };
    configure_rdp(&mut p, Some(Resolution::Auto), args)?;
    Ok(json!({"data":p.export_text().map_err(|e|e.to_string())?}))
}

impl App {
    pub(super) fn open_desktop(
        &mut self,
        host: Option<u64>,
        args: &Value,
    ) -> Result<Value, String> {
        if self.session_count() >= 12 {
            return Err("Close a terminal tab before opening another.".into());
        }
        let mut p = Profile::default();
        let mut password = Zeroizing::new(text(args, "password").to_owned());
        let title;
        let desktop;
        if let Some(id) = host {
            let h = self.vault.host(id).ok_or("Host not found.")?;
            if h.settings.vpn.is_some() {
                return Err(crate::language::text("This host requires a desktop VPN tunnel.").into());
            }
            title = h.label.clone();
            desktop = h.settings.desktop.clone().ok_or("Select RDP or VNC.")?;
            p.host = h.address.trim().into();
            p.port = h.port.unwrap_or_else(|| desktop.port());
            let (user, secret, _) = self.vault.credentials(h);
            p.user = user.unwrap_or_default();
            if password.is_empty() {
                password = Zeroizing::new(secret.unwrap_or_default());
            }
            if h.identity.is_some() && matches!(desktop, Desktop::Rdp { .. }) {
                let Some(IdentityKind::Rdp { domain }) =
                    self.vault.host_identity(h).map(|i| &i.kind)
                else {
                    return Err("Select an RDP identity for this host.".into());
                };
                p.domain = domain.clone();
            } else if let Desktop::Rdp { domain, .. } = &desktop {
                p.domain = domain.clone();
            }
        } else {
            p.host = text(args, "address")
                .trim()
                .trim_matches(['[', ']'])
                .to_owned();
            title = p.host.clone();
            p.port = text(args, "port")
                .parse()
                .map_err(|_| "Enter a host and port.")?;
            p.domain = text(args, "domain").trim().to_owned();
            desktop = match text(args, "protocol") {
                "RDP" => Desktop::Rdp {
                    domain: p.domain.clone(),
                    resolution: Some(Resolution::Auto),
                },
                "VNC" => Desktop::Vnc(match text(args, "transport") {
                    "Tls" => VncTransport::Tls,
                    "VeNCrypt" => VncTransport::VeNCrypt,
                    "Unencrypted" => VncTransport::Unencrypted,
                    _ => return Err("Invalid VNC transport.".into()),
                }),
                _ => return Err("Select RDP or VNC.".into()),
            };
        }
        if !text(args, "user").trim().is_empty() {
            p.user = text(args, "user").trim().to_owned();
        }
        p.clipboard = args["clipboard"]
            .as_bool()
            .unwrap_or(matches!(desktop, Desktop::Rdp { .. }));
        let mut trust = None;
        match desktop {
            Desktop::Vnc(mode) => {
                p.protocol = Protocol::Vnc;
                p.vnc_transport = mode;
            }
            Desktop::Rdp { resolution, .. } => {
                (p.user, p.domain) = rdp_account(p.user.trim(), p.domain.trim())?;
                p.entra_id = text(args, "entra").trim().into();
                if p.entra_id.is_empty() && (p.user.is_empty() || password.is_empty()) {
                    return Ok(json!({"credentials":true,"needsUser":p.user.is_empty()}));
                }
                configure_rdp(&mut p, resolution, args)?;
                trust = host.map(|id| {
                    RdpTrust::new(&self.store, self.vaults.selected(), id, &p.host, p.port)
                });
            }
        }
        let archive = Archive::new(
            &self.store,
            self.vaults.selected(),
            host,
            host.is_none()
                .then_some((&p.host, p.port, Some(p.user.as_str()))),
        );
        let gateway = Zeroizing::new(text(args, "gatewayPassword").to_owned());
        let mut remote =
            Remote::start(host, title.clone(), p, password, gateway, trust, &self.root)
                .map_err(|e| e.to_string())?;
        remote.history = Some(self.vault.record_connection(crate::vault::HistoryEntry {
            label: title,
            host,
            connected_at: chrono::Utc::now().timestamp(),
            device: "Android".into(),
            subtitle: remote.protocol.to_lowercase(),
            ..Default::default()
        }));
        self.store.save(&self.vault)?;
        self.allocate_tab();
        self.desktops.insert(
            self.next_tab,
            Tab {
                remote,
                archive,
                assistant: Default::default(),
            },
        );
        self.select(self.next_tab)
    }

    pub(super) fn poll_desktops(&mut self, visible: bool) -> Option<Value> {
        let mut state = None;
        let mut changed = false;
        for (id, tab) in &mut self.desktops {
            if tab.assistant.receiving() {
                tab.assistant.poll(Some(&tab.archive));
            }
            let remote = &mut tab.remote;
            let (finished, update) = remote.poll(*id, visible && self.selected == Some(*id));
            if let Some(update) = update {
                state = Some(update);
            }
            if let Some(row) = remote
                .history
                .and_then(|id| self.vault.history_entry_mut(id))
            {
                if !row.connected && remote.ready() {
                    row.connected = true;
                    changed = true;
                }
                if finished {
                    row.disconnected_at = Some(chrono::Utc::now().timestamp());
                    remote.history = None;
                    changed = true;
                }
            }
        }
        if changed {
            let _ = self.store.save(&self.vault);
        }
        state
    }
}

#[no_mangle]
pub extern "system" fn Java_app_termian_mobile_MobileDesktop_frame(
    env: JNIEnv,
    _: JClass,
    id: i64,
    width: i32,
    pixels: JIntArray,
) -> u8 {
    let Ok(mut app) = APP.lock() else { return 0 };
    let Some(app) = app.as_mut().filter(|app| app.selected == Some(id as u64)) else {
        return 0;
    };
    let Some(tab) = app.desktops.get_mut(&(id as u64)) else {
        return 0;
    };
    let r = &mut tab.remote;
    if r.size[0] != width as usize
        || env.get_array_length(&pixels).ok() != Some(r.pixels.len() as i32)
        || env.set_int_array_region(&pixels, 0, &r.pixels).is_err()
    {
        return 0;
    }
    r.dirty = false;
    1
}
