//! What the SFTP panels can do with files, as in the legacy panel: the
//! Actions and right-click menus, Rename / New folder / Delete dialogs,
//! copying to the other panel (menu or drag and drop) with the "File already
//! exists" question, and the transfer bar with its Transfers dialog.

use termian_native::language::text as tr;
use std::collections::VecDeque;

use crate::ui::appearance::rgb;
use gpui::{
    div, prelude::*, px, svg, AnyElement, App, Context, Div, ExternalPaths, FontWeight, KeyDownEvent, MouseButton, PathPromptOptions,
    Pixels, Point, Render, SharedString, Stateful, Window,
};
use std::path::{Path, PathBuf};
use std::time::Duration;
use uuid::Uuid;

use termian_native::edits::{open_path, Associations, EditId, Edited, Edits};
use termian_native::files::{delete_title, format_size, format_time, join, list_local, name_error, Entry, PERMISSION_BITS};
use termian_native::remote_fs::{self, Operation, TransferId};
use termian_native::sftp_queue::{Endpoint, Queue, QueuedCopy};
use termian_native::store::Store;
use termian_native::theme;
use termian_native::transfer::{Conflict, ConflictQuestion, Control, Destination, Direction, Item, Job, Planned, Progress, Resolver, Step, TransferEvent};

use super::assets::icon;
use super::dialog::{self, Key, Kind};
use super::pointer::PointerFeedback;
use super::sftp::{Side, SftpState};
use super::text_input::{self, Mode};
use crate::Shell;

const MENU_WIDTH: f32 = 230.;
const MENU_ROW: f32 = 32.;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum MenuKind {
    /// Right click: the short list.
    Context,
    /// The Actions button: every item.
    Actions,
}

pub struct Menu {
    pub side: Side,
    pub position: Point<Pixels>,
    pub kind: MenuKind,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Direct, Copy, Cut, Paste, NewFile, Link,
    Open,
    OpenWith,
    CodeEditor,
    CopyToTarget,
    Rename,
    Delete,
    Refresh,
    NewFolder,
    ToggleHidden,
    EditPermissions,
    SelectAll,
    Close,
}

pub enum Dialog {
    Create{side:Side,link:Option<String>,input:String},
    Secrets(Vec<(Vec<Item>,Side,String,String)>),
    Direct(Side,Vec<Entry>),
    Rename { side: Side, from: String, input: String },
    NewFolder { side: Side, input: String },
    Delete { side: Side, items: Vec<Entry> },
    Permissions { side: Side, entry: Entry, mode: u32 },
    /// "File already exists" for the front of `SftpState::resolving`.
    Conflict,
    TransferError(Side, TransferId),
    Transfers,
    RestartCopy(Uuid),
    Error(String),
    /// Disconnecting this side would lose saved but not uploaded copies.
    EditingInProgress(Side),
}

/// A copy waiting for answers about name clashes.
pub struct Resolving {
    /// `None` until the destination folder has been read again.
    resolver: Option<Resolver>,
    items: Vec<Item>,
    /// The request for the destination's names, when it is remote.
    waiting: Option<u64>,
    direction: Direction,
    /// The connection that runs the transfers.
    conn: Side,
    /// Host-to-host: the files go through a temporary folder to this side.
    relay_to: Option<Side>,
    source_dir: String,
    destination_dir: String,
    question: Option<ConflictQuestion>,
    apply_all: bool,
}

pub struct TransferRow {
    pub id: TransferId,
    /// The connection that runs it (each numbers its transfers).
    pub conn: Side,
    label: String,
    is_dir: bool,
    direction: Direction,
    progress: Progress,
    failure: Option<String>,
    saved: Option<Uuid>,
    after: After,
}

/// What happens when a transfer ends, besides refreshing the destination.
enum After {
    Nothing,
    /// Host-to-host, first half: downloaded into `temp`; now upload it to `to`.
    Relay { to: Side, temp: tempfile::TempDir, destination_dir: String, planned: Planned },
    /// Host-to-host, second half: the temporary copy can go.
    Cleanup(tempfile::TempDir),
}

/// What a row drag carries: the row under the pointer and its panel.
#[derive(Clone)]
pub struct DraggedRows {
    pub side: Side,
    name: String,
    count: usize,
}

struct DragPreview(String);

impl Render for DragPreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .font_family(theme::UI_FONT)
            .px_3()
            .py_1()
            .rounded(px(12.))
            .bg(rgb(theme::ACCENT))
            .text_sm()
            .text_color(rgb(theme::ON_ACCENT))
            .child(self.0.clone())
    }
}

fn other(side: Side) -> Side {
    side.other()
}

fn copy_source(copy: &QueuedCopy) -> String {
    let path = join(&copy.job.source_dir, &copy.job.planned.item.name);
    match copy.job.direction {
        Direction::Upload => path,
        Direction::Download => format!("{}: {path}", copy.endpoint.address()),
    }
}

fn copy_target(copy: &QueuedCopy) -> String {
    let path = join(&copy.job.destination_dir, &copy.job.planned.target);
    let endpoint = match copy.job.direction {
        Direction::Upload => Some(&copy.endpoint),
        Direction::Download => copy.relay.as_ref(),
    };
    match endpoint {
        Some(endpoint) => format!("{}: {path}", endpoint.address()),
        None => path,
    }
}

/// A folder of its own for one host-to-host file.
fn relay_dir() -> Result<tempfile::TempDir, String> {
    tempfile::Builder::new().prefix("termian-relay-").tempdir().map_err(|e| e.to_string())
}

impl SftpState {
    pub fn forget_side(&mut self, side: Side) {
        for id in self.actions.edit_sides.iter().filter_map(|(&k, &v)| (v == side).then_some(k)).collect::<Vec<_>>() {
            self.actions.edits.discard(id);
            self.actions.edit_sides.remove(&id);
        }
        if self.actions.clipboard.as_ref().is_some_and(|c|c.0==side){self.actions.clipboard=None;}
        let abandoned: Vec<_> = self.actions.transfers.iter().filter(|row| matches!(&row.after, After::Relay { to, .. } if *to == side))
            .map(|row| (row.conn, row.id)).collect();
        for (conn, id) in abandoned {
            if let Some(remote) = self.remote_mut(conn) {
                remote.connection.control(id, Control::Cancel);
            }
        }
        self.actions.transfers.retain(|row| {
            row.conn != side && !matches!(&row.after, After::Relay { to, .. } if *to == side)
        });
        self.actions.resolving.retain(|copy| copy.conn != side && copy.relay_to != Some(side));
        self.actions.menu = None;
        self.actions.dialog = None;
    }

    fn side_for(&self, endpoint: &Endpoint, except: Option<Side>) -> Option<Side> {
        [Side::Left, Side::Right].into_iter().find(|&side| {
            Some(side) != except && self.is_ready(side)
                && self.remote(side).and_then(|remote| remote.endpoint.as_ref()) == Some(endpoint)
        })
    }

    fn copy_sides(&self, copy: &QueuedCopy) -> Option<(Side, Option<Side>)> {
        let conn = self.side_for(&copy.endpoint, None)?;
        let relay = match &copy.relay {
            Some(endpoint) => Some(self.side_for(endpoint, Some(conn))?),
            None => None,
        };
        Some((conn, relay))
    }

    fn start_copy(&mut self, copy: QueuedCopy, conn: Side, relay_to: Option<Side>) -> Result<(), String> {
        let QueuedCopy { id: saved, mut job, .. } = copy;
        let label = job.planned.target.clone();
        let is_dir = job.planned.item.is_dir;
        let direction = job.direction;
        let after = match relay_to {
            None => After::Nothing,
            Some(to) => {
                let temp = relay_dir()?;
                let destination_dir = std::mem::replace(&mut job.destination_dir, temp.path().to_string_lossy().into_owned());
                let planned = job.planned.clone();
                job.planned.destination = Destination::Create;
                After::Relay { to, temp, destination_dir, planned }
            }
        };
        let Some(remote) = self.remote_mut(conn) else { return Ok(()) };
        let id = remote.connection.transfer(job);
        self.actions.transfers.push(TransferRow {
            id,
            conn,
            label,
            is_dir,
            direction,
            progress: Progress::default(),
            failure: None,
            saved: Some(saved),
            after,
        });
        Ok(())
    }

    /// Handles a transfer event from a side's connection.
    pub fn on_transfer(&mut self, conn: Side, id: TransferId, event: TransferEvent) {
        let Some(row) = self.actions.transfers.iter_mut().find(|r| r.conn == conn && r.id == id) else {
            if matches!(event, TransferEvent::Finished | TransferEvent::Incomplete | TransferEvent::CommitFailed { .. } | TransferEvent::Cancelled) {
                if let Some(remote) = self.remote_mut(conn) {
                    remote.connection.finished(id);
                }
            }
            return;
        };
        match event {
            TransferEvent::Progress(progress) => {
                row.progress = progress;
                row.failure = None;
            }
            TransferEvent::Failed { error, .. } => row.failure = Some(error),
            TransferEvent::Finished | TransferEvent::Incomplete | TransferEvent::CommitFailed { .. } | TransferEvent::Cancelled => {
                let direction = row.direction;
                let finished = event == TransferEvent::Finished;
                let (label, is_dir, saved) = (row.label.clone(), row.is_dir, row.saved);
                let after = std::mem::replace(&mut row.after, After::Nothing);
                self.actions.transfers.retain(|r| !(r.conn == conn && r.id == id));
                let mut refresh = None;
                if let Some(saved) = saved.filter(|_| {
                    event == TransferEvent::Cancelled || (finished && !matches!(&after, After::Relay { .. }))
                }) {
                    if let Err(error) = self.actions.remove_saved(&[saved]) {
                        self.actions.queue_error = Some(error);
                    }
                }
                match after {
                    After::Nothing => {}
                    After::Relay { to, temp, destination_dir, planned } if finished => {
                        // The copy is here: send it on to the other host.
                        let source = Planned { item: Item { name: planned.target.clone(), is_dir: planned.item.is_dir }, ..planned };
                        let job = Job { direction: Direction::Upload, source_dir: temp.path().to_string_lossy().into_owned(), destination_dir, planned: source };
                        if let Some(remote) = self.remote_mut(to) {
                            let id = remote.connection.transfer(job);
                            self.actions.transfers.push(TransferRow {
                                id,
                                conn: to,
                                label,
                                is_dir,
                                direction: Direction::Upload,
                                progress: Progress::default(),
                                failure: None,
                                saved,
                                after: After::Cleanup(temp),
                            });
                        }
                    }
                    After::Relay { temp, .. } | After::Cleanup(temp) => {
                        drop(temp);
                        if finished {
                            refresh = Some(conn);
                        }
                    }
                }
                if let Some(remote) = self.remote_mut(conn) {
                    remote.connection.finished(id);
                }
                if matches!(self.actions.dialog, Some(Dialog::TransferError(side, open)) if side == conn && open == id)
                    || (matches!(self.actions.dialog, Some(Dialog::Transfers))
                        && self.actions.transfers.is_empty() && self.actions.pending_copies().next().is_none())
                {
                    self.actions.dialog = None;
                }
                match event {
                    TransferEvent::CommitFailed { error } => self.actions.dialog = Some(Dialog::Error(error)),
                    TransferEvent::Incomplete => self.actions.dialog = Some(Dialog::Error(tr("Transfer was incomplete").into())),
                    _ => {}
                }
                // Uploads land on their host; downloads on the disk panel.
                let destination = refresh.unwrap_or(if direction == Direction::Upload { conn } else { conn.other() });
                if direction == Direction::Upload || !self.is_host(destination) {
                    self.reload(destination);
                }
            }
        }
    }

    pub fn on_remote_changed(&mut self, side: Side, result: Result<(), String>) {
        self.reload(side);
        if let Err(error) = result {
            self.actions.dialog = Some(Dialog::Error(error));
        }
    }
}

/// State of the actions; part of `SftpState`.
pub struct Actions {
    publishing: std::collections::HashSet<EditId>,
    clipboard: Option<(Side, String, Vec<Entry>, bool)>,
    pub(super) message: String,
    pub menu: Option<Menu>,
    pub dialog: Option<Dialog>,
    pub resolving: VecDeque<Resolving>,
    pub transfers: Vec<TransferRow>,
    pub(super) queue: Option<Queue>,
    queue_error: Option<String>,
    /// Counter for [`RemoteFs::names`] requests.
    next_request: u64,
    /// Remote files opened in local apps.
    pub edits: Edits,
    pub associations: Associations,
    /// The loop that looks for saved copies is running.
    watching: bool,
    /// The changed-files list is expanded.
    edits_open: bool,
    /// Which side each opened remote file came from.
    edit_sides: std::collections::HashMap<EditId, Side>,
}

impl Actions {
    pub fn new(store: &Store) -> Self {
        let (queue, queue_error) = match Queue::open(store) {
            Ok(queue) => (Some(queue), None),
            Err(error) => (None, Some(error)),
        };
        Self {
            menu: None,
            dialog: None,
            resolving: VecDeque::new(),
            clipboard: None,
            message: String::new(),
            publishing: Default::default(),
            transfers: Vec::new(),
            queue,
            queue_error,
            next_request: 0,
            edits: Edits::in_temp_dir(),
            associations: Associations::load_default(),
            watching: false,
            edits_open: false,
            edit_sides: Default::default(),
        }
    }

    fn edits_of(&self, side: Side) -> Vec<EditId> {
        self.edits.changed().iter().map(|f| f.id).filter(|id| self.edit_sides.get(id) == Some(&side)).collect()
    }

    fn remove_saved(&mut self, ids: &[Uuid]) -> Result<(), String> {
        if ids.is_empty() {
            return Ok(());
        }
        if let Some(queue) = &mut self.queue {
            queue.remove(ids)?;
            self.queue_error = None;
        }
        Ok(())
    }

    fn pending_copies(&self) -> impl DoubleEndedIterator<Item = &QueuedCopy> {
        self.queue.iter().flat_map(|queue| queue.entries()).filter(|copy| {
            !self.transfers.iter().any(|row| row.saved == Some(copy.id))
        })
    }
}

impl Shell {
    /// Copies need both panels listing and at least one host (local, host or host-to-host).
    fn can_copy_between(&self) -> bool {
        self.sftp.is_ready(Side::Left) && self.sftp.is_ready(Side::Right) && (self.sftp.is_host(Side::Left) || self.sftp.is_host(Side::Right))
    }

    fn panel_dir(&self, side: Side) -> Option<String> {
        self.sftp.panel(side).map(|p| p.path.clone())
    }

    fn menu_items(&self, side: Side, kind: MenuKind) -> Vec<(Action, &'static str, bool, bool)> {
        let Some(panel) = self.sftp.panel(side) else { return Vec::new() };
        let selected = panel.selected.len();
        let can_copy = selected > 0 && self.can_copy_between();
        let hidden = if panel.show_hidden { tr("Hide Hidden Files") } else { tr("Show Hidden Files") };
        // (action, title, red, disabled) in the legacy order.
        let mut items = vec![
            (Action::Open, tr("Open"), false, selected == 0),
            (Action::OpenWith, tr("Open with..."), false, selected == 0),
            (Action::CodeEditor, tr("Code & Text Editor"), false, selected != 1),
            (Action::CopyToTarget, tr("Copy to target directory"), false, !can_copy),
            (Action::Rename, tr("Rename"), false, selected != 1),
            (Action::Delete, tr("Delete"), true, selected == 0),
            (Action::Refresh, tr("Refresh"), false, false),
            (Action::NewFolder, tr("New Folder"), false, false),
            (Action::ToggleHidden, hidden, false, false),
            (Action::EditPermissions, tr("Edit Permissions"), false, selected != 1),
            (Action::SelectAll, tr("Select All"), false, false),
        ];
        // Open works on one file: with folders or several rows it is not offered.
        if selected > 1 || panel.selected_entries().iter().any(|e| e.is_dir) {
            items.retain(|(action, ..)| !matches!(action, Action::Open | Action::OpenWith | Action::CodeEditor));
        }
        // Windows has no Unix permission bits, as in the legacy local panel.
        if cfg!(windows) && !self.sftp.is_host(side) {
            items.retain(|(action, ..)| *action != Action::EditPermissions);
        }
        if self.sftp.is_host(side) {
            items.push((Action::Close, tr("Close"), true, false));
        }
        items.push((Action::NewFile, tr("New file"), false, false));
        if self.sftp.is_host(side) {
            items.extend([
                (Action::Copy, tr("Copy"), false, selected == 0),
                (Action::Cut, tr("Cut"), false, selected == 0),
                (Action::Paste, tr("Paste"), false, !self.sftp.actions.clipboard.as_ref().is_some_and(|c| c.0 == side)),
                (Action::Link, tr("Create symbolic link"), false, selected != 1),
            ]);
            if self.sftp.remote(other(side)).is_some() {
                items.push((
                    Action::Direct,
                    tr("Direct SSH copy"),
                    false,
                    !can_copy || panel.selected_entries().iter().any(|e| e.is_dir || e.is_link),
                ));
            }
        }
        if kind == MenuKind::Context {
            items.retain(|(action, ..)| {
                matches!(
                    action,
                    Action::Open|Action::Direct|Action::Cut|Action::Copy|Action::Paste|Action::Link|Action::NewFile
                        | Action::OpenWith
                        | Action::CodeEditor
                        | Action::CopyToTarget
                        | Action::Rename
                        | Action::Delete
                        | Action::Refresh
                        | Action::NewFolder
                        | Action::EditPermissions
                )
            });
        }
        items
    }

    pub fn open_menu(&mut self, side: Side, position: Point<Pixels>, kind: MenuKind, cx: &mut Context<Self>) {
        self.sftp.actions.menu = Some(Menu { side, position, kind });
        cx.notify();
    }

    fn transfer_state(&mut self, id: termian_native::tabs::TabId) -> Option<&mut SftpState> {
        if self.sftp_id == id {
            Some(&mut self.sftp)
        } else {
            self.transfer_tabs.get_mut(&id)
        }
    }
    fn run_file_task(&mut self,side:Side,task:remote_fs::explorer::Action,cx:&mut Context<Self>){
        use remote_fs::explorer::Event;
        use futures::StreamExt;
        let Some(remote)=self.sftp.remote(side)else{return};
        let mut events=remote.connection.explore(task,std::env::temp_dir());
        let owner=self.sftp_id;
        cx.spawn(async move|this,cx|{
            let mut controls=None;
            while let Some(event)=events.next().await{
                let message=match event{
                    Event::Progress(s)=>s,
                    Event::Control(c)=>{controls=Some(c);continue}
                    Event::Conflict(file,answer)=>{let _=answer.send(false);format!("{}: {file}",tr("File already exists"))}
                    Event::Retry(error)=>{if let Some(c)=&controls{let _=c.unbounded_send(Control::Cancel);}error}
                    Event::Done(result)=>result.err().unwrap_or_else(||tr("Done").to_owned()),
                    _=>continue
                };

                let _=this.update(cx,|sh,cx|if let Some(s)=sh.transfer_state(owner){s.actions.message=message;cx.notify()});
            }
            let _=this.update(cx,|sh,cx|if let Some(s)=sh.transfer_state(owner){s.reload(side);cx.notify()});
        }).detach()
    }
    fn run_action(&mut self, side: Side, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        self.sftp.actions.menu = None;
        let Some(panel) = self.sftp.panel_mut(side) else { return };
        let (selected, first, show_hidden) = (panel.selected_entries(), panel.selected.first().cloned(), panel.show_hidden);
        match action {
            Action::Direct=>self.open_dialog(Dialog::Direct(side,selected),window),
            Action::Copy|Action::Cut=>self.sftp.actions.clipboard=Some((side,panel.path.clone(),selected,action==Action::Cut)),
            Action::Paste=>{
                let dest=panel.path.clone();
                let Some((source,dir,entries,move_items))=self.sftp.actions.clipboard.clone()else{return};
                if source!=side{return}
                use remote_fs::explorer::{Action as Task,job};
                let task=if move_items{
                    self.sftp.actions.clipboard=None;
                    Task::Change(entries.iter().map(|e|Operation::Rename{from:join(&dir,&e.name),to:join(&dest,&e.name)}).collect())
                }else{Task::Copy(entries.into_iter().map(|e|job(Direction::Download,dir.clone(),dest.clone(),e.name,e.is_dir)).collect())};
                self.run_file_task(side,task,cx);
            }
            Action::NewFile | Action::Link => {
                let link = first.filter(|_| action == Action::Link).map(|name| join(&panel.path, &name));
                self.open_dialog(Dialog::Create { side, link, input: String::new() }, window)
            }
            Action::Open => {
                if let Some(entry) = selected.into_iter().next() {
                    self.open_entry(side, &entry, None, window, cx);
                }
            }
            Action::CodeEditor => {
                if let (Some(entry), Some(dir)) = (selected.first(), self.panel_dir(side)) {
                    let path = join(&dir, &entry.name);
                    let remote = if self.sftp.is_host(side) {
                        let Some(r) = self.sftp.remote(side) else {
                            return self.open_dialog(Dialog::Error(tr("SFTP is not connected.").into()), window);
                        };
                        Some((r.label.clone(), r.connection.editor_file(path.clone())))
                    } else { None };
                    if let Err(error) = crate::code_editor::open(path, remote, cx) {
                        self.open_dialog(Dialog::Error(error.to_string()), window);
                    }
                }
            }
            Action::OpenWith => {
                if let Some(entry) = selected.into_iter().next() {
                    self.open_entry_with(side, entry, window, cx);
                }
            }
            Action::CopyToTarget => self.start_copy(side, selected, window, cx),
            Action::Rename => {
                if let Some(from) = first {
                    self.open_dialog(Dialog::Rename { side, input: from.clone(), from }, window);
                }
            }
            Action::Delete => self.open_dialog(Dialog::Delete { side, items: selected }, window),
            Action::Refresh => {
                panel.clear_selection();
                self.sftp.reload(side);
            }
            Action::NewFolder => self.open_dialog(Dialog::NewFolder { side, input: String::new() }, window),
            Action::ToggleHidden => {
                // One setting for both panels, as in the legacy store.
                for side in [Side::Left, Side::Right] {
                    self.sftp.side_mut(side).local.show_hidden = !show_hidden;
                    if let Some(panel) = self.sftp.panel_mut(side) {
                        panel.show_hidden = !show_hidden;
                    }
                }
            }
            Action::EditPermissions => {
                if let Some(entry) = selected.into_iter().next() {
                    let mode = entry.mode.unwrap_or(0);
                    self.open_dialog(Dialog::Permissions { side, entry, mode }, window);
                }
            }
            Action::SelectAll => panel.select_all(),
            Action::Close => self.request_disconnect(side, window),
        }
        cx.notify();
    }

    /// Disconnects a side, first asking when its saved copies were not uploaded yet.
    pub fn request_disconnect(&mut self, side: Side, window: &mut Window) {
        if self.sftp.actions.edits_of(side).is_empty() {
            self.disconnect_sftp(side);
        } else {
            self.open_dialog(Dialog::EditingInProgress(side), window);
        }
    }

    /// Open: a local file in its app; a remote one after a download to a temporary copy.
    pub fn open_entry(&mut self, side: Side, entry: &Entry, app: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dir) = self.panel_dir(side) else { return };
        let app = app.or_else(|| self.sftp.actions.associations.app_for(&entry.name).map(PathBuf::from));
        #[cfg(windows)]
        if self.sftp.is_host(side) && app.is_none() {
            return self.open_entry_with(side, entry.clone(), window, cx);
        }
        match self.sftp.is_host(side) {
            false => {
                if let Err(error) = open_path(Path::new(&join(&dir, &entry.name)), app.as_deref()) {
                    self.open_dialog(Dialog::Error(error), window);
                }
            }
            true => {
                let Some(remote) = self.sftp.remote(side) else { return };
                let Some(endpoint) = remote.endpoint.as_ref() else { return };
                let base = self.store.path().with_file_name("file-drafts").join(self.vaults.selected().to_string());
                let draft = match termian_native::draft::Draft::new(&base, &endpoint.address(), &join(&dir, &entry.name)) {
                    Ok(d) => d,
                    Err(error) => return self.open_dialog(Dialog::Error(error), window),
                };
                let result=draft.sync(&remote.connection.channels(),false);
                let owner=self.sftp_id;
                let endpoint=endpoint.clone();
                cx.spawn(async move|this,cx|{
                    let reply=result.await.unwrap_or_else(|_|Err(tr("SFTP connection closed").into()));
                    let _=this.update(cx,|sh,cx|{
                        let Some(state)=sh.transfer_state(owner)else{return};
                        if state.remote(side).and_then(|r|r.endpoint.as_ref())!=Some(&endpoint){return}
                        match reply.and_then(|_|open_path(&draft.path,app.as_deref())){
                            Err(e)=>state.actions.dialog=Some(Dialog::Error(e)),
                            Ok(())=>{
                                let id=state.actions.edits.track(draft);
                                state.actions.edit_sides.insert(id,side);
                            }
                        }
                        let previous = sh.sftp_id;
                        sh.select_sftp(owner);
                        sh.watch_edits(cx);
                        sh.select_sftp(previous);
                        cx.notify();
                    });
                }).detach();
                self.watch_edits(cx);
            }
        }
    }

    /// Open with…: asks for an app, remembers it for the extension, then opens.
    fn open_entry_with(&mut self, side: Side, entry: Entry, window: &mut Window, cx: &mut Context<Self>) {
        let owner = self.sftp_id;
        let answer = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(tr("Choose application").into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = answer.await else { return };
            let Some(app) = paths.into_iter().next() else { return };
            let _ = this.update_in(cx, |shell, window, cx| {
                if shell.sftp_id!=owner{return}
                if let Err(error) = shell.sftp.actions.associations.remember(&entry.name, app.clone()) {
                    shell.open_dialog(Dialog::Error(error), window);
                }
                shell.open_entry(side, &entry, Some(app), window, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Looks for saved copies once a second while any are open.
    fn watch_edits(&mut self, cx: &mut Context<Self>) {
        if self.sftp.actions.watching {
            return;
        }
        self.sftp.actions.watching = true;
        let owner = self.sftp_id;
        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(Duration::from_secs(1)).await;
            let running = this.update(cx, |shell, cx| {
                let Some(state)=(if shell.sftp_id==owner{Some(&mut shell.sftp)}else{shell.transfer_tabs.get_mut(&owner)}) else{return false};
                let edits = &mut state.actions.edits;
                if edits.poll() {
                    cx.notify();
                }
                if edits.is_empty() && state.actions.transfers.is_empty() {
                    state.actions.watching = false;
                }
                state.actions.watching
            });
            if !matches!(running, Ok(true)) {
                break;
            }
        })
        .detach();
    }

    /// UPLOAD: sends a saved copy back over the remote file.
    fn upload_edit(&mut self,edit:EditId,cx:&mut Context<Self>){
        let Some(side)=self.sftp.actions.edit_sides.get(&edit).copied()else{return};
        let Some(draft)=self.sftp.actions.edits.get(edit).and_then(|f|f.draft.clone())else{return};
        let Some(channels)=self.sftp.remote(side).map(|r|r.connection.channels())else{return};
        if !self.sftp.actions.publishing.insert(edit){return}
        let result=draft.sync(&channels,true);
        let owner=self.sftp_id;
        cx.spawn(async move|this,cx|{
            let reply=result.await.unwrap_or_else(|_|Err(tr("SFTP connection closed").into()));
            let _=this.update(cx,|sh,cx|if let Some(state)=sh.transfer_state(owner){
                state.actions.publishing.remove(&edit);
                match reply{Ok(())=>{
                    if !draft.changed(){state.actions.edits.uploaded(edit);}
                    state.reload(side);
                },Err(e)=>state.actions.dialog=Some(Dialog::Error(e))}
                cx.notify()
            });
        }).detach();
    }

    fn open_dialog(&mut self, dialog: Dialog, window: &mut Window) {
        self.sftp.actions.dialog = Some(dialog);
        window.focus(&self.sftp_dialog_focus);
    }

    /// Runs file operations on a side, then refreshes it; failures open the Error dialog.
    fn operate(&mut self, side: Side, operations: Vec<Operation>, cx: &mut Context<Self>) {
        match self.sftp.is_host(side) {
            true => {
                if let Some(remote) = self.sftp.remote(side) {
                    remote.connection.operate(operations);
                }
            }
            false => {
                let owner = self.sftp_id;
                let task = cx.background_spawn(async move { remote_fs::operate_locally(operations) });
                cx.spawn(async move |this, cx| {
                    let result = task.await;
                    let _ = this.update(cx, |shell, cx| {
                        let Some(state)=(if shell.sftp_id==owner{Some(&mut shell.sftp)}else{shell.transfer_tabs.get_mut(&owner)}) else{return};
                        state.reload(side);
                        if let Err(error) = result {
                            state.actions.dialog = Some(Dialog::Error(error));
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
        }
    }

    fn confirm_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = self.sftp.actions.dialog.take() else { return };
        match dialog {
            Dialog::Secrets(jobs)=>for (items,conn,source_dir,destination_dir) in jobs{
                self.queue_checked(items,conn,Direction::Upload,None,source_dir,destination_dir,window,cx);
            },
            Dialog::Create{side,link,input}=>{
                let Some(panel)=self.sftp.panel(side)else{return};
                if name_error(&input,&panel.names(),None).is_some(){self.sftp.actions.dialog=Some(Dialog::Create{side,link,input});return}
                let path=join(&panel.path,&input);
                if self.sftp.is_host(side){
                    use remote_fs::explorer::Action as Task;
                    self.run_file_task(
                        side,
                        match link {
                            Some(from) => Task::Symlink(from, path),
                            None => Task::Create(path),
                        },
                        cx,
                    )
                } else if let Err(e) = std::fs::File::create_new(path) {
                    self.open_dialog(Dialog::Error(e.to_string()), window)
                } else {
                    self.sftp.reload(side)
                }
            }
            Dialog::Direct(side,entries)=>{
                let Some(endpoint)=self.sftp.remote(other(side)).and_then(|r|r.endpoint.clone())else{return};
                let (Some(from),Some(to),Some(remote))=(self.panel_dir(side),self.panel_dir(other(side)),self.sftp.remote(side))else{return};
                let paths=entries.into_iter().map(|e|(join(&from,&e.name),join(&to,&e.name))).collect();
                let result=remote.connection.channels().direct(endpoint,paths);
                let owner=self.sftp_id;
                self.sftp.actions.message=tr("Direct SSH copy").into();
                cx.spawn(async move|this,cx|{
                    let message=match result.await{Ok(Ok(n))=>termian_native::ui_format!("SHA-256 verified: {n}", "Проверено по SHA-256: {n}", n = n),Ok(Err(e))=>e,Err(_)=>tr("Connection closed").to_owned()};
                    let _=this.update(cx,|sh,cx|{
                        if let Some(state)=sh.transfer_state(owner){state.actions.message=message;state.reload(other(side));cx.notify()}
                    });
                }).detach();
            }
            Dialog::Rename { side, from, input } => {
                let (Some(dir), Some(panel)) = (self.panel_dir(side), self.sftp.panel(side)) else { return };
                if name_error(&input, &panel.names(), Some(&from)).is_some() {
                    self.sftp.actions.dialog = Some(Dialog::Rename { side, from, input });
                    return;
                }
                if input != from {
                    self.operate(side, vec![Operation::Rename { from: join(&dir, &from), to: join(&dir, &input) }], cx);
                }
            }
            Dialog::NewFolder { side, input } => {
                let (Some(dir), Some(panel)) = (self.panel_dir(side), self.sftp.panel(side)) else { return };
                if name_error(&input, &panel.names(), None).is_some() {
                    self.sftp.actions.dialog = Some(Dialog::NewFolder { side, input });
                    return;
                }
                self.operate(side, vec![Operation::MakeDir(join(&dir, &input))], cx);
            }
            Dialog::Delete { side, items } => {
                let Some(dir) = self.panel_dir(side) else { return };
                let operations =
                    items.iter().map(|e| Operation::Remove { path: join(&dir, &e.name), is_dir: e.is_dir && !e.is_link }).collect();
                if let Some(panel) = self.sftp.panel_mut(side) {
                    panel.clear_selection();
                }
                self.operate(side, operations, cx);
            }
            Dialog::Permissions { side, entry, mode } => {
                let Some(dir) = self.panel_dir(side) else { return };
                self.operate(side, vec![Operation::Chmod { path: join(&dir, &entry.name), mode }], cx);
            }
            Dialog::EditingInProgress(side) => {
                for edit in self.sftp.actions.edits_of(side) {
                    self.sftp.actions.edits.discard(edit);
                }
                self.disconnect_sftp(side);
            }
            // These dialogs have no default button: Enter leaves them open.
            dialog @ (Dialog::Conflict | Dialog::TransferError(..)) => self.sftp.actions.dialog = Some(dialog),
            Dialog::RestartCopy(id) => self.restart_copy(id, window, cx),
            Dialog::Transfers | Dialog::Error(_) => {}
        }
        cx.notify();
    }

    fn close_dialog(&mut self, cx: &mut Context<Self>) {
        if matches!(self.sftp.actions.dialog, Some(Dialog::Conflict)) {
            // Stop: the whole copy is called off.
            self.sftp.actions.resolving.pop_front();
        }
        self.sftp.actions.dialog = None;
        cx.notify();
    }

    fn on_dialog_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if super::keyboard::tab(event, window, cx, Some(&self.sftp_dialog_focus)) {
            return;
        }
        if !self.sftp_dialog_focus.is_focused(window) {
            if event.keystroke.key == "escape" {
                self.close_dialog(cx);
                cx.stop_propagation();
            }
            return;
        }
        let input = match &mut self.sftp.actions.dialog {
            Some(Dialog::Rename { input, .. } | Dialog::NewFolder { input, .. } | Dialog::Create { input, .. }) => Some(input),
            _ => None,
        };
        match text_input::edit("dialog-input", input, &event.keystroke, Mode::Line, cx) {
            Key::Edited => {}
            Key::Enter => self.confirm_dialog(window, cx),
            Key::Escape => self.close_dialog(cx),
            Key::Ignored => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// Copies entries of one panel into the folder open in the other: up to
    /// a host, down to the disk, or host to host through a temporary copy.
    pub fn start_copy(&mut self, side: Side, items: Vec<Entry>, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(source_dir), Some(destination)) = (self.panel_dir(side), self.sftp.panel(other(side))) else { return };
        if items.is_empty() || !self.can_copy_between() {
            return;
        }
        let items = items.into_iter().map(|e| Item { name: e.name, is_dir: e.is_dir }).collect();
        let destination_dir = destination.path.clone();
        let (conn, direction, relay_to) = match (self.sftp.is_host(side), self.sftp.is_host(other(side))) {
            (false, _) => (other(side), Direction::Upload, None),
            (true, false) => (side, Direction::Download, None),
            (true, true) => (side, Direction::Download, Some(other(side))),
        };
        self.queue_copy(items, conn, direction, relay_to, source_dir, destination_dir, window, cx);
    }

    /// Queues a copy. Like the legacy panel, clashes are checked against the
    /// destination folder as it is now, not as it was last listed.
    #[allow(clippy::too_many_arguments)]
    fn queue_copy(&mut self, items: Vec<Item>, conn: Side, direction: Direction, relay_to: Option<Side>, source_dir: String, destination_dir: String, window: &mut Window, cx: &mut Context<Self>) {
        if direction==Direction::Upload && items.iter().any(|i|i.is_dir||termian_native::files::sensitive(&i.name)){
            let record=(items,conn,source_dir,destination_dir);
            if let Some(Dialog::Secrets(batch))=&mut self.sftp.actions.dialog{batch.push(record)}else{self.open_dialog(Dialog::Secrets(vec![record]),window)}
            return;
        }
        self.queue_checked(items, conn, direction, relay_to, source_dir, destination_dir, window, cx)
    }
    fn queue_checked(&mut self, items: Vec<Item>, conn: Side, direction: Direction, relay_to: Option<Side>, source_dir: String, destination_dir: String, window: &mut Window, cx: &mut Context<Self>) {
        let mut copy = Resolving { resolver: None, items, waiting: None, direction, conn, relay_to, source_dir, destination_dir, question: None, apply_all: false };
        // The side the files land on: the host uploaded to, the relay's host, or the disk.
        let destination = relay_to.unwrap_or(if direction == Direction::Upload { conn } else { conn.other() });
        match self.sftp.is_host(destination) {
            true => {
                self.sftp.actions.next_request += 1;
                let request = self.sftp.actions.next_request;
                let Some(remote) = self.sftp.remote(destination) else { return };
                remote.connection.names(request, &copy.destination_dir);
                copy.waiting = Some(request);
            }
            false => match list_local(&copy.destination_dir) {
                Ok(entries) => {
                    let names: Vec<String> = entries.into_iter().map(|e| e.name).collect();
                    copy.resolver = Some(Resolver::new(std::mem::take(&mut copy.items), &names));
                }
                Err(error) => return self.open_dialog(Dialog::Error(error), window),
            },
        }
        self.sftp.actions.resolving.push_back(copy);
        self.advance_copies(window, cx);
    }

    /// The destination of a queued upload has been read.
    pub fn on_names(&mut self, request: u64, result: Result<Vec<String>, String>, window: &mut Window, cx: &mut Context<Self>) {
        let queue = &mut self.sftp.actions.resolving;
        let Some(index) = queue.iter().position(|c| c.waiting == Some(request)) else { return };
        match result {
            Ok(names) => {
                let copy = &mut queue[index];
                copy.waiting = None;
                copy.resolver = Some(Resolver::new(std::mem::take(&mut copy.items), &names));
            }
            Err(error) => {
                queue.remove(index);
                self.open_dialog(Dialog::Error(error), window);
            }
        }
        self.advance_copies(window, cx);
    }

    /// Plans queued copies until one needs an answer; starts the planned items.
    fn advance_copies(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        while let Some(front) = self.sftp.actions.resolving.front_mut() {
            let Some(resolver) = &mut front.resolver else { break };
            match resolver.step() {
                Step::Ask(question) => {
                    front.question = Some(question);
                    front.apply_all = false;
                    self.open_dialog(Dialog::Conflict, window);
                    return;
                }
                Step::Done(planned) => {
                    let Some(copy) = self.sftp.actions.resolving.pop_front() else { return };
                    let Some(endpoint) = self.sftp.remote(copy.conn).and_then(|remote| remote.endpoint.clone()) else { continue };
                    let relay = match copy.relay_to {
                        Some(side) => match self.sftp.remote(side).and_then(|remote| remote.endpoint.clone()) {
                            Some(endpoint) => Some(endpoint),
                            None => continue,
                        },
                        None => None,
                    };
                    let copies: Vec<_> = planned.into_iter().map(|planned| QueuedCopy {
                        id: Uuid::new_v4(),
                        endpoint: endpoint.clone(),
                        relay: relay.clone(),
                        job: Job {
                            direction: copy.direction,
                            source_dir: copy.source_dir.clone(),
                            destination_dir: copy.destination_dir.clone(),
                            planned,
                        },
                    }).collect();
                    if copies.is_empty() {
                        continue;
                    }
                    let Some(queue) = &mut self.sftp.actions.queue else { break };
                    if let Err(error) = queue.add(&copies) {
                        self.sftp.actions.queue_error = Some(error);
                        break;
                    }
                    self.sftp.actions.queue_error = None;
                    for queued in copies {
                        if let Err(error) = self.sftp.start_copy(queued, copy.conn, copy.relay_to) {
                            self.open_dialog(Dialog::Error(error), window);
                        }
                    }
                }
            }
        }
        if matches!(self.sftp.actions.dialog, Some(Dialog::Conflict)) {
            self.sftp.actions.dialog = None;
        }
        cx.notify();
    }

    fn answer_conflict(&mut self, conflict: Conflict, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(front) = self.sftp.actions.resolving.front_mut() {
            if let Some(resolver) = &mut front.resolver {
                resolver.answer(conflict, front.apply_all);
            }
            front.question = None;
        }
        self.advance_copies(window, cx);
    }

    fn discard_saved(&mut self, ids: &[Uuid], window: &mut Window) -> bool {
        if let Err(error) = self.sftp.actions.remove_saved(ids) {
            self.sftp.actions.queue_error = Some(error.clone());
            self.open_dialog(Dialog::Error(error), window);
            return false;
        }
        true
    }

    fn restart_copy(&mut self, id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        let Some(copy) = self.sftp.actions.pending_copies().find(|copy| copy.id == id).cloned() else { return };
        let Some((conn, relay)) = self.sftp.copy_sides(&copy) else { return };
        if let Err(error) = self.sftp.start_copy(copy, conn, relay) {
            self.open_dialog(Dialog::Error(error), window);
        }
        cx.notify();
    }

    fn control_transfer(&mut self, conn: Side, id: TransferId, control: Control, window: &mut Window) {
        if control == Control::Cancel {
            let saved = self.sftp.actions.transfers.iter().find(|row| row.conn == conn && row.id == id).and_then(|row| row.saved);
            if let Some(saved) = saved {
                if !self.discard_saved(&[saved], window) {
                    return;
                }
            }
        }
        self.send_transfer_control(conn, id, control);
    }

    fn send_transfer_control(&mut self, conn: Side, id: TransferId, control: Control) {
        if let Some(remote) = self.sftp.remote_mut(conn) {
            remote.connection.control(id, control);
        }
        if let Some(row) = self.sftp.actions.transfers.iter_mut().find(|r| r.conn == conn && r.id == id) {
            row.failure = None;
            if control == Control::Cancel {
                row.saved = None;
                row.after = match std::mem::replace(&mut row.after, After::Nothing) {
                    After::Relay { temp, .. } => After::Cleanup(temp),
                    after => after,
                };
            }
        }
        if matches!(self.sftp.actions.dialog, Some(Dialog::TransferError(side, open)) if side == conn && open == id) {
            self.sftp.actions.dialog = None;
        }
    }

    /// Drop of rows from the other panel.
    pub fn drop_rows(&mut self, dragged: &DraggedRows, target: Side, window: &mut Window, cx: &mut Context<Self>) {
        if dragged.side == target {
            return;
        }
        let Some(panel) = self.sftp.panel(dragged.side) else { return };
        let items = if panel.is_selected(&dragged.name) {
            panel.selected_entries()
        } else {
            panel.entry(&dragged.name).cloned().into_iter().collect()
        };
        self.start_copy(dragged.side, items, window, cx);
    }

    /// Files dragged in from Finder or Explorer onto a host panel.
    pub fn drop_paths(&mut self, side: Side, paths: &ExternalPaths, window: &mut Window, cx: &mut Context<Self>) {
        if !self.sftp.is_host(side) {
            return;
        }
        let Some(destination) = self.sftp.panel(side) else { return };
        let destination_dir = destination.path.clone();
        // One copy per source folder, since a copy reads from one folder.
        let mut groups: Vec<(String, Vec<Item>)> = Vec::new();
        for path in paths.paths() {
            let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else { continue };
            let (parent, name) = (parent.to_string_lossy().into_owned(), name.to_string_lossy().into_owned());
            let item = Item { name, is_dir: path.is_dir() };
            match groups.iter_mut().find(|(dir, _)| *dir == parent) {
                Some((_, items)) => items.push(item),
                None => groups.push((parent, vec![item])),
            }
        }
        for (source_dir, items) in groups {
            self.queue_copy(items, side, Direction::Upload, None, source_dir, destination_dir.clone(), window, cx);
        }
    }

    pub fn drag_value(&self, side: Side, name: &str) -> DraggedRows {
        let count = self.sftp.panel(side).filter(|p| p.is_selected(name)).map(|p| p.selected.len()).unwrap_or(1);
        DraggedRows { side, name: name.to_owned(), count }
    }

    pub fn drag_preview(value: &DraggedRows, cx: &mut App) -> gpui::Entity<impl Render> {
        let label = if value.count > 1 { format!("{} items", value.count) } else { value.name.clone() };
        cx.new(|_| DragPreview(label))
    }

    /// The Actions button in a panel header.
    pub fn render_actions_button(&self, side: Side, cx: &mut Context<Self>) -> Stateful<Div> {
        let open = self.sftp.actions.menu.as_ref().is_some_and(|m| m.side == side && m.kind == MenuKind::Actions);
        div()
            .id(SharedString::from(format!("actions-{}", side_key(side))))
            .h(px(28.))
            .px_2()
            .flex()
            .items_center()
            .gap_1()
            .rounded(px(12.))
            .text_sm()
            .text_color(rgb(if open { theme::ACCENT } else { theme::TEXT }))
            .icon_feedback()
            .child(tr("Actions"))
            .child(svg().path(icon("caret_down")).size(px(10.)).text_color(rgb(theme::TEXT)).when(open, |s| s.with_transformation(gpui::Transformation::rotate(gpui::percentage(0.5)))))
            .on_click(cx.listener(move |shell, event: &gpui::ClickEvent, _, cx| {
                let at = event.position();
                shell.open_menu(side, Point { x: at.x - px(MENU_WIDTH - 40.), y: at.y + px(14.) }, MenuKind::Actions, cx);
            }))
    }

    /// Menus and dialogs, drawn over the whole window.
    pub fn render_sftp_overlay(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if let Some(dialog) = &self.sftp.actions.dialog {
            let card = self.render_dialog(dialog, window, cx);
            return Some(
                dialog::backdrop(card)
                    .track_focus(&self.sftp_dialog_focus)
                    .tab_group()
                    .on_key_down(cx.listener(Self::on_dialog_key))
                    .into_any_element(),
            );
        }
        let menu = self.sftp.actions.menu.as_ref()?;
        let items = self.menu_items(menu.side, menu.kind);
        let viewport = window.viewport_size();
        let height = px(items.len() as f32 * MENU_ROW + 8.);
        let left = menu.position.x.min(viewport.width - px(MENU_WIDTH + 8.)).max(px(8.));
        let top = menu.position.y.min(viewport.height - height - px(8.)).max(px(8.));
        let side = menu.side;
        let rows = items.into_iter().map(|(action, title, red, disabled)| {
            div()
                .id(SharedString::from(format!("menu-{title}")))
                .h(px(MENU_ROW))
                .px_3()
                .flex()
                .items_center()
                .rounded_sm()
                .text_sm()
                .text_color(rgb(match (disabled, red) {
                    (true, _) => theme::TEXT_MUTED,
                    (false, true) => theme::ERROR,
                    (false, false) => theme::TEXT,
                }))
                .when(!disabled, |d| d.menu_feedback(red))
                .child(title)
                .when(!disabled, |d| {
                    d.on_click(cx.listener(move |shell, _, window, cx| {
                        cx.stop_propagation();
                        shell.run_action(side, action, window, cx);
                    }))
                })
        });
        Some(
            div()
                .id("menu-dismiss")
                .absolute()
                .inset_0()
                .occlude()
                .on_mouse_down(MouseButton::Left, cx.listener(|shell, _, _, cx| {
                    shell.sftp.actions.menu = None;
                    cx.notify();
                }))
                .on_mouse_down(MouseButton::Right, cx.listener(|shell, _, _, cx| {
                    shell.sftp.actions.menu = None;
                    cx.notify();
                }))
                .child(super::motion::popover(
                    div()
                        .id("menu").max_h(viewport.height-px(16.)).overflow_y_scroll()
                        .absolute()
                        .left(left)
                        .top(top)
                        .w(px(MENU_WIDTH))
                        .p_1()
                        .rounded(px(12.))
                        .bg(rgb(theme::SURFACE))
                        .border_1()
                        .border_color(rgb(theme::SURFACE_ACTIVE))
                        .shadow_lg()
                        // Clicks on the menu itself must not dismiss it before the item runs.
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .children(rows),
                    "sftp-menu-enter",
                ))
                .into_any_element(),
        )
    }

    fn render_dialog(&self, dialog: &Dialog, window: &Window, cx: &mut Context<Self>) -> Div {
        let close = dialog::close_button("dialog-close").on_click(cx.listener(|shell, _, _, cx| shell.close_dialog(cx)));
        let confirm = |id: &str, label: &str, kind: Kind, disabled: bool| {
            let button = dialog::button(id, label, kind, disabled);
            if disabled { button } else { button.on_click(cx.listener(|shell, _, window, cx| shell.confirm_dialog(window, cx))) }
        };
        let focused = self.sftp_dialog_focus.is_focused(window);
        match dialog {
            Dialog::Secrets(jobs) => dialog::card(
                tr("The upload may include private keys or secrets."),
                true,
                close,
                dialog::text(&jobs.iter().flat_map(|(items, ..)| items.iter().map(|i| i.name.clone())).collect::<Vec<_>>().join(", ")),
                vec![confirm("confirm-keys", tr("Upload"), Kind::Error, false).into_any_element()],
            ),
            Dialog::Direct(side, entries) => {
                let dest = self.sftp.remote(other(*side)).and_then(|r| r.endpoint.as_ref()).map(Endpoint::address).unwrap_or_default();
                dialog::card(
                    tr("Direct SSH copy"),
                    false,
                    close,
                    dialog::text(&format!(
                        "{} → {dest}\n{}",
                        entries.iter().map(|e| e.name.clone()).collect::<Vec<_>>().join(", "),
                        tr("Requires SSH key access from the source. Copy stops if the destination exists.")
                    )),
                    vec![confirm("go-direct", tr("Copy"), Kind::Accent, false).into_any_element()],
                )
            }
            Dialog::Create { side, link, input } => {
                let names = self.sftp.panel(*side).map(|p| p.names()).unwrap_or_default();
                let error = name_error(input, &names, None);
                dialog::card(
                    tr(if link.is_some() { "Create symbolic link" } else { "New file" }),
                    false,
                    close,
                    dialog::field(tr("Name"), input, error, &self.sftp_dialog_focus, focused, cx),
                    vec![confirm("confirm-file", tr("Create"), Kind::Accent, error.is_some()).into_any_element()],
                )
            }
            Dialog::Rename { side, from, input } => {
                let taken = self.sftp.panel(*side).map(|p| p.names()).unwrap_or_default();
                let error = name_error(input, &taken, Some(from));
                dialog::card(tr("Rename"), false, close, dialog::field(tr("New filename *"), input, error, &self.sftp_dialog_focus, focused, cx), vec![
                    confirm("dialog-confirm", tr("Confirm"), Kind::Accent, error.is_some()).into_any_element(),
                ])
            }
            Dialog::NewFolder { side, input } => {
                let taken = self.sftp.panel(*side).map(|p| p.names()).unwrap_or_default();
                let error = name_error(input, &taken, None);
                dialog::card(tr("New folder"), false, close, dialog::field(tr("Foldername *"), input, error, &self.sftp_dialog_focus, focused, cx), vec![
                    confirm("dialog-confirm", tr("Confirm"), Kind::Accent, error.is_some()).into_any_element(),
                ])
            }
            Dialog::Delete { items, .. } => {
                let names = items.iter().map(|e| e.name.as_str()).collect::<Vec<_>>().join("\n");
                dialog::card(&delete_title(items), false, close, dialog::text(&names), vec![
                    confirm("dialog-confirm", tr("Delete"), Kind::Error, false).into_any_element(),
                ])
            }
            Dialog::Permissions { side, entry, mode } => self.render_permissions(*side, entry, *mode, close, cx),
            Dialog::Conflict => self.render_conflict(close, cx),
            Dialog::TransferError(conn, id) => {
                let (conn, id) = (*conn, *id);
                let error = self.sftp.actions.transfers.iter().find(|r| r.conn == conn && r.id == id).and_then(|r| r.failure.clone()).unwrap_or_default();
                let send = |control: Control| cx.listener(move |shell: &mut Shell, _, window, cx| {
                    shell.control_transfer(conn, id, control, window);
                    cx.notify();
                });
                dialog::card(tr("Error during transfer"), true, close, dialog::text(&format!("{error} {}", tr("What do you want to do?"))), vec![
                    dialog::button("transfer-cancel", tr("Cancel transfer"), Kind::Error, false).on_click(send(Control::Cancel)).into_any_element(),
                    div().flex_1().into_any_element(),
                    dialog::button("transfer-skip-all", tr("Skip all"), Kind::Text, false).on_click(send(Control::SkipAll)).into_any_element(),
                    dialog::button("transfer-skip", tr("Skip"), Kind::Text, false).on_click(send(Control::Skip)).into_any_element(),
                    dialog::button("transfer-retry", tr("Retry"), Kind::Accent, false).on_click(send(Control::Retry)).into_any_element(),
                ])
            }
            Dialog::Transfers => {
                let rows: Vec<_> = self.sftp.actions.transfers.iter().rev().map(|row| self.render_transfer(row, true, cx)).collect();
                let pending = self.sftp.actions.pending_copies().map(|copy| self.render_pending_copy(copy, true, cx));
                let body = div().id("transfer-list").max_h(window.viewport_size().height * 0.5).overflow_y_scroll().flex().flex_col().gap(px(6.)).children(rows).children(pending);
                dialog::card(tr("Transfers"), false, close, div().child(body), vec![
                    dialog::button("transfers-discard", tr("Discard all"), Kind::Error, false)
                        .on_click(cx.listener(|shell, _, window, cx| {
                            let saved: Vec<_> = shell.sftp.actions.queue.iter().flat_map(|queue| queue.entries()).map(|copy| copy.id).collect();
                            if shell.discard_saved(&saved, window) {
                                let ids: Vec<_> = shell.sftp.actions.transfers.iter().map(|r| (r.conn, r.id)).collect();
                                for (conn, id) in ids {
                                    shell.send_transfer_control(conn, id, Control::Cancel);
                                }
                                shell.sftp.actions.dialog = None;
                            }
                            cx.notify();
                        }))
                        .into_any_element(),
                    div().flex_1().into_any_element(),
                    dialog::button("transfers-close", tr("Close"), Kind::Accent, false).on_click(cx.listener(|shell, _, _, cx| shell.close_dialog(cx))).into_any_element(),
                ])
            }
            Dialog::RestartCopy(id) => {
                let Some(copy) = self.sftp.actions.pending_copies().find(|copy| copy.id == *id) else {
                    return dialog::card(tr("Transfers"), false, close, div(), Vec::new());
                };
                let warning = match copy.job.planned.destination {
                    Destination::Create => tr("This transfer starts from the beginning."),
                    Destination::Replace => tr("Starting over replaces the item at the destination."),
                    Destination::Merge => tr("Starting over merges the folder with the destination and replaces matching files."),
                };
                let text = format!("{}\n{}\n\n{warning}", copy_source(copy), copy_target(copy));
                dialog::card(tr("Restart transfer"), false, close, dialog::text(&text), vec![
                    confirm("restart-copy", tr("Restart transfer"), Kind::Accent, self.sftp.copy_sides(copy).is_none()).into_any_element(),
                ])
            }
            Dialog::Error(error) => dialog::card(tr("Error"), false, close, dialog::text(error), Vec::new()),
            Dialog::EditingInProgress(side) => {
                let count = self.sftp.actions.edits_of(*side).len();
                let host = self.sftp.remote(*side).map(|r| r.label.clone()).unwrap_or_default();
                let text = termian_native::ui_format!("Files being edited on {host}: {count}. Discard changes and connect to a different server?", "Открыто для редактирования на {host}: {count}. Отменить изменения и подключиться к другому серверу?", host = host, count = count);
                dialog::card(tr("File editing is in progress"), false, close, dialog::text(&text), vec![
                    confirm("dialog-confirm", if count == 1 { tr("Discard") } else { tr("Discard all") }, Kind::Error, false).into_any_element(),
                ])
            }
        }
    }

    /// Legacy "Edit permissions": path, the read/write/execute grid and ownership.
    fn render_permissions(&self, side: Side, entry: &Entry, mode: u32, close: Stateful<Div>, cx: &mut Context<Self>) -> Div {
        let path = self.panel_dir(side).map(|dir| join(&dir, &entry.name)).unwrap_or_default();
        let row = || div().w_full().flex().items_center().py(px(11.)).border_b_1().border_color(rgb(theme::SURFACE_ACTIVE));
        let name = |text: &str, bold: bool| {
            div()
                .w(gpui::relative(0.34))
                .when(bold, |d| d.font_weight(FontWeight::BOLD))
                .when(!bold, |d| d.text_color(rgb(theme::TEXT_MUTED)))
                .child(text.to_owned())
        };
        let column = || div().w(gpui::relative(0.22)).flex().justify_end();
        let mut grid = div().mb(px(12.)).flex().flex_col().child(
            row()
                .pt_0()
                .child(name(tr("File Access"), true))
                .children([tr("Read"), tr("Write"), tr("Execute")].map(|title| column().font_weight(FontWeight::BOLD).child(title))),
        );
        for (who, bits) in [tr("Owner"), tr("Groups"), tr("Others")].into_iter().zip(PERMISSION_BITS) {
            grid = grid.child(row().when(who == "Others", |d| d.border_b_0()).child(name(who, false)).children(bits.map(|bit| {
                column().child(dialog::checkbox(&format!("perm-{bit:o}"), "", mode & bit != 0).on_click(cx.listener(move |shell, _, _, cx| {
                    if let Some(Dialog::Permissions { mode, .. }) = &mut shell.sftp.actions.dialog {
                        *mode ^= bit;
                    }
                    cx.notify();
                })))
            })));
        }
        let (user, group) = entry.owner.clone().unwrap_or_default();
        let ownership = div()
            .flex()
            .flex_col()
            .child(row().pt_0().font_weight(FontWeight::BOLD).child(tr("Ownership")))
            .child(row().justify_between().text_color(rgb(theme::TEXT_MUTED)).child(tr("User")).child(user))
            .child(row().justify_between().text_color(rgb(theme::TEXT_MUTED)).child(tr("Group")).child(group));
        let body = div().flex().flex_col().child(div().mb(px(12.)).child(path)).child(grid).child(ownership);
        dialog::card(tr("Edit permissions"), false, close, body, vec![
            dialog::button("dialog-confirm", tr("Save"), Kind::Accent, false)
                .on_click(cx.listener(|shell, _, window, cx| shell.confirm_dialog(window, cx)))
                .into_any_element(),
        ])
    }

    fn render_conflict(&self, close: Stateful<Div>, cx: &mut Context<Self>) -> Div {
        let Some(Resolving { question: Some(question), apply_all, .. }) = self.sftp.actions.resolving.front() else {
            return dialog::card(tr("File already exists"), false, close, div(), Vec::new());
        };
        let answer = |conflict: Conflict| cx.listener(move |shell: &mut Shell, _, window, cx| shell.answer_conflict(conflict, window, cx));
        let mut body = dialog::text(&format!(
            "{}\n{}",
            termian_native::ui_format!("An item named \"{}\" already exists in this location.", "Здесь уже есть объект с именем «{}».", question.name),
            tr("Do you want to replace it with the one you are moving?")
        ));
        if !question.single {
            body = div().child(body).child(div().mt(px(12.)).child(dialog::checkbox("apply-all", tr("Apply to All"), *apply_all).on_click(
                cx.listener(|shell, _, _, cx| {
                    if let Some(front) = shell.sftp.actions.resolving.front_mut() {
                        front.apply_all = !front.apply_all;
                    }
                    cx.notify();
                }),
            )));
        }
        let mut buttons = vec![
            dialog::button("conflict-stop", tr("Stop"), Kind::Error, false).on_click(cx.listener(|shell, _, _, cx| shell.close_dialog(cx))).into_any_element(),
            div().flex_1().into_any_element(),
            dialog::button("conflict-skip", tr("Skip"), Kind::Text, false).on_click(answer(Conflict::Skip)).into_any_element(),
            dialog::button("conflict-replace", tr("Replace"), Kind::Regular, false).on_click(answer(Conflict::Replace)).into_any_element(),
            dialog::button("conflict-duplicate", tr("Duplicate"), Kind::Accent, false).on_click(answer(Conflict::Duplicate)).into_any_element(),
        ];
        if question.is_dir {
            buttons.push(dialog::button("conflict-merge", tr("Merge"), Kind::Regular, false).on_click(answer(Conflict::Merge)).into_any_element());
        }
        dialog::card(tr("File already exists"), false, close, body, buttons)
    }

    /// One transfer: icon, path and numbers, then the bar or the failure, Retry and Discard.
    fn render_transfer(&self, row: &TransferRow, in_dialog: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        let (id, conn) = (row.id, row.conn);
        let link = |key: &str, label: &str| {
            div()
                .id(SharedString::from(format!("{key}-{}-{id}-{in_dialog}", side_key(conn))))
                .px_2()
                .py_1()
                .rounded_sm()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(theme::TEXT))
                .hover(super::pointer::hover)
                .child(label.to_owned())
        };
        let percentage = row.progress.percentage().clamp(0., 100.);
        let end = match &row.failure {
            Some(error) => div()
                .flex()
                .items_center()
                .gap_1()
                .child(
                    div()
                        .id(SharedString::from(format!("failed-{}-{id}-{in_dialog}", side_key(conn))))
                        .rounded_sm().icon_feedback()
                        .flex()
                        .items_center()
                        .gap_1()
                        .text_color(rgb(theme::ERROR))
                        .child(svg().path(icon("alert")).size(px(14.)).text_color(rgb(theme::ERROR)))
                        .child(if row.direction == Direction::Upload { tr("Upload failed") } else { tr("Download failed") })
                        .tooltip({
                            let error = error.clone();
                            move |_, cx| cx.new(|_| DragPreview(error.clone())).into()
                        })
                        .on_click(cx.listener(move |shell, _, window, cx| {
                            shell.open_dialog(Dialog::TransferError(conn, id), window);
                            cx.notify();
                        })),
                )
                .child(link("retry", tr("Retry")).on_click(cx.listener(move |shell, _, window, cx| {
                    shell.control_transfer(conn, id, Control::Retry, window);
                    cx.notify();
                }))),
            // Legacy bar: 30% of the row, between 80 and 300 px.
            None => div().w(gpui::relative(0.3)).min_w(px(80.)).max_w(px(300.)).flex_none().px(px(10.)).child(
                div()
                    .h(px(4.))
                    .rounded_full()
                    .bg(rgb(theme::SURFACE_ACTIVE))
                    .child(div().h_full().rounded_full().bg(rgb(theme::ACCENT)).w(gpui::relative(percentage / 100.))),
            ),
        };
        div()
            .id(SharedString::from(format!("transfer-{}-{id}-{in_dialog}", side_key(conn))))
            .h(px(40.))
            .px(px(10.))
            .flex()
            .items_center()
            .gap_2()
            .text_xs()
            .when(in_dialog, |d| d.rounded(px(18.)).bg(rgb(theme::DIALOG_ROW)))
            .child(svg().path(icon(if row.is_dir { "folder" } else { "file" })).size(px(18.)).flex_none().text_color(rgb(if row.is_dir { super::sftp::FOLDER } else { super::hosts::icon_color("file") })))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(div().flex_none().max_w(gpui::relative(0.5)).truncate().text_color(rgb(theme::TEXT)).child(row.label.clone()))
                    .when(row.failure.is_none(), |d| {
                        d.child(div().flex_1().min_w_0().truncate().text_color(rgb(theme::TEXT_MUTED)).child(row.progress.summary(row.is_dir)))
                    }),
            )
            .child(end)
            .child(link("discard", tr("Discard")).on_click(cx.listener(move |shell, _, window, cx| {
                shell.control_transfer(conn, id, Control::Cancel, window);
                cx.notify();
            })))
    }

    fn render_pending_copy(&self, copy: &QueuedCopy, in_dialog: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        let id = copy.id;
        let ready = self.sftp.copy_sides(copy).is_some();
        let endpoints = match &copy.relay {
            Some(relay) => format!("{}, {}", copy.endpoint.address(), relay.address()),
            None => copy.endpoint.address(),
        };
        let details = format!("{}\n{}", copy_source(copy), copy_target(copy));
        div()
            .id(SharedString::from(format!("pending-copy-{id}-{in_dialog}")))
            .min_h(px(40.))
            .px(px(10.))
            .flex()
            .items_center()
            .gap_2()
            .text_xs()
            .when(in_dialog, |d| d.rounded(px(18.)).bg(rgb(theme::DIALOG_ROW)))
            .child(div().flex_1().min_w_0().flex().flex_col()
                .child(div().truncate().text_color(rgb(theme::TEXT)).child(copy.job.planned.target.clone()))
                .child(div().truncate().text_color(rgb(theme::TEXT_MUTED)).child(
                    if ready { tr("Ready to restart transfer").to_owned() } else { format!("{} {endpoints}", tr("Connect to restart transfer:")) }
                )))
            .tooltip(move |_, cx| cx.new(|_| DragPreview(details.clone())).into())
            .child(dialog::button("restart-pending", tr("Restart transfer"), Kind::Text, !ready)
                .when(ready, |link| link.on_click(cx.listener(move |shell, _, window, cx| {
                    shell.open_dialog(Dialog::RestartCopy(id), window);
                    cx.notify();
                }))))
            .child(dialog::button("discard-pending", tr("Discard"), Kind::Text, false)
                .on_click(cx.listener(move |shell, _, window, cx| {
                    if shell.discard_saved(&[id], window)
                        && shell.sftp.actions.pending_copies().next().is_none()
                        && shell.sftp.actions.transfers.is_empty()
                    {
                        shell.sftp.actions.dialog = None;
                    }
                    cx.notify();
                })))
    }

    /// Saved copies of opened remote files, with UPLOAD and Discard.
    pub fn render_edits_bar(&self, cx: &mut Context<Self>) -> Option<Div> {
        let changed = self.sftp.actions.edits.changed();
        if changed.is_empty() {
            return None;
        }
        let link = |id: String, label: &str, accent: bool| {
            div()
                .id(SharedString::from(id))
                .px_2()
                .py_1()
                .rounded_sm()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(if accent { theme::ACCENT } else { theme::TEXT }))
                .hover(super::pointer::hover)
                .child(label.to_owned())
        };
        let row = |file: &Edited| {
            let id = file.id;
            div()
                .h(px(40.))
                .px(px(10.))
                .flex()
                .items_center()
                .gap_2()
                .rounded(px(12.))
                .bg(rgb(theme::DIALOG_ROW))
                .text_xs()
                .child(super::hosts::colored_icon("file", 18.))
                .child(div().flex_1().min_w_0().truncate().text_color(rgb(theme::TEXT)).child(file.name()))
                .child(div().flex_none().text_color(rgb(theme::TEXT_MUTED)).child(format_size(file.size())))
                .child(div().flex_none().text_color(rgb(theme::TEXT_MUTED)).child(file.modified().map(format_time).unwrap_or_default()))
                .child(link(format!("edit-upload-{id}"), tr("UPLOAD"), true).on_click(cx.listener(move |shell, _, _, cx| {
                    shell.upload_edit(id, cx);
                    cx.notify();
                })))
                .child(link(format!("edit-discard-{id}"), tr("Discard"), false).on_click(cx.listener(move |shell, _, _, cx| {
                    shell.sftp.actions.edits.erase(id);
                    cx.notify();
                })))
        };
        let bar = div().flex_none().p(px(10.)).flex().flex_col().gap(px(6.)).bg(rgb(theme::SURFACE)).border_t_1().border_color(rgb(theme::TITLE_BAR));
        if let [file] = changed.as_slice() {
            return Some(bar.child(row(file)));
        }
        let ids: Vec<EditId> = changed.iter().map(|f| f.id).collect();
        let open = self.sftp.actions.edits_open;
        let header = div()
            .flex()
            .items_center()
            .text_xs()
            .text_color(rgb(theme::TEXT))
            .child(div().flex_1().child(termian_native::ui_format!("Modified open files: {}", "Изменено открытых файлов: {}", changed.len())))
            .child(link("edits-upload-all".into(), tr("UPLOAD ALL"), true).on_click(cx.listener(move |shell, _, _, cx| {
                for id in &ids {
                    shell.upload_edit(*id, cx);
                }
                cx.notify();
            })))
            .child(link("edits-discard-all".into(), tr("DISCARD ALL"), false).on_click(cx.listener(|shell, _, _, cx| {
                for id in shell.sftp.actions.edits.changed().iter().map(|f| f.id).collect::<Vec<_>>() {
                    shell.sftp.actions.edits.erase(id);
                }
                cx.notify();
            })))
            .child(
                div()
                    .id("edits-toggle")
                    .rounded_sm().icon_feedback()
                    .px_2()
                    .child(svg().path(icon("caret_down")).size(px(10.)).text_color(rgb(theme::TEXT)).when(open, |s| {
                        s.with_transformation(gpui::Transformation::rotate(gpui::percentage(0.5)))
                    }))
                    .on_click(cx.listener(|shell, _, _, cx| {
                        shell.sftp.actions.edits_open = !shell.sftp.actions.edits_open;
                        cx.notify();
                    })),
            );
        Some(bar.child(header).when(open, |d| {
            d.child(div().id("edits-list").max_h(px(240.)).overflow_y_scroll().flex().flex_col().gap(px(6.)).children(changed.into_iter().map(row)))
        }))
    }

    /// The bar under both panels: newest transfer and the way to see all.
    pub fn render_transfer_bar(&self, cx: &mut Context<Self>) -> Option<Div> {
        let count = self.sftp.actions.transfers.len() + self.sftp.actions.pending_copies().count();
        let newest = self.sftp.actions.transfers.last().map(|row| self.render_transfer(row, false, cx))
            .or_else(|| self.sftp.actions.pending_copies().next_back().map(|copy| self.render_pending_copy(copy, false, cx)));
        if count == 0 && self.sftp.actions.queue_error.is_none() {
            return Some(div().flex_none().px_3().py_3().rounded_t(px(7.)).rounded_b(px(26.))
                .bg(rgb(theme::WARM)).text_size(px(16.)).font_weight(gpui::FontWeight::BOLD)
                .child(format!("{} · 0", tr("Transfers"))));
        }
        let details = if count > 1 { termian_native::ui_format!("All transfers ({count})", "Все передачи ({count})", count = count) } else { tr("Details").to_owned() };
        Some(
            div()
                .flex_none()
                .pr(px(10.))
                .flex()
                .items_center()
                .bg(rgb(theme::WARM)).rounded_b(px(26.))
                .border_t_1()
                .border_color(rgb(theme::TITLE_BAR))
                .child(div().flex_1().min_w_0().children(newest))
                .when_some(self.sftp.actions.queue_error.clone(), |d, error| {
                    d.child(dialog::button("sftp-queue-error", tr("SFTP queue error"), Kind::Error, false)
                        .on_click(cx.listener(move |shell, _, window, cx| {
                            shell.open_dialog(Dialog::Error(error.clone()), window);
                            cx.notify();
                        })))
                })
                .when(count > 0, |d| d.child(
                    div()
                        .id("transfers-details")
                        .px_2()
                        .py_1()
                        .rounded_sm()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(theme::TEXT))
                        .hover(super::pointer::hover)
                        .child(details)
                        .on_click(cx.listener(|shell, _, window, cx| {
                            shell.open_dialog(Dialog::Transfers, window);
                            cx.notify();
                        })),
                )),
        )
    }
}

fn side_key(side: Side) -> &'static str {
    match side {
        Side::Left => "local",
        Side::Right => "remote",
    }
}
