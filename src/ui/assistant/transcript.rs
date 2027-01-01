use super::*;
use crate::ui::terminal_view::TerminalView;
use gpui::{Entity, ListAlignment, ListOffset, ListState};

impl Chat {
    pub(super) fn list(&self, streaming: bool) -> &ListState {
        let count = (self.history.len() + usize::from(streaming)) * 2;
        let list = self
            .transcript
            .get_or_init(|| ListState::new(count, ListAlignment::Bottom, px(160.)));
        let old = list.item_count();
        if old != count {
            let start = old.min(count);
            list.splice(start..old, count - start);
        }
        list
    }

    pub(super) fn follow_latest(&self) {
        if let Some(list) = self.transcript.get() {
            list.scroll_to(ListOffset {
                item_ix: list.item_count(),
                offset_in_item: px(0.),
            });
        }
    }
}

impl Shell {
    pub(super) fn transcript(
        &self,
        view: &Entity<TerminalView>,
        chrome: theme::Chrome,
        streaming: bool,
        cx: &Context<Self>,
    ) -> Div {
        let a = &view.read(cx).assistant;
        let list = a.chat.list(streaming).clone();
        if list.item_count() == 0 {
            return self.chat_prompts(view, cx);
        }
        let shell = cx.entity();
        let target = view.clone();
        let number = a.chat.number;
        let scrolled = list.logical_scroll_top().item_ix < list.item_count();
        div()
            .flex_1()
            .min_h_0()
            .relative()
            .overflow_hidden()
            .child(
                gpui::list(list.clone(), move |index, window, cx| {
                    shell.update(cx, |shell, cx| {
                        if target.read(cx).assistant.chat.number != number {
                            return div().into_any_element();
                        }
                        shell
                            .transcript_row(&target, index, chrome, window, cx)
                            .into_any_element()
                    })
                })
                .size_full(),
            )
            .when(scrolled, |d| {
                d.child(
                    div().absolute().bottom_2().w_full().flex().justify_center().child(
                        icon_button("latest-message", "arrow_down", "Jump to latest")
                            .rounded_full()
                            .bg(rgb(theme::SURFACE))
                            .border_1()
                            .border_color(rgb(theme::HOVER))
                            .shadow_sm()
                            .occlude()
                            .on_click(cx.listener(move |_, _, _, cx| {
                                list.scroll_to(ListOffset {
                                    item_ix: list.item_count(),
                                    offset_in_item: px(0.),
                                });
                                cx.notify();
                            })),
                    ),
                )
            })
    }

    fn transcript_row(
        &self,
        view: &Entity<TerminalView>,
        index: usize,
        chrome: theme::Chrome,
        window: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let v = view.read(cx);
        let a = &v.assistant;
        let generation = v.generation;
        let exchange = index / 2;
        let row = div().w_full().min_w_0().px_1().py_2().flex().flex_col().gap_2();
        let question = |text: &str, marks: message::Marks| {
            div().w_full().flex().justify_end().px_1().py_2().child(
                div()
                    .min_w_0()
                    .max_w(gpui::relative(0.9))
                    .px_3()
                    .py_2()
                    .rounded(px(18.))
                    .bg(rgb(theme::INPUT))
                    .line_height(px(22.))
                    .child(gpui::StyledText::new(text.to_owned()).with_highlights(marks)),
            )
        };
        let Some(Exchange {
            progress,
            turn,
            blocks,
            question_marks,
            saved,
        }) = a.chat.history.get(exchange)
        else {
            let Some(request) = &a.request else { return row };
            if index % 2 == 0 {
                return question(request.question.as_deref().unwrap_or_default(), vec![]);
            }
            return row
                .child(self.assistant_progress(request.id, &request.progress, cx))
                .child(div().line_height(px(22.)).child(request.progress.partial.clone()));
        };
        if index % 2 == 0 {
            return question(
                turn.attachment_summary.as_deref().filter(|_| question_marks.is_empty()).unwrap_or(&turn.question),
                question_marks.clone(),
            );
        }
        let latest = exchange + 1 == a.chat.history.len() && a.request.is_none();
        let turn_id = turn.id;
        let checklist = (latest && !a.chat.restored && !a.chat.commands.steps().is_empty())
            .then(|| self.command_checklist(view, turn_id, window, cx));
        let mut body = row
            .children(progress.as_ref().map(|p| self.assistant_progress(turn.id, p, cx)))
            .child(message::render(blocks, turn.id, chrome, checklist, &a.chat, cx));
        for edit in saved {
            let id = edit.id;
            let status = tr(if edit.undo.is_some() {
                "File saved"
            } else {
                "File edit undone"
            });
            let origin = tr(if edit.target.remote {
                "Server file"
            } else {
                "Local file"
            });
            let busy = a.request.is_some() || a.saving.is_some();
            let mut card = div()
                .flex_none()
                .flex()
                .flex_col()
                .gap_1()
                .rounded(px(12.))
                .p_2()
                .bg(rgb(chrome.tab))
                .child(div().text_color(rgb(theme::ACCENT)).child(status))
                .child(
                    div()
                        .text_xs()
                        .child(format!("{}: {}", origin, edit.target.path.display())),
                );
            if edit.undo.is_some() {
                card = card.child(
                    compact_button(
                        &format!("undo-file-{id}"),
                        tr(if a.saving == Some(id) {
                            "Undoing edit…"
                        } else {
                            "Undo file edit"
                        }),
                        Kind::Regular,
                        busy,
                    )
                    .when(!busy, |d| {
                        d.on_click(cx.listener(move |shell, _, _, cx| shell.save_proposal(id, cx)))
                    }),
                );
            }
            body = body.child(card);
        }
        if let Some(code) = turn.exit_code {
            body = body.child(div().text_xs().child(format!("{}: {code}", tr("Command exit code"))));
        }
        if latest {
            if a.chat.restored {
                body = body.child(
                    div()
                        .text_xs()
                        .text_color(rgb(theme::TEXT_MUTED))
                        .child(tr("Your next message will include this saved conversation.")),
                );
            } else if turn.answer.lines().any(|line| line == "```edit_file") {
                if a.chat.proposals.is_empty() && saved.is_empty() {
                    body = body.child(div().text_xs().child(tr("Edit not applied")));
                }
                for edit in &a.chat.proposals {
                    let edit_id = edit.id;
                    let busy = a.saving.is_some() || a.request.is_some();
                    let target = view.clone();
                    body = body
                        .child(div().flex_none().child(tr(if edit.target.remote {
                            "Server file"
                        } else {
                            "Local file"
                        })))
                        .child(div().flex_none().child(edit.target.path.display().to_string()));
                    for (line, change) in &edit.changes {
                        body = body.child(div().text_xs().child(format!("{}: {}", tr("Starting line"), line)));
                        for (prefix, text, color) in
                            [("-", &change.old, theme::ERROR), ("+", &change.new, theme::ACCENT)]
                        {
                            let lines = text
                                .split('\n')
                                .map(|l| format!("{prefix} {l}"))
                                .collect::<Vec<_>>()
                                .join("\n");
                            body = body.child(
                                div()
                                    .flex_none()
                                    .rounded(px(12.))
                                    .bg(rgb(chrome.input))
                                    .p_2()
                                    .font_family("Menlo")
                                    .text_xs()
                                    .text_color(rgb(color))
                                    .child(lines),
                            );
                        }
                    }
                    body = body.child(
                        div()
                            .flex_none()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .justify_end()
                            .child(
                                compact_button(
                                    &format!("apply-file-edit-{edit_id}"),
                                    tr(if a.saving == Some(edit_id) {
                                        "Saving file…"
                                    } else {
                                        "Apply file edit"
                                    }),
                                    Kind::Accent,
                                    busy,
                                )
                                .when(!busy, |d| {
                                    d.on_click(cx.listener(move |shell, _, _, cx| shell.save_proposal(edit_id, cx)))
                                }),
                            )
                            .child(
                                compact_button(
                                    &format!("reject-file-edit-{edit_id}"),
                                    tr("Discard edit"),
                                    Kind::Regular,
                                    busy,
                                )
                                .when(!busy, |d| {
                                    d.on_click(cx.listener(move |_, _, _, cx| {
                                        target.update(cx, |v, _| {
                                            let a = &mut v.assistant;
                                            if a.chat.history.last().is_some_and(|t| t.turn.id == turn_id)
                                                && a.saving.is_none()
                                            {
                                                a.chat.proposals.retain(|p| p.id != edit_id);
                                                a.chat.error = None;
                                            }
                                        });
                                        cx.notify();
                                    }))
                                }),
                            ),
                    );
                }
            } else if let Some(path) = suggestion(&turn.answer, "```list_directory")
                .filter(|path| path.starts_with('/') && view.read(cx).assistant_ssh().is_some())
            {
                let path = path.to_owned();
                let ready = a.request.is_none() && a.reading.is_none();
                body = body.child(div().flex_none().child(path.clone())).child(
                    compact_button("approve-folder", tr("Review server folder"), Kind::Accent, !ready).when(
                        ready,
                        |d| {
                            d.on_click(cx.listener(move |shell, _, _, cx| {
                                let Some(view) = shell.assistant_view(cx) else {
                                    return;
                                };
                                if view
                                    .read(cx)
                                    .assistant
                                    .chat
                                    .history
                                    .last()
                                    .is_some_and(|t| t.turn.id == turn_id)
                                {
                                    shell.browse_server(Some(path.clone()), cx);
                                }
                            }))
                        },
                    ),
                );
            } else if let Some(path) = suggestion(&turn.answer, "```read_file")
                .filter(|path| path.starts_with('/') && view.read(cx).assistant_ssh().is_some())
            {
                let path = path.to_owned();
                let ready = a.request.is_none() && a.reading.is_none();
                body = body.child(div().flex_none().child(path.clone())).child(
                    compact_button("approve-read", tr("Read file for review"), Kind::Accent, !ready).when(ready, |d| {
                        d.on_click(cx.listener(move |shell, _, _, cx| {
                            let Some(view) = shell.assistant_view(cx) else {
                                return;
                            };
                            let v = view.read(cx);
                            if v.generation != generation
                                || !v.assistant.chat.history.last().is_some_and(|t| t.turn.id == turn_id)
                            {
                                return;
                            }
                            view.update(cx, |v, _| {
                                v.assistant.chat.remote_path = path.clone();
                            });
                            shell.attach_file(true, cx);
                        }))
                    }),
                );
            }
        }
        body
    }
}
