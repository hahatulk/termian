use super::*;
use crate::ui::terminal_view::TerminalView;
use gpui::{Entity, FontWeight};
use termian_native::assistant::report::{EXAMPLES, PRESETS, SOURCES};
use termian_native::tabs::TabKind;

fn card(color: u32) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_2()
        .min_w_0()
        .p_3()
        .rounded(px(12.))
        .bg(rgb(color))
}

impl Shell {
    pub(super) fn transfer_archive(&self) -> Option<termian_native::assistant::archive::Archive> {
        let tab = self.tabs.active().id;
        let state = if tab == self.sftp_id { &self.sftp } else { self.transfer_tabs.get(&tab)? };
        state.assistant_archive(&self.store, self.vaults.selected())
    }

    fn offline_key(&self) -> (termian_native::tabs::TabId, Option<String>) {
        (self.tabs.active().id, self.transfer_archive().map(|archive| archive.scope().to_owned()))
    }

    pub(crate) fn assistant_available(&self, cx: &gpui::App) -> bool {
        let tab = self.tabs.active();
        match tab.kind {
            TabKind::Session { .. } => self.active_terminal().is_some_and(|view| view.read(cx).accepts_input()),
            TabKind::Sftp | TabKind::Transfer(_) => self.transfer_archive().is_some(),
            TabKind::Desktop(_) => self.desktops.get(&tab.id).is_some_and(|desktop| desktop.connected(desktop.host)),
            TabKind::Vaults | TabKind::Launcher => false,
        }
    }

    pub(super) fn assistant_view(&self, cx: &gpui::App) -> Option<Entity<TerminalView>> {
        if !self.assistant_available(cx) {
            return None;
        }
        self.active_terminal().or_else(|| self.offline_assistants.get(&self.offline_key()).cloned())
    }

    pub(crate) fn assistant_open(&self, cx: &gpui::App) -> bool {
        self.assistant_view(cx).is_some_and(|view| view.read(cx).assistant_open)
    }

    pub(crate) fn assistant_panel_width(&self, window: &Window, cx: &gpui::App) -> f32 {
        if !self.assistant_open(cx) {
            return 0.;
        }
        let available = (f32::from(window.viewport_size().width) - theme::RAIL).max(0.);
        self.assistant_width.min((available * 0.48).max(320.)).min(available * 0.7)
    }

    pub(crate) fn toggle_assistant(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.assistant_available(cx) {
            return;
        }
        let tab = self.tabs.active().id;
        let view = self.assistant_view(cx).unwrap_or_else(|| {
            let view = cx.new(|cx| TerminalView::replay(Vec::new(), None, &self.vault.terminal, window, cx));
            cx.subscribe(&view, |_, _, event, cx| {
                if matches!(event, crate::ui::terminal_view::TerminalEvent::AssistantChanged) {
                    cx.notify();
                }
            }).detach();
            self.offline_assistants.insert(self.offline_key(), view.clone());
            view
        });
        let open = view.update(cx, |v, _| {
            v.assistant_open = !v.assistant_open;
            v.assistant_open
        });
        if open {
            window.focus(&self.panel_focus);
        } else if let Some(view) = self.active_terminal() {
            view.read(cx).focus(window);
        } else if let Some(desktop) = self.desktops.get(&tab) {
            window.focus(&desktop.focus);
        } else {
            window.focus(&self.root_focus);
        }
        cx.notify();
    }

    pub(super) fn assistant_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.assistant_view(cx) else {
            return;
        };
        let close = view.update(cx, |v, _| {
            let a = &mut v.assistant;
            if a.picker.is_some() {
                a.close_picker();
                return false;
            }
            if a.chats_open {
                a.close_chats();
            } else if a.chat.diagnostics {
                a.chat.diagnostics = false;
                a.chat.confirm_step = None;
            } else if a.chat.sharing {
                a.chat.sharing = false;
            } else if !a.settings_collapsed && a.enabled {
                a.settings_collapsed = true;
            } else if a.chat.files_open {
                a.chat.files_open = false;
            } else {
                return true;
            }
            a.field = Field::Question;
            false
        });
        if close {
            self.toggle_assistant(window, cx);
        } else {
            window.focus(&self.panel_focus);
            cx.notify();
        }
    }

    pub(crate) fn render_assistant_panel(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let Some(view) = self.assistant_view(cx) else { return div() };
        let v = view.read(cx);
        let a = &v.assistant;
        let chat = a.enabled && a.settings_collapsed && !a.chats_open
            && !a.chat.sharing && !a.chat.diagnostics;
        let mut bar = div().flex_none().h(px(52.)).flex().items_center().gap_2()
            .border_b_1().border_color(rgb(theme::INPUT));
        if chat {
            bar = bar.child(self.chat_header(a, &v.assistant_command, cx));
            let busy = a.request.is_some() && a.picker.is_none() || a.reading.is_some()
                || a.saving.is_some() || v.assistant_command.active_id().is_some();
            bar = bar.child(icon_button("assistant-api", "chat_settings", "Show model settings")
                .when(busy, |d| d.opacity(0.4))
                .when(!busy, |d| d.on_click(cx.listener(|shell, _, window, cx| {
                    shell.open_model_settings(window, cx);
                }))));
        } else {
            let label = if !a.enabled { "AI assistant" }
                else if a.chats_open && a.rename.is_some() { "Rename" }
                else if a.chats_open { "Chat history" }
                else if a.chat.diagnostics { "Diagnostics" }
                else if a.chat.sharing { "Summary for an agent" }
                else { "Assistant settings" };
            bar = bar.when(a.enabled, |d| d.child(icon_button("assistant-back", "chat_back", "Back")
                .on_click(cx.listener(|shell, _, window, cx| shell.assistant_back(window, cx)))))
                .child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).child(tr(label)));
        }
        bar = bar.child(icon_button("close-assistant", "chat_close", "Close")
            .on_click(cx.listener(|shell, _, window, cx| shell.toggle_assistant(window, cx))));
        div()
            .relative().h_full().w(px(self.assistant_panel_width(window, cx))).flex_none()
            .flex().flex_col().gap_3().px_3().pb_3().overflow_hidden()
            .font_family(theme::UI_FONT).text_size(px(14.)).line_height(px(20.))
            .bg(rgb(theme::BACKGROUND)).border_l_1().border_color(rgb(theme::INPUT))
            .track_focus(&self.panel_focus)
            .on_mouse_down(gpui::MouseButton::Left, cx.listener(|sh, _, window, _| {
                window.focus(&sh.panel_focus);
            }))
            .on_key_down(cx.listener(|shell, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    shell.assistant_back(window, cx);
                    cx.stop_propagation();
                } else {
                    shell.assistant_key(event, cx);
                }
            }))
            .child(bar)
            .child(self.render_assistant(window, cx))
            .child(div().id("resize-assistant").absolute().left_0().top_0()
                .w(px(6.)).h_full().cursor_col_resize()
                .hover(|d| d.bg(rgb(theme::SURFACE_ACTIVE)))
                .on_mouse_down(gpui::MouseButton::Left, cx.listener(|sh, _, _, cx| {
                    sh.panel_resize = true;
                    cx.stop_propagation();
                })))
    }

    fn open_model_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(view) = self.assistant_view(cx) {
            view.update(cx, |v, _| {
                v.assistant.show_settings();
            });
            window.focus(&self.panel_focus);
            cx.notify();
        }
    }

    pub(super) fn share_page(&self, view: &Entity<TerminalView>, cx: &Context<Self>) -> Div {
        use termian_native::assistant::share;
        let chat = &view.read(cx).assistant.chat;
        let summary = chat.report.summary();
        let enabled = !summary.is_empty() && view.read(cx).assistant_ssh().is_some();
        let mut actions = div()
            .flex()
            .flex_wrap()
            .gap_2();
        for (id, label) in [
            ("copy-summary", "Copy summary"),
            ("publish-summary", "Share for 15 minutes"),
            ("revoke-summary", "Revoke access"),
        ] {
            let target = view.clone();
            let disabled = id != "revoke-summary" && !enabled;
            let preview = summary.clone();
            actions = actions.child(compact_button(id, tr(label), match id { "publish-summary" => Kind::Accent, "revoke-summary" => Kind::Text, _ => Kind::Regular }, disabled).when(
                !disabled,
                |d| {
                    d.on_click(cx.listener(move |shell, _, _, cx| {
                        if shell.assistant_view(cx).as_ref() != Some(&target) {
                            return;
                        }
                        target.update(cx, |v, cx| {
                            let connected = v.assistant_ssh().is_some();
                            let chat = &mut v.assistant.chat;
                            if !chat.sharing
                                || id != "revoke-summary"
                                    && (!connected || chat.report.summary() != preview)
                            {
                                return;
                            }
                            let result = match id {
                                "copy-summary" => {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        preview.clone(),
                                    ));
                                    Ok("Copied!")
                                }
                                "publish-summary" => share::publish(&chat.report)
                                    .map(|_| "Summary available for 15 minutes"),
                                _ => share::revoke().map(|_| "Access revoked"),
                            };
                            chat.share_notice =
                                Some(result.unwrap_or("Could not update the shared summary"));
                        });
                        cx.notify();
                    }))
                },
            ));
        }
        let preview = if enabled {
            summary
        } else {
            tr("No data").to_owned()
        };
        div().flex_1().min_h_0().flex().flex_col().gap_2()
            .child(div().text_sm().text_color(rgb(theme::TEXT_MUTED))
                .child(tr("Local MCP clients can read one shared summary. Sharing replaces the previous file. Revoking access deletes it.")))
            .child(div().id("shared-summary").flex_1().min_h_0().p_3().rounded(px(12.)).bg(rgb(theme::SURFACE)).overflow_y_scroll().child(preview))
            .children(chat.share_notice.map(|text| div().child(tr(text))))
            .child(actions)
    }

    fn run_plan(&mut self,cx:&mut Context<Self>){
        let Some(view)=self.active_terminal()else{return};
        let v=view.read(cx);
        let a=&v.assistant;
        if !a.enabled||a.request.is_some()||a.saving.is_some()||a.reading.is_some()||!a.chat.diagnostics||!a.chat.review_plan{return}
        let Some(ssh)=v.assistant_ssh()else{return};
        let before=a.chat.report.summary();
        let mask=a.chat.report.selected;
        let steps=a.chat.report.recovery.iter().filter(|s|s.selected).cloned().collect();
        let result=ssh.channels().recovery_plan(steps);
        let ticket=uuid::Uuid::new_v4();
        view.update(cx,|v,_|{v.assistant.saving=Some(ticket);v.assistant.chat.review_plan=false;});
        let view=view.downgrade();
        cx.spawn(async move|this,cx|{
            let result=result.await.unwrap_or_else(|_|Err(tr("Connection closed. Outcome unknown.").into()));
            let _=this.update(cx,|_,cx|{
                let _=view.update(cx,|v,_|{
                    let a=&mut v.assistant;
                    if a.saving!=Some(ticket){return}
                    a.saving=None;
                    match result{
                        Err(e)=>a.chat.error=Some(e),
                        Ok((outcomes,after))=>{
                            for (s,&ok) in a.chat.report.recovery.iter_mut().filter(|s|s.selected).zip(&outcomes){s.result=Some(ok)}
                            let after=after.map(|mut r|{r.selected=mask;r.summary()}).unwrap_or_else(||tr("Could not collect server data").to_owned());
                            let result=if outcomes.contains(&false){tr("Stopped at the first unverified step.")}else{tr("Status verified")};
                            a.chat.comparison=format!("{}: {before}\n{}: {after}\n{}: {}. {result}",tr("Before"),tr("After"),tr("Steps checked"),outcomes.len());
                        }
                    }
                });
                cx.notify()
            });
        }).detach();
    }

    fn recover_step(&mut self, index: usize, command: &str, cx: &mut Context<Self>) {
        let Some(view) = self.active_terminal() else {
            return;
        };
        let v = view.read(cx);
        let a = &v.assistant;
        let Some(step) = a.chat.report.recovery.get(index) else {
            return;
        };
        if !a.chat.diagnostics
            || a.chat.confirm_step != Some(index)
            || !step.current()
            || step.command() != command
            || a.request.is_some()
            || a.reading.is_some()
            || a.saving.is_some()
        {
            return;
        }
        let Some(session) = v.assistant_ssh() else {
            return;
        };
        let receiver = session.recover(step.clone());
        let ticket = uuid::Uuid::new_v4();
        view.update(cx, |v, _| {
            v.assistant.saving = Some(ticket);
            v.assistant.chat.confirm_step = None;
        });
        cx.notify();
        let view = view.downgrade();
        cx.spawn(async move |this, cx| {
            let verified = receiver.await.unwrap_or(false);
            let _ = this.update(cx, |_, cx| {
                let _ = view.update(cx, |v, _| {
                    let a = &mut v.assistant;
                    if a.saving != Some(ticket) {
                        return;
                    }
                    a.saving = None;
                    if let Some(step) = a.chat.report.recovery.get_mut(index) {
                        step.result = Some(verified);
                    }
                });
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn diagnostics_page(&self, view: &Entity<TerminalView>, cx: &Context<Self>) -> Div {
        let a = &view.read(cx).assistant;
        let report = &a.chat.report;
        let busy = a.reading.is_some() || a.saving.is_some();
        let mut list = div()
            .id("recovery-steps")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll();
        list = list.child(
            card(theme::SURFACE)
                .child(div().text_xs().text_color(rgb(theme::TEXT_MUTED)).child(tr("Server data")))
                .child(report.summary())
                .children(
                    a.chat
                        .error
                        .clone()
                        .map(|e| div().text_color(rgb(theme::ERROR)).child(e)),
                )
                .when(busy, |d| d.child(tr("Loading…"))),
        );
        if !busy && report.recovery.is_empty() {
            list = list.child(div().p_3().child(tr("No recovery actions available")));
        }
        let selected = report.recovery.iter().filter(|s| s.selected && s.current()).count();
        if !a.chat.comparison.is_empty() {
            let text = a.chat.comparison.clone();
            let target = view.clone();
            list = list.child(card(theme::SURFACE).child(text.clone()).child(
                compact_button("analyze-remedy", tr("Review with AI"), Kind::Accent, false).on_click(cx.listener(move |sh, _, w, cx| {
                    target.update(cx, |v, _| {
                        let a = &mut v.assistant;
                        a.chat.question =
                            format!("{}\n{text}", tr("Compare server health before and after recovery. Explain remaining problems."));
                        a.chat.diagnostics = false;
                        a.chat.files_open = false;
                        a.chat.purpose = Purpose::Diagnostics;
                        a.field = Field::Question;
                    });
                    w.focus(&sh.panel_focus);cx.notify();
                }))));
        }else if !busy && selected>0{
            let confirm=a.chat.review_plan;
            list=list.child(card(theme::SURFACE).child(format!("{}: {selected}/6",tr("Recovery plan")))
                .when(confirm,|d|d.children(report.recovery.iter().filter(|s|s.selected).map(|s|div().text_sm().child(s.command().to_owned()))))
                .child(compact_button("run-plan",tr(if confirm{"Run selected steps"}else{"Review plan"}),Kind::Accent,false)
                    .on_click(cx.listener(move|sh,_,_,cx|{
                        if confirm{sh.run_plan(cx)}else if let Some(view)=sh.active_terminal(){view.update(cx,|v,_|v.assistant.chat.review_plan=true)}
                        cx.notify();
                    }))));
        }
        for (i, step) in report.recovery.iter().enumerate() {

            let confirm = a.chat.confirm_step == Some(i);
            let target = view.clone();
            let command = step.command().to_owned();
            let mut item = card(theme::SURFACE)
                .mt_2()
                .child(div().text_sm().child(command.clone()))
                .child(div().text_xs().child(step.advice))
                .when(!busy && step.current() && a.chat.comparison.is_empty() && (selected<6||step.selected),|d|d.child(
                    dialog::checkbox(&format!("plan-{i}"),tr("Include in plan"),step.selected)
                    .on_click(cx.listener(move|sh,_,_,cx|{
                        if let Some(view)=sh.active_terminal(){view.update(cx,|v,_|{
                            let chat=&mut v.assistant.chat;
                            if let Some(s)=chat.report.recovery.get_mut(i){s.selected=!s.selected;}
                            chat.review_plan=false;
                        })}cx.notify();
                    }))));
            if let Some(verified) = step.result {
                item = item.child(tr(if verified {
                    "Status verified"
                } else {
                    "Status not confirmed. Refresh the summary."
                }));
            } else if !step.current() {
                item = item.child(tr("Refresh the summary before running this command."));
            } else if !busy {
                if confirm {
                    item = item.child(div().text_color(rgb(theme::ERROR)).child(tr("This starts a service or starts or restarts a container. Check the target.")));
                }
                item = item.child(
                    compact_button(
                        &format!("step-{i}"),
                        tr(if confirm {
                            "Run this command"
                        } else {
                            "Review command"
                        }),
                        if confirm { Kind::Accent } else { Kind::Regular },
                        false,
                    )
                    .on_click(cx.listener(move |shell, _, _, cx| {
                        if shell.active_terminal().as_ref() != Some(&target) {
                            return;
                        }
                        if confirm {
                            shell.recover_step(i, &command, cx);
                        } else {
                            target.update(cx, |v, _| v.assistant.chat.confirm_step = Some(i));
                            cx.notify();
                        }
                    })),
                );
            }
            list = list.child(item);
        }
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap_2()
            .child(list)
            .child(
                div().flex().justify_end().child(
                    compact_button("refresh-summary", tr("Refresh"), Kind::Regular, busy)
                        .when(!busy, |d| {
                            d.on_click(cx.listener(|shell, _, _, cx| shell.collect_summary(cx)))
                        }),
                ),
            )
    }

    fn collect_summary(&mut self, cx: &mut Context<Self>) {
        let Some(view) = self.active_terminal() else {
            return;
        };
        let v = view.read(cx);
        if v.assistant.reading.is_some()
            || v.assistant.saving.is_some()
            || v.assistant.request.is_some()
            || !v.assistant.enabled
        {
            return;
        }
        let Some(session) = v.assistant_ssh() else {
            return;
        };
        let receiver = session.assistant_report();
        let ticket = uuid::Uuid::new_v4();
        view.update(cx, |v, _| {
            v.assistant.reading = Some(ticket);
            v.assistant.chat.error = None;
            v.assistant.chat.confirm_step = None;
            v.assistant.chat.review_plan = false;
            v.assistant.chat.comparison.clear();
            v.assistant.chat.report = Report::default();
        });
        cx.notify();
        let view = view.downgrade();
        cx.spawn(async move |this, cx| {
            let report = receiver.await.ok().flatten();
            let _ = this.update(cx, |_, cx| {
                let _ = view.update(cx, |v, _| {
                    let a = &mut v.assistant;
                    if a.reading != Some(ticket) {
                        return;
                    }
                    a.reading = None;
                    if let Some(report) = report {
                        a.chat.report = report;
                    } else {
                        a.chat.error = Some(tr("Could not collect server data").to_owned());
                    }
                });
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn assistant_progress(&self, id: uuid::Uuid, p: &Progress, cx: &Context<Self>) -> Div {
        let mut label = p.label();
        if let Some(level) = p.effort {
            if !label.is_empty() {
                label.push_str(" · ");
            }
            label.push_str(&format!("{}: {level}", tr("Effort")));
        }
        if label.is_empty() {
            return div();
        }
        let summary = p.preview();
        let mut strip = div().flex().flex_col().gap_1().py_1().text_size(px(13.)).text_color(rgb(theme::TEXT_MUTED));
        if p.summary.trim().is_empty() {
            return strip.child(label);
        }
        strip = strip.child(div().id(gpui::SharedString::from(format!("thinking-{id}")))
            .flex().items_center().gap_1().font_weight(FontWeight::SEMIBOLD).icon_feedback()
            .child(gpui::svg().path(crate::ui::assets::icon(if p.expanded { "caret_down" } else { "sftp_chevron" }))
                .size(px(12.)).text_color(rgb(theme::TEXT_MUTED)))
            .child(label)
            .on_click(cx.listener(move |shell, _, _, cx| {
                if let Some(view) = shell.assistant_view(cx) {
                    view.update(cx, |v, _| {
                        let a = &mut v.assistant;
                        let pending = a.request.as_mut().filter(|r| r.id == id).map(|r| &mut r.progress);
                        if let Some(progress) = pending.or_else(|| a.chat.history.iter_mut()
                            .find(|e| e.turn.id == id).and_then(|e| e.progress.as_mut())) {
                            progress.expanded = !progress.expanded;
                        }
                    });
                    cx.notify();
                }
            })));
        if !summary.is_empty() {
            strip = strip.child(div().pl_3().border_l_1().border_color(rgb(theme::INPUT)).child(summary));
        }
        strip
    }


    pub(super) fn chat_prompts(&self, view: &Entity<TerminalView>, cx: &Context<Self>) -> Div {
        let a = &view.read(cx).assistant;
        let presets = if view.read(cx).assistant_ssh().is_some() { PRESETS } else { EXAMPLES };
        let mut tasks = div().w_full().flex().flex_col().gap_2().p(px(2.))
            .child(welcome_title().mb_2());
        for (index, (label, text)) in presets.into_iter().enumerate() {
            let selected = a.chat.question == tr(text);
            let target = view.clone();
            let background = if selected { theme::SURFACE_ACTIVE } else { theme::SURFACE };
            tasks = tasks.child(
                div().id(("assistant-example", index)).flex_none().min_h(px(44.)).px_3().py_2()
                .flex().items_center().gap_3().rounded(px(12.))
                .bg(rgb(background)).surface_feedback(background)
                .child(div().flex_1().min_w_0().child(tr(label)))
                .child(gpui::svg().path(crate::ui::assets::icon("chat_prompt")).size(px(16.)).flex_none()
                    .text_color(rgb(theme::TEXT_MUTED)))
                .on_click(cx.listener(move |shell, _, window, cx| {
                    target.update(cx, |v, _| {
                        v.assistant.chat.question = tr(text).to_owned();
                        v.assistant.field = Field::Question;
                    });
                    window.focus(&shell.panel_focus);
                    cx.notify();
                })),
            );
        }
        div().flex_1().min_h_0().flex().flex_col().items_center().justify_center()
            .child(div().id("chat-starters").min_h_0().w_full().max_w(px(344.)).overflow_y_scroll()
                .child(tasks.children(self.resume_chat(a, cx))))
    }

    pub(super) fn chat_context(&self, view: &Entity<TerminalView>, cx: &Context<Self>) -> Div {
        let a = &view.read(cx).assistant;
        let ssh = view.read(cx).assistant_ssh().is_some();
        let connected = view.read(cx).accepts_input();
        let mut footer = div().flex_none().flex().flex_col().gap_1();
        if connected {
            for (mode, icon, label) in [
                (Purpose::Diagnostics, "ping", "Diagnostics"),
                (Purpose::Commands, "chat_terminal", "Commands"),
            ] {
                let target = view.clone();
                footer = footer.child(
                    menu_action(label, icon, label)
                    .when(a.chat.purpose == mode, |d| d.child(gpui::svg().path(crate::ui::assets::icon("check"))
                        .size(px(14.)).text_color(rgb(theme::ACCENT))))
                    .on_click(cx.listener(move |shell, _, _, cx| {
                        let collect = target.update(cx, |v, _| {
                            let a = &mut v.assistant;
                            if a.reading.is_some() || a.request.is_some() {
                                return false;
                            }
                            a.chat.purpose = mode;
                            a.chat.files_open = false;
                            a.field = Field::Question;
                            a.chat.diagnostics = ssh && mode == Purpose::Diagnostics;
                            a.chat.diagnostics && a.chat.report.rows.iter().all(String::is_empty)
                        });
                        if collect {
                            shell.collect_summary(cx);
                        }
                        cx.notify();
                    })),
                );
            }
        }
        let target = view.clone();
        let busy = a.request.is_some() || a.reading.is_some() || a.saving.is_some();
        footer = footer.child(menu_action("summary-share", "link", "MCP")
            .when(busy, |d| d.opacity(0.5))
            .when(!busy, |d| d.on_click(cx.listener(move |_, _, _, cx| {
                target.update(cx, |v, _| {
                    v.assistant.chat.sharing = true;
                    v.assistant.chat.share_notice = None;
                });
                cx.notify();
            }))));
        let mut data = div().flex_none().flex().flex_col().gap_1().mt_1().pt_1()
            .border_t_1().border_color(rgb(theme::HOVER)).child(footer);
        if ssh {
            let reading = a.reading.is_some();
            data = data.child(
                menu_action("collect-report", "list", if reading { "Loading…" } else { "Collect summary" })
                .when(reading, |d| d.opacity(0.5))
                .when(!reading, |d| {
                    d.on_click(cx.listener(|shell, _, _, cx| shell.collect_summary(cx)))
                }),
            );
            if a.chat.report.rows.iter().all(String::is_empty) {
                return data;
            }
            for (i, label) in SOURCES.iter().enumerate() {
                let row = &a.chat.report.rows[i];
                let checked = a.chat.report.selected[i];
                let target = view.clone();
                let hint = match i {
                    3 => tr("Counts only"),
                    4 => tr("Technologies only"),
                    _ => tr("No data"),
                };
                data = data.child(
                    div()
                        .id(("assistant-source", i))
                        .flex()
                        .items_center()
                        .gap_2()
                        .p_2()
                        .rounded(px(9.))
                        .child(div().flex_1().min_w_0().child(tr(label)).child(
                            div().text_xs().text_color(rgb(theme::TEXT_MUTED)).child(
                                if row.is_empty() {
                                    hint.to_owned()
                                } else {
                                    row.clone()
                                },
                            ),
                        ))
                        .child(
                            div()
                                .w(px(36.))
                                .h(px(22.))
                                .flex_none()
                                .p(px(3.))
                                .flex()
                                .rounded_full()
                                .bg(rgb(if checked { theme::ACCENT } else { theme::HOVER }))
                                .when(checked, |d| d.justify_end())
                                .child(div().size(px(16.)).rounded_full().bg(rgb(if checked {
                                    theme::ON_ACCENT
                                } else {
                                    theme::TEXT_MUTED
                                }))),
                        )
                        .when(!row.is_empty(), |d| {
                            d.icon_feedback().on_click(cx.listener(
                                move |_, _, _, cx| {
                                    target.update(cx, |v, _| {
                                        v.assistant.chat.report.selected[i] = !checked
                                    });
                                    cx.notify();
                                },
                            ))
                        }),
                );
            }
        } else if !connected {
            data = data.child(div().text_xs().px_2().py_1().text_color(rgb(theme::TEXT_MUTED)).child(tr("Connect to a Linux server over SSH to collect a summary.")))
                .child(menu_action("assistant-hosts", "servers", "Hosts")
                    .on_click(cx.listener(|shell, _, window, cx| {
                        shell.toggle_assistant(window, cx);
                        shell.section = crate::ui::hosts::Section::Hosts;
                        shell.tabs.activate(shell.tabs.all()[0].id);
                        window.focus(&shell.root_focus);
                        cx.notify();
                    })));
        }
        data
    }
}
