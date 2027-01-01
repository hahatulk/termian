mod browser;
mod page;
mod chats;
mod commands;
mod message;
mod models;
use models::{Menu, Picker};
mod transcript;
use super::{
    dialog::{self, Kind},
    pointer::PointerFeedback,
    text_input::{self, Mode},
};
use crate::Shell;
use futures::StreamExt;
use crate::ui::appearance::rgb;
use gpui::{div, prelude::*, px, ClipboardItem, Context, Div, KeyDownEvent, Window};
use termian_native::assistant::{CommandIdea, CommandPlan, report::Report, effort_label, Delta, Efforts, ModelList, Progress, Prepared, Purpose, Account, masked_question, suggestion, ChatTurn, FileEdit, Provider, UndoEdit, PROVIDERS};
use termian_native::{language::text as tr, theme};
use std::sync::Arc;
use zeroize::Zeroizing;

fn icon_button(id: &str, name: &str, label: &'static str) -> gpui::Stateful<Div> {
    div().id(gpui::SharedString::from(id.to_owned()))
        .flex_none().size(px(32.)).rounded(px(10.))
        .flex().items_center().justify_center().icon_feedback()
        .tooltip(move |_, cx| cx.new(|_| super::cloud::Tooltip(tr(label).into())).into())
        .child(gpui::svg().path(super::assets::icon(name))
            .size(px(18.))
            .text_color(rgb(theme::TEXT_MUTED)))
}

fn separator() -> Div {
    div().flex_none().h(px(1.)).bg(rgb(theme::INPUT)).my_2().mx_2()
}

fn menu_action(id: &'static str, icon: &str, label: &'static str) -> gpui::Stateful<Div> {
    div().id(id).flex_none().min_h(px(36.)).px_2().py_1()
        .flex().items_center().gap_2().rounded(px(9.)).icon_feedback()
        .child(gpui::svg().path(super::assets::icon(icon)).size(px(16.)).flex_none()
            .text_color(rgb(theme::TEXT_MUTED)))
        .child(div().min_w_0().flex_1().child(tr(label)))
}

fn compact_button(id: &str, label: &str, kind: Kind, disabled: bool) -> gpui::Stateful<Div> {
    dialog::button(id, label, kind, disabled)
        .flex_none().min_h(px(32.)).py_1().text_center()
        .text_size(px(13.)).line_height(px(18.))
}

fn welcome_title() -> Div {
    div().flex_none().flex().items_center().justify_center().gap_2()
        .child(gpui::svg().path(super::assets::icon("assistant"))
            .size(px(22.)).flex_none().text_color(rgb(theme::ACCENT)))
        .child(div().min_w_0().text_center().text_size(px(20.)).line_height(px(27.))
            .font_weight(gpui::FontWeight::EXTRA_BOLD).child(tr("How can I help?")))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Field {
    #[default]
    Url,
    Model,
    Token,
    Question,
    Command,
    RemotePath,
    ChatName,
    ArchiveSearch,
}

impl Field {
    fn mode(self) -> Mode {
        match self {
            Self::Token => Mode::Secret,
            Self::Question => Mode::Multiline,
            _ => Mode::Line,
        }
    }
}

#[derive(Default)]
pub(super) enum CommandState {
    #[default]
    Idle,
    Active {
        id: uuid::Uuid,
        expected: String,
        interrupted: bool,
    },
    PromptReturned,
}

impl CommandState {
    pub(super) fn active_id(&self) -> Option<uuid::Uuid> {
        match self {
            Self::Active { id, .. } => Some(*id),
            _ => None,
        }
    }

    pub(super) fn exited(&mut self, command: &str) -> Option<uuid::Uuid> {
        if let Self::Active { expected, id, .. } = self {
            if expected.as_str() == command {
                let id = *id;
                *self = Self::Idle;
                return Some(id);
            }
        }
        None
    }

    pub(super) fn prompt(&mut self) {
        if self.active_id().is_some() {
            *self = Self::PromptReturned;
        }
    }
}

enum Request {
    Login,
    Models,
    Message,
    Continue(uuid::Uuid),
}

enum Reply {
    LoggedIn(Account),
    Models(ModelList),
    Answer(ChatTurn, Vec<message::Block>, Vec<CommandIdea>),
}

struct Exchange {
    progress: Option<Progress>,
    turn: Arc<ChatTurn>,
    blocks: Vec<message::Block>,
    question_marks: message::Marks,
    saved: Vec<SavedEdit>,
}

struct Pending {
    id: uuid::Uuid,
    _cancel: tokio::sync::oneshot::Sender<()>,
    question: Option<String>,
    draft: Option<String>,
    progress: Progress,
}

const MAX_FILES: usize = 8;

struct Attachment {
    id: uuid::Uuid,
    path: std::path::PathBuf,
    remote: bool,
    name: String,
    masked: String,
    original: Zeroizing<String>,
}

struct FileTarget {
    path: std::path::PathBuf,
    remote: bool,
}

impl FileTarget {
    fn request(
        &self,
        view: &super::terminal_view::TerminalView,
        save: Option<(String, String)>,
        cx: &gpui::App,
    ) -> gpui::Task<termian_native::editor_file::Reply> {
        use termian_native::editor_file::{self, Access, Request};
        if self.remote {
            let pending = view
                .assistant_ssh()
                .map(|session| session.text_file(self.path.to_string_lossy().into_owned(), save));
            cx.background_spawn(async move {
                let Some(pending) = pending else {
                    return Err(tr("SFTP is not connected.").into());
                };
                pending.await.unwrap_or_else(|_| {
                    Err(tr("Connection closed. Check the file before retrying.").into())
                })
            })
        } else {
            let path = self.path.clone();
            cx.background_spawn(async move {
                editor_file::local(
                    &path,
                    Request {
                        access: Access::User,
                        save,
                    },
                )
            })
        }
    }
}

struct SavedEdit {
    id: uuid::Uuid,
    target: FileTarget,
    undo: Option<UndoEdit>,
}

struct Proposal {
    id: uuid::Uuid,
    target: FileTarget,
    changes: Vec<(usize, FileEdit)>,
    undo: UndoEdit,
    updated: Zeroizing<String>,
}

impl Proposal {
    fn prepare(answer: &str, files: &[Attachment]) -> Result<Vec<Self>, &'static str> {
        FileEdit::parse(answer, files.len())?
            .into_iter()
            .map(|(index, edits)| {
                let file = &files[index];
                let (changes, updated, undo) =
                    FileEdit::apply(edits, &file.original, &file.masked)?;
                Ok(Self {
                    id: uuid::Uuid::new_v4(),
                    target: FileTarget {
                        path: file.path.clone(),
                        remote: file.remote,
                    },
                    changes,
                    undo,
                    updated: Zeroizing::new(updated),
                })
            })
            .collect()
    }
}

#[derive(Default)]
pub(super) struct Assistant {
    provider: Provider,
    account: Option<Account>,
    picker: Option<Picker>,
    model_query: String,
    settings_error: Option<String>,
    base: String,
    model: String,
    models: Option<Vec<String>>,
    efforts: Arc<Efforts>,
    token: Zeroizing<String>,
    login_input: Zeroizing<String>,
    capture: Option<termian_native::assistant::CommandOutput>,
    saving: Option<uuid::Uuid>,
    reading: Option<uuid::Uuid>,
    settings_collapsed: bool,
    effort: Option<&'static str>,
    storage: Option<termian_native::assistant::archive::Archive>,
    chat: Chat,
    others: Vec<Chat>,
    chats_open: bool,
    archive: Option<chats::Page>,
    loading_recent: Option<uuid::Uuid>,
    recent: Option<termian_native::assistant::archive::Entry>,
    archive_query: String,
    rename: Option<String>,
    enabled: bool,
    request: Option<Pending>,
    field: Field,
}

#[derive(Default)]
struct Chat {
    commands: CommandPlan,
    separate_channel: bool,
    commands_generation: u64,
    review_command: Option<uuid::Uuid>,
    review_plan: bool,
    comparison: String,
    number: usize,
    name: String,
    storage: chats::ChatStorage,
    question: String,
    draft_scroll: gpui::ScrollHandle,
    expanded_result: Option<uuid::Uuid>,
    attachments: Vec<Attachment>,
    proposals: Vec<Proposal>,
    remote_path: String,
    files_open: bool,
    files_scroll: gpui::ScrollHandle,
    folder: Option<browser::Folder>,
    transcript: std::cell::OnceCell<gpui::ListState>,
    copied: Option<(String, gpui::Task<()>)>,
    diagnostics: bool,
    confirm_step: Option<usize>,
    sharing: bool,
    share_notice: Option<&'static str>,
    report: Report,
    purpose: Purpose,
    edited_command: Option<(uuid::Uuid, String)>,
    history: Vec<Exchange>,
    restored: bool,
    error: Option<String>,
}
impl Assistant {
    pub(super) fn start_capture(&mut self, state: &CommandState, command: &str) {
        self.capture = match state {
            CommandState::Active { expected, id, .. }
                if expected == command
                    && self.chat.commands.next_step().is_some_and(|step| step.id == *id) =>
            {
                Some(Default::default())
            }
            _ => None,
        };
    }

    pub(super) fn capture(&mut self, bytes: &[u8]) {
        if let Some(output) = &mut self.capture {
            output.append(bytes);
        }
    }

    pub(super) fn stop_capture(&mut self) {
        self.capture = None;
    }

    pub(super) fn record_exit(
        &mut self,
        id: uuid::Uuid,
        command: &str,
        code: Option<i32>,
        cx: &mut Context<super::terminal_view::TerminalView>,
    ) {
        let Some(output) = self.capture.take() else { return };
        if !self.chat.commands.next_step().is_some_and(|step| step.id == id) { return; }
        let preview = output.preview(&self.token);
        self.chat.commands.finish(id, command, code.map(i64::from), &preview, &self.token);
        self.chat.end_edit();
        self.field = Field::Question;
        self.chat.expanded_result = Some(id);
        cx.emit(super::terminal_view::TerminalEvent::AssistantChanged);
    }

    fn message(&self, include_files: bool) -> String {
        let mut text = self.chat.question.clone();
        self.chat.report.append_to(&mut text);
        for (index, file) in self.chat.attachments.iter().enumerate() {
            if include_files {
                text.push_str(&format!("\n\nFile {}: {}\n", index + 1, file.name));
                text.push_str(&file.masked);
            } else {
                text.push_str(&format!("\n{}. {}", index + 1, file.name));
            }
        }
        text
    }

    fn add_files(
        &mut self,
        files: Vec<(std::path::PathBuf, String)>,
        remote: bool,
    ) -> Result<(), String> {
        let mut added = Vec::new();
        let mut total = self
            .chat
            .attachments
            .iter()
            .map(|f| f.original.len())
            .sum::<usize>();
        for (path, text) in files {
            if self
                .chat
                .attachments
                .iter()
                .chain(&added)
                .any(|f| f.path == path && f.remote == remote)
            {
                return Err(tr("This file is already attached.").into());
            }
            total += text.len();
            if total > termian_native::editor_file::LIMIT
                || self.chat.attachments.len() + added.len() >= MAX_FILES
            {
                return Err(tr("Attach up to 8 files totaling at most 1 MiB.").into());
            }
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            added.push(Attachment {
                id: uuid::Uuid::new_v4(),
                name: masked_question(&name, &self.token),
                masked: masked_question(&text, &self.token),
                original: Zeroizing::new(text),
                path,
                remote,
            });
        }
        if remote
            && !self.chat.restored
            && self.chat.question.is_empty()
            && self
                .chat
                .history
                .last()
                .and_then(|turn| suggestion(&turn.turn.answer, "```read_file"))
                .is_some_and(|requested| {
                    added
                        .iter()
                        .any(|f| f.path == std::path::Path::new(requested))
                })
        {
            self.chat.question = tr("Continue using the attached file.").into();
        }
        self.chat.attachments.extend(added);
        self.chat.files_open = false;
        self.field = Field::Question;
        self.chat.follow_latest();
        Ok(())
    }

    fn finish_request(&mut self, completed: bool) -> Option<Progress> {
        let pending = self.request.take()?;
        if !completed {
            if let Some(mut draft) = pending.draft {
                if !self.chat.question.is_empty() {
                    draft.push('\n');
                    draft.push_str(&self.chat.question);
                }
                self.chat.question = draft;
            }
        }
        Some(pending.progress.finish())
    }

    fn clear_chat(&mut self) {
        self.chat = Chat {
            number: self.chat.number,
            question: std::mem::take(&mut self.chat.question),
            ..Default::default()
        };
        self.recent = None;
        self.loading_recent = None;
        self.saving = None;
        self.capture = None;
        self.reading = None;
        self.request = None;
    }

    fn clear_all_chats(&mut self) {
        self.clear_chat();
        self.others.clear();
        self.chat.number = 0;
        self.chat.name.clear();
        self.archive = None;
        self.archive_query.clear();
        self.chats_open = false;
        self.rename = None;
    }

    fn select_provider(&mut self, index: usize, shell: &Shell) {
        let (_, provider, base) = PROVIDERS[index];
        if self.provider == provider && !self.base.is_empty() {
            return;
        }
        self.set_provider(provider, base.to_owned());
        match Account::load(&shell.store, shell.vaults.selected(), provider) {
            Ok(account) => self.account = account,
            Err(error) => self.chat.error = Some(error),
        }
    }

    fn set_base(&mut self, base: String) {
        self.set_provider(self.provider, base);
    }

    fn set_provider(&mut self, provider: Provider, base: String) {
        if self.provider != provider || self.base != base {
            self.clear_all_chats();
            self.account = None;
            self.token = Default::default();
            self.login_input = Default::default();
            self.effort = None;
            self.model.clear();
            self.models = None;
            self.efforts = Arc::default();
            self.provider = provider;
            self.base = base;
        }
    }
}

impl Shell {
    pub(super) fn assistant_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let Some(view) = self.assistant_view(cx) else {
            return;
        };
        let id = view.entity_id();
        let a = &view.read(cx).assistant;
        if !a.enabled {
            return;
        }
        if a.chat.sharing || a.chat.diagnostics
            || !a.settings_collapsed && a.picker.is_none() && matches!(a.field, Field::Question | Field::Command | Field::RemotePath)
        {
            cx.stop_propagation();
            return;
        }
        let field = a.field;
        if a.chats_open {
            if a.rename.is_none() && !a.searching_archive() {
                cx.stop_propagation();
                return;
            }
            if event.keystroke.key == "enter" {
                if a.searching_archive() {
                    self.open_first_match(cx);
                } else {
                    view.update(cx, |v, cx| v.assistant.save_name(cx));
                }
                cx.stop_propagation();
                cx.notify();
                return;
            }
        }
        if a.picker.is_some() && view.update(cx, |v, _| v.assistant.picker_key(event, self)) {
            cx.stop_propagation();
            cx.notify();
            return;
        }
        let a = &view.read(cx).assistant;
        if event.keystroke.key == "enter" && !a.settings_collapsed && a.picker.is_none()
            && matches!(field, Field::Token | Field::Url) && a.configured()
        {
            cx.stop_propagation();
            if !event.is_held { self.open_picker(Menu::Model, cx); }
            return;
        }
        if event.keystroke.key == "enter" && field == Field::Token && a.provider.subscription() {
            cx.stop_propagation();
            self.request_assistant(Request::Login, cx);
            return;
        }
        if field == Field::RemotePath && a.chat.files_open && event.keystroke.key == "enter" {
            cx.stop_propagation();
            if !event.is_held { self.attach_file(true, cx); }
            return;
        }
        if field == Field::Question && a.settings_collapsed
            && event.keystroke.key == "enter"
            && !event.keystroke.modifiers.shift
        {
            cx.stop_propagation();
            if !event.is_held {
                self.request_assistant(Request::Message, cx);
            }
            return;
        }
        let mut value = Zeroizing::new(match field {
            Field::ChatName => a.rename.clone().unwrap_or_default(),
            Field::ArchiveSearch => a.archive_query.clone(),
            Field::Url => a.base.clone(),
            Field::Model => a.model_query.clone(),
            Field::Token if a.provider.subscription() => a.login_input.to_string(),
            Field::Token => a.token.to_string(),
            Field::RemotePath => a.chat.remote_path.clone(),
            Field::Question => a.chat.question.clone(),
            Field::Command => a.chat.edited_command.as_ref().map(|(_, c)| c.clone()).unwrap_or_default(),
        });
        let scroll = a.chat.draft_scroll.clone();
        if field == Field::Question && matches!(event.keystroke.key.as_str(), "pageup" | "pagedown") {
            let mut offset = scroll.offset();
            offset.y += px(if event.keystroke.key == "pageup" { 80. } else { -80. });
            scroll.set_offset(offset);
            cx.stop_propagation();
            cx.notify();
            return;
        }
        let result = text_input::edit(
            ("assistant", id, a.chat.number, field),
            Some(&mut value),
            &event.keystroke,
            field.mode(),
            cx,
        );
        if field == Field::Question && (matches!(result, dialog::Key::Edited)
            || matches!(event.keystroke.key.as_str(), "left" | "right" | "up" | "down" | "home" | "end")) {
            text_input::reveal_cursor(&value, &scroll, cx);
        }
        if matches!(result, dialog::Key::Edited) {
            view.update(cx, |view, _| {
                let a = &mut view.assistant;
                match field {
                    Field::ChatName => a.rename = Some(std::mem::take(&mut *value)),
                    Field::ArchiveSearch => a.archive_query = std::mem::take(&mut *value),
                    Field::Url => a.set_base(std::mem::take(&mut *value)),
                    Field::RemotePath => a.chat.remote_path = std::mem::take(&mut *value),
                    Field::Model => {
                        a.model_query = std::mem::take(&mut *value);
                        a.show_picker(Menu::Model);
                    }
                    Field::Token if a.provider.subscription() => {
                        a.request = None;
                        a.login_input = value;
                    }
                    Field::Token => {
                        if a.request.is_some() || !a.chat.restored
                            || a.others.iter().any(|chat| !chat.restored && !chat.history.is_empty())
                        {
                            a.clear_all_chats();
                        }
                        a.models = None;
                        a.token = value;
                    }
                    Field::Question => a.chat.question = std::mem::take(&mut *value),
                    Field::Command => if let Some((_, command)) = &mut a.chat.edited_command {
                        *command = std::mem::take(&mut *value);
                        a.chat.review_command=None;
                    },
                }
            });
            if field == Field::ArchiveSearch {
                self.search_archive(cx);
            }
        }
        if !matches!(result, dialog::Key::Ignored) {
            cx.stop_propagation();
        }
        cx.notify();
    }

    fn attach_file(&mut self, remote: bool, cx: &mut Context<Self>) {
        use termian_native::editor_file::{self, Access, Request};
        let Some(view) = self.assistant_view(cx) else {
            return;
        };
        let v = view.read(cx);
        let a = &v.assistant;
        if !a.enabled || a.request.is_some() || a.reading.is_some() {
            return;
        }
        let remaining = MAX_FILES - a.chat.attachments.len();
        let path = a.chat.remote_path.clone();
        let server = if remote {
            let Some(session) = v.assistant_ssh() else {
                return;
            };
            if !path.starts_with('/') || path.chars().any(char::is_control) {
                return;
            }
            Some(session.text_file(path.clone(), None))
        } else {
            None
        };
        let picker = (!remote).then(|| {
            cx.prompt_for_paths(gpui::PathPromptOptions {
                files: true,
                directories: false,
                multiple: true,
                prompt: Some(tr("Attach file").into()),
            })
        });
        let id = uuid::Uuid::new_v4();
        view.update(cx, |v, _| {
            v.assistant.reading = Some(id);
            v.assistant.chat.error = None;
        });
        let view = view.downgrade();
        cx.spawn(async move |this, cx| {
            let result = if let Some(read) = server {
                read.await
                    .unwrap_or_else(|_| Err(tr("SFTP is not connected.").into()))
                    .map(|text| text.map(|text| vec![(std::path::PathBuf::from(path), text)]))
            } else if let Some(picker) = picker {
                match picker.await {
                    Ok(Ok(Some(paths))) if !paths.is_empty() => {
                        cx.background_executor()
                            .spawn(async move {
                                if paths.len() > remaining {
                                    return Err(
                                        tr("Attach up to 8 files totaling at most 1 MiB.").into()
                                    );
                                }
                                let mut files = Vec::new();
                                for path in paths {
                                    let Some(text) = editor_file::local(
                                        &path,
                                        Request {
                                            access: Access::User,
                                            save: None,
                                        },
                                    )?
                                    else {
                                        return Ok(None);
                                    };
                                    files.push((path, text));
                                }
                                Ok(Some(files))
                            })
                            .await
                    }
                    _ => Ok(None),
                }
            } else {
                Ok(None)
            };
            let _ = this.update(cx, |_, cx| {
                let _ = view.update(cx, |v, _| {
                    let a = &mut v.assistant;
                    if a.reading != Some(id) {
                        return;
                    }
                    a.reading = None;
                    match result {
                        Ok(Some(files)) => a.chat.error = a.add_files(files, remote).err(),
                        Err(e) => a.chat.error = Some(e),
                        Ok(None) => {}
                    }
                });
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn save_proposal(&mut self, id: uuid::Uuid, cx: &mut Context<Self>) {
        let Some(view) = self.assistant_view(cx) else {
            return;
        };
        let v = view.read(cx);
        let a = &v.assistant;
        if !a.enabled || a.request.is_some() || a.saving.is_some() {
            return;
        }
        let task = if let Some(edit) = a.chat.proposals.iter().find(|p| p.id == id) {
            let save = (
                edit.undo.original_digest().to_owned(),
                edit.updated.to_string(),
            );
            edit.target.request(v, Some(save), cx)
        } else if let Some(edit) = a
            .chat
            .history
            .iter()
            .flat_map(|e| &e.saved)
            .find(|e| e.id == id && e.undo.is_some())
        {
            edit.target.request(v, None, cx)
        } else {
            return;
        };
        view.update(cx, |v, _| {
            v.assistant.saving = Some(id);
            v.assistant.chat.error = None;
        });
        let view = view.downgrade();
        cx.spawn(async move |this, cx| {
            let result = match task.await {
                Ok(Some(current)) => {
                    let Ok(Some(write)) = view.update(cx, |v, cx| {
                        if v.assistant.saving != Some(id) {
                            return None;
                        }
                        let edit = v
                            .assistant
                            .chat
                            .history
                            .iter()
                            .flat_map(|e| &e.saved)
                            .find(|e| e.id == id)?;
                        Some(
                            edit.undo
                                .as_ref()?
                                .restore(current)
                                .map(|save| edit.target.request(v, Some(save), cx)),
                        )
                    }) else {
                        return;
                    };
                    match write {
                        Ok(task) => task.await,
                        Err(error) => Err(error),
                    }
                }
                result => result,
            };
            let _ = this.update(cx, |_, cx| {
                let _ = view.update(cx, |v, _| {
                    let a = &mut v.assistant;
                    if a.saving != Some(id) {
                        return;
                    }
                    a.saving = None;
                    match result {
                        Ok(_) => {
                            if let Some(index) = a.chat.proposals.iter().position(|p| p.id == id) {
                                let edit = a.chat.proposals.remove(index);
                                if let Some(exchange) = a.chat.history.last_mut() {
                                    exchange.saved.push(SavedEdit {
                                        id: uuid::Uuid::new_v4(),
                                        target: edit.target,
                                        undo: Some(edit.undo),
                                    });
                                }
                            } else if let Some(edit) = a
                                .chat
                                .history
                                .iter_mut()
                                .flat_map(|e| &mut e.saved)
                                .find(|e| e.id == id)
                            {
                                edit.undo = None;
                            }
                        }
                        Err(e) => a.chat.error = Some(e),
                    }
                });
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn open_assistant_cli(
        &mut self,
        label: &str,
        executable: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let settings = self.vault.terminal.clone();
        let mut command = portable_pty::CommandBuilder::new(executable);
        if let Some(home) = dirs::home_dir() {
            command.cwd(home);
        }
        command.env("TERM", settings.emulation());
        command.env_remove("SSH_AUTH_SOCK");
        let session = termian_native::session::local_command(command, 80, 24).map_err(|_| {
            format!("{}: {executable}", tr("Could not start the CLI. Check your PATH"))
        })?;
        let view =
            cx.new(|cx| super::terminal_view::TerminalView::new(session, &settings, window, cx));
        self.add_terminal(
            label.to_owned(),
            view,
            None,
            super::workspace::Origin::None,
            cx,
        );
        Ok(())
    }

    fn request_assistant(&mut self, action: Request, cx: &mut Context<Self>) {
        let Some(view) = self.assistant_view(cx) else {
            return;
        };
        let a = &view.read(cx).assistant;
        let settings = matches!(action, Request::Models | Request::Login);
        if view.read(cx).assistant_command.active_id().is_some() { return; }
        if !a.enabled || a.saving.is_some() || a.request.is_some() || !settings && a.reading.is_some() {
            return;
        }
        if matches!(action, Request::Message) && a.chat.question.trim().is_empty() {
            return;
        }
        if !settings && (!a.configured() || a.model.is_empty()) {
            self.open_picker(Menu::Model, cx);
            return;
        }
        if a.base.trim().is_empty()
            || matches!(action, Request::Models) && a.provider.subscription() && a.account.is_none()
        {
            return;
        }
        let login = if matches!(action, Request::Login) {
            if let Some(account) = &a.account {
                if let Err(error) = account.logout() {
                    view.update(cx, |v, _| v.assistant.chat.error = Some(error));
                    cx.notify();
                    return;
                }
                view.update(cx, |v, _| {
                    v.assistant.clear_all_chats();
                    v.assistant.account = None;
                    v.assistant.field = Field::Question;
                    v.assistant.models = None;
                });
                cx.notify();
                return;
            }
            match termian_native::assistant::Login::begin(a.provider, &a.login_input) {
                Ok((url, login)) => {
                    if let Some(url) = url {
                        cx.open_url(&url);
                    }
                    if login.is_none() { return; }
                    login
                }
                Err(error) => {
                    view.update(cx, |v, _| v.assistant.chat.error = Some(error));
                    cx.notify();
                    return;
                }
            }
        } else {
            None
        };
        let a = &view.read(cx).assistant;
        let continuing = matches!(action, Request::Continue(_));
        let message = match action {
            Request::Models | Request::Login => None,
            Request::Message => Some(a.message(true)),
            Request::Continue(id) => {
                if !a.chat.history.last().is_some_and(|t| t.turn.id == id) {
                    return;
                }
                let Some(log) = a.chat.commands.log() else { return };
                Some(log)
            }
        };
        let attachment_summary = if continuing {
            Some(format!("{} · {}", tr("Command log"), a.chat.commands.selected()))
        } else {
            (!settings && !a.chat.attachments.is_empty())
                .then(|| masked_question(&a.message(false), &a.token))
        };
        let question = attachment_summary.clone()
            .or_else(|| message.as_ref().map(|message| masked_question(message, &a.token)));
        let chat = message.map(|text| (a.chat.snapshot(), text));
        let purpose = a.chat.purpose;
        let terminal = self.active_terminal().is_some();
        let separate_channel = purpose == Purpose::Commands && view.read(cx).assistant_ssh().is_some();
        let model = a.model.clone();
        let efforts = a.efforts.clone();
        let effort = a.effort.filter(|level| efforts.levels(a.provider, &model).contains(level));
        let provider = a.provider;
        let base = a.base.clone();
        let key = a.token.clone();
        let account = a.account.clone();
        let store = self.store.clone();
        let vault = self.vaults.selected();
        let id = uuid::Uuid::new_v4();
        let (cancel, stopped) = tokio::sync::oneshot::channel();
        view.update(cx, |view, _| {
            view.assistant.request = Some(Pending {
                id,
                _cancel: cancel,
                question,
                draft: matches!(action, Request::Message).then(|| std::mem::take(&mut view.assistant.chat.question)),
                progress: Progress::new(effort.map(|level| effort_label(Some(level)))),
            });
            view.assistant.chat.error = None;
            if !settings {
                view.assistant.settings_collapsed = true;
                view.assistant.chat.files_open = false;
                view.assistant.field = Field::Question;
                view.assistant.chat.commands_generation = view.generation;
                view.assistant.chat.end_edit();
                view.assistant.picker = None;
                view.assistant.chat.follow_latest();
            }
        });
        let view = view.downgrade();
        if !settings {
            let timer_view = view.clone();
            cx.spawn(async move |this, cx| {
                loop {
                    gpui::Timer::after(std::time::Duration::from_secs(1)).await;
                    let waiting = timer_view.read_with(cx, |v, _| {
                        v.assistant.request.as_ref().is_some_and(|p| p.id == id && p.progress.partial.is_empty())
                    });
                    if !waiting.unwrap_or(false) || this.update(cx, |_, cx| cx.notify()).is_err() {
                        break;
                    }
                }
            }).detach();
        }
        let (tx, rx) = futures::channel::mpsc::unbounded::<Delta>();
        let request = cx.background_spawn(async move {
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()
                .map_err(|_| tr("Could not reach the model server").to_owned())?;
            runtime.block_on(async {
                tokio::select! {
                    biased;
                    _ = stopped => Ok(None),
                    result = async {
                        if let Some(login) = login {
                            return login.finish(&store, vault).await.map(Reply::LoggedIn);
                        }
                        let prepared = if let Some((turns, text)) = chat {
                            let history: Vec<_> = turns.collect();
                            Some(Prepared::new(provider, &base, &model, &key, &history, &text, purpose)?
                                .with_effort(&efforts, effort))
                        } else {
                            None
                        };
                        let key = match account {
                            Some(account) => account.access().await?,
                            None => key,
                        };
                        match prepared {
                            Some(prepared) => {
                                let question = prepared.question().to_owned();
                                let answer = termian_native::assistant::ask(prepared, &key, |delta| {
                                    let _ = tx.unbounded_send(delta);
                                }).await?;
                                let commands = if terminal && !answer.lines().any(|line| line == "```edit_file") {
                                    CommandIdea::parse(&answer)
                                } else {
                                    Vec::new()
                                };
                                let blocks = message::parse(&answer);
                                Ok(Reply::Answer(ChatTurn { id, question, answer, attachment_summary, exit_code: None }, blocks, commands))
                            }
                            None => termian_native::assistant::list_models(provider, &base, &key).await.map(Reply::Models),
                        }
                    } => result.map(Some),
                }
            })
        });
        cx.spawn(async move |this, cx| {
            let mut chunks = rx.ready_chunks(128);
            while let Some(parts) = chunks.next().await {
                let live = this
                    .update(cx, |_, cx| {
                        let updated = view
                            .update(cx, |v, _| {
                                let a = &mut v.assistant;
                                let Some(pending) = a.request.as_mut().filter(|r| r.id == id)
                                else {
                                    return false;
                                };
                                for part in parts {
                                    pending.progress.push(part);
                                }
                                true
                            })
                            .unwrap_or(false);
                        if updated {
                            cx.notify();
                        }
                        updated
                    })
                    .unwrap_or(false);
                if !live {
                    return;
                }
            }
            let result = request.await;
            let _ = this.update(cx, |shell, cx| {
                let mut load_models = false;
                let _ = view.update(cx, |view, cx| {
                    let a = &mut view.assistant;
                    if a.request.as_ref().map(|r| r.id) != Some(id) {
                        return;
                    }
                    let progress = a.finish_request(matches!(result, Ok(Some(_))));
                    match result {
                        Ok(Some(Reply::Answer(turn, blocks, commands))) => {
                            let answer = &turn.answer;
                            a.chat.proposals = match Proposal::prepare(
                                answer,
                                if continuing { &[] } else { &a.chat.attachments },
                            ) {
                                Ok(proposal) => proposal,
                                Err(e) => {
                                    a.chat.error = Some(e.into());
                                    Vec::new()
                                }
                            };
                            a.chat.commands.replace(commands, continuing);
                            a.chat.separate_channel = separate_channel;
                            a.chat.expanded_result = None;
                            a.chat.restored = false;
                            a.recent = None;
                            a.loading_recent = None;
                            a.chat.history.push(Exchange {
                                progress,
                                blocks,
                                question_marks: Vec::new(),
                                saved: Vec::new(),
                                turn: Arc::new(turn),
                            });
                            if !continuing {
                                a.chat.attachments.clear();
                            }
                            a.autosave(cx);
                        }
                        Ok(Some(Reply::LoggedIn(account))) => {
                            load_models = true;
                            a.account = Some(account);
                            a.login_input = Default::default();
                            a.show_picker(Menu::Model);
                        }
                        Ok(Some(Reply::Models(models))) => {
                            a.efforts = Arc::new(models.efforts);
                            a.models = Some(models.ids);
                            a.effort = a.effort.filter(|level| a.efforts.levels(a.provider, &a.model).contains(level));
                            if a.menu() == Some(Menu::Model) {
                                a.show_picker(Menu::Model);
                            }
                        }
                        Ok(None) => {}
                        Err(error) => a.chat.error = Some(error),
                    }
                });
                if load_models && shell.assistant_view(cx).is_some_and(|active| active.entity_id() == view.entity_id()) {
                    shell.request_assistant(Request::Models, cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn assistant_input(
        &self,
        view: &gpui::Entity<super::terminal_view::TerminalView>,
        field: Field,
        label: &'static str,
        value: &str,
        window: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let a = &view.read(cx).assistant;
        let key = ("assistant", view.entity_id(), a.chat.number, field);
        let focused = a.field == field && self.panel_focus.is_focused(window);
        let question = field == Field::Question;
        let search = matches!(field, Field::Model | Field::ArchiveSearch);
        let hint = if question { tr("Ask a question…") } else if search { tr(label) } else { "" };
        let text = text_input::text(key, value, hint, focused, field.mode(), cx);
        let input = if question {
            text.id(label).w_full().min_h(px(44.)).max_h(px(132.)).px_2()
                .text_size(px(14.)).line_height(px(22.))
                .overflow_y_scroll().track_scroll(&a.chat.draft_scroll)
        } else {
            div().id(label).flex().h(px(36.)).items_center().gap_2()
                .when(search, |d| d.child(gpui::svg().path(super::assets::icon("search"))
                    .size(px(15.)).flex_none().text_color(rgb(theme::TEXT_MUTED))))
                .child(text).px_2().rounded(px(10.)).bg(rgb(theme::INPUT))
                .border_1().border_color(rgb(if focused { theme::TEXT_MUTED } else { theme::INPUT }))
        };
        div().flex_none().flex().flex_col().gap_1()
            .when(!question && !search, |d| d.child(div().text_xs().text_color(rgb(theme::TEXT_MUTED)).child(tr(label))))
            .child(text_input::field(
                input,
                key,
                field.mode(),
                move |shell, window, cx| {
                    if let Some(view) = shell.assistant_view(cx) {
                        view.update(cx, |v, _| {
                            if field != Field::Model { v.assistant.close_picker(); }
                            v.assistant.field = field;
                            if field == Field::Question {
                                v.assistant.chat.files_open = false;
                            }
                        });
                        window.focus(&shell.panel_focus);
                    }
                },
                cx,
            ))
    }

    pub(super) fn render_assistant(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let chrome = theme::Chrome {
            panel: theme::BACKGROUND,
            input: theme::INPUT,
            tab: theme::SURFACE,
            tab_active: theme::SURFACE_ACTIVE,
            ..self.panel_colors(cx)
        };
        let mut body = div()
            .id("assistant-panel")
            .p(px(2.))
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_2()
            .text_color(rgb(theme::TEXT));
        let Some(view) = self.assistant_view(cx) else {
            return div().child(body);
        };
        let a = &view.read(cx).assistant;
        let target = view.clone();
        let generation = view.read(cx).generation;
        let has_terminal = self.active_terminal().is_some();
        let enabled = a.enabled;
        let consent = compact_button(
                "assistant-consent",
                tr(if enabled {
                    "Disable assistant"
                } else {
                    "Enable assistant for this session"
                }),
                if enabled { Kind::Text } else { Kind::Accent },
                false,
            )
            .on_click(cx.listener(move |shell, _, window, cx| {
                if shell.assistant_view(cx).as_ref() != Some(&target) { return; }
                let activated = target.update(cx, |v, _| {
                    if v.generation != generation || v.assistant.enabled != enabled {
                        return false;
                    }
                    let draft=std::mem::take(&mut v.assistant.chat.question);
                    v.assistant = Assistant {
                        enabled: !enabled,
                        settings_collapsed: true,
                        ..Default::default()
                    };
                    if !enabled {
                        v.assistant.chat.question=draft;
                        v.assistant.storage = Some(shell.chat_archive(v.serial_path.as_deref()));
                        v.assistant.restore_selection(shell);
                        if v.assistant_ssh().is_some() { v.assistant.chat.purpose = Purpose::Diagnostics; }
                        window.focus(&shell.panel_focus);
                    }
                    !enabled
                });
                if activated {
                    shell.recent_chat(&target, cx);
                }
                cx.notify();
            }));
        let mut controls = div()
            .flex_none()
            .flex()
            .flex_col()
            .gap_1()
            .text_color(rgb(theme::TEXT));
        let command = &view.read(cx).assistant_command;
        match command {
            CommandState::Active {
                id, interrupted, ..
            } => {
                let target = view.clone();
                let id = *id;
                controls = controls
                    .child(div().text_xs().child(tr(if *interrupted {
                        "Ctrl+C sent. Waiting for the shell."
                    } else {
                        "Command sent. Waiting for the shell."
                    })))
                    .child(
                        compact_button(
                            "interrupt-command",
                            tr("Interrupt command"),
                            Kind::Regular,
                            false,
                        )
                        .on_click(cx.listener(move |_, _, _, cx| {
                            target.update(cx, |v, _| v.interrupt_assistant(id));
                            cx.notify();
                        })),
                    );
            }
            CommandState::PromptReturned if enabled => {
                controls = controls.child(
                    div()
                        .text_xs()
                        .child(tr("Shell prompt returned without a matching exit status.")),
                );
            }
            _ => {}
        }
        if !enabled {
            let welcome = div().flex().flex_col().items_center().text_center().gap_3()
                .child(welcome_title())
                .child(div().max_w(px(280.)).text_sm().text_color(rgb(theme::TEXT_MUTED))
                    .child(tr("Terminal output is shared only when you add it to a message.")))
                .child(consent.w_full().min_h(px(40.)).py_2())
                .child(div().max_w(px(280.)).text_xs().text_color(rgb(theme::TEXT_MUTED))
                    .child(tr("Chats are saved on this device. You can turn off autosave in chat history.")))
                .child(controls);
            return div().flex_1().min_h_0().flex().flex_col().items_center().justify_center()
                .child(div().id("assistant-welcome").w_full().max_w(px(344.)).min_h_0()
                    .overflow_y_scroll().p_2().child(welcome));
        }
        if a.chat.sharing { return self.share_page(&view, cx); }
        if a.chat.diagnostics { return self.diagnostics_page(&view, cx); }
        let streaming = a.request.as_ref().is_some_and(|p| p.question.is_some());
        if let Some(request) = a.request.as_ref().filter(|_| !streaming) {
            let id = request.id;
            let target = view.clone();
            controls = controls.child(div().flex().items_center().justify_between()
                .child(div().text_sm().text_color(rgb(theme::TEXT_MUTED)).child(tr("Working…")))
                .child(compact_button("cancel-settings", tr("Cancel request"), Kind::Regular, false)
                    .on_click(cx.listener(move |_, _, _, cx| {
                        target.update(cx, |v, _| {
                            if v.assistant.request.as_ref().is_some_and(|p| p.id == id) {
                                v.assistant.finish_request(false);
                            }
                        });
                        cx.notify();
                    }))));
        }
        let field_input = |field, label, value: &str, cx: &Context<Self>| {
            self.assistant_input(&view, field, label, value, window, cx)
        };
        if a.chats_open {
            let input = if a.searching_archive() {
                Some(field_input(
                    Field::ArchiveSearch,
                    "Search chats and messages",
                    &a.archive_query,
                    cx,
                ))
            } else {
                a.rename
                    .as_ref()
                    .map(|name| field_input(Field::ChatName, "Chat name", name, cx))
            };
            return self.chat_list(a, input, cx);
        }
        if !a.settings_collapsed {
            return self.model_settings(&view, window, consent, controls, cx);
        }
        let remote_files = a.chat.files_open && a.field == Field::RemotePath;
        if a.chat.files_open {
            body = body.track_scroll(&a.chat.files_scroll)
                .flex_initial().max_h(gpui::relative(0.98)).gap_1()
                .occlude().bg(rgb(theme::SURFACE)).shadow_lg().text_size(px(13.5))
                .p(px(6.)).rounded(px(14.)).border_1().border_color(rgb(theme::HOVER));
            if remote_files {
                let valid = a.reading.is_none() && a.chat.remote_path.starts_with('/')
                    && !a.chat.remote_path.chars().any(char::is_control);
                let target = view.clone();
                body = body.child(div().flex_none().flex().gap_1().items_center()
                    .child(icon_button("file-menu-back", "chat_back", "Back")
                        .on_click(cx.listener(move |_, _, _, cx| {
                            target.update(cx, |v, _| {
                                v.assistant.field = Field::Question;
                                v.assistant.chat.files_scroll.set_offset(Default::default());
                            });
                            cx.notify();
                        })))
                    .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(tr("Browse server files"))))
                    .child(div().flex_none().flex().items_end().gap_1().px_1()
                        .child(field_input(Field::RemotePath, "Absolute path on server", &a.chat.remote_path, cx)
                            .flex_1().min_w_0())
                        .child(icon_button("attach-remote", "chat_forward", "Read via SFTP")
                            .when(!valid, |d| d.opacity(0.4))
                            .when(valid, |d| d.on_click(cx.listener(|shell, _, _, cx| shell.attach_file(true, cx))))));
                if let Some(folder) = &a.chat.folder {
                    body = body.child(folder.render(chrome, cx));
                }
            } else {
                body = body.child(menu_action("attach-local", "file", "Choose local files")
                    .on_click(cx.listener(|shell, _, _, cx| shell.attach_file(false, cx))));
                if view.read(cx).assistant_ssh().is_some() {
                    let target = view.clone();
                    body = body
                        .child(menu_action("browse-server", "open_folder", "Browse server files")
                            .when(a.reading.is_some(), |d| d.opacity(0.5))
                            .on_click(cx.listener(|shell, _, _, cx| shell.browse_server(None, cx))))
                        .child(menu_action("path-on-server", "sftp", "Absolute path on server")
                            .on_click(cx.listener(move |_, _, _, cx| {
                                target.update(cx, |v, _| {
                                    v.assistant.field = Field::RemotePath;
                                    v.assistant.chat.files_scroll.set_offset(Default::default());
                                });
                                cx.notify();
                            })));
                }
            }
        }
        let focused = a.field == Field::Question && self.panel_focus.is_focused(window);
        let mut composer = div().relative().flex_none().flex().flex_col().gap_2().p_2()
            .pt_3().rounded(px(18.)).bg(rgb(theme::SURFACE)).border_1()
            .border_color(rgb(if focused { theme::ACCENT } else { theme::INPUT }));
        let has_summary = !a.chat.report.summary().is_empty();
        if has_summary || a.chat.purpose == Purpose::Commands {
            composer = composer.child(div().flex().gap_2().text_xs().text_color(rgb(theme::ACCENT))
                .when(a.chat.purpose == Purpose::Commands, |d| d.child(tr("Commands")))
                .when(has_summary, |d| d.child(tr("Server data"))));
        }
        let target = view.clone();
        if !streaming && !a.chat.attachments.is_empty() {
            let mut list = div()
                .id("attached-files")
                .max_h(px(84.))
                .p(px(2.)).overflow_y_scroll();
            for (index, file) in a.chat.attachments.iter().enumerate() {
                let target = view.clone();
                let file_id = file.id;
                let path = file.path.display().to_string();
                let origin = tr(if file.remote {
                    "Server file"
                } else {
                    "Local file"
                });
                list = list.child(
                    div()
                        .id(("attachment", index))
                        .tooltip(move |_, cx| {
                            cx.new(|_| super::cloud::Tooltip(path.clone().into()))
                                .into()
                        })
                        .flex()
                        .items_center()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(rgb(theme::TEXT_MUTED))
                                        .child(format!("{}. {}", index + 1, origin)),
                                )
                                .child(div().truncate().child(file.name.clone())),
                        )
                        .child(
                            icon_button(&format!("remove-{file_id}"), "chat_close", "Remove")
                            .on_click(cx.listener(
                                move |_, _, _, cx| {
                                    target.update(cx, |v, _| {
                                        if v.generation == generation
                                            && v.assistant.request.is_none()
                                        {
                                            v.assistant
                                                .chat
                                                .attachments
                                                .retain(|f| f.id != file_id);
                                        }
                                    });
                                    cx.notify();
                                },
                            )),
                        ),
                );
            }
            composer = composer.child(list);
        }
        let files_open = a.chat.files_open;
        let attaching_blocked = a.saving.is_some() || streaming || command.active_id().is_some();
        let attach = icon_button("attach-file", if a.chat.files_open { "chat_close" } else { "chat_attach" },
            if a.chat.files_open { "Hide file options" } else { "Attach file" })
            .when(files_open, |d| d.bg(rgb(theme::INPUT)))
            .when(attaching_blocked, |d| d.opacity(0.45))
            .on_click(cx.listener(move |_, _, _, cx| {
                target.update(cx, |v, _| {
                    let a = &mut v.assistant;
                    if !attaching_blocked && v.generation == generation && a.request.is_none() {
                        a.chat.files_open = !files_open;
                        if a.chat.files_open {
                            a.chat.files_scroll.set_offset(Default::default());
                        }
                        a.close_picker();
                    }
                });
                cx.notify();
            }));
        let ready = !a.chat.question.trim().is_empty() && a.reading.is_none()
            && a.request.is_none() && a.saving.is_none() && command.active_id().is_none();
        let button = div().flex_none().size(px(34.)).rounded_full().flex().items_center().justify_center();
        let send = if let Some(request) = a.request.as_ref().filter(|_| streaming) {
            let id = request.id;
            let target = view.clone();
            button.id("stop-message").bg(rgb(theme::TEXT)).surface_feedback(theme::TEXT)
                .tooltip(|_, cx| cx.new(|_| super::cloud::Tooltip(tr("Cancel request").into())).into())
                .child(gpui::svg().path(super::assets::icon("stop")).size(px(20.))
                    .text_color(rgb(theme::BACKGROUND)))
                .on_click(cx.listener(move |_, _, _, cx| {
                    target.update(cx, |v, _| {
                        if v.assistant.request.as_ref().is_some_and(|r| r.id == id) {
                            v.assistant.finish_request(false);
                        }
                    });
                    cx.notify();
                }))
        } else {
            button.id("send-message")
                .tooltip(|_, cx| cx.new(|_| super::cloud::Tooltip(tr("Send message").into())).into())
                .bg(rgb(if ready { theme::ACCENT } else { theme::INPUT }))
                .child(gpui::svg().path(super::assets::icon("arrow_up")).size(px(20.))
                    .text_color(rgb(if ready { theme::ON_ACCENT } else { theme::TEXT_MUTED })))
                .when(ready, |d| d.surface_feedback(theme::ACCENT)
                    .on_click(cx.listener(|shell, _, _, cx| shell.request_assistant(Request::Message, cx))))
        };
        composer = composer
            .child(field_input(Field::Question, "Message", &a.chat.question, cx))
            .child(div().flex_none().flex().items_center().gap_2()
                .child(attach).child(self.assistant_model(a, self.assistant_panel_width(window, cx) < 400., cx)).child(send));
        if a.chat.files_open && !remote_files && has_terminal {
            body = body.child(
                menu_action("assistant-output", "chat_terminal", "Add recent terminal output")
                    .on_click(cx.listener(|shell, _, window, cx| {
                        if let Some(view) = shell.assistant_view(cx) {
                            view.update(cx, |v, _| {
                                let output = v.output_for_assistant(&v.assistant.token);
                                if output.is_empty() {
                                    v.assistant.chat.error = Some(tr("No output").into());
                                } else {
                                    v.assistant.chat.draft_scroll.scroll_to_bottom();
                                    v.assistant.chat.files_open = false;
                                    v.assistant.chat.question.push_str(&format!("\n{}\n{}", tr("Terminal output:"), output));
                                    v.assistant.field = Field::Question;
                                    window.focus(&shell.panel_focus);
                                }
                            });
                            cx.notify();
                        }
                    })),
            );
            body = body.child(
                menu_action("assistant-selection", "code", "Add terminal selection")
                .on_click(cx.listener(|shell, _, window, cx| {
                    if let Some(view) = shell.assistant_view(cx) {
                        view.update(cx, |v, _| {
                            if let Some(text) = v.selected_for_assistant() {
                                if !v.assistant.chat.question.is_empty() {
                                    v.assistant.chat.question.push('\n');
                                }
                                let selection = termian_native::assistant::masked_question(
                                    &text,
                                    &v.assistant.token,
                                );
                                v.assistant.chat.draft_scroll.scroll_to_bottom();
                                v.assistant.chat.files_open = false;
                                v.assistant.chat.question.push_str(&selection);
                                v.assistant.field = Field::Question;
                                window.focus(&shell.panel_focus);
                            } else {
                                v.assistant.chat.error = Some(tr("Select terminal text first").into());
                            }
                        });
                        cx.notify();
                    }
                })),
            );
        }
        let mut history = div().relative().flex_1().min_h_0().flex().flex_col()
            .child(self.transcript(&view, chrome, streaming, cx));
        if files_open {
            if !remote_files {
                body = body.child(self.chat_context(&view, cx));
            }
            history = history.child(div().absolute().inset_0().flex().flex_col().justify_end()
                .child(div().id("dismiss-attachments").flex_1().occlude()
                    .on_mouse_down(gpui::MouseButton::Left, cx.listener(|shell, _, window, cx| {
                        shell.assistant_back(window, cx);
                        cx.stop_propagation();
                    })))
                .child(body));
        }
        if a.picker.is_some() {
            history = history.child(self.picker_layer(&view, window, cx));
        }
        let mut panel = div().flex_1().min_h_0().flex().flex_col().gap_2().child(history);
        if let Some(error) = a.settings_error.as_ref().or(a.chat.error.as_ref()).filter(|_| a.picker.is_none()) {
            panel = panel.child(div().id("chat-error").max_h(px(64.)).overflow_y_scroll()
                .text_color(rgb(theme::ERROR)).child(error.clone()));
        }
        if a.reading.is_some() {
            panel = panel.child(div().text_sm().text_color(rgb(theme::TEXT_MUTED)).child(tr("Loading…")));
        }
        panel.when(a.request.is_some() && !streaming && a.picker.is_none() || !matches!(command, CommandState::Idle), |d| d.child(controls))
            .child(composer)
    }
}
