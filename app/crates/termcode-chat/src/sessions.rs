//! "Resume a Claude session…": the sessions Claude Code saved, for one folder or every folder,
//! newest first, each with a title (the first real prompt) and the folder it ran in. Reads only
//! the head of each transcript, once while the file is unchanged (a cache), and tolerates
//! anything: a file it can't make sense of is skipped, never an error. Blocking: call it off the
//! UI thread.
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

use serde_json::Value;
use termcode_core::workspace::transcript_path;

/// How much of each file is read looking for the title: no new line is started past this.
const HEAD: u64 = 256 * 1024;
/// A line already started is read whole up to this, so a first prompt carrying a big pasted
/// image (its text comes after the image data) still gives the title.
const LINE_MAX: u64 = 64 * 1024 * 1024;
/// Titles are cut to this many chars.
const TITLE_MAX: usize = 200;
/// The end of each transcript searched for its /rename name: Claude Code appends a
/// `custom-title` line after every turn, so the current name is always near the end.
const TAIL: u64 = 64 * 1024;

#[derive(Debug, Clone, PartialEq)]
pub struct SessionInfo {
    /// The file's name without `.jsonl`: what `claude --resume` takes.
    pub id: String,
    /// The first prompt you typed, on one line.
    pub title: String,
    /// Claude Code's own summary line, when the file has one.
    pub summary: Option<String>,
    /// The name /rename gave it (its latest `custom-title`).
    pub custom_title: Option<String>,
    /// The folder it ran in, from inside the transcript (its first "cwd").
    pub folder: Option<PathBuf>,
    /// That folder no longer exists.
    pub gone: bool,
    pub modified: SystemTime,
    /// Bytes.
    pub size: u64,
}

impl SessionInfo {
    /// What to call it: the /rename name, else Claude Code's summary, else the first prompt.
    pub fn name(&self) -> &str {
        self.custom_title.as_deref().or(self.summary.as_deref()).unwrap_or(&self.title)
    }

    /// `q` (lowercase) is in the name, the first prompt, the summary or the folder.
    pub fn matches(&self, q: &str) -> bool {
        let has = |s: &str| s.to_lowercase().contains(q);
        q.is_empty()
            || has(&self.title)
            || self.custom_title.as_deref().is_some_and(has)
            || self.summary.as_deref().is_some_and(has)
            || self.folder.as_ref().is_some_and(|f| has(&f.to_string_lossy()))
    }
}

/// What a transcript's head gives: title, summary, folder.
#[derive(Debug, Clone, PartialEq)]
struct Head {
    title: String,
    summary: Option<String>,
    custom_title: Option<String>,
    folder: Option<PathBuf>,
}

/// Each transcript's head (None: no prompt in it) by path, while its mtime and size stay the
/// same. A full scan (`list_all`) drops files that are gone.
// shortcut: in memory only; a first scan of 2000 transcripts took 45 ms (release, SSD, files in
// the page cache). Add a 0600 sessions-cache.json if a first open is slow on a seeking disk.
static CACHE: Mutex<BTreeMap<PathBuf, (Stamp, Option<Head>)>> = Mutex::new(BTreeMap::new());
/// A file's mtime and size.
type Stamp = (SystemTime, u64);

/// The sessions for `cwd` under the Claude config dir (`~/.claude` or `$CLAUDE_CONFIG_DIR`),
/// newest first. A missing folder gives an empty list.
pub fn list(config_dir: &Path, cwd: &Path) -> Vec<SessionInfo> {
    // The folder rule is core's (transcript_path); only its parent is wanted here.
    let Some(dir) = transcript_path(config_dir, cwd, "x").parent().map(Path::to_path_buf) else {
        return Vec::new();
    };
    // That folder name can stand for several folders ("a-b" and "a/b"): keep this one's.
    let mut out: Vec<SessionInfo> = scan(&dir, &mut HashSet::new()).into_iter().filter(|s| s.folder.as_deref().is_none_or(|f| f == cwd)).collect();
    finish(&mut out);
    out
}

/// Every session under the Claude config dir's `projects/`, newest first.
pub fn list_all(config_dir: &Path) -> Vec<SessionInfo> {
    let projects = config_dir.join("projects");
    let Ok(rd) = std::fs::read_dir(&projects) else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut out: Vec<SessionInfo> = rd.flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir())).flat_map(|e| scan(&e.path(), &mut seen)).collect();
    if let Ok(mut c) = CACHE.lock() {
        c.retain(|p, _| !p.starts_with(&projects) || seen.contains(p));
    }
    finish(&mut out);
    out
}

/// One project folder's sessions (adding their paths to `seen`), unsorted.
fn scan(dir: &Path, seen: &mut HashSet<PathBuf>) -> Vec<SessionInfo> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    rd.flatten()
        .filter_map(|e| {
            let path = e.path();
            let id = path.file_name()?.to_str()?.strip_suffix(".jsonl")?.to_owned();
            let meta = e.metadata().ok().filter(|m| m.is_file())?;
            let (modified, size) = (meta.modified().unwrap_or(SystemTime::UNIX_EPOCH), meta.len());
            seen.insert(path.clone());
            let cached = CACHE.lock().ok().and_then(|c| c.get(&path).filter(|(k, _)| *k == (modified, size)).map(|(_, h)| h.clone()));
            let h = match cached {
                Some(h) => h,
                None => {
                    let h = std::fs::File::open(&path).ok().and_then(|f| head(BufReader::new(f))).map(|h| Head { custom_title: tail_title(&path, size).or(h.custom_title), ..h });
                    if let Ok(mut c) = CACHE.lock() {
                        c.insert(path, ((modified, size), h.clone()));
                    }
                    h
                }
            }?;
            Some(SessionInfo { id, title: h.title, summary: h.summary, custom_title: h.custom_title, folder: h.folder, gone: false, modified, size })
        })
        .collect()
}

/// Newest first; `gone` set (one look per folder).
fn finish(out: &mut [SessionInfo]) {
    out.sort_by(|a, b| b.modified.cmp(&a.modified).then(a.id.cmp(&b.id)));
    let mut there: HashMap<PathBuf, bool> = HashMap::new();
    for s in out.iter_mut() {
        if let Some(f) = &s.folder {
            s.gone = !*there.entry(f.clone()).or_insert_with(|| f.is_dir());
        }
    }
}

/// The title, summary and folder from a transcript's head; `None` if it has no prompt of yours
/// (empty, sidechain-only, commands only).
fn head(mut r: impl BufRead) -> Option<Head> {
    let mut summary = None;
    let mut custom_title = None;
    let mut folder: Option<PathBuf> = None;
    let mut read = 0;
    let mut line = Vec::new();
    while read < HEAD {
        line.clear();
        match (&mut r).take(LINE_MAX).read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => break,
            Ok(n) => read += n as u64,
        }
        let Ok(v) = serde_json::from_slice::<Value>(&line) else {
            continue; // a cut-off last line, or junk
        };
        if folder.is_none() {
            folder = v["cwd"].as_str().filter(|c| !c.is_empty()).map(PathBuf::from);
        }
        match v["type"].as_str() {
            Some("summary") if summary.is_none() => {
                summary = v["summary"].as_str().map(one_line);
            }
            Some("custom-title") => custom_title = v["customTitle"].as_str().map(one_line).filter(|t| !t.is_empty()),
            Some("user") => {
                if let Some(title) = prompt(&v) {
                    return Some(Head { title, summary, custom_title, folder });
                }
            }
            _ => {}
        }
    }
    None
}

/// The latest /rename name in the transcript's last TAIL bytes (all of a smaller file). Only
/// lines that mention "custom-title" are parsed.
fn tail_title(path: &Path, len: u64) -> Option<String> {
    let mut f = std::fs::File::open(path).ok()?;
    let start = len.saturating_sub(TAIL);
    f.seek(SeekFrom::Start(start)).ok()?;
    let mut buf = Vec::new();
    f.take(TAIL).read_to_end(&mut buf).ok()?;
    let mut lines = buf.split(|&b| b == b'\n');
    if start > 0 {
        lines.next(); // the line the cut started in
    }
    lines
        .rev()
        .filter(|l| l.windows(14).any(|w| w == b"\"custom-title\""))
        .filter_map(|l| serde_json::from_slice::<Value>(l).ok())
        .filter(|v| v["type"] == "custom-title")
        .find_map(|v| v["customTitle"].as_str().map(one_line).filter(|t| !t.is_empty()))
}

/// A user line's text if it is a real prompt: not meta, sidechain, compact summary, tool
/// result, slash-command echo or interruption note.
fn prompt(v: &Value) -> Option<String> {
    let flag = |k: &str| v[k].as_bool() == Some(true);
    if flag("isMeta") || flag("isSidechain") || flag("isCompactSummary") {
        return None;
    }
    let content = &v["message"]["content"];
    let text = match content {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => {
            if blocks.iter().any(|b| b["type"] == "tool_result") {
                return None;
            }
            blocks
                .iter()
                .filter(|b| b["type"] == "text")
                .filter_map(|b| b["text"].as_str())
                .collect::<Vec<_>>()
                .join(" ")
        }
        _ => return None,
    };
    let t = text.trim();
    let noise = [
        "<command-",
        "<local-command-",
        "[Request interrupted",
        "Caveat:",
    ];
    if t.is_empty() || noise.iter().any(|n| t.starts_with(n)) {
        return None;
    }
    // "[Image #1] [Image #2] Why…" → "Why…"; an image-only prompt keeps its markers.
    let mut rest = t;
    while let Some(r) = rest.strip_prefix("[Image #").and_then(|r| r.split_once(']')).filter(|(n, _)| n.parse::<u32>().is_ok()) {
        rest = r.1.trim_start();
    }
    Some(one_line(if rest.is_empty() { t } else { rest }))
}

/// Whitespace collapsed to single spaces, cut to TITLE_MAX chars with "…".
fn one_line(s: &str) -> String {
    let t = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.chars().count() <= TITLE_MAX {
        t
    } else {
        t.chars().take(TITLE_MAX - 1).collect::<String>() + "…"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::Duration;

    fn line(v: Value) -> String {
        v.to_string() + "\n"
    }

    fn user(content: Value, extra: Value) -> String {
        let mut v = json!({"type": "user", "isSidechain": false, "message": {"role": "user", "content": content}});
        if let (Value::Object(o), Value::Object(e)) = (&mut v, extra) {
            o.extend(e);
        }
        line(v)
    }

    /// /rename's name: at the head when it came first, and the latest one near the end wins,
    /// past the head too; search still finds the first prompt.
    #[test]
    fn custom_title_from_head_and_tail() {
        let config = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../target/test-tmp/sessions-ct-{}", std::process::id()));
        let cwd = Path::new("/home/user/code/ferry");
        let dir = transcript_path(&config, cwd, "x").parent().unwrap().to_path_buf();
        let _ = std::fs::remove_dir_all(&config);
        std::fs::create_dir_all(&dir).unwrap();
        let ct = |t: &str| line(json!({"type": "custom-title", "customTitle": t, "sessionId": "a"}));
        let filler = line(json!({"type": "attachment", "data": "x".repeat(4000)})).repeat(80);
        let files = [
            ("first", [ct("portfolio"), user(json!("Build my site"), json!({}))].concat()),
            ("later", [user(json!("Fix decode"), json!({})), filler.clone(), ct("old name"), filler, ct("decoder work")].concat()),
            ("plain", [line(json!({"type": "summary", "summary": "Relay timeouts"})), user(json!("why"), json!({}))].concat()),
        ];
        for (id, body) in &files {
            std::fs::write(dir.join(format!("{id}.jsonl")), body).unwrap();
        }
        let got = list(&config, cwd);
        let name = |id: &str| got.iter().find(|s| s.id == id).unwrap().name().to_owned();
        assert_eq!(name("first"), "portfolio");
        assert_eq!(name("later"), "decoder work");
        assert_eq!(name("plain"), "Relay timeouts");
        assert!(got.iter().find(|s| s.id == "later").unwrap().matches("fix decode"));
        std::fs::remove_dir_all(&config).unwrap();
    }

    #[test]
    fn lists_sessions_newest_first_with_titles() {
        let config = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
            "../../target/test-tmp/sessions-{}",
            std::process::id()
        ));
        let cwd = Path::new("/home/user/code/ferry");
        let dir = transcript_path(&config, cwd, "x")
            .parent()
            .unwrap()
            .to_path_buf();
        let _ = std::fs::remove_dir_all(&config);
        std::fs::create_dir_all(&dir).unwrap();
        let files = [
            (
                "old",
                [
                    line(json!({"type": "summary", "summary": "Fix the  decode\npanic", "leafUuid": "u"})),
                    user(json!("Caveat: generated by local commands"), json!({"isMeta": true})),
                    user(json!("<command-name>/model</command-name>"), json!({})),
                    user(json!("[Request interrupted by user]"), json!({})),
                    user(
                        json!([{"type": "text", "text": "  Why does decode\n panic? "}, {"type": "image"}]),
                        json!({}),
                    ),
                ]
                .concat(),
            ),
            (
                "new",
                [
                    user(json!([{"type": "tool_result", "tool_use_id": "t", "content": "x"}]), json!({})),
                    user(json!("Add a test"), json!({})),
                    "{\"type\":\"user\",\"mess".to_owned(), // cut off
                ]
                .concat(),
            ),
            ("side", user(json!("from a subagent"), json!({"isSidechain": true}))),
            ("empty", String::new()),
            ("junk", "not json\n\u{0}\u{1}".to_owned()),
        ];
        for (i, (id, body)) in files.iter().enumerate() {
            let p = dir.join(format!("{id}.jsonl"));
            std::fs::write(&p, body).unwrap();
            let t = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000 + i as u64 * 60);
            std::fs::File::options()
                .write(true)
                .open(&p)
                .unwrap()
                .set_modified(t)
                .unwrap();
        }
        std::fs::write(dir.join("notes.txt"), "x").unwrap();

        let got = list(&config, cwd);
        let ids: Vec<&str> = got.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["new", "old"]);
        assert_eq!(got[0].title, "Add a test");
        assert_eq!(got[0].summary, None);
        assert_eq!(got[1].title, "Why does decode panic?");
        assert_eq!(got[1].summary.as_deref(), Some("Fix the decode panic"));
        assert_eq!(got[1].size, files[0].1.len() as u64);
        assert!(list(&config, Path::new("/nowhere")).is_empty());
        let _ = std::fs::remove_dir_all(&config);
    }

    #[test]
    fn a_big_pasted_image_in_the_first_prompt_keeps_the_title() {
        // The shape Claude saves: "[Image #1]", the image, then your text, past the head read.
        let image = json!({"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "A".repeat(HEAD as usize + 1000)}});
        let body = [
            user(
                json!([{"type": "text", "text": "[Image #1]"}, image, {"type": "text", "text": "What is in this picture?"}]),
                json!({}),
            ),
            user(json!("Second prompt"), json!({})),
        ]
        .concat();
        let title = |b: &str| head(BufReader::new(b.as_bytes())).map(|h| h.title);
        assert_eq!(title(&body).as_deref(), Some("What is in this picture?"));
        let only = user(json!([{"type": "text", "text": "[Image #1]"}, {"type": "text", "text": "[Image #2]"}]), json!({}));
        assert_eq!(title(&only).as_deref(), Some("[Image #1] [Image #2]"));
        // No new line is started past the head: a prompt only after a big line isn't looked for.
        let late = [line(json!({"type": "summary", "summary": "x".repeat(HEAD as usize)})), user(json!("late"), json!({}))].concat();
        assert_eq!(head(BufReader::new(late.as_bytes())), None);
    }

    /// Every folder's sessions, each with the folder read from inside it; a folder name shared by
    /// two folders splits by that; a gone folder is marked; the cache follows changes.
    #[test]
    fn all_folders_with_their_folders_and_a_cache() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../target/test-tmp/sessions-all-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let config = root.join("claude");
        let (ferry, relay) = (root.join("ferry"), root.join("re.lay"));
        std::fs::create_dir_all(&ferry).unwrap();
        let write = |cwd: &Path, id: &str, title: &str, mins: u64| {
            let p = transcript_path(&config, cwd, id);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            let body = [line(json!({"type": "summary", "summary": "s"})), user(json!(title), json!({"cwd": cwd}))].concat();
            std::fs::write(&p, body).unwrap();
            let f = std::fs::File::options().write(true).open(&p).unwrap();
            f.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000 + mins * 60)).unwrap();
            p
        };
        write(&ferry, "f1", "Fix decode", 1);
        let r1 = write(&relay, "r1", "Relay timeouts", 3);
        // "re/lay" and "re.lay" share a folder name; the transcript tells them apart.
        let other = root.join("re/lay");
        write(&other, "o1", "Other folder", 2);

        let all = list_all(&config);
        let got: Vec<(&str, bool)> = all.iter().map(|s| (s.id.as_str(), s.gone)).collect();
        assert_eq!(got, [("r1", true), ("o1", true), ("f1", false)], "newest first; folders that don't exist are gone");
        assert_eq!(all[2].folder.as_deref(), Some(ferry.as_path()));
        assert_eq!(list(&config, &relay).iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["r1"]);
        assert!(all[0].matches("relay") && all[0].matches("re.lay") && !all[0].matches("decode"));

        // Changed: read again. Deleted: dropped from the list and the cache.
        let body = user(json!("Relay retries"), json!({"cwd": relay}));
        std::fs::write(&r1, body).unwrap();
        assert_eq!(list_all(&config).iter().find(|s| s.id == "r1").unwrap().title, "Relay retries");
        std::fs::remove_file(&r1).unwrap();
        assert_eq!(list_all(&config).len(), 2);
        assert!(!CACHE.lock().unwrap().contains_key(&r1));
        assert!(list_all(&root.join("nothing")).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn long_titles_are_cut() {
        let t = one_line(&"word ".repeat(100));
        assert_eq!(t.chars().count(), TITLE_MAX);
        assert!(t.ends_with('…'));
    }
}
