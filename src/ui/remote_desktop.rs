use super::desktop_settings::SessionSettings;
use futures::channel::oneshot;
use gpui::Window;
use gpui::{App, Global};
use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, Write};
use std::process::{ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use termian_native::profile::{DesktopEvent, DesktopRequest, Protocol};
use termian_native::rdp_trust::RdpTrust;
use termian_native::vault::HostId;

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

struct Reply {
    trust: Option<RdpTrust>,
    sender: oneshot::Sender<String>,
    errors: Vec<String>,
}

impl Reply {
    fn finish(mut self, error: Option<String>) {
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

    fn open(cx: &mut App, request: DesktopRequest, trust: Option<RdpTrust>) -> io::Result<oneshot::Receiver<String>> {
        let windows = cx.default_global::<Self>();
        windows.desktops.retain(|d| d.lock().unwrap().input.is_some());
        windows.next_id += 1;
        let id = windows.next_id;
        let rdp = request.profile.protocol == Protocol::Rdp;
        let mut message = zeroize::Zeroizing::new(serde_json::to_vec(&(id, &request))?);
        message.push(b'\n');
        let (sender, result) = oneshot::channel();
        let reply = Reply { trust, sender, errors: Vec::new() };
        if rdp {
            for desktop in &windows.desktops {
                let mut desktop = desktop.lock().unwrap();
                if desktop.rdp && desktop.input.is_some() {
                    desktop.send(id, &message, reply)?;
                    return Ok(result);
                }
            }
        }

        let (mut command, folder) = Self::command()?;
        let mut child = command.stdout(Stdio::piped()).arg("--host-stdin").stdin(Stdio::piped()).spawn()?;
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
        windows.desktops.push(desktop);
        Ok(result)
    }
}

impl crate::Shell {
    pub(crate) fn open_desktop_host(&mut self, id: HostId, window: &mut Window, cx: &mut gpui::Context<Self>) {
        let Some(host) = self.vault.host(id) else { return };
        let settings = self.host_editor.as_ref().filter(|e| e.host.id == id).map(|e| &e.desktop);
        let request = settings.unwrap_or(&SessionSettings::for_host(host)).request(host, &self.vault);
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
            Windows::open(cx, request, trust).map_err(|error| {
                if error.kind() == io::ErrorKind::NotFound {
                    termian_native::language::text("Remote Desktop is not installed beside Termian.").to_owned()
                } else {
                    error.to_string()
                }
            })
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
