use super::{
    compact_button, dialog, icon_button, message, theme, tr, Assistant, Chat, CommandState,
    Exchange, Field, Kind, Shell,
};
use crate::ui::appearance::rgb;
use crate::ui::{
    assets::icon,
    pointer::PointerFeedback,
    terminal_view::{TerminalEvent, TerminalView},
    workspace::Origin,
};
use gpui::{div, prelude::*, px, svg, Context, Div};
use termian_native::assistant::archive::{Archive, Listing, Position, Version};
use uuid::Uuid;

pub(super) enum Page {
    Working(Uuid),
    Searching { id: Uuid, open_first: bool },
    Notice(String),
    Saved(Listing, Vec<(usize, Option<usize>)>),
    Confirm(Version, String),
}

impl Page {
    fn saved(listing: Listing) -> Self {
        let mut rows = Vec::new();
        for (index, entry) in listing.entries.iter().enumerate() {
            rows.push((index, None));
            rows.extend((0..entry.hits.len()).map(|hit| (index, Some(hit))));
        }
        Self::Saved(listing, rows)
    }
}

#[derive(Clone, Copy)]
enum Operation {
    List,
    Save,
    Open(Uuid, Option<Position>),
    Delete(Version),
}

enum Outcome {
    Saved(Version),
    List(Listing),
    Open(Version, String, Vec<Exchange>, Option<Position>),
}

#[derive(Default)]
pub(super) struct ChatStorage {
    version: Option<Version>,
    disabled: bool,
    pending: Option<Uuid>,
    dirty: bool,
}

impl Chat {
    pub(super) fn snapshot(&self) -> impl Iterator<Item = super::ChatTurn> {
        let turns: Vec<_> = self.history.iter().map(|e| e.turn.clone()).collect();
        turns.into_iter().map(std::sync::Arc::unwrap_or_clone)
    }

    fn title(&self) -> String {
        if !self.name.is_empty() {
            return self.name.clone();
        }
        if let Some(first) = self.history.first() {
            let text = first
                .turn
                .attachment_summary
                .as_deref()
                .unwrap_or(&first.turn.question);
            let mut chars = text
                .trim_start()
                .chars()
                .take_while(|c| !matches!(c, '\n' | '\r'));
            let mut title: String = chars.by_ref().take(64).collect();
            if chars.next().is_some() {
                title.push('…');
            }
            if !title.is_empty() {
                return title;
            }
        }
        tr("New chat").to_owned()
    }

    fn scroll_to(&self, position: Position) {
        self.list(false).scroll_to(gpui::ListOffset {
            item_ix: position.turn * 2 + usize::from(position.answer),
            offset_in_item: px(0.),
        });
    }

    fn blank(&self) -> bool {
        self.history.is_empty()
            && self.name.is_empty()
            && self.question.is_empty()
            && self.attachments.is_empty()
            && self.report.rows.iter().all(String::is_empty)
            && self.remote_path.is_empty()
            && self.folder.is_none()
    }
}

#[derive(Clone, Copy)]
enum Action {
    Open,
    New,
    Select(usize),
    Rename,
    Clear,
    Save,
    Back,
    Confirm(Uuid),
    Archive(Operation),
    Autosave,
}

impl Assistant {
    pub(super) fn autosave(&mut self, cx: &mut Context<TerminalView>) {
        let Some(archive) = &self.storage else {
            return;
        };
        if self.chat.storage.disabled || self.chat.history.is_empty() {
            return;
        }
        if self.chat.storage.pending.is_some() {
            self.chat.storage.dirty = true;
            return;
        }
        let archive = archive.clone();
        let title = self.chat.title();
        let turns = self.chat.snapshot();
        let key = self.token.clone();
        let previous = self.chat.storage.version;
        let request = Uuid::new_v4();
        self.chat.storage.pending = Some(request);
        let write = cx
            .background_spawn(async move { archive.save(&title, turns.collect(), &key, previous) });
        cx.spawn(async move |this, cx| {
            let result = write.await;
            let _ = this.update(cx, |v, cx| {
                let a = &mut v.assistant;
                let storage = &mut a.chat.storage;
                if storage.pending != Some(request) {
                    return;
                }
                storage.pending = None;
                let dirty = std::mem::take(&mut storage.dirty);
                match result {
                    Ok(version) => {
                        storage.version = Some(version);
                        if dirty {
                            a.autosave(cx);
                        }
                    }
                    Err(error) => {
                        storage.disabled = true;
                        let notice = format!("{} {}", tr("Autosave stopped."), error);
                        if a.chats_open {
                            a.archive = Some(Page::Notice(notice));
                        } else {
                            a.chat.error = Some(notice);
                        }
                    }
                }
                cx.emit(TerminalEvent::AssistantChanged);
            });
        })
        .detach();
    }

    fn busy(&self, command: &CommandState) -> bool {
        self.request.is_some()
            || self.reading.is_some()
            || self.saving.is_some()
            || self.chat.storage.pending.is_some()
            || command.active_id().is_some()
    }

    pub(super) fn searching_archive(&self) -> bool {
        matches!(self.archive, Some(Page::Saved(..) | Page::Searching { .. }))
    }

    pub(super) fn close_chats(&mut self) {
        self.archive_query.clear();
        self.archive = None;
        self.rename = None;
        self.chats_open = false;
        self.field = Field::Question;
    }

    pub(super) fn save_name(&mut self, cx: &mut Context<TerminalView>) {
        if let Some(name) = self
            .rename
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            self.chat.name = name.to_owned();
            self.autosave(cx);
            self.close_chats();
        }
    }

    fn change_chat(
        &mut self,
        action: Action,
        command: &mut CommandState,
        cx: &mut Context<TerminalView>,
    ) {
        if !self.enabled || self.busy(command) {
            return;
        }
        match action {
            Action::Confirm(id) => {
                if let Some(Page::Saved(listing, _)) = &self.archive {
                    if let Some(entry) = listing.entries.iter().find(|e| e.id == id) {
                        self.archive = Some(Page::Confirm(entry.version(), entry.title.clone()));
                    }
                }
                return;
            }
            Action::Archive(_) | Action::Autosave => return,
            Action::Open => {
                self.close_picker();
                self.chat.files_open = false;
                self.chats_open = true;
                return;
            }
            Action::New => {
                self.close_picker();
                if self.chat.blank() {
                    self.clear_chat();
                    return self.close_chats();
                }
                let next = Chat {
                    number: self.others.len() + 1,
                    ..Default::default()
                };
                self.others.push(std::mem::replace(&mut self.chat, next));
            }
            Action::Select(number) => {
                let Some(other) = self.others.iter_mut().find(|c| c.number == number) else {
                    return;
                };
                std::mem::swap(&mut self.chat, other);
            }
            Action::Clear => self.clear_chat(),
            Action::Rename => {
                self.archive = None;
                self.rename = Some(self.chat.title());
                self.field = Field::ChatName;
                return;
            }
            Action::Save => return self.save_name(cx),
            Action::Back => return self.close_chats(),
        }
        *command = CommandState::Idle;
        self.close_chats();
    }
}

impl Shell {
    fn chat_click(
        &self,
        a: &Assistant,
        action: Action,
        cx: &Context<Self>,
    ) -> Box<dyn Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App)> {
        let view = self.assistant_view(cx).unwrap();
        let generation = view.read(cx).generation;
        let number = a.chat.number;
        Box::new(cx.listener(move |shell, _, window, cx| {
            if shell.assistant_view(cx).as_ref() != Some(&view) {
                return;
            }
            if let Action::Archive(op) = action {
                let v = view.read(cx);
                if v.generation == generation && v.assistant.chat.number == number {
                    window.focus(&shell.panel_focus);
                    shell.archive_chat(op, cx);
                }
                return;
            }
            view.update(cx, |v, cx| {
                if v.generation != generation || v.assistant.chat.number != number {
                    return;
                }
                let a = &mut v.assistant;
                if matches!(action, Action::Autosave) {
                    if !a.enabled
                        || !a.chats_open
                        || !a.searching_archive()
                        || a.busy(&v.assistant_command)
                    {
                        return;
                    }
                    a.chat.storage.disabled = !a.chat.storage.disabled;
                    a.autosave(cx);
                } else {
                    a.change_chat(action, &mut v.assistant_command, cx);
                }
            });
            if matches!(action, Action::Open) && view.read(cx).assistant.chats_open {
                shell.archive_chat(Operation::List, cx);
            }
            window.focus(&shell.panel_focus);
            cx.notify();
        }))
    }

    pub(super) fn chat_archive(&self, serial: Option<&str>) -> Archive {
        let vault = self.vaults.selected();
        let tab = self.tabs.active().id;
        if let Some(port) = serial {
            return Archive::serial(&self.store, vault, port);
        }
        if let Some(archive) = self.transfer_archive() {
            return archive;
        }
        let origin = self
            .workspaces
            .get(&tab)
            .and_then(|w| w.panes.get(&w.focused))
            .map(|p| &p.origin);
        let (host, ssh) = match origin {
            Some(Origin::Host(id) | Origin::Plain(id)) => (Some(*id), None),
            Some(Origin::Ssh { target, .. }) => (
                None,
                Some((
                    target.host.as_str(),
                    target.port,
                    target.username.as_deref(),
                )),
            ),
            _ => (self.desktops.get(&tab).map(|d| d.host), None),
        };
        Archive::new(&self.store, vault, host, ssh)
    }

    pub(super) fn recent_chat(&self, view: &gpui::Entity<TerminalView>, cx: &mut Context<Self>) {
        let Some(archive) = view.read(cx).assistant.storage.clone() else {
            return;
        };
        let request = Uuid::new_v4();
        view.update(cx, |v, _| v.assistant.loading_recent = Some(request));
        let target = view.downgrade();
        let read = cx.background_spawn(async move { archive.latest() });
        cx.spawn(async move |this, cx| {
            let recent = read.await;
            let _ = this.update(cx, |_, cx| {
                let _ = target.update(cx, |v, _| {
                    let a = &mut v.assistant;
                    if a.loading_recent == Some(request) {
                        a.loading_recent = None;
                        a.recent = recent;
                    }
                });
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn search_archive(&self, cx: &mut Context<Self>) {
        let Some(view) = self.assistant_view(cx) else {
            return;
        };
        let Some(archive) = view.read(cx).assistant.storage.clone() else {
            return;
        };
        let a = &view.read(cx).assistant;
        if !a.searching_archive() {
            return;
        }
        let query = a.archive_query.clone();
        let request = Uuid::new_v4();
        view.update(cx, |v, _| {
            v.assistant.archive = Some(Page::Searching {
                id: request,
                open_first: false,
            })
        });
        let view = view.downgrade();
        cx.spawn(async move |this, cx| {
            gpui::Timer::after(std::time::Duration::from_millis(180)).await;
            let pending = view.read_with(cx, |v, _| {
                matches!(v.assistant.archive, Some(Page::Searching {id, ..}) if id == request)
            });
            if !pending.unwrap_or(false) {
                return;
            }
            let result = cx
                .background_executor()
                .spawn(async move { archive.list(&query) })
                .await;
            let _ = this.update(cx, |shell, cx| {
                let open = view
                    .update(cx, |v, _| {
                        let Some(Page::Searching { id, open_first }) = v.assistant.archive else {
                            return false;
                        };
                        if id != request {
                            return false;
                        }
                        v.assistant.archive = Some(match result {
                            Ok(listing) => Page::saved(listing),
                            Err(e) => Page::Notice(e),
                        });
                        open_first
                    })
                    .unwrap_or(false);
                if open
                    && shell
                        .assistant_view(cx)
                        .is_some_and(|active| active.downgrade() == view)
                {
                    shell.open_first_match(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn open_first_match(&mut self, cx: &mut Context<Self>) {
        let Some(view) = self.assistant_view(cx) else {
            return;
        };
        let Some(Page::Saved(listing, _)) = &view.read(cx).assistant.archive else {
            view.update(cx, |v, _| {
                if let Some(Page::Searching { open_first, .. }) = &mut v.assistant.archive {
                    *open_first = true;
                }
            });
            return;
        };
        if let Some(entry) = listing.entries.first() {
            self.archive_chat(
                Operation::Open(entry.id, entry.hits.first().map(|hit| hit.position)),
                cx,
            );
        }
    }

    fn archive_chat(&mut self, op: Operation, cx: &mut Context<Self>) {
        let Some(view) = self.assistant_view(cx) else {
            return;
        };
        let Some(archive) = view.read(cx).assistant.storage.clone() else {
            return;
        };
        let v = view.read(cx);
        let a = &v.assistant;
        if !a.enabled
            || !a.chats_open
                && !matches!(op, Operation::Open(id, None) if a.recent.as_ref().is_some_and(|e| e.id == id))
            || a.busy(&v.assistant_command)
            || matches!(a.archive, Some(Page::Working(_)))
        {
            return;
        }
        let task = match op {
            Operation::Save => {
                if a.chat.history.is_empty() || !a.searching_archive() {
                    return;
                }
                let title = a.chat.title();
                let turns = a.chat.snapshot();
                let key = a.token.clone();
                cx.background_spawn(async move {
                    archive
                        .save(&title, turns.collect(), &key, None)
                        .map(Outcome::Saved)
                })
            }
            Operation::Open(id, position) => {
                let (entry, pattern) = match &a.archive {
                    Some(Page::Saved(listing, _)) => (
                        listing.entries.iter().find(|e| e.id == id),
                        listing.pattern.clone(),
                    ),
                    None => (a.recent.as_ref().filter(|e| e.id == id), None),
                    _ => return,
                };
                let Some(entry) = entry else { return };
                if position.is_some_and(|p| !entry.hits.iter().any(|hit| hit.position == p)) {
                    return;
                }
                let version = entry.version();
                let open = std::iter::once(&a.chat)
                    .chain(&a.others)
                    .find(|chat| chat.storage.version == Some(version) && !chat.storage.disabled)
                    .map(|chat| chat.number);
                if let Some(number) = open {
                    view.update(cx, |v, cx| {
                        let a = &mut v.assistant;
                        if number == a.chat.number {
                            a.close_chats();
                        } else {
                            a.change_chat(Action::Select(number), &mut v.assistant_command, cx);
                        }
                        if let (Some(p), Some(pattern)) = (position, pattern.as_ref()) {
                            if let Some(turn) = a.chat.history.get_mut(p.turn) {
                                if p.answer {
                                    message::mark_answer(&mut turn.blocks, pattern);
                                } else {
                                    turn.question_marks =
                                        message::marks(&turn.turn.question, pattern);
                                }
                                a.chat.scroll_to(p);
                            }
                        }
                    });
                    cx.notify();
                    return;
                }
                cx.background_spawn(async move {
                    let snapshot = archive.open(id)?;
                    let mut target = None;
                    let mut history = Vec::new();
                    for (index, turn) in snapshot.turns.into_iter().enumerate() {
                        let mut blocks = message::parse(&turn.answer);
                        let mut question_marks = Vec::new();
                        if let (Some(p), Some(pattern)) =
                            (position.filter(|p| p.turn == index), &pattern)
                        {
                            target = Some(p);
                            if p.answer {
                                message::mark_answer(&mut blocks, pattern);
                            } else {
                                question_marks = message::marks(&turn.question, pattern);
                            }
                        }
                        history.push(Exchange {
                            progress: None,
                            blocks,
                            question_marks,
                            turn: turn.into(),
                            saved: Vec::new(),
                        });
                    }
                    Ok(Outcome::Open(
                        snapshot.entry.version(),
                        snapshot.entry.title,
                        history,
                        target,
                    ))
                })
            }
            Operation::List | Operation::Delete(_) => {
                if let Operation::Delete(id) = op {
                    if !matches!(a.archive, Some(Page::Confirm(selected, _)) if selected == id) {
                        return;
                    }
                }
                let query = a.archive_query.clone();
                cx.background_spawn(async move {
                    if let Operation::Delete(id) = op {
                        archive.delete(id)?;
                    }
                    archive.list(&query).map(Outcome::List)
                })
            }
        };
        let request = Uuid::new_v4();
        view.update(cx, |v, _| {
            v.assistant.chats_open = true;
            v.assistant.recent = None;
            v.assistant.loading_recent = None;
            v.assistant.archive = Some(Page::Working(request))
        });
        let view = view.downgrade();
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |_, cx| {
                let _ = view.update(cx, |v, cx| {
                    let a = &mut v.assistant;
                    if let (Operation::Delete(version), Ok(_)) = (op, &result) {
                        for chat in std::iter::once(&mut a.chat).chain(&mut a.others) {
                            if chat.storage.version.is_some_and(|s| s.id == version.id) {
                                chat.storage = ChatStorage {
                                    disabled: true,
                                    ..Default::default()
                                };
                            }
                        }
                    }
                    if !matches!(a.archive, Some(Page::Working(id)) if id == request) {
                        return;
                    }
                    match result {
                        Err(e) => a.archive = Some(Page::Notice(e)),
                        Ok(Outcome::Saved(version)) => {
                            if a.chat.storage.disabled {
                                a.chat.storage.version = Some(version);
                            }
                            a.archive = Some(Page::Notice(tr("Chat saved on this device.").into()));
                        }
                        Ok(Outcome::List(listing)) => {
                            a.field = Field::ArchiveSearch;
                            a.archive = Some(Page::saved(listing));
                        }
                        Ok(Outcome::Open(version, name, history, target)) => {
                            a.change_chat(Action::New, &mut v.assistant_command, cx);
                            a.chat.storage = ChatStorage {
                                version: Some(version),
                                ..Default::default()
                            };
                            a.chat.name = name;
                            a.chat.history = history;
                            a.chat.restored = true;
                            if let Some(position) = target {
                                a.chat.scroll_to(position);
                            }
                        }
                    }
                });
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn chat_header(
        &self,
        a: &Assistant,
        command: &CommandState,
        cx: &Context<Self>,
    ) -> Div {
        let busy = a.busy(command);
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .gap_2()
            .items_center()
            .child(
                div()
                    .id("chat-list")
                    .flex_1()
                    .min_w_0()
                    .h(px(34.))
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_2()
                    .rounded(px(9.))
                    .text_color(rgb(theme::TEXT))
                    .tooltip(|_, cx| {
                        cx.new(|_| crate::ui::cloud::Tooltip(tr("Chat history").into()))
                            .into()
                    })
                    .child(
                        svg()
                            .path(icon("history"))
                            .size(px(17.))
                            .flex_none()
                            .text_color(rgb(theme::TEXT_MUTED)),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(a.chat.title()),
                    )
                    .child(
                        svg()
                            .path(icon("chat_chevron"))
                            .size(px(15.))
                            .flex_none()
                            .text_color(rgb(theme::TEXT_MUTED)),
                    )
                    .when(!busy, |d| {
                        d.icon_feedback()
                            .on_click(self.chat_click(a, Action::Open, cx))
                    }),
            )
            .child(
                icon_button("new-chat", "chat_compose", "New chat")
                    .when(busy, |d| d.opacity(0.4))
                    .when(!busy, |d| d.on_click(self.chat_click(a, Action::New, cx))),
            )
    }

    pub(super) fn resume_chat(
        &self,
        a: &Assistant,
        cx: &Context<Self>,
    ) -> Option<gpui::Stateful<Div>> {
        let entry = a.recent.as_ref()?;
        Some(
            div()
                .id("resume-chat")
                .flex_none()
                .flex()
                .items_center()
                .gap_2()
                .mt_3()
                .px_3()
                .py_2()
                .rounded(px(12.))
                .icon_feedback()
                .child(
                    svg()
                        .path(icon("history"))
                        .size(px(16.))
                        .flex_none()
                        .text_color(rgb(theme::TEXT_MUTED)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(theme::TEXT_MUTED))
                                .child(tr("Continue chat")),
                        )
                        .child(div().truncate().child(entry.title.clone())),
                )
                .child(
                    svg()
                        .path(icon("chat_forward"))
                        .size(px(14.))
                        .flex_none()
                        .text_color(rgb(theme::TEXT_MUTED)),
                )
                .on_click(self.chat_click(a, Action::Archive(Operation::Open(entry.id, None)), cx)),
        )
    }

    fn history_row(&self, a: &Assistant, row: usize, cx: &Context<Self>) -> Div {
        let Some(Page::Saved(listing, rows)) = &a.archive else {
            return div();
        };
        let Some(&(index, hit)) = rows.get(row) else {
            return div();
        };
        let entry = &listing.entries[index];
        let current = a.chat.storage.version == Some(entry.version());
        let mut line = div().h(px(52.)).flex().items_center().gap_1();
        let mut open = div()
            .id(("history-row", row))
            .flex_1()
            .min_w_0()
            .px_2()
            .py_1()
            .rounded(px(9.))
            .icon_feedback();
        let position = if let Some(i) = hit {
            let hit = &entry.hits[i];
            open = open
                .ml_3()
                .child(div().text_xs().text_color(rgb(theme::TEXT_MUTED)).child(tr(
                    if hit.position.answer {
                        "AI assistant"
                    } else {
                        "You"
                    },
                )))
                .child(
                    div()
                        .text_sm()
                        .truncate()
                        .child(message::marked(&hit.snippet, listing.pattern.as_ref())),
                );
            Some(hit.position)
        } else {
            let stamp = chrono::DateTime::from_timestamp_millis(entry.saved_at)
                .map(|t| {
                    t.with_timezone(&chrono::Local)
                        .format("%Y-%m-%d · %H:%M")
                        .to_string()
                })
                .unwrap_or_default();
            open = open
                .when(current, |d| d.bg(rgb(theme::SURFACE)))
                .child(
                    div()
                        .truncate()
                        .child(message::marked(&entry.title, listing.pattern.as_ref())),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(theme::TEXT_MUTED))
                        .child(stamp),
                );
            entry.hits.first().map(|hit| hit.position)
        };
        line = line.child(open.on_click(self.chat_click(
            a,
            Action::Archive(Operation::Open(entry.id, position)),
            cx,
        )));
        if hit.is_none() {
            line = line.child(
                icon_button(&format!("remove-{}", entry.id), "trash", "Delete")
                    .on_click(self.chat_click(a, Action::Confirm(entry.id), cx)),
            );
        }
        line
    }

    pub(super) fn chat_list(&self, a: &Assistant, input: Option<Div>, cx: &Context<Self>) -> Div {
        let mut panel = div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap_2()
            .text_color(rgb(theme::TEXT));
        let cancel = || {
            compact_button("cancel-chat-action", tr("Cancel"), Kind::Text, false)
                .on_click(self.chat_click(a, Action::Back, cx))
        };
        if a.rename.is_some() {
            return panel.children(input).child(
                div()
                    .flex()
                    .justify_end()
                    .items_center()
                    .gap_1()
                    .child(cancel())
                    .child(
                        compact_button(
                            "save-chat-name",
                            tr("Save"),
                            Kind::Accent,
                            a.rename.as_ref().is_none_or(|n| n.trim().is_empty()),
                        )
                        .on_click(self.chat_click(a, Action::Save, cx)),
                    ),
            );
        }
        match &a.archive {
            Some(Page::Confirm(id, title)) => {
                return panel
                    .child(
                        div()
                            .py_2()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .truncate()
                            .child(title.clone()),
                    )
                    .child(tr(
                        "Delete this saved copy? Open chats will stay in memory.",
                    ))
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .items_center()
                            .gap_1()
                            .child(
                                compact_button("cancel-deletion", tr("Cancel"), Kind::Text, false)
                                    .on_click(self.chat_click(
                                        a,
                                        Action::Archive(Operation::List),
                                        cx,
                                    )),
                            )
                            .child(
                                compact_button(
                                    "delete-saved-chat",
                                    tr("Delete"),
                                    Kind::Error,
                                    false,
                                )
                                .on_click(self.chat_click(
                                    a,
                                    Action::Archive(Operation::Delete(*id)),
                                    cx,
                                )),
                            ),
                    );
            }
            Some(Page::Notice(text)) => {
                return panel.child(div().px_2().py_3().child(text.clone())).child(
                    super::menu_action("history-again", "history", "Chat history")
                        .on_click(self.chat_click(a, Action::Archive(Operation::List), cx)),
                )
            }
            Some(Page::Working(_)) | None => {
                return panel.child(
                    div()
                        .p_2()
                        .text_color(rgb(theme::TEXT_MUTED))
                        .child(tr("Loading…")),
                )
            }
            _ => {}
        }
        panel = panel.children(input);
        if a.archive_query.is_empty() {
            let mut active = div()
                .id("active-chats")
                .flex_none()
                .max_h(px(144.))
                .overflow_y_scroll()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .pl_2()
                        .py_1()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child(a.chat.title()),
                        )
                        .child(
                            icon_button("rename-chat", "chat_edit", "Rename")
                                .on_click(self.chat_click(a, Action::Rename, cx)),
                        )
                        .when(!a.chat.history.is_empty(), |d| {
                            d.child(
                                icon_button("save-chat", "archive", "Save a copy").on_click(
                                    self.chat_click(a, Action::Archive(Operation::Save), cx),
                                ),
                            )
                            .child(
                                icon_button("clear-chat", "chat_close", "Clear chat")
                                    .on_click(self.chat_click(a, Action::Clear, cx)),
                            )
                        }),
                );
            for chat in a.others.iter().rev() {
                if chat.storage.version.is_some()
                    && !chat.storage.disabled
                    && matches!(&a.archive,
                    Some(Page::Saved(listing, _)) if listing.entries.iter().any(|e| Some(e.version()) == chat.storage.version))
                {
                    continue;
                }
                let title = if chat.name.is_empty()
                    && chat.history.is_empty()
                    && !chat.question.trim().is_empty()
                {
                    chat.question.trim().chars().take(64).collect()
                } else {
                    chat.title()
                };
                active = active.child(
                    div()
                        .id(("chat", chat.number))
                        .px_2()
                        .py_2()
                        .rounded(px(9.))
                        .truncate()
                        .icon_feedback()
                        .child(title)
                        .on_click(self.chat_click(a, Action::Select(chat.number), cx)),
                );
            }
            panel = panel.child(active);
        }
        if let Some(Page::Saved(listing, rows)) = &a.archive {
            if listing.unreadable {
                panel = panel.child(
                    div()
                        .text_color(rgb(theme::ERROR))
                        .child(tr("Some saved chats could not be opened.")),
                );
            }
            if rows.is_empty() {
                panel = panel.child(
                    div()
                        .flex_1()
                        .p_2()
                        .text_color(rgb(theme::TEXT_MUTED))
                        .child(tr(if listing.pattern.is_some() {
                            "No results"
                        } else {
                            "No saved chats for this terminal."
                        })),
                );
            } else {
                let shell = cx.entity();
                let view = self.assistant_view(cx).unwrap();
                panel = panel
                    .child(
                        div()
                            .flex_none()
                            .px_2()
                            .text_xs()
                            .text_color(rgb(theme::TEXT_MUTED))
                            .child(tr("Saved chats")),
                    )
                    .child(
                        gpui::uniform_list("saved-chats", rows.len(), move |range, _, cx| {
                            shell.update(cx, |sh, cx| {
                                let a = &view.read(cx).assistant;
                                range.map(|index| sh.history_row(a, index, cx)).collect()
                            })
                        })
                        .flex_1()
                        .min_h_0()
                        .w_full(),
                    );
            }
        } else {
            panel = panel.child(
                div()
                    .flex_1()
                    .p_2()
                    .text_color(rgb(theme::TEXT_MUTED))
                    .child(tr("Loading…")),
            );
        }
        panel.child(
            div()
                .flex_none()
                .border_t_1()
                .border_color(rgb(theme::INPUT))
                .pt_2()
                .child(
                    dialog::checkbox(
                        "autosave-chat",
                        tr("Autosave this chat"),
                        !a.chat.storage.disabled,
                    )
                    .on_click(self.chat_click(a, Action::Autosave, cx)),
                )
                .child(div().text_xs().text_color(rgb(theme::TEXT_MUTED)).child(tr(
                    if a.chat.storage.pending.is_some() {
                        "Saving chat…"
                    } else {
                        "The encrypted copy includes sent files and shared command output."
                    },
                ))),
        )
    }
}
