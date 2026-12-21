//! The memory guard: a runaway tab can use up the PC's memory and freeze it. With every resource
//! sample (resources.rs, every 2 s) it checks throbac itself (its own processes:
//! the window, terminal hosts, helpers), each running tab's process tree (its Claude or shell and
//! everything started from it) and the PC's free RAM against Settings → Memory guard. Past a
//! limit, or on a spike (fast growth), it says who and how much in a notice, writes a plain-text
//! report into `reports/` in throbac's config folder (for finding the leak), and offers to act:
//! restart throbac, put a Chat tab to sleep, or stop a shell or Native tab's process tree (asking
//! first). It acts by itself only while strict (safe mode, after an unexpected close).
//!
//! Every 30 s it also leaves a heartbeat, `last-run.json`, for the next start to read if this run
//! ends unexpectedly: this run's memory, the biggest tabs, and each tab's processes.
//!
//! `Watch` (the triggers) and `act` (what to do) are pure; the rest ties them to the app.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use iced::Task;
use termcode_chat::settings::MemoryGuard;
use termcode_core::conversation::Item;
use termcode_core::procs::Memory;
use termcode_core::workspace::{self, Kind};

use crate::resources::bytes;
use crate::{App, Body, Message, modal};

const GB: u64 = 1 << 30;
/// Once warned about, a subject is warned about again only after growing this much more (or
/// once it has settled back: under 80% of its limit, no spike).
const AGAIN: u64 = 2 * GB;
/// Reports kept in `reports/` (the newest).
const KEEP: usize = 20;
/// Between heartbeats.
const BEAT_EVERY: Duration = Duration::from_secs(30);
/// The heartbeat, in throbac's config folder.
pub const BEAT_FILE: &str = "last-run.json";
/// The guard's notices, one each: throbac, a tab (the latest), free memory.
const TOAST_OWN: &str = "guard-throbac";
const TOAST_TAB: &str = "guard-tab";
const TOAST_FREE: &str = "guard-free";

/// The limits in bytes, for a PC with `ram` bytes of RAM.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Limits {
    pub own: u64,
    pub tab: u64,
    /// Free RAM under this is low.
    pub free: u64,
    pub spike: u64,
    pub window: Duration,
}

impl Limits {
    pub fn new(g: &MemoryGuard, ram: u64) -> Limits {
        let pct = |p: u32| ram / 100 * u64::from(p);
        Limits {
            own: pct(g.throbac),
            tab: pct(g.tab),
            free: pct(g.free),
            spike: u64::from(g.spike_gb) * GB,
            window: Duration::from_secs(g.spike_secs.into()),
        }
    }
}

/// What an alarm is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Subject {
    Termcode,
    Tab(u64),
    Free,
}

/// One sample's figures: when (any steady clock), throbac's own memory, each running tab's (its
/// process tree's), and the PC's RAM and free RAM. `own_limits`: tabs whose per-tab limit isn't
/// Settings' (their profile's, `profile::tab_limit`), in bytes.
pub struct Reading<'a> {
    pub at: Duration,
    pub own: u64,
    pub tabs: &'a [(u64, u64)],
    pub own_limits: &'a [(u64, u64)],
    pub ram: u64,
    pub free: u64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Trigger {
    /// Over its limit (the limit).
    Over(u64),
    /// Grew this much in this long.
    Spike(u64, Duration),
    /// Free RAM under its floor (the floor).
    Low(u64),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Alarm {
    pub subject: Subject,
    /// The memory it uses (free RAM, for `Free`).
    pub bytes: u64,
    pub trigger: Trigger,
}

/// A reading kept for spikes.
struct Past {
    at: Duration,
    own: u64,
    tabs: HashMap<u64, u64>,
}

/// The triggers, fed one reading per sample (no clock read inside: the reading says when).
/// Over a limit or a spike (growth beyond `spike` within `window`) raises an alarm once; the same
/// subject alarms again only when it has grown another 2 GB, or after it has settled (under 80%
/// of its limit with no spike; free RAM back above 125% of its floor). A gap longer than the
/// window between readings (samples dropped, the PC slept) starts afresh, and a tab that leaves
/// the readings is forgotten.
#[derive(Default)]
pub struct Watch {
    past: VecDeque<Past>,
    warned: HashMap<Subject, u64>,
}

impl Watch {
    pub fn feed(&mut self, r: &Reading, l: &Limits) -> Vec<Alarm> {
        if r.ram == 0 {
            return Vec::new();
        }
        if self.past.back().is_some_and(|p| r.at.saturating_sub(p.at) > l.window) {
            self.past.clear();
            self.warned.clear();
        }
        let present: HashSet<u64> = r.tabs.iter().map(|&(id, _)| id).collect();
        self.warned.retain(|s, _| !matches!(s, Subject::Tab(id) if !present.contains(id)));
        while self.past.front().is_some_and(|p| r.at.saturating_sub(p.at) > l.window) {
            self.past.pop_front();
        }
        self.past.push_back(Past { at: r.at, own: r.own, tabs: r.tabs.iter().copied().collect() });
        let mut out = Vec::new();
        let g = growth(&self.past, r.at, r.own, |p| Some(p.own));
        self.used(Subject::Termcode, r.own, l.own, g, l, &mut out);
        for &(id, mem) in r.tabs {
            let g = growth(&self.past, r.at, mem, |p| p.tabs.get(&id).copied());
            let limit = r.own_limits.iter().find(|t| t.0 == id).map_or(l.tab, |t| t.1);
            self.used(Subject::Tab(id), mem, limit, g, l, &mut out);
        }
        let low = r.free < l.free;
        let alarm = Alarm { subject: Subject::Free, bytes: r.free, trigger: Trigger::Low(l.free) };
        match self.warned.get(&Subject::Free).copied() {
            Some(w) if low && r.free + AGAIN <= w => {
                out.push(alarm);
                self.warned.insert(Subject::Free, r.free);
            }
            Some(_) if r.free > l.free + l.free / 4 => {
                self.warned.remove(&Subject::Free);
            }
            None if low => {
                out.push(alarm);
                self.warned.insert(Subject::Free, r.free);
            }
            _ => {}
        }
        out
    }

    /// A subject warned about and not settled since.
    pub fn warned(&self, s: Subject) -> bool {
        self.warned.contains_key(&s)
    }

    /// Everything warned about and not settled since: throbac first, then tabs (by id), then
    /// free memory (the Resources view's summary lists them).
    pub fn warnings(&self) -> Vec<Subject> {
        let mut v: Vec<Subject> = self.warned.keys().copied().collect();
        v.sort_by_key(|s| match s {
            Subject::Termcode => (0, 0),
            Subject::Tab(id) => (1, *id),
            Subject::Free => (2, 0),
        });
        v
    }

    /// throbac or a tab using `mem` against `limit`, having grown `grew` in `took`.
    fn used(&mut self, s: Subject, mem: u64, limit: u64, (grew, took): (u64, Duration), l: &Limits, out: &mut Vec<Alarm>) {
        let trigger = if mem > limit {
            Some(Trigger::Over(limit))
        } else if grew > l.spike {
            Some(Trigger::Spike(grew, took))
        } else {
            None
        };
        match (self.warned.get(&s).copied(), trigger) {
            (Some(w), Some(t)) if mem >= w + AGAIN => {
                out.push(Alarm { subject: s, bytes: mem, trigger: t });
                self.warned.insert(s, mem);
            }
            (Some(_), None) if mem < limit / 10 * 8 => {
                self.warned.remove(&s);
            }
            (None, Some(t)) => {
                out.push(Alarm { subject: s, bytes: mem, trigger: t });
                self.warned.insert(s, mem);
            }
            _ => {}
        }
    }
}

/// How much `now` is above the lowest reading in the window, and how long ago that was.
fn growth(past: &VecDeque<Past>, at: Duration, now: u64, get: impl Fn(&Past) -> Option<u64>) -> (u64, Duration) {
    past.iter()
        .filter_map(|p| Some((get(p)?, p.at)))
        .min_by_key(|&(m, _)| m)
        .map_or((0, Duration::ZERO), |(m, when)| (now.saturating_sub(m), at.saturating_sub(when)))
}

/// Who an alarm is about (free memory is no one: it is only warned about).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Who {
    Termcode,
    Chat,
    Native,
    Shell,
}

impl Who {
    pub fn label(self) -> &'static str {
        match self {
            Who::Termcode => "throbac",
            Who::Chat => "Claude Chat",
            Who::Native => "Claude Native",
            Who::Shell => "shell",
        }
    }
}

/// What the guard can do about an alarm.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Act {
    /// Restart throbac (the update restart: busy tabs are listed first).
    Restart,
    /// Put a Chat tab to sleep (its Claude closed, the conversation kept).
    Sleep,
    /// End a shell or Native tab's process tree (the tab stays, stopped).
    Stop,
}

/// What to do about an alarm about `who`, and whether to do it without asking. The one place
/// this is decided: `strict` is safe mode's first minutes today (a workspace that opts in could
/// pass it later). throbac itself is never restarted without asking.
pub fn act(who: Who, strict: bool) -> (Act, bool) {
    match who {
        Who::Termcode => (Act::Restart, false),
        Who::Chat => (Act::Sleep, strict),
        Who::Native | Who::Shell => (Act::Stop, strict),
    }
}

/// "3.1 GB in 28 s".
fn spike_words(grew: u64, took: Duration) -> String {
    format!("{} in {} s", bytes(grew), took.as_secs().max(1))
}

/// An alarm in words: the notice's title (`who` is the subject's name) and the report's line.
pub fn words(a: &Alarm, who: &str, ram: u64) -> (String, String) {
    let share = |limit: u64| if ram == 0 { 0 } else { (limit as f64 / ram as f64 * 100.0).round() as u64 };
    match a.trigger {
        Trigger::Over(limit) => (
            format!("{who} is using {}", bytes(a.bytes)),
            format!("{who} is using {}, over its limit of {} ({}% of {} RAM)", bytes(a.bytes), bytes(limit), share(limit), bytes(ram)),
        ),
        Trigger::Spike(grew, took) => {
            (format!("{who} grew {}", spike_words(grew, took)), format!("{who} grew {} (now {})", spike_words(grew, took), bytes(a.bytes)))
        }
        Trigger::Low(floor) => (
            format!("Free memory is down to {}", bytes(a.bytes)),
            format!("Free memory is down to {}, under {} ({}% of {} RAM)", bytes(a.bytes), bytes(floor), share(floor), bytes(ram)),
        ),
    }
}

/// One process in a report.
pub struct ProcLine {
    pub pid: u32,
    pub name: String,
    pub mem: u64,
}

/// One tab in a report: what runs in it (None: stopped or asleep) and notes (its conversation's
/// size, its scrollback).
pub struct TabLines {
    pub workspace: String,
    pub name: String,
    pub kind: &'static str,
    pub state: &'static str,
    pub mem: Option<u64>,
    pub procs: Vec<ProcLine>,
    pub notes: Vec<String>,
}

/// A memory report: plain text for finding where memory went.
pub struct Report {
    /// When, in Unix seconds, and the local offset then.
    pub at: i64,
    pub offset: i64,
    pub why: Vec<String>,
    pub version: String,
    pub os: String,
    pub memory: Option<Memory>,
    pub own: Vec<ProcLine>,
    pub tabs: Vec<TabLines>,
    pub notes: Vec<String>,
}

/// "2026-12-02 16:11:05" for a local time in seconds.
pub fn stamp(local: i64) -> String {
    let (y, m, d) = crate::autocontinue::civil(local.div_euclid(86_400));
    let s = local.rem_euclid(86_400);
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}", s / 3600, s % 3600 / 60, s % 60)
}

fn procs_text(out: &mut String, list: &[ProcLine], indent: &str) {
    for p in list {
        out.push_str(&format!("{indent}{:<28} pid {:<8} {:>10}\n", p.name, p.pid, bytes(p.mem)));
    }
}

impl Report {
    pub fn text(&self) -> String {
        let mut o = String::new();
        o.push_str("throbac memory report\n\n");
        o.push_str(&format!("Time:     {} (local)\n", stamp(self.at + self.offset)));
        o.push_str(&format!("Version:  {}\n", self.version));
        o.push_str(&format!("OS:       {}\n", self.os));
        if let Some(m) = &self.memory {
            o.push_str(&format!("RAM:      {} in all, {} free\n", bytes(m.ram), bytes(m.avail)));
            let commit = if cfg!(windows) { "Commit:  " } else { "With swap:" };
            o.push_str(&format!("{commit} {} limit, {} left\n", bytes(m.limit), bytes(m.free)));
        }
        o.push_str("\nWhy:\n");
        for w in &self.why {
            o.push_str(&format!("  {w}\n"));
        }
        let own: u64 = self.own.iter().map(|p| p.mem).sum();
        o.push_str(&format!(
            "\nthrobac itself: {} in {} (its window, terminal hosts, split shells, helpers)\n",
            bytes(own),
            procs(self.own.len())
        ));
        procs_text(&mut o, &self.own, "  ");
        let mut ws = None;
        for t in &self.tabs {
            if ws != Some(&t.workspace) {
                ws = Some(&t.workspace);
                o.push_str(&format!("\nWorkspace {}\n", t.workspace));
            }
            let mem = t.mem.map_or(String::new(), |m| format!(": {} in {}", bytes(m), procs(t.procs.len())));
            o.push_str(&format!("  {} ({}, {}){mem}\n", t.name, t.kind, t.state));
            procs_text(&mut o, &t.procs, "    ");
            for n in &t.notes {
                o.push_str(&format!("    {n}\n"));
            }
        }
        if !self.notes.is_empty() {
            o.push('\n');
            for n in &self.notes {
                o.push_str(&format!("{n}\n"));
            }
        }
        o
    }
}

/// Rough bytes of text in a JSON value: its strings and keys, 8 per number.
fn value_bytes(v: &serde_json::Value) -> usize {
    use serde_json::Value;
    match v {
        Value::Null | Value::Bool(_) => 4,
        Value::Number(_) => 8,
        Value::String(s) => s.len(),
        Value::Array(a) => a.iter().map(value_bytes).sum(),
        Value::Object(o) => o.iter().map(|(k, v)| k.len() + value_bytes(v)).sum(),
    }
}

/// An item's kind and rough text bytes.
fn item_size(i: &Item) -> (String, usize) {
    match i {
        Item::User { text, .. } => ("your message".into(), text.len()),
        Item::Assistant { text, .. } => ("Claude's reply".into(), text.len()),
        Item::Thinking { text, .. } => ("thinking".into(), text.len()),
        Item::Tool(t) => {
            (format!("{} call", t.name), value_bytes(&t.input) + t.partial.len() + t.result.as_ref().map_or(0, |r| value_bytes(&r.content)))
        }
        Item::Request { tool_name, input, reply, .. } => {
            (format!("{tool_name} request"), value_bytes(input) + reply.as_ref().map_or(0, value_bytes))
        }
        Item::Compacted { .. } => ("compaction".into(), 0),
    }
}

/// A conversation's size: its items, their rough text bytes, and the five largest
/// (number, kind, bytes), largest first.
pub fn conversation(items: &[Item]) -> (usize, usize, Vec<(usize, String, usize)>) {
    let mut sized: Vec<(usize, String, usize)> =
        items.iter().enumerate().map(|(n, i)| (n, item_size(i))).map(|(n, (k, b))| (n, k, b)).collect();
    let total = sized.iter().map(|s| s.2).sum();
    sized.sort_by_key(|s| std::cmp::Reverse(s.2));
    sized.truncate(5);
    (items.len(), total, sized)
}

/// "YYYYMMDD-HHMMSS" for a local time: report file names sort by time.
fn file_stamp(local: i64) -> String {
    let (y, m, d) = crate::autocontinue::civil(local.div_euclid(86_400));
    let s = local.rem_euclid(86_400);
    format!("{y:04}{m:02}{d:02}-{:02}{:02}{:02}", s / 3600, s % 3600 / 60, s % 60)
}

/// Writes `text` as `<dir>/<time>-<kind>.txt` and keeps the newest 20 reports.
pub fn save_report(dir: &Path, local: i64, kind: &str, text: &str) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let base = file_stamp(local);
    let mut path = dir.join(format!("{base}-{kind}.txt"));
    let mut n = 1;
    while path.exists() {
        n += 1;
        path = dir.join(format!("{base}-{kind}-{n}.txt"));
    }
    std::fs::write(&path, text)?;
    prune(dir, KEEP);
    Ok(path)
}

/// Removes all but the newest `keep` reports (by name, which is by time).
fn prune(dir: &Path, keep: usize) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut names: Vec<PathBuf> =
        rd.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.extension().is_some_and(|x| x == "txt")).collect();
    names.sort();
    let n = names.len().saturating_sub(keep);
    for old in &names[..n] {
        let _ = std::fs::remove_file(old);
    }
}

/// throbac's config folder: `~/.config/throbac`, `%APPDATA%\throbac`.
pub fn config_dir() -> Option<PathBuf> {
    Some(termcode_core::platform::config_home()?.join("throbac"))
}

/// Where reports go.
pub fn reports_dir() -> Option<PathBuf> {
    Some(config_dir()?.join("reports"))
}

/// "1 process", "3 processes".
fn procs(n: usize) -> String {
    format!("{n} {}", if n == 1 { "process" } else { "processes" })
}

/// A tab in the heartbeat: where, what, its memory and its processes (root first).
#[derive(Debug, Clone, PartialEq)]
pub struct BeatTab {
    pub workspace: String,
    pub tab: String,
    pub kind: String,
    pub mem: u64,
    pub procs: Vec<(u32, String)>,
}

/// The heartbeat: this run (pid, start), when it was written, the version, throbac's own
/// memory, the PC's RAM and free RAM, and every running tab, biggest first.
#[derive(Debug, Clone, PartialEq)]
pub struct Beat {
    pub pid: u32,
    pub started: i64,
    pub at: i64,
    pub version: String,
    pub own: u64,
    pub ram: u64,
    pub free: u64,
    pub tabs: Vec<BeatTab>,
}

/// Processes listed per tab in the heartbeat.
const BEAT_PROCS: usize = 32;

impl Beat {
    pub fn to_json(&self) -> String {
        let tabs: Vec<serde_json::Value> = self
            .tabs
            .iter()
            .map(|t| serde_json::json!({"workspace": t.workspace, "tab": t.tab, "kind": t.kind, "mem": t.mem, "procs": t.procs.iter().take(BEAT_PROCS).map(|(pid, name)| serde_json::json!([pid, name])).collect::<Vec<_>>()}))
            .collect();
        let v = serde_json::json!({"pid": self.pid, "started": self.started, "at": self.at, "version": self.version, "own": self.own, "ram": self.ram, "free": self.free, "tabs": tabs});
        serde_json::to_string_pretty(&v).unwrap_or_default()
    }

    /// The heartbeat as `to_json` wrote it; None when it isn't one.
    pub fn from_json(v: &serde_json::Value) -> Option<Beat> {
        let tabs = v["tabs"]
            .as_array()?
            .iter()
            .map(|t| BeatTab {
                workspace: t["workspace"].as_str().unwrap_or_default().to_owned(),
                tab: t["tab"].as_str().unwrap_or_default().to_owned(),
                kind: t["kind"].as_str().unwrap_or_default().to_owned(),
                mem: t["mem"].as_u64().unwrap_or(0),
                procs: t["procs"].as_array().map_or_else(Vec::new, |l| {
                    l.iter().filter_map(|p| Some((u32::try_from(p[0].as_u64()?).ok()?, p[1].as_str()?.to_owned()))).collect()
                }),
            })
            .collect();
        Some(Beat {
            pid: u32::try_from(v["pid"].as_u64()?).ok()?,
            started: v["started"].as_i64()?,
            at: v["at"].as_i64()?,
            version: v["version"].as_str().unwrap_or_default().to_owned(),
            own: v["own"].as_u64().unwrap_or(0),
            ram: v["ram"].as_u64().unwrap_or(0),
            free: v["free"].as_u64().unwrap_or(0),
            tabs,
        })
    }
}

/// The guard's place in the app.
pub struct State {
    pub watch: Watch,
    /// Readings are timed from here.
    epoch: Instant,
    /// This run's start (Unix seconds), and the last heartbeat.
    pub started: i64,
    beat: Option<Instant>,
    /// The tab the tab notice is about.
    tab_toast: Option<u64>,
    /// While safe mode's strict minutes run: acts without asking.
    pub strict_until: Option<Instant>,
}

impl State {
    pub fn new() -> State {
        State {
            watch: Watch::default(),
            epoch: Instant::now(),
            started: termcode_chat::usage::now(),
            beat: None,
            tab_toast: None,
            strict_until: None,
        }
    }

    pub fn strict(&self) -> bool {
        self.strict_until.is_some_and(|u| Instant::now() < u)
    }
}

/// "1.0.0 (abc1234)": the version and the installed commit.
pub fn version() -> String {
    let v = crate::update::version().unwrap_or(crate::whatsnew::VERSION);
    match crate::update::installed() {
        Some(i) => format!("{v} ({})", i.short()),
        None => format!("{v} (local build)"),
    }
}

/// A running tab's kind, as the guard names it.
fn who(app: &App, id: u64) -> Option<Who> {
    let running = app.tabs.iter().find(|t| t.id == id)?;
    let stored = app.store.workspaces.iter().flat_map(|w| &w.tabs).find(|t| t.id == id)?;
    Some(match (&running.body, &stored.kind) {
        (Body::Chat(_), _) => Who::Chat,
        (Body::Term(_), Kind::Claude(_)) => Who::Native,
        (Body::Term(_), Kind::Shell) => Who::Shell,
    })
}

/// "my-app · main": a tab's workspace and name.
pub fn label(app: &App, id: u64) -> String {
    let home = modal::home();
    app.store
        .workspaces
        .iter()
        .find_map(|w| w.tabs.iter().find(|t| t.id == id).map(|t| format!("{} · {}", w.name, crate::tab_name(t, &home))))
        .unwrap_or_else(|| "A tab".to_owned())
}

/// A tab's process tree (root first) with names, from the latest sample.
pub fn tree(app: &App, id: u64) -> Vec<(u32, String)> {
    let Some(u) = &app.resources else { return Vec::new() };
    let Some((pids, _)) = u.tabs.get(&id) else { return Vec::new() };
    pids.iter().filter_map(|pid| Some((*pid, u.sample.procs.get(pid)?.name.clone()))).collect()
}

/// The running tabs the guard watches (not sleeping Chat tabs), with their tree's memory.
fn watched(app: &App) -> Vec<(u64, u64)> {
    let Some(u) = &app.resources else { return Vec::new() };
    app.tabs
        .iter()
        .filter(|t| !matches!(&t.body, Body::Chat(s) if s.asleep || s.chat.exited.is_some()))
        .filter_map(|t| Some((t.id, u.tabs.get(&t.id)?.1.mem)))
        .collect()
}

/// After each sample (`memory`: the PC's, read with it): the heartbeat when it's due, then the
/// triggers; notices, a report and (in safe mode) acts for what they raise.
pub fn sampled(app: &mut App, memory: Option<Memory>) -> Task<Message> {
    if app.mem.beat.is_none_or(|b| b.elapsed() >= BEAT_EVERY) {
        app.mem.beat = Some(Instant::now());
        beat(app, memory);
    }
    let strict = app.mem.strict();
    let Some(m) = memory.filter(|_| app.config.memory_guard.on || strict) else { return Task::none() };
    let Some(own) = app.resources.as_ref().map(|u| u.own.1.mem) else { return Task::none() };
    let tabs = watched(app);
    let g = &app.config.memory_guard;
    let own_limits: Vec<(u64, u64)> = tabs
        .iter()
        .filter_map(|t| {
            let pct = crate::profile::tab_limit(app.store.profile_of(t.0), g.tab, strict);
            (pct != g.tab).then_some((t.0, m.ram / 100 * u64::from(pct)))
        })
        .collect();
    let limits = Limits::new(g, m.ram);
    let reading = Reading { at: app.mem.epoch.elapsed(), own, tabs: &tabs, own_limits: &own_limits, ram: m.ram, free: m.avail };
    let alarms = app.mem.watch.feed(&reading, &limits);
    // Settled: its notice goes.
    if !app.mem.watch.warned(Subject::Termcode) {
        app.toasts.remove(TOAST_OWN);
    }
    if !app.mem.watch.warned(Subject::Free) {
        app.toasts.remove(TOAST_FREE);
    }
    if app.mem.tab_toast.is_some_and(|id| !app.mem.watch.warned(Subject::Tab(id))) {
        app.mem.tab_toast = None;
        app.toasts.remove(TOAST_TAB);
    }
    if alarms.is_empty() {
        return Task::none();
    }
    let mut lines = Vec::new();
    let mut tasks = Vec::new();
    let mut asks: Vec<(u64, Who, String, u64)> = Vec::new();
    for a in &alarms {
        // The log names tabs by id (a tab's name can come from its conversation).
        let named = match a.subject {
            Subject::Termcode => "throbac".to_owned(),
            Subject::Tab(id) => format!("tab {id}"),
            Subject::Free => String::new(),
        };
        crate::log::warn!("memory", "memory guard: {}", words(a, &named, m.ram).1);
        match a.subject {
            Subject::Termcode => {
                let (title, line) = words(a, "The throbac app", m.ram);
                lines.push(line);
                // Always asks (`act`): restarting stops every tab.
                let restart = act(Who::Termcode, strict).0 == Act::Restart && crate::update::installed().is_some();
                let body = if restart {
                    "Restarting throbac frees it; your tabs resume where they were. A report is saved."
                } else {
                    "Closing and reopening throbac frees it; your tabs resume where they were. A report is saved."
                };
                let action = restart.then(|| ("Restart throbac".to_owned(), Message::RestartApp));
                app.toasts.set(TOAST_OWN, title, body, true, None, action);
                app.toasts.set_link(TOAST_OWN, "Show report", Message::OpenReports);
            }
            Subject::Tab(id) => {
                let name = label(app, id);
                let (title, line) = words(a, &name, m.ram);
                lines.push(line);
                let Some(kind) = who(app, id) else { continue };
                match act(kind, strict) {
                    (Act::Sleep, true) if movable(app, id) => {
                        tasks.push(sleep_tab(app, id));
                        tasks.push(app.toasts.push(
                            format!("Safe mode put {name} to sleep"),
                            format!("{title}. Its conversation stays; your next message starts Claude again."),
                            true,
                        ));
                    }
                    (Act::Stop, true) if movable(app, id) => {
                        stop_tab(app, id);
                        tasks.push(app.toasts.push(
                            format!("Safe mode stopped {name}"),
                            format!("{title}. The tab stays; Enter starts it again."),
                            true,
                        ));
                    }
                    _ => asks.push((id, kind, title, a.bytes)),
                }
            }
            Subject::Free => {
                let (title, line) = words(a, "", m.ram);
                lines.push(line);
                // The low-memory notice (commit, "the paging file is too small") says it already.
                if app.mem_low {
                    continue;
                }
                let biggest = tabs
                    .iter()
                    .max_by_key(|t| t.1)
                    .filter(|t| t.1 >= GB)
                    .map(|&(id, mem)| format!(" The biggest tab is {} at {}.", label(app, id), bytes(mem)));
                let body = format!(
                    "Under {}% of this PC's {}.{} A report is saved.",
                    app.config.memory_guard.free,
                    bytes(m.ram),
                    biggest.unwrap_or_default()
                );
                app.ram_alert(&title, &body);
                app.toasts.set(TOAST_FREE, title, body, true, None, None);
                app.toasts.set_link(TOAST_FREE, "Show report", Message::OpenReports);
            }
        }
    }
    // Tabs to ask about: one notice, about the biggest, naming the others.
    asks.sort_by_key(|a| std::cmp::Reverse(a.3));
    if let Some((id, kind, title, _)) = asks.first().cloned() {
        let others: Vec<String> = asks[1..].iter().map(|(id, _, _, mem)| format!("{} ({})", label(app, *id), bytes(*mem))).collect();
        let also = if others.is_empty() { String::new() } else { format!(" Also: {}.", others.join(", ")) };
        let (body, action) = match act(kind, false).0 {
            Act::Sleep => (
                "Sleeping it closes its Claude and keeps the conversation; your next message starts it again.",
                Some(("Sleep it".to_owned(), Message::GuardSleep(id))),
            ),
            Act::Stop => (
                "Stopping it ends it and everything started from it; the tab stays.",
                Some(("Stop it…".to_owned(), Message::GuardStopAsk(id))),
            ),
            Act::Restart => ("", None),
        };
        app.toasts.set(TOAST_TAB, title, format!("{body}{also} A report is saved."), true, None, action);
        app.toasts.set_link(TOAST_TAB, "Show report", Message::OpenReports);
        app.mem.tab_toast = Some(id);
    }
    let report = report(app, lines, Some(m));
    tasks.push(write_report(report, "memory"));
    tasks.push(app.toasts.tick());
    Task::batch(tasks)
}

/// A tab the guard may sleep or stop now: not changing view, restarting or mid-rewind.
fn movable(app: &App, id: u64) -> bool {
    !app.switching.contains(&id) && !app.rewind_runs.contains_key(&id)
}

/// Writes a report off the UI thread.
pub fn write_report(r: Report, kind: &'static str) -> Task<Message> {
    let Some(dir) = reports_dir() else { return Task::none() };
    crate::off_thread(move || {
        if let Err(e) = save_report(&dir, r.at + r.offset, kind, &r.text()) {
            crate::log::error!("memory", "could not save a report in {}: {e}", dir.display());
        }
        None
    })
}

/// Writes the heartbeat off the UI thread.
fn beat(app: &App, m: Option<Memory>) {
    let Some(dir) = config_dir() else { return };
    let Some(u) = &app.resources else { return };
    let home = modal::home();
    let live: HashSet<u64> = watched(app).into_iter().map(|(id, _)| id).collect();
    let mut tabs = Vec::new();
    for w in &app.store.workspaces {
        for t in w.tabs.iter().filter(|t| live.contains(&t.id)) {
            let Some(kind) = who(app, t.id) else { continue };
            let Some((pids, total)) = u.tabs.get(&t.id).filter(|(p, _)| !p.is_empty()) else { continue };
            let procs = pids.iter().filter_map(|pid| Some((*pid, u.sample.procs.get(pid)?.name.clone()))).collect();
            tabs.push(BeatTab {
                workspace: w.name.clone(),
                tab: crate::tab_name(t, &home),
                kind: kind.label().to_owned(),
                mem: total.mem,
                procs,
            });
        }
    }
    tabs.sort_by_key(|t| std::cmp::Reverse(t.mem));
    let b = Beat {
        pid: std::process::id(),
        started: app.mem.started,
        at: termcode_chat::usage::now(),
        version: version(),
        own: u.own.1.mem,
        ram: m.map_or(0, |m| m.ram),
        free: m.map_or(0, |m| m.avail),
        tabs,
    };
    let json = b.to_json();
    std::thread::spawn(move || {
        let _ = std::fs::create_dir_all(&dir);
        if let Err(e) = termcode_chat::doc::atomic_write(&dir.join(BEAT_FILE), json.as_bytes()) {
            crate::log::warn!("memory", "could not write {}: {e}", dir.join(BEAT_FILE).display());
        }
    });
}

/// The report for now: why, the PC, throbac's own processes, and every workspace's tabs with
/// their processes, conversation sizes and scrollback.
pub fn report(app: &App, why: Vec<String>, memory: Option<Memory>) -> Report {
    let at = termcode_chat::usage::now();
    let u = app.resources.as_ref();
    let line = |pid: &u32| u.and_then(|u| u.sample.procs.get(pid)).map(|p| ProcLine { pid: *pid, name: p.name.clone(), mem: p.mem });
    let mut own: Vec<ProcLine> = u.map(|u| u.own.0.iter().filter_map(line).collect()).unwrap_or_default();
    own.sort_by_key(|p| std::cmp::Reverse(p.mem));
    let home = modal::home();
    let mut tabs = Vec::new();
    for w in app.store.workspaces.iter().filter(|w| w.state == workspace::State::Open) {
        for t in &w.tabs {
            let running = app.tabs.iter().find(|r| r.id == t.id);
            let kind = match (running.map(|r| &r.body), &t.kind) {
                (Some(Body::Chat(_)), _) => "Claude Chat",
                (_, Kind::Claude(c)) if running.is_none() && c.view == workspace::View::Chat => "Claude Chat",
                (_, Kind::Claude(_)) => "Claude Native",
                (_, Kind::Shell) => "shell",
            };
            let (state, mut notes) = match running.map(|r| &r.body) {
                None => ("stopped", Vec::new()),
                Some(Body::Chat(s)) => {
                    let (n, size, top) = conversation(&s.chat.conv.items);
                    let mut notes = vec![format!(
                        "conversation: {n} items, about {} of text, {} rows laid out",
                        bytes(size as u64),
                        s.doc.borrow().len()
                    )];
                    if !top.is_empty() {
                        let list: Vec<String> = top.iter().map(|(i, k, b)| format!("#{i} {k} {}", bytes(*b as u64))).collect();
                        notes.push(format!("largest items: {}", list.join(", ")));
                    }
                    if !s.images.is_empty() {
                        notes.push(format!("{} images attached to the draft", s.images.len()));
                    }
                    (
                        if s.asleep {
                            "asleep"
                        } else if s.chat.exited.is_some() {
                            "ended"
                        } else {
                            "running"
                        },
                        notes,
                    )
                }
                Some(Body::Term(term)) => ("running", vec![format!("scrollback: {} lines", term.scroll_state().1)]),
            };
            if let Some(sp) = app.splits.get(&t.id) {
                notes.push(format!("split shell scrollback: {} lines", sp.term.scroll_state().1));
            }
            let (mem, procs) = match u.and_then(|u| u.tabs.get(&t.id)).filter(|(p, _)| !p.is_empty()) {
                Some((pids, total)) => (Some(total.mem), pids.iter().filter_map(line).collect()),
                None => (None, Vec::new()),
            };
            tabs.push(TabLines { workspace: w.name.clone(), name: crate::tab_name(t, &home), kind, state, mem, procs, notes });
        }
    }
    let notes = vec![format!(
        "Held by throbac: {} image thumbnails, {} asset details, {} repo summaries, {} split shells, {} toasts{}.",
        app.thumbs.len(),
        app.asset_info.len(),
        app.repos.len(),
        app.splits.len(),
        app.toasts.count(),
        if app.popup.is_some() { ", a pop-up Claude" } else { "" }
    )];
    Report {
        at,
        offset: termcode_chat::usage::local_offset(at),
        why,
        version: version(),
        os: format!("{} {}", std::env::consts::OS, std::env::consts::ARCH),
        memory,
        own,
        tabs,
        notes,
    }
}

/// "Sleep it": the Chat tab's Claude closes (the conversation stays); if it hasn't ended after the
/// view change's grace it is killed, and what it started that is still running is ended.
pub fn sleep_tab(app: &mut App, id: u64) -> Task<Message> {
    if !movable(app, id) {
        return app.toasts.push("Not now", "This tab is restarting its Claude: try again in a moment.", false);
    }
    let tree = tree(app, id);
    let Some(s) = app.chat_mut(id).filter(|s| !s.asleep) else { return Task::none() };
    s.settle();
    s.sleep();
    app.toasts.remove(TOAST_TAB);
    crate::toast::after(crate::SWITCH_GRACE, Message::GuardSlept(id, tree))
}

/// After a guard sleep's grace: its Claude is killed if still running, then the rest of its tree.
pub fn slept(app: &mut App, id: u64, tree: Vec<(u32, String)>) -> Task<Message> {
    if let Some(s) = app.chat_mut(id).filter(|s| s.asleep && s.chat.exited.is_none()) {
        s.chat.kill();
    }
    end_rest(tree);
    Task::none()
}

/// "Stop it" (after its question): the tab stops (its terminal hung up and killed), then what
/// it started that is still running is ended.
pub fn stop_tab(app: &mut App, id: u64) {
    let tree = tree(app, id);
    if app.stop(|t| t == id) == 0 {
        return;
    }
    app.toasts.remove(TOAST_TAB);
    end_rest(tree);
}

/// Ends the processes of a stopped tab's tree that are still running under the same name (a
/// recycled pid has another name), on a thread, after the hang-up has had a moment.
fn end_rest(tree: Vec<(u32, String)>) {
    if tree.is_empty() {
        return;
    }
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(500));
        let now = termcode_core::procs::names();
        let me = std::process::id();
        for (pid, name) in tree {
            if pid != me && now.get(&pid) == Some(&name) {
                let _ = termcode_core::procs::end_process(pid);
            }
        }
    });
}

/// The question before "Stop it": what it is using and what ends.
pub fn stop_question(app: &App, id: u64) -> (String, String) {
    let name = label(app, id);
    let tree = tree(app, id);
    let mem = app.resources.as_ref().and_then(|u| u.tabs.get(&id)).map_or(0, |t| t.1.mem);
    let what = if matches!(who(app, id), Some(Who::Native)) { "its Claude" } else { "its shell" };
    let mut names: Vec<&str> = tree.iter().map(|(_, n)| n.as_str()).collect();
    names.dedup();
    let list = if names.is_empty() { String::new() } else { format!(" ({})", names.join(", ")) };
    (
        format!("Stop {name}?"),
        format!(
            "It is using {}. This ends {what} and everything started from it: {} {}{list}. Anything unsaved in them is lost. The tab stays, and Enter starts it again.",
            bytes(mem),
            tree.len(),
            if tree.len() == 1 { "process" } else { "processes" }
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const RAM: u64 = 32 * GB;

    /// The tests' figures are worked out for a 40% tab limit (the default before 2.13.0).
    fn limits() -> Limits {
        Limits::new(&MemoryGuard { tab: 40, ..MemoryGuard::default() }, RAM)
    }

    fn at(s: u64) -> Duration {
        Duration::from_secs(s)
    }

    /// Feeds one reading: throbac's memory, the tabs', free RAM.
    fn feed(w: &mut Watch, s: u64, own: u64, tabs: &[(u64, u64)], free: u64) -> Vec<(Subject, Trigger)> {
        w.feed(&Reading { at: at(s), own, tabs, own_limits: &[], ram: RAM, free }, &limits())
            .into_iter()
            .map(|a| (a.subject, a.trigger))
            .collect()
    }

    #[test]
    fn limits_from_settings() {
        let l = limits();
        assert_eq!((l.own, l.tab, l.free, l.spike, l.window), (RAM / 100 * 15, RAM / 100 * 40, RAM / 100 * 10, 2 * GB, at(30)));
    }

    #[test]
    fn over_once_until_settled_or_grown() {
        let mut w = Watch::default();
        let free = 16 * GB;
        let l = limits();
        // throbac over 15% (4.8 GB): one alarm.
        assert_eq!(feed(&mut w, 0, 5 * GB, &[], free), [(Subject::Termcode, Trigger::Over(l.own))]);
        assert!(feed(&mut w, 2, 5 * GB, &[], free).is_empty(), "no nagging");
        // Down a little (still above 80% of the limit), up again: quiet.
        assert!(feed(&mut w, 4, 4 * GB, &[], free).is_empty());
        assert!(feed(&mut w, 6, 5 * GB, &[], free).is_empty());
        assert!(w.warned(Subject::Termcode));
        // Another 2 GB: again.
        assert_eq!(feed(&mut w, 8, 7 * GB, &[], free), [(Subject::Termcode, Trigger::Over(l.own))]);
        // Settles under 80% of the limit, once its growth is out of the window: re-armed.
        assert!(feed(&mut w, 40, 3 * GB, &[], free).is_empty());
        assert!(!w.warned(Subject::Termcode));
        assert_eq!(feed(&mut w, 42, 5 * GB, &[], free), [(Subject::Termcode, Trigger::Over(l.own))]);
    }

    #[test]
    fn spikes_within_the_window() {
        let mut w = Watch::default();
        let free = 16 * GB;
        let small = GB / 2;
        assert!(feed(&mut w, 0, small, &[(7, GB)], free).is_empty());
        assert!(feed(&mut w, 10, small, &[(7, 2 * GB)], free).is_empty(), "1 GB is no spike");
        // 1 GB → 3.5 GB within 20 s: a spike (under the tab limit of 12.8 GB).
        let a = feed(&mut w, 20, small, &[(7, 3 * GB + GB / 2)], free);
        assert_eq!(a, [(Subject::Tab(7), Trigger::Spike(2 * GB + GB / 2, at(20)))]);
        assert!(feed(&mut w, 22, small, &[(7, 4 * GB)], free).is_empty(), "the same spike, once");
        // Flat for a window: settled; a new spike alarms again.
        assert!(feed(&mut w, 40, small, &[(7, 4 * GB)], free).is_empty());
        assert!(feed(&mut w, 60, small, &[(7, 4 * GB)], free).is_empty());
        assert!(!w.warned(Subject::Tab(7)));
        assert_eq!(feed(&mut w, 70, small, &[(7, 7 * GB)], free).len(), 1);
        // Slow growth is no spike: 2 GB over 60 s, in steps.
        let mut w = Watch::default();
        for (i, mem) in [1, 2, 3].iter().enumerate() {
            assert!(feed(&mut w, i as u64 * 29, small, &[(8, mem * GB)], free).is_empty());
        }
        // A new tab's first reading is no spike, however big.
        assert!(feed(&mut w, 60, small, &[(8, 3 * GB), (9, 5 * GB)], free).is_empty());
    }

    #[test]
    fn gaps_and_gone_tabs_start_afresh() {
        let mut w = Watch::default();
        let free = 16 * GB;
        assert_eq!(feed(&mut w, 0, GB, &[(1, 13 * GB)], free).len(), 1);
        // The tab leaves (stopped, slept): forgotten; back over its limit, it alarms again.
        assert!(feed(&mut w, 2, GB, &[], free).is_empty());
        assert!(!w.warned(Subject::Tab(1)));
        assert_eq!(feed(&mut w, 4, GB, &[(1, 13 * GB)], free).len(), 1);
        // A gap longer than the window (the PC slept): fresh, so no spike across it either.
        assert!(feed(&mut w, 6, GB, &[(2, GB)], free).is_empty());
        let a = feed(&mut w, 600, GB, &[(1, 13 * GB), (2, 5 * GB)], free);
        assert_eq!(a, [(Subject::Tab(1), Trigger::Over(limits().tab))], "warned again after the gap; tab 2's growth spans it");
    }

    #[test]
    fn free_memory() {
        let mut w = Watch::default();
        let floor = limits().free;
        assert!(feed(&mut w, 0, GB, &[], 4 * GB).is_empty());
        assert_eq!(feed(&mut w, 2, GB, &[], 3 * GB), [(Subject::Free, Trigger::Low(floor))]);
        assert!(feed(&mut w, 4, GB, &[], 2 * GB).is_empty(), "1 GB less: quiet");
        assert_eq!(feed(&mut w, 6, GB, &[], GB / 2).len(), 1, "2 GB less than when warned: again");
        // Back above 125% of the floor (4 GB): re-armed.
        assert!(feed(&mut w, 8, GB, &[], 3 * GB + GB / 2).is_empty());
        assert!(w.warned(Subject::Free));
        assert!(feed(&mut w, 10, GB, &[], 5 * GB).is_empty());
        assert!(!w.warned(Subject::Free));
        // No RAM figure: nothing.
        assert!(w.feed(&Reading { at: at(12), own: 99 * GB, tabs: &[], own_limits: &[], ram: 0, free: 0 }, &limits()).is_empty());
    }

    /// A tab with its own, higher limit (its profile's): over Settings' limit, quiet; its spikes
    /// still alarm, and once settled it is not left warned (no amber row).
    #[test]
    fn own_limit_tabs_alarm_only_on_spikes() {
        let mut w = Watch::default();
        let free = 16 * GB;
        let feed = |w: &mut Watch, s: u64, tabs: &[(u64, u64)]| -> Vec<(Subject, Trigger)> {
            w.feed(&Reading { at: at(s), own: GB, tabs, own_limits: &[(5, u64::MAX)], ram: RAM, free }, &limits())
                .into_iter()
                .map(|a| (a.subject, a.trigger))
                .collect()
        };
        assert_eq!(
            feed(&mut w, 0, &[(5, 20 * GB), (6, 20 * GB)]),
            [(Subject::Tab(6), Trigger::Over(limits().tab))],
            "only the limited tab"
        );
        assert!(feed(&mut w, 10, &[(5, 20 * GB)]).is_empty());
        assert!(!w.warned(Subject::Tab(5)));
        assert_eq!(feed(&mut w, 20, &[(5, 24 * GB)]), [(Subject::Tab(5), Trigger::Spike(4 * GB, at(20)))]);
        for s in [30, 40, 50] {
            assert!(feed(&mut w, s, &[(5, 24 * GB)]).is_empty());
        }
        assert!(!w.warned(Subject::Tab(5)), "settled once the spike is out of the window");
    }

    #[test]
    fn warnings_listed() {
        let mut w = Watch::default();
        assert!(w.warnings().is_empty());
        feed(&mut w, 0, 5 * GB, &[(9, 13 * GB), (4, 14 * GB)], 2 * GB);
        assert_eq!(w.warnings(), [Subject::Termcode, Subject::Tab(4), Subject::Tab(9), Subject::Free]);
    }

    #[test]
    fn acts() {
        assert_eq!(act(Who::Termcode, true), (Act::Restart, false), "never restarts by itself");
        assert_eq!(act(Who::Chat, false), (Act::Sleep, false));
        assert_eq!(act(Who::Chat, true), (Act::Sleep, true));
        assert_eq!(act(Who::Shell, false), (Act::Stop, false));
        assert_eq!(act(Who::Native, true), (Act::Stop, true));
    }

    #[test]
    fn alarm_words() {
        let a = Alarm { subject: Subject::Termcode, bytes: 12 * GB, trigger: Trigger::Over(limits().own) };
        assert_eq!(
            words(&a, "throbac", RAM),
            ("throbac is using 12.0 GB".to_owned(), "throbac is using 12.0 GB, over its limit of 4.8 GB (15% of 32.0 GB RAM)".to_owned())
        );
        let a = Alarm { subject: Subject::Tab(1), bytes: 5 * GB, trigger: Trigger::Spike(3 * GB, at(28)) };
        assert_eq!(words(&a, "my-app · shell", RAM).0, "my-app · shell grew 3.0 GB in 28 s");
        let a = Alarm { subject: Subject::Free, bytes: 2900 << 20, trigger: Trigger::Low(limits().free) };
        assert_eq!(words(&a, "", RAM).0, "Free memory is down to 2.8 GB");
    }

    #[test]
    fn conversation_sizes() {
        use termcode_core::conversation::{Tool, ToolResult};
        let items = vec![
            Item::User { text: "hi".into(), images: 0, uuid: None },
            Item::Assistant { text: "x".repeat(300), done: true },
            Item::Tool(Tool {
                id: "t".into(),
                name: "Bash".into(),
                input: serde_json::json!({"command": "ls"}),
                partial: String::new(),
                result: Some(ToolResult { content: serde_json::json!([{"type": "text", "text": "y".repeat(1000)}]), is_error: false }),
            }),
            Item::Compacted { trigger: None },
        ];
        let (n, total, top) = conversation(&items);
        assert_eq!(n, 4);
        // "command" + "ls" + "type" + "text" + "text" + 1000 y's.
        assert_eq!(top[0], (2, "Bash call".to_owned(), 7 + 2 + 4 + 4 + 4 + 1000));
        assert_eq!(top[1], (1, "Claude's reply".to_owned(), 300));
        assert_eq!(total, 2 + 300 + 1021);
    }

    /// A scratch folder under app/target (never the user's config folder or the system temp).
    fn scratch(name: &str) -> PathBuf {
        let d = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/test-scratch").join(format!("{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn reports_saved_and_pruned() {
        let dir = scratch("memguard-reports");
        let t = 1_764_691_865; // 2025-12-02 16:11:05 UTC
        let p = save_report(&dir, t, "memory", "one").unwrap();
        assert_eq!(p.file_name().unwrap(), "20251202-161105-memory.txt");
        let p2 = save_report(&dir, t, "memory", "two").unwrap();
        assert_eq!(p2.file_name().unwrap(), "20251202-161105-memory-2.txt", "same second: not overwritten");
        for i in 0..25 {
            save_report(&dir, t + 60 + i, "memory", "x").unwrap();
        }
        let mut left: Vec<String> =
            std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        left.sort();
        assert_eq!(left.len(), KEEP);
        assert_eq!(left.last().unwrap(), "20251202-161229-memory.txt", "the newest kept");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn report_text() {
        let r = Report {
            at: 1_764_691_865,
            offset: 3600,
            why: vec!["throbac is using 12.0 GB".into()],
            version: "1.0.0 (abc1234)".into(),
            os: "linux x86_64".into(),
            memory: Some(Memory { free: 3 * GB, limit: 40 * GB, ram: RAM, avail: 2 * GB }),
            own: vec![ProcLine { pid: 10, name: "throbac".into(), mem: 11 * GB }],
            tabs: vec![
                TabLines {
                    workspace: "my-app".into(),
                    name: "main".into(),
                    kind: "Claude Chat",
                    state: "running",
                    mem: Some(GB),
                    procs: vec![ProcLine { pid: 11, name: "claude".into(), mem: GB }],
                    notes: vec!["conversation: 3 items".into()],
                },
                TabLines {
                    workspace: "my-app".into(),
                    name: "shell".into(),
                    kind: "shell",
                    state: "stopped",
                    mem: None,
                    procs: vec![],
                    notes: vec![],
                },
            ],
            notes: vec!["Held by throbac: 0 image thumbnails.".into()],
        };
        let t = r.text();
        assert!(t.contains("Time:     2025-12-02 17:11:05 (local)"));
        assert!(t.contains("RAM:      32.0 GB in all, 2.0 GB free"));
        assert!(t.contains("Why:\n  throbac is using 12.0 GB\n"));
        assert!(t.contains("throbac itself: 11.0 GB in 1 process"));
        assert!(t.contains("\nWorkspace my-app\n  main (Claude Chat, running): 1.0 GB in 1 process\n    claude "));
        assert!(t.contains("    conversation: 3 items\n  shell (shell, stopped)\n"), "{t}");
    }

    #[test]
    fn heartbeat_json() {
        let b = Beat {
            pid: 42,
            started: 100,
            at: 130,
            version: "1.0.0 (local build)".into(),
            own: GB,
            ram: RAM,
            free: 4 * GB,
            tabs: vec![BeatTab {
                workspace: "w".into(),
                tab: "t".into(),
                kind: "shell".into(),
                mem: 2 * GB,
                procs: vec![(7, "bash".into()), (8, "python".into())],
            }],
        };
        let v: serde_json::Value = serde_json::from_str(&b.to_json()).unwrap();
        assert_eq!((v["pid"].as_u64(), v["at"].as_i64(), v["own"].as_u64()), (Some(42), Some(130), Some(GB)));
        assert_eq!(v["tabs"][0]["procs"][1], serde_json::json!([8, "python"]));
        assert_eq!(Beat::from_json(&v), Some(b), "round-trips");
        assert_eq!(Beat::from_json(&serde_json::json!({"pid": 1})), None);
    }
}
