use super::{text, Connection};
use crate::{
    assistant::{self, ChatTurn, CommandOutput, PROVIDERS},
    language::text as tr,
    shell_integration::{Scanner, ShellEvent},
};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde_json::{json, Value};
use std::sync::mpsc;
use tokio::sync::oneshot;
use zeroize::Zeroizing;

#[derive(Default)]
struct Chat {
    title: Option<String>,
    restored: bool,
    files: Vec<Attachment>,
    proposals: Vec<Proposal>,
    saved: Vec<(String, assistant::UndoEdit)>,
    history: Vec<ChatTurn>,
    output: Option<String>,
    draft: String,
}

impl Chat {
    fn title(&self, index: usize) -> String {
        self.title
            .clone()
            .or_else(|| {
                self.history
                    .first()?
                    .question
                    .lines()
                    .next()
                    .map(|line| line.chars().take(48).collect())
            })
            .unwrap_or_else(|| format!("{} {}", tr("New chat"), index + 1))
    }

    fn suggestion(&self, fence: &str) -> Option<&str> {
        let turn = self.history.last()?;
        if self.restored || turn.exit_code.is_some() {
            return None;
        }
        assistant::suggestion(&turn.answer, fence).filter(|s| !s.contains("[redacted]"))
    }

    fn message(&self) -> String {
        let mut message = self.draft.clone();
        for (i, file) in self.files.iter().enumerate() {
            message.push_str(&format!(
                "\n\nFile {}: {}\n{}",
                i + 1,
                file.name,
                file.masked
            ));
        }
        message
    }
}

struct Attachment {
    path: String,
    name: String,
    original: Zeroizing<String>,
    masked: String,
}

struct Proposal {
    path: String,
    preview: String,
    updated: Zeroizing<String>,
    undo: assistant::UndoEdit,
}

impl Chat {
    fn prepare(&self, answer: &str) -> Result<Vec<Proposal>, &'static str> {
        assistant::FileEdit::parse(answer, self.files.len())?
            .into_iter()
            .map(|(index, edits)| {
                let file = &self.files[index];
                let (changes, updated, undo) =
                    assistant::FileEdit::apply(edits, &file.original, &file.masked)?;
                let mut preview = String::new();
                for (line, change) in changes {
                    preview.push_str(&format!("{} {}\n", tr("Starting line"), line));
                    for old in change.old.lines() {
                        preview.push_str(&format!("- {old}\n"));
                    }
                    for new in change.new.lines() {
                        preview.push_str(&format!("+ {new}\n"));
                    }
                }
                Ok(Proposal {
                    path: file.path.clone(),
                    preview,
                    updated: Zeroizing::new(updated),
                    undo,
                })
            })
            .collect()
    }
}

enum Reply {
    LoggedIn(assistant::Account),
    Saved,
    Archive(Vec<assistant::archive::Entry>, bool),
    Restored(assistant::archive::Snapshot),
    Folder(String, Vec<crate::files::Entry>),
    File(String, String),
    Applied(usize),
    Undone(usize),
    Models(Vec<String>),
    Answer(ChatTurn, bool),
}

struct Request {
    result: mpsc::Receiver<Result<Reply, String>>,
    _cancel: Option<oneshot::Sender<()>>,
    writing: bool,
}

#[derive(Default)]
pub(super) struct Assistant {
    pub(super) cwd: Option<String>,
    scanner: Option<Scanner>,
    integrated: bool,
    prompt: bool,
    running: Option<String>,
    capture: Option<CommandOutput>,
    chats: Vec<Chat>,
    current: usize,
    provider: usize,
    account: Option<assistant::Account>,
    base: String,
    model: String,
    key: Zeroizing<String>,
    request: Option<Request>,
    changed: bool,
    event: Option<Value>,
    listing: Vec<assistant::archive::Entry>,
    error: Option<String>,
}

impl Assistant {
    pub(super) fn follow_shell(&mut self, session: &crate::session::Session, bracketed: bool) {
        if !self.integrated {
            self.scanner = Some(Scanner::default());
            let install = crate::shell_integration::install_line(false);
            session.write(&crate::terminal::paste_bytes(install.trim_end_matches('\r'), bracketed));
            session.write(b"\r");
        }
    }

    pub(super) fn user_input(&mut self) {
        self.changed |= self.prompt && self.command().is_some() && self.request.is_none();
        self.prompt = false;
    }

    pub(super) fn scan(&mut self, bytes: Vec<u8>) -> Vec<u8> {
        let Some(scanner) = &mut self.scanner else {
            return bytes;
        };
        let (bytes, events) = scanner.scan_with_offsets(&bytes);
        let mut start = 0;
        for (offset, event) in events {
            if let Some(output) = self.capture.as_mut() {
                output.append(&bytes[start..offset]);
            }
            start = offset;
            match event {
                ShellEvent::Ready => {
                    self.integrated = true;
                    self.changed = true;
                }
                ShellEvent::Cwd(path) if self.integrated && path.starts_with('/') => self.cwd = Some(path),
                ShellEvent::PromptBegins => self.prompt = false,
                ShellEvent::PromptEnds if self.integrated => {
                    self.prompt = true;
                    self.changed |= self.running.is_some()
                        || self.request.is_none() && self.command().is_some();
                    self.capture = None;
                    if self.running.take().is_some() {
                        self.error = Some(
                            tr("Shell prompt returned without a matching exit status.").into(),
                        );
                    }
                }
                ShellEvent::CommandStarted(command) => {
                    self.prompt = false;
                    self.capture = (self.running.as_ref() == Some(&command)
                        && !self.chats.is_empty())
                    .then(CommandOutput::default);
                }
                ShellEvent::CommandExited(code) => {
                    if let (Some(output), Some(code)) = (self.capture.take(), code) {
                        let chat = &mut self.chats[self.current];
                        if let Some(turn) = chat.history.last_mut() {
                            turn.exit_code = Some(code);
                            chat.output = Some(output.preview(&self.key));
                        }
                        self.running = None;
                        self.changed = true;
                    }
                }
                _ => {}
            }
        }
        if let Some(output) = self.capture.as_mut() {
            output.append(&bytes[start..]);
        }
        bytes
    }

    fn start(&mut self, action: &str, login: Option<(assistant::Login, crate::store::Store, uuid::Uuid)>) -> Result<(), String> {
        let (_, provider, _) = PROVIDERS[self.provider];
        let base = self.base.clone();
        let key = self.key.clone();
        let account = self.account.clone();
        if provider.subscription() && account.is_none() && login.is_none() {
            return Err(tr("Log in").into());
        }
        let model = self.model.clone();
        let chat = &self.chats[self.current];
        let continuing = action == "continue";
        let message = match action {
            "models" | "login" => None,
            "continue" => chat
                .output
                .as_ref()
                .map(|output| format!("{}\n{output}", tr("Continue using this command output:"))),
            _ => Some(chat.message()),
        };
        if !matches!(action, "models" | "login")
            && (model.trim().is_empty() || message.as_ref().is_none_or(|s| s.trim().is_empty()))
        {
            return Err(tr("Select a supported model.").into());
        }
        let history = if message.is_some() {
            chat.history.clone()
        } else {
            Vec::new()
        };
        let (tx, result) = mpsc::channel();
        let (cancel, stopped) = oneshot::channel();
        self.request = Some(Request {
            result,
            _cancel: Some(cancel),
            writing: false,
        });
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build();
            let response = match runtime {
                Err(_) => Err(tr("Could not reach the model server").to_owned()),
                Ok(rt) => rt.block_on(async {
                    tokio::select! {
                        biased;
                        _ = stopped => return Err(tr("Cancel request").to_owned()),
                        result = async {
                            if let Some((login, store, vault)) = login {
                                return login.finish(&store, vault).await.map(Reply::LoggedIn);
                            }
                            let key = match account {
                                Some(account) => account.access().await?,
                                None => key,
                            };
                            let Some(question) = message else {
                                return assistant::list_models(provider, &base, &key).await.map(Reply::Models);
                            };
                            let question = assistant::masked_question(&question, &key);
                            let answer = assistant::ask(provider, &base, &model, &key, &history, &question, |_| {}).await?;
                            Ok(Reply::Answer(ChatTurn {
                                id: uuid::Uuid::new_v4(),
                                question,
                                answer: assistant::masked_question(&answer, &key),
                                exit_code: None,
                            }, continuing))
                        } => result,
                    }
                }),
            };
            let _ = tx.send(response);
        });
        Ok(())
    }

    fn task(
        &mut self,
        writing: bool,
        run: impl FnOnce() -> Result<Reply, String> + Send + 'static,
    ) {
        let (tx, result) = mpsc::channel();
        self.request = Some(Request {
            result,
            _cancel: None,
            writing,
        });
        std::thread::spawn(move || {
            let _ = tx.send(run());
        });
    }

    fn poll(&mut self) -> Option<Vec<String>> {
        let result = match self.request.as_ref()?.result.try_recv() {
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(_) => Err(tr("Could not reach the model server").into()),
            Ok(result) => result,
        };
        self.request = None;
        self.changed = true;
        let chat = &mut self.chats[self.current];
        match result {
            Err(error) => self.error = Some(error),
            Ok(Reply::Saved) => {
                self.event = Some(json!({"toast":tr("Chat saved on this device.")}))
            }
            Ok(Reply::Archive(entries, unreadable)) => {
                self.event = Some(json!({"entries":entries, "unreadable":unreadable}));
                self.listing = entries;
            }
            Ok(Reply::Restored(saved)) => {
                self.current = self.chats.len();
                self.chats.push(Chat {
                    title: Some(saved.entry.title),
                    history: saved.turns,
                    restored: true,
                    ..Default::default()
                });
            }
            Ok(Reply::Folder(path, entries)) => {
                let items: Vec<_> = entries
                    .iter()
                    .filter(|e| !e.is_link)
                    .map(|e| json!({"name":e.name, "dir":e.is_dir}))
                    .collect();
                self.event = Some(
                    json!({"folder":path,"items":items, "parent":crate::files::parent(&path)}),
                );
            }
            Ok(Reply::File(path, original)) => {
                let total =
                    chat.files.iter().map(|f| f.original.len()).sum::<usize>() + original.len();
                if total > crate::editor_file::LIMIT || chat.files.len() >= 8 {
                    self.error = Some(tr("Attach up to 8 files totaling at most 1 MiB.").into());
                } else {
                    let name = assistant::masked_question(
                        path.rsplit('/').next().unwrap_or(&path),
                        &self.key,
                    );
                    let masked = assistant::masked_question(&original, &self.key);
                    chat.files.push(Attachment {
                        path,
                        name,
                        masked,
                        original: Zeroizing::new(original),
                    });
                }
            }
            Ok(Reply::Applied(index)) => {
                let proposal = chat.proposals.remove(index);
                chat.saved.push((proposal.path, proposal.undo));
                self.event = Some(json!({"toast":tr("File saved")}));
            }
            Ok(Reply::Undone(index)) => {
                chat.saved.remove(index);
                self.event = Some(json!({"toast":tr("File edit undone")}));
            }
            Ok(Reply::LoggedIn(account)) => {
                self.account = Some(account);
                if let Err(error) = self.start("models", None) {
                    self.error = Some(error);
                }
            }
            Ok(Reply::Models(ids)) => return Some(ids),
            Ok(Reply::Answer(turn, continuing)) => {
                chat.proposals.clear();
                if !continuing {
                    match chat.prepare(&turn.answer) {
                        Ok(edits) => chat.proposals = edits,
                        Err(error) => self.error = Some(error.into()),
                    }
                    chat.files.clear();
                }
                chat.restored = false;
                chat.history.push(turn);
                chat.output = None;
                if !continuing {
                    chat.draft.clear();
                }
            }
        }
        None
    }

    fn command(&self) -> Option<&str> {
        self.chats.get(self.current)?.suggestion("```sh")
    }

    fn snapshot(&mut self, models: Option<Vec<String>>, alt: bool) -> Value {
        self.changed = false;
        let chat = self.chats.get(self.current);
        let titles: Vec<_> = self
            .chats
            .iter()
            .enumerate()
            .map(|(i, c)| c.title(i))
            .collect();
        let files: Vec<_> = chat
            .into_iter()
            .flat_map(|c| &c.files)
            .map(|f| json!({"path":f.path,"text":f.masked}))
            .collect();
        let edits: Vec<_> = chat
            .into_iter()
            .flat_map(|c| &c.proposals)
            .map(|p| json!({"path":p.path,"preview":p.preview}))
            .collect();
        let undo: Vec<_> = chat
            .into_iter()
            .flat_map(|c| &c.saved)
            .map(|(path, _)| path)
            .collect();
        json!({
            "event":self.event.take(), "files":files, "edits":edits,"undo":undo,
            "writing":self.request.as_ref().is_some_and(|r| r.writing),
            "readFile":chat.and_then(|c| c.suggestion("```read_file")),
            "directory":chat.and_then(|c| c.suggestion("```list_directory")),
            "enabled":chat.is_some(), "provider":self.provider, "base":self.base,
            "model":self.model, "hasKey":self.account.is_some() || !self.key.is_empty(), "models":models,
            "chats":titles, "current":self.current, "history":chat.map(|c| &c.history),
            "draft":chat.map(|c| &c.draft), "output":chat.and_then(|c| c.output.as_ref()),
            "command":self.command(), "running":self.running.is_some(), "pending":self.request.is_some(),
            "integrated":self.integrated, "ready":self.prompt && !alt, "notice":self.error,
        })
    }
}

impl Connection {
    pub(super) fn assistant_action(&mut self, args: &Value, store: &crate::store::Store, vault: uuid::Uuid) -> Result<Value, String> {
        let s = self
            .session
            .as_ref()
            .filter(|_| self.ready)
            .ok_or("Disconnected")?;
        let local = self.source == Some(crate::workspace_template::Target::Local);
        let a = &mut self.assistant;
        let action = text(args, "action");
        let alt = self.screen.alt_screen();
        if action == "poll" {
            let models = a.poll();
            return Ok(if a.changed {
                a.snapshot(models, alt)
            } else {
                json!({})
            });
        }
        if action == "state" {
            let mut state = a.snapshot(None, alt);
            state["local"] = json!(local);
            return Ok(state);
        }
        if action == "interrupt" && a.running.is_some() {
            s.write_raw(vec![3]);
        } else if action == "disable" && !a.request.as_ref().is_some_and(|r| r.writing) {
            a.request = None;
            a.chats.clear();
            a.listing.clear();
            a.current = 0;
            a.capture = None;
            a.key = Default::default();
            a.base.clear();
            a.model.clear();
            a.provider = 0;
            a.account = None;
            a.error = None;
        } else if action == "enable" && a.chats.is_empty() {
            a.account = assistant::Account::load(store, vault, PROVIDERS[0].1)?;
            a.chats.push(Chat::default());
            a.base = PROVIDERS[0].2.to_owned();
        } else if !a.chats.is_empty() {
            if action == "cancel" && !a.request.as_ref().is_some_and(|r| r.writing) {
                a.request = None;
            } else if a.request.is_none() && a.running.is_none() {
                let chat = &mut a.chats[a.current];
                if action == "draft" {
                    chat.draft = text(args, "draft").to_owned();
                    return Ok(json!({}));
                }
                a.error = None;
                if let Some(draft) = args["draft"].as_str() {
                    chat.draft = assistant::masked_question(draft, &a.key);
                }
                match action {
                    "draftPage" if !local => {}
                    "preview" => {
                        return Ok(
                            json!({"message":assistant::masked_question(&chat.message(),&a.key)}),
                        )
                    }
                    "selection" | "output" => {
                        let output = if action == "selection" {
                            let selected = self
                                .screen
                                .selection_text()
                                .ok_or(tr("Select terminal text first"))?;
                            assistant::masked_question(&selected, &a.key)
                        } else {
                            assistant::recent_output(&self.screen, &a.key)
                        };
                        if output.is_empty() {
                            return Err(tr("No output").into());
                        }
                        chat.draft
                            .push_str(&format!("\n{}\n{}", tr("Terminal output:"), output));
                    }
                    "new" => {
                        a.current = a.chats.len();
                        a.chats.push(Chat::default());
                    }
                    "switch" => {
                        if let Some(i) = args["index"]
                            .as_u64()
                            .filter(|i| (*i as usize) < a.chats.len())
                        {
                            a.current = i as usize;
                        }
                    }
                    "clear" => *chat = Chat::default(),
                    "rename" => {
                        let title = text(args, "title").trim();
                        if !title.is_empty() {
                            chat.title = Some(
                                assistant::masked_question(title, &a.key)
                                    .chars()
                                    .take(128)
                                    .collect(),
                            );
                        }
                    }
                    "save" | "archive" | "restore" | "delete" => {
                        let archive = self.archive.clone().ok_or("Disconnected")?;
                        match action {
                            "save" => {
                                let key = a.key.clone();
                                let title = chat.title(a.current);
                                let turns = chat.history.clone();
                                a.task(true, move || {
                                    archive
                                        .save(&title, turns, &key, None)
                                        .map(|_| Reply::Saved)
                                });
                            }
                            "archive" => {
                                let query = text(args, "query").to_owned();
                                a.task(false, move || {
                                    archive
                                        .list(&query)
                                        .map(|l| Reply::Archive(l.entries, l.unreadable))
                                });
                            }
                            _ => {
                                let version = a
                                    .listing
                                    .iter()
                                    .find(|e| e.id.to_string() == text(args, "saved"))
                                    .ok_or(tr("Could not open this saved chat."))?
                                    .version();
                                if action == "restore" {
                                    a.task(false, move || {
                                        archive.open(version.id).map(Reply::Restored)
                                    });
                                } else {
                                    a.task(true, move || {
                                        archive.delete(version)?;
                                        let listing = archive.list("")?;
                                        Ok(Reply::Archive(listing.entries, listing.unreadable))
                                    });
                                }
                            }
                        }
                    }
                    "browse" | "attach" if !local => {
                        let path = text(args, "path").to_owned();
                        if !(path.starts_with('/') || action == "browse" && path.is_empty())
                            || path.chars().any(char::is_control)
                        {
                            return Err(tr("Absolute path on server").into());
                        }
                        if action == "browse" {
                            let rx = s.browse((!path.is_empty()).then_some(path));
                            a.task(false, move || {
                                let (path, entries) = futures::executor::block_on(rx)
                                    .map_err(|_| tr("SFTP is not connected."))??;
                                Ok(Reply::Folder(path, entries))
                            });
                        } else {
                            if chat.files.iter().any(|f| f.path == path) {
                                return Err(tr("This file is already attached.").into());
                            }
                            let rx = s.text_file(path.clone(), None);
                            a.task(false, move || {
                                let value = futures::executor::block_on(rx)
                                    .map_err(|_| tr("SFTP is not connected."))??;
                                Ok(Reply::File(
                                    path,
                                    value.ok_or(tr("SFTP is not connected."))?,
                                ))
                            });
                        }
                    }
                    "detach" | "discard" | "apply" | "undo" if !local => {
                        let path = text(args, "path");
                        let index = args["index"].as_u64().ok_or("Invalid selection")? as usize;
                        let invalid = tr("Edit not applied");
                        match action {
                            "detach" => {
                                chat.files
                                    .get(index)
                                    .filter(|f| f.path == path)
                                    .ok_or(invalid)?;
                                chat.files.remove(index);
                            }
                            "undo" => {
                                let (_, undo) = chat
                                    .saved
                                    .get(index)
                                    .filter(|(p, _)| p == path)
                                    .ok_or(invalid)?;
                                let undo = undo.clone();
                                let edit = s.editor_file(path.to_owned());
                                a.task(true, move || {
                                    use crate::editor_file::{Access, Request};
                                    let current = edit(Request {
                                        access: Access::User,
                                        save: None,
                                    })?
                                    .ok_or(invalid)?;
                                    let save = Some(undo.restore(current)?);
                                    edit(Request {
                                        access: Access::User,
                                        save,
                                    })?;
                                    Ok(Reply::Undone(index))
                                });
                            }
                            _ => {
                                let proposal = chat
                                    .proposals
                                    .get(index)
                                    .filter(|p| p.path == path)
                                    .ok_or(invalid)?;
                                if action == "discard" {
                                    chat.proposals.remove(index);
                                } else {
                                    let save = (
                                        proposal.undo.original_digest().to_owned(),
                                        proposal.updated.to_string(),
                                    );
                                    let rx = s.text_file(path.to_owned(), Some(save));
                                    a.task(true, move || {
                                        futures::executor::block_on(rx).map_err(|_| {
                                            tr("Connection closed. Check the file before retrying.")
                                        })??;
                                        Ok(Reply::Applied(index))
                                    });
                                }
                            }
                        }
                    }
                    "configure" | "models" => {
                        let index = args["provider"].as_u64().ok_or("Invalid provider")? as usize;
                        let &(_, kind, url) = PROVIDERS.get(index).ok_or("Invalid provider")?;
                        let base = if kind.configurable() {
                            text(args, "base").trim()
                        } else {
                            url
                        };
                        let changed = index != a.provider || a.base != base;
                        let key = if kind.configurable() {
                            text(args, "key")
                        } else {
                            ""
                        };
                        if changed || !key.is_empty() && key != a.key.as_str() {
                            a.account = assistant::Account::load(store, vault, kind)?;
                            let draft = assistant::masked_question(&chat.draft, &a.key);
                            a.chats = vec![Chat {
                                draft,
                                ..Default::default()
                            }];
                            a.current = 0;
                            a.key = Zeroizing::new(key.to_owned());
                        }
                        a.provider = index;
                        a.base = base.to_owned();
                        a.model = text(args, "model").trim().to_owned();
                        if action == "models" {
                            a.start(action, None)?;
                        }
                    }
                    "login" if PROVIDERS[a.provider].1.subscription() && a.account.is_none() => {
                        let (url, login) =
                            assistant::Login::begin(PROVIDERS[a.provider].1, text(args, "input"))?;
                        a.model = text(args, "model").trim().to_owned();
                        if let Some(url) = url {
                            a.event = Some(json!({"login":url}));
                        }
                        if login.is_some() {
                            a.start(action, login.map(|login| (login, store.clone(), vault)))?;
                        }
                    }
                    "logout" if PROVIDERS[a.provider].1.subscription() => {
                        if let Some(account) = &a.account {
                            account.logout()?;
                        }
                        a.account = None;
                        a.chats = vec![Chat::default()];
                        a.current = 0;
                        a.key = Default::default();
                    }
                    "send" | "continue" => a.start(action, None)?,
                    "integrate" if !alt && !a.integrated => {
                        a.scanner = Some(Scanner::default());
                        let install = if local {
                            r#"test -n "$KSH_VERSION" && { printf '\033]4545;B\007'; PS1='$(printf "\033]4545;CommandExited;%s\007\033]4545;ShellPromptEnds\007" "$?" >&2)'"$PS1"; }"#.to_owned()
                        } else {
                            crate::shell_integration::install_line(false)
                        };
                        s.write(&crate::terminal::paste_bytes(
                            install.trim_end_matches('\r'),
                            self.screen.bracketed_paste(),
                        ));
                        s.write(b"\r");
                    }
                    "run" if !alt && a.integrated && a.prompt => {
                        let command = a
                            .command()
                            .filter(|c| *c == text(args, "command"))
                            .ok_or("Invalid command")?
                            .to_owned();
                        a.prompt = false;
                        if local {
                            let encoded = STANDARD.encode(&command);
                            s.run_command(&format!(
                                "printf '\\033]4545;CommandStarted;{encoded}\\007'; {command}"
                            ));
                        } else {
                            s.run_command(&command);
                        }
                        a.running = Some(command);
                    }
                    _ => return Err(tr("Shell did not confirm the command").into()),
                }
            }
        }
        Ok(a.snapshot(None, alt))
    }
}
