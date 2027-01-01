use super::*;
use crate::{monitors, rdp_trust::RdpTrust};
use anyhow::{bail, ensure, Result};
use serde_json::{json, Value};

pub(crate) struct Remote {
    session: Session,
    trust: Option<RdpTrust>,
    pub host: Option<u64>,
    pub title: String,
    pub protocol: &'static str,
    pub history: Option<u64>,
    pub size: [usize; 2],
    pub pixels: Vec<i32>,
    pub dirty: bool,
    auto: bool,
    relative: bool,
    clipboard: bool,
    staging: tempfile::TempDir,
    shared: Option<std::path::PathBuf>,
}

impl Output {
    pub fn open_browser(&self, url: String) {
        self.display.lock().unwrap().browser = Some(url);
    }
}

impl Session {
    pub(super) fn paste(&mut self, _: Option<String>) {
        self.release();
        self.paste_requested = true;
    }
}

impl Remote {
    pub fn start(
        host: Option<u64>,
        title: String,
        p: Profile,
        password: Zeroizing<String>,
        gateway: Zeroizing<String>,
        trust: Option<RdpTrust>,
        root: &std::path::Path,
    ) -> Result<Self> {
        p.validate_connection()?;
        let pin = trust
            .as_ref()
            .map(RdpTrust::load)
            .transpose()
            .map_err(anyhow::Error::msg)?
            .flatten();
        let rdp = p.protocol == Protocol::Rdp;
        let layout = if rdp {
            Some((monitors::layout(&p)?, gateway))
        } else {
            None
        };
        let auto = p.dynamic_resolution();
        let clipboard = p.clipboard;
        let staging = tempfile::tempdir_in(root)?;
        let relative = rdp && p.relative && !p.remote_app.enabled;
        let mut session = Session::start(p, password, layout, pin, &Context::default())?;
        session.direct = rdp;
        Ok(Self {
            session,
            trust,
            host,
            title,
            protocol: if rdp { "RDP" } else { "VNC" },
            history: None,
            size: [0; 2],
            pixels: Vec::new(),
            dirty: false,
            auto,
            relative,
            clipboard,
            staging,
            shared: None,
        })
    }

    pub fn ready(&self) -> bool {
        !self.pixels.is_empty() && !self.session.output.display.lock().unwrap().finished
    }

    pub fn tab(&self, id: u64) -> Value {
        let d = self.session.output.display.lock().unwrap();
        json!({"id":id.to_string(),"label":self.title,"desktop":self.protocol,
            "host": self.host.map(|h|h.to_string()),"ready":!self.pixels.is_empty() && !d.finished,
            "status":d.status, "auto":self.auto,"relative":self.relative,"clipboard":self.clipboard})
    }

    pub fn release(&mut self) {
        self.session.stop_macro_replay();
        self.session.input_macro.recording = None;
        self.session.output.display.lock().unwrap().clipboard_active = false;
    }

    fn update(&mut self, frame: Frame) {
        let size = match &frame {
            Frame::Image(image) => image.size,
            Frame::Desktop { size, .. } => *size,
        };
        if size != self.size {
            self.size = size;
            self.pixels = vec![0; size[0] * size[1]];
            self.release();
        }
        match frame {
            Frame::Image(image) => {
                for (to, from) in self.pixels.iter_mut().zip(image.pixels) {
                    *to = i32::from_be_bytes([255, from.r(), from.g(), from.b()]);
                }
            }
            Frame::Desktop { patches, .. } => {
                for patch in patches {
                    let [w, _] = patch.size;
                    let [x, y] = patch.pos;
                    for (dy, row) in patch.bytes.chunks_exact(w * 4).enumerate() {
                        let offset = (y + dy) * size[0] + x;
                        for (dst, src) in self.pixels[offset..offset + w]
                            .iter_mut()
                            .zip(row.chunks_exact(4))
                        {
                            *dst = i32::from_le_bytes([src[0], src[1], src[2], 255]);
                        }
                    }
                }
            }
        }
        self.dirty = true;
    }

    pub fn poll(&mut self, id: u64, active: bool) -> (bool, Option<Value>) {
        let frame = {
            let mut display = self.session.output.display.lock().unwrap();
            display.clipboard_active = active && self.clipboard;
            display.frame.take()
        };
        if let Some(frame) = frame {
            self.update(frame);
        }
        let s = &mut self.session;
        if let Some((started, _)) = s.input_macro.replay {
            if active {
                s.advance_replay(started);
            }
            if !active
                || s.input_macro
                    .replay
                    .is_some_and(|(_, i)| i == s.input_macro.actions.len())
            {
                s.stop_macro_replay();
            }
        }
        if s.input_macro
            .recording
            .is_some_and(|t| t.elapsed() >= Duration::from_secs(300))
        {
            s.input_macro.recording = None;
        }
        let mut d = s.output.display.lock().unwrap();
        if !active {
            d.clipboard = None;
            return (d.finished, None);
        }
        if let Some(path) = &d.folder {
            self.shared = Some(path.clone());
        }
        let text = match d.clipboard.take() {
            Some(Content::Text(text)) => Some(text),
            _ => None,
        };
        (
            d.finished,
            Some(json!({
                "id":id.to_string(),"size":self.size, "dirty":self.dirty, "status":d.status,
                "finished":d.finished, "certificate":d.certificate.as_ref().map(|(cert,_)|cert.details()),
                "browser":d.browser.take(),"clipboard":text,"transfer":d.transfer,
                "sharing":d.folder.is_some(),"savedFolder":self.shared.is_some() && d.folder.is_none(),"folderFailed":std::mem::take(&mut d.folder_failed),
                "clipboardFailed":std::mem::take(&mut d.clipboard_failed),
                "paste":std::mem::take(&mut s.paste_requested), "direct":s.direct,
                "recording":s.input_macro.recording.is_some(), "replaying":s.input_macro.replay.is_some(),
                "recorded":s.input_macro.actions.len(),"caps":d.caps_lock,"num":d.num_lock
            })),
        )
    }

    pub fn action(&mut self, args: &Value) -> Result<Value> {
        let action = args["action"].as_str().unwrap_or_default();
        let value = args["value"].as_str().unwrap_or_default();
        let number = |name: &str| args[name].as_i64().unwrap_or_default();
        let on = |name: &str| args[name] == true;
        let s = &mut self.session;
        if s.input_macro.replay.is_some() && !matches!(action, "stop" | "release" | "caps") {
            return Ok(json!({}));
        }
        match action {
            "certificate" => {
                let mut d = s.output.display.lock().unwrap();
                if let Some((cert, tx)) = d.certificate.take() {
                    let accept = on("accept");
                    if accept && on("remember") && cert.can_remember() {
                        if let Some(trust) = &self.trust {
                            trust
                                .remember(cert.fingerprint)
                                .map_err(anyhow::Error::msg)?;
                            d.rdp_pin = Some(cert.fingerprint);
                        }
                    }
                    let _ = tx.send(accept);
                }
            }
            "redraw" => self.dirty = true,
            "release" => self.release(),
            "resize" if self.auto => {
                if let Some((w, h)) = desktop_size(
                    egui::vec2(number("width") as f32, number("height") as f32),
                    1.,
                ) {
                    if (w, h) != s.requested_size {
                        s.requested_size = (w, h);
                        s.send(Input::Resize(w, h));
                    }
                }
            }
            "caps" => return Ok(json!({"keys":s.key_caps()})),
            "tap" => s.tap_scan(number("scan") as u16),
            "direct" => {
                s.release();
                s.direct = on("enabled");
            }
            "key" => {
                let mods = egui::Modifiers {
                    alt: on("alt"),
                    shift: on("shift"),
                    ctrl: on("ctrl"),
                    command: on("ctrl"),
                    mac_cmd: on("meta"),
                };
                s.modifiers(mods);
                s.tab_key(
                    value,
                    args["physical"].as_str(),
                    args["text"].as_str().map(str::to_owned),
                    on("down"),
                    mods,
                );
            }
            "text" if !value.is_empty() => s.send(Input::Text(value.to_owned())),
            "pasteText" | "clipboard" => {
                ensure!(
                    !value.is_empty() && !value.contains('\0'),
                    "Clipboard is empty."
                );
                s.release();
                if action == "pasteText" {
                    ensure!(value.len() <= MAX_PASTE_TEXT, "Clipboard text is too long.");
                    s.send(Input::PasteText(Zeroizing::new(value.to_owned())));
                } else {
                    ensure!(
                        self.clipboard && value.len() <= 1024 * 1024,
                        "Clipboard is unavailable."
                    );
                    s.send(Input::Clipboard(Content::Text(value.into())));
                }
            }
            "pointer" | "touch" => {
                let [x, y] = ["x", "y"].map(|k| number(k).clamp(0, 65535) as u16);
                if action == "touch" {
                    let phase = match value {
                        "down" => TouchPhase::Start,
                        "move" => TouchPhase::Move,
                        "up" => TouchPhase::End,
                        _ => TouchPhase::Cancel,
                    };
                    s.send(Input::Touch(number("pointer") as u64, phase, x, y));
                } else {
                    let button = number("button") as u8;
                    let down = on("down");
                    s.last = (x, y);
                    if down {
                        s.buttons |= button;
                    } else {
                        s.buttons &= !button;
                    }
                    s.send(Input::Pointer {
                        x,
                        y,
                        button,
                        down,
                        wheel: number("wheel") as i16,
                    });
                }
            }
            "relative" => s.send(Input::Relative(number("x") as i16, number("y") as i16)),
            "record" => {
                s.release();
                s.input_macro = InputMacro {
                    size: Some(self.size),
                    recording: Some(Instant::now()),
                    ..Default::default()
                };
            }
            "stop" => self.release(),
            "clear" => s.input_macro = InputMacro::default(),
            "replay" => {
                ensure!(
                    s.input_macro.size == Some(self.size),
                    "Restore the recorded desktop size to replay this macro."
                );
                s.release();
                s.input_macro.recording = None;
                s.input_macro.replay = Some((Instant::now(), 0));
            }
            "staging" => return Ok(json!({"path":self.staging.path()})),
            "saveFolder" => {
                let d = s.output.display.lock().unwrap();
                ensure!(
                    d.folder.is_none() && self.shared.is_some(),
                    "Stop sharing folder"
                );
                return Ok(json!({"path":self.shared}));
            }
            "upload" | "share" | "clipboardFile" => {
                let path = self.staging.path().join(value).canonicalize()?;
                ensure!(
                    path.starts_with(self.staging.path().canonicalize()?) && !value.is_empty(),
                    "Invalid path."
                );
                if action == "share" {
                    ensure!(path.is_dir(), "Select a folder.");
                    s.send(Input::ShareFolder(Some(path)));
                } else {
                    ensure!(path.is_file(), "Select a regular file");
                    if action == "clipboardFile" {
                        ensure!(
                            self.clipboard && self.protocol == "RDP",
                            "Clipboard is unavailable."
                        );
                        s.send(Input::PasteFiles(vec![path]));
                    } else {
                        s.output.transfer(Transfer::Waiting);
                        s.send(Input::Upload(Some(path)));
                    }
                }
            }
            "unshare" => s.send(Input::ShareFolder(None)),
            "stopUpload" => s.send(Input::Upload(None)),
            "pasteFile" => s.send(Input::PasteFile),
            _ => bail!("Unknown desktop action."),
        }
        Ok(json!({}))
    }
}
