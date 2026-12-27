use std::ffi::{c_char, c_int, c_void, CStr};

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(C)]
pub struct Id {
    vendor: u16,
    product: u16,
    bus: u8,
    address: u8,
}

#[derive(Clone)]
pub enum Request {
    Refresh,
    Attach(Id),
    Detach(Id),
}

#[derive(Clone)]
pub struct Device {
    pub id: Id,
    pub label: String,
    pub redirected: bool,
}

#[derive(Clone, Default)]
pub struct Devices {
    pub items: Vec<Device>,
    pub can_attach: bool,
    pub error: Option<&'static str>,
}

unsafe extern "C" {
    fn term_usb_devices(session: *mut c_void, change: *const Id, attach: c_int, list: *mut c_void) -> c_int;
}

#[no_mangle]
unsafe extern "C" fn term_usb_device(list: &mut Vec<Device>, id: &Id, name: *const c_char, active: c_int) {
    let name = CStr::from_ptr(name).to_string_lossy();
    let name = name.trim();
    let label = format!(
        "{} ({:04X}:{:04X}, {}:{})",
        if name.is_empty() { "USB" } else { name },
        id.vendor, id.product, id.bus, id.address
    );
    list.push(Device { id: *id, label, redirected: active != 0 });
}

pub(super) fn update(session: &super::Session, request: Request) -> Devices {
    let mut devices = Devices::default();
    let (change, attach) = match &request {
        Request::Refresh => (std::ptr::null(), 0),
        Request::Attach(id) => (std::ptr::from_ref(id), 1),
        Request::Detach(id) => (std::ptr::from_ref(id), 0),
    };
    let result = unsafe {
        term_usb_devices(session.0, change, attach, std::ptr::from_mut(&mut devices.items).cast())
    };
    devices.can_attach = result >= 0;
    devices.error = match result {
        1 => None,
        -1 => Some("The RDP USB channel is closed. Check the Plug and Play redirection policy on the remote computer."),
        -2 => Some("Could not list USB devices."),
        -3 => Some("Termian could not start USB redirection on this computer."),
        _ if attach != 0 => Some("Could not redirect this USB device. Check access and close other apps using it."),
        _ => Some("Could not disconnect the USB device."),
    };
    devices
}
