//! Colour themes: every colour the window draws is a named role here, and `p()` is the palette
//! of the theme in use. "throbac" is the original black-and-white look
//! and must keep exactly its values; "Claude Light" and "Claude Dark" follow the Claude desktop
//! app (ivory / warm near-black, terracotta accent).
//!
//! Roles are named by their job, not their throbac value: white is `strong` (bright text),
//! `fill` (primary buttons, the selected segment, badges), `picked` (the selected row of a list)
//! or `mark` (current-item edges, focus borders), and each theme can give them different colours.

use std::sync::LazyLock;
use std::sync::atomic::{AtomicU8, Ordering};

use iced::Color;
use iced::theme::Mode;
use termcode_chat::settings::Appearance;
use termcode_chat::{Rgb, style};
use termcode_core::palette::{self, Scheme};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Theme {
    #[default]
    Termcode,
    ClaudeLight,
    ClaudeDark,
}

impl Theme {
    pub const ALL: [Theme; 3] = [Theme::Termcode, Theme::ClaudeLight, Theme::ClaudeDark];

    /// The terminals' colour set that goes with it (termcode-core's palette).
    fn scheme(self) -> Scheme {
        match self {
            Theme::Termcode => Scheme::Black,
            Theme::ClaudeLight => Scheme::Light,
            Theme::ClaudeDark => Scheme::Dark,
        }
    }
}

/// The colour roles. Text roles are listed from brightest to faintest on throbac's black.
#[derive(Debug, Clone, PartialEq)]
pub struct Palette {
    // Surfaces.
    /// Window, terminal and chat background; the active tab.
    pub bg: Color,
    /// Side panels, bars, footers and dialogs.
    pub panel: Color,
    /// Inactive tabs, alternating.
    pub tab_odd: Color,
    pub tab_even: Color,
    /// Cards, menus, tooltips, the current workspace's row.
    pub element: Color,
    /// Hairlines between list items in the sidebar.
    pub hair: Color,
    /// A selected row or segment that keeps its own text colour (often with a `mark` edge); the
    /// usage bar's track.
    pub raised: Color,
    /// Row and button hover.
    pub hover: Color,
    /// Rules and quiet box edges.
    pub border: Color,
    /// Edges of menus, cards and controls; the resize handle while lit.
    pub border_hi: Color,
    /// The active tab's side edges.
    pub tab_edge: Color,
    /// Between tabs, and behind a rounded tab's corners.
    pub tab_gap: Color,
    /// The current workspace's row in the panel.
    pub current_row: Color,
    /// Text field background (the chat input, dialog fields, selects, unchecked boxes).
    pub input: Color,
    /// An attached image's chip under the chat input, and its edge.
    pub chip: Color,
    pub chip_edge: Color,
    /// Behind the chat item just jumped to.
    pub flash: Color,
    /// A hovered button in the chat's hover bar.
    pub bar_hover: Color,
    /// The chat's scrollbar thumb, and while the pointer is on it or holds it.
    pub scroll: Color,
    pub scroll_hi: Color,

    // Text.
    /// Titles, the active item's label, hovered text, field values.
    pub strong: Color,
    pub text: Color,
    pub muted: Color,
    pub dim: Color,
    pub faint: Color,
    /// Disabled buttons' text.
    pub disabled: Color,
    /// Field placeholders, three strengths (the chat input's; the palette's, the session
    /// search's and the completion ghost; the dialog fields').
    pub placeholder: Color,
    pub placeholder_dim: Color,
    pub placeholder_faint: Color,

    // Fills.
    /// Primary buttons, the selected segment, badges, the zoom tip, a checked box; `on_fill` is
    /// the text on it, `fill_edge` a key box drawn on it.
    pub fill: Color,
    pub fill_hover: Color,
    pub on_fill: Color,
    pub fill_edge: Color,
    /// The highlighted row of a list (command palette, / menu, sessions, folder matches, select
    /// menus), with its text, its second text, and both when the row can't be used.
    pub picked: Color,
    pub on_picked: Color,
    pub on_picked_dim: Color,
    pub on_picked_off: Color,
    pub on_picked_off_dim: Color,

    // Marks and edges.
    /// The current item and focus: the current workspace's edge, the active tab's top line,
    /// a focused field's border, the drop line, the chat's pinned tab and lasso.
    pub mark: Color,
    /// A hovered control's border.
    pub hover_edge: Color,
    /// The chat input's border while it doesn't have the keys.
    pub input_edge: Color,

    // Selection.
    /// Selection fills by piece (terminal and chat: grey, then amber and blue so pieces stay
    /// apart); [0] is also text fields' selection.
    pub selection: [Color; 3],
    /// The command palette's and the session search's selection.
    pub selection_dim: Color,

    // Meaning.
    pub ok: Color,
    /// Text on an `ok` fill (an answered question's chip).
    pub on_ok: Color,
    pub err: Color,
    pub warn: Color,
    pub link: Color,
    /// Cards' edge (Claude asks).
    pub lavender: Color,
    /// Danger buttons, hovered, their text; a danger menu row's hover.
    pub danger: Color,
    pub danger_hi: Color,
    pub on_danger: Color,
    pub danger_hover: Color,

    // Scrims, alpha included. wgpu blends in linear space, so throbac's .97 is the design's
    // sRGB .8 over black; don't "fix" it back to .8.
    /// Behind dialogs and Settings.
    pub scrim: Color,
    /// Behind the command palette and the session picker.
    pub scrim_soft: Color,
}

const fn hex(v: u32) -> Color {
    Color::from_rgb8((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

const fn alpha(c: Color, a: f32) -> Color {
    Color { a, ..c }
}

static TERMCODE: Palette = Palette {
    bg: hex(0x000000),
    panel: hex(0x0a0a0a),
    tab_odd: hex(0x111111),
    tab_even: hex(0x1b1b1b),
    element: hex(0x151515),
    hair: hex(0x1c1c1c),
    raised: hex(0x262626),
    hover: hex(0x2a2a2a),
    border: hex(0x2b2b2b),
    border_hi: hex(0x5c5c5c),
    tab_edge: hex(0x6a6a6a),
    tab_gap: hex(0x000000),
    current_row: hex(0x151515),
    input: hex(0x000000),
    chip: hex(0x161616),
    chip_edge: hex(0x5a5a5a),
    flash: hex(0x333333),
    bar_hover: hex(0x2b2b2b),
    scroll: hex(0x3a3a3a),
    scroll_hi: hex(0x7a7a7a),
    strong: hex(0xffffff),
    text: hex(0xf2f2f2),
    muted: hex(0xc8c8c8),
    dim: hex(0xa6a6a6),
    faint: hex(0x6b6b6b),
    disabled: hex(0x5c5c5c),
    placeholder: hex(0x9a9a9a),
    placeholder_dim: hex(0x8f8f8f),
    placeholder_faint: hex(0x6a6a6a),
    fill: hex(0xffffff),
    fill_hover: hex(0xd9d9d9),
    on_fill: hex(0x000000),
    fill_edge: hex(0x6a6a6a),
    picked: hex(0xffffff),
    on_picked: hex(0x000000),
    on_picked_dim: hex(0x404040),
    on_picked_off: hex(0x505050),
    on_picked_off_dim: hex(0x606060),
    mark: hex(0xffffff),
    hover_edge: hex(0xffffff),
    input_edge: hex(0xd6d6d6),
    // Opaque, pre-blended over the black terminal: wgpu blends alpha in linear space, so the
    // design's rgba(255,193,7,.30) / rgba(108,182,255,.32) came out about twice as strong.
    selection: [hex(0x4a4a4a), hex(0x4c3a02), hex(0x233a52)],
    selection_dim: hex(0x404040),
    ok: hex(0x4eba65),
    on_ok: hex(0x000000),
    err: hex(0xff6b80),
    warn: hex(0xffc107),
    link: hex(0x6cb6ff),
    lavender: hex(0xb1b9f9),
    danger: hex(0x5a1d28),
    danger_hi: hex(0x7a2a37),
    on_danger: hex(0xffffff),
    danger_hover: hex(0x4b1f27),
    scrim: alpha(hex(0x000000), 0.97),
    scrim_soft: alpha(hex(0x000000), 0.6),
};

/// Ivory surfaces, slate text, a terracotta accent. The accent fill is a shade darker than the
/// brand #C6613F so white text on it clears 4.5:1; marks (lines, not text) keep #C6613F.
static CLAUDE_LIGHT: Palette = Palette {
    bg: hex(0xfaf9f5),
    panel: hex(0xf0eee6),
    tab_odd: hex(0xf0eee6),
    tab_even: hex(0xf0eee6),
    element: hex(0xffffff),
    hair: hex(0xe6e3da),
    raised: hex(0xe4e1d6),
    hover: hex(0xe7e4d9),
    border: hex(0xdcd9ce),
    border_hi: hex(0xc4c0b3),
    tab_edge: hex(0xd2cec2),
    tab_gap: hex(0xf0eee6),
    current_row: hex(0xe3dfd3),
    input: hex(0xffffff),
    chip: hex(0xffffff),
    chip_edge: hex(0xcfcbbf),
    flash: hex(0xf1e6d8),
    bar_hover: hex(0xebe8de),
    scroll: hex(0xd3cfc3),
    scroll_hi: hex(0xa29f95),
    strong: hex(0x141413),
    text: hex(0x2b2a27),
    muted: hex(0x4a4945),
    dim: hex(0x64625c),
    faint: hex(0x8b8980),
    disabled: hex(0xaeaba1),
    placeholder: hex(0x85837b),
    placeholder_dim: hex(0x8f8d85),
    placeholder_faint: hex(0x9d9b93),
    fill: hex(0xb85633),
    fill_hover: hex(0xa64b2b),
    on_fill: hex(0xffffff),
    fill_edge: hex(0xe6b29d),
    picked: hex(0xe4e1d6),
    on_picked: hex(0x141413),
    on_picked_dim: hex(0x4a4945),
    on_picked_off: hex(0x9c9a92),
    on_picked_off_dim: hex(0xa8a69e),
    mark: hex(0xc6613f),
    hover_edge: hex(0x85837b),
    input_edge: hex(0xbfbbae),
    selection: [hex(0xdcd9ce), hex(0xf5e0a3), hex(0xcfe2f5)],
    selection_dim: hex(0xe0ddd2),
    ok: hex(0x2b7243),
    on_ok: hex(0xffffff),
    err: hex(0xb53333),
    warn: hex(0x895c00),
    link: hex(0x2563ae),
    lavender: hex(0x6858b0),
    danger: hex(0xb53333),
    danger_hi: hex(0x9c2b2b),
    on_danger: hex(0xffffff),
    danger_hover: hex(0xf6e0de),
    // A dark scrim (not cream), lighter than throbac's: about a 40% dim in sRGB terms.
    scrim: alpha(hex(0x141413), 0.6),
    scrim_soft: alpha(hex(0x141413), 0.45),
};

/// Warm near-black; the meaning colours stay throbac's (they're made for dark).
static CLAUDE_DARK: Palette = Palette {
    bg: hex(0x262624),
    panel: hex(0x1e1d1c),
    tab_odd: hex(0x1e1d1c),
    tab_even: hex(0x1e1d1c),
    element: hex(0x2f2e2c),
    hair: hex(0x2b2a28),
    raised: hex(0x3a3936),
    hover: hex(0x333230),
    border: hex(0x363532),
    border_hi: hex(0x55544e),
    tab_edge: hex(0x4a4944),
    tab_gap: hex(0x1e1d1c),
    current_row: hex(0x393835),
    input: hex(0x2f2e2c),
    chip: hex(0x2f2e2c),
    chip_edge: hex(0x55544e),
    flash: hex(0x45443f),
    bar_hover: hex(0x363532),
    scroll: hex(0x4a4945),
    scroll_hi: hex(0x7d7b74),
    strong: hex(0xfaf9f5),
    text: hex(0xd6d4cb),
    muted: hex(0xb3b1a8),
    dim: hex(0x9e9c94),
    faint: hex(0x77756e),
    disabled: hex(0x5f5d57),
    placeholder: hex(0x8e8c84),
    placeholder_dim: hex(0x85837b),
    placeholder_faint: hex(0x6a6862),
    // The brand terracotta with near-black text (5.9:1): white on it is only 3.1:1, and a
    // darker terracotta sank into the dark panels.
    fill: hex(0xd97757),
    fill_hover: hex(0xe38a6c),
    on_fill: hex(0x141413),
    fill_edge: hex(0xe6b29d),
    picked: hex(0x45443f),
    on_picked: hex(0xfaf9f5),
    on_picked_dim: hex(0xa8a69d),
    on_picked_off: hex(0x74726b),
    on_picked_off_dim: hex(0x6a6862),
    mark: hex(0xd97757),
    hover_edge: hex(0xa8a69d),
    input_edge: hex(0x6a6862),
    // Pre-blended over #262624, as throbac's are over black.
    selection: [hex(0x4f4e49), hex(0x67541b), hex(0x3c546a)],
    selection_dim: hex(0x474641),
    ok: hex(0x4eba65),
    on_ok: hex(0x141413),
    err: hex(0xff6b80),
    warn: hex(0xffc107),
    link: hex(0x6cb6ff),
    lavender: hex(0xb1b9f9),
    danger: hex(0x7a2a33),
    danger_hi: hex(0x8f333d),
    on_danger: hex(0xffffff),
    danger_hover: hex(0x4a2428),
    scrim: alpha(hex(0x000000), 0.9),
    scrim_soft: alpha(hex(0x000000), 0.6),
};

/// A theme's palette.
pub fn palette(t: Theme) -> &'static Palette {
    match t {
        Theme::Termcode => &TERMCODE,
        Theme::ClaudeLight => &CLAUDE_LIGHT,
        Theme::ClaudeDark => &CLAUDE_DARK,
    }
}

/// The theme in use, for the whole window (view code and style closures both read it).
static CURRENT: AtomicU8 = AtomicU8::new(0);

pub fn current() -> Theme {
    Theme::ALL[CURRENT.load(Ordering::Relaxed) as usize]
}

/// The palette in use.
pub fn p() -> &'static Palette {
    palette(current())
}

/// Shapes: corner radii (px) by job, and how rows are marked. throbac is all square: every
/// radius 0 but its key boxes', rows full-width bands.
#[derive(Debug, Clone, PartialEq)]
pub struct Shape {
    /// Dialogs, cards, menus, the command palette, the markdown panel, toasts, your messages.
    pub surface: f32,
    /// Buttons, fields, selects, chips, badges, segments, tooltips; tabs' top corners.
    pub control: f32,
    /// The key boxes on card buttons ("Enter", "Esc").
    pub key: f32,
    /// The chat input box.
    pub input: f32,
    /// Selected and hovered rows of a list.
    pub row: f32,
    /// How far such a row's background stays in from the list's sides (its text doesn't move).
    pub inset: f32,
    /// throbac marks the current workspace and the model picker's row with a 2px `mark` bar at
    /// their left, and panel rows get no hover fill; otherwise the row itself is the marker (a
    /// pill), and hovered panel rows get one too.
    pub bars: bool,
    /// Your messages in the chat are one rounded box each, not a band beside a line.
    pub you_box: bool,
}

static SQUARE: Shape = Shape { surface: 0.0, control: 0.0, key: 2.0, input: 0.0, row: 0.0, inset: 0.0, bars: true, you_box: false };

/// The Claude desktop app's: rounded surfaces and controls, pill rows.
static ROUND: Shape = Shape { surface: 10.0, control: 6.0, key: 4.0, input: 12.0, row: 6.0, inset: 6.0, bars: false, you_box: true };

/// A theme's shapes.
pub fn shape_of(t: Theme) -> &'static Shape {
    match t {
        Theme::Termcode => &SQUARE,
        Theme::ClaudeLight | Theme::ClaudeDark => &ROUND,
    }
}

/// The shapes in use.
pub fn shape() -> &'static Shape {
    shape_of(current())
}

/// A workspace colour's shade (workspace::COLOURS) in theme `t`: throbac's are toned for a dark
/// panel (Claude Dark keeps them); Claude Light's are deeper so the squares read on its cream.
pub fn ws_shade(t: Theme, name: &str) -> Option<Color> {
    const DARK: [(&str, u32); 8] = [
        ("red", 0xff6b80),
        ("orange", 0xf0965a),
        ("yellow", 0xe8c468),
        ("green", 0x6cc485),
        ("teal", 0x4fc1b7),
        ("blue", 0x6cb6ff),
        ("purple", 0xb392f0),
        ("pink", 0xf08cc0),
    ];
    const LIGHT: [(&str, u32); 8] = [
        ("red", 0xc8364f),
        ("orange", 0xc0601a),
        ("yellow", 0x8a6600),
        ("green", 0x2e8a4c),
        ("teal", 0x1a8279),
        ("blue", 0x2f6fc4),
        ("purple", 0x7a52c7),
        ("pink", 0xc0447f),
    ];
    let table = if t == Theme::ClaudeLight { &LIGHT } else { &DARK };
    table.iter().find(|(n, _)| *n == name).map(|&(_, v)| hex(v))
}

/// `over` laid on `base` at `alpha` (0–1), as one opaque colour: a workspace's tinted row.
pub fn tint(base: Color, over: Color, alpha: f32) -> Color {
    let mix = |b: f32, o: f32| b + (o - b) * alpha;
    Color::from_rgb(mix(base.r, over.r), mix(base.g, over.g), mix(base.b, over.b))
}

/// How strongly a workspace's colour tints its row in theme `t`: (resting, current). Light
/// themes need less to read as the colour.
pub fn ws_tint_alpha(t: Theme) -> (f32, f32) {
    if t == Theme::ClaudeLight { (0.08, 0.16) } else { (0.11, 0.22) }
}

/// Switches the theme, terminals included; the next frame draws with it (terminal frames and chat
/// rows are coloured at draw time).
pub fn set(t: Theme) {
    CURRENT.store(t as u8, Ordering::Relaxed);
    palette::set_scheme(t.scheme());
}

/// The theme for a Settings → Appearance choice; "Match system" goes by the desktop's mode
/// (Claude Light when it says nothing).
pub fn resolve(a: Appearance, system: Mode) -> Theme {
    match a {
        Appearance::Termcode => Theme::Termcode,
        Appearance::ClaudeLight => Theme::ClaudeLight,
        Appearance::ClaudeDark => Theme::ClaudeDark,
        Appearance::System if system == Mode::Dark => Theme::ClaudeDark,
        Appearance::System => Theme::ClaudeLight,
    }
}

/// iced's own theme, for what throbac doesn't colour itself (text without a colour, scrollbars,
/// a field's icon, the window's title bar mode). throbac gives none, as before: iced then uses
/// its Light without forcing a light title bar. The Claude themes get one built from their
/// palette.
pub fn iced_theme(t: Theme) -> Option<iced::Theme> {
    static LIGHT: LazyLock<iced::Theme> = LazyLock::new(|| custom("Warm Light", palette(Theme::ClaudeLight)));
    static DARK: LazyLock<iced::Theme> = LazyLock::new(|| custom("Warm Dark", palette(Theme::ClaudeDark)));
    fn custom(name: &'static str, p: &Palette) -> iced::Theme {
        iced::Theme::custom(
            name,
            iced::theme::Palette { background: p.bg, text: p.text, primary: p.fill, success: p.ok, warning: p.warn, danger: p.err },
        )
    }
    match t {
        Theme::Termcode => None,
        Theme::ClaudeLight => Some(LIGHT.clone()),
        Theme::ClaudeDark => Some(DARK.clone()),
    }
}

/// The desktop's light / dark preference from GNOME's settings (iced finds none on Linux without
/// its linux-theme-detection feature). Blocks for the `gsettings` run, a few ms; None when it
/// can't tell, and always on Windows (Match system isn't offered there).
pub fn system_mode() -> Option<Mode> {
    if cfg!(windows) {
        return None;
    }
    let out = termcode_core::platform::command("gsettings")
        .args(["get", "org.gnome.desktop.interface", "color-scheme"])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    out.status.success().then(|| gsettings_mode(&String::from_utf8_lossy(&out.stdout))).flatten()
}

/// `gsettings get org.gnome.desktop.interface color-scheme` output → the mode.
fn gsettings_mode(out: &str) -> Option<Mode> {
    match out.trim().trim_matches('\'') {
        "prefer-dark" => Some(Mode::Dark),
        "prefer-light" | "default" => Some(Mode::Light),
        _ => None,
    }
}

/// WCAG contrast ratio of two colours (1 to 21).
fn contrast(a: Color, b: Color) -> f32 {
    let lum = |c: Color| {
        let ch = |v: f32| if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
        0.2126 * ch(c.r) + 0.7152 * ch(c.g) + 0.0722 * ch(c.b)
    };
    let (x, y) = (lum(a), lum(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

/// What a termcode-chat colour paints: a cell's text, a cell's background, or the line beside
/// an item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slot {
    Fg,
    Bg,
    Rule,
}

/// A termcode-chat colour in theme `t`. termcode-chat lays rows out (and the status line and the
/// usage list pick colours) with throbac's values (`termcode_chat::style`, the statusline
/// tables); they are swapped here, at paint time, so cached rows follow a theme change. Each
/// value has an entry per Claude theme; a computed colour with none (the usage ramp between its
/// stops) is made readable instead.
pub fn chat_colour(t: Theme, slot: Slot, c: Rgb) -> Color {
    let rgb = |(r, g, b): Rgb| Color::from_rgb8(r, g, b);
    if t == Theme::Termcode {
        return rgb(c);
    }
    // Your messages' white line is a mark, not text.
    if slot == Slot::Rule && c == style::LINE_YOU {
        return palette(t).mark;
    }
    match (chat_entry(t, c), slot) {
        (Some(to), _) => rgb(to),
        (None, Slot::Fg) => legible(t, rgb(c)),
        (None, _) => rgb(c),
    }
}

/// `chat_colour` in the theme in use.
pub fn chat(slot: Slot, c: Rgb) -> Color {
    chat_colour(current(), slot, c)
}

/// The theme's own value for termcode-chat colour `c`, if it has one.
fn chat_entry(t: Theme, c: Rgb) -> Option<Rgb> {
    let table = match t {
        Theme::Termcode => return Some(c),
        Theme::ClaudeLight => CHAT_LIGHT,
        Theme::ClaudeDark => CHAT_DARK,
    };
    table.iter().find(|(from, _)| *from == c).map(|&(_, to)| to)
}

/// `c`, moved toward the theme's strongest text until it reads at 4.5:1 on bg, panel and element.
fn legible(t: Theme, c: Color) -> Color {
    let p = palette(t);
    let reads = |c: Color| [p.bg, p.panel, p.element].iter().all(|&s| contrast(c, s) >= 4.5);
    let mix = |k: f32| Color::from_rgb(c.r + (p.strong.r - c.r) * k, c.g + (p.strong.g - c.g) * k, c.b + (p.strong.b - c.b) * k);
    (0..=20).map(|i| mix(i as f32 * 0.05)).find(|&m| reads(m)).unwrap_or(p.strong)
}

const fn rgb(v: u32) -> Rgb {
    ((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

/// termcode-chat's colours (style.rs, then statusline.rs's model, effort and mode colours and the
/// ramp's stops) → Claude Light's. Text darkened to read at 4.5:1 on the chat's light backgrounds.
const CHAT_LIGHT: &[(Rgb, Rgb)] = &[
    (style::TEXT, rgb(0x2b2a27)),
    (style::MUTED, rgb(0x4a4945)),
    // Also SYN_COMMENT.
    (style::DIM, rgb(0x64625c)),
    // Also LINE_YOU (as text; the line itself is `mark`).
    (style::WHITE, rgb(0x141413)),
    // Also LINE_CMD; rules and table edges, not text.
    (style::BORDER_HI, rgb(0xbdb9ac)),
    (style::CODE_BG, rgb(0xf2f0e8)),
    (style::SHOWN_BG, rgb(0xedebe3)),
    (style::HOVER, rgb(0xe8e6dc)),
    (style::YOU_BG, rgb(0xf0eee6)),
    (style::LINE_CLAUDE, rgb(0xc9c5b9)),
    (style::LINK, rgb(0x2563ae)),
    (style::CODE, rgb(0x6858b0)),
    (style::QUOTE, rgb(0x4a4945)),
    (style::OK, rgb(0x2b7243)),
    // Also the bypassPermissions mode.
    (style::ERR, rgb(0xb53333)),
    // Also the auto mode.
    (style::WARN, rgb(0x895c00)),
    (style::ADD_BG, rgb(0xddefe1)),
    (style::DEL_BG, rgb(0xf8e0de)),
    (style::WORKING, rgb(0xa24c2d)),
    (style::SYN_KEYWORD, rgb(0xb3261e)),
    (style::SYN_STRING, rgb(0x0a3069)),
    (style::SYN_TYPE, rgb(0x953800)),
    (style::SYN_MACRO, rgb(0x6639ba)),
    (style::SYN_NUMBER, rgb(0x0550ae)),
    // Fable, max effort.
    (rgb(0xc38bff), rgb(0x784bc6)),
    // Opus.
    (rgb(0xff7a2f), rgb(0xa74a0e)),
    // Sonnet, medium effort, the ramp at 50%.
    (rgb(0xffd23f), rgb(0x7e6000)),
    // Haiku, low effort.
    (rgb(0x4ade80), rgb(0x1c743f)),
    // High, xhigh effort.
    (rgb(0xff9f43), rgb(0x9b5300)),
    (rgb(0xff5f3a), rgb(0xb8381b)),
    // Modes: default, acceptEdits, plan.
    (rgb(0x999999), rgb(0x73726c)),
    (rgb(0xaf87ff), rgb(0x6e4bc4)),
    (rgb(0x48968c), rgb(0x2b7068)),
    // The ramp at 75% and from 100%.
    (rgb(0xff8c32), rgb(0x99520f)),
    (rgb(0xff4d4d), rgb(0xb42828)),
];

/// The same for Claude Dark: warm greys for throbac's neutral ones; the colours stay, a few
/// lifted to read at 4.5:1 on the lighter dark surfaces.
const CHAT_DARK: &[(Rgb, Rgb)] = &[
    (style::TEXT, rgb(0xd6d4cb)),
    (style::MUTED, rgb(0xb3b1a8)),
    (style::DIM, rgb(0x9c9a92)),
    (style::WHITE, rgb(0xfaf9f5)),
    (style::BORDER_HI, rgb(0x5a5953)),
    (style::CODE_BG, rgb(0x1f1e1d)),
    (style::SHOWN_BG, rgb(0x30302e)),
    (style::HOVER, rgb(0x3a3a37)),
    (style::YOU_BG, rgb(0x30302e)),
    (style::LINE_CLAUDE, rgb(0x6a6862)),
    (style::LINK, style::LINK),
    (style::CODE, style::CODE),
    (style::QUOTE, rgb(0xb3b1a8)),
    (style::OK, style::OK),
    (style::ERR, style::ERR),
    (style::WARN, style::WARN),
    (style::ADD_BG, style::ADD_BG),
    (style::DEL_BG, style::DEL_BG),
    (style::WORKING, rgb(0xdc8264)),
    (style::SYN_KEYWORD, style::SYN_KEYWORD),
    (style::SYN_STRING, style::SYN_STRING),
    (style::SYN_TYPE, style::SYN_TYPE),
    (style::SYN_MACRO, style::SYN_MACRO),
    (style::SYN_NUMBER, style::SYN_NUMBER),
    (rgb(0xc38bff), rgb(0xc38bff)),
    (rgb(0xff7a2f), rgb(0xff7a2f)),
    (rgb(0xffd23f), rgb(0xffd23f)),
    (rgb(0x4ade80), rgb(0x4ade80)),
    (rgb(0xff9f43), rgb(0xff9f43)),
    (rgb(0xff5f3a), rgb(0xff6946)),
    (rgb(0x999999), rgb(0x999999)),
    (rgb(0xaf87ff), rgb(0xaf87ff)),
    (rgb(0x48968c), rgb(0x62a59c)),
    (rgb(0xff8c32), rgb(0xff8c32)),
    (rgb(0xff4d4d), rgb(0xff6666)),
];

#[cfg(test)]
mod tests {
    use super::*;
    use termcode_chat::statusline;

    #[test]
    fn workspace_colours_read_in_every_theme() {
        // throbac's shades are as they were.
        assert_eq!((ws_shade(Theme::Termcode, "red"), ws_shade(Theme::Termcode, "pink")), (Some(hex(0xff6b80)), Some(hex(0xf08cc0))));
        assert_eq!(ws_shade(Theme::ClaudeDark, "teal"), ws_shade(Theme::Termcode, "teal"));
        assert_eq!(ws_shade(Theme::ClaudeLight, "beige"), None);
        // A square against what it sits on (the panel, the current row, the swatch menu): 3:1.
        for t in [Theme::Termcode, Theme::ClaudeLight, Theme::ClaudeDark] {
            let p = palette(t);
            for name in termcode_core::workspace::COLOURS {
                let c = ws_shade(t, name).unwrap_or_else(|| panic!("{name}"));
                for s in [p.bg, p.panel, p.element, p.current_row] {
                    assert!(contrast(c, s) >= 3.0, "{t:?} {name}: {}", contrast(c, s));
                }
            }
        }
    }

    #[test]
    fn termcode_stays_square() {
        let s = shape_of(Theme::Termcode);
        assert_eq!((s.surface, s.control, s.input, s.row, s.inset), (0.0, 0.0, 0.0, 0.0, 0.0));
        assert_eq!(s.key, 2.0, "the key boxes were always 2px round");
        assert!(s.bars && !s.you_box);
        for t in [Theme::ClaudeLight, Theme::ClaudeDark] {
            let s = shape_of(t);
            assert!(s.surface > 0.0 && s.control > 0.0 && s.row > 0.0 && s.inset > 0.0 && s.you_box && !s.bars);
        }
    }

    #[test]
    fn termcode_keeps_its_values() {
        let p = palette(Theme::Termcode);
        let rgb = |v: u32| hex(v);
        let want = [
            (p.bg, rgb(0x000000)),
            (p.panel, rgb(0x0a0a0a)),
            (p.tab_odd, rgb(0x111111)),
            (p.tab_even, rgb(0x1b1b1b)),
            (p.element, rgb(0x151515)),
            (p.hair, rgb(0x1c1c1c)),
            (p.raised, rgb(0x262626)),
            (p.hover, rgb(0x2a2a2a)),
            (p.border, rgb(0x2b2b2b)),
            (p.border_hi, rgb(0x5c5c5c)),
            (p.tab_edge, rgb(0x6a6a6a)),
            (p.tab_gap, Color::BLACK),
            (p.current_row, rgb(0x151515)),
            (p.input, Color::BLACK),
            (p.chip, rgb(0x161616)),
            (p.chip_edge, rgb(0x5a5a5a)),
            (p.flash, rgb(0x333333)),
            (p.bar_hover, rgb(0x2b2b2b)),
            (p.strong, Color::WHITE),
            (p.text, rgb(0xf2f2f2)),
            (p.muted, rgb(0xc8c8c8)),
            (p.dim, rgb(0xa6a6a6)),
            (p.faint, rgb(0x6b6b6b)),
            (p.disabled, rgb(0x5c5c5c)),
            (p.placeholder, rgb(0x9a9a9a)),
            (p.placeholder_dim, rgb(0x8f8f8f)),
            (p.placeholder_faint, rgb(0x6a6a6a)),
            (p.fill, Color::WHITE),
            (p.fill_hover, rgb(0xd9d9d9)),
            (p.on_fill, Color::BLACK),
            (p.fill_edge, rgb(0x6a6a6a)),
            (p.picked, Color::WHITE),
            (p.on_picked, Color::BLACK),
            (p.on_picked_dim, rgb(0x404040)),
            (p.on_picked_off, rgb(0x505050)),
            (p.on_picked_off_dim, rgb(0x606060)),
            (p.mark, Color::WHITE),
            (p.hover_edge, Color::WHITE),
            (p.input_edge, rgb(0xd6d6d6)),
            (p.selection[0], rgb(0x4a4a4a)),
            (p.selection[1], rgb(0x4c3a02)),
            (p.selection[2], rgb(0x233a52)),
            (p.selection_dim, rgb(0x404040)),
            (p.ok, rgb(0x4eba65)),
            (p.on_ok, Color::BLACK),
            (p.err, rgb(0xff6b80)),
            (p.warn, rgb(0xffc107)),
            (p.link, rgb(0x6cb6ff)),
            (p.lavender, rgb(0xb1b9f9)),
            (p.danger, rgb(0x5a1d28)),
            (p.danger_hi, rgb(0x7a2a37)),
            (p.on_danger, Color::WHITE),
            (p.danger_hover, rgb(0x4b1f27)),
            (p.scrim, Color { a: 0.97, ..Color::BLACK }),
            (p.scrim_soft, Color { a: 0.6, ..Color::BLACK }),
        ];
        for (i, (got, want)) in want.iter().enumerate() {
            assert_eq!(got, want, "role #{i}");
        }
    }

    #[test]
    fn appearance_picks_a_theme() {
        assert_eq!(resolve(Appearance::Termcode, Mode::Dark), Theme::Termcode);
        assert_eq!(resolve(Appearance::ClaudeLight, Mode::Dark), Theme::ClaudeLight);
        assert_eq!(resolve(Appearance::ClaudeDark, Mode::Light), Theme::ClaudeDark);
        assert_eq!(resolve(Appearance::System, Mode::Dark), Theme::ClaudeDark);
        assert_eq!(resolve(Appearance::System, Mode::Light), Theme::ClaudeLight);
        assert_eq!(resolve(Appearance::System, Mode::None), Theme::ClaudeLight);
        assert_eq!(gsettings_mode("'prefer-dark'\n"), Some(Mode::Dark));
        assert_eq!(gsettings_mode("'default'\n"), Some(Mode::Light));
        assert_eq!(gsettings_mode("'prefer-light'"), Some(Mode::Light));
        assert_eq!(gsettings_mode("No such key"), None);
        assert_eq!(iced_theme(Theme::Termcode), None);
        assert_eq!(iced_theme(Theme::ClaudeDark).map(|t| t.palette().background), Some(palette(Theme::ClaudeDark).bg));
    }

    #[test]
    fn terminals_share_the_window_background() {
        for t in Theme::ALL {
            let b = palette::background_for(t.scheme());
            assert_eq!(palette(t).bg, Color::from_rgb8(b.r, b.g, b.b), "{t:?}");
        }
    }

    #[test]
    fn text_is_readable_in_every_theme() {
        for t in Theme::ALL {
            let p = palette(t);
            for (name, surface) in [("bg", p.bg), ("panel", p.panel), ("element", p.element)] {
                for (role, c, min) in [("text", p.text, 4.5), ("strong", p.strong, 4.5), ("muted", p.muted, 4.5), ("dim", p.dim, 3.0)] {
                    let r = contrast(c, surface);
                    assert!(r >= min, "{t:?}: {role} on {name} is {r:.2}:1");
                }
            }
            for (pair, fg, bg) in [
                ("on_fill / fill", p.on_fill, p.fill),
                ("on_picked / picked", p.on_picked, p.picked),
                ("on_ok / ok", p.on_ok, p.ok),
                ("on_danger / danger", p.on_danger, p.danger),
            ] {
                let r = contrast(fg, bg);
                assert!(r >= 4.5, "{t:?}: {pair} is {r:.2}:1");
            }
        }
    }

    /// Every `hex(0x……)` in a termcode-chat source file.
    fn hex_literals(src: &str) -> Vec<Rgb> {
        src.match_indices("hex(0x").map(|(i, _)| u32::from_str_radix(&src[i + 6..i + 12], 16).unwrap()).map(rgb).collect()
    }

    /// termcode-chat's colours: style.rs's constants, statusline.rs's tables, the ramp's stops.
    fn chat_colours() -> Vec<Rgb> {
        let mut all = hex_literals(include_str!("../../termcode-chat/src/style.rs"));
        all.extend(hex_literals(include_str!("../../termcode-chat/src/statusline.rs")));
        all.extend([0.0, 40.0, 50.0, 75.0, 100.0, 150.0].map(statusline::ramp));
        all
    }

    #[test]
    fn every_chat_colour_has_an_entry() {
        let all = chat_colours();
        assert!(all.len() > 30, "found {} colours; did style.rs change shape?", all.len());
        for t in [Theme::ClaudeLight, Theme::ClaudeDark] {
            for c in &all {
                assert!(chat_entry(t, *c).is_some(), "{t:?} has no entry for {c:?}");
            }
            let table = if t == Theme::ClaudeLight { CHAT_LIGHT } else { CHAT_DARK };
            for (i, (from, _)) in table.iter().enumerate() {
                assert!(table[..i].iter().all(|(f, _)| f != from), "{t:?}: {from:?} listed twice");
            }
        }
        for c in all {
            assert_eq!(chat_colour(Theme::Termcode, Slot::Fg, c), Color::from_rgb8(c.0, c.1, c.2), "throbac is as laid out");
        }
        assert_eq!(chat_colour(Theme::Termcode, Slot::Rule, style::LINE_YOU), Color::WHITE);
        assert_eq!(chat_colour(Theme::ClaudeLight, Slot::Rule, style::LINE_YOU), palette(Theme::ClaudeLight).mark);
        assert_eq!(chat_colour(Theme::ClaudeLight, Slot::Fg, style::WHITE), palette(Theme::ClaudeLight).strong);
    }

    #[test]
    fn chat_text_is_readable_on_the_chat_backgrounds() {
        let backgrounds = [style::CODE_BG, style::SHOWN_BG, style::HOVER, style::YOU_BG, style::ADD_BG, style::DEL_BG];
        // Lines and edges, not text.
        let decoration = [style::BORDER_HI, style::LINE_CLAUDE];
        // Dim text (and the default mode's grey): 3:1.
        let dim = [style::DIM, rgb(0x999999)];
        for t in [Theme::ClaudeLight, Theme::ClaudeDark] {
            let p = palette(t);
            let mut surfaces = vec![p.bg, p.panel, p.element];
            // The peek's target line (HOVER) is a short highlight; not held to the same bar.
            surfaces.extend(backgrounds.iter().filter(|b| **b != style::HOVER).map(|b| chat_colour(t, Slot::Bg, *b)));
            for c in chat_colours() {
                if backgrounds.contains(&c) || decoration.contains(&c) {
                    continue;
                }
                let fg = chat_colour(t, Slot::Fg, c);
                let min = if dim.contains(&c) { 3.0 } else { 4.5 };
                for s in &surfaces {
                    let r = contrast(fg, *s);
                    assert!(r >= min, "{t:?}: {c:?} → {fg:?} is {r:.2}:1 on {s:?}");
                }
            }
        }
    }

    #[test]
    fn the_usage_ramp_reads_in_every_claude_theme() {
        for t in [Theme::ClaudeLight, Theme::ClaudeDark] {
            let p = palette(t);
            for pct in 0..=110 {
                let fg = chat_colour(t, Slot::Fg, statusline::ramp(pct as f64));
                for s in [p.bg, p.panel, p.element] {
                    assert!(contrast(fg, s) >= 4.5, "{t:?}: ramp({pct}) is {:.2}:1", contrast(fg, s));
                }
            }
        }
    }
}
