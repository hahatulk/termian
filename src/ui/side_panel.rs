//! The terminal side panel («Show Terminal Side-panel»), as in legacy:
//! a Snippets tab (search, packages that expand, click shows the whole
//! script, double click runs; right click: Run, Edit, Run in all tabs, Paste,
//! Copy, View more) and a History tab (Shell History with PASTE and SAVE),
//! after the Terminal tab (Search terminal and Autocomplete).

use termian_native::language::text as tr;
use std::collections::HashSet;

use gpui::{div, prelude::*, px, rgb, svg, AnyElement, ClickEvent, ClipboardItem, Context, Div, FocusHandle, FontWeight, KeyDownEvent, MouseButton, MouseDownEvent, Pixels, Point, SharedString, Window};
use termian_native::terminal_settings::{self, FONT_FAMILIES, MAX_FONT_SIZE, MIN_FONT_SIZE};
use termian_native::theme;
use termian_native::vault::{Snippet, ShellCommand};

use super::assets::icon;
use super::dialog::Key;
use super::host_editor::{menu_panel, menu_row};
use super::hosts::Section;
use super::pointer::PointerFeedback;
use super::text_input::{self, Mode};
use crate::Shell;

pub const WIDTH: f32 = 340.;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum Tab {
    #[default]
    Terminal,
    Snippets,
    History,
    Passwords,
    Theme,
    Assistant,
}

#[derive(Default)]
pub struct SidePanel {
    cpu: Option<(gpui::EntityId, u64, String)>,
    tab: Tab,
    search: String,
    selected: Option<u64>,
    expanded: HashSet<u64>,
    menu: Option<(u64, Point<Pixels>)>,
    /// History row being saved as a snippet, with the label typed so far.
    saving: Option<(usize, String)>,
    saved: Vec<usize>,
    font_open: bool,
    fonts_list_open: bool,
    autocomplete_open: bool,
}

/// Snippets and packages matching the search, as legacy filters them:
/// a package is shown when its name or one of its snippets matches, and
/// expands by itself while searching.
fn matches(snippet: &Snippet, needle: &str) -> bool {
    needle.is_empty() || snippet.display_label().to_lowercase().contains(needle) || snippet.script.to_lowercase().contains(needle)
}

impl Shell {
    pub fn toggle_side_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.side_panel = match self.side_panel.take() {
            Some(_) => None,
            None => Some(SidePanel::default()),
        };
        if self.side_panel.is_none() {
            if let Some(view) = self.focused_view(self.tabs.active().id) {
                view.read(cx).focus(window);
            }
        }
        cx.notify();
    }

    /// The title bar button, shown on terminal tabs.
    pub fn render_side_panel_button(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .id("side-panel-toggle")
            .size(px(30.))
            .flex()
            .items_center()
            .justify_center()
            .rounded_md()
            .icon_feedback()
            .child(svg().path(icon("side_panel")).w(px(18.)).h(px(14.)).text_color(rgb(if self.side_panel.is_some() { theme::TEXT } else { theme::TEXT_MUTED })))
            .on_click(cx.listener(|shell, _, window, cx| shell.toggle_side_panel(window, cx)))
            .into_any_element()
    }

    pub(super) fn active_terminal(&self) -> Option<gpui::Entity<super::terminal_view::TerminalView>> {
        self.focused_view(self.tabs.active().id)
    }

    /// Run types the script and Enter; Paste only types it.
    fn panel_send(&mut self, script: &str, run: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(view) = self.active_terminal() {
            view.update(cx, |view, _| if run { view.run(script) } else { view.paste(script) });
            view.read(cx).focus(window);
        }
        if let Some(panel) = &mut self.side_panel {
            panel.menu = None;
        }
        cx.notify();
    }

    fn run_in_all_tabs(&mut self, script: &str, cx: &mut Context<Self>) {
        for view in self.all_views() {
            view.update(cx, |view, _| view.run(script));
        }
        if let Some(panel) = &mut self.side_panel {
            panel.menu = None;
        }
        cx.notify();
    }

    /// Edit and New Snippet use the Snippets screen's form.
    fn panel_edit_snippet(&mut self, id: Option<u64>, window: &mut Window, cx: &mut Context<Self>) {
        let vaults = self.tabs.all()[0].id;
        self.tabs.activate(vaults);
        self.section = Section::Snippets;
        match id {
            Some(id) => self.edit_snippet(id, window, cx),
            None => self.new_snippet(window, cx),
        }
    }

    fn on_side_panel_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.side_panel.as_ref().is_some_and(|p| p.tab == Tab::Assistant) {
            self.assistant_key(event, cx);
            return;
        }
        let Some(panel) = &mut self.side_panel else { return };
        // ↑/↓ step through the themes, as in the legacy list.
        if panel.tab == Tab::Theme {
            let step = match event.keystroke.key.as_str() {
                "up" => -1,
                "down" => 1,
                _ => return,
            };
            let themes = terminal_settings::themes();
            let current_name = self.vault.terminal.theme().name.clone();
            let current = themes.iter().position(|t| t.name == current_name).unwrap_or(0) as i32;
            let next = themes[(current + step).rem_euclid(themes.len() as i32) as usize].name.to_lowercase();
            self.update_terminal(|t| t.color_scheme = next, cx);
            cx.stop_propagation();
            return;
        }
        let key = if panel.saving.is_some() { "panel-label" } else { "panel-search" };
        let target = match &mut panel.saving {
            Some((_, label)) => label,
            None => &mut panel.search,
        };
        match text_input::edit(key, Some(target), &event.keystroke, Mode::Line, cx) {
            Key::Enter => {
                if let Some((row, label)) = panel.saving.take() {
                    self.save_panel_history(row, label);
                }
            }
            Key::Escape => {
                if panel.saving.take().is_none() {
                    panel.search.clear();
                }
            }
            Key::Edited => {}
            Key::Ignored => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn save_panel_history(&mut self, row: usize, label: String) {
        let Some(command) = self.vault.shell_history.get(row) else { return };
        let snippet = Snippet { id: self.vault.next_id(), label, script: command.script.clone(), ..Snippet::default() };
        self.vault.save_snippet(snippet);
        if let Some(panel) = &mut self.side_panel {
            panel.saved.push(row);
        }
        self.save_vault();
    }

    pub(super) fn panel_colors(&self, cx: &gpui::App) -> theme::Chrome {
        self.chrome(cx).unwrap_or_else(|| theme::Chrome::from_terminal(theme::BACKGROUND))
    }

    pub fn render_side_panel(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let chrome = self.panel_colors(cx);
        let panel = self.side_panel.as_ref()?;
        let tab = |id: &str, name: &str, which: Tab, cx: &mut Context<Self>| {
            let active = panel.tab == which;
            // Legacy: small icon buttons in a row on the left.
            div()
                .id(SharedString::from(id.to_owned()))
                .size(px(30.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_md()
                .when(active, |d| d.bg(rgb(chrome.tab_active)))
                .surface_feedback(if active { chrome.tab_active } else { chrome.panel })
                .child(svg().path(icon(name)).size(px(16.)).text_color(rgb(if active { theme::TEXT } else { theme::TEXT_MUTED })))
                .on_click(cx.listener(move |shell, _, window, cx| {
                    if let Some(panel) = &mut shell.side_panel {
                        panel.tab = which;
                        if which == Tab::Assistant {
                            window.focus(&shell.panel_focus);
                        }
                        panel.menu = None;
                        panel.saving = None;
                    }
                    cx.notify();
                }))
        };
        let tabs = div().flex().gap(px(6.)).child(tab("panel-tab-terminal", "navigate", Tab::Terminal, cx)).child(tab("panel-tab-snippets", "snippets", Tab::Snippets, cx)).child(tab("panel-tab-history", "logs", Tab::History, cx)).child(tab("panel-tab-passwords", "keychain", Tab::Passwords, cx)).child(tab("panel-tab-theme", "theme", Tab::Theme, cx)).child(tab("panel-tab-assistant", "agent", Tab::Assistant, cx).tooltip(|_, cx| cx.new(|_| super::cloud::Tooltip(tr("AI assistant").into())).into()));
        let body = match panel.tab {
            Tab::Terminal => div().flex_1().min_h_0().child(div().id("terminal-panel-scroll").h_full().p(px(2.)).overflow_y_scroll()
                .child(self.render_panel_terminal(panel, cx))),
            Tab::Snippets => self.render_panel_snippets(panel, &self.panel_focus, window, cx),
            Tab::History => self.render_panel_history(panel, cx),
            Tab::Passwords => self.render_panel_passwords(cx),
            Tab::Theme => self.render_panel_theme(panel, cx),
            Tab::Assistant => self.render_assistant(window, cx),
        };
        let menu = panel.menu.map(|(id, at)| self.render_panel_menu(id, at, cx));
        let reveal = super::motion::page(body, ("side-panel-page", panel.tab as usize));
        Some(
            div()
                .id("side-panel")
                .track_focus(&self.panel_focus)
                .on_key_down(cx.listener(Self::on_side_panel_key))
                .w(px(WIDTH))
                .h_full()
                .flex_none()
                .p(px(10.))
                .flex()
                .flex_col()
                .gap(px(12.))
                .bg(rgb(chrome.panel))
                .text_color(rgb(chrome.text))
                .border_l_1()
                .border_color(rgb(chrome.divider))
                .text_sm()
                .child(tabs)
                .child(reveal)
                .children(menu)
                .into_any_element(),
        )
    }

    fn render_panel_snippets(&self, panel: &SidePanel, focus: &FocusHandle, window: &Window, cx: &mut Context<Self>) -> Div {
        let chrome = self.panel_colors(cx);
        let needle = panel.search.trim().to_lowercase();
        let focused = focus.is_focused(window) && panel.saving.is_none();
        let new = div()
            .id("panel-new-snippet")
            .surface_feedback(chrome.input)
            .h(px(30.))
            .px_2()
            .flex()
            .items_center()
            .gap_1()
            .rounded_md()
            .bg(rgb(chrome.input))
            .text_xs()
            .font_weight(FontWeight::BOLD)
            .text_color(rgb(theme::TEXT))
            .child(svg().path(icon("snippets")).size(px(14.)).text_color(rgb(theme::TEXT)))
            .child(tr("New Snippet"))
            .on_click(cx.listener(|shell, _, window, cx| shell.panel_edit_snippet(None, window, cx)));
        let empty = panel.search.is_empty();
        let search = div()
            .id("panel-search")
            .flex_1()
            .h(px(30.))
            .px_2()
            .flex()
            .items_center()
            .gap_2()
            .rounded_md()
            .bg(rgb(chrome.input))
            .border_1()
            .border_color(rgb(if focused { theme::ACCENT } else { chrome.input }))
            .child(svg().path(icon("search")).size(px(12.)).text_color(rgb(theme::TEXT_MUTED)))
            .child(text_input::text("panel-search", &panel.search, tr("Search"), focused, Mode::Line, cx));
        let search = text_input::field(search, "panel-search", Mode::Line, |shell, window, _| window.focus(&shell.panel_focus), cx);
        let header = div().flex().gap_2().when(empty, |d| d.child(new)).child(search);

        let mut list = div().id("panel-snippets").flex_1().p(px(2.)).overflow_y_scroll().flex().flex_col().gap(px(4.));
        let mut any = false;
        for package in &self.vault.packages {
            let snippets: Vec<&Snippet> = self.vault.snippets.iter().filter(|s| s.package == Some(package.id) && matches(s, &needle)).collect();
            if !needle.is_empty() && snippets.is_empty() && !package.label.to_lowercase().contains(&needle) {
                continue;
            }
            any = true;
            let id = package.id;
            let open = panel.expanded.contains(&id) || (!needle.is_empty() && !snippets.is_empty());
            let count = self.vault.package_snippet_count(id);
            list = list.child(
                div()
                    .id(SharedString::from(format!("panel-package-{id}")))
                    .px_2()
                    .py(px(8.))
                    .flex()
                    .items_center()
                    .gap_2()
                    .rounded_md()
                    .hover(move |s| s.bg(rgb(chrome.tab)))
                    .child(svg().path(icon("snippets_package")).size(px(16.)).text_color(rgb(theme::TEXT)))
                    .child(div().flex_1().min_w_0().flex().flex_col().child(div().truncate().text_color(rgb(theme::TEXT)).child(package.label.clone())).child(div().text_xs().text_color(rgb(theme::TEXT_MUTED)).child(format!("{count} {}", if count == 1 { "snippet" } else { "snippets" }))))
                    .child(
                        svg()
                            .path(icon("caret_down"))
                            .size(px(10.))
                            .text_color(rgb(theme::TEXT_MUTED))
                            .when(open, |d| d.with_transformation(gpui::Transformation::rotate(gpui::radians(std::f32::consts::PI)))),
                    )
                    .on_click(cx.listener(move |shell, _, _, cx| {
                        if let Some(panel) = &mut shell.side_panel {
                            if !panel.expanded.remove(&id) {
                                panel.expanded.insert(id);
                            }
                        }
                        cx.notify();
                    })),
            );
            if open {
                for snippet in snippets {
                    list = list.child(self.render_panel_snippet(panel, snippet, true, cx));
                }
            }
        }
        for snippet in self.vault.snippets.iter().filter(|s| s.package.is_none() && matches(s, &needle)) {
            any = true;
            list = list.child(self.render_panel_snippet(panel, snippet, false, cx));
        }
        let body = if any {
            list.into_any_element()
        } else if needle.is_empty() {
            div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2()
                .text_center()
                .child(div().text_color(rgb(theme::TEXT)).child(tr("Create snippets from your commands")))
                .child(div().text_xs().text_color(rgb(theme::TEXT_MUTED)).child(tr("Store your most used commands to reuse them in one click.")))
                .into_any_element()
        } else {
            div().flex_1().pt_5().text_center().text_color(rgb(theme::TEXT_MUTED)).child(tr("No results")).into_any_element()
        };
        div().flex_1().min_h_0().flex().flex_col().gap(px(12.)).child(header).child(body)
    }

    fn render_panel_snippet(&self, panel: &SidePanel, snippet: &Snippet, nested: bool, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let chrome = self.panel_colors(cx);
        let id = snippet.id;
        let selected = panel.selected == Some(id);
        div()
            .id(SharedString::from(format!("panel-snippet-{id}")))
            .when(nested, |d| d.ml(px(16.)))
            .px_2()
            .py(px(8.))
            .flex()
            .flex_col()
            .gap_1()
            .rounded_md()
            .when(selected, |d| d.bg(rgb(chrome.tab_active)))
            .hover(move |s| s.bg(rgb(chrome.tab)))
            .child(div().truncate().text_color(rgb(theme::TEXT)).child(snippet.display_label().to_owned()))
            .child(
                div()
                    .font_family("Menlo")
                    .text_xs()
                    .text_color(rgb(theme::TEXT_MUTED))
                    .when(!selected, |d| d.truncate())
                    .child(if selected { snippet.script.clone() } else { snippet.script.lines().next().unwrap_or("").to_owned() }),
            )
            .on_click(cx.listener(move |shell, event: &ClickEvent, window, cx| {
                if event.click_count() >= 2 {
                    if let Some(script) = shell.vault.snippet(id).map(|s| s.script.clone()) {
                        shell.panel_send(&script, true, window, cx);
                    }
                    return;
                }
                if let Some(panel) = &mut shell.side_panel {
                    panel.selected = if panel.selected == Some(id) { None } else { Some(id) };
                }
                cx.notify();
            }))
            .on_mouse_down(MouseButton::Right, cx.listener(move |shell, event: &MouseDownEvent, _, cx| {
                if let Some(panel) = &mut shell.side_panel {
                    panel.menu = Some((id, event.position));
                }
                cx.notify();
            }))
    }

    fn render_panel_menu(&self, id: u64, at: Point<Pixels>, cx: &mut Context<Self>) -> AnyElement {
        let script = self.vault.snippet(id).map(|s| s.script.clone()).unwrap_or_default();
        let (run, all, paste, copy) = (script.clone(), script.clone(), script.clone(), script);
        let items = menu_panel("panel-snippet-menu")
            .child(menu_row("panel-menu-run".into(), tr("Run"), false, false).on_click(cx.listener(move |shell, _, window, cx| shell.panel_send(&run, true, window, cx))))
            .child(menu_row("panel-menu-edit".into(), tr("Edit"), false, false).on_click(cx.listener(move |shell, _, window, cx| shell.panel_edit_snippet(Some(id), window, cx))))
            .child(menu_row("panel-menu-all".into(), tr("Run in all tabs"), false, false).on_click(cx.listener(move |shell, _, _, cx| shell.run_in_all_tabs(&all, cx))))
            .child(menu_row("panel-menu-paste".into(), tr("Paste"), false, false).on_click(cx.listener(move |shell, _, window, cx| shell.panel_send(&paste, false, window, cx))))
            .child(menu_row("panel-menu-copy".into(), tr("Copy"), false, false).on_click(cx.listener(move |shell, _, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
                if let Some(panel) = &mut shell.side_panel {
                    panel.menu = None;
                }
                cx.notify();
            })))
            .child(
                menu_row("panel-menu-more".into(), "View more", false, false)
                    .child(div().flex_1())
                    .child(div().text_xs().text_color(rgb(theme::TEXT_MUTED)).child("Click"))
                    .on_click(cx.listener(move |shell, _, _, cx| {
                        if let Some(panel) = &mut shell.side_panel {
                            panel.selected = if panel.selected == Some(id) { None } else { Some(id) };
                            panel.menu = None;
                        }
                        cx.notify();
                    })),
            );
        gpui::deferred(
            div()
                .id("panel-menu-dismiss")
                .absolute()
                .inset_0()
                .occlude()
                .on_mouse_down(MouseButton::Left, cx.listener(|shell, _, _, cx| {
                    if let Some(panel) = &mut shell.side_panel {
                        panel.menu = None;
                    }
                    cx.notify();
                }))
                .child(gpui::anchored().position(at).child(super::motion::popover(items, "side-menu-enter"))),
        )
        .into_any_element()
    }

    pub(super) fn open_quick_panel(&mut self, tab: Tab, cx: &mut Context<Self>) {
        let panel = self.side_panel.get_or_insert_with(Default::default);
        panel.tab = tab;
        panel.menu = None;
        panel.saving = None;
        cx.notify();
    }

    fn render_panel_passwords(&self, cx: &mut Context<Self>) -> Div {
        let chrome = self.panel_colors(cx);
        let body = div().flex().flex_col().gap_2()
            .child(div().font_weight(FontWeight::SEMIBOLD).child(tr("Password")));
        let Some(view) = self.active_terminal().filter(|v| v.read(cx).assistant_ssh().is_some()) else {
            return body.child(tr("Connect to an SSH host first."));
        };
        let generation = view.read(cx).generation;
        let mut choices = Vec::new();
        if view.read(cx).saved_password().is_some() {
            choices.push((None, tr("Host password").to_owned(), None));
        }
        for identity in self.vault.identities.iter().filter(|i| i.is_ssh()) {
            if identity.password.as_ref().is_some_and(|s| !s.is_empty()) {
                let username = (identity.username != identity.label && !identity.username.is_empty())
                    .then(|| identity.username.clone());
                choices.push((Some(identity.id), identity.label.clone(), username));
            }
        }
        if choices.is_empty() { return body.child(tr("No saved passwords")); }
        let mut list = div().id("ssh-passwords").flex_1().min_h_0().flex().flex_col()
            .gap_1().p(px(2.)).overflow_y_scroll();
        for (index, (id, label, username)) in choices.into_iter().enumerate() {
            let target = view.clone();
            list = list.child(div().id(("paste-password", index)).flex_none()
                .flex().items_center().gap_2().px_3().py_2().rounded_md()
                .bg(rgb(chrome.tab)).surface_feedback(chrome.tab)
                .child(svg().path(icon("keychain")).size(px(16.)).flex_none().text_color(rgb(chrome.muted)))
                .child(div().flex_1().min_w_0().flex().flex_col()
                    .child(div().truncate().child(label))
                    .children(username.map(|name| div().truncate().text_xs().text_color(rgb(chrome.muted)).child(name))))
                .on_click(cx.listener(move |shell, _, window, cx| {
                    if shell.active_terminal().as_ref() != Some(&target) { return; }
                    target.update(cx, |v, _| {
                        if v.generation != generation || v.assistant_ssh().is_none() { return; }
                        let password = match id {
                            Some(id) => shell.vault.identity(id).filter(|i| i.is_ssh()).and_then(|i| i.password.as_deref()),
                            None => v.saved_password(),
                        };
                        if let Some(password) = password.filter(|s| !s.is_empty() && !s.chars().any(char::is_control)) {
                            let text = zeroize::Zeroizing::new(password.to_owned());
                            v.paste(&text);
                            v.focus(window);
                        }
                    });
                })));
        }
        body.flex_1().min_h_0().child(div().text_xs().text_color(rgb(chrome.muted))
            .child(tr("Paste only at a password prompt with echo disabled."))).child(list)
    }

    fn cpu_button(&self, panel: &SidePanel, cx: &mut Context<Self>) -> Option<AnyElement> {
        use super::dialog::{button, Kind};
        let view = self.active_terminal()?;
        view.read(cx).assistant_ssh()?;
        let generation = view.read(cx).generation;
        let id = view.entity_id();
        let label = panel.cpu.as_ref().filter(|(v, g, _)| (*v, *g) == (id, generation))
            .map_or(tr("Measure CPU (Linux)"), |(_, _, text)| text.as_str());
        Some(button("measure-cpu", label, Kind::Regular, label == "CPU…")
            .on_click(cx.listener(move |shell, _, _, cx| {
                if shell.active_terminal().as_ref() != Some(&view) || view.read(cx).generation != generation { return; }
                let Some(session) = view.read(cx).assistant_ssh() else { return };
                let Some(panel) = shell.side_panel.as_mut() else { return };
                panel.cpu = Some((id, generation, "CPU…".to_owned()));
                let reply = session.cpu_usage();
                cx.spawn(async move |this, cx| {
                    let usage = reply.await.ok().flatten();
                    let _ = this.update(cx, |shell, cx| {
                        if let Some((v, g, text)) = shell.side_panel.as_mut().and_then(|p| p.cpu.as_mut()) {
                            if (*v, *g) == (id, generation) {
                                *text = usage.map_or_else(|| tr("CPU unavailable").to_owned(), |value| format!("CPU: {value}%"));
                                cx.notify();
                            }
                        }
                    });
                }).detach();
                cx.notify();
            })).into_any_element())
    }

    fn render_panel_history(&self, panel: &SidePanel, cx: &mut Context<Self>) -> Div {
        let chrome = self.panel_colors(cx);
        // Legacy «Host History»: a saved host's own commands; everything for local and unsaved sessions.
        let host = self.workspaces.get(&self.tabs.active().id).and_then(|w| w.panes.get(&w.focused)).and_then(|p| match p.origin {
            super::workspace::Origin::Host(host) => Some(host),
            _ => None,
        });
        let commands: Vec<(usize, &ShellCommand)> = self.vault.shell_history.iter().enumerate().filter(|(_, c)| host.is_none() || c.host == host).collect();
        if commands.is_empty() {
            return div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2()
                .text_center()
                .child(div().text_color(rgb(theme::TEXT)).child(tr("You don't have shell history yet")))
                .child(div().text_xs().text_color(rgb(theme::TEXT_MUTED)).child(tr("Connect to a host via SSH to see your shell history here.")));
        }
        let button = |id: String, text: &str, accent: bool| {
            div()
                .id(SharedString::from(id))
                .h(px(22.))
                .px_2()
                .flex()
                .items_center()
                .justify_center()
                .rounded_md()
                .bg(rgb(if accent { theme::ACCENT } else { chrome.tab_active }))
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(if accent { theme::ON_ACCENT } else { chrome.text }))
                .child(text.to_owned())
        };
        let rows = commands.into_iter().map(|(i, command)| {
            let hover = SharedString::from(format!("panel-history-{i}"));
            let saving = panel.saving.as_ref().filter(|(row, _)| *row == i).map(|(_, l)| l.clone());
            let script = command.script.clone();
            let actions: AnyElement = if saving.is_some() {
                button(format!("panel-history-done-{i}"), tr("Done"), true)
                    .on_click(cx.listener(move |shell, _, _, cx| {
                        let label = shell.side_panel.as_mut().and_then(|p| p.saving.take()).map(|(_, l)| l).unwrap_or_default();
                        shell.save_panel_history(i, label);
                        cx.notify();
                    }))
                    .into_any_element()
            } else if panel.saved.contains(&i) {
                div().text_xs().text_color(rgb(theme::ACCENT)).child("saved").into_any_element()
            } else {
                div()
                    .flex()
                    .gap_1()
                    .invisible()
                    .group_hover(hover.clone(), |s| s.visible())
                    .child(button(format!("panel-history-save-{i}"), tr("SAVE"), true).on_click(cx.listener(move |shell, _, window, cx| {
                        if let Some(panel) = &mut shell.side_panel {
                            panel.saving = Some((i, String::new()));
                        }
                        window.focus(&shell.panel_focus);
                        cx.notify();
                    })))
                    .child(button(format!("panel-history-paste-{i}"), tr("PASTE"), false).on_click(cx.listener(move |shell, _, window, cx| shell.panel_send(&script, false, window, cx))))
                    .into_any_element()
            };
            let title = match saving {
                Some(label) => {
                    let input = div().id("panel-label").child(text_input::text("panel-label", &label, tr("Set a label"), true, Mode::Line, cx));
                    text_input::field(input, "panel-label", Mode::Line, |shell, window, _| window.focus(&shell.panel_focus), cx).into_any_element()
                }
                None => div().truncate().font_family("Menlo").text_xs().text_color(rgb(theme::TEXT)).child(command.script.clone()).into_any_element(),
            };
            div().id(hover.clone()).group(hover).px_2().py(px(8.)).flex().items_center().gap_2().rounded_md().hover(move |s| s.bg(rgb(chrome.tab))).child(div().flex_1().min_w_0().child(title)).child(actions)
        });
        div().flex_1().min_h_0().child(div().id("panel-history").size_full().p(px(2.)).overflow_y_scroll().flex().flex_col().children(rows))
    }

    /// Theme: «Font» (family and Text Size) and «Themes»; both change
    /// Settings → Terminal and every open terminal, as the legacy global theme does.
    /// Legacy «Terminal» tab: Search terminal (opens the terminal's search bar,
    /// ↑/↓ step through matches) and the Autocomplete setting.
    fn render_panel_terminal(&self, panel: &SidePanel, cx: &mut Context<Self>) -> Div {
        let chrome = self.panel_colors(cx);
        let step = |id: &str, previous: bool, cx: &mut Context<Self>| {
            let caret = svg().path(icon("caret_down")).w(px(9.)).h(px(6.)).text_color(rgb(theme::TEXT_MUTED));
            div()
                .id(SharedString::from(id.to_owned()))
                .size(px(20.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_sm()
                .hover(move |s| s.bg(rgb(chrome.tab_active)))
                .child(if previous { caret.with_transformation(gpui::Transformation::rotate(gpui::percentage(0.5))) } else { caret })
                .on_click(cx.listener(move |shell, _, window, cx| {
                    if let Some(view) = shell.active_terminal() {
                        view.update(cx, |view, cx| {
                            view.open_search(window, cx);
                            view.step_search(previous, cx);
                        });
                    }
                }))
        };
        let search = div()
            .id("panel-terminal-search")
            .surface_feedback(chrome.input)
            .h(px(32.))
            .px_2()
            .flex()
            .items_center()
            .gap_2()
            .rounded(px(5.))
            .bg(rgb(chrome.input))
            .child(svg().path(icon("search")).size(px(14.)).text_color(rgb(theme::TEXT_MUTED)))
            .child(div().flex_1().text_xs().text_color(rgb(theme::TEXT_MUTED)).child(termian_native::ui_format!("Search terminal - {}", "Поиск в терминале: {}", if cfg!(target_os = "macos") { "⌘ + F" } else { "Ctrl + F" })))
            .on_click(cx.listener(|shell, _, window, cx| {
                if let Some(view) = shell.active_terminal() {
                    view.update(cx, |view, cx| view.open_search(window, cx));
                }
            }))
            .child(step("panel-terminal-search-prev", true, cx))
            .child(step("panel-terminal-search-next", false, cx));
        let on = self.vault.terminal.autocomplete;
        let open = panel.autocomplete_open;
        let caret = svg().path(icon("caret_down")).w(px(9.)).h(px(6.)).text_color(rgb(theme::TEXT));
        let autocomplete = div()
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .text_color(rgb(theme::TEXT))
                    .child(tr("Autocomplete"))
                    .child(div().px(px(4.)).rounded(px(3.)).border_1().border_color(rgb(theme::TEXT_MUTED)).text_size(px(9.)).font_weight(FontWeight::BOLD).text_color(rgb(theme::TEXT_MUTED)).child("BETA")),
            )
            .child(
                div()
                    .id("panel-autocomplete")
                    .rounded_sm().icon_feedback()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .cursor_pointer()
                    .text_color(rgb(theme::TEXT))
                    .child(if on { tr("Enabled") } else { tr("Disabled") })
                    .child(if open { caret.with_transformation(gpui::Transformation::rotate(gpui::percentage(0.5))) } else { caret })
                    .on_click(cx.listener(|shell, _, _, cx| {
                        if let Some(panel) = &mut shell.side_panel {
                            panel.autocomplete_open = !panel.autocomplete_open;
                        }
                        cx.notify();
                    })),
            );
        let choices = open.then(|| {
            super::settings_terminal::menu_list(
                [(tr("Enabled"), true), (tr("Disabled"), false)]
                    .into_iter()
                    .map(|(text, value)| {
                        super::settings_terminal::menu_item(format!("panel-autocomplete-{text}").into(), text, value == on)
                            .on_click(cx.listener(move |shell, _, _, cx| {
                                if let Some(panel) = &mut shell.side_panel {
                                    panel.autocomplete_open = false;
                                }
                                shell.update_terminal(|t| t.autocomplete = value, cx);
                            }))
                            .into_any_element()
                    })
                    .collect(),
            )
            .bg(rgb(chrome.input))
            .flex()
            .flex_col()
        });
        let controls = self.active_terminal().map(|view| {
            use super::dialog::{button, Kind};
            let v = view.read(cx);
            let (recording, playing, saved) = v.macro_controls();
            let ready = v.automation_ready();
            let record = view.clone();
            let generation = v.generation;
            let review = view.clone();
            let replay = view.clone();
            let persist = view.clone();
            let scheduled = v.macro_scheduled();
            let schedule = (saved && !playing && !recording && !scheduled && ready).then(|| {
                div().flex().flex_col().gap_1()
                    .child(div().text_xs().text_color(rgb(theme::TEXT_MUTED)).child(tr("Schedule one replay in this terminal")))
                    .child(div().flex().flex_wrap().gap_1().children([
                        (1, "1 min"), (5, "5 min"), (30, "30 min"),
                    ].into_iter().map(|(minutes, label)| {
                        let target = view.clone();
                        button(&format!("macro-schedule-{minutes}"), tr(label), Kind::Regular, false)
                            .on_click(cx.listener(move |shell, _, window, cx| {
                                let owner = cx.weak_entity();
                                target.update(cx, |v, cx| {
                                    if v.generation == generation { v.schedule_macro(minutes, owner, window, cx); }
                                });
                                if shell.side_panel.is_some() { cx.notify(); }
                            }))
                    })))
            });
            let progress = v.macro_progress().map(|(message, error)| div().text_xs()
                .text_color(rgb(if error { theme::ERROR } else if playing { theme::ACCENT } else { theme::TEXT_MUTED }))
                .child(message));
            let commands = v.macro_review();
            let list = commands.map(|commands| {
                let rows = commands.iter().enumerate().map(|(index, command)| {
                    let mut row = div().flex().flex_col().flex_none().gap_1().p_1()
                        .child(div().font_family("Menlo").text_xs().child(format!("{}. {}", index + 1, command)));
                    if !playing && !recording {
                        let target = view.clone();
                        let expected = command.clone();
                        row = row.child(button(&format!("macro-remove-{index}"), tr("Remove from macro"), Kind::Text, false)
                            .on_click(cx.listener(move |_, _, _, cx| {
                                target.update(cx, |v, _| {
                                    if v.generation == generation { v.remove_macro_command(index, &expected); }
                                });
                                cx.notify();
                            })));
                    }
                    row
                });
                div().id("macro-commands").max_h(px(180.)).p(px(2.)).overflow_y_scroll()
                    .flex().flex_col().bg(rgb(chrome.input)).children(rows)
            });
            div().flex().flex_col().gap_1()
                .child(button("macro-record", tr(if recording { "Finish recording" } else { "Record command macro" }), Kind::Regular, !recording && !ready)
                    .on_click(cx.listener(move |_, _, window, cx| {
                        record.update(cx, |v, _| { v.toggle_record(); v.focus(window); });
                        cx.notify();
                    })))
                .when(saved, |d| d.child(button("macro-review", tr(if commands.is_some() { "Hide recorded commands" } else { "Review recorded commands" }), Kind::Regular, false)
                    .on_click(cx.listener(move |_, _, _, cx| {
                        review.update(cx, |v, _| {
                            if v.generation == generation { v.toggle_macro_review(); }
                        });
                        cx.notify();
                    }))))
                .children(list)
                .when(v.macro_can_save(), |d| d.child(button("macro-save", tr(if saved { "Save macro on this device" } else { "Clear saved macro" }), Kind::Regular, false)
                    .on_click(cx.listener(move |_, _, _, cx| {
                        persist.update(cx, |v, _| {
                            if v.generation == generation { v.save_macro(); }
                        });
                        cx.notify();
                    }))))
                .children(schedule)
                .when(scheduled, |d| d.child(button("macro-cancel-schedule", tr("Cancel scheduled replay"), Kind::Regular, false)
                    .on_click(cx.listener(move |_, _, _, cx| {
                        view.update(cx, |v, _| {
                            if v.generation == generation { v.cancel_macro_schedule(); }
                        });
                        cx.notify();
                    }))))
                .children(progress)
                .child(button("macro-replay", tr(if playing { "Stop replay" } else { "Replay macro" }), Kind::Regular, !playing && (!ready || !saved || recording))
                    .on_click(cx.listener(move |_, _, _, cx| {
                        replay.update(cx, |v, _| { if v.generation == generation { v.set_macro_replay(!playing); } });
                        cx.notify();
                    })))
        });
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(search)
            .children(self.cpu_button(panel, cx))
            .children(controls)
            .child(div().h(px(1.)).w_full().bg(rgb(chrome.divider)))
            .child(autocomplete)
            .children(choices)
    }

    fn render_panel_theme(&self, panel: &SidePanel, cx: &mut Context<Self>) -> Div {
        let chrome = self.panel_colors(cx);
        let settings = &self.vault.terminal;
        let size = settings.font_size;
        let step = |id: &str, text: &str, disabled: bool| {
            div()
                .id(SharedString::from(id.to_owned()))
                .size(px(36.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_md()
                .bg(rgb(chrome.tab_active))
                .font_weight(FontWeight::BOLD)
                .text_color(rgb(theme::TEXT))
                .when(!disabled, |d| d.surface_feedback(chrome.tab_active))
                .when(disabled, |d| d.opacity(0.4))
                .child(text.to_owned())
        };
        let font_header = div()
            .id("panel-font-header")
            .rounded_sm().icon_feedback()
            .h(px(28.))
            .flex()
            .items_center()
            .gap_2()
            .text_color(rgb(theme::TEXT))
            .child(div().flex_1().child(tr("Font")))
            // Legacy «Font ›»; the arrow turns down while the font settings are open.
            .child(svg().path(icon("arrow_right")).size(px(8.)).text_color(rgb(theme::TEXT)).when(panel.font_open, |d| d.with_transformation(gpui::Transformation::rotate(gpui::radians(std::f32::consts::FRAC_PI_2)))))
            .on_click(cx.listener(|shell, _, _, cx| {
                if let Some(panel) = &mut shell.side_panel {
                    panel.font_open = !panel.font_open;
                }
                cx.notify();
            }));
        let font = panel.font_open.then(|| {
            let picker = div()
                .id("panel-font-family")
                .surface_feedback(chrome.input)
                .h(px(36.))
                .px_3()
                .flex()
                .items_center()
                .rounded_md()
                .bg(rgb(chrome.input))
                .text_color(rgb(theme::TEXT))
                .child(div().flex_1().child(settings.font_family.clone()))
                .child(svg().path(icon("caret_down")).size(px(10.)).text_color(rgb(theme::TEXT_MUTED)))
                .on_click(cx.listener(|shell, _, _, cx| {
                    if let Some(panel) = &mut shell.side_panel {
                        panel.fonts_list_open = !panel.fonts_list_open;
                    }
                    cx.notify();
                }));
            let list = panel.fonts_list_open.then(|| {
                let mut list = div().id("panel-font-list").max_h(px(240.)).overflow_y_scroll().p_1().rounded_md().bg(rgb(chrome.tab)).border_1().border_color(rgb(chrome.tab_active));
                for (i, family) in FONT_FAMILIES.iter().enumerate() {
                    list = list.child(menu_row(format!("panel-font-{i}"), family, false, false).on_click(cx.listener(move |shell, _, _, cx| {
                        if let Some(panel) = &mut shell.side_panel {
                            panel.fonts_list_open = false;
                        }
                        shell.update_terminal(|t| t.font_family = (*family).to_owned(), cx);
                    })));
                }
                list
            });
            let text_size = div()
                .flex()
                .items_center()
                .child(div().flex_1().text_color(rgb(theme::TEXT_MUTED)).child(tr("Text Size")))
                .child(step("panel-size-down", "−", size <= MIN_FONT_SIZE).when(size > MIN_FONT_SIZE, |d| d.on_click(cx.listener(move |shell, _, _, cx| shell.update_terminal(|t| t.set_font_size(size - 1), cx)))))
                .child(div().w(px(51.)).mx(px(5.)).h(px(36.)).flex().items_center().justify_center().rounded_md().border_1().border_color(rgb(chrome.tab_active)).text_color(rgb(theme::TEXT)).child(size.to_string()))
                .child(step("panel-size-up", "+", size >= MAX_FONT_SIZE).when(size < MAX_FONT_SIZE, |d| d.on_click(cx.listener(move |shell, _, _, cx| shell.update_terminal(|t| t.set_font_size(size + 1), cx)))));
            div().flex().flex_col().gap(px(10.)).child(picker).children(list).child(text_size)
        });
        let current = settings.theme().name.clone();
        let rows = terminal_settings::themes().iter().enumerate().map(|(i, t)| {
            let active = t.name == current;
            let name = t.name.to_lowercase();
            // Legacy preview: text lines drawn in the theme's colours.
            let bar = |w: f32, color: u32| div().w(px(w)).h(px(3.)).rounded(px(1.5)).bg(rgb(color));
            let line = |bars: Vec<Div>| div().flex().gap(px(3.)).children(bars);
            let swatch = div()
                .w(px(50.))
                .h(px(34.))
                .flex_none()
                .p(px(6.))
                .flex()
                .flex_col()
                .justify_center()
                .gap(px(4.))
                .rounded(px(4.))
                .border_1()
                .border_color(gpui::rgba(0xffffff33))
                .bg(rgb(t.background))
                .child(line(vec![bar(36., t.foreground)]))
                .child(line(vec![bar(18., t.foreground), bar(9., t.palette[7]), bar(4., t.foreground)]))
                .child(line(vec![bar(10., t.palette[2]), bar(8., t.foreground), bar(6., t.foreground), bar(2., t.cursor)]));
            let usage = match terminal_settings::theme_usage(&t.name) {
                Some(count) => div().flex().items_center().gap(px(4.)).child(svg().path(icon("users")).size(px(11.)).text_color(rgb(theme::TEXT_MUTED))).child(count.to_string()),
                None => div().child("new"),
            };
            div()
                .id(SharedString::from(format!("panel-theme-{i}")))
                .flex_none()
                .p(px(5.))
                .flex()
                .items_center()
                .gap(px(10.))
                .rounded(px(6.))
                .when(active, |d| d.bg(rgb(chrome.tab_active)))
                .surface_feedback(if active { chrome.tab_active } else { chrome.panel })
                .child(swatch)
                .child(
                    div()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(div().truncate().text_color(rgb(if active { theme::TEXT } else { theme::TEXT_MUTED })).child(t.name.clone()))
                        .child(usage.text_xs().text_color(rgb(theme::TEXT_MUTED))),
                )
                .on_click(cx.listener(move |shell, _, window, cx| {
                    window.focus(&shell.panel_focus);
                    let name = name.clone();
                    shell.update_terminal(|t| t.color_scheme = name, cx);
                }))
        });
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(font_header)
            .children(font)
            .child(div().h(px(1.)).bg(rgb(chrome.tab_active)))
            .child(div().text_color(rgb(theme::TEXT_MUTED)).child(tr("Themes")))
            .child(div().id("panel-themes").flex_1().p(px(2.)).overflow_y_scroll().flex().flex_col().gap(px(2.)).children(rows))
    }
}
