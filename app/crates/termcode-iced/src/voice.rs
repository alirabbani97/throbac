//! Voice input for the Chat view, with Claude Code's own dictation as the engine.
//!
//! Claude Code dictates only in its screen (TUI) mode; the Chat view runs Claude in stream-json
//! mode, which has none. So throbac keeps one hidden screen-mode Claude for the whole app (no
//! window; it is never given a prompt, so it sends no messages) and borrows its dictation
//! (checked against Claude Code 2.1.336's bundle):
//! 1. Hold: Space typed at a key-repeat rate is Space held to Claude. Five quick presses start a
//!    recording ("keep holding…", then "listening…"); 200 ms with none is the release, and a gap
//!    over 120 ms before it starts begins the count again.
//! 2. Read-back: the words in Claude's prompt box, off the hidden screen. Dim text is still being
//!    guessed (or is the empty box's placeholder).
//! 3. Done: back to idle with plain text, that text is final. The box is then cleared with
//!    Ctrl+U (one wrapped line each) and never sent: Enter reaches this Claude only to answer
//!    its folder-trust question.
//!
//! Safety: once Claude has put a transcript in, two Space presses within 300 ms send the prompt
//! (its hold-mode double tap). Any other key resets that, so the box is always cleared (Ctrl+U)
//! after a dictation and before the next one starts, and a new stream starts only on an empty box.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use iced::Task;
use iced::futures::channel::mpsc as channel;
use termcode_chat::settings::VoiceStart;
use termcode_core::{Frame, KeyEvent, Mods, Notice, Size, Terminal, encode_key, encode_key_event, workspace};

use crate::{App, Body, Message, chat};

/// The hidden terminal: wide and tall, so Claude's footer and its notices aren't cut short.
const SIZE: Size = Size { cols: 160, rows: 50, cell_width: 8, cell_height: 17 };
/// Space's key-repeat rate while held.
const REPEAT: Duration = Duration::from_millis(30);
/// How long Claude may take to show its prompt box.
const READY_WAIT: Duration = Duration::from_secs(30);
/// Holding this long with no "keep holding…" or "listening…": voice is off in this Claude.
const WARM_WAIT: Duration = Duration::from_millis(1500);
/// After the release: Claude's own release takes 200 ms, so nothing is final before this.
const AFTER_RELEASE: Duration = Duration::from_millis(300);
/// Idle text unchanged this long is final.
const SETTLE: Duration = Duration::from_millis(250);
/// The longest wait for a transcript after the release.
const FINAL_WAIT: Duration = Duration::from_secs(30);
/// Between rounds of Ctrl+U, and how many rounds before giving up.
const CLEAR_GAP: Duration = Duration::from_millis(120);
const CLEAR_TRIES: u32 = 10;
/// Claude back to idle while Space is still held, this long: it stopped by itself.
const IDLE_STOP: Duration = Duration::from_millis(150);
/// A stream shorter than this many presses is followed by Esc: after a transcript, two quick
/// Spaces would send the prompt, and any other key undoes that.
const SAFE_PRESSES: u32 = 3;
/// Between keys on the trust question (Down, then Enter once "Yes" is selected): time to redraw.
const TRUST_GAP: Duration = Duration::from_millis(500);
/// Settings' "In the background": the engine starts this long after throbac opens, when idle.
pub const BACKGROUND_DELAY: Duration = Duration::from_secs(20);

/// The voice engine's folder: `<data>/throbac/voice`, throbac's own and empty. Claude runs in
/// it, so it is left out of "Resume a Claude session…".
pub fn dir() -> Option<PathBuf> {
    Some(crate::log::dir()?.join("voice"))
}

/// The engine's own settings layer: voice on, hold to talk, never sent by itself; no hooks or
/// status line (throbac's relay and the user's own stay out of it). Claude Code's user settings
/// (`~/.claude/settings.json`) are never written.
const SETTINGS: &str = r#"{"voice":{"enabled":true,"mode":"hold","autoSubmit":false},"disableAllHooks":true}"#;

/// Writes the settings layer beside the voice folder (a file: npm's `claude.cmd` would pass inline
/// JSON's quotes through cmd.exe) and returns its path.
fn settings_file(voice_dir: &Path) -> std::io::Result<PathBuf> {
    let path = voice_dir.parent().unwrap_or(voice_dir).join("voice-settings.json");
    std::fs::write(&path, SETTINGS)?;
    Ok(path)
}

// ---------------------------------------------------------------------------------------------
// Reading Claude's screen
// ---------------------------------------------------------------------------------------------

/// One screen row as text, with a dim flag per char.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Line {
    chars: Vec<(char, bool)>,
}

impl Line {
    fn text(&self) -> String {
        self.chars.iter().map(|(c, _)| *c).collect()
    }

    /// Test lines: `~` toggles dim.
    #[cfg(test)]
    fn of(s: &str) -> Line {
        let mut dim = false;
        let mut chars = Vec::new();
        for c in s.chars() {
            if c == '~' {
                dim = !dim;
            } else {
                chars.push((c, dim));
            }
        }
        Line { chars }
    }
}

/// The screen's rows. Gaps between runs become spaces; a wide char is one char.
pub fn lines(frame: &Frame) -> Vec<Line> {
    frame
        .lines
        .iter()
        .map(|runs| {
            let mut chars = Vec::new();
            let mut col = 0;
            for r in runs {
                chars.extend(std::iter::repeat_n((' ', false), r.col.saturating_sub(col)));
                chars.extend(r.text.chars().map(|c| (c, r.dim)));
                col = r.col + r.cells;
            }
            Line { chars }
        })
        .collect()
}

/// What Claude's dictation is doing, from the line under its prompt box.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Idle,
    /// "keep holding…": the presses are being counted.
    Warmup,
    /// "listening…": recording.
    Listening,
    /// "Transcribing…": recording ended, the last words are on their way.
    Transcribing,
}

/// The prompt box's contents.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Prompt {
    /// The plain (not dim) text, wrapped rows joined by a space.
    pub text: String,
    /// All of it, dim included.
    pub all: String,
    /// Some of it is dim: the placeholder, or words still being guessed.
    pub dim: bool,
    /// Its rows on screen.
    pub rows: usize,
}

/// What a message from Claude means for voice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Problem {
    /// Not signed in with a Claude.ai account (an API key or an organization login).
    NoLogin,
    /// Voice didn't start when Space was held: off for this login, or Space rebound.
    Unavailable,
    /// Claude took the hold, then went back to idle without recording (no notice matched).
    NotStarted,
    NoMic,
    /// SoX (or another recorder) missing.
    NoRecorder,
    /// The microphone gave silence.
    NoAudio,
    NoSpeech,
    Connection,
    /// The engine's login was refused (HTTP 401): it still had a login from before a /login
    /// or a sign-out elsewhere.
    LoginRefused,
    MicLost,
    /// Can't record (denied, or the recorder failed).
    CantRecord,
    NotReady,
    Paused,
    /// Stopped by Claude's limits (a minute with no new words, ten minutes in all).
    Limit,
}

impl Problem {
    /// The toast: a title and what to do.
    pub fn says(self) -> (&'static str, &'static str) {
        match self {
            Problem::NoLogin => {
                ("Voice needs a Claude.ai login", "Run /login in a Claude tab and pick your Claude subscription, then try the mic again.")
            }
            Problem::Unavailable => (
                "Voice didn't start",
                "Claude Code's voice is off for this login (it needs a Claude.ai account), or Space isn't its push-to-talk key.",
            ),
            Problem::NotStarted => (
                "Voice didn't start recording",
                "Claude Code took the hold, but its recorder didn't start. Check the microphone is free and allowed for apps, then try again. Settings → About → Open log has what it showed.",
            ),
            Problem::NoMic => ("No microphone found", "Plug one in (or pick it in your sound settings), then try again."),
            Problem::NoRecorder => (
                "Voice needs SoX to record",
                if cfg!(windows) {
                    "Claude Code couldn't find a recorder. Run /voice in a Native tab to see what it needs."
                } else {
                    "Install the sox package (e.g. sudo apt install sox), then try again."
                },
            ),
            Problem::NoAudio => {
                ("No sound from the microphone", "Check the input device in your sound settings and that apps may use the microphone.")
            }
            Problem::NoSpeech => ("No speech heard", "Speak while the mic is red; release when you're done."),
            Problem::Connection => (
                "Voice couldn't connect",
                "What you said in that hold wasn't heard. Check your network, then hold Space again: voice starts afresh.",
            ),
            Problem::LoginRefused => (
                "Voice's sign-in was refused",
                "Voice was still on an old login. Press the mic again: it starts afresh with your current one. If this repeats, run /login in a Claude tab.",
            ),
            Problem::MicLost => ("The microphone went away", "Check it's plugged in, then try again."),
            Problem::CantRecord => ("Couldn't record", "Check the microphone is free and allowed for apps, then try again."),
            Problem::NotReady => ("Voice is still loading", "Try again in a moment."),
            Problem::Paused => ("Voice paused after failures", "Check the microphone, then try again in a moment."),
            Problem::Limit => {
                ("Dictation stopped", "Claude stops after a minute without words, or ten minutes in all. The words so far are in.")
            }
        }
    }
}

/// A message from Claude's screen that matters for voice (its notices, the /voice answers).
/// Matched on words that are in Claude Code 2.1.336's own strings.
pub fn problem(text: &str) -> Option<Problem> {
    let t = text.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| t.contains(w));
    Some(if has(&["needs a claude.ai account", "needs a claude.ai login", "couldn't read your claude.ai sign-in"]) {
        Problem::NoLogin
    } else if has(&["unauthorized", "oauth token", "invalid api key", "authentication_error", "authentication failed"])
        || (t.contains("401") && has(&["error", "status", "failed", "auth"]))
    {
        Problem::LoginRefused
    } else if has(&["needs a microphone"]) {
        Problem::NoMic
    } else if has(&["needs sox", "no audio recording tool", "working audio recorder"]) {
        Problem::NoRecorder
    } else if has(&["no audio detected"]) {
        Problem::NoAudio
    } else if has(&["no speech detected"]) {
        Problem::NoSpeech
    } else if has(&["voice connection failed", "dictation stopped: lost the connection", "voice stream error"]) {
        Problem::Connection
    } else if has(&["dictation stopped: lost the microphone"]) {
        Problem::MicLost
    } else if has(&["microphone access is denied", "couldn't start recording", "audio recording isn't available", "couldn't record"]) {
        Problem::CantRecord
    } else if has(&["voice mode isn't ready yet"]) {
        Problem::NotReady
    } else if has(&["failing repeatedly", "voice input is paused"]) {
        Problem::Paused
    } else if has(&["dictation stopped after", "dictation stopped at its"]) {
        Problem::Limit
    } else if has(&["voice mode isn't available"]) {
        Problem::Unavailable
    } else {
        return None;
    })
}

/// The screen, read.
#[derive(Debug, Clone, PartialEq)]
pub struct Look {
    pub prompt: Option<Prompt>,
    pub phase: Phase,
    pub problem: Option<Problem>,
    /// Claude's folder-trust question, with no prompt box.
    pub trust: bool,
    /// The trust question's selected answer (`❯`) is "Yes, I trust this folder". Claude 2.1.336
    /// selects "No, exit" first, so Enter alone would end Claude.
    pub trust_yes: bool,
    /// Claude's first-run or login screen: no account to use.
    pub login: bool,
}

/// A rule of the prompt box: `────…`, or a rounded box's top or bottom edge.
fn is_rule(s: &str) -> bool {
    let t = s.trim();
    let t = t.strip_prefix(['╭', '╰']).unwrap_or(t);
    let t = t.strip_suffix(['╮', '╯']).unwrap_or(t);
    t.chars().count() >= 20 && t.chars().all(|c| c == '─')
}

/// Where the prompt glyph is on a row (`❯`, or `>` in an older boxed prompt).
fn glyph_at(line: &Line) -> Option<usize> {
    let i = line.chars.iter().position(|(c, _)| !matches!(c, ' ' | '│'))?;
    matches!(line.chars[i].0, '❯' | '>').then_some(i)
}

/// The box's rows `top..bottom` (between its rules) as text.
fn prompt_of(rows: &[Line]) -> Option<Prompt> {
    let glyph = glyph_at(rows.first()?)?;
    let skip = glyph + 2;
    let (mut plain, mut all) = (Vec::new(), Vec::new());
    let mut dim = false;
    for (i, row) in rows.iter().enumerate() {
        let mut chars: &[(char, bool)] = &row.chars;
        // A boxed row's right edge.
        while chars.last().is_some_and(|(c, _)| c.is_whitespace() || *c == '│') {
            chars = &chars[..chars.len() - 1];
        }
        // The glyph on the first row; the same indent on the rows wrapped under it.
        let from = if i == 0 { skip } else { chars.iter().take(skip).take_while(|(c, _)| matches!(c, ' ' | '│')).count() };
        let chars = chars.get(from.min(chars.len())..).unwrap_or_default();
        dim |= chars.iter().any(|(c, d)| *d && !c.is_whitespace());
        let p: String = chars.iter().filter(|(_, d)| !d).map(|(c, _)| *c).collect();
        let a: String = chars.iter().map(|(c, _)| *c).collect();
        plain.push(p.trim().to_owned());
        all.push(a.trim().to_owned());
    }
    let join = |v: Vec<String>| v.into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ");
    Some(Prompt { text: join(plain), all: join(all), dim, rows: rows.len() })
}

/// Reads Claude's screen: the bottom-most prompt box (rows above it and the status line under it
/// vary), the voice line and notices under it, and the screens shown before a prompt.
pub fn look(lines: &[Line]) -> Look {
    let texts: Vec<String> = lines.iter().map(Line::text).collect();
    let mut found = None;
    for bottom in (1..texts.len()).rev() {
        if !is_rule(&texts[bottom]) {
            continue;
        }
        let Some(top) = (0..bottom).rev().find(|&i| is_rule(&texts[i])) else { break };
        if top + 1 < bottom
            && let Some(p) = prompt_of(&lines[top + 1..bottom])
        {
            found = Some((p, bottom));
            break;
        }
    }
    let below = found.as_ref().map_or(0, |(_, b)| b + 1);
    let under = texts[below.min(texts.len())..].join("\n");
    let phase = if under.contains("keep holding…") {
        Phase::Warmup
    } else if under.contains("listening…") {
        Phase::Listening
    } else if under.contains("Transcribing…") {
        Phase::Transcribing
    } else {
        Phase::Idle
    };
    let screen = texts.join("\n");
    // The trust question may be drawn between rules too: it is never a prompt.
    let trust = screen.contains("Quick safety check") && screen.contains("trust this folder");
    let found = found.filter(|_| !trust);
    let none = found.is_none();
    let trust_yes = trust
        && lines.iter().any(|l| {
            let t = l.text();
            glyph_at(l).is_some() && t.contains("Yes") && t.contains("trust this folder")
        });
    Look {
        problem: problem(&under),
        phase,
        trust,
        trust_yes,
        login: none && ["Select login method", "Let's get started", "Choose the text style"].iter().any(|w| screen.contains(w)),
        prompt: found.map(|(p, _)| p),
    }
}

// ---------------------------------------------------------------------------------------------
// The dictation state machine (pure: the engine thread feeds it screens and commands)
// ---------------------------------------------------------------------------------------------

/// What the app asks of the engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cmd {
    /// Start recording (Space held); the number names this dictation in the events.
    Hold(u64),
    /// Stop recording: the words come as `Done`. (Nothing from the app drops words.)
    Release,
}

/// What the engine tells the app.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// Claude's prompt is up: dictation can start.
    Ready,
    /// Dictation `n` is recording.
    Listening(u64),
    /// Dictation `n`'s words so far.
    Live(u64, String),
    /// Dictation `n`'s final words (empty: none).
    Done(u64, String),
    /// Dictation `n` was dropped.
    Cancelled(u64),
    Problem(Problem),
    /// The engine couldn't start, or stopped.
    Failed(Failure),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// No prompt within `READY_WAIT` (the screen went to throbac's log).
    Timeout,
    /// Claude showed its login or first-run screen.
    Login,
    /// Claude ended.
    Exited,
    /// Claude couldn't be started.
    Spawn,
    /// Its prompt box wouldn't clear.
    Stuck,
}

impl Failure {
    pub fn says(self) -> &'static str {
        match self {
            Failure::Timeout => "Claude Code didn't show its prompt in 30 s. The log (Settings → About → Open log) has what it showed.",
            Failure::Login => "Claude Code isn't signed in. Run claude in a terminal once and sign in with your Claude.ai account.",
            Failure::Exited => "Its hidden Claude Code stopped. The mic starts it again.",
            Failure::Spawn => "Claude Code couldn't be started. Check that claude runs in a terminal.",
            Failure::Stuck => "Its hidden Claude Code stopped answering. The mic starts it again.",
        }
    }
}

/// A key the machine sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Space(KeyEvent),
    /// Ctrl+U: the wrapped row before the caret.
    Clear,
    Esc,
    /// Only for the trust question: to its "Yes" answer.
    Down,
    /// Only for the trust question, and only with "Yes" selected.
    Enter,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Out {
    Key(Key),
    Event(Event),
}

/// A stream of Space presses: Space held.
#[derive(Debug, Clone)]
struct Stream {
    n: u64,
    since: Instant,
    last: Option<Instant>,
    presses: u32,
    warm: bool,
    listening: bool,
    /// Claude showed idle again after warming up, since then.
    idle: Option<Instant>,
}

/// After the release (or a cancel): waiting for Claude's last words.
#[derive(Debug, Clone)]
struct Wait {
    n: u64,
    since: Instant,
    cancel: bool,
    esc: bool,
    text: String,
    changed: Instant,
}

#[derive(Debug)]
pub struct Machine {
    started: Instant,
    ready: bool,
    trusted: Option<Instant>,
    /// The dictation the app wants recording, if any.
    want: Option<u64>,
    stream: Option<Stream>,
    wait: Option<Wait>,
    /// The box must be cleared (with at least one Ctrl+U) before the next stream.
    dirty: bool,
    cleared_once: bool,
    clear_at: Option<Instant>,
    clear_tries: u32,
    /// What was last sent as `Live`.
    live: String,
    /// The notice on screen last time (a problem is told once, as it appears).
    shown: Option<Problem>,
    pub dead: Option<Failure>,
}

impl Machine {
    pub fn new(now: Instant) -> Machine {
        Machine {
            started: now,
            ready: false,
            trusted: None,
            want: None,
            stream: None,
            wait: None,
            dirty: false,
            cleared_once: false,
            clear_at: None,
            clear_tries: 0,
            live: String::new(),
            shown: None,
            dead: None,
        }
    }

    /// A recording is on, or its words are awaited: the screen is read often.
    pub fn busy(&self) -> bool {
        self.stream.is_some() || self.wait.is_some() || self.want.is_some() || self.dirty
    }

    /// When the next Space is due while one is held.
    pub fn next_due(&self, now: Instant) -> Option<Duration> {
        let s = self.stream.as_ref()?;
        Some(s.last.map_or(Duration::ZERO, |l| (l + REPEAT).saturating_duration_since(now)))
    }

    pub fn command(&mut self, cmd: Cmd, now: Instant) -> Vec<Out> {
        let mut out = Vec::new();
        match cmd {
            Cmd::Hold(n) => {
                // A new hold replaces one not yet started.
                self.want = Some(n);
            }
            Cmd::Release => {
                let mut wanted = self.want.take();
                if let Some(s) = self.stream.take() {
                    self.end_stream(&mut out, &s, now, false);
                    wanted = wanted.filter(|&n| n != s.n);
                }
                if let Some(n) = wanted {
                    // Never started: nothing was typed. (A wait for an earlier one goes on.)
                    out.push(Out::Event(Event::Done(n, String::new())));
                }
            }
        }
        out
    }

    fn end_stream(&mut self, out: &mut Vec<Out>, s: &Stream, now: Instant, cancel: bool) {
        out.push(Out::Key(Key::Space(KeyEvent::Release)));
        if s.presses < SAFE_PRESSES {
            out.push(Out::Key(Key::Esc));
        }
        self.dirty = true;
        self.cleared_once = false;
        self.wait = Some(Wait { n: s.n, since: now, cancel, esc: false, text: String::new(), changed: now });
    }

    /// One look at the screen: what to send and tell.
    pub fn step(&mut self, now: Instant, look: &Look) -> Vec<Out> {
        let mut out = Vec::new();
        if self.dead.is_some() {
            return out;
        }
        if !self.ready {
            if look.login {
                self.die(&mut out, Failure::Login);
            } else if look.prompt.is_some() {
                self.ready = true;
                // Anything left in the box goes before the first dictation.
                self.dirty = true;
                out.push(Out::Event(Event::Ready));
                return out;
            } else if look.trust {
                // throbac's own empty folder: trust it. Down until "Yes" is selected, then Enter
                // (the only Enter this Claude ever gets; never with "No, exit" selected).
                if self.trusted.is_none_or(|t| now.duration_since(t) >= TRUST_GAP) {
                    self.trusted = Some(now);
                    out.push(Out::Key(if look.trust_yes { Key::Enter } else { Key::Down }));
                }
                return out;
            } else if now.duration_since(self.started) >= READY_WAIT {
                self.die(&mut out, Failure::Timeout);
            }
            if !self.ready {
                return out;
            }
        }
        // A notice is told once, as it appears; one that ends a recording ends ours.
        if look.problem != self.shown {
            self.shown = look.problem;
            if let Some(p) = look.problem {
                out.push(Out::Event(Event::Problem(p)));
                self.want = None;
                if let Some(s) = self.stream.take() {
                    self.end_stream(&mut out, &s, now, false);
                }
            }
        }
        let Some(prompt) = &look.prompt else {
            // A dialog over the prompt: Space up, and wait (bounded) for it to go.
            if let Some(s) = self.stream.take() {
                self.want = None;
                self.end_stream(&mut out, &s, now, false);
            }
            if let Some(w) = &self.wait
                && now.duration_since(w.since) >= FINAL_WAIT
            {
                self.die(&mut out, Failure::Stuck);
            }
            return out;
        };
        if let Some(s) = &mut self.stream {
            match look.phase {
                Phase::Warmup => {
                    s.warm = true;
                    s.idle = None;
                }
                Phase::Listening => {
                    s.warm = true;
                    s.idle = None;
                    if !s.listening {
                        s.listening = true;
                        out.push(Out::Event(Event::Listening(s.n)));
                    }
                }
                Phase::Idle if s.warm => {
                    s.idle.get_or_insert(now);
                }
                _ => {}
            }
            // Claude stopped by itself (its time limit, a lost prompt): no more Space, or its
            // transcript would meet our presses (two quick ones send it). Once it has listened,
            // the first frame that isn't listening ends it; before, a short flicker is allowed.
            let stopped = (s.listening && look.phase != Phase::Listening) || s.idle.is_some_and(|i| now.duration_since(i) >= IDLE_STOP);
            if stopped {
                let cancel = !s.listening;
                self.want = None;
                if let Some(s) = self.stream.take() {
                    self.end_stream(&mut out, &s, now, cancel);
                }
                // Never recorded, and Claude's screen said nothing we know: say so.
                if cancel && self.shown.is_none() {
                    out.push(Out::Event(Event::Problem(Problem::NotStarted)));
                }
                return out;
            }
            let (n, warm, since) = (s.n, s.warm, s.since);
            if !warm && now.duration_since(since) >= WARM_WAIT {
                // Spaces went into the box as text: Claude has no voice here.
                self.want = None;
                if let Some(s) = self.stream.take() {
                    self.end_stream(&mut out, &s, now, true);
                }
                if self.shown.is_none() {
                    out.push(Out::Event(Event::Problem(Problem::Unavailable)));
                }
                return out;
            }
            if matches!(look.phase, Phase::Listening | Phase::Transcribing) {
                self.live_text(&mut out, n, &prompt.all);
            }
            if let Some(s) = &mut self.stream
                && s.last.is_none_or(|l| now.duration_since(l) >= REPEAT)
            {
                let ev = if s.presses > 0 { KeyEvent::Repeat } else { KeyEvent::Press };
                s.last = Some(now);
                s.presses += 1;
                out.push(Out::Key(Key::Space(ev)));
            }
            return out;
        }
        if let Some(w) = &mut self.wait {
            let recording = matches!(look.phase, Phase::Listening | Phase::Transcribing | Phase::Warmup);
            if w.cancel && !w.esc && matches!(look.phase, Phase::Listening | Phase::Transcribing) {
                // Claude's cancel: the recording and its words are dropped.
                w.esc = true;
                out.push(Out::Key(Key::Esc));
            }
            if prompt.text != w.text {
                w.text = prompt.text.clone();
                w.changed = now;
            }
            let (n, cancel) = (w.n, w.cancel);
            if !cancel && recording {
                let all = prompt.all.clone();
                self.live_text(&mut out, n, &all);
            }
            let w = self.wait.as_ref().expect("waiting");
            // Plain text with nothing dim (dim alone is the empty box's placeholder).
            let settled = !recording
                && (prompt.text.is_empty() || !prompt.dim)
                && now.duration_since(w.since) >= AFTER_RELEASE
                && now.duration_since(w.changed) >= SETTLE;
            let late = now.duration_since(w.since) >= FINAL_WAIT;
            if settled || late {
                if late && recording {
                    out.push(Out::Key(Key::Esc));
                }
                let text = if settled { prompt.text.trim().to_owned() } else { String::new() };
                out.push(Out::Event(if cancel { Event::Cancelled(n) } else { Event::Done(n, text) }));
                self.wait = None;
                self.live.clear();
            } else {
                return out;
            }
        }
        // Clear the box before anything else: a non-Space key, then until it reads empty.
        if self.dirty && look.phase == Phase::Idle {
            if prompt.text.is_empty() && self.cleared_once {
                self.dirty = false;
                self.clear_tries = 0;
            } else if self.clear_at.is_none_or(|t| now.duration_since(t) >= CLEAR_GAP) {
                if self.clear_tries >= CLEAR_TRIES {
                    self.die(&mut out, Failure::Stuck);
                    return out;
                }
                self.clear_tries += 1;
                self.clear_at = Some(now);
                self.cleared_once = true;
                for _ in 0..prompt.rows.clamp(1, 12) + 1 {
                    out.push(Out::Key(Key::Clear));
                }
                return out;
            } else {
                return out;
            }
        }
        // Start a wanted recording on an empty, idle box only; text there is cleared first.
        if let Some(n) = self.want
            && look.phase == Phase::Idle
        {
            if !prompt.text.is_empty() {
                self.dirty = true;
                self.cleared_once = false;
            } else {
                self.live.clear();
                self.stream = Some(Stream { n, since: now, last: Some(now), presses: 1, warm: false, listening: false, idle: None });
                out.push(Out::Key(Key::Space(KeyEvent::Press)));
            }
        }
        out
    }

    fn live_text(&mut self, out: &mut Vec<Out>, n: u64, all: &str) {
        if all != self.live {
            self.live = all.to_owned();
            out.push(Out::Event(Event::Live(n, all.to_owned())));
        }
    }

    fn die(&mut self, out: &mut Vec<Out>, why: Failure) {
        self.dead = Some(why);
        self.stream = None;
        out.push(Out::Event(Event::Failed(why)));
        if let Some(n) = self.want.take().or_else(|| self.wait.take().map(|w| w.n)) {
            out.push(Out::Event(Event::Cancelled(n)));
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The engine: the hidden Claude and its thread
// ---------------------------------------------------------------------------------------------

enum Msg {
    Cmd(Cmd),
    /// The screen changed.
    Wake,
    Exited,
}

/// The hidden screen-mode Claude and the thread that drives it. Dropping it ends Claude.
pub struct Engine {
    tx: mpsc::Sender<Msg>,
    term: Arc<Mutex<Option<Terminal>>>,
    next: u64,
}

impl Engine {
    /// Starts Claude in the voice folder; events go to `out`.
    pub fn start(out: channel::UnboundedSender<Event>) -> std::io::Result<Engine> {
        let dir = dir().ok_or_else(|| std::io::Error::other("no data folder"))?;
        std::fs::create_dir_all(&dir)?;
        let settings = settings_file(&dir)?;
        let launch = workspace::Launch {
            program: Some("claude".to_owned()),
            // No MCP servers: none are needed to dictate, and each would cost memory. Haiku: this
            // Claude is never meant to get a prompt; if one ever slips through, it costs little.
            args: vec![
                "--settings".to_owned(),
                settings.to_string_lossy().into_owned(),
                "--strict-mcp-config".to_owned(),
                "--model".to_owned(),
                "haiku".to_owned(),
            ],
            cwd: dir,
            env: Vec::new(),
            scrollback: Some(100),
        };
        let (tx, rx) = mpsc::channel();
        let notify = Mutex::new(tx.clone());
        let term = Terminal::launch(SIZE, &launch, move |n| {
            let msg = if n == Notice::Exit { Msg::Exited } else { Msg::Wake };
            let _ = notify.lock().map(|t| t.send(msg));
        })
        .map_err(|e| std::io::Error::other(e.to_string()))?;
        vlog(format_args!("engine started (pid {}) in {} with {:?}", term.pid().unwrap_or(0), launch.cwd.display(), launch.args));
        let term = Arc::new(Mutex::new(Some(term)));
        let shared = term.clone();
        std::thread::Builder::new().name("voice".into()).spawn(move || run(&shared, &rx, &out))?;
        Ok(Engine { tx, term, next: 0 })
    }

    /// Starts dictation `n` (returned): Space held until `release`.
    pub fn hold(&mut self) -> u64 {
        self.next += 1;
        let _ = self.tx.send(Msg::Cmd(Cmd::Hold(self.next)));
        self.next
    }

    pub fn release(&self) {
        let _ = self.tx.send(Msg::Cmd(Cmd::Release));
    }

    /// Claude still runs.
    pub fn alive(&self) -> bool {
        self.term.lock().is_ok_and(|t| t.as_ref().is_some_and(|t| t.exit_status().is_none()))
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        // Dropping the Terminal hangs up and kills Claude; the thread then ends.
        if let Ok(mut t) = self.term.lock() {
            t.take();
        }
        let _ = self.tx.send(Msg::Exited);
    }
}

/// The engine thread: reads the screen when it changes (often while a dictation runs), keeps
/// Space held on time, and does what the machine says.
fn run(term: &Mutex<Option<Terminal>>, rx: &mpsc::Receiver<Msg>, out: &channel::UnboundedSender<Event>) {
    let started = Instant::now();
    let mut m = Machine::new(started);
    let mut flags_logged = false;
    // What the log last said about the screen, and the Space presses since the last release.
    let mut seen = String::new();
    let mut spaces = 0u32;
    let mut last_lines: Vec<Line> = Vec::new();
    // A problem's screen goes to the log as it shows, and once more a second later: Claude's
    // notice can come just after.
    let mut dump_again: Option<Instant> = None;
    loop {
        let now = Instant::now();
        let mut wait = m.next_due(now).unwrap_or(if m.busy() { Duration::from_millis(50) } else { Duration::from_secs(1) });
        if let Some(at) = dump_again {
            wait = wait.min(at.saturating_duration_since(now));
        }
        let mut cmds = Vec::new();
        let mut exited = false;
        match rx.recv_timeout(wait) {
            Ok(Msg::Cmd(c)) => cmds.push(c),
            Ok(Msg::Exited) => exited = true,
            Ok(Msg::Wake) | Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
        while let Ok(msg) = rx.try_recv() {
            match msg {
                Msg::Cmd(c) => cmds.push(c),
                Msg::Exited => exited = true,
                Msg::Wake => {}
            }
        }
        let Ok(guard) = term.lock() else { break };
        // None: throbac stopped it (Voice::stop logs that).
        let Some(t) = guard.as_ref() else { break };
        if exited || t.exit_status().is_some() {
            // Claude ended by itself: say how, after how long, and what its screen showed last.
            let status = t.exit_status().map_or_else(|| "unknown".to_owned(), |s| format!("{s:?}"));
            let fresh = lines(&t.frame(true));
            drop(guard);
            vlog(format_args!("Claude exited after {:.1} s ({status})", started.elapsed().as_secs_f32()));
            dump(if fresh.iter().any(|l| !l.text().trim().is_empty()) { &fresh } else { &last_lines });
            let mut outs = Vec::new();
            if m.dead.is_none() {
                m.die(&mut outs, Failure::Exited);
            }
            log_outs(&outs, &mut spaces);
            send(None, &outs, out);
            break;
        }
        let now = Instant::now();
        let mut outs = Vec::new();
        for c in cmds {
            vlog(format_args!("app asks: {c:?}"));
            outs.extend(m.command(c, now));
        }
        let lines = lines(&t.frame(true));
        let l = look(&lines);
        let said = describe(&l);
        if said != seen {
            vlog(format_args!("screen: {said} (+{:.1} s)", started.elapsed().as_secs_f32()));
            seen = said;
        }
        outs.extend(m.step(now, &l));
        if outs.iter().any(|o| matches!(o, Out::Event(Event::Problem(_)))) {
            dump(&lines);
            dump_again = Some(now + Duration::from_secs(1));
        } else if dump_again.is_some_and(|at| now >= at) {
            vlog("a second after the problem:");
            dump(&lines);
            dump_again = None;
        }
        if !flags_logged && m.busy() && m.dead.is_none() && m.ready {
            flags_logged = true;
            vlog(format_args!("keyboard flags {}", t.kitty_flags()));
        }
        log_outs(&outs, &mut spaces);
        send(Some(t), &outs, out);
        if let Some(why) = m.dead {
            vlog(format_args!("gave up ({why:?}) after {:.1} s", started.elapsed().as_secs_f32()));
            dump(&lines);
            drop(guard);
            // Claude goes with the Terminal.
            if let Ok(mut g) = term.lock() {
                g.take();
            }
            break;
        }
        last_lines = lines;
    }
}

/// A voice line in throbac's log (log.rs, area "voice").
fn vlog(msg: impl std::fmt::Display) {
    crate::log::info!("voice", "{msg}");
}

/// The hidden screen's non-blank rows, into the log as one entry (`redacted`), without what was
/// typed or dictated and without addresses.
fn dump(lines: &[Line]) {
    let rows: Vec<String> = lines.iter().map(Line::text).collect();
    crate::log::info!("voice", "{}", redacted(&rows));
}

/// The screen for the log: each non-blank row as "| row"; the prompt box's rows (between its two
/// `───` rules, the bottom-most pair) only as a character count, rows with an `@` (an account's
/// address) left out.
fn redacted(rows: &[String]) -> String {
    let rules: Vec<usize> = rows.iter().enumerate().filter(|(_, r)| is_rule(r)).map(|(i, _)| i).collect();
    let boxed = match rules[..] {
        [.., top, bottom] => top + 1..bottom,
        _ => 0..0,
    };
    let mut out = vec!["its screen:".to_owned()];
    for (i, r) in rows.iter().enumerate() {
        let r = r.trim_end();
        if r.trim().is_empty() {
            continue;
        }
        if boxed.contains(&i) {
            if boxed.start == i {
                let n: usize = rows[boxed.clone()].iter().map(|r| r.trim().chars().count()).sum();
                out.push(format!("| (prompt box, {n} chars: not logged)"));
            }
            continue;
        }
        out.push(if personal(r) { "| (a row about the account: not logged)".to_owned() } else { format!("| {r}") });
    }
    if out.len() == 1 {
        out.push("| (blank)".to_owned());
    }
    out.join("\n")
}

/// A row of Claude Code's start screen that can name the person or their account: an address,
/// the greeting, the plan and organisation line.
fn personal(row: &str) -> bool {
    const WORDS: [&str; 8] = ["@", "Welcome", "rganization", "rganisation", "Claude Max", "Claude Pro", "Claude Team", "Claude Enterprise"];
    WORDS.iter().any(|w| row.contains(w)) || row.contains("API Usage Billing")
}

/// The screen in a few words, for the log (words typed or spoken are counted, never written).
fn describe(l: &Look) -> String {
    if l.login {
        return "login / first-run screen".to_owned();
    }
    if l.trust {
        return format!("folder-trust question, {} selected", if l.trust_yes { "Yes" } else { "No" });
    }
    let Some(p) = &l.prompt else { return "starting (no prompt box yet)".to_owned() };
    let mut s = format!("prompt box, {:?}", l.phase);
    if !p.text.is_empty() {
        s.push_str(&format!(", {} chars", p.text.chars().count()));
    }
    if p.dim && !p.text.is_empty() {
        s.push_str(" + dim");
    }
    if let Some(pr) = l.problem {
        s.push_str(&format!(", notice {pr:?}"));
    }
    s
}

/// The machine's keys and events, into the log (Space presses as a count per stream).
fn log_outs(outs: &[Out], spaces: &mut u32) {
    for o in outs {
        match o {
            Out::Key(Key::Space(KeyEvent::Release)) => {
                vlog(format_args!("Space released after {spaces} presses"));
                *spaces = 0;
            }
            Out::Key(Key::Space(_)) => *spaces += 1,
            Out::Key(k) => vlog(format_args!("key {k:?}")),
            Out::Event(Event::Live(..)) => {}
            Out::Event(Event::Done(n, w)) => vlog(format_args!("dictation {n} done, {} chars", w.chars().count())),
            Out::Event(e) => vlog(format_args!("event {e:?}")),
        }
    }
}

/// Sends the machine's keys to Claude (encoded for the keyboard mode it asked for) and its
/// events to the app.
fn send(term: Option<&Terminal>, outs: &[Out], events: &channel::UnboundedSender<Event>) {
    let none = Mods::default();
    for o in outs {
        match o {
            Out::Key(k) => {
                let Some(t) = term else { continue };
                let flags = t.kitty_flags();
                let bytes = match *k {
                    // Text keys come back None: Space types a space (a release only with event types).
                    Key::Space(KeyEvent::Release) => encode_key_event("space", none, false, flags, KeyEvent::Release),
                    Key::Space(ev) => Some(encode_key_event("space", none, false, flags, ev).unwrap_or_else(|| b" ".to_vec())),
                    Key::Clear => Some(encode_key("u", Mods { ctrl: true, ..none }, false, flags).unwrap_or_else(|| vec![0x15])),
                    Key::Esc => Some(encode_key("escape", none, false, flags).unwrap_or_else(|| vec![0x1b])),
                    Key::Down => Some(encode_key("down", none, t.app_cursor(), flags).unwrap_or_else(|| b"\x1b[B".to_vec())),
                    Key::Enter => Some(encode_key("enter", none, false, flags).unwrap_or_else(|| b"\r".to_vec())),
                };
                if let Some(b) = bytes {
                    t.input(&b);
                }
            }
            Out::Event(e) => {
                let _ = events.unbounded_send(e.clone());
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The app's side
// ---------------------------------------------------------------------------------------------

/// A dictation into one chat's input.
#[derive(Debug, Clone, PartialEq)]
pub struct Dictation {
    pub tab: u64,
    /// The input before it, and the caret (a char offset) where the words go.
    pub base: String,
    pub at: usize,
    /// Space held in the input (released with Space), else the mic button.
    pub by_key: bool,
    /// Its number with the engine; None while the engine starts.
    pub n: Option<u64>,
    /// Recording.
    pub listening: bool,
    /// When recording started, and whether any words came since (`silent`).
    pub listening_at: Option<std::time::Instant>,
    pub heard: bool,
    /// Released: waiting for the last words.
    pub ending: bool,
    /// What voice last put in the input: anything else there means it was changed under us.
    pub put: String,
}

/// `words` put into `base` at char offset `at`, a space either side where they'd touch other
/// text. Returns the text and the caret after the words.
pub fn compose(base: &str, at: usize, words: &str) -> (String, usize) {
    let words = words.trim();
    let chars: Vec<char> = base.chars().collect();
    let at = at.min(chars.len());
    if words.is_empty() {
        return (base.to_owned(), at);
    }
    let (before, after): (String, String) = (chars[..at].iter().collect(), chars[at..].iter().collect());
    let pre = if !before.is_empty() && !before.ends_with(char::is_whitespace) { " " } else { "" };
    let post = if !after.is_empty() && !after.starts_with(char::is_whitespace) { " " } else { "" };
    let caret = before.chars().count() + pre.len() + words.chars().count();
    (format!("{before}{pre}{words}{post}{after}"), caret)
}

/// The engine as the app sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Status {
    #[default]
    Off,
    Starting,
    Ready,
}

/// Voice in the app: the engine and the dictation in progress.
#[derive(Default)]
pub struct Voice {
    engine: Option<Engine>,
    pub status: Status,
    pub dictation: Option<Dictation>,
    /// A Space press in a chat input, as the input was before it typed: (tab, text, caret).
    pub space: Option<(u64, String, usize)>,
    /// A background start failed: it waits for the mic.
    pub failed: bool,
    /// A Space hold's dictation ended with Space still down (voice failed): no new one starts
    /// until it is let go.
    pub held_ended: bool,
    /// When voice couldn't connect, lately (`keeps_failing`).
    pub drops: Vec<std::time::Instant>,
}

/// No words this long after recording started: the mic says voice may not be connected (Claude
/// Code only reports a failed connection when the hold ends).
pub const SILENT_AFTER: std::time::Duration = std::time::Duration::from_secs(4);
/// Failed connections within `DROPS_WINDOW` that make the "keeps failing" notice.
const DROPS: usize = 3;
const DROPS_WINDOW: std::time::Duration = std::time::Duration::from_secs(5 * 60);

/// Recording since `at` with no words yet, for `SILENT_AFTER` or more by `now`.
pub fn silent(at: Option<std::time::Instant>, heard: bool, now: std::time::Instant) -> bool {
    !heard && at.is_some_and(|a| now.saturating_duration_since(a) >= SILENT_AFTER)
}

/// Keeps the failed connections of the last `DROPS_WINDOW` before `now` (adding `now`); true when
/// there are `DROPS` of them.
fn keeps_failing(drops: &mut Vec<std::time::Instant>, now: std::time::Instant) -> bool {
    drops.retain(|&d| now.saturating_duration_since(d) < DROPS_WINDOW);
    drops.push(now);
    drops.len() >= DROPS
}

impl Voice {
    /// Starts the engine if it isn't running. Err: why not (also as a toast's words).
    pub fn ensure(&mut self, out: &channel::UnboundedSender<Event>) -> Result<(), String> {
        if self.engine.as_ref().is_some_and(Engine::alive) {
            return Ok(());
        }
        self.engine = None;
        self.status = Status::Off;
        match Engine::start(out.clone()) {
            Ok(e) => {
                self.engine = Some(e);
                self.status = Status::Starting;
                self.failed = false;
                Ok(())
            }
            Err(e) => {
                self.failed = true;
                vlog(format_args!("engine couldn't start: {e}"));
                Err(format!("{}: {e}", Failure::Spawn.says()))
            }
        }
    }

    pub fn running(&self) -> bool {
        self.engine.is_some()
    }

    /// The engine's Claude still runs.
    fn alive(&self) -> bool {
        self.engine.as_ref().is_some_and(Engine::alive)
    }

    /// Asks the engine to record for the current dictation (once it's ready).
    pub fn hold(&mut self) {
        if self.status != Status::Ready {
            return;
        }
        if let (Some(e), Some(d)) = (&mut self.engine, &mut self.dictation)
            && d.n.is_none()
        {
            d.n = Some(e.hold());
        }
    }

    pub fn release(&self) {
        if let Some(e) = &self.engine {
            e.release();
        }
    }

    /// The engine ended or failed: forget it (the next use starts another).
    pub fn lost(&mut self) {
        self.engine = None;
        self.status = Status::Off;
    }

    /// Ends Claude (throbac quits or restarts, or voice was turned off).
    pub fn stop(&mut self) {
        if self.engine.is_some() {
            vlog("engine stopped by throbac (quit, restart or voice turned off)");
        }
        self.engine = None;
        self.status = Status::Off;
        self.dictation = None;
        self.space = None;
    }
}

// ---------------------------------------------------------------------------------------------
// The app's handlers
// ---------------------------------------------------------------------------------------------

/// The mic as tab `tab`'s input draws it.
pub fn mic(app: &App, tab: u64) -> chat::Mic {
    if !app.config.voice {
        return chat::Mic::Off;
    }
    match &app.voice.dictation {
        Some(d) if d.tab == tab && d.ending => chat::Mic::Finishing,
        Some(d) if d.tab == tab && d.listening && silent(d.listening_at, d.heard, std::time::Instant::now()) => chat::Mic::Silent,
        Some(d) if d.tab == tab && d.listening => chat::Mic::Listening,
        Some(d) if d.tab == tab => chat::Mic::Starting,
        _ => chat::Mic::Idle,
    }
}

/// Once a second: voice turned off ends the engine; "In the background" starts it a little after
/// throbac opens, when no Claude turn runs and memory isn't low. A failed or ended engine waits
/// for the mic.
pub fn tick(app: &mut App) {
    // A dictation whose chat isn't on screen any more (another view, asleep, closed) ends.
    if let Some(d) = &app.voice.dictation {
        let tab = d.tab;
        let on_screen = app.shown == Some(tab) && app.tabs.iter().any(|t| t.id == tab && matches!(t.body, Body::Chat(_)));
        if !on_screen {
            finish(app, "its chat left the screen");
        }
    }
    if !app.config.voice {
        if app.voice.running() {
            app.voice.stop();
        }
        return;
    }
    if app.config.voice_start != VoiceStart::Background || app.voice.running() || app.voice.failed || app.mem_low {
        return;
    }
    if app.opened_at.elapsed() < BACKGROUND_DELAY {
        return;
    }
    let working = app
        .tabs
        .iter()
        .any(|t| matches!(&t.body, Body::Chat(s) if matches!(s.chat.conv.status, termcode_core::conversation::Status::Working)));
    if !working {
        let _ = app.voice.ensure(&app.voice_out);
    }
}

/// Starts a dictation into tab `tab`'s input at char `at` of `base` (its text now).
fn begin(app: &mut App, tab: u64, by_key: bool, base: String, at: usize) -> Task<Message> {
    if !app.config.voice {
        return Task::none();
    }
    // One recording at a time: another chat's ends first.
    if app.voice.dictation.as_ref().is_some_and(|d| d.tab != tab) {
        finish(app, "a dictation started in another chat");
    }
    app.voice.dictation = Some(Dictation {
        tab,
        put: base.clone(),
        base,
        at,
        by_key,
        n: None,
        listening: false,
        listening_at: None,
        heard: false,
        ending: false,
    });
    if let Err(e) = app.voice.ensure(&app.voice_out) {
        drop_dictation(app);
        return app.toasts.push("Voice couldn't start", e, true);
    }
    app.voice.hold();
    Task::none()
}

/// The dictation's input back as it was before it (only when nothing was heard).
fn drop_dictation(app: &mut App) {
    if let Some(d) = app.voice.dictation.take() {
        // Space still down: its key repeat would start another straight away.
        if d.by_key && app.voice.space.is_some() {
            app.voice.held_ended = true;
        }
        if let Some(s) = app.chat_mut(d.tab) {
            s.put_input(&d.base, d.at, None);
        }
    }
}

/// Stops recording (`why`, for the log): the words come as `Done` and stay in the input. Before
/// the engine was up, nothing was heard. Esc, the mic, Space let go, another tab: all of them
/// keep what was said.
pub fn finish(app: &mut App, why: &str) {
    let Some(d) = &mut app.voice.dictation else { return };
    if d.ending {
        return;
    }
    vlog(format_args!("dictation stopped: {why}"));
    // Stopped with Space still down (Esc during a hold): its key repeat mustn't start another.
    if d.by_key && app.voice.space.is_some() {
        app.voice.held_ended = true;
    }
    let Some(d) = &mut app.voice.dictation else { return };
    if d.n.is_none() {
        drop_dictation(app);
        return;
    }
    d.ending = true;
    app.voice.release();
}

/// The engine ended a dictation without its final words: what it heard stays in the input;
/// with nothing heard, the input goes back as it was.
fn end_dictation(app: &mut App) {
    if app.voice.dictation.as_ref().is_some_and(|d| d.listening) {
        app.voice.dictation = None;
    } else {
        drop_dictation(app);
    }
}

/// Tab `tab`'s input changed while it dictates (`why`: typed, sent, pasted…): recording stops,
/// and the input stays as the user has it; the words still to come aren't added.
pub fn edited(app: &mut App, tab: u64, why: &str) {
    let Some(d) = app.voice.dictation.as_ref().filter(|d| d.tab == tab) else { return };
    vlog(format_args!("dictation stopped: {why}; the input is kept as it is"));
    if d.n.is_some() && !d.ending {
        app.voice.release();
    }
    app.voice.dictation = None;
}

/// The shown tab changed, or the window lost focus (`focus_lost`): a hold whose release can't
/// arrive ends; a dictation in a tab no longer shown ends.
pub fn left(app: &mut App, focus_lost: bool) {
    if focus_lost {
        app.voice.space = None;
        app.voice.held_ended = false;
    }
    let off = app.voice.dictation.as_ref().is_some_and(|d| (focus_lost && d.by_key) || Some(d.tab) != app.shown);
    if off {
        finish(app, if focus_lost { "the window lost focus" } else { "another tab was shown" });
    }
}

/// The mic button (or the palette): start, or stop.
pub fn toggle(app: &mut App, tab: u64) -> Task<Message> {
    if app.voice.dictation.as_ref().is_some_and(|d| d.tab == tab) {
        finish(app, "the mic button");
        return Task::none();
    }
    let Some((text, at)) = app.chat_mut(tab).map(|s| s.input_at()) else { return Task::none() };
    let start = begin(app, tab, false, text, at);
    // The input keeps the keys, so Esc stops it.
    Task::batch([start, iced::widget::operation::focus(chat::INPUT_ID)])
}

/// Space typed in tab `tab`'s input. While a hold dictates, its presses are the hold's.
pub fn space(app: &mut App, tab: u64) -> bool {
    if app.voice.dictation.as_ref().is_some_and(|d| d.tab == tab && d.by_key) {
        return false;
    }
    if app.config.voice
        && app.voice.space.is_none()
        && let Some(s) = app.chat_mut(tab)
    {
        let (text, at) = s.input_at();
        app.voice.space = Some((tab, text, at));
    }
    true
}

/// Space's key repeat: it is held, so the spaces it typed go and a dictation starts.
pub fn space_held(app: &mut App) -> Task<Message> {
    let Some((tab, text, at)) = app.voice.space.clone() else { return Task::none() };
    if !app.config.voice || app.shown != Some(tab) || app.voice.dictation.is_some() || app.voice.held_ended {
        return Task::none();
    }
    if let Some(s) = app.chat_mut(tab) {
        s.put_input(&text, at, None);
    }
    begin(app, tab, true, text, at)
}

/// Space let go: a hold ends.
pub fn space_up(app: &mut App) {
    app.voice.space = None;
    app.voice.held_ended = false;
    if app.voice.dictation.as_ref().is_some_and(|d| d.by_key) {
        finish(app, "Space let go");
    }
}

/// The input was changed by something other than voice (sent, recalled, pasted into, the tab
/// gone): the dictation ends there and the input is left alone.
fn changed(app: &mut App, d: &Dictation) -> bool {
    let now = app.chat_mut(d.tab).map(|s| s.input_at().0);
    if now.as_deref() == Some(d.put.as_str()) {
        return false;
    }
    edited(app, d.tab, "the input changed (sent, recalled or pasted into)");
    true
}

/// The engine's news.
pub fn event(app: &mut App, e: Event) -> Task<Message> {
    let ours = |app: &App, n: u64| app.voice.dictation.as_ref().is_some_and(|d| d.n == Some(n));
    match e {
        Event::Ready => {
            app.voice.status = Status::Ready;
            app.voice.hold();
        }
        Event::Listening(n) => {
            if let Some(d) = app.voice.dictation.as_mut().filter(|d| d.n == Some(n)) {
                d.listening = true;
                d.listening_at.get_or_insert_with(std::time::Instant::now);
            }
        }
        Event::Live(n, words) if ours(app, n) => {
            let Some(d) = app.voice.dictation.clone() else { return Task::none() };
            if changed(app, &d) {
                return Task::none();
            }
            let (text, caret) = compose(&d.base, d.at, &words);
            if let Some(s) = app.chat_mut(d.tab) {
                s.put_input(&text, caret, None);
            }
            if let Some(d) = &mut app.voice.dictation {
                d.put = text;
                d.heard |= !words.trim().is_empty();
            }
        }
        Event::Done(n, words) if ours(app, n) => {
            let Some(d) = app.voice.dictation.clone() else { return Task::none() };
            if changed(app, &d) {
                return Task::none();
            }
            app.voice.dictation = None;
            let (text, caret) = compose(&d.base, d.at, &words);
            let undo = (!words.trim().is_empty()).then_some((d.base.as_str(), d.at));
            if let Some(s) = app.chat_mut(d.tab) {
                s.put_input(&text, caret, undo);
            }
            if app.shown == Some(d.tab) {
                return iced::widget::operation::focus(chat::INPUT_ID);
            }
        }
        Event::Cancelled(n) if ours(app, n) => end_dictation(app),
        Event::Live(..) | Event::Done(..) | Event::Cancelled(_) => {}
        Event::Problem(p) => {
            // A refused login or a lost connection: this engine may hold an old login or an old
            // Claude Code. It goes; the next press starts a fresh one.
            if matches!(p, Problem::LoginRefused | Problem::Connection) && app.voice.alive() {
                vlog(format_args!("engine dropped after {p:?}: the next use starts a fresh one"));
                app.voice.lost();
                end_dictation(app);
            }
            if p == Problem::Connection && keeps_failing(&mut app.voice.drops, std::time::Instant::now()) {
                return app.toasts.push(
                    "Voice keeps failing to connect",
                    "• 3 times in 5 minutes\n• Your network or Claude's voice service may be down\n• Typing still works",
                    true,
                );
            }
            let (title, body) = p.says();
            return app.toasts.push(title, body, p != Problem::Limit && p != Problem::NoSpeech);
        }
        // An earlier engine's end, after the mic started a new one: not this one's.
        Event::Failed(Failure::Exited) if app.voice.alive() => {}
        Event::Failed(why) => {
            app.voice.lost();
            app.voice.failed = true;
            let had = app.voice.dictation.is_some();
            end_dictation(app);
            vlog(format_args!("engine lost ({why:?}), a dictation was {}", if had { "running" } else { "not running" }));
            // An engine that ended unused goes quietly; the mic starts another.
            if had || why != Failure::Exited {
                let title = if why == Failure::Exited || why == Failure::Stuck { "Voice stopped" } else { "Voice couldn't start" };
                return app.toasts.push(title, why.says(), true);
            }
        }
    }
    Task::none()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The mic says "no words coming through" 4 s into a hold with no words, not before, and
    /// never once words came.
    #[test]
    fn silent_hold() {
        let t = std::time::Instant::now();
        assert!(!silent(Some(t), false, t + std::time::Duration::from_secs(3)));
        assert!(silent(Some(t), false, t + SILENT_AFTER));
        assert!(!silent(Some(t), true, t + std::time::Duration::from_secs(60)), "words came");
        assert!(!silent(None, false, t + std::time::Duration::from_secs(60)), "not recording yet");
    }

    /// Three failed connections within 5 minutes make the "keeps failing" notice; older ones
    /// drop out.
    #[test]
    fn failing_connections() {
        let t = std::time::Instant::now();
        let m = |n: u64| t + std::time::Duration::from_secs(n * 60);
        let mut d = Vec::new();
        assert!(!keeps_failing(&mut d, m(0)) && !keeps_failing(&mut d, m(1)));
        assert!(keeps_failing(&mut d, m(2)));
        let mut d = vec![m(0), m(1)];
        assert!(!keeps_failing(&mut d, m(6)), "the first two are over 5 minutes old");
        assert_eq!(d, [m(6)]);
    }

    const RULE: &str = "──────────────────────────────────────────────────";

    fn screen(rows: &[&str]) -> Vec<Line> {
        rows.iter().map(|r| Line::of(r)).collect()
    }

    /// Claude's screen: a banner, the box with `rows`, then `footer`.
    fn claude(rows: &[&str], footer: &[&str]) -> Look {
        let mut all = vec![" ▐▛███▜▌   Claude Code v2.1.336", "", "  ⎿  SessionStart:startup hook failed", "", RULE];
        all.extend(rows);
        all.push(RULE);
        all.extend(footer);
        look(&screen(&all))
    }

    #[test]
    fn logged_screen_leaves_out_the_prompt_and_addresses() {
        let rows: Vec<String> = [
            "Claude Code v2.1.336",
            "  Logged in as someone@example.com",
            "  Welcome back Sam!",
            "  Opus 4.5 · Claude Max · Sam's Organization",
            "",
            RULE,
            "❯ fix the bug in",
            "  main.rs please",
            RULE,
            "  ? for shortcuts",
        ]
        .map(str::to_owned)
        .to_vec();
        let hidden = "| (a row about the account: not logged)";
        assert_eq!(
            redacted(&rows),
            format!("its screen:\n| Claude Code v2.1.336\n{hidden}\n{hidden}\n{hidden}\n| RULE\n| (prompt box, 30 chars: not logged)\n| RULE\n|   ? for shortcuts").replace("RULE", RULE)
        );
        assert_eq!(redacted(&[String::new()]), "its screen:\n| (blank)");
    }

    #[test]
    fn reads_the_prompt_box() {
        // Empty: the placeholder is dim.
        let l = claude(&["❯ ~Try \"write a test for lib.rs\"~"], &["  Model: Opus · cwd: /x", "  ⏵⏵ auto mode on"]);
        let p = l.prompt.unwrap();
        assert_eq!((p.text.as_str(), p.dim, l.phase), ("", true, Phase::Idle));
        // Typed (or final) text wraps under the glyph, indented by 2: joined with a space.
        let l = claude(&["❯ hello there this is a much longer line of words that", "  should wrap around the prompt box", "  ok"], &[]);
        let p = l.prompt.unwrap();
        assert_eq!(p.text, "hello there this is a much longer line of words that should wrap around the prompt box ok");
        assert_eq!((p.rows, p.dim), (3, false));
        // Words still being guessed are dim: in `all`, not in `text`.
        let l = claude(&["❯ send the ~report today~"], &["  listening…"]);
        let p = l.prompt.unwrap();
        assert_eq!((p.text.as_str(), p.all.as_str(), p.dim, l.phase), ("send the", "send the report today", true, Phase::Listening));
        // A rounded box (older Claude Code).
        let boxed = [
            "╭──────────────────────────────────────╮",
            "│ > hi there                           │",
            "╰──────────────────────────────────────╯",
            "  ? for shortcuts",
        ];
        let l = look(&screen(&boxed));
        assert_eq!(l.prompt.unwrap().text, "hi there");
    }

    #[test]
    fn the_voice_line_and_notices() {
        assert_eq!(claude(&["❯ "], &["  keep holding…"]).phase, Phase::Warmup);
        assert_eq!(claude(&["❯ "], &["  Transcribing…"]).phase, Phase::Transcribing);
        let l = claude(&["❯ "], &["  ⏵⏵ auto mode on                 voice mode needs a claude.ai account · /login to sign in"]);
        assert_eq!(l.problem, Some(Problem::NoLogin));
        // Rows above the box (a transcript line that happens to say it) don't count.
        let l = claude(&["❯ "], &[]);
        assert_eq!(l.problem, None);
        let above = look(&screen(&["listening… No speech detected.", RULE, "❯ hi", RULE, "  status"]));
        assert_eq!((above.phase, above.problem), (Phase::Idle, None));
    }

    #[test]
    fn problems_from_claudes_words() {
        let cases = [
            ("Voice mode needs a Claude.ai account. Run /login to sign in.", Problem::NoLogin),
            ("Voice mode needs a microphone, and there's no audio device here.", Problem::NoMic),
            ("Voice mode needs SoX to record. Install it with: sudo apt-get install sox", Problem::NoRecorder),
            ("No audio detected from microphone. Check that the correct input device is selected", Problem::NoAudio),
            ("No speech detected.", Problem::NoSpeech),
            ("Voice connection failed. Check your network and try again.", Problem::Connection),
            ("text kept, Enter to send · dictation stopped: lost the connection", Problem::Connection),
            ("Voice connection failed: 401 authentication_error", Problem::LoginRefused),
            ("Voice stream error: status 401 Unauthorized", Problem::LoginRefused),
            ("dictation stopped: lost the microphone", Problem::MicLost),
            ("Couldn't start recording. Check that your microphone is accessible.", Problem::CantRecord),
            ("voice mode isn't ready yet · try again in a moment", Problem::NotReady),
            ("Voice input is failing repeatedly and has been paused.", Problem::Paused),
            ("dictation stopped after 1m with no new words", Problem::Limit),
        ];
        for (s, want) in cases {
            assert_eq!(problem(s), Some(want), "{s}");
        }
        assert_eq!(problem("auto mode on (shift+tab to cycle)"), None);
    }

    #[test]
    fn screens_before_the_prompt() {
        let trust = look(&screen(&[
            "Quick safety check: Is this a project you created or one you trust?",
            "❯ 1. Yes, I trust this folder",
            "  2. No, exit",
        ]));
        assert!(trust.trust && trust.prompt.is_none());
        let login = look(&screen(&["Select login method:", "❯ 1. Claude account with subscription"]));
        assert!(login.login && !login.trust);
    }

    fn t0() -> Instant {
        Instant::now()
    }

    fn ms(t: Instant, n: u64) -> Instant {
        t + Duration::from_millis(n)
    }

    fn keys(out: &[Out]) -> Vec<Key> {
        out.iter().filter_map(|o| if let Out::Key(k) = o { Some(*k) } else { None }).collect()
    }

    fn events(out: &[Out]) -> Vec<Event> {
        out.iter().filter_map(|o| if let Out::Event(e) = o { Some(e.clone()) } else { None }).collect()
    }

    fn empty() -> Look {
        claude(&["❯ ~Try \"fix lint errors\"~"], &[])
    }

    /// A machine that is ready with a clean box.
    fn ready(t: Instant) -> Machine {
        let mut m = Machine::new(t);
        assert_eq!(events(&m.step(t, &empty())), [Event::Ready]);
        // Its first look clears the box (at least one Ctrl+U), then it's clean.
        assert_eq!(keys(&m.step(ms(t, 10), &empty())), [Key::Clear, Key::Clear]);
        assert!(m.step(ms(t, 200), &empty()).is_empty());
        assert!(!m.dirty);
        m
    }

    #[test]
    fn a_dictation_from_hold_to_done() {
        let t = t0();
        let mut m = ready(t);
        assert!(m.command(Cmd::Hold(1), ms(t, 300)).is_empty());
        // The first press on the clean box, then a repeat every 30 ms.
        assert_eq!(keys(&m.step(ms(t, 300), &empty())), [Key::Space(KeyEvent::Press)]);
        assert!(keys(&m.step(ms(t, 310), &empty())).is_empty(), "not before 30 ms");
        assert_eq!(keys(&m.step(ms(t, 330), &claude(&["❯ "], &["  keep holding…"]))), [Key::Space(KeyEvent::Repeat)]);
        let out = m.step(ms(t, 360), &claude(&["❯ "], &["  listening…"]));
        assert_eq!(events(&out), [Event::Listening(1)]);
        let out = m.step(ms(t, 390), &claude(&["❯ ~hello wor~"], &["  listening…"]));
        assert_eq!(events(&out), [Event::Live(1, "hello wor".into())]);
        // Release: Space up, then wait for Claude's words to settle.
        let out = m.command(Cmd::Release, ms(t, 400));
        assert_eq!(keys(&out), [Key::Space(KeyEvent::Release)]);
        let out = m.step(ms(t, 450), &claude(&["❯ hello ~world~"], &["  Transcribing…"]));
        assert_eq!(events(&out), [Event::Live(1, "hello world".into())]);
        assert!(keys(&out).is_empty(), "no Space after the release");
        assert!(events(&m.step(ms(t, 800), &claude(&["❯ hello world"], &[]))).is_empty(), "settling");
        let out = m.step(ms(t, 1100), &claude(&["❯ hello world"], &[]));
        assert_eq!(events(&out), [Event::Done(1, "hello world".into())]);
        // Then the box is cleared before anything else (never Enter, never Space).
        assert_eq!(keys(&out), [Key::Clear, Key::Clear]);
        assert!(m.dirty);
        assert!(m.step(ms(t, 1300), &empty()).is_empty());
        assert!(!m.dirty);
    }

    #[test]
    fn never_starts_on_text_or_while_dirty() {
        let t = t0();
        let mut m = ready(t);
        m.command(Cmd::Hold(1), t);
        // Text in the box: cleared first, no Space until it reads empty.
        let out = m.step(ms(t, 300), &claude(&["❯ leftover words"], &[]));
        assert!(keys(&out).is_empty() && m.dirty, "text: no stream, the box is to be cleared");
        let out = m.step(ms(t, 400), &claude(&["❯ leftover words", "  on two rows"], &[]));
        assert_eq!(keys(&out), [Key::Clear, Key::Clear, Key::Clear]);
        assert!(keys(&m.step(ms(t, 450), &claude(&["❯ words"], &[]))).is_empty(), "a gap between rounds");
        assert_eq!(keys(&m.step(ms(t, 600), &claude(&["❯ words"], &[]))), [Key::Clear, Key::Clear]);
        assert_eq!(keys(&m.step(ms(t, 800), &empty())), [Key::Space(KeyEvent::Press)]);
        // Empty already, but no Ctrl+U since: one more round of Ctrl+U before any Space.
        let mut m = ready(t);
        m.dirty = true;
        m.cleared_once = false;
        m.command(Cmd::Hold(2), t);
        assert_eq!(keys(&m.step(ms(t, 500), &empty())), [Key::Clear, Key::Clear]);
        assert_eq!(keys(&m.step(ms(t, 700), &empty())), [Key::Space(KeyEvent::Press)]);
    }

    #[test]
    fn claude_stopping_by_itself_ends_the_stream() {
        // Its one-minute limit: Transcribing while Space is still held. No Space after that.
        let t = t0();
        let mut m = ready(t);
        m.command(Cmd::Hold(10), t);
        m.step(ms(t, 300), &empty());
        m.step(ms(t, 330), &claude(&["❯ "], &["  keep holding…"]));
        m.step(ms(t, 360), &claude(&["❯ "], &["  listening…"]));
        let out = m.step(ms(t, 390), &claude(&["❯ ~words~"], &["  Transcribing…"]));
        assert_eq!(keys(&out), [Key::Space(KeyEvent::Release)]);
        for i in 0..20 {
            let out = m.step(ms(t, 420 + i * 30), &claude(&["❯ words"], &["  dictation stopped after 1m with no new words"]));
            assert!(!keys(&out).contains(&Key::Space(KeyEvent::Repeat)), "no Space after Claude stopped");
        }
        // Warmed up, then idle for 150 ms: stopped too (dropped: it never recorded).
        let mut m = ready(t);
        m.command(Cmd::Hold(11), t);
        m.step(ms(t, 300), &empty());
        m.step(ms(t, 330), &claude(&["❯ "], &["  keep holding…"]));
        assert_eq!(keys(&m.step(ms(t, 360), &empty())), [Key::Space(KeyEvent::Repeat)]);
        assert_eq!(keys(&m.step(ms(t, 520), &empty())), [Key::Space(KeyEvent::Release)]);
    }

    #[test]
    fn listening_then_idle_stops_at_once() {
        let t = t0();
        let mut m = ready(t);
        m.command(Cmd::Hold(13), t);
        m.step(ms(t, 300), &empty());
        m.step(ms(t, 330), &claude(&["❯ "], &["  keep holding…"]));
        m.step(ms(t, 360), &claude(&["❯ "], &["  listening…"]));
        // The transcript is in and Claude is idle: Space up in this same step, no Repeat.
        let out = m.step(ms(t, 365), &claude(&["❯ the words"], &[]));
        assert_eq!(keys(&out), [Key::Space(KeyEvent::Release)]);
        assert!(!keys(&m.step(ms(t, 400), &claude(&["❯ the words"], &[]))).contains(&Key::Space(KeyEvent::Repeat)));
    }

    #[test]
    fn warmup_then_idle_says_recording_didnt_start() {
        // The Windows case: Claude took the hold, then went idle without recording or a notice.
        let t = t0();
        let mut m = ready(t);
        m.command(Cmd::Hold(14), t);
        m.step(ms(t, 300), &empty());
        m.step(ms(t, 330), &claude(&["❯ "], &["  keep holding…"]));
        m.step(ms(t, 360), &claude(&["❯ "], &[]));
        let out = m.step(ms(t, 520), &claude(&["❯ "], &[]));
        assert_eq!(keys(&out), [Key::Space(KeyEvent::Release)]);
        assert_eq!(events(&out), [Event::Problem(Problem::NotStarted)]);
        assert_eq!(events(&m.step(ms(t, 1000), &empty())), [Event::Cancelled(14)]);
    }

    #[test]
    fn a_hold_queued_behind_a_wait_is_answered() {
        // Dictation 20 is waiting for its words when 21 is asked for and let go at once.
        let t = t0();
        let mut m = ready(t);
        m.command(Cmd::Hold(20), t);
        m.step(ms(t, 300), &empty());
        m.step(ms(t, 330), &claude(&["❯ "], &["  listening…"]));
        m.command(Cmd::Release, ms(t, 340));
        m.command(Cmd::Hold(21), ms(t, 350));
        let out = m.command(Cmd::Release, ms(t, 360));
        assert_eq!(events(&out), [Event::Done(21, String::new())]);
        // 20's words still come.
        m.step(ms(t, 700), &claude(&["❯ hello"], &[]));
        let out = m.step(ms(t, 1000), &claude(&["❯ hello"], &[]));
        assert_eq!(events(&out), [Event::Done(20, "hello".into())]);
    }

    #[test]
    fn a_short_stream_ends_with_esc() {
        // Two presses then up: Esc, so a transcript before them can't be sent by a double tap.
        let t = t0();
        let mut m = ready(t);
        m.command(Cmd::Hold(12), t);
        m.step(ms(t, 300), &empty());
        m.step(ms(t, 330), &empty());
        assert_eq!(keys(&m.command(Cmd::Release, ms(t, 340))), [Key::Space(KeyEvent::Release), Key::Esc]);
    }

    #[test]
    fn released_before_it_started() {
        let t = t0();
        let mut m = Machine::new(t);
        m.command(Cmd::Hold(4), t);
        assert_eq!(events(&m.command(Cmd::Release, ms(t, 50))), [Event::Done(4, String::new())]);
    }

    #[test]
    fn no_voice_in_this_claude() {
        // Spaces type through (the box stays plain and empty-looking): after 1.5 s, it's off.
        let t = t0();
        let mut m = ready(t);
        m.command(Cmd::Hold(6), t);
        m.step(ms(t, 300), &empty());
        let mut out = Vec::new();
        for i in 1..=60 {
            out = m.step(ms(t, 300 + i * 30), &claude(&["❯"], &[]));
            if !events(&out).is_empty() {
                break;
            }
        }
        assert_eq!(events(&out), [Event::Problem(Problem::Unavailable)]);
        assert_eq!(keys(&out), [Key::Space(KeyEvent::Release)]);
        let out = m.step(ms(t, 3000), &claude(&["❯"], &[]));
        assert_eq!(events(&out), [Event::Cancelled(6)]);
        assert_eq!(keys(&out)[0], Key::Clear);
    }

    #[test]
    fn a_notice_ends_the_recording() {
        let t = t0();
        let mut m = ready(t);
        m.command(Cmd::Hold(7), t);
        m.step(ms(t, 300), &empty());
        m.step(ms(t, 330), &claude(&["❯ "], &["  listening…"]));
        let out = m.step(ms(t, 360), &claude(&["❯ "], &["  voice mode needs a claude.ai account · /login to sign in"]));
        assert_eq!(events(&out), [Event::Problem(Problem::NoLogin)]);
        // Space up; only two presses went, so Esc too.
        assert_eq!(keys(&out), [Key::Space(KeyEvent::Release), Key::Esc]);
        // Told once while it stays on screen.
        let out = m.step(ms(t, 1000), &claude(&["❯ ~Try \"x\"~"], &["  voice mode needs a claude.ai account · /login to sign in"]));
        assert_eq!(events(&out), [Event::Done(7, String::new())]);
    }

    #[test]
    fn start_up_trust_login_and_timeout() {
        let t = t0();
        let mut m = Machine::new(t);
        let trust =
            look(&screen(&["Quick safety check: Is this a project you created or one you trust?", "❯ 1. Yes, I trust this folder"]));
        assert!(trust.trust_yes);
        // Claude 2.1.336 selects "No, exit" first: Down, never Enter, until "Yes" is selected.
        let no_first = look(&screen(&[
            "Quick safety check: Is this a project you created or one you trust?",
            "❯ No, exit",
            "  Yes, I trust this folder",
        ]));
        assert!(no_first.trust && !no_first.trust_yes);
        let mut n = Machine::new(t);
        assert_eq!(keys(&n.step(t, &no_first)), [Key::Down]);
        assert!(keys(&n.step(ms(t, 100), &no_first)).is_empty(), "waits for the redraw");
        assert_eq!(keys(&n.step(ms(t, 600), &no_first)), [Key::Down], "still on No: never Enter");
        let yes_now = look(&screen(&[
            "Quick safety check: Is this a project you created or one you trust?",
            "  No, exit",
            "❯ Yes, I trust this folder",
        ]));
        assert_eq!(keys(&n.step(ms(t, 1200), &yes_now)), [Key::Enter]);
        // Boxed between rules, its first row the selected answer: still the question, not a prompt.
        let rule = "─".repeat(60);
        let boxed = look(&screen(&[
            &rule,
            "❯ 1. Yes, I trust this folder",
            "  2. No, continue without these permissions",
            &rule,
            "Quick safety check: Is this a project you created or one you trust?",
        ]));
        assert!(boxed.trust && boxed.prompt.is_none());
        assert_eq!(keys(&m.step(t, &trust)), [Key::Enter]);
        assert!(keys(&m.step(ms(t, 300), &trust)).is_empty(), "one key per 500 ms");
        assert_eq!(events(&m.step(ms(t, 4000), &empty())), [Event::Ready]);
        let mut m = Machine::new(t);
        let login = look(&screen(&["Select login method:"]));
        assert_eq!(events(&m.step(t, &login)), [Event::Failed(Failure::Login)]);
        let mut m = Machine::new(t);
        m.command(Cmd::Hold(9), t);
        let blank = look(&screen(&["", ""]));
        assert!(m.step(ms(t, 29_000), &blank).is_empty());
        assert_eq!(events(&m.step(ms(t, 30_000), &blank)), [Event::Failed(Failure::Timeout), Event::Cancelled(9)]);
        assert!(m.step(ms(t, 31_000), &empty()).is_empty(), "dead stays dead");
    }

    #[test]
    fn composes_at_the_caret() {
        assert_eq!(compose("", 0, " hello world "), ("hello world".into(), 11));
        assert_eq!(compose("fix", 3, "the tests"), ("fix the tests".into(), 13));
        assert_eq!(compose("fix now", 3, "the tests"), ("fix the tests now".into(), 13));
        assert_eq!(compose("fix ", 4, "it"), ("fix it".into(), 6));
        assert_eq!(compose("abc", 1, ""), ("abc".into(), 1));
        assert_eq!(compose("é", 9, "ok"), ("é ok".into(), 4));
    }
}
