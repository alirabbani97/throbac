//! Line diff of an Edit's old_string → new_string, and the file line number the snippet starts at
//! (read back from the tool result's numbered snippet).

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Op {
    Same,
    Del,
    Add,
}

/// Diff lines: (op, old line index or new line index, text).
pub fn lines<'a>(old: &'a str, new: &'a str) -> Vec<(Op, usize, &'a str)> {
    let a: Vec<&str> = if old.is_empty() {
        Vec::new()
    } else {
        old.lines().collect()
    };
    let b: Vec<&str> = if new.is_empty() {
        Vec::new()
    } else {
        new.lines().collect()
    };
    let (n, m) = (a.len(), b.len());
    // LCS table; huge edits fall back to "all removed, all added".
    if n * m > 250_000 {
        let mut out: Vec<_> = a
            .iter()
            .enumerate()
            .map(|(i, s)| (Op::Del, i, *s))
            .collect();
        out.extend(b.iter().enumerate().map(|(i, s)| (Op::Add, i, *s)));
        return out;
    }
    let mut t = vec![0u32; (n + 1) * (m + 1)];
    let at = |i: usize, j: usize| i * (m + 1) + j;
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            t[at(i, j)] = if a[i] == b[j] {
                t[at(i + 1, j + 1)] + 1
            } else {
                t[at(i + 1, j)].max(t[at(i, j + 1)])
            };
        }
    }
    let (mut i, mut j, mut out) = (0, 0, Vec::new());
    while i < n || j < m {
        if i < n && j < m && a[i] == b[j] {
            out.push((Op::Same, j, b[j]));
            i += 1;
            j += 1;
        } else if i < n && (j == m || t[at(i + 1, j)] >= t[at(i, j + 1)]) {
            // Removals before additions, like a unified diff.
            out.push((Op::Del, i, a[i]));
            i += 1;
        } else {
            out.push((Op::Add, j, b[j]));
            j += 1;
        }
    }
    out
}

/// The file line where `first` sits, from a tool result's numbered snippet (`cat -n` style:
/// "   12\ttext" or "    12→text").
/// shortcut: takes the first snippet line equal to `first`; a repeated line (`}`) can pick the
/// wrong one, upgrade by matching the whole new_string block.
pub fn base_line(result: &str, first: &str) -> Option<usize> {
    let first = first.trim_end();
    result
        .lines()
        .filter_map(numbered)
        .find_map(|(n, text)| (text.trim_end() == first).then_some(n))
}

/// A `cat -n` style line: its number and text.
pub fn numbered(l: &str) -> Option<(usize, &str)> {
    let t = l.trim_start();
    let digits = t.len() - t.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    let rest = &t[digits..];
    let text = rest.strip_prefix('\t').or_else(|| rest.strip_prefix('→'))?;
    Some((t[..digits].parse().ok()?, text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_diff() {
        let d = lines("a\nb\nc", "a\nB\nc\nd");
        let ops: Vec<_> = d.iter().map(|(o, _, s)| (*o, *s)).collect();
        assert_eq!(
            ops,
            [
                (Op::Same, "a"),
                (Op::Del, "b"),
                (Op::Add, "B"),
                (Op::Same, "c"),
                (Op::Add, "d")
            ]
        );
        assert_eq!(lines("", "x"), [(Op::Add, 0, "x")]);
    }

    #[test]
    fn finds_the_snippet_line() {
        let r = "The file x.rs has been updated. Here's the result:\n    11\tfn a() {}\n    12\t    let b = 2;\n";
        assert_eq!(base_line(r, "    let b = 2;"), Some(12));
        assert_eq!(base_line("     7→use std::io;", "use std::io;"), Some(7));
        assert_eq!(base_line(r, "missing"), None);
    }
}
