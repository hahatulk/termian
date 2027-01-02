use std::path::PathBuf;

use futures::channel::mpsc::UnboundedReceiver;
use serde_json::{json, Value};

use super::text;
use crate::{
    editor_file::{self, Access, Request},
    files::{self, Entry},
    remote_fs::explorer::{self, Action, Event},
    remote_fs::{Operation, RemoteEvent, RemoteFs, TransferId},
    transfer::{Control, Destination, Direction, Item, Job, Planned, TransferEvent},
};

pub(super) struct Browser {
    pub(super) id: String,
    pub(super) assistant: super::assistant::Assistant,
    pub(super) host: Option<u64>,
    pub(super) endpoint: crate::sftp_queue::Endpoint,
    direct: Option<crate::session::TaskResult<usize>>,
    pub(super) tab: Option<u64>,
    follow: bool,
    cwd: Option<String>,
    clipboard: Option<(String, Vec<Entry>, bool)>,
    task: Option<UnboundedReceiver<Event>>,
    control: Option<futures::channel::mpsc::UnboundedSender<Control>>,
    conflict: Option<futures::channel::oneshot::Sender<bool>>,
    batch: Option<String>,
    editing: Option<std::sync::mpsc::Receiver<Value>>,
    pub(super) remote: RemoteFs,
    events: UnboundedReceiver<RemoteEvent>,
    panel: files::Panel,
    pub(super) ready: bool,
    loading: bool,
    temp: tempfile::TempDir,
    transfer: Option<(TransferId, bool, String, bool)>,
    export: Option<(String, bool)>,
    preview: Option<u64>,
    next_preview: u64,
}

impl Browser {
    pub(super) fn archive(&self, store: &crate::store::Store, vault: uuid::Uuid) -> super::Archive {
        let ep = &self.endpoint;
        super::Archive::new(store, vault, self.host, self.host.is_none()
            .then_some((&ep.host, ep.port, Some(ep.username.as_str()))))
    }

    pub(super) fn new(
        mut remote: RemoteFs,
        root: PathBuf,
        show_hidden: bool,
        host: Option<u64>,
        tab: Option<u64>,
        endpoint: crate::sftp_queue::Endpoint,
    ) -> Result<Self, String> {
        let temp = tempfile::Builder::new()
            .prefix("sftp-")
            .tempdir_in(root)
            .map_err(|e| e.to_string())?;
        let events = remote
            .take_events()
            .ok_or("Could not display SFTP events.")?;
        let mut panel = files::Panel::new("/");
        panel.show_hidden = show_hidden;
        Ok(Self {
            id: uuid::Uuid::new_v4().to_string(),
            assistant: Default::default(),
            endpoint,
            direct: None,
            host,
            tab,
            follow: false,
            cwd: None,
            clipboard: None,
            task: None,
            control: None,
            conflict: None,
            batch: None,
            editing: None,
            remote,
            events,
            panel,
            ready: false,
            loading: true,
            temp,
            transfer: None,
            export: None,
            preview: None,
            next_preview: 0,
        })
    }

    pub(super) fn folder(&self, args: &Value) -> Result<String, String> {
        if !self.ready || self.loading {
            return Err("Wait for the folder listing.".into());
        }
        let name = text(args, "name");
        if name.is_empty() {
            return Ok(self.panel.path.clone());
        }
        let e = self
            .panel
            .entry(name)
            .filter(|e| e.is_dir && !e.is_link)
            .ok_or("Select a folder.")?;
        Ok(files::join(&self.panel.path, &e.name))
    }

    pub(super) fn direct(&mut self, to:&Browser, args:&Value) -> Result<Value,String> {
        if self.direct.is_some() || !self.ready || self.loading || self.panel.path!=text(args,"folderPath") {
            return Err("Wait for the folder listing.".into());
        }
        let dest = to.folder(&Value::Null)?;
        if dest!=text(args,"destination") { return Err("Folder changed.".into()); }
        let entries = args["names"].as_array().filter(|v|!v.is_empty()).ok_or("Select files.")?;
        let mut paths = Vec::new();
        for name in entries {
            let item = self.panel.entry(name.as_str().unwrap_or_default())
                .filter(|e| !e.is_link && !e.is_dir && files::valid_entry_name(&e.name))
                .ok_or("Select a regular file.")?;
            paths.push((files::join(&self.panel.path,&item.name),files::join(&dest,&item.name)));
        }
        self.direct = Some(self.remote.channels().direct(to.endpoint.clone(),paths));
        Ok(json!({}))
    }

    pub(super) fn follow(&mut self, enabled: bool) {
        self.follow = enabled;
        self.cwd = None;
    }

    fn start(&mut self, action: Action) {
        self.task = Some(self.remote.explore(action, self.temp.path().to_owned()));
    }

    fn refresh(&mut self) {
        self.loading = true;
        self.remote.list(&self.panel.path);
    }

    fn remove_stage(&self, name: &str, tree: bool) {
        let path = self.temp.path().join(name);
        let _ = if tree {
            std::fs::remove_dir_all(path)
        } else {
            std::fs::remove_file(path)
        };
    }

    fn listing(&self) -> Value {
        json!({"type":"listing", "path":self.panel.path,
            "canBack":self.panel.can_go_back(), "canForward":self.panel.can_go_forward(),
            "entries":self.panel.rows().iter().map(|e| json!({
                "name":e.name, "target":e.link_target, "folder":e.is_dir, "link":e.is_link, "hidden":e.is_hidden(),
                "size":e.size_label(), "modified":e.modified_label(),
                "mode":e.mode.map(|n| format!("{:03o}", n & 0o7777))
            })).collect::<Vec<_>>()
        })
    }

    pub(super) fn call(&mut self, op: &str, args: &Value) -> Result<Value, String> {
        if op == "filesHidden" {
            self.panel.show_hidden = args["enabled"] == true;
            return Ok(if self.ready && !self.loading {
                self.listing()
            } else {
                json!({})
            });
        }
        if op == "filesAnswer" {
            self.remote.answer(super::login_answer(args));
            return Ok(json!({}));
        }
        if op == "filesConflict" {
            if let Some(reply) = self.conflict.take() {
                let _ = reply.send(args["replace"] == true);
            }
            return Ok(json!({}));
        }
        if op == "filesControl" {
            if self.task.is_some() {
                if args["retry"] == true {
                    if let Some(control) = &self.control {
                        let _ = control.unbounded_send(Control::Retry);
                    }
                } else {
                    if let Some(control) = self.control.take() {
                        let _ = control.unbounded_send(Control::Cancel);
                    }
                    self.conflict = None;
                    self.task = None;
                    if self.batch.take().is_some() {
                        self.remove_stage("outgoing", true);
                    }
                    self.refresh();
                }
                return Ok(json!({}));
            }
            if let Some((id, _, _, _)) = self.transfer.as_ref() {
                let control = if args["retry"] == true {
                    Control::Retry
                } else {
                    Control::Cancel
                };
                self.remote.control(*id, control);
            }
            return Ok(json!({}));
        }
        if op == "filesRelease" {
            if let Some((name, tree)) = self.export.take() {
                self.remove_stage(&name, tree);
            }
            return Ok(json!({}));
        }
        if !self.ready {
            return Err("SFTP is not connected.".into());
        }
        if self.transfer.is_some()
            || self.export.is_some()
            || self.task.is_some()
            || self.editing.is_some()
        {
            return Err("Finish the current file transfer first.".into());
        }
        let entry = || {
            self.panel
                .entry(text(args, "name"))
                .ok_or("File not found.")
        };
        let name = |v| {
            if files::valid_entry_name(v) {
                Ok(v)
            } else {
                Err("Invalid file name.")
            }
        };
        let relative = |e: &Entry| files::join(&self.panel.path, &e.name);
        if self.loading
            && !matches!(
                op,
                "filesRefresh" | "filesUp" | "filesBack" | "filesForward"
            )
        {
            return Err("Wait for the folder listing.".into());
        }
        let root = self.panel.path.clone();
        if args["folderPath"].as_str().is_some_and(|p| p != root) {
            return Err("Folder changed.".into());
        }
        let selection = || -> Result<Vec<Entry>, String> {
            let names = args["names"]
                .as_array()
                .filter(|a| !a.is_empty())
                .ok_or("Select files.")?;
            names
                .iter()
                .map(|n| {
                    self.panel
                        .entry(n.as_str().unwrap_or_default())
                        .filter(|e| files::valid_entry_name(&e.name))
                        .cloned()
                        .ok_or_else(|| "File not found.".into())
                })
                .collect()
        };
        let jobs = |from: &str, to: &str, items: Vec<Entry>| -> Result<Vec<Job>, String> {
            items
                .into_iter()
                .map(|e| {
                    if e.is_link {
                        return Err("Select a regular file or folder.".into());
                    }
                    Ok(explorer::job(
                        Direction::Download,
                        from.into(),
                        to.into(),
                        e.name,
                        e.is_dir,
                    ))
                })
                .collect()
        };
        match op {
            "filesSort" => {
                self.panel.sort_by(match text(args, "by") {
                    "Type" => files::SortKey::Kind,
                    "Size" => files::SortKey::Size,
                    _ => files::SortKey::Name,
                });
                return Ok(self.listing());
            }
            "filesPath" => {
                let path = text(args, "path");
                if !path.starts_with('/') || path.contains('\0') {
                    return Err("Invalid path.".into());
                }
                self.panel.navigate(path.to_owned());
                self.refresh();
            }
            "filesCreate" => self.start(Action::Create(files::join(
                &root,
                name(text(args, "newName"))?,
            ))),
            "filesLink" => {
                let e = entry()?;
                if e.is_link || e.is_dir {
                    return Err("Select a regular file.".into());
                }
                self.start(Action::Hardlink(
                    relative(e),
                    files::join(&root, name(text(args, "newName"))?),
                ));
            }
            "filesSymlink" => {
                let from = relative(entry()?);
                self.start(Action::Symlink(from,files::join(&root,name(text(args,"newName"))?)));
            }
            "filesSearch" => self.start(Action::Search(root, text(args, "query").into())),
            "filesUsage" => self.start(Action::Usage(root)),
            "filesClipboard" => {
                self.clipboard = Some((root, selection()?, args["cut"] == true));
            }
            "filesPaste" => {
                let (from, items, cut) = self.clipboard.clone().ok_or("Clipboard is empty.")?;
                if from == root {
                    return Err("Choose a different destination.".into());
                }
                if cut {
                    let mut ops = Vec::new();
                    for e in items {
                        let source = files::join(&from, &e.name);
                        if root == source || root.starts_with(&format!("{source}/")) {
                            return Err("Choose a different destination.".into());
                        }
                        ops.push(Operation::Rename {
                            from: source,
                            to: relative(&e),
                        });
                    }
                    self.start(Action::Change(ops));
                    self.clipboard = None;
                } else {
                    self.start(Action::Copy(jobs(&from, &root, items)?));
                }
            }
            "filesCompress" => {
                let dest = name(text(args, "newName"))?;
                if !dest.ends_with(".zip") && !dest.ends_with(".tar.gz") {
                    return Err("Use .zip or .tar.gz.".into());
                }
                self.start(Action::Compress(
                    jobs(&root, "", selection()?)?,
                    files::join(&root, dest),
                ));
            }
            "filesExtract" => self.start(Action::Extract(jobs(&root, "", selection()?)?)),
            "filesBatch" => {
                let out = self.temp.path().join("outgoing");
                let jobs = jobs(&root, out.to_str().ok_or("Invalid path.")?, selection()?)?;
                std::fs::create_dir(&out).map_err(|e| e.to_string())?;
                let prefix = if args["backup"] == true {
                    "backup"
                } else {
                    "download"
                };
                self.batch = Some(format!(
                    "{prefix}-{}",
                    chrono::Local::now().format("%Y%m%d-%H%M%S")
                ));
                self.start(Action::Transfer(jobs));
            }
            "filesEdit" | "filesSave" => {
                let e = entry()?;
                if e.is_dir || e.is_link {
                    return Err("Select a regular file.".into());
                }
                if text(args, "path") != root {
                    return Err("Folder changed.".into());
                }
                let file = self.remote.editor_file(relative(e));
                let save = (op == "filesSave").then(|| {
                    (
                        text(args, "digest").to_owned(),
                        text(args, "text").to_owned(),
                    )
                });
                let (tx, rx) = std::sync::mpsc::channel();
                std::thread::Builder::new().spawn(move || {
                    let result = match file.request(Request {access: Access::User,save}) {
                        Ok(Some(content)) => json!({"type":"edit","digest":editor_file::digest(&content),"text":content}),
                        Ok(None) => json!({"type":"saved"}),
                        Err(error) => json!({"type":"editError","value":error}),
                    };
                    let _ = tx.send(result);
                }).map_err(|e|e.to_string())?;
                self.editing = Some(rx);
            }
            "filesUp" => {
                if self.panel.up() {
                    self.refresh();
                }
            }
            "filesBack" => {
                if self.panel.go_back() {
                    self.refresh();
                }
            }
            "filesForward" => {
                if self.panel.go_forward() {
                    self.refresh();
                }
            }
            "filesRefresh" => self.refresh(),
            "filesPreview" => {
                if self.loading {
                    return Err("Wait for the folder listing.".into());
                }
                if self.preview.is_some() {
                    return Err("Wait for the previous preview to finish.".into());
                }
                let e = entry()?;
                if e.is_dir || e.is_link || !files::valid_entry_name(&e.name) {
                    return Err("Select a regular file for preview.".into());
                }
                let path = relative(e);
                let offset = args["offset"].as_u64().ok_or("Invalid preview offset.")?;
                self.next_preview += 1;
                let request = self.next_preview;
                self.remote.preview(request, path, offset)?;
                self.preview = Some(request);
                return Ok(json!({"request":request.to_string()}));
            }
            "filesFolder" => {
                let e = entry()?;
                if !e.is_dir || e.is_link {
                    return Err("This entry is not a regular folder.".into());
                }
                self.panel.navigate(relative(e));
                self.refresh();
            }
            "filesMkdir" => self.remote.operate(vec![Operation::MakeDir(files::join(
                &self.panel.path,
                name(text(args, "newName"))?,
            ))]),
            "filesRename" => self.start(Action::Change(vec![Operation::Rename {
                from: relative(entry()?),
                to: files::join(&root, name(text(args, "newName"))?),
            }])),
            "filesDelete" | "filesChmod" => {
                let mut ops = Vec::new();
                for e in selection()? {
                    ops.push(if op == "filesDelete" {
                        Operation::Remove {
                            path: relative(&e),
                            is_dir: e.is_dir && !e.is_link,
                        }
                    } else {
                        if e.is_link {
                            return Err("Cannot edit permissions on a symbolic link.".into());
                        }
                        Operation::Chmod {
                            path: relative(&e),
                            mode: explorer::mode(text(args, "mode"))
                                .ok_or("Invalid permissions.")?,
                        }
                    });
                }
                self.start(Action::Change(ops));
            }
            "filesTemp" => {
                let tree = args["tree"] == true;
                let path = self
                    .temp
                    .path()
                    .join(if tree { "incoming-tree" } else { "incoming" });
                if tree {
                    self.remove_stage("incoming-tree", true);
                    std::fs::create_dir(&path).map_err(|e| e.to_string())?;
                }
                return Ok(json!({"path":path}));
            }
            "filesDownload" | "filesUpload" => {
                if self.loading {
                    return Err("Wait for the folder listing.".into());
                }
                let download = op == "filesDownload";
                let (src, dst, title, tree) = if download {
                    let e = entry()?;
                    if e.is_link || !files::valid_local_name(&e.name) {
                        return Err("Select a regular file or folder.".into());
                    }
                    (e.name.clone(), "outgoing".into(), e.name.clone(), e.is_dir)
                } else {
                    let target = name(text(args, "newName"))?.to_owned();
                    let tree = args["tree"] == true;
                    let source = if tree { "incoming-tree" } else { "incoming" };
                    std::fs::symlink_metadata(self.temp.path().join(source))
                        .map_err(|e| e.to_string())
                        .and_then(|m| {
                            if (tree && m.is_dir()) || (!tree && m.is_file()) {
                                Ok(())
                            } else {
                                Err("Upload source changed.".into())
                            }
                        })?;
                    (source.into(), target.clone(), target, tree)
                };
                let local = self.temp.path().to_str().ok_or("Invalid path.")?.to_owned();
                let remote = self.panel.path.clone();
                let (direction, source_dir, destination_dir) = if download {
                    (Direction::Download, remote, local)
                } else {
                    (Direction::Upload, local, remote)
                };
                let destination = if !download && args["replace"] == true {
                    Destination::Replace
                } else {
                    Destination::Create
                };
                let id = self.remote.transfer(Job {
                    direction,
                    source_dir,
                    destination_dir,
                    planned: Planned {
                        item: Item {
                            name: src,
                            is_dir: tree,
                        },
                        target: dst,
                        destination,
                    },
                });
                self.transfer = Some((id, download, title, tree));
            }
            _ => return Err("Unknown file operation.".into()),
        }
        Ok(json!({}))
    }

    pub(super) fn poll(&mut self, cwd: Option<&str>) -> Value {
        let mut events = Vec::new();
        if let Some(rx) = &mut self.direct {
            match rx.try_recv() {
                Ok(None) => {}
                result => {
                    self.direct = None;
                    let message = match result {
                        Ok(Some(Ok(count))) => format!("SHA-256: {count}"),
                        Ok(Some(Err(e))) => e,
                        _ => "Disconnected".to_owned(),
                    };
                    events.push(json!({"type":"transferDone","value":message}));
                }
            }
        }
        if self.follow
            && self.ready
            && !self.loading
            && self.task.is_none()
            && self.editing.is_none()
            && self.transfer.is_none()
            && self.export.is_none()
            && cwd != self.cwd.as_deref()
        {
            if let Some(path) = cwd {
                self.cwd = Some(path.to_owned());
                self.panel.navigate(path.to_owned());
                self.refresh();
            }
        }
        if let Some(rx) = &self.editing {
            let value = match rx.try_recv() {
                Ok(v) => Some(v),
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    Some(json!({"type":"editError","value":"Disconnected"}))
                }
                Err(_) => None,
            };
            if let Some(v) = value {
                self.editing = None;
                if v["type"] == "saved" {
                    self.refresh();
                }
                events.push(v);
            }
        }
        for _ in 0..32 {
            let Some(rx) = &mut self.task else { break };
            let event = match rx.try_recv() {
                Ok(e) => e,
                Err(e) if e.is_closed() => Event::Done(Err("Disconnected".into())),
                Err(_) => break,
            };
            match event {
                Event::Progress(value) => events.push(json!({"type":"progress","value":value})),
                Event::Control(control) => self.control = Some(control),
                Event::Retry(value) => events.push(json!({"type":"retry","value":value})),
                Event::Conflict(path, reply) => {
                    self.conflict = Some(reply);
                    events.push(json!({"type":"conflict","path":path}));
                }
                Event::Results(entries) => events.push(
                    json!({"type":"results","entries":entries.into_iter().map(|(path,e)|
                    json!({"path":path,"folder":e.is_dir,"size":files::format_size(e.size)})
                ).collect::<Vec<_>>()}),
                ),
                Event::Done(result) => {
                    self.task = None;
                    self.control = None;
                    self.conflict = None;
                    if let Some(title) = self.batch.take() {
                        if result.is_ok() {
                            self.export = Some(("outgoing".into(), true));
                            events.push(json!({"type":"export","name":title,"tree":true,"path":self.temp.path().join("outgoing")}));
                            break;
                        }
                        self.remove_stage("outgoing", true);
                    }
                    match result {
                        Err(error) => events.push(json!({"type":"error","value":error})),
                        Ok(()) => events.push(json!({"type":"transferDone","value":crate::language::text("Connected")})),
                    }
                    self.refresh();
                }
            }
        }
        for _ in 0..32 {
            let event = match self.events.try_recv() {
                Ok(event) => event,
                Err(e) if e.is_closed() && (self.ready || self.loading) => RemoteEvent::Closed(None),
                Err(_) => break,
            };
            match event {
                RemoteEvent::Login(event) => {
                    if let Some(value) = super::login_notice(event) {
                        events.push(value);
                    }
                }
                RemoteEvent::Connected { home, username } => {
                    self.endpoint.username = username;
                    self.ready = true;
                    let show_hidden = self.panel.show_hidden;
                    self.panel = files::Panel::new(&home);
                    self.panel.show_hidden = show_hidden;
                    self.refresh();
                    events.push(json!({"type":"connected"}));
                }
                RemoteEvent::Listed { path, result } if path == self.panel.path => {
                    self.loading = false;
                    match result {
                        Ok(entries) => {
                            self.panel.set_entries(entries);
                            events.push(self.listing());
                        }
                        Err(error) => events.push(json!({"type":"error","value":error})),
                    }
                }
                RemoteEvent::Changed(result) => match result {
                    Ok(()) => self.refresh(),
                    Err(error) => events.push(json!({"type":"error","value":error})),
                },
                RemoteEvent::Closed(error) => {
                    self.ready = false;
                    self.loading = false;
                    self.preview = None;
                    events.push(json!({"type":"closed","value":error.unwrap_or_else(|| "Disconnected".into())}));
                }
                RemoteEvent::Preview { request, result } if self.preview == Some(request) => {
                    self.preview = None;
                    let request = request.to_string();
                    events.push(match result {
                        Ok(page) => json!({"type":"preview", "request":request, "text":page.text,
                            "end":page.end, "size":page.size, "next":page.next}),
                        Err(error) => json!({"type":"preview", "request":request, "error":error}),
                    });
                }
                RemoteEvent::Transfer { id, event } => match event {
                    TransferEvent::Progress(p) => {
                        events.push(json!({"type":"progress","value":p.summary(false)}))
                    }
                    TransferEvent::Failed { error, .. } => {
                        events.push(json!({"type":"retry","value":error}))
                    }
                    final_event => {
                        self.remote.finished(id);
                        if let Some((_, download, title, tree)) = self.transfer.take() {
                            if download && final_event == TransferEvent::Finished {
                                self.export = Some(("outgoing".into(), tree));
                                events.push(json!({"type":"export","name":title,"path":self.temp.path().join("outgoing"),"tree":tree}));
                            } else {
                                self.remove_stage(
                                    if tree { "incoming-tree" } else { "incoming" },
                                    tree,
                                );
                                let value = match final_event {
                                    TransferEvent::Finished => "Upload complete".into(),
                                    TransferEvent::Cancelled => "Transfer cancelled".into(),
                                    TransferEvent::CommitFailed { error } => error,
                                    _ => "Transfer was incomplete".into(),
                                };
                                events.push(json!({"type":"transferDone","value":value}));
                                if !download {
                                    self.refresh();
                                }
                            }
                        }
                    }
                },
                _ => {}
            }
        }
        json!(events)
    }
}
