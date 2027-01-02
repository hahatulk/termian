mod helper;
mod install;
mod settings;

use super::{tr, Action, Slot, Status, Usage, CHANGED, CLOSING};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex, OnceLock,
};
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

extern "C" {
    fn termian_vpn_start(data: *const u8, len: usize) -> i32;
    fn termian_vpn_status() -> i32;
    fn termian_vpn_stop(shutdown: bool);
}

struct Active {
    slot: Arc<Slot>,
    connected: AtomicBool,
    helper: OnceLock<helper::Session>,
}

impl Active {
    fn status(&self) -> i32 {
        match self.helper.get() {
            Some(session) => session.status(),
            None => unsafe { termian_vpn_status() },
        }
    }
}

static ACTIVE: Mutex<Option<Arc<Active>>> = Mutex::new(None);

pub(super) fn usage(slot: &Arc<Slot>, usage: &mut Usage) {
    let current = ACTIVE.lock().unwrap();
    let Some(active) = current.as_ref() else {
        return;
    };
    if Arc::ptr_eq(&active.slot, slot) {
        let connected = active.connected.load(Ordering::Acquire);
        usage.status = Some(if connected {
            Status::Up
        } else {
            Status::Starting
        });
        usage.manual = connected;
    }
}

pub(super) fn uses_wireguard(slot: &Slot) -> bool {
    matches!(slot.tunnel.profile, super::Profile::WireGuard { .. })
        && ACTIVE
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|active| std::ptr::eq(active.slot.as_ref(), slot))
}

fn connect(slot: Arc<Slot>) -> Result<(), String> {
    let conflict = tr("Disconnect the current system VPN in Termian first.");
    let failed = tr("Could not establish the VPN connection.");
    slot.tunnel.profile.validate()?;
    let profile = Zeroizing::new(serde_json::to_vec(&slot.tunnel.profile).map_err(|_| failed)?);
    let active = Arc::new(Active {
        slot: slot.clone(),
        connected: AtomicBool::new(false),
        helper: OnceLock::new(),
    });
    {
        let state = slot.state.lock().unwrap();
        if matches!(slot.tunnel.profile, super::Profile::WireGuard { .. })
            && (state.usage.owned || state.usage.sessions > 0)
        {
            return Err(tr("Disconnect this VPN and close its sessions first.").into());
        }
        let mut current = ACTIVE.lock().unwrap();
        if CLOSING.load(Ordering::Acquire) {
            return Err(tr("Disconnected").into());
        }
        if current.is_some() {
            return Err(conflict.into());
        }
        *current = Some(active.clone());
    }
    CHANGED.send_replace(());
    let outcome = unsafe { termian_vpn_start(profile.as_ptr(), profile.len()) };
    drop(profile);
    let result = match outcome {
        0 => wait_connected(&active),
        1 => helper::Session::start(&slot.tunnel.profile).and_then(|session| {
            active.helper.get_or_init(|| session);
            wait_connected(&active)
        }),
        2 => Err(tr("Move Termian to Applications and allow the Termian VPN extension and VPN configuration in System Settings.").into()),
        3 => Err(conflict.into()),
        _ => Err(failed.into()),
    };
    if let Err(error) = result {
        let mut current = ACTIVE.lock().unwrap();
        if current.as_ref().is_some_and(|c| Arc::ptr_eq(c, &active)) {
            unsafe { termian_vpn_stop(false) };
            current.take();
        }
        return Err(error);
    }
    active.connected.store(true, Ordering::Release);
    let watch = Arc::downgrade(&active);
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_secs(1));
        let mut current = ACTIVE.lock().unwrap();
        let Some(active) = watch.upgrade() else { break };
        if !current.as_ref().is_some_and(|c| Arc::ptr_eq(c, &active)) {
            break;
        }
        if active.status() == 0 {
            unsafe { termian_vpn_stop(false) };
            current.take();
            drop(current);
            active.slot.state.lock().unwrap().usage.message = Some(Err(tr("Disconnected").into()));
            CHANGED.send_replace(());
            break;
        }
    });
    Ok(())
}

fn wait_connected(active: &Active) -> Result<(), String> {
    let start = Instant::now();
    loop {
        if CLOSING.load(Ordering::Acquire) {
            return Err(tr("Disconnected").into());
        }
        match active.status() {
            2 => return Ok(()),
            0 if start.elapsed() >= Duration::from_secs(2) => {
                return Err(tr("Could not establish the VPN connection.").into())
            }
            _ if start.elapsed() >= Duration::from_secs(60) => {
                return Err(tr("VPN connection timed out.").into())
            }
            _ => std::thread::sleep(Duration::from_millis(250)),
        }
    }
}

pub(super) fn run(slot: Arc<Slot>, action: Action) -> Result<(), String> {
    if matches!(slot.tunnel.profile, super::Profile::Proxy { .. }) {
        return slot.action(action);
    }
    let result = match action {
        Action::Connect => connect(slot.clone()),
        Action::Disconnect => {
            let mut current = ACTIVE.lock().unwrap();
            let Some(active) = current.as_ref().filter(|a| Arc::ptr_eq(&a.slot, &slot)) else {
                drop(current);
                return slot.action(action);
            };
            if !active.connected.load(Ordering::Acquire) {
                return Err(tr("VPN is still in use.").into());
            }
            unsafe { termian_vpn_stop(false) };
            current.take();
            Ok(())
        }
        _ => return slot.action(action),
    };
    slot.state.lock().unwrap().usage.message = result.clone().err().map(Err);
    result
}

pub(super) fn shutdown() {
    let mut current = ACTIVE.lock().unwrap();
    current.take();
    unsafe { termian_vpn_stop(true) };
}
