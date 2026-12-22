//! A resumed session's history, read from Claude Code's transcript file
//! (`~/.claude/projects/<slug>/<session-id>.jsonl`): machine mode doesn't replay old messages.
//!
//! The transcript's user / assistant lines have the same shape as stream-json messages, so they
//! go through termcode-core's own `Reader` + `Conversation` and come out as the same Items the
//! live view makes. The format is internal and undocumented: a line or shape this module doesn't
//! know is skipped and counted, never an error.
//!
//! After a rewind the file holds both branches (lines link to their parent by `parentUuid`), so
//! only the live one is shown: from the last line with a uuid back along the links. A file whose
//! lines don't link up loads whole.
//!
//! Built from the transcript format as Claude Code writes it. If a later version changes the
//! `isCompactSummary` flag, the command-echo tags, the interrupt markers or the rejection
//! wording `denial` matches, those lines show as plain text: nothing is lost.
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

use serde_json::Value;
use termcode_core::claude::Reader;
use termcode_core::conversation::{Conversation, Item, Parent, RequestState, Stamp, TurnEnd};

#[derive(Debug, Default)]
pub struct History {
    pub items: Vec<Item>,
    /// When each item started and ended (`Conversation::stamps`), and where Claude's turns ended.
    pub stamps: Vec<Stamp>,
    pub ends: Vec<TurnEnd>,
    /// Lines (and content blocks) skipped as unknown or unreadable, e.g. a half-written last line.
    pub skipped: usize,
    /// Your messages' parents by uuid, from the links (rewind's `--resume-session-at`).
    pub parents: HashMap<String, Parent>,
    /// When each of your messages was sent (Unix seconds), by uuid.
    pub times: HashMap<String, i64>,
    /// The parent the next prompt gets: the last message on the live branch.
    pub tip: Parent,
}

/// The whole session.
pub fn load(path: &Path) -> io::Result<History> {
    let mut buf = Vec::new();
    File::open(path)?.read_to_end(&mut buf)?;
    Ok(parse(&String::from_utf8_lossy(&buf)))
}

/// Only the last `turns` turns (from your `turns`-th last prompt on), for a fast open: reads
/// the file from the end in growing windows.
pub fn load_tail(path: &Path, turns: usize) -> io::Result<History> {
    if turns == 0 {
        return Ok(History::default());
    }
    let mut f = File::open(path)?;
    let len = f.metadata()?.len();
    let mut window = 256 * 1024;
    loop {
        let start = len.saturating_sub(window);
        f.seek(SeekFrom::Start(start))?;
        let mut buf = Vec::new();
        f.read_to_end(&mut buf)?;
        let text = String::from_utf8_lossy(&buf);
        // A window that starts mid-file starts mid-line: drop that piece.
        let text = if start > 0 { text.split_once('\n').map_or("", |t| t.1) } else { &text };
        let lines: Vec<&str> = text.lines().collect();
        if let Some(h) = build(&lines, start == 0, Some(turns)) {
            return Ok(h);
        }
        window *= 4;
    }
}

pub fn parse(text: &str) -> History {
    build(&text.lines().collect::<Vec<_>>(), true, None).unwrap_or_default()
}

fn uuid_of(v: &Value) -> Option<&str> {
    v["uuid"].as_str()
}

/// The line before this one: `parentUuid`, or across a compaction (whose `parentUuid` is null)
/// `logicalParentUuid`.
fn link(v: &Value) -> Option<&str> {
    v["parentUuid"].as_str().or_else(|| v["logicalParentUuid"].as_str())
}

/// A line of the main conversation with a uuid (a subagent's lines have their own chain).
fn chained(v: &Value) -> bool {
    uuid_of(v).is_some() && v["isSidechain"] != true
}

/// A user or assistant line: what `--resume-session-at` takes (attachments sit between them).
fn is_message(v: &Value) -> bool {
    matches!(v["type"].as_str(), Some("user" | "assistant")) && v["isSidechain"] != true
}

/// The lines on the live branch, as indices: from the last line with a uuid back along the
/// links. None when they don't link up (an old or hand-made file without links, a cycle, a
/// parent missing from the whole file). A link out of a tail window is only its edge.
fn live_branch(values: &[Option<Value>], index: &HashMap<&str, usize>, whole: bool) -> Option<HashSet<usize>> {
    let leaf = values.iter().rposition(|v| v.as_ref().is_some_and(chained))?;
    let mut on = HashSet::new();
    let mut at = leaf;
    loop {
        if !on.insert(at) {
            return None;
        }
        let v = values[at].as_ref()?;
        match link(v) {
            // A root is real only as the first line: in a file without links every line is one.
            None => return (values.iter().position(|v| v.as_ref().is_some_and(chained)) == Some(at)).then(|| widen(values, on)),
            Some(p) => match index.get(p) {
                Some(&i) => at = i,
                None if whole => return None,
                None => return Some(widen(values, on)),
            },
        }
    }
}

/// The walk keeps one line per step, but Claude Code writes each block of a reply as its own
/// line and parallel tool calls may hang each result off its own call: lines of a kept reply
/// (same `message.id`) and results of its calls stay too. An abandoned branch has other replies
/// and calls, so nothing of it comes back.
fn widen(values: &[Option<Value>], mut on: HashSet<usize>) -> HashSet<usize> {
    let kept = |on: &HashSet<usize>| -> Vec<usize> {
        on.iter().copied().filter(|&i| values[i].as_ref().is_some_and(|v| v["type"] == "assistant")).collect()
    };
    let replies: HashSet<&str> = kept(&on).into_iter().filter_map(|i| values[i].as_ref()?["message"]["id"].as_str()).collect();
    for (i, v) in values.iter().enumerate() {
        if let Some(v) = v
            && v["type"] == "assistant"
            && chained(v)
            && v["message"]["id"].as_str().is_some_and(|m| replies.contains(m))
        {
            on.insert(i);
        }
    }
    let calls: HashSet<&str> = kept(&on)
        .into_iter()
        .filter_map(|i| values[i].as_ref()?["message"]["content"].as_array())
        .flatten()
        .filter(|b| b["type"] == "tool_use")
        .filter_map(|b| b["id"].as_str())
        .collect();
    for (i, v) in values.iter().enumerate() {
        let answers = |v: &Value| {
            v["message"]["content"].as_array().is_some_and(|b| {
                b.iter().any(|b| b["type"] == "tool_result" && b["tool_use_id"].as_str().is_some_and(|t| calls.contains(t)))
            })
        };
        if let Some(v) = v
            && v["type"] == "user"
            && chained(v)
            && answers(v)
        {
            on.insert(i);
        }
    }
    on
}

/// The message line `at` follows: up its links to the nearest user or assistant line. First
/// when there is none before it; a link out of a tail window is taken as it is.
fn parent_of(values: &[Option<Value>], index: &HashMap<&str, usize>, at: usize) -> Parent {
    let mut cur = at;
    for _ in 0..values.len() {
        let Some(p) = values[cur].as_ref().and_then(link) else { return Parent::First };
        let Some(&i) = index.get(p) else { return Parent::Message(p.to_owned()) };
        if values[i].as_ref().is_some_and(is_message) {
            return Parent::Message(p.to_owned());
        }
        cur = i;
    }
    Parent::Unknown
}

/// Items from `lines` (a whole file when `whole`, else a tail window), on the live branch.
/// `turns`: from your `turns`-th last prompt on; None when the window doesn't hold that many.
fn build(lines: &[&str], whole: bool, turns: Option<usize>) -> Option<History> {
    let values: Vec<Option<Value>> = lines.iter().map(|l| serde_json::from_str(l).ok()).collect();
    let index: HashMap<&str, usize> = values.iter().enumerate().filter_map(|(i, v)| Some((uuid_of(v.as_ref()?)?, i))).collect();
    let live = live_branch(&values, &index, whole);
    // Off the live branch: a message abandoned by a rewind.
    let off = |i: usize| live.as_ref().is_some_and(|on| !on.contains(&i)) && values[i].as_ref().is_some_and(|v| uuid_of(v).is_some());
    let from = match turns {
        None => 0,
        Some(n) => {
            let mut seen = 0;
            let found = (0..lines.len()).rev().find(|&i| {
                seen += usize::from(!off(i) && values[i].as_ref().is_some_and(is_prompt));
                seen == n
            });
            match found {
                Some(i) => i,
                None if whole => 0,
                None => return None,
            }
        }
    };
    let (mut conv, mut reader) = (Conversation::default(), Reader::default());
    let (mut skipped, mut parents, mut times) = (0, HashMap::new(), HashMap::new());
    for (i, line) in lines.iter().enumerate().skip(from) {
        if line.trim().is_empty() || off(i) {
            continue;
        }
        let Some(v) = &values[i] else {
            skipped += 1; // a half-written last line, or not JSON at all
            continue;
        };
        let show = match v["type"].as_str().unwrap_or_default() {
            "user" | "assistant" => shown(v),
            // Compaction reaches Conversation::apply like the live stream's; so does a turn's
            // duration (the "worked for" under its reply).
            "system" => matches!(v["subtype"].as_str(), Some("compact_boundary" | "turn_duration")),
            // Session title, file-history snapshots: known, not shown.
            "summary" | "file-history-snapshot" => false,
            _ => {
                skipped += 1;
                false
            }
        };
        if !show {
            continue;
        }
        // Your messages' rewind facts (tool results are user lines too: not those).
        let result = v["message"]["content"].as_array().is_some_and(|b| b.iter().any(|b| b["type"] == "tool_result"));
        if v["type"] == "user"
            && !result
            && let Some(u) = uuid_of(v)
        {
            let parent = if live.is_some() { parent_of(&values, &index, i) } else { Parent::Unknown };
            parents.insert(u.to_owned(), parent);
            if let Some(t) = v["timestamp"].as_str().and_then(crate::usage::rfc3339) {
                times.insert(u.to_owned(), t);
            }
        }
        match reader.parse(line) {
            Ok(Some(ev)) => conv.apply(&ev),
            Ok(None) => {}
            Err(_) => skipped += 1,
        }
        denial(&mut conv, v);
    }
    // The next prompt follows the live branch's last message.
    let tip = match (&live, values.iter().rposition(|v| v.as_ref().is_some_and(chained))) {
        (Some(_), Some(leaf)) if values[leaf].as_ref().is_some_and(is_message) => {
            Parent::Message(values[leaf].as_ref().and_then(uuid_of).unwrap_or_default().to_owned())
        }
        (Some(_), Some(leaf)) => parent_of(&values, &index, leaf),
        _ => Parent::Unknown,
    };
    // Echoes that aren't prompts go, with their stamps; a turn's end counts the items kept.
    let mut kept = Vec::with_capacity(conv.items.len() + 1);
    let (mut items, mut stamps) = (Vec::new(), Vec::new());
    kept.push(0);
    for (item, stamp) in conv.items.into_iter().zip(conv.stamps) {
        if !matches!(&item, Item::User { text, images: 0, .. } if hidden(text)) {
            items.push(item);
            stamps.push(stamp);
        }
        kept.push(items.len());
    }
    let ends = conv.ends.into_iter().map(|e| TurnEnd { items: kept[e.items.min(kept.len() - 1)], ..e }).collect();
    Some(History { items, stamps, ends, skipped: skipped + reader.skipped.values().sum::<usize>(), parents, times, tip })
}

/// User / assistant lines the chat shows: not a subagent's (sidechain), not meta (caveats, hook
/// context), not the compaction summary, not what Claude Code sent itself (a background task's
/// end, another session's message). An `origin` not known here still shows: it may be yours.
pub(crate) fn shown(v: &Value) -> bool {
    !(v["isSidechain"] == true
        || v["isMeta"] == true
        || v["isCompactSummary"] == true
        || matches!(v["origin"]["kind"].as_str(), Some("peer" | "task-notification")))
}

/// Your text lines that aren't prompts: slash-command echoes and their output, `!` shell echoes,
/// interrupt markers, background tasks' notes.
pub(crate) fn hidden(text: &str) -> bool {
    const TAGS: &[&str] = &["<command-", "<local-command-", "<bash-input>", "<bash-stdout>", "<bash-stderr>", "<task-notification>"];
    let t = text.trim_start();
    TAGS.iter().any(|tag| t.starts_with(tag)) || t.starts_with("[Request interrupted by user")
}

/// A line holding one of your prompts (what a "turn" starts with).
fn is_prompt(v: &Value) -> bool {
    if v["type"] != "user" || !shown(v) {
        return false;
    }
    let text = match &v["message"]["content"] {
        Value::String(s) => Some(s.as_str()),
        Value::Array(blocks) => blocks.iter().find(|b| b["type"] == "text").and_then(|b| b["text"].as_str()),
        _ => None,
    };
    text.is_some_and(|t| !hidden(t))
}

/// A transcript has no permission requests; a rejected call is only its error result, in Claude
/// Code's wording. Rebuild the Denied request so the chat draws it like a live denial. When the
/// wording doesn't match, the result stays a plain red error.
fn denial(conv: &mut Conversation, v: &Value) {
    const REJECTED: &str = "The user doesn't want to proceed with this tool use.";
    const SAID: &str = "the user said:\n";
    let Some(blocks) = v["message"]["content"].as_array() else {
        return;
    };
    for b in blocks.iter().filter(|b| b["type"] == "tool_result" && b["is_error"] == true) {
        let text = match &b["content"] {
            Value::String(s) => s.clone(),
            Value::Array(parts) => parts.iter().filter_map(|p| p["text"].as_str()).collect::<Vec<_>>().join("\n"),
            _ => continue,
        };
        if !text.starts_with(REJECTED) {
            continue;
        }
        let id = b["tool_use_id"].as_str().unwrap_or_default();
        let Some((name, input)) = conv.items.iter().find_map(|i| match i {
            Item::Tool(t) if t.id == id => Some((t.name.clone(), t.input.clone())),
            _ => None,
        }) else {
            continue;
        };
        let said = text.find(SAID).map_or("", |k| text[k + SAID.len()..].trim());
        conv.items.push(Item::Request {
            request_id: String::new(),
            tool_name: name,
            input,
            state: RequestState::Denied,
            tool_use_id: Some(id.to_owned()),
            reply: Some(Value::String(said.to_owned())),
        });
    }
}
