mod browser;
mod chats;
mod message;
use super::{
    dialog::{self, Kind},
    pointer::PointerFeedback,
    text_input::{self, Mode},
};
use crate::Shell;
use futures::StreamExt;
use gpui::{div, prelude::*, px, rgb, ClipboardItem, Context, Div, KeyDownEvent, Window};
use termian_native::assistant::{Account, masked_question, suggestion, ChatTurn, FileEdit, Provider, UndoEdit, PROVIDERS};
use termian_native::{language::text as tr, theme};
use zeroize::Zeroizing;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Field {
    #[default]
    Url,
    Model,
    Token,
    Question,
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
        turn: uuid::Uuid,
        expected: String,
        interrupted: bool,
    },
    Exited(i32),
    PromptReturned,
}

impl CommandState {
    pub(super) fn active_id(&self) -> Option<uuid::Uuid> {
        match self {
            Self::Active { id, .. } => Some(*id),
            _ => None,
        }
    }

    pub(super) fn exited(&mut self, command: Option<&str>, code: i32) -> Option<uuid::Uuid> {
        if let Self::Active { expected, turn, .. } = self {
            if Some(expected.as_str()) == command {
                let turn = *turn;
                *self = Self::Exited(code);
                return Some(turn);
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
    Models(Vec<String>),
    Answer(String, Vec<message::Block>),
}

struct Exchange {
    turn: ChatTurn,
    blocks: Vec<message::Block>,
    question_marks: message::Marks,
    saved: Vec<SavedEdit>,
}

struct Pending {
    id: uuid::Uuid,
    _cancel: tokio::sync::oneshot::Sender<()>,
    question: Option<String>,
    partial: String,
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
    provider_index: usize,
    provider_scroll: gpui::ScrollHandle,
    base: String,
    model: String,
    models: Option<Vec<String>>,
    token: Zeroizing<String>,
    login_input: Zeroizing<String>,
    capture: Option<termian_native::assistant::CommandOutput>,
    saving: Option<uuid::Uuid>,
    reading: Option<uuid::Uuid>,
    settings_collapsed: bool,
    providers_open: bool,
    chat: Chat,
    others: Vec<Chat>,
    chats_open: bool,
    archive: Option<chats::Page>,
    archive_query: String,
    rename: Option<String>,
    enabled: bool,
    request: Option<Pending>,
    field: Field,
}

#[derive(Default)]
struct Chat {
    number: usize,
    name: String,
    storage: chats::ChatStorage,
    question: String,
    draft_scroll: gpui::ScrollHandle,
    result: Option<String>,
    attachments: Vec<Attachment>,
    proposals: Vec<Proposal>,
    remote_path: String,
    files_open: bool,
    folder: Option<browser::Folder>,
    scroll: gpui::ScrollHandle,
    preview: bool,
    history: Vec<Exchange>,
    restored: bool,
    jump: std::cell::Cell<Option<(uuid::Uuid, bool)>>,
    error: Option<String>,
}
impl Assistant {
    pub(super) fn start_capture(&mut self, state: &CommandState, command: &str) {
        self.capture = match state {
            CommandState::Active { expected, turn, .. }
                if expected == command
                    && self.chat.history.last().is_some_and(|t| t.turn.id == *turn) =>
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
        code: i32,
        cx: &mut Context<super::terminal_view::TerminalView>,
    ) {
        if let Some(turn) = self.chat.history.iter_mut().find(|t| t.turn.id == id) {
            turn.turn.exit_code = Some(code);
            if self.chat.history.last().is_some_and(|t| t.turn.id == id) {
                self.chat.result = self
                    .capture
                    .take()
                    .map(|output| output.preview(&self.token));
                self.chat.scroll.scroll_to_bottom();
            }
            self.autosave(cx);
        }
    }

    fn message(&self) -> String {
        let mut text = self.chat.question.clone();
        for (index, file) in self.chat.attachments.iter().enumerate() {
            text.push_str(&format!("\n\nFile {}: {}\n", index + 1, file.name));
            text.push_str(&file.masked);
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
        self.chat.preview = true;
        self.chat.scroll.scroll_to_bottom();
        Ok(())
    }

    fn clear_chat(&mut self) {
        self.chat = Chat {
            number: self.chat.number,
            name: std::mem::take(&mut self.chat.name),
            question: std::mem::take(&mut self.chat.question),
            ..Default::default()
        };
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
        self.providers_open = false;
        if self.provider == provider && !self.base.is_empty() {
            return;
        }
        self.set_provider(provider, base.to_owned());
        match Account::load(&shell.store, shell.vaults.selected(), provider) {
            Ok(account) => self.account = account,
            Err(error) => self.chat.error = Some(error),
        }
        self.field = if provider.requires_key() || (provider.login_field().is_some() && self.account.is_none()) {
            Field::Token
        } else if provider.subscription() && self.account.is_none() {
            Field::Question
        } else {
            Field::Model
        };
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
            self.model.clear();
            self.models = None;
            self.provider = provider;
            self.base = base;
        }
    }
}

impl Shell {
    pub(super) fn assistant_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let Some(view) = self.active_terminal() else {
            return;
        };
        let id = view.entity_id();
        let a = &view.read(cx).assistant;
        if !a.enabled {
            return;
        }
        let field = a.field;
        if a.chats_open {
            if event.keystroke.key == "escape" {
                view.update(cx, |v, _| v.assistant.close_chats());
                cx.stop_propagation();
                cx.notify();
                return;
            }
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
        if a.providers_open {
            view.update(cx, |v, _| {
                let a = &mut v.assistant;
                match event.keystroke.key.as_str() {
                    "escape" => a.providers_open = false,
                    "enter" => a.select_provider(a.provider_index, self),
                    "up" => a.provider_index = a.provider_index.saturating_sub(1),
                    "down" => a.provider_index = (a.provider_index + 1).min(PROVIDERS.len()-1),
                    _ => return,
                }
                a.provider_scroll.scroll_to_item(a.provider_index);
            });
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if event.keystroke.key == "enter" && field == Field::Token && a.provider.subscription() {
            cx.stop_propagation();
            self.request_assistant(Request::Login, cx);
            return;
        }
        if field == Field::Question
            && event.keystroke.key == "enter"
            && !event.keystroke.modifiers.shift
        {
            cx.stop_propagation();
            self.request_assistant(Request::Message, cx);
            return;
        }
        let mut value = Zeroizing::new(match field {
            Field::ChatName => a.rename.clone().unwrap_or_default(),
            Field::ArchiveSearch => a.archive_query.clone(),
            Field::Url => a.base.clone(),
            Field::Model => a.model.clone(),
            Field::Token if a.provider.subscription() => a.login_input.to_string(),
            Field::Token => a.token.to_string(),
            Field::RemotePath => a.chat.remote_path.clone(),
            Field::Question => a.chat.question.clone(),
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
                        a.request = None;
                        a.model = std::mem::take(&mut *value);
                    }
                    Field::Token if a.provider.subscription() => {
                        a.request = None;
                        a.login_input = value;
                    }
                    Field::Token => {
                        a.clear_all_chats();
                        a.models = None;
                        a.token = value;
                    }
                    Field::Question => a.chat.question = std::mem::take(&mut *value),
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
        let Some(view) = self.active_terminal() else {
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
        let Some(view) = self.active_terminal() else {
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
        let Some(view) = self.active_terminal() else {
            return;
        };
        let a = &view.read(cx).assistant;
        let settings = matches!(action, Request::Models | Request::Login);
        let continuing = matches!(action, Request::Continue(_));
        if !a.enabled
            || a.saving.is_some()
            || a.request.is_some()
            || a.base.trim().is_empty()
            || (!matches!(action, Request::Login) && a.provider.subscription() && a.account.is_none())
            || (!settings && (a.reading.is_some() || a.model.trim().is_empty()))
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
        let message = match action {
            Request::Models | Request::Login => String::new(),
            Request::Message if !a.chat.question.trim().is_empty() => a.message(),
            Request::Continue(id)
                if a.chat.history.last().is_some_and(|turn| turn.turn.id == id) =>
            {
                let Some(output) = &a.chat.result else { return };
                format!("{}\n{}", tr("Continue using this command output:"), output)
            }
            _ => return,
        };
        let provider = a.provider;
        let base = a.base.clone();
        let key = a.token.clone();
        let account = a.account.clone();
        let store = self.store.clone();
        let vault = self.vaults.selected();
        let draft = a.chat.question.clone();
        let sent = masked_question(&message, &key);
        let chat = (!settings).then(|| {
            (
                a.model.clone(),
                a.chat
                    .history
                    .iter()
                    .map(|e| e.turn.clone())
                    .collect::<Vec<_>>(),
                message,
            )
        });
        let id = uuid::Uuid::new_v4();
        let (cancel, stopped) = tokio::sync::oneshot::channel();
        view.update(cx, |view, _| {
            view.assistant.request = Some(Pending {
                id,
                _cancel: cancel,
                question: (!settings).then(|| sent.clone()),
                partial: String::new(),
            });
            view.assistant.chat.error = None;
            if settings {
                view.assistant.models = None;
            } else {
                view.assistant.settings_collapsed = true;
                view.assistant.providers_open = false;
                view.assistant.chat.scroll.scroll_to_bottom();
            }
        });
        let view = view.downgrade();
        let (tx, rx) = futures::channel::mpsc::unbounded::<String>();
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
                        let key = match account {
                            Some(account) => account.access().await?,
                            None => key,
                        };
                        match chat {
                            Some((model, history, question)) => termian_native::assistant::ask(provider, &base, &model, &key, &history, &question, |delta| {
                                let _ = tx.unbounded_send(delta.to_owned());
                            }).await.map(|answer| {
                                let blocks=message::parse(&answer);
                                Reply::Answer(answer,blocks)
                            }),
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
                                    pending.partial.push_str(&part);
                                }
                                if a.chat.scroll.max_offset().height + a.chat.scroll.offset().y
                                    <= px(24.)
                                {
                                    a.chat.scroll.scroll_to_bottom();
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
                    a.request = None;
                    match result {
                        Ok(Some(Reply::Answer(answer, blocks))) => {
                            a.chat.proposals = match Proposal::prepare(
                                &answer,
                                if continuing { &[] } else { &a.chat.attachments },
                            ) {
                                Ok(proposal) => proposal,
                                Err(e) => {
                                    a.chat.error = Some(e.into());
                                    Vec::new()
                                }
                            };
                            a.chat.restored = false;
                            a.chat.history.push(Exchange {
                                blocks,
                                question_marks: Vec::new(),
                                saved: Vec::new(),
                                turn: ChatTurn {
                                    id,
                                    question: sent,
                                    answer,
                                    exit_code: None,
                                },
                            });
                            a.chat.result = None;
                            a.chat.scroll.scroll_to_bottom();
                            if !continuing {
                                a.chat.attachments.clear();
                                a.chat.preview = false;
                                if a.chat.question == draft {
                                    a.chat.question.clear();
                                }
                            }
                            a.autosave(cx);
                        }
                        Ok(Some(Reply::LoggedIn(account))) => {
                            load_models = true;
                            a.account = Some(account);
                            a.login_input = Default::default();
                            a.field = Field::Model;
                        }
                        Ok(Some(Reply::Models(models))) => a.models = Some(models),
                        Ok(None) => {}
                        Err(error) => a.chat.error = Some(error),
                    }
                });
                if load_models && shell.active_terminal().is_some_and(|active| active.entity_id() == view.entity_id()) {
                    shell.request_assistant(Request::Models, cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn render_assistant(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let chrome = self.panel_colors(cx);
        let mut body = div()
            .id("assistant-panel")
            .p(px(2.))
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_2()
            .text_color(rgb(theme::TEXT))
            .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(tr("AI assistant")))
            .child(div().text_xs().text_color(rgb(theme::TEXT_MUTED))
                .child(tr("Review your question before sending. Terminal output is included only if you add it.")));
        let Some(view) = self.active_terminal() else {
            return div().child(body);
        };
        let a = &view.read(cx).assistant;
        let target = view.clone();
        let generation = view.read(cx).generation;
        body = body.track_scroll(&a.chat.scroll);
        let available = view.read(cx).accepts_input();
        let enabled = a.enabled;
        body = body.child(
            dialog::button(
                "assistant-consent",
                tr(if enabled {
                    "Disable assistant"
                } else {
                    "Enable assistant for this session"
                }),
                if enabled { Kind::Text } else { Kind::Accent },
                !available,
            )
            .on_click(cx.listener(move |shell, _, window, cx| {
                target.update(cx, |v, _| {
                    if v.generation != generation
                        || !v.accepts_input()
                        || v.assistant.enabled != enabled
                    {
                        return;
                    }
                    v.assistant = Assistant {
                        enabled: !enabled,
                        ..Default::default()
                    };
                    if !enabled {
                        v.assistant.select_provider(0, shell);
                        window.focus(&shell.panel_focus);
                    }
                });
                cx.notify();
            })),
        );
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
                        dialog::button(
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
            CommandState::Exited(code) if enabled => {
                controls = controls.child(div().text_xs().child(format!(
                    "{}: {}",
                    tr("Command exit code"),
                    code
                )));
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
            return div().flex_1().min_h_0().flex().flex_col().child(body).child(controls);
        }
        if a.request.is_some() {
            let target = view.clone();
            controls = controls.child(
                dialog::button(
                    "cancel-question",
                    tr("Cancel request"),
                    Kind::Regular,
                    false,
                )
                .on_click(cx.listener(move |_, _, _, cx| {
                    target.update(cx, |v, _| {
                        v.assistant.request = None;
                    });
                    cx.notify();
                })),
            );
        }
        let field_input = |field: Field, label: &'static str, value: &str, cx: &Context<Self>| {
            let key = ("assistant", view.entity_id(), a.chat.number, field);
            let focused = a.field == field && self.panel_focus.is_focused(window);
            let text = text_input::text(key, value, "", focused, field.mode(), cx);
            let input = if field == Field::Question {
                text.id(label).h(px(96.)).w_full().overflow_y_scroll().track_scroll(&a.chat.draft_scroll)
            } else {
                div().id(label).flex().h(px(32.)).items_center().child(text)
            }
            .flex_none()
            .px_2()
            .rounded_md()
            .bg(rgb(chrome.input))
            .border_1()
            .border_color(rgb(if focused { theme::ACCENT } else { chrome.input }));
            div()
                .flex_none()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().text_xs().text_color(rgb(chrome.muted)).child(tr(label)))
                .child(text_input::field(
                    input,
                    key,
                    field.mode(),
                    move |shell, window, cx| {
                        if let Some(view) = shell.active_terminal() {
                            view.update(cx, |v, _| {
                                v.assistant.providers_open = false;
                                v.assistant.field = field;
                            });
                            window.focus(&shell.panel_focus);
                        }
                    },
                    cx,
                ))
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
        let header = self.chat_header(a, command, cx);
        let target = view.clone();
        body = body.child(
            dialog::button(
                "chat-settings",
                tr(if a.settings_collapsed {
                    "Show model settings"
                } else {
                    "Hide model settings"
                }),
                Kind::Regular,
                false,
            )
            .on_click(cx.listener(move |_, _, _, cx| {
                target.update(cx, |v, _| {
                    if v.generation == generation && v.assistant.enabled {
                        v.assistant.settings_collapsed = !v.assistant.settings_collapsed;
                        v.assistant.field = Field::Question;
                        v.assistant.providers_open = false;
                    }
                });
                cx.notify();
            })),
        );
        if !a.settings_collapsed {
            let selected = PROVIDERS.iter().position(|item| item.1 == a.provider).unwrap_or_default();
            let target = view.clone();
            let open = a.providers_open;
            body = body
                .child(div().text_xs().text_color(rgb(chrome.muted)).child(tr("Model provider")))
                .child(div().id("assistant-provider").h(px(32.)).flex_none()
                    .flex().items_center().px_2().rounded_md()
                    .bg(rgb(chrome.input)).surface_feedback(chrome.input)
                    .child(div().flex_1().min_w_0().truncate().child(PROVIDERS[selected].0))
                    .child(gpui::svg().path(super::assets::icon("caret_down")).size(px(10.))
                        .text_color(rgb(chrome.muted))
                        .when(open, |s| s.with_transformation(gpui::Transformation::rotate(gpui::percentage(0.5)))))
                    .on_click(cx.listener(move |shell, _, window, cx| {
                        target.update(cx, |v, _| {
                            if v.generation == generation && v.assistant.enabled {
                                v.assistant.providers_open = !open;
                                v.assistant.provider_index = selected;
                                v.assistant.provider_scroll.scroll_to_item(selected);
                                window.focus(&shell.panel_focus);
                            }
                        });
                        cx.notify();
                    })));
            if open {
                let mut menu = div().id("assistant-providers").track_scroll(&a.provider_scroll).flex_none().max_h(px(210.))
                    .p_1().rounded_md().bg(rgb(chrome.tab)).overflow_y_scroll();
                for (index, &(name, _, _)) in PROVIDERS.iter().enumerate() {
                    let target = view.clone();
                    menu = menu.child(super::settings_terminal::menu_item(name.into(), name, a.provider_index == index)
                        .on_click(cx.listener(move |shell, _, window, cx| {
                            target.update(cx, |v, _| {
                                if v.generation != generation || !v.assistant.enabled { return; }
                                v.assistant.select_provider(index, shell);
                                window.focus(&shell.panel_focus);
                            });
                            cx.notify();
                        })));
                }
                body = body.child(menu);
            }
            for (field, label, value) in [
                (Field::Url, "API base URL", a.base.as_str()),
                (Field::Model, "Model", a.model.as_str()),
                (
                    Field::Token,
                    if a.provider.requires_key() {
                        "API key"
                    } else {
                        "API key (optional)"
                    },
                    a.token.as_str(),
                ),
            ] {
                if a.provider.configurable() || field == Field::Model && (!a.provider.subscription() || a.account.is_some()) {
                    body = body.child(field_input(field, label, value, cx));
                }
            }
            let subscription = a.provider.subscription();
            if a.account.is_none() {
                if let Some(label) = a.provider.login_field() {
                    if a.provider == Provider::Devin {
                        body = body.child(div().text_xs().text_color(rgb(chrome.muted)).child(tr(
                            "Open Windsurf in your browser, paste the sign-in token here, then click Log in.",
                        )));
                    }
                    body = body.child(field_input(Field::Token, label, &a.login_input, cx));
                }
            }
            let can_request = !a.base.trim().is_empty() && a.request.is_none();
            if subscription {
                body = body.child(
                    dialog::button(
                        "assistant-login",
                        tr(if a.account.is_some() {
                            "Log out"
                        } else if a.provider == Provider::Devin && !a.login_input.trim().is_empty() {
                            "Log in"
                        } else {
                            "Log in through browser"
                        }),
                        if a.account.is_none() { Kind::Accent } else { Kind::Regular },
                        !can_request,
                    )
                    .when(can_request, |d| {
                        d.on_click(cx.listener(|shell, _, _, cx| shell.request_assistant(Request::Login, cx)))
                    }),
                );
            }
            if !subscription || a.account.is_some() {
                body = body.child(
                    dialog::button("assistant-list-models", tr("Load model list"), Kind::Regular, !can_request)
                        .when(can_request, |d| {
                            d.on_click(cx.listener(|shell, _, _, cx| shell.request_assistant(Request::Models, cx)))
                        }),
                );
            }
            if let Some(models) = &a.models {
                let mut matching = models
                    .iter()
                    .filter(|id| id.contains(a.model.trim()))
                    .peekable();
                if matching.peek().is_none() {
                    body = body.child(div().text_xs().child(tr(if models.is_empty() {
                        "The server returned no models."
                    } else {
                        "No matching model. Edit the Model field."
                    })));
                }
                for (index, id) in matching.by_ref().take(20).enumerate() {
                    let target = view.clone();
                    let model = id.clone();
                    body = body.child(
                        dialog::button(
                            &format!("assistant-model-{index}"),
                            id,
                            Kind::Regular,
                            false,
                        )
                        .on_click(cx.listener(
                            move |shell, _, window, cx| {
                                target.update(cx, |v, _| {
                                    if v.generation == generation
                                        && v.assistant
                                            .models
                                            .as_ref()
                                            .is_some_and(|ids| ids.binary_search(&model).is_ok())
                                    {
                                        v.assistant.model = model.clone();
                                        v.assistant.models = None;
                                        v.assistant.field = Field::Question;
                                        window.focus(&shell.panel_focus);
                                    }
                                });
                                cx.notify();
                            },
                        )),
                    );
                }
                if matching.peek().is_some() {
                    body = body.child(
                        div()
                            .text_xs()
                            .child(tr("Type part of a model ID to narrow the list.")),
                    );
                }
            }
        }
        if !a.settings_collapsed {
            let mut cli = div().flex_none().flex().flex_wrap().gap_1();
            for (label, executable) in [
                ("Codex CLI", "codex"),
                ("Claude CLI", "claude"),
                ("Grok CLI", "grok"),
            ] {
                let target = view.clone();
                cli = cli.child(
                    dialog::button(label, label, Kind::Regular, false).px_2().text_xs().on_click(
                        cx.listener(move |shell, _, window, cx| {
                            let current = target.read(cx);
                            if current.generation != generation || !current.assistant.enabled {
                                return;
                            }
                            if let Err(error) = shell.open_assistant_cli(label, executable, window, cx) {
                                target.update(cx, |v, _| v.assistant.chat.error = Some(error));
                            }
                            cx.notify();
                        }),
                    ),
                );
            }
            body = body
                .child(div().text_xs().child(tr("Local CLI, separate terminal tab")))
                .child(cli);
        }
        let jump = a.chat.jump.take();
        let anchor = |d: Div| {
            let scroll = a.chat.scroll.clone();
            div()
                .flex_none()
                .child(d)
                .on_children_prepainted(move |children, window, _| {
                    if let Some(message) = children.first() {
                        let mut offset = scroll.offset();
                        offset.y += scroll.bounds().top() - message.top();
                        scroll.set_offset(offset);
                        window.request_animation_frame();
                    }
                })
        };
        for Exchange {
            turn,
            blocks,
            question_marks,
            saved,
        } in &a.chat.history
        {
            body = body
                .child(
                    div()
                        .flex_none()
                        .rounded_md()
                        .bg(rgb(chrome.tab_active))
                        .p_2()
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(theme::TEXT_MUTED))
                                .child(tr("You")),
                        )
                        .child(
                            div().child(
                                gpui::StyledText::new(turn.question.clone())
                                    .with_highlights(question_marks.clone()),
                            ),
                        )
                        .when(jump == Some((turn.id, false)), anchor),
                )
                .child(
                    div()
                        .flex_none()
                        .rounded_md()
                        .bg(rgb(chrome.tab))
                        .p_2()
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(theme::TEXT_MUTED))
                                .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(tr("AI assistant"))),
                        )
                        .child(message::render(blocks, turn.id, chrome, cx))
                        .when(jump == Some((turn.id, true)), anchor),
                );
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
                    .rounded_md()
                    .p_2()
                    .bg(rgb(chrome.tab))
                    .child(div().text_color(rgb(theme::ACCENT)).child(status))
                    .child(div().text_xs().child(format!(
                        "{}: {}",
                        origin,
                        edit.target.path.display()
                    )));
                if edit.undo.is_some() {
                    card = card.child(
                        dialog::button(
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
                            d.on_click(
                                cx.listener(move |shell, _, _, cx| shell.save_proposal(id, cx)),
                            )
                        }),
                    );
                }
                body = body.child(card);
            }
            if let Some(code) = turn.exit_code {
                body = body.child(
                    div()
                        .text_xs()
                        .child(format!("{}: {code}", tr("Command exit code"))),
                );
            }
        }
        if let Some(request) = &a.request {
            if let Some(question) = &request.question {
                body = body
                    .child(
                        div()
                            .flex_none()
                            .rounded_md()
                            .bg(rgb(chrome.tab_active))
                            .p_2()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(theme::TEXT_MUTED))
                                    .child(tr("You")),
                            )
                            .child(div().child(question.clone())),
                    )
                    .child(
                        div()
                            .flex_none()
                            .rounded_md()
                            .bg(rgb(chrome.tab))
                            .p_2()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(theme::TEXT_MUTED))
                                    .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(tr("AI assistant"))),
                            )
                            .child(div().child(if request.partial.is_empty() {
                                tr("Waiting for server…").to_owned()
                            } else {
                                request.partial.clone()
                            })),
                    );
            }
        } else if let Some(Exchange { turn, saved, .. }) = a.chat.history.last() {
            let turn_id = turn.id;
            if a.chat.restored {
                body = body.child(div().text_xs().text_color(rgb(theme::TEXT_MUTED)).child(tr(
                    "Your next message will include this saved conversation.",
                )));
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
                        .child(
                            div()
                                .flex_none()
                                .child(edit.target.path.display().to_string()),
                        );
                    for (line, change) in &edit.changes {
                        body = body.child(div().text_xs().child(format!(
                            "{}: {}",
                            tr("Starting line"),
                            line
                        )));
                        for (prefix, text, color) in [
                            ("-", &change.old, theme::ERROR),
                            ("+", &change.new, theme::ACCENT),
                        ] {
                            let lines = text
                                .split('\n')
                                .map(|l| format!("{prefix} {l}"))
                                .collect::<Vec<_>>()
                                .join("\n");
                            body = body.child(
                                div()
                                    .flex_none()
                                    .rounded_md()
                                    .bg(rgb(chrome.input))
                                    .p_2()
                                    .font_family("Menlo")
                                    .text_xs()
                                    .text_color(rgb(color))
                                    .child(lines),
                            );
                        }
                    }
                    body = body
                        .child(
                            dialog::button(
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
                                d.on_click(cx.listener(move |shell, _, _, cx| {
                                    shell.save_proposal(edit_id, cx)
                                }))
                            }),
                        )
                        .child(
                            dialog::button(
                                &format!("reject-file-edit-{edit_id}"),
                                tr("Discard edit"),
                                Kind::Regular,
                                busy,
                            )
                            .when(!busy, |d| {
                                d.on_click(cx.listener(move |_, _, _, cx| {
                                    target.update(cx, |v, _| {
                                        let a = &mut v.assistant;
                                        if a.chat
                                            .history
                                            .last()
                                            .is_some_and(|t| t.turn.id == turn_id)
                                            && a.saving.is_none()
                                        {
                                            a.chat.proposals.retain(|p| p.id != edit_id);
                                            a.chat.error = None;
                                        }
                                    });
                                    cx.notify();
                                }))
                            }),
                        );
                }
            } else if let Some(output) = &a.chat.result {
                body = body
                    .child(
                        div()
                            .flex_none()
                            .text_xs()
                            .child(tr("Command output for review")),
                    )
                    .child(
                        div()
                            .id("command-output")
                            .flex_none()
                            .max_h(px(180.))
                            .overflow_y_scroll()
                            .bg(rgb(chrome.input))
                            .rounded_md()
                            .p_2()
                            .font_family("Menlo")
                            .text_xs()
                            .child(if output.trim().is_empty() {
                                tr("No output").to_owned()
                            } else {
                                output.clone()
                            }),
                    );
                let ready =
                    a.request.is_none() && a.reading.is_none() && !a.model.trim().is_empty();
                body = body.child(
                    dialog::button(
                        "continue-command",
                        tr("Send result and continue"),
                        Kind::Accent,
                        !ready,
                    )
                    .when(ready, |d| {
                        d.on_click(cx.listener(move |shell, _, _, cx| {
                            shell.request_assistant(Request::Continue(turn_id), cx)
                        }))
                    }),
                );
            } else if let Some(command) = suggestion(&turn.answer, "```sh") {
                let target = view.clone();
                let command = command.to_owned();
                let ready = a.request.is_none() && view.read(cx).automation_ready();
                body = body.child(div().child(command.clone())).child(
                    dialog::button(
                        "approve-command",
                        tr("Run this command"),
                        Kind::Accent,
                        !ready,
                    )
                    .when(ready, |d| {
                        d.on_click(cx.listener(move |shell, _, _, cx| {
                            if shell.active_terminal().as_ref() != Some(&target) {
                                return;
                            }
                            target.update(cx, |v, _| {
                                if v.assistant.enabled
                                    && v.generation == generation
                                    && v.assistant
                                        .chat
                                        .history
                                        .last()
                                        .is_some_and(|t| t.turn.id == turn_id)
                                    && v.assistant.request.is_none()
                                    && v.assistant.chat.result.is_none()
                                    && v.automation_ready()
                                {
                                    v.run(&command);
                                    v.assistant_command = CommandState::Active {
                                        id: uuid::Uuid::new_v4(),
                                        turn: turn_id,
                                        expected: command.clone(),
                                        interrupted: false,
                                    };
                                }
                            });
                            cx.notify();
                        }))
                    }),
                );
            } else if let Some(path) = suggestion(&turn.answer, "```list_directory")
                .filter(|path| path.starts_with('/') && view.read(cx).assistant_ssh().is_some())
            {
                let path = path.to_owned();
                let ready = a.request.is_none() && a.reading.is_none();
                body = body.child(div().flex_none().child(path.clone())).child(
                    dialog::button(
                        "approve-folder",
                        tr("Review server folder"),
                        Kind::Accent,
                        !ready,
                    )
                    .when(ready, |d| {
                        d.on_click(cx.listener(move |shell, _, _, cx| {
                            let Some(view) = shell.active_terminal() else {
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
                    }),
                );
            } else if let Some(path) = suggestion(&turn.answer, "```read_file")
                .filter(|path| path.starts_with('/') && view.read(cx).assistant_ssh().is_some())
            {
                let path = path.to_owned();
                let ready = a.request.is_none() && a.reading.is_none();
                body = body.child(div().flex_none().child(path.clone())).child(
                    dialog::button(
                        "approve-read",
                        tr("Read file for review"),
                        Kind::Accent,
                        !ready,
                    )
                    .when(ready, |d| {
                        d.on_click(cx.listener(move |shell, _, _, cx| {
                            let Some(view) = shell.active_terminal() else {
                                return;
                            };
                            let v = view.read(cx);
                            if v.generation != generation
                                || !v
                                    .assistant
                                    .chat
                                    .history
                                    .last()
                                    .is_some_and(|t| t.turn.id == turn_id)
                            {
                                return;
                            }
                            view.update(cx, |v, _| v.assistant.chat.remote_path = path.clone());
                            shell.attach_file(true, cx);
                        }))
                    }),
                );
            }
            body = body.child(
                dialog::button("copy-model-answer", tr("Copy answer"), Kind::Regular, false)
                    .on_click(cx.listener(move |shell, _, _, cx| {
                        if let Some(view) = shell.active_terminal() {
                            if let Some(turn) = view
                                .read(cx)
                                .assistant
                                .chat
                                .history
                                .last()
                                .filter(|t| t.turn.id == turn_id)
                            {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    turn.turn.answer.clone(),
                                ));
                            }
                        }
                    })),
            );
            let target = view.clone();
            body = body.child(
                dialog::button(
                    "clear-chat",
                    tr("Clear chat"),
                    Kind::Text,
                    a.saving.is_some(),
                )
                .on_click(cx.listener(move |_, _, _, cx| {
                    target.update(cx, |v, _| {
                        if v.generation == generation && v.assistant.saving.is_none() {
                            v.assistant.clear_chat();
                        }
                    });
                    cx.notify();
                })),
            );
        }
        if a.chat.files_open {
            body = body.child(
                dialog::button(
                    "attach-local",
                    tr("Choose local files"),
                    Kind::Regular,
                    false,
                )
                .on_click(cx.listener(|shell, _, _, cx| shell.attach_file(false, cx))),
            );
            if view.read(cx).assistant_ssh().is_some() {
                let owner = view.entity_id();
                body = body.child(
                    dialog::button(
                        "browse-server",
                        tr("Browse server files"),
                        Kind::Regular,
                        a.reading.is_some(),
                    )
                    .on_click(cx.listener(move |shell, _, _, cx| {
                        if shell.active_terminal().is_some_and(|v| {
                            v.entity_id() == owner && v.read(cx).generation == generation
                        }) {
                            shell.browse_server(None, cx);
                        }
                    })),
                );
                let valid = a.chat.remote_path.starts_with('/')
                    && !a.chat.remote_path.chars().any(char::is_control);
                body = body
                    .child(field_input(
                        Field::RemotePath,
                        "Absolute path on server",
                        &a.chat.remote_path,
                        cx,
                    ))
                    .child(
                        dialog::button("attach-remote", tr("Read via SFTP"), Kind::Regular, !valid)
                            .when(valid, |d| {
                                d.on_click(
                                    cx.listener(|shell, _, _, cx| shell.attach_file(true, cx)),
                                )
                            }),
                    );
            }
        }
        let mut composer = div()
            .flex_none()
            .flex()
            .flex_col()
            .gap_1()
            .text_color(rgb(theme::TEXT));
        let target = view.clone();
        if !a.chat.attachments.is_empty() {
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
                            dialog::button(
                                &format!("remove-{file_id}"),
                                tr("Remove"),
                                Kind::Text,
                                a.request.is_some(),
                            )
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
        composer = composer.child(
            dialog::button(
                "attach-file",
                tr(if a.reading.is_some() {
                    "Reading file…"
                } else if a.chat.files_open {
                    "Hide file options"
                } else {
                    "Attach file"
                }),
                Kind::Regular,
                a.reading.is_some() || a.request.is_some(),
            )
            .on_click(cx.listener(move |_, _, _, cx| {
                target.update(cx, |v, _| {
                    let a = &mut v.assistant;
                    if v.generation == generation && a.reading.is_none() && a.request.is_none() {
                        a.chat.files_open = !a.chat.files_open;
                        a.chat.scroll.scroll_to_bottom();
                    }
                });
                cx.notify();
            })),
        );
        composer = composer.child(field_input(
            Field::Question,
            "Message (Shift+Enter for a new line)",
            &a.chat.question,
            cx,
        ));
        body = body.child(
            dialog::button("assistant-output", tr("Add recent terminal output"), Kind::Regular, false)
                .on_click(cx.listener(|shell, _, window, cx| {
                    if let Some(view) = shell.active_terminal() {
                        view.update(cx, |v, _| {
                            let output = v.output_for_assistant(&v.assistant.token);
                            if output.is_empty() {
                                v.assistant.chat.error = Some(tr("No output").into());
                            } else {
                                v.assistant.chat.draft_scroll.scroll_to_bottom();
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
            dialog::button(
                "assistant-selection",
                tr("Add terminal selection"),
                Kind::Regular,
                false,
            )
            .on_click(cx.listener(|shell, _, window, cx| {
                if let Some(view) = shell.active_terminal() {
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
        if !a.chat.question.is_empty() || !a.chat.attachments.is_empty() {
            let target = view.clone();
            body = body.child(
                dialog::button(
                    "assistant-preview",
                    tr(if a.chat.preview {
                        "Hide message preview"
                    } else {
                        "Preview masked message"
                    }),
                    Kind::Regular,
                    false,
                )
                .on_click(cx.listener(move |_, _, _, cx| {
                    target.update(cx, |v, _| {
                        if v.generation == generation && v.assistant.enabled {
                            v.assistant.chat.preview = !v.assistant.chat.preview;
                            if v.assistant.chat.preview {
                                v.assistant.chat.scroll.scroll_to_bottom();
                            }
                        }
                    });
                    cx.notify();
                })),
            );
            if a.chat.preview {
                body = body.child(
                    div()
                        .flex_none()
                        .child(masked_question(&a.message(), &a.token)),
                );
            }
        }
        if a.chat.files_open {
            if let Some(folder) = &a.chat.folder {
                body = body.child(folder.render(chrome, cx));
            }
        }
        let enabled = a.saving.is_none()
            && a.reading.is_none()
            && a.request.is_none()
            && !a.base.trim().is_empty()
            && (!a.provider.subscription() || a.account.is_some())
            && !a.model.trim().is_empty()
            && !a.chat.question.trim().is_empty();
        composer = composer.child(
            dialog::button(
                "ask-model",
                tr(if a.request.is_some() {
                    "Waiting for server…"
                } else {
                    "Send message"
                }),
                Kind::Accent,
                !enabled,
            )
            .when(enabled, |d| {
                d.on_click(
                    cx.listener(|shell, _, _, cx| shell.request_assistant(Request::Message, cx)),
                )
            }),
        );
        if let Some(error) = &a.chat.error {
            composer = composer.child(
                div()
                    .max_h(px(64.))
                    .id("chat-error")
                    .overflow_y_scroll()
                    .text_color(rgb(theme::ERROR))
                    .child(error.clone()),
            );
        }
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap_2()
            .child(header)
            .child(body)
            .child(controls)
            .child(composer)
    }
}
