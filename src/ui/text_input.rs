use termian_native::language::text as tr;
use std::cell::Cell;
use std::fmt::Debug;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Range;

use crate::ui::appearance::rgb;
use gpui::{
    anchored, canvas, deferred, div, fill, point, prelude::*, px, rgba, size, App, Bounds, ClipboardItem,
    ContentMask, Context, Div, EntityId, Global, HighlightStyle, Keystroke, Modifiers, MouseButton,
    MouseDownEvent, Pixels, Point, SharedString, Stateful, StyledText, TextRun, Window,
};
use termian_native::theme;

use super::dialog::Key;
use super::host_editor::menu_panel;
use super::pointer::PointerFeedback;

#[derive(Clone, Copy)]
pub enum Mode {
    Line,
    Secret,
    Multiline,
    PrivateKey,
}

#[derive(Clone, PartialEq, Eq)]
struct Id(EntityId, String);

impl Id {
    fn new<T: 'static>(key: impl Debug, cx: &Context<T>) -> Self {
        Self(cx.entity_id(), format!("{key:?}"))
    }
}

#[derive(Default)]
struct Inputs {
    id: Option<Id>,
    editor: Editor,
    menu: Option<(Id, Point<Pixels>)>,
    pressed: Option<Id>,
    hit: Option<Hit>,
}

struct Hit {
    fingerprint: u64,
    offset: usize,
    scroll: Pixels,
    wrap_start: bool,
}

impl Global for Inputs {}

pub fn reset(cx: &mut App) {
    if cx
        .try_global::<Inputs>()
        .is_some_and(|state| state.id.is_some() || state.menu.is_some() || state.pressed.is_some())
    {
        cx.set_global(Inputs::default());
    }
}

#[derive(Default)]
struct Editor {
    fingerprint: u64,
    anchor: usize,
    cursor: usize,
    scroll: Cell<Pixels>,
    wrap_start: bool,
    undo: Vec<(String, usize, usize)>,
    redo: Vec<(String, usize, usize)>,
}

fn fingerprint(value: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

impl Editor {
    fn new(value: &str) -> Self {
        Self {
            fingerprint: fingerprint(value),
            anchor: value.len(),
            cursor: value.len(),
            ..Self::default()
        }
    }

    fn selection(&self) -> Range<usize> {
        self.anchor.min(self.cursor)..self.anchor.max(self.cursor)
    }

    fn move_to(&mut self, cursor: usize, extend: bool) {
        self.cursor = cursor;
        self.wrap_start = false;
        if !extend {
            self.anchor = cursor;
        }
    }

    fn remember(
        history: &mut Vec<(String, usize, usize)>,
        value: &str,
        anchor: usize,
        cursor: usize,
    ) {
        if value.len() > 128 * 1024 {
            history.clear();
            return;
        }
        if history.len() == 24 {
            history.remove(0);
        }
        history.push((value.to_owned(), anchor, cursor));
    }

    fn replace(
        &mut self,
        value: &mut String,
        range: Range<usize>,
        text: &str,
        secret: bool,
    ) -> bool {
        if value[range.clone()] == *text {
            self.move_to(range.start + text.len(), false);
            return false;
        }
        if !secret {
            Self::remember(&mut self.undo, value, self.anchor, self.cursor);
            self.redo.clear();
        }
        let end = range.start + text.len();
        value.replace_range(range, text);
        self.move_to(end, false);
        true
    }

    fn restore(&mut self, value: &mut String, undo: bool) -> bool {
        let (from, to) = if undo {
            (&mut self.undo, &mut self.redo)
        } else {
            (&mut self.redo, &mut self.undo)
        };
        let Some((text, anchor, cursor)) = from.pop() else {
            return false;
        };
        Self::remember(to, value, self.anchor, self.cursor);
        *value = text;
        self.anchor = anchor;
        self.move_to(cursor, true);
        true
    }
}

fn step(value: &str, cursor: usize, right: bool, word: bool) -> usize {
    let class = |ch: char| {
        if ch.is_whitespace() {
            0
        } else if ch.is_alphanumeric() || ch == '_' {
            1
        } else {
            2
        }
    };
    let mut chars: Box<dyn Iterator<Item = (usize, char)>> = if right {
        Box::new(
            value[cursor..]
                .char_indices()
                .map(move |(i, c)| (cursor + i + c.len_utf8(), c)),
        )
    } else {
        Box::new(value[..cursor].char_indices().rev())
    };
    let Some((mut end, first)) = chars.next() else {
        return cursor;
    };
    if word {
        let mut group = class(first);
        for (at, ch) in chars {
            let next = class(ch);
            if next != group {
                if group == 0 {
                    group = next;
                } else {
                    break;
                }
            }
            end = at;
        }
    }
    end
}

fn line_edge(value: &str, cursor: usize, right: bool) -> usize {
    if right {
        value[cursor..]
            .find('\n')
            .map_or(value.len(), |i| cursor + i)
    } else {
        value[..cursor].rfind('\n').map_or(0, |i| i + 1)
    }
}

fn vertical(value: &str, cursor: usize, down: bool) -> usize {
    let start = line_edge(value, cursor, false);
    let column = value[start..cursor].chars().count();
    let next = if down {
        let end = line_edge(value, cursor, true);
        if end == value.len() {
            return end;
        }
        end + 1
    } else if start > 0 {
        line_edge(value, start - 1, false)
    } else {
        return 0;
    };
    let end = line_edge(value, next, true);
    next + value[next..end]
        .char_indices()
        .nth(column)
        .map_or(end - next, |(i, _)| i)
}

pub fn command(key: &Keystroke) -> bool {
    (key.modifiers.platform || key.modifiers.control) && !key.modifiers.alt
}

fn typed_text(stroke: &Keystroke) -> Option<&str> {
    let mods = stroke.modifiers;
    if mods.platform || (mods.control && !mods.alt) {
        return None;
    }
    stroke.key_char.as_deref()
        .or_else(|| (stroke.key == "space" && !mods.alt && !mods.function).then_some(" "))
        .filter(|text| !text.chars().any(char::is_control))
}

pub fn edit<T: 'static>(
    key: impl Debug,
    value: Option<&mut String>,
    stroke: &Keystroke,
    mode: Mode,
    cx: &mut Context<T>,
) -> Key {
    let id = Id::new(key, cx);
    let mut cmd = command(stroke);
    let shift = stroke.modifiers.shift;
    let multiline = matches!(mode, Mode::Multiline | Mode::PrivateKey);
    let secret = matches!(mode, Mode::Secret);
    let remember = !matches!(mode, Mode::Secret | Mode::PrivateKey);
    let name = match (stroke.key.as_str(), stroke.modifiers.control, shift) {
        ("a" | "A" | "ф" | "Ф", _, _) if cmd => "a",
        ("c" | "C" | "с" | "С", _, _) if cmd => "c",
        ("v" | "V" | "м" | "М", _, _) if cmd => "v",
        ("x" | "X" | "ч" | "Ч", _, _) if cmd => "x",
        ("z" | "Z" | "я" | "Я", _, _) if cmd => "z",
        ("y" | "Y" | "н" | "Н", _, _) if cmd => "y",
        ("insert", true, false) => "c",
        ("insert", false, true) => {
            cmd = true;
            "v"
        }
        ("delete", false, true) if !stroke.modifiers.platform => {
            cmd = true;
            "x"
        }
        (name, _, _) => name,
    };
    match name {
        "escape" => {
            reset(cx);
            return Key::Escape;
        }
        "enter" if !multiline => {
            reset(cx);
            return Key::Enter;
        }
        _ => {}
    }
    let Some(value) = value else {
        return Key::Ignored;
    };
    let paste = (cmd && name == "v")
        .then(|| cx.read_from_clipboard().and_then(|item| item.text()))
        .flatten();
    let mut copied = None;
    let state = cx.default_global::<Inputs>();
    let hash = fingerprint(value);
    if state.id.as_ref() != Some(&id) || state.editor.fingerprint != hash {
        state.id = Some(id);
        state.editor = Editor::new(value);
    }
    let editor = &mut state.editor;
    let range = editor.selection();
    let word = stroke.modifiers.alt || (stroke.modifiers.control && !stroke.modifiers.platform);
    let changed = match name {
        "a" if cmd => {
            editor.anchor = 0;
            editor.cursor = value.len();
            false
        }
        "c" | "x" if cmd => {
            if secret || range.is_empty() {
                false
            } else {
                copied = Some(value[range.clone()].to_owned());
                name == "x" && editor.replace(value, range, "", !remember)
            }
        }
        "v" if cmd => {
            if let Some(paste) = paste {
                if multiline {
                    let paste = paste.replace("\r\n", "\n").replace('\r', "\n");
                    editor.replace(value, range, &paste, !remember)
                } else {
                    editor.replace(value, range, paste.lines().next().unwrap_or(""), !remember)
                }
            } else {
                false
            }
        }
        "z" | "y" if cmd => remember && editor.restore(value, name == "z" && !shift),
        "left" | "right" => {
            let right = name == "right";
            let cursor = if stroke.modifiers.platform {
                line_edge(value, editor.cursor, right)
            } else if !shift && !range.is_empty() {
                if right { range.end } else { range.start }
            } else {
                step(value, editor.cursor, right, word)
            };
            editor.move_to(cursor, shift);
            false
        }
        "up" | "down" if multiline => {
            let down = name == "down";
            let cursor = if stroke.modifiers.platform {
                if down { value.len() } else { 0 }
            } else {
                vertical(value, editor.cursor, down)
            };
            editor.move_to(cursor, shift);
            false
        }
        "home" | "end" => {
            let end = name == "end";
            let cursor = if cmd {
                if end { value.len() } else { 0 }
            } else {
                line_edge(value, editor.cursor, end)
            };
            editor.move_to(cursor, shift);
            false
        }
        "backspace" | "delete" => {
            let range = if range.is_empty() {
                let other = if stroke.modifiers.platform {
                    line_edge(value, editor.cursor, name == "delete")
                } else {
                    step(value, editor.cursor, name == "delete", word)
                };
                editor.cursor.min(other)..editor.cursor.max(other)
            } else {
                range
            };
            editor.replace(value, range, "", !remember)
        }
        "enter" if multiline && !cmd => editor.replace(value, range, "\n", !remember),
        _ => {
            let Some(text) = typed_text(stroke) else { return Key::Ignored };
            editor.replace(value, range, text, !remember)
        }
    };
    editor.fingerprint = fingerprint(value);
    state.menu = None;
    if let Some(copied) = copied {
        cx.write_to_clipboard(ClipboardItem::new_string(copied));
    }
    cx.stop_propagation();
    cx.notify();
    if changed { Key::Edited } else { Key::Ignored }
}

fn hit_test(window: &mut Window, id: Id, locate: impl Fn(Point<Pixels>) -> Option<Hit> + 'static) {
    window.on_mouse_event(move |event: &MouseDownEvent, phase, _, cx| {
        if phase.capture()
            && event.button == MouseButton::Left
            && cx
                .try_global::<Inputs>()
                .is_some_and(|state| state.pressed.as_ref() == Some(&id))
        {
            if let Some(hit) = locate(event.position) {
                cx.global_mut::<Inputs>().hit = Some(hit);
            }
        }
    });
}

fn line(
    id: Id,
    hash: u64,
    value: &str,
    placeholder: &str,
    focused: bool,
    secret: bool,
    selection: Range<usize>,
    cursor: usize,
) -> Div {
    let placeholder_shown = value.is_empty();
    let offsets = secret.then(|| {
        value
            .char_indices()
            .map(|(i, _)| i)
            .chain([value.len()])
            .collect::<Vec<_>>()
    });
    let (text, selection, cursor) = if placeholder_shown {
        (placeholder.to_owned(), 0..0, 0)
    } else if secret {
        let index = |offset| value[..offset].chars().count() * '•'.len_utf8();
        (
            "•".repeat(value.chars().count()),
            index(selection.start)..index(selection.end),
            index(cursor),
        )
    } else {
        (value.replace(['\r', '\n'], " "), selection, cursor)
    };
    let text = SharedString::from(text);
    let color = rgb(if placeholder_shown {
        theme::TEXT_MUTED
    } else {
        theme::TEXT
    })
    .into();
    let caret_width = px(1.5);
    div().flex_1().min_w_0().h(px(20.)).child(
        canvas(
            move |_, window, _| {
                let style = window.text_style();
                let font_size = style.font_size.to_pixels(window.rem_size());
                let run = TextRun {
                    len: text.len(),
                    font: style.font(),
                    color,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                window
                    .text_system()
                    .shape_line(text, font_size, &[run], None)
            },
            move |bounds, text, window, cx| {
                let cursor_x = if placeholder_shown {
                    px(0.)
                } else {
                    text.x_for_index(cursor)
                };
                let scroll = if focused {
                    let width = (bounds.size.width - caret_width).max(px(0.));
                    let minimum = (cursor_x - width).max(px(0.));
                    let editor = cx
                        .try_global::<Inputs>()
                        .filter(|s| s.id.as_ref() == Some(&id) && s.editor.fingerprint == hash)
                        .map(|s| &s.editor);
                    if let Some(editor) = editor {
                        let scroll = editor
                            .scroll
                            .get()
                            .max(minimum)
                            .min(cursor_x)
                            .min((text.width - width).max(px(0.)));
                        editor.scroll.set(scroll);
                        scroll
                    } else {
                        minimum
                    }
                } else {
                    px(0.)
                };
                let origin = point(bounds.left() - scroll, bounds.top());
                let text_origin = point(
                    origin.x
                        + if placeholder_shown && focused {
                            px(3.)
                        } else {
                            px(0.)
                        },
                    origin.y,
                );
                window.with_content_mask(Some(ContentMask { bounds }), |window| {
                    if focused && !selection.is_empty() {
                        let a = text.x_for_index(selection.start);
                        let b = text.x_for_index(selection.end);
                        window.paint_quad(fill(
                            Bounds::new(
                                point(origin.x + a.min(b), origin.y),
                                size((b - a).abs(), bounds.size.height),
                            ),
                            rgba(0x5372e866),
                        ));
                    }
                    let _ = text.paint(text_origin, bounds.size.height, window, cx);
                    if focused && selection.is_empty() {
                        window.paint_quad(fill(
                            Bounds::new(
                                point(origin.x + cursor_x, origin.y + px(2.)),
                                size(caret_width, px(16.)),
                            ),
                            rgb(theme::TEXT),
                        ));
                    }
                });
                hit_test(window, id, move |at| {
                    let hit = |offset| {
                        Some(Hit {
                            fingerprint: hash,
                            offset,
                            scroll,
                            wrap_start: false,
                        })
                    };
                    if placeholder_shown {
                        return hit(0);
                    }
                    let x = at.x - origin.x;
                    let mut index = text.closest_index_for_x(x);
                    if index == text.len() {
                        if let Some(last) = text.index_for_x(x) {
                            if x - text.x_for_index(last) < text.width - x {
                                index = last;
                            }
                        }
                    }
                    hit(match &offsets {
                        Some(offsets) => offsets[index / '•'.len_utf8()],
                        None => index,
                    })
                });
            },
        )
        .size_full(),
    )
}

fn multiline_index(layout: &gpui::TextLayout, at: Point<Pixels>) -> Option<usize> {
    let line = layout.line_layout_for_index(0)?;
    let height = layout.line_height();
    let position = at - layout.bounds().origin;
    let index = match line.closest_index_for_position(position, height) {
        Ok(index) => index,
        Err(edge) => return Some(edge),
    };
    if index == line.len() {
        let last = line.index_for_position(position, height).ok()?;
        let left = line.position_for_index(last, height)?;
        let right = line.position_for_index(index, height)?;
        let x = if left.y == right.y { left.x } else { px(0.) };
        if position.x - x < right.x - position.x {
            return Some(last);
        }
    }
    Some(index)
}

pub fn text<T: 'static>(
    key: impl Debug,
    value: &str,
    placeholder: &str,
    focused: bool,
    mode: Mode,
    cx: &Context<T>,
) -> Div {
    let id = Id::new(key, cx);
    let hash = fingerprint(value);
    let (range, cursor, wrap_start) = cx
        .try_global::<Inputs>()
        .filter(|state| focused && state.id.as_ref() == Some(&id) && state.editor.fingerprint == hash)
        .map_or((value.len()..value.len(), value.len(), false), |state| {
            (
                state.editor.selection(),
                state.editor.cursor,
                state.editor.wrap_start,
            )
        });
    if matches!(mode, Mode::Line | Mode::Secret) {
        return line(
            id,
            hash,
            value,
            placeholder,
            focused,
            matches!(mode, Mode::Secret),
            range,
            cursor,
        );
    }
    let mut at = 0;
    let mut column = div().min_w_0().flex().flex_col().text_color(rgb(theme::TEXT));
    let len = value.len();
    for line in value.split('\n') {
        let start = at;
        let end = start + line.len();
        let show_newline = focused && range.start <= end && range.end > end;
        let shown = if value.is_empty() && !placeholder.is_empty() {
            placeholder.to_owned()
        } else if line.is_empty() || show_newline {
            format!("{line} ")
        } else {
            line.to_owned()
        };
        let selection = range.start.clamp(start, end) - start
            ..range.end.clamp(start, end) - start + usize::from(show_newline);
        let highlight = HighlightStyle {
            background_color: Some(rgba(0x5372e866).into()),
            ..Default::default()
        };
        let text = StyledText::new(shown)
            .with_highlights((focused && !selection.is_empty()).then_some((selection, highlight)));
        let layout = text.layout().clone();
        let caret = focused && range.is_empty() && (start..=end).contains(&cursor);
        let row_id = id.clone();
        let paint = canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                if caret {
                    if let Some(mut position) = layout.position_for_index(cursor - start) {
                        if wrap_start
                            && layout
                                .position_for_index(cursor - start + 1)
                                .is_some_and(|next| next.y > position.y)
                        {
                            position = point(layout.bounds().left(), position.y + layout.line_height());
                        }
                        window.paint_quad(fill(
                            Bounds::new(position, size(px(1.5), layout.line_height())),
                            rgb(theme::TEXT),
                        ));
                    }
                }
                hit_test(window, row_id, move |at| {
                    let hit = |offset, wrap_start| Hit {
                        fingerprint: hash,
                        offset,
                        scroll: px(0.),
                        wrap_start,
                    };
                    if at.y < bounds.top() {
                        return (start == 0).then(|| hit(0, false));
                    }
                    if at.y >= bounds.bottom() {
                        return (end == len).then(|| hit(len, false));
                    }
                    let index = multiline_index(&layout, at)?.min(end - start);
                    let wrap_start = layout
                        .position_for_index(index)
                        .is_some_and(|p| at.y >= p.y + layout.line_height());
                    Some(hit(start + index, wrap_start))
                });
            },
        )
        .absolute()
        .inset_0();
        column = column.child(
            div()
                .relative()
                .flex_none()
                .min_h(px(16.))
                .min_w_0()
                .when(value.is_empty(), |d| d.text_color(rgb(theme::TEXT_MUTED)))
                .child(text)
                .child(paint),
        );
        at = end + 1;
    }
    column
}

pub fn reveal_cursor(value: &str, scroll: &gpui::ScrollHandle, cx: &App) {
    let Some(editor) = cx.try_global::<Inputs>().map(|state| &state.editor) else { return };
    if editor.cursor >= value.len() {
        scroll.scroll_to_bottom();
    } else {
        scroll.scroll_to_item(value.as_bytes()[..editor.cursor].iter().filter(|&&b| b == b'\n').count());
    }
}

pub fn menu_open<T: 'static>(key: impl Debug, cx: &Context<T>) -> bool {
    let id = Id::new(key, cx);
    cx.try_global::<Inputs>()
        .and_then(|state| state.menu.as_ref())
        .is_some_and(|(active, _)| *active == id)
}

pub fn field<T: 'static>(
    target: Stateful<Div>,
    key: impl Debug,
    mode: Mode,
    activate: impl Fn(&mut T, &mut Window, &mut Context<T>) + 'static,
    cx: &Context<T>,
) -> Stateful<Div> {
    let id = Id::new(key, cx);
    let active_menu = cx
        .try_global::<Inputs>()
        .and_then(|state| state.menu.as_ref())
        .filter(|(key, _)| key == &id)
        .map(|(_, at)| *at);
    let activate = std::rc::Rc::new(activate);
    let left = activate.clone();
    let click_id = id.clone();
    let press_id = id.clone();
    let mut field = target
        .cursor_text()
        .capture_any_mouse_down(move |event, _, cx| {
            if event.button == MouseButton::Left {
                let state = cx.default_global::<Inputs>();
                state.pressed = Some(press_id.clone());
                state.hit = None;
            }
        })
        .on_click(cx.listener(move |view, event: &gpui::ClickEvent, window, cx| {
            let state = cx.default_global::<Inputs>();
            let hit = state
                .hit
                .take()
                .filter(|_| event.mouse_position().is_some() && state.pressed.as_ref() == Some(&click_id));
            state.pressed = None;
            if let Some(hit) = hit {
                let same =
                    state.id.as_ref() == Some(&click_id) && state.editor.fingerprint == hit.fingerprint;
                if !same {
                    state.id = Some(click_id.clone());
                    state.editor = Editor {
                        fingerprint: hit.fingerprint,
                        ..Editor::default()
                    };
                }
                state.editor.scroll.set(hit.scroll);
                state.editor.move_to(hit.offset, same && event.modifiers().shift);
                state.editor.wrap_start = hit.wrap_start;
            } else if state.id.as_ref() != Some(&click_id) {
                state.id = None;
                state.editor = Editor::default();
            }
            state.menu = None;
            left(view, window, cx);
            cx.notify();
        }))
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |view, event: &gpui::MouseDownEvent, window, cx| {
                activate(view, window, cx);
                cx.default_global::<Inputs>().menu = Some((id.clone(), event.position));
                cx.stop_propagation();
                cx.notify();
            }),
        );
    if let Some(at) = active_menu {
        let mut panel = menu_panel("text-field-menu")
            .occlude()
            .on_mouse_down_out(cx.listener(|_, _, _, cx| {
                cx.default_global::<Inputs>().menu = None;
                cx.notify();
            }));
        let secret = matches!(mode, Mode::Secret);
        let undo = !secret && !matches!(mode, Mode::PrivateKey);
        for (label, key, shifted, enabled) in [
            (tr("Undo"), "z", false, undo),
            (tr("Redo"), "z", true, undo),
            (tr("Cut"), "x", false, !secret),
            (tr("Copy"), "c", false, !secret),
            (tr("Paste"), "v", false, true),
            (tr("Select All"), "a", false, true),
        ] {
            panel = panel.child(
                div()
                    .id(SharedString::from(label))
                    .px_3()
                    .py_1()
                    .rounded_sm()
                    .text_color(rgb(if enabled {
                        theme::TEXT
                    } else {
                        theme::TEXT_MUTED
                    }))
                    .when(enabled, |d| {
                        d.menu_feedback(false)
                            .on_click(cx.listener(move |_, _, window, cx| {
                                cx.default_global::<Inputs>().menu = None;
                                let key = Keystroke {
                                    modifiers: Modifiers {
                                        control: true,
                                        shift: shifted,
                                        ..Default::default()
                                    },
                                    key: key.to_owned(),
                                    key_char: None,
                                };
                                let focus = window.focused(cx);
                                window.defer(cx, move |window, cx| {
                                    if focus.is_some_and(|focus| focus.is_focused(window)) {
                                        window.dispatch_keystroke(key, cx);
                                    }
                                });
                                cx.stop_propagation();
                                cx.notify();
                            }))
                    })
                    .child(label),
            );
        }
        field = field.child(
            deferred(anchored().position(at).snap_to_window().child(super::motion::popover(panel, "field-menu-enter"))).with_priority(3),
        );
    }
    field
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_space_in_a_text_field() {
        for (name, expected) in [
            ("space", Some(" ")),
            ("shift-space", Some(" ")),
            ("ctrl-space", None),
            ("win-space", None),
            ("alt-space", None),
            ("ctrl-alt-space", None),
        ] {
            let mut stroke = Keystroke::parse(name).unwrap();
            stroke.key_char = None;
            assert_eq!(typed_text(&stroke), expected, "{name}");
        }
    }
}
