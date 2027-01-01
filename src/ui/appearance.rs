use super::dialog::{button, Kind};
use super::settings::{section, Field, SettingsWindow};
use super::settings_terminal::{heading, label};
use gpui::{div, prelude::*, px, AnyElement, Context, Div, Rgba, SharedString, StyledImage};
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    sync::Arc,
};
use termian_native::{
    language::text as tr,
    terminal_settings::{Appearance, TerminalSettings},
    theme::*,
};

const UI: [u32; 8] = [ACCENT, BACKGROUND, SIDEBAR, SURFACE, INPUT, SURFACE_ACTIVE, TEXT, TEXT_MUTED];
const LIGHT: [u32; 8] = [0x175e9d, 0xf4f6fa, 0xe6edf5, 0xffffff, 0xe1e8f1, 0xc0dbf8, 0x182634, 0x43556a];

fn base(a: &Appearance, i: usize) -> u32 {
    a.colors[i].unwrap_or(if a.light { LIGHT[i] } else { UI[i] }) & 0xffffff
}
pub(super) fn parse_color(value: &str) -> Option<u32> {
    if value.len() != 6 || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(value, 16).ok()
}
fn adjusted(color: u32, a: &Appearance) -> u32 {
    let b = a.brightness.clamp(60, 150) as f32 / 100.;
    let s = a.saturation.min(200) as f32 / 100.;
    let gray = (((color >> 16) & 255) * 299 + ((color >> 8) & 255) * 587 + (color & 255) * 114) as f32 / 1000.;
    let channel = |shift: u32| {
        let v = ((color >> shift) & 255) as f32;
        (((gray + (v - gray) * s) * b).round().clamp(0., 255.) as u32) << shift
    };
    channel(16) | channel(8) | channel(0)
}

#[derive(Default)]
struct Wallpaper {
    source: Option<(PathBuf, u8)>,
    image: Option<Arc<gpui::Image>>,
    loading: bool,
}
thread_local! {
    static ACTIVE:RefCell<Appearance>=RefCell::new(Appearance::default());
    static IMAGES:RefCell<[Wallpaper;2]>=RefCell::new(Default::default());
}

pub(super) fn colors(a: &Appearance) {
    ACTIVE.with_borrow_mut(|current| {
        if current != a {
            current.clone_from(a)
        }
    });
}

pub(crate) fn light() -> bool {
    ACTIVE.with_borrow(|a| a.light)
}
pub(crate) fn window_palette() -> String {
    let palette =
        [BACKGROUND, SIDEBAR, SURFACE, SURFACE_ACTIVE, INPUT, TEXT, TEXT_MUTED, ACCENT, ON_ACCENT, ERROR, CONNECTING]
            .map(|v| (v, u32::from(rgb(v)) >> 8));
    serde_json::to_string(&(light(), palette)).unwrap()
}

pub(crate) fn reduce_motion() -> bool {
    ACTIVE.with_borrow(|a| a.reduce_motion)
}

pub(crate) fn rgb(value: u32) -> Rgba {
    ACTIVE.with_borrow(|a| {
        let color = match value {
            ON_ACCENT if a.light || a.colors[0].is_some() => {
                let v = adjusted(base(a, 0), a);
                return gpui::rgb(if (v >> 16) * 299 + ((v >> 8) & 255) * 587 + (v & 255) * 114 > 145000 {
                    0x101924
                } else {
                    0xffffff
                });
            }
            WARM | CONNECTING if a.light => 0xe3eff2,
            HOVER if a.light => 0xcddbe8,
            ERROR if a.light => 0x9b2325,
            CONNECTING_TEXT if a.light => 0x17603a,
            _ => match UI.iter().position(|v| *v == value) {
                Some(i) => base(a, i),
                None if matches!(value, ON_ACCENT | WARM | HOVER | CONNECTING | CONNECTING_TEXT | ERROR) => value,
                None => return gpui::rgb(value),
            },
        };
        let mut out = gpui::rgb(adjusted(color, a));
        if matches!(value, SIDEBAR | SURFACE | INPUT | SURFACE_ACTIVE | WARM) {
            out.a = 1. - a.transparency.min(80) as f32 / 100.;
        }
        out
    })
}
pub(crate) fn chrome(background: u32) -> Chrome {
    ACTIVE.with_borrow(|a| {
        if a.light
            || a.colors.iter().any(Option::is_some)
            || a.brightness != 100
            || a.saturation != 100
            || a.transparency != 0
        {
            Chrome {
                bar: SIDEBAR,
                tab: SURFACE,
                tab_active: SURFACE_ACTIVE,
                panel: SIDEBAR,
                input: INPUT,
                divider: HOVER,
                text: TEXT,
                muted: TEXT_MUTED,
            }
        } else {
            Chrome::from_terminal(background)
        }
    })
}

fn render_image(path: &Path, blur: u8) -> Option<Arc<gpui::Image>> {
    let reader = image::ImageReader::open(path).ok()?.with_guessed_format().ok()?;
    if !matches!(reader.format(), Some(image::ImageFormat::Png | image::ImageFormat::Jpeg)) {
        return None;
    }
    let (w, h) = reader.into_dimensions().ok()?;
    if u64::from(w) * u64::from(h) > 48_000_000 {
        return None;
    }
    let mut image = image::open(path).ok()?;
    if w > 2560 || h > 2560 {
        image = image.thumbnail(2560, 2560);
    }
    if blur > 0 {
        image = image.thumbnail(1280, 1280).fast_blur(blur.min(32) as f32);
    }
    let mut bytes = std::io::Cursor::new(Vec::new());
    image.write_to(&mut bytes, image::ImageFormat::Png).ok()?;
    Some(Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Png, bytes.into_inner())))
}
pub(crate) fn apply(a: &Appearance, cx: &mut Context<crate::Shell>) {
    colors(a);
    for (i, path) in a.wallpaper.iter().enumerate() {
        let source = path.clone().map(|p| (p, a.blur));
        let changed = IMAGES.with_borrow_mut(|images| {
            if images[i].source == source {
                return false;
            }
            images[i] = Wallpaper { source: source.clone(), image: None, loading: source.is_some() };
            true
        });
        if !changed {
            continue;
        }
        let Some((path, blur)) = source.clone() else { continue };
        let task = cx.background_spawn(async move { render_image(&path, blur) });
        cx.spawn(async move |this, cx| {
            let image = task.await;
            IMAGES.with_borrow_mut(|images| {
                if images[i].source == source {
                    images[i].image = image;
                    images[i].loading = false;
                }
            });
            let _ = this.update(cx, |_, cx| cx.refresh_windows());
        })
        .detach();
    }
}

pub(crate) fn wallpaper(i: usize) -> Option<AnyElement> {
    let image = IMAGES.with_borrow(|images| images[i].image.clone())?;
    let opacity = ACTIVE.with_borrow(|a| a.intensity[i].min(100) as f32 / 100.);
    Some(
        gpui::img(image)
            .absolute()
            .inset_0()
            .size_full()
            .object_fit(gpui::ObjectFit::Cover)
            .opacity(opacity)
            .into_any_element(),
    )
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(super) enum Adjustment {
    LineHeight,
    Brightness,
    Saturation,
    Transparency,
    Blur,
    Intensity(usize),
}
impl Adjustment {
    fn properties(self, t: &TerminalSettings) -> (&'static str, u16, u16, u16) {
        let a = &t.appearance;
        match self {
            Self::LineHeight => ("Line height", t.line_height, 100, 220),
            Self::Brightness => ("Brightness", a.brightness.into(), 60, 150),
            Self::Saturation => ("Saturation", a.saturation.into(), 0, 200),
            Self::Transparency => ("Panel transparency", a.transparency.into(), 0, 80),
            Self::Blur => ("Wallpaper blur", a.blur.into(), 0, 32),
            Self::Intensity(i) => ("Wallpaper intensity", a.intensity[i].into(), 0, 100),
        }
    }
    pub(super) fn set(self, t: &mut TerminalSettings, value: u16) {
        let (_, _, min, max) = self.properties(t);
        let value = value.clamp(min, max);
        let a = &mut t.appearance;
        match self {
            Self::LineHeight => t.line_height = value,
            Self::Brightness => a.brightness = value as u8,
            Self::Saturation => a.saturation = value as u8,
            Self::Transparency => a.transparency = value as u8,
            Self::Blur => a.blur = value as u8,
            Self::Intensity(i) => a.intensity[i] = value as u8,
        }
    }
}

impl SettingsWindow {
    pub(super) fn adjustment(&self, control: Adjustment, t: &TerminalSettings, cx: &mut Context<Self>) -> AnyElement {
        let (name, value, min, max) = control.properties(t);
        let suffix = if control == Adjustment::Blur { "px" } else { "%" };
        div()
            .mt_2()
            .flex()
            .items_center()
            .justify_between()
            .child(label(&format!("{} ({min}..{max})", tr(name))))
            .child(self.text_field(
                Field::Adjustment(control),
                &format!("appearance-{control:?}"),
                value.to_string(),
                Some(suffix.into()),
                Some(88.),
                cx,
            ))
            .into_any_element()
    }

    pub(super) fn appearance(&self, t: &TerminalSettings, cx: &mut Context<Self>) -> Div {
        let a = &t.appearance;
        let mut rows = vec![
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(heading(tr("Appearance")))
                .child(button("reset-appearance", tr("Reset"), Kind::Regular, false).on_click(cx.listener(
                    |settings, _, _, cx| {
                        settings.editing = None;
                        settings.change(cx, |t| t.appearance = Appearance::default());
                    },
                )))
                .into_any_element(),
            self.switch_row("appearance-light", tr("Light theme"), a.light, |t, v| t.appearance.light = v, cx),
            self.switch_row(
                "appearance-motion",
                tr("Disable animations"),
                a.reduce_motion,
                |t, v| t.appearance.reduce_motion = v,
                cx,
            ),
            self.switch_row(
                "appearance-compact",
                tr("Compact server list"),
                a.compact,
                |t, v| t.appearance.compact = v,
                cx,
            ),
        ];
        for (i, name) in
            ["Accent", "Background", "Panels", "Cards", "Input fields", "Selection", "Text", "Secondary text"]
                .into_iter()
                .enumerate()
        {
            let color = base(a, i);
            let id = format!("appearance-color-{i}");
            rows.push(
                div()
                    .mt_2()
                    .flex()
                    .gap_2()
                    .items_center()
                    .child(
                        div().size(px(20.)).rounded_md().border_1().border_color(rgb(TEXT_MUTED)).bg(gpui::rgb(color)),
                    )
                    .child(label(tr(name)))
                    .child(div().flex_1())
                    .child(self.text_field(Field::Color(i), &id, format!("#{color:06X}"), None, Some(105.), cx))
                    .child(
                        div()
                            .id(SharedString::from(format!("reset-{id}")))
                            .cursor_pointer()
                            .text_color(rgb(ACCENT))
                            .child(tr("Reset"))
                            .on_click(cx.listener(move |settings, _, _, cx| {
                                settings.editing = None;
                                settings.change(cx, move |t| t.appearance.colors[i] = None);
                            })),
                    )
                    .into_any_element(),
            );
        }
        for control in [Adjustment::Brightness, Adjustment::Saturation, Adjustment::Transparency, Adjustment::Blur] {
            rows.push(self.adjustment(control, t, cx));
        }
        for (i, name) in ["Interface wallpaper", "Terminal wallpaper"].into_iter().enumerate() {
            let failed = IMAGES
                .with_borrow(|images| images[i].source.is_some() && images[i].image.is_none() && !images[i].loading);
            let path = a.wallpaper[i].as_deref();
            rows.push(
                div()
                    .mt_3()
                    .flex()
                    .gap_2()
                    .items_center()
                    .child(label(tr(name)))
                    .child(div().flex_1().min_w_0().truncate().child(if failed {
                        tr("Cannot open image").to_owned()
                    } else {
                        path.and_then(Path::file_name).unwrap_or_default().to_string_lossy().into_owned()
                    }))
                    .child(button(name, tr("Image…"), Kind::Regular, false).on_click(cx.listener(
                        move |settings, _, _, cx| {
                            if let Some(path) =
                                rfd::FileDialog::new().add_filter("PNG/JPEG", &["png", "jpg", "jpeg"]).pick_file()
                            {
                                settings.change(cx, move |t| t.appearance.wallpaper[i] = Some(path));
                            }
                        },
                    )))
                    .when(path.is_some(), |d| {
                        d.child(
                            button(
                                if i == 0 { "clear-ui-wallpaper" } else { "clear-terminal-wallpaper" },
                                tr("Clear"),
                                Kind::Regular,
                                false,
                            )
                            .on_click(cx.listener(move |settings, _, _, cx| {
                                settings.change(cx, move |t| t.appearance.wallpaper[i] = None)
                            })),
                        )
                    })
                    .into_any_element(),
            );
            rows.push(self.adjustment(Adjustment::Intensity(i), t, cx));
        }
        section(rows)
    }
}
