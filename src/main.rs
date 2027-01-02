#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod ui;
mod code_editor;
mod file_client_window;
mod network_diagnostics;
mod local_server_window;
mod desktop_style;

use termian_native::language::text as tr;
use crate::ui::appearance::rgb;
use gpui::{
    div, prelude::*, px, size, svg, App, Application, Bounds, Context, Div, FocusHandle, SharedString, Stateful,
    TitlebarOptions, Window, WindowBounds, WindowOptions,
};
use std::collections::HashMap;
use termian_native::session::{self, SshTarget};
use termian_native::tabs::TabId;
use termian_native::vault::HostId;
use ui::terminal_view::{Connection, TerminalView};
use termian_native::legacy::{cipher::FieldCipher, profile};
use termian_native::tabs::{Tab, TabKind, Tabs};
use termian_native::store::Store;
use termian_native::theme;
use termian_native::session_log;
use termian_native::vault::{GroupId, HistoryEntry, LogRef, Vault};

/// Seconds since the Unix epoch.
fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}
use ui::assets::{icon, Assets};
use ui::hosts::Section;
use ui::pointer::PointerFeedback;

/// Room left of the tab strip for the macOS traffic-light buttons.
#[cfg(target_os = "macos")]
const WINDOW_CONTROLS_INSET: f32 = 80.;
#[cfg(not(target_os = "macos"))]
const WINDOW_CONTROLS_INSET: f32 = 12.;

use termian_native::vault_set::VaultSet;

struct VaultWindow {
    active: gpui::Entity<Shell>,
    parked: HashMap<uuid::Uuid, gpui::Entity<Shell>>,
}

impl Render for VaultWindow {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.active.clone()
    }
}

#[derive(Clone, Copy)]
struct MainWindow(gpui::WindowHandle<VaultWindow>);

impl MainWindow {
    fn update(self, cx: &mut App, f: impl FnOnce(&mut Shell, &mut Window, &mut Context<Shell>)) {
        let _ = self.0.update(cx, |root, window, cx| root.active.update(cx, |shell, cx| f(shell, window, cx)));
    }
}

pub struct Shell {
    tabs: Tabs,
    recover_tabs: std::collections::BTreeMap<TabId, (Tab, usize, bool, ui::workspace::Workspace, std::time::Instant)>,
    panel_width: f32,
    panel_resize: bool,
    transfer_tabs: HashMap<TabId, ui::sftp::SftpState>,
    sftp_id: TabId,
    desktops: HashMap<TabId, ui::remote_desktop::DesktopTab>,
    protocol: Option<(HostId, &'static str, String)>,
    protocol_focus: FocusHandle,
    vault: Vault,
    store: Store,
    vaults: VaultSet,
    vault_picker: Option<ui::vault_picker::VaultPicker>,
    /// Encrypted session logs (`session-logs-v2`).
    logs_dir: std::path::PathBuf,
    vault_error: Option<String>,
    log_read_pending: bool,
    host_editor: Option<ui::host_editor::HostEditor>,
    host_save: Option<gpui::Task<()>>,
    host_rows: gpui::ListState,
    host_menu: Option<ui::host_editor::HostMenu>,
    host_pings: ui::ping::HostPings,
    countries: termian_native::country::Countries,
    key_editor: Option<ui::key_editor::KeyEditor>,
    key_export: Option<ui::key_export::ExportForm>,
    identity_editor: Option<ui::identity_editor::IdentityEditor>,
    keychain_menu: Option<gpui::Point<gpui::Pixels>>,
    group_editor: Option<ui::group_editor::GroupEditor>,
    group_menu: Option<ui::group_editor::GroupMenu>,
    /// The package open on the Snippets screen.
    snippet_package: Option<u64>,
    snippet_editor: Option<ui::snippets::SnippetEditor>,
    package_editor: Option<ui::snippets::PackageEditor>,
    snippet_menu: Option<ui::snippets::SnippetMenu>,
    shell_history: Option<ui::snippets::ShellHistoryPanel>,
    known_menu: Option<ui::known_hosts::KnownMenu>,
    side_panel: Option<ui::side_panel::SidePanel>,
    panel_focus: FocusHandle,
    assistant_width: f32,
    offline_assistants: HashMap<(TabId, Option<String>), gpui::Entity<TerminalView>>,
    /// «Save targets» under «Select targets»; on by default and remembered, as in legacy.
    snippet_save_targets: bool,
    launcher: ui::launcher::Launcher,
    logs_view: ui::logs::LogsView,
    rules: ui::forwarding::Rules,
    vpn: ui::vpn::Panel,
    vpn_focus: FocusHandle,
    forward_focus: FocusHandle,
    launcher_focus: FocusHandle,
    palette: Option<ui::palette::Palette>,
    palette_focus: FocusHandle,
    /// Holds the keyboard when nothing else does, so shortcuts like ⌘K work.
    root_focus: FocusHandle,
    editor_focus: FocusHandle,
    section: Section,
    editor_motion: ui::motion::Tween,
    editor_reveal: f32,
    group: Option<GroupId>,
    selected_host: Option<HostId>,
    tree_undo: termian_native::address_book::Undo,
    tree_timer: Option<gpui::Task<()>>,
    folded_groups: std::collections::HashSet<GroupId>,
    /// Each terminal tab's panes (one unless split).
    workspaces: HashMap<TabId, ui::workspace::Workspace>,
    next_pane: u64,
    copied: Option<gpui::Task<()>>,
    /// The next terminal opened goes beside this pane instead of a new tab.
    split_into: Option<(TabId, u64)>,
    /// A terminal tab's right-click menu.
    tab_menu: Option<(TabId, gpui::Point<gpui::Pixels>)>,
    /// The pointer over the terminal area, for where a dragged tab lands.
    pointer: gpui::Point<gpui::Pixels>,
    /// Autocomplete candidates per host, and what they were built from.
    candidates: HashMap<Option<HostId>, std::sync::Arc<termian_native::autocomplete::Candidates>>,
    candidates_key: (usize, Option<(String, i64)>, usize, usize),
    query: String,
    search_focus: FocusHandle,
    sftp: ui::sftp::SftpState,
    sftp_filter_focus: FocusHandle,
    sftp_answer_focus: FocusHandle,
    sftp_dialog_focus: FocusHandle,
    cloud: ui::cloud::CloudState,
    privacy: ui::privacy::Privacy,
    app_menu: Option<ui::settings::AppMenu>,
    app_menu_focus: FocusHandle,
    update: ui::update::UpdateState,
    main_window: Option<MainWindow>,
    /// Bundled terminal fonts already given to the text system.
    loaded_fonts: std::collections::HashSet<&'static str>,
    settings_window: Option<gpui::WindowHandle<ui::settings::SettingsWindow>>,
    cloud_focus: FocusHandle,
    list: ui::listing::ListingState,
    /// Width of the Vaults cards area at the last frame, for the column count.
    cards_width: std::cell::Cell<f32>,
    list_focus: FocusHandle,
    tag_focus: FocusHandle,
    list_menu_focus: FocusHandle,
}

/// Reads hosts from the legacy profile without modifying it.
/// `TERMIAN_LEGACY_INDEXEDDB` overrides the profile location.
fn load_legacy_vault() -> Result<Vault, String> {
    let dir = std::env::var_os("TERMIAN_LEGACY_INDEXEDDB")
        .map(Into::into)
        .or_else(profile::default_indexeddb_dir)
        .ok_or("legacy profile not found")?;
    let cipher = FieldCipher::from_local_key(&profile::read_local_key()?)?;
    profile::load_vault(&dir, &cipher)
}

/// Connections and their session logs from the legacy profile, once. The
/// legacy log files are copied, never moved. Without a legacy profile there
/// is nothing to import; a locked keychain is tried again at the next start.
fn import_legacy_history(vault: &mut Vault, logs_dir: &std::path::Path) {
    let Some(dir) = std::env::var_os("TERMIAN_LEGACY_INDEXEDDB").map(std::path::PathBuf::from).or_else(profile::default_indexeddb_dir) else {
        vault.legacy_history_imported = true;
        return;
    };
    let history = match profile::read_local_key().and_then(|key| FieldCipher::from_local_key(&key)).and_then(|cipher| profile::load_history(&dir, &cipher)) {
        Ok(history) => history,
        Err(error) => {
            eprintln!("[Termian] Legacy history was not imported: {error}");
            return;
        }
    };
    if let Some(legacy_logs) = profile::default_logs_dir() {
        let _ = std::fs::create_dir_all(logs_dir);
        for log in history.iter().filter_map(|e| e.log.as_ref()) {
            let file = session_log::file_name(&log.name);
            let target = logs_dir.join(&file);
            if !target.exists() {
                let _ = std::fs::copy(legacy_logs.join(&file), target);
            }
        }
    }
    // Ids match only while the hosts are the ones imported from legacy (a sync
    // import renumbers them): a link is kept when the host still has that name.
    let history = history
        .into_iter()
        .map(|mut entry| {
            if entry.host.and_then(|id| vault.hosts.iter().find(|h| h.id == id)).is_none_or(|h| h.display_label() != entry.label) {
                entry.host = None;
            }
            entry
        })
        .collect();
    vault.import_history(history);
}

/// Shell History from the legacy profile, once; a locked keychain is tried again at the next start.
fn import_legacy_shell_history(vault: &mut Vault) {
    let Some(dir) = std::env::var_os("TERMIAN_LEGACY_INDEXEDDB").map(std::path::PathBuf::from).or_else(profile::default_indexeddb_dir) else {
        vault.legacy_shell_history_imported = true;
        return;
    };
    match profile::read_local_key().and_then(|key| FieldCipher::from_local_key(&key)).and_then(|cipher| profile::load_shell_history(&dir, &cipher)) {
        Ok(commands) => vault.import_shell_history(commands),
        Err(error) => eprintln!("[Termian] Legacy shell history was not imported: {error}"),
    }
}

/// Saved marks and comments for connections imported before they were read,
/// once; a locked keychain is tried again at the next start.
fn import_legacy_bookmarks(vault: &mut Vault) {
    let Some(dir) = std::env::var_os("TERMIAN_LEGACY_INDEXEDDB").map(std::path::PathBuf::from).or_else(profile::default_indexeddb_dir) else {
        vault.legacy_bookmarks_imported = true;
        return;
    };
    match profile::read_local_key().and_then(|key| FieldCipher::from_local_key(&key)).and_then(|cipher| profile::load_history(&dir, &cipher)) {
        Ok(history) => vault.import_legacy_bookmarks(&history),
        Err(error) => eprintln!("[Termian] Legacy Saved logs were not imported: {error}"),
    }
}

/// Workspace templates from the legacy profile, once; a locked keychain is tried again at the next start.
fn import_legacy_templates(vault: &mut Vault) {
    let Some(dir) = std::env::var_os("TERMIAN_LEGACY_INDEXEDDB").map(std::path::PathBuf::from).or_else(profile::default_indexeddb_dir) else {
        vault.legacy_templates_imported = true;
        return;
    };
    match profile::read_local_key().and_then(|key| FieldCipher::from_local_key(&key)).and_then(|cipher| profile::load_workspace_templates(&dir, &cipher)) {
        Ok(templates) => {
            termian_native::workspace_template::import_legacy(vault, templates);
        }
        Err(error) => eprintln!("[Termian] Legacy workspace templates were not imported: {error}"),
    }
}

/// The native vault (ADR 0002), imported from the legacy profile on first run.
/// `TERMIAN_DEMO` uses a throwaway demo vault and never touches the keychain.
fn open_vault() -> Result<(VaultSet, Store, Vault), String> {
    let (base, personal) = if std::env::var_os("TERMIAN_DEMO").is_some() {
        let store = Store::demo();
        let vault = store.load_or_import(|| Ok(termian_native::vault::demo()))?;
        (store, vault)
    } else {
        Store::load_default(|| match load_legacy_vault() {
            Err(error) if error == "legacy profile not found" => Ok(Vault::default()),
            result => result,
        })?
    };
    let (vaults, store, vault) = VaultSet::load(base, personal)?;
    vaults.init_vpn();
    Ok((vaults, store, vault))
}

impl Shell {
    fn new(vaults: VaultSet, store: Store, mut vault: Vault, cx: &mut Context<Self>) -> Self {
        termian_native::language::set(vault.language);
        let demo = std::env::var_os("TERMIAN_DEMO").is_some();
        let logs_dir = store.logs_dir();
        let migrate = !demo && vaults.selected().is_nil();
        if migrate && !vault.legacy_shell_history_imported {
            import_legacy_shell_history(&mut vault);
            let _ = store.save(&vault);
        }
        if migrate && vault.secrets_missing {
            // Imported before legacy passwords and keys were read; a locked
            // keychain is tried again at the next start.
            match load_legacy_vault() {
                Ok(legacy) => vault.import_legacy_secrets(&legacy),
                Err(error) => eprintln!("[Termian] Legacy passwords and keys were not imported: {error}"),
            }
            let _ = store.save(&vault);
        }
        if migrate && !vault.legacy_hidden_identities_folded {
            // Hosts' own credentials imported as Keychain identities; a
            // locked keychain is tried again at the next start.
            match load_legacy_vault() {
                Ok(legacy) => vault.fold_hidden_identities(&legacy),
                // Without a legacy profile there is nothing to fold.
                Err(error) if error == "legacy profile not found" => vault.legacy_hidden_identities_folded = true,
                Err(error) => eprintln!("[Termian] Host credentials were not separated from identities: {error}"),
            }
            let _ = store.save(&vault);
        }
        if migrate && vault.legacy_hidden_identities_folded && !vault.legacy_unused_hidden_identities_dropped {
            // Hosts' own legacy credentials left in the Keychain with no host using them.
            match load_legacy_vault() {
                Ok(legacy) => {
                    for label in vault.drop_unused_hidden_identities(&legacy) {
                        eprintln!("[Termian] Removed unused host credentials from the Keychain: {label}");
                    }
                }
                Err(error) if error == "legacy profile not found" => vault.legacy_unused_hidden_identities_dropped = true,
                Err(error) => eprintln!("[Termian] Unused host credentials were not removed: {error}"),
            }
            let _ = store.save(&vault);
        }
        if migrate && !vault.legacy_templates_imported {
            import_legacy_templates(&mut vault);
            let _ = store.save(&vault);
        }
        if migrate && !vault.legacy_history_imported {
            import_legacy_history(&mut vault, &logs_dir);
            let _ = store.save(&vault);
        }
        if migrate && vault.legacy_history_imported && !vault.legacy_bookmarks_imported {
            import_legacy_bookmarks(&mut vault);
            let _ = store.save(&vault);
        }
        // Logs older than 60 days are deleted at start (FR-L5).
        session_log::prune(&logs_dir, std::time::SystemTime::now(), session_log::RETENTION);
        let sftp = ui::sftp::SftpState::new(&store);
        let countries = termian_native::country::Countries::load(&store, vaults.selected());
        let tabs = Tabs::default();
        Self {
            desktops: Default::default(),
            protocol: None,
            protocol_focus: cx.focus_handle(),
            sftp_id: tabs.all()[1].id,
            tabs,
            recover_tabs: Default::default(),
            panel_width: ui::side_panel::WIDTH,
            panel_resize: false,
            transfer_tabs: Default::default(),
            vault,
            store,
            logs_dir,
            vaults,
            vault_picker: None,
            vault_error: None,
            log_read_pending: false,
            section: Section::Hosts,
            editor_motion: ui::motion::Tween::at(0.),
            editor_reveal: 0.,
            host_editor: None,
            host_save: None,
            host_rows: gpui::ListState::new(0, gpui::ListAlignment::Top, px(100.)),
            host_menu: None,
            host_pings: Default::default(),
            countries,
            key_editor: None,
            key_export: None,
            identity_editor: None,
            keychain_menu: None,
            group_editor: None,
            group_menu: None,
            snippet_package: None,
            snippet_editor: None,
            package_editor: None,
            snippet_menu: None,
            shell_history: None,
            known_menu: None,
            side_panel: None,
            panel_focus: cx.focus_handle(),
            assistant_width: 420.,
            offline_assistants: HashMap::new(),
            snippet_save_targets: true,
            launcher: Default::default(),
            logs_view: Default::default(),
            rules: Default::default(),
            vpn: Default::default(),
            vpn_focus: cx.focus_handle(),
            forward_focus: cx.focus_handle(),
            launcher_focus: cx.focus_handle(),
            palette: None,
            palette_focus: cx.focus_handle(),
            root_focus: cx.focus_handle(),
            editor_focus: cx.focus_handle().tab_stop(true),
            group: None,
            selected_host: None,
            tree_undo: Default::default(),
            tree_timer: None,
            folded_groups: Default::default(),
            workspaces: HashMap::new(),
            next_pane: 0,
            copied: None,
            split_into: None,
            tab_menu: None,
            pointer: Default::default(),
            candidates: HashMap::new(),
            candidates_key: Default::default(),
            query: String::new(),
            search_focus: cx.focus_handle().tab_stop(true),
            sftp,
            sftp_filter_focus: cx.focus_handle(),
            sftp_answer_focus: cx.focus_handle(),
            sftp_dialog_focus: cx.focus_handle(),
            cloud: Default::default(),
            privacy: Default::default(),
            app_menu: None,
            app_menu_focus: cx.focus_handle(),
            update: Default::default(),
            main_window: None,
            loaded_fonts: Default::default(),
            settings_window: None,
            cloud_focus: cx.focus_handle().tab_stop(true),
            list: Default::default(),
            cards_width: std::cell::Cell::new(1200.),
            list_focus: cx.focus_handle().tab_stop(true),
            tag_focus: cx.focus_handle().tab_stop(true),
            list_menu_focus: cx.focus_handle(),
        }
    }

    /// On a terminal tab, the window takes its colours from the terminal theme, as in legacy.
    pub(crate) fn chrome(&self, cx: &App) -> Option<theme::Chrome> {
        if !matches!(self.tabs.active().kind, TabKind::Session { .. }) {
            return None;
        }
        Some(self.focused_view(self.tabs.active().id)?.read(cx).chrome())
    }

    fn render_tab(&self, tab: &Tab, cx: &mut Context<Self>) -> Stateful<Div> {
        let id = tab.id;
        let active = id == self.tabs.active().id;
        let connecting = self.focused_view(id).is_some_and(|view| view.read(cx).is_connecting());
        let tab_text = if connecting { theme::CONNECTING_TEXT } else if active { theme::ACCENT } else { theme::TEXT };
        let tab_icon = if matches!(tab.kind, TabKind::Session { .. }) {
            let online = self.focused_view(id).is_some_and(|view| view.read(cx).accepts_input());
            div().size(px(6.)).flex_none().rounded_full()
                .bg(rgb(if online { 0x73d9af } else { theme::TEXT_MUTED }))
        } else {
            div().child(svg().path(icon("new_tab")).size(px(16.)).text_color(rgb(theme::ACCENT)))
        };
        let close = (tab.closable() && active).then(|| {
            div()
                .id(SharedString::from(format!("close-{id:?}")))
                .size(px(18.)).flex_none().flex().items_center().justify_center().rounded_sm()
                .menu_feedback(true)
                .child(svg().path(icon("close")).size(px(12.)).text_color(rgb(tab_text)))
                .on_click(cx.listener(move |shell, _, _, cx| {
                    cx.stop_propagation();
                    shell.close_terminal_tab(id, cx);
                    cx.notify();
                }))
        });
        let tab_bg = if connecting { theme::CONNECTING } else if active { theme::SURFACE_ACTIVE } else { theme::TITLE_BAR };
        div()
            .id(SharedString::from(format!("tab-{id:?}")))
            .h(px(32.)).min_w(px(64.)).overflow_hidden()
            .w(px(128.))
            .pl(px(10.)).pr(px(6.))
            .flex()
            .items_center()
            .gap(px(6.))
            .rounded(px(if active { 16. } else { 10. }))
            .text_size(px(12.))
            .font_weight(gpui::FontWeight::BOLD)
            .text_color(rgb(tab_text))
            .bg(rgb(tab_bg))
            .surface_feedback(tab_bg)
            .on_click(cx.listener(move |shell, _, window, cx| {
                shell.tabs.activate(id);
                if let Some(d) = shell.desktops.get(&id) { window.focus(&d.focus); }
                if let Some(view) = shell.focused_view(id) {
                    view.read(cx).focus(window);
                }
                cx.notify();
            }))
            .when(tab.closable(), |d| {
                d.on_drag(ui::workspace::TabDrag { tab: id, title: tab.title().to_owned() }, |drag, _, _, cx| cx.new(|_| drag.clone()))
                    .drag_over::<ui::workspace::TabDrag>(|s, _, _, _| s.border_1().border_color(rgb(theme::ACCENT)))
                    .on_drop(cx.listener(move |sh, drag: &ui::workspace::TabDrag, _, cx| {
                        sh.tabs.reorder(drag.tab, id);
                        cx.notify()
                    }))
                    .on_hover(|hovered, window, _| ui::workspace::set_window_movable(window, !*hovered))
                    .on_mouse_down(gpui::MouseButton::Middle, cx.listener(move |shell, _, _, cx| {
                        cx.stop_propagation();
                        shell.close_terminal_tab(id,cx);
                        cx.notify();
                    }))
                    .on_mouse_down(gpui::MouseButton::Right, cx.listener(move |shell, event: &gpui::MouseDownEvent, _, cx| {
                    shell.tab_menu = Some((id, event.position));
                    cx.notify();
                }))
            })
            .when(self.tabs.pinned(id), |d| d.child(svg().path(icon("bookmark_filled")).size(px(12.)).text_color(rgb(theme::ACCENT))))
            .child(tab_icon)
            .child(div().flex_1().min_w_0().truncate().child(SharedString::from(if matches!(tab.kind, TabKind::Launcher) { tr("New Tab").to_owned() } else { tab.title().to_owned() })))
            .children(close)
            // Legacy «Broadcast indicator» on a broadcasting tab.
            .when(self.is_broadcasting(id), |d| d.child(div().size(px(8.)).rounded_full().bg(rgb(theme::ERROR))))
            // Legacy workspace save dot on the selected tab: «Save template» / «Update template».
            .when_some(active.then(|| self.template_changes(id)).flatten(), |d, new| {
                let title: SharedString = if new { tr("Save template") } else { tr("Update template") }.into();
                d.child(
                    div()
                        .id(SharedString::from(format!("save-template-{id:?}")))
                        .group("save-template")
                        .size(px(20.))
                        .rounded_sm()
                        .icon_feedback()
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(div().size(px(8.)).rounded_full().bg(rgb(theme::TEXT_MUTED)).group_hover("save-template", |s| s.bg(ui::pointer::hover_on(theme::TEXT_MUTED))))
                        .tooltip(move |_, cx| cx.new(|_| ui::cloud::Tooltip(title.to_string())).into())
                        .on_click(cx.listener(move |shell, _, _, cx| {
                            cx.stop_propagation();
                            shell.save_tab_template(id, cx);
                        })),
                )
            })
    }
}

impl Shell {
    /// «Detect OS»: a saved host without a system gets the one its server reported.
    fn host_os_detected(&mut self, history: Option<u64>, os: &str) {
        let host = history.and_then(|h| self.vault.history.iter().find(|e| e.id == h)).and_then(|e| e.host);
        if let Some(host) = host.and_then(|id| self.vault.hosts.iter_mut().find(|h| h.id == id)).filter(|h| h.os.is_none()) {
            host.os = Some(os.to_owned());
            self.save_vault();
        }
    }

    /// Writes a session's end time into its Logs row, once; `true` then.
    fn session_ended(&mut self, history: Option<u64>) -> bool {
        if let Some(entry) = history.and_then(|h| self.vault.history_entry_mut(h)).filter(|e| e.disconnected_at.is_none()) {
            entry.disconnected_at = Some(now());
            self.save_vault();
            return true;
        }
        false
    }

    /// Adds a history entry with a fresh encrypted session log (FR-L1, FR-L2).
    fn record_session(&mut self, host: Option<HostId>, label: &str, subtitle: String, log_os: Option<String>) -> (u64, Option<session_log::SessionLog>) {
        let key = session_log::new_key();
        let name = session_log::new_name();
        let log = if self.vault.logs_disabled { None } else { session_log::SessionLog::start(&self.logs_dir, &name, key).ok() };
        let entry = HistoryEntry {
            host,
            connected_at: now(),
            label: label.to_owned(),
            connected: subtitle == "local" || subtitle == "serial",
            subtitle,
            device: session_log::device_name(),
            log_os,
            log: log.as_ref().map(|_| LogRef { name, key: base64::Engine::encode(&base64::engine::general_purpose::STANDARD, key) }),
            ..HistoryEntry::default()
        };
        let id = self.vault.record_connection(entry);
        self.save_vault();
        (id, log)
    }

    pub fn open_terminal(&mut self, title: String, session: session::Session, window: &mut Window, cx: &mut Context<Self>) {
        let (history, log) = self.record_session(None, &title, "local".into(), None);
        let settings = self.vault.terminal.clone();
        let macros = termian_native::terminal_macro::Archive::new(&self.store, self.vaults.selected(), None, None);
        let view = cx.new(|cx| TerminalView::new(session, &settings, window, cx).with_log(log).with_macro_archive(macros));
        self.add_terminal(title, view, Some(history), ui::workspace::Origin::Local, cx);
    }

    /// Opens an SSH tab that shows the connection screen until the shell is ready.
    pub fn open_ssh(&mut self, label: String, os: Option<String>, target: SshTarget, window: &mut Window, cx: &mut Context<Self>) {
        self.open_ssh_for(None, label, os, target, None, window, cx);
    }

    #[allow(clippy::too_many_arguments)]
    fn open_ssh_for(&mut self, host: Option<HostId>, label: String, os: Option<String>, mut target: SshTarget, startup: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        // Terminal settings, keeping what the host itself asks for.
        target.known_hosts = self.store.known_hosts_path();
        let host_options = std::mem::take(&mut target.options);
        target.options = session::SshOptions {
            vpn: host_options.vpn,
            gateway: host_options.gateway,
            tmux: host_options.tmux,
            env: host_options.env,
            agent_forwarding: host_options.agent_forwarding,
            charset: host_options.charset,
            route: host_options.route,
            ..session::SshOptions::from_vault(&self.vault)
        };
        // Legacy runs the detection only for saved hosts whose system is unknown.
        let unknown = host.and_then(|id| self.vault.hosts.iter().find(|h| h.id == id)).is_some_and(|h| h.os.is_none());
        target.options.detect_os = self.vault.terminal.detect_os && unknown;
        let subtitle = std::iter::once("ssh").chain(target.username.as_deref()).collect::<Vec<_>>().join(", ");
        let (history, log) = self.record_session(host, &label, subtitle, os.clone());
        let origin = match host {
            Some(host) => ui::workspace::Origin::Host(host),
            None => ui::workspace::Origin::Ssh { label: label.clone(), os: os.clone(), target: Box::new(target.clone()) },
        };
        let macros = termian_native::terminal_macro::Archive::new(
            &self.store, self.vaults.selected(), host,
            Some((&target.host, target.port, target.username.as_deref())),
        );
        let identities = termian_native::login::IdentityChoice::all(&self.vault);
        let auto = || self.countries.get(&target.host);
        let flag = host.and_then(|id| self.vault.host(id)).map_or_else(auto, |h| h.settings.card.flag(auto));
        let connection = Connection { label: label.clone(), os, flag, target, identities, saved_host: host.is_some() };
        // A host's own theme and Backspace (legacy host form).
        let saved = host.and_then(|id| self.vault.host(id));
        let mut settings = self.vault.terminal.clone();
        if let Some(theme) = saved.and_then(|h| h.settings.theme_name()).filter(|name| termian_native::terminal_settings::themes().iter().any(|t| t.name == *name)) {
            settings.color_scheme = theme.to_owned();
        }
        let ctrl_h = saved.is_some_and(|h| h.settings.ctrl_h_backspace);
        let view = cx.new(|cx| TerminalView::ssh(connection, &settings, window, cx).with_log(log).with_startup(startup).with_ctrl_h_backspace(ctrl_h).with_macro_archive(macros));
        view.update(cx,|v,_|v.draft_base=self.store.path().with_file_name("file-drafts").join(self.vaults.selected().to_string()));
        self.add_terminal(label, view, Some(history), origin, cx);
    }

    pub fn connect_host(&mut self, host: HostId, window: &mut Window, cx: &mut Context<Self>) {
        self.connect_host_with(host, None, window, cx);
    }

    /// Connects to a saved host; `startup` is typed once its shell is ready.
    pub fn connect_host_with(&mut self, host: HostId, startup: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.choose_route(&[host], window, cx, move |sh, route, w, cx| {
            sh.connect_host_via(host, startup, route, w, cx);
        });
    }

    fn connect_host_via(&mut self, host: HostId, startup: Option<String>, route: ui::vpn::Route, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.vault.host(host) else { return };
        if entry.settings.desktop.is_some() {
            let mut desktop = entry.clone();
            desktop.settings.vpn = route.tunnel(entry);
            self.open_desktop_tab(desktop, window, cx);
            return;
        }
        let target = route.ssh(entry, &self.vault);
        let startup = entry.settings.ssh_startup(&self.vault, startup);
        let (label, os) = (entry.display_label().to_owned(), entry.os.clone());
        self.open_ssh_for(Some(host), label, os, target, startup, window, cx);
    }

    /// Opens a session log read-only in a new tab (FR-L4).
    pub fn open_log(&mut self, history: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.vault.history.iter().find(|e| e.id == history) else { return };
        let Some(log) = &entry.log else { return };
        // A log missing here comes back from its own-cloud copy first, as in legacy.
        let file = self.logs_dir.join(session_log::file_name(&log.name));
        if !file.exists() {
            if let Some(cloud) = self.vault.cloud.as_ref().and_then(|c| c.validate().ok()) {
                let (logs_dir, log) = (self.logs_dir.clone(), log.clone());
                let requested = log.clone();
                let task = cx.background_spawn(async move { termian_native::log_backup::restore(&cloud, &logs_dir, &log) });
                cx.spawn_in(window, async move |this, cx| {
                    let restored = task.await;
                    let _ = this.update_in(cx, |shell, window, cx| {
                        if !shell.vault.history.iter().any(|entry| entry.id == history && entry.log.as_ref() == Some(&requested)) {
                            return;
                        }
                        if let Err(error) = &restored {
                            eprintln!("[Termian] Session log was not restored from the cloud: {error}");
                        }
                        if matches!(restored, Ok(true)) {
                            shell.open_log(history, window, cx);
                        } else {
                            shell.open_log_file(history, window, cx);
                        }
                    });
                })
                .detach();
                return;
            }
        }
        self.open_log_file(history, window, cx);
    }

    fn open_log_file(&mut self, history: u64, window: &mut Window, cx: &mut Context<Self>) {
        if self.log_read_pending { return; }
        let Some(entry) = self.vault.history.iter().find(|e| e.id == history) else { return };
        let Some(log) = entry.log.clone() else { return };
        let key: Option<[u8; 32]> = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, &log.key).ok().and_then(|k| k.try_into().ok());
        let (dir, name) = (self.logs_dir.clone(), log.name.clone());
        self.log_read_pending = true;
        let task = cx.background_spawn(async move {
            key.ok_or_else(|| session_log::UNREADABLE_LOG.to_string()).and_then(|key| session_log::read(&dir, &name, &key))
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |shell, window, cx| {
                shell.log_read_pending = false;
                if shell.privacy_locked() { return; }
                let Some(entry) = shell.vault.history.iter().find(|e| e.id == history && e.log.as_ref() == Some(&log)) else { return };
                let (data, note) = match result {
                    Ok((data, error)) => (data, error.map(|message| tr(message).to_owned())),
                    Err(error) => (Vec::new(), Some(tr(&error).to_owned())),
                };
                let title = session_log::log_tab_title(&entry.label, entry.connected_at);
                let view = cx.new(|cx| TerminalView::replay(data, note.as_deref(), &shell.vault.terminal, window, cx));
                shell.add_terminal(title, view, None, ui::workspace::Origin::None, cx);
            });
        }).detach();
    }

    /// «SERIAL» / «Open Serial Connection»: a tab with the legacy serial form.
    pub fn open_serial(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let settings = self.vault.terminal.clone();
        let view = cx.new(|cx| TerminalView::serial(&settings, window, cx));
        self.add_terminal(tr("Serial Port").into(), view, None, ui::workspace::Origin::None, cx);
    }

    pub fn open_local_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let terminal = &self.vault.terminal;
        match session::local_shell(terminal.local_shell.as_deref(), terminal.emulation(), 80, 24, terminal.shell_history_import) {
            Ok(session) => {
                let mut title = tr("Local Terminal").to_owned();
                if let Some(name) = session.local_vpn_name() {
                    title.push_str(&format!(" · VPN: {name}"));
                }
                self.open_terminal(title, session, window, cx);
            }
            Err(error) => self.vault_error = Some(termian_native::ui_format!("Could not start a local shell: {error}", "Не удалось запустить локальную оболочку: {error}", error = error)),
        }
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.tree_timer.is_none() {
            if let Some(delay) = self.tree_undo.expire() {
                self.tree_timer = Some(cx.spawn(async move |this, cx| {
                    let mut wait = delay;
                    loop {
                        cx.background_executor().timer(wait).await;
                        let next = this.update(cx, |sh, _| {
                            let next = sh.tree_undo.expire();
                            if next.is_none() {
                                sh.tree_timer = None;
                            }
                            next
                        });
                        let Ok(Some(delay)) = next else { break };
                        wait = delay;
                    }
                }));
            }
        }

        ui::appearance::apply(&self.vault.terminal.appearance, cx);
        self.update_desktop_focus(window, cx);
        if self.privacy_locked() {
            return self.render_privacy(window, cx);
        }
        if matches!(self.tabs.active().kind, TabKind::Sftp | TabKind::Transfer(_)) {
            self.select_sftp(self.tabs.active().id);
        }
        if self.desktop_fullscreen(window) {
            return self.render_desktop(window, cx);
        }
        let wide = window.viewport_size().width > px(930.);
        let tabs: Vec<_> = self.tabs.all().iter().filter(|tab| tab.closable()).map(|tab| self.render_tab(tab, cx)).collect();
        self.offline_assistants.retain(|(id, _), _| self.tabs.all().iter().any(|tab| tab.id == *id));
        let assistant = self.assistant_open(cx);
        let content = match self.tabs.active().kind {
            TabKind::Vaults => self.render_vaults(window, cx),
            TabKind::Sftp | TabKind::Transfer(_) => ui::motion::page(self.render_sftp(window, cx), "sftp-enter"),
            TabKind::Desktop(_) => self.render_desktop(window, cx),
            TabKind::Session { .. } => {
                let tab = self.tabs.active().id;
                div().size_full().flex().flex_col()
                    .child(self.render_session_header(tab, cx))
                    .child(div().flex_1().min_h_0().flex().px(px(10.)).pb(px(10.))
                        .child(div().flex_1().min_w_0().h_full().child(self.render_workspace(tab, window, cx)))
                        .when(!assistant, |d| d.children(self.render_side_panel(window, cx)))).into_any_element()
            }
            TabKind::Launcher => ui::motion::page(
                div().size_full().child(self.render_launcher(window, cx)),
                SharedString::from(format!("launcher-enter-{:?}", self.tabs.active().id)),
            ),
        };

        div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .font_family(theme::UI_FONT)
            .text_size(px(14.))
            .text_color(rgb(theme::TEXT))
            .bg(rgb(theme::BACKGROUND))
            .children(ui::appearance::wallpaper(0))
            .child(
                div()
                    .h(px(theme::HEADER))
                    .flex_none()
                    .pl(px(WINDOW_CONTROLS_INSET))
                    .pr_3()
                    .flex()
                    .items_center()
                    .gap_1()
                    .bg(rgb(theme::TITLE_BAR))
                    .child(self.render_app_menu_button(cx))
                    .when(matches!(self.tabs.active().kind, TabKind::Session { .. }),
                        |d| d.child(self.render_side_panel_button(cx)))
                    .when_some(self.recover_tabs.iter().max_by_key(|(_,r)|r.4).map(|(&id,_)|id),|d,id|d.child(ui::dialog::button("undo-tab",tr("Restore SSH"),ui::dialog::Kind::Regular,false)
                        .on_click(cx.listener(move|sh,_,window,cx|{
                            if let Some((tab,index,pinned,w,_))=sh.recover_tabs.remove(&id){
                                sh.tabs.restore(tab,index,pinned);
                                if let Some(view)=w.focused_view(){view.read(cx).focus(window);}
                                sh.workspaces.insert(id,w);cx.notify();
                            }
                        }))))
                    .child(div().id("session-tabs").flex().min_w_0().gap(px(3.)).overflow_x_scroll().children(tabs))
                    .child(
                        div()
                            .id("new-tab")
                            .size(px(30.))
                            .flex().items_center().justify_center().rounded_md()
                            .icon_feedback()
                            .child(svg().path(icon("plus")).size(px(14.)).text_color(rgb(theme::TEXT_MUTED)))
                            .on_click(cx.listener(|shell, _, window, cx| {
                                shell.tabs.open(TabKind::Launcher);
                                window.focus(&shell.launcher_focus);
                                cx.notify();
                            })),
                    )
                    .child(div().flex_1())
                    .when(wide, |d| d.child(div().id("find-command").h(px(30.)).px_3().flex_none().flex().gap_2().items_center().text_size(px(12.))
                        .rounded(px(14.)).bg(rgb(theme::INPUT)).surface_feedback(theme::INPUT)
                        .child(svg().path(icon("search")).size(px(16.)).text_color(rgb(theme::TEXT_MUTED)))
                        .child(self.vault.shortcuts.current_scheme().as_ref().and_then(|(_, scheme)| scheme.shortcut("commandPalette")).map(|key| termian_native::shortcuts::display(key).join(" ")).unwrap_or_else(|| tr("Search").to_owned()))
                        .on_click(cx.listener(|shell, _, window, cx| shell.open_palette(String::new(), window, cx)))))
                    .when(matches!(self.tabs.active().kind, TabKind::Vaults) && self.section != Section::Hosts, |d| d.child(self.vault_picker_button(cx)))
                    .child(self.render_privacy_button(cx))
                    .children(self.render_cloud_button(cx))
                    .child(self.render_assistant_button(wide, cx)),
            )
            .child(div().id("main-content").flex_1().min_h_0().relative().flex()
                .child(self.render_sidebar(window, cx))
                .child(div().flex_1().min_w_0().h_full().relative().child(content))
                .when(assistant, |d| d.child(self.render_assistant_panel(window, cx)))
                .when(self.copied.is_some(), |d| d.child(ui::motion::toast(
                    div().absolute().right(px(12.)).top(px(12.)).px_3().py_1()
                        .rounded_md().bg(rgb(theme::SURFACE))
                        .text_size(px(12.)).text_color(rgb(theme::TEXT))
                        .child(tr("Copied!")),
                ))))
            .when(matches!(self.tabs.active().kind, TabKind::Sftp|TabKind::Transfer(_)), |d| d.children(self.render_sftp_overlay(window, cx)))
            .when(matches!(self.tabs.active().kind, TabKind::Vaults), |d| {
                d.children(self.render_host_menu(window, cx)).children(self.render_group_menu(window, cx))
                    .when(self.section == Section::Hosts, |d| d.children(self.render_host_editor(window, cx)))
            })
            .key_context("MainWindow")
            .on_mouse_move(cx.listener(|sh,e:&gpui::MouseMoveEvent,w,cx|if sh.panel_resize{
                if e.dragging() {
                    let width = f32::from(w.viewport_size().width - e.position.x);
                    if sh.assistant_open(cx) {
                        sh.assistant_width = width.clamp(340., 700.);
                    } else {
                        sh.panel_width = width.clamp(260., 700.);
                    }
                    cx.notify();
                } else {
                    sh.panel_resize = false;
                }
            }))
            .on_mouse_up(gpui::MouseButton::Left, cx.listener(|sh, _, _, _| sh.panel_resize = false))
            .track_focus(&self.root_focus)
            .tab_group()
            .capture_key_down(cx.listener(|shell, event: &gpui::KeyDownEvent, window, cx| {
                let key = &event.keystroke;
                if key.key == "z"
                    && !key.modifiers.shift
                    && !key.modifiers.alt
                    && !event.is_held
                    && (key.modifiers.control || key.modifiers.platform)
                    && !shell.panel_focus.is_focused(window)
                    && shell.protocol.is_none()
                    && !shell.vpn_focus.is_focused(window)
                    && shell.vault_picker.is_none()
                    && matches!(shell.tabs.active().kind, TabKind::Vaults)
                    && shell.section == Section::Hosts
                    && shell.host_editor.is_none()
                    && shell.group_editor.is_none()
                    && !shell.search_focus.is_focused(window)
                    && shell.tree_undo.restore(&mut shell.vault)
                {
                    shell.host_menu = None;
                    shell.group_menu = None;
                    shell.save_tree();
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .on_key_down(cx.listener(|shell, event: &gpui::KeyDownEvent, window, cx| {
                let scope = shell.cloud_keyboard_scope();
                ui::keyboard::tab(event, window, cx, scope);
            }))
            // A tab hovered made the window unmovable; a released drag ends that.
            .capture_any_mouse_up(|_, window, _| ui::workspace::set_window_movable(window, true))
            .children(self.render_palette(window, cx))
            .children(self.render_tab_menu(window, cx))
            .children(self.protocol_dialog(window, cx))
            .children(self.vpn_dialog(window, cx))
            .children(self.render_update_notice(cx))
            .children(self.render_app_menu(cx))
            .children(self.render_cloud(window, cx))
            .children(self.render_vault_picker(window, cx))
            .on_action(cx.listener(|shell, _: &ui::palette::OpenPalette, window, cx| shell.open_palette(String::new(), window, cx)))
            .map(|root| self.on_shortcut_actions(root, cx))
            .into_any_element()
    }
}

fn main() {
    if let Some(mode @ ("--vpn-ping" | "--vpn-connect")) = std::env::args_os().nth(1).as_deref().and_then(|s| s.to_str()) {
        match termian_native::vpn::terminal::command(mode) {
            Ok(true) => return,
            Ok(false) => std::process::exit(1),
            Err(error) => {
                eprintln!("VPN: {error}");
                std::process::exit(1);
            }
        }
    }
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--mcp-server")) {
        if termian_native::assistant::share::run().is_err() {
            std::process::exit(1);
        }
        return;
    }
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--file-clients")) {
        file_client_window::run();
        return;
    }
    if std::env::args_os().nth(1).as_deref()==Some(std::ffi::OsStr::new("--local-servers")){local_server_window::run();return;}

    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--network-diagnostics")) {
        network_diagnostics::run();
        return;
    }
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--code-editor")) {
        code_editor::run();
        return;
    }
    Application::new().with_assets(Assets).run(|cx: &mut App| {
        cx.on_app_quit(|_| {
            #[cfg(windows)]
            if let Err(error) = termian_native::updater::apply_pending_exe(false) {
                eprintln!("[Termian] {error}");
            }
            termian_native::vpn::shutdown();
            async {}
        }).detach();
        let fonts = [
            include_bytes!("../assets/fonts/Manrope-650.ttf").as_slice(),
            include_bytes!("../assets/fonts/Manrope-800.ttf").as_slice(),
        ];
        if let Err(error) = cx.text_system().add_fonts(fonts.into_iter().map(std::borrow::Cow::Borrowed).collect()) {
            eprintln!("[Termian] Interface font could not be loaded: {error}");
        }
        let bounds = Bounds::centered(None, size(px(420.), px(220.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions { title: Some("Termian".into()), ..Default::default() }),
                is_resizable: false,
                ..Default::default()
            },
            |window, cx| {
                #[cfg(windows)]
                ui::assets::set_window_icon(window);
                cx.new(|cx| {
                    let mut startup = VaultStartup::default();
                    startup.open(window, cx);
                    startup
                })
            },
        ).expect("failed to open the vault window");
        cx.activate(true);
    });
}

#[derive(Default)]
struct VaultStartup {
    opening: bool,
    error: Option<String>,
}

impl VaultStartup {
    fn open(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.opening {
            return;
        }
        self.opening = true;
        self.error = None;
        let task = cx.background_spawn(async { open_vault() });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = cx.update(|window, cx| match result {
                Ok((vaults, store, vault)) => {
                    open_main_window(vaults, store, vault, cx);
                    window.remove_window();
                }
                Err(error) => {
                    let _ = this.update(cx, |startup, cx| {
                        startup.opening = false;
                        startup.error = Some(error);
                        cx.notify();
                    });
                }
            });
        }).detach();
        cx.notify();
    }
}

impl Render for VaultStartup {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full().flex().flex_col().justify_center().items_center().gap_3().px_6()
            .font_family(theme::UI_FONT).bg(rgb(theme::BACKGROUND)).text_color(rgb(theme::TEXT))
            .child(div().text_lg().child(if self.opening { tr("Opening vault…") } else { tr("Vault locked") }))
            .children(self.error.as_ref().map(|error| div().text_sm().child(error.clone())))
            .when(!self.opening, |view| view.child(
                ui::dialog::button("retry-vault", tr("Try Again"), ui::dialog::Kind::Regular, false)
                    .on_click(cx.listener(|startup, _, window, cx| startup.open(window, cx))),
            ))
    }
}

fn init_main(shell: &gpui::Entity<Shell>, window: &mut Window, cx: &mut App) {
    let focus = shell.update(cx, |shell, cx| {
        shell.main_window = window.window_handle().downcast().map(MainWindow);
        cx.on_release(|shell, _| shell.flush_host_save()).detach();
        cx.on_app_quit(|shell, _| {
            shell.flush_host_save();
            shell.sftp.actions.edits.discard_all();
            async {}
        }).detach();
        shell.install_privacy(window, cx);
        shell.watch_vpn(cx);
        shell.start_cloud(cx);
        shell.start_updates(cx);
        shell.load_terminal_font(cx);
        shell.root_focus.clone()
    });
    window.focus(&focus);
}

fn open_main_window(vaults: VaultSet, store: Store, vault: Vault, cx: &mut App) {
    let bounds = Bounds::centered(None, size(px(1440.), px(860.)), cx);
    let main = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: None,
                appears_transparent: cfg!(target_os = "macos"),
                traffic_light_position: Some(gpui::point(px(14.), px(18.))),
            }),
            ..Default::default()
        },
        |window, cx| {
            #[cfg(windows)]
            ui::assets::set_window_icon(window);
            let shell = cx.new(|cx| Shell::new(vaults, store, vault, cx));
            init_main(&shell, window, cx);
            cx.new(|_| VaultWindow { active: shell, parked: HashMap::new() })
        },
    )
    .expect("failed to open the main window");
    let main = MainWindow(main);
    main.update(cx, |shell, _, _| shell.main_window = Some(main));
    ui::settings::install_actions(main, cx);
    if let Ok(settings) = main.0.read(cx).map(|root| root.active.read(cx).vault.shortcuts.clone()) {
        ui::shortcut_actions::bind(&settings, cx);
    }
    cx.activate(true);
}
