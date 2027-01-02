//! «Своё облако»: the legacy `self-cloud-ui.cjs` dialogs and the header
//! buttons. The settings form keeps secrets write-only; Sync, Upload and
//! Download first show what would move, then run only when confirmed, with
//! the conflict choice offered but never made automatically. Network work
//! runs off the UI thread; the hourly sync follows the `auto_sync` switch.

use termian_native::language::text as tr;
use std::collections::HashSet;
use std::time::Duration;

use crate::ui::appearance::rgb;
use gpui::{div, prelude::*, px, svg, AnimationExt, AnyElement, Context, Div, FocusHandle, FontWeight, KeyDownEvent, SharedString, Stateful, Window};
use termian_native::cloud::{SyncMode, SyncRoutes, SyncSource};
use termian_native::log_backup;
use termian_native::self_cloud::{self, ConfigChanges, Header, Preview, Status};
use termian_native::theme;
use termian_native::vault::Vault;
use termian_native::vault_set::AppSettings;

use super::assets::icon;
use super::dialog::Key;
use super::pointer::PointerFeedback;
use super::text_input::{self, Mode};
use crate::Shell;

const POLL_INTERVAL: Duration = Duration::from_secs(60);
const AUTO_SYNC_FIRST: Duration = Duration::from_secs(60);
const AUTO_SYNC_INTERVAL: Duration = Duration::from_secs(60 * 60);

const BORDER: u32 = theme::INPUT;
const PANEL: u32 = theme::BACKGROUND;
const GROUP: u32 = theme::SURFACE;
const UPLOAD_TONE: u32 = 0xf0bc6b;
const DOWNLOAD_TONE: u32 = 0x6ac9fd;
const ERROR_TONE: u32 = theme::ERROR;
/// Legacy title-bar badge text (`#131626`).
const BADGE_TEXT: u32 = 0x131626;

const HELP: &str = "Все Vault используют один сервер. Пустое поле токена или пароля сохраняет прежнее значение для этого сервера.";
const AUTO_SYNC: &str = "Синхронизировать автоматически каждый час (изменения устройства и облака объединяются)";
const SAVED_SECRET: &str = "Пароль сохранён. Поле — только для замены.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    Sync,
    Upload,
    Download,
}

impl Operation {
    fn title(self) -> &'static str {
        match self {
            Operation::Sync => tr("Синхронизация"),
            Operation::Upload => tr("Отправить изменения"),
            Operation::Download => tr("Получить изменения"),
        }
    }

    fn warning(self) -> &'static str {
        match self {
            Operation::Download => tr("Данные выбранного Vault будут заменены снимком из облака. Перед заменой будет создана зашифрованная резервная копия."),
            Operation::Sync => tr("Изменения устройства и облака объединяются отдельно в каждом Vault. Перед применением изменений из облака создаётся зашифрованная резервная копия."),
            Operation::Upload => tr("Снимок выбранного Vault будет заменён текущими данными. Изменения других устройств в этом Vault будут затёрты."),
        }
    }

    fn confirm(self) -> &'static str {
        match self {
            Operation::Download => tr("Получить и заменить"),
            Operation::Sync => tr("Синхронизировать"),
            Operation::Upload => tr("Отправить и заменить"),
        }
    }
}

/// The status line under the fields.
#[derive(Clone, Debug, PartialEq)]
enum Out {
    Working(String),
    Success(String),
    Error(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Field {
    Url,
    Token,
    Passphrase,
    BasicUser,
    BasicPassword,
}

#[derive(Debug, Default)]
struct ConfigForm {
    url: String,
    vpn: Option<uuid::Uuid>,
    vpn_open: bool,
    routes: SyncRoutes,
    auto_sync: bool,
    token: String,
    passphrase: String,
    basic: bool,
    basic_user: String,
    basic_password: String,
    /// What is saved, never the values themselves.
    has_token: bool,
    has_passphrase: bool,
    has_basic_password: bool,
    field: Option<Field>,
}

impl ConfigForm {
    fn from_vault(vault: &Vault) -> Self {
        let mut form = ConfigForm { field: Some(Field::Url), ..ConfigForm::default() };
        form.load(vault);
        form
    }

    /// Metadata of the saved settings; typed secrets are cleared.
    fn load(&mut self, vault: &Vault) {
        let saved = vault.cloud.clone().unwrap_or_default();
        self.routes = saved.routes();
        self.auto_sync = vault.cloud.is_none() || saved.auto_sync;
        self.url = saved.url;
        self.vpn = saved.vpn;
        self.vpn_open = false;
        self.basic = !saved.basic_user.is_empty();
        self.basic_user = saved.basic_user;
        self.has_token = !saved.token.is_empty();
        self.has_passphrase = !saved.passphrase.is_empty();
        self.has_basic_password = !saved.basic_password.is_empty();
        self.token.clear();
        self.passphrase.clear();
        self.basic_password.clear();
    }

    fn value(&mut self, field: Field) -> Option<&mut String> {
        Some(match field {
            Field::Url => &mut self.url,
            Field::Token => &mut self.token,
            Field::Passphrase => &mut self.passphrase,
            Field::BasicUser if self.basic => &mut self.basic_user,
            Field::BasicPassword if self.basic => &mut self.basic_password,
            _ => return None,
        })
    }

    /// The browser's `reportValidity` checks of the legacy form.
    fn missing(&self) -> Option<&'static str> {
        if self.url.trim().is_empty() {
            Some(tr("Введите адрес сервера"))
        } else if self.token.is_empty() && !self.has_token {
            Some(tr("Введите токен доступа"))
        } else if self.basic && self.basic_user.trim().is_empty() {
            Some(tr("Введите логин Basic auth"))
        } else if self.basic && self.basic_password.is_empty() && !self.has_basic_password {
            Some(tr("Введите пароль Basic auth"))
        } else {
            None
        }
    }

    fn changes(&self) -> ConfigChanges {
        ConfigChanges {
            url: self.url.clone(),
            vpn: self.vpn,
            routes: self.routes,
            token: self.token.clone(),
            passphrase: self.passphrase.clone(),
            basic_user: if self.basic { self.basic_user.trim().to_owned() } else { String::new() },
            basic_password: if self.basic { self.basic_password.clone() } else { String::new() },
        }
    }

    fn next(&mut self, back: bool) {
        let order: Vec<Field> = [Field::Url, Field::Token, Field::Passphrase].into_iter().chain(self.basic.then_some([Field::BasicUser, Field::BasicPassword]).into_iter().flatten()).collect();
        let at = self.field.and_then(|f| order.iter().position(|o| *o == f)).unwrap_or(0);
        self.field = Some(order[if back { (at + order.len() - 1) % order.len() } else { (at + 1) % order.len() }]);
    }
}

/// Sync, Upload or Download.
#[derive(Debug)]
struct Run {
    operation: Operation,
    configured: bool,
    /// What the preview panel shows; `None` before the first check.
    panel: Option<Status>,
    /// Conflicts found by a confirmed sync.
    checked_at: Option<i64>,
    confirm: bool,
    upload_preview: Option<self_cloud::UploadPreview>,
    /// Groups the user opened or closed, by position.
    toggled: HashSet<usize>,
}

impl Run {
    fn checked(&mut self, status: Status, at: i64) {
        self.confirm = (self.operation == Operation::Sync || self.upload_preview.is_some()) && !(self.operation == Operation::Download && matches!(status, Status::Checked(Preview::Empty))) && matches!(&status, Status::Checked(preview) if *preview != Preview::Unconfigured);
        self.panel = Some(status);
        self.checked_at = Some(at);
    }

    fn finished(&mut self, result: &Result<String, String>) -> Option<Out> {
        self.toggled.clear();
        match result {
            Ok(text) => {
                self.panel = Some(Status::Checked(Preview::Synced));
                Some(Out::Success(text.clone()))
            }
            Err(error) if self_cloud::is_credential_error(error) => {
                self.panel = Some(Status::Error { message: error.clone(), credentials: true });
                self.confirm = false;
                None
            }
            Err(error) => {
                self.confirm = self.operation == Operation::Sync;
                Some(Out::Error(error.clone()))
            }
        }
    }
}

#[derive(Debug)]
enum Body {
    Config(ConfigForm),
    Run(Run),
}

#[derive(Debug)]
pub struct CloudDialog {
    body: Body,
    out: Option<Out>,
    busy: bool,
}

/// Own-cloud state of the main window.
#[derive(Default)]
pub struct CloudState {
    dialog: Option<CloudDialog>,
    pub header: Header,
    /// One cloud operation at a time, like the legacy queue.
    running: bool,
    started: bool,
    /// Session log backup: one run at a time; stopped for an old server
    /// until restart, paused for an hour after a credential error (as legacy).
    logs_running: bool,
    logs_unsupported: bool,
    logs_paused_until: Option<std::time::Instant>,
}

/// Dark hover text for the header buttons.
pub(crate) struct Tooltip(pub String);

impl Render for Tooltip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().font_family(theme::UI_FONT).px_2().py_1().rounded_md().bg(rgb(0x000000)).text_xs().text_color(rgb(0xffffff)).child(self.0.clone())
    }
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

fn clock(at: i64) -> String {
    use chrono::TimeZone;
    chrono::Local.timestamp_opt(at, 0).single().map(|t| t.format("%H:%M:%S").to_string()).unwrap_or_default()
}

fn configured(vault: &Vault) -> bool {
    vault.cloud.as_ref().is_some_and(|c| c.validate().is_ok())
}

/// Takes the synced copy unless the vault was edited while the cloud worked
/// on it; then the old merge base stays and the next sync carries both the
/// edit and what came from the cloud.
fn adopt(live: &mut Vault, started: &Vault, mut synced: Vault) -> bool {
    let mut before = Vault { history: Vec::new(), ..started.clone() };
    let current = Vault { history: Vec::new(), ..live.clone() };
    AppSettings::from_vault(live).apply(&mut before);
    let edited = current != before;
    if edited || !live.history.iter().filter(|entry| entry.log.is_some())
        .eq(started.history.iter().filter(|entry| entry.log.is_some())) {
        return false;
    }
    let mut ids = synced.history.iter().filter(|entry| entry.log.is_some()).map(|entry| entry.id).collect::<HashSet<_>>();
    let mut next = ids.iter().copied().chain(live.history.iter().map(|entry| entry.id)).max().unwrap_or(0);
    synced.history.retain(|entry| entry.log.is_some());
    for mut entry in live.history.iter().filter(|entry| entry.log.is_none()).cloned() {
        if !ids.insert(entry.id) {
            next += 1;
            entry.id = next;
        }
        synced.history.push(entry);
    }
    synced.history.sort_by_key(|entry| std::cmp::Reverse((entry.connected_at, entry.id)));
    AppSettings::from_vault(live).apply(&mut synced);
    *live = synced;
    true
}

fn button(id: &str, label: &str, primary: bool, disabled: bool) -> Stateful<Div> {
    div()
        .id(SharedString::from(id.to_owned()))
        .min_h(px(32.))
        .px(px(12.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(12.))
        .border_1()
        .border_color(rgb(if primary { theme::ACCENT } else { BORDER }))
        .bg(rgb(if primary { theme::ACCENT } else { theme::SURFACE_ACTIVE }))
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(if primary { theme::ON_ACCENT } else { theme::TEXT }))
        .when(!disabled, |d| d.surface_feedback(if primary { theme::ACCENT } else { theme::SURFACE_ACTIVE }))
        .when(disabled, |d| d.opacity(0.45))
        .child(label.to_owned())
}

fn notice(text: &str) -> Div {
    div().px(px(12.)).py(px(10.)).rounded(px(12.)).border_1().border_color(rgb(BORDER)).bg(rgb(PANEL)).text_xs().text_color(rgb(theme::TEXT)).child(text.to_owned())
}

fn muted(text: impl Into<SharedString>) -> Div {
    div().mt(px(8.)).text_xs().text_color(rgb(theme::TEXT_MUTED)).child(text.into())
}

impl Shell {
    /// `None` opens the settings, as the legacy `open()` without an operation.
    pub fn open_cloud(&mut self, operation: Option<Operation>, window: &mut Window, cx: &mut Context<Self>) {
        text_input::reset(cx);
        if self.cloud.dialog.is_some() || self.vault.cloud.as_ref().is_some_and(|c| c.disabled) {
            return;
        }
        let body = match operation {
            None => Body::Config(ConfigForm::from_vault(&self.vault)),
            Some(operation) => Body::Run(Run { operation, configured: configured(&self.vault), panel: None, checked_at: None, confirm: false, upload_preview: None, toggled: HashSet::new() }),
        };
        let checking = matches!(&body, Body::Run(run) if run.configured);
        let out = match &body {
            Body::Run(run) if !run.configured => Some(Out::Working(tr("Сначала сохраните адрес сервера, токен и пароль в настройках своего облака.").into())),
            Body::Run(_) => Some(Out::Working(tr("Проверяю изменения в облаке и на устройстве…").into())),
            Body::Config(_) => None,
        };
        self.cloud.dialog = Some(CloudDialog { body, out, busy: checking });
        window.focus(&self.cloud_focus);
        if checking {
            self.check_cloud(SyncSource::Manual, cx);
        }
        cx.notify();
    }

    fn close_cloud(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.cloud.dialog.as_ref().is_some_and(|d| d.busy) {
            return;
        }
        self.cloud.dialog = None;
        window.focus(&self.root_focus);
        cx.notify();
    }

    /// Starts the background check and the hourly sync, once per window.
    pub fn start_cloud(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.cloud.started, true) {
            return;
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(1800)).await;
            loop {
                let alive = this.update(cx, |shell, cx| {
                    if !shell.cloud.header.paused() {
                        shell.check_cloud(SyncSource::Background, cx);
                    }
                });
                if alive.is_err() {
                    break;
                }
                cx.background_executor().timer(POLL_INTERVAL).await;
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(log_backup::FIRST_RUN).await;
            loop {
                if this.update(cx, |shell, cx| shell.backup_logs(cx)).is_err() {
                    break;
                }
                cx.background_executor().timer(log_backup::INTERVAL).await;
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(AUTO_SYNC_FIRST).await;
            loop {
                let alive = this.update(cx, |shell, cx| shell.auto_sync(cx));
                if alive.is_err() {
                    break;
                }
                cx.background_executor().timer(AUTO_SYNC_INTERVAL).await;
            }
        })
        .detach();
    }

    /// A session ended: its log is complete, back it up shortly.
    pub fn backup_logs_soon(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(log_backup::AFTER_SESSION).await;
            let _ = this.update(cx, |shell, cx| shell.backup_logs(cx));
        })
        .detach();
    }

    /// Silent: it never touches the sync status or the header badges. It
    /// follows the hourly auto-sync switch, as the legacy backup does.
    fn backup_logs(&mut self, cx: &mut Context<Self>) {
        if self.main_window.is_none() { return; }
        let state = &self.cloud;
        if state.dialog.as_ref().is_some_and(|d| d.busy && matches!(d.body, Body::Config(_)))
            || state.running || state.logs_running || state.logs_unsupported || state.logs_paused_until.is_some_and(|t| std::time::Instant::now() < t) {
            return;
        }
        let Some(cloud) = self.vault.cloud.as_ref().filter(|c| c.auto_sync).and_then(|c| c.client_for(SyncSource::Background).ok()) else { return };
        let history = self.vault.history.clone();
        if history.iter().all(|e| e.log.is_none()) {
            return;
        }
        self.cloud.logs_running = true;
        let logs_dir = self.logs_dir.clone();
        let task = cx.background_spawn(async move { log_backup::backup(&cloud, &logs_dir, &history) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |shell, _| {
                shell.cloud.logs_running = false;
                match result {
                    Ok(outcome) => shell.cloud.logs_unsupported = outcome.unsupported,
                    Err(message) => {
                        if self_cloud::is_credential_error(&message) {
                            shell.cloud.logs_paused_until = Some(std::time::Instant::now() + log_backup::INTERVAL);
                        }
                        let message = shell.vault.cloud.as_ref().map_or(message.clone(), |c| c.redact(&message));
                        eprintln!("[Termian] Session log backup failed: {}", message.chars().take(240).collect::<String>());
                    }
                }
            });
        })
        .detach();
    }

    pub(super) fn cloud_toggle_busy(&self) -> bool {
        self.cloud.logs_running || self.log_read_pending || self.cloud.dialog.is_some()
            || self.cloud.running && self.cloud.header.status != Status::Checking
    }

    pub fn log_sync_busy(&self) -> bool {
        self.cloud.running || self.cloud.logs_running
    }

    pub fn set_log_cleanup_busy(&mut self, busy: bool) {
        self.cloud.logs_running = busy;
    }

    /// Hourly merge sync.
    fn auto_sync(&mut self, cx: &mut Context<Self>) {
        if self.main_window.is_none() { return; }
        let enabled = self.vault.cloud.as_ref().is_some_and(|c| c.auto_sync) && configured(&self.vault);
        if !enabled || self.cloud.header.paused() || self.cloud.running || self.cloud.logs_running || self.cloud.dialog.is_some() {
            return;
        }
        self.run_cloud(Operation::Sync, None, SyncSource::Background, cx);
    }

    pub fn check_cloud(&mut self, source: SyncSource, cx: &mut Context<Self>) {
        if self.main_window.is_none() { return; }
        if self.cloud.running || (source == SyncSource::Background && self.cloud.dialog.is_some()) {
            return;
        }
        if !configured(&self.vault) {
            self.cloud.header.set(Status::Checked(Preview::Unconfigured));
            return;
        }
        self.cloud.running = true;
        self.cloud.header.set(Status::Checking);
        let vault = self.vault.clone();
        let vaults = self.vaults.clone();
        let task = cx.background_spawn(async move { vaults.checked_preview(vault, source) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |shell, cx| {
                shell.cloud.running = false;
                if !configured(&shell.vault) {
                    cx.notify();
                    return;
                }
                let (status, ticket) = match result {
                    Ok((preview, ticket)) => (Status::Checked(preview), ticket),
                    Err(message) => (Status::Error { credentials: self_cloud::is_credential_error(&message), message }, None),
                };
                shell.cloud.header.set(status.clone());
                if let Some(CloudDialog { body: Body::Run(run), out, busy }) = &mut shell.cloud.dialog {
                    if source == SyncSource::Background {
                        shell.check_cloud(SyncSource::Manual, cx);
                        return;
                    }
                    run.upload_preview = ticket;
                    run.checked(status, now());
                    *out = if run.operation != Operation::Sync && !run.confirm && matches!(run.panel, Some(Status::Checked(_))) {
                        Some(Out::Error(tr("Нет проверенной ревизии для этой операции.").into()))
                    } else { None };
                    *busy = false;
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Runs a confirmed operation on a copy of the vault and adopts the result.
    fn run_cloud(&mut self, operation: Operation, ticket: Option<self_cloud::UploadPreview>, source: SyncSource, cx: &mut Context<Self>) {
        if self.cloud.running {
            return;
        }
        self.cloud.running = true;
        if operation == Operation::Sync {
            self.cloud.header.set(Status::Syncing);
        }
        let started = self.vault.clone();
        let mut vault = started.clone();
        let mut vaults = self.vaults.clone();
        let backups = self.store.cloud_backups();
        let logs_dir = self.logs_dir.clone();
        let active = self.workspaces.values().flat_map(|workspace| workspace.panes.values().filter_map(|pane| pane.history))
            .filter(|id| self.vault.history.iter().any(|entry| entry.id == *id && entry.disconnected_at.is_none())).collect();
        let task = cx.background_spawn(async move {
            let result = match operation {
                Operation::Sync => vaults.sync_all_for(&mut vault, &active, source),
                Operation::Upload => ticket.ok_or_else(|| tr("Сначала проверьте изменения.").to_string()).and_then(|t| {
                    vaults.sync_catalog()?;
                    let notice = self_cloud::prepare_logs(&mut vault, &logs_dir, &active);
                    vaults.with_vpn(&mut vault, |v| self_cloud::upload_checked(v, t))
                        .map(|message| match notice { Some(notice) => format!("{message}. {notice}"), None => message })
                }),
                Operation::Download => ticket.ok_or_else(|| tr("Сначала проверьте изменения.").to_string()).and_then(|t| {
                    vaults.with_vpn(&mut vault, |v| self_cloud::download_checked(v, &backups, t))
                }),
            };
            (vaults, vault, result)
        });
        cx.spawn(async move |this, cx| {
            let (vaults, vault, result) = task.await;
            let _ = this.update(cx, |shell, cx| {
                shell.cloud.running = false;
                shell.vaults = vaults;
                let mut result = result;
                if result.is_ok() {
                    let mut candidate = shell.vault.clone();
                    if !adopt(&mut candidate, &started, vault) {
                        result = Err(tr("Конфигурация изменилась во время операции. Проверьте изменения и повторите.").into());
                    } else if let Err(error) = shell.store.save(&candidate) {
                        result = Err(termian_native::ui_format!("Could not save the operation result to the Vault: {error}", "Не удалось сохранить результат операции в Vault: {error}", error = error));
                    } else {
                        shell.vault = candidate;
                    }
                }
                match &result {
                    Ok(_) => {
                        shell.cloud.header.synced_at = Some(now());
                        shell.cloud.header.set(Status::Checked(Preview::Synced));
                    }
                    Err(message) => {
                        shell.cloud.header.set(Status::Error { credentials: self_cloud::is_credential_error(message), message: message.clone() });
                    }
                }
                if let Some(CloudDialog { body: Body::Run(run), out, busy }) = &mut shell.cloud.dialog {
                    if source == SyncSource::Background {
                        shell.check_cloud(SyncSource::Manual, cx);
                        return;
                    }
                    *out = run.finished(&result);
                    *busy = false;
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn confirm_cloud(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = &mut self.cloud.dialog else { return };
        let Body::Run(run) = &mut dialog.body else { return };
        if self.cloud.running || dialog.busy || !run.confirm {
            return;
        }
        if self.cloud.logs_running {
            dialog.out = Some(Out::Error(tr("Дождитесь отправки логов и повторите.").into()));
            cx.notify();
            return;
        }
        let operation = run.operation;
        run.confirm = false;
        dialog.busy = true;
        dialog.out = Some(Out::Working(tr("Выполняется…").into()));
        let ticket = run.upload_preview.take();
        self.run_cloud(operation, ticket, SyncSource::Manual, cx);
        cx.notify();
    }

    fn save_cloud_config(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(CloudDialog { body: Body::Config(form), out, busy }) = &mut self.cloud.dialog else { return };
        if *busy { return; }
        if self.cloud.running || self.cloud.logs_running {
            *out = Some(Out::Error(tr("Дождитесь завершения операции с облаком и повторите.").into()));
            cx.notify();
            return;
        }
        let candidate = form.missing().map_or_else(|| self_cloud::candidate_config(&self.vault, form.changes()), |error| Err(error.into()));
        let mut candidate = match candidate {
            Ok(candidate) => candidate,
            Err(error) => {
                *out = Some(Out::Error(error));
                cx.notify();
                return;
            }
        };
        candidate.auto_sync = form.auto_sync;
        let rotating = self.vault.cloud.as_ref().is_some_and(|saved| {
            saved.passphrase != candidate.passphrase
                && termian_native::sync::server_key(&saved.url) == termian_native::sync::server_key(&candidate.url)
        });
        if !rotating {
            self.commit_cloud_config(candidate, false, cx);
            return;
        }
        *busy = true;
        self.cloud.running = true;
        let confirm = window.prompt(gpui::PromptLevel::Warning, tr("Проверить пароль шифрования?"),
            Some(tr("Если на сервере есть снимок, Termian попробует открыть его этим паролем перед сохранением.")),
            &[tr("Проверить и сохранить"), tr("Отмена")], cx);
        cx.spawn(async move |this, cx| {
            let result = if confirm.await == Ok(0) {
                let config = candidate.clone();
                Some(cx.background_executor().spawn(async move { self_cloud::verify_cloud_password(&config) }).await)
            } else {
                None
            };
            let _ = this.update(cx, |shell, cx| {
                shell.cloud.running = false;
                if let Some(dialog) = &mut shell.cloud.dialog {
                    dialog.busy = false;
                    if let Some(Err(error)) = &result {
                        dialog.out = Some(Out::Error(error.clone()));
                    }
                }
                if matches!(result, Some(Ok(()))) {
                    shell.commit_cloud_config(candidate, true, cx);
                }
                cx.notify();
            });
        }).detach();
        cx.notify();
    }

    fn commit_cloud_config(&mut self, candidate: termian_native::cloud::CloudConfig, rotated: bool, cx: &mut Context<Self>) {
        let Some(CloudDialog { body: Body::Config(form), out, .. }) = &mut self.cloud.dialog else { return };
        if let Err(error) = self.vaults.set_cloud(&mut self.vault, candidate) {
            *out = Some(Out::Error(error));
            cx.notify();
            return;
        }
        form.load(&self.vault);
        *out = Some(Out::Success(if rotated { tr("Новый пароль сохранён. Следующие отправки будут зашифрованы им.") } else { tr("Настройки сохранены") }.into()));
        if rotated {
            self.cloud.logs_paused_until = None;
        }
        self.cloud.header.reset();
        self.check_cloud(SyncSource::Manual, cx);
        cx.notify();
    }

    pub(crate) fn cloud_keyboard_scope(&self) -> Option<&FocusHandle> {
        self.cloud.dialog.as_ref().map(|_| &self.cloud_focus)
    }

    fn cloud_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let Some(dialog) = &mut self.cloud.dialog else { return };
        let keystroke = &event.keystroke;
        if let Body::Config(form) = &mut dialog.body {
            if form.vpn_open {
                if keystroke.key == "escape" || keystroke.key == "tab" {
                    form.vpn_open = false;
                    cx.notify();
                }
                if keystroke.key != "tab" {
                    return;
                }
            }
        }
        if keystroke.key == "escape" {
            self.close_cloud(window, cx);
            return;
        }
        if dialog.busy {
            return;
        }
        if let Body::Config(form) = &mut dialog.body {
            let mods = keystroke.modifiers;
            if self.cloud_focus.is_focused(window) && keystroke.key == "tab" && !mods.alt && !mods.control && !mods.platform {
                let last = Some(if form.basic { Field::BasicPassword } else { Field::Passphrase });
                if !(if mods.shift { form.field == Some(Field::Url) } else { form.field == last }) {
                    form.next(mods.shift);
                    cx.notify();
                    return;
                }
            }
        }
        if super::keyboard::tab(event, window, cx, Some(&self.cloud_focus)) || !self.cloud_focus.is_focused(window) {
            return;
        }
        match &mut dialog.body {
            Body::Config(form) => {
                let field = form.field;
                let mode = if matches!(field, Some(Field::Token | Field::Passphrase | Field::BasicPassword)) { Mode::Secret } else { Mode::Line };
                let value = field.and_then(|f| form.value(f));
                match text_input::edit(("cloud", field), value, keystroke, mode, cx) {
                    Key::Enter => self.save_cloud_config(window, cx),
                    Key::Edited => cx.notify(),
                    _ => {}
                }
            }
            Body::Run(_) => {
                if keystroke.key == "enter" {
                    self.confirm_cloud(cx);
                }
            }
        }
    }

    pub fn render_cloud_button(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !configured(&self.vault) { return None; }
        let header = &self.cloud.header;
        let title = header.sync_title(clock);
        let sync_icon = svg().path(icon("cloud_sync")).size(px(18.)).text_color(rgb(super::hosts::icon_color("cloud_sync")));
        Some(div().id("cloud-sync").relative().size(px(30.)).flex().items_center().justify_center().rounded_md()
            .icon_feedback()
            .tooltip(move |_, cx| cx.new(|_| Tooltip(title.clone())).into())
            .child(if header.syncing() {
                sync_icon.with_animation(
                    "cloud-syncing",
                    gpui::Animation::new(Duration::from_secs(1)).repeat(),
                    |icon, delta| icon.with_transformation(gpui::Transformation::rotate(gpui::percentage(delta))),
                ).into_any_element()
            } else {
                sync_icon.into_any_element()
            })
            .children(header.sync_badge().map(|(mark, tone)| {
                div().absolute().top(px(-2.)).right(px(-2.)).size(px(13.)).rounded_full().bg(rgb(tone)).flex().items_center().justify_center().text_size(px(9.)).font_weight(FontWeight::BOLD).text_color(rgb(BADGE_TEXT)).child(mark)
            }))
            .on_click(cx.listener(|shell, _, window, cx| shell.open_cloud(Some(Operation::Sync), window, cx)))
            .into_any_element())
    }

    fn cloud_input(&self, field: Field, label: &str, value: &str, secret: bool, placeholder: &str, hint: Option<&str>, enabled: bool, cx: &mut Context<Self>) -> Div {
        let Some(CloudDialog { body: Body::Config(form), busy, .. }) = &self.cloud.dialog else { return div() };
        let focused = form.field == Some(field) && !form.vpn_open && enabled && !busy;
        let key = ("cloud", Some(field));
        let mode = if secret { Mode::Secret } else { Mode::Line };
        let input = div()
            .id(SharedString::from(format!("cloud-field-{field:?}")))
            .w_full().min_w_0().h(px(36.)).px(px(11.)).flex_none().flex().items_center().rounded(px(12.)).border_1()
            .border_color(rgb(if focused { theme::ACCENT } else { BORDER }))
            .bg(rgb(theme::SURFACE_ACTIVE)).text_size(px(13.)).font_weight(FontWeight::NORMAL)
            .when(!enabled || *busy, |d| d.opacity(0.5))
            .child(text_input::text(key, value, placeholder, focused, mode, cx));
        let input = if enabled && !busy {
            text_input::field(input, key, mode, move |shell, window, _| {
                if let Some(CloudDialog { body: Body::Config(form), .. }) = &mut shell.cloud.dialog {
                    form.field = Some(field);
                }
                window.focus(&shell.cloud_focus);
            }, cx)
        } else {
            input
        };
        div().flex().flex_col().gap(px(7.)).text_xs().font_weight(FontWeight::MEDIUM)
            .text_color(rgb(theme::TEXT)).child(label.to_owned()).child(input)
            .children(hint.map(|hint| div().text_size(px(11.)).font_weight(FontWeight::NORMAL).text_color(rgb(theme::TEXT_MUTED)).child(hint.to_owned())))
    }

    fn sync_mode_picker(&self, source: SyncSource, selected: SyncMode, disabled: bool, cx: &mut Context<Self>) -> Div {
        let (id, label) = match source {
            SyncSource::Background => ("cloud-background", tr("Automatic sync")),
            SyncSource::Manual => ("cloud-manual", tr("Manual sync")),
        };
        let buttons = [(SyncMode::Auto, tr("Auto")), (SyncMode::Direct, tr("Directly")), (SyncMode::Vpn, tr("VPN"))];
        div().flex().flex_wrap().items_center().justify_between().gap_2().text_xs()
            .child(label)
            .child(div().flex().gap_1().children(buttons.into_iter().map(|(mode, text)| {
                button(&format!("{id}-{mode:?}"), text, selected == mode, disabled)
                    .when(!disabled && selected != mode, |d| d.on_click(cx.listener(move |shell, _, _, cx| {
                        shell.select_sync_mode(source, mode, cx);
                    })))
            })))
    }

    fn select_sync_mode(&mut self, source: SyncSource, mode: SyncMode, cx: &mut Context<Self>) {
        let Some(dialog) = &mut self.cloud.dialog else { return };
        if dialog.busy { return; }
        match &mut dialog.body {
            Body::Config(form) => {
                match source {
                    SyncSource::Background => form.routes.background = mode,
                    SyncSource::Manual => form.routes.manual = mode,
                }
                form.vpn_open = mode != SyncMode::Direct && form.vpn.is_none();
                dialog.out = None;
            }
            Body::Run(run) => {
                if self.cloud.running || self.cloud.logs_running {
                    dialog.out = Some(Out::Error(tr("Дождитесь завершения операции с облаком и повторите.").into()));
                    cx.notify();
                    return;
                }
                let Some(mut config) = self.vault.cloud.clone() else { return };
                if mode != SyncMode::Direct && config.vpn.is_none() {
                    let mut form = ConfigForm::from_vault(&self.vault);
                    form.routes.manual = mode;
                    form.vpn_open = true;
                    dialog.body = Body::Config(form);
                    dialog.out = Some(Out::Working(tr("Select a VPN tunnel on this device.").into()));
                    cx.notify();
                    return;
                }
                config.routes = Some(SyncRoutes { manual: mode, ..config.routes() });
                if let Err(message) = self.vaults.set_cloud(&mut self.vault, config) {
                    dialog.out = Some(Out::Error(message));
                    cx.notify();
                    return;
                }
                run.confirm = false;
                run.panel = None;
                run.upload_preview = None;
                run.toggled.clear();
                dialog.busy = true;
                dialog.out = Some(Out::Working(tr("Проверяю изменения в облаке и на устройстве…").into()));
                self.cloud.header.reset();
                self.check_cloud(SyncSource::Manual, cx);
            }
        }
        cx.notify();
    }

    fn cloud_vpn(&self, form: &ConfigForm, disabled: bool, cx: &mut Context<Self>) -> Div {
        let options = super::vpn::choices(tr("None"));
        let selected = options.iter().find(|(id, _)| *id == form.vpn)
            .map(|(_, label)| label.as_str()).unwrap_or_else(|| tr("Select a VPN tunnel on this device."));
        let field = div().id("cloud-vpn").h(px(36.)).px_3().flex().items_center().gap_2()
            .rounded(px(12.)).bg(rgb(theme::SURFACE_ACTIVE)).text_size(px(13.))
            .child(super::hosts::colored_icon("privacy_lock", 14.))
            .child(div().flex_1().min_w_0().truncate().child(selected.to_owned()))
            .child(super::hosts::colored_icon("caret_down", 10.))
            .when(disabled, |d| d.opacity(0.5))
            .when(!disabled, |d| d.surface_feedback(theme::SURFACE_ACTIVE).on_click(cx.listener(|shell, _, window, cx| {
                if let Some(CloudDialog { body: Body::Config(form), .. }) = &mut shell.cloud.dialog {
                    form.vpn_open = !form.vpn_open;
                    window.focus(&shell.cloud_focus);
                    cx.notify();
                }
            })));
        let menu = (form.vpn_open && !disabled).then(|| {
            super::host_settings::list("cloud-vpn-list")
                .when(options.len() == 1, |d| d.child(muted(tr("Create a tunnel in VPN first."))))
                .children(options.into_iter().map(|(id, label)| {
                    super::host_settings::choice(format!("cloud-vpn-{id:?}"), &label, None, id == form.vpn)
                        .on_click(cx.listener(move |shell, _, _, cx| {
                            if let Some(CloudDialog { body: Body::Config(form), out, .. }) = &mut shell.cloud.dialog {
                                form.vpn = id;
                                form.vpn_open = false;
                                *out = None;
                                cx.notify();
                            }
                        }))
                }))
        });
        div().flex().flex_col().gap(px(7.)).text_xs().text_color(rgb(theme::TEXT))
            .child(tr("VPN tunnel"))
            .child(super::dialog::dropdown(field, menu, cx, |shell, _| {
                if let Some(CloudDialog { body: Body::Config(form), .. }) = &mut shell.cloud.dialog {
                    form.vpn_open = false;
                }
            }))
    }

    fn render_cloud_config(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(CloudDialog { body: Body::Config(form), busy, .. }) = &self.cloud.dialog else { return vec![] };
        let token_hint = if form.has_token { tr("Токен сохранён. Поле — только для замены.") } else { tr("Токен ещё не сохранён.") };
        let passphrase_hint = if form.has_passphrase { tr(SAVED_SECRET) } else { tr("Если снимок зашифрован пустым паролем, оставьте поле пустым.") };
        let basic_hint = form.has_basic_password.then_some(tr(SAVED_SECRET));
        let basic = form.basic;
        let disabled = *busy;
        vec![
            self.cloud_input(Field::Url, tr("Адрес сервера"), &form.url, false, "https://cloud.example/v1/snapshot", None, true, cx).into_any_element(),
            div().flex().flex_col().gap_2()
                .child(self.cloud_vpn(form, disabled, cx))
                .child(self.sync_mode_picker(SyncSource::Background, form.routes.background, disabled, cx))
                .child(self.sync_mode_picker(SyncSource::Manual, form.routes.manual, disabled, cx))
                .child(muted(tr("Auto tries a direct connection first. If the server is unreachable, it uses the selected VPN tunnel.")))
                .child(super::dialog::checkbox("cloud-auto-sync", tr(AUTO_SYNC), form.auto_sync)
                    .text_xs()
                    .when(!disabled, |d| d.on_click(cx.listener(|shell, _, _, cx| {
                        if let Some(CloudDialog { body: Body::Config(form), .. }) = &mut shell.cloud.dialog {
                            form.auto_sync = !form.auto_sync;
                            cx.notify();
                        }
                    }))))
                .into_any_element(),
            self.cloud_input(Field::Token, tr("Токен доступа"), &form.token, true, tr("Введите токен сервера"), Some(token_hint), true, cx).into_any_element(),
            self.cloud_input(Field::Passphrase, tr("Пароль шифрования"), &form.passphrase, true, tr("Пароль снимка"), Some(passphrase_hint), true, cx).into_any_element(),
            div()
                .p(px(12.))
                .flex()
                .flex_col()
                .gap(px(12.))
                .rounded(px(12.))
                .border_1()
                .border_color(rgb(theme::INPUT))
                .child(div().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(rgb(theme::TEXT)).child(tr("HTTP Basic auth")))
                .child(
                    super::dialog::checkbox("cloud-basic", tr("Сервер за прокси с Basic auth"), basic).text_xs().on_click(cx.listener(move |shell, _, _, cx| {
                        if disabled {
                            return;
                        }
                        if let Some(CloudDialog { body: Body::Config(form), .. }) = &mut shell.cloud.dialog {
                            form.basic = !form.basic;
                            if !form.basic && matches!(form.field, Some(Field::BasicUser | Field::BasicPassword)) {
                                form.field = Some(Field::Url);
                            }
                        }
                        cx.notify();
                    })),
                )
                .child(self.cloud_input(Field::BasicUser, tr("Логин"), &form.basic_user, false, "", None, basic, cx))
                .child(self.cloud_input(Field::BasicPassword, tr("Пароль"), &form.basic_password, true, "", basic_hint, basic, cx))
                .into_any_element(),
            div().text_xs().text_color(rgb(theme::TEXT_MUTED)).child(tr(HELP)).into_any_element(),
        ]
    }

    fn render_cloud_panel(&self, run: &Run, cx: &mut Context<Self>) -> Option<Div> {
        let status = run.panel.as_ref()?;
        let (headline, tone) = match status {
            Status::Checking => (tr("Проверяю изменения…"), theme::TEXT),
            Status::Syncing => (tr("Синхронизация…"), theme::TEXT),
            Status::Error { .. } => (tr("Не удалось проверить состояние синхронизации"), ERROR_TONE),
            Status::Checked(preview) => (
                tr(preview.headline()),
                match preview {
                    Preview::Synced => self_cloud::TONE_OK,
                    Preview::Conflicts(_) => ERROR_TONE,
                    Preview::Changes(_) => match preview.counts() {
                        (_, 0) => UPLOAD_TONE,
                        (0, _) => DOWNLOAD_TONE,
                        _ => ERROR_TONE,
                    },
                    _ => theme::TEXT,
                },
            ),
        };
        let mut panel = div()
            .id("cloud-preview")
            .p(px(12.))
            .max_h(px(330.))
            .overflow_y_scroll()
            .rounded(px(14.))
            .border_1()
            .border_color(rgb(BORDER))
            .bg(rgb(PANEL))
            .text_xs()
            .text_color(rgb(theme::TEXT))
            .child(div().text_size(px(13.)).font_weight(FontWeight::BOLD).text_color(rgb(tone)).child(headline));
        if let (Operation::Sync, Status::Checked(Preview::Conflicts(conflicts))) = (run.operation, status) {
            let message = if conflicts.iter().any(|conflict| conflict.credentials_conflict) {
                termian_native::sync::CREDENTIAL_CONFLICT
            } else {
                "Синхронизация разрешит конфликты автоматически. Если запись изменена на обеих сторонах, сохранится версия из облака. Если запись изменена на одной стороне и удалена на другой, сохранится изменённая версия."
            };
            panel = panel.child(muted(tr(message)));
        }
        if let Status::Error { message, credentials } = status {
            panel = panel.child(muted(tr(message).to_owned()));
            if *credentials {
                panel = panel.child(muted(tr("Автоматическая проверка приостановлена, чтобы не продлевать блокировку. Исправьте токен или пароль в настройках своего облака.")));
            }
        }
        if let Status::Checked(preview) = status {
            let groups = preview.groups();
            if !groups.is_empty() {
                panel = panel.child(div().mt(px(12.)).text_size(px(11.)).text_color(rgb(theme::TEXT_MUTED)).child(self_cloud::overview(&groups)));
                let cards = groups.into_iter().enumerate().map(|(index, group)| {
                    let open = (group.total <= 8) != run.toggled.contains(&index);
                    let tone = match group.direction {
                        "На устройстве" => UPLOAD_TONE,
                        "В облаке" => DOWNLOAD_TONE,
                        _ => ERROR_TONE,
                    };
                    let title = group.title();
                    let contents = group.categories.into_iter().map(|category| {
                        let label = if category.records.len() > 1 { format!("{} ×{}", category.label, category.records.len()) } else { category.label.to_owned() };
                        let with_details = category.records.iter().any(|(_, detail)| !detail.is_empty());
                        let names: AnyElement = if with_details {
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(5.))
                                .children(category.records.into_iter().map(|(name, detail)| {
                                    div().child(format!("«{name}»")).when(!detail.is_empty(), |d| d.child(div().mt(px(2.)).text_size(px(11.)).text_color(rgb(theme::TEXT_MUTED)).child(detail)))
                                }))
                                .into_any_element()
                        } else {
                            div().child(category.records.iter().map(|(name, _)| format!("«{name}»")).collect::<Vec<_>>().join(", ")).into_any_element()
                        };
                        div().flex().gap(px(8.)).child(div().w(px(150.)).flex_none().text_size(px(11.)).text_color(rgb(theme::TEXT_MUTED)).child(label)).child(div().flex_1().min_w_0().child(names))
                    });
                    div()
                        .rounded(px(16.))
                        .border_1()
                        .border_color(rgb(BORDER))
                        .bg(rgb(GROUP))
                        .child(
                            div()
                                .id(SharedString::from(format!("cloud-group-{index}")))
                                .menu_feedback(false)
                                .min_h(px(37.))
                                .px(px(11.))
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(div().font_weight(FontWeight::SEMIBOLD).text_color(rgb(tone)).child(title))
                                .child(div().flex_1())
                                .child(div().text_size(px(11.)).text_color(rgb(theme::TEXT_MUTED)).child(tr(group.direction)))
                                .child(svg().path(icon("caret_down")).size(px(10.)).text_color(rgb(theme::TEXT_MUTED)).when(open, |s| s.with_transformation(gpui::Transformation::rotate(gpui::percentage(0.5)))))
                                .on_click(cx.listener(move |shell, _, _, cx| {
                                    if let Some(CloudDialog { body: Body::Run(run), .. }) = &mut shell.cloud.dialog {
                                        if !run.toggled.remove(&index) {
                                            run.toggled.insert(index);
                                        }
                                    }
                                    cx.notify();
                                })),
                        )
                        .when(open, |d| d.child(div().px(px(11.)).pt(px(10.)).pb(px(11.)).flex().flex_col().gap(px(8.)).border_t_1().border_color(rgb(BORDER)).children(contents)))
                });
                panel = panel.child(div().mt(px(8.)).mb(px(4.)).flex().flex_col().gap(px(8.)).children(cards));
            }
        }
        if let Some(at) = run.checked_at {
            panel = panel.child(div().mt(px(8.)).opacity(0.7).child(termian_native::ui_format!("Checked: {}", "Проверено: {}", clock(at))));
        }
        Some(div().child(panel))
    }

    pub fn render_cloud(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let dialog = self.cloud.dialog.as_ref()?;
        let busy = dialog.busy;
        let (title, fields, actions): (&str, Vec<AnyElement>, Vec<AnyElement>) = match &dialog.body {
            Body::Config(_) => (
                tr("Своё облако"),
                self.render_cloud_config(cx),
                vec![button("cloud-save", tr("Сохранить настройки"), true, busy)
                    .on_click(cx.listener(|shell, _, window, cx| shell.save_cloud_config(window, cx))).into_any_element()],
            ),
            Body::Run(run) => {
                let mut fields = Vec::new();
                if let Some(config) = self.vault.cloud.as_ref().filter(|_| run.configured) {
                    fields.push(self.sync_mode_picker(SyncSource::Manual, config.routes().manual, busy, cx).into_any_element());
                }
                fields.extend(self.render_cloud_panel(run, cx).into_iter().map(IntoElement::into_any_element));
                if run.panel.is_some() {
                    fields.push(notice(run.operation.warning()).into_any_element());
                }
                let mut actions = Vec::new();
                let credentials = matches!(run.panel, Some(Status::Error { credentials: true, .. }));
                if !run.configured || credentials {
                    actions.push(
                        button("cloud-configure", tr("Настроить своё облако"), true, busy)
                            .on_click(cx.listener(|shell, _, window, cx| {
                                shell.close_cloud(window, cx);
                                shell.open_cloud(None, window, cx);
                            }))
                            .into_any_element(),
                    );
                }
                if run.configured && !credentials && !run.confirm && !busy && matches!(dialog.out, Some(Out::Error(_))) {
                    actions.push(button("cloud-recheck", tr("Проверить снова"), true, false).on_click(cx.listener(|shell, _, _, cx| shell.check_cloud(SyncSource::Manual, cx))).into_any_element());
                }
                if run.confirm {
                    actions.push(button("cloud-confirm", run.operation.confirm(), true, busy).on_click(cx.listener(|shell, _, _, cx| shell.confirm_cloud(cx))).into_any_element());
                }
                (run.operation.title(), fields, actions)
            }
        };
        let out = dialog.out.clone().map(|out| {
            let (text, tone) = match out {
                Out::Working(text) => (text, theme::TEXT_MUTED),
                Out::Success(text) => (text, self_cloud::TONE_OK),
                Out::Error(text) => (text, ERROR_TONE),
            };
            div().text_xs().text_color(rgb(tone)).child(tr(&text).to_owned())
        });
        let height = window.viewport_size().height;
        let padding = px(24.).min(height / 8.);
        let card_height = (height - padding * 2.).min(px(760.));
        let card = div()
            .id("cloud-dialog")
            .w(px(520.))
            .max_w_full()
            .max_h(card_height)
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .rounded(px(26.))
            .border_1()
            .border_color(rgb(BORDER))
            .bg(rgb(theme::BACKGROUND))
            .shadow_lg()
            .text_color(rgb(theme::TEXT))
            .track_focus(&self.cloud_focus)
            .tab_group()
            .on_key_down(cx.listener(|shell, event, window, cx| shell.cloud_key(event, window, cx)))
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex_none()
                    .px(px(16.))
                    .pt(px(16.))
                    .pb(px(18.))
                    .flex()
                    .items_start()
                    .gap(px(16.))
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .items_center()
                            .gap(px(12.))
                            .child(div().size(px(38.)).flex_none().rounded(px(14.)).bg(rgb(theme::SURFACE_ACTIVE)).flex().items_center().justify_center().child(super::hosts::colored_icon("upload", 22.)))
                            .child(div().text_size(px(17.)).font_weight(FontWeight::SEMIBOLD).child(title.to_owned())),
                    )
                    .child(
                        div()
                            .id("cloud-close-x")
                            .size(px(28.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .when(!busy, |d| d.icon_feedback())
                            .when(busy, |d| d.opacity(0.45))
                            .child(svg().path(icon("close")).size(px(14.)).text_color(rgb(theme::TEXT_MUTED)))
                            .on_click(cx.listener(|shell, _, window, cx| shell.close_cloud(window, cx))),
                    ),
            )
            .child(div().flex_none().px(px(16.)).pb(px(12.)).flex().flex_col().gap(px(16.)).children(fields).children(out))
            .child(
                div()
                    .flex_none()
                    .px(px(16.))
                    .py(px(16.))
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .border_t_1()
                    .border_color(rgb(BORDER))
                    .child(
                        div()
                            .id("cloud-close")
                            .min_h(px(32.))
                            .px(px(12.))
                            .flex()
                            .items_center()
                            .rounded(px(12.))
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(theme::TEXT_MUTED))
                            .when(busy, |d| d.opacity(0.45))
                            .when(!busy, |d| d.icon_feedback())
                            .child(tr("Закрыть"))
                            .on_click(cx.listener(|shell, _, window, cx| shell.close_cloud(window, cx))),
                    )
                    .child(div().flex().flex_wrap().gap(px(8.)).children(actions)),
            );
        Some(
            div()
                .id("cloud-backdrop")
                .absolute()
                .inset_0()
                .occlude()
                .p(padding)
                .flex()
                .items_center()
                .justify_center()
                .child(super::motion::scrim(0x0000008a))
                .on_click(cx.listener(|shell, _, window, cx| shell.close_cloud(window, cx)))
                .child(super::motion::modal(card)),
        )
    }
}

/// Changes on both sides, the legacy `conflict` headline.
#[cfg(test)]
mod tests {
    use super::*;
    use termian_native::cloud::CloudConfig;

    fn run(operation: Operation) -> Run {
        Run { operation, configured: true, panel: None, checked_at: None, confirm: false, upload_preview: None, toggled: HashSet::new() }
    }

    #[test]
    fn the_settings_form_never_shows_saved_secrets() {
        let vault = Vault {
            cloud: Some(CloudConfig { url: "https://sync.example".into(), token: "secret-token".into(), passphrase: "a long passphrase".into(), basic_user: "me".into(), basic_password: "pw".into(), auto_sync: true, vpn: Some(uuid::Uuid::new_v4()), ..Default::default() }),
            ..Vault::default()
        };
        let mut form = ConfigForm::from_vault(&vault);
        assert_eq!((form.url.as_str(), form.token.as_str(), form.passphrase.as_str(), form.basic_password.as_str()), ("https://sync.example", "", "", ""));
        assert!(form.has_token && form.has_passphrase && form.has_basic_password && form.basic);
        assert_eq!(form.missing(), None, "saved secrets satisfy the required fields");
        let saved = vault.cloud.as_ref().unwrap();
        assert_eq!(form.routes, SyncRoutes { manual: SyncMode::Vpn, background: SyncMode::Vpn });
        form.routes.manual = SyncMode::Direct;
        form.routes.background = SyncMode::Auto;
        let candidate = self_cloud::candidate_config(&vault, form.changes()).unwrap();
        assert_eq!(candidate, CloudConfig { routes: Some(form.routes), ..saved.clone() });
        form.vpn = None;
        assert!(self_cloud::candidate_config(&vault, form.changes()).is_err());
        form.routes.background = SyncMode::Direct;
        let direct = self_cloud::candidate_config(&vault, form.changes()).unwrap();
        assert_eq!(direct, CloudConfig { vpn: None, routes: Some(form.routes), ..saved.clone() });
        form.passphrase = "short".into();
        assert_eq!(form.missing(), None);
        form.passphrase.clear();
        form.basic = false;
        assert_eq!(form.changes().basic_user, "", "turning Basic auth off clears it");
        assert!(form.value(Field::BasicUser).is_none(), "disabled fields take no input");
        let mut fresh = ConfigForm::from_vault(&Vault::default());
        fresh.url = "https://sync.example".into();
        assert_eq!(fresh.missing(), Some("Enter the access token"));
    }

    #[test]
    fn tab_moves_through_the_enabled_fields() {
        let mut form = ConfigForm { field: Some(Field::Passphrase), ..ConfigForm::default() };
        form.next(false);
        assert_eq!(form.field, Some(Field::Url));
        form.basic = true;
        form.next(true);
        assert_eq!(form.field, Some(Field::BasicPassword));
    }

    #[test]
    fn conflicting_preview_can_run_without_choosing_a_side() {
        let mut run = run(Operation::Sync);
        run.checked(Status::Checked(Preview::Conflicts(vec![])), 0);
        assert!(run.confirm);
        run.checked(Status::Error { credentials: true, message: String::new() }, 1);
        assert!(!run.confirm);
        assert_eq!(run.finished(&Ok("Готово".into())), Some(Out::Success("Готово".into())));
        assert_eq!(run.panel, Some(Status::Checked(Preview::Synced)));
        assert_eq!(run.finished(&Err("сбой".into())), Some(Out::Error("сбой".into())));
        assert!(run.confirm);
        let wrong = termian_native::cloud::WRONG_PASSPHRASE.to_owned();
        assert_eq!(run.finished(&Err(wrong.clone())), None);
        assert!(!run.confirm);
        assert_eq!(run.panel, Some(Status::Error { message: wrong, credentials: true }));
    }

    #[test]
    fn adopting_a_synced_copy_keeps_live_history_and_edits() {
        use termian_native::updater::{Interval, Mode, Schedule};

        let started = Vault::default();
        let schedule = Schedule { mode: Mode::Manual, interval: Interval::TwelveHours };
        let mut live = Vault {
            history: vec![termian_native::vault::HistoryEntry { id: 7, ..Default::default() }],
            update_schedule: schedule,
            ..Vault::default()
        };
        live.terminal.font_size = 22;
        live.terminal.keep_alive = 45;
        let synced = Vault {
            hosts: termian_native::vault::demo().hosts,
            foreign: serde_json::json!({"settings": {"keep_alive_interval": "10"}}),
            ..Vault::default()
        };
        assert!(adopt(&mut live, &started, synced.clone()));
        assert_eq!(live.history[0].id, 7);
        assert_eq!(live.update_schedule, schedule);
        assert_eq!(live.terminal.font_size, 22);
        assert_eq!(live.terminal.keep_alive, 45);
        assert!(!live.hosts.is_empty());
        let mut edited = Vault { groups: termian_native::vault::demo().groups, ..Vault::default() };
        assert!(!adopt(&mut edited, &started, synced), "an edit made meanwhile is never overwritten");
        assert!(edited.hosts.is_empty() && !edited.groups.is_empty());
    }
}
