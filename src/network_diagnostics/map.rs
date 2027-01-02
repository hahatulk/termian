use eframe::egui::{self, Color32, Pos2, Rect, Stroke, Vec2};
use termian_native::diagnostics::{Hop, Result};

#[derive(Clone, Copy)]
pub struct Point {
    ttl: u8,
    x: f64,
    y: f64,
}

fn public(ip: std::net::IpAddr) -> bool {
    match ip.to_canonical() {
        std::net::IpAddr::V4(v) => {
            let [a, b, c, _] = v.octets();
            !(v.is_private()
                || v.is_loopback()
                || v.is_link_local()
                || v.is_documentation()
                || a == 0
                || a >= 224
                || a == 100 && (64..128).contains(&b)
                || a == 198 && (18..=19).contains(&b)
                || a == 192 && b == 0 && c == 0)
        }
        std::net::IpAddr::V6(v) => {
            let [a, b, ..] = v.segments();
            (a & 0xe000) == 0x2000
                && !(a == 0x2001 && (b <= 0x01ff || b == 0xdb8))
                && a != 0x2002
                && !(a == 0x3fff && b < 0x1000)
        }
    }
}

pub fn locate(hops: &[Hop], stop: &std::sync::atomic::AtomicBool) -> Result<Vec<Point>> {
    use std::{collections::BTreeMap, io::Read, sync::atomic::Ordering, time::Duration};
    let client = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(5))
        .redirects(0)
        .build();
    let mut points = Vec::<Point>::new();
    let mut cache = BTreeMap::new();
    for hop in hops {
        if stop.load(Ordering::Relaxed) {
            return Err("Cancelled.".into());
        }
        let Some(ip) = hop
            .addr
            .map(|ip| ip.to_canonical())
            .filter(|ip| public(*ip))
        else {
            continue;
        };
        let coord = cache.entry(ip).or_insert_with(|| {
            let reply = client.get(&format!("https://ipwho.is/{ip}")).call().ok()?;
            let mut buf = Vec::new();
            reply.into_reader().take(32769).read_to_end(&mut buf).ok()?;
            if buf.len() > 32768 {
                return None;
            }
            let result: serde_json::Value = serde_json::from_slice(&buf).ok()?;
            if result["success"].as_bool() != Some(true)
                || result["ip"]
                    .as_str()?
                    .parse::<std::net::IpAddr>()
                    .ok()?
                    .to_canonical()
                    != ip
            {
                return None;
            }
            let (lat, lon) = (result["latitude"].as_f64()?, result["longitude"].as_f64()?);
            ((-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon)).then_some((lat, lon))
        });
        let Some((lat, lon)) = *coord else {
            continue;
        };
        let mut x = (lon + 180.) / 360.;
        if let Some(last) = points.last() {
            x += (last.x - x).round();
        }
        let y = (1.
            - lat.clamp(-85.0511, 85.0511).to_radians().tan().asinh() / std::f64::consts::PI)
            / 2.;
        points.push(Point { ttl: hop.ttl, x, y });
    }
    if points.is_empty() {
        return Err("No public responding hops could be located.".into());
    }
    Ok(points)
}

#[derive(Default)]
pub struct Map {
    points: Vec<Point>,
    center: (f64, f64),
    zoom: i32,
    #[cfg(windows)]
    web: Option<wry::WebView>,
    #[cfg(windows)]
    page: String,
    #[cfg(not(windows))]
    tiles: tiles::Tiles,
}

fn map_button(ui: &mut egui::Ui, label: &str) -> (egui::Response, Pos2, Stroke) {
    let button = ui.add_sized([26., 26.], egui::Button::new("")).on_hover_text(label);
    let center = button.rect.center();
    let stroke = Stroke::new(1.5_f32, ui.style().interact(&button).fg_stroke.color);
    (button, center, stroke)
}

impl Map {
    pub fn reset(&mut self, points: Vec<Point>) {
        *self = Self::default();
        self.points = points;
        let (mut l, mut r, mut t, mut b) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
        for p in &self.points {
            l = l.min(p.x);
            r = r.max(p.x);
            t = t.min(p.y);
            b = b.max(p.y);
        }
        self.center = ((l + r) * 0.5, (t + b) * 0.5);
        self.zoom = (0..=12)
            .rev()
            .find(|z| {
                let scale = 256. * 2f64.powi(*z);
                (r - l) * scale < 480. && (b - t) * scale < 180.
            })
            .unwrap_or(0);
    }
    pub fn hide(&mut self) {
        #[cfg(windows)]
        {
            self.web = None;
            self.page.clear();
        }
    }
    pub fn show(&mut self, ui: &mut egui::Ui, _frame: &eframe::Frame) -> Result<()> {
        if self.points.is_empty() {
            return Ok(());
        }
        ui.horizontal(|ui| {
            for (label, delta) in [("Zoom out", -1), ("Zoom in", 1)] {
                let (button, center, stroke) = map_button(ui, label);
                let x = Vec2::new(6., 0.);
                ui.painter().line_segment([center - x, center + x], stroke);
                if delta > 0 {
                    let y = x.rot90();
                    ui.painter().line_segment([center - y, center + y], stroke);
                }
                if button.clicked() {
                    self.zoom = (self.zoom + delta).clamp(0, 16);
                }
            }
            for (label, x, y) in [
                ("Pan left", -1., 0.),
                ("Pan right", 1., 0.),
                ("Pan up", 0., -1.),
                ("Pan down", 0., 1.),
            ] {
                let (button, center, stroke) = map_button(ui, label);
                let direction = Vec2::new(x as f32, y as f32);
                let tip = center + direction * 6.;
                let base = tip - direction * 5.;
                let side = direction.rot90() * 5.;
                ui.painter().line_segment([center - direction * 6., tip], stroke);
                ui.painter().add(egui::Shape::line(vec![base - side, tip, base + side], stroke));
                if button.clicked() {
                    let d = 0.5 / 2f64.powi(self.zoom);
                    self.center.0 += x * d;
                    self.center.1 = (self.center.1 + y * d).clamp(0., 1.);
                }
            }
            ui.hyperlink_to(
                "© OpenStreetMap contributors",
                "https://www.openstreetmap.org/copyright",
            );
        });
        let (rect, _) = ui.allocate_exact_size(
            Vec2::new(
                ui.available_width().min(900.).max(1.),
                ui.available_height().clamp(1., 340.),
            ),
            egui::Sense::hover(),
        );
        let n = 1i32 << self.zoom;
        let scale = f64::from(n) * 256.;
        let left = self.center.0 * scale - f64::from(rect.width()) / 2.;
        let top = self.center.1 * scale - f64::from(rect.height()) / 2.;
        let mut visible = Vec::new();
        for j in
            (top / 256.).floor() as i32..=((top + f64::from(rect.height())) / 256.).floor() as i32
        {
            if !(0..n).contains(&j) {
                continue;
            }
            for i in (left / 256.).floor() as i32
                ..=((left + f64::from(rect.width())) / 256.).floor() as i32
            {
                visible.push((
                    (self.zoom, i.rem_euclid(n), j),
                    egui::vec2(
                        (f64::from(i) * 256. - left) as f32,
                        (f64::from(j) * 256. - top) as f32,
                    ),
                ));
            }
        }
        let dots: Vec<_> = self
            .points
            .iter()
            .map(|p| {
                (
                    p.ttl,
                    egui::vec2((p.x * scale - left) as f32, (p.y * scale - top) as f32),
                )
            })
            .collect();
        #[cfg(not(windows))]
        {
            let paint = ui.painter_at(rect);
            paint.rect_filled(rect, 0., Color32::DARK_GRAY);
            self.tiles.draw(ui.ctx(), &paint, rect, &visible);
            for w in dots.windows(2) {
                if w[1].0 == w[0].0 + 1 {
                    paint.line_segment(
                        [rect.min + w[0].1, rect.min + w[1].1],
                        Stroke::new(5.0_f32, Color32::RED),
                    );
                }
            }
            for (ttl, v) in dots {
                paint.circle_filled(rect.min + v, 4., Color32::RED);
                paint.text(
                    rect.min + v + egui::vec2(4., 2.),
                    egui::Align2::LEFT_TOP,
                    ttl.to_string(),
                    egui::FontId::proportional(14.),
                    Color32::BLACK,
                );
            }
            if let Some(error) = &self.tiles.error {
                ui.label(error);
            }
        }
        #[cfg(windows)]
        {
            use std::fmt::Write as _;
            let mut html=format!("<!doctype html><meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; img-src https://tile.openstreetmap.org; style-src 'unsafe-inline'\"><style>body{{margin:0;background:#555}}svg{{width:100vw;height:100vh;display:block}}</style><svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 {} {}'>",rect.width(),rect.height());
            for ((z, x, y), v) in visible {
                let _=write!(html,"<image x='{}' y='{}' width='256' height='256' href='https://tile.openstreetmap.org/{z}/{x}/{y}.png'/>",v.x,v.y);
            }
            for w in dots.windows(2) {
                if w[1].0 == w[0].0 + 1 {
                    let _ = write!(
                        html,
                        "<line x1='{}' y1='{}' x2='{}' y2='{}' stroke='red' stroke-width='5'/>",
                        w[0].1.x, w[0].1.y, w[1].1.x, w[1].1.y
                    );
                }
            }
            for (ttl, p) in dots {
                let _ = write!(
                    html,
                    "<circle cx='{}' cy='{}' r='4' fill='red'/><text x='{}' y='{}'>{ttl}</text>",
                    p.x,
                    p.y,
                    p.x + 4.,
                    p.y + 14.
                );
            }
            html.push_str("</svg>");
            let p = ui.ctx().pixels_per_point();
            let bounds = wry::Rect {
                position: wry::dpi::PhysicalPosition::new(
                    (rect.left() * p) as i32,
                    (rect.top() * p) as i32,
                )
                .into(),
                size: wry::dpi::PhysicalSize::new(
                    (rect.width() * p) as u32,
                    (rect.height() * p) as u32,
                )
                .into(),
            };
            if let Some(web) = &self.web {
                web.set_bounds(bounds).map_err(|e| e.to_string())?;
                if html != self.page {
                    web.load_html(&html).map_err(|e| e.to_string())?;
                }
            } else {
                self.web = Some(
                    wry::WebViewBuilder::new()
                        .with_user_agent("Termian Network Diagnostics")
                        .with_bounds(bounds)
                        .with_html(&html)
                        .with_navigation_handler(|url| {
                            url == "about:blank" || url.starts_with("data:text/html")
                        })
                        .build_as_child(_frame)
                        .map_err(|e| e.to_string())?,
                );
            }
            self.page = html;
        }
        Ok(())
    }
}

#[cfg(not(windows))]
mod tiles {
    use super::*;
    use std::{
        collections::{HashMap, HashSet},
        io::Read,
        sync::mpsc,
        time::Duration,
    };
    type Key = (i32, i32, i32);
    pub(super) struct Tiles {
        cache: HashMap<Key, egui::TextureHandle>,
        pending: HashSet<Key>,
        failed: HashSet<Key>,
        rx: mpsc::Receiver<(Key, Result<egui::ColorImage>)>,
        tx: mpsc::Sender<(Key, Result<egui::ColorImage>)>,
        pub error: Option<String>,
    }
    impl Default for Tiles {
        fn default() -> Self {
            let (tx, rx) = mpsc::channel();
            Self {
                cache: Default::default(),
                pending: Default::default(),
                failed: Default::default(),
                rx,
                tx,
                error: None,
            }
        }
    }
    fn tile((z, x, y): Key) -> Result<egui::ColorImage> {
        let dir = dirs::cache_dir()
            .ok_or("No tile cache directory.")?
            .join("Termian/osm")
            .join(z.to_string())
            .join(x.to_string());
        let path = dir.join(format!("{y}.png"));
        let fresh = path.metadata().ok().is_some_and(|m| {
            m.len() <= 1024 * 1024
                && m.modified()
                    .ok()
                    .and_then(|v| v.elapsed().ok())
                    .is_some_and(|d| d < Duration::from_secs(7 * 86400))
        });
        let bytes = if fresh {
            std::fs::read(&path).map_err(|e| e.to_string())?
        } else {
            let response = ureq::AgentBuilder::new()
                .redirects(0)
                .timeout(Duration::from_secs(8))
                .build()
                .get(&format!("https://tile.openstreetmap.org/{z}/{x}/{y}.png"))
                .set(
                    "User-Agent",
                    "Termian Network Diagnostics (https://github.com/hahatulk/termian)",
                )
                .call()
                .map_err(|e| e.to_string())?;
            let mut bytes = Vec::new();
            response
                .into_reader()
                .take(1024 * 1024 + 1)
                .read_to_end(&mut bytes)
                .map_err(|e| e.to_string())?;
            bytes
        };
        if bytes.len() > 1024 * 1024 || bytes.get(16..24) != Some(&[0, 0, 1, 0, 0, 0, 1, 0]) {
            return Err("Invalid OSM tile dimensions.".into());
        }
        let image = image::load_from_memory_with_format(&bytes, image::ImageFormat::Png)
            .map_err(|e| e.to_string())?
            .to_rgba8();
        if !fresh {
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            termian_native::diagnostics::export(&path, &bytes)?;
        }
        Ok(egui::ColorImage::from_rgba_unmultiplied(
            [256, 256],
            image.as_raw(),
        ))
    }
    impl Tiles {
        pub fn draw(
            &mut self,
            ctx: &egui::Context,
            p: &egui::Painter,
            rect: Rect,
            visible: &[(Key, Vec2)],
        ) {
            while let Ok((key, result)) = self.rx.try_recv() {
                self.pending.remove(&key);
                match result {
                    Ok(img) => {
                        self.cache.insert(
                            key,
                            ctx.load_texture(format!("{key:?}"), img, egui::TextureOptions::LINEAR),
                        );
                    }
                    Err(e) => {
                        self.failed.insert(key);
                        self.error = Some(e);
                    }
                }
            }
            self.cache
                .retain(|k, _| visible.iter().any(|(v, _)| k == v));
            self.failed.retain(|k| visible.iter().any(|(v, _)| k == v));
            for &(key, v) in visible {
                if let Some(t) = self.cache.get(&key) {
                    p.image(
                        t.id(),
                        Rect::from_min_size(rect.min + v, Vec2::splat(256.)),
                        Rect::from_min_max(Pos2::ZERO, Pos2::new(1., 1.)),
                        Color32::WHITE,
                    );
                } else if self.pending.len() < 4
                    && !self.failed.contains(&key)
                    && self.pending.insert(key)
                {
                    let (tx, ctx) = (self.tx.clone(), ctx.clone());
                    std::thread::spawn(move || {
                        let _ = tx.send((key, tile(key)));
                        ctx.request_repaint();
                    });
                }
            }
        }
    }
}
