#[cfg_attr(target_os = "android", path = "viewer/desktop.rs")]
mod desktop;
#[cfg_attr(target_os = "android", path = "viewer/keyboard.rs")]
mod keyboard;
#[cfg(target_os = "android")]
#[path = "viewer/android.rs"]
mod android;
#[cfg(target_os = "android")]
pub(crate) use android::Remote;
#[cfg(not(target_os = "android"))]
mod windows;

pub use desktop::Patch;
pub(crate) use keyboard::paste_key;
use desktop::Frame;
#[cfg(not(target_os = "android"))]
use desktop::Texture;
#[cfg(not(target_os = "android"))]
pub use windows::Viewer;
#[cfg(not(target_os = "android"))]
pub use windows::in_tab;

#[cfg(not(target_os = "android"))]
use crate::language::text as tr;
use crate::{
    certificate::Prompt,
    clipboard::Content,
    monitors::Layout,
    profile::{Profile, Protocol},
    rdp, vnc_session,
};
use crate::egui::{self, ColorImage, Context, TouchPhase};
#[cfg(not(target_os = "android"))]
use crate::{clipboard, egui::{Event, Key}};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::{mpsc, oneshot};
use zeroize::Zeroizing;

const MAX_PASTE_TEXT: usize = 64 * 1024;

#[derive(Clone)]
pub enum Input {
    Pointer {
        x: u16,
        y: u16,
        button: u8,
        down: bool,
        wheel: i16,
    },
    Relative(i16, i16),
    Resize(u16, u16),
    Key {
        scan: u16,
        symbol: u32,
        down: bool,
    },
    Touch(u64, TouchPhase, u16, u16),
    Text(String),
    Clipboard(Content),
    PasteText(Zeroizing<String>),
    PasteFiles(Vec<std::path::PathBuf>),
    Upload(Option<std::path::PathBuf>),
    ShareFolder(Option<std::path::PathBuf>),
    #[cfg(not(target_os = "android"))]
    Usb(rdp::usb::Request),
    PasteFile,
}

#[derive(Default)]
pub(crate) struct PasteQueue {
    texts: VecDeque<Zeroizing<String>>,
    offset: usize,
    last_event: Option<Instant>,
}

impl PasteQueue {
    pub(crate) fn push(&mut self, text: Zeroizing<String>) {
        self.texts.push_back(text);
    }

    pub(crate) fn begin_event(&mut self) -> bool {
        let now = Instant::now();
        if self.last_event.is_some_and(|last| now.duration_since(last) < Duration::from_millis(30)) {
            return false;
        }
        self.last_event = Some(now);
        true
    }

    pub(crate) fn next_key(&mut self) -> Option<&str> {
        while self.texts.front().is_some_and(|text| self.offset == text.len()) {
            self.texts.pop_front();
            self.offset = 0;
        }
        if self.texts.is_empty() || !self.begin_event() {
            return None;
        }
        let rest = &self.texts.front()?[self.offset..];
        let len = if rest.starts_with("\r\n") { 2 } else { rest.chars().next()?.len_utf8() };
        self.offset += len;
        Some(&rest[..len])
    }
}

pub use crate::profile::Transfer;

#[derive(Default)]
struct Display {
    #[cfg(target_os = "android")]
    browser: Option<String>,
    status: String,
    #[cfg(not(target_os = "android"))]
    progress: Vec<crate::profile::ConnectionStep>,
    frame: Option<Frame>,
    clipboard: Option<Content>,
    clipboard_active: bool,
    clipboard_failed: bool,
    transfer: Transfer,
    folder: Option<std::path::PathBuf>,
    folder_pending: bool,
    folder_failed: bool,
    #[cfg(not(target_os = "android"))]
    usb: Option<Arc<rdp::usb::Devices>>,
    caps_lock: bool,
    num_lock: bool,
    finished: bool,
    failed: bool,
    rdp_pin: Option<[u8; 32]>,
    certificate: Option<(Prompt, std::sync::mpsc::Sender<bool>)>,
}

#[derive(Clone)]
pub struct Output {
    display: Arc<Mutex<Display>>,
    ctx: Context,
}

impl Output {
    pub fn verify_rdp_certificate(&self, der: &[u8], endpoint: &str, reason: &str) -> bool {
        let mut display = self.display.lock().unwrap();
        if display.finished || display.certificate.is_some() {
            return false;
        }
        let Some(prompt) = Prompt::new(der, endpoint, reason, display.rdp_pin) else {
            return false;
        };
        if prompt.remembered() {
            return true;
        }
        let (reply, result) = std::sync::mpsc::channel();
        display.certificate = Some((prompt, reply));
        drop(display);
        self.ctx.request_repaint_of(egui::ViewportId::ROOT);
        result.recv().unwrap_or(false)
    }

    pub fn keyboard_indicators(&self, caps_lock: bool, num_lock: bool) {
        let mut display = self.display.lock().unwrap();
        display.caps_lock = caps_lock;
        display.num_lock = num_lock;
        drop(display);
        self.ctx.request_repaint_of(egui::ViewportId::ROOT);
    }

    pub fn transfer(&self, state: Transfer) {
        self.display.lock().unwrap().transfer = state;
        self.ctx.request_repaint_of(egui::ViewportId::ROOT);
    }

    #[cfg(not(target_os = "android"))]
    pub fn usb_changed(&self, devices: rdp::usb::Devices) {
        self.display.lock().unwrap().usb = Some(Arc::new(devices));
        self.ctx.request_repaint_of(egui::ViewportId::ROOT);
    }

    pub fn folder_changed(&self, folder: Option<std::path::PathBuf>, failed: bool) {
        let mut display = self.display.lock().unwrap();
        display.folder = folder;
        display.folder_pending = false;
        display.folder_failed = failed;
        drop(display);
        self.ctx.request_repaint_of(egui::ViewportId::ROOT);
    }

    pub fn progress(&self, status: &str, line: String) {
        let mut display = self.display.lock().unwrap();
        #[cfg(not(target_os = "android"))]
        display.progress.push(crate::profile::ConnectionStep { status: tr(status).into(), line });
        #[cfg(target_os = "android")]
        {
            let _ = line;
            display.status = crate::language::text(status).into();
        }
        drop(display);
        self.ctx.request_repaint_of(egui::ViewportId::ROOT);
    }

    pub fn connected(&self, line: String) {
        #[cfg(target_os = "android")]
        self.progress("Connected", line);
        #[cfg(not(target_os = "android"))]
        self.progress("Waiting for the first screen update…", line);
    }

    pub fn frame(&self, img: ColorImage) {
        self.display.lock().unwrap().frame = Some(Frame::Image(img));
        self.ctx.request_repaint_of(egui::ViewportId::ROOT);
    }
    pub fn frame_pending(&self) -> bool {
        self.display.lock().unwrap().frame.is_some()
    }
    pub fn patches(&self, size: [usize; 2], patches: Vec<Patch>) {
        self.display.lock().unwrap().frame = Some(Frame::Desktop { size, patches });
        self.ctx.request_repaint_of(egui::ViewportId::ROOT);
    }
    pub fn clipboard_active(&self) -> bool {
        self.display.lock().unwrap().clipboard_active
    }
    pub fn clipboard(&self, content: Content) {
        let mut display = self.display.lock().unwrap();
        display.clipboard = Some(content);
        display.clipboard_failed = false;
        drop(display);
        self.ctx.request_repaint_of(egui::ViewportId::ROOT);
    }
    pub fn clipboard_failed(&self) {
        self.display.lock().unwrap().clipboard_failed = true;
        self.ctx.request_repaint_of(egui::ViewportId::ROOT);
    }
}

#[derive(Default)]
struct InputMacro {
    size: Option<[usize; 2]>,
    recording: Option<Instant>,
    actions: Vec<(Duration, Input)>,
    replay: Option<(Instant, usize)>,
}

impl InputMacro {
    fn record(&mut self, event: &Input) {
        let Some(started) = self.recording else { return };
        #[cfg(not(target_os = "android"))]
        if matches!(event, Input::Usb(_)) { return; }
        if matches!(
            event,
            Input::Clipboard(_) | Input::PasteText(_) | Input::PasteFiles(_) | Input::Upload(_)
                | Input::ShareFolder(_) | Input::PasteFile | Input::Touch(..) | Input::Resize(..)
        ) || matches!(event, Input::Text(text) if text.len() > 4096)
        {
            return;
        }
        let elapsed = started.elapsed();
        if self.actions.len() >= 2048 || elapsed >= Duration::from_secs(300) {
            self.recording = None;
            return;
        }
        self.actions.push((elapsed, event.clone()));
    }

    fn next(&mut self, elapsed: Duration) -> Option<Input> {
        let (_, index) = self.replay.as_mut()?;
        let (at, action) = self.actions.get(*index)?;
        if *at > elapsed { return None; }
        *index += 1;
        Some(action.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn rdp_reports_failure_when_peer_closes_during_negotiation() {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let profile = Profile {
            host: "127.0.0.1".into(),
            port: listener.local_addr().unwrap().port(),
            user: "test".into(),
            ..Default::default()
        };
        let layout = crate::monitors::layout(&profile).unwrap();
        let (_tx, rx) = mpsc::channel(1);
        let output = Output { display: Default::default(), ctx: Context::default() };
        let client = rdp::run(profile, Default::default(), Default::default(), layout, rx, output);
        let server = async {
            let (mut stream, _) = listener.accept().await.unwrap();
            drop(listener);
            let mut header = [0; 4];
            tokio::io::AsyncReadExt::read_exact(&mut stream, &mut header).await.unwrap();
            assert_eq!(header[..2], [3, 0]);
        };
        let (result, ()) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(client, server)
        }).await.unwrap();
        let error = result.unwrap_err();
        let text = format!("{error:#}");
        assert!(text.contains("RDP connection failed:") && text.contains("TCP OK") && text.contains("0x"), "{text}");
        assert!(!text.contains("127.0.0.1"));
    }

    #[test]
    fn automatic_size_uses_device_pixels_and_respects_display_limits() {
        assert_eq!(desktop_size(egui::vec2(801.5, 550.0), 2.0), Some((1602, 1100)));
        assert_eq!(desktop_size(egui::Vec2::ZERO, 1.0), None);
        for size in [[1., 1.], [8192., 4096.], [10240., 1440.], [2400., 8192.]] {
            let (w, h) = desktop_size(size.into(), 2.0).unwrap();
            assert!(Profile::valid_desktop_size(w, h, 1));
            assert_eq!(w % 2, 0);
        }
    }

    #[test]
    fn replay_keeps_timing_and_excludes_clipboard() {
        let start = Instant::now();
        let mut recording = InputMacro {
            recording: Some(start),
            ..Default::default()
        };
        recording.record(&Input::Clipboard(Content::Text("not recorded".into())));
        recording.record(&Input::PasteFiles(vec!["example.txt".into()]));
        recording.record(&Input::Upload(Some("example.txt".into())));
        recording.record(&Input::Upload(None));
        recording.record(&Input::PasteFile);
        recording.record(&Input::ShareFolder(Some("folder".into())));
        recording.record(&Input::ShareFolder(None));
        #[cfg(not(target_os = "android"))]
        recording.record(&Input::Usb(rdp::usb::Request::Refresh));
        recording.record(&Input::Resize(1440, 900));
        recording.record(&Input::Text("recorded".into()));
        recording.record(&Input::Pointer { x: 10, y: 20, button: 1, down: true, wheel: 0 });
        assert_eq!(recording.actions.len(), 2);

        recording.actions[0].0 = Duration::from_millis(100);
        recording.actions[1].0 = Duration::from_millis(200);
        recording.replay = Some((start, 0));
        assert!(recording.next(Duration::from_millis(99)).is_none());
        assert!(matches!(recording.next(Duration::from_millis(100)), Some(Input::Text(text)) if text == "recorded"));
        assert!(recording.next(Duration::from_millis(199)).is_none());
        assert!(matches!(recording.next(Duration::from_millis(200)), Some(Input::Pointer { x: 10, y: 20, .. })));
        assert!(recording.next(Duration::from_secs(1)).is_none());
    }
}

fn desktop_size(available: egui::Vec2, pixels_per_point: f32) -> Option<(u16, u16)> {
    let pixels = available * pixels_per_point;
    if !pixels.is_finite() || pixels.x < 1.0 || pixels.y < 1.0 {
        return None;
    }
    let scale = 1.0_f32
        .min(8192.0 / pixels.x)
        .min(4096.0 / pixels.y)
        .min((16_777_216.0 / (pixels.x * pixels.y)).sqrt());
    let width = ((pixels.x * scale) as u16).max(320) & !1;
    let height = ((pixels.y * scale) as u16).max(200).min((16_777_216_u32 / u32::from(width)) as u16);
    Some((width, height))
}

struct Session {
    output: Output,
    input: mpsc::Sender<Input>,
    cancel: Option<oneshot::Sender<()>>,
    #[cfg(not(target_os = "android"))]
    texture: Option<Texture>,
    requested_size: (u16, u16),
    #[cfg(not(target_os = "android"))]
    pending_size: Option<((u16, u16), Instant)>,
    held: BTreeMap<u16, u32>,
    latched: BTreeSet<u16>,
    direct: bool,
    rdp_clipboard: bool,
    #[cfg(target_os = "android")]
    paste_requested: bool,
    paste_key_down: bool,
    #[cfg(not(target_os = "android"))]
    show_keyboard: bool,
    #[cfg(not(target_os = "android"))]
    usb_open: bool,
    buttons: u8,
    last: (u16, u16),
    input_macro: InputMacro,
}

impl Drop for Session {
    fn drop(&mut self) {
        let mut display = self.output.display.lock().unwrap();
        display.finished = true;
        display.certificate = None;
        drop(display);
        if let Some(tx) = self.cancel.take() {
            let _ = tx.send(());
        }
    }
}

impl Session {
    fn start(
        p: Profile,
        password: Zeroizing<String>,
        rdp: Option<(Layout, Zeroizing<String>)>,
        rdp_pin: Option<[u8; 32]>,
        ctx: &Context,
    ) -> std::io::Result<Self> {
        let requested_size = (p.width, p.height);
        let rdp_clipboard = p.protocol == Protocol::Rdp && p.clipboard;
        let (tx, rx) = mpsc::channel(256);
        let (cancel, stopped) = oneshot::channel();
        let output = Output {
            display: Arc::new(Mutex::new(Display { rdp_pin, ..Default::default() })),
            ctx: ctx.clone(),
        };
        let route = if p.vpn_relay.is_some() { "VPN" } else { crate::language::text("Direct connection") };
        let protocol = if p.protocol == Protocol::Rdp { "RDP" } else { "VNC" };
        let gateway = if p.protocol == Protocol::Rdp && p.gateway_mode != crate::profile::GatewayMode::Disabled { " · RD Gateway" } else { "" };
        output.progress("Connecting…", format!("{route}{gateway} · {protocol} :{}", p.port));
        let out = output.clone();
        std::thread::Builder::new()
            .name("remote-desktop".into())
            .spawn(move || {
                let result = (|| -> anyhow::Result<()> {
                    let rt = tokio::runtime::Builder::new_multi_thread()
                        .worker_threads(1)
                        .enable_all()
                        .build()?;
                    let r = rt.block_on(async {
                        tokio::select! {
                            _=stopped=>Ok(()),
                            r=async{match p.protocol {
                                Protocol::Rdp=>{
                                    let (layout, gateway_password) = rdp.expect("validated RDP settings");
                                    rdp::run(p,password,gateway_password,layout,rx,out.clone()).await
                                },
                                Protocol::Vnc=>vnc_session::run(p,password,rx,out.clone()).await,
                            }}=>r
                        }
                    });
                    rt.shutdown_timeout(Duration::from_secs(2));
                    r
                })();
                let mut display = out.display.lock().unwrap();
                display.failed = result.is_err();
                display.status = result
                    .err()
                    .map(|e| format!("{e:#}"))
                    .unwrap_or_else(|| "Disconnected".into());
                display.finished = true;
                drop(display);
                out.ctx.request_repaint_of(egui::ViewportId::ROOT);
            })?;
        Ok(Self {
            output,
            input: tx,
            cancel: Some(cancel),
            #[cfg(not(target_os = "android"))]
            texture: None,
            requested_size,
            #[cfg(not(target_os = "android"))]
            pending_size: None,
            held: Default::default(),
            latched: Default::default(),
            direct: false,
            rdp_clipboard,
            #[cfg(target_os = "android")]
            paste_requested: false,
            paste_key_down: false,
            #[cfg(not(target_os = "android"))]
            show_keyboard: false,
            #[cfg(not(target_os = "android"))]
            usb_open: false,
            buttons: 0,
            last: (0, 0),
            input_macro: Default::default(),
        })
    }
    fn send(&mut self, event: Input) {
        self.input_macro.record(&event);
        if self.input.try_send(event).is_err() {
            if let Some(cancel) = self.cancel.take() {
                let _ = cancel.send(());
            }
        }
    }
    fn key(&mut self, scan: u16, symbol: u32, down: bool) {
        let symbol = if down {
            *self.held.entry(scan).or_insert_with(|| {
                match scan {
                    keyboard::CAPS_LOCK => self.output.display.lock().unwrap().caps_lock ^= true,
                    keyboard::NUM_LOCK => self.output.display.lock().unwrap().num_lock ^= true,
                    _ => {}
                }
                symbol
            })
        } else {
            let Some(original) = self.held.remove(&scan) else { return };
            original
        };
        self.send(Input::Key { scan, symbol, down });
    }
    fn release(&mut self) {
        self.latched.clear();
        self.paste_key_down = false;
        for (scan, symbol) in std::mem::take(&mut self.held) {
            self.send(Input::Key {
                scan,
                symbol,
                down: false,
            });
        }
        for button in [1, 2, 4] {
            if self.buttons & button != 0 {
                self.send(Input::Pointer {
                    x: self.last.0,
                    y: self.last.1,
                    button,
                    down: false,
                    wheel: 0,
                });
            }
        }
        self.buttons = 0;
    }
    fn advance_replay(&mut self, started: Instant) {
        let elapsed = started.elapsed();
        for _ in 0..32 {
            let Some(action) = self.input_macro.next(elapsed) else { break };
            match action {
                Input::Key { scan, symbol, down } => self.key(scan, symbol, down),
                Input::Pointer { x, y, button, down, .. } => {
                    self.last = (x, y);
                    if down { self.buttons |= button; } else { self.buttons &= !button; }
                    self.send(action);
                }
                _ => self.send(action),
            }
        }
    }

    fn stop_macro_replay(&mut self) {
        self.input_macro.replay = None;
        self.release();
    }

}

#[cfg(not(target_os = "android"))]
impl Session {
    fn macro_controls(&mut self, ui: &mut egui::Ui) {
        let Some(size) = self.texture.as_ref().map(Texture::size) else { return };
        ui.horizontal_wrapped(|ui| {
            if let Some((_, index)) = self.input_macro.replay {
                if ui.button("Stop input replay").clicked() { self.stop_macro_replay(); }
                ui.label(format!("{index}/{}", self.input_macro.actions.len()));
            } else if let Some(started) = self.input_macro.recording {
                let left = Duration::from_secs(300).saturating_sub(started.elapsed());
                if ui.button("Finish input recording").clicked() || left.is_zero()
                    || self.input_macro.size != Some(size)
                {
                    self.release();
                    self.input_macro.recording = None;
                } else {
                    ui.ctx().request_repaint_after(left);
                    ui.label(format!("{} events recorded", self.input_macro.actions.len()));
                }
            } else {
                if ui.button("Record desktop input").on_hover_text(
                    "Records keyboard and mouse input in memory. Avoid entering passwords while recording.",
                ).clicked() {
                    self.release();
                    self.input_macro = InputMacro {
                        size: Some(size),
                        recording: Some(Instant::now()),
                        ..Default::default()
                    };
                }
                if !self.input_macro.actions.is_empty() {
                    if ui.add_enabled(self.input_macro.size == Some(size), egui::Button::new("Replay desktop input"))
                        .on_disabled_hover_text("Restore the recorded desktop size to replay this macro.")
                        .clicked()
                    {
                        self.release();
                        self.input_macro.replay = Some((Instant::now(), 0));
                    }
                    if ui.button("Clear input recording").clicked() {
                        self.input_macro = InputMacro::default();
                    }
                }
            }
        });
    }

    fn replay_macro(&mut self, ctx: &Context, size: [usize; 2], events: &[Event], focused: bool) {
        let Some((started, _)) = self.input_macro.replay else { return };
        if !focused || self.input_macro.size != Some(size) || events.iter().any(|event| matches!(
            event, Event::Key { key: Key::Escape, pressed: true, .. }
        )) {
            self.stop_macro_replay();
            return;
        }
        self.advance_replay(started);
        let Some((_, index)) = self.input_macro.replay else { return };
        if let Some((at, _)) = self.input_macro.actions.get(index) {
            ctx.request_repaint_after(at.saturating_sub(started.elapsed()));
        } else {
            self.stop_macro_replay();
        }
    }

    fn toolbar(&mut self, ui: &mut egui::Ui, rdp: bool) -> bool {
        ui.memory_mut(|memory| memory.stop_text_input());
        let mut disconnect = false;
        let replaying = self.input_macro.replay.is_some();
        egui::Frame::none()
            .fill(crate::desktop_style::color(crate::theme::SIDEBAR))
            .inner_margin(6.)
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    if rdp {
                        disconnect = ui.button(tr("Disconnect")).clicked();
                        ui.separator();
                    }
                    if replaying {
                        ui.disable();
                    }
                    if rdp {
                        self.upload_controls(ui);
                        ui.separator();
                        self.folder_controls(ui);
                        ui.separator();
                        if ui.selectable_label(self.usb_open, tr("USB devices")).clicked() {
                            self.release();
                            self.usb_open = !self.usb_open;
                            if self.usb_open {
                                self.request_usb(rdp::usb::Request::Refresh);
                            }
                        }
                        ui.separator();
                    }
                    if ui.button(tr("Paste text")).clicked() {
                        self.paste_text();
                    }
                    if self.output.display.lock().unwrap().clipboard_failed {
                        ui.colored_label(ui.visuals().error_fg_color, tr("Clipboard unavailable"));
                    }
                    if ui.toggle_value(&mut self.show_keyboard, tr("On-screen keyboard")).clicked() {
                        self.release();
                    }
                    ui.separator();
                    let text = if cfg!(target_os = "macos") { "Mac characters" } else { "Local characters" };
                    if ui.selectable_value(&mut self.direct, false, tr(text)).changed() {
                        self.release();
                    }
                    if ui.selectable_value(&mut self.direct, true, tr("Direct keys"))
                        .on_hover_text(tr("Send key presses including Shift using the remote keyboard layout."))
                        .changed()
                    {
                        self.release();
                    }
                });
                if self.show_keyboard {
                    ui.add_space(4.);
                    ui.add_enabled_ui(!replaying, |ui| self.keyboard(ui));
                }
            });
        disconnect
    }

    fn request_usb(&mut self, request: rdp::usb::Request) {
        self.output.display.lock().unwrap().usb = None;
        self.send(Input::Usb(request));
    }

    fn usb_dialog(&mut self, ctx: &egui::Context) {
        use rdp::usb::Request;
        let mut open = !ctx.input(|i| i.key_pressed(Key::Escape));
        let devices = self.output.display.lock().unwrap().usb.clone();
        egui::Window::new(tr("USB devices"))
            .id(egui::Id::new(("usb", ctx.viewport_id())))
            .open(&mut open)
            .collapsible(false)
            .default_width(420.)
            .show(ctx, |ui| {
                let Some(devices) = devices else {
                    ui.spinner();
                    return;
                };
                if let Some(error) = devices.error.as_deref() {
                    ui.colored_label(ui.visuals().error_fg_color, tr(error));
                }
                if !devices.items.is_empty() {
                    if devices.can_attach {
                        ui.label(tr("The remote computer will control the device. Unmount USB drives before connecting them."));
                    }
                    egui::ScrollArea::vertical().max_height(280.).show(ui, |ui| {
                        for device in &devices.items {
                            ui.separator();
                            ui.horizontal(|ui| {
                                let (label, request) = if device.redirected {
                                    ("Disconnect", Request::Detach(device.id))
                                } else {
                                    ("Connect", Request::Attach(device.id))
                                };
                                let enabled = devices.can_attach || device.redirected;
                                if ui.add_enabled(enabled, egui::Button::new(tr(label))).clicked() {
                                    self.request_usb(request);
                                }
                                ui.label(&device.label);
                            });
                        }
                    });
                } else if devices.error.is_none() {
                    ui.label(tr("No USB devices available."));
                }
                ui.separator();
                if ui.button(tr("Refresh")).clicked() {
                    self.request_usb(Request::Refresh);
                }
            });
        self.usb_open = open;
    }

    fn folder_controls(&mut self, ui: &mut egui::Ui) {
        let (folder, pending, failed) = {
            let display = self.output.display.lock().unwrap();
            (display.folder.clone(), display.folder_pending, display.folder_failed)
        };
        if pending {
            ui.spinner();
            return;
        }
        let label = if folder.is_some() { "Change folder" } else { "Share folder (read/write)" };
        if ui.button(tr(label)).clicked() {
            self.release();
            if let Some(path) = rfd::FileDialog::new().pick_folder() {
                self.output.display.lock().unwrap().folder_pending = true;
                self.send(Input::ShareFolder(Some(path)));
            }
        }
        if let Some(path) = folder {
            let name = path.file_name().unwrap_or(path.as_os_str()).to_string_lossy();
            ui.add_sized([120., ui.spacing().interact_size.y], egui::Label::new(name.as_ref()).truncate())
                .on_hover_text(path.display().to_string());
            if ui.button(tr("Stop sharing folder")).clicked() {
                self.output.display.lock().unwrap().folder_pending = true;
                self.send(Input::ShareFolder(None));
            }
        }
        if failed {
            ui.colored_label(ui.visuals().error_fg_color, tr("Could not change folder sharing."));
        }
    }

    fn upload_controls(&mut self, ui: &mut egui::Ui) {
        let state = self.output.display.lock().unwrap().transfer;
        match state {
            Transfer::Idle | Transfer::Failed | Transfer::Unavailable => {
                if ui.button(tr("Upload file")).clicked() {
                    self.release();
                    if let Some(path) = rfd::FileDialog::new().pick_file() {
                        self.output.transfer(Transfer::Waiting);
                        self.send(Input::Upload(Some(path)));
                    }
                }
                if state == Transfer::Failed {
                    ui.colored_label(ui.visuals().error_fg_color, tr("Upload failed"));
                } else if state == Transfer::Unavailable {
                    ui.label(tr("File transfer is unavailable on this RDP server."));
                }
            }
            Transfer::Waiting | Transfer::Ready => {
                if state == Transfer::Ready {
                    ui.label(tr("Open the destination folder in Windows."));
                    if ui.button(tr("Paste file")).clicked() {
                        self.release();
                        self.send(Input::PasteFile);
                    }
                }
                if ui.button(tr("Stop sharing")).clicked() {
                    self.send(Input::Upload(None));
                }
            }
        }
    }

    fn paste_text(&mut self) {
        let Ok(text) = arboard::Clipboard::new().and_then(|mut clipboard| clipboard.get_text()) else {
            self.output.clipboard_failed();
            return;
        };
        let text = Zeroizing::new(text);
        if text.is_empty() || text.len() > MAX_PASTE_TEXT || text.contains('\0') {
            self.output.clipboard_failed();
            return;
        }
        self.release();
        self.output.display.lock().unwrap().clipboard_failed = false;
        self.send(Input::PasteText(text));
    }

    fn paste(&mut self, text: Option<String>) {
        self.release();
        self.output.display.lock().unwrap().clipboard_failed = false;
        match clipboard::read(text) {
            Some(input) => self.send(input),
            None => self.output.clipboard_failed(),
        }
    }

    fn resize(&mut self, ui: &egui::Ui) {
        let Some(size) = desktop_size(ui.available_size(), ui.ctx().pixels_per_point()) else {
            self.pending_size = None;
            return;
        };
        self.request_resize(size, ui.ctx());
    }

    fn request_resize(&mut self, size: (u16, u16), ctx: &Context) {
        if self.requested_size == size {
            self.pending_size = None;
            return;
        }
        let delay = Duration::from_millis(200);
        let now = Instant::now();
        match self.pending_size {
            Some((target, deadline)) if target == size && now >= deadline => {
                if self.input.try_send(Input::Resize(size.0, size.1)).is_ok() {
                    self.requested_size = size;
                    self.pending_size = None;
                } else {
                    ctx.request_repaint_after(delay);
                }
            }
            Some((target, deadline)) if target == size => ctx.request_repaint_after(deadline - now),
            _ => {
                self.pending_size = Some((size, now + delay));
                ctx.request_repaint_after(delay);
            }
        }
    }

    fn draw(&mut self, ui: &mut egui::Ui, p: &Profile, resize: bool) {
        if resize && p.dynamic_resolution() && self.texture.is_some() {
            self.resize(ui);
        }
        let Some(texture) = self.texture.as_ref() else {
            return;
        };
        let [w, h] = texture.size();
        let available = ui.available_size();
        let zoom = (available.x / w as f32).min(available.y / h as f32);
        if zoom <= 0.0 {
            self.release();
            return;
        }
        let size = egui::vec2(w as f32 * zoom, h as f32 * zoom);
        let image = egui::Image::new((texture.id(), size)).sense(egui::Sense::click_and_drag());
        let response = if p.protocol == Protocol::Rdp {
            let rect = egui::Rect::from_center_size(ui.available_rect_before_wrap().center(), size);
            ui.put(rect, image)
        } else {
            ui.add(image)
        };
        if self.usb_open {
            self.usb_dialog(ui.ctx());
            return;
        }
        let rect = response.rect;
        let pos = |point: egui::Pos2| {
            (
                ((point.x - rect.left()) / zoom).clamp(0.0, (w - 1) as f32) as u16,
                ((point.y - rect.top()) / zoom).clamp(0.0, (h - 1) as f32) as u16,
            )
        };
        let (events, mut mods, focused) = ui.input(|i| (i.events.clone(), i.modifiers, i.focused));
        if self.input_macro.replay.is_some() {
            self.replay_macro(ui.ctx(), [w, h], &events, focused);
            return;
        }
        if !focused {
            self.release();
            self.input_macro.recording = None;
            return;
        }
        let mut events = events.into_iter().peekable();
        while let Some(event) = events.next() {
            match event {
                Event::PointerMoved(pt) if rect.contains(pt) || self.buttons != 0 => {
                    self.last = pos(pt);
                    self.send(Input::Pointer {
                        x: self.last.0,
                        y: self.last.1,
                        button: 0,
                        down: false,
                        wheel: 0,
                    });
                }
                Event::MouseMoved(delta) if p.relative && response.hovered() => self.send(
                    Input::Relative(delta.x.round() as i16, delta.y.round() as i16),
                ),
                Event::PointerButton {
                    pos: pt,
                    button,
                    pressed,
                    modifiers,
                } if rect.contains(pt) || !pressed && self.buttons != 0 => {
                    self.modifiers(modifiers);
                    let button = match button {
                        egui::PointerButton::Primary => 1,
                        egui::PointerButton::Secondary => 4,
                        egui::PointerButton::Middle => 2,
                        _ => continue,
                    };
                    if !pressed && self.buttons & button == 0 {
                        continue;
                    }
                    self.last = pos(pt);
                    if pressed {
                        self.buttons |= button;
                    } else {
                        self.buttons &= !button;
                    }
                    self.send(Input::Pointer {
                        x: self.last.0,
                        y: self.last.1,
                        button,
                        down: pressed,
                        wheel: 0,
                    });
                }
                Event::MouseWheel { delta, .. } if response.hovered() && delta.y != 0. => self
                    .send(Input::Pointer {
                        x: self.last.0,
                        y: self.last.1,
                        button: 0,
                        down: false,
                        wheel: if delta.y > 0. { 120 } else { -120 },
                    }),
                Event::Touch {
                    id, phase, pos: pt, ..
                } if rect.contains(pt) => {
                    let (x, y) = pos(pt);
                    self.send(Input::Touch(id.0, phase, x, y));
                }
                Event::Key { key, physical_key, pressed, modifiers, .. } => {
                    self.hardware_key(key, physical_key, pressed, modifiers, matches!(events.peek(), Some(Event::Text(_))));
                }
                Event::Text(s) | Event::Ime(egui::ImeEvent::Commit(s)) => self.send_text(s),
                Event::Copy => self.shortcut(46, b'c'.into()),
                Event::Cut => self.shortcut(45, b'x'.into()),
                Event::Paste(s) if self.rdp_clipboard => {
                    self.paste(Some(s));
                    self.paste_key_down = true;
                }
                Event::Paste(_) if self.direct || p.protocol == Protocol::Rdp => self.shortcut(47, b'v'.into()),
                Event::Paste(s) if p.clipboard && s.len() <= MAX_PASTE_TEXT => {
                    self.release();
                    self.send(Input::Clipboard(Content::Text(s)));
                }
                _ => {}
            }
        }
        if self.rdp_clipboard {
            mods.ctrl &= self.held.contains_key(&29);
            mods.mac_cmd &= self.held.contains_key(&0x15b);
        }
        if self.direct || mods.ctrl || mods.mac_cmd || self.buttons != 0 {
            self.modifiers(mods);
        } else {
            self.modifiers(egui::Modifiers::NONE);
        }
    }
}
