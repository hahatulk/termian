use crate::theme;
use eframe::egui::{self, Color32, FontData, FontDefinitions, FontFamily, Stroke};

pub fn color(value: u32) -> Color32 {
    Color32::from_rgb((value >> 16) as u8, (value >> 8) as u8, value as u8)
}

pub fn apply(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    fonts.font_data.insert(
        theme::UI_FONT.into(),
        FontData::from_static(include_bytes!("../assets/fonts/CircularXX-Book.ttf")),
    );
    fonts
        .families
        .entry(FontFamily::Proportional)
        .or_default()
        .insert(0, theme::UI_FONT.into());
    ctx.set_fonts(fonts);

    ctx.set_theme(egui::Theme::Dark);
    let mut v = egui::Visuals::dark();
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
            theme::SIDEBAR,
            theme::SURFACE_ACTIVE,
            theme::TEXT,
        ),
        (
            &mut v.widgets.inactive,
            theme::SURFACE,
            theme::SURFACE,
            theme::TEXT,
        ),
        (
            &mut v.widgets.hovered,
            theme::SURFACE_ACTIVE,
            theme::INPUT,
            theme::TEXT,
        ),
        (
            &mut v.widgets.active,
            theme::INPUT,
            theme::ACCENT,
            theme::TEXT,
        ),
        (
            &mut v.widgets.open,
            theme::SURFACE_ACTIVE,
            theme::INPUT,
            theme::TEXT,
        ),
    ] {
        state.bg_fill = color(background);
        state.weak_bg_fill = color(background);
        state.bg_stroke = Stroke::new(1.0_f32, color(border));
        state.fg_stroke = Stroke::new(1.0_f32, color(text));
        state.rounding = egui::Rounding::same(5.0);
    }
    ctx.set_visuals(v);
    ctx.style_mut(|s| {
        s.spacing.item_spacing = egui::vec2(8.0, 6.0);
        s.spacing.button_padding = egui::vec2(9.0, 5.0);
    });
}
