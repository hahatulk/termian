use super::dialog::{self, Key, Kind};
use super::host_editor::{field_box, menu_row, HostEditor};
use super::host_settings::{list, Picker};
use super::hosts::{colored_icon, tool_button};
use super::pointer::PointerFeedback;
use super::sections::{empty_state, page};
use super::sftp::Side;
use super::text_input::{self, Mode};
use crate::{rgb, Shell};
use gpui::{div, prelude::*, px, AnyElement, Context, Div, FontWeight, KeyDownEvent, SharedString, Window};
use std::sync::Arc;
use termian_native::language::text as tr;
use termian_native::session::SshTarget;
use termian_native::tabs::{TabId, TabKind};
use termian_native::theme;
use termian_native::vault::{Host, HostId, Vault};
use termian_native::vpn::{self, Action, Profile, ProxyKind, Status, Tunnel, Usage};
use uuid::Uuid;
use zeroize::Zeroizing;

#[derive(Default)]
pub(crate) struct Panel {
    editor: Option<Editor>,
    pending: Option<Pending>,
    quick: Option<(String, SshTarget, Option<Side>, TabId)>,
    busy: std::collections::HashSet<Uuid>,
    watch: Option<gpui::Task<()>>,
    error: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Route {
    Direct,
    Configured,
}

impl Route {
    pub(crate) fn tunnel(self, host: &Host) -> Option<Uuid> {
        match self {
            Self::Direct => None,
            Self::Configured => host.settings.vpn,
        }
    }

    pub(crate) fn ssh(self, host: &Host, vault: &Vault) -> SshTarget {
        let mut target = SshTarget::for_host(host, vault);
        if self == Self::Direct {
            target.options.vpn = None;
            if let Some(Ok(gateway)) = &mut target.options.gateway {
                gateway.options.vpn = None;
            }
        }
        target
    }
}

struct Pending {
    labels: Vec<String>,
    connect: Box<dyn FnOnce(&mut Shell, Route, &mut Window, &mut Context<Shell>)>,
}

struct Editor {
    id: Uuid,
    existing: bool,
    deleting: bool,
    name: String,
    endpoint: String,
    inside: String,
    focus: Field,
    profile: Profile,
    importing: Option<Uuid>,
    passphrase_check: Option<PassphraseCheck>,
    error: Option<String>,
}

enum PassphraseCheck {
    Running(Uuid),
    Finished(Result<(), String>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Field {
    Name,
    Server,
    Username,
    Password,
    Passphrase,
    Endpoint,
    Inside,
}

impl Field {
    fn mode(self) -> Mode {
        if matches!(self, Self::Password | Self::Passphrase) {
            Mode::Secret
        } else {
            Mode::Line
        }
    }
}

impl Editor {
    fn fields(&self) -> &'static [Field] {
        use Field::*;
        match &self.profile {
            Profile::WireGuard { .. } => &[Name, Endpoint, Inside],
            Profile::Proxy { .. } => &[Name, Server, Username, Password, Inside],
            Profile::OpenVpn { passphrase: Some(_), .. } => &[Name, Passphrase, Username, Password, Endpoint, Inside],
            _ => &[Name, Username, Password, Endpoint, Inside],
        }
    }

    fn input(&mut self) -> Option<&mut String> {
        match (self.focus, &mut self.profile) {
            (Field::Name, _) => Some(&mut self.name),
            (Field::Endpoint, _) => Some(&mut self.endpoint),
            (Field::Inside, _) => Some(&mut self.inside),
            (Field::Passphrase, Profile::OpenVpn { passphrase: Some(value), .. }) => Some(value),
            (Field::Server, Profile::Proxy { server, .. }) => Some(server),
            (Field::Username, Profile::OpenVpn { username, .. } | Profile::Proxy { username, .. }) => Some(username),
            (Field::Password, Profile::OpenVpn { password, .. } | Profile::Proxy { password, .. }) => Some(password),
            _ => None,
        }
    }
}

fn blank() -> Profile {
    Profile::OpenVpn { config: String::new(), username: String::new(), password: String::new(), passphrase: None }
}

fn hint(text: &str) -> Div {
    div().text_sm().text_color(rgb(theme::TEXT_MUTED)).child(tr(text).to_owned())
}

fn profile_name(profile: &Profile) -> String {
    let protocol = match profile {
        Profile::OpenVpn { .. } | Profile::WireGuard { .. } | Profile::Proxy { .. } => profile.protocol(),
        Profile::L2tp { .. } => return tr("L2TP/IPsec requires a system VPN. Import an OpenVPN profile.").into(),
        Profile::Previous { .. } => return tr("Edit the tunnel to set up a Termian VPN.").into(),
    };
    format!("{protocol} · {}", profile.server())
}

pub(super) fn choices(direct: &str) -> Vec<(Option<Uuid>, String)> {
    let mut list = vec![(None, direct.to_owned())];
    if let Ok(rows) = vpn::tunnels() {
        list.extend(rows.into_iter().map(|(t, _)| (Some(t.id), t.name.clone())));
    }
    list
}

impl Shell {
    pub(crate) fn watch_vpn(&mut self, cx: &mut Context<Self>) {
        let mut changes = vpn::changes();
        self.vpn.watch = Some(cx.spawn(async move |this, cx| {
            while changes.changed().await.is_ok() {
                if this
                    .update(cx, |sh, cx| {
                        if sh.section == super::hosts::Section::Vpn && sh.main_window.is_some() {
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        }));
    }

    pub(super) fn vpn_selector(&self, editor: &HostEditor, cx: &mut Context<Self>) -> Div {
        let options = choices(tr("None"));
        let name = options.iter().find(|(id, _)| *id == editor.host.settings.vpn).map(|(_, label)| label.as_str());
        let missing = editor.host.settings.vpn.filter(|_| name.is_none());
        let selector = field_box(editor.picker == Some(Picker::Vpn))
            .id("host-vpn")
            .surface_feedback(theme::INPUT)
            .child(colored_icon("privacy_lock", 14.))
            .child("VPN")
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(name.unwrap_or_else(|| tr("Select a VPN tunnel on this device.")).to_owned()),
            )
            .child(colored_icon("caret_down", 10.));
        self.with_picker(
            Picker::Vpn,
            selector,
            |cx| {
                list("host-vpn-choices")
                    .when_some(missing, |d, id| {
                        d.child(
                            menu_row("map-vpn".into(), tr("Set up on this device"), false, false)
                                .on_click(cx.listener(move |sh, _, w, cx| sh.edit_vpn(id, None, w, cx))),
                        )
                    })
                    .when(options.len() == 1 && missing.is_none(), |d| d.child(hint("Create a tunnel in VPN first.")))
                    .children(options.into_iter().map(|(id, label)| {
                        menu_row(format!("host-vpn-{id:?}"), &label, false, false).on_click(cx.listener(
                            move |sh, _, _, cx| {
                                if let Some(editor) = &mut sh.host_editor {
                                    editor.host.settings.vpn = id;
                                    editor.picker = None;
                                }
                                sh.autosave();
                                cx.notify();
                            },
                        ))
                    }))
            },
            cx,
        )
    }

    pub(crate) fn choose_route(
        &mut self,
        hosts: &[HostId],
        w: &mut Window,
        cx: &mut Context<Self>,
        connect: impl FnOnce(&mut Shell, Route, &mut Window, &mut Context<Shell>) + 'static,
    ) {
        let routes: Vec<_> = hosts
            .iter()
            .filter_map(|&id| {
                let host = self.vault.host(id)?;
                let vpn = host.settings.vpn.or_else(|| {
                    let gateway = self.vault.host(host.settings.gateway?)?;
                    gateway.settings.vpn.filter(|_| host.settings.desktop.is_none())
                })?;
                Some((host, vpn))
            })
            .collect();
        if routes.is_empty() {
            connect(self, Route::Configured, w, cx);
            return;
        }
        let tunnels = vpn::tunnels().unwrap_or_default();
        let labels = routes
            .into_iter()
            .map(|(host, id)| {
                let name = tunnels
                    .iter()
                    .find(|(t, _)| t.id == id)
                    .map_or_else(|| tr("Select a VPN tunnel on this device."), |(t, _)| t.name.as_str());
                format!("{} · {name}", host.display_label())
            })
            .collect();
        let saved: Vec<_> = hosts.iter().filter_map(|&id| self.vault.host(id).cloned()).collect();
        let vault = self.vaults.selected();
        let tab = self.tabs.active().id;
        let split = self.split_into.take();
        self.vpn.pending = Some(Pending {
            labels,
            connect: Box::new(move |sh, route, w, cx| {
                if sh.privacy_locked()
                    || sh.vaults.selected() != vault
                    || sh.tabs.active().id != tab
                    || saved.iter().any(|h| sh.vault.host(h.id) != Some(h))
                {
                    return;
                }
                sh.split_into = split;
                connect(sh, route, w, cx);
                sh.split_into = None;
            }),
        });
        w.focus(&self.vpn_focus);
        cx.notify();
    }

    fn start_route(&mut self, route: Route, w: &mut Window, cx: &mut Context<Self>) {
        let Some(pending) = self.vpn.pending.take() else { return };
        self.focus_active_tab(w, cx);
        (pending.connect)(self, route, w, cx);
        cx.notify();
    }

    pub(super) fn choose_quick_vpn(
        &mut self,
        label: String,
        target: SshTarget,
        side: Option<Side>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.vpn.quick = Some((label, target, side, self.tabs.active().id));
        if vpn::tunnels().is_ok_and(|rows| rows.is_empty()) {
            self.start_quick_vpn(None, w, cx);
        } else {
            w.focus(&self.vpn_focus);
            cx.notify();
        }
    }

    fn start_quick_vpn(&mut self, id: Option<Uuid>, w: &mut Window, cx: &mut Context<Self>) {
        let Some((label, mut target, side, tab)) = self.vpn.quick.take() else { return };
        if tab != self.tabs.active().id {
            return;
        }
        target.options.vpn = id;
        if let Some(side) = side {
            self.connect_sftp_target(side, None, label, None, target, w, cx);
        } else {
            let launcher = matches!(self.tabs.active().kind, TabKind::Launcher);
            self.open_ssh(label, None, target, w, cx);
            if launcher && self.tabs.active().id != tab {
                self.tabs.close(tab);
            }
        }
        cx.notify();
    }

    fn edit_vpn(&mut self, id: Uuid, tunnel: Option<Arc<Tunnel>>, w: &mut Window, cx: &mut Context<Self>) {
        text_input::reset(cx);
        let mut editor = Editor {
            id,
            existing: tunnel.is_some(),
            deleting: false,
            name: String::new(),
            endpoint: String::new(),
            inside: String::new(),
            focus: Field::Name,
            profile: blank(),
            importing: None,
            passphrase_check: None,
            error: None,
        };
        if let Some(tunnel) = tunnel {
            editor.name = tunnel.name.clone();
            editor.endpoint = tunnel.endpoint.clone();
            editor.inside = tunnel.inside.clone();
            editor.profile = match &tunnel.profile {
                Profile::Previous { .. } | Profile::L2tp { .. } => blank(),
                profile => profile.clone(),
            };
        }
        if let Some(host) = &mut self.host_editor {
            host.picker = None;
        }
        self.vpn.editor = Some(editor);
        w.focus(&self.vpn_focus);
        cx.notify();
    }

    fn import_vpn(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = &mut self.vpn.editor else { return };
        let ticket = Uuid::new_v4();
        editor.importing = Some(ticket);
        editor.passphrase_check = None;
        editor.error = None;
        let wireguard = matches!(editor.profile, Profile::WireGuard { .. });
        let selection = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(tr(if wireguard { "Import .conf" } else { "Import .ovpn" }).into()),
        });
        cx.spawn_in(w, async move |this, cx| {
            let path = selection.await.ok().and_then(Result::ok).flatten().and_then(|v| v.into_iter().next());
            let result = if let Some(path) = path {
                Some(
                    cx.background_executor()
                        .spawn(async move {
                            let name = path.file_stem().and_then(|s| s.to_str()).unwrap_or_default().to_owned();
                            let import = if wireguard { vpn::import_wireguard } else { vpn::import_ovpn };
                            import(&path).map(|p| (name, p))
                        })
                        .await,
                )
            } else {
                None
            };
            let _ = this.update_in(cx, |sh, w, cx| {
                let locked = sh.main_window.is_none() || sh.privacy_locked();
                let Some(editor) = sh.vpn.editor.as_mut().filter(|e| e.importing == Some(ticket)) else { return };
                editor.importing = None;
                if locked {
                    return;
                }
                match result {
                    Some(Ok((name, profile))) => {
                        if editor.name.trim().is_empty() {
                            editor.name = name;
                        }
                        editor.focus = match profile {
                            Profile::OpenVpn { passphrase: Some(_), .. } => Field::Passphrase,
                            Profile::WireGuard { .. } => Field::Name,
                            _ => Field::Username,
                        };
                        editor.profile = profile;
                        text_input::reset(cx);
                    }
                    Some(Err(error)) => editor.error = Some(error),
                    None => {}
                }
                w.focus(&sh.vpn_focus);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn check_vpn_passphrase(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = &mut self.vpn.editor else { return };
        let Profile::OpenVpn { config, passphrase: Some(value), .. } = &editor.profile else { return };
        if editor.importing.is_some() || matches!(editor.passphrase_check, Some(PassphraseCheck::Running(_))) {
            return;
        }
        let ticket = Uuid::new_v4();
        let config = Zeroizing::new(config.clone());
        let passphrase = Zeroizing::new(value.clone());
        editor.passphrase_check = Some(PassphraseCheck::Running(ticket));
        editor.error = None;
        let work = cx.background_spawn(async move { vpn::check_passphrase(&config, &passphrase) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |sh, cx| {
                let Some(editor) = &mut sh.vpn.editor else { return };
                if matches!(editor.passphrase_check, Some(PassphraseCheck::Running(id)) if id == ticket) {
                    editor.passphrase_check = Some(PassphraseCheck::Finished(result));
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn close_vpn(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.vpn.editor = None;
        self.vpn.quick = None;
        self.vpn.pending = None;
        text_input::reset(cx);
        if let Some(editor) = self.host_editor.as_mut() {
            editor.picker = None;
            w.focus(&self.editor_focus);
        } else {
            self.focus_active_tab(w, cx);
        }
        cx.notify();
    }

    fn save_vpn(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = &mut self.vpn.editor else { return };
        let tunnel = if editor.deleting {
            None
        } else {
            if editor.importing.is_some() {
                return;
            }
            if let Profile::Proxy { server, .. } = &mut editor.profile {
                *server = server.trim().to_owned();
            }
            Some(Tunnel {
                id: editor.id,
                name: editor.name.trim().into(),
                profile: editor.profile.clone(),
                endpoint: editor.endpoint.trim().into(),
                inside: editor.inside.trim().into(),
            })
        };
        match vpn::save(editor.id, tunnel) {
            Ok(()) => self.close_vpn(w, cx),
            Err(error) => {
                editor.error = Some(error);
                cx.notify();
            }
        }
    }

    fn vpn_key(&mut self, e: &KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        if e.keystroke.key == "escape" {
            self.close_vpn(w, cx);
            return;
        }
        if self.vpn.pending.is_some() {
            if e.keystroke.key == "enter" && !e.is_held {
                self.start_route(Route::Configured, w, cx);
            }
            return;
        }
        let Some(editor) = self.vpn.editor.as_mut().filter(|e| !e.deleting) else { return };
        let focus = editor.focus;
        if e.keystroke.key == "tab" {
            let fields = editor.fields();
            let index = fields.iter().position(|&f| f == focus).unwrap_or_default();
            editor.focus =
                fields[(index + if e.keystroke.modifiers.shift { fields.len() - 1 } else { 1 }) % fields.len()];
        } else {
            match text_input::edit(("vpn", focus), editor.input(), &e.keystroke, focus.mode(), cx) {
                Key::Enter => self.save_vpn(w, cx),
                Key::Edited if focus == Field::Passphrase => editor.passphrase_check = None,
                _ => {}
            }
        }
        cx.notify();
    }

    fn vpn_fields(&self, editor: &Editor, w: &Window, cx: &mut Context<Self>) -> Div {
        let field =
            |id: Field, title: &str, value: &str| {
                let key = ("vpn", id);
                let focused = editor.focus == id && self.vpn_focus.is_focused(w);
                let input = field_box(focused)
                    .id(SharedString::from(format!("vpn-field-{id:?}")))
                    .child(text_input::text(key, value, "", focused, id.mode(), cx));
                div().flex_1().min_w_0().flex().flex_col().gap_1().child(hint(title)).child(text_input::field(
                    input,
                    key,
                    id.mode(),
                    move |sh, w, _| {
                        if let Some(e) = &mut sh.vpn.editor {
                            e.focus = id;
                        }
                        w.focus(&sh.vpn_focus)
                    },
                    cx,
                ))
            };
        let loading = editor.importing.is_some();
        let proxies = [ProxyKind::Socks5, ProxyKind::Http, ProxyKind::Https].map(|proxy| Profile::Proxy {
            proxy, server: String::new(), username: String::new(), password: String::new(),
        });
        let protocols = [blank(), Profile::WireGuard { wireguard: String::new() }].into_iter().chain(proxies);
        let selector = div().flex().flex_wrap().gap_1().text_sm().children(protocols.map(|profile| {
            let name = profile.protocol();
            let active = editor.profile.protocol() == name;
            let kind = if active { Kind::Accent } else { Kind::Regular };
            dialog::button(name, name, kind, loading).when(!loading && !active, |d| {
                d.on_click(cx.listener(move |sh, _, w, cx| {
                    let Some(editor) = &mut sh.vpn.editor else { return };
                    editor.profile = profile.clone();
                    editor.focus = if matches!(editor.profile, Profile::Proxy { .. }) { Field::Server } else { Field::Name };
                    editor.endpoint.clear();
                    editor.inside.clear();
                    editor.passphrase_check = None;
                    editor.error = None;
                    text_input::reset(cx);
                    w.focus(&sh.vpn_focus);
                    cx.notify();
                }))
            })
        }));
        let mut body = div().flex().flex_col().gap_2().child(selector).child(field(Field::Name, "Name", &editor.name));
        let credentials = |username: &str, password: &str| {
            div().flex().gap_2().child(field(Field::Username, "Username", username))
                .child(field(Field::Password, "Password", password))
        };
        if let Profile::Proxy { server, username, password, .. } = &editor.profile {
            return body.child(field(Field::Server, "Proxy address (host:port)", server))
                .child(credentials(username, password))
                .child(hint("Leave both fields empty if the proxy does not require authentication."))
                .child(field(Field::Inside, "Proxy test destination (IP:port)", &editor.inside))
                .child(hint("Proxies apply only to Termian. Select one for a host or connect it before opening a local terminal."));
        }
        let import = if matches!(editor.profile, Profile::WireGuard { .. }) { "Import .conf" } else { "Import .ovpn" };
        body = body.child(div().flex().items_center().gap_2()
            .child(dialog::button("vpn-import", tr(import), Kind::Regular, loading)
                .when(!loading, |d| d.on_click(cx.listener(|sh, _, w, cx| sh.import_vpn(w, cx)))))
            .child(div().flex_1().min_w_0().truncate().child(editor.profile.server().to_owned())));
        match &editor.profile {
            Profile::OpenVpn { config, username, password, passphrase } => {
                if let Some(value) = passphrase {
                    let checking = matches!(editor.passphrase_check, Some(PassphraseCheck::Running(_)));
                    let label = if checking { tr("Checking…") } else { tr("Check") };
                    let disabled = loading || checking;
                    let check = dialog::button("vpn-check-passphrase", label, Kind::Regular, disabled)
                        .flex_none()
                        .when(!disabled, |d| d.on_click(cx.listener(|sh, _, _, cx| sh.check_vpn_passphrase(cx))));
                    body = body.child(
                        div()
                            .flex()
                            .items_end()
                            .gap_2()
                            .child(field(Field::Passphrase, "Private key passphrase", value))
                            .child(check),
                    );
                    if let Some(PassphraseCheck::Finished(result)) = &editor.passphrase_check {
                        let (message, color) = match result {
                            Ok(()) => (tr("The passphrase is correct."), theme::TEXT),
                            Err(error) => (error.as_str(), theme::ERROR),
                        };
                        body = body.child(div().text_sm().text_color(rgb(color)).child(message.to_owned()));
                    }
                }
                body = body.child(hint(if config.is_empty() {
                    "Choose an .ovpn file with embedded certificates. Termian includes OpenVPN."
                } else if config.lines().last() == Some("auth-user-pass") {
                    "Enter the credentials for this VPN."
                } else {
                    "Leave the username and password empty for certificate login."
                }));
                body = body.child(credentials(username, password));
            }
            Profile::WireGuard { .. } => {
                body = body.child(hint("Choose a WireGuard .conf with one interface and one peer. Scripts are not supported."));
            }
            _ => return body,
        }
        body.child(div().h(px(1.)).bg(rgb(theme::SURFACE_ACTIVE)).my_1())
            .child(field(Field::Endpoint, "Availability check: public IP or IP:port (optional)", &editor.endpoint))
            .child(field(Field::Inside, "Connection test: internal IP or IP:port (optional)", &editor.inside))
            .child(hint("An IP uses ping. Add a port to test TCP."))
    }

    pub(crate) fn vpn_dialog(&self, w: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let close = dialog::close_button("vpn-close").on_click(cx.listener(|sh, _, w, cx| sh.close_vpn(w, cx)));
        let card = if let Some(pending) = &self.vpn.pending {
            let body = div().flex().flex_col().gap_2().children(pending.labels.iter().cloned().map(|s| div().child(s)));
            let direct = dialog::button("route-direct", tr("Connect directly"), Kind::Regular, false)
                .on_click(cx.listener(|sh, _, w, cx| sh.start_route(Route::Direct, w, cx)));
            let vpn = dialog::button("route-vpn", tr("Via VPN"), Kind::Accent, false)
                .on_click(cx.listener(|sh, _, w, cx| sh.start_route(Route::Configured, w, cx)));
            dialog::card(
                tr("How do you want to connect?"),
                false,
                close,
                body,
                vec![direct.into_any_element(), vpn.into_any_element()],
            )
        } else if let Some((label, ..)) = &self.vpn.quick {
            let tunnels = div().id("quick-vpn-list").max_h(px(240.)).overflow_y_scroll().children(
                choices(tr("None")).into_iter().map(|(id, title)| {
                    menu_row(format!("quick-vpn-{id:?}"), &title, false, false)
                        .on_click(cx.listener(move |sh, _, w, cx| sh.start_quick_vpn(id, w, cx)))
                }),
            );
            let body = div().flex().flex_col().gap_2().child(label.clone()).child(tunnels);
            dialog::card(tr("VPN tunnel"), false, close, body, vec![])
        } else {
            let editor = self.vpn.editor.as_ref()?;
            let mut buttons = vec![];
            if editor.existing && !editor.deleting {
                buttons.push(
                    dialog::button("vpn-delete", tr("Delete"), Kind::Text, false)
                        .on_click(cx.listener(|sh, _, _, cx| {
                            if let Some(editor) = &mut sh.vpn.editor {
                                editor.deleting = true;
                                editor.error = None;
                            }
                            cx.notify();
                        }))
                        .into_any_element(),
                );
            }
            let (mut body, title, action, kind) = if editor.deleting {
                (
                    div().child(editor.name.clone()).child(hint("Hosts using this tunnel will need a new selection.")),
                    tr("Delete VPN tunnel?"),
                    tr("Delete"),
                    Kind::Error,
                )
            } else {
                (self.vpn_fields(editor, w, cx), tr("VPN tunnel"), tr("Save"), Kind::Accent)
            };
            buttons.push(
                dialog::button("vpn-save", action, kind, false)
                    .on_click(cx.listener(|sh, _, w, cx| sh.save_vpn(w, cx)))
                    .into_any_element(),
            );
            if let Some(error) = &editor.error {
                body = body.child(div().text_sm().text_color(rgb(theme::ERROR)).child(error.clone()));
            }
            dialog::card(title, editor.deleting, close, body, buttons)
        };
        Some(
            dialog::backdrop(card)
                .track_focus(&self.vpn_focus)
                .on_key_down(cx.listener(Self::vpn_key))
                .into_any_element(),
        )
    }

    fn run_vpn(&mut self, id: Uuid, action: Action, cx: &mut Context<Self>) {
        if !self.vpn.busy.insert(id) {
            return;
        }
        self.vpn.error = None;
        let work = cx.background_spawn(async move { vpn::run(id, action) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |sh, cx| {
                sh.vpn.busy.remove(&id);
                if let Err(error) = result {
                    if !vpn::tunnels().is_ok_and(|list| list.iter().any(|(t, _)| t.id == id)) {
                        sh.vpn.error = Some(error);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn tunnel_card(&self, tunnel: Arc<Tunnel>, usage: Option<Usage>, cx: &mut Context<Self>) -> Div {
        let id = tunnel.id;
        let busy = self.vpn.busy.contains(&id) || usage.as_ref().is_none_or(|u| u.status == Some(Status::Starting));
        let usage = usage.unwrap_or_default();
        let proxy = matches!(tunnel.profile, Profile::Proxy { .. });
        let status = match usage.status {
            Some(Status::Up) if proxy => tr("Connected"),
            Some(Status::Up) if cfg!(target_os = "macos") && usage.manual => tr("System VPN connected."),
            Some(Status::Up) if usage.manual => tr("VPN connected manually."),
            Some(Status::Up) => tr("Connected"),
            Some(Status::Down) => tr("Disconnected"),
            Some(Status::Starting) => tr("Connecting…"),
            None => "",
        };
        let action = |op: Action, label: &str, kind: Kind| {
            dialog::button(&format!("vpn-{id}-{}", op as u8), tr(label), kind, busy)
                .when(!busy, |b| b.on_click(cx.listener(move |sh, _, _, cx| sh.run_vpn(id, op, cx))))
        };
        let disconnect = usage.manual || (usage.sessions == 0 && usage.owned);
        let name = tunnel.name.clone();
        let subtitle = profile_name(&tunnel.profile);
        let supported = tunnel.profile.supported();
        div()
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .rounded(px(18.))
            .bg(rgb(theme::SURFACE))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(super::hosts::tile("privacy_lock", theme::TILE_BLUE))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(div().truncate().font_weight(FontWeight::SEMIBOLD).child(name))
                            .child(div().truncate().text_sm().text_color(rgb(theme::TEXT_MUTED)).child(subtitle)),
                    )
                    .child(
                        tool_button(&format!("edit-vpn-{id}"), "edit", tr("Edit"))
                            .on_click(cx.listener(move |sh, _, w, cx| sh.edit_vpn(id, Some(tunnel.clone()), w, cx))),
                    ),
            )
            .when(supported, |d| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .flex_wrap()
                        .child(hint(if busy && usage.status != Some(Status::Starting) { tr("Checking…") } else { status }))
                        .when(usage.sessions > 0, |d| d.child(format!("{}: {}", tr("Sessions"), usage.sessions)))
                        .when_some(usage.message, |d, result| {
                            let is_error = result.is_err();
                            let message = result.unwrap_or_else(|e| e);
                            d.when(!busy && message != status, |d| {
                                d.child(
                                    div()
                                        .text_sm()
                                        .text_color(rgb(if is_error { theme::ERROR } else { theme::TEXT }))
                                        .child(message),
                                )
                            })
                        }),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .text_sm()
                        .child(action(Action::Check, "Check availability", Kind::Regular))
                        .child(action(Action::Test, "Test connection", Kind::Regular))
                        .child(div().flex_1())
                        .child(if disconnect {
                            action(Action::Disconnect, "Disconnect", Kind::Regular)
                        } else {
                            action(Action::Connect, if proxy { "Connect" } else { "Connect VPN" }, Kind::Accent)
                        }),
                )
            })
    }

    pub(super) fn render_vpn(&self, cx: &mut Context<Self>) -> Div {
        let toolbar = vec![tool_button("new-vpn", "plus", tr("New VPN tunnel"))
            .on_click(cx.listener(|sh, _, w, cx| sh.edit_vpn(Uuid::new_v4(), None, w, cx)))];
        let mut body = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(div().text_xl().font_weight(FontWeight::SEMIBOLD).child(tr("VPN tunnels")))
            .child(hint(if cfg!(target_os = "macos") {
                "Connect VPN applies the profile's routes and DNS to all apps on this Mac. The first connection requires macOS approval."
            } else {
                "For local commands, connect one VPN manually, then open a new terminal."
            }))
            .child(hint("Proxies apply only to Termian. Select one for a host or connect it before opening a local terminal."))
            .child(hint("Sync includes VPN profiles, keys and passwords in the encrypted Personal Vault snapshot."));
        if let Some(error) = &self.vpn.error {
            body = body.child(hint(error));
        }
        body = match vpn::tunnels() {
            Err(error) => body.child(hint(&error)),
            Ok(list) if list.is_empty() => body.child(empty_state(
                "privacy_lock",
                tr("New VPN tunnel"),
                tr("Save a tunnel and select it in the host editor."),
            )),
            Ok(list) => body.children(list.into_iter().map(|(t, usage)| self.tunnel_card(t, usage, cx))),
        };
        page("vpn-scroll", toolbar, vec![], body)
    }
}
