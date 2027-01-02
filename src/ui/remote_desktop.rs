use super::desktop_settings::SessionSettings;
use futures::channel::oneshot;
use gpui::Window;
use crate::ui::appearance::rgb;
use gpui::{App, Global};
use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, Write};
use std::process::{ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use termian_native::profile::{ConnectionLog, ConnectionStep, DesktopEvent, DesktopRequest, Protocol, WindowInput};
use termian_native::rdp_trust::RdpTrust;
use termian_native::vault::{Host, HostId};
use termian_native::vpn::{self, Lease};

#[derive(Default)]
pub(super) struct Windows {
    tools: Vec<(ChildStdin, JoinHandle<()>)>,
    desktops: Vec<Arc<Mutex<Desktop>>>,
    next_id: u64,
}

struct Desktop {
    rdp: bool,
    input: Option<ChildStdin>,
    sessions: BTreeMap<u64, Reply>,
}

#[derive(Clone)]
enum Destination {
    Tab(TabId),
    Window(std::sync::Weak<Mutex<Desktop>>, u64),
}

struct Reply {
    _waiting: Option<gpui::Task<()>>,
    vpn: Option<Lease>,
    trust: Option<RdpTrust>,
    sender: oneshot::Sender<String>,
    errors: Vec<String>,
}

impl Reply {
    fn finish(mut self, error: Option<String>) {
        if error.is_some() {
            self.errors.extend(self.vpn.as_ref().and_then(Lease::desktop_status));
        }
        self.errors.extend(error);
        if !self.errors.is_empty() {
            let _ = self.sender.send(self.errors.join("\n"));
        }
    }
}

impl Desktop {
    fn event(&mut self, id: u64, event: DesktopEvent) {
        match event {
            DesktopEvent::RememberRdpCertificate(pin) => {
                let Some(session) = self.sessions.get_mut(&id) else { return };
                if let Some(trust) = &session.trust {
                    if let Err(e) = trust.remember(pin) {
                        let message = termian_native::language::text("Could not save the RDP certificate.");
                        session.errors.push(format!("{message} {e}"));
                    }
                }
            }
            DesktopEvent::Closed(error) => {
                if let Some(session) = self.sessions.remove(&id) {
                    session.finish(error);
                }
                if self.sessions.is_empty() {
                    self.input = None;
                }
            }
        }
    }

    fn update(&mut self, event: WindowInput) -> io::Result<()> {
        let input = self.input.as_mut().ok_or(io::ErrorKind::BrokenPipe)?;
        let mut line = zeroize::Zeroizing::new(serde_json::to_vec(&event)?);
        line.push(b'\n');
        input.write_all(&line)
    }

    fn send(&mut self, id: u64, message: &[u8], reply: Reply) -> io::Result<()> {
        let input = self.input.as_mut().ok_or(io::ErrorKind::BrokenPipe)?;
        if let Err(error) = input.write_all(message) {
            self.input = None;
            return Err(error);
        }
        self.sessions.insert(id, reply);
        Ok(())
    }
}

impl Global for Windows {}

impl Windows {
    pub fn close(&mut self) {
        self.desktops.clear();
        self.tools.clear();
    }

    pub fn open_file_clients(cx: &mut App) -> io::Result<()> {
        Self::open_tool(cx, "--file-clients")
    }

    pub fn open_servers(cx: &mut App) -> io::Result<()> {
        Self::open_tool(cx, "--local-servers")
    }

    fn open_tool(cx: &mut App, tool: &str) -> io::Result<()> {
        let language = serde_json::to_string(&termian_native::language::current()).map_err(io::Error::other)?;
        let mut child = Command::new(std::env::current_exe()?)
            .env("TERMIAN_WINDOW_PALETTE", crate::ui::appearance::window_palette())
            .args([tool, &language])
            .stdin(Stdio::piped())
            .spawn()?;
        let input = child.stdin.take().expect("piped tool input");
        let waiter = std::thread::spawn(move || {
            let _ = child.wait();
        });
        let windows = cx.default_global::<Self>();
        windows.tools.retain(|(_, waiter)| !waiter.is_finished());
        windows.tools.push((input, waiter));
        Ok(())
    }

    fn command() -> io::Result<(Command, Option<tempfile::TempDir>)> {
        #[cfg(termian_embedded_desktop)]
        let (binary, folder) = {
            let folder = tempfile::tempdir()?;
            let path = folder.path().join("termian-remote-desktop.exe");
            std::fs::write(&path, include_bytes!(env!("TERMIAN_REMOTE_DESKTOP_EXE")))?;
            (path, folder)
        };
        #[cfg(not(termian_embedded_desktop))]
        let binary = std::env::current_exe()?.with_file_name(format!("termian-remote-desktop{}", std::env::consts::EXE_SUFFIX));
        #[cfg(termian_embedded_desktop)]
        let folder = Some(folder);
        #[cfg(not(termian_embedded_desktop))]
        let folder = None;
        let mut command = Command::new(&binary);

        command.env("TERMIAN_WINDOW_PALETTE", crate::ui::appearance::window_palette());
        if cfg!(target_os = "macos") {
            command.env("OPENSSL_MODULES", binary.with_file_name("../Frameworks"));
        }
        Ok((command, folder))
    }

    pub(super) fn monitors() -> io::Result<Vec<(String, String)>> {
        let (mut command, _folder) = Self::command()?;
        let output = command.arg("--monitors").output()?;
        serde_json::from_slice::<Result<_, String>>(&output.stdout)?.map_err(io::Error::other)
    }

    fn open(cx: &mut App, request: &DesktopRequest, trust: Option<RdpTrust>, isolated: bool) -> io::Result<(oneshot::Receiver<String>, Option<Destination>)> {
        let windows = cx.default_global::<Self>();
        windows.desktops.retain(|d| d.lock().unwrap().input.is_some());
        windows.next_id += 1;
        let id = windows.next_id;
        let rdp = !isolated && request.profile.protocol == Protocol::Rdp;
        let mut message = zeroize::Zeroizing::new(if isolated {
            serde_json::to_vec(&(request.language, request.profile.protocol))?
        } else {
            serde_json::to_vec(&(id, request))?
        });
        message.push(b'\n');
        let (sender, result) = oneshot::channel();
        let reply = Reply { _waiting: None, vpn: None, trust, sender, errors: Vec::new() };
        if rdp {
            for desktop in &windows.desktops {
                let mut desktop = desktop.lock().unwrap();
                if desktop.rdp && desktop.input.is_some() {
                    desktop.send(id, &message, reply)?;
                    return Ok((result, None));
                }
            }
        }

        let (mut command, folder) = Self::command()?;
        if isolated {
            command.env_remove("no_proxy").env_remove("NO_PROXY");
        }
        let mut child = command.stdout(Stdio::piped()).arg(if isolated { "--vpn-host-stdin" } else { "--host-stdin" }).stdin(Stdio::piped()).spawn()?;
        let desktop = Arc::new(Mutex::new(Desktop {
            rdp,
            input: child.stdin.take(),
            sessions: BTreeMap::new(),
        }));
        let reader = Arc::downgrade(&desktop);
        let events = BufReader::new(child.stdout.take().expect("piped desktop output"));
        std::thread::spawn(move || {
            for line in events.lines().map_while(Result::ok) {
                let Some(desktop) = reader.upgrade() else { break };
                if let Ok((id, event)) = serde_json::from_str::<(u64, DesktopEvent)>(&line) {
                    desktop.lock().unwrap().event(id, event);
                }
            }
            let error = match child.wait() {
                Ok(status) if !status.success() => Some(format!("Remote Desktop: {status}")),
                Err(e) => Some(e.to_string()),
                _ => None,
            };
            if let Some(desktop) = reader.upgrade() {
                let mut desktop = desktop.lock().unwrap();
                desktop.input = None;
                for reply in std::mem::take(&mut desktop.sessions).into_values() {
                    reply.finish(error.clone());
                }
            }
            drop(folder);
        });
        desktop.lock().unwrap().send(id, &message, reply)?;
        let pending = isolated.then(|| Destination::Window(Arc::downgrade(&desktop), id));
        windows.desktops.push(desktop);
        Ok((result, pending))
    }
}

impl crate::Shell {
    pub(crate) fn open_external_desktop(&mut self, id: HostId, window: &mut Window, cx: &mut Context<Self>) {
        self.choose_route(&[id], window, cx, move |sh, route, w, cx| sh.external_via(id, route, w, cx));
    }

    fn external_via(&mut self, id: HostId, route: super::vpn::Route, window: &mut Window, cx: &mut Context<Self>) {
        let Some(host) = self.vault.host(id).cloned() else { return };
        let tunnel = route.tunnel(&host);
        let settings = self.host_editor.as_ref().filter(|e| e.host.id == id).map(|e| &e.desktop);
        let request = settings.unwrap_or(&SessionSettings::for_host(&host)).request(&host, &self.vault);
        let vault = self.vaults.selected();
        let result = request.and_then(|mut request| {
            let p = &request.profile;
            let trust = if p.protocol == Protocol::Rdp && p.entra_id.is_empty() {
                let trust = RdpTrust::new(&self.store, vault, id, &p.host, p.port);
                request.rdp_pin = trust.load()?;
                Some(trust)
            } else {
                None
            };
            let (reply, destination) = Windows::open(cx, &request, trust, tunnel.is_some()).map_err(|error| {
                if error.kind() == io::ErrorKind::NotFound {
                    termian_native::language::text("Remote Desktop is not installed beside Termian.").to_owned()
                } else {
                    error.to_string()
                }
            })?;
            if let (Some(tunnel), Some(destination)) = (tunnel, destination) {
                self.wait_desktop_vpn(id, tunnel, request, destination, cx);
            }
            Ok(reply)
        });
        if result.is_ok() {
            if let Some(editor) = self.host_editor.as_mut().filter(|e| e.host.id == id) {
                editor.desktop.clear_secrets();
            }
        }
        cx.spawn_in(window, async move |this, cx| {
            let error = match result {
                Ok(reply) => match reply.await {
                    Ok(error) => error,
                    Err(_) => return,
                },
                Err(error) => error,
            };
            let _ = this.update_in(cx, |shell, window, cx| {
                if shell.privacy_locked() || shell.vaults.selected() != vault || shell.vault.host(id).is_none() {
                    return;
                }
                if shell.host_editor.is_none() {
                    shell.edit_host(id, window, cx);
                }
                if let Some(editor) = shell.host_editor.as_mut().filter(|e| e.host.id == id) {
                    editor.desktop.message = error;
                } else {
                    shell.vault_error = Some(error);
                }
                cx.notify();
            });
        })
        .detach();
    }
}


use super::dialog::{button, Kind};
use super::pointer::PointerFeedback;
use gpui::{div, prelude::*, px, AnyElement, Context, Div, MouseButton};
use std::io::Read;
use termian_native::{
    language::text as tr,
    profile::{DesktopKey, DesktopShortcut, TabControls, TabInput, TabOutput, Transfer, UsbDevices, UsbRequest},
    tabs::{TabId, TabKind},
    theme,
};

mod controls;

const TOOLBAR: f32 = 48.;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Menu {
    Files,
    Usb,
    Keyboard,
}

pub(crate) struct DesktopTab {
    pub(super) host: HostId,
    input: Option<ChildStdin>,
    connection_log: ConnectionLog,
    connection_scroll: gpui::ScrollHandle,
    _waiting: Option<gpui::Task<()>>,
    pub(crate) focus: gpui::FocusHandle,
    frame: Option<(usize, usize, Arc<gpui::RenderImage>)>,
    certificate: Option<[u8; 32]>,
    trust: Option<RdpTrust>,
    ended: bool,
    rdp: bool,
    active: bool,
    direct: bool,
    size: Option<(u16, u16)>,
    frame_bounds: gpui::Bounds<gpui::Pixels>,
    menu: Option<Menu>,
    buttons: u8,
    controls: TabControls,
    usb: Option<UsbDevices>,
    keys: Vec<DesktopKey>,
    _observers: [gpui::Subscription; 3],
}

fn area(w: &Window, fullscreen: bool, assistant: f32) -> (f32, f32) {
    let size = w.viewport_size();
    let width = f32::from(size.width);
    let height = f32::from(size.height) - TOOLBAR;
    if fullscreen {
        (width, height.max(1.))
    } else {
        (
            (width - assistant - theme::RAIL).max(1.),
            (height - theme::HEADER).max(1.),
        )
    }
}

fn resolution(size: (f32, f32)) -> (u16, u16) {
    (size.0.clamp(320., 4096.) as u16 & !1, size.1.clamp(200., 2160.) as u16)
}

#[cfg(target_os = "macos")]
#[allow(unexpected_cfgs)]
fn mac_key(window: &Window, down: bool) -> Option<(&'static str, bool)> {
    use objc::{msg_send, runtime::Object, sel, sel_impl};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    const ANSI: [&str; 51] = [
        "a", "s", "d", "f", "h", "g", "z", "x", "c", "v", "", "b", "q", "w", "e", "r",
        "y", "t", "1", "2", "3", "4", "6", "5", "=", "9", "7", "-", "8", "0", "]", "o",
        "u", "[", "i", "p", "Enter", "l", "j", "'", "k", ";", "\\", ",", "/", "n", "m", ".",
        "Tab", "Space", "`",
    ];
    let RawWindowHandle::AppKit(handle) = HasWindowHandle::window_handle(window).ok()?.as_raw() else {
        return None;
    };
    unsafe {
        let view = handle.ns_view.as_ptr() as *mut Object;
        let win: *mut Object = msg_send![view, window];
        if win.is_null() {
            return None;
        }
        let event: *mut Object = msg_send![win, currentEvent];
        if event.is_null() {
            return None;
        }
        let target: *mut Object = msg_send![event, window];
        let kind: usize = msg_send![event, type];
        if target != win || kind != if down { 10 } else { 11 } {
            return None;
        }
        let code: u16 = msg_send![event, keyCode];
        let flags: usize = msg_send![event, modifierFlags];
        let key = *ANSI.get(usize::from(code))?;
        (!key.is_empty()).then_some((key, flags & (1 << 17) != 0))
    }
}

impl DesktopTab {
    pub(super) fn connected(&self, id: HostId) -> bool {
        self.host == id && !self.ended && self.frame.is_some()
    }

    fn progress(&mut self, step: ConnectionStep) {
        self.connection_log.push(step);
        self.connection_scroll.scroll_to_bottom();
    }

    fn finish(&mut self, message: &str) {
        self.ended = true;
        self.connection_log.finish(message);
        self.connection_scroll.scroll_to_bottom();
        self.frame = None;
        self.certificate = None;
    }

    fn send(&mut self, event: TabInput) {
        if let Some(input) = &mut self.input {
            if let Ok(line) = serde_json::to_string(&event) {
                let _ = writeln!(input, "{line}");
            }
        }
    }

    fn set_menu(&mut self, menu: Option<Menu>) {
        if self.menu == menu {
            return;
        }
        if self.menu == Some(Menu::Keyboard) || menu == Some(Menu::Keyboard) {
            self.send(TabInput::Keyboard(menu == Some(Menu::Keyboard)));
        }
        if menu == Some(Menu::Usb) {
            self.request_usb(UsbRequest::Refresh);
        }
        self.menu = menu;
    }

    fn request_usb(&mut self, request: UsbRequest) {
        self.usb = None;
        self.send(TabInput::Usb(request));
    }

    fn key(&mut self, k: &gpui::Keystroke, down: bool, held: bool, window: &mut Window) {
        let m = k.modifiers;
        if m.control && m.alt && !m.shift && !m.platform && k.key == "enter" {
            if down && !held {
                self.fullscreen(window);
            }
            return;
        }
        if self.menu.is_some() && k.key == "escape" {
            if down {
                self.set_menu(None);
            }
            return;
        }
        if !self.active {
            return;
        }
        #[cfg(target_os = "macos")]
        let physical = mac_key(window, down);
        #[cfg(not(target_os = "macos"))]
        let physical: Option<(&str, bool)> = None;
        let shift = physical.map_or(m.shift, |(_, shift)| shift);
        if down && (m.control || m.platform) && !shift && !m.alt {
            let name = physical.filter(|_| self.direct).map_or(k.key.as_str(), |(name, _)| name);
            let shortcut = match name {
                "c" => Some(DesktopShortcut::Copy),
                "v" => Some(DesktopShortcut::Paste),
                "x" => Some(DesktopShortcut::Cut),
                _ => None,
            };
            if let Some(shortcut) = shortcut {
                if !held {
                    self.send(TabInput::Shortcut(shortcut));
                }
                return;
            }
        }
        self.send(TabInput::Key {
            name: k.key.clone(),
            physical: physical.map(|(key, _)| key.to_owned()),
            text: if down && !self.direct { k.key_char.clone() } else { None },
            down,
            ctrl: m.control,
            shift,
            alt: m.alt,
            platform: m.platform,
        });
    }

    fn fullscreen(&mut self, window: &mut Window) {
        self.set_menu(None);
        self.send(TabInput::Active(false));
        self.active = false;
        window.focus(&self.focus);
        window.toggle_fullscreen();
    }
}

impl crate::Shell {
    pub(crate) fn update_desktop_focus(&mut self, window: &mut Window, _: &mut Context<Self>) {
        let current = self.tabs.active().id;
        let active = window.is_window_active() && !self.privacy_locked();
        for (&tab, d) in &mut self.desktops {
            let focused = active && tab == current && d.focus.is_focused(window) && d.frame.is_some();
            if focused != d.active {
                d.active = focused;
                if !focused {
                    d.buttons = 0;
                }
                d.send(TabInput::Active(focused));
            }
        }
    }

    pub(crate) fn desktop_fullscreen(&self, window: &Window) -> bool {
        window.is_fullscreen()
            && self
                .desktops
                .get(&self.tabs.active().id)
                .is_some_and(|d| d.frame.is_some())
    }
    fn wait_desktop_vpn(&mut self, id: HostId, tunnel: uuid::Uuid, mut request: DesktopRequest, destination: Destination, cx: &mut Context<Self>) {
        let saved = self.vault.host(id).cloned();
        let vault = self.vaults.selected();
        let owner = destination.clone();
        let task = cx.spawn(async move |this, cx| {
            let result = vpn::acquire_logged(tunnel, |step| {
                let _ = this.update(cx, |sh, cx| match &destination {
                    Destination::Tab(tab) => {
                        if let Some(d) = sh.desktops.get_mut(tab) {
                            d.progress(step);
                            cx.notify();
                        }
                    }
                    Destination::Window(weak, _) => {
                        if let Some(window) = weak.upgrade() {
                            let _ = window.lock().unwrap().update(WindowInput::Log(step));
                        }
                    }
                });
            }).await;
            let _ = this.update(cx, |sh, cx| {
                let result = result.and_then(|mut lease| {
                    if sh.main_window.is_none() || sh.privacy_locked() || sh.vaults.selected() != vault || sh.vault.host(id) != saved.as_ref() {
                        return Err(tr("Disconnected").to_owned());
                    }
                    lease.desktop(&mut request.profile).map_err(|e| e.to_string())?;
                    Ok(lease)
                });
                match destination {
                    Destination::Tab(tab) => match result {
                        Ok(lease) => sh.start_desktop_tab(tab, request, Some(lease), cx),
                        Err(error) => {
                            if let Some(d) = sh.desktops.get_mut(&tab) {
                                d.finish(&error);
                                cx.notify();
                            }
                        }
                    },
                    Destination::Window(weak, id) => {
                        let Some(desktop) = weak.upgrade() else { return };
                        let mut desktop = desktop.lock().unwrap();
                        let Some(reply) = desktop.sessions.get_mut(&id) else { return };
                        let event = match result {
                            Ok(lease) => {
                                reply.vpn = Some(lease);
                                WindowInput::Connect(id, Box::new(request))
                            }
                            Err(error) => WindowInput::Failed(error),
                        };
                        if desktop.update(event).is_err() {
                            desktop.input = None;
                        }
                    }
                }
            });
        });
        match owner {
            Destination::Tab(tab) => {
                if let Some(d) = self.desktops.get_mut(&tab) {
                    d._waiting = Some(task);
                }
            }
            Destination::Window(weak, id) => {
                if let Some(window) = weak.upgrade() {
                    if let Some(reply) = window.lock().unwrap().sessions.get_mut(&id) {
                        reply._waiting = Some(task);
                    }
                }
            }
        }
    }

    pub(crate) fn open_desktop_tab(&mut self, host: Host, w: &mut Window, cx: &mut Context<Self>) {
        let id = host.id;
        let result = (|| -> anyhow::Result<_> {
            let settings = self
                .host_editor
                .as_ref()
                .filter(|e| e.host.id == id)
                .map(|e| &e.desktop);
            let mut request = settings
                .unwrap_or(&SessionSettings::for_host(&host))
                .request(&host, &self.vault)
                .map_err(anyhow::Error::msg)?;
            let p = &mut request.profile;
            let trust = if p.protocol == Protocol::Rdp && p.entra_id.is_empty() {
                let t = RdpTrust::new(&self.store, self.vaults.selected(), id, &p.host, p.port);
                request.rdp_pin = t.load().map_err(anyhow::Error::msg)?;
                Some(t)
            } else {
                None
            };
            let rdp = p.protocol == Protocol::Rdp;
            let size = p
                .dynamic_resolution()
                .then(|| resolution(area(w, w.is_fullscreen(), 0.)));
            if let Some(size) = size {
                (p.width, p.height) = size;
            }
            Ok((request, trust, rdp, size))
        })();
        let (request, trust, rdp, size) = match result {
            Ok(parts) => parts,
            Err(e) => {
                if let Some(editor) = &mut self.host_editor {
                    editor.desktop.message = e.to_string()
                } else {
                    self.vault_error = Some(e.to_string())
                }
                cx.notify();
                return;
            }
        };
        let tab = self.tabs.open(TabKind::Desktop(format!(
            "{} · {}",
            host.display_label(),
            host.settings.desktop.as_ref().unwrap().name()
        )));
        let focus = cx.focus_handle();
        w.focus(&focus);
        let observers = [
            cx.on_focus(&focus, w, Self::update_desktop_focus),
            cx.on_blur(&focus, w, Self::update_desktop_focus),
            cx.observe_window_activation(w, Self::update_desktop_focus),
        ];
        self.desktops.insert(
            tab,
            DesktopTab {
                host: id,
                focus,
                input: None,
                connection_log: ConnectionLog::new(host.settings.vpn.is_some()),
                connection_scroll: gpui::ScrollHandle::new(),
                _waiting: None,
                trust,
                frame: None,
                certificate: None,
                ended: false,
                rdp,
                size,
                active: false,
                direct: rdp,
                frame_bounds: Default::default(),
                menu: None,
                buttons: 0,
                controls: TabControls::default(),
                usb: None,
                keys: Vec::new(),
                _observers: observers,
            },
        );
        self.host_editor = None;
        if let Some(tunnel) = host.settings.vpn {
            self.wait_desktop_vpn(id, tunnel, request, Destination::Tab(tab), cx);
            cx.notify();
        } else {
            self.start_desktop_tab(tab, request, None, cx);
        }
    }

    fn start_desktop_tab(&mut self, tab: TabId, request: DesktopRequest, vpn: Option<Lease>, cx: &mut Context<Self>) {
        let Some(d) = self.desktops.get_mut(&tab) else { return };
        d.connection_log.status = tr("Connecting…").into();
        let result = (|| -> io::Result<_> {
            let (mut cmd, folder) = Windows::command()?;
            if vpn.is_some() {
                cmd.env_remove("no_proxy").env_remove("NO_PROXY");
            }
            let mut child = cmd
                .arg(if vpn.is_some() { "--vpn-tab-stdin" } else { "--tab-stdin" })
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()?;
            let mut input = child.stdin.take().unwrap();
            let mut line = zeroize::Zeroizing::new(serde_json::to_vec(&(d.host, request))?);
            line.push(b'\n');
            input.write_all(&line)?;
            d.input = Some(input);
            Ok((child, folder))
        })();
        let (mut child, folder) = match result {
            Ok(parts) => parts,
            Err(error) => {
                d.finish(&error.to_string());
                cx.notify();
                return;
            }
        };
        let mut reader = BufReader::new(child.stdout.take().unwrap());
        let (mut tx, mut rx) = futures::channel::mpsc::channel(1);
        std::thread::spawn(move || {
            use futures::SinkExt;
            let _folder = folder;
            loop {
                let mut line = String::new();
                if !matches!(reader.read_line(&mut line),Ok(n) if n>0) {
                    break;
                }
                let Ok(mut event) = serde_json::from_str::<TabOutput>(&line) else {
                    break;
                };
                let mut data = Vec::new();
                if let TabOutput::Image(w, h) = event {
                    if !(1..=16_777_216).contains(&w.saturating_mul(h)) {
                        break;
                    }
                    data.resize(w * h * 4, 0);
                    if reader.read_exact(&mut data).is_err() {
                        break;
                    }
                }
                if let TabOutput::Closed(message) = &mut event {
                    if message != "Disconnected" && message != tr("Disconnected") {
                        if let Some(status) = vpn.as_ref().and_then(Lease::desktop_status) {
                            message.push('\n');
                            message.push_str(&status);
                        }
                    }
                }
                let done = matches!(event, TabOutput::Closed(_));
                if futures::executor::block_on(tx.send((event, data))).is_err() || done {
                    break;
                }
            }
            drop(tx);
            drop(reader);
            let _ = child.wait();
        });
        cx.spawn(async move |this, cx| {
            use futures::StreamExt;
            while let Some((event, data)) = rx.next().await {
                if this
                    .update(cx, |sh, cx| {
                        let Some(d) = sh.desktops.get_mut(&tab) else {
                            return false;
                        };
                        match event {
                            TabOutput::Progress(step) => d.progress(step),
                            TabOutput::Controls(controls) => d.controls = controls,
                            TabOutput::Usb(devices) => d.usb = Some(devices),
                            TabOutput::Keyboard(keys) => d.keys = keys,
                            TabOutput::Certificate(pin) => d.certificate = Some(pin),
                            TabOutput::Closed(s) => d.finish(&s),
                            TabOutput::Image(w, h) => {
                                if let Some(img) = image::RgbaImage::from_raw(w as u32, h as u32, data) {
                                    d.frame =
                                        Some((w, h, Arc::new(gpui::RenderImage::new([image::Frame::new(img)]))));
                                }
                            }
                        }
                        cx.notify();
                        true
                    })
                    .ok()
                    != Some(true)
                {
                    return;
                }
            }
            let _ = this.update(cx, |sh, cx| {
                if let Some(d) = sh.desktops.get_mut(&tab) {
                    if !d.ended {
                        d.finish(tr("Remote desktop connection closed"));
                        cx.notify()
                    }
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn render_desktop(&mut self, w: &Window, cx: &mut Context<Self>) -> AnyElement {
        let tab = self.tabs.active().id;
        let fullscreen = self.desktop_fullscreen(w);
        let (aw, ah) = area(w, fullscreen, self.assistant_panel_width(w, cx));
        let Some(d) = self.desktops.get_mut(&tab) else {
            return div().into_any_element();
        };
        let root = div()
            .id("desktop-tab")
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .font_family(theme::UI_FONT)
            .text_size(px(14.))
            .text_color(rgb(theme::TEXT))
            .track_focus(&d.focus);
        if d.frame.is_none() {
            let root = root
                .gap_3()
                .px_3()
                .on_key_down(cx.listener(move |sh, e: &gpui::KeyDownEvent, _, cx| {
                    if e.keystroke.key == "escape" {
                        sh.close_terminal_tab(tab, cx);
                        cx.stop_propagation();
                    }
                }));
            let status = if d.certificate.is_some() { tr("RDP certificate") } else { &d.connection_log.status };
            let root = root
                .child(div().flex_none().text_lg().when(d.ended, |s| s.text_color(rgb(theme::ERROR))).child(status.to_owned()))
                .child(
                    div().id("desktop-connection-log").w_full().max_w(px(680.)).min_h_0().max_h(px(320.))
                        .overflow_y_scroll().track_scroll(&d.connection_scroll).p_4().rounded(px(14.)).bg(rgb(theme::SURFACE))
                        .flex().flex_col().gap_1().text_sm().text_color(rgb(theme::TEXT_MUTED))
                        .children(d.connection_log.lines.iter().map(|line| div().flex_none().child(line.clone()))),
                );
            if let Some(pin) = d.certificate {
                return root
                    .child(tr("Verify the RDP certificate fingerprint before connecting."))
                    .child(pin.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(":"))
                    .children(
                        [
                            ("Reject", false, false),
                            ("Trust once", true, false),
                            ("Trust and save", true, true),
                        ]
                        .map(|(label, yes, save)| {
                            button(label, tr(label), Kind::Regular, false).on_click(cx.listener(
                                move |sh, _, w, cx| {
                                    if let Some(d) = sh.desktops.get_mut(&tab) {
                                        if save {
                                            if let Some(t) = &d.trust {
                                                if let Err(e) = t.remember(pin) {
                                                    d.connection_log.lines.push(e);
                                                    d.connection_scroll.scroll_to_bottom();
                                                    cx.notify();
                                                    return;
                                                }
                                            }
                                        }
                                        d.send(TabInput::Trust(yes));
                                        d.certificate = None;
                                        w.focus(&d.focus);
                                        cx.notify()
                                    }
                                },
                            ))
                        }),
                    )
                    .into_any_element();
            }
            return root.into_any_element();
        }
        let (width, height, img) = d.frame.as_ref().unwrap();
        let image_size = img.size(0);
        let (width, height) = (*width as f32, *height as f32);
        let pos = move |d: &DesktopTab, p: gpui::Point<gpui::Pixels>| {
            let b = d.frame_bounds;
            (
                (((p.x - b.left()) / b.size.width) * width).clamp(0., width - 1.) as u16,
                (((p.y - b.top()) / b.size.height) * height).clamp(0., height - 1.) as u16,
            )
        };
        let shell = cx.weak_entity();
        let img = img.clone();
        let image = gpui::canvas(
            move |bounds, _, cx| {
                let frame = gpui::ObjectFit::Contain.get_bounds(bounds, image_size);
                let _ = shell.update(cx, |sh, _| {
                    let Some(d) = sh.desktops.get_mut(&tab) else { return };
                    d.frame_bounds = frame;
                    let target = resolution((bounds.size.width.into(), bounds.size.height.into()));
                    if d.size.is_some_and(|s| s != target) {
                        d.size = Some(target);
                        d.send(TabInput::Resize(target.0, target.1));
                    }
                });
                frame
            },
            move |_, frame, window, _| {
                let _ = window.paint_image(frame, Default::default(), img, 0, false);
            },
        );
        let mut screen = div()
            .id("frame")
            .relative()
            .w_full()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .child(image.absolute().inset_0())
            .on_mouse_move(cx.listener(move |sh, e: &gpui::MouseMoveEvent, _, _| {
                if let Some(d) = sh.desktops.get_mut(&tab) {
                    if d.buttons != 0 || d.frame_bounds.contains(&e.position) {
                        let (x, y) = pos(d, e.position);
                        d.send(TabInput::Pointer(x, y, 0, false, 0));
                    }
                }
            }))
            .on_scroll_wheel(cx.listener(move |sh, e: &gpui::ScrollWheelEvent, _, _| {
                if let Some(d) = sh.desktops.get_mut(&tab) {
                    if !d.frame_bounds.contains(&e.position) {
                        return;
                    }
                    let (x, y) = pos(d, e.position);
                    let delta = e.delta.pixel_delta(px(16.)).y;
                    if delta != px(0.) {
                        d.send(TabInput::Pointer(
                            x,
                            y,
                            0,
                            false,
                            if delta > px(0.) { 120 } else { -120 },
                        ));
                    }
                }
            }));
        for (mouse, code) in [
            (MouseButton::Left, 1),
            (MouseButton::Middle, 2),
            (MouseButton::Right, 4),
        ] {
            let release = move |sh: &mut Self, e: &gpui::MouseUpEvent, _: &mut Window, _: &mut Context<Self>| {
                if let Some(d) = sh.desktops.get_mut(&tab).filter(|d| d.buttons & code != 0) {
                    d.buttons &= !code;
                    let (x, y) = pos(d, e.position);
                    d.send(TabInput::Pointer(x, y, code, false, 0));
                }
            };
            screen = screen
                .on_mouse_down(
                    mouse,
                    cx.listener(move |sh, e: &gpui::MouseDownEvent, w, _| {
                        if let Some(d) = sh.desktops.get_mut(&tab) {
                            if !d.frame_bounds.contains(&e.position) {
                                return;
                            }
                            w.focus(&d.focus);
                            d.buttons |= code;
                            let (x, y) = pos(d, e.position);
                            d.send(TabInput::Pointer(x, y, code, true, 0))
                        }
                    }),
                )
                .on_mouse_up(mouse, cx.listener(release))
                .on_mouse_up_out(mouse, cx.listener(release));
        }
        let panel = d.menu.map(|menu| d.menu_layer(tab, menu, aw, ah, cx));
        root.bg(rgb(0))
            .key_context("RemoteDesktop raw_control")
            .child(d.toolbar(tab, aw, fullscreen, cx))
            .child(screen)
            .children(panel)
            .on_modifiers_changed(cx.listener(move |sh, e: &gpui::ModifiersChangedEvent, _, _| {
                if let Some(d) = sh.desktops.get_mut(&tab).filter(|d| d.active) {
                    let m = e.modifiers;
                    d.send(TabInput::Modifiers(m.control, m.shift, m.alt));
                }
            }))
            .on_key_down(cx.listener(move |sh, e: &gpui::KeyDownEvent, w, cx| {
                if let Some(d) = sh.desktops.get_mut(&tab) {
                    d.key(&e.keystroke, true, e.is_held, w);
                }
                cx.stop_propagation();
                cx.notify();
            }))
            .on_key_up(cx.listener(move |sh, e: &gpui::KeyUpEvent, w, cx| {
                if let Some(d) = sh.desktops.get_mut(&tab) {
                    d.key(&e.keystroke, false, false, w);
                }
                cx.stop_propagation();
            }))
            .into_any_element()
    }
}
