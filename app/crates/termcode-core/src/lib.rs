//! termcode-core: terminal logic with no UI dependencies.
//!
//! `Terminal` owns a PTY (portable-pty) running the user's shell and an
//! `alacritty_terminal::Term` fed by a parser thread. The UI calls `frame()`
//! to get a render-ready snapshot and sends input through `input()`/`paste()`.

pub mod awake;
pub mod claude;
pub mod conversation;
mod frame;
pub mod gpu;
pub mod machine;
pub mod select;
mod input;
pub mod palette;
pub mod platform;
pub mod procs;
pub mod view;
pub mod workspace;

pub use alacritty_terminal::vte::ansi::Rgb;
pub use frame::{Cursor, CursorShape, Frame, Run};
pub use input::{KITTY_ALL_KEYS, KITTY_DISAMBIGUATE, KITTY_EVENT_TYPES, KeyEvent, Mods, arrows, encode_key, encode_key_event};

use std::io::{Read, Write};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::vte::ansi::Processor;
use anyhow::Result;
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};

/// Things the UI needs to react to. Delivered from background threads.
#[derive(Debug, Clone, PartialEq)]
pub enum Notice {
    /// New content to draw.
    Wakeup,
    Title(String),
    /// The shell exited (PTY closed).
    Exit,
}

type Notify = Arc<dyn Fn(Notice) + Send + Sync>;

/// Terminal size in cells plus cell pixel size (pixels are reported to the PTY and to apps).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Size {
    pub cols: u16,
    pub rows: u16,
    pub cell_width: u16,
    pub cell_height: u16,
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.rows as usize
    }
    fn screen_lines(&self) -> usize {
        self.rows as usize
    }
    fn columns(&self) -> usize {
        self.cols as usize
    }
}

impl Size {
    fn pty(self) -> PtySize {
        PtySize {
            rows: self.rows,
            cols: self.cols,
            pixel_width: self.cols * self.cell_width,
            pixel_height: self.rows * self.cell_height,
        }
    }
}

/// Receives events from `Term` (called while the term lock is held, so it must never lock the term).
#[derive(Clone)]
pub struct Listener {
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    size: Arc<Mutex<Size>>,
    notify: Notify,
}

impl Listener {
    fn write(&self, bytes: &[u8]) {
        let mut w = self.writer.lock().unwrap();
        // A dead PTY surfaces as Notice::Exit from the reader; nothing useful to do with the error here.
        let _ = w.write_all(bytes).and_then(|_| w.flush());
    }
}

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        match event {
            Event::PtyWrite(text) => self.write(text.as_bytes()),
            // shortcut: answers OSC 4/10/11 queries with the default palette, ignoring colors the app
            // changed via OSC 4; answer with the theme's colours if an app ever depends on it.
            Event::ColorRequest(index, format) => self.write(format(palette::default(index)).as_bytes()),
            Event::TextAreaSizeRequest(format) => {
                let s = *self.size.lock().unwrap();
                let ws = WindowSize {
                    num_lines: s.rows,
                    num_cols: s.cols,
                    cell_width: s.cell_width,
                    cell_height: s.cell_height,
                };
                self.write(format(ws).as_bytes());
            }
            Event::Title(t) => (self.notify)(Notice::Title(t)),
            Event::ResetTitle => (self.notify)(Notice::Title("throbac".into())),
            // shortcut: OSC 52 clipboard, bell and mouse-cursor changes are ignored; handle them
            // when a tool needs one.
            _ => {}
        }
    }
}

pub struct Terminal {
    term: Arc<FairMutex<Term<Listener>>>,
    listener: Listener,
    master: Box<dyn MasterPty + Send>,
    child: Arc<Mutex<Box<dyn Child + Send + Sync>>>,
}

impl Terminal {
    /// Spawn `$SHELL` (portable-pty's default program) in a new PTY.
    pub fn spawn(size: Size, notify: impl Fn(Notice) + Send + Sync + 'static) -> Result<Self> {
        let cwd = std::env::current_dir().unwrap_or_default();
        Self::launch(size, &workspace::Launch { program: None, args: Vec::new(), cwd, ..Default::default() }, notify)
    }

    /// Spawn what a workspace tab describes (its shell, or `claude --resume <id>`, ...).
    pub fn launch(size: Size, launch: &workspace::Launch, notify: impl Fn(Notice) + Send + Sync + 'static) -> Result<Self> {
        let pair = native_pty_system().openpty(size.pty())?;
        let child = Arc::new(Mutex::new(pair.slave.spawn_command(command(launch))?));
        drop(pair.slave);
        let reaper = child.clone();

        let mut reader = pair.master.try_clone_reader()?;
        let notify: Notify = Arc::new(notify);
        let listener = Listener {
            writer: Arc::new(Mutex::new(pair.master.take_writer()?)),
            size: Arc::new(Mutex::new(size)),
            notify: notify.clone(),
        };
        let term = Arc::new(FairMutex::new(Term::new(config(launch.scrollback.unwrap_or(SCROLLBACK)), &size, listener.clone())));

        // Reader thread: blocking PTY reads → channel. Kept separate from parsing so the parser can
        // wake up on the synchronized-update (DEC 2026) deadline even when no bytes arrive.
        // Bounded (≤1 MiB in flight) so a flood backpressures the child instead of growing memory.
        let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(16);
        thread::Builder::new().name("pty-reader".into()).spawn(move || {
            let mut buf = vec![0u8; 64 * 1024];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if tx.send(buf[..n].to_vec()).is_err() {
                            break;
                        }
                    }
                }
            }
        })?;

        #[cfg(windows)]
        let exit_notify = notify.clone();
        let parser_term = term.clone();
        thread::Builder::new().name("vt-parser".into()).spawn(move || {
            let mut parser: Processor = Processor::new();
            let mut pacer = Pacer::default();
            loop {
                let sync = parser.sync_timeout().sync_timeout();
                // While a synchronized update is open nothing is announced, so only its deadline counts.
                let deadline = if sync.is_some() { sync } else { pacer.deadline() };
                let msg = match deadline {
                    Some(deadline) => rx.recv_timeout(deadline.saturating_duration_since(Instant::now())),
                    None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
                };
                match msg {
                    Ok(bytes) => {
                        let mut term = parser_term.lock();
                        parser.advance(&mut *term, &bytes);
                        // Drain whatever else is queued under the same lock, bounded so the UI gets a turn.
                        let mut budget: usize = 1 << 20;
                        while budget > 0 {
                            let Ok(more) = rx.try_recv() else { break };
                            budget = budget.saturating_sub(more.len());
                            parser.advance(&mut *term, &more);
                        }
                    }
                    Err(RecvTimeoutError::Timeout) => {
                        if sync.is_some() {
                            parser.stop_sync(&mut *parser_term.lock());
                        }
                    }
                    Err(RecvTimeoutError::Disconnected) => break,
                }
                if parser.sync_timeout().sync_timeout().is_none() && pacer.changed(Instant::now()) {
                    notify(Notice::Wakeup);
                }
            }
            // The PTY closes a moment before the shell is reaped; wait (bounded) so exit_status() is set.
            for _ in 0..100 {
                if !matches!(reaper.lock().unwrap().try_wait(), Ok(None)) {
                    break;
                }
                thread::sleep(Duration::from_millis(10));
            }
            notify(Notice::Exit);
        })?;

        // ConPTY keeps its output pipe open after the program exits (until the PTY is closed), so
        // the reader above never ends on its own: watch the process instead. A second Exit, when
        // the closed tab's reader ends, is ignored by the UI.
        #[cfg(windows)]
        {
            let (watched, notify) = (Arc::downgrade(&child), exit_notify);
            thread::Builder::new().name("pty-exit".into()).spawn(move || {
                loop {
                    let Some(child) = watched.upgrade() else { return };
                    if !matches!(child.lock().unwrap().try_wait(), Ok(None)) {
                        break;
                    }
                    drop(child);
                    thread::sleep(Duration::from_millis(100));
                }
                // Let the program's last output through ConPTY first.
                thread::sleep(Duration::from_millis(200));
                notify(Notice::Exit);
            })?;
        }

        Ok(Self { term, listener, master: pair.master, child })
    }

    /// How the process ended: None while it runs (or if it outlived its PTY).
    pub fn exit_status(&self) -> Option<portable_pty::ExitStatus> {
        self.child.lock().unwrap().try_wait().ok().flatten()
    }

    pub fn pid(&self) -> Option<u32> {
        self.child.lock().unwrap().process_id()
    }

    /// Bytes typed by the user. Snaps the view back to the bottom like other terminals.
    pub fn input(&self, bytes: &[u8]) {
        let mut term = self.term.lock();
        let scrolled_back = term.grid().display_offset() != 0;
        term.scroll_display(Scroll::Bottom);
        drop(term);
        // The view changed without PTY output, so nothing else would trigger a repaint.
        if scrolled_back {
            (self.listener.notify)(Notice::Wakeup);
        }
        self.listener.write(bytes);
    }

    /// The app turned on bracketed paste (DECSET 2004): a pasted newline doesn't run anything.
    pub fn bracketed_paste(&self) -> bool {
        self.term.lock().mode().contains(TermMode::BRACKETED_PASTE)
    }

    pub fn paste(&self, text: &str) {
        let bracketed = self.bracketed_paste();
        self.input(input::paste_bytes(text, bracketed).as_bytes());
    }

    /// Window/tab focus changed: tell apps that asked for focus reports (DECSET 1004).
    pub fn focus(&self, focused: bool) {
        if self.term.lock().mode().contains(TermMode::FOCUS_IN_OUT) {
            self.listener.write(if focused { b"\x1b[I" } else { b"\x1b[O" });
        }
    }

    pub fn resize(&self, size: Size) {
        let mut cur = self.listener.size.lock().unwrap();
        if *cur == size {
            return;
        }
        *cur = size;
        drop(cur);
        self.term.lock().resize(size);
        let _ = self.master.resize(size.pty());
    }

    /// Mouse wheel: scroll history, or send arrow keys to full-screen apps (alternate scroll mode).
    pub fn scroll(&self, lines: i32) {
        let mut term = self.term.lock();
        let mode = *term.mode();
        if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) {
            drop(term);
            let key = match (lines > 0, mode.contains(TermMode::APP_CURSOR)) {
                (true, true) => "\x1bOA",
                (true, false) => "\x1b[A",
                (false, true) => "\x1bOB",
                (false, false) => "\x1b[B",
            };
            self.listener.write(key.repeat(lines.unsigned_abs() as usize).as_bytes());
        } else {
            let before = term.grid().display_offset();
            term.scroll_display(Scroll::Delta(lines));
            let moved = term.grid().display_offset() != before;
            drop(term);
            if moved {
                (self.listener.notify)(Notice::Wakeup);
            }
        }
    }

    /// Keeps `lines` of scrollback from now on, dropping the oldest past it. Not while a
    /// full-screen app shows (its alternate screen): then false and nothing changes.
    pub fn set_scrollback(&self, lines: usize) -> bool {
        set_history(&mut self.term.lock(), lines)
    }

    /// (lines scrolled back, history lines, wheel sends arrow keys to a full-screen app).
    pub fn scroll_state(&self) -> (usize, usize, bool) {
        let term = self.term.lock();
        let arrows = term.mode().contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL);
        (term.grid().display_offset(), term.grid().history_size(), arrows)
    }

    /// Cursor cell (viewport line, column), even when the app hides the cursor.
    pub fn cursor(&self) -> (usize, usize) {
        let term = self.term.lock();
        let p = term.grid().cursor.point;
        ((p.line.0 + term.grid().display_offset() as i32).max(0) as usize, p.column.0)
    }

    /// Mouse reporting modes the app enabled (DECSET 1000/1002/1003/1006), for probes/logging.
    pub fn mouse_mode(&self) -> TermMode {
        *self.term.lock().mode() & (TermMode::MOUSE_MODE | TermMode::SGR_MOUSE)
    }

    /// The app asked for mouse reports (DECSET 1000/1002/1003), so the wheel is its: Claude
    /// Code's full-screen view scrolls its own conversation that way.
    pub fn wants_mouse(&self) -> bool {
        self.term.lock().mode().intersects(TermMode::MOUSE_MODE)
    }

    /// Sends `notches` wheel steps (positive: up) at viewport cell (`line`, `col`) as mouse
    /// reports, in the encoding the app enabled. False (nothing sent) when it didn't ask for them.
    pub fn wheel(&self, notches: i32, line: usize, col: usize) -> bool {
        let mode = *self.term.lock().mode();
        if !mode.intersects(TermMode::MOUSE_MODE) || notches == 0 {
            return false;
        }
        let report = wheel_report(notches > 0, line, col, mode.contains(TermMode::SGR_MOUSE));
        self.listener.write(&report.repeat(notches.unsigned_abs() as usize));
        true
    }

    pub fn app_cursor(&self) -> bool {
        self.term.lock().mode().contains(TermMode::APP_CURSOR)
    }

    /// Kitty keyboard protocol flags the app pushed (0 = legacy key encoding).
    pub fn kitty_flags(&self) -> u8 {
        kitty_flags(*self.term.lock().mode())
    }

    /// Absolute line (as in `select`) of the first visible row.
    pub fn top_line(&self) -> i64 {
        let term = self.term.lock();
        term.grid().history_size() as i64 - term.grid().display_offset() as i64
    }

    /// Find: matches of `query` (ignoring case) in the scrollback and the screen, as absolute
    /// lines (as in `select`), oldest first.
    pub fn find(&self, query: &str) -> Vec<(select::Pos, select::Pos)> {
        let term = self.term.lock();
        let lines = (term.grid().history_size() + term.screen_lines()) as i64;
        select::find(&TermGrid(&term), 0..lines, query)
    }

    /// The first visible absolute line and the rows on screen.
    pub fn view(&self) -> (i64, usize) {
        let term = self.term.lock();
        (term.grid().history_size() as i64 - term.grid().display_offset() as i64, term.screen_lines())
    }

    /// Scrolls the view so absolute line `line` shows, in the middle when it was off screen.
    /// Only the view moves: unlike `scroll`, a full-screen app is never sent arrow keys.
    pub fn show_line(&self, line: i64) {
        let mut term = self.term.lock();
        let (history, rows) = (term.grid().history_size() as i64, term.screen_lines() as i64);
        let offset = term.grid().display_offset() as i64;
        let top = history - offset;
        if (top..top + rows).contains(&line) {
            return;
        }
        let want = (history - (line - rows / 2)).clamp(0, history);
        term.scroll_display(Scroll::Delta((want - offset) as i32));
        drop(term);
        (self.listener.notify)(Notice::Wakeup);
    }

    /// Runs `f` on the grid (scrollback + screen) for selection work.
    pub fn with_grid<R>(&self, f: impl FnOnce(&dyn select::Grid) -> R) -> R {
        f(&TermGrid(&self.term.lock()))
    }

    /// Render-ready snapshot of the visible screen; `focused` false draws a hollow cursor.
    pub fn frame(&self, focused: bool) -> Frame {
        Frame::build(&self.term.lock(), focused)
    }
}

/// The launch's program (default: `$SHELL`; on Windows `platform::default_shell`) with terminal
/// env vars set and Claude Code's session vars removed. On Windows `claude` is found as
/// `platform::pty_argv` says. A saved cwd that no longer exists falls back to throbac's own.
fn command(launch: &workspace::Launch) -> CommandBuilder {
    let mut cmd = match &launch.program {
        Some(program) => {
            #[cfg(windows)]
            let mut c = CommandBuilder::from_argv(platform::pty_argv(program));
            #[cfg(not(windows))]
            let mut c = CommandBuilder::new(program);
            c.args(&launch.args);
            c
        }
        #[cfg(windows)]
        None => CommandBuilder::from_argv(platform::default_shell()),
        #[cfg(not(windows))]
        None => CommandBuilder::new_default_prog(),
    };
    scrub_pty_env(&mut cmd);
    cmd.env("TERM", "xterm-256color");
    cmd.env("COLORTERM", "truecolor");
    cmd.env("TERM_PROGRAM", "throbac");
    for (k, v) in &launch.env {
        cmd.env(k, v);
    }
    if launch.cwd.is_dir() {
        cmd.cwd(&launch.cwd);
    } else if let Ok(cwd) = std::env::current_dir() {
        cmd.cwd(cwd);
    }
    cmd
}

/// When throbac itself was started inside a Claude Code session (CLAUDECODE set), drop that
/// session's CLAUDE* vars so a `claude` in a tab isn't treated as its child (a leaked child-session
/// var disables transcript saving). A normal launch keeps them all: users set some on purpose
/// (CLAUDE_CODE_USE_BEDROCK, ...). CLAUDE_CONFIG_DIR is always kept.
fn scrub_pty_env(cmd: &mut CommandBuilder) {
    let names: Vec<String> = cmd.iter_full_env_as_str().map(|(k, _)| k.to_owned()).collect();
    for k in nested_claude_vars(names.iter().map(String::as_str)) {
        cmd.env_remove(k);
    }
}

/// `scrub_pty_env` for a `std::process::Command` that inherits this process's environment
/// (machine mode, termcode-chat's side questions): one rule for every child.
pub fn scrub_env(cmd: &mut std::process::Command) {
    let names: Vec<String> = std::env::vars_os().filter_map(|(k, _)| k.into_string().ok()).collect();
    for k in nested_claude_vars(names.iter().map(String::as_str)) {
        cmd.env_remove(k);
    }
}

/// Of these environment variable names, the ones a child must not get: every CLAUDE* name except
/// CLAUDE_CONFIG_DIR when CLAUDECODE is among them, else none.
fn nested_claude_vars<'a>(names: impl Iterator<Item = &'a str>) -> Vec<String> {
    let names: Vec<&str> = names.collect();
    if !names.contains(&"CLAUDECODE") {
        return Vec::new();
    }
    names.into_iter().filter(|k| k.starts_with("CLAUDE") && *k != "CLAUDE_CONFIG_DIR").map(str::to_owned).collect()
}

/// Caps repaint requests at one per frame (60 Hz) so a flood can't redraw faster than the screen.
/// A change after a quiet period is announced at once, so typing gets no added latency.
#[derive(Default)]
struct Pacer {
    last: Option<Instant>,
    dirty: bool,
}

const FRAME: Duration = Duration::from_micros(16_667);

impl Pacer {
    /// Something changed (or a deadline passed) at `now`: true when the UI should be told now.
    fn changed(&mut self, now: Instant) -> bool {
        self.dirty = true;
        if self.last.is_some_and(|l| now < l + FRAME) {
            return false;
        }
        self.dirty = false;
        self.last = Some(now);
        true
    }

    /// When a held-back change is due.
    fn deadline(&self) -> Option<Instant> {
        self.last.filter(|_| self.dirty).map(|l| l + FRAME)
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = self.child.lock().unwrap().kill();
    }
}

/// The alacritty grid as a `select::Grid`. Absolute line 0 is the oldest history line.
/// shortcut: once history is full (10k lines) each new line shifts absolute lines by one, so an old
/// selection drifts; track lines dropped from history if that matters.
struct TermGrid<'a>(&'a Term<Listener>);

impl select::Grid for TermGrid<'_> {
    fn cols(&self) -> usize {
        self.0.columns()
    }

    fn row(&self, line: i64) -> Option<(Vec<char>, bool)> {
        let grid = self.0.grid();
        let l = line - grid.history_size() as i64;
        if line < 0 || l >= self.0.screen_lines() as i64 {
            return None;
        }
        let row = &grid[Line(l as i32)];
        let cols = self.0.columns();
        let chars = (0..cols)
            .map(|c| {
                let cell = &row[Column(c)];
                if cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) { '\0' } else { cell.c }
            })
            .collect();
        Some((chars, row[Column(cols - 1)].flags.contains(Flags::WRAPLINE)))
    }
}

/// Lines of scrollback a terminal keeps unless its launch says otherwise.
pub const SCROLLBACK: usize = 10_000;

fn config(scrollback: usize) -> Config {
    // kitty_keyboard: alacritty tracks the app's push/pop/set and answers the CSI ? u query;
    // encode_key does the encoding.
    Config { scrolling_history: scrollback, kitty_keyboard: true, ..Config::default() }
}

/// `term`'s scrollback cut or raised to `lines` (the oldest lines past it are dropped). Not in a
/// full-screen app's alternate screen, whose main screen alacritty keeps out of reach: false.
fn set_history(term: &mut Term<Listener>, lines: usize) -> bool {
    // Not `set_options`: it also re-sends the title, and an unset one would rename the tab.
    if term.mode().contains(TermMode::ALT_SCREEN) {
        return false;
    }
    term.grid_mut().update_history(lines);
    true
}

/// TermMode's kitty bits as the protocol's flag numbers (1, 2, 4, 8, 16).
fn kitty_flags(mode: TermMode) -> u8 {
    [
        TermMode::DISAMBIGUATE_ESC_CODES,
        TermMode::REPORT_EVENT_TYPES,
        TermMode::REPORT_ALTERNATE_KEYS,
        TermMode::REPORT_ALL_KEYS_AS_ESC,
        TermMode::REPORT_ASSOCIATED_TEXT,
    ]
    .into_iter()
    .enumerate()
    .filter(|(_, f)| mode.contains(*f))
    .map(|(i, _)| 1 << i)
    .sum()
}

/// One wheel step as a mouse report (button 64 up, 65 down) at 0-based (`line`, `col`): SGR
/// (`CSI < b ; col ; row M`, DECSET 1006) or the classic `CSI M` with bytes offset by 32, whose
/// coordinates stop at 223.
fn wheel_report(up: bool, line: usize, col: usize, sgr: bool) -> Vec<u8> {
    let button = if up { 64 } else { 65 };
    if sgr {
        return format!("\x1b[<{button};{};{}M", col + 1, line + 1).into_bytes();
    }
    let at = |n: usize| (32 + 1 + n.min(222)) as u8;
    vec![0x1b, b'[', b'M', 32 + button, at(col), at(line)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wheel_reports() {
        assert_eq!(wheel_report(true, 0, 0, true), b"\x1b[<64;1;1M");
        assert_eq!(wheel_report(false, 9, 79, true), b"\x1b[<65;80;10M");
        assert_eq!(wheel_report(true, 4, 2, false), [0x1b, b'[', b'M', 96, 35, 37]);
        assert_eq!(wheel_report(false, 0, 500, false), [0x1b, b'[', b'M', 97, 255, 33], "capped at 223");
    }

    #[test]
    fn env_scrub() {
        let claude_vars = |cmd: &mut CommandBuilder| {
            cmd.env_clear();
            for k in ["CLAUDE_CODE_ENTRYPOINT", "CLAUDE_CODE_USE_BEDROCK", "CLAUDE_PID", "CLAUDE_EFFORT", "CLAUDE_CONFIG_DIR"] {
                cmd.env(k, "1");
            }
            cmd.env("HOME", "/home/x");
        };
        let names = |cmd: &CommandBuilder| {
            let mut v: Vec<String> = cmd.iter_full_env_as_str().map(|(k, _)| k.to_owned()).collect();
            v.sort();
            v
        };
        // Normal launch (no CLAUDECODE): nothing removed.
        let mut cmd = CommandBuilder::new_default_prog();
        claude_vars(&mut cmd);
        scrub_pty_env(&mut cmd);
        assert_eq!(names(&cmd).len(), 6);
        // Launched inside a Claude session: every CLAUDE* var goes except CLAUDE_CONFIG_DIR.
        cmd.env("CLAUDECODE", "1");
        scrub_pty_env(&mut cmd);
        assert_eq!(names(&cmd), ["CLAUDE_CONFIG_DIR", "HOME"]);
    }

    /// A Term without a PTY; what it writes back to the app lands in the returned buffer.
    fn test_term(cols: u16, rows: u16) -> (Term<Listener>, Arc<Mutex<Vec<u8>>>) {
        struct Sink(Arc<Mutex<Vec<u8>>>);
        impl Write for Sink {
            fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(b);
                Ok(b.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let out = Arc::new(Mutex::new(Vec::new()));
        let size = Size { cols, rows, cell_width: 8, cell_height: 16 };
        let listener = Listener {
            writer: Arc::new(Mutex::new(Box::new(Sink(out.clone())))),
            size: Arc::new(Mutex::new(size)),
            notify: Arc::new(|_| {}),
        };
        (Term::new(config(SCROLLBACK), &size, listener), out)
    }

    #[test]
    fn selection_on_real_grid() {
        use select::{Piece, Pos, Selection};
        let (mut term, _) = test_term(10, 3);
        let mut parser: Processor = Processor::new();
        // 14 chars soft-wrap over two rows; the screen is 3 rows, so this already scrolls.
        parser.advance(&mut term, b"abcdefghijklmn\r\nkeep\r\n");
        let sel = Selection {
            pieces: vec![Piece::Text(Pos { line: 0, col: 0 }, Pos { line: 2, col: 9 })],
            lasso: Vec::new(),
        };
        assert_eq!(sel.text(&TermGrid(&term)), "abcdefghijklmn\nkeep");
        parser.advance(&mut term, b"x\r\ny\r\nz\r\n");
        assert_eq!(sel.text(&TermGrid(&term)), "abcdefghijklmn\nkeep", "same text after more output scrolled");
        assert_eq!(select::line_at(&TermGrid(&term), Pos { line: 1, col: 0 }), (Pos { line: 0, col: 0 }, Pos { line: 1, col: 9 }));
    }

    #[test]
    fn kitty_keyboard_stack() {
        let (mut term, out) = test_term(20, 5);
        let mut parser: Processor = Processor::new();
        let mut feed = |bytes: &str| {
            parser.advance(&mut term, bytes.as_bytes());
            kitty_flags(*term.mode())
        };
        let reply = || String::from_utf8(std::mem::take(&mut *out.lock().unwrap())).unwrap();

        assert_eq!(feed("\x1b[?u"), 0);
        assert_eq!(reply(), "\x1b[?0u", "query answered while nothing is pushed");
        assert_eq!(feed("\x1b[>1u"), 1); // Claude Code / fish / neovim style push
        assert_eq!(feed("\x1b[>9u"), 9);
        feed("\x1b[?u");
        assert_eq!(reply(), "\x1b[?9u");
        assert_eq!(feed("\x1b[<u"), 1, "pop restores the previous flags");
        assert_eq!(feed("\x1b[<u"), 0);
        feed("\x1b[?u");
        assert_eq!(reply(), "\x1b[?0u");
    }

    #[test]
    fn launch_commands() {
        use workspace::Launch;
        let dir = std::env::temp_dir();
        let cmd = command(&Launch { program: Some("claude".into()), args: vec!["--resume".into(), "abc".into()], cwd: dir.clone(), ..Default::default() });
        // Windows names the claude it found (claude.exe on PATH, ~\.local\bin, npm's claude.cmd),
        // or `claude` when there's none (as on CI).
        let argv: Vec<String> = cmd.get_argv().iter().map(|a| a.to_string_lossy().into_owned()).collect();
        let program = std::path::Path::new(&argv[0]).file_stem().and_then(|s| s.to_str()).map(str::to_owned);
        assert_eq!((program.as_deref(), &argv[1..]), (Some("claude"), &["--resume".to_owned(), "abc".to_owned()][..]));
        #[cfg(not(windows))]
        assert_eq!(argv[0], "claude");
        assert_eq!(cmd.get_cwd().map(std::path::PathBuf::from), Some(dir));
        assert_eq!(cmd.get_env("TERM_PROGRAM").and_then(|v| v.to_str()), Some("throbac"));
        // Shell tab: the default program; a vanished folder falls back to throbac's cwd.
        let cmd = command(&Launch { program: None, args: vec![], cwd: "/nonexistent/gone".into(), ..Default::default() });
        #[cfg(not(windows))]
        assert!(cmd.is_default_prog());
        #[cfg(windows)]
        assert_eq!(cmd.get_argv(), &platform::default_shell());
        assert_eq!(cmd.get_cwd().map(std::path::PathBuf::from), std::env::current_dir().ok());
    }

    #[test]
    fn pacer_caps_at_one_per_frame() {
        let mut p = Pacer::default();
        let t0 = Instant::now();
        assert!(p.changed(t0), "first change goes out at once");
        assert!(!p.changed(t0 + Duration::from_millis(5)), "held back inside the frame");
        assert_eq!(p.deadline(), Some(t0 + FRAME));
        assert!(p.changed(t0 + FRAME), "released at the deadline");
        assert_eq!(p.deadline(), None);
        assert!(p.changed(t0 + FRAME * 3), "after a quiet period: immediate");
    }

    /// A smaller scrollback drops the oldest lines and caps what comes after; a larger one lets
    /// it grow again. In the alternate screen nothing changes.
    #[test]
    fn scrollback_cut_and_raised() {
        let (mut term, _) = test_term(10, 3);
        let mut parser: Processor = Processor::new();
        let fill = |n: usize| (0..n).map(|i| format!("{i}\r\n")).collect::<String>();
        parser.advance(&mut term, fill(50).as_bytes());
        assert!(term.grid().history_size() > 40);
        assert!(set_history(&mut term, 20));
        assert_eq!(term.grid().history_size(), 20);
        parser.advance(&mut term, fill(50).as_bytes());
        assert_eq!(term.grid().history_size(), 20, "capped from now on");
        assert!(set_history(&mut term, 100));
        parser.advance(&mut term, fill(50).as_bytes());
        assert_eq!(term.grid().history_size(), 70);
        parser.advance(&mut term, b"\x1b[?1049h");
        assert!(!set_history(&mut term, 5), "a full-screen app's screen: left alone");
        parser.advance(&mut term, b"\x1b[?1049l");
        assert_eq!(term.grid().history_size(), 70);
    }

    #[test]
    fn scrollback_moves_notify() {
        let (tx, rx) = mpsc::channel();
        let size = Size { cols: 20, rows: 5, cell_width: 8, cell_height: 16 };
        let t = Terminal::spawn(size, move |n| {
            let _ = tx.send(n);
        })
        .unwrap();
        let fill: String = (0..50).map(|i| format!("{i}\r\n")).collect();
        Processor::<alacritty_terminal::vte::ansi::StdSyncHandler>::new().advance(&mut *t.term.lock(), fill.as_bytes());
        // Let the shell's startup output (its own Wakeups) arrive first so only ours remain.
        thread::sleep(std::time::Duration::from_millis(500));
        while rx.try_recv().is_ok() {}

        t.scroll(3);
        assert_eq!(t.term.lock().grid().display_offset(), 3);
        assert!(rx.try_iter().any(|n| n == Notice::Wakeup), "scrollback must request a repaint");
        t.input(b"");
        assert_eq!(t.term.lock().grid().display_offset(), 0);
        assert!(rx.try_iter().any(|n| n == Notice::Wakeup), "snap-to-bottom must request a repaint");
    }

    /// `sh -c "exit N"`; on Windows `cmd.exe /c exit N`, whose Exit comes from the process
    /// watcher (ConPTY keeps the output open).
    #[test]
    fn exit_status_after_exit() {
        let size = Size { cols: 20, rows: 5, cell_width: 8, cell_height: 16 };
        for (code, ok) in [("0", true), ("3", false)] {
            let (tx, rx) = mpsc::channel();
            #[cfg(not(windows))]
            let (program, args) = ("sh", vec!["-c".to_owned(), format!("exit {code}")]);
            #[cfg(windows)]
            let (program, args) = ("cmd.exe", vec!["/d".to_owned(), "/c".to_owned(), format!("exit {code}")]);
            let launch = workspace::Launch { program: Some(program.into()), args, cwd: std::env::temp_dir(), ..Default::default() };
            let t = Terminal::launch(size, &launch, move |n| {
                let _ = tx.send(n);
            })
            .unwrap();
            while rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap() != Notice::Exit {}
            assert_eq!(t.exit_status().map(|s| s.success()), Some(ok), "exit {code}");
        }
    }
}
