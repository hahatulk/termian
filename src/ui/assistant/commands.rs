use super::*;
use crate::ui::{assets::icon, terminal_view::TerminalView};
use gpui::{svg, ElementId, Entity, FontWeight, SharedString};
use termian_native::assistant::valid_command;
use uuid::Uuid;

impl Chat {
    fn command_text<'a>(&'a self, idea: &'a CommandIdea) -> &'a str {
        if let Some(output) = &idea.output {
            return &output.command;
        }
        self.edited_command
            .as_ref()
            .filter(|(id, _)| *id == idea.id)
            .map(|(_, text)| text.as_str())
            .unwrap_or(&idea.command)
    }

    pub(super) fn end_edit(&mut self) {
        self.edited_command = None;
        self.review_command = None;
    }
}

fn action_id(name: &str, id: Uuid) -> ElementId {
    SharedString::from(format!("{name}-{id}")).into()
}

fn run_button(id: Uuid, label: &'static str, ready: bool) -> gpui::Stateful<Div> {
    div()
        .id(action_id("run", id))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .gap_1()
        .min_h(px(32.)).py_1()
        .px_3()
        .rounded_full()
        .bg(rgb(theme::ACCENT))
        .text_color(rgb(theme::ON_ACCENT))
        .text_size(px(13.))
        .font_weight(FontWeight::MEDIUM)
        .child(
            svg()
                .path(icon("chat_run"))
                .size(px(15.))
                .flex_none()
                .text_color(rgb(theme::ON_ACCENT)),
        )
        .child(tr(label))
        .when(ready, |d| d.surface_feedback(theme::ACCENT))
        .when(!ready, |d| d.opacity(0.45))
}

impl Shell {
    fn run_idea(&mut self, id: Uuid, text: &str, reviewed: bool, cx: &mut Context<Self>) {
        let Some(view) = self.active_terminal() else {
            return;
        };
        let v = view.read(cx);
        let a = &v.assistant;
        let chat = &a.chat;
        let Some(idea) = chat.commands.next_step().filter(|c| c.id == id) else {
            return;
        };
        if !a.enabled
            || a.request.is_some()
            || a.saving.is_some()
            || a.reading.is_some()
            || v.assistant_command.active_id().is_some()
            || chat.restored
            || chat.commands_generation != v.generation
            || idea.remaining() == 0
            || chat.command_text(idea) != text
            || !valid_command(text)
        {
            return;
        }
        if !chat.separate_channel {
            if !v.automation_ready() {
                return;
            }
            view.update(cx, |v, _| {
                v.assistant.field = Field::Question;
                v.assistant_command = CommandState::Active {
                    id,
                    expected: text.to_owned(),
                    interrupted: false,
                };
                v.run(text);
            });
            cx.notify();
            return;
        }

        let Some(session) = v.assistant_ssh() else {
            return;
        };
        if !reviewed {
            view.update(cx, |v, _| v.assistant.chat.review_command = Some(id));
            cx.notify();
            return;
        }
        if chat.review_command != Some(id) {
            return;
        }
        let command = text.to_owned();
        let result = session.channels().execute(command.clone());
        view.update(cx, |v, _| {
            v.assistant.saving = Some(id);
            v.assistant.chat.review_command = None;
            v.assistant.field = Field::Question;
        });
        cx.notify();
        let view = view.downgrade();
        cx.spawn(async move |this, cx| {
            let (code, output) = match result.await {
                Ok(Ok(e)) => (
                    e.status.map(i64::from),
                    format!("stdout:\n{}\nstderr:\n{}", e.stdout, e.stderr),
                ),
                Ok(Err(e)) => (None, e),
                Err(_) => (None, tr("Connection closed. Outcome unknown.").into()),
            };
            let _ = this.update(cx, |_, cx| {
                let _ = view.update(cx, |v, _| {
                    let a = &mut v.assistant;
                    if a.saving != Some(id) || a.chat.commands_generation != v.generation {
                        return;
                    }
                    a.saving = None;
                    a.chat.end_edit();
                    a.chat
                        .commands
                        .finish(id, &command, code, &output, &a.token);
                    a.chat.expanded_result = Some(id);
                });
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn command_checklist(
        &self,
        view: &Entity<TerminalView>,
        turn: Uuid,
        window: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let v = view.read(cx);
        let a = &v.assistant;
        let chat = &a.chat;
        let plan = &chat.commands;
        let next = plan.next_step().map(|step| step.id);
        let completed = plan.completed();
        let busy = a.request.is_some()
            || a.saving.is_some()
            || a.reading.is_some()
            || v.assistant_command.active_id().is_some();
        let mut card = div()
            .min_w_0()
            .flex_none()
            .flex()
            .flex_col()
            .text_size(px(13.))
            .line_height(px(19.))
            .rounded(px(14.))
            .border_1()
            .border_color(rgb(theme::HOVER))
            .bg(rgb(theme::SURFACE))
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .child(
                        svg()
                            .path(icon("chat_terminal"))
                            .size(px(16.))
                            .text_color(rgb(theme::TEXT_MUTED)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(tr("Commands")),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(theme::TEXT_MUTED))
                            .child(format!("{completed}/{}", plan.steps().len())),
                    ),
            );
        for (index, step) in plan.steps().iter().enumerate() {
            let id = step.id;
            let current = next == Some(id);
            let running = a.saving == Some(id) || v.assistant_command.active_id() == Some(id);
            let editing = chat.edited_command.as_ref().is_some_and(|(k, _)| *k == id) && !running;
            let text = chat.command_text(step);
            let mut item = div()
                .flex_none()
                .min_w_0()
                .flex()
                .flex_col()
                .gap_1()
                .p_2()
                .border_t_1()
                .border_color(rgb(theme::INPUT));
            let checked = step.output.as_ref().is_some_and(|result| result.checked);
            let mark = div()
                .flex_none()
                .size(px(17.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(5.))
                .border_1()
                .border_color(rgb(if checked {
                    theme::ACCENT
                } else {
                    theme::TEXT_MUTED
                }))
                .when(checked, |d| {
                    d.bg(rgb(theme::ACCENT)).child(
                        svg()
                            .path(icon("check"))
                            .size(px(13.))
                            .text_color(rgb(theme::ON_ACCENT)),
                    )
                })
                .when(step.skipped, |d| {
                    d.child(div().w(px(8.)).h(px(1.5)).bg(rgb(theme::TEXT_MUTED)))
                });
            let target = view.clone();
            let checkbox = div()
                .id(action_id("include", id))
                .size(px(26.))
                .rounded(px(7.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .child(mark)
                .when(step.output.is_none(), |d| {
                    d.opacity(if current { 0.9 } else { 0.45 })
                })
                .when(step.output.is_some(), |d| {
                    d.icon_feedback()
                        .tooltip(|_, cx| {
                            cx.new(|_| crate::ui::cloud::Tooltip(tr("Include in log").into()))
                                .into()
                        })
                        .on_click(cx.listener(move |_, _, _, cx| {
                            target.update(cx, |v, _| {
                                if v.assistant.request.is_none() {
                                    v.assistant.chat.commands.toggle(id);
                                }
                            });
                            cx.notify();
                        }))
                });
            let copy = text.to_owned();
            let mut title = div().flex_1().min_w_0().flex().flex_col().gap_1();
            if step.purpose != step.command && !step.purpose.is_empty() {
                title = title.child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .child(step.purpose.clone()),
                );
            }
            if !editing {
                title = title.child(
                    div()
                        .font_family("Menlo")
                        .text_size(px(12.5))
                        .line_height(px(19.))
                        .child(text.to_owned()),
                );
            }
            item = item.child(
                div()
                    .flex()
                    .items_start()
                    .gap_1()
                    .child(checkbox)
                    .child(
                        div()
                            .pt_1()
                            .text_xs()
                            .text_color(rgb(theme::TEXT_MUTED))
                            .child(format!("{}.", index + 1)),
                    )
                    .child(title.pt_1())
                    .child(
                        icon_button(&format!("copy-command-{id}"), "copy", "Copy code").on_click(
                            cx.listener(move |_, _, _, cx| {
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                    copy.clone(),
                                ));
                            }),
                        ),
                    ),
            );
            if let Some(result) = &step.output {
                let expanded = chat.expanded_result == Some(id);
                let target = view.clone();
                let status = match result.status {
                    Some(code) => format!("{} · {}: {code}", tr("Output"), tr("Exit code")),
                    None => format!("{} · {}", tr("Output"), tr("Status unknown")),
                };
                item = item.child(
                    div()
                        .id(action_id("show-output", id))
                        .ml_3()
                        .px_2()
                        .py_1()
                        .rounded(px(8.))
                        .icon_feedback()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(
                            svg()
                                .path(icon("chat_chevron"))
                                .size(px(14.))
                                .text_color(rgb(theme::TEXT_MUTED))
                                .when(!expanded, |s| {
                                    s.with_transformation(gpui::Transformation::rotate(
                                        gpui::percentage(0.75),
                                    ))
                                }),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(if result.status == Some(0) {
                                    theme::TEXT_MUTED
                                } else {
                                    theme::ERROR
                                }))
                                .child(status),
                        )
                        .on_click(cx.listener(move |_, _, _, cx| {
                            target.update(cx, |v, _| {
                                v.assistant.chat.expanded_result = (!expanded).then_some(id)
                            });
                            cx.notify();
                        })),
                );
                if expanded {
                    item = item.child(
                        div()
                            .id(action_id("output", id))
                            .max_h(px(144.))
                            .overflow_y_scroll()
                            .rounded(px(9.))
                            .p_2()
                            .bg(rgb(theme::BACKGROUND))
                            .font_family("Menlo")
                            .text_xs()
                            .line_height(px(18.))
                            .child(if result.text.trim().is_empty() {
                                tr("No output").to_owned()
                            } else {
                                result.text.clone()
                            }),
                    );
                }
            } else if step.skipped || running {
                item = item.child(
                    div()
                        .pl_3()
                        .text_xs()
                        .text_color(rgb(theme::TEXT_MUTED))
                        .child(tr(if running { "Running…" } else { "Skipped" })),
                );
            } else if current {
                if editing {
                    item = item.child(self.assistant_input(
                        view,
                        Field::Command,
                        "Command",
                        text,
                        window,
                        cx,
                    ));
                }
                let risk = if editing {
                    tr("Edited. Reassess the risk.").to_owned()
                } else if step.risk.is_empty() {
                    tr("Unknown risk. Review before running.").to_owned()
                } else {
                    format!("{}: {}", tr("Risk"), step.risk)
                };
                let expired = step.remaining() == 0;
                let reviewed = chat.review_command == Some(id);
                item = item
                    .child(
                        div()
                            .px_2()
                            .text_xs()
                            .text_color(rgb(theme::TEXT_MUTED))
                            .child(risk),
                    )
                    .when(reviewed, |d| {
                        d.child(
                            div()
                                .px_2()
                                .text_xs()
                                .child(tr("Runs in a separate SSH channel.")),
                        )
                    });
                let ready = !busy
                    && !expired
                    && chat.commands_generation == v.generation
                    && valid_command(text)
                    && if chat.separate_channel {
                        v.assistant_ssh().is_some()
                    } else {
                        v.automation_ready()
                    };
                let target = view.clone();
                let edit = step.command.clone();
                let edit_button = icon_button(
                    &format!("edit-command-{id}"),
                    if editing { "chat_close" } else { "chat_edit" },
                    if editing { "Cancel" } else { "Edit command" },
                )
                .when(!busy && !expired, |d| {
                    d.on_click(cx.listener(move |sh, _, w, cx| {
                        target.update(cx, |v, _| {
                            let a = &mut v.assistant;
                            if !a.chat.commands.next_step().is_some_and(|c| c.id == id) {
                                return;
                            }
                            a.chat.review_command = None;
                            a.chat.edited_command = (!editing).then(|| (id, edit.clone()));
                            a.field = if editing {
                                Field::Question
                            } else {
                                Field::Command
                            };
                        });
                        w.focus(&sh.panel_focus);
                        cx.notify();
                    }))
                });
                let target = view.clone();
                let skip = compact_button(&format!("skip-{id}"), tr("Skip"), Kind::Text, busy)
                    .when(!busy, |d| {
                        d.on_click(cx.listener(move |_, _, _, cx| {
                            target.update(cx, |v, _| {
                                if v.assistant_command.active_id().is_some() {
                                    return;
                                }
                                let a = &mut v.assistant;
                                if a.saving.is_some() || a.request.is_some() {
                                    return;
                                }
                                a.chat.commands.skip(id);
                                a.chat.end_edit();
                                a.field = Field::Question;
                            });
                            cx.notify();
                        }))
                    });
                let label = if expired {
                    "Expired"
                } else if chat.separate_channel && !reviewed {
                    "Review command"
                } else {
                    "Run"
                };
                let run = text.to_owned();
                let button = run_button(id, label, ready).when(ready, |d| {
                    d.on_click(cx.listener(move |sh, _, _, cx| sh.run_idea(id, &run, reviewed, cx)))
                });
                item = item.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .justify_end()
                        .items_center()
                        .gap_1()
                        .child(skip)
                        .child(edit_button)
                        .child(button),
                );
            }
            card = card.child(item);
        }
        if next.is_none() && plan.steps().iter().any(|step| step.output.is_some()) {
            let selected = plan.selected();
            let disabled = busy || selected == 0;
            let label = format!("{} ({selected})", tr("Send log"));
            card =
                card.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_end()
                        .p_2()
                        .border_t_1()
                        .border_color(rgb(theme::INPUT))
                        .child(
                            compact_button("send-command-log", &label, Kind::Accent, disabled)
                                .when(!disabled, |d| {
                                    d.on_click(cx.listener(move |sh, _, _, cx| {
                                        sh.request_assistant(Request::Continue(turn), cx)
                                    }))
                                }),
                        ),
                );
        }
        card
    }
}
