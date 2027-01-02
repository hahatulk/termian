//! New Tab, as in the legacy client: the "Search hosts or tabs" field on
//! top (it opens the command palette), "Workspace templates" (click
//! selects, double click or Enter opens; rename and delete on hover), then
//! "Recent connections" (click selects, double click or Restore connects,
//! «Create a workspace» saves the selection as a template), or the "Recent
//! sessions" empty state when there is neither.

use termian_native::language::text as tr;
use crate::ui::appearance::rgb;
use gpui::{div, prelude::*, px, AnyElement, ClickEvent, Context, Div, FontWeight, KeyDownEvent, SharedString, Window};
use termian_native::theme;
use termian_native::vault::HostId;
use termian_native::workspace_template::{self as templates, Target, TemplateTerminal, WorkspaceTemplate};

use super::dialog::{self, Key, Kind};
use super::pointer::PointerFeedback;
use super::text_input::{self, Mode};
use crate::Shell;

/// State of the New Tab screen; one is shared by every New Tab.
#[derive(Default)]
pub struct Launcher {
    desktop_error: Option<String>,
    query: String,
    selected: Vec<HostId>,
    template: Option<u64>,
    /// A template being renamed and the text typed so far.
    renaming: Option<(u64, String)>,
}

#[cfg(target_os = "macos")]
pub const PALETTE_SHORTCUT: &str = "⌘+K";
#[cfg(not(target_os = "macos"))]
pub const PALETTE_SHORTCUT: &str = "Ctrl+K";

impl Shell {
    /// Connects from a New Tab: the session takes the New Tab's place.
    pub(super) fn launch(&mut self, hosts: Vec<HostId>, window: &mut Window, cx: &mut Context<Self>) {
        let launcher = self.tabs.active().id;
        self.choose_route(&hosts.clone(), window, cx, move |sh, route, w, cx| {
            for host in hosts {
                sh.connect_host_via(host, None, route, w, cx);
            }
            sh.finish_launch(launcher, cx);
        });
    }

    /// Legacy rename: Enter keeps a non-empty name; Escape restores the old
    /// one, and a new template without a name gets the default one.
    fn finish_rename(&mut self, keep: bool) {
        let Some((id, text)) = self.launcher.renaming.take() else { return };
        let Some(mut template) = templates::templates(&self.vault).into_iter().find(|t| t.id == id) else { return };
        let text = text.trim();
        if keep && !text.is_empty() {
            template.label = text.to_owned();
        } else if template.label.is_empty() {
            template.label = templates::DEFAULT_NAME.to_owned();
        } else {
            return;
        }
        templates::save(&mut self.vault, &template);
        self.save_vault();
    }

    /// «Create a workspace»: the selected connections as a template without a
    /// name, which is renamed at once.
    fn create_workspace(&mut self, cx: &mut Context<Self>) {
        let terminals: Vec<TemplateTerminal> = self.launcher.selected.iter().map(|host| TemplateTerminal::new(Target::Host(*host))).collect();
        if terminals.is_empty() {
            return;
        }
        let id = templates::next_id(&self.vault);
        let template = WorkspaceTemplate { id, label: String::new(), view_mode: Default::default(), workspace_terminals: terminals, workspace_layout: None, extra: Default::default() };
        templates::save(&mut self.vault, &template);
        self.save_vault();
        self.launcher.selected.clear();
        self.launcher.template = Some(id);
        self.launcher.renaming = Some((id, String::new()));
        cx.notify();
    }

    fn open_selected_template(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let launcher = self.tabs.active().id;
        let Some(template) = templates::templates(&self.vault).into_iter().find(|t| t.id == id) else { return };
        let hosts: Vec<_> = template.workspace_terminals.iter().filter_map(|t| match t.target(&self.vault)? {
            Target::Host(host) => Some(host),
            Target::Local => None,
        }).collect();
        self.choose_route(&hosts, window, cx, move |sh, route, w, cx| {
            sh.open_template(template, route, w, cx);
            sh.finish_launch(launcher, cx);
        });
    }

    fn finish_launch(&mut self, launcher: termian_native::tabs::TabId, cx: &mut Context<Self>) {
        if self.tabs.all().iter().any(|t| t.id == launcher) && self.tabs.active().id != launcher {
            self.tabs.close(launcher);
        }
        self.launcher = Launcher::default();
        cx.notify();
    }

    fn on_launcher_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((_, text)) = self.launcher.renaming.as_mut() {
            match text_input::edit("workspace-label", Some(text), &event.keystroke, Mode::Line, cx) {
                Key::Enter => {
                    if !text.trim().is_empty() {
                        self.finish_rename(true);
                    }
                }
                Key::Escape => self.finish_rename(false),
                Key::Edited => {}
                Key::Ignored => return,
            }
            cx.stop_propagation();
            cx.notify();
            return;
        }
        match text_input::edit("launcher-search", Some(&mut self.launcher.query), &event.keystroke, Mode::Line, cx) {
            // Typing goes to the command palette, as the legacy field does.
            Key::Edited => {
                let query = std::mem::take(&mut self.launcher.query);
                self.open_palette(query, window, cx);
            }
            Key::Enter => {
                let hosts = self.launcher.selected.clone();
                if let Some(id) = self.launcher.template {
                    self.open_selected_template(id, window, cx);
                } else if !hosts.is_empty() {
                    self.launch(hosts, window, cx);
                }
            }
            Key::Escape => {
                self.launcher.query.clear();
                self.launcher.selected.clear();
                self.launcher.template = None;
            }
            Key::Ignored => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn launcher_row(&self, id: HostId, selected: bool, striped: bool, cx: &mut Context<Self>) -> Option<gpui::Stateful<Div>> {
        let host = self.vault.host(id)?;
        Some(
            div()
                .id(SharedString::from(format!("recent-{id}")))
                // Legacy: compact rows with a small tile, every other one striped.
                .h(px(38.))
                .px(px(10.))
                .flex()
                .items_center()
                .gap(px(10.))
                .rounded(px(8.))
                .text_sm()
                .when(selected, |d| d.bg(rgb(theme::SURFACE_ACTIVE)))
                .when(!selected && striped, |d| d.bg(rgb(theme::INPUT)))
                .surface_feedback(if selected { theme::SURFACE_ACTIVE } else if striped { theme::INPUT } else { theme::SURFACE })
                .child(self.host_tile_sized(host, 24., 14.).rounded(px(5.)))
                .child(div().flex_1().min_w_0().truncate().text_color(rgb(theme::TEXT)).child(host.display_label().to_owned()))
                .child(div().flex_none().text_xs().text_color(rgb(theme::TEXT_MUTED)).child(self.vault.host_location(host)))
                .on_click(cx.listener(move |shell, event: &ClickEvent, window, cx| {
                    if matches!(event, ClickEvent::Keyboard(key) if key.button == gpui::KeyboardButton::Enter)
                        || (!event.is_keyboard() && !event.modifiers().secondary() && !event.modifiers().shift) {
                        shell.launch(vec![id], window, cx);
                        return;
                    }
                    shell.finish_rename(false);
                    shell.launcher.template = None;
                    let selected = &mut shell.launcher.selected;
                    if event.modifiers().secondary() || event.modifiers().shift {
                        match selected.iter().position(|s| *s == id) {
                            Some(at) => {
                                selected.remove(at);
                            }
                            None => selected.push(id),
                        }
                    } else {
                        *selected = vec![id];
                    }
                    window.focus(&shell.launcher_focus);
                    cx.notify();
                })),
        )
    }

    fn template_row(&self, template: &WorkspaceTemplate, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let id = template.id;
        let selected = self.launcher.template == Some(id);
        let renaming = self.launcher.renaming.as_ref().filter(|(r, _)| *r == id).map(|(_, text)| text.clone());
        let action = |name: &str, icon: &'static str, danger: bool| {
            div()
                .id(SharedString::from(format!("template-{name}-{id}")))
                .size(px(20.))
                .flex()
                .items_center()
                .justify_center()
                .child(gpui::svg().path(super::assets::icon(icon)).size(px(14.)).text_color(rgb(if selected { theme::ACCENT } else { theme::TEXT_MUTED })))
                .rounded_sm()
                .menu_feedback(danger)
        };
        let label = match &renaming {
            Some(text) => {
                let field = div().id("workspace-label").flex_1().min_w_0()
                    .child(text_input::text("workspace-label", text, tr("New Workspace"), true, Mode::Line, cx));
                text_input::field(field, "workspace-label", Mode::Line, |shell, window, _| window.focus(&shell.launcher_focus), cx).into_any_element()
            }
            None => div().flex_1().min_w_0().truncate().text_color(rgb(theme::TEXT)).child(template.label.clone()).into_any_element(),
        };
        div()
            .id(SharedString::from(format!("template-{id}")))
            .group("template-row")
            .h(px(48.))
            .px_2()
            .flex()
            .items_center()
            .gap_3()
            .rounded(px(18.))
            .when(selected && renaming.is_none(), |d| d.bg(rgb(theme::SURFACE_ACTIVE)))
            .when(renaming.is_none(), |d| d.surface_feedback(if selected { theme::SURFACE_ACTIVE } else { theme::SURFACE }))
            .child(
                div()
                    .size(px(32.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(12.))
                    .bg(rgb(theme::TITLE_BAR))
                    .child(gpui::svg().path(super::assets::icon("workspace")).size(px(16.)).text_color(rgb(theme::ACCENT))),
            )
            .child(label)
            .when(renaming.is_none(), |d| {
                d.child(div().flex_none().text_sm().text_color(rgb(theme::TEXT_MUTED)).group_hover("template-row", |s| s.invisible()).child(template.connections()))
                    .child(
                        div()
                            .absolute()
                            .right(px(8.))
                            .flex()
                            .gap(px(5.))
                            .invisible()
                            .group_hover("template-row", |s| s.visible())
                            .child(action("rename", "edit", false).on_click(cx.listener(move |shell, _, window, cx| {
                                cx.stop_propagation();
                                shell.finish_rename(false);
                                let label = templates::templates(&shell.vault).into_iter().find(|t| t.id == id).map(|t| t.label).unwrap_or_default();
                                shell.launcher.template = Some(id);
                                shell.launcher.renaming = Some((id, label));
                                window.focus(&shell.launcher_focus);
                                cx.notify();
                            })))
                            .child(action("delete", "close", true).on_click(cx.listener(move |shell, _, _, cx| {
                                cx.stop_propagation();
                                templates::remove(&mut shell.vault, id);
                                shell.save_vault();
                                if shell.launcher.template == Some(id) {
                                    shell.launcher.template = None;
                                }
                                cx.notify();
                            }))),
                    )
            })
            .relative()
            .on_click(cx.listener(move |shell, event: &ClickEvent, window, cx| {
                if shell.launcher.renaming.as_ref().is_some_and(|(r, _)| *r == id) {
                    return;
                }
                shell.finish_rename(false);
                if event.is_keyboard() || event.click_count() >= 2 {
                    shell.open_selected_template(id, window, cx);
                    return;
                }
                shell.launcher.selected.clear();
                shell.launcher.template = Some(id);
                window.focus(&shell.launcher_focus);
                cx.notify();
            }))
    }

    pub fn render_launcher(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let focused = self.launcher_focus.is_focused(window);
        let query = &self.launcher.query;
        let search = div()
            .id("launcher-search")
            .w_full()
            .h(px(44.))
            .px_3()
            .flex()
            .items_center()
            .rounded_full()
            .bg(rgb(theme::INPUT))
            .border_1()
            .border_color(rgb(if focused { theme::ACCENT } else { theme::DIALOG_ROW }))
            .surface_feedback(theme::INPUT)
            .child(div().flex_1().child(text_input::text("launcher-search", query, tr("Search hosts or tabs"), focused, Mode::Line, cx)))
            .child(div().mx(px(5.)).text_color(rgb(theme::TEXT_MUTED)).child(PALETTE_SHORTCUT))
            .on_click(cx.listener(|shell, _, window, cx| shell.open_palette(String::new(), window, cx)));

        let servers=dialog::button("open-local-servers",tr("Local Servers"),Kind::Regular,false).on_click(cx.listener(|shell,_,_,cx|{
            shell.launcher.desktop_error=super::remote_desktop::Windows::open_servers(cx).err().map(|e|e.to_string());cx.notify();
        }));
        let files = dialog::button("open-file-clients", tr("File Clients"), Kind::Regular, false)
            .on_click(cx.listener(|shell, _, _, cx| {
                shell.launcher.desktop_error = super::remote_desktop::Windows::open_file_clients(cx).err().map(|error| error.to_string());
                cx.notify();
            }));
        let diagnostics = dialog::button("open-network-diagnostics", tr("Network Diagnostics"), Kind::Regular, false)
            .on_click(cx.listener(|shell, _, _, cx| {
                shell.launcher.desktop_error = crate::network_diagnostics::open().err().map(|error| error.to_string());
                cx.notify();
            }));
        let section = |title: &str, actions: Vec<AnyElement>| {
            div()
                .w_full()
                .p(px(15.))
                .flex()
                .flex_col()
                .gap(px(10.))
                .rounded(px(20.))
                .bg(rgb(theme::SURFACE))
                .child(div().flex().items_center().gap(px(10.)).child(div().flex_1().font_weight(FontWeight::BOLD).text_color(rgb(theme::TEXT)).child(title.to_owned())).children(actions))
        };

        let saved = templates::templates(&self.vault);
        let body = {
            let recent: Vec<HostId> = self.vault.recent_hosts().iter().map(|h| h.id).collect();
            if recent.is_empty() && saved.is_empty() {
                div()
                    .w_full()
                    .pt(px(16.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_3()
                    .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).text_color(rgb(theme::TEXT)).child(tr("Recent sessions")))
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(theme::TEXT_MUTED))
                            .child(termian_native::ui_format!("Your recent sessions will be visible here. In the meantime, start connecting with {PALETTE_SHORTCUT}", "Здесь появятся недавние сеансы. Для подключения нажмите {PALETTE_SHORTCUT}", PALETTE_SHORTCUT = PALETTE_SHORTCUT)),
                    )
            } else {
                let any = !self.launcher.selected.is_empty();
                // Greyed like legacy until a connection is selected.
                let restore = dialog::button("recent-restore", tr("Restore"), if any { Kind::Accent } else { Kind::Regular }, !any)
                    .h(px(30.))
                    .px_3()
                    .when(any, |d| {
                        d.on_click(cx.listener(|shell, _, window, cx| {
                            let hosts = shell.launcher.selected.clone();
                            shell.launch(hosts, window, cx);
                        }))
                    })
                    .into_any_element();
                let create = dialog::button("recent-create-workspace", tr("Create a workspace"), Kind::Regular, !any)
                    .h(px(30.))
                    .px_3()
                    .when(any, |d| d.on_click(cx.listener(|shell, _, _, cx| shell.create_workspace(cx))))
                    .into_any_element();
                let workspaces = (!saved.is_empty()).then(|| section(tr("Workspace templates"), Vec::new()).children(saved.iter().map(|t| self.template_row(t, cx))));
                let recent = (!recent.is_empty()).then(|| {
                    section(tr("Recent connections"), vec![create, restore])
                        .children(recent.into_iter().enumerate().filter_map(|(i, id)| self.launcher_row(id, self.launcher.selected.contains(&id), i % 2 == 1, cx)))
                });
                div().w_full().flex().flex_col().gap(px(12.)).children(workspaces).children(recent)
            }
        };

        div()
            .id("launcher")
            .track_focus(&self.launcher_focus)
            .on_key_down(cx.listener(Self::on_launcher_key))
            .size_full()
            .overflow_y_scroll()
            .p(px(12.))
            .child(div().max_w(px(720.)).w_full().mx_auto().flex().flex_col().gap(px(12.)).child(search).child(diagnostics).child(servers).child(files).children(self.launcher.desktop_error.clone()).child(body))
            .into_any_element()
    }
}
