use openvpn_rust_bindings::{CoreEvent, EngineEvents, SignRequest, TunSettings};
mod settings;
use settings::Settings;
use std::sync::Arc;
use termian_native::vpn::{configure, PacketEngine, Profile};

#[link(name = "termian_provider", kind = "static")]
extern "C" {
    fn termian_provider_main() -> !;
    fn termian_provider_settings(id: u64, data: *const u8, size: usize);
    fn termian_provider_packet(id: u64, data: *const u8, size: usize) -> bool;
    fn termian_provider_ended(id: u64);
}

fn main() {
    unsafe { termian_provider_main() }
}

struct Provider(u64);

impl EngineEvents for Provider {
    fn tun_up(&self, settings: Result<TunSettings, String>) {
        let Some(settings) = settings
            .ok()
            .and_then(Settings::new)
            .and_then(|s| serde_json::to_vec(&s).ok())
        else {
            return self.tun_down();
        };
        unsafe { termian_provider_settings(self.0, settings.as_ptr(), settings.len()) }
    }

    fn packet(&self, packet: &[u8]) -> bool {
        unsafe { termian_provider_packet(self.0, packet.as_ptr(), packet.len()) }
    }

    fn event(&self, event: CoreEvent) {
        if event.fatal || event.name == "RECONNECTING" {
            self.tun_down();
        }
    }

    fn tun_down(&self) {
        unsafe { termian_provider_ended(self.0) }
    }

    fn log(&self, _: &str) {}

    fn sign(&self, _: SignRequest) -> Result<String, String> {
        Err("External keys are not supported.".into())
    }
}

#[no_mangle]
unsafe extern "C" fn termian_core_start(
    id: u64,
    bytes: *const u8,
    count: usize,
) -> *const PacketEngine {
    let Ok(profile) = serde_json::from_slice::<Profile>(std::slice::from_raw_parts(bytes, count))
    else {
        return std::ptr::null();
    };
    let Ok((core, _)) = configure(&profile, Arc::new(Provider(id))) else {
        return std::ptr::null();
    };
    let worker = core.clone();
    std::thread::spawn(move || {
        let _ = worker.connect();
        termian_provider_ended(id);
    });
    Arc::into_raw(core)
}

#[no_mangle]
unsafe extern "C" fn termian_core_stop(core: *const PacketEngine) {
    Arc::from_raw(core).stop();
}

#[no_mangle]
unsafe extern "C" fn termian_core_send(core: *const PacketEngine, bytes: *const u8, count: usize) {
    (*core).send_packet(std::slice::from_raw_parts(bytes, count));
}
