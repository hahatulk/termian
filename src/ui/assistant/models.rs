use super::*;
use crate::ui::{assets::icon, terminal_view::TerminalView};
use gpui::{svg, Entity, FontWeight, ScrollStrategy, Stateful, UniformListScrollHandle};
use termian_native::assistant::ModelSelection;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Menu {
    Provider,
    Model,
    Effort,
}

#[derive(Clone, PartialEq, Eq)]
enum Choice {
    Provider(usize),
    Model(String),
    Custom(String),
    Effort(Option<&'static str>),
}

pub(super) struct Picker {
    menu: Menu,
    rows: Vec<Choice>,
    index: usize,
    scroll: UniformListScrollHandle,
}

fn glyph(name: &str, size: f32) -> gpui::Svg {
    svg()
        .path(icon(name))
        .size(px(size))
        .flex_none()
        .text_color(rgb(theme::TEXT_MUTED))
}

impl Assistant {
    pub(super) fn restore_selection(&mut self, shell: &Shell) {
        let saved = ModelSelection::load(&shell.store, shell.vaults.selected());
        let provider = match &saved {
            Ok(Some(saved)) => saved.provider,
            _ => Provider::default(),
        };
        let index = PROVIDERS
            .iter()
            .position(|p| p.1 == provider)
            .unwrap_or_default();
        self.select_provider(index, shell);
        match saved {
            Ok(Some(saved)) => {
                self.efforts = Arc::new(saved.efforts());
                self.base = saved.base;
                self.model = saved.model;
                self.effort = self
                    .levels()
                    .iter()
                    .copied()
                    .find(|&level| Some(level) == saved.effort.as_deref());
            }
            Err(error) => self.settings_error = Some(error),
            Ok(None) => {}
        }
        self.field = Field::Question;
    }

    pub(super) fn remember_selection(&mut self, shell: &Shell) {
        self.settings_error = ModelSelection::save(
            &shell.store,
            shell.vaults.selected(),
            self.provider,
            &self.base,
            &self.model,
            self.effort,
            &self.efforts,
        )
        .err();
    }

    pub(super) fn configured(&self) -> bool {
        !self.base.trim().is_empty()
            && (!self.provider.subscription() || self.account.is_some())
            && (!self.provider.requires_key() || !self.token.trim().is_empty())
    }

    fn levels(&self) -> &[&'static str] {
        self.efforts.levels(self.provider, &self.model)
    }

    fn provider_name(&self) -> &'static str {
        PROVIDERS
            .iter()
            .find(|p| p.1 == self.provider)
            .map(|p| p.0)
            .unwrap_or_default()
    }

    fn model_name(&self) -> &str {
        if self.model.is_empty() {
            tr("Choose a model")
        } else {
            &self.model
        }
    }

    pub(super) fn menu(&self) -> Option<Menu> {
        self.picker.as_ref().map(|p| p.menu)
    }

    fn current(&self, choice: &Choice) -> bool {
        match choice {
            Choice::Provider(index) => PROVIDERS[*index].1 == self.provider,
            Choice::Model(id) => id == &self.model,
            Choice::Custom(_) => false,
            Choice::Effort(level) => *level == self.effort,
        }
    }

    fn model_rows(&self) -> Vec<Choice> {
        let query = self.model_query.trim();
        let needle = query.to_lowercase();
        let mut rows = Vec::new();
        if let Some(ids) = &self.models {
            for id in ids {
                if needle.is_empty() || id.to_lowercase().contains(&needle) {
                    rows.push(Choice::Model(id.clone()));
                }
            }
        }
        if !self.model.is_empty()
            && self.model.to_lowercase().contains(&needle)
            && !rows.iter().any(|row| self.current(row))
        {
            rows.insert(0, Choice::Model(self.model.clone()));
        }
        if self.provider.accepts_model(query)
            && !rows
                .iter()
                .any(|row| matches!(row, Choice::Model(id) if id == query))
        {
            rows.push(Choice::Custom(query.to_owned()));
        }
        rows
    }

    pub(super) fn show_picker(&mut self, menu: Menu) {
        let rows = match menu {
            Menu::Provider => (0..PROVIDERS.len()).map(Choice::Provider).collect(),
            Menu::Effort => std::iter::once(None)
                .chain(self.levels().iter().copied().map(Some))
                .map(Choice::Effort)
                .collect(),
            Menu::Model => self.model_rows(),
        };
        let index = if menu == Menu::Model && !self.model_query.trim().is_empty() {
            0
        } else {
            rows.iter()
                .position(|row| self.current(row))
                .unwrap_or_default()
        };
        let scroll = UniformListScrollHandle::new();
        if !rows.is_empty() {
            scroll.scroll_to_item(index, ScrollStrategy::Center);
        }
        self.chat.files_open = false;
        self.field = if menu == Menu::Model {
            Field::Model
        } else {
            Field::Question
        };
        self.picker = Some(Picker {
            menu,
            rows,
            index,
            scroll,
        });
    }

    pub(super) fn close_picker(&mut self) {
        if self.menu() == Some(Menu::Model) {
            self.finish_request(false);
        }
        self.picker = None;
        self.model_query.clear();
        self.field = Field::Question;
    }

    pub(super) fn show_settings(&mut self) {
        self.close_picker();
        self.chat.files_open = false;
        self.settings_collapsed = false;
        if self.base.trim().is_empty() {
            self.field = Field::Url;
        } else if self.provider.requires_key() && self.token.is_empty()
            || self.provider.login_field().is_some() && self.account.is_none()
        {
            self.field = Field::Token;
        }
    }

    fn choose(&mut self, choice: Choice, shell: &Shell) {
        self.close_picker();
        self.chat.error = None;
        match choice {
            Choice::Provider(index) => {
                self.select_provider(index, shell);
                self.show_settings();
            }
            Choice::Model(id) | Choice::Custom(id) => {
                self.model = id;
                self.effort = self.effort.filter(|level| self.levels().contains(level));
                self.settings_collapsed = self.configured();
                if !self.settings_collapsed {
                    self.field = Field::Token;
                }
            }
            Choice::Effort(level) => self.effort = level,
        }
        self.remember_selection(shell);
    }

    pub(super) fn picker_key(&mut self, event: &KeyDownEvent, shell: &Shell) -> bool {
        let Some(picker) = &mut self.picker else {
            return false;
        };
        match event.keystroke.key.as_str() {
            "up" | "down" if !picker.rows.is_empty() => {
                let up = event.keystroke.key == "up";
                picker.index = if up {
                    picker.index.saturating_sub(1)
                } else {
                    (picker.index + 1).min(picker.rows.len() - 1)
                };
                picker.scroll.scroll_to_item(
                    picker.index,
                    if up {
                        ScrollStrategy::Top
                    } else {
                        ScrollStrategy::Bottom
                    },
                );
            }
            "enter" => {
                if !event.is_held {
                    if let Some(choice) = picker.rows.get(picker.index).cloned() {
                        self.choose(choice, shell);
                    }
                }
            }
            _ => return picker.menu != Menu::Model,
        }
        true
    }
}

impl Shell {
    pub(super) fn open_picker(&mut self, menu: Menu, cx: &mut Context<Self>) {
        let Some(view) = self.assistant_view(cx) else {
            return;
        };
        let load = view.update(cx, |v, _| {
            let a = &mut v.assistant;
            if !a.enabled
                || v.assistant_command.active_id().is_some()
                || a.request.is_some() && a.picker.is_none()
                || a.saving.is_some()
                || a.reading.is_some()
            {
                return false;
            }
            let close = a.menu() == Some(menu);
            a.close_picker();
            if close {
                return false;
            }
            if menu == Menu::Model
                && !a.configured()
                && (a.settings_collapsed || a.base.trim().is_empty() || a.provider.subscription())
            {
                a.show_settings();
                return false;
            }
            if menu == Menu::Provider {
                a.show_settings();
            }
            a.show_picker(menu);
            menu == Menu::Model && a.configured() && a.models.is_none()
        });
        if load {
            self.request_assistant(Request::Models, cx);
        }
        cx.notify();
    }

    pub(super) fn assistant_model(&self, a: &Assistant, compact: bool, cx: &Context<Self>) -> Div {
        let busy =
            a.request.is_some() && a.picker.is_none() || a.saving.is_some() || a.reading.is_some();
        let tip = format!("{} · {}", a.provider_name(), a.model_name());
        let model = div()
            .id("assistant-model-chip")
            .min_w_0()
            .flex()
            .items_center()
            .gap_1()
            .h(px(32.))
            .px_2()
            .rounded(px(9.))
            .when(a.menu() == Some(Menu::Model), |d| d.bg(rgb(theme::INPUT)))
            .tooltip(move |_, cx| {
                cx.new(|_| crate::ui::cloud::Tooltip(tip.clone().into()))
                    .into()
            })
            .child(div().min_w_0().line_clamp(1).text_ellipsis().child(a.model_name().to_owned()))
            .child(glyph("chat_chevron", 15.))
            .when(!busy, |d| {
                d.icon_feedback().on_click(cx.listener(|shell, _, _, cx| {
                    shell.open_picker(Menu::Model, cx);
                }))
            });
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .justify_end()
            .items_center()
            .gap_1()
            .text_size(px(13.))
            .font_weight(FontWeight::MEDIUM)
            .child(model)
            .when(!a.levels().is_empty(), |d| {
                let level = effort_label(a.effort);
                d.child(
                    div()
                        .id("assistant-effort")
                        .h(px(32.))
                        .px_2()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap_1()
                        .rounded(px(9.))
                        .when(a.menu() == Some(Menu::Effort), |d| d.bg(rgb(theme::INPUT)))
                        .tooltip(move |_, cx| {
                            cx.new(|_| crate::ui::cloud::Tooltip(format!("{}: {level}", tr("Effort")))).into()
                        })
                        .text_color(rgb(theme::TEXT_MUTED))
                        .child(glyph("chat_effort", 16.))
                        .when(!compact, |d| d.child(level))
                        .when(!busy, |d| {
                            d.icon_feedback().on_click(cx.listener(|shell, _, _, cx| {
                                shell.open_picker(Menu::Effort, cx);
                            }))
                        }),
                )
            })
    }

    fn picker_row(
        &self,
        view: &Entity<TerminalView>,
        index: usize,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let a = &view.read(cx).assistant;
        let mut row = div()
            .id(("assistant-option", index))
            .h(px(34.))
            .px_2()
            .flex()
            .items_center()
            .gap_2()
            .rounded(px(8.))
            .icon_feedback();
        let Some(picker) = &a.picker else { return row };
        let Some(choice) = picker.rows.get(index).cloned() else {
            return row;
        };
        let label = match &choice {
            Choice::Provider(i) => {
                let (name, provider, _) = PROVIDERS[*i];
                row = row.child(glyph(
                    if provider.subscription() {
                        "person"
                    } else {
                        "code"
                    },
                    16.,
                ));
                name.to_owned()
            }
            Choice::Model(name) => name.clone(),
            Choice::Custom(name) => {
                row = row.child(glyph("chat_attach", 16.));
                format!("{}: {name}", tr("Use model ID"))
            }
            Choice::Effort(level) => effort_label(*level).to_owned(),
        };
        let target = view.clone();
        let tip = label.clone();
        row.when(index == picker.index, |d| d.bg(rgb(theme::INPUT)))
            .tooltip(move |_, cx| {
                cx.new(|_| crate::ui::cloud::Tooltip(tip.clone().into()))
                    .into()
            })
            .child(div().flex_1().min_w_0().truncate().child(label))
            .when(a.current(&choice), |d| {
                d.child(glyph("check", 14.).text_color(rgb(theme::ACCENT)))
            })
            .on_click(cx.listener(move |shell, _, window, cx| {
                if shell.assistant_view(cx).as_ref() != Some(&target) {
                    return;
                }
                window.focus(&shell.panel_focus);
                target.update(cx, |v, _| {
                    let a = &mut v.assistant;
                    if a.picker.as_ref().and_then(|p| p.rows.get(index)) == Some(&choice) {
                        a.choose(choice.clone(), shell);
                    }
                });
                cx.notify();
            }))
    }

    pub(super) fn picker_layer(
        &self,
        view: &Entity<TerminalView>,
        window: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let a = &view.read(cx).assistant;
        let Some(picker) = &a.picker else {
            return div();
        };
        let models = picker.menu == Menu::Model;
        let compact = picker.menu == Menu::Effort;
        let mut panel = div()
            .id("assistant-picker")
            .occlude()
            .flex()
            .flex_col()
            .p(px(5.))
            .rounded(px(14.))
            .bg(rgb(theme::SURFACE))
            .shadow_lg()
            .border_1()
            .border_color(rgb(theme::HOVER))
            .text_size(px(13.5))
            .max_h(gpui::relative(0.99))
            .min_h_0()
            .overflow_hidden()
            .when(compact, |d| d.w(px(190.)))
            .when(!compact, |d| d.w_full().max_w(px(400.)));
        if models {
            let header = div()
                .flex_none()
                .flex()
                .items_center()
                .gap_1()
                .mb_1()
                .child(
                    div()
                        .id("picker-provider")
                        .flex_1()
                        .min_w_0()
                        .px_2()
                        .h(px(32.))
                        .flex()
                        .items_center()
                        .gap_2()
                        .rounded(px(8.))
                        .icon_feedback()
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(a.provider_name()),
                        )
                        .child(glyph("chat_chevron", 14.))
                        .on_click(cx.listener(|sh, _, _, cx| sh.open_picker(Menu::Provider, cx))),
                )
                .when(a.request.is_some(), |d| {
                    d.child(
                        div()
                            .text_xs()
                            .text_color(rgb(theme::TEXT_MUTED))
                            .child(tr("Loading…")),
                    )
                })
                .when(a.request.is_none() && a.configured(), |d| {
                    d.child(
                        icon_button("refresh-models", "chat_refresh", "Refresh").on_click(
                            cx.listener(|sh, _, _, cx| sh.request_assistant(Request::Models, cx)),
                        ),
                    )
                })
                .child(
                    icon_button("dismiss-picker", "chat_close", "Close")
                        .on_click(cx.listener(|sh, _, w, cx| sh.assistant_back(w, cx))),
                );
            panel = panel
                .child(header)
                .child(div().flex_none().mx_1().mb_1().child(self.assistant_input(
                    view,
                    Field::Model,
                    "Search or enter a model ID",
                    &a.model_query,
                    window,
                    cx,
                )));
            if let Some(error) = &a.chat.error {
                panel = panel.child(
                    div()
                        .px_2()
                        .py_1()
                        .text_xs()
                        .text_color(rgb(theme::ERROR))
                        .child(error.clone()),
                );
            }
        } else {
            panel = panel.child(
                div()
                    .flex_none()
                    .px_2()
                    .py_1()
                    .text_xs()
                    .text_color(rgb(theme::TEXT_MUTED))
                    .child(tr(if compact { "Effort" } else { "Model provider" })),
            );
        }
        let count = picker.rows.len();
        if count > 0 {
            let shell = cx.entity();
            let target = view.clone();
            panel = panel.child(
                gpui::uniform_list("assistant-options", count, move |range, _, cx| {
                    shell.update(cx, |sh, cx| {
                        range
                            .map(|index| sh.picker_row(&target, index, cx))
                            .collect()
                    })
                })
                .track_scroll(picker.scroll.clone())
                .w_full()
                .min_h_0()
                .h(px(34. * count.min(9) as f32)),
            );
        } else if a.request.is_none() && a.chat.error.is_none() {
            panel = panel.child(
                div()
                    .p_3()
                    .text_sm()
                    .text_color(rgb(theme::TEXT_MUTED))
                    .child(tr(if !a.model_query.is_empty() {
                        "Select a supported model."
                    } else if !a.configured() {
                        "Enter an API key to load models."
                    } else {
                        "The server returned no models."
                    })),
            );
        }
        div()
            .absolute()
            .inset_0()
            .flex()
            .flex_col()
            .items_end()
            .when(a.settings_collapsed, |d| d.justify_end().pb_1())
            .when(!a.settings_collapsed, |d| d.pt_2())
            .child(
                div()
                    .id("picker-scrim")
                    .absolute()
                    .inset_0()
                    .occlude()
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(|sh, _, w, cx| {
                            sh.assistant_back(w, cx);
                            cx.stop_propagation();
                        }),
                    ),
            )
            .child(panel)
    }

    pub(super) fn model_settings(
        &self,
        view: &Entity<TerminalView>,
        window: &Window,
        consent: Stateful<Div>,
        controls: Div,
        cx: &Context<Self>,
    ) -> Div {
        let v = view.read(cx);
        let a = &v.assistant;
        let busy = a.request.is_some();
        let row = |id: &'static str, menu, label: &'static str, value: &str| {
            div()
                .id(id)
                .flex_none()
                .min_h(px(40.))
                .px_2()
                .rounded(px(9.))
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex_none()
                        .text_size(px(13.))
                        .text_color(rgb(theme::TEXT_MUTED))
                        .child(tr(label)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_right()
                        .font_weight(FontWeight::MEDIUM)
                        .child(value.to_owned()),
                )
                .child(glyph("chat_chevron", 15.))
                .when(!busy, |d| {
                    d.icon_feedback()
                        .on_click(cx.listener(move |sh, _, _, cx| sh.open_picker(menu, cx)))
                })
        };
        let mut settings = div()
            .id("assistant-settings")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_1()
            .pt_1()
            .child(row(
                "assistant-provider",
                Menu::Provider,
                "Model provider",
                a.provider_name(),
            ));
        if a.provider.configurable() {
            let label = if a.provider.requires_key() {
                "API key"
            } else {
                "API key (optional)"
            };
            settings = settings.child(
                div()
                    .flex_none()
                    .px_2()
                    .pb_2()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(self.assistant_input(
                        view,
                        Field::Url,
                        "API base URL",
                        &a.base,
                        window,
                        cx,
                    ))
                    .child(self.assistant_input(view, Field::Token, label, &a.token, window, cx)),
            );
        }
        if a.provider.subscription() {
            let signed_in = a.account.is_some();
            let mut account = div().flex_none().flex().flex_col().gap_2().px_2().pb_1();
            if !signed_in {
                if let Some(label) = a.provider.login_field() {
                    if a.provider == Provider::Devin {
                        account = account.child(div().text_xs().text_color(rgb(theme::TEXT_MUTED)).child(tr(
                            "Open Windsurf in your browser, paste the sign-in token here, then click Log in.",
                        )));
                    }
                    account = account.child(self.assistant_input(
                        view,
                        Field::Token,
                        label,
                        &a.login_input,
                        window,
                        cx,
                    ));
                }
            }
            let login = if signed_in {
                "Log out"
            } else if a.provider == Provider::Devin && !a.login_input.trim().is_empty() {
                "Log in"
            } else {
                "Log in through browser"
            };
            let button = compact_button(
                "assistant-login",
                tr(login),
                if signed_in { Kind::Text } else { Kind::Accent },
                busy,
            )
            .when(!busy, |d| {
                d.on_click(cx.listener(|sh, _, _, cx| sh.request_assistant(Request::Login, cx)))
            });
            settings = settings.child(
                account.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .when(signed_in, |d| {
                            d.child(
                                div()
                                    .flex_none()
                                    .size(px(7.))
                                    .rounded_full()
                                    .bg(rgb(0x56b98a)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(13.))
                                    .text_color(rgb(theme::TEXT_MUTED))
                                    .child(tr("Connected")),
                            )
                        })
                        .child(button),
                ),
            );
        }
        if !a.chat.history.is_empty() || !a.others.is_empty() {
            settings = settings.child(
                div()
                    .flex_none()
                    .px_2()
                    .text_xs()
                    .text_color(rgb(theme::TEXT_MUTED))
                    .child(tr("Changing the provider or API key clears open chats.")),
            );
        }
        if !a.provider.subscription() || a.account.is_some() {
            settings = settings
                .child(super::separator())
                .child(row("settings-model", Menu::Model, "Model", a.model_name()))
                .when(!a.levels().is_empty(), |d| {
                    d.child(row(
                        "settings-effort",
                        Menu::Effort,
                        "Effort",
                        effort_label(a.effort),
                    ))
                });
        }
        if a.picker.is_none() {
            if let Some(error) = a.settings_error.as_ref().or(a.chat.error.as_ref()) {
                settings = settings.child(
                    div()
                        .flex_none()
                        .p_2()
                        .text_sm()
                        .text_color(rgb(theme::ERROR))
                        .child(error.clone()),
                );
            }
            settings = settings.child(controls);
        }
        settings = settings.child(super::separator()).child(
            div()
                .flex_none()
                .px_2()
                .mb_1()
                .text_xs()
                .text_color(rgb(theme::TEXT_MUTED))
                .child(tr("Local CLI, separate terminal tab")),
        );
        let generation = v.generation;
        for (label, executable) in [
            ("Codex CLI", "codex"),
            ("Claude CLI", "claude"),
            ("Grok CLI", "grok"),
        ] {
            let target = view.clone();
            settings = settings.child(
                super::menu_action(label, "chat_terminal", label)
                    .child(glyph("chat_prompt", 15.))
                    .on_click(cx.listener(move |shell, _, window, cx| {
                        if target.read(cx).generation != generation
                            || !target.read(cx).assistant.enabled
                        {
                            return;
                        }
                        if let Err(error) = shell.open_assistant_cli(label, executable, window, cx)
                        {
                            target.update(cx, |v, _| v.assistant.chat.error = Some(error));
                            cx.notify();
                        }
                    })),
            );
        }
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .text_color(rgb(theme::TEXT))
            .child(settings)
            .child(super::separator())
            .child(
                div()
                    .flex()
                    .justify_center()
                    .child(consent.text_color(rgb(theme::TEXT_MUTED))),
            )
            .when(a.picker.is_some(), |d| {
                d.child(self.picker_layer(view, window, cx))
            })
    }
}
