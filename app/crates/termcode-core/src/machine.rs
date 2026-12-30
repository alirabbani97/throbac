//! Claude in machine mode under a chat tab: the process, a reader thread that parses its stdout,
//! the lines throbac writes, and the conversation they fold into. Our own lines are parsed back
//! and applied too, so the conversation shows what we sent (prompts, allow/deny).

use std::io::{self, BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::claude::{self, Event, ParseError, Reader};
use crate::conversation::Conversation;
use crate::workspace::Launch;

/// The flags that put Claude Code in machine mode (stream-json in and out).
pub const FLAGS: [&str; 9] = [
    "-p",
    "--input-format",
    "stream-json",
    "--output-format",
    "stream-json",
    "--verbose",
    "--include-partial-messages",
    "--permission-prompt-tool",
    "stdio",
];

/// What the reader thread reports.
#[derive(Debug, Clone)]
pub enum Output {
    Line(Result<Event, ParseError>),
    /// A control request throbac could not read (its id): it gets denied, never allowed.
    Unreadable(String),
    /// stdout closed and the process ended (exit code, None if killed by a signal).
    Exited(Option<i32>),
}

/// Keep the last this-many bytes of stderr, for error toasts.
const STDERR_KEEP: usize = 8 * 1024;

pub struct Chat {
    pub conv: Conversation,
    /// Set when this Chat is dropped: its reader goes quiet, so a late `Exited` from a replaced
    /// Claude (a woken tab's old one) can't land on the tab's new Chat.
    muted: Arc<AtomicBool>,
    /// Shared with the reader thread, which reaps it after stdout closes.
    child: Arc<Mutex<Child>>,
    stdin: Option<ChildStdin>,
    stderr: Arc<Mutex<Vec<u8>>>,
    reader: Reader,
    next_request: u64,
    /// Request id of our `initialize`; cleared when Claude answers it.
    init: Option<String>,
    /// The process ended (its exit code).
    pub exited: Option<Option<i32>>,
    /// The models Claude offers, from its `initialize` answer.
    pub models: Vec<Model>,
    /// The effort Claude runs at (`get_settings`' applied.effort); None until it says.
    pub effort: Option<String>,
    /// Our control requests waiting for Claude's answer.
    asks: std::collections::HashMap<String, Ask>,
    /// Claude refused one of our requests: what to tell the user. The UI shows and clears these.
    pub errors: Vec<String>,
    /// Claude Code's version, from `initialize`.
    pub version: Option<String>,
    /// The whole `initialize` answer (its `commands` feed the input's `/` menu).
    pub init_response: Option<Value>,
    /// The last `get_context_usage` and `get_usage` answers, asked for after the handshake and
    /// after every turn.
    pub context: Option<Value>,
    pub usage: Option<Value>,
    /// When the usage answer arrived (Unix seconds), for the sidebar's "at 13:45".
    pub usage_at: Option<i64>,
    /// `rewind_files` answers not yet taken by the UI.
    pub rewinds: Vec<RewindAnswer>,
    /// Lines that didn't parse (a field throbac needs went missing): the update guard's signal.
    pub unreadable: usize,
}

/// Claude's answer to `rewind_files` for user message `uuid`.
#[derive(Debug, Clone, PartialEq)]
pub struct RewindAnswer {
    pub uuid: String,
    pub dry_run: bool,
    pub result: Result<claude::Rewound, String>,
}

/// A control request of ours. The new value applies only once Claude answers success.
enum Ask {
    Mode(String),
    Model(String),
    Effort(String),
    /// After a model or effort change too: the effort it should now be, if one was asked for.
    Settings(Option<String>),
    Context,
    Usage,
    Rewind {
        uuid: String,
        dry_run: bool,
    },
}

/// One entry of `initialize`'s model list.
#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    /// What `set_model` takes ("default", "haiku", ...).
    pub value: String,
    /// The full id it runs as ("claude-haiku-5-5"); `value` when not given.
    pub id: String,
    /// "Default (recommended)", "Haiku 5.5".
    pub name: String,
    pub description: String,
    /// low … max; empty when the model has no effort setting.
    pub efforts: Vec<String>,
    pub auto_mode: bool,
}

/// The `models` list of an `initialize` answer; entries without a `value` are skipped.
pub fn models(init: &serde_json::Value) -> Vec<Model> {
    let s = |m: &serde_json::Value, k: &str| m.get(k).and_then(|v| v.as_str()).unwrap_or_default().to_owned();
    let list = init.get("models").and_then(|v| v.as_array()).map(Vec::as_slice).unwrap_or_default();
    list.iter()
        .filter_map(|m| {
            let value = m.get("value")?.as_str()?.to_owned();
            let id = Some(s(m, "resolvedModel")).filter(|v| !v.is_empty()).unwrap_or_else(|| value.clone());
            let efforts = if m.get("supportsEffort").and_then(|v| v.as_bool()).unwrap_or(false) {
                m.get("supportedEffortLevels")
                    .and_then(|v| v.as_array())
                    .map(|a| a.iter().filter_map(|e| e.as_str().map(str::to_owned)).collect())
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            let auto_mode = m.get("supportsAutoMode").and_then(|v| v.as_bool()).unwrap_or(false);
            Some(Model { name: s(m, "displayName"), description: s(m, "description"), value, id, efforts, auto_mode })
        })
        .collect()
}

impl Chat {
    /// Starts `launch` (claude plus `--session-id`/`--resume`, in its cwd) in machine mode and
    /// sends `initialize`. `notify` runs on the reader thread for each line, then once on exit.
    pub fn start(launch: &Launch, notify: impl Fn(Output) + Send + 'static) -> io::Result<Chat> {
        let program = launch.program.as_deref().unwrap_or("claude");
        // On Windows: `claude` found the way a shell finds it, and no console window.
        let mut cmd = crate::platform::command(program);
        cmd.args(FLAGS).args(&launch.args).current_dir(&launch.cwd);
        cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        crate::scrub_env(&mut cmd);
        // After the scrub (it drops every CLAUDE* name in a nested run): file checkpoints, so
        // rewind can put files back (`rewind_files`).
        cmd.env("CLAUDE_CODE_ENABLE_SDK_FILE_CHECKPOINTING", "true");
        cmd.envs(launch.env.iter().map(|(k, v)| (k, v)));
        let mut child = cmd.spawn()?;
        let muted = Arc::new(AtomicBool::new(false));
        let quiet = muted.clone();
        let notify = move |o| {
            if !quiet.load(Ordering::Relaxed) {
                notify(o);
            }
        };
        let stdout = child.stdout.take().expect("piped stdout");
        let mut err = child.stderr.take().expect("piped stderr");
        let stderr = Arc::new(Mutex::new(Vec::new()));
        let tail = stderr.clone();
        // Builder, not thread::spawn: out of memory, a thread that can't start is an error to
        // show, not a panic that takes the app down.
        std::thread::Builder::new().name("claude-stderr".into()).spawn(move || {
            let mut buf = [0u8; 4096];
            while let Ok(n @ 1..) = err.read(&mut buf) {
                let mut t = tail.lock().unwrap();
                t.extend_from_slice(&buf[..n]);
                let over = t.len().saturating_sub(STDERR_KEEP);
                t.drain(..over);
            }
        })?;
        let stdin = child.stdin.take();
        let child = Arc::new(Mutex::new(child));
        let reaper = child.clone();
        std::thread::Builder::new().name("claude-reader".into()).spawn(move || {
            let mut reader = Reader::default();
            let mut stdout = BufReader::new(stdout);
            let mut bytes = Vec::new();
            // Bytes, not `lines()`: one invalid UTF-8 byte must not stop the draining (Claude would
            // then block on a full pipe).
            while matches!(stdout.read_until(b'\n', &mut bytes), Ok(1..)) {
                let line = String::from_utf8_lossy(&bytes).trim_end_matches(['\n', '\r']).to_owned();
                bytes.clear();
                match reader.parse(&line) {
                    Ok(Some(ev)) => notify(Output::Line(Ok(ev))),
                    Ok(None) => {}
                    Err(e) => {
                        let raw: Option<Value> = serde_json::from_str(&line).ok();
                        let id = raw.filter(|v| v["type"] == "control_request").and_then(|v| v["request_id"].as_str().map(str::to_owned));
                        notify(Output::Line(Err(e)));
                        if let Some(id) = id {
                            notify(Output::Unreadable(id));
                        }
                    }
                }
            }
            // stdout closed: the process is ending. Poll rather than wait, so shutdown can still
            // take the lock to kill it.
            let code = loop {
                match reaper.lock().unwrap().try_wait() {
                    Ok(Some(status)) => break status.code(),
                    Ok(None) => {}
                    Err(_) => break None,
                }
                std::thread::sleep(Duration::from_millis(10));
            };
            notify(Output::Exited(code));
        })?;
        let mut chat = Chat {
            conv: Conversation::default(),
            muted,
            stdin,
            child,
            stderr,
            reader: Reader::default(),
            next_request: 0,
            init: None,
            exited: None,
            models: Vec::new(),
            effort: None,
            asks: std::collections::HashMap::new(),
            errors: Vec::new(),
            version: None,
            init_response: None,
            context: None,
            usage: None,
            usage_at: None,
            rewinds: Vec::new(),
            unreadable: 0,
        };
        let id = chat.request_id();
        // If Claude already died (bad login, bad flag) this write fails; the reader then reports
        // Exited with stderr saying why, which beats "broken pipe".
        let _ = chat.send(&claude::initialize(&id));
        chat.init = Some(id);
        Ok(chat)
    }

    pub fn pid(&self) -> u32 {
        self.child.lock().unwrap().id()
    }

    /// Folds one reader-thread output into the conversation.
    pub fn apply(&mut self, out: Output) {
        match out {
            Output::Line(Ok(ev)) => {
                if let claude::Kind::ControlResponse(r) = &ev.kind {
                    if self.init.as_deref() == Some(r.request_id.as_str()) {
                        self.init = None;
                        self.models = r.response.as_ref().map(models).unwrap_or_default();
                        self.version =
                            r.response.as_ref().and_then(|v| v.get("claude_code_version")).and_then(Value::as_str).map(str::to_owned);
                        self.init_response = r.response.clone();
                        let _ = self.ask(Ask::Settings(None));
                        let _ = self.ask(Ask::Context);
                        let _ = self.ask(Ask::Usage);
                    } else if let Some(ask) = self.asks.remove(&r.request_id) {
                        self.answered(ask, r);
                    }
                }
                // A turn ended: the context grew.
                if matches!(ev.kind, claude::Kind::Result(_)) && self.ready() {
                    let _ = self.ask(Ask::Context);
                    let _ = self.ask(Ask::Usage);
                }
                self.conv.apply(&ev);
            }
            // A bad line is dropped and counted (the update guard reads the count).
            Output::Line(Err(_)) => self.unreadable += 1,
            Output::Unreadable(id) => {
                let _ = self.deny(&id, "throbac could not read this request, so it was denied.");
            }
            Output::Exited(code) => self.exited = Some(code),
        }
    }

    /// Claude answered our `initialize`.
    pub fn ready(&self) -> bool {
        self.init.is_none()
    }

    /// The tail of Claude's stderr.
    pub fn stderr(&self) -> String {
        String::from_utf8_lossy(&self.stderr.lock().unwrap()).into_owned()
    }

    fn request_id(&mut self) -> String {
        self.next_request += 1;
        format!("throbac-{}", self.next_request)
    }

    /// Writes one line to Claude and applies it to the conversation.
    fn send(&mut self, line: &str) -> io::Result<()> {
        let stdin = self.stdin.as_mut().ok_or_else(|| io::Error::from(io::ErrorKind::BrokenPipe))?;
        stdin.write_all(line.as_bytes())?;
        stdin.write_all(b"\n")?;
        stdin.flush()?;
        if let Ok(Some(ev)) = self.reader.parse(line) {
            self.conv.apply(&ev);
        }
        Ok(())
    }

    pub fn prompt(&mut self, text: &str) -> io::Result<()> {
        self.send(&claude::user_message(text, None))
    }

    /// A prompt with images as (media type, base64 data).
    pub fn prompt_images(&mut self, text: &str, images: &[(&str, &str)]) -> io::Result<()> {
        self.send(&claude::user_message_images(text, images))
    }

    /// Stops the running turn (Esc).
    pub fn interrupt(&mut self) -> io::Result<()> {
        let id = self.request_id();
        self.send(&claude::interrupt(&id))
    }

    /// Claude Code's Send now: the messages waiting for the turn's current step reach Claude at
    /// once (`interrupt_send_now_v1`). A Claude Code without it takes this as a plain interrupt,
    /// and the waiting messages still run after it.
    pub fn send_now(&mut self) -> io::Result<()> {
        let id = self.request_id();
        self.send(&claude::send_now(&id))
    }

    /// Stops a background task (`conversation::Task::id`).
    pub fn stop_task(&mut self, task_id: &str) -> io::Result<()> {
        let id = self.request_id();
        self.send(&claude::stop_task(&id, task_id))
    }

    pub fn allow(&mut self, request_id: &str, input: &Value) -> io::Result<()> {
        self.send(&claude::allow(request_id, input))
    }

    pub fn allow_always(&mut self, request_id: &str, input: &Value, permissions: &Value) -> io::Result<()> {
        self.send(&claude::allow_always(request_id, input, permissions))
    }

    /// default | acceptEdits | plan | auto. The footer changes when Claude accepts it.
    pub fn set_mode(&mut self, mode: &str) -> io::Result<()> {
        self.ask(Ask::Mode(mode.to_owned()))
    }

    /// A model `value` or id from `models`.
    pub fn set_model(&mut self, model: &str) -> io::Result<()> {
        self.ask(Ask::Model(model.to_owned()))
    }

    /// Asks Claude for fresh usage and context (the sidebar's ↻).
    pub fn refresh_usage(&mut self) -> io::Result<()> {
        self.ask(Ask::Context)?;
        self.ask(Ask::Usage)
    }

    /// A get_usage request is waiting for its answer.
    pub fn usage_pending(&self) -> bool {
        self.asks.values().any(|a| matches!(a, Ask::Usage))
    }

    /// Asks Claude to put files back to their state before user message `uuid` (`dry_run`: only
    /// what would change). The answer lands in `rewinds`.
    pub fn rewind_files(&mut self, uuid: &str, dry_run: bool) -> io::Result<()> {
        self.ask(Ask::Rewind { uuid: uuid.to_owned(), dry_run })
    }

    /// low … max.
    pub fn set_effort(&mut self, effort: &str) -> io::Result<()> {
        self.ask(Ask::Effort(effort.to_owned()))
    }

    fn ask(&mut self, ask: Ask) -> io::Result<()> {
        let id = self.request_id();
        let line = match &ask {
            Ask::Mode(m) => claude::set_permission_mode(&id, m),
            // The list's "default" entry means Claude's default model.
            Ask::Model(m) => claude::set_model(&id, Some(m.as_str()).filter(|m| *m != "default")),
            Ask::Effort(e) => claude::set_effort(&id, e),
            Ask::Settings(_) => claude::get_settings(&id),
            Ask::Context => claude::get_context_usage(&id),
            Ask::Usage => claude::get_usage(&id),
            Ask::Rewind { uuid, dry_run } => claude::rewind_files(&id, uuid, *dry_run),
        };
        self.send(&line)?;
        self.asks.insert(id, ask);
        Ok(())
    }

    /// Claude answered one of our control requests.
    fn answered(&mut self, ask: Ask, r: &claude::ControlResponse) {
        // Success or not, the rewind's caller says what happened.
        if let Ask::Rewind { uuid, dry_run } = ask {
            self.rewinds.push(RewindAnswer { uuid, dry_run, result: claude::rewound(r) });
            return;
        }
        if !r.ok {
            let why = r.error.clone().unwrap_or_else(|| "Claude refused it.".to_owned());
            let what = match &ask {
                Ask::Mode(m) => format!("Could not switch to {m}"),
                Ask::Model(m) => format!("Could not switch to {m}"),
                Ask::Effort(e) => format!("Could not set effort {e}"),
                Ask::Settings(_) => "Could not read Claude's settings".to_owned(),
                // Extra figures (experimental upstream): without them the status line shows "–".
                Ask::Context | Ask::Usage | Ask::Rewind { .. } => return,
            };
            self.errors.push(format!("{what}: {why}"));
            return;
        }
        let _ = match ask {
            Ask::Mode(m) => {
                self.conv.permission_mode = Some(m);
                Ok(())
            }
            Ask::Model(_) => self.ask(Ask::Settings(None)),
            Ask::Effort(e) => self.ask(Ask::Settings(Some(e))),
            Ask::Context => {
                self.context = r.response.clone();
                Ok(())
            }
            Ask::Usage => {
                self.usage = r.response.clone();
                self.usage_at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok().map(|d| d.as_secs() as i64);
                Ok(())
            }
            Ask::Rewind { .. } => Ok(()),
            Ask::Settings(want) => {
                let applied = r.response.as_ref().and_then(|v| v.get("applied"));
                let get = |k: &str| applied.and_then(|a| a.get(k)).and_then(Value::as_str).filter(|v| !v.is_empty()).map(str::to_owned);
                if let Some(m) = get("model") {
                    self.conv.model = Some(m);
                }
                self.effort = get("effort");
                if let Some(want) = want.filter(|w| self.effort.as_ref() != Some(w)) {
                    self.errors.push(format!("Effort {want} did not take effect."));
                }
                Ok(())
            }
        };
    }

    pub fn deny(&mut self, request_id: &str, message: &str) -> io::Result<()> {
        self.send(&claude::deny(request_id, message))
    }

    /// Closes stdin: Claude finishes and exits; the reader then reports `Exited`. Doesn't wait.
    pub fn close(&mut self) {
        self.stdin = None;
    }

    /// Kills the process (after `close` timed out); the reader reports `Exited`.
    pub fn kill(&mut self) {
        let _ = crate::procs::kill(&mut self.child.lock().unwrap());
    }

    /// Closes stdin so Claude ends on its own; kills it if it is still running after `grace`.
    /// Blocks until it has ended.
    pub fn shutdown(&mut self, grace: Duration) {
        self.stdin = None;
        reap(&self.child, grace);
    }
}

/// Dropping a tab must not stall the UI: the grace period runs on a thread.
impl Drop for Chat {
    fn drop(&mut self) {
        self.muted.store(true, Ordering::Relaxed);
        self.stdin = None;
        let child = self.child.clone();
        // Builder: out of memory a thread may not start, and a panic in drop aborts the app.
        // Then it is killed at once instead of after the grace period.
        let left = child.clone();
        if std::thread::Builder::new().name("claude-reap".into()).spawn(move || reap(&child, Duration::from_millis(1500))).is_err() {
            let _ = crate::procs::kill(&mut left.lock().unwrap());
        }
    }
}

fn reap(child: &Mutex<Child>, grace: Duration) {
    let until = Instant::now() + grace;
    loop {
        let mut child = child.lock().unwrap();
        if !matches!(child.try_wait(), Ok(None)) {
            return;
        }
        if Instant::now() >= until {
            let _ = crate::procs::kill(&mut child);
            let _ = child.wait();
            return;
        }
        drop(child);
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use std::sync::mpsc;

    use super::*;

    /// Claude Code from npm is a `claude.cmd`: killing it must end what it runs too, or its exit is
    /// never reported and the tab stays "restarting".
    #[test]
    fn killing_a_cmd_ends_what_it_runs() {
        let dir = std::env::temp_dir().join(format!("throbac-kill-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let claude = dir.join("fake.cmd");
        std::fs::write(&claude, "@ping -n 60 127.0.0.1\r\n").unwrap();
        let launch = Launch { program: Some(claude.display().to_string()), args: vec![], cwd: dir.clone(), ..Default::default() };
        let (tx, rx) = mpsc::channel();
        let mut chat = Chat::start(&launch, move |o| drop(tx.send(o))).unwrap();
        // ping's first line: it runs.
        assert!(matches!(rx.recv_timeout(Duration::from_secs(20)), Ok(Output::Line(_))));
        chat.kill();
        let until = Instant::now() + Duration::from_secs(10);
        while !matches!(rx.recv_timeout(until.saturating_duration_since(Instant::now())), Ok(Output::Exited(_))) {
            assert!(Instant::now() < until, "no exit report: ping still runs");
        }
        let _ = std::fs::remove_dir_all(dir);
    }
}

// The tests drive tests/fixtures/fake_claude.sh (and sh wrappers around it): Unix only.
#[cfg(all(test, unix))]
mod tests {
    use std::path::Path;
    use std::sync::mpsc;

    use super::*;
    use crate::conversation::{Item, RequestState, Status};

    fn fake(args: &[&str]) -> (Chat, mpsc::Receiver<Output>) {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let launch = Launch {
            program: Some(dir.join("tests/fixtures/fake_claude.sh").display().to_string()),
            args: args.iter().map(|a| a.to_string()).collect(),
            cwd: dir.join("src"),
            ..Default::default()
        };
        let (tx, rx) = mpsc::channel();
        let chat = Chat::start(&launch, move |o| {
            let _ = tx.send(o);
        })
        .unwrap();
        (chat, rx)
    }

    /// Applies outputs until `done` holds.
    fn until(chat: &mut Chat, rx: &mpsc::Receiver<Output>, done: impl Fn(&Chat) -> bool) {
        while !done(chat) {
            let o = rx.recv_timeout(Duration::from_secs(5)).unwrap_or_else(|_| panic!("fake claude went quiet: {}", chat.stderr()));
            chat.apply(o);
        }
    }

    #[test]
    fn replayed_session() {
        let (mut chat, rx) = fake(&["--session-id", "abc"]);
        until(&mut chat, &rx, Chat::ready);
        let haiku = chat.models.iter().find(|m| m.value == "haiku").expect("models from initialize");
        assert_eq!(
            (haiku.id.as_str(), haiku.name.as_str(), haiku.efforts.len(), haiku.auto_mode),
            ("claude-haiku-5-5", "Haiku 5.5", 5, true)
        );
        chat.prompt("Read note.txt").unwrap();
        assert!(matches!(&chat.conv.items[0], Item::User { text, .. } if text == "Read note.txt"), "our prompt shows at once");
        until(&mut chat, &rx, |c| c.conv.pending());
        assert_eq!(chat.conv.status, Status::Waiting);
        let id = chat
            .conv
            .items
            .iter()
            .find_map(|i| match i {
                Item::Request { request_id, state: RequestState::Pending, .. } => Some(request_id.clone()),
                _ => None,
            })
            .unwrap();
        chat.deny(&id, "No.").unwrap();
        assert!(chat.conv.items.iter().any(|i| matches!(i, Item::Request { state: RequestState::Denied, .. })), "our deny applies at once");
        until(&mut chat, &rx, |c| c.conv.status == Status::Idle);
        assert_eq!(chat.conv.session_id.as_deref(), Some("abc"), "the id it was started with");
        assert!(chat.conv.items.iter().any(|i| matches!(i, Item::Assistant { done: true, .. })));
        // /clear moves Claude to a new session id (checked against real Claude 2.1.326), and the
        // conversation starts empty.
        chat.prompt("/clear").unwrap();
        until(&mut chat, &rx, |c| c.conv.session_id.as_deref() != Some("abc"));
        assert_eq!(chat.conv.session_id.as_ref().map(String::len), Some(36));
        assert!(chat.conv.items.is_empty());
        chat.shutdown(Duration::from_secs(2));
        until(&mut chat, &rx, |c| c.exited.is_some());
        assert_eq!(chat.exited, Some(Some(0)), "closing stdin ends it cleanly");
        let err = chat.stderr();
        assert!(err.contains("args: -p --input-format stream-json --output-format stream-json --verbose --include-partial-messages --permission-prompt-tool stdio --session-id abc"), "{err}");
        assert!(err.contains("termcode-core/src\n"), "runs in the tab's cwd: {err}");
        assert!(err.contains(r#""behavior":"deny""#) && err.contains(r#""subtype":"initialize""#), "{err}");
    }

    #[test]
    fn settings_apply_once_claude_agrees() {
        let (mut chat, rx) = fake(&[]);
        until(&mut chat, &rx, |c| c.effort.is_some());
        assert_eq!(
            (chat.conv.model.as_deref(), chat.effort.as_deref()),
            (Some("claude-haiku-5-5"), Some("medium")),
            "read after initialize"
        );
        until(&mut chat, &rx, |c| c.context.is_some());
        assert_eq!(chat.context.as_ref().unwrap()["totalTokens"], 48200, "context usage asked for after initialize");
        assert_eq!(chat.version.as_deref(), Some("2.1.325"), "version from initialize");
        until(&mut chat, &rx, |c| c.usage.is_some());
        assert_eq!(chat.usage.as_ref().unwrap()["session"]["total_lines_added"], 12);
        chat.set_mode("plan").unwrap();
        assert_eq!(chat.conv.permission_mode, None, "not before Claude agrees");
        until(&mut chat, &rx, |c| c.conv.permission_mode.as_deref() == Some("plan"));
        chat.set_effort("high").unwrap();
        until(&mut chat, &rx, |c| c.effort.as_deref() == Some("high"));
        chat.set_model("claude-sonnet-5-5").unwrap();
        until(&mut chat, &rx, |c| c.conv.model.as_deref() == Some("claude-sonnet-5-5"));
        assert!(chat.errors.is_empty(), "{:?}", chat.errors);
        chat.shutdown(Duration::from_secs(2));

        // A refusal keeps the old value and says why.
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let tmp = dir.join(format!("../../target/test-tmp/refuse-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let wrapper = tmp.join("claude");
        let fake_sh = dir.join("tests/fixtures/fake_claude.sh");
        std::fs::write(&wrapper, format!("#!/bin/sh\nFAKE_CLAUDE_REFUSE=set_model exec '{}' \"$@\"\n", fake_sh.display())).unwrap();
        std::fs::set_permissions(&wrapper, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let launch = Launch { program: Some(wrapper.display().to_string()), args: vec![], cwd: dir.to_path_buf(), ..Default::default() };
        let (tx, rx) = mpsc::channel();
        let mut chat = Chat::start(&launch, move |o| drop(tx.send(o))).unwrap();
        until(&mut chat, &rx, |c| c.effort.is_some());
        chat.set_model("no-such-model").unwrap();
        until(&mut chat, &rx, |c| !c.errors.is_empty());
        assert_eq!(chat.errors, ["Could not switch to no-such-model: refused by the fake"]);
        assert_eq!(chat.conv.model.as_deref(), Some("claude-haiku-5-5"));
        chat.shutdown(Duration::from_secs(2));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// Claude chat tabs run with file checkpoints on, and rewind_files answers reach the UI.
    #[test]
    fn rewind_files_answers() {
        let (mut chat, rx) = fake(&[]);
        until(&mut chat, &rx, Chat::ready);
        chat.rewind_files("u-1", true).unwrap();
        until(&mut chat, &rx, |c| !c.rewinds.is_empty());
        let dry = chat.rewinds.remove(0);
        assert_eq!((dry.uuid.as_str(), dry.dry_run), ("u-1", true));
        let files = dry.result.unwrap();
        assert_eq!(
            (files.can_rewind, files.files.as_slice(), files.insertions, files.deletions),
            (true, &["/w/a.txt".to_owned()][..], 2, 1)
        );
        chat.rewind_files("u-1", false).unwrap();
        until(&mut chat, &rx, |c| !c.rewinds.is_empty());
        assert_eq!(chat.rewinds[0].result.as_ref().map(|r| (r.can_rewind, r.skipped)), Ok((true, 0)));
        assert!(chat.errors.is_empty(), "{:?}", chat.errors);
        chat.shutdown(Duration::from_secs(2));
        let err = chat.stderr();
        assert!(err.contains("checkpointing: true"), "{err}");
        assert!(err.contains(r#"{"dry_run":true,"subtype":"rewind_files","user_message_id":"u-1"}"#), "{err}");
    }

    #[test]
    fn unreadable_request_is_denied() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../target/test-tmp/machine-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let replay = dir.join("bad.jsonl");
        std::fs::write(
            &replay,
            concat!(
                r#"{"type":"control_response","response":{"subtype":"success","request_id":"req_init_1","response":{}}}"#,
                "\n",
                r#"{"type":"control_request","request_id":"bad1","request":{"subtype":"can_use_tool","input":{}}}"#,
                "\n",
            ),
        )
        .unwrap();
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        // The fake takes its replay from the environment; a wrapper script sets it for this test only.
        let wrapper = dir.join("claude");
        std::fs::write(
            &wrapper,
            format!("#!/bin/sh\nFAKE_CLAUDE_REPLAY='{}' exec '{}/fake_claude.sh' \"$@\"\n", replay.display(), fixtures.display()),
        )
        .unwrap();
        std::fs::set_permissions(&wrapper, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let launch = Launch { program: Some(wrapper.display().to_string()), args: vec![], cwd: dir.clone(), ..Default::default() };
        let (tx, rx) = mpsc::channel();
        let mut chat = Chat::start(&launch, move |o| drop(tx.send(o))).unwrap();
        until(&mut chat, &rx, Chat::ready);
        chat.prompt("go").unwrap();
        loop {
            let o = rx.recv_timeout(Duration::from_secs(5)).expect("no unreadable report");
            let done = matches!(o, Output::Unreadable(_));
            chat.apply(o);
            if done {
                break;
            }
        }
        chat.shutdown(Duration::from_secs(2));
        let err = chat.stderr();
        assert!(err.contains(r#""request_id":"bad1""#) && err.contains(r#""behavior":"deny""#), "{err}");
        assert!(!chat.conv.pending());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn missing_program_fails_to_start() {
        let launch = Launch { program: Some("/nonexistent/claude".into()), args: vec![], cwd: "/".into(), ..Default::default() };
        assert!(Chat::start(&launch, |_| {}).is_err());
    }

    /// A dropped Chat (a woken tab's old one) ends without a word: its late `Exited` would land on
    /// the tab's new Claude.
    #[test]
    fn a_dropped_chat_ends_quietly() {
        // The fake waits for a prompt that never comes; drop must not hang.
        let (chat, rx) = fake(&[]);
        let pid = chat.pid();
        let t = Instant::now();
        drop(chat);
        assert!(t.elapsed() < Duration::from_secs(3));
        // stdin closed: the fake exits on its own, and the reader thread (the channel's sender) with it.
        loop {
            match rx.recv_timeout(Duration::from_secs(3)) {
                Ok(o) => assert!(!matches!(o, Output::Exited(_)), "a dropped Chat reported its exit"),
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => panic!("still running"),
            }
        }
        assert!(!Path::new(&format!("/proc/{pid}")).exists(), "ended and reaped");
    }

    /// One invalid byte is one unreadable line, not the end of the reading.
    #[test]
    fn an_invalid_byte_does_not_stop_the_reading() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../target/test-tmp/machine-byte-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let claude = dir.join("claude");
        std::fs::write(&claude, "#!/bin/sh\nprintf '\\377\\nnope\\n'\ncat >/dev/null\n").unwrap();
        std::fs::set_permissions(&claude, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let launch = Launch { program: Some(claude.display().to_string()), args: vec![], cwd: dir.clone(), ..Default::default() };
        let (tx, rx) = mpsc::channel();
        let _chat = Chat::start(&launch, move |o| drop(tx.send(o))).unwrap();
        for line in ["the invalid byte", "the line after it"] {
            assert!(matches!(rx.recv_timeout(Duration::from_secs(5)), Ok(Output::Line(Err(_)))), "{line}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
