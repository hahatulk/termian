//! SFTP tab: two file panels side by side. The left one is the local disk;
//! the right one shows a remote host once connected.

use termian_native::language::text as tr;
use futures::StreamExt;
use std::path::Path;
use crate::ui::appearance::rgb;
use gpui::{
    div, prelude::*, px, svg, ClickEvent, Context, Div, ExternalPaths, KeyDownEvent, MouseButton, MouseDownEvent, SharedString,
    Stateful, Window,
};
use termian_native::files::{crumbs, join, Entry, Panel, SortKey};
use termian_native::login::{Answer, HostKeyDecision, LoginEvent, LoginState};
use termian_native::remote_fs::{RemoteEvent, RemoteFs};
use termian_native::session::SshTarget;
use termian_native::sftp_queue::Endpoint;
use termian_native::store::Store;
use termian_native::theme;
use termian_native::vault::{GroupId, HostId};

use super::assets::icon;
use super::hosts::{breadcrumb_row, os_tile_sized, section_title};
use super::login_view::{self, LoginActions, LoginTarget};
use super::sftp_actions::{Actions, DraggedRows, MenuKind};
use super::text_input::{self, Mode};
use super::pointer::PointerFeedback;
use crate::Shell;

pub const FOLDER: u32 = 0xdcc89f;
const HIDDEN_TEXT: u32 = 0xbac0cf;
const COLUMNS: [(SortKey, &str, f32); 4] =
    [(SortKey::Name, "Name", 0.), (SortKey::Modified, "Date Modified", 175.), (SortKey::Size, "Size", 115.), (SortKey::Kind, "Kind", 115.)];

/// Which panel: each one shows the local disk or a host.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Side {
    Left,
    Right,
}

impl Side {
    fn key(self) -> &'static str {
        match self {
            Side::Left => "left",
            Side::Right => "right",
        }
    }

    fn index(self) -> usize {
        match self {
            Side::Left => 0,
            Side::Right => 1,
        }
    }

    pub fn other(self) -> Side {
        match self {
            Side::Left => Side::Right,
            Side::Right => Side::Left,
        }
    }
}

/// Where a host panel is in its lifecycle.
pub enum RemoteState {
    Idle,
    /// Choosing a saved host, or typing `user@host` to connect directly.
    Picking { query: String, group: Option<GroupId> },
    /// Logging in: the connection screen.
    Connecting(LoginState),
    Connected { panel: Panel, error: Option<String> },
    Failed(String),
}

pub struct Remote {
    host_id: Option<HostId>,
    pub label: String,
    os: Option<String>,
    target: SshTarget,
    pub endpoint: Option<Endpoint>,
    pub connection: RemoteFs,
}

/// One panel: the local disk (the left one by default) or a host.
pub struct PanelSide {
    /// Shows a host (or is choosing / connecting to one) rather than the disk.
    pub host: bool,
    pub local: Panel,
    pub local_error: Option<String>,
    pub remote: Option<Remote>,
    pub state: RemoteState,
    /// Bumped on every connect; events from older connections are ignored.
    generation: u64,
    resume: Option<String>,
    retries: u8,
}

impl PanelSide {
    fn new(host: bool) -> Self {
        let home = dirs::home_dir().map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|| "/".into());
        let mut side = Self {
            host,
            local: Panel::new(&home),
            local_error: None,
            remote: None,
            state: RemoteState::Idle,
            generation: 0,
            resume: None,
            retries: 0,
        };
        side.reload_local();
        side
    }

    fn navigate_local(&mut self, path: String) {
        if !Path::new(&path).is_absolute() {
            self.local_error = Some(tr("Enter a full folder path").to_owned());
            return;
        }
        match termian_native::files::list_local(&path) {
            Ok(entries) => {
                self.local.navigate(path);
                self.local.set_entries(entries);
                self.local_error = None;
            }
            Err(error) => self.local_error = Some(error),
        }
    }

    fn reload_local(&mut self) {
        match termian_native::files::list_local(&self.local.path) {
            Ok(entries) => {
                self.local.set_entries(entries);
                self.local_error = None;
            }
            Err(error) => {
                self.local.set_entries(Vec::new());
                self.local_error = Some(error);
            }
        }
    }
}

pub struct SftpState {
    sides: [PanelSide; 2],
    pub filtering: Option<Side>,
    address: Option<(Side, String)>,
    pub actions: Actions,
}

impl SftpState {
    pub(super) fn assistant_archive(&self, store: &Store, vault: uuid::Uuid) -> Option<termian_native::assistant::archive::Archive> {
        use termian_native::assistant::archive::Archive;
        [Side::Left, Side::Right].into_iter().filter(|&side| self.is_ready(side)).filter_map(|side| {
            let remote = self.remote(side)?;
            let target = &remote.target;
            let ssh = remote.host_id.is_none().then_some((target.host.as_str(), target.port, target.username.as_deref()));
            Some(Archive::new(store, vault, remote.host_id, ssh))
        }).reduce(Archive::pair)
    }

    pub(super) fn channels_for(&self, host: &termian_native::vault::Host, target: &SshTarget) -> Option<termian_native::session::Channels> {
        [Side::Left, Side::Right].into_iter().find_map(|side| {
            let r = self.remote(side)?;
            (self.is_ready(side)
                && r.target.host == target.host
                && r.target.port == target.port
                && r.target.username == target.username
                && r.host_id == Some(host.id)
                && r.target.options.vpn == target.options.vpn
                && r.target.options.gateway == target.options.gateway
                && r.target.options.route == target.options.route)
                .then(|| r.connection.channels())
        })
    }
    /// The disk on the left, a host on the right, as legacy opens the tab.
    pub fn new(store: &Store) -> Self {
        Self { sides: [PanelSide::new(false), PanelSide::new(true)], filtering: None, address: None, actions: Actions::new(store) }
    }

    pub fn side(&self, side: Side) -> &PanelSide {
        &self.sides[side.index()]
    }

    pub fn side_mut(&mut self, side: Side) -> &mut PanelSide {
        &mut self.sides[side.index()]
    }

    /// The host connection of a side, when it shows a host.
    pub fn remote(&self, side: Side) -> Option<&Remote> {
        self.side(side).remote.as_ref().filter(|_| self.side(side).host)
    }

    pub fn remote_mut(&mut self, side: Side) -> Option<&mut Remote> {
        let s = self.side_mut(side);
        if s.host {
            s.remote.as_mut()
        } else {
            None
        }
    }

    /// The side lists files: the disk, or a connected host.
    pub fn is_ready(&self, side: Side) -> bool {
        self.panel(side).is_some()
    }
    pub(super) fn has_host(&self, entry: &termian_native::vault::Host) -> bool {
        [Side::Left, Side::Right]
            .into_iter()
            .any(|side| self.is_ready(side) && self.remote(side).is_some_and(|r| r.host_id == Some(entry.id)))
    }

    pub fn is_host(&self, side: Side) -> bool {
        self.side(side).host
    }

    pub fn panel(&self, side: Side) -> Option<&Panel> {
        let s = self.side(side);
        if !s.host {
            return Some(&s.local);
        }
        match &s.state {
            RemoteState::Connected { panel, .. } => Some(panel),
            _ => None,
        }
    }

    pub fn panel_mut(&mut self, side: Side) -> Option<&mut Panel> {
        let s = self.side_mut(side);
        if !s.host {
            return Some(&mut s.local);
        }
        match &mut s.state {
            RemoteState::Connected { panel, .. } => Some(panel),
            _ => None,
        }
    }

    /// Opens a folder (or `..`) in a panel.
    fn open(&mut self, side: Side, name: &str) {
        if !self.is_host(side) {
            let panel = &self.side(side).local;
            let path = Path::new(&panel.path);
            let target = if name == ".." {
                path.parent().map(Path::to_owned)
            } else {
                panel.entry(name).filter(|e| e.is_dir).map(|_| path.join(name))
            };
            if let Some(target) = target {
                self.address = None;
                self.side_mut(side).navigate_local(target.to_string_lossy().into_owned());
            }
            return;
        }
        let Some(panel) = self.panel_mut(side) else { return };
        if name == ".." {
            panel.up();
        } else if panel.entry(name).is_some_and(|e| e.is_dir) {
            let path = join(&panel.path, name);
            panel.navigate(path);
        } else {
            return;
        }
        self.reload(side);
    }

    pub fn reload(&mut self, side: Side) {
        self.address = None;
        let s = self.side_mut(side);
        if !s.host {
            s.reload_local();
        } else if let (Some(remote), RemoteState::Connected { panel, .. }) = (&s.remote, &s.state) {
            remote.connection.list(&panel.path);
        }
    }

    /// Transfers and pending copies that use a side's connection die with it.
    fn forget_remote_work(&mut self, side: Side) {
        self.forget_side(side);
    }

    fn handle(&mut self, side: Side, event: RemoteEvent) {
        let s = self.side_mut(side);
        if let RemoteEvent::Closed(Some(reason)) | RemoteEvent::Listed { result: Err(reason), .. } | RemoteEvent::Changed(Err(reason))
            | RemoteEvent::Transfer { event: termian_native::transfer::TransferEvent::Failed { error: reason, .. }
                | termian_native::transfer::TransferEvent::CommitFailed { error: reason }, .. } = &event {
            crate::network_diagnostics::record("SFTP", reason);
        }
        match (event, &mut s.state) {
            (RemoteEvent::Login(event), RemoteState::Connecting(login)) => login.apply(event),
            (RemoteEvent::Closed(reason), RemoteState::Connecting(login)) => {
                // Keep the screen (and the target) so the user can read why and retry.
                login.fail(reason.unwrap_or_else(|| tr("The connection was closed.").into()));
            }
            (RemoteEvent::Connected { home, username }, _) => {
                if let Some(remote) = &mut s.remote {
                    remote.endpoint = Some(Endpoint { host: remote.target.host.clone(), port: remote.target.port, username });
                }
                s.retries = 0;
                s.state = RemoteState::Connected { panel: Panel::new(&s.resume.take().unwrap_or(home)), error: None };
                self.reload(side);
            }
            (RemoteEvent::Listed { path, result }, RemoteState::Connected { panel, error }) if path == panel.path => match result {
                Ok(entries) => {
                    panel.set_entries(entries);
                    *error = None;
                }
                Err(message) => {
                    panel.set_entries(Vec::new());
                    *error = Some(message);
                }
            },
            (RemoteEvent::Transfer { id, event }, _) => self.on_transfer(side, id, event),
            (RemoteEvent::Changed(result), _) => self.on_remote_changed(side, result),
            (RemoteEvent::Closed(reason), _) => {
                self.forget_remote_work(side);
                let s = self.side_mut(side);
                s.remote = None;
                s.state = match reason {
                    Some(reason) => RemoteState::Failed(reason),
                    None => RemoteState::Idle,
                };
            }
            _ => {}
        }
    }
}

fn nav_button(id: String, label: &str, forward: bool, enabled: bool) -> Stateful<Div> {
    let arrow = svg().path(icon("sftp_arrow")).size(px(16.))
        .text_color(rgb(if enabled { theme::TEXT } else { theme::TEXT_MUTED }));
    let arrow = if forward { arrow.with_transformation(gpui::Transformation::rotate(gpui::percentage(0.5))) } else { arrow };
    let label = label.to_owned();
    div()
        .id(SharedString::from(id))
        .size(px(30.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(12.))
        .when(enabled, |d| d.icon_feedback().tooltip(move |_, cx| cx.new(|_| super::cloud::Tooltip(label.clone())).into()))
        .when(!enabled, |d| d.opacity(0.5))
        .child(arrow)
}

fn path_separator() -> impl IntoElement {
    svg().path(icon("sftp_chevron")).size(px(11.)).flex_none().text_color(rgb(theme::TEXT_MUTED))
}

fn folder_icon(size: f32, hidden: bool) -> Div {
    div().relative().size(px(size)).flex_none()
        .child(svg().path(icon("folder")).size(px(size)).text_color(rgb(if hidden { 0x799cb4 } else { FOLDER })))
        .when(hidden, |d| d.child(
            div().absolute().bottom(px(-1.)).right(px(-1.)).size(px(12.))
                .flex().items_center().justify_center().rounded_full().bg(rgb(theme::TITLE_BAR))
                .child(svg().path(icon("sftp_eye_off")).size(px(10.)).text_color(rgb(theme::TEXT))),
        ))
}

pub(super) fn entry_icon(entry: &Entry) -> gpui::AnyElement {
    if !entry.is_link && entry.is_dir {
        return folder_icon(18., entry.is_hidden()).into_any_element();
    }
    let (name, color) = if entry.is_link {
        ("link", FOLDER)
    } else {
        ("file", if entry.is_hidden() { HIDDEN_TEXT } else { super::hosts::icon_color("file") })
    };
    svg().path(icon(name)).size(px(18.)).flex_none().text_color(rgb(color)).into_any_element()
}

fn button(id: &str, label: &str, primary: bool) -> Stateful<Div> {
    div()
        .id(SharedString::from(id.to_owned()))
        .px_4()
        .h(px(36.))
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(rgb(if primary { theme::ON_ACCENT } else { theme::TEXT }))
        .bg(rgb(if primary { theme::ACCENT } else { theme::SURFACE }))
        .surface_feedback(if primary { theme::ACCENT } else { theme::SURFACE })
        .child(label.to_owned())
}

/// Centered column used by every non-listing state of the remote side.
fn centered() -> Div {
    div().h_full().flex().flex_col().items_center().justify_center().gap_3().px_3()
}

impl Shell {
    pub fn render_sftp(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let panels = self.render_panels(window, cx);
        div()
            .size_full()
            .flex()
            .flex_col()
            .p(px(12.))
            .gap_2()
            .child(
                div()
                    .h(px(40.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(svg().path(icon("open_folder")).size(px(27.)).text_color(rgb(FOLDER)))
                    .child(div().text_size(px(25.)).font_weight(gpui::FontWeight::EXTRA_BOLD).child("SFTP"))
                    .child(super::dialog::button("new-transfer", "+ SFTP", super::dialog::Kind::Regular, false).on_click(cx.listener(
                        |sh, _, _, cx| {
                            sh.new_transfer("SFTP".into());
                            cx.notify()
                        },
                    ))),
            )
            .child(panels.flex_1().min_h_0())
            .when(!self.sftp.actions.message.is_empty(), |d| d.child(div().text_xs().truncate().child(self.sftp.actions.message.clone())))
            .children(self.render_edits_bar(cx))
            .children(self.render_transfer_bar(cx))
    }

    fn render_side(&self, side: Side, window: &Window, cx: &mut Context<Self>) -> Div {
        let s = self.sftp.side(side);
        if !s.host {
            return self.render_panel(side, &s.local, s.local_error.as_deref(), window, cx);
        }
        match &s.state {
            RemoteState::Connected { panel, error } => self.render_panel(side, panel, error.as_deref(), window, cx),
            RemoteState::Idle => self.render_connect_placeholder(side, None, cx),
            RemoteState::Failed(reason) => self.render_connect_placeholder(side, Some(reason), cx),
            RemoteState::Picking { query, group } => self.render_host_picker(side, query, *group, window, cx),
            RemoteState::Connecting(login) => self.render_sftp_login(side, login, window, cx),
        }
    }

    fn render_panels(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        div()
            .w_full()
            .flex()
            .gap_2()
            .children([Side::Left, Side::Right].map(|side| {
                div().flex_1().min_w_0().h_full().rounded(px(7.)).overflow_hidden()
                    .when(side == Side::Left, |d| d.rounded_tl(px(28.)))
                    .when(side == Side::Right, |d| d.rounded_tr(px(28.)))
                    .bg(rgb(if self.sftp.is_host(side) { theme::CONNECTING } else { theme::SURFACE }))
                    .child(self.render_side(side, window, cx))
            }))
    }

    pub(crate) fn select_sftp(&mut self, id: termian_native::tabs::TabId) {
        if let Some(state) = self.transfer_tabs.remove(&id) {
            self.transfer_tabs.insert(self.sftp_id, std::mem::replace(&mut self.sftp, state));
            self.sftp_id = id;
        }
    }
    fn new_transfer(&mut self, label: String) {
        let tab = self.tabs.open(termian_native::tabs::TabKind::Transfer(label));
        let mut state = SftpState::new(&self.store);
        if let Some(q) = &mut state.actions.queue {
            q.start_tab();
        }
        self.transfer_tabs.insert(tab, state);
        self.select_sftp(tab);
    }
    /// "Connect with SFTP" from a host card: the SFTP tab, the right panel on that host.
    pub fn open_sftp_for(&mut self, host: HostId, window: &mut Window, cx: &mut Context<Self>) {
        self.choose_route(&[host], window, cx, move |sh, route, w, cx| {
            let Some(entry) = sh.vault.host(host) else { return };
            sh.new_transfer(format!("SFTP · {}", entry.display_label()));
            sh.sftp_via(Side::Right, host, route, w, cx);
            cx.notify();
        });
    }

    pub(crate) fn connect_sftp(&mut self, side: Side, host: HostId, window: &mut Window, cx: &mut Context<Self>) {
        self.choose_route(&[host], window, cx, move |sh, route, w, cx| sh.sftp_via(side, host, route, w, cx));
    }

    fn sftp_via(&mut self, side: Side, host: HostId, route: super::vpn::Route, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.vault.host(host).filter(|h| h.settings.desktop.is_none()) else { return };
        let target = route.ssh(entry, &self.vault);
        let (label, os) = (entry.display_label().to_owned(), entry.os.clone());
        self.connect_sftp_target(side, Some(host), label, os, target, window, cx);
    }

    pub(super) fn connect_sftp_target(
        &mut self,
        side: Side,
        host_id: Option<HostId>,
        label: String,
        os: Option<String>,
        mut target: SshTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.sftp.side(side).remote.is_some() {
            self.sftp.forget_remote_work(side);
        }
        target.known_hosts = self.store.known_hosts_path();
        target.options = termian_native::session::SshOptions {
            vpn: target.options.vpn,
            gateway: target.options.gateway,
            route: target.options.route,
            ..termian_native::session::SshOptions::from_vault(&self.vault)
        };
        let mut connection = RemoteFs::connect(target.clone());
        let panel = self.sftp.side_mut(side);
        panel.generation += 1;
        let generation = panel.generation;
        let owner = self.sftp_id;
        if let Some(mut events) = connection.take_events() {
            cx.spawn_in(window, async move |this, cx| {
                while let Some(event) = events.next().await {
                    let asks_text = matches!(event, RemoteEvent::Login(LoginEvent::Prompt { .. }));
                    let alive = this.update_in(cx, |shell, window, cx| {
                        let previous=shell.sftp_id;
                        shell.select_sftp(owner);
                        if shell.sftp_id!=owner || shell.sftp.side(side).generation != generation {
                            shell.select_sftp(previous);
                            return;
                        }
                        let s=shell.sftp.side(side);
                        let lost=shell.sftp.is_ready(side) || (s.retries>0 && s.retries<6 && matches!(&s.state, RemoteState::Connecting(login) if login.stage==termian_native::login::Stage::Connecting && login.question.is_none()));
                        if matches!(event,RemoteEvent::Closed(_)) && shell.vault.terminal.autoreconnect && lost {
                            shell.retry_sftp_after_loss(side,window,cx);
                        }else {match event {
                            RemoteEvent::Names { request, result } => shell.on_names(request, result, window, cx),
                            event => shell.sftp.handle(side, event),
                        }
                        }
                        shell.select_sftp(previous);
                        if asks_text && shell.tabs.active().id==owner {window.focus(&shell.sftp_answer_focus);}
                        cx.notify();
                    });
                    if alive.is_err() {
                        break;
                    }
                }
            })
            .detach();
        }
        let panel = self.sftp.side_mut(side);
        panel.host = true;
        panel.remote = Some(Remote { host_id, label, os, target, endpoint: None, connection });
        panel.state = RemoteState::Connecting(LoginState::default());
    }

    /// Closes a side's connection: the left panel goes back to the disk,
    /// the right one to «Connect to host».
    fn retry_sftp_after_loss(&mut self, side: Side, window: &mut Window, cx: &mut Context<Self>) {
        let Some(remote) = self.sftp.remote(side) else { return };
        let (host_id, label, os, target) = (remote.host_id, remote.label.clone(), remote.os.clone(), remote.target.clone());
        let path = self.sftp.panel(side).map(|p| p.path.clone()).or_else(|| self.sftp.side(side).resume.clone());
        let count = self.sftp.side(side).retries + 1;
        self.disconnect_sftp(side);
        let owner = self.sftp_id;
        let s = self.sftp.side_mut(side);
        let generation = s.generation;
        s.host = true;
        s.state = RemoteState::Failed(tr("Reconnecting…").into());
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_secs(2)).await;
            let _ = this.update_in(cx, |sh, w, cx| {
                let previous = sh.sftp_id;
                sh.select_sftp(owner);
                if sh.sftp_id == owner
                    && sh.sftp.side(side).generation == generation
                    && matches!(sh.sftp.side(side).state, RemoteState::Failed(_))
                {
                    sh.sftp.side_mut(side).resume = path;
                    sh.sftp.side_mut(side).retries = count;
                    sh.connect_sftp_target(side, host_id, label, os, target, w, cx);
                }
                sh.select_sftp(previous);
                cx.notify();
            });
        }).detach();
    }
    pub(super) fn disconnect_sftp(&mut self, side: Side) {
        self.sftp.forget_remote_work(side);
        let panel = self.sftp.side_mut(side);
        panel.generation += 1;
        panel.resume = None;
        panel.retries = 0;
        panel.remote = None; // dropping the connection closes it
        panel.state = RemoteState::Idle;
        if side == Side::Left {
            panel.host = false;
            panel.reload_local();
        }
    }

    /// The legacy green «Local» button: this panel shows the disk.
    fn show_local(&mut self, side: Side) {
        self.disconnect_sftp(side);
        let panel = self.sftp.side_mut(side);
        panel.host = false;
        panel.reload_local();
    }

    /// Back from choosing a host: the left panel shows the disk again.
    fn cancel_pick(&mut self, side: Side) {
        let panel = self.sftp.side_mut(side);
        panel.state = RemoteState::Idle;
        if side == Side::Left && panel.remote.is_none() {
            panel.host = false;
        }
    }

    fn render_connect_placeholder(&self, side: Side, error: Option<&str>, cx: &mut Context<Self>) -> Div {
        let key = side.key();
        centered()
            .child(
                div()
                    .size(px(60.))
                    .rounded_xl()
                    .bg(rgb(theme::SURFACE))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(svg().path(icon("open_folder")).size(px(28.)).text_color(rgb(FOLDER))),
            )
            .child(div().pt_4().text_lg().font_weight(gpui::FontWeight::SEMIBOLD).text_color(rgb(theme::TEXT)).child(tr("Connect to host")))
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(theme::TEXT_MUTED))
                    .child(tr("Start by connecting to a saved host to manage your files with SFTP.")),
            )
            .when_some(error, |d, error| d.child(div().text_sm().text_color(rgb(theme::ERROR)).child(error.to_owned())))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(button(&format!("select-host-{key}"), tr("Select host"), false).on_click(cx.listener(move |shell, _, _, cx| {
                        shell.sftp.side_mut(side).state = RemoteState::Picking { query: String::new(), group: None };
                        cx.notify();
                    })))
                    .when(side == Side::Left, |d| {
                        d.child(button("show-local", tr("Local"), false).on_click(cx.listener(|shell, _, _, cx| {
                            shell.disconnect_sftp(Side::Left);
                            cx.notify();
                        })))
                    }),
            )
    }

    /// Enter in the picker: first matching saved host, else a typed `user@host`.
    fn pick_query(&mut self, side: Side, window: &mut Window, cx: &mut Context<Self>) {
        let RemoteState::Picking { query, .. } = &self.sftp.side(side).state else { return };
        let query = query.clone();
        if query.trim().is_empty() {
            return;
        }
        if let Some(host) = self.vault.search(&query).first().map(|h| h.id) {
            self.connect_sftp(side, host, window, cx);
        } else if let Some(target) = termian_native::session::parse_destination(&query) {
            let label = query.trim().trim_start_matches("ssh ").to_owned();
            self.choose_quick_vpn(label, target, Some(side), window, cx);
        }
    }

    fn on_pick_key(&mut self, side: Side, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        if keystroke.key == "enter" {
            self.pick_query(side, window, cx);
        } else {
            if keystroke.key == "escape" {
                self.cancel_pick(side);
            } else {
                let RemoteState::Picking { query, .. } = &mut self.sftp.side_mut(side).state else { return };
                if matches!(text_input::edit(("sftp-picker", side.key()), Some(query), keystroke, Mode::Line, cx), super::dialog::Key::Ignored) {
                    return;
                }
            }
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// The legacy «Select Host» panel: back, «Vaults», the green Local
    /// button, search, then Groups (opened in place, with breadcrumbs) and
    /// the hosts of the open group, as on the Hosts screen.
    fn render_host_picker(&self, side: Side, query: &str, group: Option<GroupId>, window: &Window, cx: &mut Context<Self>) -> Div {
        let key = side.key();
        let focused = self.sftp_answer_focus.is_focused(window);
        let set_group = move |target: Option<GroupId>| {
            move |shell: &mut Shell, _: &ClickEvent, _: &mut Window, cx: &mut Context<Shell>| {
                if let RemoteState::Picking { group, .. } = &mut shell.sftp.side_mut(side).state {
                    *group = target;
                }
                cx.notify();
            }
        };
        let header = div()
            .h(px(64.))
            .flex_none()
            .px_4()
            .flex()
            .items_center()
            .gap_3()
            .bg(rgb(theme::SIDEBAR))
            .child(
                nav_button(format!("pick-back-{key}"), tr("Cancel"), false, true)
                    .bg(rgb(theme::TITLE_BAR))
                    .on_click(cx.listener(move |shell, _, _, cx| {
                        shell.cancel_pick(side);
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(div().font_weight(gpui::FontWeight::SEMIBOLD).text_color(rgb(theme::TEXT)).child(tr("Select Host")))
                    .child(div().text_xs().text_color(rgb(theme::TEXT_MUTED)).child(tr("Vaults"))),
            )
            .child(div().flex_1())
            .child(
                div()
                    .id(SharedString::from(format!("pick-local-{key}")))
                    .h(px(30.))
                    .px_3()
                    .flex()
                    .items_center()
                    .gap_2()
                    .rounded(px(12.))
                    .bg(rgb(theme::ACCENT))
                    .surface_feedback(theme::ACCENT)
                    .text_sm()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgb(theme::ON_ACCENT))
                    .child(svg().path(icon("local")).size(px(14.)).text_color(rgb(theme::ON_ACCENT)))
                    .child(tr("Local"))
                    .on_click(cx.listener(move |shell, _, _, cx| {
                        shell.show_local(side);
                        cx.notify();
                    })),
            );
        let field = div()
            .id(SharedString::from(format!("pick-query-{key}")))
            .track_focus(&self.sftp_answer_focus)
            .on_key_down(cx.listener(move |shell, event: &KeyDownEvent, window, cx| shell.on_pick_key(side, event, window, cx)))
            .h(px(44.))
            .flex_none()
            .px_4()
            .flex()
            .items_center()
            .gap_2()
            .bg(rgb(theme::SIDEBAR))
            .border_t_1()
            .border_color(rgb(theme::TITLE_BAR))
            .child(svg().path(icon("search")).size(px(16.)).text_color(rgb(theme::TEXT_MUTED)))
            .child(text_input::text(("sftp-picker", key), query, tr("Search"), focused, Mode::Line, cx));
        let field = text_input::field(field, ("sftp-picker", key), Mode::Line, |shell, window, _| window.focus(&shell.sftp_answer_focus), cx);
        let row = |id: String, tile: Div, title: String, subtitle: String| {
            div()
                .id(SharedString::from(id))
                .h(px(64.))
                .flex_none()
                .px_3()
                .flex()
                .items_center()
                .gap_3()
                .rounded(px(18.))
                .hover(super::pointer::hover)
                .child(tile)
                .child(div().flex().flex_col().child(div().text_color(rgb(theme::TEXT)).child(title)).child(div().text_xs().text_color(rgb(theme::TEXT_MUTED)).child(subtitle)))
        };
        let title = |text: &str| section_title(text).px_3();
        let mut list = div().flex().flex_col();
        let searching = !query.trim().is_empty();
        if !searching {
            if let Some(open) = group {
                let mut crumbs = breadcrumb_row().px_3().pt_3().child(
                    div().id(SharedString::from(format!("pick-crumb-root-{key}"))).rounded_sm().icon_feedback().text_color(rgb(theme::ACCENT)).child(tr("All hosts")).on_click(cx.listener(set_group(None))),
                );
                for g in self.vault.breadcrumbs(Some(open)) {
                    crumbs = crumbs.child(path_separator()).child(
                        div()
                            .id(SharedString::from(format!("pick-crumb-{key}-{}", g.id)))
                            .rounded_sm().icon_feedback()
                            .text_color(rgb(if g.id == open { theme::TEXT } else { theme::ACCENT }))
                            .child(g.label.clone())
                            .on_click(cx.listener(set_group(Some(g.id)))),
                    );
                }
                list = list.child(crumbs);
            }
            let groups = self.vault.child_groups(group);
            if !groups.is_empty() {
                list = list.child(title(tr("Groups")));
                for g in groups {
                    let count = self.vault.hosts_under(Some(g.id)).len();
                    list = list.child(
                        row(format!("pick-group-{key}-{}", g.id), super::hosts::tile("group", theme::TILE_BLUE), g.label.clone(), format!("{count} {}", if count == 1 { tr("Host") } else { tr("Hosts") }))
                            .on_click(cx.listener(set_group(Some(g.id)))),
                    );
                }
            }
        }
        let mut hosts = if searching { self.vault.search(query) } else { self.vault.hosts_under(group) };
        hosts.retain(|host| host.settings.desktop.is_none());
        if !hosts.is_empty() {
            list = list.child(title(tr("Hosts")));
            for host in hosts {
                let id = host.id;
                list = list.child(row(format!("pick-{key}-{id}"), self.host_tile(host), host.display_label().to_owned(), host.subtitle()).on_click(cx.listener(move |shell, _, window, cx| {
                    shell.connect_sftp(side, id, window, cx);
                    cx.notify();
                })));
            }
        }
        div()
            .h_full()
            .flex()
            .flex_col()
            .child(header)
            .child(field)
            .child(div().id(SharedString::from(format!("pick-list-{key}"))).flex_1().overflow_y_scroll().px_3().pb_3().child(list))
    }

    fn sftp_flag(&self, remote: &Remote) -> Option<u8> {
        let auto = || self.countries.get(&remote.target.host);
        remote.host_id.and_then(|id| self.vault.host(id)).map_or_else(auto, |h| h.settings.card.flag(auto))
    }


    fn render_sftp_login(&self, side: Side, login: &LoginState, window: &Window, cx: &mut Context<Self>) -> Div {
        let Some(remote) = &self.sftp.side(side).remote else { return div() };
        let target = LoginTarget {
            label: &remote.label,
            subtitle: format!("SFTP {}:{}", remote.target.host, remote.target.port),
            os: remote.os.as_deref(),
            flag: self.sftp_flag(remote),
            identities: &[],
        };
        // The login screen's callbacks are plain functions: one set per side.
        fn actions<const LEFT: bool>() -> LoginActions<Shell> {
            LoginActions {
                answer: |shell: &mut Shell, answer, _, cx| {
                    shell.sftp_login_answer(if LEFT { Side::Left } else { Side::Right }, answer);
                    cx.notify();
                },
                close: |shell: &mut Shell, _, cx| {
                    shell.disconnect_sftp(if LEFT { Side::Left } else { Side::Right });
                    cx.notify();
                },
                retry: |shell: &mut Shell, window, cx| {
                    let side = if LEFT { Side::Left } else { Side::Right };
                    if let Some(remote) = shell.sftp.side_mut(side).remote.take() {
                        shell.connect_sftp_target(side, remote.host_id, remote.label, remote.os, remote.target, window, cx);
                    }
                    cx.notify();
                },
                toggle_logs: |shell: &mut Shell, cx| {
                    if let RemoteState::Connecting(login) = &mut shell.sftp.side_mut(if LEFT { Side::Left } else { Side::Right }).state {
                        login.show_logs = !login.show_logs;
                    }
                    cx.notify();
                },
                key: |shell: &mut Shell, event, _, cx| {
                    let side = if LEFT { Side::Left } else { Side::Right };
                    let RemoteState::Connecting(login) = &mut shell.sftp.side_mut(side).state else { return };
                    if let Some(answer) = login_view::edit(login, event, cx) {
                        if let Some(answer) = answer {
                            shell.sftp_login_answer(side, answer);
                        }
                        cx.stop_propagation();
                        cx.notify();
                    }
                },
                submit: |shell: &mut Shell, _, cx| {
                    let side = if LEFT { Side::Left } else { Side::Right };
                    if let RemoteState::Connecting(login) = &mut shell.sftp.side_mut(side).state {
                        if let Some(answer) = login.take_text_answer() {
                            shell.sftp_login_answer(side, answer);
                        }
                    }
                    cx.notify();
                },
                edit_host: None,
                verbose: None,
                openssh: None,
                continue_save: None,
                ui: None,
            }
        }
        let actions = if side == Side::Left { actions::<true>() } else { actions::<false>() };
        login_view::render(target, login, &self.sftp_answer_focus, window, &actions, cx)
    }

    /// Sends an answer to the pending login question; cancelling disconnects.
    fn sftp_login_answer(&mut self, side: Side, answer: Answer) {
        let cancels = matches!(answer, Answer::Text(None) | Answer::HostKey(HostKeyDecision::Reject));
        let panel = self.sftp.side_mut(side);
        if let (Some(remote), RemoteState::Connecting(login)) = (&panel.remote, &mut panel.state) {
            if let Some(answer) = login.answer(answer) {
                remote.connection.answer(answer);
            }
        }
        if cancels {
            self.disconnect_sftp(side);
        }
    }

    fn render_panel_title(&self, side: Side, cx: &mut Context<Self>) -> Div {
        let key = side.key();
        let row = div().flex().min_w_0().items_center().gap_2();
        match self.sftp.remote(side) {
            // The disk: on the left, a click chooses a host instead (host-to-host copies).
            None => row
                .child(
                    div()
                        .size(px(26.))
                        .rounded(px(12.))
                        .bg(rgb(theme::TILE_BLUE))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(svg().path(icon("local")).size(px(14.)).text_color(rgb(0xffffff))),
                )
                .child(div().text_color(rgb(theme::TEXT)).child(tr("Local")))
                .child({
                    let row = div();
                    row.child(
                        div()
                            .id(SharedString::from(format!("choose-host-{key}")))
                            .surface_feedback(theme::SURFACE_ACTIVE)
                            .px_2()
                            .py_1()
                            .rounded_full()
                            .bg(rgb(theme::SURFACE_ACTIVE))
                            .text_xs()
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(rgb(theme::TEXT))
                            .child(tr("DISCONNECT"))
                            .on_click(cx.listener(move |shell, _, _, cx| {
                                let panel = shell.sftp.side_mut(side);
                                panel.host = true;
                                panel.state = RemoteState::Picking { query: String::new(), group: None };
                                cx.notify();
                            })),
                    )
                }),
            Some(remote) => row.child(super::hosts::flag_tile(os_tile_sized(remote.os.as_deref(), 26., 15.), self.sftp_flag(remote), 26.)).child(div().min_w_0().truncate().text_color(rgb(theme::TEXT)).child(remote.label.clone())).child(
                div()
                    .id(SharedString::from(format!("disconnect-{key}")))
                    .px_2()
                    .py_1()
                    .rounded_full()
                    .bg(rgb(theme::SURFACE_ACTIVE))
                    .surface_feedback(theme::SURFACE_ACTIVE)
                    .text_xs()
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_color(rgb(theme::TEXT))
                    .child(tr("DISCONNECT"))
                    .on_click(cx.listener(move |shell, _, window, cx| {
                        shell.request_disconnect(side, window);
                        cx.notify();
                    })),
            ),
        }
    }

    fn render_panel(&self, side: Side, panel: &Panel, error: Option<&str>, window: &Window, cx: &mut Context<Self>) -> Div {
        let key = side.key();
        let filtering = self.sftp.filtering == Some(side) && self.sftp_filter_focus.is_focused(window);
        let input = div().id(SharedString::from(format!("filter-{key}")))
            .when(self.sftp.filtering == Some(side), |d| d.track_focus(&self.sftp_filter_focus))
            .on_key_down(cx.listener(move |shell, event: &KeyDownEvent, _, cx| shell.on_filter_key(side, event, cx)))
            .min_w(px(110.)).h(px(36.)).px_2().flex().items_center().gap_2().rounded_full()
            .when(filtering, |d| d.bg(rgb(theme::INPUT)).border_1().border_color(rgb(theme::ACCENT)))
            .child(svg().path(icon("search")).size(px(16.)).text_color(rgb(theme::TEXT)))
            .child(text_input::text(("sftp-filter", key), &panel.filter, if filtering { "" } else { tr("Filter") }, filtering, Mode::Line, cx));
        let filter = text_input::field(input, ("sftp-filter", key), Mode::Line, move |shell, window, _| {
            shell.sftp.address = None;
            shell.sftp.filtering = Some(side);
            window.focus(&shell.sftp_filter_focus);
        }, cx);
        let width = window.viewport_size().width - px(self.assistant_panel_width(window, cx));
        let compact = width < px(1080.);
        let header = div()
            .min_h(px(56.))
            .flex_none()
            .px_4()
            .flex()
            .items_center()
            .gap_2()
            .when(compact, |d| d.flex_wrap().py_2())
            .child(self.render_panel_title(side, cx).when(compact, |d| d.w_full().flex_none()))
            .child(div().flex_1())
            .child(filter)
            .child(self.render_actions_button(side, cx));

        let can_back = panel.can_go_back();
        let can_forward = panel.can_go_forward();
        let navigation = div()
            .h(px(44.))
            .flex_none()
            .px_3()
            .flex()
            .items_center()
            .gap_2()
            .mx_3().rounded_full().bg(rgb(theme::BACKGROUND))
            .child(div().flex().items_center().flex_none().gap_1().p_1()
                .rounded(px(12.)).bg(rgb(theme::TITLE_BAR))
                .child(nav_button(format!("back-{key}"), tr("Back folder"), false, can_back)
                    .when(can_back, |d| d.on_click(cx.listener(move |shell, _, _, cx| {
                        if shell.sftp.panel_mut(side).is_some_and(|p| p.go_back()) {
                            shell.sftp.reload(side);
                        }
                        cx.notify();
                    }))))
                .child(nav_button(format!("forward-{key}"), tr("Forward folder"), true, can_forward)
                    .when(can_forward, |d| d.on_click(cx.listener(move |shell, _, _, cx| {
                        if shell.sftp.panel_mut(side).is_some_and(|p| p.go_forward()) {
                            shell.sftp.reload(side);
                        }
                        cx.notify();
                    })))))
            // Long paths are clipped here instead of spilling into the other panel.
            .child(div().flex_1().min_w_0().overflow_hidden().flex().items_center().gap_1().children(self.render_crumbs(side, &panel.path, compact, cx)));

        let stacked = width < px(1320.);
        let columns = div()
            .h(px(40.))
            .flex_none()
            .px_4()
            .flex()
            .items_center()
            .border_b_1()
            .border_color(rgb(theme::TITLE_BAR))
            .text_sm()
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .text_color(rgb(theme::TEXT))
            .children(COLUMNS.map(|(column, label, width)| {
                // Legacy: a caret beside the sorted column, pointing down when descending.
                let marker = (panel.sort == column).then(|| {
                    let caret = svg().path(icon("caret_down")).size(px(10.)).text_color(rgb(theme::TEXT));
                    if panel.descending { caret } else { caret.with_transformation(gpui::Transformation::rotate(gpui::percentage(0.5))) }
                });
                div()
                    .id(SharedString::from(format!("sort-{key}-{label}")))
                    .rounded_sm()
                    .icon_feedback()
                    .when(width == 0., |d| d.flex_1().min_w_0())
                    .when(width > 0., |d| d.w(px(if stacked { 42. } else { width })).flex_none())
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .when(stacked && column != SortKey::Name, |d| {
                        let name = match column {
                            SortKey::Modified => "calendar",
                            SortKey::Size => "sorting",
                            _ => "file",
                        };
                        d.h(px(32.)).justify_center().child(super::hosts::colored_icon(name, 16.))
                    })
                    .when(!stacked || column == SortKey::Name, |d| d.child(div().min_w_0().truncate().child(tr(label))))
                    .tooltip(move |_, cx| cx.new(|_| super::cloud::Tooltip(tr(label).into())).into())
                    .children(marker)
                    .on_click(cx.listener(move |shell, _, _, cx| {
                        if let Some(panel) = shell.sftp.panel_mut(side) {
                            panel.sort_by(column);
                        }
                        cx.notify();
                    }))
            }));

        let mut rows = div()
            .id(SharedString::from(format!("rows-{key}")))
            .flex_1()
            .overflow_y_scroll()
            .on_click(cx.listener(move |shell, _, _, cx| {
                if let Some(panel) = shell.sftp.panel_mut(side) {
                    panel.clear_selection();
                }
                cx.notify();
            }))
            .on_mouse_down(MouseButton::Right, cx.listener(move |shell, event: &MouseDownEvent, _, cx| {
                shell.open_menu(side, event.position, MenuKind::Context, cx);
            }));
        if let Some(error) = error {
            rows = rows.child(div().p_4().text_color(rgb(theme::ERROR)).child(error.to_owned()));
        }
        let has_parent = if self.sftp.is_host(side) { panel.path != "/" } else { Path::new(&panel.path).parent().is_some() };
        if has_parent {
            rows = rows.child(self.render_row(side, None, false, stacked, cx));
        }
        for entry in panel.rows() {
            let selected = panel.is_selected(&entry.name);
            rows = rows.child(self.render_row(side, Some(entry), selected, stacked, cx));
        }

        // Rows dropped from the other panel, or files from Finder onto the remote one, are copied here.
        let panel = div()
            .id(SharedString::from(format!("panel-{key}")))
            .size_full()
            .flex()
            .flex_col()
            .border_2()
            .border_color(gpui::transparent_black())
            .drag_over::<DraggedRows>(move |style, dragged, _, _| {
                if dragged.side != side { style.border_color(rgb(theme::ACCENT)) } else { style }
            })
            .on_drop(cx.listener(move |shell, dragged: &DraggedRows, window, cx| shell.drop_rows(dragged, side, window, cx)))
            .when(self.sftp.is_host(side), |d| {
                d.drag_over::<ExternalPaths>(|style, _, _, _| style.border_color(rgb(theme::ACCENT)))
                    .on_drop(cx.listener(move |shell, paths: &ExternalPaths, window, cx| shell.drop_paths(side, paths, window, cx)))
            })
            .child(header)
            .child(navigation)
            .when(!self.sftp.is_host(side), |d| d.child(self.local_address_bar(side, window, cx)))
            .child(columns)
            .child(rows);
        div().h_full().child(panel)
    }

    fn local_address_bar(&self, side: Side, window: &Window, cx: &mut Context<Self>) -> Div {
        use super::dialog::Key;
        let key = ("sftp-address", side.key());
        let draft = self.sftp.address.as_ref().filter(|(s, _)| *s == side);
        let value = draft.map(|(_, text)| text.as_str()).unwrap_or(&self.sftp.side(side).local.path);
        let input = div().id(SharedString::from(format!("address-{}", side.key())))
            .flex_1().min_w_0().h(px(28.)).flex().items_center().overflow_hidden().px_2().rounded(px(12.)).bg(rgb(theme::INPUT))
            .when(draft.is_some(), |d| d.track_focus(&self.sftp_filter_focus))
            .child(text_input::text(key, value, "", draft.is_some() && self.sftp_filter_focus.is_focused(window), Mode::Line, cx))
            .on_key_down(cx.listener(move |shell, event: &KeyDownEvent, _, cx| {
                let Some((_, value)) = shell.sftp.address.as_mut().filter(|(s, _)| *s == side) else { return };
                match text_input::edit(key, Some(value), &event.keystroke, Mode::Line, cx) {
                    Key::Enter => {
                        let path = value.clone();
                        let panel = shell.sftp.side_mut(side);
                        panel.navigate_local(path);
                        if panel.local_error.is_none() { shell.sftp.address = None; }
                    }
                    Key::Escape => shell.sftp.address = None,
                    Key::Edited => {}
                    Key::Ignored => return,
                }
                cx.stop_propagation();
                cx.notify();
            }));
        let input = text_input::field(input, key, Mode::Line, move |shell, window, _| {
            if !shell.sftp.address.as_ref().is_some_and(|(s, _)| *s == side) {
                shell.sftp.address = Some((side, shell.sftp.side(side).local.path.clone()));
            }
            shell.sftp.filtering = None;
            window.focus(&shell.sftp_filter_focus);
        }, cx);
        div().h(px(36.)).flex_none().px_3().flex().items_center().gap_2().bg(rgb(theme::SIDEBAR)).text_sm().child(
            div().id(SharedString::from(format!("drives-{}", side.key())))
                .h(px(28.)).flex_none().px_3().flex().items_center().rounded(px(12.))
                .bg(rgb(theme::SURFACE_ACTIVE)).surface_feedback(theme::SURFACE_ACTIVE)
                .text_color(rgb(theme::TEXT)).child(tr("Drives"))
                .on_click(cx.listener(move |_, _, window, cx| {
                    let answer = cx.prompt_for_paths(gpui::PathPromptOptions {
                        directories: true, files: false, multiple: false, prompt: Some(tr("Choose folder").into()),
                    });
                    cx.spawn_in(window, async move |this, cx| {
                        let Ok(Ok(Some(paths))) = answer.await else { return };
                        let Some(path) = paths.into_iter().next() else { return };
                        let _ = this.update_in(cx, |shell, _, cx| {
                            if !shell.sftp.is_host(side) {
                                shell.sftp.address = None;
                                shell.sftp.side_mut(side).navigate_local(path.to_string_lossy().into_owned());
                                cx.notify();
                            }
                        });
                    }).detach();
                }))
        ).child(input)
    }

    fn render_crumbs(&self, side: Side, path: &str, compact: bool, cx: &mut Context<Self>) -> Vec<Stateful<Div>> {
        let mut all = if self.sftp.is_host(side) {
            crumbs(path)
        } else {
            let mut parts: Vec<_> = Path::new(path).ancestors().map(|p| (
                p.file_name().unwrap_or(p.as_os_str()).to_string_lossy().into_owned(),
                p.to_string_lossy().into_owned(),
            )).collect();
            parts.reverse();
            parts
        };
        // As in legacy, "/" shows only at the root itself.
        if all.len() > 1 {
            all.remove(0);
        }
        // Long paths keep the last three folders, like the legacy breadcrumb.
        let skip = all.len().saturating_sub(3);
        let last = all.len().saturating_sub(1);
        let mut out = Vec::new();
        if skip > 0 {
            out.push(div().id(SharedString::from(format!("crumb-more-{}", side.key()))).px_1()
                .child(svg().path(icon("dots")).w(px(14.)).h(px(4.)).text_color(rgb(theme::TEXT_MUTED))));
        }
        for (i, (label, target)) in all.into_iter().enumerate().skip(skip) {
            if i > skip || skip > 0 {
                out.push(div().id(SharedString::from(format!("crumb-sep-{}-{i}", side.key()))).flex_none().child(path_separator()));
            }
            let hidden = label.starts_with('.');
            out.push(
                div()
                    .id(SharedString::from(format!("crumb-{}-{i}", side.key())))
                    .h(px(28.))
                    .min_w_0()
                    .when(!compact, |d| d.px_2())
                    .when(compact && i != last, |d| d.flex_none())
                    .flex()
                    .items_center()
                    .gap_1()
                    .rounded(px(12.))
                    .icon_feedback()
                    .text_sm()
                    .text_color(rgb(if hidden { HIDDEN_TEXT } else { theme::TEXT }))
                    .child(folder_icon(14., hidden))
                    .when(!compact || i == last, |d| d.child(div().min_w_0().truncate().child(label.clone())))
                    .tooltip(move |_, cx| cx.new(|_| super::cloud::Tooltip(label.clone().into())).into())
                    .on_click(cx.listener(move |shell, _, _, cx| {
                        if !shell.sftp.is_host(side) {
                            shell.sftp.address = None;
                            shell.sftp.side_mut(side).navigate_local(target.clone());
                        } else if let Some(panel) = shell.sftp.panel_mut(side) {
                            panel.navigate(target.clone());
                            shell.sftp.reload(side);
                        }
                        cx.notify();
                    })),
            );
        }
        out
    }

    fn render_row(&self, side: Side, entry: Option<&Entry>, selected: bool, stacked: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        let name = entry.map(|e| e.name.clone()).unwrap_or_else(|| "..".into());
        let text = if selected { theme::ON_ACCENT } else if entry.is_some_and(Entry::is_hidden) { HIDDEN_TEXT } else { theme::TEXT };
        let muted = if selected { theme::ON_ACCENT } else { theme::TEXT_MUTED };
        let cell = |width: f32, content: String| div().w(px(width)).flex_none().pr_2().text_color(rgb(muted)).text_sm().truncate().child(content);
        let icon_el = match entry {
            Some(e) => entry_icon(e),
            None => svg().path(icon("folder")).size(px(18.)).text_color(rgb(FOLDER)).into_any_element(),
        };
        // Remote rows show permissions under the name, as in the legacy panel.
        let permissions = self.sftp.is_host(side).then(|| entry.and_then(Entry::permissions_label)).flatten();
        let detail = if stacked {
            entry.map(|e| {
                [permissions.unwrap_or_default(), if e.is_dir { String::new() } else { e.size_label() }, e.modified_label(), e.kind()]
                    .into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ")
            })
        } else {
            permissions
        };
        let target = name.clone();
        let menu_target = name.clone();
        let row = div()
            .id(SharedString::from(format!("row-{}-{name}", side.key())))
            .h(px(if detail.is_some() { 50. } else { 40. }))
            .px_4()
            .flex()
            .items_center()
            .when(selected, |d| d.bg(rgb(theme::ACCENT)).surface_feedback(theme::ACCENT))
            .when(!selected, |d| d.icon_feedback())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .pr_2()
                    .flex()
                    .items_center()
                    .gap_3()
                    .overflow_hidden()
                    .child(div().size(px(32.)).flex_none().flex().items_center().justify_center().rounded(px(11.)).bg(rgb(theme::INPUT)).child(icon_el))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .overflow_hidden()
                            .child(div().text_color(rgb(text)).truncate().child(
                                entry.and_then(|e| e.link_target.as_ref()).map_or_else(|| name.clone(), |t| format!("{name} → {t}")),
                            ))
                            .when_some(detail, |d, p| d.child(div().truncate().text_xs().text_color(rgb(muted)).child(p))),
                    ),
            )
            .when(!stacked, |d| d
                .child(cell(COLUMNS[1].2, entry.map(Entry::modified_label).unwrap_or_default()))
                .child(cell(COLUMNS[2].2, entry.map(Entry::size_label).unwrap_or_default()))
                .child(cell(COLUMNS[3].2, entry.map(Entry::kind).unwrap_or_default())))
            .on_click(cx.listener(move |shell, event: &ClickEvent, window, cx| {
                cx.stop_propagation();
                let modifiers = event.modifiers();
                let file = shell.sftp.panel(side).and_then(|p| p.entry(&target)).filter(|e| !e.is_dir).cloned();
                if matches!(event, ClickEvent::Keyboard(key) if key.button == gpui::KeyboardButton::Enter) || event.click_count() >= 2 {
                    // Double click opens folders here and files in their app, as in the legacy panel.
                    match file {
                        Some(entry) => shell.open_entry(side, &entry, None, window, cx),
                        None => shell.sftp.open(side, &target),
                    }
                } else if target != ".." {
                    if let Some(panel) = shell.sftp.panel_mut(side) {
                        // Cmd adds a row on macOS, Ctrl elsewhere; Shift selects a range.
                        if modifiers.secondary() {
                            panel.toggle(&target);
                        } else if modifiers.shift {
                            panel.select_range(&target);
                        } else {
                            panel.select(&target);
                        }
                    }
                }
                cx.notify();
            }))
            .on_mouse_down(MouseButton::Right, cx.listener(move |shell, event: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                if menu_target != ".." {
                    if let Some(panel) = shell.sftp.panel_mut(side) {
                        if !panel.is_selected(&menu_target) {
                            panel.select(&menu_target);
                        }
                    }
                }
                shell.open_menu(side, event.position, MenuKind::Context, cx);
            }));
        match entry {
            Some(_) => row.on_drag(self.drag_value(side, &name), |value, _, _, cx| Shell::drag_preview(value, cx)),
            None => row,
        }
    }

    fn on_filter_key(&mut self, side: Side, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let Some(panel) = self.sftp.panel_mut(side) else { return };
        use super::dialog::Key;
        match text_input::edit(("sftp-filter", side.key()), Some(&mut panel.filter), keystroke, Mode::Line, cx) {
            Key::Escape => {
                panel.filter.clear();
                self.sftp.filtering = None;
            }
            Key::Enter => self.sftp.filtering = None,
            Key::Edited => {}
            Key::Ignored => return,
        }
        cx.stop_propagation();
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_address_navigation_preserves_directory_on_error() {
        let root = tempfile::tempdir().unwrap();
        let child = root.path().join("folder with spaces");
        std::fs::create_dir(&child).unwrap();
        let store = Store::new(root.path().join("vault.bin"), [7; 32]);
        let mut state = SftpState::new(&store);
        for side in [Side::Left, Side::Right] {
            state.side_mut(side).host = false;
            state.side_mut(side).navigate_local(root.path().to_str().unwrap().into());
            state.side_mut(side).navigate_local(root.path().join("missing").to_str().unwrap().into());
            assert!(state.side(side).local_error.is_some());
            assert_eq!(Path::new(&state.side(side).local.path), root.path());
            assert!(state.side(side).local.entry("folder with spaces").is_some());
            state.open(side, "folder with spaces");
            assert!(state.side(side).local_error.is_none());
            assert_eq!(Path::new(&state.side(side).local.path), child);
            state.open(side, "..");
            assert_eq!(Path::new(&state.side(side).local.path), root.path());
            assert!(state.side_mut(side).local.go_back());
            assert_eq!(Path::new(&state.side(side).local.path), child);
            assert!(state.side_mut(side).local.go_forward());
            assert_eq!(Path::new(&state.side(side).local.path), root.path());
        }
    }
}
