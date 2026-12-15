//! throbac's MCP server: `throbac --mcp`, which Claude Code starts as a stdio MCP server once
//! the user has added it. Like `--hook` (relay.rs) it is a small mode of the same binary with no
//! window and no listening port. It is read-only and needs no running throbac: it reads throbac's own files (workspaces, notes,
//! pins, assets) to answer "where is this note?", "which workspace has this asset?".
//!
//! The protocol is MCP's stdio transport with the `initialize` handshake (spec 2025-11-25): one JSON-RPC message per line,
//! `initialize`, then `tools/list` and `tools/call`. A newer client's `server/discover` probe
//! gets "method not found", which the spec says makes it fall back to `initialize`.
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use termcode_chat::sidebar::{self, Asset, AssetKind, Note, Pin, Source};

/// The argument that starts the server instead of the app.
pub const FLAG: &str = "--mcp";
/// Its name in Claude Code.
pub const NAME: &str = "throbac";
/// How long a `claude mcp …` may take (`get` checks the server answers).
const CLAUDE_WAIT: std::time::Duration = std::time::Duration::from_secs(40);

fn claude_mcp(args: &[&std::ffi::OsStr]) -> Result<std::process::Output, String> {
    let mut cmd = termcode_core::platform::command("claude");
    cmd.arg("mcp").args(args);
    crate::claude_update::run(cmd, CLAUDE_WAIT)
}

/// Whether Claude Code has it (`claude mcp get throbac`); None when that couldn't be asked.
/// Blocking: run it off the UI thread.
pub fn added() -> Option<bool> {
    claude_mcp(&["get".as_ref(), NAME.as_ref()]).ok().map(|o| o.status.success())
}

/// The binary Claude Code should start: the install's (read at start: after an update
/// `current_exe` names the moved-aside old file), else this one. None if it's gone.
pub fn exe() -> Option<PathBuf> {
    let exe = crate::update::installed().map(|i| i.binary.clone()).or_else(|| std::env::current_exe().ok())?;
    exe.is_file().then_some(exe)
}

/// Adds it for every project (`claude mcp add --scope user throbac -- <this exe> --mcp`), or
/// removes it. Only on the user's yes (Settings → Claude tabs). Blocking.
pub fn set(on: bool) -> Result<(), String> {
    let out = if on {
        let exe = exe().ok_or("throbac's program file isn't where it started (updated since?). Restart throbac and try again.")?;
        claude_mcp(&["add".as_ref(), "--scope".as_ref(), "user".as_ref(), NAME.as_ref(), "--".as_ref(), exe.as_os_str(), FLAG.as_ref()])?
    } else {
        claude_mcp(&["remove".as_ref(), "--scope".as_ref(), "user".as_ref(), NAME.as_ref()])?
    };
    if out.status.success() {
        Ok(())
    } else {
        let why = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        Err(if why.is_empty() { String::from_utf8_lossy(&out.stdout).trim().to_owned() } else { why })
    }
}

/// The versions it speaks, newest first; a client asking for another gets the newest.
const VERSIONS: [&str; 3] = ["2025-11-25", "2025-06-18", "2025-03-26"];
/// A note's text read for search, at most.
const NOTE_MAX: u64 = 256 * 1024;
/// Results per search, at most.
const HITS: usize = 30;

/// Serves stdin until it closes.
pub fn run() -> ! {
    let data = crate::log::dir().unwrap_or_else(std::env::temp_dir);
    let stdin = std::io::stdin();
    let mut out = std::io::stdout().lock();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(msg) => handle(&msg, &data),
            Err(e) => Some(json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": format!("Parse error: {e}")}})),
        };
        if let Some(r) = reply
            && (writeln!(out, "{r}").is_err() || out.flush().is_err())
        {
            break;
        }
    }
    std::process::exit(0);
}

/// The answer to one message (None for a notification). `data` is throbac's data folder.
pub fn handle(msg: &Value, data: &Path) -> Option<Value> {
    let id = msg.get("id")?.clone();
    let method = msg["method"].as_str().unwrap_or_default();
    let ok = |result: Value| Some(json!({"jsonrpc": "2.0", "id": id, "result": result}));
    let err = |code: i64, message: String| Some(json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}));
    match method {
        "initialize" => {
            let asked = msg["params"]["protocolVersion"].as_str().unwrap_or_default();
            let version = VERSIONS.into_iter().find(|v| *v == asked).unwrap_or(VERSIONS[0]);
            ok(json!({
                "protocolVersion": version,
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "throbac", "version": env!("CARGO_PKG_VERSION")},
                "instructions": "throbac's workspaces, notes, pins and assets. Read-only: it finds things, it doesn't change them."
            }))
        }
        "ping" => ok(json!({})),
        "tools/list" => ok(json!({"tools": tools()})),
        "tools/call" => {
            let name = msg["params"]["name"].as_str().unwrap_or_default();
            let args = &msg["params"]["arguments"];
            match call(name, args, data) {
                Some(Ok(text)) => ok(json!({"content": [{"type": "text", "text": text}], "isError": false})),
                Some(Err(why)) => ok(json!({"content": [{"type": "text", "text": why}], "isError": true})),
                None => err(-32602, format!("Unknown tool: {name}")),
            }
        }
        _ => err(-32601, format!("Method not found: {method}")),
    }
}

fn tools() -> Value {
    let query = |what: &str| json!({"type": "object", "properties": {"query": {"type": "string", "description": format!("Words to find in {what} (case ignored). Empty lists them all.")}}, "additionalProperties": false});
    let read_only = json!({"readOnlyHint": true, "openWorldHint": false});
    json!([
        {"name": "list_workspaces", "title": "List throbac's workspaces",
         "description": "throbac's workspaces: name, folder, profile, open or closed, and their tabs.",
         "inputSchema": {"type": "object", "additionalProperties": false}, "annotations": read_only},
        {"name": "search_notes", "title": "Find throbac notes",
         "description": "Find notes written in throbac's sidebar by their title or text. Says which workspace and tab each is in, and where its file is.",
         "inputSchema": query("the notes' titles and text"), "annotations": read_only},
        {"name": "search_pins", "title": "Find throbac pins",
         "description": "Find pinned snippets (from chats or terminals) by their text or tab. Says which workspace and tab each came from.",
         "inputSchema": query("the pins' text and tab names"), "annotations": read_only},
        {"name": "search_assets", "title": "Find throbac assets",
         "description": "Find the images, documents and links throbac keeps for its chats, by name, tab or address. Says which workspace has each and where it is.",
         "inputSchema": {"type": "object", "properties": {
            "query": {"type": "string", "description": "Words to find in the assets' names, tabs or addresses (case ignored). Empty lists them all."},
            "kind": {"type": "string", "enum": ["image", "file", "link"], "description": "Only this kind."}}, "additionalProperties": false},
         "annotations": read_only},
    ])
}

/// A tool's text, or why it failed; None for a tool it doesn't have.
fn call(name: &str, args: &Value, data: &Path) -> Option<Result<String, String>> {
    let q = args["query"].as_str().unwrap_or_default().trim().to_lowercase();
    let ws = Workspaces::read(data);
    Some(match name {
        "list_workspaces" => ws.map(|w| w.list()),
        "search_notes" => ws.map(|w| notes(data, &w, &q)),
        "search_pins" => ws.map(|w| pins(data, &w, &q)),
        "search_assets" => ws.map(|w| assets(data, &w, &q, args["kind"].as_str())),
        _ => return None,
    })
}

/// workspaces.json, as far as these tools need it.
struct Workspaces(Vec<Value>);

impl Workspaces {
    fn read(data: &Path) -> Result<Workspaces, String> {
        let path = data.join("workspaces.json");
        let text = std::fs::read_to_string(&path).map_err(|e| format!("Can't read throbac's workspaces ({}): {e}", path.display()))?;
        let v: Value = serde_json::from_str(&text).map_err(|e| format!("throbac's workspaces file isn't readable: {e}"))?;
        Ok(Workspaces(v["workspaces"].as_array().cloned().unwrap_or_default()))
    }

    fn name(&self, id: u64) -> String {
        self.0
            .iter()
            .find(|w| w["id"].as_u64() == Some(id))
            .and_then(|w| w["name"].as_str())
            .map_or_else(|| "(no workspace)".to_owned(), str::to_owned)
    }

    fn list(&self) -> String {
        if self.0.is_empty() {
            return "No workspaces yet.".to_owned();
        }
        let mut out = String::new();
        for w in &self.0 {
            let s = |k: &str| w[k].as_str().unwrap_or_default().to_owned();
            let profile = w["profile"].as_str().unwrap_or("standard");
            let state = w["state"].as_str().unwrap_or("open");
            let tabs: Vec<String> = w["tabs"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default()
                .iter()
                .map(|t| {
                    let kind = if t["kind"]["type"] == "claude" { "Claude" } else { "shell" };
                    let name = t["name"].as_str().or(t["title"].as_str()).unwrap_or_default();
                    format!("{name} ({kind})")
                })
                .collect();
            out.push_str(&format!(
                "- {} · {} · {profile} profile · {state}\n  tabs: {}\n",
                s("name"),
                s("root"),
                if tabs.is_empty() { "none".to_owned() } else { tabs.join(", ") }
            ));
        }
        out
    }
}

/// `<data>/<file>`'s list (pins.json, notes.json, assets.json); empty when there's none.
fn list(data: &Path, file: &str) -> Vec<Value> {
    std::fs::read_to_string(data.join(file)).ok().and_then(|t| serde_json::from_str::<Vec<Value>>(&t).ok()).unwrap_or_default()
}

fn when(secs: u64) -> String {
    if secs == 0 {
        return String::new();
    }
    let (y, m, d) = crate::autocontinue::civil((secs / 86_400) as i64);
    format!(" · {y:04}-{m:02}-{d:02}")
}

/// Up to 60 chars of `text` around the first `q`, on one line.
fn snippet(text: &str, q: &str) -> String {
    let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    // Lowercasing can change a char's byte length (İ, K), so the match is found in chars of `flat`.
    let (mut lower, mut char_at) = (String::new(), Vec::new());
    for (n, c) in flat.chars().enumerate() {
        for l in c.to_lowercase() {
            char_at.extend(std::iter::repeat_n(n, l.len_utf8()));
            lower.push(l);
        }
    }
    let at = if q.is_empty() { 0 } else { lower.find(q).map_or(0, |b| char_at[b]) };
    let start = flat.char_indices().nth(at.saturating_sub(20)).map_or(0, |(i, _)| i);
    let s: String = flat[start..].chars().take(60).collect();
    format!("{}{s}{}", if start > 0 { "…" } else { "" }, if flat[start..].chars().count() > 60 { "…" } else { "" })
}

fn notes(data: &Path, ws: &Workspaces, q: &str) -> String {
    let dir = termcode_chat::notes::dir(data);
    let notes: Vec<Note> = sidebar::load(&list(data, "notes.json"));
    let mut out = Vec::new();
    for n in notes.iter().rev() {
        let file: PathBuf = n.path.clone().unwrap_or_else(|| dir.join(format!("{}.md", n.id)));
        let mut text = String::new();
        if let Ok(f) = std::fs::File::open(&file) {
            let _ = std::io::Read::read_to_string(&mut std::io::Read::take(f, NOTE_MAX), &mut text);
        }
        if !(q.is_empty() || n.title.to_lowercase().contains(q) || text.to_lowercase().contains(q) || n.tab.to_lowercase().contains(q)) {
            continue;
        }
        let title = if n.title.is_empty() { "(untitled)" } else { &n.title };
        out.push(format!(
            "- \"{title}\" · {} / {}{}\n  file: {}\n  {}",
            ws.name(n.origin.workspace),
            n.tab,
            when(n.time),
            file.display(),
            snippet(&text, q)
        ));
        if out.len() == HITS {
            break;
        }
    }
    found(out, "notes", q)
}

fn pins(data: &Path, ws: &Workspaces, q: &str) -> String {
    let pins: Vec<Pin> = sidebar::load(&list(data, "pins.json"));
    let out: Vec<String> = pins
        .iter()
        .rev()
        .filter(|p| p.matches(q))
        .take(HITS)
        .map(|p| format!("- {} / {}{}\n  {}", ws.name(p.origin.workspace), p.tab, when(p.time), snippet(&p.text, q)))
        .collect();
    found(out, "pins", q)
}

fn assets(data: &Path, ws: &Workspaces, q: &str, kind: Option<&str>) -> String {
    let assets: Vec<Asset> = sidebar::load(&list(data, "assets.json"));
    let out: Vec<String> = assets
        .iter()
        .rev()
        .filter(|a| match kind {
            Some("image") => a.kind == AssetKind::Image,
            Some("file") => a.kind == AssetKind::File,
            Some("link") => a.kind == AssetKind::Link,
            _ => true,
        })
        .filter(|a| {
            let at = match &a.source {
                Source::Path(p) => p.display().to_string(),
                Source::Url(u) => u.clone(),
                Source::Image(id) => id.clone(),
            };
            q.is_empty() || [a.name.as_str(), a.tab.as_str(), at.as_str()].iter().any(|s| s.to_lowercase().contains(q))
        })
        .take(HITS)
        .map(|a| {
            let (kind, at) = match &a.source {
                Source::Path(p) => ("file", p.display().to_string()),
                Source::Url(u) => ("link", u.clone()),
                Source::Image(id) => ("image", format!("throbac's image store, id {id}")),
            };
            format!("- {} ({kind}) · {} / {}{}\n  {at}", a.name, ws.name(a.origin.workspace), a.tab, when(a.time))
        })
        .collect();
    found(out, "assets", q)
}

fn found(rows: Vec<String>, what: &str, q: &str) -> String {
    match (rows.is_empty(), q.is_empty()) {
        (true, true) => format!("No {what} yet."),
        (true, false) => format!("No {what} match \"{q}\"."),
        _ => rows.join("\n"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data() -> PathBuf {
        let d = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../target/test-tmp/mcp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(termcode_chat::notes::dir(&d)).unwrap();
        std::fs::write(
            d.join("workspaces.json"),
            r#"{"workspaces":[{"id":1,"name":"demo-app","root":"/p/demo","profile":"heavy","state":"open","tabs":[{"id":2,"title":"claude","kind":{"type":"claude"}},{"id":3,"title":"bash","name":"logs","kind":{"type":"shell"}}]}]}"#,
        )
        .unwrap();
        std::fs::write(d.join("notes.json"), r#"[{"id":"n1","title":"Codec plan","tab":"claude","workspace":1,"time":1797300000},{"id":"n2","title":"Shopping","tab":"bash","workspace":1}]"#).unwrap();
        std::fs::write(termcode_chat::notes::dir(&d).join("n1.md"), "# Codec plan\nThe frame limit lives in the config.").unwrap();
        std::fs::write(d.join("pins.json"), r#"[{"text":"cargo run --example feed","tab":"claude","workspace":1,"time":5}]"#).unwrap();
        std::fs::write(d.join("assets.json"), r#"[{"url":"https://docs.rs/bytes","kind":"link","name":"bytes docs","tab":"claude","workspace":1},{"path":"/p/demo/shot.png","kind":"image","name":"shot.png","tab":"claude","workspace":1}]"#).unwrap();
        d
    }

    fn rpc(d: &Path, method: &str, params: Value) -> Value {
        handle(&json!({"jsonrpc": "2.0", "id": 7, "method": method, "params": params}), d).unwrap()
    }

    fn text(d: &Path, tool: &str, args: Value) -> String {
        let r = rpc(d, "tools/call", json!({"name": tool, "arguments": args}));
        assert_eq!(r["result"]["isError"], false, "{r}");
        r["result"]["content"][0]["text"].as_str().unwrap().to_owned()
    }

    #[test]
    fn handshake_and_tools() {
        let d = data();
        let r = rpc(
            &d,
            "initialize",
            json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "c", "version": "1"}}),
        );
        assert_eq!(r["result"]["protocolVersion"], "2025-06-18");
        assert_eq!(r["result"]["capabilities"], json!({"tools": {}}));
        assert_eq!(
            rpc(&d, "initialize", json!({"protocolVersion": "2099-01-01"}))["result"]["protocolVersion"],
            VERSIONS[0],
            "unknown: our newest"
        );
        assert!(handle(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}), &d).is_none(), "no reply to a notification");
        // A newer client's probe gets an ordinary error, so it falls back to initialize.
        assert_eq!(rpc(&d, "server/discover", json!({}))["error"]["code"], -32601);
        assert_eq!(rpc(&d, "ping", json!({}))["result"], json!({}));
        let names: Vec<String> = rpc(&d, "tools/list", json!({}))["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(names, ["list_workspaces", "search_notes", "search_pins", "search_assets"]);
        assert_eq!(rpc(&d, "tools/call", json!({"name": "nope"}))["error"]["code"], -32602);

        let ws = text(&d, "list_workspaces", json!({}));
        assert!(
            ws.contains("demo-app · /p/demo · heavy profile · open") && ws.contains("logs (shell)") && ws.contains("claude (Claude)"),
            "{ws}"
        );
        let n = text(&d, "search_notes", json!({"query": "FRAME limit"}));
        assert!(n.contains("\"Codec plan\" · demo-app / claude · 2026-12-15") && n.contains("n1.md") && !n.contains("Shopping"), "{n}");
        assert!(text(&d, "search_notes", json!({"query": "zebra"})).starts_with("No notes match"));
        assert!(text(&d, "search_pins", json!({"query": "feed"})).contains("demo-app / claude"));
        let a = text(&d, "search_assets", json!({"query": "", "kind": "link"}));
        assert!(a.contains("bytes docs (link)") && !a.contains("shot.png"), "{a}");
        // No data yet: a clear error, not a crash.
        let r = rpc(&d.join("none"), "tools/call", json!({"name": "list_workspaces", "arguments": {}}));
        assert_eq!(r["result"]["isError"], true);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn snippets_and_dates() {
        assert_eq!(when(0), "");
        assert_eq!(when(1_797_300_000), " · 2026-12-15");
        assert_eq!(snippet("short text", "text"), "short text");
        let long = "a ".repeat(40) + "needle " + &"b ".repeat(40);
        let s = snippet(&long, "needle");
        assert!(s.starts_with('…') && s.ends_with('…') && s.contains("needle"), "{s}");
        // İ lowercases to two chars (three bytes): no panic, the match still shows.
        let s = snippet(&("İ".repeat(30) + " needle"), "needle");
        assert!(s.ends_with("needle"), "{s}");
    }
}
