use super::{
    dialog, message, theme, tr, Assistant, Chat, CommandState, Exchange, Field, Kind, Shell,
};
use crate::ui::{
    assets::icon,
    pointer::PointerFeedback,
    terminal_view::{TerminalEvent, TerminalView},
    workspace::Origin,
};
use gpui::{div, prelude::*, px, rgb, svg, Context, Div};
use termian_native::assistant::archive::{Archive, Listing, Position, Version};
use uuid::Uuid;

pub(super) enum Page {
    Working(Uuid),
    Searching { id: Uuid, open_first: bool },
    Notice(String),
    Saved(Listing),
    Confirm(Version, String),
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
    Open(Version, String, Vec<Exchange>, Option<(Uuid, bool)>),
}

#[derive(Default)]
pub(super) struct ChatStorage {
    version: Option<Version>,
    autosave: Option<Archive>,
    pending: Option<Uuid>,
    dirty: bool,
}

impl Chat {
    fn title(&self) -> String {
        if self.name.is_empty() {
            format!("{} {}", tr("Chat"), self.number + 1)
        } else {
            self.name.clone()
        }
    }
}

#[derive(Clone, Copy)]
enum Action {
    Open,
    New,
    Select(usize),
    Rename,
    Save,
    Back,
    Confirm(Uuid),
    Archive(Operation),
    Autosave,
}

impl Assistant {
    pub(super) fn autosave(&mut self, cx: &mut Context<TerminalView>) {
        let Some(archive) = &self.chat.storage.autosave else {
            return;
        };
        if self.chat.history.is_empty() {
            return;
        }
        if self.chat.storage.pending.is_some() {
            self.chat.storage.dirty = true;
            return;
        }
        let archive = archive.clone();
        let title = self.chat.title();
        let turns = self.chat.history.iter().map(|e| e.turn.clone()).collect();
        let key = self.token.clone();
        let previous = self.chat.storage.version;
        let request = Uuid::new_v4();
        self.chat.storage.pending = Some(request);
        let write = cx.background_spawn(async move { archive.save(&title, turns, &key, previous) });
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
                        storage.autosave = None;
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
        matches!(self.archive, Some(Page::Saved(_) | Page::Searching { .. }))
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
                if let Some(Page::Saved(listing)) = &self.archive {
                    if let Some(entry) = listing.entries.iter().find(|e| e.id == id) {
                        self.archive = Some(Page::Confirm(entry.version(), entry.title.clone()));
                    }
                }
                return;
            }
            Action::Archive(_) | Action::Autosave => return,
            Action::Open => {
                self.chats_open = true;
                return;
            }
            Action::New => {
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
            Action::Rename => {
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
        let view = self.active_terminal().unwrap();
        let generation = view.read(cx).generation;
        let number = a.chat.number;
        Box::new(cx.listener(move |shell, _, window, cx| {
            if shell.active_terminal().as_ref() != Some(&view) {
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
                        || a.archive.is_some()
                        || a.busy(&v.assistant_command)
                    {
                        return;
                    }
                    if a.chat.storage.autosave.take().is_none() {
                        a.chat.storage.autosave = shell.chat_archive();
                        a.autosave(cx);
                    }
                } else {
                    a.change_chat(action, &mut v.assistant_command, cx);
                }
            });
            window.focus(&shell.panel_focus);
            cx.notify();
        }))
    }

    fn chat_archive(&self) -> Option<Archive> {
        let w = self.workspaces.get(&self.tabs.active().id)?;
        let (host, ssh) = match &w.panes.get(&w.focused)?.origin {
            Origin::Local => (None, None),
            Origin::Host(id) => (Some(*id), None),
            Origin::Ssh { target, .. } => (
                None,
                Some((
                    target.host.as_str(),
                    target.port,
                    target.username.as_deref(),
                )),
            ),
            Origin::None => return None,
        };
        Some(Archive::new(&self.store, self.vaults.selected(), host, ssh))
    }

    pub(super) fn search_archive(&self, cx: &mut Context<Self>) {
        let (Some(view), Some(archive)) = (self.active_terminal(), self.chat_archive()) else {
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
                            Ok(listing) => Page::Saved(listing),
                            Err(e) => Page::Notice(e),
                        });
                        open_first
                    })
                    .unwrap_or(false);
                if open
                    && shell
                        .active_terminal()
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
        let Some(view) = self.active_terminal() else {
            return;
        };
        let Some(Page::Saved(listing)) = &view.read(cx).assistant.archive else {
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
        let (Some(view), Some(archive)) = (self.active_terminal(), self.chat_archive()) else {
            return;
        };
        let v = view.read(cx);
        let a = &v.assistant;
        if !a.enabled
            || !a.chats_open
            || a.busy(&v.assistant_command)
            || matches!(a.archive, Some(Page::Working(_)))
        {
            return;
        }
        let task = match op {
            Operation::Save => {
                if a.chat.history.is_empty() || a.archive.is_some() {
                    return;
                }
                let title = a.chat.title();
                let turns = a.chat.history.iter().map(|e| e.turn.clone()).collect();
                let key = a.token.clone();
                cx.background_spawn(async move {
                    archive.save(&title, turns, &key, None).map(Outcome::Saved)
                })
            }
            Operation::Open(id, position) => {
                let Some(Page::Saved(listing)) = &a.archive else {
                    return;
                };
                let Some(entry) = listing.entries.iter().find(|e| e.id == id) else {
                    return;
                };
                if position.is_some_and(|p| !entry.hits.iter().any(|hit| hit.position == p)) {
                    return;
                }
                let pattern = listing.pattern.clone();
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
                            target = Some((turn.id, p.answer));
                            if p.answer {
                                message::mark_answer(&mut blocks, pattern);
                            } else {
                                question_marks = message::marks(&turn.question, pattern);
                            }
                        }
                        history.push(Exchange {
                            blocks,
                            question_marks,
                            turn,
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
                                chat.storage = ChatStorage::default();
                            }
                        }
                    }
                    if !matches!(a.archive, Some(Page::Working(id)) if id == request) {
                        return;
                    }
                    match result {
                        Err(e) => a.archive = Some(Page::Notice(e)),
                        Ok(Outcome::Saved(version)) => {
                            if a.chat.storage.autosave.is_none() {
                                a.chat.storage.version = Some(version);
                            }
                            a.archive = Some(Page::Notice(tr("Chat saved on this device.").into()));
                        }
                        Ok(Outcome::List(listing)) => {
                            a.field = Field::ArchiveSearch;
                            a.archive = Some(Page::Saved(listing));
                        }
                        Ok(Outcome::Open(version, name, history, target)) => {
                            a.change_chat(Action::New, &mut v.assistant_command, cx);
                            a.chat.storage.version = Some(version);
                            a.chat.name = name;
                            a.chat.history = history;
                            a.chat.restored = true;
                            if target.is_some() {
                                a.chat.jump.set(target);
                            } else {
                                a.chat.scroll.scroll_to_bottom();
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
            .flex_none()
            .flex()
            .gap_1()
            .items_center()
            .child(
                div()
                    .id("chat-list")
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_1()
                    .h(px(36.))
                    .px_2()
                    .rounded_md()
                    .text_color(rgb(theme::TEXT))
                    .when(!busy, |d| d.icon_feedback())
                    .when(busy, |d| d.opacity(0.5))
                    .child(div().flex_1().min_w_0().truncate().child(a.chat.title()))
                    .child(
                        svg()
                            .path(icon("caret_down"))
                            .size(px(10.))
                            .text_color(rgb(theme::TEXT_MUTED)),
                    )
                    .on_click(self.chat_click(a, Action::Open, cx)),
            )
            .child(
                dialog::button("new-chat", tr("New chat"), Kind::Regular, busy)
                    .on_click(self.chat_click(a, Action::New, cx)),
            )
    }

    pub(super) fn chat_list(&self, a: &Assistant, input: Option<Div>, cx: &Context<Self>) -> Div {
        let panel = div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap_2()
            .text_color(rgb(theme::TEXT));
        let back = dialog::button("chat-back", tr("Back"), Kind::Text, false)
            .on_click(self.chat_click(a, Action::Back, cx));
        if a.chat.storage.pending.is_some() {
            return panel.child(tr("Saving chat…"));
        }
        if let Some(page) = &a.archive {
            let panel = panel.child(back).children(input);
            return match page {
                Page::Working(_) | Page::Searching { .. } => panel.child(tr("Working…")),
                Page::Notice(text) => panel.child(text.clone()),
                Page::Confirm(id, title) => panel
                    .child(title.clone())
                    .child(tr(
                        "Delete this saved copy? Open chats will stay in memory.",
                    ))
                    .child(
                        dialog::button("delete-saved-chat", tr("Delete"), Kind::Error, false)
                            .on_click(self.chat_click(
                                a,
                                Action::Archive(Operation::Delete(*id)),
                                cx,
                            )),
                    ),
                Page::Saved(listing) => {
                    let mut list = div()
                        .id("saved-chats")
                        .flex_1()
                        .min_h_0()
                        .p(px(2.)).overflow_y_scroll();
                    if listing.unreadable {
                        list = list.child(
                            div()
                                .text_color(rgb(theme::ERROR))
                                .child(tr("Some saved chats could not be opened.")),
                        );
                    }
                    if listing.entries.is_empty() && listing.pattern.is_some() {
                        list = list.child(tr("No results"));
                    } else if listing.entries.is_empty() && !listing.unreadable {
                        list = list.child(tr("No saved chats for this terminal."));
                    }
                    for entry in &listing.entries {
                        let stamp = chrono::DateTime::from_timestamp_millis(entry.saved_at)
                            .map(|t| {
                                t.with_timezone(&chrono::Local)
                                    .format("%Y-%m-%d %H:%M:%S")
                                    .to_string()
                            })
                            .unwrap_or_default();
                        list = list.child(
                            div()
                                .flex()
                                .gap_1()
                                .items_center()
                                .child(
                                    div()
                                        .id(gpui::SharedString::from(format!("open-{}", entry.id)))
                                        .flex_1()
                                        .min_w_0()
                                        .px_2()
                                        .py_2()
                                        .rounded_md()
                                        .icon_feedback()
                                        .child(div().truncate().child(message::marked(
                                            &entry.title,
                                            listing.pattern.as_ref(),
                                        )))
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(rgb(theme::TEXT_MUTED))
                                                .child(stamp),
                                        )
                                        .on_click(self.chat_click(
                                            a,
                                            Action::Archive(Operation::Open(
                                                entry.id,
                                                entry.hits.first().map(|hit| hit.position),
                                            )),
                                            cx,
                                        )),
                                )
                                .child(
                                    dialog::button(
                                        &format!("remove-{}", entry.id),
                                        tr("Delete"),
                                        Kind::Text,
                                        false,
                                    )
                                    .on_click(self.chat_click(
                                        a,
                                        Action::Confirm(entry.id),
                                        cx,
                                    )),
                                ),
                        );
                        for (index, hit) in entry.hits.iter().enumerate() {
                            let who = tr(if hit.position.answer {
                                "AI assistant"
                            } else {
                                "You"
                            });
                            list = list.child(
                                div()
                                    .id(gpui::SharedString::from(format!(
                                        "hit-{}-{index}",
                                        entry.id
                                    )))
                                    .rounded_md()
                                    .py_1()
                                    .px_2()
                                    .ml_2()
                                    .icon_feedback()
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(rgb(theme::TEXT_MUTED))
                                            .child(who),
                                    )
                                    .child(div().text_sm().child(message::marked(
                                        &hit.snippet,
                                        listing.pattern.as_ref(),
                                    )))
                                    .on_click(self.chat_click(
                                        a,
                                        Action::Archive(Operation::Open(
                                            entry.id,
                                            Some(hit.position),
                                        )),
                                        cx,
                                    )),
                            );
                        }
                    }
                    panel.child(list)
                }
            };
        }
        if let Some(input) = input {
            return panel.child(input).child(
                div().flex().justify_between().child(back).child(
                    dialog::button(
                        "save-chat-name",
                        tr("Save"),
                        Kind::Accent,
                        a.rename.as_ref().is_none_or(|n| n.trim().is_empty()),
                    )
                    .on_click(self.chat_click(a, Action::Save, cx)),
                ),
            );
        }
        let mut list = div()
            .id("other-chats")
            .flex_1()
            .min_h_0()
            .p(px(2.)).overflow_y_scroll();
        let mut chats = a.others.iter().collect::<Vec<_>>();
        chats.sort_unstable_by_key(|chat| std::cmp::Reverse(chat.number));
        for chat in chats {
            list = list.child(
                div()
                    .id(("chat", chat.number))
                    .px_2()
                    .py_2()
                    .rounded_md()
                    .truncate()
                    .icon_feedback()
                    .child(chat.title())
                    .on_click(self.chat_click(a, Action::Select(chat.number), cx)),
            );
        }
        panel
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(back)
                    .child(
                        dialog::button("rename-chat", tr("Rename"), Kind::Text, false)
                            .on_click(self.chat_click(a, Action::Rename, cx)),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .rounded_md()
                    .bg(rgb(self.panel_colors(cx).tab_active))
                    .px_2()
                    .py_2()
                    .truncate()
                    .child(a.chat.title()),
            )
            .child(list)
            .when(self.chat_archive().is_some(), |panel| {
                panel
                    .child(div().text_xs().text_color(rgb(theme::TEXT_MUTED)).child(tr(
                        "The encrypted copy includes sent files and shared command output.",
                    )))
                    .child(
                        dialog::checkbox(
                            "autosave-chat",
                            tr("Autosave this chat"),
                            a.chat.storage.autosave.is_some(),
                        )
                        .on_click(self.chat_click(a, Action::Autosave, cx)),
                    )
                    .when(a.chat.storage.version.is_some(), |p| {
                        p.child(
                            div()
                                .text_xs()
                                .text_color(rgb(theme::TEXT_MUTED))
                                .child(tr("Autosave updates the existing copy.")),
                        )
                    })
                    .when(!a.chat.history.is_empty(), |p| {
                        p.child(
                            dialog::button("save-chat", tr("Save a copy"), Kind::Regular, false)
                                .on_click(self.chat_click(a, Action::Archive(Operation::Save), cx)),
                        )
                    })
                    .child(
                        dialog::button("saved-chats", tr("Saved chats"), Kind::Regular, false)
                            .on_click(self.chat_click(a, Action::Archive(Operation::List), cx)),
                    )
            })
    }
}
