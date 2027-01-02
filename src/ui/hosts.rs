//! Vaults tab: navigation sidebar and the Hosts screen.

use termian_native::language::text as tr;
use crate::ui::appearance::rgb;
use gpui::{div, prelude::*, px, AnyElement, Context, Div, KeyDownEvent, SharedString, Stateful, Window};
use termian_native::session;
use termian_native::theme;
use termian_native::vault::{Group, GroupId, Host};

use super::assets::glyph;
use super::motion;
use super::pointer::PointerFeedback;
use super::text_input::{self, Mode};
use crate::Shell;
use termian_native::address_book::{Node,sort_hosts};
use termian_native::listing::SortOrder;
#[derive(Clone)]
struct DragNode(Node, String);

enum HostLine {
    Folders(Vec<GroupId>),
    Folder(GroupId),
    Heading(usize),
    Cards { from: usize, end: usize, first: bool, last: bool },
}

impl gpui::Render for DragNode {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().bg(rgb(theme::SURFACE_ACTIVE)).px_3().py_2().rounded_md().child(self.1.clone())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Hosts,
    Keychain,
    PortForwarding,
    Vpn,
    Snippets,
    KnownHosts,
    Logs,
}

/// Width of the legacy sliders.
const SLIDER: f32 = 420.;

use termian_native::tabs::TabKind;

pub(super) fn tile(name: &str, background: u32) -> Div {
    let background = match name {
        "keychain" | "group" | "snippets_package" => 0x986029,
        "identity" | "known_hosts" | "local" => 0x207869,
        "snippets" => 0x6451a5,
        _ => background,
    };
    sized_tile(name, background, 40., 20.)
}

pub(super) fn icon_color(name: &str) -> u32 {
    match name {
        "servers" | "hosts" | "new_host" | "rdp" | "connect" | "file" | "edit" | "download" | "grid" | "list" => 0x7dc0ff,
        "brand" | "terminal" | "local" | "check" | "navigate" | "env" | "ping" | "upload" => 0x73d9af,
        "open_folder" | "folder" | "sftp" | "group" | "key" | "keychain" | "snippets_package" | "agent" | "bookmark_filled" => 0xf3c36f,
        "code" | "snippets" | "assistant" | "vnc" | "tag" | "charset" | "audio" => 0xc2a5ff,
        "tunnel" | "port_forwarding" | "history" | "logs" | "serial" | "theme" | "backspace" => 0xf79d88,
        "known_hosts" | "identity" | "gear" | "calendar" | "vaults" | "cloud_sync" | "users" | "sorting" => 0x72cfdb,
        _ => theme::ACCENT,
    }
}

pub(super) fn colored_icon(name: &str, size: f32) -> impl IntoElement {
    glyph(name, size, icon_color(name))
}

pub(super) fn sized_tile(name: &str, background: u32, size: f32, glyph_size: f32) -> Div {
    div()
        .size(px(size))
        .flex_none()
        .rounded(px(size * 0.34))
        .bg(rgb(background))
        .flex()
        .items_center()
        .justify_center()
        .child(glyph(name, glyph_size, 0xffffff))
}

pub(super) fn flag_tile(tile: Div, flag: Option<u8>, size: f32) -> Div {
    let Some(index) = flag else { return tile };
    let w = if size < 30. { 12. } else if size < 36. { 16. } else { 20. };
    let h = w * 0.75;
    let flag = gpui::img(super::assets::flag(index)).w(px(w)).h(px(h)).rounded(px(2.));
    tile.relative().child(
        div().absolute().left(px(-w * 0.25)).bottom(px(-h * 0.25))
            .w(px(w + 2.)).h(px(h + 2.)).rounded(px(3.))
            .p(px(1.)).bg(rgb(theme::SURFACE)).child(flag),
    )
}

impl Shell {
    pub(super) fn with_flag(&self, tile: Div, address: &str, size: f32) -> Div {
        flag_tile(tile, self.countries.get(address), size)
    }

    pub(super) fn host_tile(&self, host: &Host) -> Div {
        self.host_tile_sized(host, 40., 20.)
    }

    pub(super) fn host_tile_sized(&self, host: &Host, size: f32, glyph_size: f32) -> Div {
        use termian_native::desktop_host::Desktop;
        let tile = match &host.settings.desktop {
            Some(Desktop::Rdp { .. }) => sized_tile("rdp", theme::TILE_BLUE, size, glyph_size),
            Some(Desktop::Vnc(_)) => sized_tile("vnc", 0x6451a5, size, glyph_size),
            None => os_tile_sized(host.os.as_deref(), size, glyph_size),
        };
        let card = &host.settings.card;
        let tile = if !card.image.is_empty() {
            use base64::Engine;
            if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(&card.image) {
                div()
                    .size(px(size))
                    .flex_none()
                    .child(gpui::img(std::sync::Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Png, bytes))).size_full().rounded_md())
            } else {
                tile
            }
        } else if matches!(card.icon.as_str(), "servers" | "linux" | "ubuntu" | "debian" | "terminal" | "code" | "brand" | "tunnel") {
            sized_tile(&card.icon, theme::TILE_BLUE, size, glyph_size)
        } else {
            tile
        };
        flag_tile(tile, card.flag(|| self.countries.get(&host.address)), size)
    }
}

/// Host icon tile for a distribution name; unknown systems get a generic icon.
pub(super) fn os_tile(os: Option<&str>) -> Div {
    os_tile_sized(os, 40., 20.)
}

pub(super) fn os_tile_sized(os: Option<&str>, size: f32, glyph_size: f32) -> Div {
    let (name, background) = match os {
        Some("debian") => ("debian", theme::TILE_DEBIAN),
        Some("ubuntu") => ("ubuntu", theme::TILE_UBUNTU),
        Some(_) => ("linux", theme::TILE_BLUE),
        None => ("servers", theme::TILE_BLUE),
    };
    sized_tile(name, background, size, glyph_size)
}

pub(super) fn card(id: SharedString, tile: Div, title: String, subtitle: String) -> Stateful<Div> {
    card_on(id, tile, title, subtitle, theme::SURFACE)
}

fn card_line(text: String, height: f32) -> Div {
    div().h(px(height)).child(
        gpui::canvas(
            move |bounds, window, cx| {
                let style = window.text_style();
                let size = style.font_size.to_pixels(window.rem_size());
                let text = text.replace(['\r', '\n'], " ");
                let mut runs = vec![style.to_run(text.len())];
                let text = cx.text_system().line_wrapper(style.font(), size)
                    .truncate_line(text.into(), bounds.size.width, "…", &mut runs);
                window.text_system().shape_line(text, size, &runs, None)
            },
            |bounds, line, window, cx| {
                let _ = line.paint(bounds.origin, bounds.size.height, window, cx);
            },
        )
        .size_full(),
    )
}

fn card_on(id: SharedString, tile: Div, title: String, subtitle: String, background: u32) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(60.))
        .px_3()
        .flex()
        .items_center()
        .gap_3()
        .rounded(px(12.))
        .bg(rgb(background))
        .border_2()
        .border_color(gpui::transparent_black())
        .cursor_pointer()
        .hover(|s| s.bg(super::pointer::hover_on(background)))
        .active(|s| s.bg(super::pointer::press_on(background)))
        .child(tile)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .overflow_hidden()
                .child(card_line(title, 20.).text_color(rgb(theme::TEXT)))
                .when(!subtitle.is_empty(), |d| {
                    d.child(card_line(subtitle, 18.).text_xs().text_color(rgb(theme::TEXT_MUTED)))
                }),
        )
}

pub(super) fn breadcrumb_row() -> Div {
    div().flex().items_center().gap_2().text_sm()
}

pub(super) fn section_title(title: &str) -> Div {
    div().py_3().text_color(rgb(theme::TEXT)).font_weight(gpui::FontWeight::SEMIBOLD).child(title.to_owned())
}

/// The arrow half of a legacy split button.
pub(super) fn split_arrow(id: &str) -> Stateful<Div> {
    div()
        .id(SharedString::from(id.to_owned()))
        .h(px(38.))
        .px_2()
        .flex()
        .items_center()
        .rounded_r(px(19.))
        .bg(rgb(theme::INPUT))
        .surface_feedback(theme::INPUT)
        .child(glyph("caret_down", 10., theme::TEXT))
}

pub(super) fn tool_button(id: &str, icon_name: &str, label: &str) -> Stateful<Div> {
    div()
        .id(SharedString::from(id.to_owned()))
        .h(px(38.))
        .px_2()
        .flex()
        .items_center()
        .gap_2()
        .rounded_full()
        .bg(rgb(theme::INPUT))
        .surface_feedback(theme::INPUT)
        .text_xs()
        .font_weight(gpui::FontWeight::BOLD)
        .text_color(rgb(theme::TEXT))
        .child(colored_icon(icon_name, 14.))
        .child(label.to_owned())
}

impl Shell {
    pub fn render_vaults(&mut self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let target = if self.slider_open() && self.host_editor.is_none() { 1. } else { 0. };
        self.editor_reveal = self.editor_motion.toward(target, 260, window);
        let reserved = SLIDER * self.editor_reveal;
        let width = f32::from(window.viewport_size().width) - self.assistant_panel_width(window, cx) - theme::RAIL - 2. * super::sections::BODY_PADDING - reserved;
        self.cards_width.set(width);
        let content = match self.section {
            Section::Hosts => self.render_hosts(window, cx).into_any_element(),
            Section::Keychain => self.render_keychain(window, cx).into_any_element(),
            Section::PortForwarding => self.render_port_forwarding(window, cx).into_any_element(),
            Section::Vpn => self.render_vpn(cx).into_any_element(),
            Section::Snippets => self.render_snippets(window, cx).into_any_element(),
            Section::KnownHosts => self.render_known_hosts(window, cx).into_any_element(),
            Section::Logs => self.render_logs(cx),
        };
        let editor = match self.section {
            Section::Hosts => self.render_group_editor(window, cx),
            Section::Keychain => self.render_key_export(window, cx).or_else(|| self.render_key_editor(window, cx)).or_else(|| self.render_identity_editor(window, cx)).or_else(|| self.render_keychain_menu(cx)),
            Section::PortForwarding => self.render_forwarding_overlay(window, cx),
            Section::Snippets => self.render_snippets_overlay(window, cx),
            Section::KnownHosts => self.render_known_menu(window, cx),
            _ => None,
        };
        let page_id = SharedString::from(match self.section {
            Section::Hosts => format!("hosts-enter-{:?}", self.group),
            Section::Snippets => format!("snippets-enter-{:?}", self.snippet_package),
            section => format!("section-enter-{}", section as usize),
        });
        let content = div().flex_1().h_full().min_w_0().pr(px(reserved)).flex()
            .child(motion::page(div().size_full().flex().child(content), page_id));
        div().size_full().relative().flex().child(content).children(editor).children(self.render_list_menu(window, cx)).into_any_element()
    }

    pub(super) fn editor_inset(&self) -> gpui::Pixels {
        px(-SLIDER * (1. - self.editor_reveal))
    }

    /// A slider (editor or panel) is open on the right of the Vaults.
    fn slider_open(&self) -> bool {
        match self.section {
            Section::Hosts => self.host_editor.is_some() || self.group_editor.is_some(),
            Section::Keychain => self.key_editor.is_some() || self.identity_editor.is_some(),
            Section::PortForwarding => self.rules.editor.is_some(),
            Section::Snippets => self.snippet_editor.is_some() || self.package_editor.is_some() || self.shell_history.is_some(),
            _ => false,
        }
    }

    pub(crate) fn render_sidebar(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let kind = &self.tabs.active().kind;
        let compact = window.viewport_size().height < px(641.);
        let item = |name: &'static str, label: &'static str, active: bool| {
            let color = if active { theme::ACCENT } else { theme::TEXT_MUTED };
            let short = match label {
                "Port Forwarding" => "Tunnels",
                "Keychain" => "Keys",
                "Known Hosts" => "Host keys",
                _ => label,
            };
            div().id(name).flex_none().w_full().h(px(if compact { 38. } else { 52. }))
                .flex().flex_col().items_center().justify_center().gap(px(2.)).group(name).cursor_pointer()
                .child(div().w(px(46.)).h(px(28.)).flex().items_center().justify_center().rounded_full()
                    .when(active, |d| d.bg(rgb(theme::SURFACE_ACTIVE)))
                    .when(!active, |d| d.group_hover(name, super::pointer::hover))
                    .child(glyph(name, if active { 20. } else { 18. }, color)))
                .when(!compact, |d| d.child(div().max_w(px(theme::RAIL - 2.)).truncate().text_center().line_height(px(13.)).text_size(px(10.)).text_color(rgb(if active { theme::TEXT } else { theme::TEXT_MUTED })).child(tr(short))))
                .tooltip(move |_, cx| cx.new(|_| super::cloud::Tooltip(tr(label).into())).into())
        };
        let section = |which, icon, label, cx: &Context<Self>| {
            item(icon, label, matches!(kind, TabKind::Vaults) && self.section == which).on_click(cx.listener(
                move |shell, _, window, cx| {
                    let tab = shell.tabs.all().iter().find(|t| matches!(t.kind, TabKind::Vaults)).map(|t| t.id);
                    if let Some(tab) = tab { shell.tabs.activate(tab); }
                    shell.section = which;
                    window.focus(&shell.root_focus);
                    cx.notify();
                }))
        };
        div().w(px(theme::RAIL)).h_full().flex_none().flex().flex_col().items_center().bg(rgb(theme::SIDEBAR))
            .child(div().id("rail-tools").flex_1().min_h_0().w_full().overflow_y_scroll().flex().flex_col().items_center()
                .child(div().id("rail-new").my(px(if compact { 6. } else { 13. })).size(px(44.)).flex_none()
                    .flex().items_center().justify_center().rounded(px(14.)).bg(rgb(theme::ACCENT)).surface_feedback(theme::ACCENT)
                    .child(glyph("plus", 20., theme::ON_ACCENT))
                    .tooltip(|_, cx| cx.new(|_| super::cloud::Tooltip(tr("New Tab").into())).into())
                    .on_click(cx.listener(|shell, _, window, cx| {
                        shell.tabs.open(TabKind::Launcher);
                        window.focus(&shell.launcher_focus);
                        cx.notify();
                    })))
                .child(section(Section::Hosts, "servers", "Servers", cx))
                .child(item("brand", "Terminal", matches!(kind, TabKind::Session { .. })).on_click(cx.listener(|shell, _, window, cx| {
                    let tab = shell.tabs.all().iter().rev().find(|t| matches!(t.kind, TabKind::Session { .. })).map(|t| t.id);
                    if let Some(tab) = tab {
                        shell.tabs.activate(tab);
                        if let Some(view) = shell.focused_view(tab) { view.read(cx).focus(window); }
                    } else { shell.open_local_terminal(window, cx); }
                    cx.notify();
                })))
                .child(item("open_folder", "SFTP", matches!(kind, TabKind::Sftp)).on_click(cx.listener(|shell, _, window, cx| {
                    let tab = shell.tabs.all().iter().find(|t| matches!(t.kind, TabKind::Sftp)).map(|t| t.id);
                    if let Some(tab) = tab { shell.tabs.activate(tab); }
                    window.focus(&shell.root_focus);
                    cx.notify();
                })))
                .child(section(Section::PortForwarding, "tunnel", "Port Forwarding", cx))
                .when(cfg!(any(windows, target_os = "macos")), |d| d.child(section(Section::Vpn, "privacy_lock", "VPN", cx)))
                .child(section(Section::Logs, "history", "Logs", cx))
                .child(section(Section::Snippets, "code", "Snippets", cx))
                .child(section(Section::Keychain, "key", "Keychain", cx))
                .child(section(Section::KnownHosts, "known_hosts", "Known Hosts", cx)))
            .child(item("gear", "Settings", false).on_click(cx.listener(|shell, _, _, cx| shell.open_settings(None, cx))))
    }

    /// Typing in the search field. Enter opens the first match, or connects
    /// to the typed `user@host` when nothing matches; Escape clears.
    fn on_search_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        match text_input::edit("hosts-search", Some(&mut self.query), &event.keystroke, Mode::Line, cx) {
            super::dialog::Key::Escape => self.query.clear(),
            super::dialog::Key::Enter => self.connect_query(window, cx),
            super::dialog::Key::Edited => {}
            super::dialog::Key::Ignored => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn connect_query(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.query.trim().is_empty() {
            return;
        }
        if let Some(host) = self.vault.search(&self.query).first().map(|h| h.id) {
            self.query.clear();
            self.connect_host(host, window, cx);
        } else if let Some(target) = session::parse_destination(&self.query) {
            let title = self.query.trim().trim_start_matches("ssh ").to_owned();
            self.query.clear();
            self.choose_quick_vpn(title, target, None, window, cx);
        }
    }

    fn import_ssh_config(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selection = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(tr("Import SSH Config").into()),
        });
        let vault = self.vaults.selected();
        let group = self.group;
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = selection.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let result = cx.background_executor().spawn(async move { termian_native::ssh_config::read(&path) }).await;
            let _ = this.update_in(cx, |shell, _, cx| {
                if shell.vaults.selected() != vault { return; }
                match result {
                    Ok(hosts) => {
                        let group = group.filter(|id| shell.vault.group(*id).is_some());
                        let mut added = false;
                        for mut host in hosts {
                            if shell.vault.hosts.iter().any(|existing| existing.display_label().eq_ignore_ascii_case(&host.label)) {
                                continue;
                            }
                            host.id = shell.vault.next_id();
                            host.group = group;
                            shell.vault.save_host(host);
                            added = true;
                        }
                        if added {
                            shell.save_vault();
                        }
                    }
                    Err(error) => shell.vault_error = Some(format!("{}: {error}", tr("Import SSH Config"))),
                }
                cx.notify();
            });
        }).detach();
    }

    pub(crate) fn save_tree(&mut self) {
        if let Err(error) = self.vaults.update_settings(&mut self.vault, |_| {}) {
            self.vault_error = Some(error);
        }
        self.save_vault();
    }

    pub(super) fn place_node(&mut self, node: Node, parent: Option<u64>, target: Option<u64>, cx: &mut Context<Self>) {
        let mut listing = self.listing("hosts");
        self.tree_undo.change(&mut self.vault, node, false, |v| {
            if node.place(v, parent, target) && target.is_some() {
                listing.sort = SortOrder::Manual;
                v.listing.insert("hosts".into(), listing);
            }
        });
        self.host_menu = None;
        self.group_menu = None;
        self.save_tree();
        cx.notify();
    }
    pub(super) fn move_rows(&self,node:Node,cx:&mut Context<Self>)->Vec<Stateful<Div>>{
        let Some(g)=node.parent(&self.vault) else{return Vec::new()};
        let up=self.vault.group(g).and_then(|g|g.parent);
        [("Move up one level",up),("Move to root",None)].into_iter().map(|(label,p)|super::host_editor::menu_row(label.into(),tr(label),false,false)
            .on_click(cx.listener(move|sh,_,_,cx|sh.place_node(node,p,None,cx)))).collect()
    }
    fn connected_host(&self,host:&Host,cx:&Context<Self>)->bool{
        self.workspaces.values().any(|w|w.panes.values().any(|p|matches!(p.origin,super::workspace::Origin::Host(id) | super::workspace::Origin::Plain(id) if id==host.id) && p.view.read(cx).accepts_input()))
        || self.sftp.has_host(host) || self.transfer_tabs.values().any(|t|t.has_host(host)) || self.desktops.values().any(|d|d.connected(host.id))
    }

    fn render_hosts(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let focused = self.search_focus.is_focused(window);
        let search = div()
            .id("search")
            .track_focus(&self.search_focus)
            .on_key_down(cx.listener(Self::on_search_key))
            .flex_1().min_w_0().h(px(42.))
            .px_3()
            .flex()
            .items_center()
            .rounded_full().gap_2().text_size(px(13.))
            .bg(rgb(theme::INPUT))
            .child(glyph("search", 17., theme::TEXT_MUTED))
            .border_1()
            .border_color(rgb(if focused { theme::ACCENT } else { theme::INPUT }))
            .child(div().flex_1().min_w_0().overflow_hidden().child(text_input::text("hosts-search", &self.query, if self.cards_width.get() < 980. { tr("Search") } else { tr("SSH host, alias or user@host") }, focused, Mode::Line, cx)))
            .when(!self.query.trim().is_empty(), |d| d.child(
                div()
                    .id("connect")
                    .px_2()
                    .py_1()
                    .rounded_sm()
                    .bg(rgb(theme::SURFACE))
                    .text_xs()
                    .text_color(rgb(if self.query.trim().is_empty() { theme::TEXT_MUTED } else { theme::TEXT }))
                    .when(!self.query.trim().is_empty(), |d| d.surface_feedback(theme::SURFACE))
                    .child(tr("CONNECT"))
                    .on_click(cx.listener(|shell, _, window, cx| shell.connect_query(window, cx))),
            ));

        let search = text_input::field(search, "hosts-search", Mode::Line, |shell, window, _| window.focus(&shell.search_focus), cx);

        let available = self.cards_width.get();
        let wide = available >= 820.;
        let padding = super::sections::BODY_PADDING;
        let action = |id, image, label: &'static str| {
            if wide {
                tool_button(id, image, tr(label))
            } else {
                div().id(SharedString::from(id.to_owned())).size(px(38.)).flex_none()
                    .flex().items_center().justify_center().rounded_full()
                    .bg(rgb(theme::INPUT)).surface_feedback(theme::INPUT)
                    .child(colored_icon(image, 16.))
                    .tooltip(move |_, cx| cx.new(|_| super::cloud::Tooltip(tr(label).into())).into())
            }
        };
        let toolbar = div().flex_none().flex().flex_wrap().items_center().gap_2().mb(px(12.))
            .child(div().text_size(px(26.)).font_weight(gpui::FontWeight::EXTRA_BOLD).child(tr("Servers")))
            .child(div().rounded_full().bg(rgb(theme::INPUT)).px_4().py_1().text_xs().text_color(rgb(theme::TEXT_MUTED)).child(self.vault.hosts.len().to_string()))
            .child(div().flex_1())
            .child(self.vault_picker_button(cx))
            .child(
                action("terminal", "brand", "Terminal").on_click(cx.listener(|shell, _, window, cx| shell.open_local_terminal(window, cx))),
            )
            .child(action("serial", "serial", "SERIAL").on_click(cx.listener(|shell, _, window, cx| shell.open_serial(window, cx))))
            .child(
                action("import-ssh-config", "download", "Import")
                    .bg(rgb(theme::BACKGROUND))
                    .when(wide, |d| d.tooltip(|_, cx| cx.new(|_| super::cloud::Tooltip(tr("Import SSH Config").into())).into()))
                    .on_click(cx.listener(|shell, _, window, cx| shell.import_ssh_config(window, cx))),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .child(
                        super::dialog::button("new-host", tr("New Host"), super::dialog::Kind::Accent, false)
                            .h(px(42.))
                            .rounded_r_none()
                            .on_click(cx.listener(|shell, _, window, cx| shell.new_host(window, cx))),
                    )
                    .child(
                        div()
                            .id("new-menu")
                            .flex()
                            .items_center()
                            .h(px(42.))
                            .pr_3()
                            .pl_1()
                            .rounded_r(px(21.))
                            .bg(rgb(theme::ACCENT))
                            .surface_feedback(theme::ACCENT)
                            .child(glyph("caret_down", 12., theme::ON_ACCENT))
                            .on_click(cx.listener(|shell, event: &gpui::ClickEvent, _, cx| {
                                let at = event.position();
                                shell.open_group_menu(None, gpui::Point { x: at.x - px(20.), y: at.y + px(14.) }, cx);
                            })),
                    ),
            );
        let grid = self.listing("hosts").view == termian_native::listing::ViewMode::Grid;
        let last = self.vault.last_connections();
        let mut blocks = Vec::new();
        let filtered = self.list.favorites || self.list.connected;
        if self.query.trim().is_empty() && !filtered {
            let groups = self.listed("hosts", self.vault.child_groups(self.group), |g| g.label.as_str(), |g| g.id);
            let mut children = std::collections::HashMap::new();
            for host in &self.vault.hosts {
                if (!grid || host.group == self.group) && termian_native::listing::has_tags(host, &self.list.tags) {
                    children.entry(host.group).or_insert_with(Vec::new).push(host);
                }
            }
            for group in groups {
                let rows = if grid || self.folded_groups.contains(&group.id) { Vec::new() } else {
                    self.listed("hosts", children.remove(&Some(group.id)).unwrap_or_default(),
                        |h| h.display_label(), |h| (last.get(&h.id).copied(), h.id))
                };
                blocks.push((Some(group), rows));
            }
            blocks.push((None, self.listed("hosts", children.remove(&self.group).unwrap_or_default(),
                |h| h.display_label(), |h| (last.get(&h.id).copied(), h.id))));
        } else {
            let rows=self.vault.search(&self.query).into_iter().filter(|h|(!self.list.favorites || h.settings.card.favorite)
                && (!self.list.connected || self.connected_host(h,cx)) && termian_native::listing::has_tags(h,&self.list.tags));
            blocks.push((None,self.listed("hosts",rows,|h|h.display_label(),|h|(last.get(&h.id).copied(),h.id))));
        }
        for (_, rows) in &mut blocks {
            sort_hosts(rows, self.listing("hosts").sort)
        }
        let visible = || blocks.iter().flat_map(|(_, rows)| rows.iter().copied());
        let selected = self.selected_host.and_then(|id| visible().find(|h| h.id == id)).or_else(|| visible().next());
        let inspect = wide && !grid;
        let details = selected.filter(|_| inspect);
        let side = ((available + padding * 2.) * 0.27).clamp(265., 360.);
        let controls = div().flex().items_center().gap_2().flex_none().mb_3()
            .child(search)
            .child(self.ping_all_button(cx).h(px(42.)).px_3().rounded_full())
            .children(self.listing_controls("hosts", false, true, window, cx));
        let folded = !self.folded_groups.is_empty();
        let filters = div()
            .flex()
            .flex_wrap()
            .gap_2()
            .mb_3()
            .children(
                [
                    ("Favorites", self.list.favorites),
                    ("Connected", self.list.connected),
                    (if folded { "Expand all" } else { "Collapse all" }, false),
                ]
                .map(|(label, on)| {
                    super::dialog::button(
                        label,
                        tr(label),
                        if on { super::dialog::Kind::Accent } else { super::dialog::Kind::Regular },
                        false,
                    )
                    .min_h(px(32.)).text_size(px(13.))
                    .on_click(cx.listener(move |sh, _, _, cx| {
                        match label {
                            "Favorites"=>sh.list.favorites=!sh.list.favorites,
                            "Connected"=>sh.list.connected=!sh.list.connected,
                            _=>if folded{sh.folded_groups.clear()}else{sh.folded_groups=sh.vault.groups.iter().map(|g|g.id).collect()}
                        }
                        cx.notify();
                    }))
                }),
            )
            .child(
                div()
                    .id("root-drop")
                    .px_2()
                    .flex()
                    .items_center()
                    .text_xs()
                    .text_color(rgb(theme::TEXT_MUTED))
                    .child(tr("All hosts"))
                    .drag_over::<DragNode>(|s, _, _, _| s.bg(rgb(theme::SURFACE_ACTIVE)))
                    .on_drop(cx.listener(|sh, drag: &DragNode, _, cx| sh.place_node(drag.0, None, None, cx)))
                    .on_click(cx.listener(|sh, _, _, cx| {
                        sh.query.clear();
                        sh.group = None;
                        sh.list.connected = false;
                        sh.list.favorites = false;
                        cx.notify()
                    })),
            );
        let mut body = div().flex_1().min_h_0().flex().flex_col();
        if let Some(error) = &self.vault_error {
            body = body.child(div().py_3().text_color(rgb(theme::ERROR)).child(error.clone()));
        }
        let path = self.vault.breadcrumbs(self.group);
        if !path.is_empty() && self.query.trim().is_empty() {
            body = body.child(self.render_breadcrumbs(&path, cx));
        }
        if self.vault.hosts.is_empty() && self.vault.groups.is_empty() {
            body = body.child(
                div()
                    .pt(px(50.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_4()
                    .child(
                        div()
                            .size(px(68.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(24.))
                            .bg(rgb(theme::SURFACE_ACTIVE))
                            .child(glyph("servers", 32., theme::ACCENT)),
                    )
                    .child(div().text_size(px(24.)).font_weight(gpui::FontWeight::EXTRA_BOLD).child(tr("New host or group")))
                    .child(
                        super::dialog::button("first-host", tr("New Host"), super::dialog::Kind::Accent, false)
                            .w(px(214.))
                            .h(px(46.))
                            .on_click(cx.listener(|shell, _, window, cx| shell.new_host(window, cx))),
                    )
                    .child(
                        tool_button("first-import", "download", tr("Import SSH Config"))
                            .on_click(cx.listener(|shell, _, window, cx| shell.import_ssh_config(window, cx))),
                    ),
            );
        } else if selected.is_none() && (!self.query.trim().is_empty() || filtered) {
            body = body.child(section_title(tr("No hosts found")));
        }
        let columns = self.card_columns("hosts") as usize;
        let gap = if columns == 1 { 3. } else { 12. };
        let grouped = !grid && blocks.len() > 1;
        let recent = last.iter().max_by_key(|(id, at)| (*at, *id)).map(|(&id, _)| id);
        let selected_id = details.map(|host| host.id);
        let mut lines = Vec::new();
        let indices: std::collections::HashMap<_, _> = self.vault.hosts.iter().enumerate().map(|(i, h)| (h.id, i)).collect();
        let counts = if blocks.len() > 1 { self.vault.group_host_counts() } else { Default::default() };
        if grid {
            let folders: Vec<_> = blocks.iter().filter_map(|(g, _)| g.map(|g| g.id)).collect();
            lines.extend(folders.chunks(columns).map(|ids| HostLine::Folders(ids.to_vec())));
        }
        let mut hosts = Vec::new();
        for (group, rows) in blocks {
            if let Some(group) = group.filter(|_| !grid) {
                lines.push(HostLine::Folder(group.id));
            } else if grouped && !rows.is_empty() {
                lines.push(HostLine::Heading(rows.len()));
            }
            let start = hosts.len();
            hosts.extend(rows.iter().map(|host| indices[&host.id]));
            for from in (start..hosts.len()).step_by(columns) {
                let end = (from + columns).min(hosts.len());
                lines.push(HostLine::Cards { from, end, first: from == start, last: end == hosts.len() });
            }
        }
        let old_len = self.host_rows.item_count();
        if old_len != lines.len() {
            let common = old_len.min(lines.len());
            if common == 0 {
                self.host_rows.reset(lines.len());
            } else {
                self.host_rows.splice(common..old_len, lines.len() - common);
            }
        }
        let shell = cx.entity();
        let cards = gpui::list(self.host_rows.clone(), move |ix, _, cx| {
            shell.update(cx, |sh, cx| {
                let count = |id| counts.get(&id).copied().unwrap_or_default();
                match &lines[ix] {
                    HostLine::Folders(ids) => sh.cards("hosts").pb(px(12.)).children(ids.iter().filter_map(|id| {
                        sh.vault.group(*id).map(|group| sh.render_group(group, count(*id), cx))
                    })),
                    HostLine::Folder(id) => {
                        let id = *id;
                        let Some(group) = sh.vault.group(id) else { return div().into_any_element() };
                        let folded = sh.folded_groups.contains(&id);
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .h(px(40.))
                            .text_size(px(13.))
                            .child(
                                super::keyboard::target(div().id(SharedString::from(format!("fold-{id}"))))
                                    .size(px(22.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded_full()
                                    .icon_feedback()
                                    .child(glyph(if folded { "sftp_chevron" } else { "caret_down" }, 11., theme::TEXT_MUTED))
                                    .on_click(cx.listener(move |shell, _, _, cx| {
                                        if !shell.folded_groups.remove(&id) {
                                            shell.folded_groups.insert(id);
                                        }
                                        cx.notify();
                                    })),
                            )
                            .child(sh.render_group(group, count(id), cx))
                    }
                    HostLine::Heading(n) => div().flex().items_center().h(px(40.)).gap_2().pl(px(30.)).text_size(px(13.))
                        .child(colored_icon("servers", 16.)).child(tr("Hosts"))
                        .child(div().flex_1()).child(n.to_string()),
                    HostLine::Cards { from, end, first, last } => sh.cards("hosts").pb(px(gap))
                        .children(hosts[*from..*end].iter().filter_map(|i| {
                            let host = sh.vault.hosts.get(*i)?;
                            let active = selected_id == Some(host.id);
                            Some(sh.render_host(host, inspect, active, cx)
                                .when(recent == Some(host.id) && !active, |d| d.border_color(rgb(theme::SURFACE_ACTIVE)))
                                .when(!grid && !active, |d| d.rounded(px(5.))
                                    .when(*first, |d| d.rounded_t(px(22.)))
                                    .when(*last, |d| d.rounded_b(px(22.)))))
                        })),
                }.w_full().into_any_element()
            })
        }).flex_1().min_h_0().pb_5();
        body = body.child(cards);
        div().flex_1().min_w_0().h_full().flex().flex_col().px(px(padding)).pt(px(12.)).child(toolbar)
            .child(div().flex_1().min_h_0().flex().gap(px(12.))
                .child(div().flex_1().min_w_0().flex().flex_col()
                    .child(controls.when(inspect && details.is_none(), |d| d.mr(px(side + 12.))))
                    .child(filters).child(body))
                .children(details.map(|host| self.host_details(host, cx).w(px(side)))))
    }

    fn host_details(&self, host: &Host, cx: &mut Context<Self>) -> Div {
        use super::dialog::{button, Kind};
        let id = host.id;
        let protocol = host.settings.desktop.as_ref().map_or("SSH", |d| d.name());
        div().flex_none().flex().flex_col().gap_1()
            .child(div().p(px(15.)).rounded_t(px(28.)).rounded_b(px(8.)).bg(rgb(theme::WARM)).flex().flex_col().gap_2()
                .child(div().flex().items_center().gap_2()
                    .child(self.host_tile_sized(host, 46., 24.))
                    .child(div().flex_1())
                    .child(tool_button("host-logs", "history", tr("Logs")).on_click(cx.listener(|shell, _, _, cx| {
                        shell.section = Section::Logs;
                        cx.notify();
                    })))
                    .child(div().id("host-config").size(px(34.)).flex().items_center().justify_center().rounded_full().icon_feedback()
                        .child(colored_icon("gear", 18.))
                        .on_click(cx.listener(move |shell, _, window, cx| shell.edit_host(id, window, cx)))))
                .child(div().truncate().text_size(px(22.)).font_weight(gpui::FontWeight::EXTRA_BOLD).child(host.display_label().to_owned()))
                .child(div().truncate().text_size(px(13.)).text_color(rgb(theme::TEXT_MUTED)).child(host.destination()))
                .child(div().text_xs().child(host.settings.card.hardware()))
                .child(div().mt_1().flex().gap_2()
                    .child(button("host-connect", protocol, Kind::Accent, false).flex_1().h(px(41.))
                        .on_click(cx.listener(move |shell, _, window, cx| shell.connect_host(id, window, cx))))
                    .when(host.settings.desktop.is_none(), |d| d.child(button("host-sftp", "SFTP", Kind::Regular, false).flex_1().h(px(41.))
                        .on_click(cx.listener(move |shell, _, window, cx| shell.open_sftp_for(id, window, cx)))))
                    .child(div().id("host-options").size(px(40.)).rounded_full().flex().items_center().justify_center().bg(rgb(theme::INPUT)).surface_feedback(theme::INPUT)
                        .child(glyph("dots", 18., theme::TEXT))
                        .on_mouse_down(gpui::MouseButton::Left, cx.listener(move |shell, event, _, cx| shell.open_host_menu(id, event, cx))))))
            .child(button("host-details", tr("Host Details"), Kind::Regular, false).h(px(42.)).rounded_t(px(6.)).bg(rgb(theme::SURFACE))
                .on_click(cx.listener(move |shell, _, window, cx| shell.edit_host(id, window, cx))))
    }

    fn render_host(&self, host: &Host, inspect: bool, active: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        let id = host.id;
        let group = SharedString::from(format!("host-card-{id}"));
        let mut address = match host.username.as_deref().filter(|user| !user.is_empty()) {
            Some(user) => format!("{user}@{}", host.destination()),
            None => host.destination(),
        };
        if let Some(desktop) = &host.settings.desktop {
            address = format!("{} · {address}", desktop.name());
        }
        if !inspect && !host.tags.is_empty() {
            address.push_str(&format!(" · {}", host.tags.join(", ")));
        }
        let c = &host.settings.card;
        let hw = c.hardware();
        if !hw.is_empty() {
            address.push_str(" · ");
            address.push_str(&hw);
        }
        let compact = self.vault.terminal.appearance.compact;
        let tile = if compact { self.host_tile_sized(host, 32., 16.) } else { self.host_tile(host) };
        let tile = tile.relative().child(self.ping_dot(host, cx));
        let action = |name: &'static str| div().id(SharedString::from(format!("host-{name}-{id}")))
            .size(px(32.)).flex_none().flex().items_center().justify_center().rounded_full()
            .when(!active, |d| d.invisible().group_hover(group.clone(), |s| s.visible()))
            .icon_feedback().child(colored_icon(name, 16.));
        let background = if active { theme::SURFACE_ACTIVE } else { theme::SURFACE };
        let details = format!("{}\n{address}", host.display_label());
        super::keyboard::target(card_on(format!("host-{id}").into(), tile, host.display_label().to_owned(), address, background))
            .h(px(if compact { 46. } else { 62. })).gap_2()
            .tooltip(move |_, cx| cx.new(|_| super::cloud::Tooltip(details.clone())).into())
            .group(group.clone())
            .on_drag(DragNode(Node::Host(id), host.display_label().into()), |d, _, _, cx| cx.new(|_| d.clone()))
            .drag_over::<DragNode>(|s, _, _, _| s.border_color(rgb(theme::ACCENT)))
            .on_drop(cx.listener(move |sh, drag: &DragNode, _, cx| {
                if matches!(drag.0, Node::Host(_)) {
                    sh.place_node(drag.0, Node::Host(id).parent(&sh.vault), Some(id), cx)
                }
            }))
            .when(!c.environment.is_empty(),|d|d.child(div().rounded_md().px_1().py_1().text_xs().bg(rgb(theme::INPUT)).text_color(rgb(match c.environment.as_str(){"PROD"=>theme::ERROR,"STAGE"=>theme::TEXT,_=>theme::ACCENT})).child(c.environment.clone())))
            .when(active, |d| d.rounded_full())
            .when(inspect && !host.tags.is_empty(), |d| d.child(div().max_w(px(140.)).truncate()
                .text_xs().text_color(rgb(theme::TEXT_MUTED)).child(host.tags.join(", "))))
            .child(div().flex_none().flex().items_center().gap_1()
                .child(action("edit").on_click(cx.listener(move |shell, _, window, cx| {
                    cx.stop_propagation();
                    shell.edit_host(id, window, cx);
                })))
                .when(inspect, |d| d.child(action("brand").on_click(cx.listener(move |shell, _, window, cx| {
                    cx.stop_propagation();
                    shell.connect_host(id, window, cx);
                }))))
                .child(div().id(SharedString::from(format!("favorite-{id}"))).size(px(28.)).flex_none()
                    .flex().items_center().justify_center().rounded_full().icon_feedback()
                    .child(glyph(if c.favorite { "bookmark_filled" } else { "bookmark" }, 16., theme::ACCENT))
                    .on_click(cx.listener(move |sh, _, _, cx| {
                        cx.stop_propagation();
                        sh.tree_undo.change(&mut sh.vault, Node::Host(id), false, |v| {
                            if let Some(h) = v.hosts.iter_mut().find(|h| h.id == id) {
                                h.settings.card.favorite = !h.settings.card.favorite;
                            }
                        });
                        sh.save_vault();
                        cx.notify();
                    }))))
            .on_click(cx.listener(move |shell, event: &gpui::ClickEvent, window, cx| {
                shell.selected_host = Some(id);
                if !inspect || matches!(event, gpui::ClickEvent::Keyboard(_)) || event.click_count() == 2 {
                    shell.connect_host(id, window, cx);
                }
                cx.notify();
            }))
            .on_mouse_down(gpui::MouseButton::Right, cx.listener(move |shell, event, _, cx| {
                shell.selected_host = Some(id);
                shell.open_host_menu(id, event, cx);
            }))
    }

    fn render_group(&self, group: &Group, count: usize, cx: &mut Context<Self>) -> Stateful<Div> {
        let id = group.id;
        let noun = if count == 1 { tr("Host") } else { tr("Hosts") };
        let hover = SharedString::from(format!("group-card-{id}"));
        let edit = div()
            .id(SharedString::from(format!("group-edit-{id}")))
            .size(px(28.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded_md()
            .invisible()
            .group_hover(hover.clone(), |s| s.visible())
            .icon_feedback()
            .child(colored_icon("edit", 12.))
            .on_click(cx.listener(move |shell, _, window, cx| {
                cx.stop_propagation();
                shell.edit_group(id, window, cx);
            }));
        let name = SharedString::from(format!("group-{id}"));
        let row = if self.listing("hosts").view == termian_native::listing::ViewMode::Grid {
            card(name, tile("group", theme::TILE_BLUE), group.label.clone(), format!("{count} {noun}"))
        } else {
            div().id(name).flex_1().min_w_0().h(px(36.)).flex().items_center().gap_2().rounded_full().surface_feedback(theme::BACKGROUND)
                .child(colored_icon("open_folder", 16.))
                .child(div().flex_1().min_w_0().truncate().child(group.label.clone()))
                .child(div().text_xs().text_color(rgb(theme::TEXT_MUTED)).child(count.to_string()))
        };
        super::keyboard::target(row)
            .group(hover)
            .on_drag(DragNode(Node::Folder(id), group.label.clone()), |d, _, _, cx| cx.new(|_| d.clone()))
            .drag_over::<DragNode>(|s, _, _, _| s.bg(rgb(theme::SURFACE_ACTIVE)))
            .on_drop(cx.listener(move |sh, drag: &DragNode, _, cx| sh.place_node(drag.0, Some(id), None, cx)))
            .child(
                div()
                    .id(SharedString::from(format!("order-{id}")))
                    .flex_none()
                    .rounded_md()
                    .child(edit)
                    .drag_over::<DragNode>(|s, _, _, _| s.bg(rgb(theme::INPUT)))
                    .on_drop(cx.listener(move |sh, drag: &DragNode, _, cx| {
                        if matches!(drag.0, Node::Folder(_)) {
                            cx.stop_propagation();
                            sh.place_node(drag.0, Node::Folder(id).parent(&sh.vault), Some(id), cx)
                        }
                    })),
            )
            .on_click(cx.listener(move |shell, _, _, cx| {
                shell.group = Some(id);
                cx.notify();
            }))
            .on_mouse_down(gpui::MouseButton::Right, cx.listener(move |shell, event: &gpui::MouseDownEvent, _, cx| {
                shell.open_group_card_menu(id, event, cx);
            }))
    }

    fn render_breadcrumbs(&self, path: &[&Group], cx: &mut Context<Self>) -> Div {
        let crumb = |id: &str, label: String, target: Option<GroupId>, cx: &mut Context<Self>| {
            div()
                .id(SharedString::from(id.to_owned()))
                .text_color(rgb(theme::ACCENT))
                .cursor_pointer()
                .hover(|s| s.underline())
                .child(label)
                .on_click(cx.listener(move |shell, _, _, cx| {
                    shell.group = target;
                    cx.notify();
                }))
        };
        let mut row = breadcrumb_row().pb_3().child(crumb("crumb-root", tr("All hosts").into(), None, cx));
        for (i, group) in path.iter().enumerate() {
            row = row.child(glyph("sftp_chevron", 11., theme::TEXT_MUTED));
            row = if i + 1 == path.len() {
                row.child(div().text_color(rgb(theme::TEXT_MUTED)).child(group.label.clone()))
            } else {
                row.child(crumb(&format!("crumb-{}", group.id), group.label.clone(), Some(group.id), cx))
            };
        }
        row
    }
}
