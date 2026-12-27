use super::{Callbacks, Ordering};
use eframe::egui::{Color32, ColorImage, Rgba};
use std::collections::BTreeMap;

const MAX_PIXELS: usize = 16_777_216;
const MAX_WINDOWS: usize = 64;

struct Window {
    position: (i32, i32),
    size: [usize; 2],
    visible: bool,
    image: Option<ColorImage>,
}

pub(super) struct Canvas {
    origin: (i32, i32),
    size: [usize; 2],
    desktop: Option<ColorImage>,
    windows: BTreeMap<u32, Window>,
    order: Vec<u32>,
    pub(super) dirty: bool,
}

impl Canvas {
    pub(super) fn new(origin: (i32, i32), size: [usize; 2]) -> Self {
        Self {
            origin,
            size,
            desktop: None,
            windows: BTreeMap::new(),
            order: Vec::new(),
            dirty: false,
        }
    }

    pub(super) fn desktop(&mut self, frame: ColorImage) {
        self.size = frame.size;
        self.desktop = Some(frame);
        self.dirty = true;
    }

    fn ordered(&self) -> impl Iterator<Item = (u32, &Window)> {
        self.windows
            .iter()
            .filter(|(id, _)| !self.order.contains(id))
            .map(|(&id, window)| (id, window))
            .chain(
                self.order
                    .iter()
                    .rev()
                    .filter_map(|id| self.windows.get(id).map(|window| (*id, window))),
            )
            .filter(|(_, window)| window.visible)
    }

    fn bounds(&self, window: &Window) -> (i64, i64, i64, i64) {
        let x = i64::from(window.position.0) - i64::from(self.origin.0);
        let y = i64::from(window.position.1) - i64::from(self.origin.1);
        let [w, h] = window
            .image
            .as_ref()
            .map_or(window.size, |image| image.size);
        (x, y, x + w as i64, y + h as i64)
    }

    pub(super) fn window_at(&self, x: u16, y: u16) -> Option<u32> {
        let (x, y) = (i64::from(x), i64::from(y));
        self.ordered()
            .filter_map(|(id, window)| {
                let (left, top, right, bottom) = self.bounds(window);
                (left <= x && x < right && top <= y && y < bottom).then_some(id)
            })
            .last()
    }

    pub(super) fn render(&mut self) -> ColorImage {
        self.dirty = false;
        let mut frame = ColorImage::new(self.size, Color32::BLACK);
        for (_, window) in self.ordered() {
            let (left, top, right, bottom) = self.bounds(window);
            let x0 = left.max(0);
            let x1 = right.min(self.size[0] as i64);
            let y0 = top.max(0);
            let y1 = bottom.min(self.size[1] as i64);
            if x0 >= x1 || y0 >= y1 {
                continue;
            }
            let count = (x1 - x0) as usize;
            for y in y0..y1 {
                let dst_start = y as usize * self.size[0] + x0 as usize;
                let dst = &mut frame.pixels[dst_start..dst_start + count];
                if let Some(image) = &window.image {
                    let src = (y - top) as usize * image.size[0] + (x0 - left) as usize;
                    for (dst, src) in dst.iter_mut().zip(&image.pixels[src..src + count]) {
                        match src.a() {
                            0 => {}
                            255 => *dst = *src,
                            _ => {
                                let foreground = Rgba::from(*src);
                                *dst =
                                    (foreground + Rgba::from(*dst) * (1.0 - foreground.a())).into();
                            }
                        }
                    }
                } else if let Some(desktop) = &self.desktop {
                    dst.copy_from_slice(&desktop.pixels[dst_start..dst_start + count]);
                }
            }
        }
        frame
    }
}

#[no_mangle]
extern "C" fn term_window(
    output: &Callbacks,
    id: u32,
    action: i32,
    moved: i32,
    x: i32,
    y: i32,
    resized: i32,
    w: u32,
    h: u32,
    visible: i32,
) {
    let Some(app) = &output.app else { return };
    let mut canvas = app.lock().unwrap();
    canvas.dirty = true;
    if action < 0 {
        canvas.windows.remove(&id);
        canvas.order.retain(|v| *v != id);
        return;
    }
    if action == 1 && (canvas.windows.len() < MAX_WINDOWS || canvas.windows.contains_key(&id)) {
        canvas.windows.insert(
            id,
            Window {
                position: (0, 0),
                size: [0, 0],
                visible: true,
                image: None,
            },
        );
    }
    if let Some(window) = canvas.windows.get_mut(&id) {
        if moved != 0 {
            window.position = (x, y);
        }
        if resized != 0 {
            window.size = [w as usize, h as usize];
        }
        if visible >= 0 {
            window.visible = visible != 0;
        }
    }
}

#[no_mangle]
unsafe extern "C" fn term_order(output: &Callbacks, ids: *const u32, count: usize, reset: i32) {
    let Some(app) = &output.app else { return };
    let mut canvas = app.lock().unwrap();
    canvas.dirty = true;
    canvas.order.clear();
    if reset != 0 {
        canvas.windows.clear();
        canvas.desktop = None;
    } else if !ids.is_null() {
        for &id in std::slice::from_raw_parts(ids, count.min(MAX_WINDOWS)) {
            if !canvas.order.contains(&id) {
                canvas.order.push(id);
            }
        }
    }
}

#[no_mangle]
unsafe extern "C" fn term_surface(
    output: &Callbacks,
    id: u32,
    data: *const u8,
    w: u32,
    h: u32,
    stride: u32,
) {
    let Some(app) = &output.app else { return };
    let mut canvas = app.lock().unwrap();
    let used: usize = canvas
        .windows
        .iter()
        .filter(|(other, _)| **other != id)
        .filter_map(|(_, window)| window.image.as_ref())
        .map(|image| image.pixels.len())
        .sum();
    let size = [w as usize, h as usize];
    if used + size[0] * size[1] > MAX_PIXELS {
        return;
    }
    let Some(window) = canvas.windows.get_mut(&id) else {
        return;
    };
    let mut pixels = Vec::with_capacity(size[0] * size[1]);
    for y in 0..size[1] {
        let row = std::slice::from_raw_parts(data.add(y * stride as usize), size[0] * 4);
        pixels.extend(
            row.chunks_exact(4)
                .map(|p| Color32::from_rgba_unmultiplied(p[2], p[1], p[0], p[3])),
        );
    }
    window.image = Some(ColorImage { size, pixels });
    canvas.dirty = true;
    output.received.store(true, Ordering::Relaxed);
}

#[no_mangle]
extern "C" fn term_hit(output: &Callbacks, x: u16, y: u16) -> u32 {
    output
        .app
        .as_ref()
        .and_then(|app| app.lock().unwrap().window_at(x, y))
        .unwrap_or_default()
}
