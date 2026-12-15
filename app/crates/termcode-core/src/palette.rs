//! Default color palette and color resolution.
//!
//! Three schemes, one in use for every terminal (`set_scheme`; termcode-iced switches it with its
//! theme): throbac's black, and the light and warm-dark sets of the Claude themes. The `_for`
//! functions take the scheme, for tests.

use std::sync::atomic::{AtomicU8, Ordering};

use alacritty_terminal::term::color::Colors;
use alacritty_terminal::vte::ansi::{Color, NamedColor, Rgb};

const fn rgb(hex: u32) -> Rgb {
    Rgb { r: (hex >> 16) as u8, g: (hex >> 8) as u8, b: hex as u8 }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Scheme {
    /// throbac: black.
    #[default]
    Black,
    /// Claude Light: ivory #FAF9F5.
    Light,
    /// Claude Dark: warm near-black #262624.
    Dark,
}

impl Scheme {
    const ALL: [Scheme; 3] = [Scheme::Black, Scheme::Light, Scheme::Dark];
}

struct Set {
    ansi: [Rgb; 16],
    foreground: Rgb,
    background: Rgb,
    cursor: Rgb,
}

// Black theme: red, green and blue/lavender from its meaning colours,
// dim grey for bright black; the rest picked to match, all high contrast on #000.
const ANSI: [Rgb; 16] = [
    rgb(0x1c1c1c),
    rgb(0xff6b80),
    rgb(0x4eba65),
    rgb(0xffc107),
    rgb(0xb1b9f9),
    rgb(0xc38bff),
    rgb(0x5fd7d7),
    rgb(0xe4e4e4),
    rgb(0x999999),
    rgb(0xff8c9c),
    rgb(0x6fd486),
    rgb(0xffd54f),
    rgb(0xcdd3ff),
    rgb(0xd6b0ff),
    rgb(0x8ee8e8),
    rgb(0xffffff),
];

const BLACK: Set = Set { ansi: ANSI, foreground: rgb(0xe4e4e4), background: rgb(0x000000), cursor: rgb(0xffffff) };

// Light: the normal colours read at 4.5:1 or more on the ivory (white is a light grey, for
// backgrounds); the bright ones a little lighter, 3.5:1 or more except bright white.
const LIGHT: Set = Set {
    ansi: [
        rgb(0x1f1e1d),
        rgb(0xb53333),
        rgb(0x2b7243),
        rgb(0x895c00),
        rgb(0x2563ae),
        rgb(0x8e3fa0),
        rgb(0x1b6e72),
        rgb(0xb4b2a9),
        rgb(0x85837b),
        rgb(0xc94545),
        rgb(0x3a8a55),
        rgb(0xa87400),
        rgb(0x3b78c4),
        rgb(0xa452b8),
        rgb(0x24878b),
        rgb(0xffffff),
    ],
    foreground: rgb(0x3d3d3a),
    background: rgb(0xfaf9f5),
    cursor: rgb(0x141413),
};

// Dark: throbac's colours (made for black, still clear on #262624), a warm foreground.
const DARK: Set = Set { ansi: ANSI, foreground: rgb(0xe0ded4), background: rgb(0x262624), cursor: rgb(0xfaf9f5) };

static SCHEME: AtomicU8 = AtomicU8::new(0);

/// Switches every terminal's default colours; the next frame draws with them.
pub fn set_scheme(s: Scheme) {
    SCHEME.store(s as u8, Ordering::Relaxed);
}

pub fn scheme() -> Scheme {
    Scheme::ALL[SCHEME.load(Ordering::Relaxed) as usize]
}

fn set(s: Scheme) -> &'static Set {
    match s {
        Scheme::Black => &BLACK,
        Scheme::Light => &LIGHT,
        Scheme::Dark => &DARK,
    }
}

pub fn foreground() -> Rgb {
    set(scheme()).foreground
}

pub fn background() -> Rgb {
    background_for(scheme())
}

pub fn background_for(s: Scheme) -> Rgb {
    set(s).background
}

pub fn cursor() -> Rgb {
    set(scheme()).cursor
}

/// Default color for a palette index (0..=268, alacritty's layout), in the scheme in use.
pub fn default(index: usize) -> Rgb {
    default_for(scheme(), index)
}

pub fn default_for(s: Scheme, index: usize) -> Rgb {
    let set = set(s);
    match index {
        0..16 => set.ansi[index],
        16..232 => {
            let i = index - 16;
            let level = |c: usize| if c == 0 { 0 } else { (c * 40 + 55) as u8 };
            Rgb { r: level(i / 36), g: level(i / 6 % 6), b: level(i % 6) }
        }
        232..256 => {
            let v = (8 + (index - 232) * 10) as u8;
            Rgb { r: v, g: v, b: v }
        }
        i if i == NamedColor::Background as usize => set.background,
        i if i == NamedColor::Cursor as usize => set.cursor,
        i if (NamedColor::DimBlack as usize..=NamedColor::DimWhite as usize).contains(&i) => {
            dim_for(s, set.ansi[i - NamedColor::DimBlack as usize])
        }
        i if i == NamedColor::DimForeground as usize => dim_for(s, set.foreground),
        // Foreground, BrightForeground and anything unknown.
        _ => set.foreground,
    }
}

/// Faint text (SGR 2), in the scheme in use.
pub fn dim(c: Rgb) -> Rgb {
    dim_for(scheme(), c)
}

/// Two thirds of the way from the background to `c`: on black that is darker, on the light
/// background lighter (darkening would make faint text stronger there).
pub fn dim_for(s: Scheme, c: Rgb) -> Rgb {
    let bg = set(s).background;
    let mix = |c: u8, bg: u8| (bg as i32 + (c as i32 - bg as i32) * 2 / 3) as u8;
    Rgb { r: mix(c.r, bg.r), g: mix(c.g, bg.g), b: mix(c.b, bg.b) }
}

/// Resolve a cell color, preferring colors the app set via OSC 4/10/11.
pub fn resolve(colors: &Colors, color: Color) -> Rgb {
    let index = match color {
        Color::Spec(rgb) => return rgb,
        Color::Indexed(i) => i as usize,
        Color::Named(n) => n as usize,
    };
    colors[index].unwrap_or_else(|| default(index))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cube_and_grays() {
        assert_eq!(default_for(Scheme::Black, 16), rgb(0x000000));
        assert_eq!(default_for(Scheme::Black, 231), rgb(0xffffff));
        assert_eq!(default_for(Scheme::Black, 196), rgb(0xff0000));
        assert_eq!(default_for(Scheme::Black, 232), rgb(0x080808));
        assert_eq!(default_for(Scheme::Black, 255), rgb(0xeeeeee));
        assert_eq!(default_for(Scheme::Black, NamedColor::Background as usize), rgb(0x000000));
        assert_eq!(default_for(Scheme::Black, NamedColor::Foreground as usize), rgb(0xe4e4e4));
        assert_eq!(default_for(Scheme::Black, NamedColor::Cursor as usize), rgb(0xffffff));
        assert_eq!(default_for(Scheme::Black, 1), rgb(0xff6b80));
        assert_eq!(default_for(Scheme::Light, NamedColor::Background as usize), rgb(0xfaf9f5));
        assert_eq!(default_for(Scheme::Dark, NamedColor::Background as usize), rgb(0x262624));
    }

    #[test]
    fn dim_moves_toward_the_background() {
        // On black: two thirds, as before.
        assert_eq!(dim_for(Scheme::Black, rgb(0xff6b80)), rgb(0xaa4755));
        assert_eq!(dim_for(Scheme::Black, rgb(0xe4e4e4)), rgb(0x989898));
        // On ivory, dark text gets lighter.
        let d = dim_for(Scheme::Light, rgb(0x3d3d3a));
        assert!(d.r > 0x3d && d.r < 0xfa, "{d:?}");
        assert_eq!(default_for(Scheme::Light, NamedColor::DimForeground as usize), d);
    }

    /// WCAG contrast ratio.
    fn contrast(a: Rgb, b: Rgb) -> f64 {
        let lum = |c: Rgb| {
            let ch = |v: u8| {
                let v = v as f64 / 255.0;
                if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
            };
            0.2126 * ch(c.r) + 0.7152 * ch(c.g) + 0.0722 * ch(c.b)
        };
        let (x, y) = (lum(a), lum(b));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    }

    #[test]
    fn light_colours_read_on_the_light_background() {
        let bg = background_for(Scheme::Light);
        // Normal colours except white (7): 4.5:1.
        for i in 0..7 {
            let r = contrast(default_for(Scheme::Light, i), bg);
            assert!(r >= 4.5, "color {i} is {r:.2}:1");
        }
        // Bright ones except bright white (15): 3.5:1.
        for i in 8..15 {
            let r = contrast(default_for(Scheme::Light, i), bg);
            assert!(r >= 3.5, "color {i} is {r:.2}:1");
        }
        assert!(contrast(default_for(Scheme::Light, NamedColor::Foreground as usize), bg) >= 7.0);
        assert!(contrast(default_for(Scheme::Light, NamedColor::Cursor as usize), bg) >= 7.0);
    }
}
