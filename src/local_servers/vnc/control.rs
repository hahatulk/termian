use anyhow::{ensure, Result};
use std::{
    collections::BTreeSet,
    ffi::c_void,
    ptr::null,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Default)]
#[repr(C)]
struct Point {
    x: f64,
    y: f64,
}

#[repr(C)]
struct Bounds {
    origin: Point,
    width: f64,
    height: f64,
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGPreflightPostEventAccess() -> bool;
    fn CGDisplayBounds(display: u32) -> Bounds;
    fn CGEventCreateKeyboardEvent(source: *const c_void, key: u16, down: bool) -> *mut c_void;
    fn CGEventCreateMouseEvent(
        source: *const c_void,
        event: u32,
        point: Point,
        button: u32,
    ) -> *mut c_void;
    fn CGEventCreateScrollWheelEvent2(
        source: *const c_void,
        units: u32,
        count: u32,
        wheel1: i32,
        wheel2: i32,
        wheel3: i32,
    ) -> *mut c_void;
    fn CGEventSetLocation(event: *mut c_void, point: Point);
    fn CGEventSetFlags(event: *mut c_void, flags: u64);
    fn CGEventSetIntegerValueField(event: *mut c_void, field: u32, value: i64);
    fn CGEventKeyboardSetUnicodeString(event: *mut c_void, count: usize, string: *const u16);
    fn CGEventPost(tap: u32, event: *mut c_void);
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFRelease(value: *const c_void);
}

pub(super) fn check_permission() -> Result<()> {
    ensure!(
        unsafe { CGPreflightPostEventAccess() },
        "Allow Termian in System Settings > Privacy & Security > Accessibility before starting VNC desktop control."
    );
    Ok(())
}

pub(super) struct Controller {
    display: u32,
    width: u16,
    height: u16,
    point: Point,
    buttons: u8,
    keys: BTreeSet<u32>,
    clicks: [Option<(Instant, Point, i64)>; 3],
}

impl Controller {
    pub(super) fn new(display: u32, width: u16, height: u16) -> Self {
        Self {
            display,
            width,
            height,
            point: Point::default(),
            buttons: 0,
            keys: BTreeSet::new(),
            clicks: [None; 3],
        }
    }

    fn flags(&self) -> u64 {
        self.keys.iter().fold(0, |flags, symbol| {
            flags
                | match symbol {
                    0xffe1 | 0xffe2 => 1 << 17,
                    0xffe3 | 0xffe4 => 1 << 18,
                    0xffe9 | 0xffea => 1 << 19,
                    0xffe7 | 0xffe8 | 0xffeb | 0xffec => 1 << 20,
                    _ => 0,
                }
        })
    }

    fn post(&self, event: *mut c_void) -> Result<()> {
        ensure!(!event.is_null(), "Could not create a desktop input event.");
        unsafe {
            CGEventSetFlags(event, self.flags());
            CGEventPost(0, event);
            CFRelease(event);
        }
        Ok(())
    }

    pub(super) fn key(&mut self, symbol: u32, down: bool) -> Result<()> {
        let flags = self.flags();
        let physical = key_code(symbol);
        let text = if symbol & 0xff00_0000 == 0x0100_0000 {
            char::from_u32(symbol & 0x00ff_ffff)
        } else if symbol <= 0xff {
            char::from_u32(symbol)
        } else {
            None
        }
        .filter(|ch| !ch.is_control());
        if physical.is_none() && text.is_none() {
            return Ok(());
        }
        if down {
            if self.keys.len() >= 128 && !self.keys.contains(&symbol) {
                return Ok(());
            }
            self.keys.insert(symbol);
        } else if !self.keys.remove(&symbol) {
            return Ok(());
        }
        let event = unsafe { CGEventCreateKeyboardEvent(null(), physical.unwrap_or(0), down) };
        if !event.is_null() && (physical.is_none() || flags & (0b111 << 18) == 0) {
            if let Some(text) = text {
                let mut units = [0; 2];
                let text = text.encode_utf16(&mut units);
                unsafe { CGEventKeyboardSetUnicodeString(event, text.len(), text.as_ptr()) };
            }
        }
        self.post(event)
    }

    pub(super) fn pointer(&mut self, x: u16, y: u16, buttons: u8) -> Result<()> {
        let bounds = unsafe { CGDisplayBounds(self.display) };
        ensure!(
            bounds.width >= 1.0 && bounds.height >= 1.0 && self.width > 0 && self.height > 0,
            "Selected display is unavailable."
        );
        let point = Point {
            x: bounds.origin.x
                + (f64::from(x) * bounds.width / f64::from(self.width)).min(bounds.width - 1.0),
            y: bounds.origin.y
                + (f64::from(y) * bounds.height / f64::from(self.height)).min(bounds.height - 1.0),
        };
        let moved = point.x != self.point.x || point.y != self.point.y;
        self.point = point;
        if moved || self.buttons & 7 != buttons & 7 {
            self.mouse(buttons)?;
        }
        let pressed = buttons & !self.buttons;
        let vertical = i32::from(pressed & 8 != 0) - i32::from(pressed & 16 != 0);
        let horizontal = i32::from(pressed & 32 != 0) - i32::from(pressed & 64 != 0);
        self.buttons = buttons;
        if vertical != 0 || horizontal != 0 {
            let event =
                unsafe { CGEventCreateScrollWheelEvent2(null(), 1, 2, vertical, horizontal, 0) };
            if !event.is_null() {
                unsafe { CGEventSetLocation(event, point) };
            }
            self.post(event)?;
        }
        Ok(())
    }

    fn mouse(&mut self, buttons: u8) -> Result<()> {
        let mut changed = false;
        for (i, (button, press, release, _)) in [(0, 1, 2, 6), (2, 25, 26, 27), (1, 3, 4, 7)]
            .into_iter()
            .enumerate()
        {
            let bit = 1 << i;
            if (self.buttons ^ buttons) & bit == 0 {
                continue;
            }
            changed = true;
            let down = buttons & bit != 0;
            let click = &mut self.clicks[i];
            if down {
                let count = click
                    .filter(|(time, point, _)| {
                        time.elapsed() <= Duration::from_millis(500)
                            && (point.x - self.point.x).hypot(point.y - self.point.y) <= 4.0
                    })
                    .map_or(1, |(_, _, count)| count + 1);
                *click = Some((Instant::now(), self.point, count));
                self.buttons |= bit;
            } else {
                self.buttons &= !bit;
            }
            let event = unsafe {
                CGEventCreateMouseEvent(
                    null(),
                    if down { press } else { release },
                    self.point,
                    button,
                )
            };
            if !event.is_null() {
                unsafe {
                    CGEventSetIntegerValueField(event, 1, click.map_or(1, |(_, _, count)| count))
                };
            }
            self.post(event)?;
        }
        if !changed {
            let (button, kind) = match buttons & 7 {
                n if n & 1 != 0 => (0, 6),
                n if n & 4 != 0 => (1, 7),
                n if n & 2 != 0 => (2, 27),
                _ => (0, 5),
            };
            self.post(unsafe { CGEventCreateMouseEvent(null(), kind, self.point, button) })?;
        }
        Ok(())
    }
}

impl Drop for Controller {
    fn drop(&mut self) {
        while let Some(&symbol) = self.keys.first() {
            let _ = self.key(symbol, false);
        }
        if self.buttons & 7 != 0 {
            let _ = self.mouse(0);
        }
    }
}

fn key_code(symbol: u32) -> Option<u16> {
    if let Some(ch) = char::from_u32(symbol).filter(char::is_ascii) {
        if let Some(index) = b"asdfhgzxcv#bqwerty123465=97-80]ou[ip#lj'k;\\,/nm."
            .iter()
            .position(|&b| b != b'#' && b == ch.to_ascii_lowercase() as u8)
        {
            return Some(index as u16);
        }
    }
    Some(match symbol {
        0x20 => 0x31,
        0x60 => 0x32,
        0xff08 => 0x33,
        0xff09 => 0x30,
        0xff0d => 0x24,
        0xff1b => 0x35,
        0xff50 => 0x73,
        0xff51 => 0x7b,
        0xff52 => 0x7e,
        0xff53 => 0x7c,
        0xff54 => 0x7d,
        0xff55 => 0x74,
        0xff56 => 0x79,
        0xff57 => 0x77,
        0xff8d => 0x4c,
        0xffbe..=0xffc9 => [
            0x7a, 0x78, 0x63, 0x76, 0x60, 0x61, 0x62, 0x64, 0x65, 0x6d, 0x67, 0x6f,
        ][(symbol - 0xffbe) as usize],
        0xffe1 => 0x38,
        0xffe2 => 0x3c,
        0xffe3 => 0x3b,
        0xffe4 => 0x3e,
        0xffe5 => 0x39,
        0xffe7 | 0xffeb => 0x37,
        0xffe8 | 0xffec => 0x36,
        0xffe9 => 0x3a,
        0xffea => 0x3d,
        0xffff => 0x75,
        _ => return None,
    })
}
