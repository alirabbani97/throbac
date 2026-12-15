//! Command aliases (prototype: `~/.config/throbac/aliases.toml`): `/sonnet xhigh` expands to
//! the lines throbac sends to Claude, in order. The file is the prototype's small TOML subset:
//! `[alias.name]` tables with `run = ["…", …]` on one line and an optional `description = "…"`;
//! `#` comments. Anything else is reported by line, never fatal.
use std::path::{Path, PathBuf};

/// The file throbac writes when there is none yet (the prototype's DEFAULT_ALIASES).
pub const DEFAULT: &str = r#"# ~/.config/throbac/aliases.toml
# Each alias expands to one or more lines that throbac sends to Claude, in order.
# $1, $2 … are the words typed after the alias. ${1:-high} means "word 1, or high".
# The normal long way (/model, /effort) keeps working.

[alias.sonnet]
run = ["/model claude-sonnet-5-5", "/effort ${1:-high}"]

[alias.opus]
run = ["/model claude-opus-5-5", "/effort ${1:-high}"]

[alias.haiku]
run = ["/model claude-haiku-5-5"]

[alias.fable]
run = ["/model claude-fable-5-1", "/effort ${1:-high}"]

[alias.ship]
description = "lint + test before a commit"
run = ["Run cargo fmt, cargo clippy -- -D warnings and cargo test, then summarise any failures."]
"#;

#[derive(Debug, Clone, PartialEq)]
pub struct Alias {
    pub name: String,
    pub description: Option<String>,
    pub run: Vec<String>,
}

/// `$XDG_CONFIG_HOME/throbac/aliases.toml`, else `~/.config/throbac/aliases.toml`.
pub fn default_path() -> Option<PathBuf> {
    config_file("aliases.toml")
}

/// `$XDG_CONFIG_HOME/throbac/<name>`, else `~/.config/throbac/<name>`; on Windows
/// `%APPDATA%\throbac\<name>`.
pub(crate) fn config_file(name: &str) -> Option<PathBuf> {
    Some(termcode_core::platform::config_home()?.join("throbac").join(name))
}

/// The aliases in `path`, or the defaults when it doesn't exist; with the parse errors.
pub fn load(path: &Path) -> std::io::Result<(Vec<Alias>, Vec<String>)> {
    match std::fs::read_to_string(path) {
        Ok(src) => Ok(parse(&src)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(parse(DEFAULT)),
        Err(e) => Err(e),
    }
}

/// Parses the file; errors read "line N: …". Aliases without a `run` are dropped (and reported).
pub fn parse(src: &str) -> (Vec<Alias>, Vec<String>) {
    let (mut out, mut errs): (Vec<Alias>, Vec<String>) = (Vec::new(), Vec::new());
    for (i, line) in src.lines().enumerate() {
        let l = line.trim();
        if l.is_empty() || l.starts_with('#') {
            continue;
        }
        let n = i + 1;
        if let Some(name) = l.strip_prefix("[alias.").and_then(|r| r.strip_suffix(']')) {
            if !name.is_empty()
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
            {
                out.retain(|a| a.name != name); // a later table wins
                out.push(Alias {
                    name: name.to_owned(),
                    description: None,
                    run: Vec::new(),
                });
            } else {
                errs.push(format!("line {n}: bad alias name: {l}"));
            }
            continue;
        }
        let Some(cur) = out.last_mut() else {
            errs.push(format!("line {n}: expected [alias.name] first"));
            continue;
        };
        let (key, value) = l
            .split_once('=')
            .map(|(k, v)| (k.trim(), v.trim()))
            .unwrap_or(("", ""));
        match key {
            "run" => match value
                .strip_prefix('[')
                .and_then(|v| v.strip_suffix(']'))
                .map(strings)
            {
                Some(run) if !run.is_empty() => cur.run = run,
                Some(_) => errs.push(format!("line {n}: run = [] is empty")),
                None => errs.push(format!(
                    "line {n}: run must be a list on one line: run = [\"…\"]"
                )),
            },
            "description" => match strings(value).pop() {
                Some(d) if value.starts_with('"') => cur.description = Some(d),
                _ => errs.push(format!("line {n}: description must be a \"string\"")),
            },
            _ => errs.push(format!("line {n}: not understood: {l}")),
        }
    }
    out.retain(|a| {
        let ok = !a.run.is_empty();
        if !ok {
            errs.push(format!("[alias.{}] has no run = [...]", a.name));
        }
        ok
    });
    (out, errs)
}

/// The double-quoted strings in `s`, with `\"` and `\\` unescaped.
pub(crate) fn strings(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '"' {
            continue;
        }
        let mut cur = String::new();
        while let Some(c) = chars.next() {
            match c {
                '\\' => cur.extend(chars.next()),
                '"' => break,
                c => cur.push(c),
            }
        }
        out.push(cur);
    }
    out
}

/// An alias's lines with `$1`, `$2` … and `${1:-default}` filled from `args`.
pub fn expand(alias: &Alias, args: &[&str]) -> Vec<String> {
    alias
        .run
        .iter()
        .map(|r| fill(r, args).trim().to_owned())
        .collect()
}

fn fill(template: &str, args: &[&str]) -> String {
    let arg = |n: &str| {
        n.parse::<usize>()
            .ok()
            .and_then(|n| n.checked_sub(1))
            .and_then(|i| args.get(i))
            .copied()
    };
    let mut out = String::new();
    let mut rest = template;
    while let Some(k) = rest.find('$') {
        out += &rest[..k];
        rest = &rest[k + 1..];
        if let Some(body) = rest.strip_prefix('{')
            && let Some(end) = body.find('}')
        {
            let (n, default) = body[..end].split_once(":-").unwrap_or((&body[..end], ""));
            out += arg(n).unwrap_or(default);
            rest = &body[end + 1..];
        } else {
            let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
            if digits == 0 {
                out.push('$');
            } else {
                out += arg(&rest[..digits]).unwrap_or_default();
            }
            rest = &rest[digits..];
        }
    }
    out + rest
}

/// What typing `/name args…` would send, for the dock's chip.
#[derive(Debug, Clone, PartialEq)]
pub struct Preview {
    pub name: String,
    pub lines: Vec<String>,
    /// e.g. unknown effort "hgih": use low / medium / high / xhigh / max.
    pub warnings: Vec<String>,
}

/// `input` as an alias call, if it is one. `efforts` and `models` check `/effort` and `/model`
/// lines (a model matches by id, by name prefix, or by a part of its id, like `/model`).
pub fn preview(
    aliases: &[Alias],
    input: &str,
    efforts: &[&str],
    models: &[(&str, &str)],
) -> Option<Preview> {
    let rest = input.strip_prefix('/')?;
    let (name, args) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    let alias = aliases.iter().find(|a| a.name == name)?;
    let args: Vec<&str> = args.split_whitespace().collect();
    let lines = expand(alias, &args);
    let mut warnings = Vec::new();
    for l in &lines {
        if let Some(e) = l.strip_prefix("/effort") {
            let e = e.trim();
            if !efforts.contains(&e) {
                warnings.push(format!("unknown effort “{e}”. Use {}", efforts.join(" / ")));
            }
        }
        if let Some(m) = l.strip_prefix("/model ").map(str::trim) {
            let q = m.to_lowercase();
            let known = models.iter().any(|(id, name)| {
                *id == m || name.to_lowercase().starts_with(&q) || id.contains(&q)
            });
            if !known {
                warnings.push(format!("unknown model “{m}”"));
            }
        }
    }
    Some(Preview {
        name: name.to_owned(),
        lines,
        warnings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const EFFORTS: &[&str] = &["low", "medium", "high", "xhigh", "max"];
    const MODELS: &[(&str, &str)] = &[
        ("claude-opus-5-5", "Opus 5.5"),
        ("claude-sonnet-5-5", "Sonnet 5.5"),
    ];

    #[test]
    fn defaults_parse_and_expand() {
        let (aliases, errs) = parse(DEFAULT);
        assert!(errs.is_empty(), "{errs:?}");
        let names: Vec<&str> = aliases.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["sonnet", "opus", "haiku", "fable", "ship"]);
        assert_eq!(
            aliases[4].description.as_deref(),
            Some("lint + test before a commit")
        );
        let p = preview(&aliases, "/sonnet xhigh", EFFORTS, MODELS).unwrap();
        assert_eq!(p.lines, ["/model claude-sonnet-5-5", "/effort xhigh"]);
        assert!(p.warnings.is_empty());
        // ${1:-high}: word 1, or high.
        assert_eq!(
            preview(&aliases, "/opus", EFFORTS, MODELS).unwrap().lines,
            ["/model claude-opus-5-5", "/effort high"]
        );
        let bad = preview(&aliases, "/sonnet hgih", EFFORTS, MODELS).unwrap();
        assert_eq!(
            bad.warnings,
            ["unknown effort “hgih”. Use low / medium / high / xhigh / max"]
        );
        // haiku isn't in this model list.
        assert_eq!(
            preview(&aliases, "/haiku", EFFORTS, MODELS)
                .unwrap()
                .warnings,
            ["unknown model “claude-haiku-5-5”"]
        );
        assert_eq!(preview(&aliases, "/nope x", EFFORTS, MODELS), None);
        assert_eq!(preview(&aliases, "sonnet", EFFORTS, MODELS), None);
    }

    #[test]
    fn placeholders() {
        let a = Alias {
            name: "a".into(),
            description: None,
            run: vec!["go $1 then $2 or ${3:-x} costs $".into()],
        };
        assert_eq!(
            expand(&a, &["one", "two"]),
            ["go one then two or x costs $"]
        );
        assert_eq!(expand(&a, &[]), ["go  then  or x costs $"]);
    }

    #[test]
    fn errors_are_reported_by_line() {
        let src = "run = [\"x\"]\n[alias.ok]\nrun = [\"say \\\"hi\\\"\"]\n[alias.empty]\nrun = []\n[alias.multi]\nrun = [\n  \"x\"]\ncolor = 3\n[alias.b@d]";
        let (aliases, errs) = parse(src);
        assert_eq!(
            aliases,
            [Alias {
                name: "ok".into(),
                description: None,
                run: vec!["say \"hi\"".into()]
            }]
        );
        assert_eq!(
            errs,
            [
                "line 1: expected [alias.name] first",
                "line 5: run = [] is empty",
                "line 7: run must be a list on one line: run = [\"…\"]",
                "line 8: not understood: \"x\"]",
                "line 9: not understood: color = 3",
                "line 10: bad alias name: [alias.b@d]",
                "[alias.empty] has no run = [...]",
                "[alias.multi] has no run = [...]",
            ]
        );
    }

    #[test]
    fn missing_file_gives_the_defaults() {
        let (aliases, errs) = load(Path::new("/nonexistent/throbac/aliases.toml")).unwrap();
        assert_eq!((aliases.len(), errs.len()), (5, 0));
    }
}
