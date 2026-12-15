//! Selection model, UI-agnostic: works on any fixed-width grid of cells addressed by absolute line
//! (0 = oldest line kept) and column, so selections stay on their text while output scrolls. The
//! terminal and the chat view both plug in through `Grid`.

/// What selection needs from a grid.
pub trait Grid {
    fn cols(&self) -> usize;
    /// One char per cell (`'\0'` for the second half of a wide char), and whether the row
    /// soft-wraps into the next one. `None` outside the grid.
    fn row(&self, line: i64) -> Option<(Vec<char>, bool)>;
}

/// A cell. Ordered by line, then column.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Pos {
    pub line: i64,
    pub col: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Piece {
    /// Running text between two cells (inclusive, either order).
    Text(Pos, Pos),
    /// Block between two corner cells.
    Rect(Pos, Pos),
    /// Any set of cells (a finished lasso), sorted.
    Cells(Vec<Pos>),
}

/// Pieces in the order they were made, plus a lasso path being drawn (points in cell units:
/// x = column, y = absolute line).
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Selection {
    pub pieces: Vec<Piece>,
    pub lasso: Vec<(f32, f32)>,
}

impl Selection {
    pub fn is_empty(&self) -> bool {
        self.pieces.is_empty() && self.lasso.is_empty()
    }

    pub fn clear(&mut self) {
        self.pieces.clear();
        self.lasso.clear();
    }

    /// Moves the free end of the last Text/Rect piece (while dragging).
    pub fn drag_to(&mut self, to: Pos) {
        if let Some(Piece::Text(_, head) | Piece::Rect(_, head)) = self.pieces.last_mut() {
            *head = to;
        }
    }

    /// Turns the lasso path into a piece of the cells whose centre falls inside it.
    pub fn finish_lasso(&mut self, cols: usize) {
        let cells = cells_in(&std::mem::take(&mut self.lasso), cols);
        if !cells.is_empty() {
            self.pieces.push(Piece::Cells(cells));
        }
    }

    /// Selected column ranges `[start, end)` on `line` with the index of their piece (pieces get
    /// different tints), for drawing. May overlap.
    pub fn spans(&self, line: i64, cols: usize) -> Vec<(usize, usize, usize)> {
        let mut out = Vec::new();
        for (n, piece) in self.pieces.iter().enumerate() {
            match piece {
                Piece::Text(a, b) => {
                    let (s, e) = (a.min(b), a.max(b));
                    if (s.line..=e.line).contains(&line) {
                        let start = if line == s.line { s.col } else { 0 };
                        let end = if line == e.line { e.col + 1 } else { cols };
                        out.push((start, end.min(cols), n));
                    }
                }
                Piece::Rect(a, b) => {
                    if (a.line.min(b.line)..=a.line.max(b.line)).contains(&line) {
                        out.push((a.col.min(b.col), (a.col.max(b.col) + 1).min(cols), n));
                    }
                }
                Piece::Cells(cells) => {
                    for p in cells.iter().filter(|p| p.line == line) {
                        match out.last_mut() {
                            Some((_, end, m)) if *end == p.col && *m == n => *end += 1,
                            _ => out.push((p.col, p.col + 1, n)),
                        }
                    }
                }
            }
        }
        out
    }

    /// Text to copy: each piece's text, joined one per line in the order the pieces were made.
    pub fn text(&self, grid: &dyn Grid) -> String {
        self.pieces.iter().map(|p| piece_text(p, grid)).collect::<Vec<_>>().join("\n")
    }
}

fn cells_text(chars: &[char], cols: impl Iterator<Item = usize>) -> String {
    cols.filter_map(|c| chars.get(c)).filter(|c| **c != '\0').collect()
}

fn piece_text(piece: &Piece, grid: &dyn Grid) -> String {
    let cols = grid.cols();
    let row = |line| grid.row(line).unwrap_or_default();
    match piece {
        Piece::Text(a, b) => {
            let (s, e) = (a.min(b), a.max(b));
            let mut out = String::new();
            for line in s.line..=e.line {
                let (chars, wrapped) = row(line);
                let start = if line == s.line { s.col } else { 0 };
                let end = if line == e.line { e.col + 1 } else { cols };
                out += &cells_text(&chars, start..end);
                // Clean copy: a soft wrap is not a line break; trailing blanks of a real line go.
                if line != e.line && !wrapped {
                    out.truncate(out.trim_end_matches(' ').len());
                    out.push('\n');
                }
            }
            out.trim_end_matches(' ').to_owned()
        }
        Piece::Rect(a, b) => {
            let (c0, c1) = (a.col.min(b.col), a.col.max(b.col));
            (a.line.min(b.line)..=a.line.max(b.line))
                .map(|line| cells_text(&row(line).0, c0..c1 + 1).trim_end_matches(' ').to_owned())
                .collect::<Vec<_>>()
                .join("\n")
        }
        Piece::Cells(cells) => {
            let mut lines: Vec<String> = Vec::new();
            let mut cur = None;
            for p in cells {
                if cur != Some(p.line) {
                    cur = Some(p.line);
                    lines.push(String::new());
                }
                let chars = row(p.line).0;
                lines.last_mut().unwrap().extend(chars.get(p.col).filter(|c| **c != '\0'));
            }
            lines.iter().map(|l| l.trim_end_matches(' ')).collect::<Vec<_>>().join("\n")
        }
    }
}

/// Characters that end a word (besides whitespace), so `(foo)` or `a,b` select the inner word
/// while paths and URLs (`/`, `.`, `:`, `-`, `~`) stay whole.
const WORD_STOPS: &str = "()[]{}<>'\"`|,;";

/// Double-click: the word under `at`, or just that cell when it is a blank or a stop character.
/// shortcut: a word stops at a soft wrap; follow wraps if long wrapped paths get clicked a lot.
pub fn word_at(grid: &dyn Grid, at: Pos) -> (Pos, Pos) {
    let chars = grid.row(at.line).unwrap_or_default().0;
    let is_word = |c: usize| chars.get(c).is_some_and(|ch| !ch.is_whitespace() && !WORD_STOPS.contains(*ch));
    if !is_word(at.col) {
        return (at, at);
    }
    let mut s = at.col;
    while s > 0 && is_word(s - 1) {
        s -= 1;
    }
    let mut e = at.col;
    while is_word(e + 1) {
        e += 1;
    }
    (Pos { line: at.line, col: s }, Pos { line: at.line, col: e })
}

/// Triple-click: the whole logical line under `at`, across soft wraps.
pub fn line_at(grid: &dyn Grid, at: Pos) -> (Pos, Pos) {
    let wrapped = |line| grid.row(line).is_some_and(|(_, w)| w);
    let mut s = at.line;
    while wrapped(s - 1) {
        s -= 1;
    }
    let mut e = at.line;
    while wrapped(e) {
        e += 1;
    }
    (Pos { line: s, col: 0 }, Pos { line: e, col: grid.cols().saturating_sub(1) })
}

/// The logical line holding `at`, its soft-wrapped rows joined: the text (wide chars' second
/// halves left out) and each char's cell, so a link found in the text maps back to cells.
pub fn logical_line(grid: &dyn Grid, at: Pos) -> (String, Vec<Pos>) {
    let (s, e) = line_at(grid, at);
    let (mut text, mut cells) = (String::new(), Vec::new());
    for line in s.line..=e.line {
        let Some((row, _)) = grid.row(line) else { continue };
        for (col, ch) in row.into_iter().enumerate().filter(|&(_, ch)| ch != '\0') {
            text.push(ch);
            cells.push(Pos { line, col });
        }
    }
    (text, cells)
}

/// Find: every match of `query` in `lines`, ignoring case, as (first cell, last cell). A
/// logical line's soft-wrapped rows are searched as one, so a match may span a wrap; `'\0'`
/// cells (wide chars' second halves, the chat's dead cells) are skipped. Matches don't overlap.
pub fn find(grid: &dyn Grid, lines: std::ops::Range<i64>, query: &str) -> Vec<(Pos, Pos)> {
    // One char each way, so columns stay aligned (a char whose lower case is longer keeps its
    // first char).
    let low = |c: char| c.to_lowercase().next().unwrap_or(c);
    let q: Vec<char> = query.chars().map(low).collect();
    let mut out = Vec::new();
    if q.is_empty() {
        return out;
    }
    let (mut text, mut cells): (Vec<char>, Vec<Pos>) = (Vec::new(), Vec::new());
    for line in lines {
        let Some((row, wrapped)) = grid.row(line) else { continue };
        for (col, ch) in row.into_iter().enumerate().filter(|&(_, ch)| ch != '\0') {
            text.push(low(ch));
            cells.push(Pos { line, col });
        }
        if wrapped {
            continue;
        }
        let mut i = 0;
        while i + q.len() <= text.len() {
            if text[i..i + q.len()] == q[..] {
                out.push((cells[i], cells[i + q.len() - 1]));
                i += q.len();
            } else {
                i += 1;
            }
        }
        text.clear();
        cells.clear();
    }
    out
}

/// Point-in-polygon (even-odd rule).
pub fn inside(poly: &[(f32, f32)], x: f32, y: f32) -> bool {
    let mut hit = false;
    let mut j = poly.len().wrapping_sub(1);
    for (i, &(xi, yi)) in poly.iter().enumerate() {
        let (xj, yj) = poly[j];
        if (yi > y) != (yj > y) && x < (xj - xi) * (y - yi) / (yj - yi) + xi {
            hit = !hit;
        }
        j = i;
    }
    hit
}

/// Cells whose centre is inside the lasso path, sorted by line then column.
pub fn cells_in(path: &[(f32, f32)], cols: usize) -> Vec<Pos> {
    if path.len() < 3 || cols == 0 {
        return Vec::new();
    }
    let (min_y, max_y) = path.iter().fold((f32::MAX, f32::MIN), |(lo, hi), p| (lo.min(p.1), hi.max(p.1)));
    let (min_x, max_x) = path.iter().fold((f32::MAX, f32::MIN), |(lo, hi), p| (lo.min(p.0), hi.max(p.0)));
    let c0 = (min_x.floor().max(0.0) as usize).min(cols - 1);
    let c1 = (max_x.floor().max(0.0) as usize).min(cols - 1);
    let mut out = Vec::new();
    for line in min_y.floor() as i64..=max_y.floor() as i64 {
        for col in c0..=c1 {
            if inside(path, col as f32 + 0.5, line as f32 + 0.5) {
                out.push(Pos { line, col });
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Rows of (text, soft-wrapped), 10 columns.
    struct Rows(Vec<(&'static str, bool)>);

    impl Grid for Rows {
        fn cols(&self) -> usize {
            10
        }
        fn row(&self, line: i64) -> Option<(Vec<char>, bool)> {
            let (text, wrapped) = *self.0.get(usize::try_from(line).ok()?)?;
            Some((format!("{text:<10}").chars().collect(), wrapped))
        }
    }

    fn p(line: i64, col: usize) -> Pos {
        Pos { line, col }
    }

    fn sel(pieces: Vec<Piece>) -> Selection {
        Selection { pieces, lasso: Vec::new() }
    }

    /// Find ignores case, follows a soft wrap, skips '\0' cells and stops at real line ends.
    #[test]
    fn find_matches_across_wraps_ignoring_case() {
        let g = Rows(vec![("Foo foo", false), ("abcdefghFo", true), ("o end", false), ("fo", false), ("o", false)]);
        assert_eq!(
            find(&g, 0..5, "FOO"),
            [(p(0, 0), p(0, 2)), (p(0, 4), p(0, 6)), (p(1, 8), p(2, 0))],
            "no match across the real break after row 3"
        );
        assert_eq!(find(&g, 1..3, "foo"), [(p(1, 8), p(2, 0))], "only the lines asked");
        assert!(find(&g, 0..5, "").is_empty());
        // Non-overlapping, and a wide char's second half doesn't break a word.
        assert_eq!(find(&Rows(vec![("aaaa", false)]), 0..1, "aa"), [(p(0, 0), p(0, 1)), (p(0, 2), p(0, 3))]);
        struct Wide;
        impl Grid for Wide {
            fn cols(&self) -> usize {
                4
            }
            fn row(&self, line: i64) -> Option<(Vec<char>, bool)> {
                (line == 0).then(|| (vec!['界', '\0', 'x', ' '], false))
            }
        }
        assert_eq!(find(&Wide, 0..1, "界x"), [(p(0, 0), p(0, 2))]);
    }

    /// A URL soft-wrapped over two rows is one logical line; each char keeps its cell.
    #[test]
    fn logical_line_joins_wrapped_rows() {
        let g = Rows(vec![("x", false), ("see https:", true), ("//a.io/b", false)]);
        let (text, cells) = logical_line(&g, p(2, 3));
        assert_eq!(text.trim_end(), "see https://a.io/b");
        assert_eq!((cells[4], cells[10], cells.len()), (p(1, 4), p(2, 0), 20));
        assert_eq!(logical_line(&g, p(0, 0)).0.trim_end(), "x");
    }

    #[test]
    fn clean_copy_of_wrapped_lines() {
        // "hello wonderful world" soft-wrapped over three rows, then a short real line.
        let g = Rows(vec![("hello wond", true), ("erful worl", true), ("d", false), ("next", false)]);
        let s = sel(vec![Piece::Text(p(3, 9), p(0, 0))]); // either drag direction
        assert_eq!(s.text(&g), "hello wonderful world\nnext");
        // Trailing blanks of a real line are trimmed, also mid-selection.
        assert_eq!(sel(vec![Piece::Text(p(2, 0), p(3, 9))]).text(&g), "d\nnext");
    }

    #[test]
    fn word_and_line_rules() {
        let g = Rows(vec![("ls (a/b.c)", false), ("x  y", true), ("z", false)]);
        assert_eq!(word_at(&g, p(0, 6)), (p(0, 4), p(0, 8))); // a/b.c, without the brackets
        assert_eq!(word_at(&g, p(0, 1)), (p(0, 0), p(0, 1))); // ls
        assert_eq!(word_at(&g, p(0, 2)), (p(0, 2), p(0, 2))); // a blank selects only itself
        assert_eq!(line_at(&g, p(2, 0)), (p(1, 0), p(2, 9))); // the logical line spans the wrap
        assert_eq!(line_at(&g, p(0, 3)), (p(0, 0), p(0, 9)));
    }

    #[test]
    fn pieces_join_in_order_made() {
        let g = Rows(vec![("one two", false), ("three", false)]);
        let s = sel(vec![Piece::Text(p(1, 0), p(1, 4)), Piece::Text(p(0, 4), p(0, 6)), Piece::Text(p(0, 0), p(0, 2))]);
        assert_eq!(s.text(&g), "three\ntwo\none");
    }

    #[test]
    fn rectangle() {
        let g = Rows(vec![("abcdef", false), ("ghijkl", false), ("mn", false)]);
        let s = sel(vec![Piece::Rect(p(2, 3), p(0, 1))]);
        assert_eq!(s.text(&g), "bcd\nhij\nn");
        assert_eq!(s.spans(1, 10), vec![(1, 4, 0)]);
        assert!(s.spans(3, 10).is_empty());
    }

    #[test]
    fn lasso() {
        let tri = [(0.0, 0.0), (4.0, 0.0), (0.0, 4.0)];
        assert!(inside(&tri, 0.5, 0.5));
        assert!(!inside(&tri, 3.5, 3.5));
        // Diamond around the middle of a 5x5 block: centre cells only.
        let g = Rows(vec![("abcde", false), ("fghij", false), ("klmno", false), ("pqrst", false), ("uvwxy", false)]);
        let mut s = Selection { lasso: vec![(2.5, 0.0), (5.0, 2.5), (2.5, 5.0), (0.0, 2.5)], ..Default::default() };
        s.finish_lasso(10);
        assert!(s.lasso.is_empty());
        assert_eq!(s.text(&g), "c\nghi\nklmno\nqrs\nw");
        assert_eq!(s.spans(1, 10), vec![(1, 4, 0)]);
    }

    #[test]
    fn survives_scrolling() {
        // Absolute lines don't move when output scrolls: the same piece still finds its text
        // after new lines are appended below it.
        let mut g = Rows(vec![("old", false), ("keep me", false)]);
        let s = sel(vec![Piece::Text(p(1, 0), p(1, 6))]);
        assert_eq!(s.text(&g), "keep me");
        g.0.extend([("new 1", false), ("new 2", false), ("new 3", false)]);
        assert_eq!(s.text(&g), "keep me");
        assert_eq!(s.spans(1, 10), vec![(0, 7, 0)]);
    }
}
