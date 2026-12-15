//! A small per-line highlighter for code blocks and diffs (section 1 syntax colours): comments,
//! strings, numbers, keywords, plus types, functions / macros and a few language specials.
//! Only "inside a block comment or multi-line string" carries from line to line, so half-streamed
//! code colours the same as it will when complete: earlier lines never depend on later ones.
use crate::build::{self, Span};
use crate::{Rgb, Style, style};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Lang {
    Rust,
    Js,
    Python,
    Shell,
    Json,
    Toml,
    Html,
    Css,
}

/// From a code fence's info string or a file extension.
pub fn lang(name: &str) -> Option<Lang> {
    Some(match name.trim().to_ascii_lowercase().as_str() {
        "rust" | "rs" => Lang::Rust,
        "js" | "javascript" | "jsx" | "mjs" | "cjs" | "ts" | "typescript" | "tsx" => Lang::Js,
        "py" | "python" | "python3" => Lang::Python,
        "sh" | "bash" | "zsh" | "shell" | "console" => Lang::Shell,
        "json" | "jsonc" | "jsonl" => Lang::Json,
        "toml" => Lang::Toml,
        "html" | "htm" | "xml" | "svg" => Lang::Html,
        "css" | "scss" => Lang::Css,
        _ => return None,
    })
}

pub fn lang_of_path(path: &str) -> Option<Lang> {
    path.rsplit_once('.').and_then(|(_, ext)| lang(ext))
}

/// What carries to the next line: the end of an open block comment or multi-line string.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct State {
    open: Option<(&'static str, Rgb, bool)>, // (end, colour, escapes)
}

const RUST_KW: &[&str] = &[
    "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern",
    "false", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub",
    "ref", "return", "self", "Self", "static", "struct", "super", "trait", "true", "type",
    "unsafe", "use", "where", "while",
];
const JS_KW: &[&str] = &[
    "as",
    "async",
    "await",
    "break",
    "case",
    "catch",
    "class",
    "const",
    "continue",
    "default",
    "delete",
    "do",
    "else",
    "enum",
    "export",
    "extends",
    "false",
    "finally",
    "for",
    "from",
    "function",
    "if",
    "implements",
    "import",
    "in",
    "instanceof",
    "interface",
    "let",
    "new",
    "null",
    "of",
    "private",
    "protected",
    "public",
    "readonly",
    "return",
    "static",
    "super",
    "switch",
    "this",
    "throw",
    "true",
    "try",
    "type",
    "typeof",
    "undefined",
    "var",
    "void",
    "while",
    "yield",
];
const PY_KW: &[&str] = &[
    "False", "None", "True", "and", "as", "assert", "async", "await", "break", "class", "continue",
    "def", "del", "elif", "else", "except", "finally", "for", "from", "global", "if", "import",
    "in", "is", "lambda", "nonlocal", "not", "or", "pass", "raise", "return", "self", "try",
    "while", "with", "yield",
];
const SH_KW: &[&str] = &[
    "if", "then", "else", "elif", "fi", "for", "while", "until", "do", "done", "case", "esac",
    "in", "function", "return", "local", "export", "readonly", "set", "unset", "exit", "source",
    "alias",
];

/// A colour per char of `line` (`None` = plain); comments are `SYN_COMMENT` (drawn italic).
pub fn colors(line: &str, lang: Lang, st: &mut State) -> Vec<Option<Rgb>> {
    let c: Vec<char> = line.chars().collect();
    let n = c.len();
    let mut out = vec![None; n];
    let at = |i: usize, s: &str| {
        s.chars()
            .enumerate()
            .all(|(k, ch)| c.get(i + k) == Some(&ch))
    };
    let is_word = |ch: char| {
        ch.is_alphanumeric() || ch == '_' || (matches!(lang, Lang::Html | Lang::Css) && ch == '-')
    };
    // Index just past `end` from `from` on (skipping escaped chars), if it's on this line.
    let close = |from: usize, end: &str, esc: bool| {
        let mut k = from;
        while k < n {
            if esc && c[k] == '\\' {
                k += 2;
            } else if at(k, end) {
                return Some(k + end.chars().count());
            } else {
                k += 1;
            }
        }
        None
    };
    let mut i = 0;
    if let Some((end, color, esc)) = st.open {
        let j = close(0, end, esc);
        let to = j.unwrap_or(n);
        out[..to].fill(Some(color));
        if j.is_none() {
            return out;
        }
        st.open = None;
        i = to;
    }
    let (line_comment, block): (&[&str], Option<(&str, &'static str)>) = match lang {
        Lang::Rust | Lang::Js => (&["//"], Some(("/*", "*/"))),
        Lang::Css => (&[], Some(("/*", "*/"))),
        Lang::Html => (&[], Some(("<!--", "-->"))),
        Lang::Python | Lang::Shell | Lang::Toml => (&["#"], None),
        Lang::Json => (&[], None),
    };
    let first_word = c.iter().position(|ch| !ch.is_whitespace()).unwrap_or(0);
    let mut in_tag = false; // Html: inside <...>
    let mut defines = false; // the last word was fn / def / function: this one is a name
    while i < n {
        let ch = c[i];
        let prev = i.checked_sub(1).map(|k| c[k]);
        let start = prev.is_none_or(char::is_whitespace);
        let paint = |out: &mut Vec<Option<Rgb>>, a: usize, b: usize, color| {
            out[a..b.min(n)].fill(Some(color))
        };
        // Comments.
        if line_comment.iter().any(|p| at(i, p)) && (lang != Lang::Shell || start) {
            paint(&mut out, i, n, style::SYN_COMMENT);
            break;
        }
        if let Some((open, end)) = block
            && at(i, open)
        {
            match close(i + open.len(), end, false) {
                Some(j) => {
                    paint(&mut out, i, j, style::SYN_COMMENT);
                    i = j;
                }
                None => {
                    paint(&mut out, i, n, style::SYN_COMMENT);
                    st.open = Some((end, style::SYN_COMMENT, false));
                    break;
                }
            }
            continue;
        }
        // Strings.
        let quotes = match lang {
            Lang::Js => "\"'`",
            Lang::Rust | Lang::Json => "\"",
            Lang::Html if !in_tag => "",
            _ => "\"'",
        };
        let rust_char = lang == Lang::Rust
            && ch == '\''
            && (c.get(i + 1) == Some(&'\\') || c.get(i + 2) == Some(&'\''));
        if quotes.contains(ch) || rust_char {
            let triple =
                matches!(lang, Lang::Python | Lang::Toml) && (at(i, "\"\"\"") || at(i, "'''"));
            let end: &'static str = match (ch, triple) {
                ('"', true) => "\"\"\"",
                ('\'', true) => "'''",
                ('"', _) => "\"",
                ('\'', _) => "'",
                _ => "`",
            };
            let esc = !(ch == '\'' && matches!(lang, Lang::Shell | Lang::Toml));
            let multi = triple
                || matches!(
                    (lang, ch),
                    (Lang::Rust, '"') | (Lang::Js, '`') | (Lang::Shell, _)
                );
            match close(i + end.len(), end, esc) {
                Some(j) => {
                    paint(&mut out, i, j, style::SYN_STRING);
                    i = j;
                }
                None => {
                    paint(&mut out, i, n, style::SYN_STRING);
                    if multi {
                        st.open = Some((end, style::SYN_STRING, esc));
                    }
                    break;
                }
            }
            continue;
        }
        // Rust lifetimes ('a) after char literals were ruled out.
        if lang == Lang::Rust && ch == '\'' {
            let j = (i + 1..n).find(|&k| !is_word(c[k])).unwrap_or(n);
            paint(&mut out, i, j, style::SYN_KEYWORD);
            i = j.max(i + 1);
            continue;
        }
        // Numbers (with suffixes and units: 1_000u32, 0xff, 1.5e3, 10px), CSS hex colours.
        let css_hex =
            lang == Lang::Css && ch == '#' && c.get(i + 1).is_some_and(char::is_ascii_hexdigit);
        if (ch.is_ascii_digit() && !prev.is_some_and(is_word)) || css_hex {
            let mut j = i + 1;
            while j < n
                && (c[j].is_alphanumeric()
                    || c[j] == '_'
                    || (c[j] == '.' && c.get(j + 1).is_some_and(char::is_ascii_digit)))
            {
                j += 1;
            }
            paint(&mut out, i, j, style::SYN_NUMBER);
            i = j;
            continue;
        }
        // Rust attributes, Python decorators, CSS at-rules, shell variables and flags.
        let attr = lang == Lang::Rust && ch == '#' && (at(i + 1, "[") || at(i + 1, "!["));
        if attr {
            let j = (i..n).find(|&k| c[k] == ']').map_or(n, |k| k + 1);
            paint(&mut out, i, j, style::SYN_MACRO);
            i = j;
            continue;
        }
        if (lang == Lang::Python && ch == '@' && i == first_word)
            || (lang == Lang::Css && ch == '@')
        {
            let j = (i + 1..n)
                .find(|&k| !(is_word(c[k]) || c[k] == '.'))
                .unwrap_or(n);
            paint(
                &mut out,
                i,
                j,
                if lang == Lang::Css {
                    style::SYN_KEYWORD
                } else {
                    style::SYN_MACRO
                },
            );
            i = j.max(i + 1);
            continue;
        }
        if lang == Lang::Shell && ch == '$' {
            let j = if at(i + 1, "{") {
                (i..n).find(|&k| c[k] == '}').map_or(n, |k| k + 1)
            } else {
                (i + 1..n).find(|&k| !is_word(c[k])).unwrap_or(n)
            };
            paint(&mut out, i, j, style::SYN_TYPE);
            i = j.max(i + 1);
            continue;
        }
        if lang == Lang::Shell
            && ch == '-'
            && start
            && c.get(i + 1).is_some_and(|&x| x.is_alphabetic() || x == '-')
        {
            let j = (i..n)
                .find(|&k| c[k].is_whitespace() || c[k] == '=')
                .unwrap_or(n);
            paint(&mut out, i, j, style::SYN_KEYWORD);
            i = j;
            continue;
        }
        if lang == Lang::Html && ch == '<' {
            in_tag = c
                .get(i + 1)
                .is_some_and(|&x| x.is_alphabetic() || x == '/' || x == '!');
        } else if lang == Lang::Html && ch == '>' {
            in_tag = false;
        }
        if lang == Lang::Toml && ch == '[' && i == first_word {
            let j = (i..n).rev().find(|&k| c[k] == ']').map_or(n, |k| k + 1);
            paint(&mut out, i, j, style::SYN_TYPE);
            i = j;
            continue;
        }
        // Words.
        if (ch.is_alphabetic() || ch == '_') && !prev.is_some_and(is_word) {
            let j = (i..n).find(|&k| !is_word(c[k])).unwrap_or(n);
            let word: String = c[i..j].iter().collect();
            let next = (j..n).map(|k| c[k]).find(|x| !x.is_whitespace());
            let kw = match lang {
                Lang::Rust => RUST_KW,
                Lang::Js => JS_KW,
                Lang::Python => PY_KW,
                Lang::Shell => SH_KW,
                Lang::Json => &["true", "false", "null"],
                Lang::Toml => &["true", "false"],
                Lang::Html | Lang::Css => &[],
            };
            let upper = word.starts_with(|x: char| x.is_uppercase());
            let named = std::mem::replace(
                &mut defines,
                matches!(word.as_str(), "fn" | "def" | "function"),
            );
            let color = match lang {
                _ if kw.contains(&word.as_str()) => Some(style::SYN_KEYWORD),
                Lang::Rust | Lang::Js | Lang::Python if named => Some(style::SYN_MACRO),
                Lang::Rust if c.get(j) == Some(&'!') => {
                    paint(&mut out, i, j + 1, style::SYN_MACRO);
                    i = j + 1;
                    continue;
                }
                Lang::Rust | Lang::Js | Lang::Python if upper => Some(style::SYN_TYPE),
                Lang::Rust | Lang::Js | Lang::Python if c.get(j) == Some(&'(') => {
                    Some(style::SYN_MACRO)
                }
                Lang::Toml if i == first_word && next == Some('=') => Some(style::SYN_MACRO),
                Lang::Html
                    if prev == Some('<') || (prev == Some('/') && i >= 2 && c[i - 2] == '<') =>
                {
                    Some(style::SYN_KEYWORD)
                }
                Lang::Html if in_tag && next == Some('=') => Some(style::SYN_TYPE),
                Lang::Css if i == first_word && next == Some(':') && !c.contains(&'{') => {
                    Some(style::SYN_TYPE)
                }
                _ => None,
            };
            if let Some(color) = color {
                paint(&mut out, i, j, color);
            }
            i = j;
            continue;
        }
        i += 1;
    }
    out
}

/// `line` as spans in `base`, recoloured for `lang` (comments italic).
pub fn spans(line: &str, lang: Option<Lang>, st: &mut State, base: Style) -> Vec<Span> {
    let mut s = build::spans(line, base);
    if let Some(lang) = lang {
        for (sp, c) in s
            .iter_mut()
            .zip(colors(line, lang, st))
            .filter_map(|(sp, c)| Some((sp, c?)))
        {
            sp.1.style.fg = c;
            sp.1.style.italic = c == style::SYN_COMMENT;
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use style::{
        SYN_COMMENT as C, SYN_KEYWORD as K, SYN_MACRO as M, SYN_NUMBER as N, SYN_STRING as S,
        SYN_TYPE as T,
    };

    /// The line with each coloured run tagged: "fn" in keyword colour reads `K[fn]`.
    fn tags(lines: &str, lang: Lang) -> Vec<String> {
        let mut st = State::default();
        lines
            .lines()
            .map(|l| {
                let cols = colors(l, lang, &mut st);
                let name = |c: Option<Rgb>| match c {
                    Some(c) if c == K => "K",
                    Some(c) if c == S => "S",
                    Some(c) if c == N => "N",
                    Some(c) if c == C => "C",
                    Some(c) if c == T => "T",
                    Some(c) if c == M => "M",
                    _ => "",
                };
                let mut out = String::new();
                let mut cur = None;
                for (ch, col) in l.chars().zip(cols) {
                    if col != cur {
                        if cur.is_some() {
                            out.push(']');
                        }
                        if col.is_some() {
                            out += name(col);
                            out.push('[');
                        }
                        cur = col;
                    }
                    out.push(ch);
                }
                if cur.is_some() {
                    out.push(']');
                }
                out
            })
            .collect()
    }

    #[test]
    fn rust() {
        assert_eq!(
            tags(
                "#[derive(Debug)]\npub fn len<'a>(s: &'a str) -> usize { s.len() + 0x1f } // done\nlet c = '\\n'; println!(\"hi {x}\");\nlet v: Vec<u8> = Vec::new(); /* open\nstill */ 1.5",
                Lang::Rust
            ),
            [
                "M[#[derive(Debug)]]",
                "K[pub] K[fn] M[len]<K['a]>(s: &K['a] str) -> usize { s.M[len]() + N[0x1f] } C[// done]",
                "K[let] c = S['\\n']; M[println!](S[\"hi {x}\"]);",
                "K[let] v: T[Vec]<u8> = T[Vec]::M[new](); C[/* open]",
                "C[still */] N[1.5]",
            ]
        );
    }

    #[test]
    fn multi_line_strings_and_half_streamed_code() {
        assert_eq!(
            tags("x = \"\"\"doc\nmore\"\"\" # c", Lang::Python),
            ["x = S[\"\"\"doc]", "S[more\"\"\"] C[# c]"]
        );
        // A prefix colours its complete lines exactly as the whole does.
        let full = "const a = `x\ny` + 1; // n\nfunction f() { return 'q' }";
        let whole = tags(full, Lang::Js);
        for cut in 0..full.len() {
            if full.is_char_boundary(cut) {
                let part = tags(&full[..cut], Lang::Js);
                let done = full[..cut].matches('\n').count();
                assert_eq!(part[..done], whole[..done], "cut at {cut}");
            }
        }
    }

    #[test]
    fn other_languages() {
        assert_eq!(
            tags(
                "ls -la --color=auto \"$HOME\" $PATH # list\necho a#b",
                Lang::Shell
            ),
            [
                "ls K[-la] K[--color]=auto S[\"$HOME\"] T[$PATH] C[# list]",
                "echo a#b"
            ]
        );
        assert_eq!(
            tags("{\"a\": [1, true, null]}", Lang::Json),
            ["{S[\"a\"]: [N[1], K[true], K[null]]}"]
        );
        assert_eq!(
            tags("[package]\nname = \"x\" # n\nedition = 2024", Lang::Toml),
            [
                "T[[package]]",
                "M[name] = S[\"x\"] C[# n]",
                "M[edition] = N[2024]"
            ]
        );
        assert_eq!(
            tags("<a href=\"/x\">don't</a> <!-- c -->", Lang::Html),
            ["<K[a] T[href]=S[\"/x\"]>don't</K[a]> C[<!-- c -->]"]
        );
        assert_eq!(
            tags(
                "@media x {\n  color: #fff; /* c */\n  margin: 10px;",
                Lang::Css
            ),
            [
                "K[@media] x {",
                "  T[color]: N[#fff]; C[/* c */]",
                "  T[margin]: N[10px];"
            ]
        );
        assert_eq!(
            tags("@app.route(\"/\")\ndef f(): return None", Lang::Python),
            [
                "M[@app.route](S[\"/\"])",
                "K[def] M[f](): K[return] K[None]"
            ]
        );
    }

    #[test]
    fn languages_by_name() {
        assert_eq!(
            (lang("Rust"), lang("tsx"), lang("brainfuck")),
            (Some(Lang::Rust), Some(Lang::Js), None)
        );
        assert_eq!(
            (lang_of_path("src/a.py"), lang_of_path("Makefile")),
            (Some(Lang::Python), None)
        );
    }
}

#[cfg(test)]
mod wired {
    use crate::{Item, Opts, layout, style};
    use serde_json::json;
    use termcode_core::conversation::{Tool, ToolResult};

    fn fg_at(b: &crate::Block, row: usize, col: usize) -> (char, crate::Rgb, bool) {
        let c = &b.rows[row].cells[col];
        (c.ch, c.style.fg, c.style.italic)
    }

    #[test]
    fn code_blocks_and_diffs_are_highlighted() {
        let opts = Opts {
            cols: 60,
            ..Default::default()
        };
        let md = |t: &str| {
            layout(
                &Item::Assistant {
                    text: t.into(),
                    done: false,
                },
                &opts,
            )
        };
        // Code starts at c+4 = col 9.
        let b = md("```rust\nfn main() {} // hi\n```");
        assert_eq!(fg_at(&b, 0, 9), ('f', style::SYN_KEYWORD, false));
        assert_eq!(fg_at(&b, 0, 22), ('/', style::SYN_COMMENT, true));
        assert_eq!(b.rows[0].cells[9].style.bg, Some(style::CODE_BG));
        // Half-streamed: the open fence and an open string already colour.
        let b = md("```py\nx = \"ab");
        assert_eq!(fg_at(&b, 0, 13), ('"', style::SYN_STRING, false));
        // Unknown language: plain.
        assert_eq!(
            fg_at(&md("```brainfuck\nfn\n```"), 0, 9),
            ('f', style::TEXT, false)
        );
        let edit = Item::Tool(Tool {
            id: "t".into(),
            name: "Edit".into(),
            input: json!({"file_path": "a.rs", "old_string": "let a = 1;", "new_string": "let a = 2;"}),
            partial: String::new(),
            result: Some(ToolResult {
                content: json!("ok"),
                is_error: false,
            }),
        });
        let b = layout(&edit, &opts);
        // Rows: head, summary, - line, + line; code at c+12 = col 17.
        assert_eq!(fg_at(&b, 3, 17), ('l', style::SYN_KEYWORD, false));
        assert_eq!(fg_at(&b, 3, 25), ('2', style::SYN_NUMBER, false));
        assert_eq!(b.rows[3].cells[17].style.bg, Some(style::ADD_BG));
    }
}
