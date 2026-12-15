//! The Settings modal: the theme (as thumbnails), zoom, updates for throbac and Claude Code,
//! the image store and the "Claude needs you" sounds, the status line, the aliases file, and
//! About with throbac's log.
//!
//! Self-contained like the sidebar: its own `Msg`, read-only inputs in `Ctx`, and `Effect`s the
//! app carries out. Every change applies at once, and the page writes the
//! file it edits itself (config.toml, statusline.toml, aliases.toml); the effect tells the app
//! the new values. A write that fails shows in the modal, and the values still apply for this run.

use std::path::{Path, PathBuf};

use iced::font::Weight;
use iced::widget::{
    Space, button, checkbox, column, container, mouse_area, opaque, pick_list, row, scrollable, text, text_editor, text_input,
};
use iced::{Alignment, Background, Border, Color, Element, Font, Length, Padding};
use termcode_chat::aliases::{self, Alias};
use termcode_chat::open::{self, Editor};
use termcode_chat::settings::{
    self as config, Appearance, Clock, EVERY, GUARD_FREE, GUARD_SPIKE_GB, GUARD_SPIKE_SECS, GUARD_TAB, GUARD_THROBAC, NativeLine,
    SLEEP_AFTER, STOP_AFTER, StartMode, VoiceStart,
};
use termcode_chat::statusline::{self, Widget};
use termcode_chat::tones::{Event, Tone};

use crate::UI_FONT;
use crate::terminal::FONT;
use crate::theme::{p, shape};

// Design tokens.

/// The alias "Try" field's widget id.
pub const TRY_ID: &str = "settings-alias-try";
/// The page's scrollable (a What's new demo scrolls it to the row it's about).
pub const PAGE_ID: &str = "settings-page";
/// The efforts `/effort` accepts, for the alias warnings.
const EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

/// The section the Settings window shows, picked in its sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum View {
    /// General: appearance, time format, zoom, the editor, updates, the image store.
    #[default]
    Main,
    /// Claude tabs: the start mode and idle sleep, the Native status line, restarts on a new
    /// Claude Code.
    Claude,
    /// Voice input in the Chat view, and when its engine starts.
    Voice,
    /// Sounds and notifications.
    Alerts,
    /// Usage limits: auto-continue, keeping the PC awake.
    Limits,
    Memory,
    Profiles,
    Aliases,
    StatusLine,
    About,
}

impl View {
    /// The sidebar, in order; `None` is a divider.
    const NAV: [Option<View>; 12] = [
        Some(View::Main),
        Some(View::Claude),
        Some(View::Voice),
        Some(View::Alerts),
        Some(View::Limits),
        Some(View::Memory),
        Some(View::Profiles),
        None,
        Some(View::Aliases),
        Some(View::StatusLine),
        None,
        Some(View::About),
    ];

    pub fn title(self) -> &'static str {
        match self {
            View::Main => "General",
            View::Claude => "Claude tabs",
            View::Voice => "Voice",
            View::Alerts => "Sounds & alerts",
            View::Limits => "Usage limits",
            View::Memory => "Memory guard",
            View::Profiles => "Workspace profiles",
            View::Aliases => "Aliases",
            View::StatusLine => "Status line",
            View::About => "About",
        }
    }
}

/// Where the three files live; `None` writes nothing (no HOME, or tests).
#[derive(Debug, Clone, Default)]
pub struct Paths {
    pub config: Option<PathBuf>,
    pub statusline: Option<PathBuf>,
    pub aliases: Option<PathBuf>,
}

impl Paths {
    /// `~/.config/throbac/{config,statusline,aliases}.toml` (XDG_CONFIG_HOME first).
    pub fn default_paths() -> Paths {
        Paths { config: config::default_path(), statusline: statusline::default_path(), aliases: aliases::default_path() }
    }
}

/// The open modal and the aliases being edited.
pub struct Settings {
    pub view: View,
    paths: Paths,
    /// The aliases file's text while its modal is open.
    source: text_editor::Content,
    /// What to try in the aliases modal, e.g. "/sonnet xhigh".
    try_input: String,
    /// The Save button's ▾ menu (Reset to defaults).
    save_menu: bool,
    /// The last failed write, shown at the bottom of the modal.
    error: Option<String>,
    /// What "auto" picks for "Open in editor" (looked up on PATH when the page opens).
    auto_editor: Option<Editor>,
    /// Workspace profiles: the workspace the table picks for (None: the first).
    profile_for: Option<u64>,
}

/// The app's current values, read-only.
pub struct Ctx<'a> {
    pub config: &'a config::Settings,
    pub statusline: &'a statusline::Config,
    /// Zoom in percent now, and the automatic default for this screen.
    pub zoom: u32,
    pub auto_zoom: u32,
    /// The shown chat's models as (id, display name), for the alias warnings.
    pub models: &'a [(String, String)],
    /// The install this runs from (None: no source folder, so no updates), and its update state.
    pub install: Option<&'a crate::update::Install>,
    pub update: UpdateState,
    /// Seconds since the last finished update check (None: none yet).
    pub checked: Option<u64>,
    /// Claude Code: the installed version, where its check stands, and how many open tabs still
    /// run an older one.
    pub claude_installed: Option<String>,
    pub claude: ClaudeState,
    pub claude_outdated: usize,
    /// throbac's log file (About).
    pub log: Option<PathBuf>,
    /// The image store: how many images and their size (None: not read yet), and the clean-up.
    pub images: Option<(usize, u64)>,
    pub cleanup: Cleanup,
    /// Every workspace for Settings → Profiles: (id, name, its colour, its profile), in the
    /// panel's order.
    pub workspaces: Vec<(u64, String, Option<Color>, termcode_core::workspace::Profile)>,
    /// The voice engine: "Running", "Starting…" or "Not running".
    pub voice: &'static str,
    /// throbac's MCP server in Claude Code: added or not (None: not known yet), and whether a
    /// check, add or remove is running.
    pub mcp: Option<bool>,
    pub mcp_busy: bool,
}

/// Where Claude Code's update check stands, for General → Updates.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ClaudeState {
    #[default]
    Checking,
    /// The installed version or the newest release couldn't be read.
    Failed,
    UpToDate,
    /// This newer release is out.
    Available(String),
    /// `claude update` runs.
    Updating,
    /// No `claude` was found: install it first (the toast has the steps).
    Missing,
}

/// "Clean up now" for the image store: counting what it would remove, asking (how many, how
/// much), removing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Cleanup {
    #[default]
    Idle,
    Counting,
    Ask {
        count: usize,
        bytes: u64,
    },
    Running,
}

/// Where an update stands, for General → Updates.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum UpdateState {
    /// Not checked yet (or checking again).
    #[default]
    Checking,
    /// The check failed: why (git's message).
    CheckFailed(String),
    UpToDate,
    /// This many new commits in the source folder.
    New(usize),
    /// Newer, but the installed version isn't in the folder's history (no count).
    NewUnknown,
    Updating,
    /// Installed: restart to use it.
    Ready,
}

#[derive(Debug, Clone)]
pub enum Msg {
    Show(View),
    Close,
    /// The modal box itself was clicked (so the scrim doesn't close it).
    Inside,
    // Main
    Zoom(i32),
    ZoomAuto,
    Sound(Sound),
    Test,
    Every(Secs),
    StopAfter(Secs),
    Mute(bool),
    DoneChime(bool),
    Event(Event, bool),
    Desktop(bool),
    Editor(EditorChoice),
    Theme(Appearance),
    Clock(Clock),
    /// Usage limits: continue tabs the limit stopped, its prompt, keep the PC awake.
    AutoContinue(bool),
    ContinuePrompt(String),
    KeepAwake(bool),
    /// New Claude tabs' permission mode, and idle-tab sleep (minutes, 0 never).
    StartMode(StartMode),
    SleepAfter(Mins),
    Voice(bool),
    VoiceStart(VoiceStart),
    /// Native tabs' status line: what shows, edit the layout, reset it.
    NativeLine(NativeLine),
    EditLine,
    ResetLine,
    /// Updates: the update menu, or restart into the updated copy.
    Update,
    Restart,
    /// Updates: check throbac and Claude Code now.
    CheckNow,
    /// Claude Code updates: restart tabs by themselves, run `claude update`.
    ClaudeAutoRestart(bool),
    ClaudeUpdate,
    /// throbac's MCP server: add it to Claude Code (asks first), or remove it.
    McpAdd,
    McpRemove,
    /// About: open the code's repo in the browser.
    OpenCode,
    /// About: show the log file in the file manager; copy its last lines.
    OpenLog,
    CopyLog,
    /// The image store's "Clean up now": count first, then Yes or Cancel.
    CleanImages,
    CleanYes,
    CleanNo,
    /// Memory guard: on, its limits (percent of RAM; a spike's GB and seconds), the reports.
    GuardOn(bool),
    GuardThrobac(Pct),
    GuardTab(Pct),
    GuardFree(Pct),
    GuardSpike(Gb),
    GuardWindow(Secs),
    OpenReports,
    // Status line
    Shown(Widget, bool),
    Shift(usize, isize),
    Separator(&'static str),
    Labels(bool),
    // Aliases
    Edit(text_editor::Action),
    Try(String),
    Save,
    SaveMenu,
    ResetAliases,
    // Profiles
    WsProfile(u64, termcode_core::workspace::Profile),
    /// The workspace the profiles table is for.
    ProfileFor(u64),
}

/// What the app must do.
#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    None,
    /// Close the modal (drop the `Settings`).
    Close,
    /// New settings, already written to config.toml: keep them and use `sounds` from now on.
    Config(config::Settings),
    /// Play the chosen sound once (the "Test" button): `alert::sound(&c.sounds, c.sound_file)`.
    TestSound,
    /// A zoom step (1 / -1), or back to the automatic default: the app's own Zoom / ZoomReset,
    /// which save the zoom to config.toml.
    Zoom(i32),
    ZoomAuto,
    /// A new status line, already written to statusline.toml.
    StatusLine(statusline::Config),
    /// The aliases, already written to aliases.toml.
    Aliases(Vec<Alias>),
    Toast {
        title: String,
        body: String,
    },
    /// Focus `TRY_ID`.
    FocusTry,
    /// Close Settings and open the update menu (Message::UpdateMenu) / restart (RestartApp).
    Update,
    Restart,
    /// Check throbac (Message::CheckUpdates) and Claude Code now; Settings stays open to show
    /// the results.
    CheckNow,
    /// Open the code's repo (`update::CODE`) in the browser.
    OpenCode,
    /// Show throbac.log in the file manager; copy its last `log::COPY_LINES` lines.
    OpenLog,
    CopyLog,
    /// The image store: count what "Clean up now" would remove (then ask), remove it, or don't.
    CountImages,
    CleanImages,
    CleanCancel,
    /// Set a workspace's profile (the app's WsProfile: its note, scrollback, alerts).
    WsProfile(u64, termcode_core::workspace::Profile),
    /// Claude Code: run `claude update`.
    ClaudeUpdate,
    /// Ask, then add throbac's MCP server to Claude Code; remove it.
    McpAsk,
    McpRemove,
    /// Show the memory guard's reports folder in the file manager.
    OpenReports,
    /// Close Settings and open ccstatusline's own editor on throbac's layout (a pop-up).
    EditLine,
    /// Put throbac's default ccstatusline layout back.
    ResetLine,
}

/// A choice in the sound list.
#[derive(Debug, Clone, PartialEq)]
pub enum Sound {
    Tone(Tone),
    /// The file from `sound_file` (only listed when one is set).
    Custom(String),
}

impl std::fmt::Display for Sound {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Sound::Tone(Tone::Chime) => f.write_str("Chime"),
            Sound::Tone(Tone::Ping) => f.write_str("Ping"),
            Sound::Tone(Tone::Knock) => f.write_str("Knock"),
            Sound::Tone(Tone::Bell) => f.write_str("Soft bell"),
            Sound::Custom(name) => write!(f, "Custom: {name}"),
        }
    }
}

/// Minutes in a list: "15 min", "1 h", "Never" (0).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mins(pub u32);

impl std::fmt::Display for Mins {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.0 {
            0 => f.write_str("Never"),
            m if m >= 60 && m.is_multiple_of(60) => write!(f, "after {} h", m / 60),
            m => write!(f, "after {m} min"),
        }
    }
}

/// A percent in a list: "15%".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pct(pub u32);

impl std::fmt::Display for Pct {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}%", self.0)
    }
}

/// Gigabytes in a list: "2 GB".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Gb(pub u32);

impl std::fmt::Display for Gb {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} GB", self.0)
    }
}

/// Seconds in a list: "2 s", "2 min".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Secs(pub u64);

impl std::fmt::Display for Secs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.0 >= 60 && self.0.is_multiple_of(60) { write!(f, "{} min", self.0 / 60) } else { write!(f, "{} s", self.0) }
    }
}

impl Settings {
    pub fn new(view: View, paths: Paths) -> Settings {
        let mut s = Settings {
            view: View::Main,
            paths,
            source: text_editor::Content::new(),
            try_input: String::new(),
            save_menu: false,
            error: None,
            auto_editor: auto_editor(),
            profile_for: None,
        };
        s.show(view);
        s
    }

    fn show(&mut self, view: View) {
        self.view = view;
        self.error = None;
        self.save_menu = false;
        if view == View::Aliases {
            // The file as it is, or the defaults when there's none yet.
            let src = match self.paths.aliases.as_deref().map(std::fs::read_to_string) {
                Some(Ok(s)) => s,
                Some(Err(e)) if e.kind() != std::io::ErrorKind::NotFound => {
                    self.error = Some(format!("Couldn't read aliases.toml: {e}"));
                    String::new()
                }
                _ => aliases::DEFAULT.to_owned(),
            };
            self.source = text_editor::Content::with_text(&src);
            self.try_input = "/sonnet xhigh".into();
        }
    }

    pub fn update(&mut self, msg: Msg, ctx: &Ctx) -> Effect {
        let mut c = ctx.config.clone();
        let mut sl = ctx.statusline.clone();
        match msg {
            Msg::Show(v) => {
                self.show(v);
                return if v == View::Aliases { Effect::FocusTry } else { Effect::None };
            }
            Msg::Close => return Effect::Close,
            Msg::Inside => {
                self.save_menu = false;
                return Effect::None;
            }
            Msg::Zoom(d) => return Effect::Zoom(d),
            Msg::ZoomAuto => return Effect::ZoomAuto,
            Msg::Test => return Effect::TestSound,
            Msg::WsProfile(ws, pr) => return Effect::WsProfile(ws, pr),
            Msg::ProfileFor(ws) => self.profile_for = Some(ws),
            Msg::Update => return Effect::Update,
            Msg::Restart => return Effect::Restart,
            Msg::CheckNow => return Effect::CheckNow,
            Msg::ClaudeUpdate => return Effect::ClaudeUpdate,
            Msg::McpAdd => return Effect::McpAsk,
            Msg::McpRemove => return Effect::McpRemove,
            Msg::OpenCode => return Effect::OpenCode,
            Msg::OpenLog => return Effect::OpenLog,
            Msg::CopyLog => return Effect::CopyLog,
            Msg::CleanImages => return Effect::CountImages,
            Msg::CleanYes => return Effect::CleanImages,
            Msg::CleanNo => return Effect::CleanCancel,
            Msg::ClaudeAutoRestart(on) => c.claude_auto_restart = on,
            Msg::GuardOn(on) => c.memory_guard.on = on,
            Msg::GuardThrobac(v) => c.memory_guard.throbac = v.0,
            Msg::GuardTab(v) => c.memory_guard.tab = v.0,
            Msg::GuardFree(v) => c.memory_guard.free = v.0,
            Msg::GuardSpike(v) => c.memory_guard.spike_gb = v.0,
            Msg::GuardWindow(v) => c.memory_guard.spike_secs = v.0 as u32,
            Msg::OpenReports => return Effect::OpenReports,
            Msg::EditLine => return Effect::EditLine,
            Msg::ResetLine => return Effect::ResetLine,
            Msg::NativeLine(k) => c.native_line = k,
            Msg::Sound(Sound::Tone(t)) => c.sounds.tone = Some(t),
            Msg::Sound(Sound::Custom(_)) => c.sounds.tone = None,
            Msg::Every(s) => c.sounds.every = std::time::Duration::from_secs(s.0),
            Msg::StopAfter(s) => c.sounds.max = std::time::Duration::from_secs(s.0),
            Msg::Mute(on) => c.sounds.mute = on,
            Msg::DoneChime(on) => c.sounds.done_chime = on,
            Msg::Desktop(on) => c.sounds.desktop = on,
            Msg::Editor(e) => c.editor = e.0,
            Msg::Theme(a) => c.theme = a,
            Msg::Clock(k) => c.clock = k,
            Msg::AutoContinue(on) => c.auto_continue = on,
            Msg::ContinuePrompt(t) => c.continue_prompt = t,
            Msg::KeepAwake(on) => c.keep_awake = on,
            Msg::StartMode(m) => c.start_mode = m,
            Msg::Voice(on) => c.voice = on,
            Msg::VoiceStart(v) => c.voice_start = v,
            Msg::SleepAfter(m) => c.sleep_after = (m.0 != config::SLEEP_DEFAULT).then_some(m.0),
            Msg::Event(e, on) => {
                c.sounds.events.retain(|x| *x != e);
                if on {
                    // Keep the default order in the file.
                    c.sounds.events.push(e);
                    c.sounds.events.sort_by_key(|x| Event::ALL.iter().position(|y| y == x));
                }
            }
            Msg::Shown(w, on) => sl.set_shown(w, on),
            Msg::Shift(i, by) => sl.shift(i, by),
            Msg::Separator(s) => sl.sep = s.to_owned(),
            Msg::Labels(on) => sl.labels = on,
            Msg::Edit(a) => {
                self.source.perform(a);
                return Effect::None;
            }
            Msg::Try(s) => {
                self.try_input = s;
                return Effect::None;
            }
            Msg::SaveMenu => {
                self.save_menu = !self.save_menu;
                return Effect::None;
            }
            Msg::ResetAliases => {
                self.save_menu = false;
                self.source = text_editor::Content::with_text(aliases::DEFAULT);
                return Effect::None;
            }
            Msg::Save => {
                self.save_menu = false;
                let src = self.source.text();
                let (list, errs) = aliases::parse(&src);
                if !errs.is_empty() {
                    return Effect::Toast { title: "Not saved".into(), body: "Fix the errors first.".into() };
                }
                if let Some(p) = &self.paths.aliases
                    && let Err(e) = write(p, &src)
                {
                    self.error = Some(format!("Couldn't save {}: {e}", p.display()));
                    return Effect::None;
                }
                self.error = None;
                return Effect::Aliases(list);
            }
        }
        // A config or status line change: write it, then hand it over.
        if sl != *ctx.statusline {
            self.error =
                self.paths.statusline.as_deref().and_then(|p| sl.save(p).err().map(|e| format!("Couldn't save {}: {e}", p.display())));
            return Effect::StatusLine(sl);
        }
        if c != *ctx.config {
            self.error = self.paths.config.as_deref().and_then(|p| c.save(p).err().map(|e| format!("Couldn't save {}: {e}", p.display())));
            return Effect::Config(c);
        }
        Effect::None
    }

    pub fn view<'a>(&'a self, ctx: &Ctx<'_>) -> Element<'a, Msg> {
        let tilde = |p: &Option<PathBuf>, name: &str| p.as_deref().map_or(format!("~/.config/throbac/{name}"), tilde);
        let (meta, body) = match self.view {
            View::Main => (tilde(&self.paths.config, "config.toml"), general(ctx, self.auto_editor)),
            View::Claude => (tilde(&self.paths.config, "config.toml"), claude_tabs(ctx)),
            View::Voice => (tilde(&self.paths.config, "config.toml"), voice(ctx)),
            View::Alerts => (tilde(&self.paths.config, "config.toml"), alerts(ctx)),
            View::Limits => (tilde(&self.paths.config, "config.toml"), limits(ctx)),
            View::Memory => (tilde(&self.paths.config, "config.toml"), memory_guard(ctx)),
            View::Profiles => (String::new(), profiles(ctx, self.profile_for)),
            View::StatusLine => (
                format!("{} · built-in ccstatusline", tilde(&self.paths.statusline, "statusline.toml")),
                section(View::StatusLine, container(status_view(ctx)).padding([12, 0]).into()),
            ),
            View::Aliases => (
                format!("{} · reloads on save", tilde(&self.paths.aliases, "aliases.toml")),
                section(View::Aliases, container(self.aliases_view(ctx)).padding([12, 0]).into()),
            ),
            View::About => (String::new(), about(ctx)),
        };
        let body = match &self.error {
            Some(e) => column![body, text(format!("⚠ {e}")).font(FONT).size(12).color(p().err)].spacing(12).into(),
            None => body,
        };
        modal(self.view, meta, body)
    }

    fn aliases_view<'a>(&'a self, ctx: &Ctx<'_>) -> Element<'a, Msg> {
        let src = self.source.text();
        let (list, errs) = aliases::parse(&src);
        let editor = text_editor(&self.source).on_action(Msg::Edit).font(FONT).size(12.5).line_height(1.6).height(340).padding(10).style(
            |_, status| text_editor::Style {
                background: Background::Color(p().input),
                border: Border {
                    color: if matches!(status, text_editor::Status::Focused { .. }) { p().mark } else { p().border_hi },
                    width: 1.0,
                    radius: shape().control.into(),
                },
                placeholder: p().dim,
                value: p().text,
                selection: p().selection[0],
            },
        );
        let mut save = row![cta("Save", Msg::Save), cta("▾", Msg::SaveMenu)].spacing(1);
        if self.save_menu {
            save = save.push(menu_row("Reset to defaults", Msg::ResetAliases));
        }
        let mut left = column![editor, save.align_y(Alignment::Center)].spacing(10);
        for e in &errs {
            left = left.push(text(format!("⚠ {e}")).font(FONT).size(12).color(p().err));
        }
        // Try it: what typing an alias would send, with aliases.rs's warnings.
        let models: Vec<(&str, &str)> = ctx.models.iter().map(|(i, n)| (i.as_str(), n.as_str())).collect();
        let try_box =
            text_input("/sonnet xhigh", &self.try_input).id(TRY_ID).on_input(Msg::Try).font(FONT).size(12).padding([5, 8]).style(field);
        let mut tried = column![row![lbl("Try it"), try_box].spacing(10).align_y(Alignment::Center)].spacing(4);
        match aliases::preview(&list, self.try_input.trim(), &EFFORTS, &models) {
            Some(preview) => {
                for l in preview.lines {
                    tried = tried.push(text(format!("→ {l}")).font(FONT).size(12).color(p().text));
                }
                for w in preview.warnings {
                    tried = tried.push(text(format!("⚠ {w}")).font(FONT).size(12).color(p().warn));
                }
            }
            None if self.try_input.trim().is_empty() => {}
            None => tried = tried.push(text("Not an alias.").size(12).color(p().dim)),
        }
        left = left.push(tried);

        let mut table =
            column![row![th("Type").width(Length::FillPortion(2)), th("Sends to Claude").width(Length::FillPortion(3))].padding([5, 6])];
        for a in &list {
            let arg = a.run.iter().any(|r| r.contains('$'));
            let mut name = row![mono(format!("/{}", a.name), p().text)];
            if arg {
                name = name.push(mono(" [arg]".into(), p().dim));
            }
            let sends = column(a.run.iter().map(|r| mono(r.clone(), p().text).into()));
            table = table.push(hrule());
            table = table
                .push(row![container(name).width(Length::FillPortion(2)), container(sends).width(Length::FillPortion(3))].padding([5, 6]));
        }
        let right = column![lbl("Parsed"), table].spacing(8);
        row![container(left).width(Length::FillPortion(13)), container(right).width(Length::FillPortion(10))].spacing(20).into()
    }
}

/// A choice in the editor list: a fixed editor, or auto (`.0` None) with what it finds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EditorChoice(pub Option<Editor>, Option<Editor>);

impl std::fmt::Display for EditorChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EditorChoice(Some(e), _) => f.write_str(e.title()),
            EditorChoice(None, Some(found)) => write!(f, "Auto ({})", found.title()),
            EditorChoice(None, None) => f.write_str("Auto (none found)"),
        }
    }
}

/// The editor "auto" would use now.
fn auto_editor() -> Option<Editor> {
    open::editor_launch(None, std::path::Path::new("/x"), 1).ok().map(|l| l.editor)
}

/// General: appearance, time format, zoom, the editor, updates, the image store.
fn general<'a>(ctx: &Ctx<'_>, auto: Option<Editor>) -> Element<'a, Msg> {
    let mut looks = vec![
        "Click a picture to switch".to_owned(),
        "throbac: black and white".to_owned(),
        "Warm Light / Warm Dark: soft, warm colours".to_owned(),
    ];
    if !cfg!(windows) {
        looks.push("Match system: follows your desktop's light or dark style".to_owned());
    }
    let look = setting_row("Appearance", looks, theme_cards(ctx.config.theme), None);
    let clock = setting_row(
        "Time format",
        vec!["For clock times in the sidebar: usage resets, pins, notes, side quests".into()],
        select(Clock::ALL.to_vec(), Some(ctx.config.clock), Msg::Clock),
        None,
    );
    let zoom = setting_row(
        "Zoom",
        vec!["Scales the whole window".into(), format!("Auto for this screen: {}%", ctx.auto_zoom)],
        row![
            ctl_button("−", Msg::Zoom(-1)),
            text(format!("{}%", ctx.zoom)).size(12).font(bold()).color(p().strong),
            ctl_button("+", Msg::Zoom(1)),
            ctl_button("Auto", Msg::ZoomAuto)
        ]
        .spacing(6)
        .align_y(Alignment::Center)
        .into(),
        None,
    );
    let choices: Vec<EditorChoice> =
        std::iter::once(EditorChoice(None, auto)).chain(Editor::ALL.map(|e| EditorChoice(Some(e), None))).collect();
    let current = choices.iter().find(|c| c.0 == ctx.config.editor).cloned();
    let editor = setting_row(
        "Open in editor",
        vec![
            "Used by the file peek's \"Open in …\" button and the viewer's ▾ menu".into(),
            "Auto: the first of VS Code, Zed or Neovim found".into(),
            "Neovim opens in a new shell tab".into(),
        ],
        select(choices, current, Msg::Editor),
        None,
    );
    section(View::Main, column![look, clock, zoom, editor, updates(ctx), image_store(ctx)].into())
}

/// The themes as small pictures, each drawn in its own colours; the one in use outlined. Match
/// system (not on Windows: it reads GNOME's setting) shows Light and Dark side by side.
fn theme_cards<'a>(current: Appearance) -> Element<'a, Msg> {
    use crate::theme::Theme;
    let cards = Appearance::ALL.into_iter().filter(|a| !(cfg!(windows) && *a == Appearance::System)).map(|a| {
        let on = a == current;
        let pic: Element<'a, Msg> = match a {
            Appearance::Termcode => mini(Theme::Termcode, THUMB_W),
            Appearance::ClaudeLight => mini(Theme::ClaudeLight, THUMB_W),
            Appearance::ClaudeDark => mini(Theme::ClaudeDark, THUMB_W),
            Appearance::System => row![mini(Theme::ClaudeLight, THUMB_W / 2.0), mini(Theme::ClaudeDark, THUMB_W / 2.0)].into(),
        };
        let label = text(a.title())
            .size(11.5)
            .font(if on { Font { weight: Weight::Semibold, ..UI_FONT } } else { UI_FONT })
            .color(if on { p().strong } else { p().muted })
            .wrapping(text::Wrapping::None);
        button(column![pic, label].spacing(5).align_x(Alignment::Center))
            .padding(4)
            .on_press(Msg::Theme(a))
            .style(move |_, st| {
                let hover = st == button::Status::Hovered;
                button::Style {
                    background: hover.then_some(Background::Color(p().hover)),
                    text_color: p().text,
                    border: Border {
                        color: if on {
                            p().mark
                        } else if hover {
                            p().hover_edge
                        } else {
                            p().border
                        },
                        width: if on { 2.0 } else { 1.0 },
                        radius: shape().control.into(),
                    },
                    ..button::Style::default()
                }
            })
            .into()
    });
    row(cards).spacing(8).wrap().vertical_spacing(8).into()
}

/// A theme's picture's width (Match system's halves are half as wide each).
const THUMB_W: f32 = 64.0;

/// A theme in miniature, `w` wide: its background, a side panel, three lines of text (strong,
/// text, muted) and its accent as a small button, with its own corners.
fn mini<'a>(t: crate::theme::Theme, w: f32) -> Element<'a, Msg> {
    let pal = crate::theme::palette(t);
    let round = crate::theme::shape_of(t).control / 2.0;
    let bar = move |c: Color, len: f32, h: f32| {
        container(Space::new()).width(len).height(h).style(move |_| container::Style {
            background: Some(Background::Color(c)),
            border: Border { radius: round.min(h / 2.0).into(), ..Border::default() },
            ..Default::default()
        })
    };
    let side = container(
        column![bar(pal.muted, w * 0.16, 2.0), bar(pal.dim, w * 0.12, 2.0), bar(pal.dim, w * 0.14, 2.0)]
            .spacing(4)
            .padding([6.0, w * 0.05]),
    )
    .width(w * 0.28)
    .height(Length::Fill)
    .style(move |_| container::Style { background: Some(Background::Color(pal.panel)), ..Default::default() });
    let main = column![
        bar(pal.strong, w * 0.42, 3.0),
        bar(pal.text, w * 0.5, 2.0),
        bar(pal.muted, w * 0.34, 2.0),
        Space::new().height(Length::Fill),
        bar(pal.fill, w * 0.3, 7.0)
    ]
    .spacing(4)
    .padding(5);
    container(row![side, main])
        .width(w)
        .height(48)
        .clip(true)
        .style(move |_| container::Style {
            background: Some(Background::Color(pal.bg)),
            border: Border { color: pal.border, width: 1.0, radius: round.into() },
            ..Default::default()
        })
        .into()
}

/// Updates: one button checks throbac and Claude Code; each with its version, where it stands
/// and its own action (Update…, Restart, Update Claude Code).
fn updates<'a>(ctx: &Ctx<'_>) -> Element<'a, Msg> {
    let words = vec![
        "Checks throbac and Claude Code together".into(),
        "Both also check by themselves: throbac every 10 minutes, Claude Code every 30".into(),
        "Open Claude tabs keep their version until they restart (Settings → Claude tabs)".into(),
    ];
    // A build without updates never checks throbac: only Claude Code's check counts then.
    let checking = (ctx.install.is_some() && ctx.update == UpdateState::Checking) || ctx.claude == ClaudeState::Checking;
    let check_button: Element<'a, Msg> =
        if checking { quiet_button("Checking…") } else { ctl_button("Check for updates", Msg::CheckNow) };
    // throbac.
    let mut version = crate::update::version().unwrap_or(crate::whatsnew::VERSION).to_owned();
    let (status, tone, act) = match ctx.install {
        None => (
            if cfg!(windows) { "Updates off: run launcher\\install.ps1 once" } else { "Updates off: run launcher/install.sh once" }
                .to_owned(),
            Mood::Dim,
            None,
        ),
        Some(i) => {
            version.push_str(&format!(" ({})", i.short()));
            match &ctx.update {
                UpdateState::Checking => ("Checking…".to_owned(), Mood::Dim, None),
                UpdateState::CheckFailed(why) => (format!("Couldn't check: {}", why.lines().next().unwrap_or_default()), Mood::Warn, None),
                UpdateState::UpToDate => ("Up to date".to_owned(), Mood::Plain, None),
                &UpdateState::New(n) => {
                    (format!("Update available: {n} new commit{}", if n == 1 { "" } else { "s" }), Mood::Ok, Some(("Update…", Msg::Update)))
                }
                UpdateState::NewUnknown => ("Update available".to_owned(), Mood::Ok, Some(("Update…", Msg::Update))),
                UpdateState::Updating => ("Updating…".to_owned(), Mood::Dim, None),
                UpdateState::Ready => ("Updated: restart to use it".to_owned(), Mood::Ok, Some(("Restart", Msg::Restart))),
            }
        }
    };
    let throbac = product("throbac", version, status, tone, act);
    // Claude Code.
    let (status, tone, act) = match &ctx.claude {
        ClaudeState::Checking => ("Checking…".to_owned(), Mood::Dim, None),
        ClaudeState::Failed => ("Couldn't check (claude --version or npm didn't answer)".to_owned(), Mood::Warn, None),
        ClaudeState::UpToDate => ("Up to date".to_owned(), Mood::Plain, None),
        ClaudeState::Available(v) => (format!("{v} is out"), Mood::Ok, Some(("Update Claude Code", Msg::ClaudeUpdate))),
        ClaudeState::Updating => ("Updating…".to_owned(), Mood::Dim, None),
        ClaudeState::Missing => {
            ("Not installed: throbac needs it to run Claude tabs".to_owned(), Mood::Warn, Some(("Check again", Msg::CheckNow)))
        }
    };
    let claude = product("Claude Code", ctx.claude_installed.clone().unwrap_or_else(|| "version not known".into()), status, tone, act);
    let mut controls = column![check_button, throbac, claude].spacing(10);
    if let Some(line) = checked_line(&ctx.update, ctx.checked) {
        controls = controls.push(text(line).size(11).color(p().dim));
    }
    setting_row("Updates", words, controls.into(), None)
}

/// How a status reads: plain, quiet, good news, or a problem.
#[derive(Clone, Copy)]
enum Mood {
    Plain,
    Dim,
    Ok,
    Warn,
}

/// One product in Updates: its name and version, then where it stands and its action.
fn product<'a>(name: &'a str, version: String, status: String, tone: Mood, act: Option<(&'a str, Msg)>) -> Element<'a, Msg> {
    let colour = match tone {
        Mood::Plain => p().text,
        Mood::Dim => p().dim,
        Mood::Ok => p().ok,
        Mood::Warn => p().warn,
    };
    let mut line = row![text(status).size(12).color(colour)].spacing(8).align_y(Alignment::Center);
    if let Some((label, on)) = act {
        line = line.push(ctl_button(label, on));
    }
    column![
        row![text(name).size(13).font(bold()).color(p().strong), text(version).font(FONT).size(11.5).color(p().dim)]
            .spacing(8)
            .align_y(Alignment::Center),
        line.wrap()
    ]
    .spacing(3)
    .into()
}

/// The image store: its size, and "Clean up now" (counts first, then asks).
fn image_store<'a>(ctx: &Ctx<'_>) -> Element<'a, Msg> {
    let words = vec![
        "Images you paste or drop into a chat are kept here, so they can be sent and opened again".into(),
        format!(
            "By itself, a minute after throbac opens: removes images older than {} days that no asset, pin or note uses",
            crate::images::KEEP_DAYS
        ),
        "Clean up now does the same, after asking".into(),
    ];
    let size = match ctx.images {
        Some((0, _)) => "No images".to_owned(),
        Some((n, b)) => format!("{n} image{} · {}", if n == 1 { "" } else { "s" }, crate::images::size_words(b)),
        None => "Counting…".to_owned(),
    };
    let mut controls = column![text(size).size(12).font(bold()).color(p().strong)].spacing(6);
    controls = match ctx.cleanup {
        Cleanup::Idle => controls.push(ctl_button("Clean up now", Msg::CleanImages)),
        Cleanup::Counting => controls.push(text("Looking for unused images…").size(12).color(p().dim)),
        Cleanup::Ask { count, bytes } => controls
            .push(
                text(format!("Remove {count} unused image{} ({})?", if count == 1 { "" } else { "s" }, crate::images::size_words(bytes)))
                    .size(12)
                    .color(p().text),
            )
            .push(row![danger_button("Remove", Msg::CleanYes), ctl_button("Cancel", Msg::CleanNo)].spacing(6)),
        Cleanup::Running => controls.push(text("Removing…").size(12).color(p().dim)),
    };
    setting_row("Image store", words, controls.into(), None)
}

/// Claude tabs: the mode a new one starts in, idle sleep, the Native status line, updates.
fn claude_tabs<'a>(ctx: &Ctx<'_>) -> Element<'a, Msg> {
    let mode = setting_row(
        "New Claude tabs",
        vec![
            "Permission mode a new tab starts in".into(),
            "A tab keeps its last mode; Shift+Tab cycles it and makes it the default here".into(),
            "Sleep when idle: frees an idle Chat tab's memory; your next message resumes it".into(),
            "A workspace profile can set its own sleep time".into(),
        ],
        column![
            select(StartMode::ALL.to_vec(), Some(ctx.config.start_mode), Msg::StartMode),
            row![small("sleep when idle"), select(SLEEP_AFTER.map(Mins).to_vec(), Some(Mins(ctx.config.sleep_minutes())), Msg::SleepAfter)]
                .spacing(5)
                .align_y(Alignment::Center),
        ]
        .spacing(6)
        .into(),
        None,
    );
    // ccstatusline runs through Node: installed, or fetched by npx. Without Node, say so.
    let runner = crate::relay::ccstatusline_cached();
    let mut words = vec![
        "Claude's own line at the bottom of Native tabs".to_owned(),
        "ccstatusline uses throbac's layout (Customize edits it), not your own ccstatusline settings".to_owned(),
    ];
    if runner.is_none() && ctx.config.native_line == NativeLine::Ccstatusline {
        words.push("Needs Node.js (nodejs.org): the line stays empty until it's installed".to_owned());
    }
    let mut controls =
        row![select(NativeLine::ALL.to_vec(), Some(ctx.config.native_line), Msg::NativeLine)].spacing(8).align_y(Alignment::Center);
    if ctx.config.native_line == NativeLine::Ccstatusline && runner.is_some() {
        controls = controls.push(ctl_button("Customize…", Msg::EditLine)).push(ctl_button("Reset", Msg::ResetLine));
    }
    let native = setting_row("Status line in Native tabs", words, controls.into(), None);
    section(View::Claude, column![mode, native, claude_restarts(ctx), mcp_row(ctx)].into())
}

/// throbac's MCP server (mcp.rs): what it lets Claude do, whether Claude Code has it, and the
/// button that adds it (asking first) or removes it.
fn mcp_row<'a>(ctx: &Ctx<'_>) -> Element<'a, Msg> {
    let mut words = vec![
        "Lets Claude find your workspaces, notes, pins and assets (\"where is my note on…\")".to_owned(),
        "Read-only: it can't change anything in throbac".to_owned(),
        "Claude Code starts it itself (throbac --mcp); nothing listens on the network".to_owned(),
        "Added for all your projects; open Claude tabs see it after they restart".to_owned(),
    ];
    words.push(match (ctx.mcp_busy, ctx.mcp) {
        (true, _) => "Checking Claude Code…".to_owned(),
        (false, Some(true)) => "Added to Claude Code".to_owned(),
        (false, Some(false)) => "Not added".to_owned(),
        (false, None) => "Couldn't ask Claude Code (is it installed?)".to_owned(),
    });
    let control: Element<'a, Msg> = match (ctx.mcp_busy, ctx.mcp) {
        (true, _) => quiet_button("Working…"),
        (false, Some(true)) => ctl_button("Remove from Claude Code", Msg::McpRemove),
        (false, _) => ctl_button("Add to Claude Code…", Msg::McpAdd),
    };
    setting_row("throbac's MCP server", words, control, None)
}

/// Voice input in the Chat view: on or off, and when its engine starts.
fn voice<'a>(ctx: &Ctx<'_>) -> Element<'a, Msg> {
    let c = ctx.config;
    let input = setting_row(
        "Voice input",
        vec![
            "The mic in a Chat input: click to talk, click again to stop".into(),
            "Or hold Space in the input; a tap still types a space".into(),
            "The words go in at the cursor; you edit and send them".into(),
            "Esc stops it too; what you said stays in the input".into(),
            "Uses Claude Code's own dictation: needs a Claude.ai login".into(),
            "Language: Claude's own language setting (/config in Claude)".into(),
        ],
        check("Voice input in the Chat view", c.voice, Msg::Voice),
        None,
    );
    let engine = setting_row(
        "Start the voice engine",
        vec![
            "A hidden Claude Code does the listening: one for all tabs, never sent a message".into(),
            "Uses about 150–300 MB while it runs".into(),
            "In the background: about 20 s after throbac opens, once Claude is idle".into(),
            "When I first use the mic: that first press waits a few seconds".into(),
            "Either way it then runs until throbac closes".into(),
            format!("Now: {}", ctx.voice),
        ],
        select(VoiceStart::ALL.to_vec(), Some(c.voice_start), Msg::VoiceStart),
        None,
    );
    section(View::Voice, column![input, engine].into())
}

/// Sounds and desktop notifications.
fn alerts<'a>(ctx: &Ctx<'_>) -> Element<'a, Msg> {
    let s = &ctx.config.sounds;
    let mut sounds: Vec<Sound> = Tone::ALL.into_iter().map(Sound::Tone).collect();
    let custom = ctx
        .config
        .sound_file
        .as_deref()
        .map(|p| Sound::Custom(p.file_name().map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into_owned())));
    sounds.extend(custom.clone());
    let current = match s.tone {
        Some(t) => Some(Sound::Tone(t)),
        None => custom,
    };
    let mut words = vec![
        "Plays when Claude asks for permission, asks a question or wants a plan approved".to_owned(),
        "Repeats until you open that tab".to_owned(),
        "Mute one workspace with the sound button in its header".to_owned(),
    ];
    if cfg!(windows) {
        words.push("A custom sound must be a .wav file".to_owned());
    }
    let pair = |label: &'static str, el: Element<'static, Msg>| row![small(label), el].spacing(5).align_y(Alignment::Center);
    let sound = setting_row(
        "Sound when Claude needs you",
        words,
        column![
            row![select(sounds, current, Msg::Sound), ctl_button("Test", Msg::Test)].spacing(6).align_y(Alignment::Center),
            row![
                pair("every", select(EVERY.map(Secs).to_vec(), Some(Secs(s.every.as_secs())), Msg::Every)),
                pair("stop after", select(STOP_AFTER.map(Secs).to_vec(), Some(Secs(s.max.as_secs())), Msg::StopAfter)),
            ]
            .spacing(10)
            .wrap(),
            check("Mute all sounds", s.mute, Msg::Mute),
        ]
        .spacing(6)
        .into(),
        None,
    );
    let events =
        row(Event::ALL.into_iter().map(|e| check(e.title(), s.events.contains(&e), move |on| Msg::Event(e, on))).collect::<Vec<_>>())
            .spacing(12)
            .wrap()
            .vertical_spacing(4);
    let kinds = setting_row("Alert for", vec!["Which requests make a sound and a notification".into()], events.into(), None);
    let notify = setting_row(
        "Notifications",
        vec![
            if cfg!(windows) { "A Windows notification when Claude needs you" } else { "A desktop notification when Claude needs you" }
                .into(),
            "Chime: once when a reply finishes in a tab you're not looking at".into(),
        ],
        column![
            check("Desktop notifications", s.desktop, Msg::Desktop),
            check("Chime when a reply finishes", s.done_chime, Msg::DoneChime)
        ]
        .spacing(6)
        .into(),
        None,
    );
    section(View::Alerts, column![sound, kinds, notify].into())
}

/// Workspace profiles:
/// 1. the workspaces as chips (each with its profile's icon): click one to pick for it;
/// 2. the profiles table for that workspace: click a profile's name to give it that profile;
/// 3. how profiles work, and sound per workspace.
fn profiles<'a>(ctx: &Ctx<'_>, chosen: Option<u64>) -> Element<'a, Msg> {
    let target = chosen.filter(|id| ctx.workspaces.iter().any(|w| w.0 == *id)).or_else(|| ctx.workspaces.first().map(|w| w.0));
    let chips: Vec<Element<'a, Msg>> = ctx
        .workspaces
        .iter()
        .map(|(id, name, colour, pr)| {
            let on = Some(*id) == target;
            let words = text(name.clone())
                .size(12.5)
                .font(if on { bold() } else { UI_FONT })
                .color(colour.unwrap_or(p().strong))
                .wrapping(text::Wrapping::None);
            let inner = row![icon_of(*pr, 12.0), words].spacing(6).align_y(Alignment::Center);
            button(inner)
                .padding([5, 10])
                .on_press(Msg::ProfileFor(*id))
                .style(move |_, st| button::Style {
                    background: Some(Background::Color(if on {
                        p().element
                    } else if st == button::Status::Hovered {
                        p().hover
                    } else {
                        Color::TRANSPARENT
                    })),
                    text_color: p().text,
                    border: edge(if on { p().strong } else { p().border_hi }),
                    ..button::Style::default()
                })
                .into()
        })
        .collect();
    let picked =
        target.and_then(|id| ctx.workspaces.iter().find(|w| w.0 == id)).map_or(termcode_core::workspace::Profile::Standard, |w| w.3);
    let table =
        crate::modal::profile_table(picked, crate::profile::Globals::of(ctx.config), move |x| target.map(|id| Msg::WsProfile(id, x)));
    let chips: Element<'a, Msg> = if chips.is_empty() {
        text("No workspaces yet.").size(12).color(p().dim).into()
    } else {
        row(chips).spacing(6).wrap().vertical_spacing(6).into()
    };
    let yours = column![
        text("Your workspaces").size(14).font(bold()).color(p().strong),
        row![
            text("•").size(12).color(p().dim),
            text("Pick a workspace, then click a profile's name to give it that profile").size(12).color(p().muted)
        ]
        .spacing(7),
        row![text("•").size(12).color(p().dim), text("A pick applies at once").size(12).color(p().muted)].spacing(7),
        container(chips).padding(Padding { top: 10.0, ..Padding::ZERO }),
        container(table).padding(Padding { top: 14.0, ..Padding::ZERO }),
    ]
    .spacing(3);
    let yours = column![container(yours).padding([14, 0]), hrule()];
    let what = setting_row(
        "How profiles work",
        vec![
            "A preset bundle of a workspace's settings, over the ones in Settings".into(),
            "A workspace's own switch (header or menu) wins over its profile".into(),
            "Never changes Claude's model, effort, mode or view".into(),
            "Change one here, from its icon in the panel, its header tag, or right-click → Profile…".into(),
        ],
        Space::new().into(),
        None,
    );
    let sound = setting_row(
        "Sound per workspace",
        vec![
            "The sound button in a workspace's header (or ⋯ → Sound…)".into(),
            "Follow Settings (the default) or Muted".into(),
            "Tasking also has Always on: plays even when Settings are muted".into(),
        ],
        Space::new().into(),
        None,
    );
    section(View::Profiles, column![yours, what, sound].into())
}

/// A profile's icon in its colour.
fn icon_of<'a>(pr: termcode_core::workspace::Profile, size: f32) -> Element<'a, Msg> {
    crate::icons::icon(crate::profile_icon(pr), size, crate::profile_colour(pr))
}

/// Memory guard: on or off, its limits, and the reports folder.
fn memory_guard<'a>(ctx: &Ctx<'_>) -> Element<'a, Msg> {
    let g = ctx.config.memory_guard;
    let watch = setting_row(
        "Watch memory",
        vec![
            "Watches throbac, each tab's processes and the PC's free memory".into(),
            "Past a limit, or a fast spike: a notice offers to restart throbac, sleep a Chat tab or stop a tab (it asks first)".into(),
            "Saves a report each time".into(),
        ],
        column![check("Watch memory", g.on, Msg::GuardOn), ctl_button("Open reports folder", Msg::OpenReports)].spacing(8).into(),
        None,
    );
    let pct = |list: &[u32]| list.iter().map(|&v| Pct(v)).collect::<Vec<_>>();
    let pair =
        |label: &'static str, el: Element<'a, Msg>| row![container(small(label)).width(150), el].spacing(5).align_y(Alignment::Center);
    let limits = setting_row(
        "Limits",
        vec![
            "Shares of this PC's RAM".into(),
            "Heavy workspaces: no per-tab limit (spikes still count)".into(),
            "After an unexpected close, safe mode applies them to every tab for 5 minutes, without asking".into(),
        ],
        column![
            pair("throbac over", select(pct(&GUARD_THROBAC), Some(Pct(g.throbac)), Msg::GuardThrobac)),
            pair("a tab over", select(pct(&GUARD_TAB), Some(Pct(g.tab)), Msg::GuardTab)),
            pair("free memory under", select(pct(&GUARD_FREE), Some(Pct(g.free)), Msg::GuardFree)),
            pair("a spike: growth over", select(GUARD_SPIKE_GB.map(Gb).to_vec(), Some(Gb(g.spike_gb)), Msg::GuardSpike)),
            pair("within", select(GUARD_SPIKE_SECS.map(|s| Secs(s.into())).to_vec(), Some(Secs(g.spike_secs.into())), Msg::GuardWindow)),
        ]
        .spacing(6)
        .into(),
        None,
    );
    section(View::Memory, column![watch, limits].into())
}

/// Restarting tabs on a new Claude Code (checking and updating are in General → Updates).
fn claude_restarts<'a>(ctx: &Ctx<'_>) -> Element<'a, Msg> {
    let words = vec![
        "Open tabs keep the Claude Code version they started with".into(),
        "A green ↑ on a tab's Chat | Native switch restarts it on the new one (asks first if busy)".into(),
        "Automatic restarts: Chat tabs once idle, Native tabs after 10 quiet minutes".into(),
        "Check for updates and Update Claude Code: Settings → General".into(),
    ];
    let mut controls = column![check("Restart tabs automatically", ctx.config.claude_auto_restart, Msg::ClaudeAutoRestart)].spacing(6);
    if ctx.claude_outdated > 0 {
        let n = ctx.claude_outdated;
        controls = controls.push(text(format!("{n} tab{} on an older version", if n == 1 { "" } else { "s" })).size(12).color(p().warn));
    }
    setting_row("Restarting on a new Claude Code", words, controls.into(), None)
}

/// Usage limits: auto-continue (its switch and prompt) and keeping the PC awake.
fn limits<'a>(ctx: &Ctx<'_>) -> Element<'a, Msg> {
    let c = ctx.config;
    let prompt = text_input(config::CONTINUE_PROMPT, &c.continue_prompt)
        .on_input(Msg::ContinuePrompt)
        .font(FONT)
        .size(12)
        .padding([5, 8])
        .style(field);
    let resume = setting_row(
        "Auto-continue",
        vec![
            "Sends the prompt below 1 minute after the limit resets".into(),
            "Tries once more 5 minutes later if no turn started".into(),
            "Per workspace: the switch in its header or menu, or its profile".into(),
            "Per tab: the line above its input".into(),
            "Only while throbac is open".into(),
        ],
        check("Continue tabs the limit stopped", c.auto_continue, Msg::AutoContinue),
        Some(column![text("The prompt it sends").size(12).color(p().muted), prompt].spacing(4).into()),
    );
    let mut words = vec![
        "Holds off automatic sleep only: the screen still blanks and locks".to_owned(),
        "If the PC slept past a reset, throbac asks before continuing".to_owned(),
        "Heavy and Tasking workspaces keep it awake while their tabs run, even with this off".to_owned(),
    ];
    if termcode_core::awake::CAN_WAKE {
        words.push("Sets a wake timer for each reset (if the power plan allows wake timers)".to_owned());
    }
    let awake = setting_row("Keep the PC awake", words, check("Keep the PC awake while throbac runs", c.keep_awake, Msg::KeepAwake), None);
    section(View::Limits, column![resume, awake].into())
}

/// About throbac: the version and where it's installed from (updates are in General), and the
/// log: open it, or copy its end to send.
fn about<'a>(ctx: &Ctx<'_>) -> Element<'a, Msg> {
    let version = crate::update::version().unwrap_or(crate::whatsnew::VERSION);
    let paras = match ctx.install {
        Some(i) => vec![
            format!("Version {version} ({})", i.short()),
            match i.source() {
                Some(src) => format!("From {}", tilde(src)),
                None => format!("From GitHub ({})", crate::update::RELEASES),
            },
            "Check for updates: Settings → General".into(),
        ],
        None => vec![
            format!("Version {version}"),
            if cfg!(windows) {
                "A local build without updates: run launcher\\install.ps1 once, or use the GitHub build"
            } else {
                "A local build without updates: run launcher/install.sh once, or use the GitHub build"
            }
            .into(),
        ],
    };
    let me = setting_row("throbac", paras, Space::new().into(), None);
    let code = setting_row(
        "Open source",
        vec![
            "Free and open source: MIT or Apache-2.0, your choice".into(),
            format!("Code, bug reports and ideas: github.com/{}", crate::update::CODE),
        ],
        ctl_button("Open on GitHub", Msg::OpenCode),
        None,
    );
    let mut words = vec![
        "What throbac did: tabs starting and ending, view switches, updates, voice, errors".to_owned(),
        "Never your prompts, Claude's replies, files or account".to_owned(),
        format!("Copy log copies its last {} lines, to paste into a message", crate::log::COPY_LINES),
    ];
    if let Some(path) = &ctx.log {
        words.push(tilde(path));
    }
    let log =
        setting_row("Log", words, row![ctl_button("Open log", Msg::OpenLog), ctl_button("Copy log", Msg::CopyLog)].spacing(6).into(), None);
    section(View::About, column![me, code, log].into())
}

/// A section's page: its title, then its rows.
fn section<'a>(v: View, body: Element<'a, Msg>) -> Element<'a, Msg> {
    column![text(v.title()).size(20).font(Font { weight: Weight::Semibold, ..UI_FONT }).color(p().strong), hrule(), body].spacing(6).into()
}

/// "Checked …" is shown once a check has finished, not while one runs or an update does.
fn can_check(u: &UpdateState) -> bool {
    matches!(u, UpdateState::UpToDate | UpdateState::CheckFailed(_) | UpdateState::New(_) | UpdateState::NewUnknown)
}

/// "Checked 9m ago" under Updates.
fn checked_line(u: &UpdateState, checked: Option<u64>) -> Option<String> {
    checked.filter(|_| can_check(u)).map(|secs| format!("Checked {}", crate::ago(secs)))
}

fn status_view<'a>(ctx: &Ctx<'_>) -> Element<'a, Msg> {
    let c = ctx.statusline;
    let n = c.order.len();
    let mut widgets = column![lbl("Widgets · order and visibility")].spacing(0);
    for (i, w) in c.order.iter().copied().enumerate() {
        let arrow = |s: &'static str, ok: bool, by: isize| {
            button(text(s).size(12).color(if ok { p().text } else { p().disabled }))
                .padding([0, 7])
                .on_press_maybe(ok.then_some(Msg::Shift(i, by)))
                .style(move |_, st| button::Style {
                    background: (ok && st == button::Status::Hovered).then_some(Background::Color(p().hover)),
                    text_color: p().text,
                    border: edge(p().border_hi),
                    ..button::Style::default()
                })
        };
        widgets = widgets.push(
            container(
                row![
                    container(check(w.title(), c.shown(w), move |on| Msg::Shown(w, on))).width(Length::Fill),
                    text(sample_text(w)).font(FONT).size(11).color(p().dim),
                    arrow("↑", i > 0, -1),
                    arrow("↓", i + 1 < n, 1)
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            )
            .padding([5, 0])
            .style(|_| container::Style { border: Border { color: p().border, width: 0.0, radius: 0.0.into() }, ..Default::default() }),
        );
        widgets = widgets.push(hrule());
    }
    let seps = row(["│", "▏", "·", " "].into_iter().map(|s| {
        let on = c.sep == s;
        button(text(if s == " " { "space" } else { s }).size(11.5).font(Font { weight: Weight::Semibold, ..UI_FONT }).color(if on {
            p().strong
        } else {
            p().muted
        }))
        .padding([3, 10])
        .on_press(Msg::Separator(s))
        .style(move |_, _| button::Style {
            background: on.then_some(Background::Color(p().raised)),
            border: if on { edge(p().mark) } else { Border::default() },
            ..button::Style::default()
        })
        .into()
    }));
    let seps = container(seps).style(|_| container::Style { border: edge(p().border_hi), ..Default::default() });
    let options = row![lbl("Separator"), seps, check("labels", c.labels, Msg::Labels)].spacing(18).align_y(Alignment::Center);
    let left = column![widgets, options, lbl("Preview"), preview(c)].spacing(14);
    let file = container(text(c.to_toml()).font(FONT).size(12).line_height(1.55).color(p().text))
        .padding(10)
        .width(Length::Fill)
        .style(|_| container::Style { background: Some(Background::Color(p().bg)), border: edge(p().border), ..Default::default() });
    let right = column![lbl("File"), file].spacing(8);
    row![container(left).width(Length::FillPortion(13)), container(right).width(Length::FillPortion(10))].spacing(20).into()
}

/// A Claude tab's status line with sample values (the preview always shows the
/// Claude layout).
fn sample() -> statusline::State {
    statusline::State {
        mode: "default".into(),
        model: "claude-opus-5-5".into(),
        effort: "high".into(),
        ctx: Some((48_200, 200_000)),
        usage: Some(64.0),
        cost: Some(1.84),
        branch: Some("main".into()),
        session: std::time::Duration::from_secs(754),
        version: Some("2.3.1".into()),
        diff: (12, 3),
        ..Default::default()
    }
}

/// One widget's sample value, for its row in the list.
fn sample_text(w: Widget) -> String {
    let only = statusline::Config { order: vec![w], on: vec![w], sep: String::new(), labels: false };
    statusline::segments(&only, &sample()).into_iter().map(|s| s.text).next().unwrap_or_default()
}

fn preview<'a>(c: &statusline::Config) -> Element<'a, Msg> {
    let mut line = row![].height(Length::Fill).align_y(Alignment::Center);
    for (i, seg) in statusline::segments(c, &sample()).into_iter().enumerate() {
        if i > 0 {
            line = line.push(mono(c.sep.clone(), p().dim).wrapping(text::Wrapping::None));
        }
        let fg = crate::theme::chat(crate::theme::Slot::Fg, seg.fg);
        let body: Element<'a, Msg> = if seg.widget == Widget::Mode {
            text(seg.text).size(10.5).font(Font { weight: Weight::Bold, ..UI_FONT }).color(fg).into()
        } else {
            row![mono(seg.label, p().dim).wrapping(text::Wrapping::None), mono(seg.text, fg).wrapping(text::Wrapping::None)].into()
        };
        line = line.push(container(body).padding([0, 10]));
    }
    container(line)
        .height(26)
        .width(Length::Fill)
        .clip(true)
        .style(|_| container::Style { border: edge(p().border), ..Default::default() })
        .into()
}

/// The Settings window: scrim, a box up to 1040 × 720 (40 px inside the window), a title band
/// with the section's file and ×, then the sections' sidebar beside the shown one. Clicking the
/// scrim closes it.
fn modal<'a>(shown: View, meta: String, body: Element<'a, Msg>) -> Element<'a, Msg> {
    let close = button(text("×").size(20)).padding([0, 6]).on_press(Msg::Close).style(|_, st| button::Style {
        background: None,
        text_color: if st == button::Status::Hovered { p().strong } else { p().dim },
        ..button::Style::default()
    });
    let head = row![
        text("Settings").size(22).line_height(1.0).font(Font { weight: Weight::Semibold, ..UI_FONT }).color(p().strong),
        // The section's file, cut at the right when the window is narrow (× stays).
        container(text(meta).size(11).font(Font { weight: Weight::Semibold, ..FONT }).color(p().dim).wrapping(text::Wrapping::None))
            .width(Length::Fill)
            .align_x(iced::alignment::Horizontal::Right)
            .clip(true),
        close
    ]
    .spacing(14)
    .align_y(Alignment::Center)
    .padding(Padding { top: 14.0, right: 16.0, bottom: 12.0, left: 20.0 });
    let mut nav = column![].spacing(2).padding(Padding { top: 12.0, right: 10.0, bottom: 12.0, left: 10.0 });
    for item in View::NAV {
        nav = nav.push(match item {
            Some(v) => nav_item(v, v == shown),
            None => container(hrule()).padding([6, 6]).into(),
        });
    }
    let side = container(scrollable(nav))
        .width(196)
        .height(Length::Fill)
        .style(|_| container::Style { background: Some(Background::Color(p().bg)), ..Default::default() });
    let vrule = container(Space::new())
        .width(1)
        .height(Length::Fill)
        .style(|_| container::Style { background: Some(Background::Color(p().border)), ..Default::default() });
    let page = scrollable(container(body).padding(Padding { top: 18.0, right: 26.0, bottom: 24.0, left: 26.0 }))
        .id(PAGE_ID)
        .height(Length::Fill)
        .width(Length::Fill);
    let card = container(column![head, hrule(), row![side, vrule, page].height(Length::Fill)])
        .max_width(1040)
        .max_height(720)
        .width(Length::Fill)
        .height(Length::Fill)
        .clip(true)
        .style(|_| container::Style {
            background: Some(Background::Color(p().panel)),
            border: edge(p().border_hi).rounded(shape().surface),
            ..Default::default()
        });
    let card = mouse_area(card).on_press(Msg::Inside);
    let frame = container(opaque(card)).center(Length::Fill).padding(40);
    mouse_area(frame.style(|_| container::Style { background: Some(Background::Color(p().scrim)), ..Default::default() }))
        .on_press(Msg::Close)
        // Holds the pointer, so nothing under the window opens its tooltip over it.
        .interaction(iced::mouse::Interaction::Idle)
        .into()
}

/// A section in the sidebar: the shown one filled.
fn nav_item<'a>(v: View, on: bool) -> Element<'a, Msg> {
    let label = text(v.title()).size(13).font(if on { Font { weight: Weight::Semibold, ..UI_FONT } } else { UI_FONT }).color(if on {
        p().on_picked
    } else {
        p().text
    });
    button(label)
        .width(Length::Fill)
        .padding([6, 10])
        .on_press(Msg::Show(v))
        .style(move |_, st| button::Style {
            background: if on {
                Some(Background::Color(p().picked))
            } else {
                (st == button::Status::Hovered).then_some(Background::Color(p().hover))
            },
            text_color: p().text,
            border: Border { radius: shape().control.into(), ..Border::default() },
            ..button::Style::default()
        })
        .into()
}

/// A setting as one block, so each control sits under the words it belongs to: its
/// title, its short bullets, `extra`, then its controls right under them; a rule below.
fn setting_row<'a>(title: &'a str, bullets: Vec<String>, controls: Element<'a, Msg>, extra: Option<Element<'a, Msg>>) -> Element<'a, Msg> {
    let mut block = column![text(title).size(14).font(bold()).color(p().strong)].spacing(3);
    for b in bullets {
        block = block.push(row![text("•").size(12).color(p().dim), text(b).size(12).line_height(1.45).color(p().muted)].spacing(7));
    }
    if let Some(x) = extra {
        block = block.push(container(x).padding(Padding { top: 6.0, ..Padding::ZERO }));
    }
    block = block.push(container(controls).padding(Padding { top: 8.0, ..Padding::ZERO }));
    column![container(block).padding([14, 0]), hrule()].into()
}

fn bold() -> Font {
    Font { weight: Weight::Bold, ..UI_FONT }
}

/// A control's 1px edge (rounded in the Claude themes).
fn edge(c: Color) -> Border {
    Border { color: c, width: 1.0, radius: shape().control.into() }
}

fn hrule<'a>() -> Element<'a, Msg> {
    container(Space::new())
        .width(Length::Fill)
        .height(1)
        .style(|_| container::Style { background: Some(Background::Color(p().border)), ..Default::default() })
        .into()
}

/// `.lbl`: UI 10/700 uppercase, muted.
fn lbl<'a>(s: &str) -> Element<'a, Msg> {
    text(s.to_uppercase()).size(10).font(bold()).color(p().muted).into()
}

fn th<'a>(s: &str) -> container::Container<'a, Msg> {
    container(lbl(s))
}

fn mono<'a>(s: String, c: Color) -> text::Text<'a> {
    text(s).font(FONT).size(12).color(c).shaping(text::Shaping::Advanced)
}

fn small<'a>(s: &'a str) -> Element<'a, Msg> {
    text(s).size(12).color(p().text).into()
}

/// A bordered control button (element fill, 1px border-hi).
fn ctl_button<'a>(s: &'a str, on: Msg) -> Element<'a, Msg> {
    button(text(s).size(12).color(p().text))
        .padding([3, 9])
        .on_press(on)
        .style(|_, st| button::Style {
            background: Some(Background::Color(if st == button::Status::Hovered { p().hover } else { p().element })),
            text_color: p().text,
            border: edge(p().border_hi),
            ..button::Style::default()
        })
        .into()
}

/// A button that can't be pressed now ("Checking…"): no fill, dim text.
fn quiet_button<'a>(s: &'a str) -> Element<'a, Msg> {
    button(text(s).size(12).color(p().dim))
        .padding([3, 9])
        .style(|_, _| button::Style { background: None, text_color: p().dim, border: edge(p().border), ..button::Style::default() })
        .into()
}

/// A red button for what can't be undone ("Remove").
fn danger_button<'a>(s: &'a str, on: Msg) -> Element<'a, Msg> {
    button(text(s).size(12).font(bold()).color(p().on_danger))
        .padding([3, 10])
        .on_press(on)
        .style(|_, st| button::Style {
            background: Some(Background::Color(if st == button::Status::Hovered { p().danger_hi } else { p().danger })),
            text_color: p().on_danger,
            border: Border { radius: shape().control.into(), ..Border::default() },
            ..button::Style::default()
        })
        .into()
}

/// The split CTA's parts: the theme's strong fill, bold text, lighter on hover.
fn cta<'a>(s: &'a str, on: Msg) -> Element<'a, Msg> {
    button(text(s).size(12.5).font(bold()).color(p().on_fill))
        .padding([6, 12])
        .on_press(on)
        .style(|_, st| button::Style {
            background: Some(Background::Color(if st == button::Status::Hovered { p().fill_hover } else { p().fill })),
            text_color: p().on_fill,
            border: Border { radius: shape().control.into(), ..Border::default() },
            ..button::Style::default()
        })
        .into()
}

fn menu_row<'a>(s: &'a str, on: Msg) -> Element<'a, Msg> {
    container(button(text(s).size(12).color(p().text)).padding([5, 12]).on_press(on).style(|_, st| button::Style {
        background: Some(Background::Color(if st == button::Status::Hovered { p().hover } else { p().element })),
        text_color: p().text,
        border: Border { radius: shape().control.into(), ..Border::default() },
        ..button::Style::default()
    }))
    .style(|_| container::Style { border: edge(p().border_hi), ..Default::default() })
    .into()
}

fn check<'a>(label: &'a str, on: bool, f: impl Fn(bool) -> Msg + 'a) -> Element<'a, Msg> {
    checkbox(on)
        .label(label)
        .on_toggle(f)
        .size(13)
        .spacing(5)
        .text_size(12)
        .style(|_, st| {
            let checked = matches!(st, checkbox::Status::Active { is_checked: true } | checkbox::Status::Hovered { is_checked: true });
            let hover = matches!(st, checkbox::Status::Hovered { .. });
            checkbox::Style {
                background: Background::Color(if checked { p().fill } else { p().input }),
                icon_color: p().on_fill,
                border: edge(if checked {
                    p().fill
                } else if hover {
                    p().hover_edge
                } else {
                    p().border_hi
                })
                .rounded(shape().control / 2.0),
                text_color: Some(p().text),
            }
        })
        .into()
}

/// A `<select>`: black bg, 1px border-hi, UI 12.
fn select<'a, T: ToString + PartialEq + Clone + 'a>(options: Vec<T>, current: Option<T>, on: impl Fn(T) -> Msg + 'a) -> Element<'a, Msg> {
    pick_list(options, current, on)
        .text_size(12)
        .padding([3, 6])
        .style(|_, st| pick_list::Style {
            text_color: p().text,
            placeholder_color: p().dim,
            handle_color: p().muted,
            background: Background::Color(p().input),
            border: edge(if st == pick_list::Status::Hovered { p().hover_edge } else { p().border_hi }),
        })
        .menu_style(|_| iced::overlay::menu::Style {
            background: Background::Color(p().element),
            border: edge(p().border_hi),
            text_color: p().text,
            selected_text_color: p().on_picked,
            selected_background: Background::Color(p().picked),
            shadow: Default::default(),
        })
        .into()
}

fn field(_: &iced::Theme, st: text_input::Status) -> text_input::Style {
    text_input::Style {
        background: Background::Color(p().input),
        border: edge(if matches!(st, text_input::Status::Focused { .. }) { p().mark } else { p().border_hi }),
        icon: p().dim,
        placeholder: p().dim,
        value: p().text,
        selection: p().selection[0],
    }
}

/// `/home/u/.config/x` → `~/.config/x`.
fn tilde(p: &Path) -> String {
    match termcode_core::platform::home() {
        Some(h) if !h.as_os_str().is_empty() => match p.strip_prefix(&h) {
            Ok(rest) => format!("~/{}", rest.display()),
            Err(_) => p.display().to_string(),
        },
        _ => p.display().to_string(),
    }
}

fn write(p: &Path, s: &str) -> std::io::Result<()> {
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir)?;
    }
    termcode_chat::doc::atomic_write(p, s.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with<R>(f: impl FnOnce(&Ctx) -> R) -> R {
        let (c, sl) = (config::Settings::default(), statusline::Config::default());
        f(&Ctx {
            config: &c,
            statusline: &sl,
            zoom: 110,
            auto_zoom: 110,
            models: &[],
            install: None,
            update: UpdateState::UpToDate,
            checked: None,
            claude_installed: None,
            claude: ClaudeState::UpToDate,
            claude_outdated: 0,
            log: None,
            images: None,
            cleanup: Cleanup::Idle,
            workspaces: Vec::new(),
            voice: "Not running",
            mcp: None,
            mcp_busy: false,
        })
    }

    /// A scratch folder under the target dir, never the real ~/.config.
    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("throbac-settings-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn changes_are_written_and_handed_over() {
        let dir = scratch("write");
        let paths = Paths {
            config: Some(dir.join("config.toml")),
            statusline: Some(dir.join("statusline.toml")),
            aliases: Some(dir.join("aliases.toml")),
        };
        let mut s = Settings::new(View::Main, paths);
        let Effect::Config(c) = with(|ctx| s.update(Msg::Every(Secs(5)), ctx)) else { panic!() };
        assert_eq!(c.sounds.every.as_secs(), 5);
        assert_eq!(config::Settings::load(&dir.join("config.toml")).unwrap().0, c);
        let Effect::Config(c) = with(|ctx| s.update(Msg::Event(Event::Question, false), ctx)) else { panic!() };
        assert_eq!(c.sounds.events, [Event::Permission, Event::Plan]);
        let Effect::StatusLine(l) = with(|ctx| s.update(Msg::Shown(Widget::Usage, true), ctx)) else { panic!() };
        assert!(l.shown(Widget::Usage));
        assert_eq!(statusline::Config::load(&dir.join("statusline.toml")).unwrap().0.to_toml(), l.to_toml());
        let Effect::Config(c) = with(|ctx| s.update(Msg::Voice(false), ctx)) else { panic!() };
        assert!(!c.voice);
        let Effect::Config(c) = with(|ctx| s.update(Msg::VoiceStart(VoiceStart::FirstUse), ctx)) else { panic!() };
        assert_eq!(c.voice_start, VoiceStart::FirstUse);
        assert_eq!(with(|ctx| s.update(Msg::Test, ctx)), Effect::TestSound);
        assert_eq!(with(|ctx| s.update(Msg::Zoom(1), ctx)), Effect::Zoom(1));
        assert_eq!(with(|ctx| s.update(Msg::Update, ctx)), Effect::Update);
        assert_eq!(with(|ctx| s.update(Msg::CheckNow, ctx)), Effect::CheckNow);
        assert_eq!(with(|ctx| s.update(Msg::OpenLog, ctx)), Effect::OpenLog);
        assert_eq!(with(|ctx| s.update(Msg::OpenCode, ctx)), Effect::OpenCode);
        assert_eq!(with(|ctx| s.update(Msg::CopyLog, ctx)), Effect::CopyLog);
        assert_eq!(with(|ctx| s.update(Msg::CleanImages, ctx)), Effect::CountImages);
        assert_eq!(with(|ctx| s.update(Msg::CleanYes, ctx)), Effect::CleanImages);
        assert_eq!(with(|ctx| s.update(Msg::CleanNo, ctx)), Effect::CleanCancel);
        let Effect::Config(c) = with(|ctx| s.update(Msg::Theme(Appearance::ClaudeDark), ctx)) else { panic!() };
        assert_eq!(c.theme, Appearance::ClaudeDark);
        assert_eq!(checked_line(&UpdateState::UpToDate, Some(540)).as_deref(), Some("Checked 9m ago"));
        assert_eq!(checked_line(&UpdateState::New(3), Some(5)).as_deref(), Some("Checked just now"));
        assert_eq!(checked_line(&UpdateState::Checking, Some(540)), None, "not while checking");
        assert_eq!(checked_line(&UpdateState::UpToDate, None), None, "never checked");
        assert!(!can_check(&UpdateState::Updating) && !can_check(&UpdateState::Ready));
        // Nothing changed: nothing written.
        assert_eq!(with(|ctx| s.update(Msg::Mute(false), ctx)), Effect::None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn aliases_save_only_without_errors() {
        let dir = scratch("aliases");
        let file = dir.join("aliases.toml");
        let mut s = Settings::new(View::Main, Paths { aliases: Some(file.clone()), ..Paths::default() });
        // No file yet: the defaults.
        assert_eq!(with(|ctx| s.update(Msg::Show(View::Aliases), ctx)), Effect::FocusTry);
        assert_eq!(s.source.text().trim_end(), aliases::DEFAULT.trim_end());
        s.source = text_editor::Content::with_text("[alias.x]\nrun = [\"/model claude-haiku-5-5\"]\nbogus\n");
        assert!(matches!(with(|ctx| s.update(Msg::Save, ctx)), Effect::Toast { .. }));
        assert!(!file.exists());
        s.source = text_editor::Content::with_text("[alias.x]\nrun = [\"/model claude-haiku-5-5\"]\n");
        let Effect::Aliases(list) = with(|ctx| s.update(Msg::Save, ctx)) else { panic!() };
        assert_eq!(list[0].name, "x");
        assert!(std::fs::read_to_string(&file).unwrap().contains("[alias.x]"));
        with(|ctx| s.update(Msg::ResetAliases, ctx));
        assert_eq!(s.source.text().trim_end(), aliases::DEFAULT.trim_end());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn labels() {
        assert_eq!(Secs(2).to_string(), "2 s");
        assert_eq!(Secs(120).to_string(), "2 min");
        assert_eq!(Sound::Tone(Tone::Bell).to_string(), "Soft bell");
        assert_eq!(sample_text(Widget::Ctx), "24% · 48.2k");
    }
}
