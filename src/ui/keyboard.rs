use crate::ui::appearance::rgb;
use gpui::{prelude::*, rgba, App, Div, FocusHandle, KeyDownEvent, Stateful, Window};
use termian_native::theme;

pub fn target(mut element: Stateful<Div>) -> Stateful<Div> {
    let style = element.style();
    let reserve = style.border_widths == Default::default();
    let bright = [theme::ACCENT, theme::ERROR]
        .iter()
        .any(|&color| style.background == Some(rgb(color).into()));
    let ring = if bright { rgba(0x192e43b3) } else { rgba(0xa8c7ff99) };
    element
        .tab_index(0)
        .when(reserve, |d| d.border_1())
        .focus(|s| s.visible().border_color(ring))
}

pub fn tab(
    event: &KeyDownEvent,
    window: &mut Window,
    cx: &mut App,
    scope: Option<&FocusHandle>,
) -> bool {
    let stroke = &event.keystroke;
    let modifiers = stroke.modifiers;
    if stroke.key != "tab" || modifiers.alt || modifiers.control || modifiers.platform {
        return false;
    }
    step(window, cx, scope, modifiers.shift);
    true
}

pub fn step(window: &mut Window, cx: &mut App, scope: Option<&FocusHandle>, backwards: bool) {
    let start = window.focused(cx);
    let advance = |window: &mut Window| {
        if backwards {
            window.focus_prev()
        } else {
            window.focus_next()
        }
    };
    advance(window);
    if let Some(scope) = scope {
        let first = window.focused(cx);
        while !scope.contains_focused(window, cx) && window.focused(cx) != start {
            advance(window);
            if window.focused(cx) == first {
                break;
            }
        }
        if !scope.contains_focused(window, cx) {
            window.focus(scope);
        }
    }
    window.prevent_default();
    cx.stop_propagation();
}
