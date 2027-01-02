//! A terminal tab: draws the emulator grid and forwards keys to the session.

use termian_native::language::text as tr;
use alacritty_terminal::index::Side;
use futures::StreamExt;
use crate::ui::appearance::rgb;
use gpui::{
    canvas, div, fill, font, outline, point, prelude::*, px, size, App, BorderStyle, Bounds, ClipboardItem,
    Context, DispatchPhase, FocusHandle, Focusable, Font, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, Point, ScrollDelta, ScrollWheelEvent, SharedString, TextRun, Window,
};
use std::{cell::Cell, rc::Rc};
use termian_native::login::{Answer, LoginEvent, LoginProgress, LoginState, Stage};
use termian_native::session::{self, Session, SessionEvent, SshTarget};
use termian_native::terminal::mouse::{Button as TerminalButton, Event as TerminalMouse};
use termian_native::terminal::{paste_bytes, Modifiers, Run, Terminal};
use termian_native::terminal_settings::{font_face, TerminalSettings};

use super::pointer::PointerFeedback;
use super::text_input::{self, Mode};
use super::login_view::{self, LoginActions, LoginTarget};
#[path = "serial_form.rs"]
mod serial_form;
#[path = "ssh_explorer.rs"]
mod ssh_explorer;

use super::assets::icon;
use super::shortcut_actions::{ClearTerminalBuffer, CopyFromTerminal, OpenTerminalSearch, PasteToTerminal, SelectAllInTerminal};

/// Where an SSH tab connects to; kept so the connection can be retried.
#[derive(Clone)]
pub struct Connection {
    pub label: String,
    pub os: Option<String>,
    pub flag: Option<u8>,
    pub target: SshTarget,
    /// Offered on the Username question.
    pub identities: Vec<termian_native::login::IdentityChoice>,
    /// A saved host: «Continue & Save» can keep the typed username in it.
    pub saved_host: bool,
}

/// Requests from the tab to the window.
pub enum TerminalEvent {
    QuickPanel(super::side_panel::Tab),
    Close,
    Connected,
    /// The session ended (the tab may stay open).
    Ended,
    /// «Edit host» on the failed connection screen.
    EditHost,
    /// «Continue & Save»: the typed username goes into the saved host.
    SaveUsername(String),
    /// «Detect OS» found the host's system.
    Os(String),
    /// A serial port opened (its label); the window records the session.
    SerialConnected(String),
    /// Bytes the user typed or pasted (for Broadcast input).
    Input(Vec<u8>),
    Copied,
    PromptReady,
    AssistantChanged,
    ExplorerChanged,
    ExplorerTerminal(String),
    MacroChanged,
    /// Shell integration saw a command finish.
    Command(String),
    /// Existing shell history extracted outside the terminal stream.
    History(Vec<String>),
}

/// Shell integration of one session: installed once the output is quiet,
/// commands reported after the hooks say they are ready.
#[derive(Default)]
struct Integration {
    scanner: termian_native::shell_integration::Scanner,
    /// Wanted for this tab (a shell, and Settings → Terminal allows it).
    wanted: bool,
    waiting: bool,
    answered: bool,
    ready: bool,
    command: Option<String>,
}

impl gpui::EventEmitter<TerminalEvent> for TerminalView {}

#[derive(Clone, Copy)]
struct CellGrid {
    origin: Point<Pixels>,
    cell_width: Pixels,
    line_height: Pixels,
}

impl CellGrid {
    fn span(self, row: usize, column: usize, columns: usize) -> Bounds<Pixels> {
        Bounds::new(
            self.origin + point(self.cell_width * column, self.line_height * row),
            size(self.cell_width * columns, self.line_height),
        )
    }

    fn contains(self, position: Point<Pixels>, rows: usize, columns: usize) -> bool {
        let offset = position - self.origin;
        offset.x >= px(0.) && offset.y >= px(0.)
            && offset.x < self.cell_width * columns && offset.y < self.line_height * rows
    }

    fn edge_scroll_lines(self, y: Pixels, rows: usize) -> i32 {
        let y = f32::from(y - self.origin.y);
        let line_height = f32::from(self.line_height);
        let edge = line_height * 0.25;
        let bottom = line_height * rows as f32 - edge;
        let (distance, direction) = if y < edge {
            (edge - y, 1)
        } else if y >= bottom {
            (y - bottom, -1)
        } else {
            return 0;
        };
        direction * (1 + (distance / 8.).min(23.) as i32)
    }

    fn hit(self, position: Point<Pixels>, rows: usize, columns: usize) -> (usize, usize, Side) {
        let local = position - self.origin;
        let row = ((local.y / self.line_height).floor() as usize).min(rows - 1);
        let x = local.x / self.cell_width;
        let column = (x.floor() as usize).min(columns - 1);
        let side = if x - column as f32 >= 0.5 { Side::Right } else { Side::Left };
        (row, column, side)
    }
}

fn paint_run(run: &Run, origin: Point<Pixels>, grid: CellGrid, size: Pixels, face: &Font, window: &mut Window) {
    let text = run.text.trim_end_matches(' ');
    if text.is_empty() {
        return;
    }
    let color = gpui::rgb(run.fg).into();
    let layout = window.text_system().shape_line(
        SharedString::from(text.to_owned()), size,
        &[TextRun { len: text.len(), font: face.clone(), color, background_color: None, underline: None, strikethrough: None }],
        None,
    );
    let baseline = origin.y + (grid.line_height + layout.ascent - layout.descent) / 2.;
    let offsets = (!text.is_ascii()).then(|| text.char_indices().map(|(offset, _)| offset).collect::<Vec<_>>());
    let mut cluster = None;
    for shaped in &layout.runs {
        for glyph in &shaped.glyphs {
            let (offset, cluster_x) = *cluster.get_or_insert((glyph.index, glyph.position.x));
            let cluster_x = if offset == glyph.index {
                cluster_x
            } else {
                cluster = Some((glyph.index, glyph.position.x));
                glyph.position.x
            };
            let column = offsets.as_ref().map_or(Some(glyph.index), |offsets| offsets.binary_search(&glyph.index).ok());
            let Some(column) = column else { continue };
            let origin = point(
                origin.x + grid.cell_width * (column * run.cell_columns) + (glyph.position.x - cluster_x),
                baseline,
            );
            if glyph.is_emoji {
                let _ = window.paint_emoji(origin, shaped.font_id, glyph.id, size);
            } else {
                let _ = window.paint_glyph(origin, shaped.font_id, glyph.id, size, color);
            }
        }
    }
}

const PADDING: f32 = 10.;


pub struct TerminalView {
    pub(crate) draft_base: std::path::PathBuf,
    dock_left: bool,
    dock_width: f32,
    dock_drag: Option<(f32, f32)>,
    local_folder: Option<std::path::PathBuf>,
    local_entries: Vec<termian_native::files::Entry>,
    browser: Option<termian_native::forwarding::Browser>,
    pub(super) browser_status: String,
    zoom: i32,
    paste_review: Option<String>,
    transcript: termian_native::terminal::Transcript,
    quick_panel: Option<gpui::Task<()>>,
    pub(super) assistant_open: bool,
    pub(super) assistant: super::assistant::Assistant,
    pub(super) assistant_command: super::assistant::CommandState,
    terminal: Terminal,
    session: Session,
    terminal_macro: TerminalMacro,
    macro_archive: Option<termian_native::terminal_macro::Archive>,
    macro_archive_has_commands: bool,
    focus: FocusHandle,
    _selection_blur: gpui::Subscription,
    closed: bool,
    cell_width: Option<f32>,
    grid_origin: Rc<Cell<Point<Pixels>>>,
    selection_drag: Option<SelectionDrag>,
    mouse_scroll: Point<f32>,
    local_scroll: f32,
    /// SSH tabs show the connection screen until the shell is ready.
    connection: Option<Connection>,
    openssh: bool,
    login: Option<LoginState>,
    /// The shell became ready: the connection screen hands over (legacy animation).
    connected: Option<LoginProgress>,
    /// The host's «Backspace: Ctrl+H»: Backspace sends ^H instead of DEL.
    ctrl_h_backspace: bool,
    login_focus: FocusHandle,
    /// Bumped on retry; events from the replaced session are ignored.
    pub(super) generation: u64,
    /// Where the output is recorded; dropping it finishes the log.
    log: Option<termian_native::session_log::SessionLog>,
    /// Set when the session closes; reported as [`TerminalEvent::Ended`].
    ended: bool,
    /// Settings → Terminal, as of the last change.
    settings: TerminalSettings,
    last_bell: Option<std::time::Instant>,
    /// Font family the faces below were worked out for, and the faces.
    faces: Option<(String, Faces)>,
    /// The shell was ready at least once (only then a lost session reconnects).
    was_ready: bool,
    /// «Autoreconnect» is retrying a lost session.
    reconnect: Option<session::Backoff>,
    /// A snippet typed once the shell is first ready (legacy `startupSnippet`).
    startup: Option<String>,
    /// «Search terminal»: the query while the bar is open, and whether it matched.
    search: Option<String>,
    search_found: bool,
    search_focus: FocusHandle,
    area: Option<(f32, f32)>,
    /// The Serial tab's form, until it connects.
    serial_form: Option<serial_form::SerialForm>,
    pub(super) serial_path: Option<String>,
    integration: Integration,
    explorer: ssh_explorer::Explorer,
    explorer_focus: FocusHandle,
    /// The screen as it was before the install line: shown instead of the
    /// alternate screen the line is typed on, until the shell leaves it.
    frozen: Option<termian_native::terminal::Snapshot>,
    last_output: std::time::Instant,
    autocomplete: Autocomplete,
}

#[derive(Default)]
struct SelectionDrag {
    autoscroll: Option<gpui::Task<()>>,
}

/// The inline autocomplete popup of this terminal.
#[derive(Default)]
struct Autocomplete {
    /// Settings allow it and the pane is not split (legacy keeps it off there).
    enabled: bool,
    candidates: std::sync::Arc<termian_native::autocomplete::Candidates>,
    line: termian_native::autocomplete::Line,
    shown: Vec<termian_native::autocomplete::Suggestion>,
    dismissed: bool,
}

impl Autocomplete {
    fn refresh(&mut self, bracketed: bool) {
        self.shown = match self.line.text() {
            Some(typed) if self.enabled && !self.dismissed => self.candidates.matching(typed, bracketed),
            _ => Vec::new(),
        };
    }

    fn accept(&mut self, index: usize, bracketed: bool) -> Option<Vec<u8>> {
        let rest = self.shown.get(index)?.rest(self.line.text()?);
        if rest.is_empty() || (!bracketed && rest.chars().any(char::is_control)) {
            return None;
        }
        let bytes = paste_bytes(rest, bracketed);
        self.line.insert(rest);
        self.shown.clear();
        Some(bytes)
    }
}

fn suggestion_preview(text: &str) -> String {
    text.replace("\r\n", "\n").replace(['\r', '\n', '\u{2028}', '\u{2029}'], " ↵ ").replace(char::is_control, " ")
}

type Faces = ((SharedString, f32), (SharedString, f32));

/// Used when a bundled font's files cannot be found.
const FALLBACK_FONT: &str = "Menlo";

#[derive(Clone, Copy)]
enum ReplayEnd {
    Completed,
    Stopped,
    Unconfirmed,
    Failed(i32),
}

#[derive(Default)]
struct TerminalMacro {
    review_open: bool,
    commands: Vec<String>,
    recording: bool,
    submitted: Option<String>,
    replay: Option<usize>,
    outcome: Option<(usize, ReplayEnd)>,
    exited: bool,
    storage_status: Option<(&'static str, bool)>,
    schedule: Option<(chrono::DateTime<chrono::Local>, gpui::Task<()>)>,
    schedule_skipped: bool,
}

impl TerminalMacro {
    fn finish(&mut self, reason: ReplayEnd) {
        if let Some(index) = self.replay.take() {
            self.outcome = Some((index + 1, reason));
        }
    }
}

impl TerminalView {
    pub(super) fn ssh_endpoint(&self) -> Option<String> {
        let target = &self.connection.as_ref()?.target;
        let user = target.username.as_deref().filter(|s| !s.is_empty()).map(|s| format!("{s}@")).unwrap_or_default();
        Some(format!("{user}{} · {}", target.host, target.port))
    }


    /// The login screen is up and has not failed: the tab is shown green.

    pub fn is_connecting(&self) -> bool {
        self.login.as_ref().is_some_and(|login| login.error.is_none())
    }

    /// A local shell; it gets the shell integration once it is quiet.
    pub fn new(session: Session, settings: &TerminalSettings, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut view = Self::build(session, None, settings, window, cx);
        if (settings.shell_integration || view.session.local_vpn_name().is_some()) && !cfg!(windows) {
            view.integration.wanted = true;
            view.schedule_integration(window, cx);
        }
        view
    }

    pub fn ssh(connection: Connection, settings: &TerminalSettings, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let session = session::ssh(connection.target.clone(), 80, 24);
        Self::build(session, Some(connection), settings, window, cx)
    }
    pub(super) fn plain(session: Session, settings: &TerminalSettings, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut v = Self::build(session, None, settings, window, cx);
        v.openssh = true;
        v.closed = true;
        v
    }

    fn build(mut session: Session, connection: Option<Connection>, settings: &TerminalSettings, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        let login_focus = cx.focus_handle();
        window.focus(if connection.is_some() { &login_focus } else { &focus });
        Self::listen(&mut session, 0, window, cx);
        let selection_blur = cx.on_blur(&focus, window, |view, _, _| {
            view.selection_drag = None;
        });
        Self {
            assistant_open: false,
            assistant: Default::default(),
            assistant_command: Default::default(),
            terminal_macro: Default::default(),
            macro_archive: None,
            macro_archive_has_commands: false,
            browser: None,
            browser_status: String::new(),
            draft_base: Default::default(),
            dock_left: false,
            dock_width: 340.,
            dock_drag: None,
            local_folder: None,
            local_entries: Vec::new(),
            transcript: Default::default(),
            zoom: 0,
            paste_review: None,
            terminal: Terminal::with_settings(80, 24, settings),
            session,
            focus,
            _selection_blur: selection_blur,
            closed: false,
            cell_width: None,
            grid_origin: Rc::default(),
            selection_drag: None,
            mouse_scroll: point(0., 0.),
            local_scroll: 0.,
            login: connection.as_ref().map(|_| LoginState::default()),
            connected: None,
            ctrl_h_backspace: false,
            connection,
            openssh: false,
            login_focus,
            generation: 0,
            quick_panel: None,
            log: None,
            ended: false,
            settings: settings.clone(),
            last_bell: None,
            faces: None,
            was_ready: false,
            reconnect: None,
            startup: None,
            search: None,
            search_found: true,
            search_focus: cx.focus_handle(),
            area: None,
            serial_form: None,
            serial_path: None,
            integration: Integration::default(),
            explorer: Default::default(),
            explorer_focus: cx.focus_handle(),
            frozen: None,
            last_output: std::time::Instant::now(),
            autocomplete: Autocomplete::default(),
        }
    }

    /// A Serial tab: the legacy form, then the port's session.
    pub fn serial(settings: &TerminalSettings, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut view = Self::build(session::replay(Vec::new()), None, settings, window, cx);
        view.serial_form = Some(serial_form::SerialForm::new());
        view.closed = true;
        window.focus(&view.login_focus);
        view.watch_serial_ports(window, cx);
        view
    }

    /// New Settings → Terminal values: colours, font and scrollback change in place.
    pub fn apply_settings(&mut self, settings: &TerminalSettings, cx: &mut Context<Self>) {
        if settings.font_family != self.settings.font_family || settings.font_size != self.settings.font_size {
            self.cell_width = None;
        }
        self.terminal.apply(settings);
        self.settings = settings.clone();
        if let Some(connection) = self.connection.as_mut() {
            connection.target.options.import_history = settings.shell_history_import;
        }
        cx.notify();
    }

    fn font_size(&self) -> f32 {
        (self.settings.font_size as i32 + self.zoom).clamp(7, 72) as f32
    }

    fn line_height(&self) -> f32 {
        (self.font_size() * self.settings.line_height.clamp(100, 220) as f32 / 100.).round()
    }

    /// Family and weight of regular and bold text.
    fn faces(&mut self) -> Faces {
        let family = &self.settings.font_family;
        if let Some((cached, faces)) = &self.faces {
            if cached == family {
                return faces.clone();
            }
        }
        let face = font_face(family);
        let faces = if face.files.is_empty() {
            let family = SharedString::from(family.clone());
            ((family.clone(), 400.), (family, 700.))
        } else if !termian_native::terminal_settings::font_available(&face) {
            ((FALLBACK_FONT.into(), 400.), (FALLBACK_FONT.into(), 700.))
        } else {
            ((face.regular.0.into(), face.regular.1 as f32), (face.bold.0.into(), face.bold.1 as f32))
        };
        self.faces = Some((family.clone(), faces.clone()));
        faces
    }

    /// The next reconnect attempt of a lost session, after the backoff delay.
    fn schedule_reconnect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(backoff) = self.reconnect.as_mut() else { return };
        let delay = backoff.next_delay();
        let generation = self.generation;
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update_in(cx, |view, window, cx| {
                if view.generation == generation && view.reconnect.is_some() {
                    view.reconnect_now(window, cx);
                }
            });
        })
        .detach();
    }

    /// Opens a new session in place of the lost one; the screen and log stay.
    fn reconnect_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(connection) = self.connection.clone() else { return };
        let (columns, rows) = self.terminal.size();
        self.reset_automation();
        self.generation += 1;
        self.session = session::ssh(connection.target, columns as u16, rows as u16);
        Self::listen(&mut self.session, self.generation, window, cx);
        cx.notify();
    }

    /// «Bell sound»: the legacy bell, at most a few times a second.
    fn ring(&mut self) {
        if !self.settings.bell_sound || self.last_bell.is_some_and(|at| at.elapsed() < std::time::Duration::from_millis(150)) {
            return;
        }
        self.last_bell = Some(std::time::Instant::now());
        play_bell();
    }

    /// Records everything the session prints to an encrypted session log.
    pub fn stop_log(&mut self) {
        if let Some(log) = self.log.take() { log.finish(); }
    }

    pub fn with_log(mut self, log: Option<termian_native::session_log::SessionLog>) -> Self {
        self.log = log;
        self
    }

    /// A startup snippet for a local shell that is already open: typed after
    /// the shell integration line, or at once without it.
    pub fn set_local_startup(&mut self, script: String) {
        if self.integration.wanted {
            self.startup = Some(script);
        } else {
            self.run(&script);
        }
    }

    pub fn with_ctrl_h_backspace(mut self, on: bool) -> Self {
        self.ctrl_h_backspace = on;
        self
    }

    pub fn with_startup(mut self, script: Option<String>) -> Self {
        self.startup = script;
        self
    }

    /// A recorded session, read-only.
    pub fn replay(data: Vec<u8>, note: Option<&str>, settings: &TerminalSettings, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut view = Self::build(session::replay(Vec::new()), None, settings, window, cx);
        view.closed = true;
        let note = note.map(str::to_owned);
        cx.spawn_in(window, async move |this, cx| {
            for bytes in data.chunks(32 * 1024) {
                if this.update(cx, |view, cx| { view.terminal.feed(bytes); cx.notify(); }).is_err() { return; }
                cx.background_executor().timer(std::time::Duration::from_millis(1)).await;
            }
            if let Some(note) = note {
                let _ = this.update(cx, |view, cx| {
                    view.terminal.feed(format!("\r\n\x1b[31m{note}\x1b[0m\r\n").as_bytes());
                    cx.notify();
                });
            }
        }).detach();
        view
    }

    fn listen(session: &mut Session, generation: u64, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(mut events) = session.take_events() {
            cx.spawn_in(window, async move |this, cx| {
                while let Some(event) = events.next().await {
                    let alive = this.update_in(cx, |view, window, cx| {
                        if view.generation != generation {
                            return None;
                        }
                        let pending = view.handle(event, window, cx);
                        if std::mem::take(&mut view.ended) {
                            cx.emit(TerminalEvent::Ended);
                        }
                        cx.notify();
                        pending
                    });
                    match alive {
                        Err(_) => break,
                        Ok(Some(write)) => cx.background_executor().spawn(async move { write(); }).await,
                        Ok(None) => {}
                    }
                }
            })
            .detach();
        }
    }

    fn handle(&mut self, event: SessionEvent, window: &mut Window, cx: &mut Context<Self>) -> Option<Box<dyn FnOnce() + Send>> {
        if let SessionEvent::Closed(Some(reason)) = &event {
            crate::network_diagnostics::record("Terminal", reason);
        }
        if matches!(&event, SessionEvent::Closed(_)) {
            self.reset_automation();
            self.explorer.disconnected();
        }
        match event {
            SessionEvent::Login(LoginEvent::Stage(Stage::Ready)) if self.openssh => {
                self.closed = false;
                cx.emit(TerminalEvent::Connected);
                window.focus(&self.focus);
            }
            SessionEvent::Login(LoginEvent::Stage(Stage::Ready)) => {
                if let Some(mut login) = self.login.take() {
                    login.apply(LoginEvent::Stage(Stage::Ready));
                    if super::motion::enabled() {
                        let motion = login.motion;
                        let key = self.generation;
                        self.connected = Some(motion);
                        if let Some(finish) = motion.finish_at() {
                            let timer = cx.background_executor().timer(finish.saturating_duration_since(std::time::Instant::now()));
                            cx.spawn(async move |this, cx| {
                                timer.await;
                                let _ = this.update(cx, |view, cx| {
                                    if view.generation == key && view.connected == Some(motion) {
                                        view.connected = None;
                                        cx.notify();
                                    }
                                });
                            })
                            .detach();
                        }
                    }
                }
                self.closed = false;
                let reattaching = self.was_ready && self.connection.as_ref().is_some_and(|c| c.target.options.tmux.is_some());
                if !self.was_ready {
                    cx.emit(TerminalEvent::Connected);
                } else {
                    cx.emit(TerminalEvent::AssistantChanged);
                }
                self.was_ready = true;
                if self.reconnect.take().is_some() {
                    self.terminal.feed(b"\r\n\x1b[2m[Reconnected]\x1b[0m\r\n");
                }
                if reattaching {
                    self.startup = None;
                    self.frozen = None;
                    self.integration.waiting = false;
                    self.integration.scanner = Default::default();
                } else if self.settings.shell_integration {
                    // A new shell (also after a reconnect) gets the hooks; a
                    // startup snippet is typed after them.
                    self.integration = Integration { wanted: true, ..Integration::default() };
                    self.schedule_integration(window, cx);
                } else if let Some(script) = self.startup.take() {
                    self.run(&script);
                }
                self.reload_explorer(cx);
                window.focus(&self.focus);
            }
            // A reconnect that needs an answer from the user shows the connection screen.
            SessionEvent::Login(event @ (LoginEvent::Prompt { .. } | LoginEvent::HostKey(_) | LoginEvent::HostKeyChanged(_))) if self.reconnect.is_some() => {
                self.reconnect = None;
                let mut login = LoginState::default();
                login.apply(event);
                self.login = Some(login);
                window.focus(&self.login_focus);
            }
            SessionEvent::Closed(reason) if self.reconnect.is_some() => {
                let reason = reason.unwrap_or_else(|| tr("The connection was closed.").into());
                self.terminal.feed(format!("\x1b[2m[{}]\x1b[0m\r\n", termian_native::ui_format!("Reconnect failed: {reason}", "Не удалось подключиться повторно: {reason}", reason = reason)).as_bytes());
                self.schedule_reconnect(window, cx);
            }
            SessionEvent::Login(event) => {
                let asks_text = matches!(event, LoginEvent::Prompt { .. });
                if let Some(login) = self.login.as_mut() {
                    login.apply(event);
                }
                if asks_text {
                    window.focus(&self.login_focus);
                }
            }
            SessionEvent::Closed(reason) if self.login.is_some() => {
                self.closed = true;
                if let Some(login) = self.login.as_mut() {
                    login.fail(reason.unwrap_or_else(|| tr("The connection was closed.").into()));
                }
            }
            SessionEvent::Output(bytes) if self.openssh => {
                self.terminal.feed(&bytes);
                let replies = self.terminal.take_replies();
                if !replies.is_empty() {
                    self.session.write(&replies);
                }
                return self.log.as_ref().and_then(|log| log.queue(bytes));
            }
            SessionEvent::Output(bytes) => {
                self.last_output = std::time::Instant::now();
                let (bytes, events) = self.integration.scanner.scan_with_offsets(&bytes);
                let mut start = 0;
                for (offset, event) in events {
                    self.transcript.feed(&bytes[start..offset]);
                    self.assistant.capture(&bytes[start..offset]);
                    self.shell_event(event, cx);
                    start = offset;
                }
                self.transcript.feed(&bytes[start..]);
                self.assistant.capture(&bytes[start..]);
                self.terminal.feed(&bytes);
                if self.frozen.is_some() && !self.terminal.alt_screen() {
                    self.frozen = None;
                }
                if self.terminal.take_bell() {
                    self.ring();
                }
                let replies = self.terminal.take_replies();
                if !replies.is_empty() {
                    self.session.write(&replies);
                }
                return self.log.as_ref().and_then(|log| log.queue(bytes));
            }
            SessionEvent::Closed(Some(reason))
                if reason.starts_with(session::CONNECTION_LOST) && self.was_ready && self.settings.autoreconnect && self.connection.is_some() =>
            {
                self.closed = true;
                self.terminal.feed(format!("\r\n\x1b[33m[{}. {}]\x1b[0m\r\n", tr(&reason), tr("Reconnecting…")).as_bytes());
                self.reconnect = Some(session::Backoff::default());
                cx.emit(TerminalEvent::AssistantChanged);
                self.schedule_reconnect(window, cx);
            }
            SessionEvent::History(commands) => {
                if self.settings.shell_history_import && !self.closed {
                    cx.emit(TerminalEvent::History(commands));
                }
            }
            SessionEvent::Os(os) => {
                if let Some(connection) = self.connection.as_mut() {
                    connection.os.get_or_insert_with(|| os.clone());
                }
                cx.emit(TerminalEvent::Os(os));
            }
            SessionEvent::Closed(_) => {
                self.session.release_local_vpn();
                self.closed = true;
                self.log = None;
                self.ended = true;
                self.terminal.feed(format!("\r\n\x1b[2m[{}]\x1b[0m\r\n", tr("Session closed")).as_bytes());
            }
        }
        None
    }

    /// Legacy search field keys: typing searches up from the last match,
    /// Enter finds the previous match, Shift+Enter the next, Escape closes.
    fn on_search_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let Some(query) = self.search.as_mut() else { return };
        use super::dialog::Key;
        match text_input::edit("terminal-search", Some(query), keystroke, Mode::Line, cx) {
            Key::Escape => self.close_search(window),
            Key::Enter => {
                let query = query.clone();
                self.search_found = self.terminal.find(&query, !keystroke.modifiers.shift, false);
            }
            Key::Edited => {
                let query = query.clone();
                self.search_found = self.terminal.find(&query, true, true) || query.is_empty();
            }
            Key::Ignored => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    pub fn open_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search.get_or_insert_with(String::new);
        window.focus(&self.search_focus);
        cx.notify();
    }

    /// The terminal theme's background and text, for tinting the window around it.
    pub(crate) fn chrome(&self) -> termian_native::theme::Chrome {
        super::appearance::chrome(self.terminal.look().background)
    }

    pub fn step_search(&mut self, previous: bool, cx: &mut Context<Self>) {
        if let Some(query) = self.search.clone() {
            self.search_found = self.terminal.find(&query, previous, false);
            cx.notify();
        }
    }

    fn close_search(&mut self, window: &mut Window) {
        self.search = None;
        self.search_found = true;
        self.terminal.clear_search();
        self.terminal.clear_selection();
        window.focus(&self.focus);
    }

    fn render_search(&self, window: &Window, cx: &mut Context<Self>) -> Option<gpui::Stateful<gpui::Div>> {
        let chrome = self.chrome();
        let query = self.search.as_ref()?;
        let focused = self.search_focus.is_focused(window);
        let arrow = |id: &str, up: bool| {
            div()
                .id(SharedString::from(id.to_owned()))
                .size(px(24.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_sm()
                .icon_feedback()
                .child(
                    gpui::svg()
                        .path(icon("caret_down"))
                        .size(px(10.))
                        .text_color(rgb(termian_native::theme::TEXT))
                        .when(up, |d| d.with_transformation(gpui::Transformation::rotate(gpui::radians(std::f32::consts::PI)))),
                )
        };
        let empty = query.is_empty();
        let field = div()
                .id("terminal-search")
                .track_focus(&self.search_focus)
                .on_key_down(cx.listener(Self::on_search_key))
                .on_mouse_down(MouseButton::Left, cx.listener(|view, _, window, cx| {
                    cx.stop_propagation();
                    window.focus(&view.search_focus);
                }))
                .absolute()
                .top(px(8.))
                .right(px(16.))
                .w(px(300.))
                .h(px(30.))
                .px_2()
                .flex()
                .items_center()
                .gap_2()
                .rounded(px(5.))
                .bg(rgb(chrome.input))
                .border_1()
                .border_color(rgb(if !self.search_found { termian_native::theme::ERROR } else if focused { termian_native::theme::ACCENT } else { chrome.input }))
                .font_family(termian_native::theme::UI_FONT)
                .text_xs()
                .child(gpui::svg().path(icon("search")).size(px(12.)).text_color(rgb(if focused || !empty { termian_native::theme::TEXT } else { termian_native::theme::TEXT_MUTED })))
                .child(div().flex_1().min_w_0().child(text_input::text("terminal-search", query, tr("Search terminal"), focused, Mode::Line, cx)))
                .child(arrow("terminal-search-prev", true).on_click(cx.listener(|view, _, _, cx| view.step_search(true, cx))))
                .child(arrow("terminal-search-next", false).on_click(cx.listener(|view, _, _, cx| view.step_search(false, cx))));
        Some(text_input::field(field, "terminal-search", Mode::Line, |view, window, _| window.focus(&view.search_focus), cx))
    }

    fn reset_automation(&mut self) {
        self.paste_review = None;
        self.browser = None;
        self.browser_status.clear();
        self.assistant_open = false;
        self.assistant = Default::default();
        self.assistant_command = Default::default();
        self.terminal_macro = Default::default();
        self.load_macro();
        self.autocomplete.line.stop();
    }

    pub(super) fn automation_ready(&self) -> bool {
        self.accepts_input() && self.integration.ready && !self.terminal.alt_screen()
            && self.integration.command.is_none() && self.autocomplete.line.text() == Some("")
            && self.terminal_macro.replay.is_none() && self.assistant_command.active_id().is_none()
    }

    pub(super) fn interrupt_assistant(&mut self, id: uuid::Uuid) {
        if self.accepts_input() && self.assistant_command.active_id() == Some(id) {
            self.session.write_raw(vec![3]);
            if let super::assistant::CommandState::Active { interrupted, .. } = &mut self.assistant_command {
                *interrupted = true;
            }
        }
    }

    pub fn with_macro_archive(mut self, archive: termian_native::terminal_macro::Archive) -> Self {
        self.macro_archive = Some(archive);
        self.load_macro();
        self
    }

    fn load_macro(&mut self) {
        if let Some(archive) = &self.macro_archive {
            match archive.load() {
                Ok(commands) => {
                    self.macro_archive_has_commands = !commands.is_empty();
                    self.terminal_macro.commands = commands;
                }
                Err(_) => self.terminal_macro.storage_status = Some(("Could not read the saved macro.", true)),
            }
        }
    }

    pub(super) fn macro_can_save(&self) -> bool {
        self.macro_archive.is_some()
            && (self.macro_archive_has_commands || !self.terminal_macro.commands.is_empty())
            && !self.terminal_macro.recording
            && self.terminal_macro.replay.is_none()
    }

    pub(super) fn save_macro(&mut self) {
        if !self.macro_can_save() { return; }
        let Some(archive) = &self.macro_archive else { return };
        self.terminal_macro.schedule_skipped = false;
        self.terminal_macro.outcome = None;
        self.terminal_macro.storage_status = Some(match archive.save(&self.terminal_macro.commands) {
            Ok(()) => {
                self.macro_archive_has_commands = !self.terminal_macro.commands.is_empty();
                (if self.macro_archive_has_commands { "Macro saved on this device." } else { "Saved macro cleared." }, false)
            }
            Err(_) => ("Could not save the macro.", true),
        });
    }

    pub(super) fn macro_scheduled(&self) -> bool {
        self.terminal_macro.schedule.is_some()
    }

    pub(super) fn cancel_macro_schedule(&mut self) {
        self.terminal_macro.schedule = None;
    }

    pub(super) fn schedule_macro(&mut self, minutes: u64, owner: gpui::WeakEntity<crate::Shell>, window: &mut Window, cx: &mut Context<Self>) {
        if !self.automation_ready() || self.terminal_macro.recording || self.terminal_macro.commands.is_empty() {
            return;
        }
        let delay = std::time::Duration::from_secs(minutes * 60);
        let generation = self.generation;
        let task = cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update_in(cx, |view, _, cx| {
                if view.generation != generation { return; }
                if let Some((_, task)) = view.terminal_macro.schedule.take() { task.detach(); }
                let allowed = owner.upgrade().is_some_and(|shell| {
                    let shell = shell.read(cx);
                    shell.main_window.is_some() && !shell.privacy_locked()
                });
                if allowed && view.automation_ready() && !view.terminal_macro.recording {
                    view.set_macro_replay(true);
                } else {
                    view.terminal_macro.schedule_skipped = true;
                }
                cx.emit(TerminalEvent::MacroChanged);
                cx.notify();
            });
        });
        self.terminal_macro.schedule = Some((chrono::Local::now() + chrono::Duration::minutes(minutes as i64), task));
        self.terminal_macro.schedule_skipped = false;
    }

    pub(super) fn macro_controls(&self) -> (bool, bool, bool) {
        (self.terminal_macro.recording, self.terminal_macro.replay.is_some(),
            !self.terminal_macro.commands.is_empty())
    }

    pub(super) fn macro_progress(&self) -> Option<(String, bool)> {
        let m = &self.terminal_macro;
        let total = m.commands.len();
        if let Some((when, _)) = &m.schedule {
            return Some((format!("{} {}", tr("Replay scheduled for"), when.format("%H:%M:%S")), false));
        }
        if m.schedule_skipped {
            return Some((tr("Scheduled replay skipped. The terminal was unavailable.").into(), true));
        }
        if let Some(index) = m.replay {
            return Some((format!("{}: {}/{}", tr("Replaying command"), index + 1, total), false));
        }
        let Some((step, outcome)) = m.outcome else {
            return m.storage_status.map(|(message, error)| (tr(message).into(), error));
        };
        let (label, error) = match outcome {
            ReplayEnd::Completed => ("Replay completed", false),
            ReplayEnd::Stopped => ("Replay stopped", false),
            ReplayEnd::Unconfirmed => ("Shell did not confirm the command", true),
            ReplayEnd::Failed(code) => return Some((format!("{}: {step}/{total}. {}: {code}", tr("Replay stopped"), tr("Command exit code")), true)),
        };
        Some((format!("{}: {step}/{total}", tr(label)), error))
    }

    pub(super) fn macro_review(&self) -> Option<&[String]> {
        self.terminal_macro.review_open.then_some(self.terminal_macro.commands.as_slice())
    }

    pub(super) fn toggle_macro_review(&mut self) {
        let m = &mut self.terminal_macro;
        m.review_open = !m.commands.is_empty() && !m.review_open;
    }

    pub(super) fn remove_macro_command(&mut self, index: usize, expected: &str) {
        let m = &mut self.terminal_macro;
        if m.review_open && !m.recording && m.replay.is_none()
            && m.commands.get(index).map(String::as_str) == Some(expected)
        {
            m.commands.remove(index);
            m.schedule = None;
            m.schedule_skipped = false;
            m.storage_status = None;
            m.outcome = None;
            if m.commands.is_empty() { m.review_open = false; }
        }
    }

    pub(super) fn toggle_record(&mut self) {
        if self.terminal_macro.recording {
            self.terminal_macro.recording = false;
            self.terminal_macro.submitted = None;
        } else if self.automation_ready() {
            self.terminal_macro = TerminalMacro { recording: true, ..Default::default() };
        }
    }

    pub(super) fn set_macro_replay(&mut self, start: bool) {
        if !start && self.terminal_macro.replay.is_some() {
            self.terminal_macro.finish(ReplayEnd::Stopped);
            if self.accepts_input() { self.session.write_raw(vec![3]); }
        } else if start && self.automation_ready() && !self.terminal_macro.recording && !self.terminal_macro.commands.is_empty() {
            self.cancel_macro_schedule();
            self.terminal_macro.schedule_skipped = false;
            self.play_macro_command(0);
        }
    }

    fn play_macro_command(&mut self, index: usize) {
        if let Some(command) = self.terminal_macro.commands.get(index) {
            self.session.run_command(command);
            self.autocomplete.line.stop();
            self.terminal_macro.replay = Some(index);
            self.terminal_macro.outcome = None;
            self.terminal_macro.exited = false;
        } else {
            self.terminal_macro.finish(ReplayEnd::Completed);
        }
    }

    pub(crate) fn accepts_input(&self) -> bool {
        !self.closed && self.login.is_none() && self.serial_form.is_none()
    }

    fn terminal_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        let mods = key.modifiers;
        if self.paste_review.is_some(){
            if key.key=="escape"{self.paste_review=None;cx.notify()}
            cx.stop_propagation();return
        }
        if (mods.platform || mods.control) && !mods.alt && matches!(key.key.as_str(),"="|"+"|"-"|"0"){
            self.zoom=match key.key.as_str(){"0"=>0,"-"=>self.zoom-1,_=>self.zoom+1}.clamp(7-self.settings.font_size as i32,72-self.settings.font_size as i32);
            self.cell_width=None;cx.stop_propagation();cx.notify();return
        }
        if mods.control && mods.shift && !mods.platform && !mods.alt && self.assistant_ssh().is_some() {
            let tab = match key.key.as_str() {
                "p" => Some(super::side_panel::Tab::Passwords),
                "h" => Some(super::side_panel::Tab::History),
                _ => None,
            };
            if let Some(tab) = tab {
                cx.stop_propagation();
                if !event.is_held {
                    let generation = self.generation;
                    self.quick_panel = Some(cx.spawn_in(window, async move |this, cx| {
                        cx.background_executor().timer(std::time::Duration::from_millis(450)).await;
                        let _ = this.update_in(cx, |view, window, cx| {
                            if window.is_window_active() && view.focus.is_focused(window)
                                && view.generation == generation && view.assistant_ssh().is_some()
                            {
                                cx.emit(TerminalEvent::QuickPanel(tab));
                            }
                        });
                    }));
                }
                return;
            }
        }
        self.quick_panel = None;
        self.input_key(key, cx);
    }

    pub(super) fn saved_password(&self) -> Option<&str> {
        self.assistant_ssh()?;
        self.connection.as_ref()?.target.password.as_deref()
    }

    fn input_key(&mut self, keystroke: &gpui::Keystroke, cx: &mut Context<Self>) {
        if !self.accepts_input() {
            return;
        }
        cx.stop_propagation();
        let mut buffer = [0; 4];
        let (key, mods, typed) = terminal_key_parts(keystroke, self.settings.option_is_meta, &mut buffer);
        if let Some(bytes) = self.terminal.key_input(key, typed, mods, self.ctrl_h_backspace) {
            self.selection_drag = None;
            self.terminal.scroll(i32::MIN / 2);
            self.terminal.clear_selection();
            self.terminal_macro.finish(ReplayEnd::Stopped);
            if self.terminal_macro.recording && keystroke.key == "enter" {
                self.terminal_macro.submitted = self.autocomplete.line.text()
                    .filter(|s| termian_native::terminal_macro::valid_command(s))
                    .map(str::to_owned);
            }
            if bytes.is_ascii() {
                self.session.write_raw(bytes.clone());
            } else {
                self.session.write(&bytes);
            }
            if self.openssh {
                cx.notify();
                return;
            }
            cx.emit(TerminalEvent::Input(bytes));
            self.autocomplete.line.key(&keystroke.key, typed, mods.control || mods.alt);
            if keystroke.key == "escape" {
                self.autocomplete.dismissed = true;
            }
            self.refresh_suggestions();
            cx.notify();
        }
    }

    pub(super) fn channels_for(&self,target:&SshTarget)->Option<session::Channels>{
        let t=&self.connection.as_ref()?.target;
        if t.host!=target.host||t.username!=target.username||t.port!=target.port||t.options.vpn!=target.options.vpn||t.options.gateway!=target.options.gateway||t.options.route!=target.options.route{return None}
        self.assistant_ssh().map(|s|s.channels())
    }
    pub(super) fn start_browser(&mut self,name:&'static str,cx:&mut Context<Self>){
        if name=="Stop"{self.browser=None;self.browser_status.clear();cx.emit(TerminalEvent::MacroChanged);return}
        let Some(s)=self.assistant_ssh()else{return};
        let (browser,mut updates)=termian_native::forwarding::Browser::start(&s.channels(),name);
        self.browser=Some(browser);
        self.browser_status=tr("Connecting…").into();
        cx.spawn(async move|this,cx|{
            while let Some(status)=updates.next().await{
                let _=this.update(cx,|v,cx|{v.browser_status=status;cx.emit(TerminalEvent::MacroChanged);cx.notify()});
            }
        }).detach();
    }
    pub(super) fn assistant_ssh(&self) -> Option<&Session> {
        (self.connection.is_some() && self.accepts_input()).then_some(&self.session)
    }

    pub(super) fn output_for_assistant(&self, key: &str) -> String {
        termian_native::assistant::recent_output(&self.terminal, key)
    }

    pub(super) fn selected_for_assistant(&self) -> Option<String> {
        self.terminal.selection_text()
    }

    pub(super) fn copy_selection(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = self.terminal.take_selection_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            self.selection_drag = None;
            cx.emit(TerminalEvent::Copied);
            cx.notify();
        }
    }

    pub(super) fn paste_clipboard(&mut self, cx: &mut Context<Self>) {
        if !self.accepts_input() {
            return;
        }
        if let Some(original) = cx.read_from_clipboard().and_then(|item| item.text()) {
            let text = termian_native::terminal::clean_paste(&original);
            if text.contains('\n') || text != original {
                self.paste_review = Some(text);
                cx.notify();
            } else {
                self.insert_clipboard(text, cx)
            }
        }
    }

    pub(super) fn traffic(&self)->(u64,u64){self.session.traffic()}
    pub(super) fn copy_result(&self,n:usize,cx:&mut Context<Self>){
        let text=self.transcript.last(n);
        if !text.is_empty(){cx.write_to_clipboard(ClipboardItem::new_string(text));}
    }
    fn insert_clipboard(&mut self,text:String,cx:&mut Context<Self>){
        if self.accepts_input(){
            self.terminal.scroll(i32::MIN / 2);
            self.terminal_macro.finish(ReplayEnd::Stopped);
            let bytes = paste_bytes(&text, self.terminal.bracketed_paste());
            self.session.write(&bytes);
            if !self.openssh {
                cx.emit(TerminalEvent::Input(bytes));
                self.autocomplete.line.insert(&text);
                self.refresh_suggestions();
            }
            cx.notify();
        }
    }

    fn grid(&self) -> CellGrid {
        CellGrid {
            origin: self.grid_origin.get(),
            cell_width: px(self.cell_width.unwrap_or(8.)),
            line_height: px(self.line_height()),
        }
    }

    fn selection_cell(&self, position: Point<Pixels>) -> (usize, usize, Side) {
        let (columns, rows) = self.terminal.size();
        self.grid().hit(position, rows, columns)
    }

    fn mouse_tracking(&self) -> bool {
        !self.closed && self.frozen.is_none() && self.terminal.mouse_tracking()
    }

    fn send_mouse(&mut self, event: TerminalMouse, position: Point<Pixels>, modifiers: gpui::Modifiers, clamp: bool) -> bool {
        if self.closed || self.frozen.is_some() {
            return false;
        }
        let (columns, rows) = self.terminal.size();
        let grid = self.grid();
        if !clamp && !grid.contains(position, rows, columns) {
            return false;
        }
        let (row, column, _) = grid.hit(position, rows, columns);
        let mods = Modifiers { control: modifiers.control, alt: modifiers.alt, shift: modifiers.shift };
        if let Some(bytes) = self.terminal.mouse_input(event, (row, column), mods) {
            self.session.write_raw(bytes);
            return true;
        }
        false
    }

    fn on_mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(button) = terminal_button(event.button) else { return };
        window.focus(&self.focus);
        if self.mouse_tracking() && !event.modifiers.shift {
            if self.send_mouse(TerminalMouse::Press(button), event.position, event.modifiers, false) {
                self.selection_drag = None;
                self.terminal.clear_selection();
                cx.stop_propagation();
                cx.notify();
            }
            return;
        }
        if button == TerminalButton::Right {
            self.paste_on_right_click(cx);
            return;
        }
        if button != TerminalButton::Left {
            return;
        }
        let (row, column, side) = self.selection_cell(event.position);
        if !event.modifiers.shift || !self.terminal.extend_selection(row, column, side) {
            self.terminal.start_selection(row, column, side, event.click_count == 2);
        }
        self.selection_drag = Some(SelectionDrag::default());
        self.local_scroll = 0.;
        cx.notify();
    }

    fn extend_selection_at(&mut self, position: Point<Pixels>) {
        let (row, column, side) = self.selection_cell(position);
        self.terminal.extend_selection(row, column, side);
    }

    fn scroll_selection(&mut self, lines: i32, position: Point<Pixels>, cx: &mut Context<Self>) -> bool {
        let (row, column, side) = self.selection_cell(position);
        if self.terminal.scroll_selection(lines, row, column, side) {
            cx.notify();
            true
        } else {
            false
        }
    }

    fn start_selection_autoscroll(&mut self, position: Point<Pixels>, window: &Window, cx: &mut Context<Self>) {
        if self.grid().edge_scroll_lines(position.y, self.terminal.size().1) == 0 {
            return;
        }
        let Some(drag) = self.selection_drag.as_mut().filter(|drag| drag.autoscroll.is_none()) else { return };
        drag.autoscroll = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(std::time::Duration::from_millis(32)).await;
                let scrolling = this.update_in(cx, |view, window, cx| {
                    let active = window.is_window_active() && view.focus.is_focused(window);
                    let position = window.mouse_position();
                    let lines = view.grid().edge_scroll_lines(position.y, view.terminal.size().1);
                    if active && lines != 0 && view.scroll_selection(lines, position, cx) {
                        return true;
                    }
                    if let Some(task) = view.selection_drag.as_mut().and_then(|drag| drag.autoscroll.take()) {
                        task.detach();
                    }
                    if !active {
                        view.selection_drag = None;
                    }
                    false
                });
                if !matches!(scrolling, Ok(true)) {
                    break;
                }
            }
        }));
    }

    fn on_mouse_drag(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.selection_drag.is_some() {
            if event.pressed_button == Some(MouseButton::Left) {
                self.extend_selection_at(event.position);
                self.start_selection_autoscroll(event.position, window, cx);
                cx.notify();
                return;
            }
            self.selection_drag = None;
        }
        if let Some(button) = event.pressed_button.and_then(terminal_button) {
            if self.terminal.mouse_pressed(button) {
                self.send_mouse(TerminalMouse::Move(Some(button)), event.position, event.modifiers, true);
            }
        }
    }

    fn on_mouse_hover(&mut self, event: &MouseMoveEvent, _: &mut Window, _: &mut Context<Self>) {
        if event.pressed_button.is_none() && self.mouse_tracking() {
            self.send_mouse(TerminalMouse::Move(None), event.position, event.modifiers, false);
        }
    }

    fn on_mouse_up(&mut self, event: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(button) = terminal_button(event.button) {
            if self.terminal.mouse_pressed(button) {
                if self.send_mouse(TerminalMouse::Release(button), event.position, event.modifiers, true) {
                    cx.stop_propagation();
                }
                return;
            }
        }
        if event.button != MouseButton::Left || self.selection_drag.take().is_none() {
            return;
        }
        self.extend_selection_at(event.position);
        self.copy_selection(cx);
        cx.notify();
    }

    fn paste_on_right_click(&mut self, cx: &mut Context<Self>) {
        if !self.accepts_input() || !self.settings.copy_on_select {
            return;
        }
        self.paste_clipboard(cx);
        cx.stop_propagation();
    }

    pub fn set_area(&mut self, width: f32, height: f32) {
        self.area = Some((width, height));
    }

    /// Input from another pane while broadcasting, as if typed here.
    pub fn write_input(&mut self, bytes: &[u8]) {
        if !self.openssh && !self.closed && self.serial_form.is_none() && self.login.is_none() {
            self.terminal_macro.finish(ReplayEnd::Stopped);
            self.autocomplete.line.stop();
            self.terminal.scroll(i32::MIN / 2);
            if bytes.is_ascii() {
                self.session.write_raw(bytes.to_vec());
            } else {
                self.session.write(bytes);
            }
        }
    }

    /// Waits until the shell has been quiet for a moment (a login banner is
    /// done), then installs the hooks.
    fn schedule_integration(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.integration.waiting = true;
        let generation = self.generation;
        cx.spawn_in(window, async move |this, cx| {
            let begun = std::time::Instant::now();
            loop {
                cx.background_executor().timer(std::time::Duration::from_millis(100)).await;
                let done = this.update(cx, |view, cx| {
                    if view.generation != generation || !view.integration.waiting {
                        return true;
                    }
                    let quiet = view.last_output.elapsed() >= std::time::Duration::from_millis(300);
                    if quiet || begun.elapsed() >= std::time::Duration::from_secs(3) {
                        view.install_integration(cx);
                        return true;
                    }
                    false
                });
                if !matches!(done, Ok(false)) {
                    break;
                }
            }
        })
        .detach();
    }

    /// Types the install line behind the alternate screen; the line leaves
    /// it, and if the shell cannot run it the terminal leaves it anyway.
    fn install_integration(&mut self, cx: &mut Context<Self>) {
        self.integration.waiting = false;
        if self.closed {
            return;
        }
        const ENTER_ALT: &[u8] = b"\x1b[?1049h";
        self.frozen = Some(self.terminal.snapshot());
        self.terminal.feed(ENTER_ALT);
        if let Some(log) = &self.log {
            log.append(ENTER_ALT);
        }
        // A local shell has drawn only its prompt: the line clears the screen
        // so that prompt is not shown twice.
        let mut line = if self.settings.shell_integration {
            termian_native::shell_integration::install_line(self.connection.is_none())
        } else {
            " printf '\\033[?1049l\\033[H\\033[2J'\r".to_owned()
        };
        if self.session.local_vpn_name().is_some() {
            line.insert_str(0, r#" alias ping='"$TERMIAN_VPN_CLIENT" --vpn-ping'; alias ssh='command ssh -o "$TERMIAN_VPN_SSH"';"#);
        }
        self.session.write(&paste_bytes(line.trim_end_matches('\r'), self.terminal.bracketed_paste()));
        self.session.write(b"\r");
        if let Some(script) = self.startup.take() {
            self.run(&script);
        }
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_secs(4)).await;
            let _ = this.update(cx, |view, cx| {
                if view.generation == generation && !view.integration.answered {
                    const LEAVE_ALT: &[u8] = b"\x1b[?1049l\r\x1b[K";
                    view.terminal.feed(LEAVE_ALT);
                    view.frozen = None;
                    if let Some(log) = &view.log {
                        log.append(LEAVE_ALT);
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn shell_event(&mut self, event: termian_native::shell_integration::ShellEvent, cx: &mut Context<Self>) {
        use termian_native::shell_integration::ShellEvent;
        let state = &mut self.integration;
        match event {
            ShellEvent::Installing => state.answered = true,
            ShellEvent::Ready => {
                state.answered = true;
                state.ready = true;
            }
            // Events before Ready come from the install line itself.
            ShellEvent::CommandStarted(command) if state.ready => {
                let m = &mut self.terminal_macro;
                if m.recording && m.submitted.take().as_deref() == Some(command.as_str()) {
                    m.commands.push(command.clone());
                    if m.commands.len() == termian_native::terminal_macro::MAX_COMMANDS { m.recording = false; }
                }
                if m.replay.is_some_and(|i| m.commands.get(i) != Some(&command)) { m.finish(ReplayEnd::Unconfirmed); }
                self.transcript.start();
                self.assistant.start_capture(&self.assistant_command, &command);
                state.command = Some(command);
                self.autocomplete.line.stop();
                self.refresh_suggestions();
            }
            ShellEvent::PromptEnds if state.ready => {
                self.autocomplete.line.reset();
                self.assistant.stop_capture();
                self.assistant_command.prompt();
                cx.emit(TerminalEvent::PromptReady);
                if let Some(index) = self.terminal_macro.replay {
                    if self.terminal_macro.exited { self.play_macro_command(index + 1); }
                    else { self.terminal_macro.finish(ReplayEnd::Unconfirmed); }
                }
                self.autocomplete.dismissed = false;
                self.refresh_suggestions();
            }
            ShellEvent::Cwd(path) if state.ready => self.explorer_cwd(path, cx),
            ShellEvent::CommandExited(status) => {
                self.transcript.finish();
                let m = &mut self.terminal_macro;
                if let Some(index) = m.replay {
                    if state.command.as_ref() != m.commands.get(index) {
                        m.finish(ReplayEnd::Unconfirmed);
                    } else {
                        match status {
                            Some(0) => m.exited = true,
                            Some(code) => m.finish(ReplayEnd::Failed(code)),
                            None => m.finish(ReplayEnd::Unconfirmed),
                        }
                    }
                }
                if let Some(command) = state.command.as_deref() {
                    if let Some(id) = self.assistant_command.exited(command) {
                        self.assistant.record_exit(id, command, status, cx);
                    }
                }
                self.assistant.stop_capture();
                if let Some(command) = state.command.take() {
                    cx.emit(TerminalEvent::Command(command));
                }
            }
            _ => {}
        }
    }

    /// Autocomplete is allowed here, with these candidates (the window keeps them current).
    pub fn set_autocomplete(&mut self, enabled: bool, candidates: std::sync::Arc<termian_native::autocomplete::Candidates>) {
        let changed = !std::sync::Arc::ptr_eq(&self.autocomplete.candidates, &candidates) || self.autocomplete.enabled != enabled;
        self.autocomplete.enabled = enabled;
        self.autocomplete.candidates = candidates;
        if changed {
            self.refresh_suggestions();
        }
    }

    fn refresh_suggestions(&mut self) {
        self.autocomplete.refresh(self.terminal.bracketed_paste());
    }

    fn accept_suggestion(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(bytes) = self.autocomplete.accept(index, self.terminal.bracketed_paste()) else { return };
        self.terminal_macro.finish(ReplayEnd::Stopped);
        self.terminal.scroll(i32::MIN / 2);
        self.session.write(&bytes);
        cx.emit(TerminalEvent::Input(bytes));
    }

    /// The popup under the cursor (above it near the bottom), as legacy draws it.
    fn render_autocomplete(&self, cursor: Option<(usize, usize)>, cell_width: f32, line_height: f32, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let a = &self.autocomplete;
        let (row, column) = cursor?;
        let typed = a.line.text()?;
        if a.shown.is_empty() || self.terminal.alt_screen() || self.openssh {
            return None;
        }
        let (_, rows) = self.terminal.size();
        let start = column.saturating_sub(typed.chars().count());
        let left = PADDING + start as f32 * cell_width;
        let height = a.shown.len() as f32 * 26. + 8.;
        let below = PADDING + (row + 1) as f32 * line_height;
        let top = if row + 1 + (height / line_height).ceil() as usize > rows { (PADDING + row as f32 * line_height - height).max(0.) } else { below };
        let chrome = self.chrome();
        let rows = a.shown.iter().enumerate().map(|(i, s)| {
            let source = match &s.source {
                termian_native::autocomplete::Source::History => "history".to_owned(),
                termian_native::autocomplete::Source::Snippet(label) => suggestion_preview(label),
            };
            div()
                .id(SharedString::from(format!("suggestion-{i}")))
                .h(px(26.))
                .px_2()
                .flex()
                .items_center()
                .gap_3()
                .rounded_sm()
                .overflow_hidden()
                .line_height(px(26.))
                .hover(super::pointer::hover)
                .child(div().flex_1().min_w_0().truncate()
                    .text_color(rgb(termian_native::theme::TEXT))
                    .child(suggestion_preview(&s.text)))
                .child(div().flex_none().max_w(px(120.)).truncate().text_xs().font_family(termian_native::theme::UI_FONT).text_color(rgb(termian_native::theme::TEXT_MUTED)).child(source))
                .on_mouse_down(MouseButton::Left, cx.listener(move |view, _, _, cx| {
                    cx.stop_propagation();
                    view.accept_suggestion(i, cx);
                    cx.notify();
                }))
        });
        Some(
            div()
                .absolute()
                .left(px(left))
                .top(px(top))
                .w(px(420.))
                .p_1()
                .rounded_md()
                .bg(rgb(chrome.tab))
                .border_1()
                .border_color(rgb(chrome.tab_active))
                .shadow_lg()
                .children(rows),
        )
    }

    /// Pastes `text` into the session without running it (legacy «Paste»).
    pub fn paste(&mut self, text: &str) {
        if !self.closed {
            self.terminal_macro.finish(ReplayEnd::Stopped);
            self.autocomplete.line.stop();
            self.terminal.scroll(i32::MIN / 2);
            self.session.write(&paste_bytes(text, self.terminal.bracketed_paste()));
        }
    }

    /// Types `text` into the session as if pasted, followed by Enter.
    pub fn run(&mut self, text: &str) {
        if !self.openssh && !self.closed {
            self.terminal_macro.finish(ReplayEnd::Stopped);
            self.autocomplete.line.stop();
            self.terminal.scroll(i32::MIN / 2);
            self.session.run_command(text);
        }
    }

    pub fn focus(&self, window: &mut Window) {
        window.focus(if self.login.is_some() || self.serial_form.is_some() { &self.login_focus } else { &self.focus });
    }

    fn login_answer(&mut self, answer: Answer, _: &mut Window, cx: &mut Context<Self>) {
        let Some(login) = self.login.as_mut() else { return };
        let cancels = matches!(answer, Answer::Text(None) | Answer::HostKey(termian_native::login::HostKeyDecision::Reject));
        if let Some(answer) = login.answer(answer) {
            self.session.answer(answer);
        }
        if cancels {
            cx.emit(TerminalEvent::Close);
        }
        cx.notify();
    }

    fn login_submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(answer) = self.login.as_mut().and_then(LoginState::take_text_answer) {
            self.login_answer(answer, window, cx);
        }
    }

    fn login_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(login) = self.login.as_mut() else { return };
        if let Some(answer) = login_view::edit(login, event, cx) {
            if let Some(answer) = answer {
                self.login_answer(answer, window, cx);
            }
            cx.stop_propagation();
            cx.notify();
        }
    }

    fn login_close(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(TerminalEvent::Close);
    }

    fn login_continue_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(username) = self.login.as_ref().map(|l| l.input.trim().to_owned()).filter(|u| !u.is_empty()) {
            cx.emit(TerminalEvent::SaveUsername(username));
        }
        self.login_submit(window, cx);
    }

    fn login_ui(&mut self, ui: termian_native::login::LoginUi, cx: &mut Context<Self>) {
        if let Some(login) = self.login.as_mut() {
            login.apply_ui(ui);
        }
        cx.notify();
    }

    fn login_edit_host(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(TerminalEvent::EditHost);
    }

    fn login_verbose(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(connection) = self.connection.as_mut() {
            connection.target.options.verbose = true;
        }
        if let Some(login) = self.login.as_mut() {
            login.show_logs = true;
        }
        self.login_retry(window, cx);
    }

    fn login_openssh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(connection) = self.connection.as_ref() else { return };
        let (cols, rows) = self.terminal.size();
        match session::openssh(&connection.target, cols as u16, rows as u16) {
            Ok(session) => {
                self.reconnect = None;
                self.connected = None;
                self.reset_automation();
                self.generation += 1;
                self.session = session;
                Self::listen(&mut self.session, self.generation, window, cx);
                self.selection_drag = None;
                self.terminal = Terminal::with_settings(cols, rows, &self.settings);
                self.terminal.feed(tr("OpenSSH: enter credentials in this terminal if prompted.").as_bytes());
                self.terminal.feed(b"\r\n");
                self.connection = None;
                self.openssh = true;
                self.closed = false;
                self.login = None;
                cx.emit(TerminalEvent::AssistantChanged);
                window.focus(&self.focus);
            }
            Err(error) => {
                if let Some(login) = &mut self.login {
                    login.fail(error);
                }
            }
        }
        cx.notify();
    }

    fn login_retry(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(connection) = self.connection.clone() else { return };
        self.reconnect = None;
        self.connected = None;
        self.reset_automation();
        self.generation += 1;
        self.session = session::ssh(connection.target, 80, 24);
        Self::listen(&mut self.session, self.generation, window, cx);
        self.selection_drag = None;
        self.terminal = Terminal::with_settings(80, 24, &self.settings);
        self.closed = false;
        let show_logs = self.login.as_ref().is_some_and(|l| l.show_logs);
        self.login = Some(LoginState { show_logs, ..LoginState::default() });
        window.focus(&self.login_focus);
        cx.notify();
    }

    fn login_toggle_logs(&mut self, cx: &mut Context<Self>) {
        if let Some(login) = self.login.as_mut() {
            login.show_logs = !login.show_logs;
        }
        cx.notify();
    }

    fn wheel_delta(&self, event: &ScrollWheelEvent) -> Point<f32> {
        match event.delta {
            ScrollDelta::Lines(delta) => delta,
            ScrollDelta::Pixels(delta) => point(
                f32::from(delta.x) / self.cell_width.unwrap_or(8.),
                f32::from(delta.y) / self.line_height(),
            ),
        }
    }

    fn on_selection_wheel(&mut self, event: &ScrollWheelEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.selection_drag.is_none() || !window.is_window_active() || !self.focus.is_focused(window) {
            return;
        }
        let rows = self.local_wheel_rows(event, self.wheel_delta(event));
        if rows != 0 {
            self.scroll_selection(rows, event.position, cx);
        }
        cx.stop_propagation();
    }

    fn local_wheel_rows(&mut self, event: &ScrollWheelEvent, delta: Point<f32>) -> i32 {
        self.mouse_scroll = point(0., 0.);
        if matches!(event.touch_phase, gpui::TouchPhase::Started) {
            self.local_scroll = 0.;
        }
        self.local_scroll += if event.modifiers.shift && delta.y == 0. { delta.x } else { delta.y };
        let rows = self.local_scroll as i32;
        self.local_scroll -= rows as f32;
        rows
    }

    fn on_scroll(&mut self, event: &ScrollWheelEvent, _: &mut Window, cx: &mut Context<Self>) {
        let delta = self.wheel_delta(event);
        let send_input = !event.modifiers.shift && self.accepts_input()
            && self.frozen.is_none() && self.selection_drag.is_none();
        let tracking = self.terminal.mouse_tracking();
        if send_input && (tracking || self.terminal.alt_screen()) {
            self.local_scroll = 0.;
            if matches!(event.touch_phase, gpui::TouchPhase::Started) {
                self.mouse_scroll = point(0., 0.);
            }
            self.mouse_scroll = self.mouse_scroll + delta;
            let (columns, rows) = (self.mouse_scroll.x as i32, self.mouse_scroll.y as i32);
            self.mouse_scroll = self.mouse_scroll - point(columns as f32, rows as f32);
            if columns != 0 || rows != 0 {
                self.send_mouse(TerminalMouse::Scroll { columns, rows }, event.position, event.modifiers, !tracking);
            }
            cx.stop_propagation();
            return;
        }
        let rows = self.local_wheel_rows(event, delta);
        if rows != 0 && self.terminal.scroll(rows) {
            cx.notify();
        }
    }

    /// Fits the grid to the space under the tab bar.
    fn fit(&mut self, area_width: Pixels, area_height: Pixels, window: &Window) {
        let ((family, weight), _) = self.faces();
        let size = self.font_size();
        let cell_width = *self.cell_width.get_or_insert_with(|| {
            let text = window.text_system();
            let id = text.resolve_font(&gpui::Font { weight: gpui::FontWeight(weight), ..font(family) });
            text.advance(id, px(size), 'm').map(|size| f32::from(size.width)).unwrap_or(8.)
        });
        let columns = ((f32::from(area_width) - 2. * PADDING) / cell_width).floor().max(2.) as usize;
        let rows = ((f32::from(area_height) - 2. * PADDING) / self.line_height()).floor().max(1.) as usize;
        if self.terminal.size() != (columns, rows) {
            self.terminal.resize(columns, rows);
            self.session.resize(columns as u16, rows as u16);
        }
    }
}

impl Focusable for TerminalView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// Height of the tab bar above the terminal.
pub const SESSION_HEADER: f32 = 54.;
pub const TOP_INSET: f32 = termian_native::theme::HEADER + SESSION_HEADER;

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let (Some(login), Some(connection)) = (&self.login, &self.connection) {
            let target = LoginTarget {
                label: &connection.label,
                subtitle: format!("SSH {}:{}", connection.target.host, connection.target.port),
                os: connection.os.as_deref(),
                flag: connection.flag,
                identities: &connection.identities,
            };
            let actions = LoginActions {
                answer: Self::login_answer,
                close: Self::login_close,
                retry: Self::login_retry,
                toggle_logs: Self::login_toggle_logs,
                key: Self::login_key,
                submit: Self::login_submit,
                edit_host: Some(Self::login_edit_host),
                verbose: Some(Self::login_verbose),
                openssh: session::openssh_available(&connection.target).then_some(Self::login_openssh as fn(&mut Self, &mut Window, &mut Context<Self>)),
                continue_save: connection.saved_host.then_some(Self::login_continue_save as fn(&mut Self, &mut Window, &mut Context<Self>)),
                ui: Some(Self::login_ui),
            };
            return login_view::render(target, login, &self.login_focus, window, &actions, cx).into_any_element();
        }
        if let Some(form) = self.render_serial_form(window, cx) {
            return form.into_any_element();
        }
        let viewport = window.viewport_size();
        let (width, height) = self.area.map_or((viewport.width, viewport.height - px(TOP_INSET)), |(w, h)| (px(w), px(h)));
        let explorer_width = if self.explorer.is_open() { px(self.dock_width.min((f32::from(width)*0.7).max(1.))) } else { px(0.) };
        let usable = width - explorer_width;
        let footer = height > px(250.) && usable > px(400.);
        let footer_height = px(38.);
        self.fit(usable - px(2.), height - px(2.) - if footer { footer_height } else { px(0.) }, window);
        let snapshot = self.frozen.clone().unwrap_or_else(|| self.terminal.snapshot());
        let focused = self.focus.is_focused(window);
        let cell_width = self.cell_width.unwrap_or(8.);
        let line_height = self.line_height();
        let ((family, weight), (bold_family, bold_weight)) = self.faces();
        let look = self.terminal.look().clone();

        let terminal_cursor = snapshot.cursor.filter(|_| !self.closed);
        let font_size = px(self.font_size());
        let regular = Font { weight: gpui::FontWeight(weight), ..font(family.clone()) };
        let bold = Font { weight: gpui::FontWeight(bold_weight), ..font(bold_family) };
        let grid_origin = self.grid_origin.clone();
        let selecting = self.selection_drag.is_some();
        let drag = cx.listener(Self::on_mouse_drag);
        let release = cx.listener(Self::on_mouse_up);
        let selection_wheel = cx.listener(Self::on_selection_wheel);
        let background = look.background;
        let cursor_color: gpui::Hsla = gpui::rgb(look.cursor).into();
        let grid = canvas(
            move |bounds, _, _| grid_origin.set(bounds.origin),
            move |bounds, (), window, _| {
                let grid = CellGrid { origin: bounds.origin, cell_width: px(cell_width), line_height: px(line_height) };
                for (row, runs) in snapshot.lines.iter().enumerate() {
                    let mut column = 0;
                    for run in runs {
                        let span = grid.span(row, column, run.columns);
                        if run.bg != background {
                            window.paint_quad(fill(span, gpui::rgb(run.bg)));
                        }
                        column += run.columns;
                    }
                    let mut column = 0;
                    for run in runs {
                        let face = if run.bold { &bold } else { &regular };
                        paint_run(run, grid.span(row, column, run.columns).origin, grid, font_size, face, window);
                        column += run.columns;
                    }
                }
                if let Some((row, column)) = terminal_cursor {
                    let bounds = grid.span(row, column, 1);
                    window.paint_quad(if focused {
                        fill(bounds, cursor_color.opacity(0.7))
                    } else {
                        outline(bounds, cursor_color, BorderStyle::default())
                    });
                }
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture && (selecting || event.pressed_button.is_some()) {
                        drag(event, window, cx);
                    }
                });
                window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture {
                        release(event, window, cx);
                    }
                });
                window.on_mouse_event(move |event: &ScrollWheelEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture {
                        selection_wheel(event, window, cx);
                    }
                });
            },
        ).size_full();

        let popup = self.render_autocomplete(terminal_cursor.filter(|_| focused), cell_width, line_height, cx);
        let terminal = div()
            .id("terminal")
            .track_focus(&self.focus)
            .when(focused, |pane| {
                let context = if self.accepts_input() && !self.terminal.has_selection() { "Terminal raw_control" } else { "Terminal" };
                pane.key_context(context)
                    .on_key_down(cx.listener(Self::terminal_key_down))
                    .on_key_up(cx.listener(|view, _, _, _| view.quick_panel = None))
            })
            .on_action(cx.listener(|view, _: &CopyFromTerminal, _, cx| view.copy_selection(cx)))
            .on_action(cx.listener(|view, _: &PasteToTerminal, _, cx| view.paste_clipboard(cx)))
            .on_action(cx.listener(|view, _: &SelectAllInTerminal, _, cx| {
                view.selection_drag = None;
                view.terminal.select_all();
                cx.notify();
            }))
            .on_action(cx.listener(|view, _: &ClearTerminalBuffer, _, cx| {
                view.selection_drag = None;
                view.terminal.clear_buffer();
                cx.notify();
            }))
            .on_action(cx.listener(|view, _: &OpenTerminalSearch, window, cx| view.open_search(window, cx)))
            .on_action(cx.listener(|view, _: &super::shortcut_actions::ReplayTerminalMacro, _, cx| {
                view.set_macro_replay(true);
                cx.emit(TerminalEvent::MacroChanged);
                cx.notify();
            }))
            .on_scroll_wheel(cx.listener(Self::on_scroll))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_down(MouseButton::Middle, cx.listener(Self::on_mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::on_mouse_down))
            .on_mouse_move(cx.listener(Self::on_mouse_hover))
            .relative()
            .size_full()
            .p(px(PADDING))
            .overflow_hidden()
            .rounded_t(px(17.)).when(!footer, |d| d.rounded_b(px(17.)))
            .bg(gpui::rgb(look.background))
            .font_family(family)
            .font_weight(gpui::FontWeight(weight))
            .text_size(px(self.font_size()))
            .line_height(px(line_height))
            .children(super::appearance::wallpaper(1))

            .child(grid)
            .children(popup)
            .children(self.render_search(window, cx))
            .when_some(self.paste_review.as_ref(),|d,text|d.child(
                div().id("paste-review").absolute().inset_0().occlude().bg(rgb(termian_native::theme::SURFACE)).text_color(rgb(termian_native::theme::TEXT))
                    .p_4().flex().flex_col().gap_3().text_sm()
                    .on_mouse_down(MouseButton::Left,|_,_,cx|cx.stop_propagation())
                    .child(tr("Review paste. Newlines may run commands. Control codes were removed."))
                    .child(div().id("paste-preview").flex_1().min_h_0().overflow_y_scroll().child(text.clone()))
                    .child(div().flex().gap_2()
                        .child(super::dialog::button("cancel-paste",tr("Cancel"),super::dialog::Kind::Regular,false).on_click(cx.listener(|v,_,_,cx|{v.paste_review=None;cx.notify()})))
                        .child(super::dialog::button("confirm-paste",tr("Paste"),super::dialog::Kind::Accent,false).on_click(cx.listener(|v,_,_,cx|{if let Some(text)=v.paste_review.take(){v.insert_clipboard(text,cx)}cx.notify()}))))))
            .children(self.connected.as_ref().and_then(|progress| {
                let connection = self.connection.as_ref()?;
                Some(login_view::render_connected(&connection.label, format!("SSH {}:{}", connection.target.host, connection.target.port), connection.os.as_deref(), connection.flag, progress, window))
            }));
        use termian_native::theme;
        let (cols, rows) = self.terminal.size();
        let status = if let Some(connection) = &self.connection {
            let options = &connection.target.options;
            let encoding = options.charset.as_deref().filter(|name| !name.is_empty()).unwrap_or("UTF-8");
            if usable >= px(760.) {
                format!("SSH-2    ·    {encoding}    ·    {}", options.term)
            } else {
                format!("SSH-2 · {encoding}")
            }
        } else {
            tr("Terminal").to_owned()
        };
        let tool = |label: &'static str, image: &'static str, tab| {
            div().id(label).flex_none().flex().items_center().gap_1().px_2().h(px(28.)).rounded_full()
                .bg(rgb(theme::INPUT)).surface_feedback(theme::INPUT).text_color(rgb(theme::TEXT))
                .child(gpui::svg().path(icon(image)).size(px(14.)).text_color(rgb(theme::TEXT_MUTED)))
                .when(usable >= px(590.), |d| d.child(tr(label)))
                .tooltip(move |_, cx| cx.new(|_| super::cloud::Tooltip(tr(label).into())).into())
                .on_click(cx.listener(move |view, _, window, cx| {
                    view.focus(window);
                    cx.emit(TerminalEvent::QuickPanel(tab));
                }))
        };
        div()
            .size_full()
            .flex()
            .when(self.dock_left, |d| d.flex_row_reverse())
            .on_mouse_move(cx.listener(|v, e: &MouseMoveEvent, _, cx| {
                if let Some((x, width)) = v.dock_drag {
                    if e.dragging() {
                        let delta = f32::from(e.position.x) - x;
                        v.dock_width = (width + if v.dock_left { delta } else { -delta }).clamp(240., 850.);
                        cx.notify()
                    } else {
                        v.dock_drag = None
                    }
                }
            }))
            .child(div().flex_1().min_w_0().h_full().flex().flex_col().rounded(px(18.)).overflow_hidden()
                .border_1().border_color(rgb(theme::HOVER))
                .child(div().flex_1().min_h_0().child(terminal))
                .when(footer, |d| d.child(div().flex_none().h(footer_height).flex().items_center().gap_2().px_2()
                    .rounded_b(px(17.)).bg(rgb(theme::SURFACE)).text_size(px(11.)).text_color(rgb(theme::TEXT_MUTED))
                    .child(gpui::svg().path(icon(if self.connection.is_some() { "privacy_lock" } else { "terminal" }))
                        .size(px(14.)).text_color(rgb(theme::CONNECTING_TEXT)))
                    .child(div().flex_1().min_w_0().truncate().child(status))
                    .child(div().flex_none().px_2().child(format!("{cols} × {rows}")))
                    .child(tool("Output", "brand", super::side_panel::Tab::Terminal))
                    .child(tool("Snippets", "code", super::side_panel::Tab::Snippets))
                    .child(tool("Commands", "history", super::side_panel::Tab::History)))))
            .when(self.explorer.is_open(), |d| d
                .child(div().id("dock-resize").w(px(6.)).h_full().cursor_col_resize().on_mouse_down(MouseButton::Left,cx.listener(move|v,e:&MouseDownEvent,_,cx|{v.dock_drag=Some((f32::from(e.position.x),f32::from(explorer_width)));cx.stop_propagation()})))
                .child(self.render_explorer((explorer_width-px(6.)).max(px(1.)),cx)))
            .into_any_element()
    }
}

fn terminal_key_parts<'a>(
    key: &'a gpui::Keystroke,
    option_is_meta: bool,
    buffer: &'a mut [u8; 4],
) -> (&'a str, Modifiers, Option<&'a str>) {
    let mods = key.modifiers;
    if cfg!(target_os = "macos") && matches!(key.key.as_str(), "left" | "right") && !mods.control && !mods.function {
        let shift = mods.shift;
        if mods.alt && !mods.platform {
            return (&key.key, Modifiers { control: true, alt: false, shift }, None);
        }
        if mods.platform && !mods.alt {
            let edge = if key.key == "left" { "home" } else { "end" };
            return (edge, Modifiers { control: false, alt: false, shift }, None);
        }
    }
    let mut chars = key.key.chars();
    let single = chars.next().filter(|_| chars.next().is_none());
    let character = single.is_some() || key.key == "space";
    let option_text = cfg!(target_os = "macos") && !option_is_meta && !mods.control && character;
    let meta = mods.platform || (mods.alt && !option_text);
    let use_logical_key = (cfg!(target_os = "macos") && meta)
        || ((meta || mods.function) && key.key_char.is_none());
    let typed = match single {
        Some(c) if use_logical_key => {
            let c = if mods.shift { c.to_ascii_uppercase() } else { c };
            Some(&*c.encode_utf8(buffer))
        }
        _ => key.key_char.as_deref(),
    };
    (&key.key, Modifiers { control: mods.control, alt: meta, shift: mods.shift }, typed)
}

fn terminal_button(button: MouseButton) -> Option<TerminalButton> {
    match button {
        MouseButton::Left => Some(TerminalButton::Left),
        MouseButton::Middle => Some(TerminalButton::Middle),
        MouseButton::Right => Some(TerminalButton::Right),
        MouseButton::Navigate(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn autocomplete_click_inserts_only_the_suffix() {
        use termian_native::vault::{demo, ShellCommand};
        let mut vault = demo();
        vault.shell_history = ["echo one", "echo two", "echo two more", "echo a\r\necho b", "echo \x1b"]
            .into_iter().map(|script| ShellCommand { script: script.into(), completed_at: 1, rating: 1, host: None }).collect();
        let mut a = Autocomplete::default();
        a.candidates = termian_native::autocomplete::Candidates::for_host(&vault, None).into();
        a.line.reset();
        a.line.insert("echo ");
        a.refresh(false);
        assert!(a.shown.is_empty());
        a.enabled = true;
        a.refresh(false);
        assert_eq!(a.shown.len(), 3);
        assert_eq!(a.accept(1, false).unwrap(), b"two");
        assert_eq!(a.line.text(), Some("echo two"));
        assert!(a.shown.is_empty());
        for key in ["tab", "enter"] {
            a.line.reset();
            a.line.insert("echo ");
            a.refresh(false);
            assert_eq!(a.shown.len(), 3);
            a.line.key(key, None, false);
            a.refresh(false);
            assert!(a.shown.is_empty());
            assert_eq!(a.accept(0, false), None);
        }
        a.line.reset();
        a.line.insert("echo ");
        a.refresh(true);
        assert_eq!(a.shown.len(), 4);
        assert_eq!(suggestion_preview(&a.shown[3].text), "echo a ↵ echo b");
        assert_eq!(a.accept(3, false), None);
        assert_eq!(a.accept(3, true).unwrap(), b"\x1b[200~a\recho b\x1b[201~");
    }

    #[test]
    fn desktop_keystrokes_encode_control_and_meta_for_the_pty() {
        let terminal = Terminal::new(20, 2);
        let cases: &[(&str, Option<&str>, &[u8])] = &[
            ("tab", None, b"\t"),
            ("shift-tab", None, b"\x1b[Z"),
            ("enter", None, b"\r"),
            ("ctrl-a", None, b"\x01"),
            ("ctrl-c", None, b"\x03"),
            ("ctrl-v", None, b"\x16"),
            ("ctrl-x", None, b"\x18"),
            ("ctrl-shift-v", None, b"\x16"),
            ("cmd-b", None, b"\x1bb"),
            ("win-b", Some("b"), b"\x1bb"),
            ("cmd-shift-f", None, b"\x1bF"),
            ("cmd-ctrl-x", None, b"\x1b\x18"),
            ("ctrl-left", None, b"\x1b[1;5D"),
            ("ctrl-right", None, b"\x1b[1;5C"),
            #[cfg(target_os = "macos")]
            ("alt-left", None, b"\x1b[1;5D"),
            #[cfg(target_os = "macos")]
            ("alt-right", None, b"\x1b[1;5C"),
            #[cfg(target_os = "macos")]
            ("cmd-left", None, b"\x1b[H"),
            #[cfg(target_os = "macos")]
            ("cmd-right", None, b"\x1b[F"),
            #[cfg(not(target_os = "macos"))]
            ("cmd-left", None, b"\x1b[1;3D"),
            ("fn-shift-b", None, b"B"),
            ("x", Some("ч"), "ч".as_bytes()),
        ];
        for &(name, text, expected) in cases {
            let mut key = gpui::Keystroke::parse(name).unwrap();
            key.key_char = text.map(str::to_owned);
            let mut buffer = [0; 4];
            let (name_in_pty, mods, typed) = terminal_key_parts(&key, true, &mut buffer);
            assert_eq!(terminal.key_input(name_in_pty, typed, mods, false).as_deref(), Some(expected), "{name}");
        }
    }

    #[test]
    fn pointer_uses_painted_rows_and_cell_halves() {
        let grid = CellGrid { origin: point(px(317.5), px(82.25)), cell_width: px(8.4), line_height: px(19.) };
        let span = grid.span(2, 41, 2);
        assert_eq!(span.size, size(px(16.8), px(19.)));
        assert_eq!(grid.hit(span.origin + point(px(3.), px(1.)), 8, 80), (2, 41, Side::Left));
        assert_eq!(grid.hit(span.origin + point(px(6.), px(18.)), 8, 80), (2, 41, Side::Right));
        assert_eq!(grid.hit(span.origin + point(px(10.), px(1.)), 8, 80), (2, 42, Side::Left));
        assert_eq!(grid.hit(point(px(200.), px(10.)), 8, 80), (0, 0, Side::Left));
        assert_eq!(grid.hit(point(px(1200.), px(500.)), 8, 80), (7, 79, Side::Right));
        assert!(grid.contains(span.origin + point(px(6.), px(18.)), 8, 80));
        assert!(!grid.contains(point(px(317.), px(83.)), 8, 80));
        assert!(!grid.contains(grid.span(8, 0, 1).origin, 8, 80));
    }

    #[test]
    fn selection_autoscroll_tracks_the_grid_edges() {
        let grid = CellGrid { origin: point(px(200.), px(80.)), cell_width: px(8.), line_height: px(20.) };
        assert_eq!(grid.edge_scroll_lines(px(85.), 10), 0);
        assert_eq!(grid.edge_scroll_lines(px(274.), 10), 0);
        assert_eq!(grid.edge_scroll_lines(px(81.), 10), 1);
        assert_eq!(grid.edge_scroll_lines(px(278.), 10), -1);
        assert_eq!(grid.edge_scroll_lines(px(64.), 10), 3);
        assert_eq!(grid.edge_scroll_lines(px(296.), 10), -3);
        assert_eq!(grid.edge_scroll_lines(px(-500.), 10), 24);
        assert_eq!(grid.edge_scroll_lines(px(800.), 10), -24);
    }
}

/// Plays the legacy bell sound without blocking the window.
fn play_bell() {
    static FILE: std::sync::OnceLock<Option<std::path::PathBuf>> = std::sync::OnceLock::new();
    let path = FILE.get_or_init(|| {
        let path = std::env::temp_dir().join("termian-bell.wav");
        std::fs::write(&path, include_bytes!("../../assets/sounds/bell.wav")).ok().map(|_| path)
    });
    let Some(path) = path.clone() else { return };
    std::thread::spawn(move || {
        #[cfg(target_os = "macos")]
        let _ = std::process::Command::new("/usr/bin/afplay").arg(&path).status();
        #[cfg(windows)]
        let _ = std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command", &format!("(New-Object Media.SoundPlayer '{}').PlaySync()", path.display())])
            .status();
        #[cfg(not(any(target_os = "macos", windows)))]
        let _ = path;
    });
}
