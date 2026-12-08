//! Terminal colors: 16 colors + xterm 256. The terminal always has its own background and does
//! not follow the UI theme.

use alacritty_terminal::term::color::Colors;
use alacritty_terminal::vte::ansi::{Color, NamedColor};
use egui::Color32;

#[derive(Debug, Clone, PartialEq)]
pub struct Palette {
    pub fg: [u8; 3],
    pub bg: [u8; 3],
    pub cursor: [u8; 3],
    pub selection: [u8; 3],
    pub ansi: [[u8; 3]; 16],
}

/// Close to Tango/gnome-terminal, with enough contrast on a dark background.
pub const DEFAULT: Palette = Palette {
    fg: [0xD3, 0xD7, 0xCF],
    bg: [0x1E, 0x1E, 0x1E],
    cursor: [0xD3, 0xD7, 0xCF],
    selection: [0x44, 0x5A, 0x7A],
    ansi: TANGO,
};

const TANGO: [[u8; 3]; 16] = [
    [0x2E, 0x34, 0x36],
    [0xCC, 0x00, 0x00],
    [0x4E, 0x9A, 0x06],
    [0xC4, 0xA0, 0x00],
    [0x34, 0x65, 0xA4],
    [0x75, 0x50, 0x7B],
    [0x06, 0x98, 0x9A],
    [0xD3, 0xD7, 0xCF],
    [0x55, 0x57, 0x53],
    [0xEF, 0x29, 0x29],
    [0x8A, 0xE2, 0x34],
    [0xFC, 0xE9, 0x4F],
    [0x72, 0x9F, 0xCF],
    [0xAD, 0x7F, 0xA8],
    [0x34, 0xE2, 0xE2],
    [0xEE, 0xEE, 0xEC],
];

/// Solarized's 16 colors (shared by the dark and light variants; only fg/bg change).
const SOLARIZED: [[u8; 3]; 16] = [
    [0x07, 0x36, 0x42],
    [0xDC, 0x32, 0x2F],
    [0x85, 0x99, 0x00],
    [0xB5, 0x89, 0x00],
    [0x26, 0x8B, 0xD2],
    [0xD3, 0x36, 0x82],
    [0x2A, 0xA1, 0x98],
    [0xEE, 0xE8, 0xD5],
    [0x00, 0x2B, 0x36],
    [0xCB, 0x4B, 0x16],
    [0x58, 0x6E, 0x75],
    [0x65, 0x7B, 0x83],
    [0x83, 0x94, 0x96],
    [0x6C, 0x71, 0xC4],
    [0x93, 0xA1, 0xA1],
    [0xFD, 0xF6, 0xE3],
];

/// 16 colors for light backgrounds (macOS Terminal "Basic"); yellow and cyan stay readable on
/// white.
const BASIC_LIGHT: [[u8; 3]; 16] = [
    [0x00, 0x00, 0x00],
    [0x99, 0x00, 0x00],
    [0x00, 0xA6, 0x00],
    [0x99, 0x99, 0x00],
    [0x00, 0x00, 0xB2],
    [0xB2, 0x00, 0xB2],
    [0x00, 0xA6, 0xB2],
    [0xBF, 0xBF, 0xBF],
    [0x66, 0x66, 0x66],
    [0xE5, 0x00, 0x00],
    [0x00, 0xD9, 0x00],
    [0xE5, 0xE5, 0x00],
    [0x00, 0x00, 0xFF],
    [0xE5, 0x00, 0xE5],
    [0x00, 0xE5, 0xE5],
    [0xE5, 0xE5, 0xE5],
];

pub struct Scheme {
    pub id: &'static str,
    pub label: &'static str,
    pub palette: Palette,
}

/// Terminal color schemes offered in Settings.
pub const SCHEMES: &[Scheme] = &[
    Scheme { id: "default", label: "Dark (default)", palette: DEFAULT },
    Scheme {
        id: "black",
        label: "White on black (gtkterm style)",
        palette: Palette {
            fg: [0xE5, 0xE5, 0xE5],
            bg: [0x00, 0x00, 0x00],
            cursor: [0xE5, 0xE5, 0xE5],
            selection: [0x44, 0x5A, 0x7A],
            ansi: TANGO,
        },
    },
    Scheme {
        id: "light",
        label: "Black on white",
        palette: Palette {
            fg: [0x1E, 0x1E, 0x1E],
            bg: [0xFF, 0xFF, 0xFF],
            cursor: [0x1E, 0x1E, 0x1E],
            selection: [0xB4, 0xD5, 0xFE],
            ansi: BASIC_LIGHT,
        },
    },
    Scheme {
        id: "solarized_dark",
        label: "Solarized Dark",
        palette: Palette {
            fg: [0x83, 0x94, 0x96],
            bg: [0x00, 0x2B, 0x36],
            cursor: [0x93, 0xA1, 0xA1],
            selection: [0x07, 0x36, 0x42],
            ansi: SOLARIZED,
        },
    },
    Scheme {
        id: "solarized_light",
        label: "Solarized Light",
        palette: Palette {
            fg: [0x65, 0x7B, 0x83],
            bg: [0xFD, 0xF6, 0xE3],
            cursor: [0x58, 0x6E, 0x75],
            selection: [0xEE, 0xE8, 0xD5],
            ansi: SOLARIZED,
        },
    },
    Scheme {
        id: "retro_green",
        label: "Green retro",
        palette: Palette {
            fg: [0x33, 0xFF, 0x66],
            bg: [0x0A, 0x0F, 0x0A],
            cursor: [0x33, 0xFF, 0x66],
            selection: [0x1F, 0x4D, 0x2A],
            ansi: TANGO,
        },
    },
];

pub fn scheme(id: &str) -> &'static Scheme {
    SCHEMES.iter().find(|s| s.id == id).unwrap_or(&SCHEMES[0])
}

impl Palette {
    /// Colors from Settings: the scheme first, then the custom background and text colors.
    pub fn from_ui(ui: &hub_core::config::UiConfig) -> Self {
        use hub_core::config::parse_hex_color;
        let mut p = scheme(ui.color_scheme.as_deref().unwrap_or("default")).palette.clone();
        if let Some(bg) = ui.background.as_deref().and_then(parse_hex_color) {
            p.bg = bg;
        }
        if let Some(fg) = ui.foreground.as_deref().and_then(parse_hex_color) {
            p.fg = fg;
            p.cursor = fg;
        }
        p
    }
}

fn c32(c: [u8; 3]) -> Color32 {
    Color32::from_rgb(c[0], c[1], c[2])
}

fn dim(c: [u8; 3]) -> [u8; 3] {
    [(c[0] as u16 * 2 / 3) as u8, (c[1] as u16 * 2 / 3) as u8, (c[2] as u16 * 2 / 3) as u8]
}

impl Palette {
    /// xterm colors 0–255; 256 and up are alacritty's named colors (foreground, background, cursor,
    /// dim colors and so on).
    pub fn indexed_rgb(&self, i: usize) -> [u8; 3] {
        match i {
            0..=15 => self.ansi[i],
            16..=231 => {
                const LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];
                let n = i - 16;
                [LEVELS[n / 36], LEVELS[(n / 6) % 6], LEVELS[n % 6]]
            }
            232..=255 => {
                let v = (8 + 10 * (i - 232)) as u8;
                [v, v, v]
            }
            256 => self.fg,
            257 => self.bg,
            258 => self.cursor,
            259..=266 => dim(self.ansi[i - 259]),
            267 => self.ansi[15],
            268 => dim(self.fg),
            _ => self.fg,
        }
    }

    /// Resolves a cell's color. `colors` holds colors changed by the program (OSC 4/10/11) and wins.
    /// With `bold`, basic colors 0–7 become bright (xterm behavior).
    pub fn resolve(&self, c: Color, colors: &Colors, bold: bool) -> Color32 {
        let idx = match c {
            Color::Spec(rgb) => return Color32::from_rgb(rgb.r, rgb.g, rgb.b),
            Color::Indexed(i) => {
                let i = i as usize;
                if bold && i < 8 { i + 8 } else { i }
            }
            Color::Named(n) => {
                let i = n as usize;
                if bold && i < 8 {
                    i + 8
                } else if bold && n == NamedColor::Foreground {
                    NamedColor::BrightForeground as usize
                } else {
                    i
                }
            }
        };
        match colors[idx] {
            Some(rgb) => Color32::from_rgb(rgb.r, rgb.g, rgb.b),
            None => c32(self.indexed_rgb(idx)),
        }
    }

    pub fn bg32(&self) -> Color32 {
        c32(self.bg)
    }

    pub fn selection32(&self) -> Color32 {
        c32(self.selection)
    }

    pub fn cursor32(&self) -> Color32 {
        c32(self.cursor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xterm_cube_and_grays() {
        let p = &DEFAULT;
        assert_eq!(p.indexed_rgb(16), [0, 0, 0]);
        assert_eq!(p.indexed_rgb(196), [255, 0, 0]);
        assert_eq!(p.indexed_rgb(231), [255, 255, 255]);
        assert_eq!(p.indexed_rgb(232), [8, 8, 8]);
        assert_eq!(p.indexed_rgb(255), [238, 238, 238]);
        assert_eq!(p.indexed_rgb(NamedColor::Background as usize), p.bg);
    }

    #[test]
    fn schemes_and_overrides() {
        let mut ui = hub_core::config::UiConfig::default();
        assert_eq!(Palette::from_ui(&ui), DEFAULT);
        ui.color_scheme = Some("light".into());
        assert_eq!(Palette::from_ui(&ui).bg, [0xFF, 0xFF, 0xFF]);
        ui.background = Some("#102030".into());
        ui.foreground = Some("#a0b0c0".into());
        let p = Palette::from_ui(&ui);
        assert_eq!(
            (p.bg, p.fg, p.cursor),
            ([0x10, 0x20, 0x30], [0xA0, 0xB0, 0xC0], [0xA0, 0xB0, 0xC0])
        );
        // Unknown schemes fall back to the default
        ui.color_scheme = Some("nope".into());
        ui.background = None;
        ui.foreground = None;
        assert_eq!(Palette::from_ui(&ui), DEFAULT);
        // Every scheme id is unique
        let mut ids: Vec<_> = SCHEMES.iter().map(|s| s.id).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), SCHEMES.len());
    }

    #[test]
    fn bold_brightens_basic_colors() {
        let p = &DEFAULT;
        let colors = Colors::default();
        let red = p.resolve(Color::Named(NamedColor::Red), &colors, false);
        let bright = p.resolve(Color::Named(NamedColor::Red), &colors, true);
        assert_eq!(red, c32(p.ansi[1]));
        assert_eq!(bright, c32(p.ansi[9]));
    }
}
