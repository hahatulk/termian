use termian_native::language::text as tr;
use std::path::PathBuf;

use crate::ui::appearance::rgb;
use gpui::{
    anchored, div, prelude::*, px, rgba, size, App, Bounds, Context, Corner, Div, Entity, FocusHandle, FontWeight, KeyDownEvent, MouseButton, PathPromptOptions, Pixels, Point, SharedString, Stateful, Subscription,
    TitlebarOptions, Window, WindowBounds, WindowOptions,
};
use termian_native::cloud::SyncSource;
use termian_native::self_cloud::{self, Status};
use termian_native::session_log::{self, PERIODS};
use termian_native::theme;
use termian_native::updater::{Channel, Interval, Mode as UpdateMode, Schedule, State};

use super::cloud::Operation;
use super::dialog::{checkbox, Key};
use super::pointer::PointerFeedback;
use super::text_input::{self, Mode};
use crate::Shell;

gpui::actions!(termian, [OpenSettings, OpenVaults, OpenSftp, OpenFileAccess, Quit]);

pub use termian_native::settings_menu::Tab;
use termian_native::settings_menu::AppItem;

const FOREGROUND: u32 = theme::BACKGROUND;
pub(super) const CARD: u32 = theme::SURFACE;
const ERROR_TONE: u32 = theme::ERROR;
pub(super) const MUTED: u32 = theme::TEXT_MUTED;

pub struct SettingsWindow {
    pub(super) shell: Entity<Shell>,
    main: crate::MainWindow,
    pub tab: Tab,
    pub(super) focus: FocusHandle,
    /// «Логи сессий»: the period waiting for confirmation (index in [`PERIODS`]).
    logs_period: Option<usize>,
    logs_busy: bool,
    /// Result of the last cleanup: success and text.
    logs_result: Option<(bool, String)>,
    /// Logs → «Disabled» waits for «Disable Logs».
    disable_logs: bool,
    /// The text field being typed into, and its text.
    pub(super) editing: Option<(Field, String)>,
    sftp_error: Option<String>,
    language_error: Option<String>,
    /// Terminal: the open drop-down list.
    pub(super) menu: Option<Menu>,
    /// Terminal: «Detect OS Script» is expanded.
    pub(super) script_open: bool,
    /// Shortcuts: the row taking a new key combination.
    pub(super) recording: Option<super::settings_shortcuts::Recording>,
    /// Shortcuts: the scheme waiting for «Remove».
    pub(super) remove_scheme: Option<String>,
    _observe: Subscription,
}

/// A text field of the Settings window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Field {
    /// SFTP: the app path of an extension.
    App(String),
    FontSize,
    Color(usize),
    Adjustment(super::appearance::Adjustment),
    KeepAlive,
    Scrollback,
    /// «Local Terminal Path»: a typed path to add.
    Shell,
    /// A font name typed into the font picker.
    Font,
    /// Shortcuts: the name of the current user scheme.
    SchemeName,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Menu {
    Autocomplete,
    Logs,
    Emulation,
    Font,
    Shell,
    Scheme,
}

impl Shell {
    /// Settings… (⌘, / Ctrl+,): brings the window forward, or opens it.
    pub fn open_settings(&mut self, tab: Option<Tab>, cx: &mut Context<Self>) {
        if self.privacy_locked() { return; }
        if let Some(handle) = self.settings_window {
            let shown = handle.update(cx, |settings, window, cx| {
                if let Some(tab) = tab {
                    settings.tab = tab;
                }
                window.activate_window();
                cx.notify();
            });
            if shown.is_ok() {
                return;
            }
        }
        let Some(main) = self.main_window else { return };
        let shell = cx.entity();
        // The window draws itself from the shell as it opens, so it opens
        // once this update of the shell is over.
        cx.spawn(async move |this, cx| {
            let opened = cx.update(|cx| {
                if shell.read(cx).privacy_locked() {
                    return Ok(None);
                }
                let bounds = Bounds::centered(None, size(px(960.), px(720.)), cx);
                let options = WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    titlebar: Some(TitlebarOptions { title: Some(tr("Settings").into()), appears_transparent: cfg!(target_os = "macos"), ..Default::default() }),
                    ..Default::default()
                };
                cx.open_window(options, |window, cx| {
                    #[cfg(windows)]
                    super::assets::set_window_icon(window);
                    cx.new(|cx| {
                        let focus = cx.focus_handle();
                        window.focus(&focus);
                        let observe = cx.observe(&shell, |_, _, cx| cx.notify());
                        cx.observe_window_activation(window, |settings: &mut SettingsWindow, window, cx| {
                            if !window.is_window_active() && settings.recording.is_some() {
                                settings.submit_recording(cx);
                                cx.notify();
                            }
                        }).detach();
                        cx.on_release(SettingsWindow::submit_recording).detach();
                        SettingsWindow {
                            shell,
                            main,
                            tab: tab.unwrap_or(Tab::Account),
                            focus,
                            logs_period: None,
                            logs_busy: false,
                            logs_result: None,
                            disable_logs: false,
                            editing: None,
                            sftp_error: None,
                            language_error: None,
                            menu: None,
                            script_open: false,
                            recording: None,
                            remove_scheme: None,
                            _observe: observe,
                        }
                    })
                }).map(Some)
            });
            let _ = this.update(cx, |shell, cx| match opened {
                Ok(Ok(Some(handle))) => {
                    shell.settings_window = Some(handle);
                    // A fresh status, as the legacy window asks for one when it opens.
                    shell.check_cloud(SyncSource::Background, cx);
                }
                Ok(Err(error)) => shell.vault_error = Some(termian_native::ui_format!("Could not open Settings: {error}", "Не удалось открыть настройки: {error}", error = error)),
                Ok(Ok(None)) | Err(_) => {}
            });
        })
        .detach();
    }

    /// Records sessions again, or stops and deletes this vault's logs.
    pub fn set_logs_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) -> Result<(), String> {
        if self.log_sync_busy() { return Err(tr("Дождитесь завершения синхронизации.").into()); }
        self.vaults.update_settings(&mut self.vault, |vault| vault.logs_disabled = !enabled)?;
        let mut failed = 0;
        if !enabled {
            for pane in self.workspaces.values().flat_map(|w| w.panes.values()) {
                pane.view.update(cx, |view, _| view.stop_log());
            }
            failed = session_log::delete_all(&mut self.vault.history, &self.logs_dir).failed;
        }
        cx.notify();
        if !enabled {
            self.store.save(&self.vault)?;
        }
        if failed != 0 { return Err(termian_native::ui_format!("Could not save logs: {failed}. Recording is off.", "Запись отключена. Не удалось удалить журналов: {failed}.", failed = failed)); }
        Ok(())
    }
}

pub fn install_actions(main: crate::MainWindow, cx: &mut App) {
    cx.on_action(move |_: &OpenSettings, cx| {
        cx.defer(move |cx| {
            let _ = main.update(cx, |shell, _, cx| shell.open_settings(None, cx));
        });
    });
    cx.on_action(move |_: &OpenVaults, cx| {
        cx.defer(move |cx| {
            let _ = main.update(cx, |shell, window, cx| shell.show_pinned(0, window, cx));
        });
    });
    cx.on_action(move |_: &OpenSftp, cx| {
        cx.defer(move |cx| {
            let _ = main.update(cx, |shell, window, cx| shell.show_pinned(1, window, cx));
        });
    });
    let file_access = std::rc::Rc::new(std::cell::RefCell::new(None));
    cx.on_action(move |_: &OpenFileAccess, cx| {
        let file_access = file_access.clone();
        cx.defer(move |cx| {
            if main.0.read(cx).is_ok_and(|root| !root.active.read(cx).privacy_locked()) {
                super::file_access::open(&file_access, cx);
            }
        });
    });
    cx.on_action(|_: &Quit, cx| cx.quit());
}

pub struct AppMenu {
    at: Point<Pixels>,
    opener: Option<FocusHandle>,
}

impl Shell {
    pub fn render_app_menu_button(&self, cx: &mut Context<Self>) -> Div {
        let anchor = std::rc::Rc::new(std::cell::Cell::new(None));
        let click_anchor = anchor.clone();
        div()
            .on_children_prepainted(move |children, _, _| {
                if let Some(bounds) = children.first() {
                    anchor.set(Some(Point { x: bounds.left(), y: bounds.bottom() + px(4.) }));
                }
            })
            .child(
                div().id("app-menu-button").size(px(30.)).flex_none().flex().items_center()
                    .justify_center().rounded_md().icon_feedback()
                    .tooltip(|_, cx| cx.new(|_| super::cloud::Tooltip(tr("Application menu").into())).into())
                    .child(gpui::svg().path(super::assets::icon("dots")).w(px(16.)).h(px(4.)).text_color(rgb(theme::TEXT)))
                    .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                    .on_click(cx.listener(move |shell, _, window, cx| {
                        if let Some(at) = click_anchor.get() {
                            shell.app_menu = Some(AppMenu { at, opener: window.focused(cx) });
                            window.focus(&shell.app_menu_focus);
                            cx.notify();
                        }
                    })),
            )
    }

    fn close_app_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(menu) = self.app_menu.take() {
            window.focus(menu.opener.as_ref().unwrap_or(&self.root_focus));
            cx.notify();
        }
    }

    pub fn render_app_menu(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let at = self.app_menu.as_ref()?.at;
        let mut menu = AppItem::COMMON.to_vec();
        if cfg!(target_os = "macos") {
            menu.insert(menu.len() - 1, AppItem::FileAccess);
        }
        let items = menu.into_iter().map(|item| {
            let action: Box<dyn gpui::Action> = match item {
                AppItem::Settings => Box::new(OpenSettings),
                AppItem::Vaults => Box::new(OpenVaults),
                AppItem::Sftp => Box::new(OpenSftp),
                AppItem::FileAccess => Box::new(OpenFileAccess),
                AppItem::Quit => Box::new(Quit),
            };
            (tr(item.title()), action)
        });
        let panel = super::host_editor::menu_panel("app-menu")
            .tab_group()
            .track_focus(&self.app_menu_focus)
            .on_key_down(cx.listener(|shell, event: &KeyDownEvent, window, cx| {
                let scope = Some(&shell.app_menu_focus);
                if super::keyboard::tab(event, window, cx, scope) || event.keystroke.modifiers.modified() {
                    return;
                }
                match event.keystroke.key.as_str() {
                    "escape" => {
                        shell.close_app_menu(window, cx);
                        cx.stop_propagation();
                    }
                    "down" => super::keyboard::step(window, cx, scope, false),
                    "up" => super::keyboard::step(window, cx, scope, true),
                    _ => {}
                }
            }))
            .children(items.into_iter().enumerate().map(|(i, (label, action))| {
                super::host_editor::menu_row(format!("app-menu-{i}"), label, false, false)
                    .on_click(cx.listener(move |shell, _, window, cx| {
                        shell.close_app_menu(window, cx);
                        window.dispatch_action(action.boxed_clone(), cx);
                    }))
            }));
        Some(
            div().id("app-menu-dismiss").absolute().inset_0().occlude()
                .on_mouse_down(MouseButton::Left, cx.listener(|shell, _, window, cx| shell.close_app_menu(window, cx)))
                .on_mouse_down(MouseButton::Right, cx.listener(|shell, _, window, cx| shell.close_app_menu(window, cx)))
                .child(anchored().position(at).anchor(Corner::TopLeft).snap_to_window()
                    .child(super::motion::popover(panel, "app-menu-enter")))
                .into_any_element(),
        )
    }
}

impl Shell {
    fn show_pinned(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.privacy_locked() { return; }
        let id = self.tabs.all()[index].id;
        self.tabs.activate(id);
        window.activate_window();
        window.focus(&self.root_focus);
        cx.notify();
    }
}

pub(super) fn section_title(text: &str) -> Div {
    div().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(theme::TEXT)).child(text.to_owned())
}

pub(super) fn body_text(text: impl Into<SharedString>) -> Div {
    div().mt(px(8.)).text_size(px(14.)).line_height(px(21.)).text_color(rgb(MUTED)).child(text.into())
}

pub(super) fn section(children: Vec<gpui::AnyElement>) -> Div {
    div().w_full().max_w(px(1080.)).mx_auto().mt(px(4.)).p(px(14.)).rounded(px(22.)).bg(rgb(CARD)).children(children)
}

pub(super) fn action_button(id: impl Into<SharedString>, label: &str, primary: bool, disabled: bool) -> Stateful<Div> {
    div()
        .id(id.into())
        .min_h(px(38.))
        .px(px(14.))
        .flex()
        .items_center()
        .rounded_full().bg(rgb(theme::INPUT))
        .border_1()
        .border_color(rgb(if primary { theme::ACCENT } else { theme::INPUT }))
        .when(primary, |d| d.bg(rgb(theme::ACCENT)))
        .text_size(px(13.))
        .text_color(rgb(if primary { theme::ON_ACCENT } else { theme::TEXT }))
        .when(disabled, |d| d.opacity(0.5))
        .when(!disabled, |d| d.surface_feedback(if primary { theme::ACCENT } else { theme::INPUT }))
        .child(label.to_owned())
}

fn notice(ok: bool, text: String) -> Div {
    div()
        .mt(px(8.))
        .px(px(10.))
        .py(px(8.))
        .rounded(px(6.))
        .text_size(px(12.))
        .line_height(px(18.))
        .text_color(rgb(if ok { theme::TEXT } else { ERROR_TONE }))
        .bg(if ok { rgba(0x00cc741a) } else { rgba(0xec706f1a) })
        .child(text)
}

pub(super) fn actions_row() -> Div {
    div().mt(px(16.)).flex().flex_wrap().items_center().gap(px(10.))
}

impl SettingsWindow {
    /// Runs `f` on the main window's shell, then brings that window forward.
    fn in_main(&self, cx: &mut Context<Self>, f: impl FnOnce(&mut Shell, &mut Window, &mut Context<Shell>) + 'static) {
        let _ = self.main.update(cx, |shell, window, cx| {
            f(shell, window, cx);
            window.activate_window();
        });
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if super::keyboard::tab(event, window, cx, None) {
            self.commit_edit(cx);
            return;
        }
        let keystroke = &event.keystroke;
        if keystroke.key == "escape" && self.menu.take().is_some() {
            self.editing = None;
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if keystroke.key == "w" && (keystroke.modifiers.platform || keystroke.modifiers.control) && self.editing.is_none() {
            window.remove_window();
            return;
        }
        if self.editing.is_none() {
            return;
        }
        let Some((field, text)) = &mut self.editing else { return };
        match text_input::edit(("settings", &*field), Some(text), keystroke, Mode::Line, cx) {
            Key::Enter => self.commit_edit(cx),
            Key::Escape => self.editing = None,
            Key::Edited => self.live_edit(cx),
            Key::Ignored => return,
        }
        cx.notify();
    }

    /// Ends typing into the field: saves what it holds.
    pub(super) fn commit_edit(&mut self, cx: &mut Context<Self>) {
        let Some((field, text)) = self.editing.take() else { return };
        match field {
            Field::App(ext) => {
                let result = self.shell.update(cx, |shell, _| shell.sftp.actions.associations.set(&ext, PathBuf::from(text.trim())));
                self.sftp_error = result.err();
            }
            other => self.commit_terminal_field(other, &text, cx),
        }
    }

    fn clear_logs(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.shell.read(cx).log_sync_busy() {
            self.logs_result = Some((false, tr("Дождитесь завершения синхронизации и повторите очистку.").into()));
            cx.notify();
            return;
        }
        let since = session_log::period_start(PERIODS[index].3, std::time::SystemTime::now());
        self.logs_busy = true;
        self.logs_result = None;
        let (cleared, cloud) = self.shell.update(cx, |shell, cx| {
            shell.set_log_cleanup_busy(true);
            let cleared = session_log::clear(&mut shell.vault.history, &shell.logs_dir, since);
            shell.save_vault();
            cx.notify();
            (cleared, shell.vault.cloud.clone().and_then(|c| c.validate().ok().map(|client| (c, client))))
        });
        let remote = cx.background_spawn(async move { cloud.map(|(config, client)| client.delete_logs(since).map_err(|e| config.redact(&e))) });
        let shell = self.shell.downgrade();
        cx.spawn(async move |this, cx| {
            let remote = remote.await;
            let _ = shell.update(cx, |shell, cx| {
                shell.set_log_cleanup_busy(false);
                cx.notify();
            });
            let _ = this.update(cx, |settings, cx| {
                settings.logs_busy = false;
                settings.logs_period = None;
                let complete = cleared.failed == 0 && matches!(remote, None | Some(Ok(termian_native::cloud::LogsRemoved::Removed(_))));
                settings.logs_result = Some((complete, session_log::cleared_text(cleared, remote)));
                cx.notify();
            });
        })
        .detach();
    }

    fn render_account(&self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let shell = self.shell.read(cx);
        let status = shell.cloud.header.status.clone();
        let config = shell.vault.cloud.clone().filter(|c| c.validate().is_ok());
        let configured = config.is_some();
        let disabled = shell.vault.cloud.as_ref().is_some_and(|c| c.disabled);
        let busy = shell.cloud_toggle_busy();
        let auto_sync = config.as_ref().is_some_and(|c| c.auto_sync);
        let (line, tone) = self_cloud::settings_status(&status, config.as_ref().map(|c| c.url.as_str()));
        let connected = configured && self_cloud::connected(&status);
        let checking = matches!(status, Status::Checking);

        let account = section(vec![
            section_title(tr("Локальная учётная запись")).into_any_element(),
            div().mt(px(4.)).text_size(px(14.)).text_color(rgb(theme::TEXT)).child(tr("Локальный пользователь")).into_any_element(),
            body_text(tr("Профиль постоянно активен. Вход в аккаунт Termius не требуется.")).into_any_element(),
            body_text(tr("Выход, смена аккаунта и удаление учётной записи отключены. Синхронизация работает через ваше облако.")).into_any_element(),
        ]);

        let mut cloud = vec![
            section_title(tr("Своё облако")).into_any_element(),
        ];
        let saved = shell.vault.cloud.is_some();
        cloud.push(super::settings_terminal::switch("settings-cloud-enabled", tr("Enable server sync"), saved && !disabled)
                .when(busy, |d| d.opacity(0.5))
                .when(!busy, |d| d.on_click(cx.listener(move |settings, _, _, cx| {
                    if !saved {
                        settings.in_main(cx, |shell, window, cx| shell.open_cloud(None, window, cx));
                        return;
                    }
                    settings.shell.update(cx, |shell, cx| {
                        if shell.cloud_toggle_busy() { return; }
                        match shell.vaults.set_cloud_enabled(&mut shell.vault, disabled) {
                            Ok(()) => {
                                shell.cloud.header.reset();
                                if disabled { shell.check_cloud(SyncSource::Background, cx); }
                            }
                            Err(message) => shell.cloud.header.set(Status::Error { message, credentials: false }),
                        }
                        cx.notify();
                    });
                }))).into_any_element());
        if disabled {
            cloud.push(body_text(tr("Sync is off. Your connection settings are saved.")).into_any_element());
            if let Status::Error { message, .. } = &status {
                cloud.push(notice(false, message.clone()).into_any_element());
            }
        } else {
            cloud.push(body_text(tr("Личная синхронизация с вашим сервером. Кнопки отправки и получения заменяют снимок целиком после подтверждения.")).into_any_element());
            cloud.push(
                div()
                    .mt(px(12.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .text_size(px(13.))
                    .text_color(rgb(theme::TEXT))
                    .child(div().size(px(8.)).flex_none().rounded_full().bg(rgb(tone.color())))
                    .child(line)
                    .into_any_element(),
            );
            if let (true, Status::Error { message, credentials }) = (configured, &status) {
                cloud.push(
                    notice(false, tr(message).to_owned())
                        .when(*credentials, |d| {
                            d.child(div().mt(px(4.)).text_color(rgb(MUTED)).child(tr("Автоматическая проверка приостановлена до изменения настроек или ручной проверки.")))
                        })
                        .into_any_element(),
                );
            }
            cloud.push(
                checkbox("settings-auto-sync", tr("Синхронизировать автоматически каждый час (изменения устройства и облака объединяются)"), configured && auto_sync)
                    .mt(px(12.))
                    .text_size(px(13.))
                    .text_color(rgb(theme::TEXT))
                    .when(!configured, |d| d.opacity(0.5))
                    .when(configured, |d| {
                        d.on_click(cx.listener(move |settings, _, _, cx| {
                            settings.shell.update(cx, |shell, cx| {
                                if shell.log_sync_busy() {
                                    return;
                                }
                                if let Some(mut config) = shell.vault.cloud.clone() {
                                    config.auto_sync = !auto_sync;
                                    if let Err(message) = shell.vaults.set_cloud(&mut shell.vault, config) {
                                        shell.cloud.header.set(Status::Error { message, credentials: false });
                                    }
                                }
                                cx.notify();
                            });
                        }))
                    })
                    .into_any_element(),
            );
            let mut buttons = vec![action_button("settings-cloud-config", if configured { tr("Настройки подключения") } else { tr("Подключить сервер") }, false, false)
                .on_click(cx.listener(|settings, _, _, cx| settings.in_main(cx, |shell, window, cx| shell.open_cloud(None, window, cx))))
                .into_any_element()];
            if configured {
                buttons.push(
                    action_button("settings-cloud-sync", tr("Синхронизировать"), false, false)
                        .on_click(cx.listener(|settings, _, _, cx| settings.in_main(cx, |shell, window, cx| shell.open_cloud(Some(Operation::Sync), window, cx))))
                        .into_any_element(),
                );
            }
            if configured {
                buttons.push(
                    action_button("settings-cloud-upload", tr("Отправить данные на сервер"), false, false)
                        .on_click(cx.listener(|settings, _, _, cx| settings.in_main(cx, |shell, window, cx| shell.open_cloud(Some(Operation::Upload), window, cx))))
                        .into_any_element(),
                );
            }
            if connected {
                buttons.push(
                    action_button("settings-cloud-download", tr("Получить данные с сервера"), false, false)
                        .on_click(cx.listener(|settings, _, _, cx| settings.in_main(cx, |shell, window, cx| shell.open_cloud(Some(Operation::Download), window, cx))))
                        .into_any_element(),
                );
            }
            if configured {
                buttons.push(
                    action_button("settings-cloud-check", tr("Проверить"), false, checking)
                        .when(!checking, |d| d.on_click(cx.listener(|settings, _, _, cx| settings.shell.update(cx, |shell, cx| shell.check_cloud(SyncSource::Manual, cx)))))
                        .into_any_element(),
                );
            }
            cloud.push(actions_row().children(buttons).into_any_element());

        }

        let mut logs = vec![
            section_title(tr("Логи сессий")).into_any_element(),
            body_text(tr("Логи всего вывода терминала хранятся 60 дней. Очистка удаляет записи на экране Logs, файлы логов на этом устройстве и их копии в своём облаке за выбранный период."))
                .into_any_element(),
        ];
        logs.push(match self.logs_period {
            Some(index) => actions_row()
                .child(div().text_size(px(13.)).text_color(rgb(theme::TEXT)).child(termian_native::ui_format!("Delete logs for {}? This cannot be undone.", "Удалить логи {}? Это нельзя отменить.", tr(PERIODS[index].2))))
                .child(
                    action_button("settings-logs-delete", if self.logs_busy { tr("Удаление…") } else { tr("Удалить") }, false, self.logs_busy)
                        .when(!self.logs_busy, |d| d.on_click(cx.listener(move |settings, _, _, cx| settings.clear_logs(index, cx)))),
                )
                .child(
                    action_button("settings-logs-cancel", tr("Отмена"), false, self.logs_busy).when(!self.logs_busy, |d| {
                        d.on_click(cx.listener(|settings, _, _, cx| {
                            settings.logs_period = None;
                            cx.notify();
                        }))
                    }),
                )
                .into_any_element(),
            None => actions_row()
                .children(PERIODS.iter().enumerate().map(|(index, (id, label, ..))| {
                    action_button(SharedString::from(format!("settings-logs-{id}")), tr(label), false, false).on_click(cx.listener(move |settings, _, _, cx| {
                        settings.logs_result = None;
                        settings.logs_period = Some(index);
                        cx.notify();
                    }))
                }))
                .into_any_element(),
        });
        if let Some((ok, text)) = &self.logs_result {
            logs.push(notice(*ok, text.clone()).into_any_element());
        }

        vec![account.into_any_element(), section(cloud).into_any_element(), section(logs).mb(px(16.)).into_any_element()]
    }

    fn render_sftp(&self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let apps = self.shell.read(cx).sftp.actions.associations.list();
        if apps.is_empty() {
            return vec![section(vec![div()
                .pb(px(12.))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .mb(px(12.))
                        .size(px(54.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(16.))
                        .border_1()
                        .border_color(gpui::rgba(0xffffff14))
                        .bg(rgb(theme::SURFACE_ACTIVE))
                        .child(super::hosts::colored_icon("folder", 24.)),
                )
                .child(div().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(theme::TEXT)).child(tr("No file type associations yet")))
                .child(div().max_w(px(310.)).text_center().text_size(px(14.)).text_color(rgb(MUTED)).child(tr("Apps you choose using the “Open with…” option to open files via SFTP will appear here.")))
                .into_any_element()])
            .into_any_element()];
        }
        let rows = apps.into_iter().map(|(ext, app)| {
            let editing = self.editing.as_ref().filter(|(e, _)| *e == Field::App(ext.clone())).map(|(_, text)| text.clone());
            let path = app.to_string_lossy().into_owned();
            let field_ext = ext.clone();
            let pick_ext = ext.clone();
            let forget_ext = ext.clone();
            div()
                .mt(px(10.))
                .h(px(40.))
                .px(px(10.))
                .flex()
                .items_center()
                .gap(px(10.))
                .rounded(px(10.))
                .bg(rgb(theme::SURFACE_ACTIVE))
                .child(div().w(px(150.)).flex_none().truncate().child(format!(".{ext}")))
                .child({
                    let key = ("settings", Field::App(field_ext.clone()));
                    let input = div().id(SharedString::from(format!("settings-app-{ext}")))
                        .flex_1().min_w_0().h(px(30.)).px(px(8.)).flex().items_center().rounded(px(6.)).border_1()
                        .border_color(rgb(if editing.is_some() { theme::ACCENT } else { theme::SURFACE_ACTIVE }))
                        .child(text_input::text(&key, editing.as_deref().unwrap_or(&path), "", editing.is_some(), Mode::Line, cx));
                    text_input::field(input, &key, Mode::Line, move |settings, window, cx| {
                        let field = Field::App(field_ext.clone());
                        if settings.editing.as_ref().is_none_or(|(active, _)| *active != field) {
                            settings.commit_edit(cx);
                            settings.editing = Some((field, path.clone()));
                        }
                        window.focus(&settings.focus);
                    }, cx)
                })
                .child(action_button(SharedString::from(format!("settings-app-edit-{ext}")), tr("Изменить…"), false, false).on_click(cx.listener(move |_, _, window, cx| {
                    let answer = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some(tr("Choose application").into()) });
                    let ext = pick_ext.clone();
                    cx.spawn_in(window, async move |this, cx| {
                        let Ok(Ok(Some(paths))) = answer.await else { return };
                        let Some(app) = paths.into_iter().next() else { return };
                        let _ = this.update(cx, |settings, cx| {
                            let result = settings.shell.update(cx, |shell, _| shell.sftp.actions.associations.set(&ext, app));
                            settings.sftp_error = result.err();
                            cx.notify();
                        });
                    })
                    .detach();
                })))
                .child(
                    div()
                        .id(SharedString::from(format!("settings-app-forget-{ext}")))
                        .size(px(28.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(6.))
                        .text_color(rgb(ERROR_TONE))
                        .menu_feedback(true)
                        .child("✕")
                        .on_click(cx.listener(move |settings, _, _, cx| {
                            if settings.editing.as_ref().is_some_and(|(e, _)| *e == Field::App(forget_ext.clone())) {
                                settings.editing = None;
                            }
                            let result = settings.shell.update(cx, |shell, _| shell.sftp.actions.associations.forget(&forget_ext));
                            settings.sftp_error = result.err();
                            cx.notify();
                        })),
                )
        });
        vec![section(vec![
            section_title(tr("File type associations")).into_any_element(),
            div()
                .mt(px(15.))
                .p(px(10.))
                .rounded(px(10.))
                .bg(rgb(theme::SIDEBAR))
                .text_size(px(14.))
                .text_color(rgb(theme::TEXT))
                .child(div().px(px(10.)).h(px(40.)).flex().items_center().gap(px(10.)).child(div().w(px(150.)).child(tr("File Type"))).child(tr("Open With")))
                .children(rows)
                .into_any_element(),
        ])
        .children(self.sftp_error.clone().map(|error| notice(false, error)))
        .into_any_element()]
    }

    fn render_logs(&self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let shell = self.shell.read(cx);
        let enabled = !shell.vault.logs_disabled;
        let vault_name = shell.vaults.selected_name().to_owned();
        let open = self.menu == Some(Menu::Logs);
        let mut card = vec![
            div().text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(theme::TEXT)).child(tr("Logs retention policies")).into_any_element(),
            div().mt(px(10.)).text_size(px(14.)).text_color(rgb(MUTED)).child(tr("Control how logs are stored in your vaults.")).into_any_element(),
            div().my(px(10.)).h(px(1.)).w_full().bg(rgb(theme::SURFACE_ACTIVE)).into_any_element(),
            div()
                .p(px(10.))
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .text_size(px(14.))
                        .text_color(rgb(theme::TEXT))
                        .child(super::hosts::colored_icon("vaults", 16.))
                        .child(tr("All Vaults")),
                )
                .child(
                    super::settings_terminal::picker("settings-logs", if enabled { tr("Enabled") } else { tr("Disabled") }, open)
                        .text_size(px(14.))
                        .on_click(cx.listener(|settings, _, _, cx| {
                            settings.menu = if settings.menu == Some(Menu::Logs) { None } else { Some(Menu::Logs) };
                            cx.notify();
                        })),
                )
                .into_any_element(),
        ];
        if open {
            super::settings_terminal::menu_list(
                &mut card,
                "settings-logs-list",
                vec![
                    super::settings_terminal::menu_item("settings-logs-enabled".into(), tr("Enabled"), enabled)
                        .on_click(cx.listener(|settings, _, _, cx| {
                            settings.menu = None;
                            settings.disable_logs = false;
                            settings.logs_result = settings.shell.update(cx, |shell, cx| shell.set_logs_enabled(true, cx)).err().map(|e| (false, e));
                        }))
                        .into_any_element(),
                    super::settings_terminal::menu_item("settings-logs-disabled".into(), tr("Disabled"), !enabled)
                        .on_click(cx.listener(move |settings, _, _, cx| {
                            settings.menu = None;
                            settings.disable_logs = enabled || settings.shell.read(cx).vault.history.iter().any(|e| e.log.is_some());
                            cx.notify();
                        }))
                        .into_any_element(),
                ],
                cx,
            );
        }
        if self.disable_logs {
            card.push(
                div()
                    .mt(px(10.))
                    .p(px(15.))
                    .rounded(px(10.))
                    .bg(rgb(theme::SIDEBAR))
                    .text_size(px(14.))
                    .text_color(rgb(theme::TEXT))
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(tr("Confirm disabling logs")))
                    .child(div().mt(px(10.)).child(
                        tr("Recording will stop in all Vaults. Only logs in {vault} will be deleted.")
                            .replace("{vault}", &vault_name),
                    ))
                    .child(
                        actions_row()
                            .justify_end()
                            .child(action_button("settings-logs-keep", tr("Cancel"), false, false).on_click(cx.listener(|settings, _, _, cx| {
                                settings.disable_logs = false;
                                cx.notify();
                            })))
                            .child(
                                super::dialog::button("settings-logs-disable", tr("Disable Logs"), super::dialog::Kind::Error, false)
                                    .on_click(cx.listener(|settings, _, _, cx| {
                                        settings.disable_logs = false;
                                        settings.logs_result = settings.shell.update(cx, |shell, cx| shell.set_logs_enabled(false, cx)).err().map(|e| (false, e));
                                    })),
                            ),
                    )
                    .into_any_element(),
            );
        }
        if let Some((false, message)) = &self.logs_result { card.push(notice(false, message.clone()).into_any_element()); }
        vec![section(card).into_any_element()]
    }

    fn render_language(&self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        use termian_native::language::{self, Language};
        let active = self.shell.read(cx).vault.language;
        let choices = Language::ALL.map(|value| {
            action_button(value.label(), value.label(), value == active, value == active)
                .when(value == active, |d| d.opacity(1.))
                .when(value != active, |d| d.on_click(cx.listener(move |settings, _, window, cx| {
                    settings.language_error = settings.shell.update(cx, |shell, cx| {
                        match shell.vaults.update_settings(&mut shell.vault, |vault| vault.language = value) {
                            Ok(()) => {
                                language::set(value);
                                cx.refresh_windows();
                                cx.notify();
                                None
                            }
                            Err(error) => Some(error),
                        }
                    });
                    window.set_window_title(language::text("Settings"));
                    cx.notify();
                })))
        });
        vec![div().p(px(12.)).flex().flex_col().gap_3()
            .child(div().text_size(px(20.)).child(language::text("Language")))
            .child(div().flex().flex_wrap().gap_2().children(choices))
            .when_some(self.language_error.clone(), |d, error| d.child(error))
            .into_any_element()]
    }

    fn render_version(&self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let shell = self.shell.read(cx);
        let status = shell.update.status.clone();
        let selected_channel = shell.vault.update_channel;
        let schedule = shell.vault.update_schedule;
        let settings_error = shell.update.settings_error.clone();
        let text = status.text(|ms| {
            use chrono::TimeZone;
            chrono::Local.timestamp_millis_opt(ms as i64).single().map(|t| t.format("%d.%m.%Y, %H:%M:%S").to_string()).unwrap_or_default()
        });
        let busy = matches!(status.state, State::Checking | State::Downloading);
        let modes = [
            (UpdateMode::Manual, "settings-update-manual", tr("Выключено")),
            (UpdateMode::Check, "settings-update-check-only", tr("Только проверять")),
            (UpdateMode::Download, "settings-update-auto-download", tr("Проверять и скачивать")),
        ].map(|(mode, id, label)| {
            let selected = schedule.mode == mode;
            let disabled = busy || selected;
            action_button(id, label, selected, disabled)
                .when(selected, |d| d.opacity(1.))
                .when(!disabled, |d| d.on_click(cx.listener(move |settings, _, _, cx| {
                    settings.shell.update(cx, |shell, cx| {
                        shell.set_update_settings(shell.vault.update_channel, Schedule { mode, ..shell.vault.update_schedule }, cx);
                    });
                })))
        });
        let intervals = [
            (Interval::Hour, "settings-update-1h", tr("1 ч")),
            (Interval::SixHours, "settings-update-6h", tr("6 ч")),
            (Interval::TwelveHours, "settings-update-12h", tr("12 ч")),
            (Interval::Day, "settings-update-24h", tr("24 ч")),
        ].map(|(interval, id, label)| {
            let selected = schedule.interval == interval;
            let disabled = busy || schedule.mode == UpdateMode::Manual || selected;
            action_button(id, label, selected, disabled)
                .when(selected && schedule.mode != UpdateMode::Manual, |d| d.opacity(1.))
                .when(!disabled, |d| d.on_click(cx.listener(move |settings, _, _, cx| {
                    settings.shell.update(cx, |shell, cx| {
                        shell.set_update_settings(shell.vault.update_channel, Schedule { interval, ..shell.vault.update_schedule }, cx);
                    });
                })))
        });
        let channels = [
            (Channel::Latest, "settings-update-latest", tr("Latest")),
            (Channel::PreRelease, "settings-update-pre-release", tr("Pre-release")),
        ].map(|(channel, id, label)| {
            let selected = selected_channel == channel;
            let disabled = busy || status.state == State::Installed || selected;
            action_button(id, label, selected, disabled)
                .when(selected, |d| d.opacity(1.))
                .when(!disabled, |d| d.on_click(cx.listener(move |settings, _, _, cx| {
                    settings.shell.update(cx, |shell, cx| shell.set_update_settings(channel, shell.vault.update_schedule, cx));
                })))
        });
        let button = if status.state == State::Installed {
            action_button("settings-update-restart", tr("Перезапустить и обновить"), true, false)
                .on_click(cx.listener(|settings, _, _, cx| settings.shell.update(cx, |shell, cx| shell.restart_for_update(cx))))
        } else {
            let label = match status.state {
                State::Checking => tr("Проверка…"),
                State::Downloading => tr("Загрузка…"),
                _ => tr("Проверить обновления"),
            };
            let disabled = busy || status.state == State::Disabled;
            action_button("settings-update-check", label, false, disabled)
                .when(!disabled, |d| d.on_click(cx.listener(|settings, _, _, cx| settings.shell.update(cx, |shell, cx| shell.check_updates(cx)))))
        };
        let percent = status.percent();
        vec![div()
            .p(px(12.))
            .flex()
            .flex_col()
            .child(div().text_size(px(20.)).font_weight(FontWeight::MEDIUM).text_color(rgb(theme::TEXT)).child(tr("Version")))
            .child(div().mt(px(4.)).text_size(px(14.)).text_color(rgb(MUTED)).child(format!("termian {}", termian_native::updater::current_version())))
            .child(
                div()
                    .mt(px(14.))
                    .max_w(px(420.))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(div().text_size(px(20.)).font_weight(FontWeight::MEDIUM).text_color(rgb(theme::TEXT)).child(tr("Обновления")))
                    .child(div().text_size(px(14.)).text_color(rgb(theme::TEXT)).child(tr("Канал обновлений")))
                    .child(div().flex().flex_wrap().gap_2().children(channels))
                    .child(div().text_size(px(13.)).text_color(rgb(MUTED)).child(match selected_channel {
                        Channel::Latest => tr("Стабильные выпуски."),
                        Channel::PreRelease => tr("Предварительные выпуски для тестирования."),
                    }))
                    .child(div().mt(px(4.)).text_size(px(14.)).text_color(rgb(theme::TEXT)).child(tr("Автообновление")))
                    .child(div().flex().flex_wrap().gap_2().children(modes))
                    .child(div().mt(px(4.)).text_size(px(14.)).text_color(rgb(theme::TEXT)).child(tr("Интервал проверки")))
                    .child(div().flex().flex_wrap().gap_2().children(intervals))
                    .when_some(settings_error, |d, error| d.child(div().text_size(px(13.)).text_color(rgb(ERROR_TONE)).child(error)))
                    .child(div().mt(px(8.)).text_size(px(14.)).text_color(rgb(MUTED)).child(text))
                    .when(status.state == State::Downloading, |d| {
                        d.child(
                            div()
                                .h(px(6.))
                                .rounded(px(3.))
                                .overflow_hidden()
                                .bg(rgba(0x7f7f7f33))
                                .child(div().h_full().rounded(px(3.)).bg(rgb(theme::ACCENT)).when_some(percent, |d, p| d.w(gpui::relative(p as f32 / 100.))).when(percent.is_none(), |d| d.w_full().opacity(0.5))),
                        )
                    })
                    .when_some(status.error.clone().filter(|_| status.state == State::Error), |d, error| d.child(div().text_size(px(13.)).text_color(rgb(ERROR_TONE)).child(error)))
                    .child(div().mt(px(4.)).flex().flex_wrap().gap(px(8.)).child(button)
                        .when(status.state == State::Available, |d| d.child(action_button("settings-update-download", tr("Скачать обновление"), true, false)
                            .on_click(cx.listener(|settings, _, _, cx| settings.shell.update(cx, |shell, cx| shell.download_update(cx))))))),
            )
            .into_any_element()]
    }

}

impl Render for SettingsWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        super::appearance::colors(&self.shell.read(cx).vault.terminal.appearance);
        let content = match self.tab {
            Tab::Account => self.render_account(cx),
            Tab::Sftp => self.render_sftp(cx),
            Tab::Logs => self.render_logs(cx),
            Tab::Version => self.render_version(cx),
            Tab::Language => self.render_language(cx),
            Tab::Terminal => self.render_terminal(cx),
            Tab::Shortcuts => self.render_shortcuts(cx),
        };
        let tabs = Tab::ALL.into_iter().map(|tab| {
            let selected = tab == self.tab;
            div()
                .id(SharedString::from(format!("settings-tab-{tab:?}")))
                .relative()
                .h(px(42.))
                .px(px(14.)).flex_none().min_w(px(102.))
                .flex().justify_center().items_center()
                .rounded(px(6.))
                .when(tab == Tab::Account, |d| d.rounded_l(px(21.)))
                .when(tab == Tab::Language, |d| d.rounded_r(px(21.)))
                .when(selected, |d| d.rounded_full())
                .text_size(px(13.))
                .text_color(rgb(if selected { theme::ACCENT } else { theme::TEXT }))
                .bg(rgb(if selected { theme::SURFACE_ACTIVE } else { theme::INPUT }))
                .surface_feedback(if selected { theme::SURFACE_ACTIVE } else { theme::INPUT })
                .child(termian_native::language::text(tab.title()))
                .on_click(cx.listener(move |settings, _, _, cx| {
                    settings.commit_edit(cx);
                    settings.submit_recording(cx);
                    settings.menu = None;
                    settings.tab = tab;
                    cx.notify();
                }))
        });
        div().font_family(theme::UI_FONT).text_size(px(14.))
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(FOREGROUND))
            .text_color(rgb(theme::TEXT))
            .track_focus(&self.focus)
            .tab_group()
            .on_key_down(cx.listener(Self::key))
            .on_modifiers_changed(cx.listener(Self::record_modifiers))
            .child(
                div()
                    .h(px(62.))
                    .flex_none()
                    .px(px(12.))
                    .pt(px(12.))
                    .flex().gap_3().items_center()
                    .text_size(px(28.))
                    .font_weight(FontWeight::EXTRA_BOLD)
                    .child(tr("Settings"))
                    .child(
                        div()
                            .rounded_full()
                            .px_4()
                            .py_1()
                            .text_xs()
                            .bg(rgb(theme::SURFACE_ACTIVE))
                            .text_color(rgb(theme::ACCENT))
                            .child(format!("v{}", termian_native::updater::current_version())),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex().flex_col()
                    .child(div().id("settings-tabs").flex_none().mx(px(12.)).my_3().flex().gap(px(3.)).overflow_x_scroll().children(tabs))
                    .child(div().id("settings-content").flex_1().min_h_0().overflow_y_scroll().px(px(12.)).pb_5().child(
                        super::motion::page(div().children(content), ("settings-page", self.tab as usize)),
                    )),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tabs_follow_the_legacy_settings_routes() {
        let titles: Vec<_> = Tab::ALL.iter().map(|t| t.title()).collect();
        assert_eq!(titles, ["Account", "Terminal", "SFTP", "Logs", "Shortcuts", "Version", "Language"]);
    }
}
