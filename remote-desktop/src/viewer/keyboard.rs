use super::{Input, Session};
#[cfg(not(target_os = "android"))]
use crate::egui;
use crate::egui::{Key, Key::*, Modifiers};

pub(super) const CAPS_LOCK: u16 = 58;
pub(super) const NUM_LOCK: u16 = 69;

#[derive(Clone, Copy)]
struct Cap {
    key: Option<Key>,
    label: &'static str,
    scan: u16,
    symbol: u32,
}

const fn key(key: Key, label: &'static str, scan: u16, symbol: u32) -> Cap {
    Cap {
        key: Some(key),
        label,
        scan,
        symbol,
    }
}

const fn extra(label: &'static str, scan: u16, symbol: u32) -> Cap {
    Cap {
        key: None,
        label,
        scan,
        symbol,
    }
}

const ROWS: &[&[Cap]] = &[
    &[
        key(Escape, "Esc", 1, 0xff1b),
        key(F1, "F1", 59, 0xffbe),
        key(F2, "F2", 60, 0xffbf),
        key(F3, "F3", 61, 0xffc0),
        key(F4, "F4", 62, 0xffc1),
        key(F5, "F5", 63, 0xffc2),
        key(F6, "F6", 64, 0xffc3),
        key(F7, "F7", 65, 0xffc4),
        key(F8, "F8", 66, 0xffc5),
        key(F9, "F9", 67, 0xffc6),
        key(F10, "F10", 68, 0xffc7),
        key(F11, "F11", 87, 0xffc8),
        key(F12, "F12", 88, 0xffc9),
        extra("PrtSc", 0x137, 0xff61),
        extra("Scroll", 70, 0xff14),
        extra("Pause", 0x146, 0xff13),
    ],
    &[
        key(Backtick, "`", 41, 96),
        key(Num1, "1", 2, 49),
        key(Num2, "2", 3, 50),
        key(Num3, "3", 4, 51),
        key(Num4, "4", 5, 52),
        key(Num5, "5", 6, 53),
        key(Num6, "6", 7, 54),
        key(Num7, "7", 8, 55),
        key(Num8, "8", 9, 56),
        key(Num9, "9", 10, 57),
        key(Num0, "0", 11, 48),
        key(Minus, "-", 12, 45),
        key(Equals, "=", 13, 61),
        key(Backspace, "Backspace", 14, 0xff08),
        key(Insert, "Ins", 0x152, 0xff63),
        key(Home, "Home", 0x147, 0xff50),
        key(PageUp, "PgUp", 0x149, 0xff55),
        extra("Num", NUM_LOCK, 0xff7f),
        extra("/", 0x135, 0xffaf),
        extra("*", 55, 0xffaa),
        extra("-", 74, 0xffad),
    ],
    &[
        key(Tab, "Tab", 15, 0xff09),
        key(Q, "Q", 16, 113),
        key(W, "W", 17, 119),
        key(E, "E", 18, 101),
        key(R, "R", 19, 114),
        key(T, "T", 20, 116),
        key(Y, "Y", 21, 121),
        key(U, "U", 22, 117),
        key(I, "I", 23, 105),
        key(O, "O", 24, 111),
        key(P, "P", 25, 112),
        key(OpenBracket, "[", 26, 91),
        key(CloseBracket, "]", 27, 93),
        key(Backslash, "\\", 43, 92),
        key(Delete, "Del", 0x153, 0xffff),
        key(End, "End", 0x14f, 0xff57),
        key(PageDown, "PgDn", 0x151, 0xff56),
        extra("7", 71, 0xffb7),
        extra("8", 72, 0xffb8),
        extra("9", 73, 0xffb9),
        extra("+", 78, 0xffab),
    ],
    &[
        extra("Caps", CAPS_LOCK, 0xffe5),
        key(A, "A", 30, 97),
        key(S, "S", 31, 115),
        key(D, "D", 32, 100),
        key(F, "F", 33, 102),
        key(G, "G", 34, 103),
        key(H, "H", 35, 104),
        key(J, "J", 36, 106),
        key(K, "K", 37, 107),
        key(L, "L", 38, 108),
        key(Semicolon, ";", 39, 59),
        key(Quote, "'", 40, 39),
        key(Enter, "Enter", 28, 0xff0d),
        extra("4", 75, 0xffb4),
        extra("5", 76, 0xffb5),
        extra("6", 77, 0xffb6),
    ],
    &[
        extra("Shift", 42, 0xffe1),
        key(Z, "Z", 44, 122),
        key(X, "X", 45, 120),
        key(C, "C", 46, 99),
        key(V, "V", 47, 118),
        key(B, "B", 48, 98),
        key(N, "N", 49, 110),
        key(M, "M", 50, 109),
        key(Comma, ",", 51, 44),
        key(Period, ".", 52, 46),
        key(Slash, "/", 53, 47),
        extra("Shift", 54, 0xffe2),
        key(ArrowUp, "↑", 0x148, 0xff52),
        extra("1", 79, 0xffb1),
        extra("2", 80, 0xffb2),
        extra("3", 81, 0xffb3),
        extra("Enter", 0x11c, 0xff8d),
    ],
    &[
        extra("Ctrl", 29, 0xffe3),
        extra("Win", 0x15b, 0xffeb),
        extra("Alt", 56, 0xffe9),
        key(Space, "Space", 57, 32),
        extra("AltGr", 0x138, 0xffea),
        extra("Win", 0x15c, 0xffec),
        extra("Menu", 0x15d, 0xff67),
        extra("Ctrl", 0x11d, 0xffe4),
        key(ArrowLeft, "←", 0x14b, 0xff51),
        key(ArrowDown, "↓", 0x150, 0xff54),
        key(ArrowRight, "→", 0x14d, 0xff53),
        extra("0", 82, 0xffb0),
        extra(".", 83, 0xffae),
    ],
];

fn shifted(symbol: u32) -> u32 {
    const PLAIN: &[u8] = b"`1234567890-=[]\\;',./";
    const SHIFT: &[u8] = b"~!@#$%^&*()_+{}|:\"<>?";
    let Ok(byte) = u8::try_from(symbol) else {
        return symbol;
    };
    PLAIN
        .iter()
        .position(|&b| b == byte)
        .map_or(byte.to_ascii_uppercase(), |i| SHIFT[i]) as u32
}

pub(crate) fn paste_key(ch: char) -> Option<(u16, bool)> {
    let symbol = match ch {
        '\n' | '\r' => 0xff0d,
        '\t' => 0xff09,
        ' '..='~' => u32::from(ch),
        _ => return None,
    };
    ROWS.iter().flat_map(|row| row.iter()).find_map(|cap| {
        if cap.symbol == symbol {
            Some((cap.scan, false))
        } else if shifted(cap.symbol) == symbol {
            Some((cap.scan, true))
        } else {
            None
        }
    })
}

fn modifier(scan: u16) -> bool {
    matches!(scan, 29 | 42 | 54 | 56 | 0x11d | 0x138 | 0x15b | 0x15c)
}

impl Session {
    pub(super) fn modifiers(&mut self, mods: Modifiers) {
        for (scan, sym, on) in [
            (42, 0xffe1, mods.shift),
            (29, 0xffe3, mods.ctrl),
            (56, 0xffe9, mods.alt),
            (0x15b, 0xffeb, mods.mac_cmd),
        ] {
            let on = on || self.latched.contains(&scan);
            if self.held.contains_key(&scan) != on {
                self.key(scan, sym, on);
            }
        }
    }

    fn shift(&self) -> bool {
        self.held.contains_key(&42) || self.held.contains_key(&54)
    }

    pub(super) fn tab_key(
        &mut self,
        name: &str,
        physical: Option<&str>,
        text: Option<String>,
        down: bool,
        mut mods: Modifiers,
    ) {
        let physical = physical.and_then(Key::from_name);
        let logical = match name {
            "up" => Some(ArrowUp),
            "down" => Some(ArrowDown),
            "left" => Some(ArrowLeft),
            "right" => Some(ArrowRight),
            "return" => Some(Enter),
            "esc" => Some(Escape),
            _ if name.len() == 1 && name.as_bytes()[0].is_ascii_punctuation() => {
                let symbol = u32::from(name.as_bytes()[0]);
                let base = ROWS
                    .iter()
                    .flat_map(|row| row.iter())
                    .find(|cap| (33..=126).contains(&cap.symbol) && shifted(cap.symbol) == symbol);
                if let Some(cap) = base {
                    mods.shift |= physical.is_none();
                    cap.key
                } else {
                    Key::from_name(name)
                }
            }
            _ if name.len() == 1 => Key::from_name(name),
            _ => Key::ALL.iter().copied().find(|k| k.name().eq_ignore_ascii_case(name)),
        };
        let text = if down && !self.direct && self.latched.is_empty() && !mods.command && !mods.alt {
            text.or_else(|| (logical.is_none() && name.chars().count() == 1).then(|| name.to_owned()))
                .filter(|s| !s.is_empty() && !s.chars().any(char::is_control))
        } else {
            None
        };
        if let Some(key) = logical.or(physical) {
            self.hardware_key(key, physical, down, mods, text.is_some());
        }
        if let Some(text) = text {
            self.send_text(text);
        }
    }

    pub(super) fn hardware_key(
        &mut self,
        logical: Key,
        physical: Option<Key>,
        pressed: bool,
        mods: Modifiers,
        has_text: bool,
    ) {
        let direct = self.direct || !self.latched.is_empty();
        let wanted = if direct {
            physical.unwrap_or(logical)
        } else {
            logical
        };
        if self.rdp_clipboard {
            if wanted == Key::V {
                let was_down = self.paste_key_down;
                self.paste_key_down = pressed;
                if !pressed && !was_down && mods.command {
                    self.paste(None);
                    return;
                }
            }
            if pressed && !mods.alt && !mods.shift && (mods.ctrl || mods.mac_cmd || self.latched_ctrl()) {
                match wanted {
                    Key::V => {
                        self.paste(None);
                        self.paste_key_down = true;
                        return;
                    }
                    Key::C => return self.shortcut(46, b'c'.into()),
                    Key::X => return self.shortcut(45, b'x'.into()),
                    _ => {}
                }
            }
        }
        let Some(cap) = ROWS
            .iter()
            .flat_map(|row| row.iter())
            .find(|cap| cap.key == Some(wanted))
        else {
            return;
        };
        if pressed && !direct && has_text && cap.symbol < 0xff00 {
            return;
        }
        if pressed {
            self.modifiers(mods);
        }
        let symbol = if self.shift() {
            shifted(cap.symbol)
        } else {
            cap.symbol
        };
        self.key(cap.scan, symbol, pressed);
    }

    pub(super) fn send_text(&mut self, text: String) {
        if !self.direct && self.latched.is_empty() {
            self.modifiers(Modifiers::NONE);
            self.send(Input::Text(text));
        }
    }

    pub(super) fn shortcut(&mut self, scan: u16, symbol: u32) {
        if self.held.len() != 1 || !self.held.contains_key(&29) || self.buttons != 0 {
            self.release();
            self.key(29, 0xffe3, true);
        }
        self.key(scan, symbol, true);
        self.key(scan, symbol, false);
        self.release();
    }

    fn latched_ctrl(&self) -> bool {
        self.latched.len() == 1 && (self.latched.contains(&29) || self.latched.contains(&0x11d))
    }

    fn tap(&mut self, cap: Cap) {
        if self.rdp_clipboard && cap.key == Some(Key::V) && self.latched_ctrl() {
            self.paste(None);
            return;
        }
        if modifier(cap.scan) {
            let on = self.latched.insert(cap.scan);
            if !on {
                self.latched.remove(&cap.scan);
            }
            self.key(cap.scan, cap.symbol, on);
            return;
        }
        let symbol = if self.shift() {
            shifted(cap.symbol)
        } else {
            cap.symbol
        };
        self.key(cap.scan, symbol, true);
        self.key(cap.scan, symbol, false);
        for scan in std::mem::take(&mut self.latched) {
            self.key(scan, 0, false);
        }
    }

    pub(super) fn tap_scan(&mut self, scan: u16) {
        if let Some(cap) = ROWS.iter().flat_map(|row| row.iter()).find(|cap| cap.scan == scan) {
            self.tap(*cap);
        }
    }

    pub(super) fn key_caps(&self) -> Vec<crate::profile::DesktopKey> {
        let display = self.output.display.lock().unwrap();
        let mut keys = Vec::with_capacity(104);
        for (row, caps) in ROWS.iter().enumerate() {
            let mut x = 0.;
            for &cap in *caps {
                let (left, width) = match cap.scan {
                    1 => (0., 2.),
                    59 | 63 | 67 => (x + 0.5, 1.),
                    14 => (x, 2.),
                    15 | 43 => (x, 1.5),
                    CAPS_LOCK => (x, 1.75),
                    28 | 42 => (x, 2.25),
                    54 => (x, 2.75),
                    57 => (x, 6.25),
                    29 | 0x15b | 56 | 0x138 | 0x15c | 0x15d | 0x11d => (x, 1.25),
                    0x137 | 0x152 | 0x153 | 0x14b => (15.5, 1.),
                    0x148 => (16.5, 1.),
                    NUM_LOCK | 71 | 75 | 79 => (19., 1.),
                    82 => (19., 2.),
                    _ => (x, 1.),
                };
                x = left + width;
                let label = if self.shift() && (33..=126).contains(&cap.symbol) {
                    (shifted(cap.symbol) as u8 as char).to_string()
                } else {
                    cap.label.to_owned()
                };
                keys.push(crate::profile::DesktopKey {
                    scan: cap.scan,
                    label,
                    left,
                    width,
                    row: row as u8,
                    tall: matches!(cap.scan, 78 | 0x11c),
                    pressed: self.held.contains_key(&cap.scan),
                    lit: match cap.scan {
                        CAPS_LOCK => display.caps_lock,
                        NUM_LOCK => display.num_lock,
                        _ => false,
                    },
                });
            }
        }
        keys
    }

    #[cfg(not(target_os = "android"))]
    pub(super) fn keyboard(&mut self, ui: &mut egui::Ui) {
        let unit = (ui.available_width() / 23.).clamp(35., 54.);
        let height = (unit * 0.8).min(36.);
        egui::ScrollArea::both()
            .max_height(ui.available_height() * 0.5)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(0., 3.);
                let origin = ui.cursor().min;
                ui.allocate_space(egui::vec2(23. * unit, 6. * (height + 3.)));
                for cap in self.key_caps() {
                    let top = origin + egui::vec2(cap.left * unit, cap.row as f32 * (height + 3.));
                    let h = if cap.tall { height * 2. + 3. } else { height };
                    let rect = egui::Rect::from_min_size(top, egui::vec2(cap.width * unit - 3., h));
                    let button = egui::Button::new(egui::RichText::new(cap.label).size(12.)).selected(cap.pressed);
                    let response = ui.put(rect, button);
                    response.surrender_focus();
                    if response.clicked() {
                        self.tap_scan(cap.scan);
                    }
                    if cap.lit {
                        let center = response.rect.right_top() + egui::vec2(-6., 6.);
                        let color = crate::desktop_style::color(crate::theme::ACCENT);
                        ui.painter().circle_filled(center, 3., color);
                    }
                }
            });
    }
}
