//! Vaults tab: navigation sidebar and the Hosts screen.

use termian_native::language::text as tr;
use gpui::{div, prelude::*, px, rgb, svg, AnyElement, Context, Div, KeyDownEvent, SharedString, Stateful, Window};
use termian_native::session;
use termian_native::theme;
use termian_native::vault::{Group, GroupId, Host};

use super::assets::icon;
use super::motion;
use super::pointer::PointerFeedback;
use super::text_input::{self, Mode};
use crate::Shell;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Hosts,
    Keychain,
    PortForwarding,
    Snippets,
    KnownHosts,
    Logs,
}

/// Width of the legacy sliders.
const SLIDER: f32 = 420.;

const SECTIONS: [(Section, &str, &str); 6] = [
    (Section::Hosts, "Hosts", "hosts"),
    (Section::Keychain, "Keychain", "keychain"),
    (Section::PortForwarding, "Port Forwarding", "port_forwarding"),
    (Section::Snippets, "Snippets", "snippets"),
    (Section::KnownHosts, "Known Hosts", "known_hosts"),
    (Section::Logs, "Logs", "logs"),
];

fn glyph(name: &str, size: f32, color: u32) -> impl IntoElement {
    svg().path(icon(name)).size(px(size)).flex_none().text_color(rgb(color))
}

pub(super) fn tile(name: &str, background: u32) -> Div {
    sized_tile(name, background, 40., 20.)
}

fn sized_tile(name: &str, background: u32, size: f32, glyph_size: f32) -> Div {
    div()
        .size(px(size))
        .flex_none()
        .rounded_lg()
        .bg(rgb(background))
        .flex()
        .items_center()
        .justify_center()
        .child(glyph(name, glyph_size, 0xffffff))
}

pub(super) fn host_tile(host: &Host) -> Div {
    host_tile_sized(host, 40., 20.)
}

pub(super) fn host_tile_sized(host: &Host, size: f32, glyph_size: f32) -> Div {
    use termian_native::desktop_host::Desktop;
    match &host.settings.desktop {
        Some(Desktop::Rdp { .. }) => sized_tile("rdp", theme::TILE_BLUE, size, glyph_size),
        Some(Desktop::Vnc(_)) => sized_tile("vnc", 0x6451a5, size, glyph_size),
        None => os_tile_sized(host.os.as_deref(), size, glyph_size),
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
        None => ("new_host", theme::TILE_BLUE),
    };
    sized_tile(name, background, size, glyph_size)
}

pub(super) fn card(id: SharedString, tile: Div, title: String, subtitle: String) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(60.))
        .px_3()
        .flex()
        .items_center()
        .gap_3()
        .rounded_lg()
        .bg(rgb(theme::SURFACE))
        .border_2()
        .border_color(gpui::transparent_black())
        .cursor_pointer()
        .hover(|s| s.bg(rgb(theme::SURFACE_ACTIVE)))
        .active(|s| s.bg(rgb(theme::INPUT)))
        .child(tile)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .overflow_hidden()
                .child(div().text_color(rgb(theme::TEXT)).truncate().child(title))
                .when(!subtitle.is_empty(), |d| {
                    d.child(div().text_xs().text_color(rgb(theme::TEXT_MUTED)).truncate().child(subtitle))
                }),
        )
}

pub(super) fn section_title(title: &str) -> Div {
    div().pt_5().pb_3().text_color(rgb(theme::TEXT)).font_weight(gpui::FontWeight::SEMIBOLD).child(title.to_owned())
}

/// The arrow half of a legacy split button.
pub(super) fn split_arrow(id: &str) -> Stateful<Div> {
    div()
        .id(SharedString::from(id.to_owned()))
        .h(px(26.))
        .px_2()
        .flex()
        .items_center()
        .rounded_r_md()
        .bg(rgb(theme::INPUT))
        .surface_feedback(theme::INPUT)
        .child(glyph("caret_down", 10., theme::TEXT))
}

pub(super) fn tool_button(id: &str, icon_name: &str, label: &str) -> Stateful<Div> {
    div()
        .id(SharedString::from(id.to_owned()))
        .h(px(26.))
        .px_2()
        .flex()
        .items_center()
        .gap_1()
        .rounded_md()
        .bg(rgb(theme::INPUT))
        .surface_feedback(theme::INPUT)
        .text_xs()
        .font_weight(gpui::FontWeight::BOLD)
        .text_color(rgb(theme::TEXT))
        .child(glyph(icon_name, 14., theme::TEXT))
        .child(label.to_owned())
}

impl Shell {
    pub fn render_vaults(&mut self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let target = if self.slider_open() { 1. } else { 0. };
        self.editor_reveal = self.editor_motion.toward(target, 260, window);
        let reserved = SLIDER * self.editor_reveal;
        let width = f32::from(window.viewport_size().width) - 185. - 2. * super::sections::BODY_PADDING - reserved;
        self.cards_width.set(width);
        let content = match self.section {
            Section::Hosts => self.render_hosts(window, cx).into_any_element(),
            Section::Keychain => self.render_keychain(window, cx).into_any_element(),
            Section::PortForwarding => self.render_port_forwarding(window, cx).into_any_element(),
            Section::Snippets => self.render_snippets(window, cx).into_any_element(),
            Section::KnownHosts => self.render_known_hosts(window, cx).into_any_element(),
            Section::Logs => self.render_logs(cx),
        };
        let editor = match self.section {
            Section::Hosts => self.render_host_editor(window, cx).or_else(|| self.render_group_editor(window, cx)),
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
        div().size_full().relative().flex().child(self.render_sidebar(cx)).child(content).children(editor).children(self.render_list_menu(window, cx)).into_any_element()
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

    fn render_sidebar(&self, cx: &mut Context<Self>) -> Div {
        div().w(px(185.)).h_full().flex_none().p_2().flex().flex_col().gap_1().bg(rgb(theme::SIDEBAR)).child(self.vault_picker_button(cx)).children(
            SECTIONS.map(|(section, label, icon_name)| {
                let active = section == self.section;
                div()
                    .id(SharedString::from(format!("section-{label}")))
                    .relative()
                    // Legacy rows are a little taller.
                    .h(px(40.))
                    .px_3()
                    .flex()
                    .items_center()
                    .gap_3()
                    .rounded_md()
                    .text_color(rgb(theme::TEXT))
                    .when(active, |d| d.bg(rgb(theme::SURFACE_ACTIVE)).child(motion::sidebar_marker(theme::ACCENT)))
                    .surface_feedback(if active { theme::SURFACE_ACTIVE } else { theme::SIDEBAR })
                    .child(glyph(icon_name, 14., theme::TEXT))
                    .child(tr(label))
                    .on_click(cx.listener(move |shell, _, _, cx| {
                        shell.section = section;
                        cx.notify();
                    }))
            }),
        )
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
            self.open_ssh(title, None, target, window, cx);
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

    fn render_hosts(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let focused = self.search_focus.is_focused(window);
        let search = div()
            .id("search")
            .track_focus(&self.search_focus)
            .on_key_down(cx.listener(Self::on_search_key))
            .m_2()
            .h(px(36.))
            .px_3()
            .flex()
            .items_center()
            .rounded_md()
            .bg(rgb(theme::INPUT))
            .border_1()
            .border_color(rgb(if focused { theme::ACCENT } else { theme::INPUT }))
            .child(div().flex_1().child(text_input::text("hosts-search", &self.query, tr("Find a host or ssh user@hostname..."), focused, Mode::Line, cx)))
            .child(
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
            );

        let search = text_input::field(search, "hosts-search", Mode::Line, |shell, window, _| window.focus(&shell.search_focus), cx);

        let toolbar = div()
            .px_3()
            .pb_2()
            .flex()
            .items_center()
            .gap_2()
            .border_b_1()
            .border_color(rgb(theme::TITLE_BAR))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(1.))
                    .child(tool_button("new-host", "new_host", tr("NEW HOST")).rounded_r_none().on_click(cx.listener(|shell, _, window, cx| shell.new_host(window, cx))))
                    // The split button's arrow: New Host / New Group, as in the legacy toolbar.
                    .child(
                        split_arrow("new-menu")
                            .on_click(cx.listener(|shell, event: &gpui::ClickEvent, _, cx| {
                                let at = event.position();
                                shell.open_group_menu(None, gpui::Point { x: at.x - px(20.), y: at.y + px(14.) }, cx);
                            })),
                    ),
            )
            .child(tool_button("terminal", "terminal", tr("TERMINAL")).on_click(cx.listener(|shell, _, window, cx| {
                shell.open_local_terminal(window, cx);
            })))
            .child(tool_button("serial", "serial", tr("SERIAL")).on_click(cx.listener(|shell, _, window, cx| shell.open_serial(window, cx))))
            .child(tool_button("import-ssh-config", "download", tr("Import SSH Config")).on_click(cx.listener(|shell, _, window, cx| shell.import_ssh_config(window, cx))))
            .child(div().flex_1())
            .child(self.ping_all_button(cx))
            .children(self.listing_controls("hosts", false, true, window, cx));

        let mut body = div().id("hosts-scroll").flex_1().overflow_y_scroll().px(px(super::sections::BODY_PADDING)).pb_5();

        if let Some(error) = &self.vault_error {
            body = body.child(div().pt_5().text_color(rgb(theme::TILE_UBUNTU)).child(termian_native::ui_format!("Vault: {error}", "Хранилище: {error}", error = error)));
        }

        if !self.query.trim().is_empty() {
            let results = self.vault.search(&self.query);
            body = body.child(section_title(if results.is_empty() { tr("No hosts found") } else { tr("Hosts") }));
            return div().flex_1().h_full().flex().flex_col().child(search).child(toolbar).child(
                body.child(self.cards("hosts").children(results.into_iter().map(|h| self.render_host(h, cx)))),
            );
        }

        let path = self.vault.breadcrumbs(self.group);
        if !path.is_empty() {
            body = body.child(self.render_breadcrumbs(&path, cx));
        }

        let groups = self.listed("hosts", self.vault.child_groups(self.group), |g| g.label.as_str(), |g| g.id);
        if !groups.is_empty() {
            body = body
                .child(section_title(tr("Groups")))
                .child(self.cards("hosts").children(groups.into_iter().map(|g| self.render_group(g, cx))));
        }

        let tags = &self.list.tags;
        let last = self.vault.last_connections();
        let hosts = self.listed("hosts", self.vault.child_hosts(self.group).into_iter().filter(|h| termian_native::listing::has_tags(h, tags)), |h| h.display_label(), |h| (last.get(&h.id).copied(), h.id));
        // Legacy shows a host being created as the first card, outlined.
        let draft = self.host_editor.as_ref().filter(|e| e.is_new && e.host.group == self.group).map(|e| {
            let address = e.host.address.trim();
            let title = if address.is_empty() { tr("Enter IP or Hostname...").to_owned() } else { address.to_owned() };
            card("host-draft".into(), host_tile(&e.host), title, e.host.subtitle()).border_1().border_color(rgb(theme::ACCENT))
        });
        if !hosts.is_empty() || draft.is_some() {
            body = body.child(section_title(tr("Hosts"))).child(self.cards("hosts").children(draft).children(
                hosts.into_iter().map(|h| self.render_host(h, cx)),
            ));
        }

        div().flex_1().h_full().flex().flex_col().child(search).child(toolbar).child(body)
    }

    fn render_host(&self, host: &Host, cx: &mut Context<Self>) -> Stateful<Div> {
        let id = host.id;
        let group = SharedString::from(format!("host-card-{id}"));
        // The pencil shows on hover, as the legacy entity cell's edit button.
        let edit = div()
            .id(SharedString::from(format!("host-edit-{id}")))
            .size(px(28.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded_md()
            .invisible()
            .group_hover(group.clone(), |s| s.visible())
            .icon_feedback()
            .child(svg().path(icon("edit")).size(px(12.)).text_color(rgb(theme::TEXT)))
            .on_click(cx.listener(move |shell, _, window, cx| {
                cx.stop_propagation();
                shell.edit_host(id, window, cx);
            }));
        // Legacy outlines the host connected last.
        let last = self.vault.last_connected_host() == Some(id);
        super::keyboard::target(card(format!("host-{id}").into(), host_tile(host), host.display_label().to_owned(), host.subtitle()))
            .when(last, |d| d.border_1().border_color(rgb(theme::ACCENT)))
            .group(group)
            .child(edit)
            .child(self.ping_dot(host, cx))
            .on_click(cx.listener(move |shell, _, window, cx| {
                shell.connect_host(id, window, cx);
            }))
            .on_mouse_down(gpui::MouseButton::Right, cx.listener(move |shell, event: &gpui::MouseDownEvent, _, cx| {
                shell.open_host_menu(id, event, cx);
            }))
    }

    fn render_group(&self, group: &Group, cx: &mut Context<Self>) -> Stateful<Div> {
        let id = group.id;
        let count = self.vault.hosts_under(Some(id)).len();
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
            .child(svg().path(icon("edit")).size(px(12.)).text_color(rgb(theme::TEXT)))
            .on_click(cx.listener(move |shell, _, window, cx| {
                cx.stop_propagation();
                shell.edit_group(id, window, cx);
            }));
        super::keyboard::target(card(format!("group-{id}").into(), tile("group", theme::TILE_BLUE), group.label.clone(), format!("{count} {noun}")))
            .group(hover)
            .child(edit)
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
        let mut row = div().pt_5().flex().items_center().gap_2().text_sm().child(crumb("crumb-root", tr("All hosts").into(), None, cx));
        for (i, group) in path.iter().enumerate() {
            row = row.child(div().text_color(rgb(theme::TEXT_MUTED)).child("›"));
            row = if i + 1 == path.len() {
                row.child(div().text_color(rgb(theme::TEXT_MUTED)).child(group.label.clone()))
            } else {
                row.child(crumb(&format!("crumb-{}", group.id), group.label.clone(), Some(group.id), cx))
            };
        }
        row
    }
}
