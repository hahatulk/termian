//! Colour tokens. Values marked "bundle" are taken from the legacy UI bundle
//! (legacy/src/ui/assets); the rest are sampled from screenshots until the
//! matching tokens are found in the bundle.

mod palette;
pub use palette::*;

/// Sampled.
pub const TITLE_BAR: u32 = 0x151826;
/// Sampled: group, key and identity icon tiles.
pub const TILE_BLUE: u32 = 0x0c4a79;
/// Sampled: Debian host tile.
pub const TILE_DEBIAN: u32 = 0xd70a53;
/// Sampled: Ubuntu host tile.
pub const TILE_UBUNTU: u32 = 0xe95420;
/// Bundle: `--dark-grey-3`, dialog header.
pub const DIALOG_HEADER: u32 = 0x282b3d;
/// Bundle: `--dark-grey-5`, rows inside dialogs.
pub const DIALOG_ROW: u32 = 0x3e4257;

/// Sampled: title and cross of a terminal tab while it connects.
pub const CONNECTING_TEXT: u32 = 0x3dbd6e;

/// Window colours on a terminal tab: legacy paints the tab bar, tabs and side
/// panel from the terminal theme instead of the app's own colours.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chrome {
    pub bar: u32,
    pub tab: u32,
    pub tab_active: u32,
    pub panel: u32,
    pub input: u32,
    pub divider: u32,
    pub text: u32,
    pub muted: u32,
}

impl Chrome {
    /// Tabs and panel are the terminal background lightened, text stays the app's.
    pub fn from_terminal(background: u32) -> Self {
        const MAX_CHANNEL: u32 = 42;
        let peak = (background >> 16).max((background >> 8) & 255).max(background & 255);
        let background = if peak > MAX_CHANNEL {
            crate::terminal::blend(background, 0, (255 * MAX_CHANNEL / peak) as u8)
        } else {
            background
        };
        let tint = |amount: u8| crate::terminal::blend(0xffffff, background, amount);
        Self {
            bar: background,
            tab: tint(16),
            tab_active: tint(36),
            panel: tint(10),
            input: tint(26),
            divider: tint(30),
            text: TEXT,
            muted: TEXT_MUTED,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panel_text_contrast_across_terminal_themes() {
        fn luminance(color: u32) -> f64 {
            let channel = |shift: u32| {
                let v = ((color >> shift) & 255) as f64 / 255.;
                if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
            };
            0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
        }

        for theme in crate::terminal_settings::themes() {
            let chrome = Chrome::from_terminal(theme.background);
            for surface in [chrome.panel, chrome.tab, chrome.input, chrome.tab_active] {
                for color in [chrome.text, chrome.muted] {
                    let ratio = (luminance(color) + 0.05) / (luminance(surface) + 0.05);
                    assert!(ratio >= 4.5, "{}: {color:06x} on {surface:06x}: {ratio}", theme.name);
                }
            }
        }
    }

    #[test]
    fn chrome_lightens_the_terminal_background_and_keeps_app_text() {
        let chrome = Chrome::from_terminal(0x000000);
        assert_eq!((chrome.bar, chrome.text), (0x000000, TEXT));
        assert!(chrome.panel < chrome.tab && chrome.tab < chrome.tab_active);
        assert_eq!(chrome.tab, 0x101010);
    }
}
