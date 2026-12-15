//! Phase 0 probe: follow the Claude Code session running under a shell and print user vs
//! assistant text as separate items.
//!
//! Usage: cargo run --example jsonl_tail -- <shell-pid>
//! (throbac prints its shell pid on startup.)
//!
//! Mapping: claude pid = descendant of the shell whose comm is "claude";
//! ~/.claude/sessions/<pid>.json → sessionId; ~/.claude/projects/*/<sessionId>.jsonl.
//! sessions/<pid>.json is re-read every poll so /clear or /resume (new sessionId) is followed.

use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::path::PathBuf;
use std::thread::sleep;
use std::time::Duration;

use serde_json::Value;

fn children(pid: u32) -> Vec<u32> {
    let Ok(dir) = fs::read_dir("/proc") else { return vec![] };
    dir.filter_map(|e| e.ok()?.file_name().to_str()?.parse::<u32>().ok())
        .filter(|p| {
            // /proc/<p>/stat: "pid (comm) state ppid ..." — comm may contain spaces, so split after ')'.
            fs::read_to_string(format!("/proc/{p}/stat"))
                .ok()
                .and_then(|s| s.rsplit_once(')').map(|(_, rest)| rest.split_whitespace().nth(1).map(str::to_owned)))
                .flatten()
                .is_some_and(|ppid| ppid == pid.to_string())
        })
        .collect()
}

fn find_claude(root: u32) -> Option<u32> {
    let mut stack = vec![root];
    while let Some(p) = stack.pop() {
        if fs::read_to_string(format!("/proc/{p}/comm")).is_ok_and(|c| c.trim() == "claude") {
            return Some(p);
        }
        stack.extend(children(p));
    }
    None
}

fn home() -> PathBuf {
    PathBuf::from(std::env::var("HOME").expect("HOME"))
}

fn session_id(claude_pid: u32) -> Option<String> {
    let s = fs::read_to_string(home().join(format!(".claude/sessions/{claude_pid}.json"))).ok()?;
    serde_json::from_str::<Value>(&s).ok()?["sessionId"].as_str().map(str::to_owned)
}

fn transcript(session: &str) -> Option<PathBuf> {
    fs::read_dir(home().join(".claude/projects")).ok()?.filter_map(|e| e.ok()).find_map(|d| {
        let p = d.path().join(format!("{session}.jsonl"));
        p.exists().then_some(p)
    })
}

/// Text blocks of a message, joined. User content may be a plain string.
fn texts(msg: &Value) -> Vec<String> {
    match &msg["content"] {
        Value::String(s) => vec![s.clone()],
        Value::Array(blocks) => blocks
            .iter()
            .filter(|b| b["type"] == "text")
            .filter_map(|b| b["text"].as_str().map(str::to_owned))
            .collect(),
        _ => vec![],
    }
}

fn one_line(s: &str) -> String {
    let flat: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() > 160 { format!("{}…", flat.chars().take(160).collect::<String>()) } else { flat }
}

fn main() {
    let shell: u32 = std::env::args().nth(1).and_then(|a| a.parse().ok()).expect("usage: jsonl_tail <shell-pid>");
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut current: Option<(String, PathBuf, u64)> = None; // (session id, path, offset)

    loop {
        let Some(claude) = find_claude(shell) else {
            if current.take().is_some() {
                println!("[probe] claude exited; record types seen: {counts:?}");
            }
            sleep(Duration::from_millis(500));
            continue;
        };
        let sid = session_id(claude);
        // Claude creates the transcript on the first prompt, not at startup.
        if sid.as_deref() != current.as_ref().map(|c| c.0.as_str())
            && let Some(sid) = sid
            && let Some(path) = transcript(&sid)
        {
            println!("[probe] claude pid {claude} session {sid} → {}", path.display());
            current = Some((sid, path, 0));
        }
        if let Some((_, path, offset)) = &mut current
            && let Ok(mut f) = fs::File::open(&*path)
        {
            let _ = f.seek(SeekFrom::Start(*offset));
            let mut reader = BufReader::new(f);
            let mut line = String::new();
            // Only consume complete lines; a partially written record is re-read next poll.
            while reader.read_line(&mut line).unwrap_or(0) > 0 && line.ends_with('\n') {
                *offset += line.len() as u64;
                if let Ok(r) = serde_json::from_str::<Value>(&line) {
                    let ty = r["type"].as_str().unwrap_or("?").to_owned();
                    *counts.entry(ty.clone()).or_default() += 1;
                    let meta = r["isMeta"].as_bool().unwrap_or(false);
                    match ty.as_str() {
                        "user" if !meta => {
                            for t in texts(&r["message"]) {
                                println!("[user      {}] {}", &r["uuid"].as_str().unwrap_or("")[..8.min(r["uuid"].as_str().unwrap_or("").len())], one_line(&t));
                            }
                        }
                        "assistant" => {
                            let id = r["message"]["id"].as_str().unwrap_or("");
                            for t in texts(&r["message"]) {
                                println!("[assistant {}] {}", &id[id.len().saturating_sub(8)..], one_line(&t));
                            }
                        }
                        _ => {}
                    }
                }
                line.clear();
            }
        }
        sleep(Duration::from_millis(300));
    }
}
