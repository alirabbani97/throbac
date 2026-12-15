//! Finds URLs and file paths in plain text, so they can be clicked (DESIGN.md section 4: links and
//! clickable paths; `file:line` opens a peek at that line).
use crate::LinkKind;

/// A link found in text, as a char range `[start, end)`.
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub start: usize,
    pub end: usize,
    pub kind: LinkKind,
    pub target: String,
}

const DELIMS: &str = "()[]{}<>\"'`|";
const TRAILING: &str = ".,;:!?";
/// Bare `name.ext` counts as a path only for these extensions (too many false hits otherwise).
const EXTS: &[&str] = &[
    "rs", "toml", "md", "json", "jsonl", "lock", "txt", "log", "yaml", "yml", "ts", "tsx", "js",
    "jsx", "mjs", "py", "go", "sh", "html", "css", "c", "h", "cpp", "hpp", "java", "kt", "swift",
    "rb", "php", "sql", "png", "jpg", "svg", "ini", "cfg", "conf",
];

pub fn find(text: &str) -> Vec<Found> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i].is_whitespace() || DELIMS.contains(chars[i]) {
            i += 1;
            continue;
        }
        let start = i;
        while i < chars.len() && !chars[i].is_whitespace() && !DELIMS.contains(chars[i]) {
            i += 1;
        }
        let mut end = i;
        while end > start && TRAILING.contains(chars[end - 1]) {
            end -= 1;
        }
        let token: String = chars[start..end].iter().collect();
        if let Some((kind, target)) = classify(&token) {
            out.push(Found {
                start,
                end,
                kind,
                target,
            });
        }
    }
    out
}

fn classify(token: &str) -> Option<(LinkKind, String)> {
    if token.starts_with("http://") || token.starts_with("https://") {
        return (token.len() > 8).then(|| (LinkKind::Url, token.to_owned()));
    }
    // file:line or file:line:col
    let (path, line) = split_line(token);
    if !is_path(path) {
        return None;
    }
    Some(if line {
        (LinkKind::FileLine, token.to_owned())
    } else {
        (LinkKind::Path, path.to_owned())
    })
}

fn split_line(token: &str) -> (&str, bool) {
    let mut path = token;
    let mut found = false;
    for _ in 0..2 {
        if let Some((head, tail)) = path.rsplit_once(':')
            && !tail.is_empty()
            && tail.bytes().all(|b| b.is_ascii_digit())
        {
            path = head;
            found = true;
        }
    }
    (path, found)
}

fn has_ext(name: &str, any: bool) -> bool {
    match name.rsplit_once('.') {
        Some((stem, ext))
            if !stem.is_empty()
                && !ext.is_empty()
                && ext.len() <= 6
                && ext.bytes().all(|b| b.is_ascii_alphanumeric()) =>
        {
            any || EXTS.contains(&ext.to_ascii_lowercase().as_str())
        }
        _ => false,
    }
}

fn is_path(p: &str) -> bool {
    if p.is_empty() || p.contains("://") || p.starts_with("//") {
        return false;
    }
    if p.starts_with("~/") || p.starts_with("./") || p.starts_with("../") {
        return true;
    }
    if let Some(rest) = p.strip_prefix('/') {
        return rest
            .chars()
            .next()
            .is_some_and(|c| c.is_alphanumeric() || c == '.' || c == '_');
    }
    let plain = p
        .chars()
        .all(|c| c.is_alphanumeric() || "/._-+@".contains(c));
    if !plain {
        return false;
    }
    if p.contains('/') {
        let last = p.rsplit('/').next().unwrap_or_default();
        return (p.ends_with('/') && p.len() > 1) || has_ext(last, true);
    }
    has_ext(p, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn targets(s: &str) -> Vec<(LinkKind, String)> {
        find(s).into_iter().map(|f| (f.kind, f.target)).collect()
    }

    #[test]
    fn urls_paths_and_lines() {
        assert_eq!(
            targets(
                "see https://example.com/a?b=1. and src/codec.rs:88, also (~/code/ferry/) or Cargo.toml"
            ),
            [
                (LinkKind::Url, "https://example.com/a?b=1".into()),
                (LinkKind::FileLine, "src/codec.rs:88".into()),
                (LinkKind::Path, "~/code/ferry/".into()),
                (LinkKind::Path, "Cargo.toml".into()),
            ]
        );
        assert_eq!(
            targets("/etc/hosts:3:7"),
            [(LinkKind::FileLine, "/etc/hosts:3:7".into())]
        );
    }

    #[test]
    fn not_links() {
        for s in [
            "and/or",
            "1/2",
            "e.g.",
            "v1.2",
            "// comment",
            "a, b",
            "foo.bar",
            "x:1",
            "https://",
        ] {
            assert!(find(s).is_empty(), "{s}");
        }
    }

    #[test]
    fn ranges_are_char_indices() {
        let f = &find("→ é/x.rs")[0];
        assert_eq!((f.start, f.end), (2, 8));
    }
}
