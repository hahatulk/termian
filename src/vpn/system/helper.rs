use super::super::{
    engine::{configure, PacketEngine},
    Profile,
};
use super::{install, settings::Settings, tr, CLOSING};
use openvpn_rust_bindings::{CoreEvent, EngineEvents, SignRequest, TunSettings};
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex, OnceLock, Weak,
};

pub(super) struct Session {
    core: Arc<PacketEngine>,
    events: Arc<Events>,
}

struct Events {
    socket: UnixStream,
    core: OnceLock<Weak<PacketEngine>>,
    writer: Mutex<()>,
    configured: AtomicBool,
    connected: AtomicBool,
    ended: AtomicBool,
}

impl Session {
    pub(super) fn start(profile: &Profile) -> Result<Self, String> {
        let events = Arc::new(Events {
            socket: install::open()?,
            core: OnceLock::new(),
            writer: Mutex::new(()),
            configured: AtomicBool::new(false),
            connected: AtomicBool::new(false),
            ended: AtomicBool::new(false),
        });
        if CLOSING.load(Ordering::Acquire) {
            return Err(tr("Disconnected").into());
        }
        let (core, _) = configure(profile, events.clone())?;
        events.core.set(Arc::downgrade(&core)).unwrap();
        let session = Self {
            core: core.clone(),
            events: events.clone(),
        };
        std::thread::spawn(move || {
            let _ = core.connect();
            events.tun_down();
        });
        Ok(session)
    }

    pub(super) fn status(&self) -> i32 {
        if self.events.ended.load(Ordering::Acquire) {
            0
        } else if self.events.configured.load(Ordering::Acquire)
            && self.events.connected.load(Ordering::Acquire)
        {
            2
        } else {
            1
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.events.tun_down();
        self.core.stop();
    }
}

fn send(mut socket: &UnixStream, bytes: &[u8]) -> io::Result<()> {
    socket.write_all(&(bytes.len() as u32).to_be_bytes())?;
    socket.write_all(bytes)
}

fn receive(mut socket: UnixStream, core: Weak<PacketEngine>) {
    let mut buffer = vec![0; 65535];
    let mut size = [0; 4];
    while socket.read_exact(&mut size).is_ok() {
        let len = u32::from_be_bytes(size) as usize;
        if len == 0 || len > buffer.len() || socket.read_exact(&mut buffer[..len]).is_err() {
            break;
        }
        let Some(engine) = core.upgrade() else { break };
        engine.send_packet(&buffer[..len]);
    }
    let _ = socket.shutdown(Shutdown::Both);
    if let Some(engine) = core.upgrade() {
        engine.stop();
    }
}

impl Events {
    fn apply(&self, settings: TunSettings) -> Option<()> {
        let plan = serde_json::to_vec(&Settings::new(settings)?).ok()?;
        if plan.len() > 131072 || self.configured.load(Ordering::Acquire) {
            return None;
        }
        let mut reader = self.socket.try_clone().ok()?;
        let core = self.core.get()?.clone();
        send(&self.socket, &plan).ok()?;
        let mut ready = [0];
        reader.read_exact(&mut ready).ok()?;
        if ready != [1] {
            return None;
        }
        reader.set_read_timeout(None).ok()?;
        self.configured.store(true, Ordering::Release);
        std::thread::spawn(move || receive(reader, core));
        Some(())
    }
}

impl EngineEvents for Events {
    fn tun_up(&self, settings: Result<TunSettings, String>) {
        if settings.ok().and_then(|s| self.apply(s)).is_none() {
            self.tun_down();
        }
    }

    fn packet(&self, packet: &[u8]) -> bool {
        if packet.is_empty() || packet.len() > 65535 || !self.configured.load(Ordering::Acquire) {
            return false;
        }
        let _guard = self.writer.lock().unwrap();
        if send(&self.socket, packet).is_err() {
            self.tun_down();
            return false;
        }
        true
    }

    fn event(&self, event: CoreEvent) {
        if event.fatal || event.name == "RECONNECTING" {
            self.tun_down();
        } else if event.name == "CONNECTED" {
            self.connected.store(true, Ordering::Release);
        }
    }

    fn tun_down(&self) {
        self.ended.store(true, Ordering::Release);
        let _ = self.socket.shutdown(Shutdown::Both);
    }

    fn log(&self, _: &str) {}

    fn sign(&self, _: SignRequest) -> Result<String, String> {
        Err("External keys are not supported.".into())
    }
}
