use std::collections::{HashMap, HashSet};

use gpui::{div, prelude::*, px, rgb, svg, AnyElement, Context, Div, Pixels, SharedString, Stateful};
use termian_native::files::{self, Entry};
use termian_native::language::text as tr;
use termian_native::remote_fs::FolderListing;
use termian_native::theme;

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
}

impl Explorer {
    pub(super) fn is_open(&self) -> bool {
        self.open
    }

    pub(super) fn disconnected(&mut self) {
        *self = Self { open: self.open, connection: self.connection.wrapping_add(1), ..Self::default() };
    }

    fn set_cwd(&mut self, path: String) -> bool {
        if !path.starts_with('/') || path.chars().any(char::is_control) || self.cwd.as_ref() == Some(&path) {
            return false;
        }
        let changed = self.path.as_ref() != Some(&path);
        self.cwd = Some(path);
        changed
    }

    fn set_root(&mut self, path: Option<String>) -> Option<Listing> {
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
                self.folders.insert(path, result.map(|(_, entries)| entries));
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
        if !self.can_explore() { return; }
        self.explorer.open = !self.explorer.open;
        if self.explorer.open {
            self.reload_explorer(cx);
        } else {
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
        if self.can_explore() && self.explorer.set_cwd(path) {
            self.reload_explorer(cx);
        }
    }

    fn explorer_navigate(&mut self, path: Option<String>, cx: &mut Context<Self>) {
        if !self.explorer.open || self.closed || self.login.is_some() { return; }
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
            let result = request.await.unwrap_or_else(|_| Err(tr("SFTP is not connected.").into()));
            let _ = this.update(cx, |view, cx| {
                if view.explorer.connection != connection { return; }
                if let Some(next) = view.explorer.complete(listing, result) {
                    view.explorer_list(next, cx);
                }
                cx.notify();
            });
        }).detach();
    }

    fn explorer_expand(&mut self, path: String, cx: &mut Context<Self>) {
        if self.explorer.expanded.remove(&path) {
            cx.notify();
            return;
        }
        if !matches!(self.explorer.folders.get(&path), Some(Ok(_))) {
            if self.explorer.loading.is_some() { return; }
            self.explorer.folders.remove(&path);
            self.explorer_list(Listing::Branch(path.clone()), cx);
        }
        self.explorer.expanded.insert(path);
        cx.notify();
    }

    fn explorer_open_file(&mut self, path: String, cx: &mut Context<Self>) {
        let Some(connection) = &self.connection else { return };
        let request = self.session.editor_file(path.clone());
        self.explorer.error = crate::code_editor::open_remote(path, connection.label.clone(), request, cx)
            .err()
            .map(|error| error.to_string());
        cx.notify();
    }

    pub(super) fn render_explorer(&self, width: Pixels, cx: &mut Context<Self>) -> Div {
        let path = self.explorer.path.as_deref();
        let up = path.and_then(files::parent).map(|path| {
            button("ssh-explorer-up", "arrow_left", "Up one level")
                .on_click(cx.listener(move |view, _, _, cx| view.explorer_navigate(Some(path.clone()), cx)))
        });
        let follow = self.explorer.cwd.as_ref().filter(|cwd| Some(cwd.as_str()) != path).map(|_| {
            button("ssh-explorer-cwd", "terminal", "Go to shell directory")
                .on_click(cx.listener(|view, _, _, cx| view.reload_explorer(cx)))
        });
        let body = if self.closed {
            status(tr("SFTP is not connected.")).into_any_element()
        } else if let Some(path) = path {
            div().children(self.explorer_rows(path, 0, cx)).into_any_element()
        } else if self.explorer.loading.is_some() {
            status(tr("Loading…")).into_any_element()
        } else {
            div().into_any_element()
        };
        div().w(width).h_full().flex_none().flex().flex_col().overflow_hidden()
            .border_r_1().border_color(rgb(theme::SURFACE_ACTIVE)).bg(rgb(theme::TITLE_BAR))
            .child(div().flex().items_center().justify_between().px_2().h(px(32.)).flex_none()
                .child(div().text_sm().min_w_0().truncate().child(tr("SSH Explorer")))
                .child(button("ssh-explorer-close", "close", "Close")
                    .on_click(cx.listener(|view, _, _, cx| view.toggle_explorer(cx)))))
            .child(div().flex().gap_1().items_center().px_2().flex_none()
                .children(up)
                .children(follow)
                .child(button("ssh-explorer-refresh", "sync", "Refresh")
                    .on_click(cx.listener(|view, _, _, cx| view.explorer_navigate(view.explorer.path.clone(), cx)))))
            .children(path.map(|path| div().px_2().py_1().text_xs().text_color(rgb(theme::TEXT_MUTED))
                .truncate().child(path.to_owned())))
            .children(self.explorer.error.as_ref().map(|error| status(error.clone())))
            .child(div().id("ssh-explorer-tree").flex_1().min_h_0().overflow_y_scroll().child(body))
    }

    fn explorer_rows(&self, path: &str, depth: usize, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(result) = self.explorer.folders.get(path) else {
            if self.explorer.loading.is_some() {
                return vec![status(tr("Loading…")).into_any_element()];
            }
            return Vec::new();
        };
        let entries = match result {
            Ok(entries) if entries.is_empty() => return vec![status(tr("This folder is empty.")).into_any_element()],
            Ok(entries) => entries,
            Err(error) => return vec![status(error.clone()).into_any_element()],
        };
        let mut rows = Vec::with_capacity(entries.len());
        for entry in entries {
            let target = files::join(path, &entry.name);
            let expanded = self.explorer.expanded.contains(&target);
            let row = div().id(SharedString::from(target.clone()))
                .pl(px(8. + (depth.min(12) * 10) as f32)).pr_2().h(px(24.))
                .flex().items_center().gap_1().text_xs().text_color(rgb(theme::TEXT))
                .icon_feedback()
                .child(div().w(px(10.)).flex_none().child(if entry.is_dir {
                    if expanded { "▾" } else { "▸" }
                } else { "" }))
                .child(svg().path(icon(if entry.is_dir { "folder" } else { "file" }))
                    .size(px(14.)).flex_none().text_color(rgb(theme::TEXT_MUTED)))
                .child(div().min_w_0().truncate().child(entry.name.clone()));
            let selection = target.clone();
            let is_dir = entry.is_dir;
            rows.push(row.on_click(cx.listener(move |view, _, _, cx| {
                if view.closed || !view.explorer.open { return; }
                if is_dir {
                    view.explorer_expand(selection.clone(), cx);
                } else {
                    view.explorer_open_file(selection.clone(), cx);
                }
            })).into_any_element());
            if expanded {
                rows.extend(self.explorer_rows(&target, depth + 1, cx));
            }
        }
        rows
    }
}

fn status(text: impl Into<SharedString>) -> Div {
    div().px_2().py_1().text_xs().text_color(rgb(theme::TEXT_MUTED)).child(text.into())
}

fn button(id: &'static str, image: &'static str, label: &'static str) -> Stateful<Div> {
    div().id(id).size(px(24.)).flex_none().flex().items_center().justify_center()
        .rounded_sm().icon_feedback()
        .child(svg().path(icon(image)).size(px(13.)).text_color(rgb(theme::TEXT)))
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
        let mut explorer = Explorer { open: true, ..Explorer::default() };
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
