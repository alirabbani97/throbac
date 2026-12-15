//! Tab completion from the conversation (prototype `termIndex` / `ghostFor`): an index of the
//! terms the chat has used (inline code, paths, file names, identifiers, flags) and the ghost
//! text for the word being typed. Ranked by kind, then recency, then frequency.
use std::collections::HashMap;

use termcode_core::conversation::Item;

use crate::layout::{result_text, tool_arg};

/// Terms shorter than this aren't worth completing.
const MIN_LEN: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq)]
struct Seen {
    /// 3 inline code, 2 a path / file / tool argument, 1 an identifier, a flag or a long word.
    weight: u8,
    count: u32,
    /// The latest item it was seen in.
    last: usize,
}

/// The terms of a conversation. `sync` re-reads only new items and the last (still changing) one.
#[derive(Debug, Default)]
pub struct Index {
    settled: HashMap<String, Seen>,
    /// Items read into `settled`.
    done: usize,
    tail: HashMap<String, Seen>,
    ranked: Vec<String>,
}

/// The suggestion for the word at the caret: `suffix` is the ghost text, `full` the word.
#[derive(Debug, Clone, PartialEq)]
pub struct Ghost {
    pub suffix: String,
    pub full: String,
}

impl Index {
    pub fn new() -> Self {
        Self::default()
    }

    /// Reads the items the index hasn't seen; the last item is re-read each time (it may still be
    /// streaming). Call after `Conversation::apply`.
    pub fn sync(&mut self, items: &[Item]) {
        if items.len() < self.done {
            *self = Index::default(); // history was cut
        }
        let n = items.len();
        // Everything but the last item is settled enough to keep.
        let upto = n.saturating_sub(1).max(self.done);
        for (i, item) in items.iter().enumerate().take(upto).skip(self.done) {
            scan(item, i, &mut self.settled);
        }
        self.done = upto;
        self.tail.clear();
        if let Some(last) = items.get(upto) {
            scan(last, upto, &mut self.tail);
        }
        let mut all = self.settled.clone();
        for (t, s) in &self.tail {
            merge(&mut all, t, *s);
        }
        let mut ranked: Vec<(String, Seen)> = all.into_iter().collect();
        ranked.sort_by(|(a, x), (b, y)| {
            (y.weight, y.last, y.count)
                .cmp(&(x.weight, x.last, x.count))
                .then(a.len().cmp(&b.len()))
                .then(a.cmp(b))
        });
        self.ranked = ranked.into_iter().map(|(t, _)| t).collect();
    }

    /// Terms starting with `prefix`, best first: exact case before any case.
    pub fn lookup(&self, prefix: &str) -> Vec<&str> {
        let low = prefix.to_lowercase();
        let exact = self.ranked.iter().filter(|t| t.starts_with(prefix));
        let loose = self
            .ranked
            .iter()
            .filter(|t| !t.starts_with(prefix) && t.to_lowercase().starts_with(&low));
        exact
            .chain(loose)
            .filter(|t| t.as_str() != prefix)
            .map(String::as_str)
            .collect()
    }

    /// The ghost text for `input` with the caret at char `caret`: only at the end, for a word of
    /// 2+ chars. A word starting with `/` completes from `commands` (with their slash) instead.
    pub fn ghost(&self, input: &str, caret: usize, commands: &[&str]) -> Option<Ghost> {
        if caret != input.chars().count() {
            return None;
        }
        let start = input
            .rfind(|c: char| c.is_whitespace() || "(`\"'".contains(c))
            .map_or(0, |k| {
                k + input[k..].chars().next().map_or(1, char::len_utf8)
            });
        let word = &input[start..];
        if word.chars().count() < 2 {
            return None;
        }
        let full = if word.starts_with('/') {
            let low = word.to_lowercase();
            commands
                .iter()
                .find(|c| c.starts_with(word) && **c != word)
                .or_else(|| {
                    commands
                        .iter()
                        .find(|c| c.to_lowercase().starts_with(&low) && c.len() > word.len())
                })
                .map(|c| c.to_string())
        } else {
            self.lookup(word).first().map(|t| t.to_string())
        }?;
        let suffix = full.chars().skip(word.chars().count()).collect();
        Some(Ghost { suffix, full })
    }
}

fn merge(map: &mut HashMap<String, Seen>, term: &str, s: Seen) {
    map.entry(term.to_owned())
        .and_modify(|e| {
            e.weight = e.weight.max(s.weight);
            e.count += s.count;
            e.last = e.last.max(s.last);
        })
        .or_insert(s);
}

fn add(map: &mut HashMap<String, Seen>, term: &str, weight: u8, at: usize) {
    let term = term.trim_end_matches(['.', ',', ':', ';', ')']);
    if term.chars().count() >= MIN_LEN {
        merge(
            map,
            term,
            Seen {
                weight,
                count: 1,
                last: at,
            },
        );
    }
}

/// The terms in one item.
fn scan(item: &Item, at: usize, map: &mut HashMap<String, Seen>) {
    match item {
        Item::User { text, .. } => words(text, at, map),
        Item::Assistant { text, .. } => {
            // Inline code spans rank highest.
            for (k, part) in text.split('`').enumerate() {
                if k % 2 == 1 && !part.contains('\n') {
                    add(map, part.trim(), 3, at);
                }
            }
            words(text, at, map);
        }
        Item::Tool(t) => {
            let arg = tool_arg(t);
            if crate::layout::is_shell(&t.name) {
                words(&arg, at, map);
            } else if !arg.contains(' ') {
                add(map, &arg, 2, at);
            }
            if let Some(r) = &t.result {
                words(&result_text(&r.content), at, map);
            }
        }
        _ => {}
    }
}

/// Paths and file names (weight 2), identifiers with `_` / `::` / camelCase, `--flags` and long
/// lowercase words (weight 1).
fn words(text: &str, at: usize, map: &mut HashMap<String, Seen>) {
    for raw in text.split(|c: char| c.is_whitespace() || "()[]{}<>\"'`,;|=".contains(c)) {
        let w = raw.trim_matches(|c: char| ".:!?*".contains(c));
        if w.is_empty() {
            continue;
        }
        let path = w.contains('/')
            && w.rsplit('/').next().is_some_and(|f| f.contains('.'))
            && !w.contains("://");
        let file = !w.contains('/')
            && w.split_once('.').is_some_and(|(a, b)| {
                !a.is_empty()
                    && (1..=5).contains(&b.len())
                    && b.chars().all(|c| c.is_ascii_alphanumeric())
                    && a.chars().all(|c| c.is_alphanumeric() || "_-".contains(c))
            });
        let ident = w
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == ':')
            && w.starts_with(|c: char| c.is_alphabetic() || c == '_')
            && (w.contains('_') || w.contains("::") || camel(w));
        let flag = w.starts_with("--")
            && w[2..]
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-');
        let long = w.len() >= 7 && w.chars().all(|c| c.is_ascii_lowercase() || c == '-');
        if path || file {
            add(map, w, 2, at);
        } else if ident || flag || long {
            add(map, w, 1, at);
        }
    }
}

/// `readTimeout`, `RelayConfig`: a lowercase letter followed by an uppercase one.
fn camel(w: &str) -> bool {
    w.chars()
        .zip(w.chars().skip(1))
        .any(|(a, b)| a.is_lowercase() && b.is_uppercase())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use termcode_core::conversation::{Tool, ToolResult};

    fn items() -> Vec<Item> {
        vec![
            Item::User {
                text: "why does FrameDecoder panic in src/codec.rs?".into(),
                images: 0,
                uuid: None,
            },
            Item::Assistant {
                text:
                    "The `read_timeout` field in RelayConfig, see Cargo.toml and decoder internals."
                        .into(),
                done: true,
            },
            Item::Tool(Tool {
                id: "t".into(),
                name: "Bash".into(),
                input: json!({"command": "cargo test --no-fail-fast -p ferry_proto"}),
                partial: String::new(),
                result: Some(ToolResult {
                    content: json!("test relay::idle_timeout ... ok"),
                    is_error: false,
                }),
            }),
            Item::Assistant {
                text: "Use `read_timeout` again, and RelayConfig::default.".into(),
                done: false,
            },
        ]
    }

    #[test]
    fn indexes_and_ranks_terms() {
        let mut ix = Index::new();
        ix.sync(&items());
        // Inline code first, then paths / files, then identifiers; recency breaks ties.
        assert_eq!(ix.lookup("read"), ["read_timeout"]);
        assert_eq!(ix.lookup("src"), ["src/codec.rs"]);
        assert_eq!(
            ix.lookup("Rel"),
            ["RelayConfig::default", "RelayConfig", "relay::idle_timeout"]
        );
        assert_eq!(ix.lookup("--no"), ["--no-fail-fast"]);
        assert_eq!(ix.lookup("relay::"), ["relay::idle_timeout"]);
        assert!(ix.lookup("the").is_empty() && ix.lookup("ok").is_empty());
        // Case-insensitive matches come after exact-case ones.
        assert_eq!(ix.lookup("frame"), ["FrameDecoder"]);
        assert_eq!(ix.lookup("carg"), ["Cargo.toml"]);
    }

    #[test]
    fn ghost_text_for_the_word_at_the_caret() {
        let mut ix = Index::new();
        ix.sync(&items());
        let g = |s: &str| ix.ghost(s, s.chars().count(), &["/model", "/effort", "/sonnet"]);
        assert_eq!(g("fix read").map(|g| g.suffix), Some("_timeout".into()));
        assert_eq!(
            g("look at (src/c").map(|g| g.full),
            Some("src/codec.rs".into())
        );
        assert_eq!(g("/mo").map(|g| g.suffix), Some("del".into()));
        assert_eq!(g("/model"), None);
        assert_eq!(g("x r"), None); // one char
        assert_eq!(ix.ghost("read now", 2, &[]), None); // caret not at the end
    }

    #[test]
    fn sync_rereads_only_the_streaming_tail() {
        let mut ix = Index::new();
        let mut it = items();
        it.pop();
        ix.sync(&it);
        assert_eq!(ix.done, 2);
        it.push(Item::Assistant {
            text: "Try `idle_tim".into(),
            done: false,
        });
        ix.sync(&it);
        it[3] = Item::Assistant {
            text: "Try `idle_timeout_secs`.".into(),
            done: true,
        };
        ix.sync(&it);
        // The half-streamed "idle_tim" didn't stick.
        assert_eq!(ix.lookup("idle_"), ["idle_timeout_secs"]);
        it.truncate(1);
        ix.sync(&it);
        assert!(ix.lookup("read").is_empty());
    }
}
