//! Picking from a list as you type: a small fuzzy matcher, the input's `/` menu (prototype
//! `slashItems`) and the command palette's filter (`drawPal`). The `@` file menu is in `files`.
use serde_json::Value;

use crate::aliases::{Alias, expand};

/// A fuzzy match: higher `score` is better; `pos` are the matched char indices in the candidate.
#[derive(Debug, Clone, PartialEq)]
pub struct Match {
    pub score: i32,
    pub pos: Vec<usize>,
}

const HIT: i32 = 16;
const FIRST: i32 = 12;
const WORD: i32 = 8;
const RUN: i32 = 6;
const CASE: i32 = 1;
const GAP: i32 = 1;

/// Matches `query` as a subsequence of `cand`, ignoring case, scoring prefix, word starts
/// (after / _ - . space, or a camelCase hump) and runs of consecutive characters, minus a point
/// per skipped char. Picks the best placement, not just the leftmost. An empty query matches
/// with score 0.
pub fn fuzzy(query: &str, cand: &str) -> Option<Match> {
    let low = |ch: char| {
        if ch.is_ascii() {
            ch.to_ascii_lowercase()
        } else {
            ch.to_lowercase().next().unwrap_or(ch)
        }
    };
    let q: Vec<char> = query.chars().collect();
    if q.is_empty() {
        return Some(Match {
            score: 0,
            pos: Vec::new(),
        });
    }
    let ql: Vec<char> = q.iter().map(|&c| low(c)).collect();
    // Cheap reject before building anything.
    let mut it = cand.chars();
    if !ql.iter().all(|&qc| it.any(|cc| low(cc) == qc)) {
        return None;
    }
    let c: Vec<char> = cand.chars().collect();
    let cl: Vec<char> = c.iter().map(|&ch| low(ch)).collect();
    let bonus = |j: usize| -> i32 {
        if j == 0 {
            return FIRST;
        }
        let (p, ch) = (c[j - 1], c[j]);
        if "/_-. :\\".contains(p) || (p.is_lowercase() && ch.is_uppercase()) {
            WORD
        } else {
            0
        }
    };
    let (n, m) = (q.len(), c.len());
    const NONE: i32 = i32::MIN / 2;
    // s[i*m+j]: best score with q[i] matched at c[j]; from[i*m+j]: where q[i-1] was.
    let mut s = vec![NONE; n * m];
    let mut from = vec![0u32; n * m];
    for i in 0..n {
        let (prev, row) = (i.wrapping_sub(1).wrapping_mul(m), i * m);
        // Best of s[i-1][k] + k*GAP over k < j-1 (a gap), and its k.
        let mut best: (i32, usize) = (NONE, 0);
        for j in 0..m {
            if i > 0 && j >= 2 && s[prev + j - 2] > NONE {
                let v = s[prev + j - 2] + (j - 2) as i32 * GAP;
                if v > best.0 {
                    best = (v, j - 2);
                }
            }
            if cl[j] != ql[i] {
                continue;
            }
            let here = HIT + bonus(j) + if c[j] == q[i] { CASE } else { 0 };
            if i == 0 {
                // A leading gap costs a little, so earlier is better on ties.
                s[row + j] = here - (j as i32).min(10);
                continue;
            }
            let run = (j >= 1 && s[prev + j - 1] > NONE).then(|| (s[prev + j - 1] + RUN, j - 1));
            let gap = (best.0 > NONE).then(|| (best.0 - (j as i32 - 1) * GAP, best.1));
            if let Some((v, k)) = [run, gap].into_iter().flatten().max_by_key(|x| x.0) {
                s[row + j] = v + here;
                from[row + j] = k as u32;
            }
        }
    }
    let last = (n - 1) * m;
    let (mut j, score) = (0..m)
        .map(|j| (j, s[last + j]))
        .max_by_key(|&(j, v)| (v, std::cmp::Reverse(j)))?;
    if score <= NONE {
        return None;
    }
    let mut pos = vec![0; n];
    for i in (0..n).rev() {
        pos[i] = j;
        j = from[i * m + j] as usize;
    }
    Some(Match { score, pos })
}

/// A command Claude offers (from the initialize response or init's slash_commands).
#[derive(Debug, Clone, PartialEq)]
pub struct Command {
    pub name: String,
    pub description: String,
    /// None for Claude's built-ins; "skill", "command" … otherwise.
    pub tag: Option<String>,
}

/// Claude's commands from the `initialize` control response (`response.commands`, each with
/// name, description and `builtin`); names in `skills` are tagged "skill", other non-built-ins
/// "command". Unverified for plugin commands: only built-ins were seen so far.
pub fn claude_commands(response: &Value, skills: &[String]) -> Vec<Command> {
    response["commands"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| {
            let name = c["name"].as_str()?.to_owned();
            let tag = if skills.contains(&name) {
                Some("skill".into())
            } else if c["builtin"].as_bool() == Some(true) {
                None
            } else {
                Some("command".into())
            };
            Some(Command {
                description: c["description"].as_str().unwrap_or_default().to_owned(),
                name,
                tag,
            })
        })
        .collect()
}

/// throbac's own commands, `/btw` first (prototype TC). `/remote-control` (`/rc`), `/rewind`
/// and `/resume` are Claude Code's, but only its screen runs them: throbac moves the tab to the
/// Native view with Remote Control on, and has its own rewind list and session picker.
pub const TC_COMMANDS: [(&str, &str); 7] = [
    ("btw", "a side quest: ask on the side; never enters the conversation"),
    ("tc update", "Re-run the Claude Code compatibility check"),
    ("tc native", "Show Claude's native screen in this tab"),
    ("tc chat", "Back to the chat view: throbac draws the chat"),
    ("remote-control", "Remote Control (/rc): this tab in the Native view, open on claude.ai and the app"),
    ("rewind", "Restore the conversation or code to before one of your messages (Esc Esc)"),
    ("resume", "Resume a Claude session from this folder (/resume words searches)"),
];

/// One row of the `/` menu.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    /// Without the slash.
    pub name: String,
    pub description: String,
    /// "TERMCODE", "ALIAS", Claude's tag ("skill" …) or empty for a built-in.
    pub tag: String,
    /// Matched char indices in `name`.
    pub pos: Vec<usize>,
}

/// The `/` menu for `query` (the text after the slash). Order without a query, and on ties:
/// `/btw`, the aliases, the other throbac commands, then Claude's. A query ranks by `fuzzy`
/// on the name.
pub fn slash(claude: &[Command], aliases: &[Alias], tc: &[(&str, &str)], query: &str) -> Vec<Row> {
    let row = |name: &str, description: String, tag: &str| Row {
        name: name.to_owned(),
        description,
        tag: tag.to_owned(),
        pos: Vec::new(),
    };
    let mut all: Vec<Row> = tc
        .iter()
        .take(1)
        .map(|(n, d)| row(n, d.to_string(), "TERMCODE"))
        .collect();
    all.extend(aliases.iter().map(|a| {
        let d = a
            .description
            .clone()
            .unwrap_or_else(|| format!("→ {}", expand(a, &[]).join(" · ")));
        row(&a.name, d, "ALIAS")
    }));
    all.extend(
        tc.iter()
            .skip(1)
            .map(|(n, d)| row(n, d.to_string(), "TERMCODE")),
    );
    // A Claude command throbac runs itself (/rewind, /resume) is listed once, as throbac's.
    all.extend(claude.iter().filter(|c| !tc.iter().any(|(n, _)| *n == c.name)).map(|c| {
        row(
            &c.name,
            c.description.clone(),
            c.tag.as_deref().unwrap_or(""),
        )
    }));
    rank(all, |r| fuzzy(query, &r.name), |r, m| r.pos = m.pos)
}

/// Keeps the matches, best first; ties keep the input order.
fn rank<T>(
    items: Vec<T>,
    score: impl Fn(&T) -> Option<Match>,
    set: impl Fn(&mut T, Match),
) -> Vec<T> {
    let mut hits: Vec<(i32, usize, T)> = items
        .into_iter()
        .enumerate()
        .filter_map(|(i, mut t)| {
            let m = score(&t)?;
            let sc = m.score;
            set(&mut t, m);
            Some((sc, i, t))
        })
        .collect();
    hits.sort_by_key(|&(s, i, _)| (std::cmp::Reverse(s), i));
    hits.into_iter().map(|(_, _, t)| t).collect()
}

/// A palette entry: its group ("Tab", "View" …), label and shortcut hint.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub group: String,
    pub label: String,
    pub hint: String,
}

/// The palette's filter: each word of `query` must fuzzy-match "group label"; best first, ties
/// in the given order. Returns the entry's index and the matched char indices in its label.
pub fn palette(entries: &[Entry], query: &str) -> Vec<(usize, Vec<usize>)> {
    let words: Vec<&str> = query.split_whitespace().collect();
    let items: Vec<(usize, Vec<usize>)> = (0..entries.len()).map(|i| (i, Vec::new())).collect();
    rank(
        items,
        |(i, _)| {
            let e = &entries[*i];
            let text = format!("{} {}", e.group, e.label);
            let skip = e.group.chars().count() + 1;
            let mut total = Match {
                score: 0,
                pos: Vec::new(),
            };
            for w in &words {
                let m = fuzzy(w, &text)?;
                total.score += m.score;
                total
                    .pos
                    .extend(m.pos.into_iter().filter(|p| *p >= skip).map(|p| p - skip));
            }
            total.pos.sort_unstable();
            total.pos.dedup();
            Some(total)
        },
        |(_, pos), m| *pos = m.pos,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aliases::{DEFAULT, parse};

    #[test]
    fn fuzzy_scores_and_positions() {
        assert_eq!(fuzzy("", "x").unwrap().score, 0);
        assert_eq!(fuzzy("xyz", "codec.rs"), None);
        assert_eq!(fuzzy("cdc", "codec.rs").unwrap().pos, [0, 2, 4]);
        // Word starts win over the leftmost letters: f-r-t in "frame_roundtrip" vs scattered.
        assert_eq!(fuzzy("frt", "frame_roundtrip.rs").unwrap().pos, [0, 6, 11]);
        assert_eq!(fuzzy("rc", "RelayConfig").unwrap().pos, [0, 5]);
        // Prefix beats middle; a run beats scattered.
        let s = |q, c| fuzzy(q, c).unwrap().score;
        assert!(s("mo", "model") > s("mo", "demo"));
        assert!(s("cod", "codec.rs") > s("cod", "cxoxd.rs"));
        assert!(s("Mo", "Model") > s("Mo", "model"));
    }

    #[test]
    fn slash_menu_order_and_tags() {
        let (aliases, _) = parse(DEFAULT);
        let claude = [
            Command {
                name: "model".into(),
                description: "Set the AI model".into(),
                tag: None,
            },
            Command {
                name: "review".into(),
                description: "Review a PR".into(),
                tag: Some("skill".into()),
            },
        ];
        let all = slash(&claude, &aliases, &TC_COMMANDS, "");
        let names: Vec<&str> = all.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "btw",
                "sonnet",
                "opus",
                "haiku",
                "fable",
                "ship",
                "tc update",
                "tc native",
                "tc chat",
                "remote-control",
                "rewind",
                "resume",
                "model",
                "review"
            ]
        );
        assert_eq!(all[1].tag, "ALIAS");
        assert_eq!(
            all[1].description,
            "→ /model claude-sonnet-5-5 · /effort high"
        );
        assert_eq!(all[5].description, "lint + test before a commit");
        assert_eq!(
            (
                all[6].tag.as_str(),
                all[12].tag.as_str(),
                all[13].tag.as_str()
            ),
            ("TERMCODE", "", "skill")
        );
        // throbac runs /rewind and /resume: in the menu, once each, even when Claude lists one.
        assert_eq!(slash(&claude, &aliases, &TC_COMMANDS, "rew")[0].name, "rewind");
        let listed = [Command { name: "resume".into(), description: "Resume a conversation".into(), tag: None }];
        let resume: Vec<Row> = slash(&listed, &aliases, &TC_COMMANDS, "resume").into_iter().filter(|r| r.name == "resume").collect();
        assert_eq!((resume.len(), resume[0].tag.as_str()), (1, "TERMCODE"));
        let tc: Vec<String> = slash(&claude, &aliases, &TC_COMMANDS, "tc n")
            .into_iter()
            .map(|r| r.name)
            .collect();
        assert_eq!(tc[0], "tc native");
        assert_eq!(slash(&claude, &aliases, &TC_COMMANDS, "rc")[0].name, "remote-control");
        let m = slash(&claude, &aliases, &TC_COMMANDS, "mo");
        assert_eq!(m[0].name, "model");
        assert_eq!(m[0].pos, [0, 1]);
    }

    #[test]
    fn claude_commands_from_initialize() {
        let r = serde_json::json!({"commands": [
            {"name": "clear", "description": "Start a new session", "builtin": true},
            {"name": "review", "description": "Review a PR"},
            {"name": "deploy", "description": "Ship it", "builtin": false},
            {"description": "no name"}
        ]});
        let c = claude_commands(&r, &["review".into()]);
        let tags: Vec<Option<&str>> = c.iter().map(|c| c.tag.as_deref()).collect();
        assert_eq!(tags, [None, Some("skill"), Some("command")]);
    }

    #[test]
    fn palette_filter() {
        let e = |g: &str, l: &str| Entry {
            group: g.into(),
            label: l.into(),
            hint: String::new(),
        };
        let entries = [
            e("View", "Right sidebar"),
            e("Tab", "Split right"),
            e("Tab", "Close split"),
            e("Claude", "Model and effort…"),
        ];
        let got: Vec<usize> = palette(&entries, "split")
            .into_iter()
            .map(|x| x.0)
            .collect();
        assert_eq!(got, [1, 2]);
        let got = palette(&entries, "tab right");
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].0, 1);
        assert_eq!(got[0].1, [6, 7, 8, 9, 10]); // "right" in "Split right"
        assert_eq!(palette(&entries, "").len(), 4);
        assert!(palette(&entries, "zzz").is_empty());
    }
}
