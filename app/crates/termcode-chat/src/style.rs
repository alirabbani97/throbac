//! The chat's colours: white and greys for text, a few meaning colours.
use crate::Rgb;

const fn hex(v: u32) -> Rgb {
    ((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

// Base greys and text levels.
pub const TEXT: Rgb = hex(0xf2f2f2);
pub const MUTED: Rgb = hex(0xc8c8c8);
pub const DIM: Rgb = hex(0xa6a6a6);
pub const WHITE: Rgb = hex(0xffffff);
pub const BORDER_HI: Rgb = hex(0x5c5c5c);
pub const CODE_BG: Rgb = hex(0x0d0d0d);
/// Background of a shown tool argument (the bash command).
pub const SHOWN_BG: Rgb = hex(0x1b1b1b);
/// Menu row hover; the peek's target line.
pub const HOVER: Rgb = hex(0x2a2a2a);

// Chat left lines.
pub const LINE_YOU: Rgb = WHITE;
/// Behind your messages, from beside their white line to the edge.
pub const YOU_BG: Rgb = hex(0x1c1c1c);
pub const LINE_CLAUDE: Rgb = hex(0x7a7a7a);
pub const LINE_CMD: Rgb = BORDER_HI;

// Output.
pub const LINK: Rgb = hex(0x6cb6ff);
pub const CODE: Rgb = hex(0xb1b9f9);
pub const QUOTE: Rgb = hex(0xb4b4b4);
pub const OK: Rgb = hex(0x4eba65);
pub const ERR: Rgb = hex(0xff6b80);
pub const WARN: Rgb = hex(0xffc107);
pub const ADD_BG: Rgb = hex(0x0f2d18);
pub const DEL_BG: Rgb = hex(0x3b1018);
/// The working / thinking line.
pub const WORKING: Rgb = hex(0xd77757);

// Syntax.
pub const SYN_KEYWORD: Rgb = hex(0xff7b72);
pub const SYN_STRING: Rgb = hex(0xa5d6ff);
pub const SYN_TYPE: Rgb = hex(0xffa657);
pub const SYN_MACRO: Rgb = hex(0xd2a8ff);
pub const SYN_NUMBER: Rgb = hex(0x79c0ff);
pub const SYN_COMMENT: Rgb = hex(0xa6a6a6);
