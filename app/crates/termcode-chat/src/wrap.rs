//! Word wrap to a cell width (section 9): break at spaces; a token longer than the row (a path, a
//! URL, a hash) breaks at the cell edge. Every space is kept (a wrapped row ends with the one it
//! broke at), so re-joining rows on copy gives the original text back.
use unicode_width::UnicodeWidthChar;

/// One display cell: a char, or `'\0'` for the second half of a wide char. `T` is per-char data
/// (style, link) carried along.
pub type Cells<T> = Vec<(char, T)>;

/// Display width of a char; tabs count as one space here (callers expand them first), control
/// and zero-width chars as nothing.
pub fn width(c: char) -> usize {
    c.width().unwrap_or(0)
}

/// Wraps one logical line (no '\n') to `w` cells. Returns the rows and whether each one
/// soft-wraps into the next. An empty line gives one empty row.
/// shortcut: zero-width chars (combining marks, ZWJ) are dropped; keep them on the previous cell
/// if text with them shows up.
pub fn wrap<T: Copy>(line: &[(char, T)], w: usize) -> Vec<(Cells<T>, bool)> {
    let w = w.max(1);
    let mut rows: Vec<Cells<T>> = Vec::new();
    let mut cur: Cells<T> = Vec::new();
    let mut i = 0;
    while i < line.len() {
        let space = line[i].0 == ' ';
        let mut j = i;
        while j < line.len() && (line[j].0 == ' ') == space {
            j += 1;
        }
        let seg = &line[i..j];
        let seg_w: usize = seg.iter().map(|&(c, _)| width(c)).sum();
        if space {
            // Spaces are kept (copy re-joins rows exactly): a run that overflows goes on to the next
            // row. Prose rarely hits this, since a word only fits with room for its space after it.
            for &(c, t) in seg {
                if cur.len() >= w {
                    rows.push(std::mem::take(&mut cur));
                }
                cur.push((c, t));
            }
        } else {
            // Room for the space after the word too, unless the line ends here. A word that doesn't
            // fit starts a new row; only one longer than a whole row is then broken.
            let trail = usize::from(j < line.len());
            if cur.len() + seg_w + trail > w && !cur.is_empty() {
                rows.push(std::mem::take(&mut cur));
            }
            for &(c, t) in seg {
                let cw = width(c);
                if cw == 0 {
                    continue;
                }
                // A wide char in a 1-cell row overflows rather than looping on empty rows.
                if cur.len() + cw > w && !cur.is_empty() {
                    rows.push(std::mem::take(&mut cur));
                }
                cur.push((c, t));
                if cw == 2 {
                    cur.push(('\0', t));
                }
            }
        }
        i = j;
    }
    rows.push(cur);
    let n = rows.len();
    rows.into_iter()
        .enumerate()
        .map(|(k, r)| (r, k + 1 < n))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(s: &str, w: usize) -> Vec<(String, bool)> {
        let line: Vec<(char, ())> = s.chars().map(|c| (c, ())).collect();
        wrap(&line, w)
            .into_iter()
            .map(|(r, wr)| {
                (
                    r.into_iter()
                        .map(|(c, _)| c)
                        .filter(|&c| c != '\0')
                        .collect(),
                    wr,
                )
            })
            .collect()
    }

    #[test]
    fn words_break_at_spaces_and_keep_one() {
        assert_eq!(
            rows("aaa bbb ccc", 7),
            [("aaa ".into(), true), ("bbb ccc".into(), false)]
        );
        // Joining wrapped rows gives the text back.
        let joined: String = rows("one two three four five six", 9)
            .into_iter()
            .map(|(r, _)| r)
            .collect();
        assert_eq!(joined, "one two three four five six");
    }

    #[test]
    fn long_tokens_break_at_the_edge() {
        assert_eq!(
            rows("see /a/very/long/path ok", 8),
            [
                ("see ".into(), true),
                ("/a/very/".into(), true),
                ("long/pat".into(), true),
                ("h ok".into(), false)
            ]
        );
    }

    #[test]
    fn wide_chars_take_two_cells_and_never_split() {
        let line: Vec<(char, ())> = "ab漢字".chars().map(|c| (c, ())).collect();
        let r = wrap(&line, 5);
        assert_eq!(r[0].0.iter().map(|x| x.0).collect::<String>(), "ab漢\0");
        assert_eq!(r[1].0.iter().map(|x| x.0).collect::<String>(), "字\0");
    }

    #[test]
    fn copy_round_trips_at_every_width() {
        let texts = [
            "one two three",
            "aaaa bbbb",
            "a    b  c",
            "  lead and trail  ",
            "漢字 かな x",
            "/a/very/long/path ok",
        ];
        for t in texts {
            for w in 1..12 {
                let r = rows(t, w);
                assert_eq!(
                    r.iter().map(|x| x.0.as_str()).collect::<String>(),
                    t,
                    "{t:?} at {w}"
                );
                let line: Vec<(char, ())> = t.chars().map(|c| (c, ())).collect();
                for (cells, _) in wrap(&line, w) {
                    // Only a wide char alone in a 1-cell row may overflow.
                    assert!(cells.len() <= w.max(2), "{t:?} at {w}");
                }
            }
        }
        // A word that exactly fills a row puts its space at the next row's start.
        assert_eq!(
            rows("aaaa bb", 4),
            [("aaaa".into(), true), (" bb".into(), false)]
        );
        assert_eq!(rows("漢", 1), [("漢".into(), false)]);
    }

    #[test]
    fn empty_and_indented_lines() {
        assert_eq!(rows("", 5), [(String::new(), false)]);
        assert_eq!(rows("  x", 5), [("  x".into(), false)]);
    }
}
