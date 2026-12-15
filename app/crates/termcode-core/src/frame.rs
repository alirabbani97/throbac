//! Render-ready snapshot of the visible grid, batched into styled runs.

use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::Term;
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::color::Colors;
use alacritty_terminal::vte::ansi::{Color, NamedColor, Rgb};

pub use alacritty_terminal::vte::ansi::CursorShape;

use crate::palette::{self, resolve};

/// Contiguous cells sharing one style. Non-ASCII characters always get their own run so the UI can
/// pin them to their cell column (emoji/CJK/fallback-font glyphs don't match the cell advance).
#[derive(Debug, Clone, PartialEq)]
pub struct Run {
    pub col: usize,
    /// Width in cells (wide chars count 2).
    pub cells: usize,
    pub text: String,
    pub fg: Rgb,
    pub bg: Rgb,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strikeout: bool,
    /// Faint (SGR 2): `fg` is already dimmed; this says so for readers of the text (the voice
    /// engine tells Claude's placeholder and unfinished dictation from typed text by it).
    pub dim: bool,
    mergeable: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cursor {
    pub col: usize,
    pub line: usize,
    pub shape: CursorShape,
    pub color: Rgb,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Frame {
    pub cols: usize,
    pub rows: usize,
    pub background: Rgb,
    pub lines: Vec<Vec<Run>>,
    /// `None` when hidden or scrolled out of view. A block cursor is already baked into `lines`.
    pub cursor: Option<Cursor>,
    /// The scrollback line just above the view, drawn when scrolled back by part of a line. Empty
    /// at the top of history.
    pub above: Vec<Run>,
    /// Absolute line (as in `select`) of the first visible row.
    pub top: i64,
}

impl Frame {
    /// `focused`: false draws any cursor as a hollow block (the keys go elsewhere).
    pub fn build<T: EventListener>(term: &Term<T>, focused: bool) -> Frame {
        let content = term.renderable_content();
        let colors = content.colors;
        let offset = content.display_offset as i32;
        let (cols, rows) = (term.columns(), term.screen_lines());
        let background = resolve(colors, Color::Named(NamedColor::Background));
        let cursor_color = resolve(colors, Color::Named(NamedColor::Cursor));
        let to_view = |line: i32| usize::try_from(line + offset).ok().filter(|l| *l < rows);

        let shape = match content.cursor.shape {
            CursorShape::Hidden => CursorShape::Hidden,
            _ if !focused => CursorShape::HollowBlock,
            s => s,
        };
        let cursor = to_view(content.cursor.point.line.0).filter(|_| shape != CursorShape::Hidden).map(|line| Cursor {
            col: content.cursor.point.column.0,
            line,
            shape,
            color: cursor_color,
        });

        let mut lines: Vec<Vec<Run>> = vec![Vec::new(); rows];
        for indexed in content.display_iter {
            let Some(line) = to_view(indexed.point.line.0) else { continue };
            let col = indexed.point.column.0;
            let block = cursor.is_some_and(|c| c.shape == CursorShape::Block && c.line == line && c.col == col);
            push_cell(&mut lines[line], col, indexed.cell, colors, block.then_some(cursor_color));
        }
        let mut above = Vec::new();
        if (offset as usize) < term.grid().history_size() {
            let row = &term.grid()[Line(-offset - 1)];
            for col in 0..cols {
                push_cell(&mut above, col, &row[Column(col)], colors, None);
            }
        }

        // Plain blank runs draw nothing over the window background; dropping them saves shaping.
        for row in lines.iter_mut().chain([&mut above]) {
            row.retain(|r| r.bg != background || r.underline || r.strikeout || !r.text.trim_start().is_empty());
        }

        let top = term.grid().history_size() as i64 - offset as i64;
        Frame { cols, rows, background, lines, cursor, above, top }
    }
}

/// Appends one cell to a row, merging it into the previous run when the style matches.
/// `block_cursor` is the cursor colour when a block cursor sits on this cell.
fn push_cell(row: &mut Vec<Run>, col: usize, cell: &Cell, colors: &Colors, block_cursor: Option<Rgb>) {
    if cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
        return;
    }
    let mut fg = resolve(colors, cell.fg);
    let mut bg = resolve(colors, cell.bg);
    if cell.flags.contains(Flags::DIM) {
        fg = palette::dim(fg);
    }
    if cell.flags.contains(Flags::INVERSE) {
        std::mem::swap(&mut fg, &mut bg);
    }
    if cell.flags.contains(Flags::HIDDEN) {
        fg = bg;
    }
    if let Some(c) = block_cursor {
        (fg, bg) = (bg, c);
    }

    let mut text = String::from(cell.c);
    if let Some(extra) = cell.zerowidth() {
        text.extend(extra);
    }
    let run = Run {
        col,
        cells: if cell.flags.contains(Flags::WIDE_CHAR) { 2 } else { 1 },
        mergeable: text.len() == 1 && cell.c.is_ascii() && block_cursor.is_none(),
        text,
        fg,
        bg,
        bold: cell.flags.contains(Flags::BOLD),
        italic: cell.flags.contains(Flags::ITALIC),
        underline: cell.flags.intersects(Flags::ALL_UNDERLINES),
        strikeout: cell.flags.contains(Flags::STRIKEOUT),
        dim: cell.flags.contains(Flags::DIM),
    };
    match row.last_mut() {
        Some(last) if last.mergeable && run.mergeable && last.col + last.cells == col && same_style(last, &run) => {
            last.text.push(cell.c);
            last.cells += 1;
        }
        _ => row.push(run),
    }
}

fn same_style(a: &Run, b: &Run) -> bool {
    (a.fg, a.bg, a.bold, a.italic, a.underline, a.strikeout, a.dim) == (b.fg, b.bg, b.bold, b.italic, b.underline, b.strikeout, b.dim)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Size;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::Config;
    use alacritty_terminal::vte::ansi::Processor;

    fn frame_of(bytes: &[u8]) -> Frame {
        let size = Size { cols: 20, rows: 3, cell_width: 8, cell_height: 16 };
        let mut term = Term::new(Config::default(), &size, VoidListener);
        let mut p: Processor = Processor::new();
        p.advance(&mut term, bytes);
        Frame::build(&term, true)
    }

    #[test]
    fn batches_ascii_and_isolates_wide_chars() {
        let f = frame_of("ab\x1b[31mcd\x1b[0m中e".as_bytes());
        let row: Vec<_> = f.lines[0].iter().map(|r| (r.col, r.cells, r.text.as_str())).collect();
        // "ab"/"cd" differ in color; 中 is wide and isolated; "e" follows the 2-cell glyph; the block
        // cursor on the blank cell after it is kept as its own inverted run.
        assert_eq!(row, [(0, 2, "ab"), (2, 2, "cd"), (4, 2, "中"), (6, 1, "e"), (7, 1, " ")]);
        assert_eq!(f.lines[0][1].fg, palette::default(1));
        let c = f.cursor.unwrap();
        assert_eq!((c.line, c.col), (0, 7));
        assert_eq!(f.lines[0].last().unwrap().bg, palette::cursor());
    }

    #[test]
    fn line_above_view() {
        // 3 rows, 5 lines written: 2 in history. At the bottom, "above" is the newest history line.
        let size = Size { cols: 20, rows: 3, cell_width: 8, cell_height: 16 };
        let mut term = Term::new(Config::default(), &size, VoidListener);
        let mut p: Processor = Processor::new();
        p.advance(&mut term, b"l0\r\nl1\r\nl2\r\nl3\r\nl4");
        assert_eq!(Frame::build(&term, true).above[0].text.trim_end(), "l1");
        term.scroll_display(alacritty_terminal::grid::Scroll::Top);
        assert!(Frame::build(&term, true).above.is_empty());
    }

    #[test]
    fn faint_text_is_its_own_run() {
        let f = frame_of(b"ab\x1b[2mcd\x1b[0m");
        let row: Vec<_> = f.lines[0].iter().filter(|r| !r.text.trim().is_empty()).map(|r| (r.text.as_str(), r.dim)).collect();
        assert_eq!(row, [("ab", false), ("cd", true)]);
    }

    #[test]
    fn hidden_cursor_is_none() {
        assert!(frame_of(b"\x1b[?25l").cursor.is_none());
    }

    #[test]
    fn unfocused_cursor_is_hollow_and_not_baked() {
        let size = Size { cols: 20, rows: 3, cell_width: 8, cell_height: 16 };
        let mut term = Term::new(Config::default(), &size, VoidListener);
        let mut p: Processor = Processor::new();
        p.advance(&mut term, b"ab");
        let f = Frame::build(&term, false);
        assert_eq!(f.cursor.map(|c| (c.shape, c.col)), Some((CursorShape::HollowBlock, 2)));
        assert!(f.lines[0].iter().all(|r| r.bg != palette::cursor()), "no inverted block cell");
    }
}
