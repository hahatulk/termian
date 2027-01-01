use super::assets::icon;
use super::host_editor::{Field, HostEditor};
use super::host_settings::{self, Picker};
use super::pointer::PointerFeedback;
use super::remote_desktop::Windows;
use super::settings_terminal::toggle;
use crate::Shell;
use crate::ui::appearance::rgb;
use gpui::{div, prelude::*, px, svg, Context, Div, FontWeight, SharedString, Stateful, Window};
use termian_native::desktop_host::{Desktop, Resolution, VncTransport};
use termian_native::language::text as tr;
use termian_native::profile::{AudioMode, DesktopRequest, MonitorMode, Profile, Protocol};
use termian_native::theme;
use termian_native::vault::{Host, IdentityKind, Vault};
use zeroize::Zeroizing;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DesktopField {
    Program,
    Arguments,
    Directory,
    Width,
    Height,
    Count,
    #[cfg(windows)]
    Pin,
}

use DesktopField::*;

const RESOLUTIONS: [(Option<Resolution>, &str); 13] = [
    (Some(Resolution::Auto), "Auto"),
    (Some(Resolution::Fixed((1280, 720))), "1280 × 720"),
    (Some(Resolution::Fixed((1280, 800))), "1280 × 800"),
    (Some(Resolution::Fixed((1366, 768))), "1366 × 768"),
    (Some(Resolution::Fixed((1440, 900))), "1440 × 900"),
    (Some(Resolution::Fixed((1600, 900))), "1600 × 900"),
    (Some(Resolution::Fixed((1680, 1050))), "1680 × 1050"),
    (Some(Resolution::Fixed((1920, 1080))), "1920 × 1080"),
    (Some(Resolution::Fixed((1920, 1200))), "1920 × 1200"),
    (Some(Resolution::Fixed((2560, 1440))), "2560 × 1440"),
    (Some(Resolution::Fixed((2560, 1600))), "2560 × 1600"),
    (Some(Resolution::Fixed((3840, 2160))), "3840 × 2160"),
    (None, "Custom"),
];

#[derive(Default)]
pub(super) struct SessionSettings {
    pub profile: Profile,
    pub message: String,
    expanded: bool,
    pin: Zeroizing<String>,
    custom_resolution: bool,
    width: String,
    height: String,
    count: String,
    displays: Vec<(String, String)>,
}

fn rdp_account(username: &str, domain: &str) -> Result<(String, String), String> {
    let invalid = || tr(r"Use DOMAIN\user with an empty Domain field, or enter the domain separately.").to_owned();
    let (inline, mut user) = match username.split_once('\\') {
        Some((d, u)) if !d.trim().is_empty() && !u.trim().is_empty() && !u.contains('\\') => {
            (Some(d.trim()), u.trim())
        }
        Some(_) => return Err(invalid()),
        None => (None, username),
    };
    let mut domain = domain;
    if let Some((d, u)) = domain.split_once('\\') {
        domain = d.trim();
        let account = u.trim();
        if domain.is_empty() || account.is_empty() || account.contains('\\') {
            return Err(invalid());
        }
        if user.is_empty() {
            user = account;
        } else if user.to_uppercase() != account.to_uppercase() {
            return Err(tr("The usernames differ. Enter only the domain in the Domain field.").into());
        }
    }
    if let Some(d) = inline {
        if !domain.is_empty() && domain != "." && domain.to_uppercase() != d.to_uppercase() {
            return Err(invalid());
        }
        domain = d;
    }
    Ok((user.to_owned(), domain.to_owned()))
}

impl SessionSettings {
    pub fn for_host(host: &Host) -> Self {
        let mut settings = Self::default();
        settings.profile.clipboard = matches!(host.settings.desktop, Some(Desktop::Rdp { .. }));
        if let Some(Desktop::Rdp { resolution: Some(Resolution::Fixed(size)), .. }) = &host.settings.desktop {
            if !RESOLUTIONS.iter().any(|(preset, _)| *preset == Some(Resolution::Fixed(*size))) {
                settings.edit_resolution(*size);
            }
        }
        settings
    }

    fn edit_resolution(&mut self, (width, height): (u16, u16)) {
        self.custom_resolution = true;
        self.width = width.to_string();
        self.height = height.to_string();
    }

    fn custom_size(&self) -> Option<(u16, u16)> {
        Some((self.width.parse().ok()?, self.height.parse().ok()?))
    }

    pub fn save_resolution(&mut self, host: &mut Host) -> bool {
        self.message.clear();
        let Some((width, height)) = self.custom_size() else { return false };
        if !Profile::valid_desktop_size(width, height, 1) {
            return false;
        }
        let Some(Desktop::Rdp { resolution, .. }) = &mut host.settings.desktop else { return false };
        *resolution = Some(Resolution::Fixed((width, height)));
        true
    }

    pub fn editing_resolution(&self) -> bool {
        self.custom_resolution && self.profile.monitor_mode == MonitorMode::Logical
    }

    pub fn tab_fields(&self) -> Vec<Field> {
        let p = &self.profile;
        let mut fields = Vec::new();
        if self.expanded {
            if p.remote_app.enabled {
                fields.extend([Program, Arguments, Directory]);
            }
            if p.monitor_mode == MonitorMode::Logical {
                fields.push(Count);
            }
            #[cfg(windows)]
            if p.card {
                fields.push(Pin);
            }
        }
        fields.into_iter().map(Field::Desktop).collect()
    }

    pub fn clear_secrets(&mut self) {
        self.pin = Default::default();
    }

    pub fn destination_changed(&mut self) {
        self.clear_secrets();
        self.profile.drive = None;
    }

    pub fn value_mut(&mut self, field: DesktopField) -> &mut String {
        let p = &mut self.profile;
        match field {
            Width => &mut self.width,
            Height => &mut self.height,
            Count => &mut self.count,
            #[cfg(windows)]
            Pin => &mut self.pin,
            Program | Arguments | Directory => {
                let key = match field {
                    Program => "remoteapplicationprogram",
                    Arguments => "remoteapplicationcmdline",
                    _ => "remoteapplicationworkingdir",
                };
                &mut p.remote_app.properties.entry(key.into()).or_insert_with(|| ('s', String::new())).1
            }
        }
    }

    pub fn request(&self, host: &Host, vault: &Vault) -> Result<DesktopRequest, String> {
        let mut p = self.profile.clone();
        let desktop = host.settings.desktop.as_ref().ok_or("Select RDP or VNC.")?;
        p.host = host.address.trim().into();
        p.port = host.port.unwrap_or_else(|| desktop.port());
        let (username, password, _) = vault.credentials(host);
        p.user = username.unwrap_or_default();
        match desktop {
            Desktop::Rdp { domain, resolution } => {
                p.protocol = Protocol::Rdp;
                let domain = match host.identity {
                    Some(_) => match vault.host_identity(host).map(|i| &i.kind) {
                        Some(IdentityKind::Rdp { domain }) => domain,
                        _ => return Err(tr("Select an RDP identity for this host.").into()),
                    },
                    None => domain,
                };
                if !p.card {
                    (p.user, p.domain) = rdp_account(p.user.trim(), domain.trim())?;
                } else {
                    p.user = p.user.trim().to_owned();
                    p.domain = domain.trim().to_owned();
                }
                p.auto_resolution = !self.custom_resolution && *resolution == Some(Resolution::Auto);
                if p.monitor_mode == MonitorMode::Logical {
                    if self.custom_resolution {
                        (p.width, p.height) = self.custom_size().ok_or("Invalid display size or monitor count.")?;
                    } else if let Some(Resolution::Fixed(size)) = resolution {
                        (p.width, p.height) = *size;
                    }
                    if !self.count.is_empty() {
                        p.monitors = self.count.parse().map_err(|_| "Invalid display size or monitor count.")?;
                    }
                }
            }
            Desktop::Vnc(mode) => {
                p.protocol = Protocol::Vnc;
                p.vnc_transport = *mode;
            }
        }
        p.validate_connection().map_err(|e| e.to_string())?;
        if p.protocol == Protocol::Rdp && !p.card {
            if p.user.is_empty() {
                return Err(tr("Enter the Windows username.").into());
            }
            if password.as_deref().is_none_or(str::is_empty) {
                return Err(tr("Enter a password.").into());
            }
        }
        Ok(DesktopRequest {
            label: host.label.clone(),
            language: termian_native::language::current(),
            rdp_pin: None,
            password: if p.card { self.pin.to_string() } else { password.unwrap_or_default() },
            gateway_password: String::new(),
            profile: p,
        })
    }
}

fn divider() -> Div {
    div().h(px(1.)).flex_none().bg(rgb(theme::SURFACE_ACTIVE))
}

fn command(id: &str, label: &str, glyph: &str) -> Stateful<Div> {
    div()
        .id(SharedString::from(id.to_owned()))
        .flex()
        .items_center()
        .justify_center()
        .gap_2()
        .min_h(px(32.))
        .px_2()
        .rounded(px(12.))
        .text_sm()
        .text_color(rgb(theme::TEXT))
        .icon_feedback()
        .child(super::hosts::colored_icon(glyph, 16.))
        .child(tr(label).to_owned())
}

fn setting(control: Stateful<Div>, cx: &mut Context<Shell>, change: impl Fn(&mut SessionSettings) + 'static) -> Stateful<Div> {
    control.on_click(cx.listener(move |shell, _, _, cx| {
        if let Some(editor) = &mut shell.host_editor {
            editor.field = Field::Address;
            editor.picker = None;
            change(&mut editor.desktop);
            cx.notify();
        }
    }))
}

fn switch(label: &str, on: bool, cx: &mut Context<Shell>, change: impl Fn(&mut SessionSettings) + 'static) -> Stateful<Div> {
    let control = div()
        .id(SharedString::from(label.to_owned()))
        .min_h(px(32.))
        .flex()
        .items_center()
        .gap_2()
        .mx(px(-6.)).px(px(5.))
        .rounded(px(12.))
        .icon_feedback()
        .child(div().flex_1().min_w_0().child(tr(label).to_owned()))
        .child(toggle(on));
    setting(control, cx, change)
}

fn row() -> Div {
    div().flex().gap_2().items_center()
}

fn label(title: &str) -> Div {
    div().text_sm().text_color(rgb(theme::TEXT)).child(tr(title).to_owned())
}

impl Shell {
    fn desktop_picker<T: Copy + Eq + 'static>(
        &self,
        title: &'static str,
        glyph: &str,
        selected: T,
        choices: &[(T, &'static str)],
        cx: &mut Context<Self>,
        change: fn(&mut HostEditor, T),
    ) -> Div {
        let picker = Picker::Desktop(title);
        let value = choices.iter().find(|(value, _)| *value == selected).map(|(_, label)| tr(label));
        let control = host_settings::row(title, glyph, tr(title).into(), value, true)
            .child(svg().path(icon("caret_down")).size(px(10.)).text_color(rgb(theme::TEXT_MUTED)));
        self.with_picker(
            picker,
            control,
            |cx| {
                host_settings::list(&format!("{title}-list")).children(choices.iter().copied().map(|(value, label)| {
                    host_settings::choice(format!("{title}-{label}"), tr(label), None, selected == value).on_click(cx.listener(
                        move |shell, _, _, cx| {
                            if let Some(editor) = &mut shell.host_editor {
                                editor.picker = None;
                                editor.field = Field::Address;
                                let previous = editor.host.settings.desktop.clone();
                                change(editor, value);
                                if previous != editor.host.settings.desktop {
                                    shell.autosave();
                                }
                                cx.notify();
                            }
                        },
                    ))
                }))
            },
            cx,
        )
    }

    pub(super) fn rdp_resolution(&self, editor: &HostEditor, window: &Window, cx: &mut Context<Self>) -> Option<Div> {
        let Some(Desktop::Rdp { resolution, .. }) = &editor.host.settings.desktop else { return None };
        let s = &editor.desktop;
        if s.profile.monitor_mode != MonitorMode::Logical {
            return None;
        }
        let auto = !s.profile.remote_app.enabled && (s.count.is_empty() || s.count.parse::<u16>() == Ok(1));
        let selected = match resolution {
            Some(Resolution::Auto) if auto => Resolution::Auto,
            Some(Resolution::Fixed(size)) => Resolution::Fixed(*size),
            _ => Resolution::Fixed((s.profile.width, s.profile.height)),
        };
        let picker = self.desktop_picker(
            "Resolution",
            "rdp",
            (!s.custom_resolution).then_some(selected),
            if auto { &RESOLUTIONS } else { &RESOLUTIONS[1..] },
            cx,
            |editor, selected| {
                let Some(Desktop::Rdp { resolution, .. }) = &mut editor.host.settings.desktop else { return };
                let s = &mut editor.desktop;
                s.message.clear();
                if let Some(size) = selected {
                    *resolution = Some(size);
                    s.custom_resolution = false;
                } else {
                    s.edit_resolution(match resolution {
                        Some(Resolution::Fixed(size)) => *size,
                        _ => (s.profile.width, s.profile.height),
                    });
                }
            },
        );
        let mut fields = div().flex().flex_col().gap_2().child(picker);
        if s.custom_resolution {
            fields = fields.child(
                row()
                    .child(self.input(Field::Desktop(Width), "1920", &s.width, window, cx).flex_1().min_w_0())
                    .child(div().text_color(rgb(theme::TEXT_MUTED)).child("×"))
                    .child(self.input(Field::Desktop(Height), "1080", &s.height, window, cx).flex_1().min_w_0()),
            );
        }
        Some(fields)
    }

    pub(super) fn vnc_security(&self, transport: VncTransport, cx: &mut Context<Self>) -> Div {
        self.desktop_picker(
            "Security",
            "privacy_lock",
            transport,
            &[
                (VncTransport::Unencrypted, "Unencrypted"),
                (VncTransport::Tls, "TLS"),
                (VncTransport::VeNCrypt, "VeNCrypt"),
            ],
            cx,
            |editor, mode| {
                editor.host.settings.desktop = Some(Desktop::Vnc(mode));
                editor.field = Field::Password;
            },
        )
    }

    pub(super) fn desktop_options(&self, mut fields: Div, editor: &HostEditor, window: &Window, cx: &mut Context<Self>) -> Div {
        let s = &editor.desktop;
        let p = &s.profile;
        let input =
            |field, label: &'static str, text: &str, cx: &mut Context<Self>| self.input(Field::Desktop(field), tr(label), text, window, cx);
        let advanced = div()
            .id("desktop-advanced")
            .mx(px(-6.)).px(px(5.))
            .flex()
            .items_center()
            .justify_between()
            .h(px(32.))
            .rounded(px(12.))
            .icon_feedback()
            .font_weight(FontWeight::MEDIUM)
            .child(tr("Advanced"))
            .child(
                svg()
                    .path(icon("caret_down"))
                    .size(px(12.))
                    .text_color(rgb(theme::TEXT_MUTED))
                    .when(s.expanded, |svg| {
                        svg.with_transformation(gpui::Transformation::rotate(gpui::radians(std::f32::consts::PI)))
                    }),
            );
        fields = fields.child(divider()).child(setting(advanced, cx, |s| s.expanded = !s.expanded));
        if !s.expanded {
            return fields;
        }
        let rdp = matches!(editor.host.settings.desktop, Some(Desktop::Rdp { .. }));
        let clipboard_label = if rdp { "Share clipboard" } else { "Share text clipboard" };
        fields = fields.child(switch(clipboard_label, p.clipboard, cx, |s| s.profile.clipboard ^= true));
        if !rdp {
            return fields;
        }
        fields = fields.child(switch("RemoteApp", p.remote_app.enabled, cx, |s| {
            s.profile.remote_app.enabled ^= true
        }));
        if p.remote_app.enabled {
            fields = fields
                .child(input(Program, "Published program", p.remote_app.program(), cx))
                .child(input(Arguments, "Arguments", p.remote_app.property("remoteapplicationcmdline"), cx))
                .child(input(Directory, "Working directory", p.remote_app.directory(), cx));
        }
        fields = fields.child(divider()).child(self.desktop_picker(
            "Display",
            "rdp",
            p.monitor_mode,
            &[
                (MonitorMode::Logical, "Logical"),
                (MonitorMode::AllPhysical, "All displays"),
                (MonitorMode::SelectedPhysical, "Selected displays"),
            ],
            cx,
            |editor, mode| editor.desktop.profile.monitor_mode = mode,
        ));
        if p.monitor_mode == MonitorMode::Logical {
            fields = fields.child(
                row().justify_between().child(label("Monitors")).child(input(Count, "1", &s.count, cx).w(px(90.))),
            );
        } else {
            fields = fields.child(self.device_list(cx));
            if p.monitor_mode == MonitorMode::SelectedPhysical {
                for &id in &p.selected_monitors {
                    let primary = p.selected_monitors.first() == Some(&id);
                    fields = fields.child(
                        row()
                            .child(id.to_string())
                            .child(setting(
                                command(&format!("primary-{id}"), "Primary display", if primary { "check" } else { "rdp" })
                                    .flex_1()
                                    .when(primary, |d| d.text_color(rgb(theme::ACCENT))),
                                cx,
                                move |s| {
                                    s.profile.selected_monitors.retain(|v| *v != id);
                                    s.profile.selected_monitors.insert(0, id);
                                },
                            ))
                            .child(setting(command(&format!("remove-{id}"), "Remove", "close"), cx, move |s| {
                                s.profile.selected_monitors.retain(|v| *v != id)
                            })),
                    );
                }
            }
            for (id, label) in &s.displays {
                let Ok(id) = id.parse::<u32>() else { continue };
                fields = if p.monitor_mode == MonitorMode::AllPhysical {
                    fields.child(label.clone())
                } else {
                    fields.child(switch(label, p.selected_monitors.contains(&id), cx, move |s| {
                        let selected = &mut s.profile.selected_monitors;
                        if selected.contains(&id) {
                            selected.retain(|v| *v != id);
                        } else {
                            selected.push(id);
                        }
                    }))
                };
            }
        }
        fields = fields
            .child(switch("Relative mouse input", p.relative, cx, |s| s.profile.relative ^= true))
            .child(self.desktop_picker(
                "Audio playback",
                "audio",
                p.audio,
                &[
                    (AudioMode::Disabled, "Disabled"),
                    (AudioMode::Client, "Device"),
                    (AudioMode::Server, "Server"),
                ],
                cx,
                |editor, mode| editor.desktop.profile.audio = mode,
            ))
            .child(divider())
            .child(setting(
                host_settings::row("desktop-folder", "folder", tr("Share folder (read/write)").into(), None, true),
                cx,
                |s| {
                    if let Some(path) = rfd::FileDialog::new().pick_folder() {
                        s.profile.drive = Some(path);
                    }
                },
            ));
        if let Some(path) = &p.drive {
            fields = fields.child(
                row()
                    .child(div().flex_1().min_w_0().truncate().child(path.display().to_string()))
                    .child(setting(command("remove-drive", "Remove", "close"), cx, |s| s.profile.drive = None)),
            );
        }
        #[cfg(windows)]
        {
            fields = fields.child(switch("Smart card", p.card, cx, |s| {
                s.profile.card ^= true;
                s.pin = Default::default();
            }));
            if p.card {
                fields = fields.child(input(Pin, "Smart-card PIN", &s.pin, cx));
            }
        }
        fields
    }

    fn device_list(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let label = "Refresh displays";
        command(label, label, "sync").on_click(cx.listener(move |shell, _, window, cx| {
            let Some(editor) = &shell.host_editor else { return };
            let id = editor.host.id;
            let vault = shell.vaults.selected();
            cx.spawn_in(window, async move |this, cx| {
                let devices = cx
                    .background_executor()
                    .spawn(async move { Windows::monitors() })
                    .await;
                let _ = this.update_in(cx, |shell, _, cx| {
                    if shell.vaults.selected() != vault {
                        return;
                    }
                    let Some(editor) = shell.host_editor.as_mut().filter(|e| e.host.id == id) else {
                        return;
                    };
                    match devices {
                        Ok(devices) => editor.desktop.displays = devices,
                        Err(e) => editor.desktop.message = e.to_string(),
                    }
                    cx.notify();
                });
            })
            .detach();
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use termian_native::desktop_host::VncTransport;

    #[test]
    fn windows_rdp_username_matches_separate_domain_and_user() {
        let settings = SessionSettings::default();
        let mut host = termian_native::vault::demo().hosts.remove(0);
        host.address = "desktop.test".into();
        host.password = Some("  тест  ".into());
        let mut request = |user: &str, domain: &str| {
            host.username = Some(user.into());
            host.settings.desktop = Some(Desktop::Rdp { domain: domain.into(), resolution: None });
            settings.request(&host, &Vault::default())
        };
        let separate = request("Пользователь", "LAB").unwrap();
        assert_eq!((separate.profile.width, separate.profile.height), (1920, 1080));
        for domain in ["", "LAB", "lab"] {
            let inline = request(r"LAB\Пользователь", domain).unwrap();
            assert_eq!(inline.profile.domain, separate.profile.domain);
            assert_eq!(inline.profile.user, separate.profile.user);
            assert_eq!(inline.password, separate.password);
        }
        for user in ["Пользователь", "пользователь", "", r"LAB\Пользователь"] {
            let from_domain = request(user, r"LAB\Пользователь").unwrap();
            assert_eq!(from_domain.profile.domain, separate.profile.domain);
            assert_eq!(from_domain.profile.user.to_uppercase(), separate.profile.user.to_uppercase());
            assert_eq!(from_domain.password, separate.password);
        }
        assert!(request("Другой", r"LAB\Пользователь").is_err());
        assert!(request(r"OTHER\Пользователь", r"LAB\Пользователь").is_err());
        assert!(request("Пользователь", r"LAB\").is_err());
        assert!(request("Пользователь", r"\Пользователь").is_err());
        assert!(request("Пользователь", r"LAB\LAB\Пользователь").is_err());
        assert!(request(r"LAB\LAB\Пользователь", "").is_err());
        assert!(request(r"LAB\Пользователь", "OTHER").is_err());
        assert!(request(r"LAB\", "").is_err());
        let local = request(r".\Пользователь", "").unwrap();
        assert_eq!(local.profile.domain, ".");
        assert_eq!(local.profile.user, "Пользователь");
        let upn = request("user@desktop.test", "").unwrap();
        assert!(upn.profile.domain.is_empty());
        assert_eq!(upn.profile.user, "user@desktop.test");
    }

    #[test]
    fn rdp_requires_credentials_before_opening_the_viewer() {
        let mut host = termian_native::vault::demo().hosts.remove(0);
        host.address = "desktop.test".into();
        host.settings.desktop = Some(Desktop::Rdp { domain: "  LAB ".into(), resolution: None });
        host.username = Some("  Тест  ".into());
        host.password = Some("  строка  ".into());
        let settings = SessionSettings::default();
        let request = settings.request(&host, &Vault::default()).unwrap();
        assert_eq!(request.profile.user, "Тест");
        assert_eq!(request.profile.domain, "LAB");
        assert_eq!(request.password, "  строка  ");
        host.password = None;
        assert!(settings.request(&host, &Vault::default()).is_err());
        host.password = Some(String::new());
        assert!(settings.request(&host, &Vault::default()).is_err());
        host.username = Some("  ".into());
        host.password = Some("  ".into());
        assert!(settings.request(&host, &Vault::default()).is_err());
    }

    #[test]
    fn rdp_identity_supplies_credentials_for_the_editor_and_host_card() {
        let mut vault = Vault::default();
        let mut host = termian_native::vault::demo().hosts.remove(0);
        host.address = "desktop.test".into();
        host.settings.desktop = Some(Desktop::Rdp { domain: "OTHER".into(), resolution: None });
        host.identity = Some(1);
        host.password = Some("host fixture".into());
        let mut identity = termian_native::vault::Identity {
            id: 1, username: "user".into(), password: Some("identity fixture".into()), ..Default::default()
        };
        vault.save_identity(identity.clone());
        assert!(SessionSettings::default().request(&host, &vault).is_err());
        identity.kind = IdentityKind::Rdp { domain: "LAB".into() };
        vault.save_identity(identity.clone());
        let editor = SessionSettings::for_host(&host);
        for settings in [&editor, &SessionSettings::default()] {
            let request = settings.request(&host, &vault).unwrap();
            assert_eq!(request.profile.domain, "LAB");
            assert_eq!(request.profile.user, "user");
            assert_eq!(request.password, "identity fixture");
        }
        identity.password = None;
        vault.save_identity(identity);
        assert!(editor.request(&host, &vault).is_err());
        host.settings.desktop = None;
        assert!(vault.host_identity(&host).is_none());
    }

    #[test]
    fn host_editor_sends_session_options_to_the_viewer() {
        let mut host = termian_native::vault::demo().hosts.remove(0);
        host.address = "desktop.test".into();
        host.port = None;
        host.username = Some("Тест".into());
        host.password = Some("тест".into());
        host.settings.desktop = Some(Desktop::Rdp { domain: "LAB".into(), resolution: Some(Resolution::Fixed((1440, 900))) });
        let mut settings = SessionSettings::for_host(&host);
        let data = serde_json::to_vec(&settings.request(&host, &Vault::default()).unwrap()).unwrap();
        let request: DesktopRequest = serde_json::from_slice(&data).unwrap();
        let p = request.profile;
        assert!(p.protocol == Protocol::Rdp && p.clipboard);
        assert_eq!(p.port, 3389);
        assert_eq!(p.domain, "LAB");
        assert_eq!(p.user, "Тест");
        assert_eq!((p.width, p.height), (1440, 900));
        settings.profile.clipboard = false;
        assert!(!settings.request(&host, &Vault::default()).unwrap().profile.clipboard);
        let from_card = SessionSettings::for_host(&host).request(&host, &Vault::default()).unwrap().profile;
        assert!(from_card.clipboard);
        assert_eq!((from_card.width, from_card.height), (1440, 900));

        settings.edit_resolution((1728, 1117));
        assert!(settings.save_resolution(&mut host));
        let reopened = SessionSettings::for_host(&host);
        assert!(reopened.editing_resolution());
        assert_eq!(reopened.custom_size(), Some((1728, 1117)));
        settings.width.clear();
        assert!(!settings.save_resolution(&mut host));
        assert!(settings.request(&host, &Vault::default()).is_err());
        let saved = SessionSettings::default().request(&host, &Vault::default()).unwrap().profile;
        assert_eq!((saved.width, saved.height), (1728, 1117));
        host.settings.desktop = Some(Desktop::Rdp { domain: "LAB".into(), resolution: Some(Resolution::Auto) });
        let mut auto = SessionSettings::for_host(&host);
        assert!(auto.request(&host, &Vault::default()).unwrap().profile.dynamic_resolution());
        assert!(SessionSettings::default().request(&host, &Vault::default()).unwrap().profile.dynamic_resolution());
        auto.count = "2".into();
        assert!(!auto.request(&host, &Vault::default()).unwrap().profile.dynamic_resolution());
        host.settings.desktop = Some(Desktop::Vnc(VncTransport::Tls));
        let p = SessionSettings::for_host(&host).request(&host, &Vault::default()).unwrap().profile;
        assert!(p.protocol == Protocol::Vnc && p.vnc_transport == VncTransport::Tls);
        assert_eq!(p.port, 5900);
        assert!(!p.clipboard);
    }
}
