//! Row building blocks shared by the item layouts: prefixes of dead cells, styled spans, wrapped
//! logical lines, links.
use crate::wrap::wrap;
use crate::{Block, Cell, Link, LinkKind, Rgb, Row, Style, links, style};

/// Per-char data carried through wrapping.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Attr {
    pub style: Style,
    pub link: Option<u16>,
}

pub type Span = (char, Attr);

pub fn spans(text: &str, style: Style) -> Vec<Span> {
    text.chars()
        .map(|c| (if c == '\t' { ' ' } else { c }, Attr { style, link: None }))
        .collect()
}

/// `n` dead blank cells.
pub fn pad(n: usize) -> Vec<Cell> {
    deco(&" ".repeat(n), Style::default())
}

/// Dead cells drawing `text` (bullets, gutters, markers that copy must skip), one cell per char.
pub fn deco(text: &str, style: Style) -> Vec<Cell> {
    text.chars()
        .map(|ch| Cell {
            ch,
            style,
            dead: true,
            link: None,
        })
        .collect()
}

pub struct Builder {
    pub block: Block,
    pub cols: usize,
}

impl Builder {
    pub fn new(cols: usize) -> Self {
        Builder {
            block: Block::default(),
            cols: cols.max(1),
        }
    }

    pub fn link(&mut self, kind: LinkKind, target: String) -> u16 {
        if let Some(i) = self
            .block
            .links
            .iter()
            .position(|l| l.kind == kind && l.target == target)
        {
            return i as u16;
        }
        self.block.links.push(Link { kind, target });
        (self.block.links.len() - 1) as u16
    }

    /// Marks URLs and paths in `spans` as links (blue), unless they are already links.
    pub fn autolink(&mut self, spans: &mut [Span]) {
        let text: String = spans.iter().map(|s| s.0).collect();
        for f in links::find(&text) {
            if spans[f.start..f.end].iter().any(|s| s.1.link.is_some()) {
                continue;
            }
            let id = self.link(f.kind, f.target);
            for s in &mut spans[f.start..f.end] {
                s.1.link = Some(id);
                s.1.style.fg = style::LINK;
            }
        }
    }

    /// One logical line, word-wrapped: `first` starts the first row, `cont` the others (both the
    /// same width, usually dead cells). With `fill`, the row's background runs to the edge.
    pub fn line(&mut self, first: &[Cell], cont: &[Cell], content: &[Span], fill: Option<Rgb>) {
        debug_assert_eq!(first.len(), cont.len());
        let width = self.cols.saturating_sub(first.len()).max(1);
        for (k, (cells, wrapped)) in wrap(content, width).into_iter().enumerate() {
            let mut row = Row {
                cells: if k == 0 {
                    first.to_vec()
                } else {
                    cont.to_vec()
                },
                wrapped,
                rule: None,
            };
            let from = row.cells.len();
            row.cells.extend(cells.into_iter().map(|(ch, a)| Cell {
                ch,
                style: a.style,
                dead: false,
                link: a.link,
            }));
            if let Some(bg) = fill {
                for c in &mut row.cells[from..] {
                    c.style.bg.get_or_insert(bg);
                }
                while row.cells.len() < self.cols {
                    row.cells.push(Cell {
                        ch: ' ',
                        style: Style {
                            bg: Some(bg),
                            ..Style::default()
                        },
                        dead: true,
                        link: None,
                    });
                }
            }
            self.block.rows.push(row);
        }
    }

    /// A row of dead cells only (labels like "… +3 lines", rules).
    pub fn deco_row(&mut self, cells: Vec<Cell>) {
        let mut cells = cells;
        cells.truncate(self.cols);
        self.block.rows.push(Row {
            cells,
            wrapped: false,
            rule: None,
        });
    }

    pub fn blank(&mut self) {
        self.block.rows.push(Row::default());
    }

    /// The item's left line, on every row.
    pub fn rule(&mut self, col: usize, color: Rgb) {
        for r in &mut self.block.rows {
            r.rule = Some((col, color));
        }
    }
}
