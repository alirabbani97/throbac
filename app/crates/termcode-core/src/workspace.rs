//! Workspaces: the model behind the workspace panel and tab row, saved to
//! `$XDG_DATA_HOME/throbac/workspaces.json` (`%APPDATA%\throbac` on Windows). Pure state plus load/save; spawning is the UI's job,
//! from the `Launch` each tab describes.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// File format version. Bump on breaking changes; older files then need a migration here.
pub const VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Store {
    pub version: u32,
    pub workspaces: Vec<Workspace>,
    /// The workspace shown in the window.
    pub current: Option<u64>,
    next_id: u64,
    /// Workspace panel shown (open on first run) and its width in zoomed units (None: default).
    #[serde(default = "shown")]
    pub panel_shown: bool,
    #[serde(default)]
    pub panel_width: Option<f32>,
    /// The workspace header above the tab row shown (View ▾ → Workspace header; on by default).
    #[serde(default = "shown")]
    pub header_shown: bool,
    /// Folders used for workspaces, newest first (the New workspace modal's recent list).
    #[serde(default)]
    pub recent: Vec<PathBuf>,
    /// The right sidebar's prefs (termcode-iced's `sidebar::Prefs` as JSON).
    #[serde(default)]
    pub sidebar: Value,
    /// The Resources view's prefs (termcode-iced's `resources::Prefs` as JSON): its sort, hidden
    /// columns, Flat, Hide idle and pinned workspaces and tabs.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub resources: Value,
    /// The throbac version last run, for "What's new" after an update. None: from before it
    /// was kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seen_version: Option<String>,
    /// The welcome tour shows at start until it's closed with "Don't show this again" (set on
    /// a first run).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tour_pending: bool,
    /// Every pin, app-wide (termcode-chat's `sidebar::Pin` as JSON). Saved to `pins.json` next to
    /// this file, so an older throbac, which knows nothing of it, can't drop it.
    #[serde(skip)]
    pub pins: Vec<Value>,
    /// Every note's index entry, app-wide (termcode-chat's `sidebar::Note`); `notes.json`, the
    /// same way. The texts are files in `notes/` beside it.
    #[serde(skip)]
    pub notes: Vec<Value>,
    /// Every asset, app-wide (termcode-chat's `sidebar::Asset`); `assets.json`, the same way.
    /// Copies throbac keeps are files in `assets/` beside it.
    #[serde(skip)]
    pub assets: Vec<Value>,
    /// Files that couldn't be used at load and couldn't be backed up either: `save` leaves them
    /// alone, so nothing overwrites the only copy.
    #[serde(skip)]
    pub keep_out: Vec<PathBuf>,
}

fn shown() -> bool {
    true
}

impl Default for Store {
    fn default() -> Self {
        Store {
            version: VERSION,
            workspaces: Vec::new(),
            current: None,
            next_id: 1,
            panel_shown: true,
            panel_width: None,
            header_shown: true,
            recent: Vec::new(),
            sidebar: Value::Null,
            resources: Value::Null,
            seen_version: None,
            tour_pending: false,
            pins: Vec::new(),
            notes: Vec::new(),
            assets: Vec::new(),
            keep_out: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Open,
    Closed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Workspace {
    pub id: u64,
    pub name: String,
    pub root: PathBuf,
    pub tabs: Vec<Tab>,
    /// Index into `tabs`.
    pub current_tab: usize,
    pub state: State,
    /// When it was closed (Unix seconds), for "closed 2d ago".
    #[serde(default)]
    pub closed_at: Option<u64>,
    /// When it was last shown (Unix seconds). Several workspaces may share a folder;
    /// `throbac <folder>` takes the one used last.
    #[serde(default)]
    pub used: u64,
    /// Its colour in the panel, one of `COLOURS` (⋯ → Colour); None: no colour.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub colour: Option<String>,
    /// Auto-continue for its tabs (⋯ menu): on or off here; None follows its profile, then the
    /// app's switch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_continue: Option<bool>,
    /// Its preset bundle of settings (⋯ → Profile); old files load as Standard.
    #[serde(default, skip_serializing_if = "Profile::is_standard")]
    pub profile: Profile,
    /// Its sounds (the header's sound button, ⋯ → Sound): follow Settings, muted here, or always
    /// on (Tasking only); old files load as Follow.
    #[serde(default, skip_serializing_if = "Sound::is_follow")]
    pub sound: Sound,
    // Kept as raw JSON (termcode-chat types them) so nothing saved is lost. Pins, bookmarks and
    // assets were here too; `migrate` moves them to the app-wide lists.
    #[serde(default)]
    pub by_the_way: Vec<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tab {
    pub id: u64,
    pub title: String,
    pub cwd: PathBuf,
    pub kind: Kind,
    /// A name the user gave it (Rename…); None: named by its title or folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// A reply finished while the user wasn't looking, or they marked it: a dot on the tab until
    /// they view it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unread: bool,
    /// Never put to sleep when idle (its right-click menu), whatever its workspace's profile says.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub never_sleep: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Kind {
    Shell,
    Claude(ClaudeTab),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClaudeTab {
    pub session_id: String,
    pub view: View,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub permission_mode: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum View {
    Native,
    Chat,
}

/// A workspace's profile: a preset bundle of its settings (idle sleep, auto-continue, keeping the
/// PC awake, alerts, the memory guard, shell scrollback). Standard is the app's Settings as they
/// are. What each one sets is termcode-iced's `profile.rs`; Claude's model, effort, mode and view
/// are never touched.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Profile {
    #[default]
    Standard,
    /// LLMs, image and video generation: heavy memory use is expected.
    Heavy,
    /// Reading and asking: quieter.
    Research,
    /// Long jobs left to run: auto-continue, the PC kept awake, Chat tabs never asleep (its
    /// sounds can be kept on even when muted in Settings: `Sound::Always`).
    Tasking,
}

impl Profile {
    pub const ALL: [Profile; 4] = [Profile::Standard, Profile::Heavy, Profile::Research, Profile::Tasking];

    pub fn is_standard(&self) -> bool {
        *self == Profile::Standard
    }

    pub fn title(self) -> &'static str {
        match self {
            Profile::Standard => "Standard",
            Profile::Heavy => "Heavy",
            Profile::Research => "Research",
            Profile::Tasking => "Tasking",
        }
    }
}

/// A workspace's sounds, picked with the header's sound button. Follow: as Settings say (and as
/// its profile changes them: Research makes none). Muted: none here, even when Settings play
/// them. Always: a Tasking workspace's finished and needs-you sounds play even when Settings are
/// muted (elsewhere it counts as Follow). What it means is termcode-iced's `profile::sound`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Sound {
    #[default]
    Follow,
    Muted,
    Always,
}

impl Sound {
    pub fn is_follow(&self) -> bool {
        *self == Sound::Follow
    }
}

impl std::fmt::Display for Profile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.title())
    }
}

/// Longest workspace name.
pub const NAME_MAX: usize = 40;

/// The colours a workspace can have, in the order the ⋯ menu shows them (the UI maps each to
/// its RGB). Saved by name, so the shades can change without touching saved files.
pub const COLOURS: [&str; 8] = ["red", "orange", "yellow", "green", "teal", "blue", "purple", "pink"];

#[derive(Debug, Clone, PartialEq)]
pub enum RenameError {
    Empty,
    /// Another workspace has this name (case-insensitive).
    Taken(String),
}

impl std::fmt::Display for RenameError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            RenameError::Empty => write!(f, "A workspace needs a name"),
            RenameError::Taken(n) => write!(f, "There is already a workspace called {n}"),
        }
    }
}

/// Unix seconds now.
fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Why the New workspace modal can't create; Display gives the error texts.
#[derive(Debug, Clone, PartialEq)]
pub enum NewError {
    NoFolder,
    Missing(String),
    NameTaken(String),
}

impl std::fmt::Display for NewError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            NewError::NoFolder => write!(f, "Pick a folder first."),
            NewError::Missing(p) => write!(f, "No such folder: {p}"),
            NewError::NameTaken(n) => write!(f, "There is already a workspace called {n}. Pick another name."),
        }
    }
}

/// A separator in a typed folder: `/`, and on Windows `\` too.
fn is_sep(c: char) -> bool {
    c == '/' || (cfg!(windows) && c == '\\')
}

/// `~` and `~/…` against `home`; other paths as they are. (Windows: `~\…` too.)
pub fn expand(typed: &str, home: &Path) -> PathBuf {
    match typed.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with(is_sep) => home.join(rest.trim_start_matches(is_sep)),
        _ => PathBuf::from(typed),
    }
}

/// `path` with `home` shown as `~`.
pub fn tilde(path: &Path, home: &Path) -> String {
    match path.strip_prefix(home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
        Ok(rest) => format!("~{}{}", std::path::MAIN_SEPARATOR, rest.display()),
        Err(_) => path.display().to_string(),
    }
}

/// The folder's last part, the default workspace name.
pub fn folder_name(typed: &str) -> String {
    typed.trim_end_matches(is_sep).rsplit(is_sep).next().unwrap_or("").to_owned()
}

/// A typed folder that completions work from: `~/…` or `/…`; on Windows also `~\…`, `\…` and
/// a drive (`C:\…`, `C:/…`).
fn rooted(typed: &str) -> bool {
    let drive = matches!(typed.as_bytes(), [d, b':', s, ..] if d.is_ascii_alphabetic() && is_sep(*s as char));
    typed.starts_with(is_sep) || typed.strip_prefix('~').is_some_and(|r| r.starts_with(is_sep)) || (cfg!(windows) && drive)
}

/// Up to `limit` folders completing `typed` (a path starting with `~` or `/`), sorted, in the
/// typed form: `~/co` → `~/code`, `~/code/` → its subfolders. Hidden folders only when asked for.
pub fn folder_matches(typed: &str, home: &Path, limit: usize) -> Vec<String> {
    let typed = if typed == "~" { "~/" } else { typed };
    if !rooted(typed) {
        return Vec::new();
    }
    let Some(cut) = typed.rfind(is_sep) else { return Vec::new() };
    let (parent, prefix) = (&typed[..=cut], &typed[cut + 1..]);
    let Ok(dir) = fs::read_dir(expand(parent, home)) else { return Vec::new() };
    let mut names: Vec<String> = dir
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.starts_with(prefix) && (prefix.starts_with('.') || !n.starts_with('.')))
        .collect();
    names.sort();
    names.into_iter().take(limit).map(|n| format!("{parent}{n}")).collect()
}

/// The longest common prefix of `items`, on char boundaries.
pub fn common_prefix(items: &[String]) -> String {
    let Some(first) = items.first() else { return String::new() };
    let mut end = first.len();
    for s in &items[1..] {
        end = first
            .char_indices()
            .zip(s.chars())
            .take_while(|((_, a), b)| a == b)
            .last()
            .map_or(0, |((i, a), _)| (i + a.len_utf8()).min(end));
    }
    first[..end].to_owned()
}

/// What to run in a tab's PTY. `program: None` = the user's shell.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Launch {
    pub program: Option<String>,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    /// Set in its environment, over throbac's own.
    pub env: Vec<(String, String)>,
    /// Lines of scrollback its terminal keeps; None: the default (`crate::SCROLLBACK`).
    pub scrollback: Option<usize>,
}

impl Tab {
    /// How to (re)start this tab. A Claude tab resumes its session when Claude has a transcript
    /// for it (`resumable`, see `transcript_path`); otherwise it starts that same session id fresh,
    /// since `--resume` fails for a session that never got a message.
    pub fn launch(&self, resumable: bool) -> Launch {
        let (program, args) = match &self.kind {
            Kind::Shell => (None, Vec::new()),
            Kind::Claude(c) => {
                let flag = if resumable { "--resume" } else { "--session-id" };
                let mut args = vec![flag.to_owned(), c.session_id.clone()];
                // The model picked in the chat view; the effort is applied after the handshake.
                if let Some(m) = &c.model {
                    args.extend(["--model".to_owned(), m.clone()]);
                }
                (Some("claude".to_owned()), args)
            }
        };
        Launch { program, args, cwd: self.cwd.clone(), ..Launch::default() }
    }
}

/// What one native-view start of a Claude tab adds, never stored: Remote Control on
/// (`/rc`), and a command run as soon as Claude is up (a positional prompt such as `"/export"`
/// runs it, as typing it would; checked on Claude Code 2.1.330 with `--session-id` and
/// `--resume`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Extras {
    pub remote_control: Option<String>,
    pub command: Option<String>,
}

/// The name `--remote-control` gets: one line, trimmed; never empty or starting with `-`, since
/// the flag's value is optional and such a word would be read as a flag.
pub fn remote_name(name: &str) -> String {
    let one: String = name.split_whitespace().collect::<Vec<_>>().join(" ");
    let one = one.trim_start_matches('-').trim();
    if one.is_empty() { "throbac".to_owned() } else { one.to_owned() }
}

impl Launch {
    /// `self` with `extras` added: flags first, the command (the positional prompt) last.
    pub fn with(mut self, extras: &Extras) -> Launch {
        if let Some(name) = &extras.remote_control {
            self.args.extend(["--remote-control".to_owned(), remote_name(name)]);
        }
        if let Some(cmd) = extras.command.as_deref().map(str::trim).filter(|c| !c.is_empty()) {
            self.args.push(cmd.to_owned());
        }
        self
    }
}

/// Where Claude Code keeps the transcript of `session_id` started in `cwd`:
/// `<config>/projects/<cwd with every non-alphanumeric char as '-'>/<id>.jsonl`.
pub fn transcript_path(claude_config: &Path, cwd: &Path, session_id: &str) -> PathBuf {
    let dir: String = cwd.to_string_lossy().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    claude_config.join("projects").join(dir).join(format!("{session_id}.jsonl"))
}

/// A process's working directory (for shell tabs that don't report OSC 7).
pub fn proc_cwd(pid: u32) -> Option<PathBuf> {
    fs::read_link(format!("/proc/{pid}/cwd")).ok()
}

impl Store {
    fn id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id - 1
    }

    pub fn get(&self, id: u64) -> Option<&Workspace> {
        self.workspaces.iter().find(|w| w.id == id)
    }

    pub fn get_mut(&mut self, id: u64) -> Option<&mut Workspace> {
        self.workspaces.iter_mut().find(|w| w.id == id)
    }

    /// The workspace tab `tab` is in.
    pub fn workspace_of(&self, tab: u64) -> Option<&Workspace> {
        self.workspaces.iter().find(|w| w.tabs.iter().any(|t| t.id == tab))
    }

    /// The profile of tab `tab`'s workspace (Standard for a tab no workspace has).
    pub fn profile_of(&self, tab: u64) -> Profile {
        self.workspace_of(tab).map_or(Profile::Standard, |w| w.profile)
    }

    /// Sets a workspace's profile. False if there's no such workspace or it already had it.
    /// Leaving Tasking, an "always on" sound goes back to following Settings (only Tasking has it).
    pub fn set_profile(&mut self, ws: u64, profile: Profile) -> bool {
        match self.get_mut(ws) {
            Some(w) if w.profile != profile => {
                w.profile = profile;
                if profile != Profile::Tasking && w.sound == Sound::Always {
                    w.sound = Sound::Follow;
                }
                true
            }
            _ => false,
        }
    }

    /// Sets a workspace's sounds. False if there's no such workspace or it already had them.
    pub fn set_sound(&mut self, ws: u64, sound: Sound) -> bool {
        match self.get_mut(ws) {
            Some(w) if w.sound != sound => {
                w.sound = sound;
                true
            }
            _ => false,
        }
    }

    /// A new open workspace on `root` with one Claude tab (Chat, with its Native switch), made
    /// current. The name defaults to the folder name.
    pub fn create(&mut self, root: &Path, name: Option<&str>) -> u64 {
        let id = self.id();
        let name = name
            .map(str::to_owned)
            .unwrap_or_else(|| root.file_name().map_or_else(|| root.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned()));
        self.workspaces.push(Workspace {
            id,
            name,
            root: root.to_path_buf(),
            tabs: Vec::new(),
            current_tab: 0,
            state: State::Open,
            closed_at: None,
            used: now(),
            colour: None,
            auto_continue: None,
            profile: Profile::Standard,
            sound: Sound::Follow,
            by_the_way: Vec::new(),
        });
        self.add_tab(id, true, root);
        self.current = Some(id);
        self.remember(root);
        id
    }

    /// Puts `root` first in the recent folders (kept to 8).
    fn remember(&mut self, root: &Path) {
        self.recent.retain(|p| p != root);
        self.recent.insert(0, root.to_path_buf());
        self.recent.truncate(8);
    }

    /// The modal's recent folders: remembered ones, then the workspaces' own; at most 6.
    pub fn recent_folders(&self) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = Vec::new();
        for p in self.recent.iter().chain(self.workspaces.iter().map(|w| &w.root)) {
            if !out.contains(p) {
                out.push(p.clone());
            }
        }
        out.truncate(6);
        out
    }

    /// The workspace whose folder is `path` (compared after resolving links), if any; of several
    /// on one folder, the one used last.
    pub fn workspace_at(&self, path: &Path) -> Option<&Workspace> {
        let real = |p: &Path| crate::platform::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        let path = real(path);
        self.workspaces.iter().filter(|w| real(&w.root) == path).max_by_key(|w| w.used)
    }

    /// Names a tab: trimmed, cut to NAME_MAX; empty or blank clears it. False if there's no such tab.
    pub fn rename_tab(&mut self, tab: u64, name: &str) -> bool {
        let Some(t) = self.workspaces.iter_mut().flat_map(|w| w.tabs.iter_mut()).find(|t| t.id == tab) else { return false };
        let name = name.trim();
        t.name = (!name.is_empty()).then(|| name.chars().take(NAME_MAX).collect());
        true
    }

    /// Marks a tab unread or read. True when that changed it.
    pub fn set_unread(&mut self, tab: u64, unread: bool) -> bool {
        match self.workspaces.iter_mut().flat_map(|w| w.tabs.iter_mut()).find(|t| t.id == tab) {
            Some(t) if t.unread != unread => {
                t.unread = unread;
                true
            }
            _ => false,
        }
    }

    /// Tab `tab` never sleeps when idle (on), or follows its workspace again (off). False when
    /// nothing changed.
    pub fn set_never_sleep(&mut self, tab: u64, on: bool) -> bool {
        match self.workspaces.iter_mut().flat_map(|w| w.tabs.iter_mut()).find(|t| t.id == tab) {
            Some(t) if t.never_sleep != on => {
                t.never_sleep = on;
                true
            }
            _ => false,
        }
    }

    /// Colours a workspace: one of `COLOURS`, or None to clear it. False if there's no such
    /// workspace or colour.
    pub fn set_colour(&mut self, ws: u64, colour: Option<&str>) -> bool {
        if colour.is_some_and(|c| !COLOURS.contains(&c)) {
            return false;
        }
        let Some(w) = self.get_mut(ws) else { return false };
        w.colour = colour.map(str::to_owned);
        true
    }

    /// Moves a workspace to index `to` in the list (the panel's order), clamped to the end: from
    /// above it lands below the workspace that was at `to`, from below, above it. False if
    /// there's no such workspace or it is already there.
    pub fn move_workspace(&mut self, ws: u64, to: usize) -> bool {
        let Some(from) = self.workspaces.iter().position(|w| w.id == ws) else { return false };
        let to = to.min(self.workspaces.len() - 1);
        if from == to {
            return false;
        }
        let w = self.workspaces.remove(from);
        self.workspaces.insert(to, w);
        true
    }

    /// Moves tab `tab` of `ws` to index `to` in its row (clamped to the end); the tab that was
    /// current stays current. False when nothing moved.
    pub fn move_tab(&mut self, ws: u64, tab: u64, to: usize) -> bool {
        let Some(w) = self.get_mut(ws) else { return false };
        let Some(from) = w.tabs.iter().position(|t| t.id == tab) else { return false };
        let to = to.min(w.tabs.len() - 1);
        if from == to {
            return false;
        }
        let current = w.tabs.get(w.current_tab).map(|t| t.id);
        let t = w.tabs.remove(from);
        w.tabs.insert(to, t);
        if let Some(i) = current.and_then(|c| w.tabs.iter().position(|t| t.id == c)) {
            w.current_tab = i;
        }
        true
    }

    /// Moves tab `tab` from its workspace into another one, `ws`, at index `at` (clamped to the
    /// end). Each workspace's current tab stays current (the source's next one where it was the
    /// moved tab). False when `ws` is its own workspace or isn't found.
    pub fn move_tab_into(&mut self, tab: u64, ws: u64, at: usize) -> bool {
        let Some(from) = self.workspace_of(tab).map(|w| w.id).filter(|&f| f != ws) else { return false };
        if self.get(ws).is_none() {
            return false;
        }
        let Some(t) = self.get(from).and_then(|w| w.tabs.iter().find(|t| t.id == tab)).cloned() else { return false };
        self.remove_tab(from, tab);
        let Some(w) = self.get_mut(ws) else { return false };
        let current = w.tabs.get(w.current_tab).map(|t| t.id);
        let at = at.min(w.tabs.len());
        w.tabs.insert(at, t);
        w.current_tab = current.and_then(|c| w.tabs.iter().position(|t| t.id == c)).unwrap_or(at);
        true
    }

    /// Stamps the shown workspace as used now (the app does it on every save).
    pub fn mark_used(&mut self) {
        let now = now();
        if let Some(w) = self.current.and_then(|c| self.get_mut(c)) {
            w.used = now;
        }
    }

    /// `base`, else `base 2`, `base 3`…: the first name no workspace has (in any case).
    pub fn free_name(&self, base: &str) -> String {
        let base: String = base.chars().take(NAME_MAX - 3).collect();
        let taken = |n: &str| self.workspaces.iter().any(|w| w.name.to_lowercase() == n.to_lowercase());
        let (mut name, mut i) = (base.clone(), 1);
        while taken(&name) {
            i += 1;
            name = format!("{base} {i}");
        }
        name
    }

    /// Checks the New workspace fields: the folder as typed, and the name (empty: the folder's
    /// last part). Gives the folder and the name to create with.
    pub fn check_new(&self, folder: &str, name: &str, home: &Path) -> Result<(PathBuf, String), NewError> {
        let folder = folder.trim();
        if folder.is_empty() {
            return Err(NewError::NoFolder);
        }
        let path = expand(folder, home);
        if !path.is_dir() {
            return Err(NewError::Missing(folder.to_owned()));
        }
        // A folder may already be another workspace's: the dialog says so, and allows it.
        let name: String =
            if name.trim().is_empty() { self.free_name(&folder_name(folder)) } else { name.trim().chars().take(NAME_MAX).collect() };
        if self.workspaces.iter().any(|w| w.name.to_lowercase() == name.to_lowercase()) {
            return Err(NewError::NameTaken(name));
        }
        Ok((crate::platform::canonicalize(&path).unwrap_or(path), name))
    }

    /// Adds a tab after the current one and selects it. A Claude tab gets a new session id here,
    /// so throbac knows it before Claude starts.
    pub fn add_tab(&mut self, ws: u64, claude: bool, cwd: &Path) -> Option<u64> {
        let id = self.id();
        let kind = if claude {
            Kind::Claude(ClaudeTab {
                session_id: crate::claude::new_uuid(),
                // Chat is the default; Native is on demand.
                view: View::Chat,
                model: None,
                effort: None,
                permission_mode: None,
            })
        } else {
            Kind::Shell
        };
        let w = self.get_mut(ws)?;
        let title = if claude { "claude" } else { "shell" }.to_owned();
        let at = if w.tabs.is_empty() { 0 } else { w.current_tab + 1 };
        w.tabs.insert(at, Tab { id, title, cwd: cwd.to_path_buf(), kind, name: None, unread: false, never_sleep: false });
        w.current_tab = at;
        Some(id)
    }

    pub fn remove_tab(&mut self, ws: u64, tab: u64) {
        if let Some(w) = self.get_mut(ws)
            && let Some(i) = w.tabs.iter().position(|t| t.id == tab)
        {
            w.tabs.remove(i);
            if w.current_tab >= w.tabs.len() || w.current_tab > i {
                w.current_tab = w.current_tab.saturating_sub(1);
            }
        }
    }

    /// Renames a workspace: trimmed, at most `NAME_MAX` characters, not empty, and not the name
    /// of another workspace (case-insensitive). `Ok(Some(name))` when it changed, `Ok(None)` when
    /// it was already that.
    pub fn rename(&mut self, ws: u64, name: &str) -> Result<Option<String>, RenameError> {
        let name: String = name.trim().chars().take(NAME_MAX).collect();
        if name.is_empty() {
            return Err(RenameError::Empty);
        }
        if self.workspaces.iter().any(|w| w.id != ws && w.name.to_lowercase() == name.to_lowercase()) {
            return Err(RenameError::Taken(name));
        }
        let Some(w) = self.get_mut(ws) else { return Ok(None) };
        if w.name == name {
            return Ok(None);
        }
        w.name = name.clone();
        Ok(Some(name))
    }

    /// Shows an open workspace. Closed ones must be reopened first.
    pub fn switch(&mut self, ws: u64) -> bool {
        let ok = self.get(ws).is_some_and(|w| w.state == State::Open);
        if ok {
            self.current = Some(ws);
        }
        ok
    }

    /// Alt+Shift+Up/Down: the previous/next open workspace, wrapping, skipping closed ones.
    pub fn step(&mut self, dir: i32) -> Option<u64> {
        let open: Vec<u64> = self.workspaces.iter().filter(|w| w.state == State::Open).map(|w| w.id).collect();
        if open.is_empty() {
            return None;
        }
        let next = match self.current.and_then(|c| open.iter().position(|&id| id == c)) {
            Some(i) => open[(i as i64 + dir as i64).rem_euclid(open.len() as i64) as usize],
            None => open[0],
        };
        self.current = Some(next);
        Some(next)
    }

    /// Marks it closed (the UI saves and stops its processes). If it was shown, the next open
    /// workspace is shown instead.
    pub fn close(&mut self, ws: u64) {
        if let Some(w) = self.get_mut(ws) {
            w.state = State::Closed;
            w.closed_at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok().map(|d| d.as_secs());
        }
        if self.current == Some(ws) {
            self.current = None;
            self.step(1);
        }
    }

    pub fn reopen(&mut self, ws: u64) {
        if let Some(w) = self.get_mut(ws) {
            w.state = State::Open;
            w.closed_at = None;
            self.current = Some(ws);
        }
    }

    /// `throbac <folder>`: shows the workspace on `folder` (the one used last), reopening it if it was closed, or
    /// makes a new one there (named after the folder, with " 2", " 3"… if that name is taken).
    /// None when `folder` is not a folder.
    pub fn open_folder(&mut self, folder: &Path) -> Option<u64> {
        if !folder.is_dir() {
            return None;
        }
        if let Some(id) = self.workspace_at(folder).map(|w| w.id) {
            self.reopen(id);
            return Some(id);
        }
        let root = crate::platform::canonicalize(folder).unwrap_or_else(|_| folder.to_path_buf());
        let name =
            self.free_name(&root.file_name().map_or_else(|| root.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned()));
        Some(self.create(&root, Some(&name)))
    }

    /// Forgets the workspace (its files are untouched).
    pub fn delete(&mut self, ws: u64) {
        if let Some(root) = self.get(ws).map(|w| w.root.clone()) {
            self.remember(&root);
        }
        self.workspaces.retain(|w| w.id != ws);
        if self.current == Some(ws) {
            self.current = None;
            self.step(1);
        }
    }

    /// `$XDG_DATA_HOME/throbac/workspaces.json`, else `~/.local/share/throbac/workspaces.json`;
    /// on Windows `%APPDATA%\throbac\workspaces.json`.
    pub fn default_path() -> Option<PathBuf> {
        Some(crate::platform::data_home()?.join("throbac").join("workspaces.json"))
    }

    /// Saves `pins.json`, `notes.json` and `assets.json` (owner-only: they may hold what you'd
    /// keep private), then the store; each atomically. The lists go first: a crash before the
    /// store is written leaves the old workspace lists in place, and `migrate` skips what the
    /// list files already have.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let write = |p: &Path, text: String| if self.keep_out.iter().any(|k| k == p) { Ok(()) } else { write_atomic(p, &text) };
        write(&pins_path(path), serde_json::to_string_pretty(&self.pins)?)?;
        write(&notes_path(path), serde_json::to_string_pretty(&self.notes)?)?;
        write(&assets_path(path), serde_json::to_string_pretty(&self.assets)?)?;
        if self.keep_out.iter().any(|k| k == path) {
            return Err(std::io::Error::other(format!("{} left as it was: it couldn't be read or backed up", path.display())));
        }
        write_atomic(path, &serde_json::to_string_pretty(self)?)
    }

    /// Loads the store, `pins.json`, `notes.json` and `assets.json`. A missing file: empty.
    /// Unreadable, corrupt or from a newer throbac: the file is copied to a `.bak`, that part
    /// starts empty, and the returned warning says so; if the copy fails, `save` never writes over
    /// it (`keep_out`). Never fails. Old workspace pins, bookmarks and
    /// assets move to the app-wide lists (see `migrate`); the file they were in is first copied to
    /// `workspaces.json.pre-pins.bak` / `.pre-assets.bak`, once each.
    pub fn load(path: &Path) -> (Store, Option<String>) {
        let mut keep_out = Vec::new();
        let (pins, pins_warning) = read_list(&pins_path(path), &mut keep_out);
        let (notes, notes_warning) = read_list(&notes_path(path), &mut keep_out);
        let (assets, assets_warning) = read_list(&assets_path(path), &mut keep_out);
        let lists_warning = [pins_warning, notes_warning, assets_warning].into_iter().flatten().collect::<Vec<_>>().join("; ");
        let lists_warning = (!lists_warning.is_empty()).then_some(lists_warning);
        let (mut store, warning) = match read(path) {
            Ok(None) => (Store::default(), None),
            Err(why) => (Store::default(), Some(keep_bak(path, &why, &mut keep_out))),
            Ok(Some(text)) => {
                let (mut pins, mut assets) = (pins.clone(), assets.clone());
                let problem = match serde_json::from_str::<Value>(&text) {
                    Ok(mut v) => {
                        let keep = |name: &str| {
                            let bak = path.with_extension(format!("json.pre-{name}.bak"));
                            if !bak.exists() {
                                let _ = fs::copy(path, bak);
                            }
                        };
                        if migrate(&mut v, &["pins", "bookmarks"], &mut pins, pin_origin) {
                            keep("pins");
                        }
                        if migrate(&mut v, &["assets"], &mut assets, asset_origin) {
                            keep("assets");
                        }
                        match serde_json::from_value::<Store>(v) {
                            Ok(mut s) if s.version <= VERSION => {
                                // A hand-edited file may have a stale counter; never hand out an id already in use.
                                let max = s.workspaces.iter().flat_map(|w| std::iter::once(w.id).chain(w.tabs.iter().map(|t| t.id))).max();
                                s.next_id = s.next_id.max(max.map_or(1, |m| m + 1));
                                (s.pins, s.notes, s.assets, s.keep_out) = (pins, notes, assets, keep_out);
                                return (s, lists_warning);
                            }
                            Ok(s) => format!("written by a newer throbac (version {})", s.version),
                            Err(e) => format!("unreadable ({e})"),
                        }
                    }
                    Err(e) => format!("unreadable ({e})"),
                };
                (Store::default(), Some(keep_bak(path, &problem, &mut keep_out)))
            }
        };
        (store.pins, store.notes, store.assets, store.keep_out) = (pins, notes, assets, keep_out);
        let warning = [warning, lists_warning].into_iter().flatten().collect::<Vec<_>>().join("; ");
        (store, (!warning.is_empty()).then_some(warning))
    }
}

/// `pins.json`, next to the store's file.
fn pins_path(store: &Path) -> PathBuf {
    store.with_file_name("pins.json")
}

/// `notes.json`, next to the store's file.
fn notes_path(store: &Path) -> PathBuf {
    store.with_file_name("notes.json")
}

/// `assets.json`, next to the store's file.
fn assets_path(store: &Path) -> PathBuf {
    store.with_file_name("assets.json")
}

/// An app-wide list file: empty when missing; unreadable: backed up (`keep_bak`), empty, and a
/// warning.
fn read_list(path: &Path, keep_out: &mut Vec<PathBuf>) -> (Vec<Value>, Option<String>) {
    match read(path) {
        Ok(None) => (Vec::new(), None),
        Ok(Some(text)) => match serde_json::from_str::<Vec<Value>>(&text) {
            Ok(l) => (l, None),
            Err(e) => (Vec::new(), Some(keep_bak(path, &format!("unreadable ({e})"), keep_out))),
        },
        Err(why) => (Vec::new(), Some(keep_bak(path, &why, keep_out))),
    }
}

/// A temp file next to it (owner-only), flushed to disk, then renamed over the old one.
fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    let _ = fs::remove_file(&tmp); // a leftover would keep its old mode
    let mut o = fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    let mut f = o.open(&tmp)?;
    f.write_all(text.as_bytes())?;
    f.sync_all()?;
    fs::rename(&tmp, path)
}

/// The file's text; `None` when it doesn't exist; the warning when it can't be read.
fn read(path: &Path) -> Result<Option<String>, String> {
    match fs::read_to_string(path) {
        Ok(t) => Ok(Some(t)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("could not read {}: {e}", path.display())),
    }
}

/// Copies a file that can't be used to `<name>.json.bak` (or `.json.<seconds>.bak` when that is
/// taken, so an earlier backup survives); the warning saying so. When the copy fails, the file
/// goes into `keep_out` and is never saved over.
fn keep_bak(path: &Path, problem: &str, keep_out: &mut Vec<PathBuf>) -> String {
    let mut bak = path.with_extension("json.bak");
    if bak.exists() {
        let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        bak = path.with_extension(format!("json.{secs}.bak"));
    }
    if fs::copy(path, &bak).is_ok() {
        format!("{} {problem}, starting empty; kept as {}", path.display(), bak.display())
    } else {
        keep_out.push(path.to_path_buf());
        format!("{} {problem}; it couldn't be backed up, so throbac won't save over it this run", path.display())
    }
}

type Obj = serde_json::Map<String, Value>;

/// Moves each workspace's old lists (`keys`, from before the app-wide list files) into `list`,
/// keeping every entry and its keys. Each gets its workspace id, and `fill` adds what it can work
/// out from that workspace (`w`). An entry the list file already has is skipped: a crash after
/// it was written but before workspaces.json was. True if there was anything to move.
fn migrate(store: &mut Value, keys: &[&str], list: &mut Vec<Value>, fill: fn(&Obj, &mut Obj)) -> bool {
    let had = list.len();
    let mut moved = false;
    for w in store.get_mut("workspaces").and_then(Value::as_array_mut).into_iter().flatten() {
        let Some(w) = w.as_object_mut() else { continue };
        let old: Vec<Value> =
            keys.iter().filter_map(|k| w.remove(*k)).flat_map(|l| if let Value::Array(a) = l { a } else { Vec::new() }).collect();
        for mut e in old {
            moved = true;
            if let Value::Object(o) = &mut e {
                o.entry("workspace").or_insert_with(|| w.get("id").cloned().unwrap_or(Value::Null));
                fill(w, o);
            }
            if !list[..had].contains(&e) {
                list.push(e);
            }
        }
    }
    moved
}

/// A pin or bookmark: when its Claude session is one of the workspace's tabs, that tab's id and
/// name (old shell pins have neither: workspace only). A bookmark's label becomes its text.
fn pin_origin(w: &Obj, o: &mut Obj) {
    if !o.contains_key("text")
        && let Some(l) = o.get("label").and_then(Value::as_str).map(str::to_owned)
    {
        o.insert("text".into(), if l.is_empty() { "(a message)".into() } else { l }.into());
    }
    let tab = o
        .get("session_id")
        .and_then(Value::as_str)
        .and_then(|sid| w.get("tabs")?.as_array()?.iter().find(|t| t["kind"]["session_id"] == sid).cloned());
    if let Some(t) = tab {
        o.entry("tab_id").or_insert(t["id"].clone());
        // Bookmarks had no tab name.
        o.entry("tab").or_insert(t["title"].clone());
    }
}

/// An asset had only its tab's name: that tab's id (and session) when exactly one tab there has
/// that name; otherwise the workspace alone.
fn asset_origin(w: &Obj, o: &mut Obj) {
    let Some(name) = o.get("tab").and_then(Value::as_str).filter(|n| !n.is_empty()) else { return };
    let tabs: Vec<&Value> = w.get("tabs").and_then(Value::as_array).into_iter().flatten().filter(|t| t["title"] == name).collect();
    if let [t] = tabs[..] {
        o.entry("tab_id").or_insert(t["id"].clone());
        if let Some(sid) = t["kind"]["session_id"].as_str() {
            o.entry("session_id").or_insert(sid.into());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// A tab moved into another workspace lands where asked; both keep their current tab.
    #[test]
    fn tab_into_another_workspace() {
        let mut s = Store::default();
        let (a, b) = (s.create(Path::new("/a"), None), s.create(Path::new("/b"), None));
        for ws in [a, b] {
            while s.get(ws).unwrap().tabs.len() < 3 {
                s.add_tab(ws, false, Path::new("/x"));
            }
        }
        let ids = |s: &Store, ws| s.get(ws).unwrap().tabs.iter().map(|t| t.id).collect::<Vec<_>>();
        let (ta, tb) = (ids(&s, a), ids(&s, b));
        s.get_mut(a).unwrap().current_tab = 2;
        s.get_mut(b).unwrap().current_tab = 1;
        assert!(s.move_tab_into(ta[0], b, 1));
        assert_eq!(ids(&s, a), [ta[1], ta[2]]);
        assert_eq!(ids(&s, b), [tb[0], ta[0], tb[1], tb[2]]);
        assert_eq!(s.get(a).unwrap().current_tab, 1, "a's current tab is still ta[2]");
        assert_eq!(s.get(b).unwrap().current_tab, 2, "b's current tab is still tb[1]");
        assert!(s.move_tab_into(ta[2], b, 99), "clamped to the end");
        assert_eq!(ids(&s, b).last(), Some(&ta[2]));
        assert!(!s.move_tab_into(ta[1], a, 0), "its own workspace");
        assert!(!s.move_tab_into(ta[1], 999, 0), "no such workspace");
        assert_eq!(s.workspace_of(ta[0]).map(|w| w.id), Some(b));
    }

    /// Never sleep: set on a tab, saved only when on (old files load it off).
    #[test]
    fn never_sleep_per_tab() {
        let mut s = Store::default();
        let a = s.create(Path::new("/a"), None);
        let t = s.add_tab(a, true, Path::new("/a")).unwrap();
        assert!(s.set_never_sleep(t, true) && !s.set_never_sleep(t, true), "only a change counts");
        let tab = s.get(a).unwrap().tabs.iter().find(|x| x.id == t).unwrap().clone();
        let json = serde_json::to_string(&tab).unwrap();
        assert!(json.contains("\"never_sleep\":true"));
        assert_eq!(serde_json::from_str::<Tab>(&json).unwrap(), tab);
        assert!(s.set_never_sleep(t, false));
        let off = serde_json::to_string(s.get(a).unwrap().tabs.iter().find(|x| x.id == t).unwrap()).unwrap();
        assert!(!off.contains("never_sleep"));
    }

    fn tmp_dir(tag: &str) -> PathBuf {
        // Inside the workspace's target dir rather than /tmp.
        let d = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../target/test-tmp/ws-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn sample() -> Store {
        let mut s = Store::default();
        let a = s.create(Path::new("/home/user/alpha"), None);
        s.add_tab(a, true, Path::new("/home/user/alpha/src"));
        let b = s.create(Path::new("/home/user/beta"), Some("Beta site"));
        assert_eq!(s.rename(b, "Beta"), Ok(Some("Beta".into())));
        s.create(Path::new("/"), None);
        s
    }

    /// Two workspaces on one folder: `throbac <folder>` takes the one used last, not the first.
    #[test]
    fn shared_folder_opens_the_one_used_last() {
        let d = tmp_dir("shared-folder");
        let root = crate::platform::canonicalize(&d).unwrap();
        let mut s = Store::default();
        let a = s.create(&root, None);
        let second = s.free_name(&s.get(a).unwrap().name);
        assert!(second.ends_with(" 2"));
        let b = s.create(&root, Some(&second));
        s.get_mut(a).unwrap().used = 5;
        s.get_mut(b).unwrap().used = 10;
        assert_eq!(s.workspace_at(&root).map(|w| w.id), Some(b));
        s.current = Some(a);
        s.mark_used();
        assert_eq!(s.open_folder(&root), Some(a));
        assert_eq!(s.workspaces.len(), 2);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn open_folder_shows_reopens_or_creates() {
        let d = tmp_dir("open-folder");
        let (alpha, other) = (d.join("alpha"), d.join("x/alpha"));
        fs::create_dir_all(&alpha).unwrap();
        fs::create_dir_all(&other).unwrap();
        let mut s = Store::default();
        let a = s.create(&crate::platform::canonicalize(&alpha).unwrap(), None);
        let b = s.create(&crate::platform::canonicalize(&d).unwrap(), None);
        // Already a workspace: shown, no new one.
        assert_eq!(s.open_folder(&alpha), Some(a));
        assert_eq!((s.current, s.workspaces.len()), (Some(a), 2));
        // Closed: reopened and shown.
        s.close(a);
        assert_eq!(s.open_folder(&d.join("x/../alpha")), Some(a));
        assert_eq!((s.get(a).unwrap().state, s.get(a).unwrap().closed_at), (State::Open, None));
        // New folder whose name is taken: " 2".
        let c = s.open_folder(&other).unwrap();
        assert!(c != a && c != b);
        assert_eq!((s.get(c).unwrap().name.as_str(), s.current), ("alpha 2", Some(c)));
        assert_eq!(s.get(c).unwrap().root, crate::platform::canonicalize(&other).unwrap());
        // Not a folder.
        fs::write(d.join("file.txt"), "x").unwrap();
        assert_eq!(s.open_folder(&d.join("file.txt")), None);
        assert_eq!(s.open_folder(&d.join("missing")), None);
        assert_eq!(s.workspaces.len(), 3);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn json_round_trip_and_version() {
        let s = sample();
        assert_eq!(s.workspaces[0].name, "alpha");
        assert_eq!(s.workspaces[1].name, "Beta");
        assert_eq!(s.workspaces[2].name, "/");
        let text = serde_json::to_string(&s).unwrap();
        assert!(text.contains(r#""version":1"#) && text.contains(r#""type":"claude""#) && text.contains(r#""state":"open""#));
        assert_eq!(serde_json::from_str::<Store>(&text).unwrap(), s);
        // Placeholders may be missing in hand-edited files.
        let mut v: Value = serde_json::from_str(&text).unwrap();
        v["workspaces"][0].as_object_mut().unwrap().remove("by_the_way");
        assert!(serde_json::from_value::<Store>(v.clone()).unwrap().workspaces[0].by_the_way.is_empty());
        // Files from before the panel fields: the panel opens at its default width.
        let o = v.as_object_mut().unwrap();
        o.remove("panel_shown");
        o.remove("panel_width");
        o.remove("header_shown");
        let old = serde_json::from_value::<Store>(v).unwrap();
        assert!(old.panel_shown && old.panel_width.is_none() && old.header_shown);
    }

    #[test]
    fn new_workspace_fields() {
        let home = tmp_dir("new");
        for d in ["code/ferry", "code/fern", "code/kiln", "code/.hidden", "docs"] {
            fs::create_dir_all(home.join(d)).unwrap();
        }
        fs::write(home.join("code/file.txt"), "").unwrap();
        let m = |t: &str| folder_matches(t, &home, 6);
        assert_eq!(m("~/co"), ["~/code"]);
        assert_eq!(m("~"), ["~/code", "~/docs"]);
        assert_eq!(m("~/code/"), ["~/code/fern", "~/code/ferry", "~/code/kiln"], "folders only, no hidden");
        assert_eq!(m("~/code/."), ["~/code/.hidden"]);
        assert_eq!(m("~/code/fe"), ["~/code/fern", "~/code/ferry"]);
        assert!(m("code").is_empty() && m("~/nope/").is_empty());
        assert_eq!(folder_matches("~/code/", &home, 2).len(), 2);
        assert_eq!(common_prefix(&m("~/code/fe")), "~/code/fer");
        assert_eq!(common_prefix(&["ä/x".into(), "ä/y".into()]), "ä/");
        assert_eq!(common_prefix(&[]), "");
        assert_eq!(folder_name("~/code/ferry/"), "ferry");
        assert_eq!(tilde(&home.join("code"), &home), format!("~{}code", std::path::MAIN_SEPARATOR));
        assert_eq!(tilde(Path::new("/etc"), &home), "/etc");

        let mut s = Store::default();
        s.create(&home.join("code/ferry"), None);
        let chk = |s: &Store, f: &str, n: &str| s.check_new(f, n, &home);
        assert_eq!(chk(&s, " ", ""), Err(NewError::NoFolder));
        assert_eq!(chk(&s, "~/nope", "").unwrap_err().to_string(), "No such folder: ~/nope");
        // Already a workspace's folder: allowed, named " 2".
        assert_eq!(chk(&s, "~/code/ferry/", "").unwrap().1, "ferry 2");
        assert_eq!(
            chk(&s, "~/code/fern", "FERRY").unwrap_err().to_string(),
            "There is already a workspace called FERRY. Pick another name."
        );
        let (path, name) = chk(&s, "~/code/fern", "").unwrap();
        assert_eq!((path, name.as_str()), (crate::platform::canonicalize(&home.join("code/fern")).unwrap(), "fern"));
        assert_eq!(chk(&s, "~/code/kiln", "  pottery ").unwrap().1, "pottery");

        // Recent: created and deleted folders, newest first, then the workspaces' own.
        let k = s.create(&home.join("code/kiln"), None);
        s.delete(k);
        assert_eq!(s.recent_folders(), [home.join("code/kiln"), home.join("code/ferry")]);
        fs::remove_dir_all(home).unwrap();
    }

    /// A tab's name: set trimmed, cleared by a blank one, not written while unset, and old files
    /// (no "name") still load.
    #[test]
    fn rename_tab_sets_and_clears() {
        let mut s = Store::default();
        let ws = s.create(Path::new("/w"), None);
        let t = s.get(ws).unwrap().tabs[0].id;
        assert!(s.rename_tab(t, "  api server "));
        assert_eq!(s.get(ws).unwrap().tabs[0].name.as_deref(), Some("api server"));
        assert!(serde_json::to_string(&s.get(ws).unwrap().tabs[0]).unwrap().contains("\"name\":\"api server\""));
        assert!(s.rename_tab(t, "   "));
        assert_eq!(s.get(ws).unwrap().tabs[0].name, None);
        assert!(!serde_json::to_string(&s.get(ws).unwrap().tabs[0]).unwrap().contains("name"));
        assert!(!s.rename_tab(999_999, "x"));
        let old: Tab = serde_json::from_str(r#"{"id":1,"title":"shell","cwd":"/w","kind":{"type":"shell"}}"#).unwrap();
        assert_eq!(old.name, None);
    }

    /// The unread mark: saved and loaded back, not written while clear, and old files (no
    /// "unread") load as read.
    #[test]
    fn unread_round_trips() {
        let mut s = Store::default();
        let ws = s.create(Path::new("/w"), None);
        let t = s.get(ws).unwrap().tabs[0].id;
        assert!(!serde_json::to_string(&s).unwrap().contains("unread"));
        assert!(s.set_unread(t, true));
        assert!(!s.set_unread(t, true), "no change");
        assert!(!s.set_unread(999_999, true));
        let text = serde_json::to_string(&s).unwrap();
        assert!(text.contains("\"unread\":true"));
        let back: Store = serde_json::from_str(&text).unwrap();
        assert!(back.get(ws).unwrap().tabs[0].unread);
        assert!(s.set_unread(t, false));
        assert!(!serde_json::to_string(&s).unwrap().contains("unread"));
        let old: Tab = serde_json::from_str(r#"{"id":1,"title":"shell","cwd":"/w","kind":{"type":"shell"}}"#).unwrap();
        assert!(!old.unread);
    }

    /// A workspace's colour: one of COLOURS, cleared by None, not written while unset, and old
    /// files (no "colour") still load.
    #[test]
    fn set_colour_sets_and_clears() {
        let mut s = Store::default();
        let ws = s.create(Path::new("/w"), None);
        assert!(s.set_colour(ws, Some("teal")));
        assert_eq!(s.get(ws).unwrap().colour.as_deref(), Some("teal"));
        let json = serde_json::to_string(s.get(ws).unwrap()).unwrap();
        assert!(json.contains("\"colour\":\"teal\""));
        let back: Workspace = serde_json::from_str(&json).unwrap();
        assert_eq!(back.colour.as_deref(), Some("teal"));
        assert!(!s.set_colour(ws, Some("chartreuse")));
        assert!(!s.set_colour(999_999, None));
        assert!(s.set_colour(ws, None));
        assert!(!serde_json::to_string(s.get(ws).unwrap()).unwrap().contains("colour"));
        let mut old = serde_json::to_value(s.get(ws).unwrap()).unwrap();
        old.as_object_mut().unwrap().remove("colour");
        assert_eq!(serde_json::from_value::<Workspace>(old).unwrap().colour, None);
    }

    /// A workspace's profile: Standard unless set, not written while Standard, saved by its
    /// lowercase name, and old files (no "profile") load as Standard. A tab finds its workspace's.
    #[test]
    fn profile_sets_and_round_trips() {
        let mut s = Store::default();
        let ws = s.create(Path::new("/w"), None);
        let tab = s.get(ws).unwrap().tabs[0].id;
        assert_eq!(s.get(ws).unwrap().profile, Profile::Standard);
        assert!(!serde_json::to_string(s.get(ws).unwrap()).unwrap().contains("profile"));
        assert!(s.set_profile(ws, Profile::Heavy));
        assert!(!s.set_profile(ws, Profile::Heavy), "no change");
        assert!(!s.set_profile(999_999, Profile::Tasking));
        assert_eq!(s.profile_of(tab), Profile::Heavy);
        assert_eq!(s.profile_of(999_999), Profile::Standard);
        assert_eq!(s.workspace_of(tab).map(|w| w.id), Some(ws));
        let json = serde_json::to_string(s.get(ws).unwrap()).unwrap();
        assert!(json.contains("\"profile\":\"heavy\""), "{json}");
        assert_eq!(serde_json::from_str::<Workspace>(&json).unwrap().profile, Profile::Heavy);
        let mut old = serde_json::to_value(s.get(ws).unwrap()).unwrap();
        old.as_object_mut().unwrap().remove("profile");
        assert_eq!(serde_json::from_value::<Workspace>(old).unwrap().profile, Profile::Standard);
        assert_eq!(Profile::ALL.map(Profile::title), ["Standard", "Heavy", "Research", "Tasking"]);
    }

    /// A workspace's sounds: Follow unless set, not written while Follow, saved by lowercase
    /// name, old files load as Follow; leaving Tasking drops "always on" (only Tasking has it).
    #[test]
    fn sound_sets_and_round_trips() {
        let mut s = Store::default();
        let ws = s.create(Path::new("/w"), None);
        assert_eq!(s.get(ws).unwrap().sound, Sound::Follow);
        assert!(!serde_json::to_string(s.get(ws).unwrap()).unwrap().contains("sound"));
        assert!(s.set_sound(ws, Sound::Muted));
        assert!(!s.set_sound(ws, Sound::Muted), "no change");
        assert!(!s.set_sound(999_999, Sound::Muted));
        let json = serde_json::to_string(s.get(ws).unwrap()).unwrap();
        assert!(json.contains("\"sound\":\"muted\""), "{json}");
        assert_eq!(serde_json::from_str::<Workspace>(&json).unwrap().sound, Sound::Muted);
        let mut old = serde_json::to_value(s.get(ws).unwrap()).unwrap();
        old.as_object_mut().unwrap().remove("sound");
        assert_eq!(serde_json::from_value::<Workspace>(old).unwrap().sound, Sound::Follow);
        // Muted stays across profiles; Always goes back to Follow when leaving Tasking.
        assert!(s.set_profile(ws, Profile::Heavy));
        assert_eq!(s.get(ws).unwrap().sound, Sound::Muted);
        assert!(s.set_profile(ws, Profile::Tasking) && s.set_sound(ws, Sound::Always));
        assert!(s.set_profile(ws, Profile::Research));
        assert_eq!(s.get(ws).unwrap().sound, Sound::Follow);
    }

    /// Dragging down lands after the target row, dragging up before it; the end is clamped.
    #[test]
    fn move_tab_reorders_and_keeps_the_current_tab() {
        let mut s = Store::default();
        let ws = s.create(Path::new("/a"), None);
        // Four tabs (a new workspace may start with one), the last added current.
        while s.get(ws).unwrap().tabs.len() < 4 {
            s.add_tab(ws, false, Path::new("/a"));
        }
        let ids: Vec<u64> = s.get(ws).unwrap().tabs.iter().map(|t| t.id).collect();
        let order = |s: &Store| s.get(ws).unwrap().tabs.iter().map(|t| ids.iter().position(|&i| i == t.id).unwrap()).collect::<Vec<_>>();
        let current = |s: &Store| s.get(ws).map(|w| w.tabs[w.current_tab].id).unwrap();
        assert_eq!(order(&s), [0, 1, 2, 3]);
        assert_eq!(current(&s), ids[3]);
        assert!(s.move_tab(ws, ids[0], 2));
        assert_eq!(order(&s), [1, 2, 0, 3]);
        assert_eq!(current(&s), ids[3], "the shown tab stays shown");
        assert!(s.move_tab(ws, ids[3], 0));
        assert_eq!(order(&s), [3, 1, 2, 0]);
        assert_eq!((current(&s), s.get(ws).unwrap().current_tab), (ids[3], 0), "moved itself: its index follows");
        assert!(s.move_tab(ws, ids[1], 99));
        assert_eq!(order(&s), [3, 2, 0, 1], "past the end: last");
        assert!(!s.move_tab(ws, ids[1], 3), "already there");
        assert!(!s.move_tab(ws, 999_999, 0) && !s.move_tab(999_999, ids[0], 0));
    }

    #[test]
    fn move_workspace_reorders() {
        let mut s = Store::default();
        let ids: Vec<u64> = ["/a", "/b", "/c"].iter().map(|p| s.create(Path::new(p), None)).collect();
        let order = |s: &Store| s.workspaces.iter().map(|w| w.name.clone()).collect::<Vec<_>>().join("");
        assert!(s.move_workspace(ids[0], 1));
        assert_eq!(order(&s), "bac");
        assert!(s.move_workspace(ids[2], 0));
        assert_eq!(order(&s), "cba");
        assert!(s.move_workspace(ids[2], 99));
        assert_eq!(order(&s), "bac");
        assert!(!s.move_workspace(ids[2], 2));
        assert!(!s.move_workspace(999_999, 0));
    }

    #[test]
    fn atomic_save_and_load() {
        let dir = tmp_dir("save");
        let path = dir.join("throbac/workspaces.json");
        let mut s = sample();
        s.pins = vec![serde_json::json!({"text": "cargo test"})];
        s.notes = vec![serde_json::json!({"id": "n1", "title": "Plan"})];
        s.assets = vec![serde_json::json!({"path": "/x/shot.png"})];
        s.save(&path).unwrap();
        s.save(&path).unwrap(); // over an existing file
        assert!(!path.with_extension("json.tmp").exists(), "temp file renamed away");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for f in ["pins.json", "notes.json", "assets.json"] {
                assert_eq!(fs::metadata(dir.join("throbac").join(f)).unwrap().permissions().mode() & 0o777, 0o600, "{f} is owner-only");
            }
        }
        assert_eq!(Store::load(&path), (s.clone(), None));
        // An unreadable notes.json is kept aside; the rest loads.
        fs::write(dir.join("throbac/notes.json"), "[{").unwrap();
        let (got, warning) = Store::load(&path);
        assert!(got.notes.is_empty() && got.pins == s.pins && got.workspaces == s.workspaces);
        assert!(warning.unwrap().contains("notes.json unreadable"));
        assert!(dir.join("throbac/notes.json.bak").exists());
        assert_eq!(Store::load(&dir.join("missing.json")), (Store::default(), None));
        // A stale id counter (hand-edited file) is repaired on load: new ids never collide.
        let mut v = serde_json::to_value(sample()).unwrap();
        v["next_id"] = 1.into();
        fs::write(&path, v.to_string()).unwrap();
        let (mut s, _) = Store::load(&path);
        let ws = s.workspaces[0].id;
        let new = s.add_tab(ws, false, Path::new("/x")).unwrap();
        assert_eq!(s.workspaces.iter().flat_map(|w| &w.tabs).filter(|t| t.id == new).count(), 1);
        assert!(s.workspaces.iter().all(|w| w.id != new));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn corrupt_or_newer_file_recovers() {
        let dir = tmp_dir("corrupt");
        let path = dir.join("workspaces.json");
        fs::write(&path, "{\"version\":1,\"workspa").unwrap();
        let (s, warning) = Store::load(&path);
        assert_eq!(s, Store::default());
        assert!(warning.unwrap().contains("unreadable"));
        assert_eq!(fs::read_to_string(path.with_extension("json.bak")).unwrap(), "{\"version\":1,\"workspa");
        let mut newer = serde_json::to_value(sample()).unwrap();
        newer["version"] = 99.into();
        fs::write(&path, newer.to_string()).unwrap();
        let (s, warning) = Store::load(&path);
        assert_eq!(s, Store::default());
        assert!(warning.unwrap().contains("newer throbac"));
        // The first backup is still there; the second went beside it.
        assert_eq!(fs::read_to_string(path.with_extension("json.bak")).unwrap(), "{\"version\":1,\"workspa");
        assert_eq!(fs::read_dir(&dir).unwrap().filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().ends_with(".bak")).count(), 2);
        fs::remove_dir_all(dir).unwrap();
    }

    /// A file that can't be read or copied (here a folder where pins.json should be) is never
    /// saved over; the rest still saves.
    #[test]
    fn unbacked_file_is_never_overwritten() {
        let dir = tmp_dir("keep-out");
        let path = dir.join("workspaces.json");
        fs::create_dir_all(dir.join("pins.json")).unwrap();
        let (s, warning) = Store::load(&path);
        assert!(warning.unwrap().contains("won't save over it"));
        assert_eq!(s.keep_out, [dir.join("pins.json")]);
        s.save(&path).unwrap();
        assert!(dir.join("pins.json").is_dir() && path.is_file());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn rename_rules() {
        let mut s = sample();
        let [a, b] = [s.workspaces[0].id, s.workspaces[1].id];
        assert_eq!(s.rename(a, "  "), Err(RenameError::Empty));
        assert_eq!(s.rename(a, "BETA"), Err(RenameError::Taken("BETA".into())), "case-insensitive");
        assert_eq!(s.rename(b, "beta"), Ok(Some("beta".into())), "own name in another case is fine");
        assert_eq!(s.rename(b, " beta "), Ok(None), "unchanged after trimming");
        let long = "x".repeat(50);
        assert_eq!(s.rename(a, &long), Ok(Some("x".repeat(NAME_MAX))));
        assert_eq!(RenameError::Taken("Beta".into()).to_string(), "There is already a workspace called Beta");
    }

    #[test]
    fn switching_skips_closed() {
        let mut s = sample();
        let [a, b, c] = [s.workspaces[0].id, s.workspaces[1].id, s.workspaces[2].id];
        assert_eq!(s.current, Some(c));
        s.close(b);
        assert_eq!(s.current, Some(c), "closing a background workspace keeps the view");
        assert_eq!(s.step(1), Some(a), "wraps");
        assert_eq!(s.step(1), Some(c), "skips closed b");
        assert_eq!(s.step(-1), Some(a));
        assert!(!s.switch(b), "closed: reopen first");
        assert_eq!(s.current, Some(a));
    }

    #[test]
    fn close_reopen_delete_rules() {
        let mut s = sample();
        let [a, b, c] = [s.workspaces[0].id, s.workspaces[1].id, s.workspaces[2].id];
        s.close(c);
        assert_eq!(s.current, Some(a), "closing the shown one shows the next open one");
        assert_eq!(s.get(c).unwrap().state, State::Closed);
        assert_eq!(s.get(c).unwrap().tabs.len(), 1, "closed keeps its tabs for reopening");
        assert!(s.get(c).unwrap().closed_at.is_some());
        s.reopen(c);
        assert_eq!((s.current, s.get(c).unwrap().state), (Some(c), State::Open));
        assert!(s.get(c).unwrap().closed_at.is_none());
        s.delete(c);
        assert!(s.get(c).is_none());
        assert_eq!(s.current, Some(a));
        s.close(a);
        assert_eq!(s.current, Some(b));
        s.close(b);
        assert_eq!(s.current, None, "nothing open");
        assert_eq!(s.step(1), None);
    }

    #[test]
    fn tabs_and_restore_commands() {
        let mut s = sample();
        let a = s.workspaces[0].id;
        let w = s.get(a).unwrap();
        assert_eq!((w.tabs.len(), w.current_tab), (2, 1));
        assert!(matches!(w.tabs[0].kind, Kind::Claude(_)), "a new workspace starts with a Claude tab");
        let shell = Tab {
            id: 99,
            title: "shell".into(),
            cwd: "/home/user/alpha".into(),
            kind: Kind::Shell,
            name: None,
            unread: false,
            never_sleep: false,
        };
        assert_eq!(
            shell.launch(true),
            Launch { program: None, args: vec![], cwd: "/home/user/alpha".into(), env: vec![], scrollback: None }
        );
        let claude = &w.tabs[1];
        let Kind::Claude(c) = &claude.kind else { panic!() };
        assert_eq!(c.session_id.len(), 36);
        assert_eq!(c.view, View::Chat, "new Claude tabs open in the chat view");
        assert_eq!(claude.launch(false).args, ["--session-id", c.session_id.as_str()]);
        let mut picked = claude.clone();
        if let Kind::Claude(c) = &mut picked.kind {
            c.model = Some("sonnet".into());
        }
        assert_eq!(picked.launch(false).args[2..], ["--model", "sonnet"]);
        let resume = claude.launch(true);
        assert_eq!(
            (resume.program.as_deref(), resume.args[0].as_str(), resume.cwd.as_path()),
            (Some("claude"), "--resume", Path::new("/home/user/alpha/src"))
        );
        // One native start's extras: flags after the tab's own, the command last.
        let sid = c.session_id.as_str();
        let rc = Extras { remote_control: Some("Fix the decoder".into()), command: None };
        assert_eq!(picked.launch(true).with(&rc).args, ["--resume", sid, "--model", "sonnet", "--remote-control", "Fix the decoder"]);
        let both = Extras { remote_control: Some("x".into()), command: Some(" /export notes.md ".into()) };
        assert_eq!(claude.launch(false).with(&both).args, ["--session-id", sid, "--remote-control", "x", "/export notes.md"]);
        assert_eq!(claude.launch(true).with(&Extras::default()), claude.launch(true));
        assert_eq!(claude.launch(true).with(&Extras { remote_control: None, command: Some("  ".into()) }), claude.launch(true));
        assert_eq!(remote_name("  two\nlines  "), "two lines");
        assert_eq!(remote_name("--model"), "model");
        assert_eq!(remote_name(""), "throbac");
        assert_eq!(remote_name(" -- "), "throbac");
        assert_eq!(
            transcript_path(Path::new("/home/user/.claude"), Path::new("/home/user/web-dev/my.app"), "abc"),
            Path::new("/home/user/.claude/projects/-home-user-web-dev-my-app/abc.jsonl")
        );
        let (shell_id, claude_id) = (s.get(a).unwrap().tabs[0].id, claude.id);
        s.remove_tab(a, claude_id);
        assert_eq!(s.get(a).unwrap().current_tab, 0);
        s.remove_tab(a, shell_id);
        assert!(s.get(a).unwrap().tabs.is_empty());
        assert_eq!(s.add_tab(a, false, Path::new("/x")).map(|_| s.get(a).unwrap().current_tab), Some(0));
    }
}
