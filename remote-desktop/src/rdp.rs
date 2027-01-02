#[cfg_attr(target_os = "android", path = "rdp/remote_app.rs")]
mod remote_app;
#[cfg(not(target_os = "android"))]
pub mod usb;

use crate::{
    clipboard::Content,
    monitors::{Layout, Monitor},
    profile::{AudioMode, GatewayMode, Profile},
    viewer::{Input, Output, PasteQueue, Patch, Transfer},
};
use anyhow::{bail, ensure, Context, Result};
use crate::egui::{Color32, ColorImage, TouchPhase};
use std::{
    collections::VecDeque,
    ffi::{c_char, c_int, c_void, CStr, CString},
    io::{Read, Seek, SeekFrom},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};
use tokio::sync::mpsc::{error::TryRecvError, Receiver};
use tokio_rustls::rustls::{
    client::{danger::ServerCertVerifier, WebPkiServerVerifier},
    pki_types::{pem::PemObject, CertificateDer, ServerName, UnixTime},
};
use zeroize::{Zeroize, Zeroizing};

#[repr(C)]
struct Options {
    host: *const c_char,
    user: *const c_char,
    domain: *const c_char,
    password: *const c_char,
    gateway: *const c_char,
    gateway_user: *const c_char,
    gateway_domain: *const c_char,
    gateway_password: *const c_char,
    drive: *const c_char,
    program: *const c_char,
    arguments: *const c_char,
    directory: *const c_char,
    reader: *const c_char,
    container: *const c_char,
    provider: *const c_char,
    monitors: *const Monitor,
    count: u32,
    width: u32,
    height: u32,
    port: u32,
    gateway_port: u32,
    relay_port: u32,
    relay_token: *const c_char,
    detect: bool,
    audio: u8,
    clipboard: bool,
    relative: bool,
    aad: bool,
    dynamic: bool,
}

struct Callbacks {
    out: Output,
    profile: Profile,
    app: Option<Mutex<remote_app::Canvas>>,
    received: AtomicBool,
    error: Mutex<Option<String>>,
    started: std::time::Instant,
    trace: Mutex<VecDeque<(String, String)>>,
    files: Mutex<Vec<std::fs::File>>,
}

unsafe extern "C" {
    fn term_new(output: *const c_void) -> *mut c_void;
    fn term_connect(session: *mut c_void, options: *const Options) -> c_int;
    fn term_logon_failed(session: *mut c_void) -> c_int;
    fn term_error(session: *mut c_void, code: *mut u32, name: *mut *const c_char) -> *const c_char;
    fn term_close(session: *mut c_void);
    fn term_step(session: *mut c_void) -> c_int;
    fn term_resize(session: *mut c_void, width: u32, height: u32);
    fn term_key(session: *mut c_void, code: u16, down: c_int, unicode: c_int) -> c_int;
    fn term_pointer(
        session: *mut c_void,
        x: u16,
        y: u16,
        button: u8,
        down: c_int,
        wheel: i16,
    ) -> c_int;
    fn term_relative(session: *mut c_void, x: i16, y: i16) -> c_int;
    fn term_touch(session: *mut c_void, id: i32, phase: u32, x: u16, y: u16) -> c_int;
    fn term_paste_file(session: *mut c_void);
    fn term_share_folder(session: *mut c_void, path: *const c_char) -> c_int;
    fn term_stop_sharing(session: *mut c_void, revoke: c_int);
    fn term_upload(session: *mut c_void, files: *const FileInfo, count: u32, paste: c_int) -> c_int;
    fn term_paste(session: *mut c_void, image: c_int, data: *const u8, length: u32) -> c_int;
}

struct Session(*mut c_void);

impl Drop for Session {
    fn drop(&mut self) {
        unsafe { term_close(self.0) };
    }
}

impl Callbacks {
    fn verify(&self, pem: &[u8], host: &str, port: u16, direct: bool) -> Result<()> {
        let p = &self.profile;
        let host = host.trim_matches(['[', ']']);
        if direct {
            ensure!(
                port == p.port && host.eq_ignore_ascii_case(p.host.trim_matches(['[', ']'])),
                "Unexpected RDP certificate endpoint"
            );
        }
        let name = ServerName::try_from(host)?;
        let mut chain = CertificateDer::pem_slice_iter(pem);
        let leaf = chain.next().context("Missing server certificate")??;
        let intermediates = chain.collect::<Result<Vec<_>, _>>()?;
        let roots = crate::tls::roots();
        let verifier = WebPkiServerVerifier::builder_with_provider(
            Arc::new(roots),
            Arc::new(crate::tls::provider()),
        )
        .build()?;
        if let Err(error) =
            verifier.verify_server_cert(&leaf, &intermediates, &name, &[], UnixTime::now())
        {
            let endpoint = if host.contains(':') {
                format!("[{host}]:{port}")
            } else {
                format!("{host}:{port}")
            };
            if !direct
                || !p.entra_id.is_empty()
                || !self
                    .out
                    .verify_rdp_certificate(&leaf, &endpoint, &error.to_string())
            {
                return Err(error.into());
            }
        }
        Ok(())
    }

    fn failure(&self, session: &Session) -> anyhow::Error {
        let p = &self.profile;
        let mut code = 0;
        let mut name = std::ptr::null();
        let reason = unsafe { term_error(session.0, &mut code, &mut name) };
        let trace = self.trace.lock().unwrap();
        let name = (!name.is_null()).then(|| unsafe { CStr::from_ptr(name) }.to_string_lossy());
        let message = if let Some(message) = self.error.lock().unwrap().take() {
            message
        } else if !p.card && p.entra_id.is_empty() && unsafe { term_logon_failed(session.0) } != 0 {
            let message = if p.domain.is_empty() && !p.user.contains('@') {
                r"Windows rejected the sign-in (0xc000006d). Enter the full DOMAIN\user name shown in Remote Desktop Connection and check the password."
            } else {
                "Windows rejected the sign-in (0xc000006d). Check the username, domain and password. For a local account, use the remote computer name as the domain."
            };
            crate::language::text(message).to_owned()
        } else if let (Some("ERRCONNECT_CONNECT_FAILED"), Some((_, stage))) = (name.as_deref(), trace.back()) {
            stage.clone()
        } else if !reason.is_null() {
            unsafe { CStr::from_ptr(reason) }.to_string_lossy().into_owned()
        } else {
            "RDP session ended before the next frame".into()
        };
        let mut details = vec![message];
        if let Some(name) = name {
            details.push(format!("{name} (0x{code:08X})"));
        }
        let route = if p.vpn_relay.is_some() { "VPN" } else { crate::language::text("Direct connection") };
        let gateway = if p.gateway_mode == GatewayMode::Disabled { "" } else { " · RD Gateway" };
        details.push(format!("{route}{gateway} · RDP :{} · {} ms", p.port, self.started.elapsed().as_millis()));
        details.extend(trace.iter().map(|(line, _)| line.clone()));
        anyhow::anyhow!(details.join("\n"))
    }
}

#[no_mangle]
unsafe extern "C" fn term_stage(output: &Callbacks, stage: *const c_char, socket_error: c_int) {
    if stage.is_null() || output.received.load(Ordering::Relaxed) {
        return;
    }
    let stage = CStr::from_ptr(stage).to_string_lossy();
    let stage = stage.trim_start_matches("CONNECTION_STATE_");
    let detail = match stage {
        "TCP failed" if socket_error > 0 => format!("TCP: {}", std::io::Error::from_raw_os_error(socket_error)),
        "TCP" if output.profile.vpn_relay.is_some() => "TCP → VPN relay".into(),
        "TCP OK" if output.profile.vpn_relay.is_some() => "TCP OK → HTTP CONNECT".into(),
        "TCP OK" if output.profile.gateway_mode != GatewayMode::Disabled => "TCP OK → RD Gateway / RDP".into(),
        "TCP OK" => "TCP OK → X.224".into(),
        "TLS OK" if output.profile.entra_id.is_empty() => "TLS OK → NLA / CredSSP".into(),
        "TLS OK" => "TLS OK → AAD".into(),
        _ => stage.to_owned(),
    };
    let mut trace = output.trace.lock().unwrap();
    if trace.len() == 12 {
        trace.pop_front();
    }
    let ms = output.started.elapsed().as_millis();
    let status = match stage {
        "TCP" if output.profile.vpn_relay.is_some() => "Connecting to the VPN relay…",
        "TCP" if output.profile.gateway_mode != GatewayMode::Disabled => "Connecting to the Remote Desktop Gateway…",
        "TCP" => "Opening a TCP connection to the server…",
        "TCP OK" if output.profile.vpn_relay.is_some() => "Connecting to the server through VPN…",
        "TCP failed" | "TCP timeout" | "DNS" | "TLS failed" => "Connection failed",
        "TLS" => "Negotiating TLS…",
        "TLS certificate" | "Gateway / TLS certificate" => "Checking the server certificate…",
        "TLS OK" | "NLA" | "AAD" => "Verifying sign-in credentials…",
        "ACTIVE" => "Waiting for the first screen update…",
        "NEGO" | "TCP OK" => "Negotiating RDP settings…",
        _ => "Starting the remote desktop session…",
    };
    let line = format!("+{ms} ms  {detail}  {}", crate::language::text(status));
    trace.push_back((line.clone(), detail));
    drop(trace);
    output.out.progress(status, line);
}

#[no_mangle]
unsafe extern "C" fn term_verify(
    output: &Callbacks,
    data: *const u8,
    len: usize,
    host: *const c_char,
    port: u16,
    direct: c_int,
) -> c_int {
    let result = CStr::from_ptr(host)
        .to_str()
        .context("Invalid server name")
        .and_then(|host| {
            output.verify(
                std::slice::from_raw_parts(data, len),
                host,
                port,
                direct != 0,
            )
        });
    if let Err(error) = result {
        *output.error.lock().unwrap() = Some(error.to_string());
        return 0;
    }
    1
}

#[no_mangle]
unsafe extern "C" fn term_token(
    output: &Callbacks,
    scope: *const c_char,
    key: *const c_char,
) -> *mut c_char {
    let result = (|| -> Result<CString> {
        let status = "Waiting for browser sign-in";
        output.out.progress(status, format!("AAD  {}", crate::language::text(status)));
        let p = &output.profile;
        let token = tokio::runtime::Handle::current().block_on(crate::entra::sign_in(
            #[cfg(target_os = "android")]
            &output.out,
            &p.entra_id,
            &p.host,
            p.port,
            CStr::from_ptr(scope).to_str()?,
            CStr::from_ptr(key).to_str()?,
        ))?;
        Ok(CString::new(token.as_bytes())?)
    })();
    match result {
        Ok(value) => value.into_raw(),
        Err(e) => {
            *output.error.lock().unwrap() = Some(e.to_string());
            std::ptr::null_mut()
        }
    }
}

#[no_mangle]
unsafe extern "C" fn term_free_token(value: *mut c_char) {
    CString::from_raw(value).into_bytes().zeroize();
}

#[no_mangle]
extern "C" fn term_keyboard_indicators(output: &Callbacks, caps: c_int, num: c_int) {
    output.out.keyboard_indicators(caps != 0, num != 0);
}

#[repr(C)]
struct Rect {
    left: u16,
    top: u16,
    right: u16,
    bottom: u16,
}

#[no_mangle]
unsafe extern "C" fn term_frame(
    output: &Callbacks,
    data: *const u8,
    w: u32,
    h: u32,
    stride: u32,
    rects: *const Rect,
    count: u32,
) -> c_int {
    if output.app.is_none() && output.out.frame_pending() {
        return 0;
    }
    let size = [w as usize, h as usize];
    if let Some(app) = &output.app {
        let mut pixels = Vec::with_capacity(size[0] * size[1]);
        for y in 0..size[1] {
            let row = std::slice::from_raw_parts(data.add(y * stride as usize), size[0] * 4);
            pixels.extend(row.chunks_exact(4).map(|p| Color32::from_rgb(p[2], p[1], p[0])));
        }
        app.lock().unwrap().desktop(ColorImage { size, pixels });
    } else {
        let mut patches = Vec::with_capacity(count as usize);
        for rect in std::slice::from_raw_parts(rects, count as usize) {
            let [x, y, right, bottom] = [rect.left, rect.top, rect.right, rect.bottom].map(usize::from);
            if right > size[0] || bottom > size[1] || x >= right || y >= bottom {
                return 0;
            }
            let width = right - x;
            let height = bottom - y;
            let start = data.add(y * stride as usize + x * 4);
            let mut bytes = Vec::with_capacity(width * height * 4);
            if width * 4 == stride as usize {
                bytes.extend_from_slice(std::slice::from_raw_parts(start, width * height * 4));
            } else {
                for row in 0..height {
                    let src = start.add(row * stride as usize);
                    bytes.extend_from_slice(std::slice::from_raw_parts(src, width * 4));
                }
            }
            patches.push(Patch { pos: [x, y], size: [width, height], bytes });
        }
        output.out.patches(size, patches);
    }
    output.received.store(true, Ordering::Relaxed);
    1
}

#[no_mangle]
extern "C" fn term_file_state(output: &Callbacks, state: c_int) {
    if state != 1 {
        output.files.lock().unwrap().clear();
    }
    output.out.transfer(match state {
        0 => Transfer::Idle,
        1 => Transfer::Ready,
        _ => Transfer::Failed,
    });
}

#[no_mangle]
unsafe extern "C" fn term_file_read(
    output: &Callbacks,
    index: u32,
    offset: u64,
    data: *mut u8,
    count: u32,
) -> c_int {
    let mut files = output.files.lock().unwrap();
    let Some(file) = files.get_mut(index as usize) else { return 0 };
    let bytes = std::slice::from_raw_parts_mut(data, count as usize);
    file.seek(SeekFrom::Start(offset)).and_then(|_| file.read_exact(bytes)).is_ok().into()
}

#[repr(C)]
struct FileInfo {
    size: u64,
    name: [u16; 256],
}

fn upload(session: &Session, output: &Callbacks, paths: &[std::path::PathBuf], paste: bool) -> Result<()> {
    ensure!(!paths.is_empty() && paths.len() <= 128, "Invalid file count");
    let mut files = Vec::with_capacity(paths.len());
    let mut info = Vec::with_capacity(paths.len());
    for path in paths {
        let name = path.file_name().and_then(|n| n.to_str()).context("Invalid filename")?;
        ensure!(!name.contains(['\\', ':', '*', '?', '"', '<', '>', '|']), "Invalid Windows filename");
        let name: Vec<_> = name.encode_utf16().collect();
        ensure!(name.len() <= 255 && path.is_file(), "Select a regular file");
        if paste {
            ensure!(path.is_absolute() && !path.is_symlink(), "Select a regular file");
        }
        let file = std::fs::File::open(path)?;
        let metadata = file.metadata()?;
        ensure!(metadata.is_file(), "Select a regular file");
        let mut item = FileInfo { size: metadata.len(), name: [0; 256] };
        item.name[..name.len()].copy_from_slice(&name);
        info.push(item);
        files.push(file);
    }
    unsafe { term_stop_sharing(session.0, 0) };
    *output.files.lock().unwrap() = files;
    output.out.transfer(Transfer::Waiting);
    match unsafe { term_upload(session.0, info.as_ptr(), info.len() as u32, paste.into()) } {
        1 => (),
        -1 => {
            output.files.lock().unwrap().clear();
            output.out.transfer(Transfer::Unavailable);
        }
        _ => term_file_state(output, -1),
    }
    Ok(())
}

#[no_mangle]
extern "C" fn term_clipboard_active(output: &Callbacks) -> c_int {
    (output.profile.clipboard && output.out.clipboard_active()).into()
}

#[no_mangle]
extern "C" fn term_clipboard_failed(output: &Callbacks) {
    output.out.clipboard_failed();
}

#[no_mangle]
unsafe extern "C" fn term_clipboard(output: &Callbacks, image: c_int, data: *const u8, len: usize) {
    if term_clipboard_active(output) == 0 {
        return;
    }
    let bytes = std::slice::from_raw_parts(data, len);
    match Content::decode(image != 0, bytes) {
        Some(content) => output.out.clipboard(content),
        None => output.out.clipboard_failed(),
    }
}

fn folder_path(path: &std::path::Path) -> Result<CString> {
    let path = std::fs::canonicalize(path)?;
    ensure!(path.is_dir(), "Select a directory to share.");
    Ok(CString::new(path.to_str().context("Invalid directory name")?)?)
}

fn connect(
    session: &Session,
    output: &Callbacks,
    layout: Layout,
    password: Zeroizing<String>,
    gateway_password: Zeroizing<String>,
) -> Result<()> {
    let p = &output.profile;
    let mut gateway = String::new();
    let mut gateway_port = 443;
    if p.gateway_mode != GatewayMode::Disabled {
        let url = url::Url::parse(&format!("https://{}", p.gateway_endpoint()?))?;
        gateway = url
            .host_str()
            .context("Missing gateway host")?
            .trim_matches(['[', ']'])
            .to_owned();
        gateway_port = url.port().unwrap_or(443);
    }
    let (gw_user, gw_domain, gw_password) = if p.separate_gateway_account {
        let (domain, user) = p
            .gateway_user
            .split_once('\\')
            .unwrap_or((&p.gateway_domain, &p.gateway_user));
        (user, domain, &gateway_password)
    } else {
        (p.user.as_str(), p.domain.as_str(), &password)
    };
    let drive = p.drive.as_deref().map(folder_path).transpose()?.unwrap_or_default();
    let app = &p.remote_app;
    #[cfg(windows)]
    let (reader, container, provider) = if p.card {
        let card = crate::smartcard::resolve(&p.user, "")?;
        (card.reader_name, card.container_name, card.csp_name)
    } else {
        Default::default()
    };
    #[cfg(not(windows))]
    let (reader, container, provider) = {
        ensure!(!p.card, "Smart-card sign-in requires Windows.");
        ("", "", "")
    };
    let mut strings = Vec::new();
    let mut string = |v: &str| -> Result<*const c_char> {
        ensure!(
            !v.contains('\0'),
            "Unexpected null character in RDP settings"
        );
        let mut value = Zeroizing::new(Vec::with_capacity(v.len() + 1));
        value.extend_from_slice(v.as_bytes());
        value.push(0);
        let ptr = value.as_ptr().cast();
        strings.push(value);
        Ok(ptr)
    };
    let options = Options {
        host: string(p.host.trim_matches(['[', ']']))?,
        user: string(&p.user)?,
        domain: string(&p.domain)?,
        password: string(&password)?,
        gateway: string(&gateway)?,
        gateway_user: string(gw_user)?,
        gateway_domain: string(gw_domain)?,
        gateway_password: string(gw_password)?,
        drive: drive.as_ptr(),
        program: string(if app.enabled {
            app.program().trim()
        } else {
            ""
        })?,
        arguments: string(app.property("remoteapplicationcmdline"))?,
        directory: string(app.directory())?,
        reader: string(&reader)?,
        container: string(&container)?,
        provider: string(&provider)?,
        monitors: layout.monitors.as_ptr(),
        count: layout.monitors.len().try_into()?,
        width: layout.width.into(),
        height: layout.height.into(),
        port: p.port.into(),
        gateway_port: gateway_port.into(),
        relay_port: p.vpn_relay.as_ref().map_or(0, |(port, _)| u32::from(*port)),
        relay_token: string(p.vpn_relay.as_ref().map_or("", |(_, token)| token.as_str()))?,
        detect: p.gateway_mode == GatewayMode::Detect,
        audio: match p.audio {
            AudioMode::Client => 1,
            AudioMode::Server => 2,
            AudioMode::Disabled => 0,
        },
        clipboard: p.clipboard,
        relative: p.relative && !app.enabled,
        aad: !p.entra_id.is_empty(),
        dynamic: p.dynamic_resolution(),
    };
    match unsafe { term_connect(session.0, &options) } {
        1 => Ok(()),
        -1 => bail!("FreeRDP rejected the connection settings"),
        _ => Err(output.failure(session)),
    }
}

impl Session {
    fn unicode_text(&self, text: &str) -> Result<()> {
        for unit in text.encode_utf16() {
            for down in [true, false] {
                let ok = unsafe { term_key(self.0, unit, down.into(), 1) };
                ensure!(ok != 0, "RDP text input failed");
            }
        }
        Ok(())
    }

    fn paste_step(&self, paste: &mut PasteQueue, scans: &mut VecDeque<(u16, bool)>) -> Result<()> {
        if scans.is_empty() {
            let Some(text) = paste.next_key() else { return Ok(()) };
            let Some(ch) = text.chars().next() else { return Ok(()) };
            let Some((scan, shift)) = crate::viewer::paste_key(ch) else {
                return if ch.is_control() { Ok(()) } else { self.unicode_text(text) };
            };
            if shift {
                scans.push_back((42, true));
            }
            scans.extend([(scan, true), (scan, false)]);
            if shift {
                scans.push_back((42, false));
            }
        } else if !paste.begin_event() {
            return Ok(());
        }
        if let Some((scan, down)) = scans.pop_front() {
            let ok = unsafe { term_key(self.0, scan, down.into(), 0) };
            ensure!(ok != 0, "RDP text input failed");
        }
        Ok(())
    }

    fn send(&self, event: Input, p: &Profile) -> Result<()> {
        let s = self.0;
        let ok = unsafe {
            match event {
                Input::Key { scan, down, .. } if scan != 0 => term_key(s, scan, down.into(), 0),
                Input::Resize(w, h) if p.dynamic_resolution() => {
                    term_resize(s, w.into(), h.into());
                    1
                }
                Input::Text(text) => return self.unicode_text(&text),
                Input::Pointer {
                    x,
                    y,
                    button,
                    down,
                    wheel,
                } => term_pointer(s, x, y, button, down.into(), wheel),
                Input::Relative(x, y) if p.relative && !p.remote_app.enabled => {
                    term_relative(s, x, y)
                }
                Input::Touch(id, phase, x, y) => {
                    let flag = match phase {
                        TouchPhase::Start => 1,
                        TouchPhase::End => 2,
                        TouchPhase::Move => 4,
                        TouchPhase::Cancel => 8,
                    };
                    term_touch(s, id as i32, flag, x, y)
                }
                _ => 1,
            }
        };
        ensure!(ok != 0, "RDP input failed");
        Ok(())
    }
}

pub async fn run(
    p: Profile,
    password: Zeroizing<String>,
    gateway_password: Zeroizing<String>,
    layout: Layout,
    mut input: Receiver<Input>,
    out: Output,
) -> Result<()> {
    tokio::task::spawn_blocking(move || -> Result<()> {
        let app = p.remote_app.enabled.then(|| {
            let origin = (
                layout.monitors.iter().map(|m| m.left).min().unwrap_or(0),
                layout.monitors.iter().map(|m| m.top).min().unwrap_or(0),
            );
            Mutex::new(remote_app::Canvas::new(
                origin,
                [layout.width.into(), layout.height.into()],
            ))
        });
        let output = Callbacks {
            out,
            app,
            profile: p,
            received: AtomicBool::new(false),
            error: Mutex::new(None),
            started: std::time::Instant::now(),
            trace: Mutex::new(VecDeque::new()),
            files: Mutex::new(Vec::new()),
        };
        let ptr = unsafe { term_new(std::ptr::from_ref(&output).cast()) };
        ensure!(!ptr.is_null(), "Could not initialize FreeRDP");
        let session = Session(ptr);
        connect(&session, &output, layout, password, gateway_password)?;
        let mut folder = output.profile.drive.clone();
        output.out.folder_changed(folder.clone(), false);
        output.out.connected(format!("RDP · {}", crate::language::text("Connected")));
        let mut paste = PasteQueue::default();
        let mut scans = VecDeque::with_capacity(4);
        loop {
            for _ in 0..256 {
                match input.try_recv() {
                    Ok(Input::PasteText(text)) => paste.push(text),
                    #[cfg(not(target_os = "android"))]
                    Ok(Input::Usb(request)) => output.out.usb_changed(usb::update(&session, request)),
                    Ok(Input::ShareFolder(path)) => {
                        let result = match path.as_deref().map(folder_path).transpose() {
                            Ok(name) => unsafe {
                                term_share_folder(ptr, name.as_ref().map_or(std::ptr::null(), |s| s.as_ptr()))
                            },
                            Err(_) => 0,
                        };
                        match result {
                            1 => folder = path,
                            -1 => folder = None,
                            _ => (),
                        }
                        output.out.folder_changed(folder.clone(), result != 1);
                    }
                    Ok(Input::Upload(Some(path))) => {
                        if upload(&session, &output, &[path], false).is_err() {
                            output.out.transfer(Transfer::Failed);
                        }
                    }
                    Ok(Input::PasteFiles(paths)) if output.profile.clipboard => {
                        if upload(&session, &output, &paths, true).is_err() {
                            output.out.clipboard_failed();
                        }
                        break;
                    }
                    Ok(Input::Clipboard(content)) if output.profile.clipboard => {
                        let image = matches!(content, Content::Image(_));
                        if !content.encode().is_some_and(|bytes| unsafe {
                            term_paste(ptr, image.into(), bytes.as_ptr(), bytes.len() as u32) != 0
                        }) {
                            output.out.clipboard_failed();
                        }
                        break;
                    }
                    Ok(Input::PasteFile) => {
                        unsafe { term_paste_file(ptr) };
                        break;
                    }
                    Ok(Input::Upload(None)) => unsafe { term_stop_sharing(ptr, 1) },
                    Ok(event) => session.send(event, &output.profile)?,
                    Err(TryRecvError::Disconnected) => return Ok(()),
                    Err(TryRecvError::Empty) => break,
                }
            }
            session.paste_step(&mut paste, &mut scans)?;
            if let Some(app) = &output.app {
                let mut canvas = app.lock().unwrap();
                if canvas.dirty {
                    output.out.frame(canvas.render());
                }
            }
            loop {
                match unsafe { term_step(ptr) } {
                    1 => break,
                    2 if input.is_closed() => return Ok(()),
                    2 => continue,
                    0 if output.received.load(Ordering::Relaxed) => return Ok(()),
                    _ => return Err(output.failure(&session)),
                }
            }
        }
    })
    .await?
    .context("RDP connection failed")
}
