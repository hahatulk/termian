use crate::ui::appearance::rgb;
use gpui::{prelude::*, rgba, Div, Rgba, Stateful, StyleRefinement};
use termian_native::theme;

fn tint(alpha: u8) -> Rgba {
    rgba(if super::appearance::light() { u32::from(alpha) } else { 0xffffff00 | u32::from(alpha) })
}

pub(super) fn hover(style: StyleRefinement) -> StyleRefinement {
    style.bg(tint(theme::HOVER_ALPHA))
}

pub(crate) fn hover_on(background: u32) -> Rgba {
    rgb(background).blend(tint(theme::HOVER_ALPHA))
}

pub(super) fn press_on(background: u32) -> Rgba {
    rgb(background).blend(tint(theme::PRESS_ALPHA))
}

pub(crate) trait PointerFeedback {
    fn pointer_feedback(self, hover: Rgba, pressed: Rgba) -> Self;
    fn surface_feedback(self, background: u32) -> Self;
    fn icon_feedback(self) -> Self;
    fn menu_feedback(self, destructive: bool) -> Self;
}

impl PointerFeedback for Stateful<Div> {
    fn pointer_feedback(self, hover: Rgba, pressed: Rgba) -> Self {
        super::keyboard::target(self).cursor_pointer()
            .hover(|s| s.bg(hover))
            .active(|s| s.bg(pressed))
    }

    fn surface_feedback(self, background: u32) -> Self {
        self.pointer_feedback(hover_on(background), press_on(background))
    }

    fn icon_feedback(self) -> Self {
        self.pointer_feedback(tint(theme::HOVER_ALPHA), tint(theme::PRESS_ALPHA))
    }

    fn menu_feedback(self, destructive: bool) -> Self {
        if destructive {
            self.pointer_feedback(rgba(0xf25e6114), rgba(0xf25e6124))
        } else {
            self.icon_feedback()
        }
    }
}
