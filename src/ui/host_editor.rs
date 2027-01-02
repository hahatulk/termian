//! New Host / Host Details: the legacy right-hand slider for a host, saved
//! as you type (Address, General, SSH), with Connect at the bottom and the
//! three-dots menu (Connect, Duplicate, Remove). Also the host card's
//! right-click menu and the "Remove a host" confirmation.

use termian_native::language::text as tr;
use crate::ui::appearance::rgb;
use gpui::{
    div, prelude::*, px, svg, AnyElement, Context, Div, FontWeight, KeyDownEvent, MouseButton, MouseDownEvent, Pixels, Point,
    SharedString, Stateful, Window,
};
use termian_native::theme;
use termian_native::vault::{Host, HostId};

use super::assets::icon;
use super::desktop_settings::{DesktopField, SessionSettings};
use termian_native::desktop_host::{Desktop, VncTransport};
use super::dialog::{self, Key, Kind};
use super::host_settings::{CredentialsMenu, Picker};
use super::pointer::PointerFeedback;
use super::text_input::{self, Mode};
use crate::Shell;

const WIDTH: f32 = 528.;
const MENU_WIDTH: f32 = 220.;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Address,
    Label,
    Tags,
    Port,
    Username,
    Domain,
    Desktop(DesktopField),
    Password,
    Cpu, Ram, Disk, Country,
    JumpHosts,
    SshProxy,
    IdentityFile,
    StartupCommand,
    /// A row of «Environment Variables».
    EnvName(usize),
    EnvValue(usize),
}

impl Field {
    fn mode(self) -> Mode {
        match self {
            Self::StartupCommand => Mode::Multiline,
            #[cfg(windows)]
            Self::Desktop(DesktopField::Pin) => Mode::Secret,
            Self::Password => Mode::Secret,
            _ => Mode::Line,
        }
    }
}

pub struct HostEditor {
    pub host: Host,
    pub(super) desktop: SessionSettings,
    /// Not in the vault yet: saved once an address is typed.
    pub is_new: bool,
    /// Opened with NEW HOST: the title stays "New Host" while it is open.
    created_here: bool,
    pub(super) field: Field,
    /// Tag being typed, added with Enter.
    tag: String,
    pub(super) port: String,
    pub(super) identity_files: String,
    pub(super) suggestions_hidden: bool,
    move_host: Option<MoveHost>,
    pub(super) credentials_menu: Option<CredentialsMenu>,
    menu_open: bool,
    /// "Remove a host" is showing.
    confirm_remove: bool,
    /// «Do you want to discard changes?» is showing.
    confirm_discard: bool,
    /// The open menu of a setting row (Backspace, Agent Forwarding, ...).
    pub(super) picker: Option<Picker>,
    /// The «Environment Variables» or «Select Color Theme» panel over the form.
    pub(super) panel: Option<super::host_settings::Panel>,
}

struct MoveHost {
    destination: uuid::Uuid,
    error: Option<String>,
}

/// Right-click menu of a host card.
pub struct HostMenu {
    host: HostId,
    position: Point<Pixels>,
    confirm_remove: bool,
}

pub(super) fn field_box(focused: bool) -> Div {
    div()
        .h(px(40.))
        .px_3()
        .flex()
        .items_center()
        .gap_2()
        .rounded(px(14.))
        .bg(rgb(theme::INPUT))
        .border_1()
        .border_color(rgb(if focused { theme::ACCENT } else { theme::INPUT }))
}

pub(super) fn card(title: &str) -> Div {
    div()
        .p(px(12.))
        .flex()
        .flex_col()
        .gap(px(10.))
        .rounded(px(20.))
        .bg(rgb(theme::SURFACE))
        .child(div().font_weight(FontWeight::MEDIUM).text_color(rgb(theme::TEXT)).child(title.to_owned()))
}

pub(super) fn menu_row(id: String, label: &str, red: bool, disabled: bool) -> Stateful<Div> {
    div()
        .id(SharedString::from(id))
        .h(px(32.))
        .px_3()
        .flex()
        .items_center()
        .rounded_sm()
        .text_sm()
        .text_color(rgb(match (disabled, red) {
            (true, _) => theme::TEXT_MUTED,
            (false, true) => theme::ERROR,
            (false, false) => theme::TEXT,
        }))
        .when(!disabled, |d| d.menu_feedback(red))
        .child(label.to_owned())
}

pub(super) fn menu_panel(id: &str) -> Stateful<Div> {
    div()
        .id(SharedString::from(id.to_owned()))
        .w(px(MENU_WIDTH))
        .max_h(px(360.))
        .overflow_y_scroll()
        .p_1()
        .rounded(px(12.))
        .bg(rgb(theme::SURFACE))
        .border_1()
        .border_color(rgb(theme::SURFACE_ACTIVE))
        .shadow_lg()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
}

/// "Remove a host" as in the legacy confirmation: the host and a red Remove.
fn remove_card(shell: &Shell, host: &Host, close: Stateful<Div>, remove: Stateful<Div>) -> Div {
    let row = div()
        .flex()
        .items_center()
        .gap_3()
        .py(px(14.))
        .child(shell.host_tile(host))
        .child(
            div()
                .flex()
                .flex_col()
                .child(div().text_color(rgb(theme::TEXT)).child(host.display_label().to_owned()))
                .child(div().text_xs().text_color(rgb(theme::TEXT_MUTED)).child(host.subtitle())),
        );
    dialog::card(tr("Remove a host"), false, close, div().flex().flex_col().child(tr("You are going to remove this host:")).child(row), vec![
        remove.into_any_element(),
    ])
}

impl Shell {
    pub fn new_host(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let host = Host {
            id: self.vault.next_id(),
            label: String::new(),
            address: String::new(),
            os: None,
            group: self.group,
            username: None,
            tags: Vec::new(),
            port: None,
            password: None,
            key: None,
            identity: None,
            settings: Default::default(),
        };
        self.open_editor(host, true, window, cx);
    }

    pub fn edit_host(&mut self, id: HostId, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(host) = self.vault.host(id).cloned() {
            self.open_editor(host, false, window, cx);
        }
    }

    fn open_editor(&mut self, host: Host, is_new: bool, window: &mut Window, cx: &mut Context<Self>) {
        text_input::reset(cx);
        let port = host.port.map(|p| p.to_string()).unwrap_or_default();
        let identity_files = host.settings.route.identity_files.join("; ");
        self.host_menu = None;
        self.group_editor = None;
        self.group_menu = None;
        self.host_editor = Some(HostEditor {
            desktop: SessionSettings::for_host(&host),
            host,
            is_new,
            created_here: is_new,
            field: Field::Address,
            tag: String::new(),
            port,
            identity_files,
            suggestions_hidden: false,
            move_host: None,
            credentials_menu: None,
            menu_open: false,
            confirm_remove: false,
            confirm_discard: false,
            picker: None,
            panel: None,
        });
        window.focus(&self.editor_focus);
        cx.notify();
    }

    /// Writes the vault file; a failure is shown above the hosts.
    pub fn save_vault(&mut self) {
        if let Err(error) = self.store.save(&self.vault) {
            self.vault_error = Some(termian_native::ui_format!("Could not save changes: {error}", "Не удалось сохранить изменения: {error}", error = error));
        } else {
            self.host_save = None;
        }
    }

    /// Saves the draft as typed, like the legacy form: a new host appears
    /// once it has an address.
    pub(super) fn autosave(&mut self) {
        if let Err(error) = self.save_draft() {
            self.vault_error = Some(error);
        }
    }

    fn update_draft(&mut self) -> bool {
        let Some(editor) = &mut self.host_editor else { return false };
        editor.host.port = editor.port.parse().ok();
        if editor.host.address.trim().is_empty() && editor.is_new {
            return false;
        }
        editor.is_new = false;
        let host = editor.host.clone();
        let node = termian_native::address_book::Node::Host(host.id);
        if editor.created_here {
            self.vault.save_host(host);
        } else {
            self.tree_undo.change(&mut self.vault, node, true, |v| v.save_host(host));
        }
        true
    }

    fn save_draft(&mut self) -> Result<(), String> {
        if self.update_draft() {
            self.store.save(&self.vault).map_err(|error| tr("Could not save the host: {error}").replace("{error}", &error))?;
            self.host_save = None;
        }
        Ok(())
    }

    pub(crate) fn flush_host_save(&mut self) {
        if self.host_save.take().is_some() {
            self.save_vault();
        }
    }

    fn save_from_editor(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = &mut self.host_editor else { return };
        if editor.host.address.trim().is_empty() {
            return;
        }
        if !editor.port.is_empty() && editor.port.parse::<u16>().unwrap_or(0) == 0 {
            editor.desktop.message = tr("Ports must be between 1 and 65535.").into();
            cx.notify();
            return;
        }
        if editor.desktop.editing_resolution() && !editor.desktop.save_resolution(&mut editor.host) {
            editor.desktop.message = tr("Invalid display size or monitor count.").into();
            cx.notify();
            return;
        }
        let tag = std::mem::take(&mut editor.tag).trim().to_owned();
        if !tag.is_empty() && !editor.host.tags.contains(&tag) {
            editor.host.tags.push(tag);
        }
        match self.save_draft() {
            Ok(()) => self.close_editor(cx),
            Err(error) => {
                if let Some(editor) = &mut self.host_editor {
                    editor.desktop.message = error;
                }
                cx.notify();
            }
        }
    }

    fn close_editor(&mut self, cx: &mut Context<Self>) {
        self.flush_host_save();
        // A new host with something typed but no address is not saved:
        // legacy asks before throwing it away.
        if let Some(editor) = &mut self.host_editor {
            let host = &editor.host;
            let typed = !host.label.trim().is_empty() || !host.tags.is_empty() || host.username.is_some() || host.password.is_some() || host.group.is_some() || host.settings != Default::default() || !editor.port.is_empty();
            if editor.is_new && host.address.trim().is_empty() && typed && !editor.confirm_discard {
                editor.confirm_discard = true;
                cx.notify();
                return;
            }
        }
        self.host_editor = None;
        cx.notify();
    }

    fn connect_from_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.flush_host_save();
        let Some(editor) = &self.host_editor else { return };
        if editor.is_new || editor.host.address.trim().is_empty() {
            return;
        }
        let id = editor.host.id;
        if editor.host.settings.desktop.is_some() {
            if let Some(editor) = &mut self.host_editor {
                editor.desktop.message.clear();
                editor.menu_open = false;
            }
            self.connect_host(id, window, cx);
            return;
        }
        self.host_editor = None;
        self.connect_host(id, window, cx);
    }

    pub fn remove_host(&mut self, id: HostId, cx: &mut Context<Self>) {
        self.tree_undo.remove(&mut self.vault, |v| {
            v.remove_host(id);
        });
        self.save_vault();
        if self.host_editor.as_ref().is_some_and(|e| e.host.id == id) {
            self.host_editor = None;
        }
        self.host_menu = None;
        cx.notify();
    }

    fn duplicate_host(&mut self, id: HostId, window: &mut Window, cx: &mut Context<Self>) {
        self.host_menu = None;
        if let Some(copy) = self.vault.duplicate_host(id) {
            self.save_vault();
            if self.host_editor.is_some() {
                self.edit_host(copy, window, cx);
            }
        }
        cx.notify();
    }

    fn on_editor_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = &mut self.host_editor else { return };
        if editor.move_host.is_some() {
            match event.keystroke.key.as_str() {
                "escape" => self.cancel_move_host(cx),
                "enter" => self.move_edited_host(window, cx),
                _ => {}
            }
            cx.stop_propagation();
            return;
        }
        if editor.confirm_discard {
            if event.keystroke.key == "escape" {
                editor.confirm_discard = false;
                cx.notify();
            }
            return;
        }
        if editor.confirm_remove {
            if event.keystroke.key == "escape" {
                editor.confirm_remove = false;
                cx.notify();
            }
            return;
        }
        let stroke = &event.keystroke;
        if editor.picker.is_some() && stroke.key == "escape" {
            editor.picker = None;
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if editor.credentials_menu.is_some() {
            match stroke.key.as_str() {
                "escape" => {
                    editor.credentials_menu = None;
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                "tab" => {
                    editor.credentials_menu = None;
                    cx.notify();
                }
                _ => return,
            }
        }
        if !self.editor_focus.is_focused(window) && stroke.key != "escape" {
            super::keyboard::tab(event, window, cx, Some(&self.editor_focus));
            return;
        }
        let mods = stroke.modifiers;
        if stroke.key == "tab" && !mods.control && !mods.alt && !mods.platform {
            const ORDER: [Field; 17] = [Field::Label, Field::Address, Field::Port, Field::Tags, Field::Cpu, Field::Ram, Field::Disk, Field::Country, Field::Desktop(DesktopField::Width), Field::Desktop(DesktopField::Height), Field::Username, Field::Domain, Field::Password, Field::JumpHosts, Field::SshProxy, Field::IdentityFile, Field::StartupCommand];
            let using_identity = self.vault.host_identity(&editor.host).is_some();
            let order = ORDER.into_iter().filter(|field| match field {
                Field::Desktop(DesktopField::Width | DesktopField::Height) => editor.desktop.editing_resolution(),
                Field::Domain => !using_identity && matches!(editor.host.settings.desktop, Some(Desktop::Rdp { .. })),
                Field::Username => !using_identity && !matches!(editor.host.settings.desktop, Some(Desktop::Vnc(VncTransport::Tls | VncTransport::Unencrypted))),
                Field::Password => !using_identity && !editor.desktop.profile.card,
                Field::JumpHosts | Field::SshProxy | Field::IdentityFile | Field::StartupCommand => editor.host.settings.desktop.is_none(),
                _ => true,
            });
            let extra = if matches!(editor.host.settings.desktop, Some(Desktop::Rdp { .. })) {
                editor.desktop.tab_fields()
            } else {
                Vec::new()
            };
            let order = order.chain(extra);
            let next = order.clone().position(|f| f == editor.field)
                .and_then(|at| if mods.shift { at.checked_sub(1) } else { Some(at + 1) })
                .and_then(|at| order.clone().nth(at));
            if let Some(next) = next {
                editor.field = next;
                editor.suggestions_hidden = false;
                editor.picker = None;
                cx.stop_propagation();
                cx.notify();
            } else {
                super::keyboard::step(window, cx, Some(&self.editor_focus), mods.shift);
            }
            return;
        }
        let mut startup = String::new();
        let value = match editor.field {
            Field::Cpu => &mut editor.host.settings.card.cpu,
            Field::Ram => &mut editor.host.settings.card.ram,
            Field::Disk => &mut editor.host.settings.card.disk,
            Field::Country => &mut editor.host.settings.card.country,
            Field::Address => &mut editor.host.address,
            Field::Label => &mut editor.host.label,
            Field::Tags => &mut editor.tag,
            Field::Port => &mut editor.port,
            Field::Desktop(field) => editor.desktop.value_mut(field),
            Field::Domain => match &mut editor.host.settings.desktop {
                Some(Desktop::Rdp { domain, .. }) => domain,
                _ => return,
            },
            Field::Username => editor.host.username.get_or_insert_with(String::new),
            Field::Password => editor.host.password.get_or_insert_with(String::new),
            Field::JumpHosts => &mut editor.host.settings.route.jumps,
            Field::SshProxy => &mut editor.host.settings.route.proxy,
            Field::IdentityFile => &mut editor.identity_files,
            Field::StartupCommand => {
                startup.push_str(editor.host.settings.startup_text(&self.vault));
                &mut startup
            }
            Field::EnvName(i) | Field::EnvValue(i) => {
                let env = &mut editor.host.settings.env;
                if i >= env.len() {
                    return;
                }
                if matches!(editor.field, Field::EnvName(_)) { &mut env[i].name } else { &mut env[i].value }
            }
        };
        let before = (editor.field == Field::Port).then(|| value.clone());
        let key = text_input::edit(("host", editor.field), Some(value), stroke, editor.field.mode(), cx);
        if editor.field == Field::Port {
            editor.port.retain(|c| c.is_ascii_digit());
            editor.port.truncate(5);
        }
        // Empty optional fields are stored as absent.
        if editor.host.username.as_deref() == Some("") {
            editor.host.username = None;
        }
        if editor.host.password.as_deref() == Some("") {
            editor.host.password = None;
        }
        match key {
            Key::Edited => {
                editor.suggestions_hidden = false;
                if matches!(editor.field, Field::Address | Field::Port | Field::Username | Field::Domain | Field::Password) {
                    editor.desktop.message.clear();
                }
                let changed = match editor.field {
                    Field::Desktop(DesktopField::Width | DesktopField::Height) => editor.desktop.save_resolution(&mut editor.host),
                    Field::Desktop(_) => false,
                    Field::Address => {
                        editor.desktop.destination_changed();
                        true
                    }
                    Field::Country => {
                        let c = &mut editor.host.settings.card;
                        c.country.retain(|b| b.is_ascii_alphabetic());
                        c.country.truncate(2);
                        c.country.make_ascii_uppercase();
                        c.manual_country = true;
                        true
                    }
                    Field::Cpu => {
                        editor.host.settings.card.cpu.retain(|b|b.is_ascii_digit());
                        true
                    }
                    Field::Ram | Field::Disk => {
                        let c = &mut editor.host.settings.card;
                        let field = if editor.field == Field::Ram { &mut c.ram } else { &mut c.disk };
                        *field = field.replace(',', ".");
                        let mut dot = false;
                        field.retain(|b| b.is_ascii_digit() || (b == '.' && !std::mem::replace(&mut dot, true)));
                        true
                    }
                    Field::Tags => false,
                    Field::Port => {
                        let changed = before.as_ref() != Some(&editor.port);
                        if changed { editor.desktop.destination_changed(); }
                        changed
                    }
                    Field::IdentityFile => {
                        editor.host.settings.route.identity_files = editor.identity_files.split(';').map(str::trim).filter(|path| !path.is_empty()).map(str::to_owned).collect();
                        true
                    }
                    Field::StartupCommand => {
                        editor.host.settings.set_startup_command(startup);
                        editor.picker = None;
                        true
                    }
                    _ => true,
                };
                if changed && self.update_draft() {
                    self.host_save = Some(cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(std::time::Duration::from_millis(300)).await;
                        let _ = this.update(cx, |shell, cx| {
                            shell.flush_host_save();
                            if shell.vault_error.is_some() {
                                cx.notify();
                            }
                        });
                    }));
                }
            }
            Key::Enter => match editor.field {
                Field::Tags => {
                    let tag = std::mem::take(&mut editor.tag).trim().to_owned();
                    if !tag.is_empty() && !editor.host.tags.contains(&tag) {
                        editor.host.tags.push(tag);
                        self.autosave();
                    }
                }
                // Enter in the connection fields connects, as in the legacy form.
                Field::Address | Field::Port | Field::Username | Field::Domain | Field::Password => self.connect_from_editor(window, cx),
                Field::Cpu
                | Field::Ram
                | Field::Disk
                | Field::Country
                | Field::Desktop(_)
                | Field::Label
                | Field::JumpHosts
                | Field::SshProxy
                | Field::IdentityFile
                | Field::StartupCommand
                | Field::EnvName(_)
                | Field::EnvValue(_) => {}
            },
            // Escape leaves a sub-panel first, then the form.
            Key::Escape if editor.panel.is_some() => editor.panel = None,
            Key::Escape => self.close_editor(cx),
            Key::Ignored => {
                // Backspace on an empty tag field removes the last tag.
                if event.keystroke.key == "backspace" && editor.field == Field::Tags && editor.tag.is_empty() && editor.host.tags.pop().is_some() {
                    self.autosave();
                } else {
                    return;
                }
            }
        }
        cx.stop_propagation();
        cx.notify();
    }

    pub(super) fn input(&self, field: Field, placeholder: &str, value: &str, window: &Window, cx: &mut Context<Self>) -> Stateful<Div> {
        let Some(editor) = &self.host_editor else { return div().id("none") };
        let focused = editor.field == field && self.editor_focus.is_focused(window);
        let mode = field.mode();
        let key = ("host", field);
        let input = field_box(focused)
            .id(SharedString::from(format!("editor-{placeholder}")))
            .when(matches!(mode, Mode::Multiline), |d| d.h_auto().min_h(px(64.)).max_h(px(144.)).flex_col().items_start().py_2().overflow_y_scroll())
            .child(text_input::text(key, value, placeholder, focused, mode, cx));
        text_input::field(input, key, mode, move |shell, window, _| {
            if let Some(editor) = &mut shell.host_editor {
                editor.field = field;
                editor.picker = None;
                editor.suggestions_hidden = false;
            }
            window.focus(&shell.editor_focus);
        }, cx)
    }

    fn cancel_move_host(&mut self, cx: &mut Context<Self>) {
        if let Some(editor) = &mut self.host_editor {
            editor.move_host = None;
        }
        cx.notify();
    }

    fn move_edited_host(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let busy = self.log_sync_busy();
        let Some(editor) = &mut self.host_editor else { return };
        let Some(choice) = &mut editor.move_host else { return };
        let result = if busy {
            Err(tr("Wait for synchronization to finish before moving the host.").into())
        } else {
            let parked = window.root::<crate::VaultWindow>().flatten()
                .and_then(|root| root.read(cx).parked.get(&choice.destination).cloned());
            match parked {
                Some(shell) => shell.update(cx, |shell, _| self.vaults.move_host(&mut self.vault, editor.host.clone(), choice.destination, Some(&mut shell.vault))),
                None => self.vaults.move_host(&mut self.vault, editor.host.clone(), choice.destination, None),
            }
        };
        match result {
            Ok(()) => {
                self.host_editor = None;
                self.host_menu = None;
                text_input::reset(cx);
                window.focus(&self.root_focus);
            }
            Err(error) => choice.error = Some(error),
        }
        cx.notify();
    }

    fn host_vault_field(&self, editor: &HostEditor, cx: &mut Context<Self>) -> Div {
        let current = self.vaults.selected();
        let enabled = !editor.is_new && !editor.host.address.trim().is_empty() && self.vaults.entries().len() > 1;
        let field = field_box(editor.picker == Some(Picker::Vault))
            .id("editor-vault")
            .child(super::hosts::colored_icon("vaults", 14.))
            .child(div().text_color(rgb(theme::TEXT_MUTED)).child(tr("Vault")))
            .child(div().flex_1().min_w_0().truncate().text_color(rgb(theme::TEXT)).child(self.vaults.selected_name().to_owned()))
            .when(enabled, |d| d.surface_feedback(theme::INPUT)
                .child(svg().path(icon("caret_down")).size(px(10.)).text_color(rgb(theme::TEXT_MUTED))));
        if !enabled {
            return div().child(field);
        }
        self.with_picker(Picker::Vault, field, |cx| {
            let rows = self.vaults.entries().iter().map(|entry| {
                let destination = entry.id;
                let active = destination == current;
                div().id(SharedString::from(format!("editor-vault-{destination}")))
                    .h(px(32.)).px_3().flex().items_center().gap_2().rounded_sm()
                    .menu_feedback(false)
                    .child(div().flex_1().min_w_0().truncate().text_sm().text_color(rgb(theme::TEXT)).child(entry.name().to_owned()))
                    .when(active, |d| d.child(svg().path(icon("check")).size(px(12.)).text_color(rgb(theme::ACCENT))))
                    .on_click(cx.listener(move |shell, _, window, cx| {
                        if let Some(editor) = &mut shell.host_editor {
                            editor.picker = None;
                            if !active {
                                editor.move_host = Some(MoveHost { destination, error: None });
                                window.focus(&shell.editor_focus);
                            }
                        }
                        cx.notify();
                    }))
            });
            super::host_settings::list("editor-vault-list").children(rows)
        }, cx)
    }

    fn confirm_host_move(&self, editor: &HostEditor, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let choice = editor.move_host.as_ref()?;
        let destination = self.vaults.entries().iter().find(|entry| entry.id == choice.destination)?;
        let question = tr("Move this host to {vault}?").replace("{vault}", destination.name());
        let body = div().flex().flex_col().gap_2()
            .child(question)
            .child(tr("The host moves to the top level of the destination Vault. Saved credentials and the startup command are copied if needed. Logs and host trust stay in the source Vault. Rules, snippet targets, and workspace panes in that Vault will no longer use this host."))
            .children(choice.error.as_ref().map(|error| div().text_sm().text_color(rgb(theme::ERROR)).child(error.clone())));
        let close = dialog::close_button("move-host-close").on_click(cx.listener(|shell, _, _, cx| shell.cancel_move_host(cx)));
        let cancel = dialog::button("move-host-cancel", tr("Cancel"), Kind::Text, false)
            .on_click(cx.listener(|shell, _, _, cx| shell.cancel_move_host(cx)));
        let submit = dialog::button("move-host-confirm", tr("Move host"), Kind::Accent, false)
            .on_click(cx.listener(|shell, _, window, cx| shell.move_edited_host(window, cx)));
        Some(dialog::backdrop(dialog::card(
            tr("Move host"), false, close, body, vec![cancel.into_any_element(), submit.into_any_element()],
        )))
    }

    fn card_options(&self,editor:&HostEditor,window:&Window,cx:&mut Context<Self>)->Div{
        let h=&editor.host;
        let c=&h.settings.card;
        let mut panel=div().flex_none().flex().flex_col().gap_2().text_sm()
            .child(div().flex().gap_2().children([(Field::Cpu,"CPU cores",&c.cpu),(Field::Ram,"RAM (GiB)",&c.ram),(Field::Disk,"Disk (GiB)",&c.disk)].map(|(f,k,v)|
                div().flex_1().min_w_0().flex().flex_col().gap_1().child(tr(k)).child(self.input(f,tr(k),v,window,cx)))))
            .child(div().flex().items_center().gap_2().child(self.host_tile(h)).child(div().flex_1().child(self.input(Field::Country,tr("Country code"),&c.country,window,cx)))
                .children([("Hide flag",c.hide_flag),("Auto country",!c.manual_country)].map(|(label,on)|dialog::button(label,tr(label),if on{Kind::Accent}else{Kind::Regular},false)
                    .on_click(cx.listener(move|sh,_,_,cx|{
                        if let Some(e)=&mut sh.host_editor{let c=&mut e.host.settings.card;if label=="Hide flag"{c.hide_flag=!on}else{c.manual_country=on;if !on{c.country.clear()}}}
                        sh.autosave();cx.notify();
                    })))))
            .child(div().flex().gap_1().flex_wrap().children(["PROD","STAGE","DEV"].map(|env|dialog::button(env,env,if c.environment==env{Kind::Accent}else{Kind::Regular},false)
                .on_click(cx.listener(move|sh,_,_,cx|{if let Some(e)=&mut sh.host_editor{let val=&mut e.host.settings.card.environment;*val=if val==env{String::new()}else{env.into()}}
                    sh.autosave();cx.notify();
                }))))
                .child(dialog::button("custom-host-image",tr("Image…"),Kind::Regular,false).on_click(cx.listener(|sh,_,_,cx|{
                    use base64::Engine;
                    let Some(p)=rfd::FileDialog::new().add_filter(tr("Image"),&["png","jpg","jpeg"]).pick_file() else{return};
                    let image=image::ImageReader::open(p).ok().and_then(|r|r.decode().ok()).and_then(|img|{
                        let mut buf=std::io::Cursor::new(Vec::new());
                        img.thumbnail(96,96).write_to(&mut buf,image::ImageFormat::Png).ok()?;
                        Some(base64::engine::general_purpose::STANDARD.encode(buf.into_inner()))
                    });
                    if let Some(e)=&mut sh.host_editor{if let Some(img)=image{e.host.settings.card.image=img}else{e.desktop.message=tr("Cannot open image").into()}}
                    sh.autosave();cx.notify();
                }))))
            .child(div().flex().items_center().gap_2().children(["","servers","linux","ubuntu","debian","terminal","code","brand","tunnel"].map(|icon|{
                div().id(SharedString::from(format!("icon-{icon}"))).size(px(32.)).rounded_md().flex().items_center().justify_center().icon_feedback()
                    .child(super::hosts::colored_icon(if icon.is_empty(){"close"}else{icon},16.)).on_click(cx.listener(move|sh,_,_,cx|{
                        if let Some(e)=&mut sh.host_editor{e.host.settings.card.icon=icon.into();e.host.settings.card.image.clear()}
                        sh.autosave();cx.notify();
                    }))
            })));
        if h.settings.desktop.is_none(){
            let gateway=h.settings.gateway.and_then(|id|self.vault.host(id)).map(|h|h.display_label()).unwrap_or(if c.gateway_missing{tr("Missing gateway")}else{tr("None")});
            let jump = dialog::button("saved-jump", &format!("{}: {gateway}", tr("Jump Host")), Kind::Regular, false).w_full().overflow_hidden();
            let jump = self.with_picker(Picker::Gateway, jump, |cx| {
                let choices: Vec<_> = self.vault.hosts.iter().enumerate()
                    .filter(|(_, g)| g.id != h.id && g.settings.desktop.is_none() && g.settings.gateway.is_none()
                        && !g.settings.card.gateway_missing && g.settings.route.jumps.trim().is_empty())
                    .map(|(i, _)| i).collect();
                super::host_settings::choice_list("saved-jump-list", choices.len() + 1, 32., cx, move |shell, index, cx| {
                    let (id, label) = if index == 0 {
                        (None, tr("None").to_owned())
                    } else {
                        let g = &shell.vault.hosts[choices[index - 1]];
                        (Some(g.id), format!("{} · {}", g.display_label(), g.destination()))
                    };
                    menu_row(format!("jump-{id:?}"), &label, false, false).on_click(cx.listener(move |sh, _, _, cx| {
                        if let Some(editor) = &mut sh.host_editor {
                            editor.host.settings.gateway = id;
                            editor.host.settings.card.gateway_missing = false;
                            editor.picker = None;
                        }
                        sh.autosave();
                        cx.notify();
                    }))
                })
            }, cx);
            panel=panel.child(div().flex().gap_2()
                .child(jump.flex_1().min_w_0())
                .child(dialog::button("tmux",tr("Resume via tmux"),if c.tmux{Kind::Accent}else{Kind::Regular},false).on_click(cx.listener(|sh,_,_,cx|{
                    if let Some(e)=&mut sh.host_editor{let c=&mut e.host.settings.card;c.tmux=!c.tmux}sh.autosave();cx.notify()
                }))));
        }
        panel
    }
    fn host_fields(&self, editor: &HostEditor, window: &Window, cx: &mut Context<Self>) -> Stateful<Div> {
        let host = &editor.host;
        let protocol = host.settings.desktop.as_ref().map_or("SSH", Desktop::name);
        let protocols = div().flex().gap(px(3.)).children(["SSH", "RDP", "VNC"].map(|name| {
                let active = protocol == name;
                let image = match name { "RDP" => "rdp", "VNC" => "vnc", _ => "terminal" };
                div().id(name).flex_1().h(px(40.)).flex().items_center().justify_center().gap_2()
                    .bg(rgb(theme::INPUT)).rounded(px(6.))
                    .when(name == "SSH", |d| d.rounded_l(px(20.)))
                    .when(name == "VNC", |d| d.rounded_r(px(20.)))
                    .text_color(rgb(if active { theme::ACCENT } else { theme::TEXT_MUTED }))
                    .when(active, |d| d.bg(rgb(theme::SURFACE_ACTIVE)).rounded_full())
                    .child(super::hosts::colored_icon(image, 16.))
                    .child(name)
                    .when(!active, |button| button.surface_feedback(theme::INPUT).on_click(cx.listener(move |shell, _, window, cx| {
                        let Some(editor) = &mut shell.host_editor else { return };
                        let default_port = editor.host.settings.desktop.as_ref().map_or(22, Desktop::port);
                        if editor.host.port == Some(default_port) {
                            editor.port.clear();
                        }
                        editor.host.settings.desktop = match name {
                            "RDP" => Some(Desktop::Rdp { domain: String::new(), resolution: None }),
                            "VNC" => Some(Desktop::Vnc(VncTransport::Unencrypted)),
                            _ => None,
                        };
                        editor.desktop = SessionSettings::for_host(&editor.host);
                        editor.host.key = None;
                        editor.host.identity = shell.vault.host_identity(&editor.host).map(|identity| identity.id);
                        editor.field = Field::Address;
                        editor.picker = None;
                        editor.credentials_menu = None;
                        text_input::reset(cx);
                        window.focus(&shell.editor_focus);
                        shell.autosave();
                        cx.notify();
                    })))
            }));

        let group_label = host.group.and_then(|g| self.vault.group(g)).map(|g| g.label.clone());
        let group_picker = field_box(editor.picker == Some(Picker::Group))
            .id("editor-group")
            .surface_feedback(theme::INPUT)
            .child(super::hosts::colored_icon("open_folder", 14.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(rgb(if group_label.is_some() { theme::TEXT } else { theme::TEXT_MUTED }))
                    .child(group_label.clone().unwrap_or_else(|| tr("Parent Group").into())),
            )
            .child(svg().path(icon("caret_down")).size(px(10.)).text_color(rgb(theme::TEXT_MUTED)));
        let group_picker = self.with_picker(Picker::Group, group_picker, |cx| {
            super::host_settings::choice_list("editor-group-list", self.vault.groups.len() + 1, 32., cx, |shell, index, cx| {
                let id = index.checked_sub(1).map(|i| shell.vault.groups[i].id);
                let label = if id.is_some() {
                    shell.vault.breadcrumbs(id).iter().map(|g| g.label.as_str()).collect::<Vec<_>>().join(" / ")
                } else {
                    tr("No group").into()
                };
                menu_row(format!("editor-group-{id:?}"), &label, false, false).on_click(cx.listener(move |shell, _, _, cx| {
                    if let Some(editor) = &mut shell.host_editor {
                        editor.host.group = id;
                        editor.picker = None;
                    }
                    shell.autosave();
                    cx.notify();
                }))
            })
        }, cx);

        let tags_focused = editor.field == Field::Tags && self.editor_focus.is_focused(window);
        let tags = field_box(tags_focused)
            .id("editor-tags")
            .h_auto()
            .min_h(px(40.))
            .py_1()
            .flex_wrap()
            .child(super::hosts::colored_icon("tag", 14.))
            .children(host.tags.iter().enumerate().map(|(i, tag)| {
                div()
                    .id(SharedString::from(format!("editor-tag-{i}")))
                    .surface_feedback(theme::SURFACE_ACTIVE)
                    .px_2()
                    .py(px(2.))
                    .flex()
                    .items_center()
                    .gap_1()
                    .rounded_sm()
                    .bg(rgb(theme::SURFACE_ACTIVE))
                    .text_sm()
                    .text_color(rgb(theme::TEXT))
                    .child(tag.clone())
                    .child(svg().path(icon("close")).size(px(8.)).text_color(rgb(theme::TEXT_MUTED)))
                    .on_click(cx.listener(move |shell, _, _, cx| {
                        if let Some(editor) = &mut shell.host_editor {
                            if i < editor.host.tags.len() {
                                editor.host.tags.remove(i);
                            }
                        }
                        shell.autosave();
                        cx.notify();
                    }))
            }))
            .child(text_input::text(("host", Field::Tags), &editor.tag, if host.tags.is_empty() { tr("Tags") } else { "" }, tags_focused, Mode::Line, cx));
        let tags = text_input::field(tags, ("host", Field::Tags), Mode::Line, |shell, window, _| {
            if let Some(editor) = &mut shell.host_editor {
                editor.field = Field::Tags;
                editor.suggestions_hidden = false;
            }
            window.focus(&shell.editor_focus);
        }, cx);
        // Existing tags that match what is typed, as the legacy select suggests.
        let suggestions: Vec<String> = if tags_focused && !editor.suggestions_hidden && editor.picker.is_none() && editor.credentials_menu.is_none() {
            let typed = editor.tag.to_lowercase();
            self.vault.all_tags().into_iter().filter(|t| !host.tags.contains(t) && t.to_lowercase().contains(&typed)).collect()
        } else {
            Vec::new()
        };
        // Drawn over the fields below, like the legacy select's menu, so nothing jumps.
        let suggestions = (!suggestions.is_empty()).then(|| {
            super::host_settings::list("editor-tag-list").flex().flex_wrap().gap_1().children(suggestions.into_iter().map(|tag| {
                div()
                    .id(SharedString::from(format!("editor-suggest-{tag}")))
                    .px_2()
                    .py(px(2.))
                    .rounded_sm()
                    .border_1()
                    .border_color(rgb(theme::SURFACE_ACTIVE))
                    .text_sm()
                    .text_color(rgb(theme::TEXT_MUTED))
                    .icon_feedback()
                    .child(tag.clone())
                    .on_click(cx.listener(move |shell, _, _, cx| {
                        if let Some(editor) = &mut shell.host_editor {
                            editor.host.tags.push(tag.clone());
                            editor.tag.clear();
                        }
                        shell.autosave();
                        cx.notify();
                    }))
            }))
        });

        let field = |name| div().flex_1().min_w_0().flex().flex_col().gap_1()
            .child(div().text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).child(tr(name)));
        let port = host.settings.desktop.as_ref().map_or(22, Desktop::port);
        let general = div().flex().flex_col().gap_3()
            .child(protocols)
            .child(self.vpn_selector(editor, cx))
            .child(div().flex().gap_3()
                .child(field("Name").child(self.input(Field::Label, tr("Label"), &host.label, window, cx)))
                .child(field("Group").child(group_picker)))
            .child(div().flex().gap_3()
                .child(field("Address").child(self.input(Field::Address, tr("IP or Hostname"), &host.address, window, cx)))
                .child(field("Port").max_w(px(108.)).child(self.input(Field::Port, &port.to_string(), &editor.port, window, cx))))
            .child(div().flex().gap_3()
                .child(div().flex_1().min_w_0().child(self.host_vault_field(editor, cx)))
                .child(dialog::dropdown(tags, suggestions, cx, |shell, _| {
                    if let Some(editor) = &mut shell.host_editor {
                        editor.suggestions_hidden = true;
                    }
                }).flex_1().min_w_0()));

        let divider = || div().h(px(1.)).bg(rgb(theme::SURFACE_ACTIVE));
        let fields = div().flex().flex_col().gap_3().text_color(rgb(theme::TEXT));
        let connection = if let Some(desktop) = &host.settings.desktop {
            let mut fields = fields;
            fields = match desktop {
                Desktop::Rdp { .. } => fields.children(self.rdp_resolution(editor, window, cx)),
                Desktop::Vnc(transport) => fields.child(self.vnc_security(*transport, cx)),
            };
            fields = fields.child(divider())
                .child(div().font_weight(FontWeight::MEDIUM).child(tr("Credentials")));
            if let Desktop::Vnc(mode) = desktop {
                if *mode == VncTransport::VeNCrypt {
                    fields = fields.child(self.input(Field::Username, tr("Username"), host.username.as_deref().unwrap_or_default(), window, cx));
                }
                fields = fields.child(self.input(Field::Password, tr("Password"), host.password.as_deref().unwrap_or_default(), window, cx));
            } else {
                fields = fields.children(self.render_credentials(window, cx));
            }
            self.desktop_options(fields, editor, window, cx)
        } else {
            fields.child(div().font_weight(FontWeight::SEMIBOLD).text_size(px(13.)).child(tr("Credentials")))
                .children(self.render_credentials(window, cx))
                .child(divider())
                .child(self.render_backspace_row(cx))
                .children(self.render_ssh_settings(window, cx))
        };

        div()
            .id("editor-body")
            .flex_1()
            .overflow_y_scroll()
            .px_3()
            .py_2()
            .flex()
            .flex_col()
            .gap_3()
            .child(general.flex_none())
            .child(self.card_options(editor, window, cx))
            .child(connection.flex_none())
    }

    pub fn render_host_editor(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let editor = self.host_editor.as_ref()?;
        let host = &editor.host;
        let title = if editor.created_here { tr("New Host") } else { tr("Host Details") };
        let header = div()
            .h(px(64.))
            .flex_none()
            .px(px(15.))
            .flex()
            .items_center()
            .gap_2()
            .child(self.host_tile_sized(host, 38., 20.))
            .child(div().flex_1().min_w_0().flex().flex_col().child(div().text_lg().font_weight(FontWeight::SEMIBOLD).text_color(rgb(theme::TEXT)).child(title)).child(div().truncate().text_sm().text_color(rgb(theme::TEXT_MUTED)).child(self.vaults.selected_name().to_owned())))
            .child(
                div()
                    .id("editor-dots")
                    .size(px(28.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(12.))
                    .hover(super::pointer::hover)
                    .child(svg().path(icon("dots")).w(px(16.)).h(px(4.)).text_color(rgb(theme::TEXT)))
                    .on_click(cx.listener(|shell, _, _, cx| {
                        if let Some(editor) = &mut shell.host_editor {
                            editor.menu_open = !editor.menu_open;
                        }
                        cx.notify();
                    })),
            )
            .child(dialog::close_button("editor-close").on_click(cx.listener(|shell, _, _, cx| shell.close_editor(cx))));

        let body = match editor.panel {
            Some(panel) => self.render_host_panel(panel, window, cx).into_any_element(),
            None => self.host_fields(editor, window, cx).into_any_element(),
        };
        let can_connect = !editor.is_new && !host.address.trim().is_empty();
        let footer = div().flex_none().p(px(14.))
            .when(!editor.desktop.message.is_empty(), |d| d.child(div().id("desktop-message").max_h(px(100.)).overflow_y_scroll()
                .text_sm().mb_2().text_color(rgb(theme::TEXT)).child(editor.desktop.message.clone())))
            .child(div().flex().justify_end().gap_3()
                .child(dialog::button("editor-done", tr("Close"), Kind::Text, false)
                    .on_click(cx.listener(|shell, _, _, cx| shell.close_editor(cx))))
                .child(dialog::button("editor-save", tr("Save"), Kind::Regular, !can_connect)
                    .when(can_connect, |d| d.on_click(cx.listener(|shell, _, _, cx| shell.save_from_editor(cx)))))
                .child(dialog::button("editor-connect", tr("Connect"), Kind::Accent, !can_connect)
                    .min_w(px(124.))
                    .when(can_connect, |d| d.on_click(cx.listener(|shell, _, window, cx| shell.connect_from_editor(window, cx))))));

        let menu = editor.menu_open.then(|| {
            let id = host.id;
            let disabled = editor.is_new;
            div().absolute().top(px(56.)).right(px(50.)).child(
                menu_panel("editor-menu")
                    .child(menu_row("editor-menu-connect".into(), tr("Connect"), false, disabled).when(!disabled, |d| {
                        d.on_click(cx.listener(|shell, _, window, cx| shell.connect_from_editor(window, cx)))
                    }))
                    .child(menu_row("editor-menu-duplicate".into(), tr("Duplicate"), false, disabled).when(!disabled, |d| {
                        d.on_click(cx.listener(move |shell, _, window, cx| shell.duplicate_host(id, window, cx)))
                    }))
                    .child(menu_row("editor-menu-remove".into(), tr("Remove"), true, disabled).when(!disabled, |d| {
                        d.on_click(cx.listener(|shell, _, _, cx| {
                            if let Some(editor) = &mut shell.host_editor {
                                editor.menu_open = false;
                                editor.confirm_remove = true;
                            }
                            cx.notify();
                        }))
                    })),
            )
        });

        let confirm = editor.confirm_remove.then(|| {
            let id = host.id;
            let close = dialog::close_button("remove-close").on_click(cx.listener(|shell, _, _, cx| {
                if let Some(editor) = &mut shell.host_editor {
                    editor.confirm_remove = false;
                }
                cx.notify();
            }));
            let remove = dialog::button("remove-confirm", tr("Remove"), Kind::Error, false)
                .on_click(cx.listener(move |shell, _, _, cx| shell.remove_host(id, cx)));
            dialog::backdrop(remove_card(self, host, close, remove))
        });
        // Legacy «Do you want to discard changes?» for an unfinished new host.
        let confirm = confirm.or_else(|| {
            editor.confirm_discard.then(|| {
                let close = dialog::close_button("discard-close").on_click(cx.listener(|shell, _, _, cx| {
                    if let Some(editor) = &mut shell.host_editor {
                        editor.confirm_discard = false;
                    }
                    cx.notify();
                }));
                let discard = dialog::button("discard-confirm", tr("Discard changes"), Kind::Error, false).on_click(cx.listener(|shell, _, _, cx| {
                    shell.host_editor = None;
                    cx.notify();
                }));
                dialog::backdrop(dialog::card(
                    tr("Do you want to discard changes?"),
                    false,
                    close,
                    dialog::text(tr("Not all required fields are filled. Do you want to finish editing and discard all changes?")),
                    vec![discard.into_any_element()],
                ))
            })
        });

        let confirm = confirm.or_else(|| self.confirm_host_move(editor, cx));
        Some(
            div()
                .id("host-editor")
                .track_focus(&self.editor_focus)
                .tab_group()
                .on_key_down(cx.listener(Self::on_editor_key))
                .relative()
                .w(px(WIDTH)).max_w_full().h_full().max_h(px(740.)).rounded(px(30.)).overflow_hidden()
                .occlude()
                .flex()
                .flex_col()
                .bg(rgb(theme::SURFACE))
                .border_1()
                .border_color(rgb(theme::HOVER))
                .shadow_lg()
                .child(header)
                .child(div().flex_1().min_h_0().flex().flex_col().child(body))
                .child(footer)
                .children(menu),
        )
        .map(|editor| div().absolute().inset_0().occlude().p_4().flex().items_center().justify_center()
            .child(super::motion::scrim(0x080f1788)).child(super::motion::modal(editor)).children(confirm).into_any_element())
    }

    pub fn open_host_menu(&mut self, host: HostId, event: &MouseDownEvent, cx: &mut Context<Self>) {
        self.host_menu = Some(HostMenu { host, position: event.position, confirm_remove: false });
        cx.notify();
    }

    /// Right-click menu of a host card, and its Remove confirmation.
    pub fn render_host_menu(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.host_menu.as_ref()?;
        let host = self.vault.host(menu.host)?;
        let id = host.id;
        if menu.confirm_remove {
            let close = dialog::close_button("remove-close").on_click(cx.listener(|shell, _, _, cx| {
                shell.host_menu = None;
                cx.notify();
            }));
            let remove =
                dialog::button("remove-confirm", tr("Remove"), Kind::Error, false).on_click(cx.listener(move |shell, _, _, cx| shell.remove_host(id, cx)));
            return Some(dialog::backdrop(remove_card(self, host, close, remove)).into_any_element());
        }
        let viewport = window.viewport_size();
        let left = menu.position.x.min(viewport.width - px(MENU_WIDTH + 8.));
        let rows = 12 + self.workspace_tabs().len();
        let top = menu.position.y.min(viewport.height - px(rows as f32 * 32. + 16.)).max(px(0.));
        let items = menu_panel("host-menu")
            .max_h(viewport.height)
            .overflow_y_scroll()
            .children(self.move_rows(termian_native::address_book::Node::Host(id), cx))
            .children([("SSH", 22), ("Telnet", 23), ("Raw TCP", 0), ("RDP", 3389), ("VNC", 5900)].map(|(name, default)| {
                let port = if default == 0 {
                    host.port.map(|p| p.to_string()).unwrap_or_default()
                } else if host.settings.desktop.as_ref().map_or("SSH", Desktop::name) == name {
                    host.port.unwrap_or(default).to_string()
                } else {
                    default.to_string()
                };
                menu_row(format!("quick-{name}"), &format!("{} · {name}", tr("Connect")), false, false).on_click(cx.listener(
                    move |sh, _, w, cx| {
                        sh.host_menu = None;
                        text_input::reset(cx);
                        sh.protocol = Some((id, name, port.clone()));
                        w.focus(&sh.protocol_focus);
                        cx.notify()
                    },
                ))
            }))
            .when(host.settings.desktop.is_some(),|d|d.child(menu_row("external-desktop".into(),tr("Separate window"),false,false)
                .on_click(cx.listener(move|sh,_,w,cx|{sh.host_menu=None;sh.open_external_desktop(id,w,cx)}))))
            .child(menu_row("host-menu-quick".into(), tr("Quick Connect"), false, false).on_click(cx.listener(move |shell, _, window, cx| {
                shell.host_menu = None;
                shell.connect_host(id, window, cx);
            })))
            .when(host.settings.desktop.is_none(), |items| items.child(menu_row("host-menu-sftp".into(), tr("Connect with SFTP"), false, false).on_click(cx.listener(move |shell, _, window, cx| {
                shell.host_menu = None;
                shell.open_sftp_for(id, window, cx);
            })))
            // Legacy «Add to Workspace»: one row per open workspace tab.
            .children(self.workspace_tabs().into_iter().map(|(tab, title)| {
                menu_row(format!("host-menu-workspace-{tab:?}").into(), &format!("{}: {title}", tr("Add to Workspace")), false, false).on_click(cx.listener(move |shell, _, window, cx| {
                    shell.host_menu = None;
                    shell.add_to_workspace(tab, id, window, cx);
                }))
            })))
            .child(menu_row("host-menu-edit".into(), tr("Edit"), false, false).on_click(cx.listener(move |shell, _, window, cx| {
                shell.edit_host(id, window, cx);
            })))
            .child(menu_row("host-menu-duplicate".into(), tr("Duplicate"), false, false).on_click(cx.listener(move |shell, _, window, cx| {
                shell.duplicate_host(id, window, cx);
            })))
            .child(menu_row("host-menu-remove".into(), tr("Remove"), true, false).on_click(cx.listener(|shell, _, _, cx| {
                if let Some(menu) = &mut shell.host_menu {
                    menu.confirm_remove = true;
                }
                cx.notify();
            })));
        Some(
            div()
                .id("host-menu-dismiss")
                .absolute()
                .inset_0()
                .occlude()
                .on_mouse_down(MouseButton::Left, cx.listener(|shell, _, _, cx| {
                    shell.host_menu = None;
                    cx.notify();
                }))
                .on_mouse_down(MouseButton::Right, cx.listener(|shell, _, _, cx| {
                    shell.host_menu = None;
                    cx.notify();
                }))
                .child(div().absolute().left(left).top(top).child(super::motion::popover(items, "host-menu-enter")))
                .into_any_element(),
        )
    }
}


impl Shell {
    pub(crate) fn protocol_dialog(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (id, protocol, port) = self.protocol.as_ref()?;
        let host = self.vault.host(*id)?;
        let plain = matches!(*protocol, "Telnet" | "Raw TCP");
        let body = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(format!("{protocol} · {}", host.address))
            .child(tr(if plain {
                "Unencrypted connection. Anyone on the network path can read passwords and commands."
            } else if *protocol == "VNC" && !matches!(host.settings.desktop, Some(Desktop::Vnc(VncTransport::Tls | VncTransport::VeNCrypt)))
            {
                "VNC is unencrypted. This connection uses the saved password."
            } else {
                "Use this host's saved credentials for this connection?"
            }))
            .child(dialog::field(tr("Port"), port, None, &self.protocol_focus, self.protocol_focus.is_focused(window), cx));
        let valid = port.parse::<u16>().is_ok_and(|p| p > 0);
        let close = dialog::close_button("protocol-close").on_click(cx.listener(|sh, _, _, cx| {
            sh.protocol = None;
            cx.notify()
        }));
        let connect = dialog::button("protocol-go", tr("Connect"), Kind::Accent, !valid)
            .when(valid, |d| d.on_click(cx.listener(|sh, _, w, cx| sh.connect_once(w, cx))));
        Some(
            dialog::backdrop(dialog::card(tr("Quick Connect"), plain, close, body, vec![connect.into_any_element()]))
                .track_focus(&self.protocol_focus)
                .on_key_down(cx.listener(|sh, e: &KeyDownEvent, _, cx| {
                    if let Some((_, _, port)) = &mut sh.protocol {
                        if matches!(text_input::edit("dialog-input", Some(port), &e.keystroke, Mode::Line, cx), Key::Escape) {
                            sh.protocol = None
                        }
                        cx.stop_propagation();
                        cx.notify()
                    }
                }))
                .into_any_element(),
        )
    }
    fn connect_once(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((id, name, port)) = self.protocol.take() else { return };
        let Ok(port) = port.parse::<u16>() else { return };
        if name != "SSH" && self.vault.host(id).is_some_and(|host| host.settings.vpn.is_none()) {
            self.connect_protocol(id, name, port, super::vpn::Route::Configured, window, cx);
        } else {
            self.choose_route(&[id], window, cx, move |sh, route, w, cx| sh.connect_protocol(id, name, port, route, w, cx));
        }
    }

    fn connect_protocol(&mut self, id: HostId, name: &str, port: u16, route: super::vpn::Route, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut host) = self.vault.host(id).cloned() else { return };
        host.settings.vpn = route.tunnel(&host);
        host.port = Some(port);
        let label = format!("{} · {name}", host.display_label());
        match name {
            "Telnet" | "Raw TCP" => {
                let session = termian_native::session::tcp(host.address.trim().trim_matches(['[', ']']).into(), port, name == "Telnet", host.settings.vpn);
                let (history, log) = self.record_session(Some(id), &label, name.into(), host.os.clone());
                let view = cx.new(|cx| super::terminal_view::TerminalView::plain(session, &self.vault.terminal, window, cx).with_log(log));
                self.add_terminal(label, view, Some(history), super::workspace::Origin::Plain(id), cx);
            }
            _ => {
                if host.settings.desktop.as_ref().map_or("SSH", Desktop::name) != name {
                    let (username, password, _) = self.vault.credentials(&host);
                    host.username = username;
                    host.password = password;
                    host.identity = None;
                    host.settings.desktop = match name {
                        "RDP" => Some(Desktop::Rdp { domain: String::new(), resolution: None }),
                        "VNC" => Some(Desktop::Vnc(VncTransport::Unencrypted)),
                        _ => None,
                    }
                }
                if host.settings.desktop.is_some() {
                    self.open_desktop_tab(host, window, cx)
                } else {
                    let target = route.ssh(&host, &self.vault);
                    self.open_ssh_for(Some(id), label, host.os, target, None, window, cx);
                }
            }
        }
        cx.notify();
    }
}
