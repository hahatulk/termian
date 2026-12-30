use super::*;
use crate::ui::{
    dialog::{self, Kind},
    text_input::{self, Mode},
};
use futures::{
    channel::{mpsc::UnboundedSender, oneshot},
    StreamExt,
};
use gpui::{ClipboardItem, KeyDownEvent, PathPromptOptions, Window};
use std::path::PathBuf;
use termian_native::{
    editor_file,
    remote_fs::{
        explorer::{self, Action, Event},
        Operation,
    },
    transfer::{Control, Direction, Job},
};

type Selection = Vec<(String, Entry)>;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Command {
    Menu,
    Open,
    Terminal,
    External,
    Copy,
    Cut,
    Paste,
    CopyPath,
    Download,
    Backup,
    Upload,
    Folder,
    File,
    Rename,
    Delete,
    Permissions,
    Compress,
    Extract,
    Link,
    Refresh,
    Search,
    Usage,
    Path,
}
use Command::*;

const MENU: &[(Command, &str, &str)] = &[
    (Open, "Open", "Enter"),
    (External, "Open with...", ""),
    (Terminal, "Open terminal here", ""),
    (Cut, "Cut", "X"),
    (Copy, "Copy", "C"),
    (Paste, "Paste", "V"),
    (CopyPath, "Copy path", ""),
    (Download, "Download", ""),
    (Backup, "Back up locally", ""),
    (Upload, "Upload", ""),
    (Compress, "Compress", ""),
    (Extract, "Extract", ""),
    (Folder, "New folder", ""),
    (File, "New file", ""),
    (Link, "Create hard link", ""),
    (Refresh, "Refresh", "F5"),
    (Rename, "Rename", "F2"),
    (Delete, "Delete", "Del"),
    (Permissions, "Edit permissions", ""),
    (Search, "Search", ""),
    (Usage, "Disk usage", ""),
    (Path, "Go to folder", ""),
    (Menu, "File actions", ""),
];

impl Command {
    fn label(self) -> &'static str {
        tr(MENU.iter().find(|row| row.0 == self).unwrap().1)
    }
}

struct ExternalEdit {
    remote: String,
    local: tempfile::TempDir,
    name: String,
    digest: String,
}

#[derive(Default)]
pub(super) struct Tools {
    pub selected: Selection,
    pub detached: bool,
    pub sort: usize,
    pub reverse: bool,
    pub usage: bool,
    results: Option<Selection>,
    clipboard: Option<(Selection, bool)>,
    prompt: Option<Command>,
    input: String,
    progress: Option<String>,
    conflict: Option<(String, oneshot::Sender<bool>)>,
    retry: Option<String>,
    control: Option<UnboundedSender<Control>>,
    external: Option<ExternalEdit>,
}
impl Tools {
    pub fn reset_view(&mut self) {
        self.selected.clear();
        self.results = None;
        self.prompt = None;
        self.input.clear();
    }
    pub fn occupied(&self) -> bool {
        self.progress.is_some() || self.prompt.is_some()
    }
    fn enabled(&self, cmd: Command) -> bool {
        if self.progress.is_some() {
            return false;
        }
        let single = self.selected.len() == 1;
        let any = !self.selected.is_empty();
        match cmd {
            Terminal => single && self.selected[0].1.is_dir,
            External => single && !self.selected[0].1.is_dir && self.external.is_none(),
            Link => single && !self.selected[0].1.is_dir,
            Open | Rename => single,
            Copy | Cut | CopyPath | Download | Delete | Backup | Permissions | Compress => any,
            Extract => {
                any && self.selected.iter().all(|(_, e)| {
                    !e.is_dir
                        && [
                            ".zip", ".tar", ".tar.gz", ".tgz", ".tar.xz", ".txz", ".tar.bz2",
                            ".tbz2",
                        ]
                        .iter()
                        .any(|suffix| e.name.to_lowercase().ends_with(suffix))
                })
            }
            Paste => self.clipboard.is_some(),
            _ => true,
        }
    }
}

fn jobs(selection: &Selection, to: &str) -> Vec<Job> {
    selection
        .iter()
        .map(|(path, e)| {
            explorer::job(
                Direction::Download,
                files::parent(path).unwrap(),
                to.into(),
                e.name.clone(),
                e.is_dir,
            )
        })
        .collect()
}

use explorer::mode;

impl TerminalView {
    fn destination(&self) -> String {
        let t = &self.explorer.tools;
        match t.selected.as_slice() {
            [(p, e)] if e.is_dir => p.clone(),
            [(p, _)] => files::parent(p).unwrap(),
            _ => self.explorer.path.clone().unwrap_or_default(),
        }
    }
    pub(super) fn explorer_command(
        &mut self,
        cmd: Command,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.closed || !self.explorer.open || !self.explorer.tools.enabled(cmd) {
            return;
        }
        let Some(root) = self.explorer.path.clone() else {
            return;
        };
        window.focus(&self.explorer_focus);
        let dest = self.destination();
        let tools = &mut self.explorer.tools;
        let selected = tools.selected.clone();
        let first = selected.first();
        self.explorer.error = None;
        tools.prompt = None;
        match cmd {
            Refresh => self.explorer_navigate(Some(root), cx),
            Open => {
                let (p, e) = first.unwrap();
                if e.is_dir {
                    self.explorer_navigate(Some(p.clone()), cx)
                } else {
                    self.explorer_open_file(p.clone(), cx)
                }
            }
            Terminal => cx.emit(TerminalEvent::ExplorerTerminal(dest)),
            External | Upload | Download | Backup => self.pick_explorer(cmd, dest, selected, cx),
            CopyPath => cx.write_to_clipboard(ClipboardItem::new_string(
                selected
                    .iter()
                    .map(|(path, _)| path.as_str())
                    .collect::<Vec<_>>()
                    .join("\n"),
            )),
            Copy | Cut => tools.clipboard = Some((selected, cmd == Cut)),
            Paste => {
                let (items, cut) = tools.clipboard.as_ref().unwrap();
                let action = if *cut {
                    Action::Change(
                        items
                            .iter()
                            .map(|(p, e)| Operation::Rename {
                                from: p.clone(),
                                to: files::join(&dest, &e.name),
                            })
                            .collect(),
                    )
                } else {
                    Action::Copy(jobs(items, &dest))
                };
                let cut = *cut;
                self.run_explorer(action, cut, cx);
            }
            Usage => self.run_explorer(Action::Usage(dest), false, cx),
            Extract => self.run_explorer(Action::Extract(jobs(&selected, "")), false, cx),
            _ => {
                text_input::reset(cx);
                tools.prompt = Some(cmd);
                tools.input = match cmd {
                    Rename => first.unwrap().1.name.clone(),
                    Path => root,
                    Compress => format!("{}.zip", first.unwrap().1.name),
                    Permissions => format!("{:03o}", first.unwrap().1.mode.unwrap_or(0o644)),
                    _ => String::new(),
                };
            }
        }
        cx.notify();
    }

    fn submit_explorer(&mut self, cx: &mut Context<Self>) {
        let dir = self.destination();
        let t = &self.explorer.tools;
        let Some(cmd) = t.prompt else { return };
        let name = t.input.clone();
        let first = t.selected.first();
        if matches!(cmd, File | Folder | Rename | Link | Compress)
            && (!files::valid_entry_name(&name) || name.chars().any(char::is_control))
        {
            self.explorer.error = Some(tr("Invalid file name").into());
            cx.notify();
            return;
        }
        let action = match cmd {
            Search if !name.trim().is_empty() => Action::Search(dir, name),
            Path if name.starts_with('/') && !name.chars().any(char::is_control) => {
                return self.explorer_navigate(Some(name), cx)
            }
            File => Action::Create(files::join(&dir, &name)),
            Folder => Action::Change(vec![Operation::MakeDir(files::join(&dir, &name))]),
            Link | Rename | Compress => {
                let from = first.unwrap().0.clone();
                let parent = files::parent(&from).unwrap();
                let to = files::join(&parent, &name);
                match cmd {
                    Rename => Action::Change(vec![Operation::Rename { from, to }]),
                    Link => Action::Hardlink(from, to),
                    _ => Action::Compress(
                        jobs(&t.selected, ""),
                        if name.ends_with(".zip") || name.ends_with(".tar.gz") {
                            to
                        } else {
                            format!("{to}.zip")
                        },
                    ),
                }
            }
            Delete => Action::Change(
                t.selected
                    .iter()
                    .map(|(p, e)| Operation::Remove {
                        path: p.clone(),
                        is_dir: e.is_dir,
                    })
                    .collect(),
            ),
            Permissions if mode(&name).is_some() => Action::Change(
                t.selected
                    .iter()
                    .map(|(p, _)| Operation::Chmod {
                        path: p.clone(),
                        mode: mode(&name).unwrap(),
                    })
                    .collect(),
            ),
            _ => {
                self.explorer.error = Some(tr("Invalid value").into());
                cx.notify();
                return;
            }
        };
        self.run_explorer(action, false, cx);
    }

    fn run_explorer(&mut self, action: Action, cut: bool, cx: &mut Context<Self>) {
        if self.explorer.tools.progress.is_some() || self.closed {
            return;
        }
        let usage = matches!(action, Action::Usage(_));
        let refresh = !matches!(&action, Action::Usage(_) | Action::Search(..))
            && !matches!(&action,Action::Transfer(items) if items.iter().all(|j|j.direction==Direction::Download));
        let mut events = self.session.explore(action);
        let generation = self.explorer.connection;
        self.explorer.tools.prompt = None;
        self.explorer.tools.progress = Some(tr("Loading…").into());
        self.explorer.error = None;
        cx.notify();
        cx.spawn(async move |this, cx| loop {
            let event = events
                .next()
                .await
                .unwrap_or_else(|| Event::Done(Err(tr("SFTP is not connected.").into())));
            let done = matches!(event, Event::Done(_));
            if !this
                .update(cx, |v, cx| {
                    if v.explorer.connection != generation {
                        return false;
                    }
                    let t = &mut v.explorer.tools;
                    match event {
                        Event::Control(c) => t.control = Some(c),
                        Event::Conflict(path, tx) => t.conflict = Some((path, tx)),
                        Event::Progress(text) => t.progress = Some(text),
                        Event::Retry(error) => t.retry = Some(error),
                        Event::Results(results) => {
                            t.results = Some(results);
                            t.selected.clear();
                            t.usage = usage;
                        }
                        Event::Done(result) => {
                            t.progress = None;
                            t.conflict = None;
                            t.retry = None;
                            t.control = None;
                            if cut && result.is_ok() {
                                t.clipboard = None;
                            }
                            if refresh {
                                v.explorer_navigate(v.explorer.path.clone(), cx);
                            }
                            v.explorer.error = result.err();
                        }
                    }
                    cx.notify();
                    true
                })
                .unwrap_or(false)
                || done
            {
                break;
            }
        })
        .detach();
    }

    fn pick_explorer(
        &mut self,
        cmd: Command,
        dest: String,
        selected: Selection,
        cx: &mut Context<Self>,
    ) {
        let generation = self.explorer.connection;
        let prompt = cx.prompt_for_paths(PathPromptOptions {
            files: matches!(cmd, Upload | External),
            directories: cmd != External,
            multiple: cmd == Upload,
            prompt: Some(
                if cmd == External {
                    tr("Choose application")
                } else {
                    cmd.label()
                }
                .into(),
            ),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = prompt.await else {
                return;
            };
            let Some(path) = paths.first() else { return };
            let _ = this.update(cx, |v, cx| {
                if v.closed
                    || !v.explorer.open
                    || v.explorer.connection != generation
                    || v.explorer.tools.occupied()
                {
                    return;
                }
                match cmd {
                    Upload => v.explorer_upload(&paths, &dest, cx),
                    External => v.external_edit(path.clone(), selected[0].clone(), cx),
                    _ => {
                        let Some(dir) = path.to_str() else { return };
                        let mut batch = jobs(&selected, dir);
                        if cmd == Backup {
                            let now = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
                            for j in &mut batch {
                                j.planned.target.push_str(&format!("-{now}.bak"));
                            }
                        }
                        v.run_explorer(Action::Transfer(batch), false, cx)
                    }
                }
            });
        })
        .detach();
    }
    pub(super) fn explorer_upload(
        &mut self,
        paths: &[PathBuf],
        dest: &str,
        cx: &mut Context<Self>,
    ) {
        if self.explorer.tools.occupied() {
            return;
        }
        let mut batch = Vec::new();
        for path in paths {
            let (Some(parent), Some(name)) = (
                path.parent().and_then(|p| p.to_str()),
                path.file_name().and_then(|n| n.to_str()),
            ) else {
                return;
            };
            batch.push(explorer::job(
                Direction::Upload,
                parent.into(),
                dest.into(),
                name.into(),
                path.is_dir(),
            ));
        }
        self.run_explorer(Action::Transfer(batch), false, cx)
    }

    fn external_edit(
        &mut self,
        app: PathBuf,
        (remote, entry): (String, Entry),
        cx: &mut Context<Self>,
    ) {
        if !files::valid_local_name(&entry.name) {
            self.explorer.error = Some(tr("Invalid file name").into());
            cx.notify();
            return;
        }
        let generation = self.explorer.connection;
        self.explorer.tools.progress = Some(tr("Loading…").into());
        let reply = self.session.text_file(remote.clone(), None);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let text = reply
                .await
                .unwrap_or_else(|_| Err(tr("SFTP is not connected.").into()));
            let _ = this.update(cx, |v, cx| {
                if v.explorer.connection != generation {
                    return;
                }
                let result = (|| -> Result<ExternalEdit, String> {
                    let text = text?.ok_or("Missing file contents")?;
                    let local = tempfile::tempdir().map_err(|e| e.to_string())?;
                    let file = local.path().join(&entry.name);
                    std::fs::write(&file, &text).map_err(|e| e.to_string())?;
                    termian_native::edits::open_path(&file, Some(&app))?;
                    Ok(ExternalEdit {
                        remote,
                        local,
                        name: entry.name,
                        digest: editor_file::digest(&text),
                    })
                })();
                v.explorer.tools.progress = None;
                match result {
                    Ok(edit) => v.explorer.tools.external = Some(edit),
                    Err(e) => v.explorer.error = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn upload_edit(&mut self, cx: &mut Context<Self>) {
        let Some(edit) = self.explorer.tools.external.as_ref() else {
            return;
        };
        let path = edit.local.path().join(&edit.name);
        let text = match editor_file::local(
            &path,
            editor_file::Request {
                access: editor_file::Access::User,
                save: None,
            },
        ) {
            Ok(Some(text)) => text,
            Err(error) => {
                self.explorer.error = Some(error);
                cx.notify();
                return;
            }
            _ => return,
        };
        let request = self
            .session
            .text_file(edit.remote.clone(), Some((edit.digest.clone(), text)));
        let generation = self.explorer.connection;
        self.explorer.tools.progress = Some(tr("Upload").into());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = request
                .await
                .unwrap_or_else(|_| Err(tr("SFTP is not connected.").into()));
            let _ = this.update(cx, |v, cx| {
                if v.explorer.connection != generation {
                    return;
                }
                v.explorer.tools.progress = None;
                match result {
                    Ok(_) => {
                        v.explorer.tools.external = None;
                        v.explorer_navigate(v.explorer.path.clone(), cx);
                    }
                    Err(e) => v.explorer.error = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn answer_transfer(&mut self, yes: bool, cx: &mut Context<Self>) {
        let t = &mut self.explorer.tools;
        if let Some((_, tx)) = t.conflict.take() {
            let _ = tx.send(yes);
        } else if let Some(control) = &t.control {
            let _ = control.unbounded_send(if yes { Control::Retry } else { Control::Cancel });
            t.retry = None;
        }
        cx.notify();
    }

    pub(super) fn explorer_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = &event.keystroke;
        let name = key.key.as_str();
        let tools = &mut self.explorer.tools;
        if name == "escape" {
            if tools.progress.is_some() {
                self.answer_transfer(false, cx);
            } else if tools.prompt.take().is_none() {
                if tools.results.is_some() {
                    tools.reset_view();
                } else {
                    self.focus(window);
                }
            }
        } else if tools.progress.is_some() {
            return;
        } else if let Some(cmd) = tools.prompt.filter(|c| *c != Menu) {
            if name == "enter" {
                self.submit_explorer(cx)
            } else if cmd != Delete {
                text_input::edit(
                    "explorer-input",
                    Some(&mut tools.input),
                    key,
                    Mode::Line,
                    cx,
                );
            }
        } else if text_input::command(key) && name == "a" {
            tools.selected = tools.results.clone().unwrap_or_else(|| {
                let Some(path) = &self.explorer.path else {
                    return vec![];
                };
                self.explorer
                    .folders
                    .get(path)
                    .and_then(|r| r.as_ref().ok())
                    .map(|entries| {
                        entries
                            .iter()
                            .map(|e| (files::join(path, &e.name), e.clone()))
                            .collect()
                    })
                    .unwrap_or_default()
            });
        } else if name == "backspace" || name == "up" && key.modifiers.alt {
            if let Some(parent) = self.explorer.path.as_deref().and_then(files::parent) {
                self.explorer_navigate(Some(parent), cx);
            }
        } else {
            let cmd = match (name, text_input::command(key), key.modifiers.shift) {
                ("c", true, true) => CopyPath,
                ("c", true, _) => Copy,
                ("x", true, _) => Cut,
                ("v", true, _) => Paste,
                ("f", true, _) => Search,
                ("n", true, true) => Folder,
                ("n", true, false) => File,
                ("enter", _, _) if key.modifiers.alt => Permissions,
                ("enter" | "f4", _, _) => Open,
                ("f2", _, _) => Rename,
                ("delete", _, _) => Delete,
                ("f5", _, _) => Refresh,
                _ => return,
            };
            self.explorer_command(cmd, window, cx);
        }
        cx.stop_propagation();
        cx.notify();
    }

    pub(super) fn explorer_button(
        &self,
        cmd: Command,
        image: &'static str,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let active = self.explorer.tools.enabled(cmd) && self.explorer.path.is_some();
        let label = MENU.iter().find(|row| row.0 == cmd).unwrap().1;
        button(label, image, label, self.chrome().text)
            .when(!active, |d| d.opacity(0.4))
            .when(active, |d| {
                d.on_click(cx.listener(move |v, _, window, cx| v.explorer_command(cmd, window, cx)))
            })
    }

    pub(super) fn explorer_toolbar(&self, cx: &Context<Self>) -> Div {
        let t = &self.explorer.tools;
        let chrome = self.chrome();
        let mut tools = div().flex().flex_wrap().gap_1().flex_none();
        for (command, image) in [
            (Search, "search"),
            (Folder, "folder"),
            (File, "file"),
            (Upload, "upload"),
            (Download, "download"),
            (Open, "edit"),
            (Rename, "rename"),
            (Delete, "trash"),
            (Compress, "archive"),
            (Extract, "extract"),
            (Permissions, "privacy_lock"),
            (Usage, "grid"),
        ] {
            tools = tools.child(self.explorer_button(command, image, cx));
        }
        let mut labels = div().flex().items_center().gap_1().px_1().flex_none();
        for (index, title) in ["Name", "File Type", "Size"].into_iter().enumerate() {
            let mark = if t.sort != index {
                ""
            } else if t.reverse {
                " ▾"
            } else {
                " ▴"
            };
            labels = labels.child(
                div()
                    .id(title)
                    .truncate()
                    .text_xs()
                    .text_color(rgb(chrome.muted))
                    .icon_feedback()
                    .when(index == 0, |d| d.flex_1())
                    .when(index == 1, |d| d.w(px(56.)))
                    .when(index == 2, |d| d.w(px(64.)).text_right())
                    .child(format!("{}{mark}", tr(title)))
                    .on_click(cx.listener(move |v, _, _, cx| {
                        let t = &mut v.explorer.tools;
                        t.reverse = t.sort == index && !t.reverse;
                        t.sort = index;
                        cx.notify();
                    })),
            );
        }
        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap_1()
            .child(tools)
            .child(labels)
    }

    pub(super) fn explorer_footer(&self, cx: &Context<Self>) -> Div {
        let t = &self.explorer.tools;
        let mut bar = div().flex_none().flex().flex_col().gap_1().text_xs();
        if let Some(edit) = &t.external {
            bar = bar
                .child(div().truncate().child(edit.remote.clone()))
                .child(
                    div()
                        .flex()
                        .gap_1()
                        .child(
                            dialog::button(
                                "explorer-save",
                                tr("Upload"),
                                Kind::Accent,
                                t.occupied(),
                            )
                            .when(!t.occupied(), |d| {
                                d.on_click(cx.listener(|v, _, _, cx| v.upload_edit(cx)))
                            }),
                        )
                        .child(
                            dialog::button(
                                "explorer-discard",
                                tr("Discard"),
                                Kind::Regular,
                                t.occupied(),
                            )
                            .when(!t.occupied(), |d| {
                                d.on_click(cx.listener(|v, _, _, cx| {
                                    v.explorer.tools.external = None;
                                    cx.notify()
                                }))
                            }),
                        ),
                );
        }
        if t.results.is_some() && !t.occupied() {
            bar = bar.child(
                dialog::button("explorer-back", tr("Back folder"), Kind::Regular, false).on_click(
                    cx.listener(|v, _, _, cx| {
                        v.explorer.tools.reset_view();
                        cx.notify();
                    }),
                ),
            );
        }
        bar.child(
            dialog::checkbox(
                "explorer-follow",
                tr("Follow terminal directory"),
                !t.detached,
            )
            .on_click(cx.listener(|v, _, _, cx| {
                v.explorer.tools.detached = !v.explorer.tools.detached;
                if !v.explorer.tools.detached && !v.explorer.tools.occupied() {
                    v.reload_explorer(cx);
                }
                cx.notify();
            })),
        )
    }

    pub(super) fn explorer_panel(&self, cx: &Context<Self>) -> Option<Div> {
        let t = &self.explorer.tools;
        let chrome = self.chrome();
        let mut panel = div().flex().flex_col().gap_1();
        if let Some(progress) = &t.progress {
            let ask = t.conflict.is_some() || t.retry.is_some();
            let text = if let Some((path, _)) = &t.conflict {
                format!("{}: {path}", tr("Replace existing item"))
            } else {
                t.retry.as_ref().unwrap_or(progress).clone()
            };
            panel = panel.child(status(text));
            if ask {
                panel = panel.child(
                    dialog::button(
                        "explorer-yes",
                        tr(if t.conflict.is_some() {
                            "Replace"
                        } else {
                            "Retry"
                        }),
                        Kind::Accent,
                        false,
                    )
                    .on_click(cx.listener(|v, _, _, cx| v.answer_transfer(true, cx))),
                );
            }
            if ask || t.control.is_some() {
                panel = panel.child(
                    dialog::button("explorer-abort", tr("Cancel"), Kind::Regular, false)
                        .on_click(cx.listener(|v, _, _, cx| v.answer_transfer(false, cx))),
                );
            }
        } else if let Some(cmd) = t.prompt {
            panel = panel.child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(cmd.label())
                    .child(
                        button("explorer-dismiss", "close", "Close", chrome.text).on_click(
                            cx.listener(|v, _, _, cx| {
                                v.explorer.tools.prompt = None;
                                cx.notify();
                            }),
                        ),
                    ),
            );
            if cmd == Menu {
                for &(action, label, shortcut) in MENU {
                    if action == Menu || !t.enabled(action) {
                        continue;
                    }
                    panel = panel.child(
                        div()
                            .id(label)
                            .px_2()
                            .rounded_md()
                            .h(px(30.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_between()
                            .icon_feedback()
                            .child(tr(label))
                            .child(div().text_xs().text_color(rgb(chrome.muted)).child(
                                if matches!(action, Cut | Copy | Paste) {
                                    if cfg!(target_os = "macos") {
                                        format!("⌘{shortcut}")
                                    } else {
                                        format!("Ctrl+{shortcut}")
                                    }
                                } else {
                                    shortcut.to_owned()
                                },
                            ))
                            .on_click(cx.listener(move |v, _, window, cx| {
                                v.explorer_command(action, window, cx)
                            })),
                    );
                }
            } else {
                if cmd == Delete {
                    panel = panel.child(status(tr("Delete selected items and their contents?")));
                    for (p, _) in &t.selected {
                        panel = panel.child(div().text_xs().child(p.clone()))
                    }
                } else {
                    if matches!(cmd, File | Folder | Search) {
                        panel = panel.child(status(self.destination()));
                    }
                    if cmd == Compress {
                        panel = panel.child(status(".zip / .tar.gz"));
                    }
                    let input = div()
                        .id("explorer-input")
                        .flex()
                        .flex_none()
                        .items_center()
                        .h(px(34.))
                        .px_2()
                        .rounded_md()
                        .bg(rgb(chrome.input))
                        .child(text_input::text(
                            "explorer-input",
                            &t.input,
                            "",
                            true,
                            Mode::Line,
                            cx,
                        ));
                    panel = panel.child(text_input::field(
                        input,
                        "explorer-input",
                        Mode::Line,
                        |v: &mut Self, w, _| w.focus(&v.explorer_focus),
                        cx,
                    ));
                    if cmd == Permissions {
                        let bits = mode(&t.input).unwrap_or_default();
                        let mut e = t.selected[0].1.clone();
                        e.mode = Some(bits);
                        panel = panel.child(status(e.permissions_label().unwrap_or_default()));
                        for (row, title) in ["Owner", "Group", "Others"].iter().enumerate() {
                            panel = panel.child(status(tr(title)));
                            let mut line = div().flex().flex_wrap().gap_1();
                            for (col, label) in ["Read", "Write", "Execute"].iter().enumerate() {
                                let bit = 0o400 >> (3 * row + col);
                                line = line.child(
                                    dialog::checkbox(
                                        &format!("mode-{bit}"),
                                        tr(label),
                                        bits & bit != 0,
                                    )
                                    .on_click(cx.listener(
                                        move |v, _, w, cx| {
                                            v.explorer.tools.input = format!("{:03o}", bits ^ bit);
                                            w.focus(&v.explorer_focus);
                                            cx.notify();
                                        },
                                    )),
                                );
                            }
                            panel = panel.child(line);
                        }
                    }
                }
                panel = panel.child(
                    dialog::button(
                        "explorer-confirm",
                        if cmd == Delete {
                            tr("Delete")
                        } else {
                            tr("Apply")
                        },
                        if cmd == Delete {
                            Kind::Error
                        } else {
                            Kind::Accent
                        },
                        false,
                    )
                    .on_click(cx.listener(|v, _, _, cx| v.submit_explorer(cx))),
                );
            }
        } else if let Some(results) = &t.results {
            panel = panel.child(status(if results.is_empty() {
                tr("No results")
            } else if t.usage {
                tr("Disk usage")
            } else {
                tr("Search")
            }));
            for (p, e) in results {
                panel = panel.child(self.explorer_row(p, e, 0, true, cx));
            }
        } else {
            return None;
        }
        Some(panel)
    }
}
