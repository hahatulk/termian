use super::{desktop_size, Frame, Session, Texture};
use crate::{
    clipboard::Content,
    desktop_style::color,
    gateway_credentials,
    language::text as tr,
    monitors,
    profile::{DesktopEvent, DesktopRequest, DesktopShortcut, GatewayMode, Profile, Protocol, TabControls, TabInput, TabOutput},
    theme,
};
use eframe::egui::{self, Context, Event, Key, ViewportCommand, ViewportId};
use std::sync::mpsc::Receiver;
use zeroize::Zeroizing;

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Windows,
    Grid,
    Focus(u64),
}

struct Desktop {
    id: u64,
    label: String,
    profile: Profile,
    session: Session,
    status: String,
    clipboard: Option<Content>,
    closed: bool,
    error: Option<String>,
}

fn report(id: u64, event: DesktopEvent) {
    println!("{}", serde_json::to_string(&(id, event)).unwrap());
}

fn toggle_fullscreen(ctx: &Context) -> bool {
    let toggle = ctx.input(|i| {
        i.modifiers.ctrl
            && i.modifiers.alt
            && i.events.iter().any(|e| {
                matches!(
                    e,
                    Event::Key {
                        key: Key::Enter,
                        pressed: true,
                        repeat: false,
                        ..
                    }
                )
            })
    });
    if toggle {
        let fullscreen = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
        ctx.send_viewport_cmd(ViewportCommand::Fullscreen(!fullscreen));
    }
    toggle
}

impl Desktop {
    fn open(id: u64, request: DesktopRequest, ctx: &Context) -> anyhow::Result<Self> {
        let profile = request.profile;
        let password = Zeroizing::new(request.password);
        let gateway_secret = Zeroizing::new(request.gateway_password);
        profile.validate_connection()?;
        let rdp = if profile.protocol == Protocol::Rdp {
            let layout = monitors::layout(&profile)?;
            let secret = if profile.gateway_mode != GatewayMode::Disabled
                && profile.separate_gateway_account
            {
                gateway_credentials::password(&profile, &gateway_secret)?
            } else {
                Default::default()
            };
            Some((layout, secret))
        } else {
            None
        };
        let session = Session::start(profile.clone(), password, rdp, request.rdp_pin, ctx)?;
        let label = if request.label.is_empty() {
            profile.host.clone()
        } else {
            request.label
        };
        Ok(Self {
            id,
            label,
            profile,
            session,
            status: String::new(),
            clipboard: None,
            closed: false,
            error: None,
        })
    }

    fn update(
        &mut self,
        ctx: &Context,
        native: &mut eframe::Frame,
        spare: &mut Vec<Texture>,
    ) -> Result<(), String> {
        let frame = {
            let mut display = self.session.output.display.lock().unwrap();
            if display.finished {
                self.closed = true;
                return if display.failed {
                    Err(std::mem::take(&mut display.status))
                } else {
                    Ok(())
                };
            }
            self.status.clone_from(&display.status);
            self.clipboard = display.clipboard.take();
            display.frame.take()
        };
        if let Some(frame) = frame {
            if self.session.texture.is_none() && matches!(frame, Frame::Desktop { .. }) {
                self.session.texture = spare.pop();
            }
            frame.upload(ctx, native, &mut self.session.texture)?;
        }
        Ok(())
    }

    fn certificate(&mut self, ui: &mut egui::Ui) -> bool {
        let mut display = self.session.output.display.lock().unwrap();
        let Some((prompt, _)) = &mut display.certificate else {
            return false;
        };
        if let Some(accept) = prompt.show(ui) {
            let (prompt, reply) = display.certificate.take().unwrap();
            if accept && prompt.remember {
                display.rdp_pin = Some(prompt.fingerprint);
                report(
                    self.id,
                    DesktopEvent::RememberRdpCertificate(prompt.fingerprint),
                );
            }
            let _ = reply.send(accept);
            self.closed = !accept;
        }
        true
    }

    fn show(&mut self, ctx: &Context, multiple: bool, view: View, next: &mut View) {
        if ctx.input(|i| i.viewport().close_requested()) {
            self.closed = true;
            return;
        }
        let rdp = self.profile.protocol == Protocol::Rdp;
        let disconnect_in_toolbar = rdp && self.session.texture.is_some();
        let fullscreen = rdp && ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
        let focused = ctx.input(|i| i.focused);
        self.session.output.display.lock().unwrap().clipboard_active =
            focused && self.session.rdp_clipboard && self.session.texture.is_some();
        if focused {
            match self.clipboard.take() {
                Some(Content::Text(text)) => ctx.copy_text(text),
                Some(Content::Image(image)) => {
                    if arboard::Clipboard::new().and_then(|mut c| c.set_image(image)).is_err() {
                        self.session.output.clipboard_failed();
                    }
                }
                None => {}
            }
        }
        if rdp && toggle_fullscreen(ctx) {
            self.session.release();
            return;
        }
        let mut panel = egui::CentralPanel::default();
        if fullscreen {
            panel = panel.frame(egui::Frame::none().fill(egui::Color32::BLACK));
        }
        panel.show(ctx, |ui| {
            if multiple {
                bar(ui, |ui| {
                    let button = if view == View::Windows {
                        "Combine windows"
                    } else {
                        "Back to grid"
                    };
                    if ui.button(tr(button)).clicked() {
                        *next = View::Grid;
                    }
                    if !disconnect_in_toolbar && ui.button(tr("Disconnect")).clicked() {
                        self.closed = true;
                    }
                    ui.add(egui::Label::new(&self.label).truncate())
                        .on_hover_text(&self.profile.host);
                });
            }
            if self.closed || *next != view || self.certificate(ui) {
                return;
            }
            if self.session.texture.is_some() && self.session.toolbar(ui, rdp) {
                self.session.release();
                self.closed = true;
                return;
            }
            if !fullscreen {
                ui.horizontal(|ui| {
                    if !multiple && !disconnect_in_toolbar && ui.button(tr("Disconnect")).clicked() {
                        self.closed = true;
                    }
                    ui.label(&self.profile.host);
                    ui.label(tr(&self.status));
                });
                self.session.macro_controls(ui);
            }
            if self.session.texture.is_some() {
                self.session.draw(ui, &self.profile, view == View::Windows);
            } else if fullscreen {
                ui.centered_and_justified(|ui| ui.label(tr(&self.status)));
                if ctx.input(|i| i.key_pressed(Key::Escape)) {
                    self.closed = true;
                }
            }
        });
    }

    fn tile(&self, ui: &mut egui::Ui, rect: egui::Rect, next: &mut View) {
        let mut tile = ui.new_child(egui::UiBuilder::new().id_salt(self.id).max_rect(rect));
        tile.set_clip_rect(rect);
        tile.painter().rect_filled(rect, 5., egui::Color32::BLACK);
        bar(&mut tile, |ui| {
            if ui.button(tr("Focus")).clicked() {
                *next = View::Focus(self.id);
            }
            ui.add(egui::Label::new(&self.label).truncate())
                .on_hover_text(&self.profile.host);
        });
        let area = tile.available_rect_before_wrap();
        if !area.is_positive() {
            return;
        }
        if let Some(texture) = &self.session.texture {
            let [w, h] = texture.size();
            let scale = (area.width() / w as f32).min(area.height() / h as f32);
            let size = egui::vec2(w as f32, h as f32) * scale;
            let target = egui::Rect::from_center_size(area.center(), size);
            egui::Image::new((texture.id(), size)).paint_at(&tile, target);
        } else {
            let prompt = self
                .session
                .output
                .display
                .lock()
                .unwrap()
                .certificate
                .is_some();
            tile.centered_and_justified(|ui| {
                ui.label(tr(if prompt {
                    "RDP certificate"
                } else {
                    &self.status
                }))
            });
        }
    }
}

fn bar(ui: &mut egui::Ui, controls: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::none()
        .fill(color(theme::SIDEBAR))
        .inner_margin(5.)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(controls);
        });
}

fn grid(ui: &mut egui::Ui, desktops: &[Desktop], next: &mut View) {
    bar(ui, |ui| {
        if ui.button(tr("Separate windows")).clicked() {
            *next = View::Windows;
        }
        ui.label(format!("RDP · {}", desktops.len()));
    });
    let bounds = ui.available_rect_before_wrap();
    let count = desktops.len();
    let columns = (1..=count)
        .max_by(|&a, &b| {
            let scale = |columns| {
                let width = bounds.width() / columns as f32;
                let height = bounds.height() / count.div_ceil(columns) as f32 - 40.;
                (width * 9. / 16.).min(height)
            };
            scale(a).total_cmp(&scale(b))
        })
        .unwrap();
    let cell = bounds.size() / egui::vec2(columns as f32, count.div_ceil(columns) as f32);
    for (index, desktop) in desktops.iter().enumerate() {
        let row = index / columns;
        let row_len = columns.min(count - row * columns);
        let x = (columns - row_len) as f32 * 0.5 + (index % columns) as f32;
        let pos = bounds.min + cell * egui::vec2(x, row as f32);
        desktop.tile(ui, egui::Rect::from_min_size(pos, cell).shrink(3.), next);
    }
}

pub struct Viewer {
    requests: Receiver<(u64, DesktopRequest)>,
    desktops: Vec<Desktop>,
    spare: Vec<Texture>,
    view: View,
    title: String,
}

impl Viewer {
    pub fn new(requests: Receiver<(u64, DesktopRequest)>) -> Self {
        Self {
            requests,
            desktops: Vec::new(),
            spare: Vec::new(),
            view: View::Windows,
            title: String::new(),
        }
    }

    fn change_view(&mut self, view: View, ctx: &Context) {
        for desktop in &mut self.desktops {
            let session = &mut desktop.session;
            session.output.display.lock().unwrap().clipboard_active = false;
            session.stop_macro_replay();
            session.input_macro.recording = None;
            session.usb_open = false;
            session.pending_size = None;
        }
        if self.view == View::Windows && view == View::Grid {
            ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(ViewportCommand::Focus);
        }
        self.view = view;
        ctx.request_repaint();
    }
}

impl eframe::App for Viewer {
    fn update(&mut self, ctx: &Context, native: &mut eframe::Frame) {
        if ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
        }
        for (id, mut request) in self.requests.try_iter() {
            if request.profile.dynamic_resolution() {
                if let Some(size) = desktop_size(ctx.screen_rect().size(), ctx.pixels_per_point()) {
                    (request.profile.width, request.profile.height) = size;
                }
            }
            match Desktop::open(id, request, ctx) {
                Ok(desktop) => self.desktops.push(desktop),
                Err(error) => report(id, DesktopEvent::Closed(Some(error.to_string()))),
            }
        }
        for desktop in &mut self.desktops {
            if let Err(error) = desktop.update(ctx, native, &mut self.spare) {
                desktop.closed = true;
                desktop.error = Some(error);
            }
        }
        let multiple = self.desktops.len() > 1;
        let mut next = self.view;
        let title = match self.view {
            View::Grid => format!("Termian RDP ({})", self.desktops.len()),
            _ => self
                .desktops
                .iter()
                .find(|d| self.view == View::Windows || self.view == View::Focus(d.id))
                .filter(|d| d.profile.protocol == Protocol::Rdp)
                .map(|d| format!("Termian RDP: {}", d.label))
                .unwrap_or_default(),
        };
        if self.title != title {
            ctx.send_viewport_cmd(ViewportCommand::Title(title.clone()));
            self.title = title;
        }
        match self.view {
            View::Windows => {
                for (i, desktop) in self.desktops.iter_mut().enumerate() {
                    if desktop.closed {
                        continue;
                    }
                    if i == 0 {
                        desktop.show(ctx, multiple, self.view, &mut next);
                    } else {
                        let builder = egui::ViewportBuilder::default()
                            .with_title(format!("Termian RDP: {}", desktop.label))
                            .with_fullscreen(true);
                        ctx.show_viewport_immediate(
                            ViewportId::from_hash_of(desktop.id),
                            builder,
                            |ctx, _| {
                                desktop.show(ctx, multiple, self.view, &mut next);
                            },
                        );
                    }
                }
            }
            View::Grid => {
                if ctx.input(|i| i.viewport().close_requested()) {
                    for desktop in &mut self.desktops {
                        desktop.closed = true;
                    }
                } else {
                    toggle_fullscreen(ctx);
                    egui::CentralPanel::default()
                        .frame(egui::Frame::none().fill(color(theme::BACKGROUND)))
                        .show(ctx, |ui| grid(ui, &self.desktops, &mut next));
                }
            }
            View::Focus(id) => {
                if let Some(desktop) = self.desktops.iter_mut().find(|d| d.id == id && !d.closed) {
                    desktop.show(ctx, multiple, self.view, &mut next);
                }
            }
        }
        self.desktops.retain_mut(|desktop| {
            if !desktop.closed {
                return true;
            }
            if let Some(Texture::Desktop { id, name, .. }) = desktop.session.texture.take() {
                self.spare.push(Texture::Desktop {
                    id,
                    name,
                    size: [0, 0],
                });
            }
            report(desktop.id, DesktopEvent::Closed(desktop.error.take()));
            ctx.request_repaint();
            false
        });
        if self.desktops.len() <= 1 {
            next = View::Windows;
        } else if let View::Focus(id) = next {
            if !self.desktops.iter().any(|d| d.id == id) {
                next = View::Grid;
            }
        }
        if self.view != next {
            self.change_view(next, ctx);
        }
    }
}

impl Session {
    fn tab_shortcut(&mut self, shortcut: DesktopShortcut) {
        match shortcut {
            DesktopShortcut::Copy => self.shortcut(46, b'c'.into()),
            DesktopShortcut::Cut => self.shortcut(45, b'x'.into()),
            DesktopShortcut::Paste if self.rdp_clipboard => self.paste(None),
            DesktopShortcut::Paste => self.shortcut(47, b'v'.into()),
            DesktopShortcut::AltTab => {
                self.release();
                self.key(56, 0xffe9, true);
                self.key(15, 0xff09, true);
                self.key(15, 0xff09, false);
                self.key(56, 0xffe9, false);
            }
            DesktopShortcut::CtrlAltDel => {
                self.release();
                self.key(29, 0xffe3, true);
                self.key(56, 0xffe9, true);
                self.key(0x153, 0xffff, true);
                self.key(0x153, 0xffff, false);
                self.key(56, 0xffe9, false);
                self.key(29, 0xffe3, false);
            }
        }
    }

    fn tab_input(&mut self, event: TabInput) {
        use super::Input;
        match event {
            TabInput::Pointer(x, y, button, down, wheel) => {
                self.last = (x, y);
                if down {
                    self.buttons |= button;
                } else {
                    self.buttons &= !button;
                }
                self.send(Input::Pointer {
                    x,
                    y,
                    button,
                    down,
                    wheel,
                });
            }
            TabInput::Active(active) => {
                if !active {
                    self.release();
                }
                let mut display = self.output.display.lock().unwrap();
                display.clipboard_active = active && self.rdp_clipboard;
                if !active {
                    display.clipboard = None;
                }
            }
            TabInput::Key {
                name,
                physical,
                text,
                down,
                ctrl,
                shift,
                alt,
                platform,
            } => {
                let mods = egui::Modifiers {
                    ctrl,
                    shift,
                    alt,
                    mac_cmd: platform,
                    command: down && (ctrl || platform),
                };
                self.tab_key(&name, physical.as_deref(), text, down, mods);
            }
            TabInput::Modifiers(ctrl, shift, alt) => {
                self.modifiers(egui::Modifiers {
                    ctrl,
                    shift,
                    alt,
                    command: ctrl,
                    ..Default::default()
                });
            }
            TabInput::Shortcut(shortcut) => self.tab_shortcut(shortcut),
            TabInput::Resize(w, h) => {
                if crate::profile::Profile::valid_desktop_size(w, h, 1) && (w, h) != self.requested_size {
                    self.pending_size = Some((
                        (w, h),
                        std::time::Instant::now() + std::time::Duration::from_millis(200),
                    ));
                } else {
                    self.pending_size = None;
                }
            }
            TabInput::Upload(path) => {
                self.release();
                if path.is_some() {
                    self.output.transfer(super::Transfer::Waiting);
                }
                self.send(Input::Upload(path));
            }
            TabInput::PasteText => self.paste_text(),
            TabInput::PasteFile => {
                self.release();
                self.send(Input::PasteFile);
            }
            TabInput::ShareFolder(path) => {
                self.release();
                self.output.display.lock().unwrap().folder_pending = true;
                self.send(Input::ShareFolder(path));
            }
            TabInput::Usb(request) => {
                self.release();
                self.request_usb(request);
            }
            TabInput::Direct(direct) => {
                self.release();
                self.direct = direct;
            }
            TabInput::Keyboard(show) => {
                self.release();
                self.show_keyboard = show;
            }
            TabInput::Tap(scan) if self.show_keyboard => self.tap_scan(scan),
            TabInput::Tap(_) | TabInput::Trust(_) => {}
        }
    }
}

pub fn in_tab(request: DesktopRequest) -> anyhow::Result<()> {
    use std::io::{BufRead, Write};
    let ctx = Context::default();
    let mut desktop = Desktop::open(0, request, &ctx)?;
    let (tx, rx) = std::sync::mpsc::sync_channel(256);
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            let Ok(event) = serde_json::from_str::<TabInput>(&line) else {
                break;
            };
            if tx.send(event).is_err() {
                break;
            }
        }
    });
    let mut writer = std::io::BufWriter::new(std::io::stdout().lock());
    let mut pixels = Vec::new();
    let mut cert = None;
    let mut status = String::new();
    let session = &mut desktop.session;
    session.direct = desktop.profile.protocol == Protocol::Rdp;
    let mut previous = TabControls::default();
    let mut keyboard = None;
    loop {
        if let Some((size, deadline)) = session.pending_size {
            if std::time::Instant::now() >= deadline {
                session.request_resize(size, &ctx);
            }
        }
        let mut send = |event: TabOutput| writeln!(writer, "{}", serde_json::to_string(&event)?);
        let (frame, finished, info, prompt, controls, usb, clipboard, indicators) = {
            let mut display = session.output.display.lock().unwrap();
            let controls = TabControls {
                transfer: display.transfer,
                folder: display.folder.as_ref().map(|p| {
                    p.file_name()
                        .unwrap_or(p.as_os_str())
                        .to_string_lossy()
                        .into_owned()
                }),
                folder_pending: display.folder_pending,
                folder_failed: display.folder_failed,
                clipboard_failed: display.clipboard_failed,
            };
            let clipboard = if display.clipboard_active {
                display.clipboard.take()
            } else {
                None
            };
            (
                display.frame.take(),
                display.finished,
                display.status.clone(),
                display.certificate.take(),
                controls,
                display.usb.take(),
                clipboard,
                (display.caps_lock, display.num_lock),
            )
        };
        if finished {
            send(TabOutput::Closed(info))?;
            writer.flush()?;
            break;
        }
        if info != status {
            status = info;
            send(TabOutput::Status(status.clone()))?;
        }
        if let Some((prompt, reply)) = prompt {
            send(TabOutput::Certificate(prompt.fingerprint))?;
            cert = Some(reply);
        }
        if let Some(content) = clipboard {
            if arboard::Clipboard::new()
                .and_then(|mut c| match content {
                    Content::Text(text) => c.set_text(text),
                    Content::Image(image) => c.set_image(image),
                })
                .is_err()
            {
                session.output.clipboard_failed();
            }
        }
        if controls != previous {
            send(TabOutput::Controls(controls.clone()))?;
            previous = controls;
        }
        if let Some(usb) = usb {
            send(TabOutput::Usb((*usb).clone()))?;
        }
        if session.show_keyboard {
            let state = (indicators, session.held.clone());
            if keyboard.as_ref() != Some(&state) {
                send(TabOutput::Keyboard(session.key_caps()))?;
                keyboard = Some(state);
            }
        } else {
            keyboard = None;
        }
        if let Some(frame) = frame {
            let [w, h] = match frame {
                Frame::Image(image) => {
                    pixels.clear();
                    pixels.extend(image.pixels.iter().flat_map(|p| [p.b(), p.g(), p.r(), 255]));
                    image.size
                }
                Frame::Desktop {
                    size: [w, h],
                    patches,
                } => {
                    anyhow::ensure!(w.saturating_mul(h) <= 16_777_216, "Desktop is too large");
                    pixels.resize(w * h * 4, 0u8);
                    for patch in patches {
                        let [x, y] = patch.pos;
                        let [pw, ph] = patch.size;
                        anyhow::ensure!(
                            pw > 0 && x + pw <= w && y + ph <= h && patch.bytes.len() == pw * ph * 4,
                            "Invalid desktop region"
                        );
                        for (row, data) in patch.bytes.chunks_exact(pw * 4).enumerate() {
                            let offset = ((y + row) * w + x) * 4;
                            pixels[offset..offset + data.len()].copy_from_slice(data);
                            for alpha in pixels[offset + 3..offset + data.len()].iter_mut().step_by(4) {
                                *alpha = 255
                            }
                        }
                    }
                    [w, h]
                }
            };
            send(TabOutput::Image(w, h))?;
            writer.write_all(&pixels)?;
        }
        writer.flush()?;
        match rx.recv_timeout(std::time::Duration::from_millis(16)) {
            Ok(TabInput::Trust(yes)) => {
                if let Some(tx) = cert.take() {
                    let _ = tx.send(yes);
                }
            }
            Ok(event) => session.tab_input(event),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            Err(_) => {}
        }
    }
    Ok(())
}
