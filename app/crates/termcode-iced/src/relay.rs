//! The status-line relay for Native-view Claude tabs. Claude Code runs a `statusLine` command
//! every few seconds with the session's details as JSON on stdin (model, effort, version, cost,
//! lines changed, context window). Native tabs start with `--settings` that make that command
//! `throbac --statusline`: this mode saves the JSON where the app reads it (its footer and the
//! sidebar's context), then runs the user's own `statusLine` command (ccstatusline, say) with the
//! same input and prints what it prints, so Claude's screen shows the user's line as before.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde_json::{Value, json};
use termcode_chat::settings::NativeLine;

/// The argument that starts the relay instead of the app.
pub const FLAG: &str = "--statusline";
/// The argument that starts the hook mode: Claude's hooks report a Native tab's turn.
pub const HOOK_FLAG: &str = "--hook";
/// Set in a Native tab's Claude (and so in its hooks): the tab's id. It names the tab even
/// after `/clear` or `/resume` change the session id.
pub const TAB_ENV: &str = "TERMCODE_TAB";
/// Claude's hook events the app hears from Native tabs: a prompt sent, Claude asking for
/// something (a permission, a question), a turn's end (done, or failed), and a session starting
/// (each start, and `/clear` or `/resume` moving Claude to another session: the tab follows).
const HOOK_EVENTS: [&str; 5] = ["UserPromptSubmit", "Notification", "Stop", "StopFailure", "SessionStart"];
/// The most JSON read from Claude.
const MAX_IN: u64 = 1 << 20;
/// How long the user's command may take before its output is given up on.
const USER_WAIT: Duration = Duration::from_secs(5);

/// Where the relay leaves each session's latest JSON: `<data>/throbac/status/<session>.json`.
pub fn dir() -> Option<PathBuf> {
    Some(crate::log::dir()?.join("status"))
}

/// The `--settings` file for a Native tab's Claude (`<status dir>/claude-settings.json`, written
/// now): a file rather than inline JSON, whose quotes npm's `claude.cmd` would pass through
/// cmd.exe. None when it can't be written (the tab then starts without the relay).
pub fn settings_file(exe: &Path, claude_config: &Path) -> Option<PathBuf> {
    let dir = dir()?;
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join("claude-settings.json");
    std::fs::write(&path, settings(exe, claude_config)).ok()?;
    Some(path)
}

/// The settings that make the relay Claude's status line, with the user's own padding and
/// refresh interval. Claude outside throbac is untouched.
fn settings(exe: &Path, claude_config: &Path) -> String {
    let user = user_status_line(claude_config);
    // Forward slashes and quotes: Claude runs the command through a shell (bash on Windows too).
    let exe = exe.to_string_lossy().replace('\\', "/");
    // Without the user's own: no padding, and a refresh every 10 s (time-based widgets).
    let mut line = json!({"type": "command", "command": format!("\"{exe}\" {FLAG}"), "padding": 0, "refreshInterval": 10});
    for key in ["padding", "refreshInterval"] {
        if let Some(v) = user.as_ref().and_then(|u| u.get(key)) {
            line[key] = v.clone();
        }
    }
    // Hooks: Claude's own, from its other settings, still run; these are added to them.
    let hook = json!([{ "hooks": [{ "type": "command", "command": format!("\"{exe}\" {HOOK_FLAG}"), "timeout": 10 }] }]);
    let hooks: serde_json::Map<String, Value> = HOOK_EVENTS.iter().map(|e| ((*e).to_owned(), hook.clone())).collect();
    json!({ "statusLine": line, "hooks": hooks }).to_string()
}

/// The user's `statusLine` from Claude's user settings, if it is a command (and not this relay).
fn user_status_line(claude_config: &Path) -> Option<Value> {
    let text = std::fs::read_to_string(claude_config.join("settings.json")).ok()?;
    let v: Value = serde_json::from_str(&text).ok()?;
    let line = v.get("statusLine")?.clone();
    let cmd = line.get("command")?.as_str()?;
    (line.get("type").and_then(Value::as_str) == Some("command") && !cmd.contains(FLAG)).then_some(line)
}

/// The relay: never returns. Saves Claude's JSON (by its session id), then hands the same input
/// to the status line Settings picked (ccstatusline with throbac's layout, the user's own
/// `statusLine`, or none) and prints its output. Errors are silent: a status line must never
/// break Claude's screen.
pub fn run(claude_config: &Path) -> ! {
    let mut input = Vec::new();
    let _ = std::io::stdin().take(MAX_IN).read_to_end(&mut input);
    if let Some(session) =
        serde_json::from_slice::<Value>(&input).ok().as_ref().and_then(|v| v["session_id"].as_str()).filter(|s| safe_id(s))
    {
        save(session, &input);
    }
    let choice = termcode_chat::settings::default_path()
        .and_then(|p| termcode_chat::settings::Settings::load(&p).ok())
        .map(|(s, _)| s.native_line)
        .unwrap_or_default();
    let cmd = match choice {
        NativeLine::Ccstatusline => layout_file().zip(ccstatusline()).map(|(layout, mut argv)| {
            argv.extend(["--config".to_owned(), layout.to_string_lossy().into_owned()]);
            shell_line(&argv)
        }),
        NativeLine::Claude => user_status_line(claude_config).and_then(|l| l["command"].as_str().map(str::to_owned)),
        NativeLine::Off => None,
    };
    let code = cmd.and_then(|cmd| run_user(&cmd, &input)).unwrap_or(0);
    std::process::exit(code);
}

/// The hook mode: never returns, prints nothing. Leaves the event for the app as
/// `<status dir>/hooks/<tab>-<time>.json` (only for Claude started in a throbac tab).
pub fn hook() -> ! {
    let mut input = Vec::new();
    let _ = std::io::stdin().take(MAX_IN).read_to_end(&mut input);
    let tab = std::env::var(TAB_ENV).ok().and_then(|t| t.parse::<u64>().ok());
    if let (Some(tab), Ok(v)) = (tab, serde_json::from_slice::<Value>(&input)) {
        let s = |k: &str| v[k].as_str().unwrap_or_default().to_owned();
        let event = Hook {
            tab,
            event: s("hook_event_name"),
            kind: if s("hook_event_name") == "StopFailure" { s("error") } else { s("notification_type") },
            message: s("message"),
            reply: v["last_assistant_message"].as_str().map(str::to_owned),
            session: v["session_id"].as_str().filter(|s| !s.is_empty()).map(str::to_owned),
        };
        if let Some(dir) = dir().map(|d| d.join("hooks"))
            && std::fs::create_dir_all(&dir).is_ok()
        {
            let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
            let name = format!("{tab}-{at:024}-{}", std::process::id());
            let tmp = dir.join(format!(".{name}.tmp"));
            if std::fs::write(&tmp, event.to_json()).is_ok() && std::fs::rename(&tmp, dir.join(format!("{name}.json"))).is_err() {
                let _ = std::fs::remove_file(&tmp);
            }
        }
    }
    std::process::exit(0);
}

/// One hook event from a Native tab's Claude.
#[derive(Debug, Clone, PartialEq)]
pub struct Hook {
    pub tab: u64,
    /// `SessionStart`, `UserPromptSubmit`, `Notification`, `Stop` or `StopFailure`.
    pub event: String,
    /// A Notification's type (`permission_prompt`, `idle_prompt`, `elicitation_dialog`, ...), or
    /// a StopFailure's error (`rate_limit`, `server_error`, ...).
    pub kind: String,
    /// A Notification's text ("Claude needs your permission to use Bash").
    pub message: String,
    /// A Stop's reply.
    pub reply: Option<String>,
    /// The session Claude is in now (every hook's input has it): after `/clear` or `/resume`, a
    /// new one.
    pub session: Option<String>,
}

/// What a hook event asks of the app.
#[derive(Debug, Clone, PartialEq)]
pub enum Turn {
    /// A prompt went in: anything Claude was waiting on is answered.
    Started,
    /// Claude waits on the user: a permission (true) or a question (false), and its text.
    NeedsYou(bool, String),
    /// The turn ended, with the reply.
    Done(Option<String>),
    /// The usage limit stopped the turn, with Claude Code's line ("You've hit your limit · resets 5pm").
    Limit(Option<String>),
    /// Nothing to show (Claude idle a while, a login, ...).
    Nothing,
}

impl Hook {
    fn to_json(&self) -> String {
        json!({"tab": self.tab, "event": self.event, "kind": self.kind, "message": self.message, "reply": self.reply, "session": self.session}).to_string()
    }

    fn parse(text: &str) -> Option<Hook> {
        let v: Value = serde_json::from_str(text).ok()?;
        let s = |k: &str| v[k].as_str().unwrap_or_default().to_owned();
        Some(Hook {
            tab: v["tab"].as_u64()?,
            event: s("event"),
            kind: s("kind"),
            message: s("message"),
            reply: v["reply"].as_str().map(str::to_owned),
            session: v["session"].as_str().map(str::to_owned),
        })
    }

    pub fn turn(&self) -> Turn {
        match (self.event.as_str(), self.kind.as_str()) {
            ("UserPromptSubmit", _) => Turn::Started,
            ("StopFailure", "rate_limit") => Turn::Limit(self.reply.clone()),
            ("Stop" | "StopFailure", _) => Turn::Done(self.reply.clone()),
            ("Notification", "permission_prompt" | "worker_permission_prompt") => Turn::NeedsYou(true, self.message.clone()),
            ("Notification", "elicitation_dialog" | "elicitation_url_dialog" | "agent_needs_input") => {
                Turn::NeedsYou(false, self.message.clone())
            }
            _ => Turn::Nothing,
        }
    }
}

/// The hook events left since the last call, oldest first; each is read once (its file goes).
pub fn take_hooks() -> Vec<Hook> {
    let Some(dir) = dir().map(|d| d.join("hooks")) else { return Vec::new() };
    let Ok(entries) = std::fs::read_dir(&dir) else { return Vec::new() };
    let mut files: Vec<(String, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            (name.ends_with(".json") && !name.starts_with('.')).then(|| (name, e.path()))
        })
        .collect();
    // `<tab>-<time>-<pid>`: oldest first within a tab, which is the order that matters.
    files.sort_by(|a, b| a.0.split('-').nth(1).cmp(&b.0.split('-').nth(1)));
    files
        .into_iter()
        .filter_map(|(_, path)| {
            let text = std::fs::read_to_string(&path).ok();
            let _ = std::fs::remove_file(&path);
            Hook::parse(&text?)
        })
        .collect()
}

/// The ccstatusline version throbac was set up with (its layout's format), for `npx`.
pub const CCSTATUSLINE_VERSION: &str = "2.2.34";
/// throbac's default ccstatusline layout.
const DEFAULT_LAYOUT: &str = include_str!("../../../../launcher/ccstatusline.json");

/// throbac's own ccstatusline layout (`<config>/throbac/ccstatusline.json`), written from the
/// default when missing. The user's `~/.config/ccstatusline` is never read or changed.
pub fn layout_file() -> Option<PathBuf> {
    let dir = termcode_core::platform::config_home()?.join("throbac");
    let path = dir.join("ccstatusline.json");
    if !path.exists() {
        std::fs::create_dir_all(&dir).ok()?;
        std::fs::write(&path, DEFAULT_LAYOUT).ok()?;
    }
    Some(path)
}

/// Puts throbac's default layout back; the replaced one is kept as `ccstatusline.json.bak`.
pub fn reset_layout() -> std::io::Result<PathBuf> {
    let path = layout_file().ok_or_else(|| std::io::Error::other("no config folder"))?;
    // No backup, no reset: the user's layout is never lost.
    std::fs::copy(&path, path.with_extension("json.bak"))?;
    std::fs::write(&path, DEFAULT_LAYOUT)?;
    Ok(path)
}

/// How to run ccstatusline here: installed (on PATH), else through `npx` (Node's; downloads it
/// once into npm's cache). None without either: Node.js isn't installed.
pub fn ccstatusline() -> Option<Vec<String>> {
    if on_path("ccstatusline") {
        return Some(vec!["ccstatusline".to_owned()]);
    }
    on_path("npx").then(|| ["npx", "-y"].map(str::to_owned).into_iter().chain([format!("ccstatusline@{CCSTATUSLINE_VERSION}")]).collect())
}

/// `ccstatusline`, looked up once per run of the app (Settings draws it every frame).
pub fn ccstatusline_cached() -> Option<&'static [String]> {
    static FOUND: std::sync::OnceLock<Option<Vec<String>>> = std::sync::OnceLock::new();
    FOUND.get_or_init(ccstatusline).as_deref()
}

/// `name` is a program on PATH (on Windows with any of PATHEXT's endings, e.g. npm's `.cmd`).
fn on_path(name: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else { return false };
    let exts: Vec<String> = if cfg!(windows) {
        std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into()).split(';').map(str::to_owned).collect()
    } else {
        vec![String::new()]
    };
    std::env::split_paths(&path).any(|d| exts.iter().any(|e| d.join(format!("{name}{e}")).is_file()))
}

/// `argv` as one shell command line: words with spaces or quotes quoted (cmd.exe's double
/// quotes on Windows, sh's single quotes elsewhere).
fn shell_line(argv: &[String]) -> String {
    let quote = |a: &String| {
        if !a.is_empty() && !a.chars().any(|c| c.is_whitespace() || "\"'&|<>^%$`\\;()".contains(c) && !(cfg!(windows) && c == '\\')) {
            return a.clone();
        }
        if cfg!(windows) { format!("\"{}\"", a.replace('"', "")) } else { format!("'{}'", a.replace('\'', "'\\''")) }
    };
    argv.iter().map(quote).collect::<Vec<_>>().join(" ")
}

/// A session id is a uuid: letters, digits and dashes only (it becomes a file name).
fn safe_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// Writes the JSON under a temporary name, then renames it into place, so the app never reads
/// half a file.
fn save(session: &str, input: &[u8]) {
    let Some(dir) = dir() else { return };
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let tmp = dir.join(format!(".{session}.{}.tmp", std::process::id()));
    if std::fs::write(&tmp, input).is_ok() && std::fs::rename(&tmp, dir.join(format!("{session}.json"))).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

/// Runs `cmd` through the shell (cmd.exe on Windows, sh elsewhere) with `input` on stdin, copying
/// its stdout to ours. Its exit code, or None when it couldn't start or took too long.
fn run_user(cmd: &str, input: &[u8]) -> Option<i32> {
    #[cfg(windows)]
    let mut c = {
        use std::os::windows::process::CommandExt;
        let mut c = std::process::Command::new(std::env::var_os("ComSpec").unwrap_or_else(|| "cmd.exe".into()));
        // The command line as the user wrote it (cmd.exe's own quoting), not re-quoted by Rust.
        c.raw_arg("/d /s /c \"").raw_arg(cmd).raw_arg("\"");
        c
    };
    #[cfg(not(windows))]
    let mut c = {
        let mut c = std::process::Command::new("sh");
        c.arg("-c").arg(cmd);
        c
    };
    let mut child =
        termcode_core::platform::background(&mut c).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    let mut stdin = child.stdin.take()?;
    let input = input.to_vec();
    std::thread::spawn(move || {
        let _ = stdin.write_all(&input);
    });
    let mut stdout = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut out = Vec::new();
        let _ = stdout.read_to_end(&mut out);
        let _ = tx.send(out);
    });
    let Ok(out) = rx.recv_timeout(USER_WAIT) else {
        let _ = termcode_core::procs::kill(&mut child);
        return None;
    };
    let _ = std::io::stdout().write_all(&out);
    let _ = std::io::stdout().flush();
    child.wait().ok()?.code()
}

/// What a Native tab's latest status says, for the footer and the sidebar.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Status {
    pub model: Option<String>,
    pub effort: Option<String>,
    pub version: Option<String>,
    pub cost: Option<f64>,
    pub lines: (usize, usize),
    /// Context tokens in use and the window's size.
    pub ctx: Option<(u64, u64)>,
    /// The usage limits Claude Code puts in its status line, when it knows them.
    pub limits: Option<termcode_chat::usage::Usage>,
}

impl Status {
    /// Reads Claude's status-line JSON; missing fields stay None.
    pub fn parse(v: &Value) -> Status {
        let cost = &v["cost"];
        let window = &v["context_window"];
        let size = window["context_window_size"].as_u64();
        // Tokens in the last request (what the window holds now); else the percentage Claude gives.
        let usage = &window["current_usage"];
        let in_use = ["input_tokens", "cache_creation_input_tokens", "cache_read_input_tokens"]
            .iter()
            .map(|k| usage[*k].as_u64())
            .collect::<Option<Vec<_>>>()
            .map(|v| v.iter().sum::<u64>());
        let used = in_use.or_else(|| Some((window["used_percentage"].as_f64()? * size? as f64 / 100.0) as u64));
        Status {
            model: v["model"]["id"].as_str().map(str::to_owned),
            effort: v["effort"]["level"].as_str().map(str::to_owned),
            version: v["version"].as_str().map(str::to_owned),
            cost: cost["total_cost_usd"].as_f64(),
            lines: (cost["total_lines_added"].as_u64().unwrap_or(0) as usize, cost["total_lines_removed"].as_u64().unwrap_or(0) as usize),
            ctx: used.zip(size),
            limits: termcode_chat::usage::Usage::from_status_line(v),
        }
    }

    /// The saved status of `session`, with the file's modification time (to skip re-reading).
    pub fn load(session: &str) -> Option<(std::time::SystemTime, Status)> {
        let path = dir()?.join(format!("{session}.json"));
        let at = std::fs::metadata(&path).ok()?.modified().ok()?;
        let v: Value = serde_json::from_slice(&std::fs::read(&path).ok()?).ok()?;
        Some((at, Status::parse(&v)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The shape Claude Code 2.1.332 sends (captured from a Native Claude, no message sent).
    #[test]
    fn parses_claudes_status_json() {
        let v: Value = serde_json::from_str(
            r#"{"session_id":"a117f996-f297-4fcf-969e-5fea5e37787d","effort":{"level":"xhigh"},
            "model":{"id":"claude-opus-5-5","display_name":"Opus 5.5"},"version":"2.1.332",
            "cost":{"total_cost_usd":0.42,"total_lines_added":12,"total_lines_removed":3},
            "context_window":{"context_window_size":1000000,"current_usage":{"input_tokens":10,
            "cache_creation_input_tokens":2000,"cache_read_input_tokens":48000,"output_tokens":5},
            "used_percentage":5}}"#,
        )
        .unwrap();
        let s = Status::parse(&v);
        assert_eq!(
            (s.model.as_deref(), s.effort.as_deref(), s.version.as_deref()),
            (Some("claude-opus-5-5"), Some("xhigh"), Some("2.1.332"))
        );
        assert_eq!((s.cost, s.lines, s.ctx), (Some(0.42), (12, 3), Some((50_010, 1_000_000))));
        // Before the first message: no usage yet, so no context figure.
        let fresh: Value =
            serde_json::from_str(r#"{"context_window":{"context_window_size":1000000,"current_usage":null,"used_percentage":null}}"#)
                .unwrap();
        assert_eq!(Status::parse(&fresh).ctx, None);
        // Only a percentage: tokens from it.
        let pct: Value = serde_json::from_str(r#"{"context_window":{"context_window_size":200000,"used_percentage":25}}"#).unwrap();
        assert_eq!(Status::parse(&pct).ctx, Some((50_000, 200_000)));
    }

    #[test]
    fn settings_keep_the_users_line_options() {
        let tmp = std::env::temp_dir().join(format!("throbac-relay-test-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        std::fs::write(
            tmp.join("settings.json"),
            r#"{"statusLine":{"type":"command","command":"ccstatusline","padding":0,"refreshInterval":10}}"#,
        )
        .unwrap();
        let s: Value = serde_json::from_str(&settings(Path::new(r"C:\Program Files\throbac\throbac.exe"), &tmp)).unwrap();
        assert_eq!(s["statusLine"]["command"], "\"C:/Program Files/throbac/throbac.exe\" --statusline");
        assert_eq!((s["statusLine"]["padding"].as_i64(), s["statusLine"]["refreshInterval"].as_i64()), (Some(0), Some(10)));
        assert_eq!(user_status_line(&tmp).unwrap()["command"], "ccstatusline");
        // Never relays to itself.
        std::fs::write(tmp.join("settings.json"), r#"{"statusLine":{"type":"command","command":"throbac --statusline"}}"#).unwrap();
        assert!(user_status_line(&tmp).is_none());
        assert!(safe_id("a117f996-f297") && !safe_id("../x") && !safe_id(""));
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn settings_add_the_hooks() {
        let s: Value = serde_json::from_str(&settings(Path::new(r"C:\throbac\throbac.exe"), Path::new("/nonexistent"))).unwrap();
        for e in HOOK_EVENTS {
            assert_eq!(s["hooks"][e][0]["hooks"][0]["command"], "\"C:/throbac/throbac.exe\" --hook", "{e}");
            assert_eq!(s["hooks"][e][0]["hooks"][0]["type"], "command");
        }
    }

    /// Hook input as Claude Code 2.1.332 declares it (Notification: message, title,
    /// notification_type; Stop: last_assistant_message), through the file and back.
    #[test]
    fn hook_events() {
        let h = |event: &str, kind: &str| Hook {
            tab: 7,
            event: event.into(),
            kind: kind.into(),
            message: "Claude needs your permission to use Bash".into(),
            reply: Some("Done.".into()),
            session: Some("2cf63b85".into()),
        };
        let perm = h("Notification", "permission_prompt");
        assert_eq!(Hook::parse(&perm.to_json()), Some(perm.clone()));
        assert_eq!(perm.turn(), Turn::NeedsYou(true, "Claude needs your permission to use Bash".into()));
        assert!(matches!(h("Notification", "elicitation_dialog").turn(), Turn::NeedsYou(false, _)));
        // A session starting (or /clear) carries the new id through the file; nothing to show.
        let start = h("SessionStart", "");
        assert_eq!(Hook::parse(&start.to_json()).and_then(|h| h.session).as_deref(), Some("2cf63b85"));
        assert_eq!(start.turn(), Turn::Nothing);
        assert_eq!(h("Notification", "idle_prompt").turn(), Turn::Nothing);
        assert_eq!(h("Notification", "auth_success").turn(), Turn::Nothing);
        assert_eq!(h("UserPromptSubmit", "").turn(), Turn::Started);
        assert_eq!(h("Stop", "").turn(), Turn::Done(Some("Done.".into())));
        assert_eq!(h("StopFailure", "").turn(), Turn::Done(Some("Done.".into())));
        assert_eq!(h("StopFailure", "server_error").turn(), Turn::Done(Some("Done.".into())));
        assert_eq!(h("StopFailure", "rate_limit").turn(), Turn::Limit(Some("Done.".into())));
        assert_eq!(Hook::parse(r#"{"event":"Stop"}"#), None, "no tab");
    }
}
