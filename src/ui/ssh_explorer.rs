#[path = "ssh_explorer/actions.rs"]
mod actions;
use actions::{Command, Tools};
use crate::ui::appearance::rgb;
use gpui::{ExternalPaths, MouseButton};
use std::collections::{HashMap, HashSet};

use gpui::{
    div, prelude::*, px, svg, AnyElement, Context, Div, Pixels, SharedString, Stateful,
};
use termian_native::files::{self, Entry};
use termian_native::language::text as tr;
use termian_native::remote_fs::FolderListing;

use super::{TerminalEvent, TerminalView};
use crate::ui::{assets::icon, cloud::Tooltip, pointer::PointerFeedback};

#[derive(Clone, Debug, PartialEq, Eq)]
enum Listing {
    Root(Option<String>),
    Branch(String),
}

#[derive(Default)]
pub(super) struct Explorer {
    open: bool,
    cwd: Option<String>,
    path: Option<String>,
    folders: HashMap<String, Result<Vec<Entry>, String>>,
    expanded: HashSet<String>,
    loading: Option<Listing>,
    queued_root: Option<Listing>,
    error: Option<String>,
    connection: u64,
    tools: Tools,
}

impl Explorer {
    pub(super) fn is_open(&self) -> bool {
        self.open
    }

    pub(super) fn disconnected(&mut self) {
        *self = Self {
            open: self.open,
            connection: self.connection.wrapping_add(1),
            ..Self::default()
        };
    }

    fn set_cwd(&mut self, path: String) -> bool {
        if !path.starts_with('/')
            || path.chars().any(char::is_control)
            || self.cwd.as_ref() == Some(&path)
        {
            return false;
        }
        let changed = self.path.as_ref() != Some(&path);
        self.cwd = Some(path);
        changed
    }

    fn set_root(&mut self, path: Option<String>) -> Option<Listing> {
        self.tools.reset_view();
        self.path = path.clone();
        self.folders.clear();
        self.expanded.clear();
        self.error = None;
        let listing = Listing::Root(path);
        if self.loading.is_some() {
            self.queued_root = Some(listing);
            None
        } else {
            Some(listing)
        }
    }

    fn complete(&mut self, listing: Listing, result: FolderListing) -> Option<Listing> {
        self.loading = None;
        if let Some(next) = self.queued_root.take() {
            return Some(next);
        }
        if !self.open {
            return None;
        }
        match (listing, result) {
            (Listing::Root(_), Ok((path, entries))) => {
                self.path = Some(path.clone());
                self.folders.insert(path, Ok(entries));
            }
            (Listing::Root(_), Err(error)) => self.error = Some(error),
            (Listing::Branch(path), result) => {
                self.folders
                    .insert(path, result.map(|(_, entries)| entries));
            }
        }
        None
    }
}

impl TerminalView {
    pub(in crate::ui) fn can_explore(&self) -> bool {
        self.connection.is_some()
    }

    pub(in crate::ui) fn explorer_open(&self) -> bool {
        self.explorer.open
    }

    pub(in crate::ui) fn toggle_explorer(&mut self, cx: &mut Context<Self>) {
        if !self.can_explore() {
            return;
        }
        self.explorer.open = !self.explorer.open;
        if self.explorer.open {
            self.reload_explorer(cx);
        } else {
            self.explorer.tools.reset_view();
            self.explorer.queued_root = None;
            self.explorer.path = None;
            self.explorer.folders.clear();
            self.explorer.expanded.clear();
            self.explorer.error = None;
        }
        cx.emit(TerminalEvent::ExplorerChanged);
        cx.notify();
    }

    pub(super) fn reload_explorer(&mut self, cx: &mut Context<Self>) {
        self.explorer_navigate(self.explorer.cwd.clone(), cx);
    }

    pub(super) fn explorer_cwd(&mut self, path: String, cx: &mut Context<Self>) {
        if self.can_explore()
            && self.explorer.set_cwd(path)
            && !self.explorer.tools.detached
            && !self.explorer.tools.occupied()
        {
            self.reload_explorer(cx);
        }
    }

    fn explorer_navigate(&mut self, path: Option<String>, cx: &mut Context<Self>) {
        if !self.explorer.open || self.closed || self.login.is_some() {
            return;
        }
        if let Some(listing) = self.explorer.set_root(path) {
            self.explorer_list(listing, cx);
        }
        cx.notify();
    }

    fn explorer_list(&mut self, listing: Listing, cx: &mut Context<Self>) {
        let path = match &listing {
            Listing::Root(path) => path.clone(),
            Listing::Branch(path) => Some(path.clone()),
        };
        let request = self.session.browse(path);
        let connection = self.explorer.connection;
        self.explorer.loading = Some(listing.clone());
        cx.spawn(async move |this, cx| {
            let result = request
                .await
                .unwrap_or_else(|_| Err(tr("SFTP is not connected.").into()));
            let _ = this.update(cx, |view, cx| {
                if view.explorer.connection != connection {
                    return;
                }
                if let Some(next) = view.explorer.complete(listing, result) {
                    view.explorer_list(next, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn explorer_expand(&mut self, path: String, cx: &mut Context<Self>) {
        if self.explorer.expanded.remove(&path) {
            cx.notify();
            return;
        }
        if !matches!(self.explorer.folders.get(&path), Some(Ok(_))) {
            if self.explorer.loading.is_some() {
                return;
            }
            self.explorer.folders.remove(&path);
            self.explorer_list(Listing::Branch(path.clone()), cx);
        }
        self.explorer.expanded.insert(path);
        cx.notify();
    }

    fn explorer_open_file(&mut self, path: String, cx: &mut Context<Self>) {
        let Some(connection) = &self.connection else {
            return;
        };
        let request = self.session.editor_file(path.clone());
        self.explorer.error =
            crate::code_editor::open_remote(path, connection.label.clone(), request, cx)
                .err()
                .map(|error| error.to_string());
        cx.notify();
    }

    fn dock_local(&mut self, path: std::path::PathBuf, cx: &mut Context<Self>) {
        match files::list_local(&path.to_string_lossy()) {
            Ok(entries) => {
                self.local_entries = entries;
                self.local_folder = Some(path)
            }
            Err(error) => self.explorer.error = Some(error),
        }
        cx.notify()
    }
    fn local_dock(&self, dir: &std::path::Path, cx: &mut Context<Self>) -> Div {
        let parent = dir.parent().map(|p| p.to_owned());
        div()
            .h(gpui::relative(0.35))
            .flex()
            .flex_col()
            .gap_1()
            .child(div().id("local-up").flex().items_center().gap_1().icon_feedback()
                .child(crate::ui::assets::glyph("arrow_up", 15., self.chrome().muted))
                .child(div().flex_1().min_w_0().truncate().child(dir.display().to_string()))
                .on_click(cx.listener(move |v, _, _, cx| {
                    if let Some(p) = &parent {
                        v.dock_local(p.clone(), cx)
                    }
                })))
            .child(div().id("local-files").flex_1().min_h_0().overflow_y_scroll().children(self.local_entries.iter().enumerate().map(
                |(i, e)| {
                    let path = dir.join(&e.name);
                    let folder = e.is_dir;
                    div()
                        .id(("local-file", i))
                        .flex()
                        .items_center()
                        .gap_2()
                        .py_1()
                        .icon_feedback()
                        .child(crate::ui::hosts::colored_icon(if folder { "folder" } else { "upload" }, 15.))
                        .child(div().truncate().child(e.name.clone()))
                        .on_click(cx.listener(move |v, _, _, cx| {
                            if folder {
                                v.dock_local(path.clone(), cx)
                            } else if let Some(dest) = v.explorer.path.clone() {
                                v.explorer_upload(std::slice::from_ref(&path), &dest, cx)
                            }
                        }))
                },
            )))
    }
    pub(super) fn render_explorer(&self, width: Pixels, cx: &mut Context<Self>) -> Div {
        let chrome = self.chrome();
        let button = |id, image, label| button(id, image, label, chrome.text);
        let path = self.explorer.path.as_deref();
        let up = path.and_then(files::parent).map(|path| {
            button("ssh-explorer-up", "arrow_up", "Up one level").on_click(
                cx.listener(move |view, _, _, cx| view.explorer_navigate(Some(path.clone()), cx)),
            )
        });
        let follow = self
            .explorer
            .cwd
            .as_ref()
            .filter(|cwd| Some(cwd.as_str()) != path)
            .map(|_| {
                button("ssh-explorer-cwd", "terminal", "Go to shell directory")
                    .on_click(cx.listener(|view, _, _, cx| view.reload_explorer(cx)))
            });
        let body = if self.closed {
            status(tr("SFTP is not connected.")).into_any_element()
        } else if let Some(panel) = self.explorer_panel(cx) {
            panel.into_any_element()
        } else if let Some(path) = path {
            div()
                .children(self.explorer_rows(path, 0, cx))
                .into_any_element()
        } else if self.explorer.loading.is_some() {
            status(tr("Loading…")).into_any_element()
        } else {
            div().into_any_element()
        };
        let header = div()
            .flex()
            .items_center()
            .flex_none()
            .gap_1()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .pl_1()
                    .truncate()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(tr("SSH Explorer")),
            )
            .child(button("dock-left",if self.dock_left{"arrow_right"}else{"arrow_left"},"Switch side")
                .on_click(cx.listener(|v,_,_,cx|{v.dock_left=!v.dock_left;cx.notify()})))
            .child(button("dock-local","local","Local files").on_click(cx.listener(|v,_,_,cx|{
                if v.local_folder.take().is_none(){if let Some(home)=dirs::home_dir(){v.dock_local(home,cx)}}cx.notify()
            })))
            .child(self.explorer_button(Command::Menu, "dots", cx))
            .child(button("ssh-explorer-refresh", "sync", "Refresh").on_click(
                cx.listener(|view, _, _, cx| {
                    view.explorer_navigate(view.explorer.path.clone(), cx)
                }),
            ))
            .child(
                button("ssh-explorer-close", "close", "Close").on_click(cx.listener(
                    |view, _, window, cx| {
                        view.toggle_explorer(cx);
                        view.focus(window);
                    },
                )),
            );
        let location = path.map(|path| {
            let full_path = path.to_owned();
            div()
                .flex_none()
                .flex()
                .items_center()
                .h(px(34.))
                .px_1()
                .gap_1()
                .rounded_full()
                .bg(rgb(termian_native::theme::BACKGROUND))
                .children(up)
                .child(
                    div()
                        .id("ssh-explorer-path")
                        .flex_1()
                        .min_w_0()
                        .px_1()
                        .truncate()
                        .cursor_pointer()
                        .child(full_path.clone())
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.explorer_command(Command::Path, window, cx)
                        }))
                        .tooltip(move |_, cx| cx.new(|_| Tooltip(full_path.clone())).into()),
                )
                .children(follow)
        });
        let dest = self.explorer.path.clone();
        let tree = div()
            .id("ssh-explorer-tree")
            .p(px(2.))
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(body)
            .on_drop(cx.listener(move |view, paths: &ExternalPaths, _, cx| {
                if let Some(dir) = &dest {
                    view.explorer_upload(paths.paths(), dir, cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|view, _, window, cx| {
                    if !view.explorer.tools.occupied() {
                        view.explorer.tools.selected.clear();
                        view.explorer_command(Command::Menu, window, cx);
                    }
                }),
            );
        div()
            .track_focus(&self.explorer_focus)
            .on_key_down(cx.listener(Self::explorer_key))
            .w(width)
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .overflow_hidden()
            .p(px(10.))
            .gap_2()
            .text_sm()
            .text_color(rgb(chrome.text))
            .rounded(px(22.))
            .bg(rgb(termian_native::theme::CONNECTING))
            .child(header.rounded(px(16.)).bg(rgb(termian_native::theme::SURFACE)).p_1())
            .children(location)
            .child(self.explorer_toolbar(cx))
            .children(
                self.explorer
                    .error
                    .as_ref()
                    .map(|error| status(tr(error).to_owned())),
            )
            .child(tree)
            .children(self.local_folder.as_deref().map(|dir| self.local_dock(dir, cx)))
            .child(self.explorer_footer(cx))
    }

    fn explorer_rows(&self, path: &str, depth: usize, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(result) = self.explorer.folders.get(path) else {
            if self.explorer.loading.is_some() {
                return vec![status(tr("Loading…")).into_any_element()];
            }
            return Vec::new();
        };
        let entries = match result {
            Ok(entries) if entries.is_empty() => {
                return vec![status(tr("This folder is empty.")).into_any_element()]
            }
            Ok(entries) => entries,
            Err(error) => return vec![status(error.clone()).into_any_element()],
        };
        let mut entries: Vec<_> = entries.iter().collect();
        let tools = &self.explorer.tools;
        entries.sort_by(|a, b| {
            let order = match tools.sort {
                1 => a.kind().cmp(&b.kind()),
                2 => a.size.cmp(&b.size),
                _ => a.name.cmp(&b.name),
            }
            .then_with(|| a.name.cmp(&b.name));
            b.is_dir.cmp(&a.is_dir).then(if tools.reverse {
                order.reverse()
            } else {
                order
            })
        });
        let mut rows = Vec::with_capacity(entries.len());
        for entry in entries {
            let target = files::join(path, &entry.name);
            rows.push(self.explorer_row(&target, entry, depth, false, cx));
            if self.explorer.expanded.contains(&target) {
                rows.extend(self.explorer_rows(&target, depth + 1, cx));
            }
        }
        rows
    }

    fn explorer_row(
        &self,
        path: &str,
        entry: &Entry,
        depth: usize,
        result: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let chrome = self.chrome();
        let expanded = self.explorer.expanded.contains(path);
        let selected = self.explorer.tools.selected.iter().any(|(p, _)| p == path);
        let row = div()
            .id(SharedString::from(path.to_owned()))
            .pl(px(4. + (depth.min(8) * 10) as f32))
            .pr_1()
            .h(px(30.))
            .flex()
            .items_center()
            .gap_1()
            .rounded(px(12.))
            .when(selected, |d| d.bg(rgb(chrome.tab_active)).surface_feedback(chrome.tab_active))
            .when(!selected, |d| d.icon_feedback())
            .child(
                div()
                    .w(px(12.))
                    .flex_none()
                    .opacity(0.7)
                    .when(entry.is_dir, |d| {
                        d.child(
                            svg()
                                .path(icon("sftp_chevron"))
                                .size(px(12.))
                                .text_color(rgb(chrome.text))
                                .when(expanded, |s| {
                                    s.with_transformation(gpui::Transformation::rotate(
                                        gpui::percentage(0.25),
                                    ))
                                }),
                        )
                    }),
            )
            .child(crate::ui::sftp::entry_icon(entry))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(entry.link_target.as_ref().map_or_else(|| entry.name.clone(), |t| format!("{} → {t}", entry.name))),
            )
            .child(
                div()
                    .w(px(38.))
                    .truncate()
                    .text_xs()
                    .text_color(rgb(chrome.muted))
                    .child(entry.kind()),
            )
            .child(
                div()
                    .w(px(64.))
                    .truncate()
                    .text_right()
                    .text_xs()
                    .text_color(rgb(chrome.muted))
                    .child(if result && self.explorer.tools.usage {
                        files::format_size(entry.size)
                    } else {
                        entry.size_label()
                    }),
            );
        let item = (path.to_owned(), entry.clone());
        let right = item.clone();
        let hint = format!(
            "{}  {}  {}",
            path,
            entry.permissions_label().unwrap_or_default(),
            entry.modified_label()
        );
        let target = path.to_owned();
        row.tooltip(move |_, cx| cx.new(|_| Tooltip(hint.clone())).into())
            .when(entry.is_dir, |row| {
                row.on_drop(cx.listener(move |view, paths: &ExternalPaths, _, cx| {
                    cx.stop_propagation();
                    view.explorer_upload(paths.paths(), &target, cx);
                }))
            })
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |view, _, window, cx| {
                    cx.stop_propagation();
                    if !selected {
                        view.explorer.tools.selected = vec![right.clone()];
                    }
                    view.explorer_command(Command::Menu, window, cx);
                }),
            )
            .on_click(
                cx.listener(move |view, event: &gpui::ClickEvent, window, cx| {
                    if view.closed || !view.explorer.open {
                        return;
                    }
                    window.focus(&view.explorer_focus);
                    let mods = event.modifiers();
                    if mods.control || mods.platform || mods.shift {
                        if selected {
                            view.explorer.tools.selected.retain(|(p, _)| p != &item.0);
                        } else {
                            view.explorer.tools.selected.push(item.clone());
                        }
                    } else {
                        view.explorer.tools.selected = vec![item.clone()];
                        if item.1.is_dir && !result {
                            view.explorer_expand(item.0.clone(), cx);
                        } else if event.click_count() >= 2 {
                            view.explorer_command(Command::Open, window, cx);
                        }
                    }
                    cx.notify();
                }),
            )
            .into_any_element()
    }
}

fn status(text: impl Into<SharedString>) -> Div {
    div()
        .px_2()
        .py_1()
        .text_sm()
        .opacity(0.75)
        .child(text.into())
}

fn button(id: &'static str, image: &'static str, label: &'static str, color: u32) -> Stateful<Div> {
    div()
        .id(id)
        .size(px(30.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(12.))
        .icon_feedback()
        .child(svg().path(icon(image)).size(px(16.)).text_color(rgb(color)))
        .tooltip(move |_, cx| cx.new(|_| Tooltip(tr(label).into())).into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unchanged_cwd_leaves_manual_navigation_alone() {
        let mut explorer = Explorer::default();
        assert!(explorer.set_cwd("/home".into()));
        explorer.set_root(Some("/etc".into()));
        assert!(!explorer.set_cwd("/home".into()));
        assert!(!explorer.set_cwd("relative".into()));
        assert!(!explorer.set_cwd("/with\nnewline".into()));
        assert_eq!(explorer.cwd.as_deref(), Some("/home"));
        assert_eq!(explorer.path.as_deref(), Some("/etc"));
        assert!(explorer.set_cwd("/tmp".into()));
    }

    #[test]
    fn cwd_change_keeps_only_the_last_queued_listing() {
        let mut explorer = Explorer {
            open: true,
            ..Explorer::default()
        };
        let original = explorer.set_root(None).unwrap();
        explorer.loading = Some(original.clone());
        assert_eq!(explorer.set_root(Some("/home".into())), None);
        assert_eq!(explorer.set_root(Some("/tmp".into())), None);
        let queued = explorer.complete(original, Ok(("/initial".into(), Vec::new())));
        assert_eq!(queued, Some(Listing::Root(Some("/tmp".into()))));
        assert_eq!(explorer.path.as_deref(), Some("/tmp"));
        assert!(explorer.folders.is_empty());
    }
}
