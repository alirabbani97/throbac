//! Claude Code updates in the app (the rules are `termcode_chat::claude_update`'s). Claude Code
//! updates itself on disk, but each running `claude` keeps the version it started with. throbac
//! reads the installed version (`claude --version`: at start, every 30 minutes, and when the
//! window comes back, at most every 5 minutes) and the newest release (npm's record, hourly),
//! marks Claude tabs still on an older version with a green ↑ on their Chat | Native switch, and
//! restarts them when asked: resumed on the same session, in the same view. A busy tab asks first
//! (restart anyway, when idle, or not). With Settings' "Restart tabs automatically" on, idle tabs
//! restart by themselves.
//!
//! A restart reuses the paths that already end and start a tab's Claude without two on one
//! session: a Chat tab is put to sleep (its Claude closed, the conversation and draft kept) and
//! woken once the old process has exited; a Native tab is stopped and started again once its
//! process is gone (as Chat | Native does).

use std::collections::HashMap;
use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

use iced::font::Weight;
use iced::widget::{button, column, container, row, scrollable, text};
use iced::{Alignment, Border, Element, Font, Length, Task};
use termcode_chat::claude_update as cu;

use crate::theme::{p, shape};
use crate::{App, Body, Confirm, Message, SWITCH_GRACE, UI_FONT, busy, modal, off_thread, toast};

/// How long `claude --version` may take, and `claude update`.
const VERSION_WAIT: Duration = Duration::from_secs(20);
const UPDATE_WAIT: Duration = Duration::from_secs(10 * 60);
/// The newest release is first asked for this long after start (the start stays quick).
const LATEST_FIRST: Duration = Duration::from_secs(20);
/// The update's toast key.
const UPDATE_TOAST: &str = "claude-update";

#[derive(Debug, Clone)]
pub enum Msg {
    /// `claude --version` answered: the version (None: it didn't run or said nothing readable),
    /// where `claude` is, and which read it was.
    Installed(Option<String>, Option<PathBuf>, u64),
    /// npm's latest version (None: the request failed; tried again in an hour).
    Latest(Option<String>),
    /// Settings → General → Check for updates (with throbac's own): both, now.
    CheckNow,
    /// Restart a tab on the installed version (the ↑, its menu, the palette): asks first when busy.
    Restart(u64),
    /// Restart every outdated tab: the idle ones now, one question about the busy ones.
    RestartAll,
    /// The busy dialog's answers.
    Anyway,
    WhenIdle,
    Skip,
    /// The tab row's "Claude Code … available": its menu; running `claude update`; its result.
    Menu,
    Update,
    Updated(Result<(), String>),
    /// A tab listed in a busy dialog: show it (the dialog closes).
    ShowTab(u64),
}

/// The busy tabs a restart asks about, and whether it came from "Restart all".
#[derive(Debug, Clone, PartialEq)]
pub struct Ask {
    pub tabs: Vec<u64>,
    pub all: bool,
}

pub struct State {
    /// `claude --version`'s last answer, when it was read, and where `claude` is.
    pub installed: Option<String>,
    pub installed_at: Option<SystemTime>,
    pub claude_path: Option<PathBuf>,
    /// npm's latest, and when it was read.
    pub latest: Option<String>,
    pub latest_at: Option<SystemTime>,
    /// The last reads failed: `claude --version` said nothing readable; npm didn't answer.
    pub installed_failed: bool,
    pub latest_failed: bool,
    /// The last read found no `claude` at all: the install steps show until one is found.
    pub missing: bool,
    next_installed: Instant,
    next_latest: Instant,
    reading: bool,
    /// Reads started so far (each answer carries its number).
    reads: u64,
    fetching: bool,
    /// `claude update` runs.
    pub updating: bool,
    /// After `claude update`: the release it was after, and the first read that counts (one
    /// already running when it finished read the old version).
    updated_toward: Option<(String, u64)>,
    /// What an update left installed and the latest it was after, when it stopped short
    /// (offered no more for that release).
    stuck: Option<(String, String)>,
    /// Native-view tabs: the installed version when their Claude started (None until known),
    /// and their last sign of life (a title change, a hook, a key), for the quiet rule.
    native: HashMap<u64, Option<String>>,
    active: HashMap<u64, Instant>,
    /// Tabs to restart once they are idle ("Restart when idle").
    pub queued: Vec<u64>,
    /// The busy dialog's question (shown as `Confirm::ClaudeRestart`).
    pub ask: Option<Ask>,
    /// Automatic restarts onto a version the update guard hasn't checked: the one Chat tab
    /// restarted first; the others wait for its handshake.
    probe: Option<u64>,
}

impl Default for State {
    fn default() -> State {
        let now = Instant::now();
        State {
            installed: None,
            installed_at: None,
            claude_path: None,
            latest: None,
            latest_at: None,
            installed_failed: false,
            missing: false,
            latest_failed: false,
            next_installed: now,
            next_latest: now + LATEST_FIRST,
            reading: false,
            reads: 0,
            fetching: false,
            updating: false,
            updated_toward: None,
            stuck: None,
            native: HashMap::new(),
            active: HashMap::new(),
            queued: Vec::new(),
            ask: None,
            probe: None,
        }
    }
}

impl State {
    /// A newer release than the installed one, to offer ("Claude Code <v> available").
    pub fn available(&self) -> Option<&str> {
        cu::available(self.installed.as_deref(), self.latest.as_deref(), self.stuck.as_ref())
    }

    /// A check (the installed version or the newest release) is running.
    pub fn checking(&self) -> bool {
        self.reading || self.fetching
    }

    /// A Native tab's Claude started: it runs the installed version (filled in by the first
    /// check if that hasn't answered yet).
    pub fn spawned_native(&mut self, id: u64) {
        self.native.insert(id, self.installed.clone());
        self.active.insert(id, Instant::now());
    }

    /// A sign of life from a Native tab (its title changed, a hook, a key).
    pub fn activity(&mut self, id: u64) {
        if let Some(at) = self.active.get_mut(&id) {
            *at = Instant::now();
        }
    }

    /// Tabs stopping or closing: forgotten.
    pub fn forget(&mut self, which: &impl Fn(u64) -> bool) {
        self.native.retain(|t, _| !which(*t));
        self.active.retain(|t, _| !which(*t));
        self.queued.retain(|t| !which(*t));
        if self.probe.is_some_and(which) {
            self.probe = None;
        }
    }
}

/// Runs `cmd` with no input, giving up (and killing it) after `limit`. Its output is read on
/// threads, so a chatty program can't block on a full pipe.
pub(crate) fn run(mut cmd: Command, limit: Duration) -> Result<std::process::Output, String> {
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    let drain = |pipe: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut p) = pipe {
                let _ = p.read_to_end(&mut buf);
            }
            buf
        })
    };
    let out = drain(child.stdout.take().map(|p| Box::new(p) as Box<dyn Read + Send>));
    let err = drain(child.stderr.take().map(|p| Box::new(p) as Box<dyn Read + Send>));
    let until = Instant::now() + limit;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if Instant::now() < until => std::thread::sleep(Duration::from_millis(100)),
            Ok(None) => {
                let _ = termcode_core::procs::kill(&mut child);
                let _ = child.wait();
                return Err(format!("it was still running after {} s", limit.as_secs()));
            }
            Err(e) => return Err(e.to_string()),
        }
    };
    Ok(std::process::Output { status, stdout: out.join().unwrap_or_default(), stderr: err.join().unwrap_or_default() })
}

/// The toast shown while no `claude` is found.
const MISSING: &str = "claude-missing";

/// The missing-Claude-Code toast: its title, its numbered steps, and the install command (shown
/// in Mono, from Anthropic's setup page).
fn missing_steps() -> (&'static str, String, &'static str) {
    let (shell, cmd) = if cfg!(windows) {
        ("PowerShell (Start menu → PowerShell)", "irm https://claude.ai/install.ps1 | iex")
    } else {
        ("a terminal", "curl -fsSL https://claude.ai/install.sh | bash")
    };
    let body = format!(
        "throbac runs Claude Code, which is installed separately. Claude tabs can't start without it.\n1. Open {shell}.\n2. Run the command below (Anthropic's installer).\n3. Run claude once and sign in with your Claude account.\n4. Press Check again."
    );
    ("Claude Code isn't installed", body, cmd)
}

/// Reads the installed version off the UI thread (one read at a time).
fn read_installed(app: &mut App) -> Task<Message> {
    if app.cc.reading {
        return Task::none();
    }
    app.cc.reading = true;
    app.cc.reads += 1;
    let read = app.cc.reads;
    app.cc.next_installed = Instant::now() + cu::INSTALLED_EVERY;
    off_thread(move || {
        let path = termcode_core::platform::claude_path();
        let mut cmd = termcode_core::platform::command("claude");
        cmd.arg("--version");
        let version =
            run(cmd, VERSION_WAIT).ok().filter(|o| o.status.success()).and_then(|o| cu::version_of(&String::from_utf8_lossy(&o.stdout)));
        Some(Message::Cc(Msg::Installed(version, path, read)))
    })
}

/// Asks npm for the newest release off the UI thread. Failures say nothing; the next hour retries.
fn fetch_latest(app: &mut App) -> Task<Message> {
    if app.cc.fetching {
        return Task::none();
    }
    app.cc.fetching = true;
    app.cc.next_latest = Instant::now() + cu::LATEST_EVERY;
    off_thread(|| {
        let latest = crate::update::fetch(cu::REGISTRY_URL, 20).ok().and_then(|b| cu::latest_of(&String::from_utf8_lossy(&b)));
        Some(Message::Cc(Msg::Latest(latest)))
    })
}

/// The Claude Code version tab `id` runs: a Chat tab's from its handshake, a Native tab's as
/// installed when it started. None for shells, sleeping or stopped tabs (they start on the
/// installed version anyway) and while not known.
pub fn running(app: &App, id: u64) -> Option<String> {
    match &app.tabs.iter().find(|t| t.id == id)?.body {
        Body::Chat(s) if !s.asleep && s.chat.exited.is_none() => s.chat.version.clone(),
        Body::Chat(_) => None,
        Body::Term(_) => app.cc.native.get(&id).cloned().flatten(),
    }
}

/// Tab `id` runs an older Claude Code than the installed one (and isn't restarting already).
pub fn outdated(app: &App, id: u64) -> bool {
    !app.switching.contains(&id) && cu::outdated(running(app, id).as_deref(), app.cc.installed.as_deref())
}

/// The running tabs on an older Claude Code, in tab order.
pub fn outdated_tabs(app: &App) -> Vec<u64> {
    app.tabs.iter().map(|t| t.id).filter(|&id| outdated(app, id)).collect()
}

/// The ↑'s tooltip.
pub fn dot_tip(app: &App, id: u64) -> String {
    format!(
        "Claude Code {} → {} installed. Click to restart this tab on it",
        running(app, id).unwrap_or_default(),
        app.cc.installed.as_deref().unwrap_or_default()
    )
}

/// Once a second: the checks that are due, tabs waiting to restart when idle, and (with the
/// setting on) automatic restarts.
pub fn tick(app: &mut App) -> Task<Message> {
    let now = Instant::now();
    let mut tasks = Vec::new();
    if now >= app.cc.next_installed {
        tasks.push(read_installed(app));
    }
    if now >= app.cc.next_latest {
        tasks.push(fetch_latest(app));
    }
    // "Restart when idle": gone, already new, or idle now.
    for id in app.cc.queued.clone() {
        if !app.running(id) || !outdated(app, id) {
            app.cc.queued.retain(|&t| t != id);
        } else if app.own_why(id).is_empty() {
            tasks.push(restart(app, id));
        }
    }
    if app.config.claude_auto_restart {
        tasks.push(auto(app));
    }
    Task::batch(tasks)
}

/// The window regained focus: the installed version again, if the last read is 5 minutes old.
pub fn focused(app: &mut App) -> Task<Message> {
    // Not installed: look again each time, as the user may have just installed it.
    let stale = app.cc.missing || app.cc.installed_at.and_then(|at| at.elapsed().ok()).is_none_or(|d| d >= cu::FOCUS_EVERY);
    if stale { read_installed(app) } else { Task::none() }
}

/// Automatic restarts: outdated tabs the rules allow (`cu::auto_ok`). Never a Chat tab onto a
/// version the update guard failed; onto one it hasn't checked, one Chat tab first, the rest
/// after its handshake. Not the tab you're typing a message in.
fn auto(app: &mut App) -> Task<Message> {
    let Some(installed) = app.cc.installed.clone() else { return Task::none() };
    let checked = app.guard.version == installed;
    // The first tab's handshake came (or it is gone, asleep after a failed start, or no
    // longer behind): the others may go.
    if app.cc.probe.is_some_and(|p| {
        checked
            || !app.running(p)
            || app.tabs.iter().any(|t| t.id == p && matches!(&t.body, Body::Chat(s) if s.asleep))
            || !outdated(app, p) && !app.switching.contains(&p)
    }) {
        app.cc.probe = None;
    }
    let mut tasks = Vec::new();
    for id in outdated_tabs(app) {
        let Some(tab) = app.tabs.iter().find(|t| t.id == id) else { continue };
        let view = match &tab.body {
            Body::Chat(s) => {
                let typing = app.window_focused && app.shown == Some(id) && !s.input.text().trim().is_empty();
                if typing {
                    continue;
                }
                cu::View::Chat
            }
            // A Native tab whose title says nothing (no spinner, no ✳) could be mid-reply
            // without throbac seeing it: left for the user.
            Body::Term(_) if matches!(app.facts(id), busy::Facts::Native { title: busy::Title::Unknown, .. }) => continue,
            Body::Term(_) => cu::View::Native,
        };
        let quiet = app.cc.active.get(&id).map_or(Duration::ZERO, Instant::elapsed);
        if !cu::auto_ok(view, !app.own_why(id).is_empty(), quiet) {
            continue;
        }
        if view == cu::View::Chat {
            if checked && !app.guard.chat_ok() {
                continue;
            }
            if !checked {
                if app.cc.probe.is_some() {
                    continue;
                }
                app.cc.probe = Some(id);
            }
        }
        tasks.push(restart(app, id));
    }
    Task::batch(tasks)
}

/// Restarts tab `id` on the installed Claude Code, resumed on its session in the same view.
/// Nothing for a tab that is stopped, asleep (its next message starts the new one anyway),
/// mid-rewind or already changing view.
pub fn restart(app: &mut App, id: u64) -> Task<Message> {
    app.cc.queued.retain(|&t| t != id);
    if app.switching.contains(&id) || app.rewind_runs.contains_key(&id) {
        return Task::none();
    }
    let Some(i) = app.tabs.iter().position(|t| t.id == id) else { return Task::none() };
    if !matches!(&app.tabs[i].body, Body::Chat(s) if s.asleep) {
        crate::log::info!("claude", "tab {id}: restarting on Claude Code {}", app.cc.installed.as_deref().unwrap_or("(version not known)"));
    }
    match &mut app.tabs[i].body {
        Body::Chat(s) if s.asleep => Task::none(),
        Body::Chat(s) => {
            // Its Claude gets EOF and exits; the Exited handler sees `switching` and wakes the
            // tab (`woke`). The kill after SWITCH_GRACE is the view change's.
            s.settle();
            s.sleep();
            app.switching.push(id);
            toast::after(SWITCH_GRACE, Message::SwitchTimeout(id))
        }
        Body::Term(term) => {
            let pid = term.pid();
            app.tabs.remove(i); // dropping the Terminal ends its claude
            app.native_needs.remove(&id);
            app.switching.push(id);
            crate::when_gone(pid, Message::Restart(id))
        }
    }
}

/// A Chat tab being restarted: its old Claude has exited, so the new one starts (`App::wake`).
/// If it can't, the tab stays asleep and its next message tries again.
pub fn woke(app: &mut App, id: u64) -> Task<Message> {
    app.switching.retain(|&t| t != id);
    if let Some(s) = app.chat_mut(id) {
        s.settle();
    }
    match app.wake(id) {
        Ok(()) => Task::none(),
        Err(e) => {
            crate::log::warn!("claude", "tab {id} didn't restart: {e}");
            let title = app.title(id);
            app.toasts.push(format!("Could not restart {title}"), format!("{e} Your next message in the tab tries again."), true)
        }
    }
}

/// The ↑, the tab menu or the palette: restart now, or ask first when the tab is busy.
fn ask_one(app: &mut App, id: u64) -> Task<Message> {
    app.overlay = None;
    if app.own_why(id).is_empty() {
        return restart(app, id);
    }
    app.cc.ask = Some(Ask { tabs: vec![id], all: false });
    app.confirm = Some(Confirm::ClaudeRestart);
    Task::none()
}

/// Restart all: the idle outdated tabs now, one question about the busy ones.
fn ask_all(app: &mut App) -> Task<Message> {
    app.overlay = None;
    app.palette = None;
    let tabs: Vec<(u64, bool)> = outdated_tabs(app).into_iter().map(|id| (id, !app.own_why(id).is_empty())).collect();
    let (now, busy) = cu::split(&tabs);
    let tasks: Vec<Task<Message>> = now.into_iter().map(|id| restart(app, id)).collect();
    if !busy.is_empty() {
        app.cc.ask = Some(Ask { tabs: busy, all: true });
        app.confirm = Some(Confirm::ClaudeRestart);
    }
    Task::batch(tasks)
}

fn run_update(app: &mut App) -> Task<Message> {
    app.overlay = None;
    app.palette = None;
    if app.cc.updating {
        return Task::none();
    }
    app.cc.updating = true;
    crate::log::info!("claude", "running claude update");
    app.toasts.set(
        UPDATE_TOAST,
        "Updating Claude Code…",
        "Claude Code's own updater (claude update) runs in the background.",
        false,
        None,
        None,
    );
    off_thread(|| {
        let mut cmd = termcode_core::platform::command("claude");
        cmd.arg("update");
        let result = match run(cmd, UPDATE_WAIT) {
            Ok(o) if o.status.success() => Ok(()),
            Ok(o) => {
                let all = format!("{}\n{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
                let tail: Vec<&str> = all.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
                Err(tail[tail.len().saturating_sub(3)..].join("\n"))
            }
            Err(e) => Err(format!("claude update didn't finish: {e}")),
        };
        Some(Message::Cc(Msg::Updated(result)))
    })
}

pub fn update(app: &mut App, m: Msg) -> Task<Message> {
    match m {
        Msg::Installed(version, path, read) => {
            app.cc.reading = false;
            app.cc.installed_at = Some(SystemTime::now());
            app.cc.installed_failed = version.is_none();
            match &version {
                None => crate::log::warn!("claude", "claude --version didn't answer (read {read})"),
                Some(v) if app.cc.installed.as_ref() != Some(v) => {
                    crate::log::info!("claude", "Claude Code {v} installed");
                    // An update (not the first read): voice's hidden Claude runs the old version;
                    // when it isn't dictating it goes, and the next use starts the new one.
                    if app.cc.installed.is_some() && app.voice.dictation.is_none() && app.voice.running() {
                        crate::log::info!("voice", "engine stopped: Claude Code was updated to {v}");
                        app.voice.stop();
                    }
                }
                Some(_) => {}
            }
            app.cc.missing = path.is_none();
            if app.cc.missing {
                crate::log::warn!("claude", "Claude Code isn't installed: no claude found");
                let (title, body, cmd) = missing_steps();
                app.toasts.set(
                    MISSING,
                    title,
                    body,
                    true,
                    Some(cmd.to_owned()),
                    Some(("Check again".to_owned(), Message::Cc(Msg::CheckNow))),
                );
            } else {
                app.toasts.remove(MISSING);
            }
            if path.is_some() {
                app.cc.claude_path = path;
            }
            if let Some(v) = version {
                // Native tabs started before the first answer run this one.
                for known in app.cc.native.values_mut().filter(|k| k.is_none()) {
                    *known = Some(v.clone());
                }
                // An update that left an older version than the release it was after.
                if let Some((toward, _)) = app.cc.updated_toward.take_if(|(_, from)| read >= *from)
                    && cu::newer(&toward, &v)
                {
                    app.cc.stuck = Some((v.clone(), toward));
                }
                app.cc.installed = Some(v);
            }
        }
        Msg::Latest(latest) => {
            app.cc.fetching = false;
            app.cc.latest_failed = latest.is_none();
            match &latest {
                None => crate::log::warn!("claude", "couldn't read the newest Claude Code release from npm"),
                Some(v) if app.cc.latest.as_ref() != Some(v) => crate::log::info!("claude", "newest Claude Code release: {v}"),
                Some(_) => {}
            }
            if latest.is_some() {
                app.cc.latest = latest;
                app.cc.latest_at = Some(SystemTime::now());
            }
        }
        Msg::CheckNow => {
            crate::log::info!("claude", "checking for Claude Code updates (asked)");
            app.cc.next_latest = Instant::now();
            return Task::batch([read_installed(app), fetch_latest(app)]);
        }
        Msg::Restart(id) => return ask_one(app, id),
        Msg::RestartAll => return ask_all(app),
        Msg::Anyway | Msg::WhenIdle | Msg::Skip => {
            app.confirm = None;
            let Some(ask) = app.cc.ask.take() else { return Task::none() };
            match m {
                Msg::Anyway => return Task::batch(ask.tabs.into_iter().map(|id| restart(app, id)).collect::<Vec<_>>()),
                Msg::WhenIdle => {
                    for id in ask.tabs {
                        if !app.cc.queued.contains(&id) {
                            app.cc.queued.push(id);
                        }
                    }
                }
                _ => {}
            }
        }
        Msg::Menu => {
            use crate::menu::Entry;
            let Some(v) = app.cc.available().map(str::to_owned) else { return Task::none() };
            let installed = app.cc.installed.clone().unwrap_or_default();
            app.overlay = Some(crate::menu::Menu::at_pointer(vec![
                Entry::Head(format!("Claude Code {v} is out ({installed} installed)")),
                Entry::item("Update Claude Code", "claude update", (!app.cc.updating).then_some(Message::Cc(Msg::Update))),
            ]));
        }
        Msg::Update => return run_update(app),
        Msg::Updated(result) => {
            app.cc.updating = false;
            match &result {
                Ok(()) => crate::log::info!("claude", "claude update finished"),
                Err(why) => crate::log::warn!("claude", "claude update failed: {}", why.replace('\n', " / ")),
            }
            app.toasts.remove(UPDATE_TOAST);
            return match result {
                Ok(()) => {
                    // The next read is the new version's: if it is still older than the
                    // release, this update stopped short of it.
                    app.cc.updated_toward = app.cc.latest.clone().map(|l| (l, app.cc.reads + 1));
                    if app.cc.reading {
                        app.cc.next_installed = Instant::now();
                    }
                    let read = read_installed(app);
                    let toast = app.toasts.push(
                        "Claude Code is updated",
                        "Open Claude tabs keep the old version until they restart: those show a green ↑ on Chat | Native.",
                        false,
                    );
                    Task::batch([read, toast])
                }
                Err(why) => {
                    app.cc.updated_toward = None;
                    app.cc.stuck = None;
                    let hand = cu::by_hand(app.cc.claude_path.as_deref());
                    let body = if why.is_empty() { hand.to_owned() } else { format!("{why}\n\n{hand}") };
                    app.toasts.push("Claude Code didn't update", body, true)
                }
            };
        }
        Msg::ShowTab(id) => {
            app.confirm = None;
            app.cc.ask = None;
            let at = app.store.workspaces.iter().find_map(|w| w.tabs.iter().position(|t| t.id == id).map(|i| (w.id, i)));
            if let Some((ws, i)) = at {
                return crate::update(app, Message::ShowTab(ws, i));
            }
        }
    }
    Task::none()
}

/// The busy tabs, one row each: workspace · tab, and why it counts as busy. A click shows the
/// tab (and closes the dialog). `why`: `App::busy_why`, or `own_why` when the split shell stays.
pub fn busy_list<'a>(app: &'a App, tabs: &[u64], why: fn(&App, u64) -> Vec<busy::Why>) -> Element<'a, Message> {
    let mut list = column![].spacing(2);
    for &id in tabs {
        let ws = app.store.workspaces.iter().find(|w| w.tabs.iter().any(|t| t.id == id)).map(|w| w.name.clone()).unwrap_or_default();
        let why = busy::line(&why(app, id));
        let why = if why.is_empty() { "idle now".to_owned() } else { why };
        let name = row![
            text(ws).size(12.5).color(p().dim).wrapping(text::Wrapping::None),
            text("·").size(12.5).color(p().dim),
            text(app.title(id))
                .size(12.5)
                .font(Font { weight: Weight::Semibold, ..UI_FONT })
                .color(p().strong)
                .wrapping(text::Wrapping::None),
        ]
        .spacing(6);
        let line = column![name, text(why).size(12).color(p().warn)].spacing(2);
        list = list.push(button(line).width(Length::Fill).padding([5, 10]).on_press(Message::Cc(Msg::ShowTab(id))).style(|_, status| {
            button::Style {
                background: (status == button::Status::Hovered).then_some(iced::Background::Color(p().hover)),
                text_color: p().text,
                border: Border { radius: shape().control.into(), ..Border::default() },
                ..button::Style::default()
            }
        }));
    }
    container(scrollable(list).height(Length::Shrink)).max_height(260.0).into()
}

/// The question before restarting busy tabs on the new Claude Code.
pub fn ask_view<'a>(app: &'a App, ask: &Ask) -> Element<'a, Message> {
    let n = ask.tabs.len();
    let installed = app.cc.installed.clone().unwrap_or_default();
    let (title, lead) = if ask.all {
        (
            format!("Restart {n} busy {} on Claude Code {installed}?", if n == 1 { "tab" } else { "tabs" }),
            "The other outdated tabs restarted. These are working: restarting now stops what they are doing (a reply in progress is lost; background commands end). Click a tab to see it.",
        )
    } else {
        (
            format!("Restart this tab on Claude Code {installed}?"),
            "It is working: restarting now stops what it is doing (a reply in progress is lost; background commands end). The conversation resumes where it was saved.",
        )
    };
    let body = column![modal::body(lead.to_owned()), busy_list(app, &ask.tabs, App::own_why)].spacing(12);
    let skip = if ask.all { "Skip these" } else { "Cancel" };
    let buttons = vec![
        modal::action(skip, Message::Cc(Msg::Skip), modal::Kind::Plain),
        modal::action("Restart anyway", Message::Cc(Msg::Anyway), modal::Kind::Danger),
        modal::action("Restart when idle", Message::Cc(Msg::WhenIdle), modal::Kind::Primary),
    ];
    modal::sized_on(560.0, title, body.into(), buttons, Message::Cc(Msg::Skip))
}

/// The ↑ on a Claude tab's Chat | Native switch while it runs an older Claude Code.
pub fn dot<'a>(app: &App, id: u64) -> Option<Element<'a, Message>> {
    if !outdated(app, id) {
        return None;
    }
    let face = button(text("↑").size(12).font(Font { weight: Weight::Bold, ..UI_FONT }).color(p().ok))
        .padding([1, 6])
        .on_press(Message::Cc(Msg::Restart(id)))
        .style(|_, status| button::Style {
            background: (status == button::Status::Hovered).then_some(iced::Background::Color(p().hover)),
            border: Border { color: p().ok, width: 1.0, radius: shape().control.into() },
            ..button::Style::default()
        });
    let tip = container(text(dot_tip(app, id)).size(11.5).color(p().strong).wrapping(text::Wrapping::None)).padding([3, 8]).style(|_| {
        container::Style { border: Border { color: p().border_hi, width: 1.0, radius: shape().control.into() }, ..crate::fill(p().element) }
    });
    Some(container(iced::widget::tooltip(face, tip, iced::widget::tooltip::Position::Bottom)).align_y(Alignment::Center).into())
}
