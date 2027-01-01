use crate::theme;
use eframe::egui::{self, Color32, FontData, FontDefinitions, FontFamily, Stroke};

type Palette = (bool, Vec<(u32, u32)>);

static PALETTE: std::sync::LazyLock<Palette> = std::sync::LazyLock::new(|| {
    std::env::var("TERMIAN_WINDOW_PALETTE").ok()
        .and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default()
});


pub fn color(value: u32) -> Color32 {

    let value = PALETTE.1.iter().find(|(k, _)| *k == value).map_or(value, |(_, color)| *color);
    Color32::from_rgb((value >> 16) as u8, (value >> 8) as u8, value as u8)
}

pub fn apply(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    fonts.font_data.insert(
        theme::UI_FONT.into(),
        FontData::from_static(include_bytes!("../assets/fonts/Manrope-650.ttf")),
    );
    fonts
        .families
        .entry(FontFamily::Proportional)
        .or_default()
        .insert(0, theme::UI_FONT.into());
    ctx.set_fonts(fonts);

    ctx.set_theme(if PALETTE.0 { egui::Theme::Light } else { egui::Theme::Dark });
    let mut v = if PALETTE.0 { egui::Visuals::light() } else { egui::Visuals::dark() };
    v.window_rounding = egui::Rounding::same(22.);
    v.menu_rounding = egui::Rounding::same(16.);
    v.panel_fill = color(theme::BACKGROUND);
    v.window_fill = color(theme::SURFACE);
    v.faint_bg_color = color(theme::SIDEBAR);
    v.extreme_bg_color = color(theme::INPUT);
    v.window_stroke = Stroke::new(1.0_f32, color(theme::SURFACE_ACTIVE));
    v.selection.bg_fill = color(theme::CONNECTING);
    v.selection.stroke = Stroke::new(1.0_f32, color(theme::ACCENT));
    v.window_shadow.color = color(theme::SIDEBAR).gamma_multiply(0.55);
    v.hyperlink_color = color(theme::ACCENT);
    v.error_fg_color = color(theme::ERROR);
    for (state, background, border, text) in [
        (
            &mut v.widgets.noninteractive,
            color(theme::SIDEBAR),
            theme::SURFACE_ACTIVE,
            theme::TEXT,
        ),
        (
            &mut v.widgets.inactive,
            color(theme::SURFACE),
            theme::SURFACE,
            theme::TEXT,
        ),
        (
            &mut v.widgets.hovered,
            Color32::from_white_alpha(theme::HOVER_ALPHA),
            theme::INPUT,
            theme::TEXT,
        ),
        (
            &mut v.widgets.active,
            Color32::from_white_alpha(theme::PRESS_ALPHA),
            theme::ACCENT,
            theme::TEXT,
        ),
        (
            &mut v.widgets.open,
            color(theme::SURFACE_ACTIVE),
            theme::INPUT,
            theme::TEXT,
        ),
    ] {
        state.bg_fill = background;
        state.weak_bg_fill = background;
        state.bg_stroke = Stroke::new(1.0_f32, color(border));
        state.fg_stroke = Stroke::new(1.0_f32, color(text));
        state.rounding = egui::Rounding::same(10.0);
    }
    ctx.set_visuals(v);
    ctx.style_mut(|s| {
        s.spacing.window_margin = egui::Margin::same(12.0);
        s.spacing.menu_margin = egui::Margin::same(6.0);
        s.spacing.item_spacing = egui::vec2(8.0, 6.0);
        s.spacing.button_padding = egui::vec2(11.0, 6.0);
    });
}
