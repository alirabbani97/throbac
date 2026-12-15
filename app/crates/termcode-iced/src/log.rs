//! throbac's own log (agreed with the user 2026-12-04: the whole app): one line per event,
//! `2026-12-04 14:02:11.348 INFO  tabs: started tab 7 (Claude, chat view), pid 41250`, in
//! `throbac.log` in throbac's data folder (`~/.local/share/throbac`, `%APPDATA%\throbac`).
//! Past 5 MB it moves to `throbac.log.1` (one older file kept). Settings → About opens it or
//! copies its end, for sending.
//!
//! The file is only written after `init` (main, once this process is the app: not the status-line
//! or hook helpers, not a second copy, not tests). Before that, and when stderr is a terminal (a
//! run from a shell), lines also go to stderr. The launcher keeps its own capture of stderr for
//! what other code prints (drivers, a panic's raw text), so throbac's lines aren't doubled there.
//!
//! Never logged: prompts, replies, transcripts, dictated words, file contents, account details.
//! Lines say what happened (ids, pids, versions, counts, exit codes, error text).

use std::fmt;
use std::fs::File;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

/// The log's file name in the data folder.
pub const FILE: &str = "throbac.log";
/// Past this the file moves to `throbac.log.1`.
const MAX: u64 = 5 * 1024 * 1024;
/// "Copy log" copies this many of the last lines.
pub const COPY_LINES: usize = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Info,
    Warn,
    Error,
}

impl Level {
    fn name(self) -> &'static str {
        match self {
            Level::Info => "INFO",
            Level::Warn => "WARN",
            Level::Error => "ERROR",
        }
    }
}

/// The open file, its path and how big it is now.
struct Sink {
    path: PathBuf,
    file: Option<File>,
    size: u64,
    max: u64,
}

impl Sink {
    /// Opens `path` for appending; with `rotate`, a file already past `max` moves to `.1` first.
    fn open(path: PathBuf, max: u64, rotate: bool) -> Sink {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if rotate && std::fs::metadata(&path).is_ok_and(|m| m.len() > max) {
            let _ = std::fs::rename(&path, old(&path));
        }
        let file = std::fs::OpenOptions::new().create(true).append(true).open(&path).ok();
        let size = std::fs::metadata(&path).map_or(0, |m| m.len());
        Sink { path, file, size, max }
    }

    /// One whole line (or entry) in one write; past `max` the file moves to `.1` first.
    fn append(&mut self, line: &str) {
        if self.size > 0 && self.size + line.len() as u64 > self.max {
            self.file = None;
            let _ = std::fs::rename(&self.path, old(&self.path));
            self.file = std::fs::OpenOptions::new().create(true).append(true).open(&self.path).ok();
            self.size = 0;
        }
        if let Some(f) = self.file.as_mut()
            && f.write_all(line.as_bytes()).is_ok()
        {
            self.size += line.len() as u64;
        }
    }
}

/// `throbac.log.1` beside `throbac.log`.
fn old(path: &Path) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(".1");
    PathBuf::from(s)
}

static SINK: OnceLock<Mutex<Sink>> = OnceLock::new();
static ECHO: OnceLock<bool> = OnceLock::new();

/// throbac's data folder (`~/.local/share/throbac`, `%APPDATA%\throbac`), where the log goes.
pub fn dir() -> Option<PathBuf> {
    termcode_core::platform::data_home().map(|d| d.join("throbac"))
}

/// The log file: the one in use, else where it would be.
pub fn path() -> Option<PathBuf> {
    match SINK.get() {
        Some(s) => Some(s.lock().unwrap_or_else(|e| e.into_inner()).path.clone()),
        None => dir().map(|d| d.join(FILE)),
    }
}

/// From now on lines also go to `path` (rotated first when it's past 5 MB). Once per process;
/// `rotate` false for a copy that only adds a line and exits (another copy has the file open).
pub fn init(path: PathBuf, rotate: bool) {
    let _ = SINK.set(Mutex::new(Sink::open(path, MAX, rotate)));
}

/// Writes one entry: to the file once `init` ran, and to stderr before that or when stderr is a
/// terminal. Never fails and never panics (the panic hook calls it).
pub fn write(level: Level, area: &str, msg: fmt::Arguments) {
    let secs = termcode_chat::usage::now();
    let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.subsec_millis());
    let line = format_line(secs + termcode_chat::usage::local_offset(secs), ms, level, area, &msg.to_string());
    let sink = SINK.get();
    if sink.is_none() || *ECHO.get_or_init(|| std::io::stderr().is_terminal()) {
        let _ = std::io::stderr().write_all(line.as_bytes());
    }
    if let Some(s) = sink {
        s.lock().unwrap_or_else(|e| e.into_inner()).append(&line);
    }
}

/// `2026-12-04 14:02:11.348 INFO  tabs: message\n`; a message's later lines are indented under it.
fn format_line(local: i64, ms: u32, level: Level, area: &str, msg: &str) -> String {
    let mut out = format!("{}.{ms:03} {:<5} {area}: ", crate::memguard::stamp(local), level.name());
    for (i, l) in msg.trim_end().lines().enumerate() {
        if i > 0 {
            out.push_str("\n    ");
        }
        out.push_str(l);
    }
    out.push('\n');
    out
}

/// The last `n` lines of the log (reaching into `throbac.log.1` when the file is short), for
/// "Copy log". Empty when there's none yet.
pub fn tail(path: &Path, n: usize) -> String {
    let read = |p: &Path| std::fs::read(p).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
    let now = read(path);
    let mut lines: Vec<&str> = now.lines().collect();
    let before;
    if lines.len() < n {
        before = read(&old(path));
        let mut all: Vec<&str> = before.lines().collect();
        all.append(&mut lines);
        lines = all;
    }
    let from = lines.len().saturating_sub(n);
    let mut s = lines[from..].join("\n");
    if !s.is_empty() {
        s.push('\n');
    }
    s
}

macro_rules! info {
    ($area:expr, $($arg:tt)+) => {
        $crate::log::write($crate::log::Level::Info, $area, format_args!($($arg)+))
    };
}
macro_rules! warning {
    ($area:expr, $($arg:tt)+) => {
        $crate::log::write($crate::log::Level::Warn, $area, format_args!($($arg)+))
    };
}
macro_rules! error {
    ($area:expr, $($arg:tt)+) => {
        $crate::log::write($crate::log::Level::Error, $area, format_args!($($arg)+))
    };
}
// `warn` alone would clash with the built-in lint attribute in this `use`.
pub(crate) use {error, info, warning as warn};

#[cfg(test)]
mod tests {
    use super::*;

    /// A scratch folder under app/target, never the real data folder.
    fn scratch(name: &str) -> PathBuf {
        let d = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/test-tmp").join(format!("log-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn line_format() {
        // 2026-12-04 14:02:11 (local seconds), 7 ms.
        let t = 1_796_392_931;
        assert_eq!(format_line(t, 7, Level::Info, "tabs", "started tab 7"), "2026-12-04 14:02:11.007 INFO  tabs: started tab 7\n");
        assert_eq!(format_line(t, 348, Level::Error, "ui", "a\nb\n"), "2026-12-04 14:02:11.348 ERROR ui: a\n    b\n");
    }

    #[test]
    fn rotates_and_tails() {
        let d = scratch("rotate");
        let path = d.join(FILE);
        std::fs::write(&path, "x".repeat(300)).unwrap();
        // Past the limit at start: moved to .1.
        let mut s = Sink::open(path.clone(), 200, true);
        assert_eq!(std::fs::read_to_string(old(&path)).unwrap().len(), 300);
        assert_eq!(s.size, 0);
        for i in 0..30 {
            s.append(&format!("line {i:02}\n"));
        }
        // 8 bytes a line: 25 fit in 200, then the file moved on.
        assert_eq!(std::fs::read_to_string(&path).unwrap().lines().count(), 5);
        assert_eq!(std::fs::read_to_string(old(&path)).unwrap().lines().next(), Some("line 00"));
        assert_eq!(tail(&path, 3), "line 27\nline 28\nline 29\n");
        // Short: the rest comes from .1.
        assert_eq!(tail(&path, 7), "line 23\nline 24\nline 25\nline 26\nline 27\nline 28\nline 29\n");
        assert_eq!(tail(&d.join("none.log"), 5), "");
        // Not past the limit: kept, appended to.
        let s = Sink::open(path.clone(), 10_000, true);
        assert_eq!(s.size, 40);
        std::fs::remove_dir_all(&d).unwrap();
    }
}
