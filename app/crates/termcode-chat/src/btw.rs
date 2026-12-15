//! Side quests (formerly "By the way"): a side question asked on a throwaway fork of a tab's conversation (DESIGN §8,
//! `/btw <q>`). Runs `claude -p --resume <id> --fork-session --no-session-persistence` with the
//! question as the prompt, so the tab's own session is untouched, and folds its stream-json
//! output through core's Reader and Conversation as the answer grows.
//!
//! Verified with Claude Code 2.1.325: these flags are accepted together, and the stream holds only
//! the new turn (init, status, stream events, one assistant message, result), no replay.
use std::io::{self, BufRead, BufReader, Read};
use std::path::PathBuf;
use std::process::{Child, Stdio};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex};

use termcode_core::claude::{Event, Kind, Reader};
use termcode_core::conversation::{Conversation, Item};

/// What to ask, and where.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Ask {
    /// The tab's Claude session to fork.
    pub session_id: String,
    pub cwd: PathBuf,
    /// `None`: "Same as this tab" (Claude uses the session's model).
    pub model: Option<String>,
    /// `--effort` (low … max); `None`: the model's own.
    pub effort: Option<String>,
    pub question: String,
    /// The claude binary; `None` = `claude` on PATH. Tests pass a fake.
    pub program: Option<PathBuf>,
}

/// The flags after `claude`, before the question.
pub fn args(ask: &Ask) -> Vec<String> {
    let mut a: Vec<String> = [
        "-p",
        "--resume",
        &ask.session_id,
        "--fork-session",
        "--no-session-persistence",
        "--output-format",
        "stream-json",
        "--include-partial-messages",
        "--verbose",
    ]
    .map(str::to_owned)
    .to_vec();
    if let Some(m) = &ask.model {
        a.extend(["--model".into(), m.clone()]);
    }
    if let Some(e) = &ask.effort {
        a.extend(["--effort".into(), e.clone()]);
    }
    // A question starting with "-" would read as a flag.
    if ask.question.starts_with('-') {
        a.push("--".into());
    }
    a.push(ask.question.clone());
    a
}

#[derive(Debug, Clone, PartialEq)]
pub enum State {
    Running,
    Done,
    /// Claude reported an error, or exited without a result (with the reason / stderr tail).
    Failed(String),
    Cancelled,
}

enum Msg {
    Event(Event),
    Exited(Option<i32>),
}

/// A running (or finished) side question. Call `poll` when `notify` fires; dropping it kills
/// the process if it's still running.
pub struct Btw {
    pub conv: Conversation,
    state: State,
    rx: Receiver<Msg>,
    child: Arc<Mutex<Child>>,
    stderr: Arc<Mutex<Vec<u8>>>,
}

/// Keep this much of stderr for the error text.
const STDERR_KEEP: usize = 2048;

/// Starts the question. `notify` runs on a reader thread after each output line and on exit.
pub fn ask(q: &Ask, notify: impl Fn() + Send + 'static) -> io::Result<Btw> {
    // On Windows: `claude` found the way a shell finds it, and no console window.
    let mut cmd = termcode_core::platform::command(q.program.as_deref().unwrap_or("claude".as_ref()));
    cmd.args(args(q))
        .current_dir(&q.cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    termcode_core::scrub_env(&mut cmd);
    let mut child = cmd.spawn()?;
    let stdout = child.stdout.take().expect("piped stdout");
    let mut err = child.stderr.take().expect("piped stderr");
    let stderr = Arc::new(Mutex::new(Vec::new()));
    let tail = stderr.clone();
    // Signals stderr's EOF, so the exit reason is built only after its last line arrived.
    let (err_done, err_eof) = mpsc::channel::<()>();
    std::thread::spawn(move || {
        let mut buf = [0u8; 1024];
        while let Ok(n @ 1..) = err.read(&mut buf) {
            let mut t = tail.lock().unwrap();
            t.extend_from_slice(&buf[..n]);
            let over = t.len().saturating_sub(STDERR_KEEP);
            t.drain(..over);
        }
        let _ = err_done.send(());
    });
    let child = Arc::new(Mutex::new(child));
    let reaper = child.clone();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut reader = Reader::default();
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            // Unreadable lines are skipped: an answer needs no control requests.
            if let Ok(Some(ev)) = reader.parse(&line) {
                if tx.send(Msg::Event(ev)).is_err() {
                    return;
                }
                notify();
            }
        }
        // Poll, so `cancel` can still take the lock to kill it.
        let code = loop {
            match reaper.lock().unwrap().try_wait() {
                Ok(Some(s)) => break s.code(),
                Ok(None) => {}
                Err(_) => break None,
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        // A grandchild (an MCP server) may keep stderr open: wait for EOF, but not forever.
        let _ = err_eof.recv_timeout(std::time::Duration::from_secs(1));
        let _ = tx.send(Msg::Exited(code));
        notify();
    });
    Ok(Btw {
        conv: Conversation::default(),
        state: State::Running,
        rx,
        child,
        stderr,
    })
}

impl Btw {
    /// Applies what arrived; true if anything changed.
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        loop {
            match self.rx.try_recv() {
                Ok(Msg::Event(ev)) => {
                    changed = true;
                    self.conv.apply(&ev);
                    if let Kind::Result(out) = &ev.kind
                        && self.state == State::Running
                    {
                        self.state = if out.is_error {
                            State::Failed(out.result.clone().unwrap_or_else(|| out.subtype.clone()))
                        } else {
                            State::Done
                        };
                    }
                }
                Ok(Msg::Exited(code)) => {
                    changed = true;
                    if self.state == State::Running {
                        let err = String::from_utf8_lossy(&self.stderr.lock().unwrap())
                            .trim()
                            .to_owned();
                        let code = code.map_or("a signal".into(), |c| format!("code {c}"));
                        self.state = State::Failed(if err.is_empty() {
                            format!("Claude exited ({code}) without an answer")
                        } else {
                            format!("Claude exited ({code}): {err}")
                        });
                    }
                }
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => return changed,
            }
        }
    }

    pub fn state(&self) -> &State {
        &self.state
    }

    /// The answer so far: Claude's text blocks, joined by blank lines.
    pub fn answer(&self) -> String {
        self.conv
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Assistant { text, .. } if !text.is_empty() => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    /// Kills the process; the answer so far stays.
    pub fn cancel(&mut self) {
        if self.state == State::Running {
            self.state = State::Cancelled;
            let mut c = self.child.lock().unwrap();
            let _ = c.kill();
        }
    }
}

impl Drop for Btw {
    fn drop(&mut self) {
        self.cancel();
    }
}

// The tests drive fake `claude`s written as sh scripts: Unix only.
#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::path::Path;
    use std::time::{Duration, Instant};

    /// `ask`, retried while another test thread's fork still holds the fake script open for
    /// writing (ETXTBSY).
    fn spawn(q: &Ask, notify: impl Fn() + Send + Clone + 'static) -> io::Result<Btw> {
        for _ in 0..50 {
            match ask(q, notify.clone()) {
                Err(e) if e.kind() == io::ErrorKind::ExecutableFileBusy => {
                    std::thread::sleep(Duration::from_millis(10))
                }
                r => return r,
            }
        }
        ask(q, notify)
    }

    /// A fake claude: writes its args to `args.txt`, then runs `body` (sh).
    fn fake(tag: &str, body: &str) -> (PathBuf, PathBuf) {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
            "../../target/test-tmp/btw-{tag}-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let bin = dir.join("claude");
        std::fs::write(
            &bin,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"{}/args.txt\"\nenv | grep -c '^CLAUDECODE=' > \"{}/env.txt\"\n{body}\n",
                dir.display(),
                dir.display()
            ),
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        (dir, bin)
    }

    fn cleanup(dir: &Path) {
        for f in ["claude", "args.txt", "env.txt"] {
            let _ = std::fs::remove_file(dir.join(f));
        }
        let _ = std::fs::remove_dir(dir);
    }

    /// Polls until the state leaves Running (or 5 s pass); returns the answers seen on the way.
    fn run(b: &mut Btw) -> Vec<String> {
        let end = Instant::now() + Duration::from_secs(5);
        let mut seen = Vec::new();
        while Instant::now() < end {
            if b.poll() {
                let a = b.answer();
                if seen.last() != Some(&a) {
                    seen.push(a);
                }
            }
            if *b.state() != State::Running {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        seen
    }

    const STREAM: &str = r#"cat <<'EOF'
{"type":"system","subtype":"init","cwd":"/w","session_id":"fork-1","tools":[],"mcp_servers":[],"model":"claude-haiku-5-5","permissionMode":"default"}
{"type":"stream_event","event":{"type":"message_start","message":{"id":"m1","type":"message","role":"assistant","content":[]}},"session_id":"fork-1","parent_tool_use_id":null}
{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}},"session_id":"fork-1","parent_tool_use_id":null}
{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"It reads "}},"session_id":"fork-1","parent_tool_use_id":null}
EOF
sleep 0.2
cat <<'EOF'
{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"`read_timeout`."}},"session_id":"fork-1","parent_tool_use_id":null}
{"type":"stream_event","event":{"type":"content_block_stop","index":0},"session_id":"fork-1","parent_tool_use_id":null}
{"type":"assistant","message":{"id":"m1","type":"message","role":"assistant","content":[{"type":"text","text":"It reads `read_timeout`."}]},"session_id":"fork-1","parent_tool_use_id":null}
{"type":"stream_event","event":{"type":"message_stop"},"session_id":"fork-1","parent_tool_use_id":null}
{"type":"result","subtype":"success","is_error":false,"result":"It reads `read_timeout`.","total_cost_usd":0.0012,"session_id":"fork-1"}
EOF"#;

    #[test]
    fn streams_an_answer_on_a_fork() {
        let (dir, bin) = fake("ok", STREAM);
        let q = Ask {
            session_id: "7c1e9b04".into(),
            cwd: dir.clone(),
            model: Some("haiku".into()),
            effort: Some("high".into()),
            question: "-v: which timeout?".into(),
            program: Some(bin),
        };
        let mut b = spawn(&q, || {}).unwrap();
        let seen = run(&mut b);
        assert_eq!(*b.state(), State::Done);
        assert_eq!(b.answer(), "It reads `read_timeout`.");
        // The first poll may come before any text (init, message_start): skip empty snapshots.
        assert_eq!(seen.iter().find(|a| !a.is_empty()).map(String::as_str), Some("It reads "));
        assert_eq!(b.conv.cost_usd, Some(0.0012));
        let got = std::fs::read_to_string(dir.join("args.txt")).unwrap();
        assert_eq!(
            got.lines().collect::<Vec<_>>(),
            [
                "-p",
                "--resume",
                "7c1e9b04",
                "--fork-session",
                "--no-session-persistence",
                "--output-format",
                "stream-json",
                "--include-partial-messages",
                "--verbose",
                "--model",
                "haiku",
                "--effort",
                "high",
                "--",
                "-v: which timeout?"
            ]
        );
        // This test may run inside Claude Code: CLAUDECODE must not reach the child.
        assert_eq!(
            std::fs::read_to_string(dir.join("env.txt")).unwrap().trim(),
            "0"
        );
        drop(b);
        cleanup(&dir);
    }

    #[test]
    fn errors_and_cancel() {
        // Exits without a result: the stderr tail is the reason.
        let (dir, bin) = fake(
            "fail",
            "echo 'No conversation found with session ID: x' >&2; exit 1",
        );
        let q = Ask {
            session_id: "x".into(),
            cwd: dir.clone(),
            question: "why?".into(),
            program: Some(bin),
            ..Ask::default()
        };
        let mut b = spawn(&q, || {}).unwrap();
        run(&mut b);
        assert_eq!(
            *b.state(),
            State::Failed(
                "Claude exited (code 1): No conversation found with session ID: x".into()
            )
        );
        assert!(
            !std::fs::read_to_string(dir.join("args.txt"))
                .unwrap()
                .contains("--model")
        );
        drop(b);
        cleanup(&dir);

        // An error result.
        let (dir, bin) = fake(
            "err",
            r#"echo '{"type":"result","subtype":"error_during_execution","is_error":true}'"#,
        );
        let mut b = spawn(
            &Ask {
                cwd: dir.clone(),
                program: Some(bin),
                ..q.clone()
            },
            || {},
        )
        .unwrap();
        run(&mut b);
        assert_eq!(*b.state(), State::Failed("error_during_execution".into()));
        drop(b);
        cleanup(&dir);

        // Cancel kills a slow one at once; the exit afterwards doesn't turn it into a failure.
        let (dir, bin) = fake("slow", "exec sleep 30");
        let mut b = spawn(
            &Ask {
                cwd: dir.clone(),
                program: Some(bin),
                ..q
            },
            || {},
        )
        .unwrap();
        let t = Instant::now();
        b.cancel();
        while !matches!(b.rx.try_recv(), Ok(Msg::Exited(_))) {
            assert!(t.elapsed() < Duration::from_secs(5), "not killed");
            std::thread::sleep(Duration::from_millis(5));
        }
        b.poll();
        assert_eq!(*b.state(), State::Cancelled);
        drop(b);
        cleanup(&dir);
    }

    #[test]
    fn exit_reason_waits_for_the_last_stderr_line() {
        // The process exits at once; its stderr's last line arrives 200 ms later.
        let (dir, bin) = fake(
            "late",
            "(exec >/dev/null; sleep 0.2; echo 'Session expired' >&2) &\nexit 1",
        );
        let q = Ask {
            session_id: "x".into(),
            cwd: dir.clone(),
            question: "why?".into(),
            program: Some(bin),
            ..Ask::default()
        };
        let mut b = spawn(&q, || {}).unwrap();
        run(&mut b);
        assert_eq!(
            *b.state(),
            State::Failed("Claude exited (code 1): Session expired".into())
        );
        drop(b);
        cleanup(&dir);
    }
}
