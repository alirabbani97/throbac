//! "throbac closed unexpectedly": a runaway tab can use up the PC's memory, and since throbac
//! reopens the same tabs on every start, a restart could walk straight back into it.
//!
//! throbac leaves a `running` marker (pid, start, version, process name) in its config folder
//! while it runs and removes it on every clean exit (window closed, Quit, the update restart, the
//! GPU retry). A marker found at start whose process is gone (or is something else now) means the
//! last run ended unexpectedly; the PC's boot time against its last heartbeat (memguard.rs) tells
//! a crash from a PC restart. Then, before any tab's Claude or shell starts, a prompt offers:
//! start clean (every tab stopped; what the last run left running is ended first), safe mode
//! (tabs start one at a time and for 5 minutes the memory guard acts by itself), or continue as
//! usual. Until it is answered the verdict waits in `unclean.json`, so a restart or a kill while
//! it shows doesn't lose it. A panic also goes to `crash.log` with its backtrace.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use iced::Task;
use iced::font::Weight;
use iced::widget::{button, column, text};
use iced::{Element, Font};
use termcode_core::workspace;

use crate::memguard::{self, Beat};
use crate::resources::bytes;
use crate::theme::p;
use crate::{App, Message, UI_FONT, modal};

/// The marker, the verdict waiting for an answer, and the panic log, in the config folder.
const MARKER: &str = "running";
const PENDING: &str = "unclean.json";
const CRASH_LOG: &str = "crash.log";
/// crash.log past this moves to crash.log.1.
const LOG_MAX: u64 = 2 << 20;
/// Safe mode: the memory guard acts by itself this long; tabs start this far apart.
const SAFE_FOR: Duration = Duration::from_secs(5 * 60);
const STAGGER: Duration = Duration::from_secs(2);

/// What the `running` marker holds.
#[derive(Debug, Clone, PartialEq)]
pub struct Marker {
    pub pid: u32,
    pub started: i64,
    pub version: String,
    /// The process's name (to tell a live throbac from another program on a recycled pid).
    pub name: String,
}

impl Marker {
    fn to_json(&self) -> serde_json::Value {
        serde_json::json!({"pid": self.pid, "started": self.started, "version": self.version, "name": self.name})
    }

    fn from_json(v: &serde_json::Value) -> Option<Marker> {
        Some(Marker {
            pid: u32::try_from(v["pid"].as_u64()?).ok()?,
            started: v["started"].as_i64()?,
            version: v["version"].as_str().unwrap_or_default().to_owned(),
            name: v["name"].as_str().unwrap_or_default().to_owned(),
        })
    }
}

/// How the last run ended, from the marker it left.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Verdict {
    /// It closed cleanly (no marker), or this is the same run after an exec.
    Clean,
    /// Another throbac is running (its marker, its process): no prompt.
    Running,
    /// It ended unexpectedly; `rebooted`: the PC started again since.
    Unclean { rebooted: bool },
}

/// The verdict on a leftover marker (`None`: one that can't be read). `me` / `me_name`: this
/// process; `alive`: the name of the process running under the marker's pid now, if any; `boot`:
/// when the PC started (Unix seconds); `seen`: the last run's last sign of life (its heartbeat,
/// else its start). A run last seen before the PC started can't be running.
pub fn decide(marker: Option<&Marker>, me: u32, me_name: &str, alive: Option<&str>, boot: Option<u64>, seen: i64) -> Verdict {
    let rebooted = boot.is_some_and(|b| i64::try_from(b).unwrap_or(i64::MAX) > seen);
    let Some(m) = marker else { return Verdict::Unclean { rebooted } };
    if rebooted {
        return Verdict::Unclean { rebooted };
    }
    // Linux keeps the pid across exec (the update restart, the GPU retry): this is that run.
    if m.pid == me {
        return Verdict::Clean;
    }
    match alive {
        Some(name) if name == m.name || name == me_name => Verdict::Running,
        _ => Verdict::Unclean { rebooted: false },
    }
}

/// An unexpected end, kept in `unclean.json` until the prompt is answered.
#[derive(Debug, Clone, PartialEq)]
pub struct Unclean {
    pub marker: Option<Marker>,
    /// The run's last heartbeat (only one written by that run).
    pub beat: Option<Beat>,
    pub rebooted: bool,
    /// Its last sign of life (Unix seconds); `beat_seen`: that is a heartbeat, not its start.
    pub seen: i64,
    pub beat_seen: bool,
    /// The error it stopped on, from crash.log.
    pub panic: Option<String>,
}

impl Unclean {
    fn to_json(&self) -> String {
        let beat = self.beat.as_ref().and_then(|b| serde_json::from_str::<serde_json::Value>(&b.to_json()).ok());
        let v = serde_json::json!({
            "marker": self.marker.as_ref().map(Marker::to_json),
            "beat": beat,
            "rebooted": self.rebooted,
            "seen": self.seen,
            "beat_seen": self.beat_seen,
            "panic": self.panic,
        });
        serde_json::to_string_pretty(&v).unwrap_or_default()
    }

    fn from_json(text: &str) -> Option<Unclean> {
        let v: serde_json::Value = serde_json::from_str(text).ok()?;
        Some(Unclean {
            marker: Marker::from_json(&v["marker"]),
            beat: Beat::from_json(&v["beat"]),
            rebooted: v["rebooted"].as_bool()?,
            seen: v["seen"].as_i64()?,
            beat_seen: v["beat_seen"].as_bool().unwrap_or(false),
            panic: v["panic"].as_str().map(str::to_owned),
        })
    }
}

/// An unexpected end to ask about, and what it left running (pid, name).
type Found = (Unclean, Vec<(u32, String)>);

/// Our marker's file and text, once written (removed on a clean exit, written again if an exec
/// fails).
static MINE: OnceLock<(PathBuf, String)> = OnceLock::new();

/// At start, before any tab starts: the last run's verdict (a waiting one first), then this run's
/// marker. Some(the unexpected end to ask about, what it left running) unless it closed cleanly
/// or another throbac runs.
pub fn begin(dir: &Path, started: i64) -> Option<Found> {
    let (found, marker) =
        start(dir, std::process::id(), started, &memguard::version(), termcode_core::procs::boot_time(), &termcode_core::procs::names());
    if let Some(text) = marker {
        let _ = MINE.set((dir.join(MARKER), text));
    }
    found
}

/// `begin`, with this process, the boot time and the running processes given (tests). Returns
/// the verdict to ask about and our marker's text (None: another throbac runs; it keeps its own).
fn start(
    dir: &Path,
    me: u32,
    started: i64,
    version: &str,
    boot: Option<u64>,
    names: &HashMap<u32, String>,
) -> (Option<Found>, Option<String>) {
    let me_name = names.get(&me).cloned().unwrap_or_default();
    let pending = std::fs::read_to_string(dir.join(PENDING)).ok().and_then(|t| Unclean::from_json(&t));
    let mut fresh = None;
    if let Ok(text) = std::fs::read_to_string(dir.join(MARKER)) {
        let marker = serde_json::from_str(&text).ok().and_then(|v| Marker::from_json(&v));
        // Its heartbeat, if that run wrote one (a run that died early leaves an older run's).
        let beat = std::fs::read_to_string(dir.join(memguard::BEAT_FILE))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .and_then(|v| Beat::from_json(&v))
            .filter(|b| marker.as_ref().is_some_and(|m| m.pid == b.pid && m.started == b.started));
        let modified = std::fs::metadata(dir.join(MARKER))
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64);
        let seen = beat.as_ref().map(|b| b.at).or(marker.as_ref().map(|m| m.started)).or(modified).unwrap_or(started);
        let alive = marker.as_ref().and_then(|m| names.get(&m.pid)).map(String::as_str);
        match decide(marker.as_ref(), me, &me_name, alive, boot, seen) {
            // That one asks, if anything is waiting; this copy doesn't.
            Verdict::Running => return (None, None),
            Verdict::Clean => {}
            Verdict::Unclean { rebooted } => {
                let panic = marker.as_ref().and_then(|m| last_panic(dir, m.pid, m.started));
                fresh = Some(Unclean { marker, beat_seen: beat.is_some(), beat, rebooted, seen, panic });
            }
        }
    }
    // An unanswered one stays the one asked about (the run that showed it may have been killed).
    let unclean = match (pending, fresh) {
        (Some(p), _) => Some(p),
        (None, Some(f)) => {
            let _ = std::fs::create_dir_all(dir);
            let _ = termcode_chat::doc::atomic_write(&dir.join(PENDING), f.to_json().as_bytes());
            let local = termcode_chat::usage::local_offset(started) + started;
            let _ = memguard::save_report(&dir.join("reports"), local, "closed", &closed_report(&f, names, me, boot));
            Some(f)
        }
        (None, None) => None,
    };
    let mine = Marker { pid: me, started, version: version.to_owned(), name: me_name }.to_json().to_string();
    let _ = std::fs::create_dir_all(dir);
    if let Err(e) = termcode_chat::doc::atomic_write(&dir.join(MARKER), mine.as_bytes()) {
        crate::log::warn!("crash", "could not write {}: {e}", dir.join(MARKER).display());
    }
    (unclean.map(|u| leftovers_of(u, me, boot, names)), Some(mine))
}

/// What a run left running: its tabs' processes still alive under the same name (not after a PC
/// restart, when every pid is new).
fn leftovers_of(u: Unclean, me: u32, boot: Option<u64>, names: &HashMap<u32, String>) -> Found {
    let rebooted = u.rebooted || boot.is_some_and(|b| i64::try_from(b).unwrap_or(i64::MAX) > u.seen);
    let mut left: Vec<(u32, String)> = Vec::new();
    if !rebooted && let Some(b) = &u.beat {
        for (pid, name) in b.tabs.iter().flat_map(|t| &t.procs) {
            if *pid != me && names.get(pid) == Some(name) && !left.iter().any(|(p, _)| p == pid) {
                left.push((*pid, name.clone()));
            }
        }
    }
    (u, left)
}

/// The prompt was answered: the verdict no longer waits.
fn answered(dir: &Path) {
    let _ = std::fs::remove_file(dir.join(PENDING));
}

/// A clean exit: this run's marker goes (only ours; another copy's stays).
pub fn clean_exit() {
    let Some((path, _)) = MINE.get() else { return };
    let ours = std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .and_then(|v| Marker::from_json(&v))
        .is_some_and(|m| m.pid == std::process::id());
    if ours {
        let _ = std::fs::remove_file(path);
    }
}

/// The exec after a clean exit failed: throbac runs on, so its marker comes back.
pub fn mark_again() {
    if let Some((path, text)) = MINE.get() {
        let _ = termcode_chat::doc::atomic_write(path, text.as_bytes());
    }
}

/// From the panic hook: the panic and a backtrace, appended to crash.log in the config folder
/// (the panic then goes on as before).
pub fn log_panic(what: &str) {
    let Some(dir) = memguard::config_dir() else { return };
    let path = dir.join(CRASH_LOG);
    let _ = std::fs::create_dir_all(&dir);
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > LOG_MAX) {
        let _ = std::fs::rename(&path, dir.join(format!("{CRASH_LOG}.1")));
    }
    let thread = std::thread::current().name().unwrap_or("unnamed").to_owned();
    let trace = std::backtrace::Backtrace::force_capture();
    let entry = format!(
        "=== [{}] pid {} · throbac {} · thread {thread}\n{what}\n--- backtrace\n{trace}\n\n",
        termcode_chat::usage::now(),
        std::process::id(),
        memguard::version()
    );
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        use std::io::Write;
        let _ = f.write_all(entry.as_bytes());
    }
}

/// The last panic process `pid` logged since `since`: its message on one line, at most 240 chars.
fn last_panic(dir: &Path, pid: u32, since: i64) -> Option<String> {
    let log = std::fs::read(dir.join(CRASH_LOG)).ok()?;
    // The tail is enough: the newest entries are last.
    let log = String::from_utf8_lossy(&log[log.len().saturating_sub(256 << 10)..]).into_owned();
    panic_in(&log, pid, since)
}

fn panic_in(log: &str, pid: u32, since: i64) -> Option<String> {
    log.split("=== [")
        .filter_map(|entry| {
            let (head, rest) = entry.split_once('\n')?;
            let (at, head) = head.split_once(']')?;
            let at: i64 = at.parse().ok()?;
            let p: u32 = head.trim().strip_prefix("pid ")?.split_whitespace().next()?.parse().ok()?;
            (p == pid && at >= since).then(|| {
                let what = rest.split("\n--- backtrace").next().unwrap_or_default();
                let line = what.split_whitespace().collect::<Vec<_>>().join(" ");
                if line.chars().count() > 240 { format!("{}…", line.chars().take(239).collect::<String>()) } else { line }
            })
        })
        .last()
}

/// The report saved when an unexpected end is found ("Show the crash report").
fn closed_report(u: &Unclean, names: &HashMap<u32, String>, me: u32, boot: Option<u64>) -> String {
    let local = |t: i64| memguard::stamp(t + termcode_chat::usage::local_offset(t));
    let mut o = String::from("throbac closed unexpectedly\n\n");
    let how = if u.beat_seen { "its last heartbeat" } else { "when it started; no heartbeat from it" };
    o.push_str(&format!("Last sign of life: {} ({how})\n", local(u.seen)));
    o.push_str(&format!("PC restarted since: {}\n", if u.rebooted { "yes" } else { "no" }));
    if let Some(b) = boot {
        o.push_str(&format!("PC started:        {}\n", local(b as i64)));
    }
    if let Some(m) = &u.marker {
        o.push_str(&format!("That run:          pid {} ({}), started {}, throbac {}\n", m.pid, m.name, local(m.started), m.version));
    }
    if let Some(p) = &u.panic {
        o.push_str(&format!("It stopped on:     {p} (more in crash.log)\n"));
    }
    match &u.beat {
        None => o.push_str("\nNo reading from that run.\n"),
        Some(b) => {
            o.push_str(&format!("\nLast reading: throbac app {}; RAM {} in all, {} free\n", bytes(b.own), bytes(b.ram), bytes(b.free)));
            for t in &b.tabs {
                o.push_str(&format!("  {} · {} ({}): {}\n", t.workspace, t.tab, t.kind, bytes(t.mem)));
                for (pid, name) in &t.procs {
                    let now = if !u.rebooted && *pid != me && names.get(pid) == Some(name) { "  still running" } else { "" };
                    o.push_str(&format!("    {name:<28} pid {pid}{now}\n"));
                }
            }
        }
    }
    o
}

/// The prompt, while it waits for an answer.
pub struct Prompt {
    pub unclean: Unclean,
    pub leftovers: Vec<(u32, String)>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Choice {
    Continue,
    Clean,
    Safe,
}

/// Safe mode's queue: tabs not started yet, and when the next may start.
pub struct Safe {
    queue: VecDeque<u64>,
    next: Instant,
}

/// "claude (1234), python (5678)".
fn list(procs: &[(u32, String)]) -> String {
    procs.iter().map(|(pid, name)| format!("{name} ({pid})")).collect::<Vec<_>>().join(", ")
}

/// The prompt's lines: what happened, the last reading, the error, what was left running.
pub fn lines(u: &Unclean, leftovers: &[(u32, String)], when: &dyn Fn(i64) -> String) -> Vec<String> {
    let restarted = if u.rebooted { ", and the PC restarted" } else { "" };
    let mut out = vec![if u.beat_seen {
        format!("throbac closed unexpectedly at {}{restarted}.", when(u.seen))
    } else {
        format!("throbac closed unexpectedly{restarted}. It had started at {}.", when(u.seen))
    }];
    if let Some(b) = &u.beat {
        let biggest =
            b.tabs.first().map(|t| format!("; the biggest tab was {} · {} at {}", t.workspace, t.tab, bytes(t.mem))).unwrap_or_default();
        out.push(format!("Last reading: the throbac app was using {}{biggest}.", bytes(b.own)));
    }
    if let Some(p) = &u.panic {
        out.push(format!("It stopped on an error: {p}"));
    }
    if !leftovers.is_empty() {
        let n = leftovers.len();
        out.push(format!(
            "{n} left running from last time: {}. Start clean and Safe mode end {}.",
            list(leftovers),
            if n == 1 { "it" } else { "them" }
        ));
    }
    out
}

pub fn view<'a>(app: &'a App, pr: &'a Prompt) -> Element<'a, Message> {
    let clock = app.config.clock;
    let when = move |t: i64| crate::sidebar::day_time(t, clock);
    let mut body = column![].spacing(10);
    for l in lines(&pr.unclean, &pr.leftovers, &when) {
        body = body.push(modal::body(l));
    }
    let option = |name: &'static str, what: &'static str| {
        iced::widget::row![
            text(name).size(13).font(Font { weight: Weight::Semibold, ..UI_FONT }).color(p().strong).width(150),
            text(what).size(13).line_height(1.5).color(p().muted)
        ]
        .spacing(10)
    };
    body = body.push(
        column![
            option("Safe mode", "Your tabs start one at a time, a couple of seconds apart. For 5 minutes, a tab that goes over its memory limit or grows fast is put to sleep or stopped without asking."),
            option("Start clean", "Your workspaces open with every tab stopped; each starts when you start it."),
            option("Continue normally", "Everything starts as usual."),
        ]
        .spacing(6),
    );
    let report = button(text("Show the crash report").size(12.5).color(p().mark))
        .padding(0)
        .on_press(Message::OpenReports)
        .style(|_, _| button::Style::default());
    body = body.push(report);
    let buttons = vec![
        modal::action("Continue normally", Message::Crash(Choice::Continue), modal::Kind::Plain),
        modal::action("Start clean", Message::Crash(Choice::Clean), modal::Kind::Plain),
        modal::action("Safe mode", Message::Crash(Choice::Safe), modal::Kind::Primary),
    ];
    modal::must_answer(640.0, "throbac closed unexpectedly".to_owned(), body.into(), buttons)
}

/// Every tab of the open workspaces, the shown one first.
fn open_tabs(app: &App) -> (Vec<u64>, Vec<u64>) {
    let open: Vec<u64> = app.store.workspaces.iter().filter(|w| w.state == workspace::State::Open).map(|w| w.id).collect();
    let mut tabs: Vec<u64> =
        app.store.workspaces.iter().filter(|w| open.contains(&w.id)).flat_map(|w| w.tabs.iter().map(|t| t.id)).collect();
    if let Some(i) = app.shown.and_then(|s| tabs.iter().position(|&t| t == s)) {
        let shown = tabs.remove(i);
        tabs.insert(0, shown);
    }
    (open, tabs)
}

/// The prompt's answer.
pub fn answer(app: &mut App, c: Choice) -> Task<Message> {
    let Some(pr) = app.crash.take() else { return Task::none() };
    if let Some(dir) = memguard::config_dir() {
        answered(&dir);
    }
    let (open, tabs) = open_tabs(app);
    let mut tasks = Vec::new();
    if c != Choice::Continue && !pr.leftovers.is_empty() {
        let n = pr.leftovers.len();
        tasks.push(app.toasts.push(format!("Ending {n} left from last time"), list(&pr.leftovers), false));
        end(pr.leftovers);
    }
    match c {
        Choice::Continue => {
            for ws in open {
                app.start_all(ws);
            }
            app.shown = None;
            app.show();
        }
        Choice::Clean => {
            app.held.extend(tabs.iter().copied());
            let n = tabs.len();
            tasks.push(app.toasts.push(
                "Started clean",
                format!("{n} {} stopped. Press Enter in one to start it.", if n == 1 { "tab is" } else { "tabs are" }),
                false,
            ));
        }
        Choice::Safe => {
            app.held.extend(tabs.iter().copied());
            let now = Instant::now();
            app.safe = Some(Safe { queue: tabs.into(), next: now });
            app.mem.strict_until = Some(now + SAFE_FOR);
            tasks.push(app.toasts.push("Safe mode", "Tabs start one at a time. For 5 minutes, a tab over its memory limit or growing fast is put to sleep or stopped by itself.", false));
        }
    }
    Task::batch(tasks)
}

/// Ends what the last run left running (still under the same name), on a thread.
fn end(procs: Vec<(u32, String)>) {
    std::thread::spawn(move || {
        let now = termcode_core::procs::names();
        for (pid, name) in procs {
            if pid != std::process::id() && now.get(&pid) == Some(&name) {
                let _ = termcode_core::procs::end_process(pid);
            }
        }
    });
}

/// Every second: safe mode starts its next tab when due, and ends once every tab has started and
/// its 5 minutes are over.
pub fn tick(app: &mut App) -> Task<Message> {
    let now = Instant::now();
    let mut next = None;
    if let Some(s) = app.safe.as_mut()
        && now >= s.next
    {
        while let Some(id) = s.queue.pop_front() {
            app.held.remove(&id);
            // Started by the user meanwhile, or closed: skipped.
            let stored =
                app.store.workspaces.iter().filter(|w| w.state == workspace::State::Open).flat_map(|w| &w.tabs).find(|t| t.id == id);
            if let Some(t) = stored.filter(|_| !app.tabs.iter().any(|r| r.id == id)) {
                next = Some(t.clone());
                break;
            }
        }
        s.next = now + STAGGER;
    }
    let mut task = Task::none();
    if let Some(t) = next {
        if let Err(e) = app.start(&t) {
            task = app.toasts.push("Could not start a tab", e, true);
        }
        // The shown tab's new body needs the visibility flag for repaints.
        if app.shown == Some(t.id) {
            app.shown = None;
            app.show();
        }
    }
    if app.safe.as_ref().is_some_and(|s| s.queue.is_empty()) && !app.mem.strict() {
        app.safe = None;
        app.mem.strict_until = None;
        return Task::batch([task, app.toasts.push("Safe mode is over", "The memory guard asks again before it acts.", false)]);
    }
    task
}

/// "Safe mode · 4:12": the status line's quiet note while it lasts.
pub fn indicator(app: &App) -> Option<String> {
    app.safe.as_ref()?;
    let left = app.mem.strict_until.map_or(Duration::ZERO, |u| u.saturating_duration_since(Instant::now())).as_secs();
    Some(format!("Safe mode · {}:{:02}", left / 60, left % 60))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn marker(pid: u32, started: i64) -> Marker {
        Marker { pid, started, version: "1.0.0".into(), name: "throbac".into() }
    }

    #[test]
    fn verdicts() {
        let m = marker(100, 1000);
        let boot = Some(500);
        // Gone: crashed (or killed); the PC has been up since before it.
        assert_eq!(decide(Some(&m), 200, "throbac", None, boot, 1030), Verdict::Unclean { rebooted: false });
        // Its pid is something else now: crashed.
        assert_eq!(decide(Some(&m), 200, "throbac", Some("bash"), boot, 1030), Verdict::Unclean { rebooted: false });
        // Another throbac (under its recorded name, or ours): running, no prompt.
        assert_eq!(decide(Some(&m), 200, "throbac", Some("throbac"), boot, 1030), Verdict::Running);
        assert_eq!(decide(Some(&marker(100, 1000)), 200, "termcode-iced", Some("termcode-iced"), boot, 1030), Verdict::Running);
        // The PC started after its last sign of life: rebooted, whatever runs under that pid.
        assert_eq!(decide(Some(&m), 200, "throbac", Some("throbac"), Some(2000), 1030), Verdict::Unclean { rebooted: true });
        // Our own pid: Linux exec'd this run (update restart, GPU retry).
        assert_eq!(decide(Some(&m), 100, "throbac", Some("throbac"), boot, 1030), Verdict::Clean);
        // …unless the PC restarted in between (a recycled pid).
        assert_eq!(decide(Some(&m), 100, "throbac", Some("throbac"), Some(2000), 1030), Verdict::Unclean { rebooted: true });
        // An unreadable marker: unclean; no boot time known: not a restart.
        assert_eq!(decide(None, 200, "throbac", None, None, 1030), Verdict::Unclean { rebooted: false });
        assert_eq!(decide(None, 200, "throbac", None, Some(2000), 1030), Verdict::Unclean { rebooted: true });
    }

    #[test]
    fn panics_from_the_log() {
        let log = "=== [900] pid 100 · throbac 1.0 · thread main\npanicked at a.rs:1:1:\nold\n--- backtrace\nx\n\n\
                   === [1010] pid 7 · throbac 1.0 · thread main\npanicked at b.rs:1:1:\nother run\n--- backtrace\nx\n\n\
                   === [1020] pid 100 · throbac 1.0 · thread sampler\npanicked at c.rs:2:3:\nindex out of bounds\n--- backtrace\n  0: x\n\n";
        assert_eq!(panic_in(log, 100, 1000).as_deref(), Some("panicked at c.rs:2:3: index out of bounds"));
        assert_eq!(panic_in(log, 100, 1030), None, "only since that run started");
        assert_eq!(panic_in(log, 5, 0), None);
    }

    fn beat(pid: u32, started: i64, at: i64) -> Beat {
        Beat {
            pid,
            started,
            at,
            version: "1.0.0".into(),
            own: 31 << 30,
            ram: 32 << 30,
            free: 1 << 30,
            tabs: vec![memguard::BeatTab {
                workspace: "my-app".into(),
                tab: "shell".into(),
                kind: "shell".into(),
                mem: 20 << 30,
                procs: vec![(1234, "bash".into()), (5678, "python".into())],
            }],
        }
    }

    #[test]
    fn prompt_lines() {
        let when = |t: i64| format!("T{t}");
        let u = Unclean {
            marker: Some(marker(1, 100)),
            beat: Some(beat(1, 100, 960)),
            rebooted: true,
            seen: 960,
            beat_seen: true,
            panic: None,
        };
        assert_eq!(
            lines(&u, &[], &when),
            [
                "throbac closed unexpectedly at T960, and the PC restarted.",
                "Last reading: the throbac app was using 31.0 GB; the biggest tab was my-app · shell at 20.0 GB."
            ]
        );
        let u = Unclean { beat: None, rebooted: false, seen: 100, beat_seen: false, panic: Some("panicked at x".into()), ..u };
        let left = [(1234, "claude".to_owned()), (5678, "python".to_owned())];
        assert_eq!(
            lines(&u, &left, &when),
            [
                "throbac closed unexpectedly. It had started at T100.",
                "It stopped on an error: panicked at x",
                "2 left running from last time: claude (1234), python (5678). Start clean and Safe mode end them."
            ]
        );
    }

    /// A scratch folder under app/target (never the user's config folder or the system temp).
    fn scratch(name: &str) -> PathBuf {
        let d = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/test-scratch").join(format!("{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// The marker's life: none → written; a dead run's → asked about (kept until answered, a
    /// report saved, its heartbeat trusted only when it is that run's), leftovers by name; a live
    /// throbac's → no prompt and its marker kept.
    #[test]
    fn start_and_answer() {
        let dir = scratch("crash-start");
        let me = 4242;
        let names = HashMap::from([(me, "throbac".to_owned()), (1234, "bash".to_owned()), (5678, "node".to_owned())]);
        let boot = Some(500);
        // First run: nothing to ask; our marker is written.
        let (found, mine) = start(&dir, me, 1000, "1.0.0", boot, &names);
        assert!(found.is_none());
        assert_eq!(Marker::from_json(&serde_json::from_str(&mine.unwrap()).unwrap()).unwrap(), marker(me, 1000));
        // That run "dies" (its pid is gone) after a heartbeat.
        let dead = 9;
        std::fs::write(dir.join(MARKER), marker(dead, 2000).to_json().to_string()).unwrap();
        std::fs::write(dir.join(memguard::BEAT_FILE), beat(dead, 2000, 2090).to_json()).unwrap();
        let (found, _) = start(&dir, me, 3000, "1.0.0", boot, &names);
        let (u, left) = found.expect("asked about");
        assert_eq!((u.rebooted, u.seen, u.beat_seen), (false, 2090, true));
        assert_eq!(left, [(1234, "bash".to_owned())], "python is gone; node isn't what ran there");
        assert!(dir.join(PENDING).exists());
        let reports: Vec<_> = std::fs::read_dir(dir.join("reports")).unwrap().collect();
        assert_eq!(reports.len(), 1);
        // Killed while asking (no tab had started): the next start asks about the same end, not
        // that run's, and saves no second report.
        let later = HashMap::from([(me + 1, "throbac".to_owned()), (1234, "bash".to_owned())]);
        let (again, _) = start(&dir, me + 1, 4000, "1.0.0", boot, &later);
        assert_eq!(again.unwrap(), (u, vec![(1234, "bash".to_owned())]));
        assert_eq!(std::fs::read_dir(dir.join("reports")).unwrap().count(), 1);
        answered(&dir);
        // That run (me + 1) is gone too now, with an older heartbeat that isn't its own, and the
        // PC started after it did.
        let (next, _) = start(&dir, me, 5000, "1.0.0", Some(4500), &names);
        let (u2, left2) = next.unwrap();
        assert_eq!(
            (u2.rebooted, u2.beat_seen, u2.beat.is_none(), left2.len()),
            (true, false, true, 0),
            "PC restarted after its start; no heartbeat of its own"
        );
        answered(&dir);
        // Another throbac runs under the marker: no prompt, its marker stays.
        std::fs::write(dir.join(MARKER), marker(1234, 6000).to_json().to_string()).unwrap();
        let names = HashMap::from([(me, "throbac".to_owned()), (1234, "throbac".to_owned())]);
        let (found, mine) = start(&dir, me, 6100, "1.0.0", boot, &names);
        assert!(found.is_none() && mine.is_none());
        assert_eq!(
            Marker::from_json(&serde_json::from_str(&std::fs::read_to_string(dir.join(MARKER)).unwrap()).unwrap()).unwrap().pid,
            1234
        );
        // A marker that can't be read counts as unclean.
        std::fs::write(dir.join(MARKER), "").unwrap();
        assert!(start(&dir, me, 7000, "1.0.0", boot, &names).0.is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pending_round_trips() {
        let u = Unclean {
            marker: Some(marker(1, 100)),
            beat: Some(beat(1, 100, 130)),
            rebooted: false,
            seen: 130,
            beat_seen: true,
            panic: Some("x".into()),
        };
        assert_eq!(Unclean::from_json(&u.to_json()), Some(u));
        assert_eq!(Unclean::from_json("{}"), None);
    }
}
