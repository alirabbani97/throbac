//! throbac (iced): one window; workspaces (termcode-core `workspace`) each with a row of session
//! tabs, one terminal per tab. Only the current workspace is shown; the others keep running.

// A Windows release build opens no console window beside its own.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod alert;
mod annotate;
mod autocontinue;
mod busy;
mod card;
mod chat;
mod claude_update;
mod control;
mod crash;
mod droppos;
mod filetree;
mod find;
mod goto;
mod guide;
mod icons;
mod images;
mod log;
mod mcp;
mod memguard;
mod menu;
mod modal;
mod panels;
mod profile;
mod relay;
mod resources;
mod rewind;
mod sessions;
mod settings;
mod sidebar;
mod terminal;
mod theme;
mod toast;
mod update;
mod voice;
mod whatsnew;

use std::cell::{Cell, RefCell};
#[cfg(unix)]
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use iced::font::Weight;
use iced::futures::{StreamExt, channel::mpsc};
use iced::keyboard::{Key, Modifiers, key::Named};
use iced::widget::{Space, button, column, container, mouse_area, row, scrollable, text};
use iced::{Alignment, Background, Border, Color, Element, Event, Font, Length, Size, Subscription, Task, window};
use termcode_chat::aliases::{self, Alias};
use termcode_chat::settings::Appearance;
use termcode_chat::{files, gitinfo, picker, screen, statusline, tones, usage};
use termcode_core::conversation::Status;
use termcode_core::select::Selection;
use termcode_core::workspace::{self, Kind, Store};
use termcode_core::{Notice, Terminal, gpu, machine, view};

use terminal::{DRAWS, FONT, TermView, Timing};
use theme::{p, shape};

/// UI font (the window's default); the terminal uses JetBrains Mono (`terminal::FONT`).
const UI_FONT: Font = Font::with_name("Manrope");

/// Workspace panel.
const STRIP_W: f32 = 24.0;
const PANEL_W: f32 = 236.0;
const PANEL_MIN: f32 = 180.0;
const PANEL_MAX: f32 = 560.0;
const HANDLE_W: f32 = 5.0;
const RENAME_ID: &str = "workspace-rename";
const TAB_ROW_HEIGHT: f32 = 32.0;
/// The workspace header above the tab row (`ws_header`), without its 1 px line.
const HEADER_H: f32 = 28.0;
/// The status line at the window's foot, its rule included.
const STATUS_H: f32 = 26.0;
const TAB_TITLE_CHARS: usize = 28;
/// Tab layout at the 12-px monospace font: char advance, a tab's padding + close button, the "+" button.
const TAB_CHAR_PX: f32 = 7.3;
const TAB_CHROME_PX: f32 = 54.0 + TAB_ICON_PX;
/// The icon before a tab's title and its gap.
const TAB_ICON_PX: f32 = 13.0;
/// A chat tab's status slot ("working" / "needs you"), always kept so its × and the tabs after
/// it never move when the status changes.
const TAB_STATUS_PX: f32 = 60.0;
/// A Claude tab's model chip ("Opus", "✦ Fable"): about this wide with its gap.
const MODEL_CHIP_PX: f32 = 48.0;
const NEW_TAB_PX: f32 = 44.0;
/// Tabs shrink to this many title chars; tabs that don't fit even then go into "▾ N" (the strip
/// keeps the shown one in view), and the wheel steps through them all.
const TAB_MIN_CHARS: usize = 8;
/// The "▾ N" button's width.
const TAB_LIST_PX: f32 = 46.0;
/// A fixed-width tab's padding, unread slot and ×, measured (about 44 px at 110%): the room left
/// is its title's.
const TAB_FIXED_CHROME_PX: f32 = 44.0 + TAB_ICON_PX;
/// The shortest gap between two tab steps of the wheel.
const TAB_WHEEL_GAP: std::time::Duration = std::time::Duration::from_millis(150);

/// A screen-mode Claude in a pop-up, for one of Claude Code's global commands the Chat view
/// can't run (`screen::Kind::Popup`): a new session of its own in the tab's folder, started with
/// the command run. Closing the pop-up ends it; the chat is untouched.
struct Popup {
    /// Its notices' id (from `u64::MAX - 1` down, never below `POPUP_IDS`, one per pop-up, so a late exit of an old one is
    /// told apart), the tab it came from, and the command line it ran.
    id: u64,
    tab: u64,
    cmd: String,
    /// The line under its title: what it is and where it runs.
    note: String,
    term: Terminal,
    frac: Cell<f32>,
    sel: RefCell<Selection>,
    flags: Arc<Flags>,
}

/// After a sleep: tabs whose auto-continue fell due while the PC slept (`from`–`to`), held until
/// the user answers or `until` (then they continue).
struct Wake {
    tabs: Vec<u64>,
    from: i64,
    to: i64,
    until: i64,
}

/// The Native-view card's toast key (one at a time).
const NATIVE_TOAST: &str = "native-command";

/// Notice ids at or above this belong to pop-ups (tab ids count up from 0).
const POPUP_IDS: u64 = u64::MAX - (1 << 32);
/// A split's shell sends its notices as `SPLIT_IDS + tab id` (below the pop-ups' ids).
const SPLIT_IDS: u64 = u64::MAX - (2 << 32);

/// A tab's split (Ctrl+\, the palette): a shell in the tab's folder beside it (`down`: below),
/// the tab's own view keeping the larger part. Lives while the tab does, across view changes.
struct Split {
    term: Terminal,
    frac: Cell<f32>,
    sel: RefCell<Selection>,
    flags: Arc<Flags>,
    cwd: PathBuf,
    down: bool,
}

/// Shared between a tab and its terminal's notify callback (a background thread).
#[derive(Default)]
struct Flags {
    /// Only the shown tab asks for repaints; switching tabs repaints anyway.
    visible: AtomicBool,
    /// A Wakeup is already queued, so a flood produces one repaint per UI turn.
    queued: AtomicBool,
    /// The tab this terminal ran in was dropped (stopped, closed, or replaced by a view change or
    /// a restart): nothing more from this terminal reaches the app.
    gone: AtomicBool,
}

impl Flags {
    /// Whether a notice from this terminal goes to the app. None once its tab is gone: the
    /// terminal's end of file can come well after its claude has (what it started can hold the
    /// terminal open a while), and a late Exit would stop the tab that took its place, which
    /// then waited for Enter or Resume. A Wakeup only from the shown tab (`visible`, when asked),
    /// one at a time.
    fn pass(&self, n: &Notice, shown_only: bool) -> bool {
        if self.gone.load(Ordering::Acquire) {
            return false;
        }
        *n != Notice::Wakeup || !((shown_only && !self.visible.load(Ordering::Acquire)) || self.queued.swap(true, Ordering::AcqRel))
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Live {
    Quiet,
    Working,
    NeedsYou,
}

/// A badge, UI 10/700 on the fill (white in throbac): "needs you", "2 waiting".
fn badge<'a>(label: String) -> Element<'a, Message> {
    container(text(label).size(10).font(Font { weight: Weight::Bold, ..UI_FONT }).color(p().on_fill).wrapping(text::Wrapping::None))
        .padding([0, 4])
        .style(|_| rounded(p().fill, shape().control))
        .into()
}

/// A running tab. `id` is its `workspace::Tab` id.
struct Tab {
    id: u64,
    body: Body,
    frac: Cell<f32>,
    sel: RefCell<Selection>,
    flags: Arc<Flags>,
    /// For the status line's session time.
    started: std::time::Instant,
}

impl Drop for Tab {
    /// Before its terminal is dropped (killing its process): what that terminal still says is
    /// dropped, not taken for the tab that replaces this one.
    fn drop(&mut self) {
        self.flags.gone.store(true, Ordering::Release);
    }
}

/// What a running tab shows: a terminal (shells, Claude in Native view) or a chat (Claude in
/// machine mode).
enum Body {
    Term(Terminal),
    Chat(Box<chat::Session>),
}

impl Tab {
    fn term(&self) -> Option<&Terminal> {
        match &self.body {
            Body::Term(t) => Some(t),
            Body::Chat(_) => None,
        }
    }
}

struct App {
    store: Store,
    /// None: no data dir (no HOME); nothing is saved.
    store_path: Option<PathBuf>,
    /// Running tabs of every open workspace.
    tabs: Vec<Tab>,
    /// The tab on screen, for focus reports and repaint gating.
    shown: Option<u64>,
    notices: mpsc::UnboundedSender<(u64, Notice)>,
    /// Chat tabs' machine-mode output, from their reader threads.
    chat_out: mpsc::UnboundedSender<(u64, machine::Output)>,
    /// Voice input in the Chat view (voice.rs): its hidden Claude, the dictation in progress, and
    /// where the engine's events go. Never a tab: not busy, not counted, not restarted.
    voice: voice::Voice,
    voice_out: mpsc::UnboundedSender<voice::Event>,
    /// When throbac opened (the voice engine's background start waits a little).
    opened_at: std::time::Instant,
    /// Workspace panel shown, its width, and whether its edge is being dragged.
    panel: bool,
    panel_w: f32,
    resizing: bool,
    /// The open floating menu.
    overlay: Option<menu::Menu>,
    confirm: Option<Confirm>,
    /// The New workspace modal.
    new_ws: Option<modal::NewWorkspace>,
    /// The profile dialog: its workspace and the profile picked so far (set only by Apply).
    profile_dialog: Option<(u64, workspace::Profile)>,
    /// Claude tabs changing view: the old process is ending; the new one starts once it has
    /// (single writer: never both on one session).
    switching: Vec<u64>,
    /// What a Claude tab's next native-view start adds (Remote Control, a command to run); taken
    /// by that start, so later ones are plain.
    extras: std::collections::HashMap<u64, workspace::Extras>,
    /// The pop-up Claude (screen-only global commands), and how many have been opened.
    popup: Option<Popup>,
    popups: u64,
    /// Tasks raised outside `update` (toasts from starting tabs), run after the current message.
    later: Vec<Task<Message>>,
    /// Workspace being renamed inline, and the field's text.
    renaming: Option<(u64, String)>,
    toasts: toast::Toasts,
    window_focused: bool,
    /// Window size at 100% zoom (OS-logical px), which a zoom change leaves alone: `win` gives it
    /// in the view's units.
    width: f32,
    height: f32,
    zoom: f32,
    default_zoom: f32,
    /// The user picked a zoom; a new default (monitor, OS scaling) no longer overrides it.
    zoom_custom: bool,
    /// Monitor width in OS-logical px, once known.
    monitor_w: Option<f32>,
    /// When the zoom tip appeared.
    zoom_tip: Option<std::time::Instant>,
    os_scale: f32,
    timing: Option<Timing>,
    /// The shown tab's live folder (a shell's current one) and its branch.
    here: Option<Here>,
    /// Repo facts per folder (name, recent commits), loaded off the UI thread; None outside a repo.
    repos: std::collections::HashMap<PathBuf, Option<gitinfo::Info>>,
    statusline: statusline::Config,
    /// Sound settings (config.toml's, edited in Settings).
    sounds: tones::Settings,
    /// config.toml: sounds, the custom sound file and the saved zoom (Settings).
    config: termcode_chat::settings::Settings,
    /// The desktop's light / dark mode, last known (for Appearance → Match system).
    system_mode: iced::theme::Mode,
    /// The Settings modal, while open.
    settings: Option<settings::Settings>,
    /// Update throbac (update.rs): what the source folder has, and the install's progress.
    upd: Upd,
    /// Seconds until the next update check.
    upd_wait: u32,
    /// Native Claude tabs' latest status-line figures (relay.rs), by session id, with the
    /// saved file's time so an unchanged file isn't read again.
    native_status: std::collections::HashMap<String, (std::time::SystemTime, relay::Status)>,
    /// Native Claude tabs waiting on the user (a permission, a question: Claude's hooks, via
    /// relay.rs), with what Claude said. Answered, or the turn over, and it goes.
    native_needs: std::collections::HashMap<u64, String>,
    /// Auto-continue (autocontinue.rs): tabs the usage limit stopped, waiting for its reset;
    /// Native ones whose reset isn't known yet (Claude Code's line had none throbac could read),
    /// with that line, until the usage figures give one.
    waits: autocontinue::Waits,
    limit_unknown: std::collections::HashMap<u64, String>,
    /// The last tick's wall clock (Unix seconds): a jump means the PC slept.
    last_wall: Option<i64>,
    /// The tabs the crowded strip shows: the first and how many (kept by the view so the strip
    /// doesn't jump, and so "▾ N" lists the others); the wheel's leftover toward the next step.
    tab_first: Cell<usize>,
    tab_count: Cell<usize>,
    tab_wheel: f32,
    /// When the wheel last stepped a tab: one notch can arrive as two events (X11 reports a
    /// button and a smooth scroll, the second after a slow redraw), so steps closer than
    /// `TAB_WHEEL_GAP` are dropped.
    tab_wheel_at: Option<std::time::Instant>,
    /// After a sleep: the prompt about tabs that fell due meanwhile.
    wake: Option<Wake>,
    /// Holds off automatic sleep while throbac runs (Settings → Keep the PC awake, or a running
    /// Heavy or Tasking workspace), and whether it is wanted as last worked out (`sync_awake`).
    awake: Option<termcode_core::awake::Awake>,
    awake_want: bool,
    /// The wake timer's time as last set (Windows), so it's set only when it changes.
    wake_set: Option<i64>,
    /// Usage limits when no Chat-view tab has them (Native tabs only): a hidden machine-mode
    /// Claude asked once (`usage_probe`, no model call, no session saved), its answer and when.
    usage_probe: Option<(machine::Chat, std::time::Instant, u64)>,
    /// When the last hidden usage probe was started, answered or not: a probe that never
    /// answers must not be retried on every tick (`usage_probe_due`).
    usage_probe_tried: Option<std::time::Instant>,
    /// The id the next hidden usage probe's output comes under, counting down from
    /// `USAGE_PROBE` so a dropped probe's late output can't close the probe after it.
    usage_probe_next: u64,
    native_usage: Option<(serde_json::Value, Option<i64>)>,
    /// The plan's name as Claude Code shows it ("Ultra"; `usage::plan_display`), and the
    /// modified time of the file it came from (re-read only when that changes).
    plan_display: Option<String>,
    plan_display_read: Option<std::time::SystemTime>,
    /// The latest resource figures (sampled always), the Resources view shown, and its table's
    /// state (prefs, folds, pins, trends, the End question).
    resources: Option<resources::Usage>,
    resources_open: bool,
    res: resources::Table,
    /// A check is running (Settings shows "Checking…"), and when the last one finished.
    upd_checking: bool,
    upd_checked: Option<std::time::SystemTime>,
    /// The Guide modal ("?").
    guide: bool,
    /// "What's new" (after an update, or from the palette), the welcome tour, and their
    /// spotlight.
    whatsnew: Option<whatsnew::WhatsNew>,
    /// The version run before this one, when throbac was updated: What's new starts there.
    update_from: Option<String>,
    /// A paste waiting for Confirm::Paste (it would run its lines): the tab and the text.
    paste_ask: Option<(u64, String)>,
    /// Text dragged from the sidebar (a pin), until it is dropped on the main area or cancelled.
    drag: Option<Drag>,
    /// Restart when Claude finishes: restart once no tab is busy (the "restart" toast's × cancels).
    restart_wait: bool,
    /// Quit when Claude finishes: quit once no tab is busy (the "quit" toast's × cancels).
    quit_wait: bool,
    /// The markdown panel and the file:line peek (panels.rs), while open.
    md: Option<panels::MdPanel>,
    peek: Option<panels::Peek>,
    /// Image asset thumbnails by image id, decoded once the Assets panel shows their workspace;
    /// `thumbing` has the ids asked for (decoded or not).
    thumbs: std::collections::HashMap<String, iced::widget::image::Handle>,
    thumbing: std::collections::HashSet<String>,
    /// Assets' sizes, pixels and times (read with the thumbnails), by the same keys.
    asset_info: std::collections::HashMap<String, sidebar::AssetInfo>,
    /// Files are being dragged over the window (from another app).
    files_hovering: bool,
    /// The repeating "needs you" sound, and the generation of its timer (older timers are void).
    alert: Option<tones::Alert>,
    alert_gen: u64,
    /// The right sidebar (sidebar.rs).
    sidebar: sidebar::Sidebar,
    /// aliases.toml (the defaults when there's none), for the `/` menu and sending.
    aliases: Arc<Vec<Alias>>,
    /// The command palette (Ctrl+Shift+P): its query and the highlighted row.
    palette: Option<(String, usize)>,
    /// The sessions picker (sessions.rs): Resume a Claude session…, New workspace → From
    /// sessions…, + → New … tab in folder… (a Claude tab when `folder_claude`).
    sessions: Option<sessions::Picker>,
    folder_claude: bool,
    /// /resume typed in a chat tab with nothing sent yet: the picked session takes its place.
    resume_into: Option<u64>,
    /// The folder picker (New workspace → Browse…) is open: only one at a time.
    browsing: bool,
    /// The tab under the pointer (its × shows).
    hover_tab: Option<u64>,
    /// The panel's tab row under the pointer (a tab drag's drop target there).
    hover_row: Option<u64>,
    /// The workspace row under the pointer (its ⋯ shows).
    hover_ws: Option<u64>,
    /// The pointer is on the panel's drag handle.
    hover_handle: bool,
    /// The Workspaces panel's search: matches names, folders and tab names.
    ws_query: String,
    /// The panel shows the Files tab (the current workspace's folder) instead of Workspaces.
    panel_files: bool,
    /// throbac's MCP server in Claude Code: added or not (None: not asked yet, or couldn't be),
    /// and a check, add or remove running.
    mcp_added: Option<bool>,
    mcp_busy: bool,
    tree: filetree::Tree,
    /// The PC's RAM (the panel's RAM bars), read at start.
    ram: u64,
    /// The last click on a panel tab row: a second one on it within 400 ms renames it.
    row_click: Option<(u64, std::time::Instant)>,
    /// The last click on a workspace's head in the panel: a second within 400 ms renames it.
    ws_click: Option<(u64, std::time::Instant)>,
    /// The last press on a workspace's footer: a second within 400 ms opens Resources.
    foot_click: Option<(u64, std::time::Instant)>,
    /// Rewind (rewind.rs): the list or its dialog, and the restores under way by tab.
    rewind: Option<rewind::Rewind>,
    rewind_runs: std::collections::HashMap<u64, Run>,
    /// The last Esc in a chat that did nothing (the first of Esc Esc).
    esc_at: Option<(u64, std::time::Instant)>,
    /// When a press outside closed the model picker: the press on the model chip that did it
    /// mustn't reopen it on release.
    picker_closed_at: Option<std::time::Instant>,
    /// Esc was let go since the last Esc in a chat (a held Esc repeats without it).
    esc_up: bool,
    /// The find bar (find.rs), the last query (the bar opens with it), and Shift held (Enter in
    /// the bar goes back).
    find: Option<find::Find>,
    find_last: String,
    find_shift: bool,
    /// The Go to line bar (goto.rs).
    goto: Option<goto::Goto>,
    /// The image viewer and annotator (annotate.rs), while open.
    annot: Option<annotate::Annotator>,
    /// Split tabs' shells, by tab id.
    splits: std::collections::HashMap<u64, Split>,
    /// The low-memory warning shows (until memory is clearly back), and seconds to the next check.
    mem_low: bool,
    mem_wait: u32,
    /// The shown tab, marked unread by the user: it stays unread until another tab is shown.
    keep_unread: Option<u64>,
    /// The Claude Code update guard (termcode_chat::guard): the last version checked. While a
    /// version fails, Chat-view tabs start in the Native view (`guard_native`, their stored view
    /// unchanged) until a newer Claude Code passes or "Check Claude Code again".
    guard: termcode_chat::guard::State,
    guard_native: std::collections::HashSet<u64>,
    /// Claude Code updates (claude_update.rs): installed and newest versions, which tabs run
    /// which, restarts waiting for a tab to be idle, the busy question.
    cc: claude_update::State,
    /// The memory guard (memguard.rs): its triggers, heartbeat and safe mode's strict minutes.
    mem: memguard::State,
    /// "throbac closed unexpectedly" (crash.rs): the prompt while it waits (no tab starts until
    /// it is answered), the tabs kept stopped by Start clean or still queued by safe mode (no
    /// workspace start starts them), and safe mode's queue.
    crash: Option<crash::Prompt>,
    held: std::collections::HashSet<u64>,
    safe: Option<crash::Safe>,
    /// The Docs list's project files (`want_docs`).
    docs: DocsScan,
    /// The image store's figures for Settings, and its clean-up (images.rs).
    images: ImageStore,
}

/// The image store as Settings shows it: how many images and their size (read when Settings
/// opens and after a clean-up), where "Clean up now" stands, and whether a clean-up runs.
#[derive(Default)]
struct ImageStore {
    stats: Option<(usize, u64)>,
    cleanup: settings::Cleanup,
    busy: bool,
}

/// The shown workspace's docs for the Docs list (`assets::project_docs`), and when to look again.
#[derive(Default)]
struct DocsScan {
    /// The folder they are of, and the files (relative).
    root: PathBuf,
    files: Vec<String>,
    /// A look is under way (off the UI thread).
    scanning: bool,
    /// Look again at the next chance (the window came back).
    due: bool,
    /// The Docs list showed at the last check.
    shown: bool,
    at: Option<std::time::Instant>,
}

/// While the Docs list shows, its project files are looked for again this often.
const DOCS_EVERY: std::time::Duration = std::time::Duration::from_secs(10);

/// A rewind's restore under way in a tab: the code first when asked, then the conversation's
/// restart (the old process ends, then Claude starts again at `at`).
struct Run {
    what: rewind::What,
    point: rewind::Point,
    stage: RunStage,
    /// Resume at this message (`--resume-session-at`, this one spawn only); None: a new session.
    at: Option<String>,
    /// A new session: the tab's (old, new) session ids.
    fresh: Option<(String, String)>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum RunStage {
    /// The real rewind_files was sent; its answer says what's next.
    Code,
    /// The old process is ending.
    Closing,
    /// The new one is starting; the chat is cut once it answers `initialize`.
    Starting,
}

struct Here {
    tab: u64,
    cwd: PathBuf,
    head: Option<gitinfo::Head>,
}

#[derive(Debug, Clone)]
pub enum Message {
    Notice(u64, Notice),
    /// Esc that no widget captured.
    Escape,
    /// The right sidebar's own messages.
    Sidebar(sidebar::Msg),
    /// The Settings modal's own messages, and opening it (Ctrl+, opens Main).
    Settings(settings::Msg),
    OpenSettings(settings::View),
    /// The markdown panel's and the peek's own messages.
    Md(panels::MdMsg),
    Peek(panels::PeekMsg),
    /// Once a second: the session time, the shown tab's folder and branch.
    Tick,
    /// The "needs you" sound's timer (its generation).
    AlertTick(u64),
    /// A key or click anywhere, watched only while an alert is on.
    UserInput,
    /// A folder's repo facts arrived; `true` opens the branch menu with its commits.
    Repo(PathBuf, Option<Box<gitinfo::Info>>, bool),
    /// The ⎇ branch button in the tab header.
    BranchMenu(PathBuf),
    /// A commit picked in the branch menu: its sha (copied) and subject.
    Copy(String, String),
    /// Shift+Tab in a chat input, or a click on the mode tag.
    CycleMode(u64),
    /// The model / effort picker of a chat tab; `OpenPicker` is Alt+P on the shown tab.
    Picker(u64, chat::Pick),
    OpenPicker,
    /// A mouse press anywhere while the shown tab's model picker is open: outside it, it closes.
    PickerPress,
    /// Nothing to do; handling it rebuilds the view (the chat dock follows the column width).
    Relayout,
    /// A pin's text to find in tab `.0` once it has been drawn (find_text).
    PinFind(u64, String),
    /// The project docs found in folder `.0` (want_docs).
    ProjectDocs(PathBuf, Vec<String>),
    /// A link clicked in a chat (or a Block view): a URL, a path, a file:line.
    OpenLink(termcode_chat::Link),
    /// A tab's or workspace's folder in the file manager (right-click menus).
    OpenFolder(PathBuf),
    /// The hover bar on a message of the shown chat: Pin (or Unpin), Copy.
    MessageAct(usize, chat::MsgAct),
    /// A click on a turn's steps toggle in the shown chat (the item the turn starts at).
    Steps(usize),
    /// A right-click on a selection (chat or terminal), with its text; then the menu's picks.
    SelectionMenu(String),
    CopyText(String),
    /// Settings → About → Copy log: the log's last lines, read off the UI thread.
    LogCopied(String),
    /// The image store (images.rs): its figures; the clean-up a minute after start; what "Clean
    /// up now" would remove; a clean-up's result (`true`: asked for in Settings).
    ImagesStats((usize, u64)),
    ImagesSweep,
    ImagesCounted(Result<(usize, u64), String>),
    ImagesCleaned(Result<(usize, u64), String>, bool),
    PinText(String),
    PasteInput(String),
    /// Images: Ctrl+V in a chat input (look for one on the clipboard), a file dropped on the
    /// window, one stored for a tab (or why not), a chip's ×, thumbnails decoded.
    PasteImage(u64),
    FileDropped(PathBuf),
    ImageReady(u64, Result<images::Stored, String>),
    ImageRemove(u64, usize),
    /// A chat tab's background task: stop it (its task id), or show the step that started it
    /// (its tool call id) in the Steps tab.
    TaskStop(u64, String),
    TaskShow(u64, String),
    Thumbs(Arc<Vec<(String, Option<images::Rgba>, sidebar::AssetInfo)>>),
    /// Files dragged over the window (true) or away again (false).
    FilesHover(bool),
    /// The clipboard's text for the Links list (Ctrl+V with Assets showing Links), for tab `id`.
    AssetLinks(u64, Option<String>),
    /// The chat input's `/` / `@` menu; Tab taking the ghost completion; a tab's files loaded.
    InputMenu(u64, chat::MenuAct),
    Ghost(u64),
    FilesIndexed(u64, Arc<files::Index>),
    /// "Resume a Claude session…" (one) and New workspace → "From sessions…" (several): the
    /// sessions picker, and its messages.
    ResumeMenu,
    SessionsOpen(sessions::Mode),
    /// + → "New Claude tab in folder…" (true) or "New shell tab in folder…": the picker's folders.
    FolderTab(bool),
    Sessions(sessions::Msg),
    /// A Claude session to resume: id, title, the folder it ran in (when known).
    ResumeSession(String, String, Option<PathBuf>),
    /// Command palette: open, query edit, ↑ ↓, run a row (None: the highlighted one).
    PaletteOpen,
    /// /rc from the palette or a tab's menu: the tab in the Native view with Remote Control on.
    RemoteControl(u64),
    /// The Native-view card's button: tab, the command to run there.
    NativeRun(u64, String),
    /// The pop-up's × or Close.
    PopupClose,
    PaletteQuery(String),
    PaletteStep(isize),
    PaletteRun(Option<usize>),
    /// A line (or the exit) from a chat tab's Claude.
    ChatOut(u64, machine::Output),
    /// Rewind: open it for the shown chat (the palette), and its own messages.
    RewindOpen,
    Rewind(rewind::Msg),
    /// The wheel over the tab strip: the previous / next tab. "▾ N": the list of every tab in
    /// the workspace, and a pick from it.
    TabWheel(iced::mouse::ScrollDelta),
    TabList,
    TabPick(usize),
    /// Auto-continue (autocontinue.rs): a tab's "Continue now", "Don't continue" (true) or back on
    /// (false); the after-sleep prompt's answer (continue now or not); a Native tab's prompt
    /// typed in, then its Enter.
    ContinueNow(u64),
    /// The working line's Send now: the messages sent mid-turn reach Claude at once.
    SendNow(u64),
    ContinueOff(u64, bool),
    WakeAnswer(bool),
    AutoType(u64, String),
    AutoEnter(u64),
    /// Auto-continue on or off for every workspace (Settings, the usage panel, the palette), or
    /// for one workspace (its ⋯ menu; None follows the global switch).
    AutoContinue(bool),
    WsAutoContinue(u64, Option<bool>),
    /// A workspace's profile: its dialog (the workspace menu's Profile…, the header's tag), the
    /// one picked there (or ← → through them), Apply, and setting it.
    ProfileDialog(u64),
    ProfileChoose(workspace::Profile),
    ProfileStep(isize),
    ProfileApply,
    WsProfile(u64, workspace::Profile),
    /// A workspace's sounds: their menu (the header's sound button, ⋯ → Sound…), and the pick.
    WsSoundMenu(u64),
    WsSound(u64, workspace::Sound),
    /// View ▾ → Workspace header: show or hide the bar above the tab row.
    ToggleHeader,
    /// Keep the PC awake while throbac runs: on or off (the palette).
    KeepAwake(bool),
    /// The find bar (Ctrl+F in a chat, Ctrl+Shift+F in a terminal too).
    Find(find::Msg),
    /// Esc let go (Esc Esc counts only a press after one).
    EscUp,
    /// Chat input box: an edit, Enter, undo, redo, Esc.
    ChatEdit(u64, iced::widget::text_editor::Action),
    ChatSend(u64),
    ChatUndo(u64),
    /// ↑ (true) / ↓ in the chat input on its first / last line: the sent messages, as in Claude Code.
    ChatRecall(u64, bool),
    ChatRedo(u64),
    ChatEscape(u64),
    /// Space in a chat input (bound so a hold can take back the spaces it typed).
    ChatSpace(u64),
    /// Space's key repeat and its release, wherever the keys go (voice's hold to talk).
    SpaceRepeat,
    SpaceUp,
    /// The voice engine's news (voice.rs).
    Voice(voice::Event),
    /// The mic button of a chat's input: start, or stop, a dictation.
    VoiceMic(u64),
    /// The palette's "Start / stop voice input": the shown chat's mic.
    VoiceToggle,
    /// A key for the shown tab's card (plain keys: the 500 ms guard applies), or a click on a
    /// card button (no guard).
    CardKey(card::Key),
    CardClick(u64, card::Key),
    /// Typing in a question card's "Other" field.
    CardDraft(u64, String),
    /// Chat | Native: set a tab's view, or toggle the shown tab's (Ctrl+Shift+M); the old
    /// process didn't end in time (kill it); it ended (start the new view).
    SetView(u64, workspace::View),
    ToggleView,
    SwitchTimeout(u64),
    Restart(u64),
    NewTab,
    /// The "+" menu: Claude Code / Shell.
    NewTabKind(bool),
    /// Floating menus: open one, pick an entry (closes it, then runs the entry), close.
    NewTabMenu,
    WorkspaceMenu(u64),
    /// A workspace card's "+": the tab strip's new-tab menu, in that workspace (shown first).
    WsNewTab(u64),
    TabMenu(u64),
    /// A tab's menu: Mark as unread; Never sleep on or off.
    MarkUnread(u64),
    NeverSleep(u64, bool),
    MenuPick(Box<Message>),
    /// A menu switch's or bar button's press: do it, and keep the menu open (rebuilt from its
    /// `again`, at the same spot).
    MenuKeep(Box<Message>),
    CloseMenu,
    CloseTab(u64),
    /// The pointer entered (true) or left a tab, a workspace row, the panel's drag handle.
    TabHover(u64, bool),
    WsHover(u64, bool),
    /// … or a tab's row in the workspace panel.
    RowHover(u64, bool),
    /// A press on a tab (the strip, or its row in the panel): a drag once the pointer moves, the
    /// click (selecting it) on a release without moving.
    TabPress(u64, Box<Message>),
    HandleHover(bool),
    CloseActive,
    Select(usize),
    Step(isize),
    /// Alt+Shift+Up/Down.
    WorkspaceStep(i32),
    /// Panel: show a workspace (reopens a closed one), or one of its tabs.
    ShowWorkspace(u64),
    ShowTab(u64, usize),
    /// ⋯ → a colour swatch: colour a workspace (one of workspace::COLOURS), or None to clear it.
    WorkspaceColour(u64, Option<&'static str>),
    /// The Workspaces panel's search field.
    WsSearch(String),
    /// The workspace panel's tabs: Files (true) or Workspaces.
    PanelFiles(bool),
    /// throbac's MCP server: Claude Code's answer (added or not), the user's add (after its
    /// confirm) or remove, and how that went.
    McpChecked(Option<bool>),
    McpSet(bool),
    McpDone(bool, Result<(), String>),
    /// The note suggesting it (`mcp_nudge`): time to ask Claude Code, its answer, the note's
    /// Add button, and Don't ask again.
    McpNudge,
    McpNudgeChecked(Option<bool>),
    McpNudgeAdd,
    McpNudgeOff,
    /// Files: open or close a folder; open a file; read every folder again.
    TreeToggle(PathBuf),
    TreeOpen(PathBuf),
    TreeRefresh,
    /// A press on a workspace row's head: a click, or the start of a drag to reorder.
    WsPress(u64),
    /// A press on a workspace's footer: a double-click opens Resources.
    FootPress(u64),
    /// ⋯ → Move up / Move down, or a drop: the workspace to that index in the list.
    MoveWorkspace(u64, usize),
    TogglePanel,
    ResizeStart,
    ResizeTo(f32),
    ResizeEnd,
    ResizeReset,
    /// Restart a stopped tab (Enter or [Resume]).
    Resume(u64),
    Terminate(u64),
    TerminateWorkspace(u64),
    CloseWorkspace(u64),
    Ask(Confirm),
    Cancel,
    /// The resource viewer (resources.rs): a new sample, the view opened or closed, and End
    /// process (asked first, then done).
    Resources(Arc<termcode_core::procs::Sample>),
    /// The whole PC (CPU, each core, temperatures, graphics cards), read only while the view shows.
    Pc(Arc<termcode_core::procs::Pc>),
    ResourcesOpen,
    ResourcesClose,
    EndAsk(u32),
    EndProcess(u32),
    /// The Resources table: sorting, folding, Flat, Hide idle, columns, pins, hover, menus.
    ResView(resources::Msg),
    /// The memory guard (memguard.rs): "Sleep it" on a Chat tab, "Stop it…" on a shell or Native
    /// tab (asks first), a guard sleep's grace over (the tab and its processes then), and its
    /// reports folder in the file manager.
    GuardSleep(u64),
    GuardStopAsk(u64),
    GuardSlept(u64, Vec<(u32, String)>),
    OpenReports,
    /// The "throbac closed unexpectedly" prompt's answer (crash.rs).
    Crash(crash::Choice),
    Confirmed,
    /// Enter / Esc not taken by a terminal (stop bar, confirm dialog).
    Enter,
    ToastTick,
    ToastClose(&'static str),
    /// Update throbac: a check's result, the commit list (Update button / palette), running
    /// install.sh and its progress, restarting into the new copy.
    UpdateChecked(Result<update::Newer, String>),
    /// Check throbac for updates now (also every 10 minutes by itself).
    CheckUpdates,
    /// Check throbac and Claude Code now (the palette, Settings → General → Check for updates).
    CheckAll,
    /// Go to line (goto.rs).
    Goto(goto::Msg),
    /// The image viewer and annotator: its own messages; open an image (a file, or the image
    /// store's id, or a saved marks file) with its name and the tab it came from; the image read;
    /// Send's copy and original stored, for tab `id`; a Native tab's text, pasted a moment after
    /// the paths; a save done (None: the dialog was cancelled).
    Annotate(annotate::Msg),
    AnnotateOpen(Option<PathBuf>, Option<String>, String, Option<u64>),
    AnnotateLoaded(PathBuf, Option<String>, String, Option<u64>, Result<annotate::Opened, String>),
    AnnotateSent(u64, Result<annotate::Sent, String>),
    AnnotateText(u64, String),
    AnnotateSaved(Result<Option<PathBuf>, String>, Option<(PathBuf, Vec<annotate::Mark>)>),
    /// Split the shown tab (`true`: below, else beside it), or turn its split that way; close
    /// tab `id`'s split; Ctrl+\ opens one beside, or closes the one there.
    Split(bool),
    SplitClose(u64),
    SplitToggle,
    /// The PC is nearly out of memory: what's left, the limit, and the biggest program.
    MemoryLow(termcode_core::procs::Memory, Option<(String, u64)>),
    /// The update guard: check Claude Code again (palette).
    RecheckClaude,
    /// Claude Code updates (claude_update.rs).
    Cc(claude_update::Msg),
    UpdateMenu,
    UpdateRun,
    UpdateProgress(update::Progress),
    RestartApp,
    RestartWhenIdle,
    /// The window's close button (or Quit throbac): asks first when tabs are busy.
    QuitAsk,
    QuitWhenIdle,
    /// Dragging text from the sidebar (its Effect::DragText): a press, the pointer moving, the
    /// release. Dropped on the main area it pastes into the shown tab, exactly as it is.
    DragStart(String),
    /// An asset tile pressed: a drag that attaches it to the chat input, or types its path in a
    /// shell.
    DragAssets(Vec<termcode_chat::sidebar::Asset>),
    DragMove(iced::Point),
    DragEnd,
    /// Into the Assets tab: a dropped file copied in, a pasted image stored (Ctrl+V with no field
    /// focused), files a finished turn made.
    AssetImported(u64, Result<termcode_chat::sidebar::Asset, String>),
    PasteKey,
    AssetImage(u64, Result<images::Stored, String>),
    MadeFiles(u64, Vec<PathBuf>),
    /// Names looked up for Claude tabs that had none (tab, name), off the UI thread at start.
    TabTitles(Vec<(u64, String)>),
    /// The tab row's View ▾ menu, ⋯ (View, Settings and the Guide when the row is narrow) and ?.
    ViewMenu,
    MoreMenu,
    Guide,
    /// What's new: the pop-up's buttons, and opening it (the palette, View menu).
    WhatsNew(whatsnew::Msg),
    WhatsNewOpen,
    /// The welcome tour again (Help menu, palette).
    TourOpen,
    RenameStart(u64),
    /// A panel tab row: clicked (workspace, index, tab), right-clicked, renamed inline.
    RowClick(u64, usize, u64),
    RowMenu(u64),
    TabRenameStart(u64),
    CopyPath(String),
    RenameEdit(String),
    RenameCommit,
    /// New workspace modal: open; field edits; a completion or recent row; Enter in the folder
    /// (takes the highlighted completion, else creates); create; Tab / ↑ / ↓.
    NewWsOpen,
    NewWsFolder(String),
    NewWsName(String),
    NewWsPick(String),
    NewWsRecent(String),
    NewWsSubmit,
    NewWsCreate,
    /// New workspace → Browse…: the desktop's folder picker, off the UI thread.
    NewWsBrowse,
    /// The folder picker closed: the folder ("~/…"), None when cancelled, or why it couldn't open.
    NewWsBrowsed(Result<Option<String>, String>),
    /// The same for "New Claude/shell tab in folder…": the folder, to open the tab in.
    FolderBrowsed(Result<Option<PathBuf>, String>),
    NewWsKey(Named),
    /// New workspace: the profile picked.
    NewWsProfile(workspace::Profile),
    /// One zoom step up (1) or down (-1).
    Zoom(i32),
    ZoomReset,
    ZoomTipTick,
    /// The window opened: its id and size (in the zoom's units at boot).
    Opened(window::Id, Size),
    Monitor(Option<Size>),
    OsScale(f32),
    WindowFocus(bool),
    Resized(Size),
    /// Settings → Appearance (or the palette's Theme: …): saved to config.toml and shown.
    Appearance(Appearance),
    /// The desktop's light / dark mode (iced's, or gsettings'); None says nothing.
    SystemTheme(iced::theme::Mode),
}

/// The command a shell (`pid`) runs in the foreground, by name ("" when unknown); None when it
/// sits at its prompt. Linux only (it reads /proc); elsewhere always None.
fn shell_job(pid: u32) -> Option<String> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let group = foreground_group(&stat)?;
    Some(std::fs::read_to_string(format!("/proc/{group}/comm")).map(|c| c.trim().to_owned()).unwrap_or_default())
}

/// The foreground process group of a shell's terminal, from its /proc/<pid>/stat, when it isn't
/// the shell's own (a command is running).
fn foreground_group(stat: &str) -> Option<i64> {
    // After "(comm)": state ppid pgrp session tty_nr tpgid.
    let f: Vec<&str> = stat.rsplit_once(')').map_or("", |(_, r)| r).split_whitespace().collect();
    let num = |i: usize| f.get(i).and_then(|v| v.parse::<i64>().ok());
    match (num(2), num(5)) {
        (Some(pgrp), Some(tpgid)) if tpgid > 0 && tpgid != pgrp => Some(tpgid),
        _ => None,
    }
}

/// Actions that need a confirm first.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Confirm {
    /// Restarting into the updated install while a tab is busy.
    Restart,
    /// Quitting while a tab is busy or waits for a usage limit to reset.
    Quit,
    /// Pasting lines into a terminal that would run each one (`paste_ask` holds the text).
    Paste,
    Delete(u64),
    /// Closing a busy tab.
    CloseTab(u64),
    /// Closing a workspace with a busy tab in it.
    CloseWorkspace(u64),
    TerminateAll,
    TerminateWorkspace(u64),
    /// Restarting busy Claude tabs on a new Claude Code (`cc.ask` holds them).
    ClaudeRestart,
    /// The memory guard's "Stop it": a tab's whole process tree.
    GuardStop(u64),
    /// Adding throbac's MCP server to Claude Code.
    McpAdd,
    /// Closing the annotator with marks that haven't been kept.
    DiscardMarks,
}

/// Update throbac's state: not checked yet, up to date, the check failed (why), newer commits,
/// installing, installed (restart).
#[derive(Debug, Clone, PartialEq)]
enum Upd {
    Unchecked,
    Current,
    Failed(String),
    Available(update::Newer),
    Running,
    Ready,
}

/// Seconds between update checks.
const UPDATE_EVERY: u32 = 600;

/// Seconds a hidden usage answer (`App::probe_usage`) stays fresh.
const USAGE_EVERY: i64 = 300;
/// The first id the hidden usage Claude's output comes under (no tab has it, or the ids
/// counting down from it: one per probe).
const USAGE_PROBE: u64 = u64::MAX;

/// May a hidden usage probe start now? One that was started less than `USAGE_EVERY` ago
/// holds the next one off, whether it answered, exited at once, or never answered at all;
/// `force` (the sidebar's refresh) asks at once regardless.
fn usage_probe_due(force: bool, tried_ago: Option<std::time::Duration>) -> bool {
    force || tried_ago.is_none_or(|ago| ago >= std::time::Duration::from_secs(USAGE_EVERY as u64))
}

/// What a sidebar drag carries: a pin's text, or an asset.
#[derive(Debug, Clone)]
enum Carry {
    Text(String),
    /// One asset, or the ticked ones.
    Assets(Vec<termcode_chat::sidebar::Asset>),
    /// A workspace row's head: a release without moving shows it; a drop on another row moves
    /// it there.
    Workspace(u64),
    /// A tab (the strip, or its row in the panel), and its click: a release without moving sends
    /// the click; a drop on another tab of its workspace (in either) moves it there.
    Tab(u64, Box<Message>),
}

/// A press on a sidebar row that carries something: a drag once the pointer moves 4 px.
#[derive(Debug, Clone)]
struct Drag {
    carry: Carry,
    from: iced::Point,
    /// Where the pointer is, once it is a drag.
    at: Option<iced::Point>,
}

/// The key as typed. iced's `key` is winit's key without modifiers, and on Windows that reads the
/// number pad as if Num Lock were off: numpad 8 arrives as ↑, 2 as ↓, 4 and 6 as ← →. With Num
/// Lock on, `modified_key` is the digit; a named key whose modified form is a character is one
/// of those, so the character is what was typed.
pub fn typed(key: &Key, modified_key: &Key) -> Key {
    match (key, modified_key) {
        (Key::Named(_), Key::Character(_)) => modified_key.clone(),
        _ => key.clone(),
    }
}

/// App-level keys, checked before the terminal sees the key.
pub fn shortcut(key: &Key, latin: Option<char>, m: Modifiers) -> Option<Message> {
    if m.control() && m.alt() && !m.shift() && latin == Some('b') {
        return Some(Message::Sidebar(sidebar::Msg::Toggle));
    }
    if m.control() && m.shift() && !m.alt() && latin == Some('b') {
        return Some(Message::Sidebar(sidebar::Msg::ToggleBtw));
    }
    if m.alt() && !m.shift() && !m.control() && latin == Some('p') {
        return Some(Message::OpenPicker);
    }
    if m.alt() && m.shift() && !m.control() {
        return match key {
            Key::Named(Named::ArrowLeft) => Some(Message::Step(-1)),
            Key::Named(Named::ArrowRight) => Some(Message::Step(1)),
            Key::Named(Named::ArrowUp) => Some(Message::WorkspaceStep(-1)),
            Key::Named(Named::ArrowDown) => Some(Message::WorkspaceStep(1)),
            _ => None,
        };
    }
    if !m.control() || m.alt() {
        return None;
    }
    match (m.shift(), latin?.to_ascii_lowercase()) {
        (true, 'p') => Some(Message::PaletteOpen),
        (true, 't') => Some(Message::NewTab),
        (true, '`' | '~') => Some(Message::NewTabMenu),
        (true, 'w') => Some(Message::CloseActive),
        (true, 'e') => Some(Message::TogglePanel),
        (true, 'm') => Some(Message::ToggleView),
        // Also in terminals (Ctrl+F is the program's there); plain Ctrl+F is the chat's.
        (true, 'f') => Some(Message::Find(find::Msg::Open(true))),
        // Split the tab (a shell beside it), or close its split.
        (false, '\\') => Some(Message::SplitToggle),
        // Go to line, in terminals too.
        (true, 'g') => Some(Message::Goto(goto::Msg::Open(true))),
        (_, '=' | '+') => Some(Message::Zoom(1)),
        (false, '-') => Some(Message::Zoom(-1)),
        (false, '0') => Some(Message::ZoomReset),
        (false, ',') => Some(Message::OpenSettings(settings::View::Main)),
        _ => None,
    }
}

/// Turns of history shown when a chat tab resumes.
const HISTORY_TURNS: usize = 50;
/// How long a chat's Claude gets to exit on stdin EOF before a view change kills it.
const SWITCH_GRACE: std::time::Duration = std::time::Duration::from_secs(3);

/// `message` once process `pid` has ended (or after 3 s), polled on a thread.
fn when_gone(pid: Option<u32>, message: Message) -> Task<Message> {
    let (tx, rx) = iced::futures::channel::oneshot::channel();
    std::thread::spawn(move || {
        #[cfg(unix)]
        {
            let gone = |p: u32| std::fs::read_to_string(format!("/proc/{p}/stat")).map_or(true, |s| s.contains(") Z "));
            let until = std::time::Instant::now() + SWITCH_GRACE;
            while pid.is_some_and(|p| !gone(p)) && std::time::Instant::now() < until {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        }
        // No /proc to watch: a fixed wait. The terminal was killed (TerminateProcess) and its
        // console closed; an npm claude (node under cmd.exe) ends on that close.
        #[cfg(not(unix))]
        if pid.is_some() {
            std::thread::sleep(std::time::Duration::from_millis(1500));
        }
        let _ = tx.send(());
    });
    Task::perform(rx, move |_| message.clone())
}

/// The low-memory warning's toast key.
const MEMORY_TOAST: &str = "memory";

/// Err when the PC has too little memory left to start a process safely, saying so.
fn too_little_memory() -> Result<(), String> {
    match termcode_core::procs::memory() {
        Some(m) if m.too_low_to_start() => Err(format!(
            "your PC is out of memory ({} left). Close a program, then press Enter in the tab to try again",
            resources::bytes(m.free)
        )),
        _ => Ok(()),
    }
}

/// The update guard's file, beside workspaces.json.
fn guard_path() -> Option<PathBuf> {
    Store::default_path().and_then(|p| Some(p.parent()?.join("claude-check.json")))
}

/// Claude Code's global config: `.claude.json` in `CLAUDE_CONFIG_DIR` when set, else in home.
fn claude_global_config() -> PathBuf {
    match std::env::var_os("CLAUDE_CONFIG_DIR") {
        Some(dir) => PathBuf::from(dir).join(".claude.json"),
        None => termcode_core::platform::home().unwrap_or_default().join(".claude.json"),
    }
}

/// Claude Code's config dir (for checking whether a session has a transcript to resume).
fn claude_config() -> PathBuf {
    std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| termcode_core::platform::home().unwrap_or_default().join(".claude"))
}

const ZOOM_TIP_SHOW: std::time::Duration = std::time::Duration::from_millis(900);
const ZOOM_TIP_FADE: std::time::Duration = std::time::Duration::from_millis(1150);

impl App {
    /// The default zoom from the monitor's physical width and the OS scaling. Applied
    /// unless the user picked a zoom.
    fn update_default_zoom(&mut self) {
        let Some(w) = self.monitor_w else { return };
        self.default_zoom = view::default_zoom(w * self.os_scale, self.os_scale) as f32 / 100.0;
        if !self.zoom_custom {
            self.set_zoom(self.default_zoom);
        }
    }

    /// Every zoom change goes through here: the pointer kept for placing menus follows it.
    fn set_zoom(&mut self, zoom: f32) {
        menu::rezoom_pointer(self.zoom, zoom);
        self.zoom = zoom;
    }

    /// The window's size in the view's units at the current zoom (menus, the palette, the guide).
    fn win(&self) -> Size {
        menu::zoomed(Size::new(self.width, self.height), self.zoom)
    }

    fn show_zoom_tip(&mut self) -> Task<Message> {
        self.zoom_tip = Some(std::time::Instant::now());
        toast::after(ZOOM_TIP_SHOW, Message::ZoomTipTick)
    }

    fn workspace(&self) -> Option<&workspace::Workspace> {
        self.store.current.and_then(|id| self.store.get(id))
    }

    /// The current workspace's tabs.
    fn row(&self) -> &[workspace::Tab] {
        self.workspace().map_or(&[], |w| &w.tabs[..])
    }

    fn chat_mut(&mut self, id: u64) -> Option<&mut chat::Session> {
        match self.tabs.iter_mut().find(|t| t.id == id).map(|t| &mut t.body) {
            Some(Body::Chat(s)) => Some(s),
            _ => None,
        }
    }

    /// What a Claude tab's Claude is doing, for the tab chip, panel marks and badges. A Native
    /// one: waiting on the user from its hooks, working from its title (Claude Code puts a
    /// half-filled circle before it while busy, a star when idle).
    fn live(&self, tab: u64) -> Live {
        match self.tabs.iter().find(|t| t.id == tab).map(|t| &t.body) {
            Some(Body::Chat(s)) if s.card.is_some() || s.chat.conv.status == Status::Waiting => Live::NeedsYou,
            Some(Body::Chat(s)) if s.chat.conv.status == Status::Working => Live::Working,
            Some(Body::Term(_)) if self.native_needs.contains_key(&tab) => Live::NeedsYou,
            Some(Body::Term(_))
                if self
                    .store
                    .workspaces
                    .iter()
                    .flat_map(|w| &w.tabs)
                    .any(|t| t.id == tab && matches!(t.kind, Kind::Claude(_)) && t.title.starts_with(['\u{25D0}', '\u{25D1}'])) =>
            {
                Live::Working
            }
            _ => Live::Quiet,
        }
    }

    /// Tabs waiting for the user in workspace `ws`.
    fn waiting(&self, ws: &workspace::Workspace) -> usize {
        ws.tabs.iter().filter(|t| self.live(t.id) == Live::NeedsYou).count()
    }

    /// Checks the install's source folder for newer commits, off the UI thread (one at a time;
    /// none while updating). The next automatic check is a full interval later.
    fn check_updates(&mut self) -> Task<Message> {
        let Some(i) = update::installed().filter(|_| !self.upd_checking && !matches!(self.upd, Upd::Running | Upd::Ready)) else {
            return Task::none();
        };
        self.upd_checking = true;
        self.upd_wait = UPDATE_EVERY;
        off_thread(move || Some(Message::UpdateChecked(update::check(i))))
    }

    /// The shown tab, when it's a Native-view Claude: its latest status-line figures from the
    /// relay's file, read again only when the file changed (once a second, from Tick).
    fn read_native_status(&mut self) {
        let Some(id) = self.shown else { return };
        if !self.tabs.iter().any(|t| t.id == id && matches!(t.body, Body::Term(_))) {
            return;
        }
        let Some(Kind::Claude(c)) = self.store.workspaces.iter().flat_map(|w| &w.tabs).find(|t| t.id == id).map(|t| &t.kind) else {
            return;
        };
        let path = relay::dir().map(|d| d.join(format!("{}.json", c.session_id)));
        let changed = path.and_then(|p| std::fs::metadata(p).ok()?.modified().ok());
        if changed.is_some() && self.native_status.get(&c.session_id).map(|(at, _)| *at) != changed {
            let sid = c.session_id.clone();
            if let Some(found) = relay::Status::load(&sid) {
                // A newer Claude Code than the one that failed the guard: the Chat view may work
                // again, from the next start (tabs already open stay as they are).
                if let Some(v) = found.1.version.as_deref()
                    && self.guard.seen(v)
                {
                    self.save_guard();
                    let toast = self.toasts.push("Claude Code was updated", format!("{v} is checked the next time a tab opens in the Chat view. \"Check Claude Code again\" in the palette tries now."), false);
                    self.later.push(toast);
                }
                self.native_status.insert(sid, found);
            }
        }
    }

    /// Asks a hidden machine-mode Claude for the usage limits, when no Chat-view tab can (they
    /// all run Native) and the last answer is over `USAGE_EVERY` old, or `force` (the sidebar's
    /// ↻). It answers `get_usage` after its handshake (no model call; `--no-session-persistence`
    /// saves no session), then is closed. One at a time.
    fn probe_usage(&mut self, force: bool) {
        // A sleeping tab's Claude is gone: it asks nothing.
        let chat_has = self.tabs.iter().any(|t| matches!(&t.body, Body::Chat(s) if !s.asleep));
        let claude_tab = self.store.workspaces.iter().flat_map(|w| &w.tabs).any(|t| matches!(t.kind, Kind::Claude(_)));
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
        let fresh = self.native_usage.as_ref().and_then(|(_, at)| *at).is_some_and(|at| now - at < USAGE_EVERY);
        // One that hasn't answered in a minute is given up on.
        if self.usage_probe.as_ref().is_some_and(|(_, at, _)| at.elapsed() > std::time::Duration::from_secs(60))
            && let Some((mut p, _, _)) = self.usage_probe.take()
        {
            p.close();
        }
        // A Native tab's status line already carries them (Claude Code's `rate_limits`).
        let line_has = self.native_status.values().any(|(_, n)| n.limits.is_some());
        let due = usage_probe_due(force, self.usage_probe_tried.map(|at| at.elapsed()));
        if self.usage_probe.is_some() || chat_has || !claude_tab || !due || (fresh && !force) || (line_has && !force) {
            return;
        }
        // Counted from the attempt, so a probe that can't start, exits at once, or is
        // refused an answer is not retried until `USAGE_EVERY` has passed.
        self.usage_probe_tried = Some(std::time::Instant::now());
        let id = self.usage_probe_next;
        self.usage_probe_next = id.saturating_sub(1);
        let launch = workspace::Launch {
            program: Some("claude".into()),
            args: vec!["--no-session-persistence".into()],
            cwd: modal::home(),
            ..Default::default()
        };
        let out = self.chat_out.clone();
        self.usage_probe =
            machine::Chat::start(&launch, move |o| drop(out.unbounded_send((id, o)))).ok().map(|c| (c, std::time::Instant::now(), id));
    }

    /// Re-reads the plan's display name when Claude Code's global config changed (it stores it
    /// there from the account's profile).
    fn read_plan_display(&mut self) {
        let path = claude_global_config();
        let modified = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        if modified.is_none() || modified == self.plan_display_read {
            return;
        }
        self.plan_display_read = modified;
        self.plan_display = std::fs::read_to_string(&path).ok().as_deref().and_then(usage::plan_display);
    }

    /// The model Claude tab `t` runs: what its Claude says (Chat view, or a Native tab's status
    /// line), else the one stored for its next start; None for a shell or the default model
    /// before Claude has said which it is.
    fn tab_model(&self, t: &workspace::Tab) -> Option<String> {
        let Kind::Claude(c) = &t.kind else { return None };
        let live = self.tabs.iter().find(|x| x.id == t.id).and_then(|x| match &x.body {
            Body::Chat(s) => s.chat.conv.model.clone(),
            Body::Term(_) => self.native_status.get(&c.session_id).and_then(|(_, n)| n.model.clone()),
        });
        live.or_else(|| c.model.clone()).filter(|m| !m.is_empty() && m != "default")
    }

    /// The tab's stored title (a Claude tab's session name, a shell's OSC title).
    fn title_of(&self, tab: u64) -> String {
        self.store.workspaces.iter().flat_map(|w| &w.tabs).find(|t| t.id == tab).map(|t| t.title.clone()).unwrap_or_default()
    }

    fn title(&self, tab: u64) -> String {
        self.store.workspaces.iter().flat_map(|w| &w.tabs).find(|t| t.id == tab).map(|t| tab_name(t, &modal::home())).unwrap_or_default()
    }

    /// Tab `tab` is busy (`busy_why` says why): a Claude turn working or waiting on you,
    /// background tasks, a Native Claude whose hooks or title say so, or a shell (its split's
    /// too) running a command.
    fn busy(&self, tab: u64) -> bool {
        !self.busy_why(tab).is_empty()
    }

    /// Every busy tab, in panel order (a stopped tab's split shell can still run a command).
    fn busy_tabs(&self) -> Vec<u64> {
        self.store.workspaces.iter().flat_map(|w| &w.tabs).map(|t| t.id).filter(|&id| self.busy(id)).collect()
    }

    fn running(&self, tab: u64) -> bool {
        self.tabs.iter().any(|t| t.id == tab)
    }

    /// Tab `tab` has something running: started, and not a Chat tab whose Claude sleeps or ended.
    fn awake_tab(&self, tab: u64) -> bool {
        self.tabs.iter().any(|t| t.id == tab && !matches!(&t.body, Body::Chat(s) if s.asleep || s.chat.exited.is_some()))
    }

    /// What running tab `tab` is doing, for `busy::classify`.
    fn facts(&self, tab: u64) -> busy::Facts {
        let Some(t) = self.tabs.iter().find(|t| t.id == tab) else { return busy::Facts::Nothing };
        let stored = self.store.workspaces.iter().flat_map(|w| &w.tabs).find(|t| t.id == tab);
        match &t.body {
            // A sleeping or ended Claude does nothing.
            Body::Chat(s) if s.asleep || s.chat.exited.is_some() => busy::Facts::Nothing,
            Body::Chat(s) => {
                let (commands, others) = s
                    .chat
                    .conv
                    .background()
                    .fold((0, 0), |(c, o), task| if busy::is_command(task.kind.as_deref()) { (c + 1, o) } else { (c, o + 1) });
                busy::Facts::Chat {
                    working: s.chat.conv.status == Status::Working,
                    waiting: s.card.is_some() || s.chat.conv.status == Status::Waiting,
                    commands,
                    others,
                }
            }
            Body::Term(term) => match stored.map(|t| &t.kind) {
                Some(Kind::Claude(_)) => busy::Facts::Native {
                    needs_you: self.native_needs.contains_key(&tab),
                    title: busy::Title::of(stored.map_or("", |t| t.title.as_str())),
                },
                Some(Kind::Shell) => busy::Facts::Shell { job: term.pid().and_then(shell_job) },
                None => busy::Facts::Nothing,
            },
        }
    }

    /// Why tab `tab`'s own process is busy, without its split shell: what restarting only its
    /// Claude would interrupt.
    fn own_why(&self, tab: u64) -> Vec<busy::Why> {
        busy::classify(&self.facts(tab))
    }

    /// Why tab `tab` is busy (empty: idle): the one answer every check before stopping a whole
    /// tab uses.
    fn busy_why(&self, tab: u64) -> Vec<busy::Why> {
        let job = self.splits.get(&tab).and_then(|s| s.term.pid()).and_then(shell_job);
        busy::with_split(self.own_why(tab), job)
    }

    /// Starts every stopped tab of a workspace (restore, reopen). Not while the "closed
    /// unexpectedly" prompt waits, nor the tabs Start clean or safe mode hold (crash.rs).
    fn start_all(&mut self, ws: u64) {
        if self.crash.is_some() {
            return;
        }
        let stopped: Vec<workspace::Tab> = self
            .store
            .get(ws)
            .map(|w| w.tabs.iter().filter(|t| !self.running(t.id) && !self.held.contains(&t.id)).cloned().collect())
            .unwrap_or_default();
        for t in stopped {
            if let Err(e) = self.start(&t) {
                log::error!("tabs", "tab {} didn't start: {e}", t.id);
                let toast = self.toasts.push("Could not start a tab", e, true);
                self.later.push(toast);
            }
        }
    }

    /// Stops tabs (they stay, as "stopped"; Enter resumes). Their Exit notices are then ignored.
    /// Returns how many were running.
    fn stop(&mut self, which: impl Fn(u64) -> bool) -> usize {
        let ids: Vec<String> = self.tabs.iter().filter(|t| which(t.id)).map(|t| t.id.to_string()).collect();
        if !ids.is_empty() {
            log::info!("tabs", "stopped tab {}", ids.join(", "));
        }
        self.drop_runs(&which);
        let before = self.tabs.len();
        self.tabs.retain(|t| !which(t.id)); // dropping the Terminal kills its process
        before - self.tabs.len()
    }

    /// A rewind can't go on in a tab that stops or closes (its exit is ignored then): forget it,
    /// so sending and view switches work there again.
    fn drop_runs(&mut self, which: &impl Fn(u64) -> bool) {
        self.native_needs.retain(|t, _| !which(*t));
        self.cc.forget(which);
        let gone: Vec<u64> = self.rewind_runs.keys().copied().filter(|&t| which(t)).collect();
        for t in gone {
            if self.rewind_runs.remove(&t).is_some_and(|r| r.stage == RunStage::Closing) {
                self.switching.retain(|&x| x != t);
            }
        }
    }

    fn tabs_of(&self, ws: u64) -> Vec<u64> {
        self.store.get(ws).map(|w| w.tabs.iter().map(|t| t.id).collect()).unwrap_or_default()
    }

    /// Starts a stored tab's process.
    fn start(&mut self, tab: &workspace::Tab) -> Result<(), String> {
        self.start_at(tab, None)
    }

    /// `start`; a chat tab's Claude resumed at message `at` (a rewind: this spawn only, never
    /// stored, so later restarts are a plain --resume).
    fn start_at(&mut self, tab: &workspace::Tab, at: Option<&str>) -> Result<(), String> {
        let id = tab.id;
        // Out of memory, a new Claude (or anything) would fail, or take throbac down with it.
        too_little_memory()?;
        let flags = Arc::new(Flags::default());
        let (tx, f) = (self.notices.clone(), flags.clone());
        let resumable = match &tab.kind {
            Kind::Claude(c) => workspace::transcript_path(&claude_config(), &tab.cwd, &c.session_id).exists(),
            Kind::Shell => false,
        };
        let launch = tab.launch(resumable);
        // Taken by this start whatever it becomes: only a native one uses it.
        let extras = self.extras.remove(&id).unwrap_or_default();
        let chat_view = matches!(&tab.kind, Kind::Claude(c) if c.view == workspace::View::Chat);
        if chat_view && !self.guard.chat_ok() {
            // This Claude Code failed the update guard: the Native view for now.
            self.guard_native.insert(id);
        } else {
            self.guard_native.remove(&id);
        }
        if let Kind::Claude(c) = &tab.kind
            && c.view == workspace::View::Chat
            && self.guard.chat_ok()
        {
            // Only this chat spawn gets it (not the native fallback below).
            let mut chat_launch = launch.clone();
            // So throbac's MCP server can tell which tab its Claude runs in ("this workspace").
            chat_launch.env.push((relay::TAB_ENV.to_owned(), id.to_string()));
            if let Some(at) = at {
                chat_launch.args.extend(["--resume-session-at".to_owned(), at.to_owned()]);
            }
            let out = self.chat_out.clone();
            match machine::Chat::start(&chat_launch, move |o| {
                let _ = out.unbounded_send((id, o));
            }) {
                Ok(chat) => {
                    log::info!(
                        "tabs",
                        "tab {id} started: Claude in the chat view, pid {}, {}{}",
                        chat.pid(),
                        if resumable { "resumed" } else { "new session" },
                        if at.is_some() { " at a rewind point" } else { "" }
                    );
                    let mut session = chat::Session::new(chat);
                    // Paths under the tab's folder show relative, as in Claude Code.
                    session.doc.borrow_mut().set_cwd(&tab.cwd.to_string_lossy());
                    session.cwd = tab.cwd.clone();
                    // The `@` menu's files (git or a walk: blocking, so off the UI thread).
                    let (tx, rx) = iced::futures::channel::oneshot::channel();
                    let root = tab.cwd.clone();
                    std::thread::spawn(move || drop(tx.send(files::Index::load(&root))));
                    self.later.push(Task::perform(rx, move |ix| Message::FilesIndexed(id, Arc::new(ix.unwrap_or_default()))));
                    session.restore_effort = c.effort.clone();
                    // Never bypass: it needs a launch flag, and a stray restore must not drop every card.
                    // A tab that never ran has no mode yet: Settings' "New Claude tabs" mode.
                    let mode = c.permission_mode.clone().unwrap_or_else(|| self.config.start_mode.key().to_owned());
                    session.restore_mode = Some(mode).filter(|m| m != "default" && m != "bypassPermissions");
                    // A resumed session shows its recent history before the live events, and
                    // its next prompt follows the transcript's last message (rewind).
                    if resumable {
                        session.chat.conv.tip = termcode_core::conversation::Parent::Unknown;
                        let path = workspace::transcript_path(&claude_config(), &tab.cwd, &c.session_id);
                        if let Ok(h) = termcode_chat::history::load_tail(&path, HISTORY_TURNS) {
                            session.chat.conv.items = h.items;
                            session.chat.conv.stamps = h.stamps;
                            session.chat.conv.ends = h.ends;
                            session.chat.conv.parents = h.parents;
                            session.chat.conv.tip = h.tip;
                            session.sent_at = h.times;
                            session.complete.sync(&session.chat.conv.items);
                        }
                    }
                    let body = Body::Chat(Box::new(session));
                    self.tabs.push(Tab {
                        id,
                        body,
                        frac: Cell::new(0.0),
                        sel: RefCell::default(),
                        flags,
                        started: std::time::Instant::now(),
                    });
                    return Ok(());
                }
                // Machine mode didn't start: the same session in the native view instead.
                Err(e) => {
                    log::warn!("tabs", "tab {id}: the chat view didn't start ({e}); opening the native view");
                    self.set_stored_view(id, workspace::View::Native);
                    let toast = self.toasts.push("Chat view could not start", format!("{e}. Opened the native view instead."), true);
                    self.later.push(toast);
                }
            }
        }
        // Real size arrives with the first layout.
        let size = termcode_core::Size { cols: 80, rows: 24, cell_width: 8, cell_height: 17 };
        let mut launch = if matches!(tab.kind, Kind::Claude(_)) { launch.with(&extras) } else { launch };
        // A shell keeps the scrollback its workspace's profile sets (Heavy: less, for noisy logs).
        if matches!(tab.kind, Kind::Shell) {
            launch.scrollback = profile::scrollback(self.store.profile_of(id));
        }
        // Its hooks name the tab (relay.rs): what it needs and when it's done reach the app.
        if let Kind::Claude(c) = &tab.kind {
            launch.env.push((relay::TAB_ENV.to_owned(), id.to_string()));
            // Settings' "New Claude tabs" mode, for a tab with none of its own yet.
            let mode = c.permission_mode.as_deref().unwrap_or(self.config.start_mode.key());
            if mode != "default" && mode != "bypassPermissions" {
                launch.args.extend(["--permission-mode".to_owned(), mode.to_owned()]);
            }
        }
        // Claude's status line goes through throbac (relay.rs): the footer and the sidebar get
        // the session's figures, and the user's own status line still shows in Claude's screen.
        if matches!(tab.kind, Kind::Claude(_))
            && let Some(exe) = update::installed().map(update::Install::binary).or_else(|| std::env::current_exe().ok())
            && let Some(file) = relay::settings_file(&exe, &claude_config())
        {
            launch.args.splice(0..0, ["--settings".to_owned(), file.to_string_lossy().into_owned()]);
        }
        let term = Terminal::launch(size, &launch, move |n| {
            if !f.pass(&n, true) {
                return;
            }
            let _ = tx.unbounded_send((id, n));
        })
        .map_err(|e| format!("could not start {}: {e}", tab.title))?;
        log::info!(
            "tabs",
            "tab {id} started: {}, pid {}{}",
            if matches!(tab.kind, Kind::Claude(_)) { "Claude in the native view" } else { "shell" },
            term.pid().map_or("?".to_owned(), |p| p.to_string()),
            if matches!(tab.kind, Kind::Claude(_)) { if resumable { ", resumed" } else { ", new session" } } else { "" }
        );
        // The Claude Code version it runs: the installed one, now.
        if matches!(tab.kind, Kind::Claude(_)) {
            self.cc.spawned_native(id);
        }
        self.tabs.push(Tab {
            id,
            body: Body::Term(term),
            frac: Cell::new(0.0),
            sel: RefCell::default(),
            flags,
            started: std::time::Instant::now(),
        });
        Ok(())
    }

    /// Shows the current workspace's current tab; an empty workspace (a new one, or its last tab
    /// closed) first gets a Claude tab at its root, with Chat | Native, as a workspace is for.
    fn show(&mut self) {
        let Some(ws) = self.store.current else { return };
        // The shown workspace changed: into the log (once per change).
        static LOGGED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        if LOGGED.swap(ws, Ordering::Relaxed) != ws {
            log::info!("workspace", "showing workspace {ws} ({})", self.workspace().map_or("", |w| w.name.as_str()));
        }
        let root = self.workspace().map(|w| w.root.clone()).unwrap_or_default();
        if self.workspace().is_some_and(|w| w.tabs.is_empty()) {
            self.store.add_tab(ws, true, &root);
            self.start_all(ws);
        }
        let shown = self.workspace().and_then(|w| w.tabs.get(w.current_tab)).map(|t| t.id);
        if shown != self.shown {
            for tab in &self.tabs {
                let visible = Some(tab.id) == shown;
                tab.flags.visible.store(visible, Ordering::Release);
                if self.window_focused
                    && (Some(tab.id) == self.shown || visible)
                    && let Some(term) = tab.term()
                {
                    term.focus(visible);
                }
            }
            self.shown = shown;
            // A dictation into a tab no longer shown ends.
            voice::left(self, false);
        }
    }

    /// A card appeared in tab `id`: unless the user is looking at it, an alert toast, a
    /// desktop notification and the sound, repeating until they come back or time runs out.
    fn needs_you(&mut self, id: u64, what: String, event: tones::Event) -> Task<Message> {
        // Its workspace's sound button and profile may change the alerts (Always on in Tasking;
        // muted here, or Research: no sound).
        let alerts = self.alerts_for(id);
        // Under the pop-up the tab isn't really in view.
        if !tones::needs_you(&alerts.settings, event, self.shown == Some(id) && self.popup.is_none(), self.window_focused) {
            return Task::none();
        }
        let head = format!("Claude needs you in {}", self.title(id));
        if alerts.settings.desktop {
            alert::notify(&head, &what);
        }
        let sound = alerts.audible();
        // A silent one (a quiet workspace, or muted) doesn't take over an alert already running
        // for another tab, which may be ringing (an Always-on Tasking tab's is, even when muted).
        if sound.mute && self.alert.is_some() {
            return self.toasts.push(head, what, true);
        }
        let now = std::time::Instant::now();
        let (a, play) = tones::Alert::start(&sound, id, now, self.window_focused);
        if play {
            alert::sound(&sound, self.config.sound_file.as_deref());
        }
        let wait = a.next().saturating_duration_since(now);
        self.alert = Some(a);
        self.alert_gen += 1;
        Task::batch([self.toasts.push(head, what, true), toast::after(wait, Message::AlertTick(self.alert_gen))])
    }

    /// A turn ended in tab `id` (Chat or Native), `shown` if the user sees that tab: unread
    /// unless they were looking, and for a tab they aren't looking at one chime and a desktop
    /// notification with the reply's first line.
    fn turn_done(&mut self, id: u64, shown: bool, reply: Option<&str>) {
        if !(shown && self.window_focused) && self.store.set_unread(id, true) {
            self.save();
        }
        let alerts = self.alerts_for(id);
        if tones::done_chime(&alerts.settings, shown, self.window_focused) {
            // A quiet (Research) workspace: the notification, no chime.
            if !alerts.quiet {
                alert::sound(&alerts.settings, self.config.sound_file.as_deref());
            }
            // The body: the reply's first line as plain text, trimmed to about 120 chars.
            let line = reply.and_then(|r| r.lines().map(termcode_chat::plain_line).find(|l| !l.is_empty()));
            let body =
                line.map_or_else(String::new, |l| if l.chars().count() > 120 { l.chars().take(119).chain(['…']).collect() } else { l });
            if alerts.settings.desktop {
                alert::notify(&format!("Claude finished in {}", self.title(id)), &body);
            }
        }
    }

    /// Native tabs' hook events since the last tick (relay.rs): waiting on the user (the mark,
    /// alert and notification a Chat tab's card gets), a prompt sent, a turn's end. Events
    /// for tabs that aren't running Native here are dropped.
    fn read_hooks(&mut self) -> Task<Message> {
        let mut tasks = Vec::new();
        for h in relay::take_hooks() {
            let id = h.tab;
            if !self.tabs.iter().any(|t| t.id == id && matches!(t.body, Body::Term(_))) {
                continue;
            }
            // /clear or /resume in the Native view moved Claude to another session: the tab
            // follows it (as `follow_session` does in the Chat view), so a view switch or a
            // restart resumes what is on screen, not the session it started in.
            if let Some(sid) = &h.session {
                self.follow_native_session(id, sid);
            }
            let shown = self.shown == Some(id) && self.popup.is_none();
            self.cc.activity(id);
            match h.turn() {
                relay::Turn::Started => {
                    self.native_needs.remove(&id);
                    self.calm(|a| a.tab == id);
                    self.waits.started(id);
                    self.limit_unknown.remove(&id);
                }
                relay::Turn::Limit(line) => {
                    self.native_needs.remove(&id);
                    self.calm(|a| a.tab == id);
                    self.turn_done(id, shown, line.as_deref());
                    let line = line.unwrap_or_default();
                    match self.reset_of(&line) {
                        Some(r) if r < termcode_chat::usage::now() - autocontinue::RETRY => {}
                        Some(r) => self.waits.stopped(id, r),
                        None => {
                            // The usage figures may know: ask for fresh ones.
                            self.limit_unknown.insert(id, line);
                            self.probe_usage(true);
                        }
                    }
                }
                relay::Turn::NeedsYou(permission, message) => {
                    let what = if message.is_empty() { "Claude is waiting for you".to_owned() } else { message };
                    self.native_needs.insert(id, what.clone());
                    tasks.push(self.needs_you(id, what, if permission { tones::Event::Permission } else { tones::Event::Question }));
                }
                relay::Turn::Done(reply) => {
                    self.native_needs.remove(&id);
                    self.calm(|a| a.tab == id);
                    self.turn_done(id, shown, reply.as_deref());
                    self.waits.started(id);
                    self.limit_unknown.remove(&id);
                }
                relay::Turn::Nothing => {}
            }
        }
        Task::batch(tasks)
    }

    /// Holds the PC awake, or lets it sleep again, as Settings says (every profile alike). Worked
    /// out every second; the hold starts or ends only when that changes (a system with no way to
    /// hold it isn't asked again each time).
    fn sync_awake(&mut self) {
        let want = self.config.keep_awake;
        if want != self.awake_want {
            self.awake_want = want;
            self.awake = if want { termcode_core::awake::hold() } else { None };
        }
    }

    /// Auto-continue applies to tab `tab`: its workspace's override, else Settings'.
    fn auto_on(&self, tab: u64) -> bool {
        self.store.workspace_of(tab).is_some_and(|w| profile::auto_continue(w.auto_continue, self.config.auto_continue))
    }

    /// Tab `id`'s alerts: Settings' sounds as its workspace's sound button and profile change them.
    fn alerts_for(&self, id: u64) -> profile::Alerts {
        let (p, choice) =
            self.store.workspace_of(id).map_or((workspace::Profile::Standard, workspace::Sound::Follow), |w| (w.profile, w.sound));
        profile::alerts(p, choice, &self.sounds)
    }

    /// The ringing alert stops when its tab's sounds no longer play (muted in Settings or its
    /// workspace, or its profile changed), unless its workspace keeps them always on.
    fn hush_alert(&mut self) {
        if self.alert.as_ref().is_some_and(|a| self.alerts_for(a.tab).audible().mute) {
            self.alert = None;
        }
    }

    /// Gives workspace `ws` sounds `sound` (its header's sound button, or ⋯ → Sound…): saved; a
    /// ringing alert for one of its tabs stops if they no longer play.
    fn set_sound(&mut self, ws: u64, sound: workspace::Sound) {
        self.overlay = None;
        if self.store.set_sound(ws, sound) {
            self.save();
            self.hush_alert();
        }
    }

    /// Gives workspace `ws` profile `profile`: saved; its running shells (and split shells) keep
    /// the profile's scrollback from now on (not one showing a full-screen app: its next start
    /// does); the rest follows on its own. A toast says what it sets, and when the workspace's
    /// own auto-continue switch overrides the profile's.
    fn set_profile(&mut self, ws: u64, profile: workspace::Profile) -> Task<Message> {
        self.overlay = None;
        if !self.apply_profile(ws, profile) {
            return Task::none();
        }
        let Some(w) = self.store.get(ws) else { return Task::none() };
        // What it sets, one bullet each.
        let body = profile::bullets(profile).iter().map(|b| format!("• {b}")).collect::<Vec<_>>().join("\n");
        let title = format!("{} is {}", w.name, profile.title());
        self.toasts.push_icon((profile_icon(profile), profile_colour(profile)), title, body)
    }

    /// `set_profile` without its toast (Claude's MCP request says its own); false when workspace
    /// `ws` had that profile already.
    fn apply_profile(&mut self, ws: u64, profile: workspace::Profile) -> bool {
        if !self.store.set_profile(ws, profile) {
            return false;
        }
        self.save();
        self.fit_scrollback(ws);
        self.sync_awake();
        self.hush_alert();
        true
    }

    /// Workspace `ws`'s running shells (and its tabs' split shells) keep its profile's scrollback.
    fn fit_scrollback(&self, ws: u64) {
        let Some(w) = self.store.get(ws) else { return };
        let lines = profile::scrollback(w.profile).unwrap_or(termcode_core::SCROLLBACK);
        let shells: Vec<u64> = w.tabs.iter().filter(|t| matches!(t.kind, Kind::Shell)).map(|t| t.id).collect();
        for t in self.tabs.iter().filter(|t| shells.contains(&t.id)) {
            if let Some(term) = t.term() {
                term.set_scrollback(lines);
            }
        }
        for (_, sp) in self.splits.iter().filter(|(id, _)| w.tabs.iter().any(|t| t.id == **id)) {
            sp.term.set_scrollback(lines);
        }
    }

    /// Moves tab `tab` into workspace `ws` at `at` (a drop on its card or one of its tab rows): it
    /// takes that workspace's profile from now on (its shell history too). A shown workspace left
    /// with no tabs gives way to `ws`.
    fn move_tab_into(&mut self, tab: u64, ws: u64, at: usize) -> Task<Message> {
        let from = self.store.workspace_of(tab).map(|w| w.id);
        if !self.store.move_tab_into(tab, ws, at) {
            return Task::none();
        }
        log::info!("tabs", "tab {tab} moved to workspace {ws}");
        self.fit_scrollback(ws);
        if from.is_some() && self.store.current == from && self.workspace().is_some_and(|w| w.tabs.is_empty()) {
            self.store.current = Some(ws);
        }
        self.show();
        self.save();
        self.hush_alert();
        let Some(w) = self.store.get(ws) else { return Task::none() };
        let name = w.tabs.iter().find(|t| t.id == tab).map(|t| tab_name(t, &modal::home())).unwrap_or_default();
        let body = format!("• Now in {}\n• Its profile there: {}", w.name, w.profile.title());
        self.toasts.push_icon((profile_icon(w.profile), profile_colour(w.profile)), format!("Moved {name}"), body)
    }

    /// Free memory is running low (`title`, `body`): where an open Heavy workspace has a tab
    /// running, also a sound (where one of them plays sounds: its sound button, then Settings'
    /// Mute) and a desktop notification (as Settings allow), not only the notice.
    fn ram_alert(&self, title: &str, body: &str) {
        let heavy: Vec<&workspace::Workspace> = self
            .store
            .workspaces
            .iter()
            .filter(|w| w.state == workspace::State::Open && profile::ram_alert(w.profile) && w.tabs.iter().any(|t| self.awake_tab(t.id)))
            .collect();
        if heavy.is_empty() {
            return;
        }
        let loud = heavy.iter().any(|w| profile::plays(w.sound, w.profile, self.sounds.mute));
        alert::sound(&tones::Settings { mute: !loud, ..self.sounds.clone() }, self.config.sound_file.as_deref());
        if self.sounds.desktop {
            alert::notify(title, body);
        }
    }

    /// When the limit in Claude Code's line resets: the time in the line, else the reset of a
    /// usage window that's full in the latest figures (any Chat tab's, else the hidden probe's).
    fn reset_of(&self, line: &str) -> Option<i64> {
        let now = termcode_chat::usage::now();
        autocontinue::reset_in_text(line, now, termcode_chat::usage::local_offset).or_else(|| {
            let figures = self.tabs.iter().filter_map(|t| match &t.body {
                Body::Chat(s) => s.chat.usage.as_ref(),
                Body::Term(_) => None,
            });
            figures
                .chain(self.native_usage.as_ref().map(|(u, _)| u))
                .map(termcode_chat::usage::Usage::parse)
                .flat_map(|u| u.session.into_iter().chain(u.weekly).chain(u.scoped.into_iter().map(|(_, w)| w)))
                .filter(|w| w.percent.is_some_and(|p| p >= 100.0))
                .filter_map(|w| w.resets_at)
                .filter(|&r| r > now - autocontinue::RETRY)
                .max()
        })
    }

    /// Once a second: tabs the usage limit stopped (Chat tabs from their conversation; Native
    /// ones from their hooks) and ones that started again; a sleep since the last tick; the
    /// prompts now due; the wake timer.
    fn auto_continue(&mut self) -> Task<Message> {
        let now = termcode_chat::usage::now();
        let chats: Vec<(u64, Option<termcode_core::conversation::Limit>)> = self
            .tabs
            .iter()
            .filter_map(|t| match &t.body {
                Body::Chat(s) => Some((t.id, s.chat.conv.limit.clone())),
                Body::Term(_) => None,
            })
            .collect();
        for (id, limit) in chats {
            match limit {
                Some(l) => match l.resets_at.or_else(|| self.reset_of(&l.text)) {
                    // A reset long past is a stale figure, not a reason to send a prompt now.
                    Some(r) if r < now - autocontinue::RETRY => {}
                    Some(r) => self.waits.stopped(id, r),
                    None => {
                        self.limit_unknown.insert(id, l.text);
                    }
                },
                None if self.waits.get(id).is_some() || self.limit_unknown.contains_key(&id) => {
                    self.waits.started(id);
                    self.limit_unknown.remove(&id);
                }
                None => {}
            }
        }
        let unknown: Vec<(u64, String)> = self.limit_unknown.iter().map(|(t, l)| (*t, l.clone())).collect();
        for (id, line) in unknown {
            if let Some(r) = self.reset_of(&line) {
                self.limit_unknown.remove(&id);
                self.waits.stopped(id, r);
            }
        }
        // Tabs that stopped running (closed, or their workspace closed) can't be continued.
        let gone: Vec<u64> = self.waits.iter().map(|(t, _)| t).filter(|t| !self.tabs.iter().any(|r| r.id == *t)).collect();
        for t in gone {
            self.waits.forget(t);
        }
        let on: std::collections::HashSet<u64> = self.waits.iter().map(|(t, _)| t).filter(|&t| self.auto_on(t)).collect();
        let mut tasks = Vec::new();
        // The PC slept: tabs that fell due meanwhile are asked about first.
        if let Some(prev) = self.last_wall.filter(|&prev| now - prev > autocontinue::SLEPT) {
            let overdue = self.waits.overdue(prev, now, |t| on.contains(&t));
            if !overdue.is_empty() {
                self.waits.hold(&overdue, true);
                // Slept again with the dialog still up: one dialog for both.
                let (mut tabs, from) = self.wake.take().map_or((Vec::new(), prev), |w| (w.tabs, w.from));
                tabs.extend(overdue.into_iter().filter(|t| !tabs.contains(t)).collect::<Vec<_>>());
                self.wake = Some(Wake { tabs, from, to: now, until: now + autocontinue::WAKE_GRACE });
                if self.sounds.desktop {
                    alert::notify(
                        "throbac: tabs waiting for the usage limit",
                        "The PC slept past their reset. They continue in a minute unless you say not to.",
                    );
                }
            }
        }
        self.last_wall = Some(now);
        if self.wake.as_ref().is_some_and(|w| now >= w.until) {
            tasks.push(update(self, Message::WakeAnswer(true)));
        }
        for id in self.waits.due(now, |t| on.contains(&t)) {
            tasks.push(self.continue_tab(id));
        }
        let next = self.waits.next(|t| on.contains(&t));
        if termcode_core::awake::CAN_WAKE && next != self.wake_set {
            self.wake_set = next;
            // A little early, so the PC is up and ticking when it's due.
            termcode_core::awake::wake_at(next.map(|n| n - 30));
        }
        Task::batch(tasks)
    }

    /// Sends tab `id` the auto-continue prompt: a Chat tab as a message; a Native one typed into
    /// Claude's screen (Esc first, which closes a limit menu Claude Code may show, then the
    /// text, then Enter). A tab already working is left alone (Claude Code's own wait may have
    /// continued it).
    fn continue_tab(&mut self, id: u64) -> Task<Message> {
        if self.live(id) != Live::Quiet {
            return Task::none();
        }
        let prompt = self.config.prompt().to_owned();
        // A tab the limit stopped sits idle, so idle sleep may have ended its Claude: it wakes
        // first, as for a message of your own (else the prompt hits a closed pipe and is lost).
        if let Err(e) = self.wake(id) {
            log::warn!("limits", "tab {id} could not wake to continue after the limit: {e}");
            return self.toasts.push("Could not continue a tab", e, true);
        }
        match self.tabs.iter_mut().find(|t| t.id == id).map(|t| &mut t.body) {
            Some(Body::Chat(s)) => {
                if let Err(e) = s.chat.prompt(&prompt) {
                    log::warn!("limits", "tab {id} could not continue after the limit: {e}");
                    return self.toasts.push("Could not continue a tab", e.to_string(), true);
                }
                if let Some(termcode_core::conversation::Item::User { uuid: Some(u), .. }) = s.chat.conv.items.last()
                    && !s.sent_at.contains_key(u)
                {
                    s.sent_at.insert(u.clone(), termcode_chat::usage::now());
                }
                s.turn_start.get_or_insert_with(std::time::SystemTime::now);
            }
            Some(Body::Term(t)) => {
                t.input(b"\x1b");
                return Task::batch([
                    toast::after(std::time::Duration::from_millis(700), Message::AutoType(id, prompt)),
                    self.toasts.push(format!("Continuing {}", self.title(id)), "The usage limit has reset.", false),
                ]);
            }
            None => return Task::none(),
        }
        self.toasts.push(format!("Continued {}", self.title(id)), "The usage limit has reset.", false)
    }

    /// A Chat tab's line above its input while the usage limit has it stopped.
    fn limit_strip(&self, id: u64) -> Option<chat::LimitStrip> {
        let on = self.auto_on(id);
        let clock = |t: i64| termcode_chat::usage::clock_time(t + termcode_chat::usage::local_offset(t), self.config.clock);
        if let Some(w) = self.waits.get(id) {
            return Some(chat::LimitStrip { line: autocontinue::line(w, on, clock), on, off: w.off });
        }
        self.limit_unknown.contains_key(&id).then(|| chat::LimitStrip {
            line: "Usage limit reached · throbac can't tell when it resets, so this tab won't continue by itself".to_owned(),
            on: false,
            off: false,
        })
    }

    /// Stops the alert when `done` says so.
    fn calm(&mut self, done: impl Fn(&tones::Alert) -> bool) {
        if self.alert.as_ref().is_some_and(done) {
            self.alert = None;
        }
    }

    /// The shown tab's folder (a shell's current one, else the tab's) and branch, read now (cheap);
    /// the folder's repo facts once, off the UI thread.
    fn refresh_here(&mut self) -> Task<Message> {
        let Some(t) = self.shown.and_then(|id| self.row().iter().find(|t| t.id == id)) else {
            self.here = None;
            return Task::none();
        };
        let pid = self.tabs.iter().find(|r| r.id == t.id).and_then(Tab::term).and_then(Terminal::pid);
        let cwd = match (&t.kind, pid) {
            (Kind::Shell, Some(pid)) => workspace::proc_cwd(pid).unwrap_or_else(|| t.cwd.clone()),
            _ => t.cwd.clone(),
        };
        let tab = t.id;
        self.here = Some(Here { tab, head: gitinfo::branch(&cwd), cwd: cwd.clone() });
        if self.repos.contains_key(&cwd) {
            return Task::none();
        }
        self.repos.insert(cwd.clone(), None);
        repo_task(cwd, false)
    }

    /// Remembers a chat tab's permission mode for its next start.
    fn sync_mode(&mut self, id: u64) {
        let Some(mode) = self.chat_mut(id).and_then(|s| s.chat.conv.permission_mode.clone()) else { return };
        if let Some(workspace::Tab { kind: Kind::Claude(c), .. }) =
            self.store.workspaces.iter_mut().flat_map(|w| w.tabs.iter_mut()).find(|t| t.id == id)
            && c.permission_mode.as_ref() != Some(&mode)
        {
            c.permission_mode = Some(mode);
            self.save();
        }
    }

    /// Shows the theme config.toml's Appearance asks for (window, chat and terminals).
    fn apply_theme(&self) {
        theme::set(theme::resolve(self.config.theme, self.system_mode));
    }

    /// The Appearance changed (already in `config`): show it, and for "Match system" ask the
    /// desktop again.
    fn appearance_changed(&self) -> Task<Message> {
        self.apply_theme();
        if self.config.theme == Appearance::System {
            Task::batch([iced::system::theme().map(Message::SystemTheme), off_thread(|| theme::system_mode().map(Message::SystemTheme))])
        } else {
            Task::none()
        }
    }

    /// Writes config.toml (the zoom changed). Errors are logged, not fatal.
    fn save_config(&self) {
        if let Some(path) = termcode_chat::settings::default_path()
            && let Err(e) = self.config.save(&path)
        {
            log::error!("config", "couldn't save {}: {e}", path.display());
        }
    }

    /// Saves the workspaces (shell tabs get their current cwd first). Errors are logged, not fatal.
    fn save(&mut self) {
        self.store.mark_used();
        self.store.sidebar = self.sidebar.prefs().to_value();
        self.store.resources = self.res.prefs.to_value();
        for w in &mut self.store.workspaces {
            for t in &mut w.tabs {
                if let (Kind::Shell, Some(cwd)) = (
                    &t.kind,
                    self.tabs.iter().find(|r| r.id == t.id).and_then(Tab::term).and_then(Terminal::pid).and_then(workspace::proc_cwd),
                ) {
                    t.cwd = cwd;
                }
            }
        }
        if let Some(path) = &self.store_path
            && let Err(e) = self.store.save(path)
        {
            log::error!("workspace", "couldn't save {}: {e}", path.display());
        }
    }

    /// Opens Claude session `sid` in a new chat tab of the current workspace (resumed, with its
    /// history), or shows its tab when one already has it: never two processes on one session.
    /// `cwd`: where the session ran, so `claude --resume` finds it there; None (or a folder that
    /// is gone) resumes in the current workspace's root.
    fn resume_session(&mut self, sid: String, title: String, cwd: Option<PathBuf>) -> Task<Message> {
        // Already a tab, in an open or a closed workspace: show that one, never a second copy.
        let found = self.store.workspaces.iter().find_map(|w| {
            let i = w.tabs.iter().position(|t| matches!(&t.kind, Kind::Claude(c) if c.session_id == sid))?;
            Some((w.id, i))
        });
        if let Some((ws, i)) = found {
            if let Some(w) = self.store.get_mut(ws) {
                w.current_tab = i;
            }
            // Switches to it, or reopens a closed workspace (starting its tabs) with a toast.
            return update(self, Message::ShowWorkspace(ws));
        }
        let Some(ws) = self.store.current else { return Task::none() };
        let cwd = cwd.filter(|c| c.is_dir()).or_else(|| self.workspace().map(|w| w.root.clone())).unwrap_or_default();
        let Some(id) = self.store.add_tab(ws, true, &cwd) else { return Task::none() };
        if let Some(t) = self.store.workspaces.iter_mut().flat_map(|w| w.tabs.iter_mut()).find(|t| t.id == id) {
            if let Kind::Claude(c) = &mut t.kind {
                c.session_id = sid;
            }
            let title = termcode_chat::sidebar::label(&title, 40);
            if !title.is_empty() {
                t.title = title;
            }
        }
        self.start_all(ws);
        self.show();
        self.save();
        Task::none()
    }

    /// Points a Claude tab at session `sid` (a rewind's new session, or back to the old one).
    fn set_session(&mut self, id: u64, sid: &str) {
        if let Some(workspace::Tab { kind: Kind::Claude(c), .. }) =
            self.store.workspaces.iter_mut().flat_map(|w| w.tabs.iter_mut()).find(|t| t.id == id)
        {
            c.session_id = sid.to_owned();
            self.save();
        }
    }

    /// /clear moves Claude to a new session id (a new system/init). The tab takes it, so a
    /// restart resumes what is on screen, and everything keyed on the tab's id follows.
    fn follow_session(&mut self, id: u64) {
        let Some(new) = self.chat_mut(id).and_then(|s| s.chat.conv.session_id.clone()) else { return };
        let tab = self.store.workspaces.iter_mut().flat_map(|w| w.tabs.iter_mut()).find(|t| t.id == id);
        if let Some(workspace::Tab { kind: Kind::Claude(c), .. }) = tab
            && c.session_id != new
        {
            c.session_id = new;
            self.save();
        }
    }

    /// A Native tab's Claude reported session `sid` (a hook): the tab takes it if it changed.
    fn follow_native_session(&mut self, id: u64, sid: &str) {
        let tab = self.store.workspaces.iter_mut().flat_map(|w| w.tabs.iter_mut()).find(|t| t.id == id);
        if let Some(workspace::Tab { kind: Kind::Claude(c), .. }) = tab
            && c.session_id != sid
        {
            log::info!("tabs", "tab {id}: Claude moved to another session (/clear or /resume), the tab follows it");
            c.session_id = sid.to_owned();
            self.save();
        }
    }

    /// The sidebar shows its Assets tab: drops and pasted images go there.
    fn assets_shown(&self) -> bool {
        self.sidebar.open && self.sidebar.panel == sidebar::Panel::Assets
    }

    /// The shown tab is read while the window has focus (unless the user just marked it unread).
    fn read_shown(&mut self) {
        if let Some(id) = self.shown.filter(|&id| self.window_focused && self.keep_unread != Some(id))
            && self.store.set_unread(id, false)
        {
            self.save();
        }
    }

    /// Unread tabs in workspace `ws`.
    fn unread(&self, ws: &workspace::Workspace) -> usize {
        ws.tabs.iter().filter(|t| t.unread).count()
    }

    /// A dialog, menu or list over the tab that an Esc closes before the find bar.
    fn dialog_open(&self) -> bool {
        self.crash.is_some()
            || self.confirm.is_some()
            || self.new_ws.is_some()
            || self.profile_dialog.is_some()
            || self.overlay.is_some()
            || self.renaming.is_some()
            || self.palette.is_some()
            || self.sessions.is_some()
            || self.settings.is_some()
            || self.guide
            || self.rewind.is_some()
            || self.drag.is_some()
            || self.popup.is_some()
            || self.annot.is_some()
            || self.md.as_ref().is_some_and(panels::MdPanel::asking)
    }

    /// Something over or beside the tab that takes keys or clicks: a dialog, a menu, the palette,
    /// Settings, the Guide, the markdown panel, the peek.
    fn layer_open(&self) -> bool {
        self.crash.is_some()
            || self.confirm.is_some()
            || self.new_ws.is_some()
            || self.profile_dialog.is_some()
            || self.overlay.is_some()
            || self.renaming.is_some()
            || self.palette.is_some()
            || self.sessions.is_some()
            || self.settings.is_some()
            || self.guide
            || self.md.is_some()
            || self.peek.is_some()
            || self.rewind.is_some()
            || self.popup.is_some()
    }

    /// Restarts into the installed copy: saves, ends every tab's process (and waits for each
    /// Claude to exit, so the new copy's --resume isn't a second writer on its session), then
    /// execs. Returns only if the exec failed.
    fn restart_now(&mut self) -> Task<Message> {
        let Some(i) = update::installed() else { return Task::none() };
        self.end_all();
        crash::clean_exit();
        let e = update::exec(i);
        crash::mark_again();
        log::error!("update", "could not restart into {}: {e}", i.binary().display());
        let how = if cfg!(windows) { "the Start menu" } else { "the app grid" };
        let steps = format!(
            "1. Quit throbac (your tabs are saved).\n2. Start it again from {how}.\n\nOr press Enter in a tab to resume it here.\n({}: {e})",
            i.binary().display()
        );
        self.toasts.push("Could not restart: restart by hand", steps, true)
    }

    /// Quits: saves, ends every tab as a restart does (so each Claude finishes writing its
    /// session, which the next start resumes), and closes the window.
    fn quit_now(&mut self) -> Task<Message> {
        self.end_all();
        iced::exit()
    }

    /// What quitting now would cut short: the busy tabs, and the tabs waiting for a usage limit
    /// to reset (auto-continue doesn't run while throbac is closed), in panel order.
    fn quit_stakes(&self) -> (Vec<u64>, Vec<u64>) {
        let order = self.store.workspaces.iter().flat_map(|w| w.tabs.iter().map(|t| t.id));
        let busy = self.busy_tabs();
        let waits = order.filter(|&id| self.running(id) && !busy.contains(&id) && self.waits.get(id).is_some()).collect();
        (busy, waits)
    }

    /// Saves, then ends every tab's process: each Chat-view Claude gets EOF and a moment to
    /// write its session, Native tabs hang up.
    fn end_all(&mut self) {
        self.save();
        // The voice engine's hidden Claude goes too (it has nothing to save).
        self.voice.stop();
        for t in &mut self.tabs {
            if let Body::Chat(s) = &mut t.body {
                s.chat.close();
            }
        }
        // One 1.5 s grace for all of them (they all have EOF already), not 1.5 s each.
        let until = std::time::Instant::now() + std::time::Duration::from_millis(1500);
        for t in &mut self.tabs {
            if let Body::Chat(s) = &mut t.body {
                s.chat.shutdown(until.saturating_duration_since(std::time::Instant::now()));
            }
        }
        // Native tabs: dropping the Terminal hangs up, then kills, before it returns.
        self.popup = None;
        self.stop(|_| true);
    }

    /// A new tab in the shown workspace, in `cwd` or the workspace's folder.
    fn add_tab(&mut self, claude: bool, cwd: Option<PathBuf>) {
        let Some(ws) = self.store.current else { return };
        let Some(cwd) = cwd.or_else(|| self.workspace().map(|w| w.root.clone())) else { return };
        self.store.add_tab(ws, claude, &cwd);
        self.start_all(ws);
        self.show();
    }

    /// Sets a Claude tab's saved view. False if it isn't a Claude tab or already has that view.
    fn set_stored_view(&mut self, id: u64, view: workspace::View) -> bool {
        match self.store.workspaces.iter_mut().flat_map(|w| w.tabs.iter_mut()).find(|t| t.id == id).map(|t| &mut t.kind) {
            Some(Kind::Claude(c)) if c.view != view => {
                c.view = view;
                true
            }
            _ => false,
        }
    }

    /// Chat | Native for a Claude tab. A running tab's old process ends first; the other view
    /// starts once it has (`Restart`). A stopped tab just remembers the view for its resume.
    fn set_view(&mut self, id: u64, view: workspace::View) -> Task<Message> {
        if self.switching.contains(&id) || !self.set_stored_view(id, view) {
            return Task::none();
        }
        log::info!("tabs", "tab {id}: switching to the {} view", if view == workspace::View::Chat { "chat" } else { "native" });
        self.save();
        let Some(i) = self.tabs.iter().position(|t| t.id == id) else { return Task::none() };
        // Asleep: its Claude has already ended, so the other view starts now.
        if matches!(&self.tabs[i].body, Body::Chat(s) if s.asleep) {
            self.tabs.remove(i);
            self.restart(id);
            return Task::none();
        }
        self.switching.push(id);
        match &mut self.tabs[i].body {
            Body::Chat(s) => {
                // Claude ends its turn and exits on stdin EOF; the reader's Exited restarts the tab.
                s.chat.close();
                toast::after(SWITCH_GRACE, Message::SwitchTimeout(id))
            }
            Body::Term(term) => {
                let pid = term.pid();
                self.tabs.remove(i); // dropping the Terminal kills its claude
                // Its hooks' "waiting for you" went with it (it would read as busy).
                self.native_needs.remove(&id);
                when_gone(pid, Message::Restart(id))
            }
        }
    }

    /// Moves Claude tab `id` from the Chat view to the Native view, with `extras` for that one
    /// start (Remote Control, a command the Chat view can't run). A stopped tab starts now. None
    /// when it can't: not a Claude tab in the Chat view, or already changing view.
    fn native_with(&mut self, id: u64, extras: workspace::Extras) -> Option<Task<Message>> {
        let chat_view = self
            .store
            .workspaces
            .iter()
            .flat_map(|w| &w.tabs)
            .any(|t| t.id == id && matches!(&t.kind, Kind::Claude(c) if c.view == workspace::View::Chat));
        if !chat_view || self.switching.contains(&id) {
            return None;
        }
        let running = self.running(id);
        let task = self.set_view(id, workspace::View::Native);
        // After set_view, which can't fail now: an entry it ignored would ride a later switch.
        self.extras.insert(id, extras);
        if !running {
            self.restart(id);
        }
        Some(task)
    }

    /// /rc: the tab's Claude in the Native view with Remote Control on, named `name` (default:
    /// the tab's name, else its folder's).
    fn remote_control(&mut self, id: u64, name: Option<String>) -> Task<Message> {
        let Some(t) = self.store.workspaces.iter().flat_map(|w| &w.tabs).find(|t| t.id == id) else { return Task::none() };
        let fallback = || {
            let title = tab_name(t, &modal::home());
            if unnamed(&title) { t.cwd.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default() } else { title }
        };
        let name = name.filter(|n| !n.trim().is_empty()).unwrap_or_else(fallback);
        match self.native_with(id, workspace::Extras { remote_control: Some(name), command: None }) {
            Some(task) => Task::batch([
                task,
                self.toasts.push("Remote control is on", "In the Native view. Switching back to Chat (Ctrl+Shift+M) turns it off.", false),
            ]),
            None => self.toasts.push(
                "Remote control works from the Chat view",
                "This tab is changing view or already in the Native view: type /rc there.",
                false,
            ),
        }
    }

    /// Opens the pop-up: a new screen-mode `claude` in tab `tab`'s folder with `cmd` already run
    /// (a positional prompt runs a slash command as if typed). Same environment as the tabs'.
    fn open_popup(&mut self, tab: u64, cmd: String) -> Task<Message> {
        let Some(cwd) = self.store.workspaces.iter().flat_map(|w| &w.tabs).find(|t| t.id == tab).map(|t| t.cwd.clone()) else {
            return Task::none();
        };
        let launch = workspace::Launch { program: Some("claude".to_owned()), args: Vec::new(), cwd, ..Default::default() }
            .with(&workspace::Extras { remote_control: None, command: Some(cmd.clone()) });
        self.open_popup_with(tab, cmd, "Claude Code in {folder}: a new session of its own; the chat is untouched.".to_owned(), launch)
    }

    /// Opens the pop-up running `launch`, titled `cmd`, with `note` under the title ("{folder}"
    /// becomes tab `tab`'s folder).
    fn open_popup_with(&mut self, tab: u64, cmd: String, note: String, launch: workspace::Launch) -> Task<Message> {
        self.popups += 1;
        let id = u64::MAX - self.popups;
        let flags = Arc::new(Flags::default());
        let (tx, f) = (self.notices.clone(), flags.clone());
        let size = termcode_core::Size { cols: 100, rows: 30, cell_width: 8, cell_height: 17 };
        match Terminal::launch(size, &launch, move |n| {
            if n == Notice::Wakeup && f.queued.swap(true, Ordering::AcqRel) {
                return;
            }
            let _ = tx.unbounded_send((id, n));
        }) {
            Ok(term) => {
                // One at a time: an older one ends here.
                self.popup = Some(Popup { id, tab, cmd, note, term, frac: Cell::new(0.0), sel: RefCell::default(), flags });
                iced::widget::operation::focus(terminal::TERM_ID)
            }
            Err(e) => {
                log::warn!("tabs", "the pop-up for {cmd} didn't start: {e}");
                self.toasts.push(format!("Could not open {cmd}"), format!("It didn't start: {e}"), true)
            }
        }
    }

    /// A screen-only command typed in chat tab `id` (`screen`): a pop-up, the Native-view card,
    /// or why it isn't used here. `line` is the command as it will run, alias resolved.
    fn screen_command(&mut self, id: u64, kind: screen::Kind, line: String) -> Task<Message> {
        let name = line.split_whitespace().next().unwrap_or_default().to_owned();
        match kind {
            screen::Kind::Popup => self.open_popup(id, line),
            screen::Kind::Native => {
                // A keyed toast stays until answered: the button switches the tab and runs it.
                self.toasts.set(
                    NATIVE_TOAST,
                    format!("{name} works in the Native view"),
                    "The tab switches to Claude's own screen (same conversation) and runs it there.",
                    false,
                    None,
                    Some(("Open in Native view".to_owned(), Message::NativeRun(id, line))),
                );
                Task::none()
            }
            screen::Kind::NotHere(why) => self.toasts.push(format!("{name} isn't used in throbac"), why, false),
        }
    }

    fn save_guard(&self) {
        if let Some(p) = guard_path()
            && let Err(e) = self.guard.save(&p)
        {
            log::error!("claude", "couldn't save {}: {e}", p.display());
        }
    }

    /// Tab `id`'s Claude answered `initialize`: a Claude Code version not checked yet is checked
    /// now (termcode_chat::guard). A failure puts Chat-view tabs in the Native view from their
    /// next start; this one moves now.
    fn guard_handshake(&mut self, id: u64) -> Task<Message> {
        let Some(s) = self.chat_mut(id) else { return Task::none() };
        let (Some(version), Some(init)) = (s.chat.version.clone(), s.chat.init_response.clone()) else { return Task::none() };
        let unreadable = s.chat.unreadable;
        let before = self.guard.version.clone();
        match self.guard.handshake(&version, &init, unreadable) {
            None => Task::none(),
            Some(Ok(())) => {
                self.save_guard();
                if before.is_empty() {
                    Task::none()
                } else {
                    self.toasts.push(format!("Claude Code updated to {version}"), "throbac checked it: the Chat view works with it.", false)
                }
            }
            Some(Err(why)) => {
                self.save_guard();
                let moved = self.native_for_guard(id);
                let toast = self.toasts.push(
                    format!("Claude Code {version} may not work with the Chat view"),
                    format!("throbac's check found that {why}. Claude tabs open in the Native view until a newer Claude Code passes; \"Check Claude Code again\" in the palette retries."),
                    true,
                );
                Task::batch([moved, toast])
            }
        }
    }

    /// The guard failed: chat tab `id` restarts in the Native view, its stored view kept.
    fn native_for_guard(&mut self, id: u64) -> Task<Message> {
        let Some(i) = self.tabs.iter().position(|t| t.id == id) else { return Task::none() };
        let Body::Chat(s) = &mut self.tabs[i].body else { return Task::none() };
        if s.asleep || s.chat.exited.is_some() {
            self.tabs.remove(i);
            self.restart(id);
            return Task::none();
        }
        // The same path as a view change: the old process ends, then the tab starts again (now
        // native, since the guard failed).
        s.chat.close();
        self.switching.push(id);
        toast::after(SWITCH_GRACE, Message::SwitchTimeout(id))
    }

    /// "Check Claude Code again" (palette, /tc update): forget the last result, and tabs held in
    /// the Native view by the guard start again in the Chat view (their next handshake checks).
    fn recheck_claude(&mut self) -> Task<Message> {
        self.guard = termcode_chat::guard::State::default();
        self.save_guard();
        for id in std::mem::take(&mut self.guard_native) {
            if let Some(i) = self.tabs.iter().position(|t| t.id == id && matches!(t.body, Body::Term(_))) {
                let pid = self.tabs[i].term().and_then(Terminal::pid);
                self.tabs.remove(i);
                self.native_needs.remove(&id);
                self.later.push(when_gone(pid, Message::Restart(id)));
            }
        }
        self.toasts.push(
            "Checking Claude Code again",
            "Claude tabs held in the Native view start in the Chat view; their handshake is checked.",
            false,
        )
    }

    /// Every 16 s: the PC's memory. Nearly out, a warning naming the biggest program (found off the
    /// UI thread); clearly back, it goes. Idle tabs also sleep sooner while it's low.
    fn check_memory(&mut self) -> Task<Message> {
        if self.mem_wait > 0 {
            self.mem_wait -= 1;
            return Task::none();
        }
        self.mem_wait = 15;
        let Some(m) = termcode_core::procs::memory() else { return Task::none() };
        if self.mem_low && m.recovered() {
            self.mem_low = false;
            self.toasts.remove(MEMORY_TOAST);
        } else if !self.mem_low && m.low() {
            self.mem_low = true;
            return off_thread(move || Some(Message::MemoryLow(m, termcode_core::procs::biggest())));
        }
        Task::none()
    }

    /// Idle-tab sleep (Settings → New Claude tabs, or the workspace's profile): a Chat-view
    /// Claude idle for the set minutes is closed to free memory, its conversation left on screen.
    /// Not the tab you're looking at in a focused window, one mid-rewind or changing view, nor one
    /// set to Never sleep (its right-click menu).
    fn sleep_idle(&mut self) {
        let global = self.config.sleep_minutes();
        let watched = self.shown.filter(|_| self.window_focused);
        let never: Vec<u64> = self.store.workspaces.iter().flat_map(|w| &w.tabs).filter(|t| t.never_sleep).map(|t| t.id).collect();
        for t in &mut self.tabs {
            if Some(t.id) == watched || self.rewind_runs.contains_key(&t.id) || self.switching.contains(&t.id) || never.contains(&t.id) {
                continue;
            }
            let minutes = profile::sleep_minutes(self.store.profile_of(t.id), global);
            if minutes == 0 {
                continue;
            }
            // While the PC is nearly out of memory, idle tabs give theirs back after 2 minutes.
            let after = std::time::Duration::from_secs(u64::from(if self.mem_low { minutes.min(2) } else { minutes }) * 60);
            if let Body::Chat(s) = &mut t.body
                && s.can_sleep(after)
            {
                log::info!("tabs", "tab {} asleep after {} idle minutes", t.id, after.as_secs() / 60);
                s.sleep();
            }
        }
    }

    /// A sleeping Chat-view tab's Claude starts again (`--resume`, its mode at launch so a prompt
    /// sent right away runs in it) and takes over what's on screen. Nothing to do for a tab
    /// that's awake.
    fn wake(&mut self, id: u64) -> Result<(), String> {
        if !self.chat_mut(id).is_some_and(|s| s.asleep) {
            return Ok(());
        }
        // Restarting: the old Claude may still be on the session (single writer).
        if self.switching.contains(&id) {
            return Err("This tab is restarting its Claude: try again in a moment.".to_owned());
        }
        too_little_memory()?;
        let Some(tab) = self.store.workspaces.iter().flat_map(|w| &w.tabs).find(|t| t.id == id).cloned() else { return Ok(()) };
        let Kind::Claude(c) = &tab.kind else { return Ok(()) };
        let resumable = workspace::transcript_path(&claude_config(), &tab.cwd, &c.session_id).exists();
        let mut launch = tab.launch(resumable);
        let mode = c.permission_mode.clone().filter(|m| m != "default" && m != "bypassPermissions");
        let at_launch = mode.as_deref().is_some_and(|m| m == "acceptEdits" || m == "plan");
        if let Some(m) = mode.as_deref().filter(|_| at_launch) {
            launch.args.extend(["--permission-mode".to_owned(), m.to_owned()]);
        }
        let out = self.chat_out.clone();
        let chat = machine::Chat::start(&launch, move |o| {
            let _ = out.unbounded_send((id, o));
        })
        .map_err(|e| format!("Claude didn't start again: {e}"))?;
        log::info!("tabs", "tab {id} woke: Claude resumed in the chat view, pid {}", chat.pid());
        let effort = c.effort.clone();
        let Some(s) = self.chat_mut(id) else { return Ok(()) };
        s.wake(chat);
        s.restore_effort = effort;
        s.restore_mode = mode.filter(|_| !at_launch);
        Ok(())
    }

    /// Starts a tab again after a view change (or a failed chat start).
    fn restart(&mut self, id: u64) {
        self.restart_at(id, None);
    }

    /// `restart`, resumed at message `at` (see `start_at`).
    fn restart_at(&mut self, id: u64, at: Option<&str>) {
        let Some(t) = self.store.workspaces.iter().flat_map(|w| &w.tabs).find(|t| t.id == id).cloned() else { return };
        if let Err(e) = self.start_at(&t, at) {
            log::error!("tabs", "tab {id} didn't start again: {e}");
            let toast = self.toasts.push("Could not start a tab", e, true);
            self.later.push(toast);
        }
        // The shown tab's new body needs the visibility flag for repaints.
        self.shown = None;
        self.show();
    }

    /// Splits the shown tab: a shell in its folder beside it (`down`: below). One split per tab;
    /// asked again, it turns to the other side.
    fn split(&mut self, down: bool) -> Task<Message> {
        let Some(id) = self.shown else { return Task::none() };
        if let Some(sp) = self.splits.get_mut(&id) {
            sp.down = down;
            return iced::widget::operation::focus(terminal::SPLIT_ID);
        }
        let Some(cwd) = self.store.workspaces.iter().flat_map(|w| &w.tabs).find(|t| t.id == id).map(|t| t.cwd.clone()) else {
            return Task::none();
        };
        let flags = Arc::new(Flags::default());
        let (tx, f) = (self.notices.clone(), flags.clone());
        let nid = SPLIT_IDS + id;
        let launch =
            workspace::Launch { cwd: cwd.clone(), scrollback: profile::scrollback(self.store.profile_of(id)), ..Default::default() };
        let size = termcode_core::Size { cols: 80, rows: 24, cell_width: 8, cell_height: 17 };
        match Terminal::launch(size, &launch, move |n| {
            if n == Notice::Wakeup && f.queued.swap(true, Ordering::AcqRel) {
                return;
            }
            let _ = tx.unbounded_send((nid, n));
        }) {
            Ok(term) => {
                self.splits.insert(id, Split { term, frac: Cell::new(0.0), sel: RefCell::default(), flags, cwd, down });
                iced::widget::operation::focus(terminal::SPLIT_ID)
            }
            Err(e) => {
                log::warn!("tabs", "tab {id}: the split's shell didn't start: {e}");
                self.toasts.push("Could not split the tab", format!("The shell didn't start: {e}"), true)
            }
        }
    }

    /// Removes a tab (its process ends with it). When the shown workspace runs out of tabs, the next
    /// open workspace is shown; with none left, throbac quits (the empty workspace gets a fresh
    /// Claude tab next time).
    fn close(&mut self, id: u64) -> Task<Message> {
        log::info!("tabs", "tab {id} closed");
        self.drop_runs(&|t| t == id);
        self.splits.remove(&id);
        self.extras.remove(&id);
        if self.popup.as_ref().is_some_and(|p| p.tab == id) {
            self.popup = None; // dropping its Terminal ends its claude
        }
        self.tabs.retain(|t| t.id != id); // dropping the Terminal kills its process
        let owner = self.store.workspaces.iter().find(|w| w.tabs.iter().any(|t| t.id == id)).map(|w| w.id);
        let Some(ws) = owner else { return Task::none() };
        self.store.remove_tab(ws, id);
        if self.store.current == Some(ws) && self.workspace().is_some_and(|w| w.tabs.is_empty()) {
            let others = self.store.workspaces.iter().any(|w| w.id != ws && w.state == workspace::State::Open);
            if !others {
                self.save();
                return iced::exit();
            }
            self.store.step(1);
        }
        self.show();
        self.save();
        Task::none()
    }

    /// Closes a workspace: saved, its tabs stopped; reopening it resumes them.
    fn close_workspace(&mut self, ws: u64) -> Task<Message> {
        self.save();
        let ids = self.tabs_of(ws);
        self.stop(|t| ids.contains(&t));
        self.splits.retain(|t, _| !ids.contains(t));
        self.store.close(ws);
        self.overlay = None;
        self.shown = None;
        self.show();
        self.save();
        let name = self.store.get(ws).map(|w| w.name.clone()).unwrap_or_default();
        self.toasts.push(format!("Closed {name}"), "Saved and stopped. Reopening it resumes every session where it left off.", false)
    }

    fn select(&mut self, i: usize) {
        if let Some(w) = self.store.current.and_then(|id| self.store.get_mut(id))
            && i < w.tabs.len()
        {
            w.current_tab = i;
        }
        self.show();
        self.save();
    }
}

/// The keyed toast suggesting throbac's MCP server.
const MCP_NUDGE: &str = "mcp-nudge";

fn boot() -> (App, Task<Message>) {
    // Read where this binary is installed before an update replaces it.
    update::installed();
    let (tx, rx) = mpsc::unbounded();
    let (chat_tx, chat_rx) = mpsc::unbounded();
    let (voice_tx, voice_rx) = mpsc::unbounded();
    let store_path = Store::default_path();
    let (store, warning) = store_path.as_deref().map(Store::load).unwrap_or_default();
    // A first run has nothing to compare: it starts at this version, with no "What's new".
    let fresh = store.workspaces.is_empty();
    let (panel, panel_w) = (store.panel_shown, store.panel_width.unwrap_or(PANEL_W).clamp(PANEL_MIN, PANEL_MAX));
    let mut app = App {
        store,
        store_path,
        tabs: Vec::new(),
        shown: None,
        notices: tx,
        chat_out: chat_tx,
        voice: voice::Voice::default(),
        voice_out: voice_tx,
        opened_at: std::time::Instant::now(),
        panel,
        panel_w,
        resizing: false,
        overlay: None,
        confirm: None,
        new_ws: None,
        profile_dialog: None,
        switching: Vec::new(),
        extras: std::collections::HashMap::new(),
        popup: None,
        popups: 0,
        later: Vec::new(),
        renaming: None,
        toasts: toast::Toasts::default(),
        window_focused: true,
        zoom: 1.0,
        default_zoom: 1.0,
        zoom_custom: false,
        monitor_w: None,
        zoom_tip: None,
        os_scale: 1.0,
        width: 1000.0,
        height: 650.0,
        timing: std::env::var_os("TERMCODE_PROBE_TIMING").map(|_| Timing::default()),
        here: None,
        repos: std::collections::HashMap::new(),
        statusline: statusline::Config::default(),
        sounds: tones::Settings::default(),
        config: termcode_chat::settings::Settings::default(),
        system_mode: iced::theme::Mode::None,
        settings: None,
        upd: Upd::Unchecked,
        upd_wait: UPDATE_EVERY,
        native_status: std::collections::HashMap::new(),
        native_needs: std::collections::HashMap::new(),
        waits: autocontinue::Waits::default(),
        limit_unknown: std::collections::HashMap::new(),
        last_wall: None,
        tab_first: Cell::new(0),
        tab_count: Cell::new(usize::MAX),
        tab_wheel: 0.0,
        tab_wheel_at: None,
        wake: None,
        awake: None,
        awake_want: false,
        wake_set: None,
        usage_probe: None,
        usage_probe_tried: None,
        usage_probe_next: USAGE_PROBE,
        native_usage: None,
        plan_display: None,
        plan_display_read: None,
        resources: None,
        resources_open: false,
        res: resources::Table::default(),
        upd_checking: false,
        upd_checked: None,
        guide: false,
        whatsnew: None,
        update_from: None,
        restart_wait: false,
        quit_wait: false,
        drag: None,
        paste_ask: None,
        md: None,
        peek: None,
        thumbs: Default::default(),
        thumbing: Default::default(),
        asset_info: Default::default(),
        files_hovering: false,
        alert: None,
        alert_gen: 0,
        sidebar: sidebar::Sidebar::new(sidebar::Prefs::default()),
        aliases: Arc::default(),
        palette: None,
        sessions: None,
        folder_claude: false,
        resume_into: None,
        browsing: false,
        hover_tab: None,
        hover_row: None,
        hover_ws: None,
        ws_query: String::new(),
        panel_files: false,
        mcp_added: None,
        mcp_busy: false,
        tree: filetree::Tree::default(),
        hover_handle: false,
        ram: termcode_core::procs::memory().map_or(0, |m| m.ram),
        row_click: None,
        ws_click: None,
        foot_click: None,
        rewind: None,
        esc_at: None,
        picker_closed_at: None,
        esc_up: false,
        rewind_runs: Default::default(),
        find: None,
        find_last: String::new(),
        find_shift: false,
        keep_unread: None,
        goto: None,
        annot: None,
        splits: std::collections::HashMap::new(),
        mem_low: false,
        mem_wait: 0,
        guard: guard_path().map(|p| termcode_chat::guard::State::load(&p)).unwrap_or_default(),
        guard_native: std::collections::HashSet::new(),
        cc: claude_update::State::default(),
        mem: memguard::State::new(),
        crash: None,
        held: std::collections::HashSet::new(),
        safe: None,
        docs: DocsScan::default(),
        images: ImageStore::default(),
    };
    if let Some(path) = aliases::default_path() {
        match aliases::load(&path) {
            Ok((a, errs)) => {
                app.aliases = Arc::new(a);
                if !errs.is_empty() {
                    log::warn!("config", "aliases.toml has errors:\n{}", errs.join("\n"));
                    let toast = app.toasts.push("aliases.toml has errors", errs.join("\n"), true);
                    app.later.push(toast);
                }
            }
            Err(e) => log::warn!("config", "{}: {e}", path.display()),
        }
    }
    app.sidebar = sidebar::Sidebar::new(sidebar::Prefs::from_value(&app.store.sidebar));
    app.res.prefs = resources::Prefs::from_value(&app.store.resources);
    if let Some(path) = statusline::default_path() {
        match statusline::Config::load(&path) {
            Ok((c, errs)) => {
                app.statusline = c;
                if !errs.is_empty() {
                    log::warn!("config", "statusline.toml has errors:\n{}", errs.join("\n"));
                    let toast = app.toasts.push("statusline.toml has errors", errs.join("\n"), true);
                    app.later.push(toast);
                }
            }
            Err(e) => log::warn!("config", "{}: {e}", path.display()),
        }
    }
    if let Some(path) = termcode_chat::settings::default_path() {
        match termcode_chat::settings::Settings::load(&path) {
            Ok((c, errs)) => {
                app.sounds = c.sounds.clone();
                if let Some(z) = c.zoom {
                    app.zoom = z as f32 / 100.0;
                    app.zoom_custom = true;
                }
                app.config = c;
                if !errs.is_empty() {
                    log::warn!("config", "config.toml has errors:\n{}", errs.join("\n"));
                    let toast = app.toasts.push("config.toml has errors", errs.join("\n"), true);
                    app.later.push(toast);
                }
                // Asked here, before the first frame, so "Match system" doesn't start in the wrong theme.
                if app.config.theme == Appearance::System {
                    app.system_mode = theme::system_mode().unwrap_or_default();
                }
                // Before the tabs start: a program asking for the background (OSC 11) gets this theme's.
                app.apply_theme();
            }
            Err(e) => log::warn!("config", "{}: {e}", path.display()),
        }
    }
    app.sync_awake();
    // `throbac <folder>`: that folder's workspace is shown (reopened or made).
    if let Some(dir) = folder_arg()
        && app.store.open_folder(&dir).is_none()
    {
        log::warn!("workspace", "{} is not a folder", dir.display());
        let toast =
            app.toasts.push("Not a folder", format!("{} is not a folder; your saved workspaces are open instead.", dir.display()), true);
        app.later.push(toast);
    }
    // Did the last run close unexpectedly? Asked before any tab starts (crash.rs).
    app.crash = memguard::config_dir()
        .and_then(|d| crash::begin(&d, app.mem.started))
        .map(|(unclean, leftovers)| crash::Prompt { unclean, leftovers });
    if let Some(c) = &app.crash {
        let u = &c.unclean;
        let run = u.marker.as_ref().map_or(String::new(), |m| format!(" (pid {}, throbac {})", m.pid, m.version));
        let why = if u.rebooted { "the PC restarted" } else { "it crashed or was killed" };
        log::warn!(
            "crash",
            "the last run{run} closed unexpectedly: {why}{}; {} of its processes still run",
            u.panic.as_ref().map_or(String::new(), |p| format!("; it stopped on: {p}")),
            c.leftovers.len()
        );
    }
    // Restore every open workspace; with none open, start one on the current folder.
    let mut open: Vec<u64> = app.store.workspaces.iter().filter(|w| w.state == workspace::State::Open).map(|w| w.id).collect();
    if open.is_empty() {
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
        // Windows: a double-clicked throbac.exe starts in the folder it was unzipped to; the
        // first workspace goes on the home folder instead. (Started from a terminal elsewhere,
        // that folder is kept.)
        #[cfg(windows)]
        let cwd = match (std::env::current_exe(), termcode_core::platform::home()) {
            (Ok(exe), Some(home)) if exe.parent() == Some(cwd.as_path()) => home,
            _ => cwd,
        };
        open.push(app.store.create(&cwd, None));
    }
    let shown = app.store.current.filter(|c| open.contains(c)).or(open.first().copied()).or(app.store.current);
    for ws in open {
        app.start_all(ws);
    }
    app.store.current = shown;
    app.show();
    if app.tabs.is_empty() && app.crash.is_none() {
        log::error!("tabs", "could not start any tab; quitting");
        crash::clean_exit();
        std::process::exit(1);
    }
    // A first run: the welcome tour (until it's closed with "Don't show this again"). Updated
    // since the last run: a notification offering What's new.
    let seen = app.store.seen_version.replace(whatsnew::VERSION.to_owned());
    app.store.tour_pending |= fresh;
    if app.store.tour_pending {
        app.whatsnew = Some(whatsnew::WhatsNew::welcome());
        let shown = spot_prepare(&mut app, "workspace-panel");
        app.later.push(shown);
    }
    if !fresh && seen.as_deref() != Some(whatsnew::VERSION) && whatsnew::WhatsNew::since(seen.as_deref().unwrap_or("")).is_some() {
        app.update_from = seen.clone();
        let body = format!("See what changed{}.", seen.as_deref().map_or(String::new(), |s| format!(" since {s}")));
        app.toasts.set(
            "whatsnew",
            format!("throbac {} is here", whatsnew::VERSION),
            body,
            false,
            None,
            Some(("What's new".into(), Message::WhatsNewOpen)),
        );
    }
    app.save();
    log::info!(
        "app",
        "started: {} tabs running in {} open workspaces",
        app.tabs.len(),
        app.store.workspaces.iter().filter(|w| w.state == workspace::State::Open).count()
    );
    let warn = match warning {
        Some(w) => {
            log::error!("workspace", "workspaces could not be loaded: {w}");
            app.toasts.push("Workspaces could not be loaded", w, true)
        }
        None => Task::none(),
    };
    let chat = Task::stream(chat_rx.map(|(id, out)| Message::ChatOut(id, out)));
    let chat = Task::batch([chat, Task::stream(voice_rx.map(Message::Voice))]);
    let unnamed_tabs: Vec<(u64, String, PathBuf)> = app
        .store
        .workspaces
        .iter()
        .flat_map(|w| &w.tabs)
        .filter_map(|t| match &t.kind {
            Kind::Claude(c) if unnamed(&t.title) => Some((t.id, c.session_id.clone(), t.cwd.clone())),
            _ => None,
        })
        .collect();
    let check = app.check_updates();
    // The image store's clean-up, a minute in (off the UI thread; images.rs).
    let sweep = toast::after(std::time::Duration::from_secs(60), Message::ImagesSweep);
    // The MCP note, two minutes in (not over the first-run guide or the voice engine's start).
    let nudge = if app.config.mcp_nudge { toast::after(std::time::Duration::from_secs(120), Message::McpNudge) } else { Task::none() };
    (
        app,
        Task::batch([
            sweep,
            nudge,
            iced::system::theme().map(Message::SystemTheme),
            Task::stream(rx.map(|(id, n)| Message::Notice(id, n))),
            chat,
            warn,
            check,
            name_tabs(&unnamed_tabs),
        ]),
    )
}

/// `gitinfo::info` for a folder, off the UI thread (it runs git and can take seconds).
fn repo_task(cwd: PathBuf, menu: bool) -> Task<Message> {
    let (tx, rx) = iced::futures::channel::oneshot::channel();
    let dir = cwd.clone();
    std::thread::spawn(move || drop(tx.send(gitinfo::info(&dir, 10))));
    Task::perform(rx, move |info| Message::Repo(cwd.clone(), info.ok().flatten().map(Box::new), menu))
}

/// What Esc / × does to the annotator: with the discard confirm open it cancels that (the
/// viewer stays), unsaved marks ask first, anything else closes at once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AnnotClose {
    CancelConfirm,
    Ask,
    Close,
}

fn annot_close(asking: bool, unsaved: bool) -> AnnotClose {
    if asking {
        AnnotClose::CancelConfirm
    } else if unsaved {
        AnnotClose::Ask
    } else {
        AnnotClose::Close
    }
}

fn close_annotator(app: &mut App) {
    match annot_close(app.confirm == Some(Confirm::DiscardMarks), app.annot.as_ref().is_some_and(|a| a.unsaved())) {
        AnnotClose::CancelConfirm => app.confirm = None,
        AnnotClose::Ask => app.confirm = Some(Confirm::DiscardMarks),
        AnnotClose::Close => drop_annotator(app),
    }
}

/// Closes the annotator, and its "discard these marks?" question with it.
fn drop_annotator(app: &mut App) {
    app.annot = None;
    if app.confirm == Some(Confirm::DiscardMarks) {
        app.confirm = None;
    }
}

/// `update`, then focus the chat input when a chat tab comes on screen.
fn update_and_focus(app: &mut App, message: Message) -> Task<Message> {
    let before = app.shown;
    // A dialog, menu or panel closing, or Esc (which also leaves a sidebar field or the markdown
    // editor), gives the keys back to the shown terminal.
    let layer = app.layer_open();
    let esc = matches!(message, Message::Cancel | Message::Escape);
    let task = update(app, message);
    // The find bar belongs to its tab: another tab shown (or its tab gone) closes it.
    if app.find.as_ref().is_some_and(|f| Some(f.tab) != app.shown || !app.tabs.iter().any(|t| t.id == f.tab)) {
        find::close(app);
    }
    if app.keep_unread.is_some_and(|k| Some(k) != app.shown) {
        app.keep_unread = None;
    }
    app.read_shown();
    let task = Task::batch([task, want_thumbs(app), want_docs(app)]);
    let task = if app.later.is_empty() { task } else { Task::batch(std::iter::once(task).chain(std::mem::take(&mut app.later))) };
    let term = app.shown.is_some_and(|id| app.tabs.iter().any(|t| t.id == id && matches!(t.body, Body::Term(_))));
    let to_term = || iced::widget::operation::focus(terminal::TERM_ID);
    if app.shown == before {
        return if term && (esc || layer && !app.layer_open()) { Task::batch([task, to_term()]) } else { task };
    }
    let task = Task::batch([task, app.refresh_here()]);
    if let Some(id) = app.shown {
        app.calm(|a| a.opened(id));
    }
    if term {
        return Task::batch([task, to_term()]);
    }
    // A chat tab came on screen: its card (shown again: the key guard restarts) or else its input
    // takes focus.
    let Some(s) = app.shown.and_then(|id| app.chat_mut(id)) else { return task };
    let target = match &mut s.card {
        Some(c) if c.writing == Some(card::Write::Other) => {
            c.since = std::time::Instant::now();
            card::OTHER_ID
        }
        Some(c) if s.input.text().trim().is_empty() && c.writing.is_none() => {
            c.since = std::time::Instant::now();
            card::FOCUS_ID
        }
        Some(c) => {
            c.since = std::time::Instant::now();
            chat::INPUT_ID
        }
        None => chat::INPUT_ID,
    };
    Task::batch([task, iced::widget::operation::focus(target)])
}

fn update(app: &mut App, message: Message) -> Task<Message> {
    match message {
        // The "closed unexpectedly" prompt must be answered: Enter is its Safe mode, Esc nothing,
        // and no tab resumes and no split shell starts under it (its scrim takes only the mouse).
        Message::Enter if app.crash.is_some() => return crash::answer(app, crash::Choice::Safe),
        Message::Escape
        | Message::Cancel
        | Message::CardKey(_)
        | Message::Resume(_)
        | Message::SplitToggle
        | Message::Split(_)
        | Message::NewTab
        | Message::NewTabMenu
        | Message::CloseActive
        | Message::PaletteOpen
        | Message::OpenPicker
            if app.crash.is_some() => {}
        // The swap lets Ctx borrow the app while the sidebar is mutated.
        Message::Sidebar(m) => {
            let mut sb = std::mem::replace(&mut app.sidebar, sidebar::Sidebar::new(sidebar::Prefs::default()));
            let effect = side_ctx(app, |ctx| sb.update(m, ctx));
            app.sidebar = sb;
            return side_effect(app, effect);
        }
        Message::Md(m) => {
            let Some(p) = app.md.as_mut() else { return Task::none() };
            let e = p.update(m);
            return panels_effect(app, e, true);
        }
        Message::Peek(m) => {
            let Some(p) = app.peek.as_mut() else { return Task::none() };
            let e = p.update(m);
            return panels_effect(app, e, false);
        }
        Message::OpenSettings(v) => {
            app.palette = None;
            app.settings = Some(settings::Settings::new(v, settings::Paths::default_paths()));
            app.images.cleanup = settings::Cleanup::Idle;
            let stats = off_thread(|| Some(Message::ImagesStats(images::stats(&images::dir()))));
            // Ask Claude Code once whether it has throbac's MCP server (Claude tabs page).
            let stats = if app.mcp_added.is_none() && !app.mcp_busy {
                app.mcp_busy = true;
                Task::batch([stats, off_thread(|| Some(Message::McpChecked(mcp::added())))])
            } else {
                stats
            };
            if v == settings::View::Aliases {
                return Task::batch([stats, iced::widget::operation::focus(settings::TRY_ID)]);
            }
            return stats;
        }
        Message::LogCopied(text) => {
            if text.is_empty() {
                return app.toasts.push("The log is empty", "Nothing has been logged yet.", false);
            }
            let n = text.lines().count();
            return Task::batch([
                iced::clipboard::write(text),
                app.toasts.push("Log copied", format!("Its last {n} lines. Paste them into a message."), false),
            ]);
        }
        Message::ImagesStats(st) => app.images.stats = Some(st),
        Message::ImagesSweep => {
            if app.images.busy {
                return Task::none();
            }
            app.images.busy = true;
            let live = images_in_use(app);
            return off_thread(move || Some(Message::ImagesCleaned(images::clean(&live), false)));
        }
        Message::ImagesCounted(r) => {
            app.images.busy = false;
            app.images.cleanup = settings::Cleanup::Idle;
            match r {
                Ok((0, _)) => {
                    return app.toasts.push(
                        "Nothing to clean up",
                        format!("No unused image is older than {} days.", images::KEEP_DAYS),
                        false,
                    );
                }
                Ok((count, bytes)) => app.images.cleanup = settings::Cleanup::Ask { count, bytes },
                Err(e) => {
                    log::warn!("images", "couldn't check the image store: {e}");
                    return app.toasts.push("Couldn't check the image store", format!("{e}. Nothing was removed."), true);
                }
            }
        }
        Message::ImagesCleaned(r, by_hand) => {
            app.images.busy = false;
            app.images.cleanup = settings::Cleanup::Idle;
            let stats = off_thread(|| Some(Message::ImagesStats(images::stats(&images::dir()))));
            let how = if by_hand { "Clean up now" } else { "at start" };
            let toast = match r {
                Ok((n, bytes)) => {
                    log::info!("images", "image store clean-up ({how}): removed {n} unused images, {}", images::size_words(bytes));
                    if !by_hand {
                        return stats;
                    }
                    app.toasts.push(
                        format!("Removed {n} unused image{}", if n == 1 { "" } else { "s" }),
                        format!("{} freed.", images::size_words(bytes)),
                        false,
                    )
                }
                Err(e) => {
                    log::warn!("images", "image store clean-up ({how}) stopped, nothing removed: {e}");
                    if !by_hand {
                        return stats;
                    }
                    app.toasts.push("Couldn't clean up the image store", format!("{e}. Nothing was removed."), true)
                }
            };
            return Task::batch([stats, toast]);
        }
        Message::Settings(m) => {
            let Some(mut page) = app.settings.take() else { return Task::none() };
            let effect = settings_ctx(app, |ctx| page.update(m, ctx));
            app.settings = Some(page);
            return settings_effect(app, effect);
        }
        Message::Relayout => {}
        Message::ProjectDocs(root, files) => {
            app.docs.scanning = false;
            if app.workspace().is_some_and(|w| w.root == root) {
                (app.docs.root, app.docs.files) = (root, files);
            }
        }
        // A pin's text, once its Chat tab has been laid out (still the shown tab).
        Message::PinFind(id, text) => {
            if app.shown == Some(id) && app.chat_mut(id).is_some_and(|s| s.doc.borrow().cols() > 0) && !find_pin(app, &text) {
                return app.toasts.push(
                    "The pinned text isn't in this tab now",
                    "It may have scrolled out of its history, or a resumed chat shows only its latest turns.",
                    false,
                );
            }
        }
        Message::MessageAct(item, act) => return message_act(app, item, act),
        Message::Steps(turn) => {
            steps_toggle(app, turn);
            app.save();
            // A failed step it opened at flashes: one redraw once that ends.
            return toast::after(chat::FLASH + std::time::Duration::from_millis(50), Message::Relayout);
        }
        // A right-click on a selection in the pop-up: copied (the menu would open under it).
        Message::SelectionMenu(text) if app.popup.is_some() => {
            return Task::batch([iced::clipboard::write(text), app.toasts.push("Copied", "", false)]);
        }
        Message::SelectionMenu(text) => {
            let entries = vec![
                menu::Entry::item("Copy", "Ctrl+Shift+C", Some(Message::CopyText(text.clone()))),
                menu::Entry::item("Pin selection", "", Some(Message::PinText(text.clone()))),
                menu::Entry::item("Paste as input", "", Some(Message::PasteInput(text))),
            ];
            app.overlay = Some(menu::Menu::at_pointer(entries));
        }
        Message::CopyText(text) => return iced::clipboard::write(text),
        Message::PinText(text) => {
            use termcode_chat::sidebar::{self, Pin};
            let text = text.trim().to_owned();
            let Some((id, origin)) = app.shown.and_then(|id| Some((id, pin_origin(app, id)?))) else { return Task::none() };
            if text.is_empty() {
                return Task::none();
            }
            let pin = Pin { text, tab: app.title(id), origin, time: sidebar::now(), ..Pin::default() };
            let added = sidebar::add_pin(&mut app.store.pins, pin);
            app.save();
            return app.toasts.push(if added { "Pinned" } else { "Already pinned" }, "", false);
        }
        // Into the shown tab's input: the chat's box at the caret, or the terminal as a paste.
        // From the pop-up's terminal (a paste of lines before its Claude turned on bracketed
        // paste): its Claude's, as typed; never the chat's under it.
        Message::PasteInput(text) if app.popup.is_some() => {
            if let Some(pp) = &app.popup {
                pp.term.paste(&text);
            }
        }
        Message::PasteInput(text) => {
            let Some(id) = app.shown else { return Task::none() };
            if let Some(s) = app.chat_mut(id) {
                s.edit(iced::widget::text_editor::Action::Edit(iced::widget::text_editor::Edit::Paste(Arc::new(text))));
                return iced::widget::operation::focus(chat::INPUT_ID);
            }
            let Some(term) = app.tabs.iter().find(|t| t.id == id).and_then(Tab::term) else { return Task::none() };
            if terminal::runs_lines(term, &text) {
                app.paste_ask = Some((id, text));
                app.confirm = Some(Confirm::Paste);
                return Task::none();
            }
            term.paste(&text);
            return iced::widget::operation::focus(terminal::TERM_ID);
        }
        Message::OpenLink(link) => {
            // Relative paths are the shown tab's (a shell's live folder when known).
            let cwd = app
                .here
                .as_ref()
                .filter(|h| Some(h.tab) == app.shown)
                .map(|h| h.cwd.clone())
                .or_else(|| app.row().iter().find(|t| Some(t.id) == app.shown).map(|t| t.cwd.clone()))
                .unwrap_or_default();
            let a = termcode_chat::open::action(&link, &cwd);
            return open_action(app, a);
        }
        Message::Tick => {
            if app.restart_wait && app.busy_tabs().is_empty() {
                app.restart_wait = false;
                app.toasts.remove("restart");
                return app.restart_now();
            }
            if app.quit_wait && app.busy_tabs().is_empty() {
                app.quit_wait = false;
                return app.quit_now();
            }
            app.read_native_status();
            voice::tick(app);
            app.sleep_idle();
            app.sync_awake();
            let memory = app.check_memory();
            let heard = app.read_hooks();
            if app.sidebar.open {
                app.probe_usage(false);
                app.read_plan_display();
            }
            let heard = Task::batch([heard, app.auto_continue(), claude_update::tick(app), crash::tick(app), control::tick(app)]);
            app.upd_wait = app.upd_wait.saturating_sub(1);
            let check = if app.upd_wait == 0 { app.check_updates() } else { Task::none() };
            return Task::batch([app.refresh_here(), check, heard, memory]);
        }
        Message::AlertTick(generation) => {
            let Some(a) = app.alert.as_mut().filter(|_| generation == app.alert_gen) else { return Task::none() };
            let now = std::time::Instant::now();
            match a.tick(now) {
                None => app.alert = None,
                Some(play) => {
                    let wait = a.next().saturating_duration_since(now);
                    let tab = a.tab;
                    if play {
                        alert::sound(&app.alerts_for(tab).audible(), app.config.sound_file.as_deref());
                    }
                    return toast::after(wait, Message::AlertTick(generation));
                }
            }
        }
        Message::UserInput => {
            if let Some(id) = app.shown {
                app.cc.activity(id);
                app.calm(|a| a.input(id, std::time::Instant::now()));
                // A key or click in a Native tab waiting on the user: that's the answer (or the
                // user is on it); its title says from here whether Claude works on.
                if app.popup.is_none() {
                    app.native_needs.remove(&id);
                }
            }
        }
        Message::Repo(cwd, info, menu) => {
            if menu {
                app.overlay = Some(menu::Menu::at_pointer(branch_menu(&cwd, info.as_deref())));
            }
            app.repos.insert(cwd, info.map(|i| *i));
        }
        Message::BranchMenu(cwd) => return repo_task(cwd, true),
        Message::Copy(sha, subject) => {
            app.overlay = None;
            return Task::batch([iced::clipboard::write(sha.clone()), app.toasts.push(format!("Copied {sha}"), subject, false)]);
        }
        // The pop-up's Claude: repaint; when it exits, the pop-up closes.
        Message::Notice(id, notice) if id >= POPUP_IDS => {
            let Some(pp) = app.popup.as_ref().filter(|pp| pp.id == id) else { return Task::none() };
            match notice {
                Notice::Wakeup => pp.flags.queued.store(false, Ordering::Release),
                Notice::Title(_) => {}
                Notice::Exit => {
                    let status = pp.term.exit_status();
                    let cmd = pp.cmd.clone();
                    app.popup = None;
                    let refocus = refocus_chat(app);
                    if let Some(st) = status.filter(|st| !st.success()) {
                        log::warn!("tabs", "the pop-up's Claude ({cmd}) closed: {st}");
                        return Task::batch([refocus, app.toasts.push(format!("Claude closed ({cmd})"), st.to_string(), true)]);
                    }
                    return refocus;
                }
            }
        }
        // A split's shell: repaint; when it exits (`exit`), the split closes.
        Message::Notice(id, notice) if id >= SPLIT_IDS => {
            let tab = id - SPLIT_IDS;
            match notice {
                Notice::Wakeup => {
                    if let Some(sp) = app.splits.get(&tab) {
                        sp.flags.queued.store(false, Ordering::Release);
                    }
                }
                Notice::Title(_) => {}
                Notice::Exit => return update(app, Message::SplitClose(tab)),
            }
        }
        Message::Notice(id, notice) => {
            match notice {
                Notice::Wakeup => {
                    let Some(tab) = app.tabs.iter().find(|t| t.id == id) else { return Task::none() };
                    tab.flags.queued.store(false, Ordering::Release);
                    if let Some(t) = &app.timing {
                        t.woke.set(true);
                    }
                }
                Notice::Title(title) => {
                    // A Native Claude's title changing (its spinner turning) is a sign of life.
                    if app.title_of(id) != title {
                        app.cc.activity(id);
                    }
                    // Kept in memory; saved with the next structural change. A shell's folder
                    // follows it (bash sets the title at each prompt).
                    let live =
                        app.tabs.iter().find(|t| t.id == id).and_then(Tab::term).and_then(Terminal::pid).and_then(workspace::proc_cwd);
                    if let Some(t) = app.store.workspaces.iter_mut().flat_map(|w| w.tabs.iter_mut()).find(|t| t.id == id) {
                        t.title = title;
                        if let (Kind::Shell, Some(cwd)) = (&t.kind, live) {
                            t.cwd = cwd;
                        }
                    }
                }
                // Ignored for tabs we stopped ourselves: they stay as "stopped". Only a terminal
                // ends this way: a Chat-view tab's Claude says so on its own (ChatOut's Exited).
                Notice::Exit if app.tabs.iter().any(|t| t.id == id && matches!(t.body, Body::Term(_))) => {
                    let status = app.tabs.iter().find(|t| t.id == id).and_then(Tab::term).and_then(Terminal::exit_status);
                    log::info!("tabs", "tab {id} exited: {}", status.as_ref().map_or("its terminal closed".to_owned(), |s| s.to_string()));
                    // A shell's clean exit closes its tab; a Claude tab stays, stopped (Enter resumes
                    // its session); an error (or a process that outlived its PTY) keeps it stopped.
                    let claude = app.store.workspaces.iter().flat_map(|w| &w.tabs).any(|t| t.id == id && matches!(t.kind, Kind::Claude(_)));
                    let clean = status.as_ref().is_some_and(|s| s.success());
                    if clean && !claude {
                        return app.close(id);
                    }
                    app.stop(|t| t == id);
                    if clean {
                        return app.toasts.push(
                            format!("Claude ended in {}", app.title(id)),
                            "• The tab stays open\n• Press Enter in it to resume the session",
                            false,
                        );
                    }
                    let why = status.map_or("It closed its terminal".to_owned(), |s| s.to_string());
                    return app.toasts.push(
                        format!("{} stopped", app.title(id)),
                        format!("{why}. Press Enter in the tab to restart."),
                        true,
                    );
                }
                Notice::Exit => {}
            }
        }
        Message::ChatEdit(id, action) => {
            // Typing while it dictates stops the dictation; the input stays as it is.
            if action.is_edit() {
                voice::edited(app, id, "typing in the input");
            }
            let (aliases, terminal) = (app.aliases.clone(), terminal_commands(app, id));
            if let Some(s) = app.chat_mut(id) {
                s.edit(action);
                s.refresh_menu(&aliases, &terminal);
            }
        }
        Message::InputMenu(id, act) => {
            // Enter on a command that's already typed in full sends it.
            if matches!(act, chat::MenuAct::Pick) && app.chat_mut(id).is_some_and(|s| s.menu_exact()) {
                if let Some(s) = app.chat_mut(id) {
                    s.menu = None;
                }
                return update(app, Message::ChatSend(id));
            }
            if app.chat_mut(id).is_some_and(|s| s.menu_act(act)) {
                // A picked command or file: the menu may open again for what's at the caret now.
                let (aliases, terminal) = (app.aliases.clone(), terminal_commands(app, id));
                if let Some(s) = app.chat_mut(id) {
                    s.refresh_menu(&aliases, &terminal);
                }
                return iced::widget::operation::focus(chat::INPUT_ID);
            }
        }
        Message::Ghost(id) => {
            if let Some(s) = app.chat_mut(id) {
                s.accept_ghost();
            }
        }
        Message::FilesIndexed(id, ix) => {
            let (aliases, terminal) = (app.aliases.clone(), terminal_commands(app, id));
            if let Some(s) = app.chat_mut(id) {
                s.files = Some(ix);
                s.refresh_menu(&aliases, &terminal);
            }
        }
        Message::ResumeMenu => return update(app, Message::SessionsOpen(sessions::Mode::Single)),
        Message::SessionsOpen(mode) => {
            app.overlay = None;
            app.palette = None;
            app.new_ws = None;
            // "This folder": the shown tab's (a shell's live folder when known), else the workspace's.
            let here = app
                .here
                .as_ref()
                .filter(|h| Some(h.tab) == app.shown)
                .map(|h| h.cwd.clone())
                .or_else(|| app.workspace().map(|w| w.root.clone()));
            let (p, e) = sessions::Picker::new(mode, here);
            app.sessions = Some(p);
            return sessions_effect(app, e);
        }
        Message::FolderTab(claude) => {
            app.overlay = None;
            app.palette = None;
            app.folder_claude = claude;
            let (p, e) = sessions::Picker::folders(app.store.workspaces.iter().map(|w| w.root.clone()).collect());
            app.sessions = Some(p);
            return sessions_effect(app, e);
        }
        Message::Sessions(msg) => {
            let Some(p) = app.sessions.as_mut() else { return Task::none() };
            let e = p.update(msg);
            return sessions_effect(app, e);
        }
        Message::ResumeSession(sid, title, cwd) => return app.resume_session(sid, title, cwd),
        Message::PasteImage(id) => {
            return off_thread(move || match images::from_clipboard() {
                Ok(Some(bytes)) => Some(Message::ImageReady(id, images::take(bytes, "pasted"))),
                Ok(None) => None,
                Err(e) => Some(Message::ImageReady(id, Err(e))),
            });
        }
        // On the sidebar: into Assets (the panel comes up). Elsewhere, onto the shown chat: an
        // image becomes a chip, any other file an "@path" at the caret.
        Message::FileDropped(path) => {
            app.files_hovering = false;
            let Some(id) = app.shown else { return Task::none() };
            // Where it landed, asked of the system (the event has no position); when it can't
            // say, the Assets panel on screen takes it.
            let scale = app.os_scale * app.zoom;
            let at = droppos::pointer().map(|(x, y)| iced::Point::new(x / scale, y / scale));
            let on_side = match at {
                Some(p) => app.sidebar.open && p.x >= app.win().width - app.sidebar.width - sidebar::HANDLE_W - 1.0,
                None => app.assets_shown(),
            };
            if on_side {
                if !app.assets_shown() {
                    let ctx_task = update(app, Message::Sidebar(sidebar::Msg::Show(sidebar::Panel::Assets)));
                    app.later.push(ctx_task);
                }
                if path.is_dir() {
                    return app.toasts.push("Folders can't be added", "Drop the files themselves.", false);
                }
                let dir = assets_dir(app);
                return off_thread(move || {
                    let r = termcode_chat::assets::import(&path, &dir).map_err(|e| format!("{}: {e}", path.display()));
                    Some(Message::AssetImported(id, r))
                });
            }
            // A copy saved from the annotator: it opens again with its marks.
            if annotate::is_marks_file(&path) {
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                return update(app, Message::AnnotateOpen(Some(path), None, name, Some(id)));
            }
            return attach_file(app, id, path);
        }
        Message::AssetImported(id, r) => match r {
            Ok(mut a) => {
                a.extra.insert("from".into(), "dropped".into());
                app.sidebar.show_list(sidebar::AssetTab::of(a.kind));
                push_assets(app, id, vec![a]);
            }
            Err(e) => {
                log::warn!("assets", "couldn't add a file: {e}");
                return app.toasts.push("Couldn't add the file", e, true);
            }
        },
        Message::PasteKey if app.assets_shown() => {
            let Some(id) = app.shown else { return Task::none() };
            // The Links list takes a link; the others an image.
            if app.sidebar.list() == sidebar::AssetTab::Links {
                return iced::clipboard::read().map(move |t| Message::AssetLinks(id, t));
            }
            return off_thread(move || {
                let r = match images::from_clipboard() {
                    Ok(Some(bytes)) => images::take(bytes, "pasted"),
                    Ok(None) => Err("The clipboard has no image.".to_owned()),
                    Err(e) => Err(e),
                };
                Some(Message::AssetImage(id, r))
            });
        }
        Message::PasteKey => {}
        Message::AssetImage(id, r) => match r {
            Ok(img) => push_assets(app, id, vec![termcode_chat::sidebar::Asset::image(img.id, "Pasted image".into(), img.from)]),
            Err(e) => return app.toasts.push("Nothing to add", e, false),
        },
        Message::TabTitles(found) => {
            for (id, name) in found {
                if let Some(t) = app.store.workspaces.iter_mut().flat_map(|w| w.tabs.iter_mut()).find(|t| t.id == id)
                    && unnamed(&t.title)
                {
                    t.title = name;
                }
            }
            app.save();
        }
        Message::MadeFiles(id, paths) => {
            let cwd = app.store.workspaces.iter().flat_map(|w| &w.tabs).find(|t| t.id == id).map(|t| t.cwd.clone()).unwrap_or_default();
            add_assets(app, id, paths.into_iter().map(|p| (p, "made by Claude")).collect(), &cwd);
        }
        Message::ImageReady(id, r) => match (r, app.chat_mut(id)) {
            (Ok(img), Some(s)) => s.images.push(img),
            (Ok(_), None) => {}
            (Err(e), _) => {
                log::warn!("images", "couldn't attach an image: {e}");
                return app.toasts.push("Couldn't attach the image", e, true);
            }
        },
        Message::ImageRemove(id, n) => {
            if let Some(s) = app.chat_mut(id)
                && n < s.images.len()
            {
                s.images.remove(n);
            }
        }
        Message::TaskStop(id, task) => {
            // Claude answers with the task's end (task_notification), which takes it off the strip.
            if let Some(s) = app.chat_mut(id)
                && let Err(e) = s.chat.stop_task(&task)
            {
                log::warn!("claude", "couldn't stop a task: {e}");
                return app.toasts.push("Couldn't stop the task", e.to_string(), true);
            }
        }
        Message::TaskShow(id, tool) => {
            use termcode_core::conversation::Item;
            let Some(s) = app.chat_mut(id) else { return Task::none() };
            let Some(item) = s.chat.conv.items.iter().position(|i| matches!(i, Item::Tool(t) if t.id == tool)) else { return Task::none() };
            let turn = s.doc.borrow().turn_of(item);
            match turn {
                // A step: its turn in the Steps tab, scrolled to it (it flashes).
                Some(turn) => {
                    s.show_steps(turn);
                    if let Some(v) = &s.steps {
                        v.pane.jump.set(Some(item));
                    }
                    app.sidebar.show_steps();
                }
                None => s.pane.jump.set(Some(item)),
            }
        }
        Message::Thumbs(done) => {
            for (id, t, info) in Arc::unwrap_or_clone(done) {
                if let Some((w, h, px)) = t {
                    app.thumbs.insert(id.clone(), iced::widget::image::Handle::from_rgba(w, h, px));
                }
                app.asset_info.insert(id, info);
            }
        }
        Message::FilesHover(on) => app.files_hovering = on,
        Message::AssetLinks(id, text) => {
            use termcode_chat::sidebar::Asset;
            let found: Vec<Asset> = text
                .iter()
                .flat_map(|t| termcode_chat::links::find(t))
                .filter(|f| f.kind == termcode_chat::LinkKind::Url)
                .map(|f| Asset::link(f.target, "added"))
                .collect();
            if found.is_empty() {
                return app.toasts.push("Nothing to add", "The clipboard has no link (http or https).", false);
            }
            push_assets(app, id, found);
        }
        Message::PaletteOpen => {
            app.overlay = None;
            app.palette = Some((String::new(), 0));
            return iced::widget::operation::focus(PALETTE_ID);
        }
        Message::PaletteQuery(q) => app.palette = Some((q, 0)),
        Message::PaletteStep(d) => {
            let n = app.palette.as_ref().map_or(0, |(q, _)| picker::palette(&palette_entries(app).0, q).len());
            if let Some((_, cur)) = app.palette.as_mut()
                && n > 0
            {
                *cur = (*cur as isize + d).rem_euclid(n as isize) as usize;
            }
        }
        Message::PaletteRun(row) => {
            let Some((q, cur)) = app.palette.take() else { return Task::none() };
            let (entries, mut messages) = palette_entries(app);
            let Some(&(i, _)) = picker::palette(&entries, &q).get(row.unwrap_or(cur)) else { return refocus_input(app) };
            // Back to the chat input first; a command that focuses something else (the picker,
            // a dialog) comes after and wins.
            return Task::batch([refocus_input(app), update(app, messages.swap_remove(i))]);
        }
        Message::ChatRecall(id, back) => {
            if let Some(s) = app.chat_mut(id) {
                s.recall(back);
            }
        }
        Message::ChatUndo(id) => {
            if let Some(s) = app.chat_mut(id) {
                s.undo();
            }
        }
        Message::ChatRedo(id) => {
            if let Some(s) = app.chat_mut(id) {
                s.redo();
            }
        }
        Message::ChatSend(id) => {
            // Sent while it dictates: what's in the input goes; the rest of the dictation doesn't.
            voice::edited(app, id, "the prompt was sent");
            // Mid-rewind the old process's input is closed, or the cut is still to come: the
            // draft waits.
            if app.rewind_runs.contains_key(&id) {
                return app.toasts.push("Rewinding this tab", "Send once it's done; your draft stays in the input.", false);
            }
            // Restarting (a view change, a new Claude Code): the old process's input is closed.
            if app.switching.contains(&id) {
                return app.toasts.push("This tab is restarting", "Send in a moment; your draft stays in the input.", false);
            }
            let Some(s) = app.chat_mut(id) else { return Task::none() };
            // `/btw <question>` goes to the sidebar's Side quest, not to Claude.
            let draft = s.input.text();
            if !s.writing()
                && let Some(rest) = draft.trim_start().strip_prefix("/btw")
                && (rest.is_empty() || rest.starts_with(char::is_whitespace))
            {
                let q = rest.trim().to_owned();
                s.take_input();
                return update(app, Message::Sidebar(sidebar::Msg::AskFromInput(q)));
            }
            // Typing for the card (a deny message, an Other answer, plan feedback).
            if s.writing() {
                s.pane.top.set(None);
                if let Err(e) = s.send_writing() {
                    log::warn!("claude", "could not answer Claude: {e}");
                    return app.toasts.push("Could not answer Claude", e.to_string(), true);
                }
                // On to the next question: the card takes focus again.
                if s.card.as_ref().is_some_and(|c| c.writing.is_none()) {
                    return iced::widget::operation::focus(card::FOCUS_ID);
                }
                return Task::none();
            }
            // While a card waits for an answer, the main input doesn't send.
            if s.chat.conv.pending() {
                return app.toasts.push("Answer Claude's question first", "The card above the input is waiting.", false);
            }
            // throbac's own commands.
            match draft.trim() {
                "/tc native" => {
                    s.take_input();
                    return app.set_view(id, workspace::View::Native);
                }
                "/tc chat" => {
                    s.take_input();
                    return Task::none();
                }
                "/tc update" => {
                    s.take_input();
                    // This tab is in the Chat view, so its handshake is checked again now.
                    app.guard = termcode_chat::guard::State::default();
                    let checked = app.guard_handshake(id);
                    if app.guard.chat_ok() {
                        return Task::batch([
                            checked,
                            app.toasts.push("Claude Code checked", "The Chat view works with this version.", false),
                        ]);
                    }
                    return checked;
                }
                _ => {}
            }
            // /rc (/remote-control) works only in Claude's screen: the Native view with it on.
            if let Some((name, args)) = screen::split(&draft)
                && (name == "rc" || name == "remote-control")
            {
                let name = (!args.is_empty()).then(|| args.to_owned());
                s.take_input();
                return app.remote_control(id, name);
            }
            // /rewind (interactive in Claude Code too): throbac's rewind list.
            if rewind::typed(&draft) {
                s.take_input();
                return open_rewind(app, id);
            }
            // /resume is one of Claude Code's interactive commands, which don't run in machine
            // mode: throbac's session picker does it instead ("/resume words" searches).
            if let Some(query) = resume_query(&draft) {
                let fresh = !s.chat.conv.items.iter().any(|i| matches!(i, termcode_core::conversation::Item::User { .. }));
                s.take_input();
                let open = update(app, Message::SessionsOpen(sessions::Mode::Single));
                app.resume_into = fresh.then_some(id);
                return if query.is_empty() {
                    open
                } else {
                    Task::batch([open, update(app, Message::Sessions(sessions::Msg::Search(query.to_owned())))])
                };
            }
            // Claude Code's screen-only commands: machine mode would send them to the model.
            // `/mcp reconnect all` and the like act on this session: machine mode runs them.
            if let Some((name, args)) = screen::split(&draft).filter(|(n, a)| a.is_empty() || !screen::SUMMARY_ONLY.contains(n)) {
                let terminal = terminal_commands(app, id);
                let aliases = app.aliases.clone();
                if let Some(s) = app.chat_mut(id)
                    && let Some(hit) = s.screen_cmd(name, &aliases, &terminal)
                {
                    let line = if args.is_empty() { format!("/{}", hit.name) } else { format!("/{} {args}", hit.name) };
                    s.take_input();
                    return app.screen_command(id, hit.kind, line);
                }
            }
            // An alias sends its lines; `/model` and `/effort` lines (typed or from an alias)
            // become control requests, since Claude's slash commands don't run in machine mode.
            let lines = match draft.trim().strip_prefix('/').map(|r| r.split_once(char::is_whitespace).unwrap_or((r, ""))) {
                Some((name, args)) if let Some(a) = app.aliases.iter().find(|a| a.name == name) => {
                    aliases::expand(a, &args.split_whitespace().collect::<Vec<_>>())
                }
                _ => vec![],
            };
            if let Err(e) = app.wake(id) {
                return app.toasts.push("Could not wake this tab", e, true);
            }
            let Some(s) = app.chat_mut(id) else { return Task::none() };
            s.active_at = std::time::Instant::now();
            // The chips go with the first prompt line, read now (each is at most 3.5 MB).
            let mut encoded = Vec::new();
            for (n, img) in s.images.iter().enumerate() {
                match images::base64(&img.path) {
                    Ok(b) => encoded.push((img.media_type, b)),
                    Err(e) => return app.toasts.push(format!("Image #{} can't be read", n + 1), e.to_string(), true),
                }
            }
            let text = match s.take_input() {
                Some(t) => t,
                None if !encoded.is_empty() => String::new(),
                None => return Task::none(),
            };
            let sent_images = std::mem::take(&mut s.images);
            s.pane.top.set(None);
            let lines = if lines.is_empty() { vec![text] } else { lines };
            // Sent while Claude works: it waits for Claude's current step (Send now skips that).
            let busy = s.chat.conv.status == Status::Working;
            let (mut model, mut effort) = (None, None);
            for line in &lines {
                let sent = if let Some(m) = line.strip_prefix("/model ").map(str::trim) {
                    model = Some(m.to_owned());
                    s.chat.set_model(m)
                } else if let Some(e) = line.strip_prefix("/effort ").map(str::trim) {
                    effort = Some(e.to_owned());
                    s.chat.set_effort(e)
                } else if !encoded.is_empty() {
                    let refs: Vec<(&str, &str)> = encoded.iter().map(|(m, b)| (*m, b.as_str())).collect();
                    let r = s.chat.prompt_images(line, &refs);
                    encoded.clear();
                    r
                } else {
                    s.chat.prompt(line)
                };
                if let Err(e) = sent {
                    return app.toasts.push("Could not send to Claude", e.to_string(), true);
                }
                // The rewind list's time for this message (its uuid is on the item just added).
                if let Some(termcode_core::conversation::Item::User { uuid: Some(u), .. }) = s.chat.conv.items.last()
                    && !s.sent_at.contains_key(u)
                {
                    s.sent_at.insert(u.clone(), termcode_chat::usage::now());
                    if busy {
                        s.chat.conv.waiting.push(u.clone());
                    }
                }
            }
            // A prompt queued while Claude works keeps the turn's first start.
            s.turn_start.get_or_insert_with(std::time::SystemTime::now);
            // "@" files the message names join the workspace's assets.
            let cwd = s.cwd.clone();
            let attached: Vec<(PathBuf, &'static str)> = lines
                .iter()
                .flat_map(|l| l.split_whitespace())
                .filter_map(|w| w.strip_prefix('@'))
                .map(|w| cwd.join(w.trim_end_matches([',', '.', ';', ':', ')', '!', '?'])))
                .filter(|p| p.is_file())
                .map(|p| (p, "attached"))
                .collect();
            add_assets(app, id, attached, &cwd);
            let images = sent_images
                .into_iter()
                .enumerate()
                .map(|(n, img)| termcode_chat::sidebar::Asset::image(img.id, format!("Image #{}", n + 1), img.from))
                .collect();
            push_assets(app, id, images);
            // Remembered for the tab's next start, as the picker does.
            if (model.is_some() || effort.is_some())
                && let Some(workspace::Tab { kind: Kind::Claude(c), .. }) =
                    app.store.workspaces.iter_mut().flat_map(|w| w.tabs.iter_mut()).find(|t| t.id == id)
            {
                if let Some(m) = model {
                    c.model = (m != "default").then_some(m);
                }
                if effort.is_some() {
                    c.effort = effort;
                }
                app.save();
            }
        }
        Message::SetView(id, view) => return app.set_view(id, view),
        Message::RemoteControl(id) => {
            app.overlay = None;
            return app.remote_control(id, None);
        }
        Message::NativeRun(id, line) => {
            app.toasts.remove(NATIVE_TOAST);
            let extras = workspace::Extras { remote_control: None, command: Some(line.clone()) };
            return match app.native_with(id, extras) {
                Some(task) => task,
                None => app.toasts.push(
                    format!("Couldn't run {line}"),
                    "The tab isn't in the Chat view now (or is changing view): type it in the Native view.",
                    false,
                ),
            };
        }
        Message::PopupClose => {
            app.popup = None; // dropping its Terminal ends its claude
            return refocus_chat(app);
        }
        // Keys that got past the pop-up's terminal (it lost focus) go back to it, never to the
        // tab under it (a card there must not be answered blind).
        Message::Enter | Message::CardKey(_) if app.popup.is_some() => return iced::widget::operation::focus(terminal::TERM_ID),
        Message::ToggleView => {
            let Some(id) = app.shown else { return Task::none() };
            let view = match app.row().iter().find(|t| t.id == id).map(|t| &t.kind) {
                Some(Kind::Claude(c)) if c.view == workspace::View::Chat => workspace::View::Native,
                Some(Kind::Claude(_)) => workspace::View::Chat,
                _ => return Task::none(),
            };
            return app.set_view(id, view);
        }
        Message::SwitchTimeout(id) => {
            if app.switching.contains(&id)
                && let Some(s) = app.chat_mut(id)
            {
                s.chat.kill();
            }
        }
        Message::Restart(id) => {
            if app.switching.contains(&id) {
                app.switching.retain(|&t| t != id);
                app.restart(id);
            }
        }
        Message::CycleMode(id) => {
            if let Err(e) = app.wake(id) {
                return app.toasts.push("Could not wake this tab", e, true);
            }
            let Some(s) = app.chat_mut(id) else { return Task::none() };
            let auto = chat::current_model(&s.chat).is_some_and(|i| s.chat.models[i].auto_mode);
            let next = chat::next_mode(s.chat.conv.permission_mode.as_deref().unwrap_or(""), auto);
            if let Err(e) = s.chat.set_mode(next) {
                return app.toasts.push("Could not change the mode", e.to_string(), true);
            }
            // The mode picked in a tab becomes the one new tabs start in.
            if let Some(m) = termcode_chat::settings::StartMode::from_key(next)
                && app.config.start_mode != m
            {
                app.config.start_mode = m;
                app.save_config();
            }
        }
        Message::OpenPicker => {
            if let Some(id) = app.shown.filter(|&id| app.chat_mut(id).is_some()) {
                return update(app, Message::Picker(id, chat::Pick::Open));
            }
        }
        Message::PickerPress => {
            if let Some(id) = app.shown
                && app.chat_mut(id).is_some_and(|s| s.picker.as_ref().is_some_and(|p| !p.hover))
            {
                app.picker_closed_at = Some(std::time::Instant::now());
                return update(app, Message::Picker(id, chat::Pick::Close));
            }
        }
        Message::Picker(id, pick) => {
            // The release of the press that just closed it (on the model chip) doesn't reopen it.
            if matches!(pick, chat::Pick::Open)
                && app.picker_closed_at.take().is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(400))
            {
                return Task::none();
            }
            if matches!(pick, chat::Pick::Apply)
                && let Err(e) = app.wake(id)
            {
                return app.toasts.push("Could not wake this tab", e, true);
            }
            let Some(s) = app.chat_mut(id) else { return Task::none() };
            // A waiting card keeps the popup slot (and the keys).
            if s.card.is_some() {
                return Task::none();
            }
            let open = matches!(pick, chat::Pick::Open);
            let done = matches!(pick, chat::Pick::Apply | chat::Pick::Close);
            match s.pick(pick) {
                Err(e) => return app.toasts.push("Could not change the model", e.to_string(), true),
                // Remembered for the tab's next start. shortcut: saved before Claude confirms;
                // a refusal only shows a toast. Save on the confirmation if that ever matters.
                Ok(Some((model, effort))) => {
                    if let Some(workspace::Tab { kind: Kind::Claude(c), .. }) =
                        app.store.workspaces.iter_mut().flat_map(|w| w.tabs.iter_mut()).find(|t| t.id == id)
                    {
                        c.model = (model != "default").then_some(model);
                        c.effort = effort;
                    }
                    app.save();
                }
                Ok(None) => {}
            }
            // Open: keys go to the picker (no widget focused); done: back to the input.
            if open && app.chat_mut(id).is_some_and(|s| s.picker.is_some()) {
                return iced::widget::operation::focus(card::FOCUS_ID);
            }
            if done {
                return iced::widget::operation::focus(chat::INPUT_ID);
            }
        }
        Message::CardKey(key) => {
            let Some(id) = app.shown.filter(|_| app.rewind.is_none()) else { return Task::none() };
            if app.chat_mut(id).is_some_and(|s| s.picker.is_some()) {
                let pick = match key {
                    card::Key::Up => chat::Pick::Step(-1),
                    card::Key::Down => chat::Pick::Step(1),
                    card::Key::Left => chat::Pick::Shift(-1),
                    card::Key::Right => chat::Pick::Shift(1),
                    card::Key::Enter | card::Key::Submit => chat::Pick::Apply,
                    card::Key::Esc => chat::Pick::Close,
                    card::Key::Pick(n) => chat::Pick::Row(n - 1),
                };
                return update(app, Message::Picker(id, pick));
            }
            // Keys answer a card only past the guard and with an empty input box: an Enter or a
            // digit meant for a half-typed message never answers it. Clicks still do.
            let Some(s) = app.chat_mut(id) else { return Task::none() };
            if s.card.as_ref().is_none_or(|c| c.guarded() || c.writing.is_some()) || !s.input.text().trim().is_empty() {
                return Task::none();
            }
            return update(app, Message::CardClick(id, key));
        }
        Message::CardClick(id, key) => {
            let Some(s) = app.chat_mut(id) else { return Task::none() };
            let Some(answer) = s.card.as_mut().and_then(|c| c.key(key)) else { return Task::none() };
            if answer == card::Answer::Write {
                // "Other" is typed in the card's own field; the rest in the input box.
                if s.card.as_ref().is_some_and(|c| c.writing == Some(card::Write::Other)) {
                    return iced::widget::operation::focus(card::OTHER_ID);
                }
                s.start_writing();
                return iced::widget::operation::focus(chat::INPUT_ID);
            }
            s.pane.top.set(None);
            if let Err(e) = s.answer(answer) {
                log::warn!("claude", "could not answer Claude: {e}");
                return app.toasts.push("Could not answer Claude", e.to_string(), true);
            }
            return iced::widget::operation::focus(chat::INPUT_ID);
        }
        Message::CardDraft(id, t) => {
            if let Some(c) = app.chat_mut(id).and_then(|s| s.card.as_mut()) {
                c.draft = t;
            }
        }
        Message::ChatSpace(id) => {
            if voice::space(app, id) {
                return update(
                    app,
                    Message::ChatEdit(id, iced::widget::text_editor::Action::Edit(iced::widget::text_editor::Edit::Insert(' '))),
                );
            }
        }
        Message::SpaceRepeat => return voice::space_held(app),
        Message::SpaceUp => voice::space_up(app),
        Message::Voice(e) => return voice::event(app, e),
        Message::VoiceMic(id) => return voice::toggle(app, id),
        Message::VoiceToggle => {
            if let Some(id) = app.shown.filter(|&id| app.tabs.iter().any(|t| t.id == id && matches!(t.body, Body::Chat(_)))) {
                return voice::toggle(app, id);
            }
        }
        Message::ChatEscape(id) => {
            // Esc while it dictates: recording stops, and what was said stays in the input.
            if app.voice.dictation.as_ref().is_some_and(|d| d.tab == id) {
                voice::finish(app, "Esc");
                return Task::none();
            }
            let Some(s) = app.chat_mut(id) else { return Task::none() };
            // An open model picker closes first: the input has focus most of the time, so the
            // picker's own Esc (an app-level key) never arrives. It isn't half of Esc Esc.
            if s.picker.is_some() {
                app.esc_at = None;
                return update(app, Message::Picker(id, chat::Pick::Close));
            }
            let (writing, empty) = (s.writing(), s.input.text().trim().is_empty() && s.images.is_empty());
            let busy = matches!(s.chat.conv.status, Status::Working | Status::Waiting);
            // The input has focus most of the time, so a menu, the Guide and the panel's steps
            // come before interrupting; an Esc that did none of it is half of Esc Esc.
            let does = rewind::esc_does(
                writing,
                app.overlay.is_some() || app.profile_dialog.is_some() || app.guide || app.drag.is_some() || app.find.is_some(),
                app.md.as_ref().is_some_and(panels::MdPanel::asking),
                app.peek.is_some(),
                busy,
            );
            let released = std::mem::replace(&mut app.esc_up, false);
            let (open, at) = rewind::esc_esc(app.esc_at.take(), id, std::time::Instant::now(), does, empty, released);
            app.esc_at = at;
            match does {
                rewind::EscDoes::StopWriting => {
                    if let Some(s) = app.chat_mut(id) {
                        s.cancel_writing();
                    }
                    return iced::widget::operation::focus(card::FOCUS_ID);
                }
                rewind::EscDoes::CloseLayer => return update(app, Message::Cancel),
                rewind::EscDoes::CancelMdAsk => return update(app, Message::Md(panels::MdMsg::Cancel)),
                rewind::EscDoes::ClosePeek => app.peek = None,
                rewind::EscDoes::Interrupt => {
                    if let Some(s) = app.chat_mut(id)
                        && let Err(e) = s.chat.interrupt()
                    {
                        return app.toasts.push("Could not interrupt Claude", e.to_string(), true);
                    }
                }
                rewind::EscDoes::Nothing if open => return open_rewind(app, id),
                rewind::EscDoes::Nothing => {}
            }
        }
        Message::RewindOpen => {
            if let Some(id) = app.shown.filter(|&id| app.chat_mut(id).is_some()) {
                return open_rewind(app, id);
            }
        }
        Message::Rewind(m) => return rewind_update(app, m),
        // Sent now, whatever the wait says (counted as one of its prompts while some are left).
        Message::ContinueNow(id) => {
            let now = termcode_chat::usage::now();
            app.waits.now(id, now);
            let _ = app.waits.due(now, |t| t == id);
            return app.continue_tab(id);
        }
        Message::ContinueOff(id, off) => app.waits.set_off(id, off),
        Message::SendNow(id) => {
            if let Some(s) = app.chat_mut(id)
                && let Err(e) = s.chat.send_now()
            {
                return app.toasts.push("Could not send it now", e.to_string(), true);
            }
        }
        Message::WakeAnswer(go) => {
            if let Some(w) = app.wake.take() {
                app.waits.hold(&w.tabs, false);
                if !go {
                    for t in &w.tabs {
                        app.waits.set_off(*t, true);
                    }
                }
            }
        }
        Message::AutoType(id, text) => {
            if let Some(Tab { body: Body::Term(t), .. }) = app.tabs.iter().find(|t| t.id == id) {
                t.paste(&text);
                return toast::after(std::time::Duration::from_millis(400), Message::AutoEnter(id));
            }
        }
        Message::AutoEnter(id) => {
            if let Some(Tab { body: Body::Term(t), .. }) = app.tabs.iter().find(|t| t.id == id) {
                t.input(b"\r");
            }
        }
        Message::AutoContinue(on) => {
            app.overlay = None;
            app.config.auto_continue = on;
            app.save_config();
        }
        Message::WsAutoContinue(ws, on) => {
            app.overlay = None;
            if let Some(w) = app.store.workspaces.iter_mut().find(|w| w.id == ws) {
                w.auto_continue = on;
                app.save();
            }
            // From the header's switch too: the keys go back to the tab.
            return refocus_main(app);
        }
        Message::ProfileDialog(ws) => {
            app.overlay = None;
            app.profile_dialog = app.store.get(ws).map(|w| (ws, w.profile));
        }
        Message::ProfileChoose(p) => {
            if let Some((_, picked)) = &mut app.profile_dialog {
                *picked = p;
            }
        }
        Message::ProfileStep(d) => {
            if let Some((_, picked)) = &mut app.profile_dialog {
                *picked = profile_step(*picked, d);
            }
        }
        // Nothing changes until Apply; the same profile just closes it.
        Message::ProfileApply => {
            let Some((ws, picked)) = app.profile_dialog.take() else { return Task::none() };
            let task = update(app, Message::WsProfile(ws, picked));
            return Task::batch([task, refocus_main(app)]);
        }
        Message::WsProfile(ws, profile) => return app.set_profile(ws, profile),
        Message::WsSoundMenu(ws) => {
            if let Some(w) = app.store.get(ws) {
                app.overlay = Some(menu::Menu::at_pointer(sound_menu(app, w)));
            }
        }
        Message::WsSound(ws, sound) => app.set_sound(ws, sound),
        Message::ToggleHeader => {
            app.overlay = None;
            app.store.header_shown = !app.store.header_shown;
            app.save();
            return refocus_main(app);
        }
        Message::KeepAwake(on) => {
            app.overlay = None;
            app.config.keep_awake = on;
            app.sync_awake();
            app.save_config();
        }
        Message::Find(m) => return find::update(app, m),
        Message::EscUp => app.esc_up = true,
        Message::ChatOut(id, out) => {
            if app.usage_probe.as_ref().is_some_and(|(_, _, probe_id)| *probe_id == id) {
                if let Some((p, _, _)) = app.usage_probe.as_mut() {
                    let exited = matches!(out, machine::Output::Exited(_));
                    p.apply(out);
                    if let Some(u) = p.usage.clone() {
                        app.native_usage = Some((u, p.usage_at));
                    }
                    // Answered (or gone): closed.
                    if (exited || p.usage.is_some())
                        && let Some((mut p, _, _)) = app.usage_probe.take()
                    {
                        p.close();
                    }
                }
                return Task::none();
            }
            let shown = app.shown == Some(id);
            let Some(Body::Chat(s)) = app.tabs.iter_mut().find(|t| t.id == id).map(|t| &mut t.body) else { return Task::none() };
            let (exited, out_code) = match out {
                machine::Output::Exited(code) => (true, code),
                _ => (false, None),
            };
            if exited {
                log::info!(
                    "tabs",
                    "tab {id}: Claude (chat view) exited, {}",
                    out_code.map_or("killed by a signal".to_owned(), |c| format!("exit code {c}"))
                );
            }
            let was_busy = matches!(s.chat.conv.status, Status::Working | Status::Waiting);
            let new_card = s.apply(out);
            let wrote = s.written_files();
            let links: Vec<termcode_chat::sidebar::Asset> =
                s.new_links().into_iter().map(|(u, from)| termcode_chat::sidebar::Asset::link(u, from)).collect();
            let finished = was_busy && matches!(s.chat.conv.status, Status::Idle | Status::Error);
            let card_title = s.card.as_ref().filter(|_| new_card).map(|c| {
                let event = match c.kind {
                    card::Kind::Permission { .. } => tones::Event::Permission,
                    card::Kind::Question(_) => tones::Event::Question,
                    card::Kind::Plan => tones::Event::Plan,
                };
                (c.title(), event)
            });
            let no_card = s.card.is_none();
            // The tab's stored effort, once Claude can take it.
            if s.chat.ready() {
                if let Some(e) = s.restore_effort.take()
                    && let Err(err) = s.chat.set_effort(&e)
                {
                    log::warn!("tabs", "tab {id}: could not restore effort {e}: {err}");
                }
                if let Some(m) = s.restore_mode.take()
                    && let Err(err) = s.chat.set_mode(&m)
                {
                    log::warn!("tabs", "tab {id}: could not restore mode {m}: {err}");
                }
            }
            let handshake = s.chat.ready() && !std::mem::replace(&mut s.checked, true);
            let signed_out = std::mem::take(&mut s.chat.conv.signed_out);
            // Claude refused a mode / model / effort change.
            if !s.chat.errors.is_empty() {
                let why = std::mem::take(&mut s.chat.errors).join("\n");
                log::warn!("claude", "tab {id}: Claude refused a change: {}", why.replace('\n', " / "));
                app.later.push(app.toasts.push("Claude said no", why, true));
            }
            // Its login is gone or refused: say so, and how to sign in again.
            if signed_out {
                log::warn!("claude", "tab {id}: Claude's login is gone or was refused");
                let title = app.title(id);
                app.later.push(app.toasts.push(
                    format!("Claude is signed out in {title}"),
                    "1. Type /login in this tab and sign in (it opens in a pop-up).\n2. Send your message again.",
                    true,
                ));
            }
            if handshake {
                let checked = app.guard_handshake(id);
                app.later.push(checked);
            }
            app.sync_mode(id);
            app.follow_session(id);
            // Rewind: Claude's rewind_files answers, and a restarted Claude being up.
            let rewound = rewind_out(app, id);
            app.later.push(rewound);
            // Its card was answered or withdrawn: the alert has nothing left to call about.
            if no_card {
                app.calm(|a| a.tab == id);
            }
            if let Some((what, event)) = card_title {
                let alerting = app.needs_you(id, what, event);
                app.later.push(alerting);
            }
            let cwd = app
                .row()
                .iter()
                .chain(app.store.workspaces.iter().flat_map(|w| &w.tabs))
                .find(|t| t.id == id)
                .map(|t| t.cwd.clone())
                .unwrap_or_default();
            add_assets(app, id, wrote.into_iter().map(|(p, from)| (cwd.join(p), from)).collect(), &cwd);
            push_assets(app, id, links);
            // A finished turn: media and documents it made or named, found off the UI thread.
            if finished
                && let Some(s) = app.chat_mut(id)
                && let Some(since) = s.turn_start.take()
            {
                let reply = s.chat.conv.items.iter().rev().find_map(|i| match i {
                    termcode_core::conversation::Item::Assistant { text, .. } => Some(text.clone()),
                    _ => None,
                });
                let (dir, reply) = (cwd.clone(), reply.unwrap_or_default());
                app.later.push(off_thread(move || Some(Message::MadeFiles(id, chat::made_files(&dir, since, &reply)))));
            }
            // After each turn the tab takes the session's /rename name, else (while it has no name
            // yet) its first prompt.
            if finished {
                let current = app.title_of(id);
                if let Some(name) = app.chat_mut(id).and_then(|s| turn_title(&s.chat.conv, &current))
                    && let Some(t) = app.store.workspaces.iter_mut().flat_map(|w| w.tabs.iter_mut()).find(|t| t.id == id)
                    && t.title != name
                {
                    t.title = name;
                    app.save();
                }
            }
            if finished {
                let reply = app.chat_mut(id).and_then(|s| {
                    s.chat.conv.items.iter().rev().find_map(|i| match i {
                        termcode_core::conversation::Item::Assistant { text, .. } => Some(text.clone()),
                        _ => None,
                    })
                });
                app.turn_done(id, shown, reply.as_deref());
            }
            let Some(Body::Chat(s)) = app.tabs.iter_mut().find(|t| t.id == id).map(|t| &mut t.body) else { return Task::none() };
            // A new card takes focus from an empty input box. With a draft there the box keeps it,
            // so an Enter meant for the message can't answer the card.
            // Not under the pop-up: its Claude keeps the keys (the card waits, with an alert).
            if new_card && shown && app.popup.is_none() && s.input.text().trim().is_empty() {
                return iced::widget::operation::focus(card::FOCUS_ID);
            }
            if exited {
                // Its background tasks ended with it.
                s.chat.conv.end_tasks();
                // Put to sleep: the tab stays as it is until the next message wakes it. Restarting
                // (on a new Claude Code): the old one is gone, so the new one starts now.
                if s.asleep {
                    if app.switching.contains(&id) {
                        return claude_update::woke(app, id);
                    }
                    return Task::none();
                }
                let failed = !s.chat.ready();
                let why = s.chat.stderr().lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").to_owned();
                let clean = matches!(out_code, Some(0)) && !failed;
                let title = app.title(id);
                // A rewind restarting this tab: the old process ended, or the new one died starting.
                if let Some(task) = rewind_exited(app, id, failed, &why) {
                    return task;
                }
                app.stop(|t| t == id);
                // A view change: the old process is gone, start the new view.
                if app.switching.contains(&id) {
                    app.switching.retain(|&t| t != id);
                    app.restart(id);
                    return Task::none();
                }
                // Died before the handshake: fall back to the native view.
                if failed {
                    app.set_stored_view(id, workspace::View::Native);
                    app.save();
                    app.restart(id);
                    let stop = if why.ends_with(['.', '!', '?']) { " " } else { ". " };
                    let body = if why.is_empty() {
                        "Opened the native view instead.".to_owned()
                    } else {
                        format!("{why}{stop}Opened the native view instead.")
                    };
                    return app.toasts.push("Chat view could not start", body, true);
                }
                // A clean exit (/exit): the tab stays, stopped, as with any other end.
                if clean {
                    return app.toasts.push(
                        format!("Claude ended in {title}"),
                        "• The tab stays open\n• Press Enter in it to resume the session",
                        false,
                    );
                }
                // Otherwise the tab stays, stopped; Enter resumes it. stderr's last line says why.
                let body = if why.is_empty() { "Press Enter in the tab to resume.".to_owned() } else { why };
                return app.toasts.push(format!("Claude stopped in {title}"), body, true);
            }
        }
        Message::NewTab => {
            app.add_tab(false, None);
            app.save();
        }
        Message::NewTabKind(claude) => {
            app.add_tab(claude, None);
            app.save();
        }
        // A busy tab (a Claude turn working or waiting, a shell or its split running a command)
        // asks first.
        Message::CloseTab(id) if app.busy(id) => {
            app.overlay = None;
            app.confirm = Some(Confirm::CloseTab(id));
        }
        Message::CloseTab(id) => return app.close(id),
        Message::WsHover(id, on) => {
            if on {
                app.hover_ws = Some(id);
            } else if app.hover_ws == Some(id) {
                app.hover_ws = None;
            }
        }
        Message::HandleHover(on) => app.hover_handle = on,
        Message::WorkspaceColour(ws, colour) => {
            if app.store.set_colour(ws, colour) {
                app.save();
            }
        }
        Message::WsSearch(q) => app.ws_query = q,
        Message::PanelFiles(on) => {
            // Clicking Files again reads the folders again.
            if on {
                app.tree.refresh();
            }
            app.panel_files = on;
        }
        Message::TreeToggle(dir) => app.tree.toggle(dir),
        Message::McpChecked(added) => {
            app.mcp_busy = false;
            app.mcp_added = added;
        }
        Message::McpNudge => {
            if app.config.mcp_nudge && app.mcp_added != Some(true) && !app.mcp_busy {
                app.mcp_busy = true;
                return off_thread(|| Some(Message::McpNudgeChecked(mcp::added())));
            }
        }
        Message::McpNudgeChecked(added) => {
            app.mcp_busy = false;
            app.mcp_added = added;
            // None: Claude Code couldn't be asked (not installed); no note then.
            if added == Some(false) && app.config.mcp_nudge {
                app.toasts.set(
                    MCP_NUDGE,
                    "Let Claude find your notes",
                    "• Add throbac's MCP server to Claude Code\n• Claude can then find your workspaces, notes, pins and assets\n• Ask it to change some settings, a profile, or the tab on screen: you see a notice each time",
                    false,
                    None,
                    Some(("Add to Claude Code…".into(), Message::McpNudgeAdd)),
                );
                app.toasts.set_link(MCP_NUDGE, "Don't ask again", Message::McpNudgeOff);
            }
        }
        Message::McpNudgeAdd => {
            app.toasts.remove(MCP_NUDGE);
            app.confirm = Some(Confirm::McpAdd);
        }
        Message::McpNudgeOff => {
            app.toasts.remove(MCP_NUDGE);
            app.config.mcp_nudge = false;
            app.save_config();
            return app.toasts.push("Won't ask again", "Add it any time: Settings → Claude tabs → Add to Claude Code…", false);
        }
        Message::McpSet(on) => {
            if app.mcp_busy {
                return Task::none();
            }
            app.mcp_busy = true;
            return off_thread(move || Some(Message::McpDone(on, mcp::set(on))));
        }
        Message::McpDone(on, result) => {
            app.mcp_busy = false;
            return match result {
                Ok(()) => {
                    app.mcp_added = Some(on);
                    app.toasts.remove(MCP_NUDGE);
                    let (title, body) = if on {
                        ("Added to Claude Code", "New Claude tabs can use throbac's MCP server; open ones see it after a restart.")
                    } else {
                        ("Removed from Claude Code", "Claude tabs started from now on won't have throbac's MCP server.")
                    };
                    app.toasts.push(title, body, false)
                }
                Err(why) => app.toasts.push(if on { "Couldn't add it" } else { "Couldn't remove it" }, why, true),
            };
        }
        Message::TreeRefresh => app.tree.refresh(),
        Message::TreeOpen(path) => {
            let a = if termcode_chat::open::viewable(&path) {
                termcode_chat::open::Action::View(path)
            } else {
                termcode_chat::open::Action::Reveal(path)
            };
            return open_action(app, a);
        }
        Message::WsPress(ws) => app.drag = Some(Drag { carry: Carry::Workspace(ws), from: menu::pointer(), at: None }),
        Message::TabPress(tab, click) => app.drag = Some(Drag { carry: Carry::Tab(tab, click), from: menu::pointer(), at: None }),
        Message::RowHover(id, on) => {
            if on {
                app.hover_row = Some(id);
            } else if app.hover_row == Some(id) {
                app.hover_row = None;
            }
        }
        Message::MoveWorkspace(ws, to) => {
            if app.store.move_workspace(ws, to) {
                app.save();
            }
        }
        Message::TabHover(id, on) => {
            if on {
                app.hover_tab = Some(id);
            } else if app.hover_tab == Some(id) {
                app.hover_tab = None;
            }
        }
        Message::CloseActive => {
            if let Some(id) = app.shown {
                return update(app, Message::CloseTab(id));
            }
        }
        Message::Select(i) => app.select(i),
        // Up / left: the tab before; down / right: the one after. No wrap at the ends.
        Message::TabWheel(delta) => {
            let (v, per_step) = match delta {
                iced::mouse::ScrollDelta::Lines { x, y } => (if x.abs() > y.abs() { -x } else { y }, 1.0),
                iced::mouse::ScrollDelta::Pixels { x, y } => (if x.abs() > y.abs() { -x } else { y }, 50.0),
            };
            app.tab_wheel += v / per_step;
            let steps = app.tab_wheel.trunc();
            app.tab_wheel -= steps;
            if steps == 0.0 {
                return Task::none();
            }
            let now = std::time::Instant::now();
            if app.tab_wheel_at.is_some_and(|at| now.duration_since(at) < TAB_WHEEL_GAP) {
                app.tab_wheel = 0.0;
                return Task::none();
            }
            app.tab_wheel_at = Some(now);
            if let Some(w) = app.workspace() {
                let last = w.tabs.len().saturating_sub(1) as isize;
                let to = (w.current_tab as isize - steps.signum() as isize).clamp(0, last) as usize;
                if to != w.current_tab {
                    app.select(to);
                }
            }
        }
        // The tabs the strip has no room for, in tab order.
        Message::TabList => {
            let home = modal::home();
            let (first, count) = (app.tab_first.get(), app.tab_count.get());
            let hidden = |i: usize| i < first || i >= first.saturating_add(count);
            let entries = std::iter::once(menu::Entry::Head("More tabs".into()))
                .chain(app.row().iter().enumerate().filter(|(i, _)| hidden(*i)).map(|(i, t)| {
                    let hint = match app.live(t.id) {
                        Live::NeedsYou => "needs you",
                        Live::Working => "working",
                        Live::Quiet if app.waits.get(t.id).is_some() => "limit",
                        Live::Quiet if Some(t.id) == app.shown => "shown",
                        Live::Quiet => "",
                    };
                    menu::Entry::item(tab_name(t, &home), hint, Some(Message::TabPick(i)))
                }))
                .collect();
            app.overlay = Some(menu::Menu::at_pointer(entries));
        }
        Message::TabPick(i) => {
            app.overlay = None;
            app.select(i);
        }
        Message::Step(d) => {
            if let Some(w) = app.workspace() {
                let n = w.tabs.len().max(1) as isize;
                app.select((w.current_tab as isize + d).rem_euclid(n) as usize);
            }
        }
        Message::WorkspaceStep(d) => {
            let before = app.store.current;
            app.store.step(d);
            app.show();
            app.save();
            return match app.workspace() {
                Some(w) if app.store.current != before => {
                    let name = format!("Workspace: {}", w.name);
                    app.toasts.push(name, "", false)
                }
                _ => {
                    app.toasts.push("No other open workspace", "Closed workspaces are skipped. Reopen one from the workspace panel.", false)
                }
            };
        }
        Message::ToastTick => return app.toasts.tick(),
        Message::ToastClose(key) => {
            app.restart_wait &= key != "restart";
            app.quit_wait &= key != "quit";
            app.toasts.remove(key);
        }
        Message::DragStart(text) => app.drag = Some(Drag { carry: Carry::Text(text), from: menu::pointer(), at: None }),
        Message::DragAssets(a) => app.drag = Some(Drag { carry: Carry::Assets(a), from: menu::pointer(), at: None }),
        Message::DragMove(p) => {
            let Some(d) = app.drag.as_mut() else { return Task::none() };
            let started = d.at.is_none() && p.distance(d.from) > 4.0;
            if d.at.is_some() || started {
                d.at = Some(p);
            }
            // The sidebar: a release on the pressed row is the end of a drag now, not a click.
            if started {
                return update(app, Message::Sidebar(sidebar::Msg::DragStarted));
            }
        }
        Message::DragEnd => {
            let Some(Drag { carry, at, .. }) = app.drag.take() else { return Task::none() };
            if let Carry::Tab(tab, click) = carry {
                // No move, or let go on the tab itself (a click that slipped): a click. A drop on
                // another tab of its workspace: there.
                let target = app.hover_tab.or(app.hover_row);
                if at.is_none() || target == Some(tab) {
                    return update(app, *click);
                }
                if let Some((ws, to, _)) = target.and_then(|t| tab_move(&app.store, tab, t))
                    && app.store.move_tab(ws, tab, to)
                {
                    app.save();
                    return Task::none();
                }
                // Into another open workspace: onto one of its tab rows (that place), else its card
                // (the end), in the panel.
                let in_panel = app.panel && at.is_some_and(|p| p.x < app.panel_w);
                let into = app.hover_row.and_then(|t| tab_into(&app.store, tab, t)).or_else(|| {
                    let w = app.hover_ws.and_then(|w| app.store.get(w))?;
                    takes_tab(&app.store, tab, w.id).then_some((w.id, w.tabs.len()))
                });
                if let Some((ws, to)) = into.filter(|_| in_panel) {
                    return app.move_tab_into(tab, ws, to);
                }
                return Task::none();
            }
            if let Carry::Workspace(ws) = carry {
                // No move: a click on the row (a second within 400 ms renames it in place). A drop
                // on another row of the panel: there.
                let Some(p) = at else {
                    let now = std::time::Instant::now();
                    if second_click(app.ws_click.take(), ws, now) {
                        return update(app, Message::RenameStart(ws));
                    }
                    app.ws_click = Some((ws, now));
                    return update(app, Message::ShowWorkspace(ws));
                };
                let in_panel = app.panel && p.x < app.panel_w;
                let to = app.hover_ws.filter(|&t| in_panel && t != ws).and_then(|t| app.store.workspaces.iter().position(|w| w.id == t));
                return match to {
                    Some(to) => update(app, Message::MoveWorkspace(ws, to)),
                    None => Task::none(),
                };
            }
            let Some(p) = at else { return Task::none() };
            // The main area: right of the workspace panel, left of the markdown panel and sidebar.
            let left = if app.panel { app.panel_w + HANDLE_W + 1.0 } else { STRIP_W + 1.0 };
            if (left..left + centre_width(app)).contains(&p.x) {
                return match carry {
                    Carry::Text(text) => update(app, Message::PasteInput(text)),
                    Carry::Assets(a) => drop_assets(app, a),
                    Carry::Workspace(_) | Carry::Tab(..) => Task::none(),
                };
            }
        }
        Message::QuitAsk => {
            if let Some(p) = app.md.as_ref().filter(|p| p.doc.dirty()) {
                return app.toasts.push("Unsaved changes", format!("Save or close {} first.", p.doc.path.display()), false);
            }
            if app.quit_stakes().0.is_empty() && app.quit_stakes().1.is_empty() {
                return app.quit_now();
            }
            app.confirm = Some(Confirm::Quit);
        }
        Message::QuitWhenIdle => {
            app.confirm = None;
            app.quit_wait = true;
            app.toasts.set("quit", "Waiting for Claude to finish…", "throbac quits when no tab is busy. × cancels.", false, None, None);
        }
        Message::RestartWhenIdle => {
            app.confirm = None;
            app.restart_wait = true;
            app.toasts.set(
                "restart",
                "Waiting for Claude to finish…",
                "throbac restarts when no tab is busy. × cancels.",
                false,
                None,
                None,
            );
        }
        Message::CheckUpdates => return app.check_updates(),
        Message::CheckAll => {
            log::info!("update", "checking throbac and Claude Code for updates (asked)");
            let mine = app.check_updates();
            return Task::batch([mine, claude_update::update(app, claude_update::Msg::CheckNow)]);
        }
        Message::Goto(m) => return goto::update(app, m),
        Message::AnnotateOpen(path, image, name, tab) => {
            let Some(path) = path.or_else(|| image.as_deref().and_then(images::path_of)) else {
                return app.toasts.push(name, "This image is no longer in throbac's store.", false);
            };
            return off_thread(move || {
                let read = annotate::open(&path);
                Some(Message::AnnotateLoaded(path, image, name, tab, read))
            });
        }
        Message::AnnotateLoaded(path, image, name, tab, read) => match read {
            Ok(opened) => {
                app.overlay = None;
                app.annot = Some(annotate::Annotator::new(path, name, image, tab, opened));
            }
            Err(e) => return app.toasts.push(format!("Can't open {name}"), e, true),
        },
        Message::Annotate(annotate::Msg::Close) => close_annotator(app),
        // To the tab the image came from, else the shown one, when it's a Claude tab in either
        // view; the tab is resolved again when the files are ready.
        Message::Annotate(annotate::Msg::Send) => {
            let Some(a) = app.annot.as_ref().filter(|a| !a.sending) else { return Task::none() };
            let Some(tab) = annotate::target(a.tab, app.shown, &claude_tabs(app)) else {
                return app.toasts.push(
                    "Open a Claude tab first",
                    "The image goes into a Claude tab's message (Chat or Native view).",
                    false,
                );
            };
            let Some(a) = app.annot.as_mut() else { return Task::none() };
            a.sending = true;
            let job = a.job();
            return off_thread(move || Some(Message::AnnotateSent(tab, job.run())));
        }
        Message::Annotate(annotate::Msg::Save(kind)) => {
            let Some(a) = app.annot.as_mut().filter(|a| !a.saving) else { return Task::none() };
            a.saving = true;
            let job = a.save_job(kind, &modal::home());
            return off_thread(move || {
                let picked = save_file(job.title(), &job.first, job.filter());
                // The snapshot this save writes, taken before the write consumes the job.
                let kept = job.kept_marks();
                Some(Message::AnnotateSaved(picked.and_then(|p| p.map(|p| job.write(p)).transpose()), kept))
            });
        }
        Message::AnnotateSaved(r, kept) => {
            if let Some(a) = app.annot.as_mut() {
                a.saving = false;
                // Only a written editable copy keeps the marks; a cancelled dialog, a failed
                // write and a PNG (no notes in it) leave them unsaved.
                if matches!(r, Ok(Some(_)))
                    && let Some((source, marks)) = kept
                    && a.path == source
                {
                    a.mark_kept(marks);
                    // Asked meanwhile whether to throw them away: they're saved now.
                    if !a.unsaved() && app.confirm == Some(Confirm::DiscardMarks) {
                        app.confirm = None;
                    }
                }
            }
            match r {
                Ok(Some(path)) => return app.toasts.push("Saved", path.display().to_string(), false),
                Ok(None) => {}
                Err(e) => return app.toasts.push("Couldn't save it", e, true),
            }
        }
        Message::Annotate(m) => {
            if let Some(a) = app.annot.as_mut()
                && a.update(m)
            {
                // A new mark: its note field takes the keys.
                if let Some(i) = a.marks.len().checked_sub(1).filter(|_| a.marks.last().is_some_and(|m| m.note.is_empty())) {
                    return iced::widget::operation::focus(annotate::note_id(i));
                }
            }
        }
        Message::AnnotateSent(tab, result) => {
            if let Some(a) = app.annot.as_mut() {
                a.sending = false;
            }
            let annotate::Sent { marked, original, lines } = match result {
                Ok(r) => r,
                Err(e) => {
                    log::warn!("images", "couldn't attach the marked-up image: {e}");
                    return app.toasts.push("Couldn't attach the image", e, true);
                }
            };
            // A Chat tab: the images on its message, numbered as it shows them.
            if let Some(s) = app.chat_mut(tab) {
                let k = s.images.len();
                let marks = marked.is_some();
                s.images.extend(marked);
                s.images.push(original);
                if let Some(t) = annotate::message_text(&format!("Image #{}", k + 1), &format!("Image #{}", k + 2), &lines) {
                    s.append_input(&t);
                }
                drop_annotator(app);
                show_tab(app, tab);
                let (title, body) = if marks {
                    (
                        "Marked-up copy attached",
                        format!(
                            "Image #{} and the original, Image #{}, are on your message with a line per mark. Enter sends it.",
                            k + 1,
                            k + 2
                        ),
                    )
                } else {
                    ("Image attached", format!("It's Image #{} on your message. Enter sends it.", k + 1))
                };
                let toast = app.toasts.push(title, body, false);
                return Task::batch([iced::widget::operation::focus(chat::INPUT_ID), toast]);
            }
            // A Native tab: the files' paths, which Claude Code turns into images, then the text
            // as a second paste a moment later, so Claude Code reads the first paste as paths alone.
            let Some(term) = app.tabs.iter().find(|t| t.id == tab).and_then(Tab::term) else {
                return app.toasts.push("That Claude tab is gone", "Open it again, then Send.", false);
            };
            let (paths, text) =
                annotate::native_pastes(marked.as_ref().map(|m| m.path.as_path()), &original.path, &lines, term.bracketed_paste());
            term.paste(&paths);
            drop_annotator(app);
            show_tab(app, tab);
            let body = if marked.is_some() {
                "The marked copy and the original (as their paths: Claude shows them as images) and a line per mark are in Claude's input. Enter sends it."
            } else {
                "The image (its path: Claude shows it as an image) is in Claude's input. Enter sends it."
            };
            let toast = app.toasts.push("Put into Claude's input", body, false);
            let rest = text.map_or_else(Task::none, |t| toast::after(std::time::Duration::from_millis(400), Message::AnnotateText(tab, t)));
            return Task::batch([iced::widget::operation::focus(terminal::TERM_ID), toast, rest]);
        }
        Message::AnnotateText(tab, text) => {
            if let Some(term) = app.tabs.iter().find(|t| t.id == tab).and_then(Tab::term) {
                // Claude may have turned bracketed paste off meanwhile (it exited): one line then.
                term.paste(&if term.bracketed_paste() { text } else { text.replace(['\n', '\r'], " ") });
            }
        }
        Message::MemoryLow(m, big) => {
            let left = format!("{} of {} left.", resources::bytes(m.free), resources::bytes(m.limit));
            let who = big.map(|(name, mem)| format!(" {name} is using {}.", resources::bytes(mem))).unwrap_or_default();
            let windows = if cfg!(windows) { " (Windows says \"the paging file is too small\")" } else { "" };
            let body = format!(
                "{left}{who} Close something before programs start failing{windows}. Tabs set to sleep when idle now do so after 2 minutes."
            );
            app.ram_alert("Your PC is nearly out of memory", &body);
            app.toasts.set(MEMORY_TOAST, "Your PC is nearly out of memory", body, true, None, None);
            return app.toasts.tick();
        }
        Message::SplitToggle => {
            let Some(id) = app.shown else { return Task::none() };
            return if app.splits.contains_key(&id) { update(app, Message::SplitClose(id)) } else { update(app, Message::Split(false)) };
        }
        Message::Split(down) => return app.split(down),
        Message::SplitClose(id) => {
            if app.splits.remove(&id).is_some() && app.shown == Some(id) {
                return refocus_main(app);
            }
        }
        Message::Cc(m) => return claude_update::update(app, m),
        Message::RecheckClaude => return app.recheck_claude(),
        // Installing and installed stay until the restart; a failed check keeps commits it
        // found before (they are still there).
        Message::UpdateChecked(r) => {
            app.upd_checking = false;
            app.upd_checked = Some(std::time::SystemTime::now());
            match r {
                _ if matches!(app.upd, Upd::Running | Upd::Ready) => {}
                Ok(update::Newer::Nothing) => {
                    log::info!("update", "throbac is up to date");
                    app.upd = Upd::Current;
                }
                Ok(n) => {
                    log::info!(
                        "update",
                        "a throbac update is available{}",
                        match &n {
                            update::Newer::Commits(c) => format!(" ({} new commits)", c.len()),
                            _ => String::new(),
                        }
                    );
                    app.upd = Upd::Available(n);
                }
                Err(e) => {
                    log::warn!("update", "throbac update check failed: {e}");
                    if !matches!(app.upd, Upd::Available(_)) {
                        app.upd = Upd::Failed(e);
                    }
                }
            }
        }
        // What Update brings, then "Update now".
        Message::UpdateMenu => {
            use menu::Entry;
            let Some(i) = update::installed() else { return Task::none() };
            let mut entries = vec![Entry::item("Installed", i.short(), None)];
            match &app.upd {
                Upd::Available(update::Newer::Commits(c)) => {
                    entries.extend(
                        c.iter().take(12).map(|c| Entry::item(termcode_chat::sidebar::label(&c.subject, 56), c.hash.clone(), None)),
                    );
                    if c.len() > 12 {
                        entries.push(Entry::item(format!("and {} more", c.len() - 12), "", None));
                    }
                }
                Upd::Available(_) if i.source().is_some() => {
                    entries.push(Entry::item("The installed version isn't in this folder's history", "", None))
                }
                Upd::Available(_) => entries.push(Entry::item("A newer build is out", "", None)),
                _ => return Task::none(),
            }
            entries.push(Entry::Sep);
            let how = if i.source().is_some() { "builds the last commit" } else { "downloads the new build" };
            entries.push(Entry::item("Update now", how, Some(Message::UpdateRun)));
            app.overlay = Some(menu::Menu::at_pointer(entries));
        }
        Message::UpdateRun => {
            app.overlay = None;
            let Some(i) = update::installed() else { return Task::none() };
            if app.upd == Upd::Running {
                return Task::none();
            }
            app.upd = Upd::Running;
            log::info!(
                "update",
                "updating throbac ({})",
                if i.source().is_some() { "building from the source folder" } else { "downloading" }
            );
            app.toasts.set(
                "update",
                "Updating throbac…",
                if i.source().is_some() { "Starting the install script" } else { "Downloading" },
                false,
                None,
                None,
            );
            let (tx, rx) = mpsc::unbounded();
            update::run(i, move |p| drop(tx.unbounded_send(p)));
            return Task::stream(rx.map(Message::UpdateProgress));
        }
        Message::UpdateProgress(update::Progress::Line(l)) => {
            // cargo's "Compiling x v1" lines, and install.sh's own.
            let l = l.trim();
            if !l.is_empty() {
                app.toasts.set("update", "Updating throbac…", termcode_chat::sidebar::label(l, 60), false, None, None);
            }
        }
        Message::UpdateProgress(update::Progress::Done(r)) => match r {
            Ok(()) => {
                log::info!("update", "throbac is updated; waiting for a restart");
                app.upd = Upd::Ready;
                let action = Some(("Restart now".to_owned(), Message::RestartApp));
                app.toasts.set("update", "throbac is updated", "Restart to use the new copy. Your tabs resume.", false, None, action);
            }
            Err(out) => {
                log::error!("update", "throbac update failed:\n{out}");
                app.upd = Upd::Unchecked;
                app.toasts.set("update", "Update failed", "The installed copy is unchanged.", true, Some(out), None);
                return app.check_updates();
            }
        },
        Message::RestartApp => {
            if let Some(p) = app.md.as_ref().filter(|p| p.doc.dirty()) {
                return app.toasts.push("Unsaved changes", format!("Save or close {} first.", p.doc.path.display()), false);
            }
            if !app.busy_tabs().is_empty() {
                app.confirm = Some(Confirm::Restart);
                return Task::none();
            }
            return app.restart_now();
        }
        Message::ViewMenu => app.overlay = Some(menu::Menu::at_pointer(view_menu(app))),
        Message::MoreMenu => {
            let mut entries = view_menu(app);
            entries.push(menu::Entry::item("Settings…", "Ctrl+,", Some(Message::OpenSettings(settings::View::Main))));
            app.overlay = Some(menu::Menu::at_pointer(entries));
        }
        Message::Guide => {
            app.overlay = None;
            app.guide = true;
        }
        Message::ShowWorkspace(ws) => {
            app.renaming = None;
            let mut toast = Task::none();
            if !app.store.switch(ws) {
                log::info!("workspace", "reopening workspace {ws}");
                app.store.reopen(ws);
                // "resumes everything": also tabs Start clean or safe mode held.
                for t in app.tabs_of(ws) {
                    app.held.remove(&t);
                }
                app.start_all(ws);
                let w = app.store.get(ws);
                let (name, n) = w.map_or((String::new(), 0), |w| (w.name.clone(), w.tabs.len()));
                toast = app.toasts.push(
                    format!("Reopened {name}"),
                    format!("Resumed {n} {}: claude --resume for Claude tabs, cwd for shells.", plural(n, "session")),
                    false,
                );
            }
            app.overlay = None;
            app.show();
            app.save();
            return toast;
        }
        Message::NewTabMenu => {
            let entries = vec![
                menu::Entry::item("Claude Code", "claude", Some(Message::NewTabKind(true))),
                menu::Entry::item("Shell", shell_name(), Some(Message::NewTabKind(false))),
                menu::Entry::item("Resume a Claude session…", "claude --resume", Some(Message::ResumeMenu)),
                menu::Entry::item("New Claude tab in folder…", "", Some(Message::FolderTab(true))),
                menu::Entry::item("New shell tab in folder…", "", Some(Message::FolderTab(false))),
            ];
            app.overlay = Some(menu::Menu::at_pointer(entries));
        }
        Message::WsNewTab(ws) => {
            let shown = if app.store.current == Some(ws) { Task::none() } else { update(app, Message::ShowWorkspace(ws)) };
            return Task::batch([shown, update(app, Message::NewTabMenu)]);
        }
        Message::WorkspaceMenu(ws) => {
            app.renaming = None;
            if let Some(w) = app.store.get(ws) {
                app.overlay = Some(menu::Menu::at_pointer(workspace_menu(app, w)).again(Message::WorkspaceMenu(ws)));
            }
        }
        Message::TabMenu(id) => {
            let Some(t) = app.row().iter().find(|t| t.id == id) else { return Task::none() };
            let mut entries = vec![menu::Entry::Head(tab_name(t, &modal::home()))];
            entries.push(if app.running(id) {
                menu::Entry::danger("Terminate session", "", Some(Message::Terminate(id)))
            } else {
                menu::Entry::item("Resume session", "Enter", Some(Message::Resume(id)))
            });
            if matches!(&t.kind, Kind::Claude(c) if c.view == workspace::View::Chat) {
                entries.push(menu::Entry::item("Remote control", "/rc", Some(Message::RemoteControl(id))));
                // Sleep now: an idle, awake Chat tab (the next message wakes it).
                let idle = app
                    .tabs
                    .iter()
                    .find(|x| x.id == id)
                    .is_some_and(|x| matches!(&x.body, Body::Chat(s) if s.can_sleep(std::time::Duration::ZERO)));
                entries.push(menu::Entry::item("Sleep now", "frees its memory", idle.then_some(Message::GuardSleep(id))));
                entries.push(menu::Entry::toggle("Never sleep", t.never_sleep, Message::NeverSleep(id, !t.never_sleep)));
            }
            if claude_update::outdated(app, id) {
                entries.push(menu::Entry::item("Restart on new Claude Code", "", Some(Message::Cc(claude_update::Msg::Restart(id)))));
            }
            entries.extend([
                menu::Entry::item(OPEN_FOLDER, "", Some(Message::OpenFolder(t.cwd.clone()))),
                menu::Entry::item("Mark as unread", "", (!t.unread).then_some(Message::MarkUnread(id))),
                menu::Entry::item("Close tab", "Ctrl+Shift+W", Some(Message::CloseTab(id))),
                menu::Entry::Sep,
                menu::Entry::item("Next tab", "Alt+Shift+→", Some(Message::Step(1))),
                menu::Entry::item("Previous tab", "Alt+Shift+←", Some(Message::Step(-1))),
            ]);
            app.overlay = Some(menu::Menu::at_pointer(entries));
        }
        Message::NeverSleep(id, on) => {
            app.overlay = None;
            if app.store.set_never_sleep(id, on) {
                app.save();
            }
        }
        Message::MarkUnread(id) => {
            if app.store.set_unread(id, true) {
                app.save();
            }
            // Viewing it now doesn't count: it stays unread until the user leaves and comes back.
            if app.shown == Some(id) {
                app.keep_unread = Some(id);
            }
        }
        Message::MenuPick(m) => {
            app.overlay = None;
            return update(app, *m);
        }
        Message::MenuKeep(m) => {
            let Some(old) = app.overlay.take() else { return Task::none() };
            let done = update(app, *m);
            // Built again where it was, showing the change; a menu with no `again` stays closed.
            let Some(again) = old.again.clone() else { return done };
            let shown = update(app, again);
            if let Some(menu) = app.overlay.as_mut() {
                menu.at = old.at;
            }
            return Task::batch([done, shown]);
        }
        Message::CloseMenu => app.overlay = None,
        Message::Resume(id) => {
            app.held.remove(&id);
            if let Some(t) = app.store.workspaces.iter().flat_map(|w| &w.tabs).find(|t| t.id == id).cloned() {
                let toast = match app.start(&t) {
                    Ok(()) => app.toasts.push(format!("Resumed {}", t.title), how(&t), false),
                    Err(e) => app.toasts.push("Could not resume", e, true),
                };
                app.shown = None;
                app.show();
                return toast;
            }
        }
        Message::Terminate(id) => {
            let n = app.stop(|t| t == id);
            let title = app.store.workspaces.iter().flat_map(|w| &w.tabs).find(|t| t.id == id).map(|t| t.title.clone());
            if let (1, Some(title)) = (n, title) {
                return app.toasts.push(format!("Stopped {title}"), "The tab stays. Press Enter in it to resume.", false);
            }
        }
        Message::TerminateWorkspace(ws) => {
            let ids = app.tabs_of(ws);
            let n = app.stop(|t| ids.contains(&t));
            app.splits.retain(|t, _| !ids.contains(t));
            app.overlay = None;
            let name = app.store.get(ws).map(|w| w.name.clone()).unwrap_or_default();
            return app.toasts.push(
                format!("Stopped {n} {} in {name}", plural(n, "session")),
                "Tabs stay; Enter in a tab resumes it.",
                false,
            );
        }
        // A busy tab in it (as `CloseTab`) asks first.
        Message::CloseWorkspace(ws) if app.tabs_of(ws).iter().any(|&t| app.busy(t)) => {
            app.overlay = None;
            app.confirm = Some(Confirm::CloseWorkspace(ws));
        }
        Message::CloseWorkspace(ws) => return app.close_workspace(ws),
        Message::Ask(c) => {
            app.overlay = None;
            app.confirm = Some(c);
        }
        // Esc no widget took: closes the topmost thing open, else answers the card (if any).
        // Nothing has focus while the rewind is open, so its Esc arrives here.
        Message::Escape if app.rewind.is_some() => return rewind_update(app, rewind::Msg::Esc),
        Message::Escape if app.wake.is_some() => return update(app, Message::WakeAnswer(false)),
        // The find bar, unless something over it is open: Esc closes it (Cancel when its field
        // took the Esc).
        Message::Escape | Message::Cancel if app.find.is_some() && !app.dialog_open() => {
            app.esc_at = None;
            return update(app, Message::Find(find::Msg::Close));
        }
        Message::Escape if app.md.as_ref().is_some_and(panels::MdPanel::asking) => {
            app.esc_at = None;
            return update(app, Message::Md(panels::MdMsg::Cancel));
        }
        // Esc docks a widened markdown panel.
        Message::Escape
            if app.md.as_ref().is_some_and(|p| p.place == panels::Place::Wide)
                && !app.dialog_open()
                && app.overlay.is_none()
                && app.palette.is_none() =>
        {
            app.esc_at = None;
            return update(app, Message::Md(panels::MdMsg::Place(panels::Place::Docked)));
        }
        Message::Escape
            if app.peek.is_some()
                && app.confirm.is_none()
                && app.profile_dialog.is_none()
                && app.new_ws.is_none()
                && app.settings.is_none()
                && app.palette.is_none() =>
        {
            app.esc_at = None;
            app.peek = None;
        }
        // The pop-up's Esc belongs to its Claude (the terminal takes it): one that got past goes back.
        Message::Escape if app.popup.is_some() => {
            app.esc_at = None;
            return iced::widget::operation::focus(terminal::TERM_ID);
        }
        Message::Escape if app.goto.is_some() => return goto::close(app),
        Message::Escape if app.annot.is_some() => close_annotator(app),
        Message::Escape if app.whatsnew.is_some() => return update(app, Message::WhatsNew(whatsnew::Msg::Close)),
        Message::WhatsNewOpen => {
            app.overlay = None;
            app.palette = None;
            app.toasts.remove("whatsnew");
            // After an update: everything since the version run before; else this version's.
            app.whatsnew = app.update_from.as_deref().and_then(whatsnew::WhatsNew::since).or_else(whatsnew::WhatsNew::latest);
        }
        Message::TourOpen => {
            app.overlay = None;
            app.palette = None;
            app.whatsnew = Some(whatsnew::WhatsNew::welcome());
            return spot_prepare(app, "workspace-panel");
        }
        Message::WhatsNew(m) => {
            let Some(w) = app.whatsnew.as_mut() else { return Task::none() };
            if !w.update(m) {
                // The welcome tour closed with "Don't show this again": not at the next start.
                if w.is_welcome() && w.welcome_done() && app.store.tour_pending {
                    app.store.tour_pending = false;
                    app.save();
                }
                app.whatsnew = None;
                return Task::none();
            }
            // A demo: bring up the part it lights.
            if let Some(t) = w.target().map(str::to_owned) {
                return spot_prepare(app, &t);
            }
        }
        // Esc in a question card's "Other" field (it takes Esc, which then comes as Cancel): back
        // to the options, the typed text dropped.
        Message::Escape | Message::Cancel
            if !app.dialog_open()
                && app.settings.is_none()
                && !app.guide
                && app
                    .shown
                    .and_then(|id| app.chat_mut(id))
                    .and_then(|s| s.card.as_ref())
                    .is_some_and(|c| c.writing == Some(card::Write::Other)) =>
        {
            if let Some(c) = app.shown.and_then(|id| app.chat_mut(id)).and_then(|s| s.card.as_mut()) {
                c.draft.clear();
                c.stop_writing();
            }
            return iced::widget::operation::focus(card::FOCUS_ID);
        }
        Message::Escape => {
            // Esc while it dictates (focus off the input): recording stops, the words stay.
            if app.voice.dictation.is_some() {
                voice::finish(app, "Esc");
                return Task::none();
            }
            let open = app.confirm.is_some()
                || app.new_ws.is_some()
                || app.profile_dialog.is_some()
                || app.overlay.is_some()
                || app.renaming.is_some()
                || app.palette.is_some()
                || app.settings.is_some()
                || app.guide
                || app.drag.is_some()
                || app.sessions.is_some()
                || app.resources_open;
            if open {
                app.esc_at = None;
                return update(app, Message::Cancel);
            }
            // A chat with no card or picker: the same Esc as in its input (Esc Esc included).
            if let Some(id) = app.shown.filter(|&id| app.chat_mut(id).is_some_and(|s| s.card.is_none() && s.picker.is_none())) {
                return update(app, Message::ChatEscape(id));
            }
            app.esc_at = None;
            return update(app, Message::CardKey(card::Key::Esc));
        }
        // Esc in the chat input comes as Cancel: "Not now", unless a dialog over it takes it.
        Message::Cancel
            if app.wake.is_some()
                && app.settings.is_none()
                && app.confirm.is_none()
                && app.profile_dialog.is_none()
                && app.overlay.is_none()
                && app.palette.is_none() =>
        {
            return update(app, Message::WakeAnswer(false));
        }
        Message::Cancel if app.palette.is_some() || app.sessions.is_some() => {
            app.palette = None;
            app.sessions = None;
            return refocus_input(app);
        }
        // A menu or a question over the Resources view: only it closes.
        Message::Cancel if app.resources_open && (app.overlay.is_some() || app.confirm.is_some()) => {
            app.overlay = None;
            app.confirm = None;
        }
        // Asked from Settings: going back leaves Settings open.
        Message::Cancel if app.confirm == Some(Confirm::McpAdd) => app.confirm = None,
        Message::Cancel => {
            app.guide = false;
            app.resources_open = false;
            app.res.ask = None;
            app.res.hover = None;
            app.drag = None;
            app.paste_ask = None;
            app.settings = None;
            app.confirm = None;
            app.cc.ask = None;
            app.new_ws = None;
            app.profile_dialog = None;
            app.overlay = None;
            app.renaming = None;
        }
        // A new sample: split by tab (each running tab's root process) and workspace.
        Message::Resources(sample) => {
            let roots = resources::roots(app);
            app.resources = Some(resources::Usage::new(sample, &roots));
            let memory = termcode_core::procs::memory();
            resources::sampled(app, memory);
            return memguard::sampled(app, memory);
        }
        Message::ResView(m) => return resources::update(app, m),
        Message::Pc(pc) => app.res.pc = Some(pc),
        Message::FootPress(ws) => {
            let now = std::time::Instant::now();
            if second_click(app.foot_click.take(), ws, now) {
                return update(app, Message::ResourcesOpen);
            }
            app.foot_click = Some((ws, now));
        }
        Message::ResourcesOpen => {
            app.overlay = None;
            app.palette = None;
            app.resources_open = true;
            // No figures from an earlier opening: the next reading comes 0.3 s after this.
            app.res.pc = None;
        }
        Message::ResourcesClose => {
            app.resources_open = false;
            app.res.ask = None;
            app.res.hover = None;
        }
        Message::EndAsk(pid) => app.res.ask = Some(pid),
        Message::GuardSleep(id) => return memguard::sleep_tab(app, id),
        Message::GuardStopAsk(id) => {
            app.overlay = None;
            if app.running(id) {
                app.confirm = Some(Confirm::GuardStop(id));
            }
        }
        Message::GuardSlept(id, tree) => return memguard::slept(app, id, tree),
        Message::Crash(c) => return crash::answer(app, c),
        Message::OpenReports => {
            let Some(dir) = memguard::reports_dir() else { return Task::none() };
            let _ = std::fs::create_dir_all(&dir);
            return update(app, Message::OpenFolder(dir));
        }
        Message::EndProcess(pid) => {
            app.res.ask = None;
            let name = app.resources.as_ref().and_then(|u| u.sample.procs.get(&pid)).map_or_else(|| pid.to_string(), |p| p.name.clone());
            return match termcode_core::procs::end_process(pid) {
                Ok(()) => app.toasts.push(format!("Ended {name}"), format!("Process {pid}."), false),
                Err(e) => {
                    log::warn!("resources", "couldn't end process {pid} ({name}): {e}");
                    app.toasts.push(format!("Couldn't end {name}"), e.to_string(), true)
                }
            };
        }
        Message::RenameStart(ws) => {
            app.overlay = None;
            app.renaming = app.store.get(ws).map(|w| (ws, w.name.clone()));
            return Task::batch([iced::widget::operation::focus(RENAME_ID), iced::widget::operation::select_all(RENAME_ID)]);
        }
        Message::RowClick(ws, i, tab) => {
            let now = std::time::Instant::now();
            if second_click(app.row_click.take(), tab, now) {
                return update(app, Message::TabRenameStart(tab));
            }
            app.row_click = Some((tab, now));
            return update(app, Message::ShowTab(ws, i));
        }
        Message::RowMenu(tab) => {
            let Some(t) = app.store.workspaces.iter().flat_map(|w| &w.tabs).find(|t| t.id == tab) else { return Task::none() };
            let full = t.cwd.display().to_string();
            app.overlay = Some(menu::Menu::at_pointer(vec![
                menu::Entry::Head(tab_name(t, &modal::home())),
                menu::Entry::item(OPEN_FOLDER, "", Some(Message::OpenFolder(t.cwd.clone()))),
                menu::Entry::item("Copy path", "", Some(Message::CopyPath(full))),
                menu::Entry::item("Rename…", "double-click", Some(Message::TabRenameStart(tab))),
                menu::Entry::item("Mark as unread", "", (!t.unread).then_some(Message::MarkUnread(tab))),
            ]));
        }
        Message::CopyPath(p) => return Task::batch([iced::clipboard::write(p.clone()), app.toasts.push("Copied the path", p, false)]),
        Message::OpenFolder(p) => {
            app.overlay = None;
            if !p.is_dir() {
                return app.toasts.push("That folder is gone", p.display().to_string(), false);
            }
            return open_action(app, termcode_chat::open::Action::Folder(p));
        }
        Message::TabRenameStart(tab) => {
            app.overlay = None;
            let Some(t) = app.store.workspaces.iter().flat_map(|w| &w.tabs).find(|t| t.id == tab) else { return Task::none() };
            app.renaming = Some((tab, t.name.clone().unwrap_or_default()));
            return Task::batch([iced::widget::operation::focus(RENAME_ID), iced::widget::operation::select_all(RENAME_ID)]);
        }
        Message::RenameEdit(text) => {
            if let Some((_, t)) = &mut app.renaming {
                *t = text;
            }
        }
        Message::RenameCommit => {
            let Some((ws, text)) = app.renaming.clone() else { return Task::none() };
            // A tab (store ids are unique across workspaces and tabs): its name; empty clears it.
            if app.store.get(ws).is_none() {
                app.renaming = None;
                app.store.rename_tab(ws, &text);
                app.save();
                return Task::none();
            }
            // A bad name keeps the field open so it can be fixed.
            return match app.store.rename(ws, &text) {
                Ok(changed) => {
                    app.renaming = None;
                    app.save();
                    changed.map_or(Task::none(), |n| app.toasts.push(format!("Renamed to {n}"), "", false))
                }
                Err(e) => app.toasts.push(e.to_string(), "", false),
            };
        }
        Message::Enter => {
            if app.sessions.is_some() || app.rewind.is_some() {
                return Task::none();
            }
            // Enter waits for busy tabs; with none busy (any more, or only limit waits) it goes on.
            if app.confirm == Some(Confirm::Restart) {
                return update(app, if app.busy_tabs().is_empty() { Message::Confirmed } else { Message::RestartWhenIdle });
            }
            if app.confirm == Some(Confirm::Quit) {
                return update(app, if app.quit_stakes().0.is_empty() { Message::Confirmed } else { Message::QuitWhenIdle });
            }
            // Enter is the primary button: restart when idle.
            if app.confirm == Some(Confirm::ClaudeRestart) {
                return claude_update::update(app, claude_update::Msg::WhenIdle);
            }
            if app.confirm.is_some() {
                return update(app, Message::Confirmed);
            }
            if app.new_ws.is_some() {
                return update(app, Message::NewWsCreate);
            }
            if app.profile_dialog.is_some() {
                return update(app, Message::ProfileApply);
            }
            if app.shown.and_then(|id| app.chat_mut(id)).is_some_and(|s| s.card.is_some() || s.picker.is_some()) {
                return update(app, Message::CardKey(card::Key::Enter));
            }
            if let Some(id) = app.shown.filter(|&id| !app.running(id)) {
                return update(app, Message::Resume(id));
            }
        }
        Message::NewWsOpen => {
            app.overlay = None;
            app.renaming = None;
            app.new_ws = Some(modal::NewWorkspace::default());
            return iced::widget::operation::focus(modal::FOLDER_ID);
        }
        Message::NewWsFolder(s) | Message::NewWsPick(s) => {
            if let Some(f) = &mut app.new_ws {
                f.set_folder(s, &app.store);
            }
            return iced::widget::operation::focus(modal::FOLDER_ID);
        }
        Message::NewWsBrowse => {
            let Some(f) = app.new_ws.as_ref().filter(|_| !app.browsing) else { return Task::none() };
            app.browsing = true;
            // Starts in the typed folder when it exists, else in home.
            let home = modal::home();
            let typed = workspace::expand(f.folder.trim(), &home);
            let start = if !f.folder.trim().is_empty() && typed.is_dir() { typed } else { home.clone() };
            return off_thread(move || Some(Message::NewWsBrowsed(pick_folder(&start).map(|d| d.map(|d| workspace::tilde(&d, &home))))));
        }
        Message::FolderBrowsed(r) => {
            app.browsing = false;
            return match r {
                // The picker may have been closed meanwhile; the tab opens anyway, as asked.
                Ok(Some(dir)) => sessions_effect(app, sessions::Effect::Folder(dir)),
                Ok(None) => Task::none(),
                Err(why) => app.toasts.push("No folder picker", why, true),
            };
        }
        Message::NewWsBrowsed(r) => {
            app.browsing = false;
            match r {
                Ok(Some(folder)) => return update(app, Message::NewWsRecent(folder)),
                Ok(None) => {}
                Err(why) => {
                    if let Some(f) = &mut app.new_ws {
                        f.error = Some(why);
                    }
                }
            }
        }
        Message::NewWsRecent(s) => {
            if let Some(f) = &mut app.new_ws {
                f.set_folder(s, &app.store);
            }
            return iced::widget::operation::focus(modal::NAME_ID);
        }
        Message::NewWsName(s) => {
            if let Some(f) = &mut app.new_ws {
                f.set_name(s);
            }
        }
        Message::NewWsProfile(p) => {
            if let Some(f) = &mut app.new_ws {
                f.profile = p;
            }
        }
        Message::NewWsKey(key) => {
            if let Some(f) = &mut app.new_ws {
                match key {
                    Named::Tab => f.complete(&app.store),
                    k => f.step(k == Named::ArrowDown),
                }
            }
        }
        Message::NewWsSubmit => {
            if let Some(f) = &mut app.new_ws
                && !f.take_highlight(&app.store)
            {
                return update(app, Message::NewWsCreate);
            }
        }
        Message::NewWsCreate => {
            let Some(f) = &mut app.new_ws else { return Task::none() };
            let home = modal::home();
            match app.store.check_new(&f.folder, &f.name, &home) {
                Err(e) => f.error = Some(e.to_string()),
                Ok((path, name)) => {
                    let profile = f.profile;
                    app.new_ws = None;
                    let ws = app.store.create(&path, Some(&name));
                    // Before its tabs start: a shell takes the profile's scrollback at launch.
                    app.store.set_profile(ws, profile);
                    app.start_all(ws);
                    app.panel = true;
                    app.store.panel_shown = true;
                    app.show();
                    app.save();
                    return app.toasts.push(
                        format!("Created workspace {name}"),
                        format!("Opened Claude in {}. A shell is on + in the tab row.", workspace::tilde(&path, &home)),
                        false,
                    );
                }
            }
        }
        Message::Confirmed => match app.confirm.take() {
            Some(Confirm::Restart) => return app.restart_now(),
            Some(Confirm::Quit) => return app.quit_now(),
            Some(Confirm::Paste) => {
                if let Some((tab, text)) = app.paste_ask.take()
                    && let Some(term) = app.tabs.iter().find(|t| t.id == tab).and_then(Tab::term)
                {
                    term.paste(&text);
                }
            }
            Some(Confirm::Delete(ws)) => {
                let name = app.store.get(ws).map(|w| w.name.clone()).unwrap_or_default();
                let ids = app.tabs_of(ws);
                app.stop(|t| ids.contains(&t));
                app.splits.retain(|t, _| !ids.contains(t));
                app.store.delete(ws);
                app.shown = None;
                app.show();
                app.save();
                return app.toasts.push(format!("Deleted workspace {name}"), "No files were touched.", false);
            }
            Some(Confirm::TerminateWorkspace(ws)) => return update(app, Message::TerminateWorkspace(ws)),
            Some(Confirm::CloseTab(id)) => return app.close(id),
            Some(Confirm::CloseWorkspace(ws)) => return app.close_workspace(ws),
            Some(Confirm::McpAdd) => return update(app, Message::McpSet(true)),
            Some(Confirm::TerminateAll) => {
                let n = app.stop(|_| true);
                app.splits.clear();
                return app.toasts.push(format!("Stopped {n} {}", plural(n, "session")), "", false);
            }
            Some(Confirm::ClaudeRestart) => return claude_update::update(app, claude_update::Msg::Anyway),
            Some(Confirm::GuardStop(id)) => {
                let name = memguard::label(app, id);
                memguard::stop_tab(app, id);
                return app.toasts.push(format!("Stopped {name}"), "The tab stays. Press Enter in it to start it again.", false);
            }
            Some(Confirm::DiscardMarks) => app.annot = None,
            None => {}
        },
        Message::ShowTab(ws, i) => {
            app.renaming = None;
            app.store.switch(ws);
            app.select(i);
        }
        Message::TogglePanel => {
            app.panel = !app.panel;
            app.renaming = None;
            app.store.panel_shown = app.panel;
            app.save();
        }
        Message::ResizeStart => app.resizing = true,
        // Pointer x is in zoomed units, like the panel width.
        Message::ResizeTo(x) => app.panel_w = (x - STRIP_W).clamp(PANEL_MIN, PANEL_MAX),
        // Every button release ends up here; save only after a drag.
        Message::ResizeEnd if app.resizing => {
            app.resizing = false;
            app.store.panel_width = Some(app.panel_w);
            app.save();
        }
        Message::ResizeEnd => {}
        Message::ResizeReset => {
            app.panel_w = PANEL_W;
            app.store.panel_width = None;
            app.save();
        }
        // Over the image viewer, Ctrl+= / Ctrl+- / Ctrl+0 zoom the image, not the app.
        Message::Zoom(d) if app.annot.is_some() => {
            let by = if d > 0 { annotate::ZOOM_STEP } else { 1.0 / annotate::ZOOM_STEP };
            return update(app, Message::Annotate(annotate::Msg::ZoomAt(by, (0.0, 0.0))));
        }
        Message::ZoomReset if app.annot.is_some() => return update(app, Message::Annotate(annotate::Msg::Fit)),
        Message::Zoom(d) => {
            app.set_zoom(view::zoom_step((app.zoom * 100.0).round() as u32, d) as f32 / 100.0);
            app.zoom_custom = true;
            app.config.zoom = Some((app.zoom * 100.0).round() as u32);
            app.save_config();
            return app.show_zoom_tip();
        }
        Message::ZoomReset => {
            app.set_zoom(app.default_zoom);
            app.zoom_custom = false;
            app.config.zoom = None;
            app.save_config();
            return app.show_zoom_tip();
        }
        Message::ZoomTipTick => {
            let age = app.zoom_tip.map_or(ZOOM_TIP_FADE, |t| t.elapsed());
            if age >= ZOOM_TIP_FADE {
                app.zoom_tip = None;
            } else if age >= ZOOM_TIP_SHOW {
                return toast::after(std::time::Duration::from_millis(40), Message::ZoomTipTick);
            }
        }
        // Its size before any Resized (none comes for the first size), in the boot zoom's units.
        Message::Opened(id, size) => {
            app.width = size.width * app.zoom;
            app.height = size.height * app.zoom;
            return Task::batch([window::scale_factor(id).map(Message::OsScale), window::monitor_size(id).map(Message::Monitor)]);
        }
        Message::OsScale(s) => {
            app.os_scale = s;
            app.update_default_zoom();
        }
        Message::Monitor(size) => {
            // iced reports the monitor in our zoomed units; undo the zoom to get OS-scaled pixels.
            // Unknown or bogus sizes (some nested servers report 1x1) count as a 1920-px screen.
            app.monitor_w = Some(size.map(|s| s.width * app.zoom).filter(|w| *w >= 640.0).unwrap_or(1920.0));
            app.update_default_zoom();
        }
        // iced reports sizes in the current zoom's units, and nothing when the zoom changes.
        Message::Resized(size) => {
            app.width = size.width * app.zoom;
            app.height = size.height * app.zoom;
        }
        Message::Appearance(a) => {
            app.config.theme = a;
            app.save_config();
            return app.appearance_changed();
        }
        Message::SystemTheme(mode) => {
            if mode != iced::theme::Mode::None {
                app.system_mode = mode;
                app.apply_theme();
            }
        }
        Message::WindowFocus(f) => {
            // The desktop may have switched light / dark while we were away.
            if f && app.config.theme == Appearance::System {
                app.later.push(off_thread(|| theme::system_mode().map(Message::SystemTheme)));
            }
            // Claude Code may have updated while the window was away.
            if f {
                let read = claude_update::focused(app);
                app.later.push(read);
            }
            app.window_focused = f;
            // Back in the window: files may have changed outside throbac (a git pull).
            if f {
                app.docs.due = true;
            }
            // A held Space's release can't arrive in another window.
            if !f {
                voice::left(app, true);
            }
            if !f && let Some(a) = app.alert.as_mut() {
                a.blur();
            }
            if f && let Some(id) = app.shown {
                app.calm(|a| a.focus(id));
            }
            if let Some(term) = app.tabs.iter().find(|t| Some(t.id) == app.shown).and_then(Tab::term) {
                term.focus(f);
            }
        }
    }
    Task::none()
}

fn subscription(app: &App) -> Subscription<Message> {
    let resize = if app.resizing {
        iced::event::listen_with(|event, _, _| match event {
            Event::Mouse(iced::mouse::Event::CursorMoved { position }) => Some(Message::ResizeTo(position.x)),
            Event::Mouse(iced::mouse::Event::ButtonReleased(_)) => Some(Message::ResizeEnd),
            _ => None,
        })
    } else {
        Subscription::none()
    };
    // Tab / ↑ / ↓ drive the New workspace completions (text_input ignores them).
    let form = if app.new_ws.is_some() {
        iced::event::listen_with(|event, _, _| match event {
            Event::Keyboard(iced::keyboard::Event::KeyPressed { key, modified_key, .. }) => match typed(&key, &modified_key) {
                Key::Named(k @ (Named::Tab | Named::ArrowUp | Named::ArrowDown)) => Some(Message::NewWsKey(k)),
                _ => None,
            },
            _ => None,
        })
    } else {
        Subscription::none()
    };
    // ← / → move through the profile dialog's profiles.
    let profile_keys = if app.profile_dialog.is_some() {
        iced::event::listen_with(|event, _, _| match event {
            Event::Keyboard(iced::keyboard::Event::KeyPressed { key, modified_key, .. }) => match typed(&key, &modified_key) {
                Key::Named(Named::ArrowLeft) => Some(Message::ProfileStep(-1)),
                Key::Named(Named::ArrowRight) => Some(Message::ProfileStep(1)),
                _ => None,
            },
            _ => None,
        })
    } else {
        Subscription::none()
    };
    // ↑ / ↓ move the palette's highlight (its text_input ignores them).
    let palette = if app.palette.is_some() {
        iced::event::listen_with(|event, _, _| match event {
            Event::Keyboard(iced::keyboard::Event::KeyPressed { key, modified_key, .. }) => match typed(&key, &modified_key) {
                Key::Named(Named::ArrowUp) => Some(Message::PaletteStep(-1)),
                Key::Named(Named::ArrowDown) => Some(Message::PaletteStep(1)),
                _ => None,
            },
            _ => None,
        })
    } else {
        Subscription::none()
    };
    // The sessions picker's keys (↑ ↓ Enter Ctrl+Enter Esc), whatever has focus, as the palette.
    let picker_keys = if app.sessions.is_some() {
        iced::event::listen_with(|event, _, _| match event {
            Event::Keyboard(iced::keyboard::Event::KeyPressed { key, modified_key, modifiers, .. }) => {
                sessions::on_key(&typed(&key, &modified_key), modifiers).map(Message::Sessions)
            }
            _ => None,
        })
    } else {
        Subscription::none()
    };
    // A press while the shown tab's model picker is open: outside the picker, it closes.
    let picker_open = app
        .shown
        .and_then(|id| app.tabs.iter().find(|t| t.id == id))
        .is_some_and(|t| matches!(&t.body, Body::Chat(s) if s.picker.is_some()));
    let picker_press = if picker_open {
        iced::event::listen_with(|event, _, _| match event {
            Event::Mouse(iced::mouse::Event::ButtonPressed(_)) => Some(Message::PickerPress),
            _ => None,
        })
    } else {
        Subscription::none()
    };
    // The rewind's ↑ ↓ Enter (its Esc is Message::Escape): nothing has focus while it's open.
    let rewind_keys = if app.rewind.is_some() {
        iced::event::listen_with(|event, _, _| match event {
            Event::Keyboard(iced::keyboard::Event::KeyPressed { key, modified_key, modifiers, .. }) => {
                rewind::on_key(&typed(&key, &modified_key), modifiers).map(Message::Rewind)
            }
            _ => None,
        })
    } else {
        Subscription::none()
    };
    // A sidebar text drag: the pointer and the release, only while one is pending.
    let drag = if app.drag.is_some() {
        iced::event::listen_with(|event, _, _| match event {
            Event::Mouse(iced::mouse::Event::CursorMoved { position }) => Some(Message::DragMove(position)),
            Event::Mouse(iced::mouse::Event::ButtonReleased(iced::mouse::Button::Left)) => Some(Message::DragEnd),
            _ => None,
        })
    } else {
        Subscription::none()
    };
    // The annotator's tool keys, when no note field took them (and not behind its question).
    let annot_keys = if app.annot.is_some() && app.confirm != Some(Confirm::DiscardMarks) {
        iced::event::listen_with(|event, status, _| match event {
            Event::Keyboard(iced::keyboard::Event::KeyPressed { key, modified_key, modifiers, .. })
                if status == iced::event::Status::Ignored =>
            {
                annotate::on_key(&typed(&key, &modified_key), modifiers).map(Message::Annotate)
            }
            _ => None,
        })
    } else {
        Subscription::none()
    };
    // Holding Space in a chat input talks (voice.rs): its key repeat and its release.
    let space = if app.config.voice {
        iced::event::listen_with(|event, _, _| match event {
            Event::Keyboard(iced::keyboard::Event::KeyPressed { key: Key::Named(Named::Space), repeat: true, .. }) => {
                Some(Message::SpaceRepeat)
            }
            Event::Keyboard(iced::keyboard::Event::KeyReleased { key: Key::Named(Named::Space), .. }) => Some(Message::SpaceUp),
            _ => None,
        })
    } else {
        Subscription::none()
    };
    // Shift, for Enter in the find bar (its submit doesn't say).
    let find_mods = if app.find.is_some() {
        iced::event::listen_with(|event, _, _| match event {
            Event::Keyboard(iced::keyboard::Event::ModifiersChanged(m)) => Some(Message::Find(find::Msg::Mods(m))),
            _ => None,
        })
    } else {
        Subscription::none()
    };
    Subscription::batch([
        space,
        annot_keys,
        resize,
        form,
        profile_keys,
        find_mods,
        palette,
        picker_keys,
        picker_press,
        rewind_keys,
        drag,
        Subscription::run(ticks),
        // Resource figures, always: the memory guard and its heartbeat use them (memguard.rs).
        Subscription::run(resources::stream),
        // The whole PC's figures for the Resources view's summary, only while it shows.
        if app.resources_open { Subscription::run(resources::pc_stream) } else { Subscription::none() },
        app.sidebar.subscription().map(Message::Sidebar),
        // The window's close button asks first (exit_on_close_request is off).
        window::close_requests().map(|_| Message::QuitAsk),
        if app.alert.is_some() {
            iced::event::listen_with(|event, _, _| match event {
                Event::Keyboard(iced::keyboard::Event::KeyPressed { .. }) | Event::Mouse(iced::mouse::Event::ButtonPressed(_)) => {
                    Some(Message::UserInput)
                }
                _ => None,
            })
        } else {
            Subscription::none()
        },
        iced::event::listen_with(|event, status, id| match event {
            // Only noted (control.rs won't switch tabs under someone typing), then handled below.
            Event::Keyboard(iced::keyboard::Event::KeyPressed { .. }) if control::key_pressed() => None,
            Event::Window(window::Event::Opened { size, .. }) => Some(Message::Opened(id, size)),
            Event::Window(window::Event::Focused) => Some(Message::WindowFocus(true)),
            Event::Window(window::Event::Unfocused) => Some(Message::WindowFocus(false)),
            Event::Window(window::Event::Rescaled(s)) => Some(Message::OsScale(s)),
            Event::Window(window::Event::Resized(size)) => Some(Message::Resized(size)),
            Event::Window(window::Event::FileDropped(path)) => Some(Message::FileDropped(path)),
            Event::Window(window::Event::FileHovered(_)) => Some(Message::FilesHover(true)),
            Event::Window(window::Event::FilesHoveredLeft) => Some(Message::FilesHover(false)),
            // Remembered for placing menus, without a message (no view rebuild per move).
            Event::Mouse(iced::mouse::Event::CursorMoved { position }) => {
                menu::track_pointer(position);
                None
            }
            Event::Keyboard(iced::keyboard::Event::KeyPressed { key: Key::Named(Named::Enter), .. })
                if status == iced::event::Status::Ignored =>
            {
                Some(Message::Enter)
            }
            // App shortcuts no widget took (chat view, stopped tab); the terminal and the chat
            // input handle and capture their own. Plain digits and arrows go to a card, if any.
            Event::Keyboard(iced::keyboard::Event::KeyPressed { key, modified_key, modifiers, physical_key, .. })
                if status == iced::event::Status::Ignored =>
            {
                let key = typed(&key, &modified_key);
                let latin = key.to_latin(physical_key).map(|c| c.to_ascii_lowercase());
                shortcut(&key, latin, modifiers).or_else(|| {
                    // `key` is without Shift ("/" on a US layout); "?" is the shifted key.
                    if modified_key.as_ref() == Key::Character("?") && !modifiers.control() && !modifiers.alt() {
                        return Some(Message::Guide);
                    }
                    // Ctrl+F with nothing focused (a click in the chat): find, in a chat.
                    if modifiers.control() && !modifiers.shift() && !modifiers.alt() && latin == Some('f') {
                        return Some(Message::Find(find::Msg::Open(false)));
                    }
                    if modifiers.control() && !modifiers.shift() && !modifiers.alt() && latin == Some('g') {
                        return Some(Message::Goto(goto::Msg::Open(false)));
                    }
                    // Ctrl+V with no field focused: an image for the Assets tab, when it shows.
                    if modifiers.control() && !modifiers.shift() && !modifiers.alt() && latin == Some('v') {
                        return Some(Message::PasteKey);
                    }
                    if !modifiers.is_empty() {
                        return None;
                    }
                    let k = match key.as_ref() {
                        Key::Named(Named::Escape) => return Some(Message::Escape),
                        Key::Named(Named::ArrowUp) => card::Key::Up,
                        Key::Named(Named::ArrowDown) => card::Key::Down,
                        Key::Named(Named::ArrowLeft) => card::Key::Left,
                        Key::Named(Named::ArrowRight) => card::Key::Right,
                        _ => card::Key::Pick(latin.and_then(|c| c.to_digit(10)).filter(|&d| d > 0)? as usize),
                    };
                    Some(Message::CardKey(k))
                })
            }
            Event::Keyboard(iced::keyboard::Event::KeyReleased { key: Key::Named(Named::Escape), .. }) => Some(Message::EscUp),
            // Also when captured: the rename field takes Esc. Cancel is a no-op when nothing is open
            // and never answers a card (an Esc that cleared a selection or left the input).
            Event::Keyboard(iced::keyboard::Event::KeyPressed { key: Key::Named(Named::Escape), .. }) => Some(Message::Cancel),
            _ => None,
        }),
        if app.config.theme == Appearance::System { iced::system::theme_changes().map(Message::SystemTheme) } else { Subscription::none() },
    ])
}

fn plural(n: usize, word: &str) -> String {
    if n == 1 { word.to_owned() } else { format!("{word}s") }
}

/// How a tab resumes, for the stop bar and toasts.
fn how(t: &workspace::Tab) -> String {
    match &t.kind {
        Kind::Claude(c) => format!("claude --resume {}", c.session_id),
        Kind::Shell => format!("shell in {}", t.cwd.display()),
    }
}

/// The window: the screen with toasts laid over it.
fn view(app: &App) -> Element<'_, Message> {
    let mut layers = iced::widget::Stack::new().push(column![screen(app), status_line(app)]);
    // While Resources shows, its question and menus go over it (below).
    if let Some(c) = app.confirm.filter(|c| *c != Confirm::DiscardMarks && !app.resources_open && app.settings.is_none()) {
        layers = layers.push(confirm_dialog(app, c));
    }
    if let Some(f) = &app.new_ws {
        let buttons = vec![
            modal::action("Cancel", Message::Cancel, modal::Kind::Plain),
            modal::action("From sessions…", Message::SessionsOpen(sessions::Mode::Multi), modal::Kind::Plain),
            modal::action("Create workspace", Message::NewWsCreate, modal::Kind::Primary),
        ];
        layers = layers.push(modal::small("New workspace".into(), f.view(&app.store, app.browsing), buttons));
    }
    if let Some((ws, picked)) = app.profile_dialog {
        layers = layers.push(profile_dialog(app, ws, picked));
    }
    if let Some(p) = &app.sessions {
        layers = layers.push(p.view(&session_marks(app), app.browsing).map(Message::Sessions));
    }
    if let Some(r) = &app.rewind {
        let cwd = app.store.workspaces.iter().flat_map(|w| &w.tabs).find(|t| t.id == r.tab).map_or(Path::new(""), |t| t.cwd.as_path());
        layers = layers.push(r.view(app.live(r.tab) != Live::Quiet, cwd, termcode_chat::usage::now()));
    }
    if let Some(w) = &app.wake {
        layers = layers.push(wake_dialog(app, w));
    }
    if let Some(m) = app.overlay.as_ref().filter(|_| !app.resources_open) {
        layers = layers.push(m.view(app.win()));
    }
    // The markdown panel widened: over the window, a margin of the dimmed app round it; a
    // click on that margin docks it again.
    if let Some(md) = app.md.as_ref().filter(|m| m.place == panels::Place::Wide) {
        let card = container(md.view(&panels_ctx(app), Message::Md)).width(Length::Fill).height(Length::Fill).style(|_| container::Style {
            border: Border { color: p().border_hi, width: 1.0, radius: shape().surface.into() },
            ..fill(p().panel)
        });
        let pad = (app.win().width * 0.04).clamp(16.0, 56.0);
        layers = layers.push(
            mouse_area(
                container(iced::widget::opaque(card))
                    .padding(iced::Padding { top: pad * 0.6, right: pad, bottom: pad * 0.6, left: pad })
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .style(|_| fill(p().scrim)),
            )
            .on_press(Message::Md(panels::MdMsg::Place(panels::Place::Docked)))
            .interaction(iced::mouse::Interaction::Idle),
        );
    }
    if let Some(d) = app.md.as_ref().and_then(|p| p.dialog(Message::Md)) {
        layers = layers.push(d);
    }
    if let Some(p) = &app.settings {
        layers = layers.push(settings_ctx(app, |ctx| p.view(ctx)).map(Message::Settings));
        // A question asked from Settings (adding the MCP server) goes over it.
        if let Some(c) = app.confirm.filter(|c| *c != Confirm::DiscardMarks && !app.resources_open) {
            layers = layers.push(confirm_dialog(app, c));
        }
    }
    // Its row and header menus and its Stop… question open over it.
    if app.resources_open {
        layers = layers.push(resources::view(app));
        if let Some(c) = app.confirm.filter(|c| *c != Confirm::DiscardMarks) {
            layers = layers.push(confirm_dialog(app, c));
        }
        if let Some(m) = &app.overlay {
            layers = layers.push(m.view(app.win()));
        }
    }
    if app.guide {
        layers = layers.push(guide::view(app.win().height));
    }
    if let Some(Drag { carry, at: Some(at), .. }) = &app.drag {
        let dragged = match carry {
            Carry::Text(t) => t.clone(),
            Carry::Assets(a) if a.len() > 1 => format!("{} assets", a.len()),
            Carry::Assets(a) => a.first().map(sidebar::asset_label).unwrap_or_default(),
            Carry::Workspace(ws) => app.store.get(*ws).map(|w| w.name.clone()).unwrap_or_default(),
            Carry::Tab(tab, _) => app
                .store
                .workspaces
                .iter()
                .flat_map(|w| &w.tabs)
                .find(|t| t.id == *tab)
                .map(|t| tab_name(t, &modal::home()))
                .unwrap_or_default(),
        };
        let label = container(text(termcode_chat::sidebar::label(&dragged, 40)).size(12).color(p().strong).wrapping(text::Wrapping::None))
            .padding([3, 8])
            .style(|_| container::Style {
                border: Border { color: p().border_hi, width: 1.0, radius: shape().control.into() },
                ..fill(p().element)
            });
        layers = layers.push(column![Space::new().height(at.y + 14.0), row![Space::new().width(at.x + 12.0), label]]);
    }
    if let Some(a) = &app.annot {
        layers = layers.push(annotate::view(a));
    }
    // Over the annotator, which is opaque and would hide the usual confirm layer.
    if app.confirm == Some(Confirm::DiscardMarks) {
        layers = layers.push(confirm_dialog(app, Confirm::DiscardMarks));
    }
    if let Some(w) = &app.whatsnew {
        layers = layers.push(w.view(app.win(), w.target().and_then(|t| spot_rect(app, t))));
    }
    if let Some((q, cur)) = &app.palette {
        layers = layers.push(palette_view(app, q, *cur));
    }
    if let Some(pp) = &app.popup {
        layers = layers.push(popup_view(app, pp));
    }
    // Over everything but the toasts: nothing below starts until it is answered.
    if let Some(pr) = &app.crash {
        layers = layers.push(crash::view(app, pr));
    }
    if let Some(toasts) = app.toasts.view() {
        layers = layers.push(toasts);
    }
    if let Some(born) = app.zoom_tip {
        // A fill box (white in throbac), UI 15/700, 60 px from the top; fades over 250 ms after 900 ms.
        let a = 1.0 - (born.elapsed().saturating_sub(ZOOM_TIP_SHOW).as_secs_f32() / 0.25).clamp(0.0, 1.0);
        let label = text(format!("{}%", (app.zoom * 100.0).round())).size(15).font(Font { weight: Weight::Bold, ..UI_FONT });
        let tip = container(label.color(Color { a, ..p().on_fill }))
            .padding([6, 14])
            .style(move |_| rounded(Color { a, ..p().fill }, shape().control));
        layers = layers
            .push(container(tip).width(Length::Fill).align_x(Alignment::Center).padding(iced::Padding { top: 60.0, ..Default::default() }));
    }
    layers.into()
}

/// The pop-up Claude: a panel over a scrim, its terminal filling it. Only × and Close end it (a
/// click on the scrim doesn't: it may be mid-login); Esc is its Claude's.
fn popup_view<'a>(app: &'a App, pp: &'a Popup) -> Element<'a, Message> {
    let close_x = button(text("×").size(20)).padding([0, 6]).on_press(Message::PopupClose).style(|_, status| button::Style {
        background: None,
        text_color: if status == button::Status::Hovered { p().strong } else { p().dim },
        ..button::Style::default()
    });
    let folder = app
        .store
        .workspaces
        .iter()
        .flat_map(|w| &w.tabs)
        .find(|t| t.id == pp.tab)
        .map(|t| short_path(&t.cwd, &modal::home()))
        .unwrap_or_default();
    let title = text(pp.cmd.clone()).size(17).font(Font { weight: Weight::Semibold, ..UI_FONT }).color(p().strong);
    let note = text(pp.note.replace("{folder}", &folder)).size(12).color(p().dim);
    let head = row![column![title, note].spacing(2), Space::new().width(Length::Fill), close_x]
        .align_y(Alignment::Center)
        .padding(iced::Padding { top: 12.0, right: 16.0, bottom: 10.0, left: 18.0 });
    let rule = || container(Space::new()).width(Length::Fill).height(1).style(|_| fill(p().border));
    let term = TermView {
        term: &pp.term,
        frac: &pp.frac,
        sel: &pp.sel,
        scale: app.os_scale * app.zoom,
        timing: None,
        keys: true,
        window_focused: app.window_focused,
        found: None,
        modal: true,
        claude: true,
        focus_id: terminal::TERM_ID,
    };
    let body = container(term).width(Length::Fill).height(Length::Fill).padding([6, 8]);
    let hint = text("Esc goes to Claude; close here when you're done.").size(12).color(p().dim);
    let foot = row![hint, Space::new().width(Length::Fill), modal::action("Close", Message::PopupClose, modal::Kind::Plain)]
        .align_y(Alignment::Center)
        .padding(iced::Padding { top: 10.0, right: 16.0, bottom: 12.0, left: 18.0 });
    let card = container(column![head, rule(), body, rule(), foot]).width(Length::Fill).height(Length::Fill).style(|_| container::Style {
        border: Border { color: p().border_hi, width: 1.0, radius: shape().surface.into() },
        ..fill(p().panel)
    });
    // Opaque all over: a click on the scrim reaches nothing under it.
    iced::widget::opaque(container(card).width(Length::Fill).height(Length::Fill).padding([40, 56]).style(|_| fill(p().scrim)))
}

/// The centre column's width (between the workspace panel and the sidebar), in zoomed units.
fn centre_width(app: &App) -> f32 {
    // The panel, or (hidden) the strip that brings it back.
    let mut width = app.width / app.zoom - if app.panel { app.panel_w + HANDLE_W + 1.0 } else { STRIP_W + 1.0 };
    if app.sidebar.open {
        width -= app.sidebar.width + sidebar::HANDLE_W + 1.0;
    }
    // The markdown panel docks beside the main area at 46% (with_side).
    if app.md.as_ref().is_some_and(|p| p.place == panels::Place::Docked) {
        width *= 0.54;
    }
    width
}

/// The tab row's right end: Update while there is one,
/// Commands (the palette), View ▾, Settings, ?. With its width, for the tab titles' budget.
fn row_end(app: &App) -> (Element<'_, Message>, f32) {
    // UI 12 is about 6.6 px a character; buttons pad 8 on each side.
    let est = |label: &str| label.chars().count() as f32 * 6.6 + 16.0;
    let label = |l: &'static str| text(l).size(12).wrapping(text::Wrapping::None);
    let ib = |l: &'static str, on: Message| button(label(l)).padding([3, 8]).on_press(on).style(|_, status| flat(p().panel, status));
    let mut items = row![].spacing(2).align_y(Alignment::Center);
    let mut w = 14.0; // pad 0 8 0 6
    let upd = match app.upd {
        Upd::Available(_) => Some(("Update", Some(Message::UpdateMenu))),
        Upd::Running => Some(("Updating…", None)),
        Upd::Ready => Some(("Restart", Some(Message::RestartApp))),
        Upd::Unchecked | Upd::Current | Upd::Failed(_) => None,
    };
    // Claude Code's own update: "Claude Code 2.1.335 available" (its menu runs claude update).
    let cc =
        app.cc.available().map(|v| if app.cc.updating { "Updating Claude Code…".to_owned() } else { format!("Claude Code {v} available") });
    if let Some(label) = cc {
        w += est(&label) + 6.0;
        let on = (!app.cc.updating).then_some(Message::Cc(claude_update::Msg::Menu));
        let b = button(text(label).size(12).wrapping(text::Wrapping::None)).padding([3, 8]).on_press_maybe(on).style(|_, status| {
            button::Style {
                border: Border {
                    color: if status == button::Status::Hovered { p().hover_edge } else { p().ok },
                    width: 1.0,
                    radius: shape().control.into(),
                },
                text_color: p().strong,
                ..flat(p().panel, status)
            }
        });
        items = items.push(b);
    }
    if let Some((label, on)) = upd {
        let b = button(text(label).size(12).font(Font { weight: Weight::Bold, ..UI_FONT }).wrapping(text::Wrapping::None))
            .padding([3, 8])
            .on_press_maybe(on)
            .style(|_, status| button::Style {
                border: Border {
                    color: if status == button::Status::Hovered { p().hover_edge } else { p().border_hi },
                    width: 1.0,
                    radius: shape().control.into(),
                },
                text_color: p().strong,
                ..flat(p().panel, status)
            });
        items = items.push(b);
        w += est(label) + 6.0;
    }
    // Narrow (the markdown panel open, a small window): Commands, View, Settings and ? fold into
    // ⋯ (its View list has the command palette).
    let centre = centre_width(app);
    let buttons: &[(&'static str, Message)] = if centre < 400.0 {
        &[("⋯", Message::MoreMenu)]
    } else {
        &[
            ("Commands", Message::PaletteOpen),
            ("View ▾", Message::ViewMenu),
            ("Settings", Message::OpenSettings(settings::View::Main)),
            ("?", Message::Guide),
        ]
    };
    for (label, on) in buttons {
        let b = ib(label, on.clone());
        // Commands: a flat button like the rest; its keys on hover.
        items = items.push(if matches!(on, Message::PaletteOpen) { path_tip(b, "Search commands  Ctrl+Shift+P".into()) } else { b.into() });
        w += est(label) + 2.0;
    }
    (
        container(items)
            .padding(iced::Padding { left: 6.0, right: 8.0, ..Default::default() })
            .height(Length::Fill)
            .align_y(Alignment::Center)
            .into(),
        w,
    )
}

/// View ▾, with the actions the app has. ✔ marks what is on.
fn view_menu(app: &App) -> Vec<menu::Entry> {
    use menu::Entry;
    let on = |b: bool, keys: &str| if b { format!("✔ {keys}") } else { keys.to_owned() };
    let claude = app.row().iter().find(|t| Some(t.id) == app.shown).and_then(|t| match &t.kind {
        Kind::Claude(c) => Some((t.id, c.view)),
        Kind::Shell => None,
    });
    let view = |v: workspace::View| claude.filter(|(_, cur)| *cur != v).map(|(id, _)| Message::SetView(id, v));
    // The shown tab's split: Some(below).
    let split = app.shown.and_then(|id| app.splits.get(&id)).map(|s| s.down);
    let mut entries = vec![
        Entry::item("Workspace panel", on(app.panel, "Ctrl+Shift+E"), Some(Message::TogglePanel)),
        Entry::item("Workspace header", on(app.store.header_shown, ""), Some(Message::ToggleHeader)),
        Entry::item("Sidebar", on(app.sidebar.open, "Ctrl+Alt+B"), Some(Message::Sidebar(sidebar::Msg::Toggle))),
        Entry::item("Resources…", "", Some(Message::ResourcesOpen)),
    ];
    // The sidebar's tabs, as the sidebar names them.
    entries.extend(sidebar::Panel::ALL.into_iter().map(|p| {
        let keys = if p == sidebar::Panel::Btw { "Ctrl+Shift+B" } else { "" };
        Entry::item(
            format!("   {}", p.label()),
            on(app.sidebar.open && app.sidebar.panel == p, keys),
            Some(Message::Sidebar(sidebar::Msg::Show(p))),
        )
    }));
    entries.extend([
        Entry::Sep,
        Entry::item("Chat view", on(claude.is_some_and(|(_, v)| v == workspace::View::Chat), ""), view(workspace::View::Chat)),
        Entry::item(
            "Native view",
            on(claude.is_some_and(|(_, v)| v == workspace::View::Native), "Ctrl+Shift+M"),
            view(workspace::View::Native),
        ),
        Entry::item(
            "Restart all Claude tabs on new version",
            "",
            (!claude_update::outdated_tabs(app).is_empty()).then_some(Message::Cc(claude_update::Msg::RestartAll)),
        ),
        Entry::Sep,
        Entry::item("Split right", on(split.is_some_and(|down| !down), "Ctrl+\\"), app.shown.map(|_| Message::Split(false))),
        Entry::item("Split down", on(split == Some(true), ""), app.shown.map(|_| Message::Split(true))),
        Entry::item("Close split", "", app.shown.filter(|_| split.is_some()).map(Message::SplitClose)),
        Entry::item("Go to line…", "Ctrl+G", app.shown.map(|_| Message::Goto(goto::Msg::Open(true)))),
        Entry::Sep,
        Entry::item("Next tab", "Alt+Shift+→", Some(Message::Step(1))),
        Entry::item("Previous tab", "Alt+Shift+←", Some(Message::Step(-1))),
        Entry::item("Next workspace", "Alt+Shift+↓", Some(Message::WorkspaceStep(1))),
        Entry::item("Previous workspace", "Alt+Shift+↑", Some(Message::WorkspaceStep(-1))),
        Entry::Sep,
        Entry::item("Zoom in", "Ctrl+=", Some(Message::Zoom(1))),
        Entry::item("Zoom out", "Ctrl+-", Some(Message::Zoom(-1))),
        Entry::item(format!("Reset zoom ({}%)", (app.zoom * 100.0).round()), "Ctrl+0", Some(Message::ZoomReset)),
        Entry::Sep,
        Entry::item("Command palette…", "Ctrl+Shift+P", Some(Message::PaletteOpen)),
        Entry::item("Guide", "?", Some(Message::Guide)),
        Entry::item("What's new", "", Some(Message::WhatsNewOpen)),
        Entry::item("Welcome tour", "", Some(Message::TourOpen)),
    ]);
    entries
}

fn screen(app: &App) -> Element<'_, Message> {
    // The tabs get the row's width left of its right end, measured (not estimated).
    let (end, _) = row_end(app);
    let strip = iced::widget::responsive(move |size| tab_strip(app, size.width)).width(Length::Fill).height(Length::Fill);
    let tab_row = row![strip, end];
    let tab_row = container(tab_row.height(Length::Fill)).width(Length::Fill).height(TAB_ROW_HEIGHT).style(|_| fill(p().panel));
    let line = container(Space::new()).width(Length::Fill).height(1).style(|_| fill(p().border));
    let mut head = column![];
    if let Some(h) = ws_header(app) {
        head = head.push(h);
    }
    let mut head = head.push(tab_row).push(line);
    if let Some(t) = app.row().iter().find(|t| Some(t.id) == app.shown && matches!(t.kind, Kind::Claude(_))) {
        head = head.push(tab_header(app, t));
    }
    let Some(tab) = app.tabs.iter().find(|t| Some(t.id) == app.shown) else {
        let stopped = app.row().iter().find(|t| Some(t.id) == app.shown).map(stop_bar);
        // The stop bar sits at the bottom of the pane.
        let mut col = head.push(Space::new().height(Length::Fill));
        if let Some(bar) = stopped {
            col = col.push(bar);
        }
        return with_panel(app, with_side(app, container(col).width(Length::Fill).height(Length::Fill).style(|_| fill(p().bg)).into()));
    };
    let keys = view_keys(app);
    let scale = app.os_scale * app.zoom;
    // The find bar lies over the tab's top right (always a layer, so the tree stays the same).
    let found = app.find.as_ref().filter(|f| f.tab == tab.id);
    let body: Element<'_, Message> = match &tab.body {
        Body::Term(term) => {
            let found = found.map(|f| (f.term.as_slice(), f.cur));
            let claude = app.store.workspaces.iter().flat_map(|w| &w.tabs).any(|t| t.id == tab.id && matches!(t.kind, Kind::Claude(_)));
            let view = TermView {
                term,
                frac: &tab.frac,
                sel: &tab.sel,
                scale,
                timing: app.timing.as_ref(),
                keys,
                window_focused: app.window_focused,
                found,
                modal: false,
                claude,
                focus_id: terminal::TERM_ID,
            };
            iced::widget::Stack::new()
                .push(view)
                .push(find::bar(app.find.as_ref().filter(|f| f.tab == tab.id)))
                .push(goto::bar(app, tab.id))
                .into()
        }
        Body::Chat(session) => {
            let picked =
                (app.sidebar.open && app.sidebar.panel == sidebar::Panel::Steps).then(|| session.shown_steps().map(|v| v.turn)).flatten();
            let source = chat::Source::Chat {
                doc: &session.doc,
                conv: &session.chat.conv,
                marks: bookmarked(app, tab.id, session),
                found: found.map(|f| (f.chat.as_slice(), f.cur)),
                picked,
                side: false,
            };
            let view = iced::widget::Stack::new()
                .push(chat::ChatView { pane: &session.pane, source, scale, keys })
                .push(find::bar(found))
                .push(goto::bar(app, tab.id));
            column![view, chat::dock(tab.id, session, scale, app.limit_strip(tab.id), voice::mic(app, tab.id))].into()
        }
    };
    let body = with_split(app, tab.id, body, scale, keys);
    with_panel(app, with_side(app, head.push(body).into()))
}

/// Tab `id`'s view with its split, if it has one: the shell beside it (or below), under a slim
/// head with its folder, a button to turn it and ×. The tab's own view keeps 3/5.
fn with_split<'a>(app: &'a App, id: u64, main: Element<'a, Message>, scale: f32, keys: bool) -> Element<'a, Message> {
    let Some(sp) = app.splits.get(&id) else { return main };
    let view = TermView {
        term: &sp.term,
        frac: &sp.frac,
        sel: &sp.sel,
        scale,
        timing: None,
        keys,
        window_focused: app.window_focused,
        found: None,
        modal: false,
        claude: false,
        focus_id: terminal::SPLIT_ID,
    };
    let small = |label: &'static str, m: Message| {
        button(text(label).size(11.5).font(UI_FONT).shaping(text::Shaping::Advanced)).padding([1, 7]).on_press(m).style(|_, status| {
            button::Style {
                text_color: if status == button::Status::Hovered { p().strong } else { p().dim },
                border: Border { radius: shape().control.into(), ..Border::default() },
                ..flat(p().panel, status)
            }
        })
    };
    let folder = short_path(&sp.cwd, &modal::home());
    let head = row![
        text("Shell").size(11.5).font(Font { weight: Weight::Semibold, ..UI_FONT }).color(p().muted),
        text(folder).size(11.5).font(UI_FONT).color(p().dim).wrapping(text::Wrapping::None),
        Space::new().width(Length::Fill),
        small(if sp.down { "Beside" } else { "Below" }, Message::Split(!sp.down)),
        small("×", Message::SplitClose(id)),
    ]
    .spacing(8)
    .align_y(Alignment::Center);
    let head = container(head).padding([3, 10]).width(Length::Fill).style(|_| fill(p().panel));
    let rule = |w: Length, h: Length| container(Space::new()).width(w).height(h).style(|_| fill(p().border));
    let pane = column![
        head,
        rule(Length::Fill, Length::Fixed(1.0)),
        container(view).padding([4, 6]).width(Length::Fill).height(Length::Fill).style(|_| fill(p().bg))
    ];
    if sp.down {
        column![
            container(main).height(Length::FillPortion(3)),
            rule(Length::Fill, Length::Fixed(1.0)),
            container(pane).height(Length::FillPortion(2))
        ]
        .into()
    } else {
        row![
            container(main).width(Length::FillPortion(3)),
            rule(Length::Fixed(1.0), Length::Fill),
            container(pane).width(Length::FillPortion(2))
        ]
        .into()
    }
}

/// The keys back to the shown tab's own view (its chat input, or its terminal).
fn refocus_main(app: &App) -> Task<Message> {
    let chat = app.shown.and_then(|id| app.tabs.iter().find(|t| t.id == id)).is_some_and(|t| matches!(t.body, Body::Chat(_)));
    iced::widget::operation::focus(if chat { chat::INPUT_ID } else { terminal::TERM_ID })
}

/// The chat views take keys (copy, Esc) unless a dialog or menu has them.
fn view_keys(app: &App) -> bool {
    app.annot.is_none()
        && app.confirm.is_none()
        && app.profile_dialog.is_none()
        && app.renaming.is_none()
        && app.overlay.is_none()
        && app.new_ws.is_none()
        && app.settings.is_none()
        && !app.guide
        && app.sessions.is_none()
        && app.rewind.is_none()
        && app.popup.is_none()
        && !app.md.as_ref().is_some_and(panels::MdPanel::asking)
}

/// The Steps tab's body: the turn picked in the shown chat tab, drawn by the chat's own view at
/// the sidebar's width (folds, links, selection and copy as in the chat), under a line naming
/// the message it answered. None when no turn is picked there.
fn steps_view(app: &App) -> Option<Element<'_, Message>> {
    use termcode_core::conversation::Item;
    let tab = app.shown.and_then(|id| app.tabs.iter().find(|t| t.id == id))?;
    let Body::Chat(s) = &tab.body else { return None };
    let v = s.shown_steps()?;
    let found = app.find.as_ref().filter(|f| f.tab == tab.id).map(|f| (f.side.as_slice(), f.side_cur));
    let source = chat::Source::Chat { doc: &v.doc, conv: &s.chat.conv, marks: bookmarked(app, tab.id, s), found, picked: None, side: true };
    let view = chat::ChatView { pane: &v.pane, source, scale: app.os_scale * app.zoom, keys: view_keys(app) };
    let you = s.chat.conv.items[..v.turn.min(s.chat.conv.items.len())].iter().rev().find_map(|i| match i {
        Item::User { text, .. } => Some(termcode_chat::sidebar::label(text, 300)),
        _ => None,
    });
    let head = text(you.map_or_else(|| "Before your first message".to_owned(), |t| format!("For “{t}”")))
        .size(11.5)
        .color(p().dim)
        .wrapping(text::Wrapping::None);
    let head = container(head).padding(iced::Padding { top: 6.0, right: 12.0, bottom: 6.0, left: 14.0 }).width(Length::Fill).clip(true);
    let rule = container(Space::new()).width(Length::Fill).height(1).style(|_| fill(p().border));
    Some(column![head, rule, view].into())
}

/// A click on a turn's toggle in the shown chat: its steps in the sidebar's Steps tab; the
/// same toggle again (while the tab shows it) puts the sidebar back where it was.
fn steps_toggle(app: &mut App, turn: usize) {
    let showing = app.sidebar.open && app.sidebar.panel == sidebar::Panel::Steps;
    let Some(s) = app.shown.and_then(|id| app.chat_mut(id)) else { return };
    let again = showing && s.steps.as_ref().is_some_and(|v| v.turn == turn);
    if again {
        s.steps = None;
        app.sidebar.hide_steps();
    } else {
        s.show_steps(turn);
        app.sidebar.show_steps();
    }
}

/// The main area with the right sidebar beside it.
fn with_side<'a>(app: &'a App, main: Element<'a, Message>) -> Element<'a, Message> {
    let side = side_ctx(app, |ctx| app.sidebar.view(ctx, Message::Sidebar, steps_view(app)));
    // The peek lies over the main area, right-aligned, min(640, 64%) wide, below the header.
    let main: Element<'a, Message> = match &app.peek {
        Some(p) => {
            let peek = iced::widget::responsive(move |size| {
                let w = (size.width * 0.64).min(640.0);
                // responsive takes the whole area, so the right alignment goes in here.
                container(container(p.view(&panels_ctx(app), Message::Peek)).width(w).height(Length::Fill)).align_right(Length::Fill).into()
            });
            let layer =
                container(peek).width(Length::Fill).height(Length::Fill).padding(iced::Padding { top: 68.0, ..iced::Padding::ZERO });
            iced::widget::stack![main, layer].into()
        }
        None => main,
    };
    // Clipped: the tab header's long path would otherwise draw over the sidebar (text is drawn
    // after quads).
    let main = container(main).width(Length::FillPortion(54)).height(Length::Fill).clip(true);
    match app.md.as_ref().filter(|p| p.place == panels::Place::Docked) {
        // The markdown panel docks at 46% between the main area and the sidebar (wide, it's
        // a layer over the window; minimized, a chip in the status line).
        Some(p) => {
            row![main, container(p.view(&panels_ctx(app), Message::Md)).width(Length::FillPortion(46)).height(Length::Fill), side].into()
        }
        None => row![main.width(Length::Fill), side].into(),
    }
}

/// Decodes thumbnails for the image assets once the Assets panel is on screen, and reads every
/// image's and document's size, pixels and time (one thread for the lot; only the small copies
/// are kept, each read once).
fn want_thumbs(app: &mut App) -> Task<Message> {
    use termcode_chat::sidebar::{Asset, AssetKind, load};
    if !(app.sidebar.open && app.sidebar.panel == sidebar::Panel::Assets) {
        return Task::none();
    }
    // shortcut: every asset app-wide, not only the ones the switch shows; fine while thumbnails
    // stay small (≤120 px high), filter by scope if the list grows into the hundreds.
    // Keyed by sidebar::thumb_key (one read a key): (file, is an image).
    let want: std::collections::HashMap<String, (PathBuf, bool)> = load::<Asset>(&app.store.assets)
        .into_iter()
        .filter(|a| a.kind != AssetKind::Link && a.listed())
        .filter_map(|a| Some((sidebar::thumb_key(&a.source), (asset_path(&app.store, &a)?, a.kind == AssetKind::Image))))
        .filter(|(k, _)| !app.thumbing.contains(k))
        .collect();
    if want.is_empty() {
        return Task::none();
    }
    app.thumbing.extend(want.keys().cloned());
    off_thread(move || {
        let done = want
            .into_iter()
            .map(|(k, (path, image))| {
                let meta = std::fs::metadata(&path).ok();
                let info = sidebar::AssetInfo {
                    bytes: meta.as_ref().map(|m| m.len()),
                    dims: if image { images::dims(&path) } else { None },
                    modified: meta
                        .and_then(|m| m.modified().ok())
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|d| d.as_secs()),
                };
                (k, if image { images::thumb(&path) } else { None }, info)
            })
            .collect();
        Some(Message::Thumbs(Arc::new(done)))
    })
}

/// Claude's `terminal_slash_commands` for chat tab `id`: its own init's, else another tab's
/// (machine mode sends init only with the first prompt's answer), else the last ones seen.
fn terminal_commands(app: &App, id: u64) -> Vec<String> {
    let conv = |t: &Tab| match &t.body {
        Body::Chat(s) => s.chat.conv.terminal_commands.clone(),
        Body::Term(_) => None,
    };
    let own = app.tabs.iter().find(|t| t.id == id).and_then(conv);
    own.or_else(|| app.tabs.iter().find_map(conv)).unwrap_or_else(|| screen::TERMINAL_DEFAULT.iter().map(|c| c.to_string()).collect())
}

/// "/resume" or "/resume words" typed in the chat: the words (maybe empty) for the picker's search.
fn resume_query(draft: &str) -> Option<&str> {
    let rest = draft.trim().strip_prefix("/resume")?;
    (rest.is_empty() || rest.starts_with(char::is_whitespace)).then(|| rest.trim())
}

/// Windows' own folder picker (rfd: the shell's IFileOpenDialog), starting in `start`. Blocks
/// until it closes, so call it off the UI thread. Ok(None): cancelled.
#[cfg(windows)]
fn pick_folder(start: &Path) -> Result<Option<PathBuf>, String> {
    Ok(rfd::FileDialog::new().set_title("Choose the workspace folder").set_directory(start).pick_folder())
}

/// Other systems: no folder picker.
#[cfg(not(any(unix, windows)))]
fn pick_folder(_start: &Path) -> Result<Option<PathBuf>, String> {
    Err("Browse… isn't available on this system: type the folder's path.".to_owned())
}

/// The desktop's folder picker, starting in `start`: zenity, which shows GNOME's own dialog.
/// Blocks until it closes, so call it off the UI thread. Ok(None): cancelled.
#[cfg(unix)]
fn pick_folder(start: &Path) -> Result<Option<PathBuf>, String> {
    use std::os::unix::ffi::OsStrExt;
    let out = std::process::Command::new("zenity")
        .args(["--file-selection", "--directory", "--title=Choose the workspace folder"])
        // A trailing "/" opens inside the folder rather than selecting it in its parent.
        .arg(format!("--filename={}/", start.display()))
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => {
                "Browse… needs zenity, the desktop's dialog helper (install zenity with your package manager).".to_owned()
            }
            _ => format!("Couldn't open the folder picker: {e}"),
        })?;
    // Cancel or closing the dialog exits 1.
    if !out.status.success() {
        return Ok(None);
    }
    Ok(parse_picked(&out.stdout).map(|p| PathBuf::from(std::ffi::OsStr::from_bytes(p))))
}

/// The one path zenity printed (its line ending dropped); None when it printed nothing.
#[cfg(unix)]
fn parse_picked(stdout: &[u8]) -> Option<&[u8]> {
    let p = stdout.strip_suffix(b"\n").unwrap_or(stdout);
    (!p.is_empty()).then_some(p)
}

/// Windows' own save dialog (rfd), at `first` (its folder and name), showing files that match
/// `filter` (name, pattern). Blocks until it closes, so call it off the UI thread. Ok(None):
/// cancelled.
#[cfg(windows)]
fn save_file(title: &str, first: &Path, filter: (&str, &str)) -> Result<Option<PathBuf>, String> {
    let ext = filter.1.rsplit('.').next().unwrap_or_default();
    let mut d = rfd::FileDialog::new().set_title(title).add_filter(filter.0, &[ext]);
    if let Some(dir) = first.parent() {
        d = d.set_directory(dir);
    }
    if let Some(name) = first.file_name() {
        d = d.set_file_name(name.to_string_lossy());
    }
    Ok(d.save_file())
}

/// Other systems: no save dialog.
#[cfg(not(any(unix, windows)))]
fn save_file(_title: &str, _first: &Path, _filter: (&str, &str)) -> Result<Option<PathBuf>, String> {
    Err("Saving isn't available on this system.".to_owned())
}

/// The desktop's save dialog (zenity), at `first` (its folder and name), showing files that
/// match `filter` (name, pattern); it asks before replacing a file. Blocks until it closes, so
/// call it off the UI thread. Ok(None): cancelled.
#[cfg(unix)]
fn save_file(title: &str, first: &Path, filter: (&str, &str)) -> Result<Option<PathBuf>, String> {
    use std::os::unix::ffi::OsStrExt;
    let out = std::process::Command::new("zenity")
        .args(zenity_save_args(title, first, filter))
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => {
                "Saving needs zenity, the desktop's dialog helper (install zenity with your package manager).".to_owned()
            }
            _ => format!("Couldn't open the save dialog: {e}"),
        })?;
    // Cancel or closing the dialog exits 1.
    if !out.status.success() {
        return Ok(None);
    }
    Ok(parse_picked(&out.stdout).map(|p| PathBuf::from(std::ffi::OsStr::from_bytes(p))))
}

/// zenity's arguments for a save dialog. `--confirm-overwrite` asks before replacing a file on
/// zenity 3 (zenity 4 always asks and takes the flag as a no-op).
#[cfg(unix)]
fn zenity_save_args(title: &str, first: &Path, filter: (&str, &str)) -> Vec<std::ffi::OsString> {
    let mut name = std::ffi::OsString::from("--filename=");
    name.push(first.as_os_str());
    vec![
        "--file-selection".into(),
        "--save".into(),
        "--confirm-overwrite".into(),
        format!("--title={title}").into(),
        name,
        format!("--file-filter={} | {}", filter.0, filter.1).into(),
    ]
}

/// Runs `f` on its own thread; its message (if any) comes back to update.
fn off_thread(f: impl FnOnce() -> Option<Message> + Send + 'static) -> Task<Message> {
    let (tx, rx) = iced::futures::channel::oneshot::channel();
    std::thread::spawn(move || drop(tx.send(f())));
    Task::perform(rx, |r| r.ok().flatten()).and_then(Task::done)
}

/// The Docs list's project files, looked for off the UI thread when the list comes into view, when
/// the window comes back (`docs.due`), when the workspace changes, and every `DOCS_EVERY` while it
/// shows: a file made outside throbac (a git pull, another program) appears without a restart.
fn want_docs(app: &mut App) -> Task<Message> {
    let shown = app.sidebar.showing_docs();
    let came = shown && !std::mem::replace(&mut app.docs.shown, shown);
    let Some(root) = app.workspace().filter(|_| shown).map(|w| w.root.clone()) else { return Task::none() };
    let due = came || app.docs.due || app.docs.root != root || app.docs.at.is_none_or(|t| t.elapsed() >= DOCS_EVERY);
    if !due || app.docs.scanning {
        return Task::none();
    }
    (app.docs.scanning, app.docs.due, app.docs.at) = (true, false, Some(std::time::Instant::now()));
    off_thread(move || {
        let files = termcode_chat::assets::project_docs(&root);
        Some(Message::ProjectDocs(root, files))
    })
}

/// The sidebar's read-only inputs for the current workspace and tab. Nothing in Ctx is borrowed
/// by the view, so the parsed usage can be a temporary.
fn side_ctx<R>(app: &App, f: impl FnOnce(&sidebar::Ctx) -> R) -> R {
    let ws = app.workspace();
    let tab = app.row().iter().find(|t| Some(t.id) == app.shown);
    let session = app.shown.and_then(|id| app.tabs.iter().find(|t| t.id == id)).and_then(|t| match &t.body {
        Body::Chat(s) => Some(s),
        Body::Term(_) => None,
    });
    // The side quest's model menu: this tab's list, else any chat tab's.
    let list = |s: &chat::Session| {
        s.chat.models.iter().filter(|m| m.value != "default").map(|m| (m.id.clone(), m.name.clone())).collect::<Vec<_>>()
    };
    let models: Vec<(String, String)> = session.map(|s| list(s)).filter(|l| !l.is_empty()).unwrap_or_else(|| {
        app.tabs
            .iter()
            .find_map(|t| match &t.body {
                Body::Chat(s) => Some(list(s)).filter(|l| !l.is_empty()),
                Body::Term(_) => None,
            })
            .unwrap_or_default()
    });
    let info = tab.map(|t| sidebar::TabInfo {
        title: &t.title,
        session_id: match &t.kind {
            Kind::Claude(c) => Some(c.session_id.as_str()),
            Kind::Shell => None,
        },
        cwd: &t.cwd,
        model: session.and_then(|s| s.chat.conv.model.as_deref()).or(match &t.kind {
            Kind::Claude(c) => c.model.as_deref(),
            Kind::Shell => None,
        }),
        mcp: session.filter(|s| s.chat.conv.session_id.is_some()).map(|s| s.chat.conv.mcp.as_slice()),
        chat: session.is_some(),
    });
    // Usage is global: take it from any awake chat tab that has it (the shown one first); a
    // sleeping tab's figures are only the last resort (they stopped updating).
    let chat = session.filter(|s| !s.asleep).map(|s| &s.chat).or_else(|| {
        app.tabs.iter().find_map(|t| match &t.body {
            Body::Chat(s) if !s.asleep && s.chat.usage.is_some() => Some(&s.chat),
            _ => None,
        })
    });
    let chat = chat.or_else(|| {
        app.native_usage
            .is_none()
            .then(|| {
                app.tabs.iter().find_map(|t| match &t.body {
                    Body::Chat(s) if s.chat.usage.is_some() => Some(&s.chat),
                    _ => None,
                })
            })
            .flatten()
    });
    // A Native tab's own status line carries the limits too (Claude Code's `rate_limits`): the
    // shown tab's, else the newest any Native tab has written.
    let shown_line = tab.filter(|_| session.is_none()).and_then(|t| match &t.kind {
        Kind::Claude(c) => app.native_status.get(&c.session_id).and_then(|(at, n)| Some((*at, n.limits.clone()?))),
        Kind::Shell => None,
    });
    let line =
        shown_line.or_else(|| app.native_status.values().filter_map(|(at, n)| Some((*at, n.limits.clone()?))).max_by_key(|(at, _)| *at));
    let line_at = line.as_ref().and_then(|(at, _)| at.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64);
    // An awake Chat tab's answer first; on a Native tab, or with nothing else, the status line.
    let awake_has = app.tabs.iter().any(|t| matches!(&t.body, Body::Chat(s) if !s.asleep && s.chat.usage.is_some()));
    let from_line = line.is_some() && (session.is_none() || !awake_has);
    let usage = if from_line {
        line.map(|(_, u)| u)
    } else {
        chat.and_then(|c| c.usage.as_ref()).or(app.native_usage.as_ref().map(|(u, _)| u)).map(usage::Usage::parse)
    };
    let usage = usage.map(|mut u| {
        if let Some(name) = &app.plan_display {
            u.plan = Some(name.clone());
        }
        u
    });
    // A Native-view Claude's context comes from its status line (relay.rs).
    let native = tab.filter(|_| session.is_none()).and_then(|t| match &t.kind {
        Kind::Claude(c) => app.native_status.get(&c.session_id).map(|(_, n)| n),
        Kind::Shell => None,
    });
    let context = session.and_then(|s| s.chat.context.as_ref()).map(usage::Context::parse).or_else(|| {
        let n = native?;
        let (used, max) = n.ctx?;
        Some(usage::Context {
            used: Some(used),
            max: Some(max),
            raw_max: Some(max),
            percent: Some(used as f64 * 100.0 / max.max(1) as f64),
            model: n.model.clone(),
            ..Default::default()
        })
    });
    let none: &[serde_json::Value] = &[];
    let sid = |t: &workspace::Tab| match &t.kind {
        Kind::Claude(c) => Some(c.session_id.clone()),
        Kind::Shell => None,
    };
    let here = termcode_chat::sidebar::Here {
        tab_id: tab.map(|t| t.id),
        session_id: tab.and_then(sid),
        workspace: ws.map_or(0, |w| w.id),
        tabs: ws.map(|w| w.tabs.iter().map(|t| (t.id, sid(t))).collect()).unwrap_or_default(),
    };
    let notes_dir = notes_dir(app);
    let assets_dir = assets_dir(app);
    let ctx = sidebar::Ctx {
        workspace: ws.map_or(0, |w| w.id),
        pins: &app.store.pins,
        notes: &app.store.notes,
        notes_dir: &notes_dir,
        assets: &app.store.assets,
        assets_dir: &assets_dir,
        here: &here,
        by_the_way: ws.map_or(none, |w| &w.by_the_way),
        tab: info,
        models: &models,
        usage: usage.as_ref(),
        clock: app.config.clock,
        context: context.as_ref(),
        usage_loading: chat.is_some_and(|c| c.usage_pending()) || (chat.is_none() && app.usage_probe.is_some()),
        usage_at: if from_line { line_at } else { chat.and_then(|c| c.usage_at).or(app.native_usage.as_ref().and_then(|(_, at)| *at)) },
        scale: app.os_scale * app.zoom,
        thumbs: &app.thumbs,
        info: &app.asset_info,
        files_hovering: app.files_hovering,
        steps: session.is_some_and(|s| s.shown_steps().is_some()),
        auto_continue: app.config.auto_continue,
        auto_continue_here: app.workspace().map(|w| (w.profile, w.auto_continue)),
        project: ws.filter(|w| w.root == app.docs.root).map(|_| (app.docs.root.as_path(), app.docs.files.as_slice())),
    };
    f(&ctx)
}

/// Carries out what the sidebar asked for.
fn side_effect(app: &mut App, e: sidebar::Effect) -> Task<Message> {
    use sidebar::Effect;
    match e {
        Effect::None => Task::none(),
        // The prefs go out with the store (`save` copies them in).
        Effect::Persist => {
            app.save();
            Task::none()
        }
        Effect::Save { by_the_way } => {
            if let Some(w) = app.store.current.and_then(|id| app.store.get_mut(id)) {
                w.by_the_way = by_the_way;
            }
            app.save();
            Task::none()
        }
        Effect::SaveAssets(assets) => {
            app.store.assets = assets;
            app.save();
            Task::none()
        }
        Effect::SavePins(pins) => {
            app.store.pins = pins;
            app.save();
            Task::none()
        }
        // Finished side questions, possibly for a workspace that's no longer current.
        Effect::AddBtw(done) => {
            for (ws, v) in done {
                if let Some(w) = app.store.get_mut(ws) {
                    w.by_the_way.push(v);
                }
            }
            app.save();
            Task::none()
        }
        Effect::AutoContinue(on) => update(app, Message::AutoContinue(on)),
        // The shown workspace's own switch, as its header and menu flip it.
        Effect::AutoContinueHere => match app.workspace() {
            Some(w) => {
                let flip = profile::auto_continue_flip(w.auto_continue, app.config.auto_continue);
                update(app, Message::WsAutoContinue(w.id, flip))
            }
            None => Task::none(),
        },
        Effect::RefreshUsage => {
            if let Some(s) = app.shown.and_then(|id| app.chat_mut(id)).filter(|s| !s.asleep) {
                let _ = s.chat.refresh_usage();
            } else {
                app.probe_usage(true);
            }
            Task::none()
        }
        Effect::OpenPin(i) => open_pin(app, i),
        Effect::DragText(text) => update(app, Message::DragStart(text)),
        Effect::DragAssets(a) => update(app, Message::DragAssets(a)),
        Effect::AddToChat(a) => drop_assets(app, a),
        Effect::NewNote => new_note(app),
        Effect::OpenNote(i) => open_note(app, i),
        Effect::DeleteNote(i) => delete_note(app, i),
        Effect::NotePrivate(i) => match app.store.notes.get(i).and_then(|v| v["id"].as_str()).map(str::to_owned) {
            Some(id) => flip_private(app, &id),
            None => Task::none(),
        },
        Effect::ReopenPin(i) => reopen_pin(app, i),
        // Url / Folder / Reveal: open::run (it spawns, returns at once). View / Peek: the
        // markdown panel or the peek.
        Effect::Open(a) => open_action(app, a),
        Effect::Annotate { path, image, name, tab } => update(app, Message::AnnotateOpen(path, image, name, tab)),
        // The chat's input at the caret (one undo step), or the terminal as a paste.
        Effect::Insert(text) => update(app, Message::PasteInput(text)),
        Effect::Copy(s) => iced::clipboard::write(s),
        Effect::Toast { title, body } => app.toasts.push(title, body, false),
        Effect::FocusInput => iced::widget::operation::focus(sidebar::BTW_INPUT_ID),
        Effect::FocusAssetName => iced::widget::operation::focus(sidebar::ASSET_NAME_ID),
    }
}

/// Pin `i` and the tab it goes to: its message's session wherever that is now, else the tab it
/// was made in; (workspace, tab index), or None when that tab is gone.
fn pin_tab(app: &App, i: usize) -> Option<(termcode_chat::sidebar::Pin, Option<(u64, usize)>)> {
    use termcode_chat::sidebar::{Entry, Pin};
    let p = app.store.pins.get(i).and_then(Pin::from_value)?;
    let at = |f: &dyn Fn(&workspace::Tab) -> bool| app.store.workspaces.iter().find_map(|w| Some((w.id, w.tabs.iter().position(f)?)));
    let sid = p.origin.session_id.as_deref();
    let found = at(&|t| matches!(&t.kind, Kind::Claude(c) if Some(c.session_id.as_str()) == sid))
        .or_else(|| at(&|t| Some(t.id) == p.origin.tab_id));
    Some((p, found))
}

/// Goes to pin `i`: its tab (switching workspace), then its message. When its workspace is
/// closed, its tab is gone, or /clear started a new conversation in its tab, the Pins panel says
/// so and offers the fix (`reopen_pin`).
fn open_pin(app: &mut App, i: usize) -> Task<Message> {
    let Some((p, found)) = pin_tab(app, i) else { return Task::none() };
    let note = |text: String, reopen: Option<&str>| Some(sidebar::PinNote { pin: i, text, reopen: reopen.map(str::to_owned) });
    let convo = p.origin.session_id.is_some().then_some("Open that conversation");
    let Some((ws, ti)) = found else {
        app.sidebar.pin_note(note("Its tab was closed.".into(), convo));
        return Task::none();
    };
    let Some(w) = app.store.get_mut(ws) else { return Task::none() };
    if w.state == workspace::State::Closed {
        let text = format!("Its workspace, {}, is closed.", w.name);
        app.sidebar.pin_note(note(text, Some("Reopen")));
        return Task::none();
    }
    let same = matches!(&w.tabs[ti].kind, Kind::Claude(c) if Some(&c.session_id) == p.origin.session_id.as_ref());
    w.current_tab = ti;
    app.store.current = Some(ws);
    app.show();
    app.save();
    match (p.target, p.origin.session_id) {
        (Some(target), Some(sid)) if same => jump(app, &sid, target, &p.text),
        (Some(_), _) if !find_pin(app, &p.text) => {
            app.sidebar.pin_note(note("That conversation was cleared from this tab.".into(), convo));
            Task::none()
        }
        (Some(_), _) => Task::none(),
        // A selection (in a chat or a terminal): its text in the tab.
        (None, _) => find_text(app, &p.text),
    }
}

/// What a pin's text is looked for by: its first line with a word in it (a match never spans
/// lines), without list, quote or heading marks, at most 60 characters, cut at a word.
fn pin_probe(text: &str) -> Option<String> {
    let line = text.lines().map(str::trim).find(|l| l.chars().any(char::is_alphanumeric))?;
    let line = line.trim_start_matches(|c: char| "-*+>#•|`".contains(c) || c.is_whitespace());
    let chars: Vec<char> = line.chars().collect();
    if chars.len() <= 60 {
        return Some(line.to_owned());
    }
    let cut = chars[..60].iter().rposition(|c| c.is_whitespace()).filter(|&i| i >= 20).unwrap_or(60);
    Some(chars[..cut].iter().collect::<String>().trim_end().to_owned())
}

/// Pin text `text` found in the shown tab (the find bar, its newest match in view). False when
/// the tab isn't running or the text isn't there.
fn find_pin(app: &mut App, text: &str) -> bool {
    pin_probe(text).is_some_and(|q| find::show(app, q))
}

/// `find_pin`, saying why when it can't. A Chat tab not drawn yet (just shown, never laid out)
/// is searched once it is (`PinFind`).
fn find_text(app: &mut App, text: &str) -> Task<Message> {
    let Some(id) = app.shown else { return Task::none() };
    if !app.running(id) {
        return app.toasts.push("Resume the tab to find the pin", "It is stopped: press Enter in it, then click the pin again.", false);
    }
    if app.chat_mut(id).is_some_and(|s| s.doc.borrow().cols() == 0) {
        return toast::after(std::time::Duration::from_millis(80), Message::PinFind(id, text.to_owned()));
    }
    if find_pin(app, text) {
        return Task::none();
    }
    app.toasts.push(
        "The pinned text isn't in this tab now",
        "It may have scrolled out of its history, or a resumed chat shows only its latest turns.",
        false,
    )
}

/// The note's button: reopen the pin's closed workspace (showing its tab), or resume its
/// conversation in a new tab.
fn reopen_pin(app: &mut App, i: usize) -> Task<Message> {
    let Some((p, found)) = pin_tab(app, i) else { return Task::none() };
    if let Some((ws, ti)) = found
        && let Some(w) = app.store.get_mut(ws)
        && w.state == workspace::State::Closed
    {
        w.current_tab = ti;
        return update(app, Message::ShowWorkspace(ws));
    }
    // claude --resume runs where the session ran: the pin's tab folder, else its workspace's root.
    let folder = found
        .and_then(|(ws, ti)| Some(app.store.get(ws)?.tabs.get(ti)?.cwd.clone()))
        .or_else(|| app.store.get(p.origin.workspace).map(|w| w.root.clone()));
    match p.origin.session_id {
        Some(sid) => app.resume_session(sid, if p.tab.is_empty() { p.text } else { p.tab }, folder),
        None => Task::none(),
    }
}

/// A pin of a message: switch to its session's tab, scroll its chat to the item and flash it. In
/// the Native view, or when the message isn't loaded, its text `text` is found instead.
fn jump(app: &mut App, session_id: &str, target: termcode_chat::sidebar::Target, text: &str) -> Task<Message> {
    use termcode_chat::sidebar::Target;
    let found = app.store.workspaces.iter().filter(|w| w.state == workspace::State::Open).find_map(|w| {
        let i = w.tabs.iter().position(|t| matches!(&t.kind, Kind::Claude(c) if c.session_id == session_id))?;
        Some((w.id, i))
    });
    let Some((ws, i)) = found else {
        return app.toasts.push("That session isn't open", "Its tab was closed, or its workspace is closed.", false);
    };
    app.store.current = Some(ws);
    if let Some(w) = app.store.get_mut(ws) {
        w.current_tab = i;
    }
    app.show();
    app.save();
    let Some(s) = app.shown.and_then(|id| app.chat_mut(id)) else {
        // The Native view (or a stopped tab): the text on Claude's screen.
        return find_text(app, text);
    };
    let item = match target {
        Target::Index(i) => (i < s.chat.conv.items.len()).then_some(i),
        Target::Uuid(u) => {
            s.chat.conv.items.iter().position(|it| matches!(it, termcode_core::conversation::Item::User { uuid: Some(x), .. } if *x == u))
        }
    };
    match item {
        Some(i) => {
            // A step of a turn: its toggle in the chat, the step itself in the Steps tab.
            let turn = s.doc.borrow().turn_of(i);
            match turn {
                Some(turn) => {
                    s.pane.jump.set(Some(turn));
                    s.show_steps(turn);
                    if let Some(v) = &s.steps {
                        v.pane.jump.set(Some(i));
                    }
                    app.sidebar.show_steps();
                }
                None => s.pane.jump.set(Some(i)),
            }
            // One redraw after the flash ends.
            toast::after(chat::FLASH + std::time::Duration::from_millis(50), Message::Relayout)
        }
        None => find_text(app, text),
    }
}

/// One `Message::Tick` a second, from a sleeping thread (no async timer in this build).
fn ticks() -> impl iced::futures::Stream<Item = Message> {
    let (mut tx, rx) = iced::futures::channel::mpsc::channel(1);
    std::thread::spawn(move || {
        while !tx.is_closed() {
            std::thread::sleep(std::time::Duration::from_secs(1));
            // Full: the last tick isn't handled yet; skip this one.
            let _ = tx.try_send(Message::Tick);
        }
    });
    rx
}

/// The ⎇ branch menu: the recent commits (a click copies the sha).
fn branch_menu(cwd: &std::path::Path, info: Option<&gitinfo::Info>) -> Vec<menu::Entry> {
    let Some(info) = info else {
        return vec![menu::Entry::item(format!("{} is not in a git repository", workspace::tilde(cwd, &modal::home())), "", None)];
    };
    let mut entries = vec![menu::Entry::Head(format!("Recent commits · {}", info.head.label()))];
    if info.commits.is_empty() {
        entries.push(menu::Entry::item("No commits yet", "", None));
    }
    entries.extend(info.commits.iter().map(|c| {
        menu::Entry::item(format!("{}  {}", c.sha, c.subject), c.age.clone(), Some(Message::Copy(c.sha.clone(), c.subject.clone())))
    }));
    entries
}

/// The status line: the shown tab's segments from `termcode_chat::statusline`; the mode and
/// model of a chat tab are clickable.
fn status_line(app: &App) -> Element<'_, Message> {
    let mut segs = Vec::new();
    let mut chat_id = None;
    if let Some(t) = app.shown.and_then(|id| app.row().iter().find(|t| t.id == id)) {
        let running = app.tabs.iter().find(|r| r.id == t.id);
        let here = app.here.as_ref().filter(|h| h.tab == t.id);
        let mut st = statusline::State {
            shell: matches!(t.kind, Kind::Shell),
            branch: here.and_then(|h| h.head.as_ref()).map(|h| h.label().to_owned()),
            session: running.map(|r| r.started.elapsed()).unwrap_or_default(),
            folder: workspace::tilde(here.map_or(&t.cwd, |h| &h.cwd), &modal::home()),
            ..Default::default()
        };
        // A native Claude tab shows what the tab remembers, then what its status line last said
        // (relay.rs); a chat tab what Claude reports.
        if let Kind::Claude(c) = &t.kind {
            st.mode = c.permission_mode.clone().unwrap_or_default();
            st.model = c.model.clone().unwrap_or_default();
            st.effort = c.effort.clone().unwrap_or_default();
            if let Some((_, n)) = app.native_status.get(&c.session_id).filter(|_| matches!(running.map(|r| &r.body), Some(Body::Term(_)))) {
                st.model = n.model.clone().unwrap_or(st.model);
                st.effort = n.effort.clone().unwrap_or(st.effort);
                st.version = n.version.clone();
                st.cost = n.cost;
                st.diff = n.lines;
                st.ctx = n.ctx;
            }
        }
        if let Some(Body::Chat(s)) = running.map(|r| &r.body) {
            let ch = &s.chat;
            chat_id = Some(t.id);
            st.mode = ch.conv.permission_mode.clone().unwrap_or(st.mode);
            st.model = ch.conv.model.clone().unwrap_or(st.model);
            st.effort = ch.effort.clone().unwrap_or(st.effort);
            st.cost = ch.conv.cost_usd;
            st.version = ch.version.clone();
            let context = ch.context.as_ref().map(usage::Context::parse);
            st.ctx_auto = context.as_ref().is_some_and(|c| c.auto_compact_at.is_some());
            st.ctx = context.and_then(|c| Some((c.used?, c.max?)));
            // get_usage's session figures; the last result's cost until it answers.
            if let Some(u) = ch.usage.as_ref().map(usage::Usage::parse) {
                st.cost = u.cost_usd.or(st.cost);
                st.diff = (u.lines_added.unwrap_or(0) as usize, u.lines_removed.unwrap_or(0) as usize);
                st.usage = u.session.and_then(|w| w.percent);
            }
        }
        segs = statusline::segments(&app.statusline, &st);
    }
    let rgb = |c: termcode_chat::Rgb| theme::chat(theme::Slot::Fg, c);
    let mono = |t: String, c: Color| {
        text(t)
            .font(Font { weight: Weight::Medium, ..FONT })
            .size(12)
            .color(c)
            .shaping(text::Shaping::Advanced)
            .wrapping(text::Wrapping::None)
    };
    let mut line = row![].height(Length::Fill).align_y(Alignment::Center);
    for (i, seg) in segs.into_iter().enumerate() {
        if i > 0 {
            line = line.push(mono(app.statusline.sep.clone(), p().dim));
        }
        let fg = rgb(seg.fg);
        let body: Element<'_, Message> = if seg.widget == statusline::Widget::Mode {
            text(seg.text).size(10.5).font(Font { weight: Weight::Bold, ..UI_FONT }).color(fg).into()
        } else {
            row![mono(seg.label, p().dim), mono(seg.text, fg)].into()
        };
        let cell = container(body).padding([0, 10]);
        let click = match (seg.widget, chat_id) {
            (statusline::Widget::Mode, Some(id)) => Some(Message::CycleMode(id)),
            (statusline::Widget::Model, Some(id)) => Some(Message::Picker(id, chat::Pick::Open)),
            _ => None,
        };
        line = line.push(match click {
            Some(m) => Element::from(button(cell).padding(0).on_press(m).style(|_, status| button::Style {
                background: (status == button::Status::Hovered).then_some(Background::Color(p().element)),
                ..button::Style::default()
            })),
            None => cell.into(),
        });
    }
    // The minimized markdown panel: a chip at the right end that brings it back.
    if let Some(md) = app.md.as_ref().filter(|p| p.place == panels::Place::Min) {
        let name = ellipsize(&md.name(), 32);
        let dirty = if md.doc.dirty() { " ●" } else { "" };
        let chip = button(
            row![
                icons::icon(icons::Icon::Page, 12.0, p().muted),
                text(format!("{name}{dirty}")).size(11.5).font(Font { weight: Weight::Semibold, ..UI_FONT }).wrapping(text::Wrapping::None)
            ]
            .spacing(5)
            .align_y(Alignment::Center),
        )
        .padding([2, 8])
        .on_press(Message::Md(panels::MdMsg::Place(panels::Place::Docked)))
        .style(|_, st| button::Style {
            background: Some(Background::Color(if st == button::Status::Hovered { p().hover } else { p().element })),
            text_color: p().strong,
            border: Border { color: p().border_hi, width: 1.0, radius: shape().control.into() },
            ..button::Style::default()
        });
        line =
            line.push(Space::new().width(Length::Fill)).push(container(path_tip(chip, md.doc.path.display().to_string())).padding([0, 8]));
    }
    // Safe mode (crash.rs): a quiet note at the right end while it lasts.
    if let Some(note) = crash::indicator(app) {
        if app.md.as_ref().is_none_or(|p| p.place != panels::Place::Min) {
            line = line.push(Space::new().width(Length::Fill));
        }
        line = line.push(
            container(
                text(note).size(11.5).font(Font { weight: Weight::Medium, ..UI_FONT }).color(p().muted).wrapping(text::Wrapping::None),
            )
            .padding([0, 10]),
        );
    }
    let rule = container(Space::new()).width(Length::Fill).height(1).style(|_| fill(p().border));
    column![rule, container(line).height(STATUS_H - 1.0).width(Length::Fill).clip(true).style(|_| fill(p().panel))].into()
}

/// The tab header: 36 high, title, meta (folder · repo · ⎇ branch), then the Chat | Native
/// toggle; Claude tabs only.
fn tab_header<'a>(app: &'a App, t: &'a workspace::Tab) -> Element<'a, Message> {
    let view = match &t.kind {
        Kind::Claude(c) => c.view,
        Kind::Shell => workspace::View::Native,
    };
    let semibold = Font { weight: Weight::Semibold, ..UI_FONT };
    let seg = move |label: &'static str, v: workspace::View| {
        let on = view == v;
        button(text(label).size(11.5).font(semibold)).padding([2, 10]).on_press(Message::SetView(t.id, v)).style(move |_, status| {
            button::Style {
                background: on.then_some(Background::Color(p().fill)),
                text_color: if on {
                    p().on_fill
                } else if status == button::Status::Hovered {
                    p().strong
                } else {
                    p().muted
                },
                border: Border { radius: shape().control.into(), ..Border::default() },
                shadow: Default::default(),
                snap: true,
            }
        })
    };
    let toggle = container(row![seg("Chat", workspace::View::Chat), seg("Native", workspace::View::Native)]).style(|_| container::Style {
        border: Border { color: p().border_hi, width: 1.0, radius: shape().control.into() },
        ..Default::default()
    });
    // A green ↑ before it while the tab runs an older Claude Code than the installed one.
    let toggle: Element<'a, Message> = match claude_update::dot(app, t.id) {
        Some(dot) => row![dot, toggle].spacing(6).align_y(Alignment::Center).into(),
        None => toggle.into(),
    };
    // The toggle keeps its size; the title and the folder before it give way. Estimated: the
    // band's padding (28), the toggle (about 120) and the gaps; the title UI 13/700 is about 8 px
    // a char, Mono 12 7.2. Past the estimate, the left part is clipped rather than the toggle.
    let width = centre_width(app) - 28.0 - 120.0 - 2.0 * 12.0;
    let name = tab_name(t, &modal::home());
    let name_room = ((width * 0.55) / 8.0).max(8.0) as usize;
    let name = if name.chars().count() > name_room { name.chars().take(name_room - 1).chain(['…']).collect() } else { name };
    let name_w = name.chars().count() as f32 * 8.0 + 12.0;
    let title = path_tip(
        text(name).size(13).font(Font { weight: Weight::Bold, ..UI_FONT }).color(p().strong).wrapping(text::Wrapping::None),
        t.cwd.display().to_string(),
    );
    let meta_text = |s: String| text(s).font(FONT).size(12).color(p().dim).wrapping(text::Wrapping::None).shaping(text::Shaping::Advanced);
    // The folder gives way first: it loses its start ("…/tools/throbac") so "· repo · ⎇ branch"
    // always fits. Estimated: Mono 12 is 7.2 px a char, the title UI 13/700 about 8.
    let here = app.here.as_ref().filter(|h| h.tab == t.id);
    let repo = here.and_then(|h| app.repos.get(&h.cwd)).and_then(|r| r.as_ref()).map(|i| i.name.clone());
    let branch_label = match here {
        Some(Here { head: Some(head), .. }) => format!("⎇ {} ▾", head.label()),
        Some(Here { head: None, .. }) => "· not a git repository".into(),
        None => String::new(),
    };
    let tail = repo.as_ref().map_or(0, |r| r.chars().count() + 3) + branch_label.chars().count() + 5;
    let room = ((width - name_w).max(0.0) / 7.2) as usize;
    let path = workspace::tilde(&t.cwd, &modal::home());
    let n = path.chars().count();
    let keep = room.saturating_sub(tail).max(8);
    let path = if n > keep { std::iter::once('…').chain(path.chars().skip(n - (keep - 1))).collect() } else { path };
    let mut meta = row![meta_text(path)].spacing(6).align_y(Alignment::Center);
    match here {
        Some(Here { head: Some(_), cwd, .. }) => {
            if let Some(name) = repo {
                meta = meta.push(meta_text("·".into())).push(meta_text(name));
            }
            let branch = button(meta_text(branch_label)).padding([1, 6]).on_press(Message::BranchMenu(cwd.clone())).style(|_, status| {
                let hover = status == button::Status::Hovered;
                button::Style {
                    text_color: if hover { p().strong } else { p().dim },
                    border: Border {
                        color: if hover { p().border_hi } else { Color::TRANSPARENT },
                        width: 1.0,
                        radius: shape().control.into(),
                    },
                    ..button::Style::default()
                }
            });
            meta = meta.push(meta_text("·".into())).push(branch);
        }
        Some(Here { head: None, .. }) => meta = meta.push(meta_text(branch_label)),
        None => {}
    }
    let left = container(row![title, meta].spacing(12).align_y(Alignment::Center)).width(Length::Fill).clip(true);
    let band = container(row![left, toggle].spacing(12).align_y(Alignment::Center))
        .height(36)
        .width(Length::Fill)
        .padding(iced::Padding { top: 0.0, right: 8.0, bottom: 0.0, left: 20.0 })
        .align_y(Alignment::Center)
        .style(|_| fill(p().panel));
    let line = container(Space::new()).width(Length::Fill).height(1).style(|_| fill(p().border));
    column![band, line].into()
}

/// Shown in place of a stopped tab's terminal.
fn stop_bar(t: &workspace::Tab) -> Element<'_, Message> {
    let how = how(t);
    let resume = button(text("Resume").size(12)).padding([4, 12]).on_press(Message::Resume(t.id)).style(|_, s| button::Style {
        border: Border { color: p().border_hi, width: 1.0, radius: shape().control.into() },
        ..flat(p().element, s)
    });
    let bar = container(
        row![
            text("Stopped").size(14).font(Font { weight: Weight::Bold, ..UI_FONT }).color(p().strong),
            text(format!("Press Enter to resume · {how}")).size(13).color(p().dim),
            Space::new().width(Length::Fill),
            resume
        ]
        .spacing(14)
        .align_y(Alignment::Center),
    )
    .padding([12, 24])
    .width(Length::Fill)
    .style(|_| fill(p().panel));
    let line = container(Space::new()).width(Length::Fill).height(1).style(|_| fill(p().border));
    column![line, bar].into()
}

/// The workspace edge strip, and the panel when shown, left of `main`.
fn with_panel<'a>(app: &'a App, main: Element<'a, Message>) -> Element<'a, Message> {
    let label = column("WORKSPACES".chars().map(|c| text(c.to_string()).size(9).color(p().dim).into())).align_x(Alignment::Center);
    // Tabs in other workspaces that need the user, visible even with the panel hidden.
    let others: usize = app.store.workspaces.iter().filter(|w| app.store.current != Some(w.id)).map(|w| app.waiting(w)).sum();
    let mut strip_col = column![text(if app.panel { "‹" } else { "›" }).size(15)].spacing(10).align_x(Alignment::Center);
    if others > 0 {
        strip_col = strip_col.push(badge(others.to_string()));
    }
    let strip = button(strip_col.push(label))
        .padding([8, 0])
        .width(STRIP_W)
        .height(Length::Fill)
        .on_press(Message::TogglePanel)
        .style(|_, status| flat(p().panel, status));
    let vline = || container(Space::new()).width(1).height(Length::Fill).style(|_| fill(p().border));
    // Hidden, the panel leaves this strip to bring it back; shown, its own header has the ‹.
    if !app.panel {
        return row![strip, vline(), main].into();
    }
    let small = |label: &'static str, size: f32, m: Message| {
        button(text(label).size(size)).padding([0, 6]).on_press(m).style(|_, s| flat(p().panel, s))
    };
    // Its two tabs: Workspaces, and Files (the current workspace's folder).
    let tab = |label: &'static str, on: bool, files: bool| {
        let weight = if on { Weight::Bold } else { Weight::Semibold };
        button(text(label).size(12.5).font(Font { weight, ..UI_FONT })).padding([2, 6]).on_press(Message::PanelFiles(files)).style(
            move |_, s| button::Style {
                text_color: if on || s == button::Status::Hovered { p().strong } else { p().dim },
                ..flat(p().panel, s)
            },
        )
    };
    let header = row![
        tab("Workspaces", !app.panel_files, false),
        tab("Files", app.panel_files, true),
        Space::new().width(Length::Fill),
        small("+", 15.0, Message::NewWsOpen),
        small("‹", 15.0, Message::TogglePanel),
    ]
    .padding(iced::Padding { top: 10.0, right: 6.0, bottom: 8.0, left: 8.0 })
    .align_y(Alignment::Center);
    if app.panel_files {
        let panel = container(column![header, files_view(app)]).width(app.panel_w).height(Length::Fill).style(|_| fill(p().panel));
        return panel_row(app, panel.into(), main);
    }
    let search = iced::widget::text_input("Search workspaces", &app.ws_query)
        .on_input(Message::WsSearch)
        .size(12)
        .font(FONT)
        .padding(5)
        .style(sidebar::input_style);
    let search = container(search).padding(iced::Padding { top: 0.0, right: 12.0, bottom: 6.0, left: 14.0 });
    let home = modal::home();
    let shown: Vec<_> = app.store.workspaces.iter().filter(|w| ws_matches(w, &app.ws_query, &home)).collect();
    let list: Element<'_, Message> = if shown.is_empty() {
        container(text("No workspace matches").size(12).color(p().dim))
            .padding(iced::Padding { top: 6.0, left: 14.0, ..Default::default() })
            .into()
    } else {
        column(shown.into_iter().map(|w| workspace_row(app, w))).spacing(6).into()
    };
    // Footer: top border, pad 6 8, danger hover.
    let footer = button(text("Terminate all sessions…").size(12))
        .padding([6, 8])
        .width(Length::Fill)
        .on_press_maybe((!app.tabs.is_empty()).then_some(Message::Ask(Confirm::TerminateAll)))
        .style(|_, s| button::Style {
            text_color: if s == button::Status::Hovered { p().err } else { flat(p().panel, s).text_color },
            ..flat(p().panel, s)
        });
    let footer = column![container(Space::new()).width(Length::Fill).height(1).style(|_| fill(p().border)), footer];
    let panel = container(column![header, search, scrollable(list).height(Length::Fill), footer])
        .width(app.panel_w)
        .height(Length::Fill)
        .style(|_| fill(p().panel));
    panel_row(app, panel.into(), main)
}

/// The shown panel, its drag handle and a line, left of `main`.
fn panel_row<'a>(app: &'a App, panel: Element<'a, Message>, main: Element<'a, Message>) -> Element<'a, Message> {
    let lit = app.hover_handle || app.resizing;
    let handle = mouse_area(
        container(Space::new()).width(HANDLE_W).height(Length::Fill).style(move |_| fill(if lit { p().border_hi } else { p().panel })),
    )
    .on_enter(Message::HandleHover(true))
    .on_exit(Message::HandleHover(false))
    .on_press(Message::ResizeStart)
    .on_double_click(Message::ResizeReset)
    .interaction(iced::mouse::Interaction::ResizingHorizontally);
    let vline = container(Space::new()).width(1).height(Length::Fill).style(|_| fill(p().border));
    row![panel, handle, vline, main].into()
}

/// The panel's Files tab: the current workspace's folder (its path and ↻), then its tree.
fn files_view(app: &App) -> Element<'_, Message> {
    let Some(w) = app.workspace() else {
        return container(text("Open a workspace to see its files.").size(12).color(p().dim)).padding([6, 14]).into();
    };
    let home = modal::home();
    let refresh = button(text("↻").size(13)).padding([0, 6]).on_press(Message::TreeRefresh).style(|_, s| flat(p().panel, s));
    let top = row![
        text(short_path(&w.root, &home)).size(11).font(FONT).color(p().dim).wrapping(text::Wrapping::None).width(Length::Fill),
        path_tip(refresh, "Read the folders again".to_owned())
    ]
    .align_y(Alignment::Center)
    .padding(iced::Padding { top: 0.0, right: 6.0, bottom: 6.0, left: 14.0 });
    let indent = |depth: usize| 8.0 + depth as f32 * 12.0;
    let rows = app.tree.rows(&w.root).into_iter().map(|r| -> Element<'_, Message> {
        match r {
            filetree::Row::Entry(depth, e, open) => {
                let glyph = if e.dir { if open { "▾" } else { "▸" } } else { "" };
                let colour = if e.quiet() {
                    p().dim
                } else if e.dir {
                    p().text
                } else {
                    p().muted
                };
                let name = if e.dir { format!("{}/", e.name) } else { e.name.clone() };
                let line = row![
                    text(glyph).size(10).color(p().dim).width(10),
                    text(name).size(12).font(FONT).color(colour).wrapping(text::Wrapping::None)
                ]
                .spacing(4)
                .align_y(Alignment::Center);
                let msg = if e.dir { Message::TreeToggle(e.path.clone()) } else { Message::TreeOpen(e.path.clone()) };
                let b = button(container(line).padding(iced::Padding { left: indent(depth), ..Default::default() }))
                    .width(Length::Fill)
                    .padding([3, 0])
                    .on_press(msg)
                    .style(|_, s| button::Style { text_color: p().text, ..flat(p().panel, s) });
                path_tip(b, e.path.display().to_string())
            }
            filetree::Row::Note(depth, n) => container(text(n).size(11).color(p().dim))
                .padding(iced::Padding { top: 2.0, bottom: 2.0, left: indent(depth) + 14.0, right: 0.0 })
                .into(),
        }
    });
    let list = scrollable(column(rows).padding(iced::Padding { right: 6.0, bottom: 8.0, ..Default::default() })).height(Length::Fill);
    column![top, list].into()
}

const PALETTE_ID: &str = "palette";

/// The Settings section a What's new demo opens ("settings-…").
fn settings_target(target: &str) -> Option<settings::View> {
    match target {
        "settings-general" => Some(settings::View::Main),
        "settings-claude" => Some(settings::View::Claude),
        "settings-alerts" => Some(settings::View::Alerts),
        "settings-profiles" => Some(settings::View::Profiles),
        "settings-about" => Some(settings::View::About),
        _ => None,
    }
}

/// A What's new demo's part of the window, brought on screen.
fn spot_prepare(app: &mut App, target: &str) -> Task<Message> {
    // Settings and Resources cover the window: closed for a demo of anything else.
    if settings_target(target).is_none() && target != "resources" {
        app.settings = None;
        app.resources_open = false;
    }
    let panel = match target {
        "assets" => Some(sidebar::Panel::Assets),
        "side-quest" => Some(sidebar::Panel::Btw),
        "notes" => Some(sidebar::Panel::Notes),
        "mcp" => Some(sidebar::Panel::Mcp),
        // The sidebar on whichever tab it shows.
        "sidebar-tabs" | "usage" if !app.sidebar.open => Some(app.sidebar.panel),
        _ => None,
    };
    if let Some(p) = panel {
        return update(app, Message::Sidebar(sidebar::Msg::Show(p)));
    }
    // Settings' sections and Resources: opened on the part the change is about.
    if let Some(v) = settings_target(target)
        && app.settings.as_ref().map(|s| s.view) != Some(v)
    {
        app.resources_open = false;
        let open = update(app, Message::OpenSettings(v));
        // The MCP server's row is the page's last.
        return if target == "settings-claude" { open.chain(iced::widget::operation::snap_to_end(settings::PAGE_ID)) } else { open };
    }
    if target == "resources" && !app.resources_open {
        app.settings = None;
        return update(app, Message::ResourcesOpen);
    }
    if target == "workspace-files" {
        app.panel_files = true;
    }
    if matches!(target, "workspace-panel" | "workspace-files") && !app.panel {
        app.panel = true;
        app.save();
    }
    if target == "workspace-header" && !app.store.header_shown {
        app.store.header_shown = true;
        app.save();
    }
    Task::none()
}

/// Where a What's new demo's part of the window is, in the view's units: the sidebar, the
/// workspace panel, the tab row, the chat's input. None: not on screen.
fn spot_rect(app: &App, target: &str) -> Option<iced::Rectangle> {
    let win = app.win();
    let side = if app.sidebar.open { app.sidebar.width + sidebar::HANDLE_W + 1.0 } else { 0.0 };
    let left = if app.panel { app.panel_w + HANDLE_W + 1.0 } else { STRIP_W + 1.0 };
    let r = |x: f32, y: f32, w: f32, h: f32| Some(iced::Rectangle { x, y, width: w, height: h });
    let chat = app.shown.and_then(|id| app.tabs.iter().find(|t| t.id == id)).is_some_and(|t| matches!(t.body, Body::Chat(_)));
    let claude = app.row().iter().any(|t| Some(t.id) == app.shown && matches!(t.kind, Kind::Claude(_)));
    let centre = centre_width(app);
    // The workspace header, when it shows, pushes the tab row down.
    let header = app.workspace().is_some() && app.store.header_shown;
    let top = if header { HEADER_H + 1.0 } else { 0.0 };
    match target {
        "assets" | "side-quest" | "notes" | "mcp" if app.sidebar.open => r(win.width - side, 0.0, side, win.height - STATUS_H),
        "sidebar-tabs" if app.sidebar.open => r(win.width - side, 0.0, side, TAB_ROW_HEIGHT + 1.0),
        "usage" if app.sidebar.open => {
            let h = app.sidebar.usage_height();
            r(win.width - side, win.height - STATUS_H - h, side, h)
        }
        "workspace-panel" | "workspace-files" if app.panel => r(0.0, 0.0, left, win.height - STATUS_H),
        "workspace-header" if header => r(left, 0.0, centre, HEADER_H + 1.0),
        "tab-strip" => r(left, top, win.width - left - side, TAB_ROW_HEIGHT + 1.0),
        // The Chat | Native switch at the right of a Claude tab's header.
        "chat-native" if claude => r(left + centre - 150.0, top + TAB_ROW_HEIGHT + 1.0, 150.0, 38.0),
        "chat-input" if chat => r(left, win.height - STATUS_H - 130.0, centre, 130.0),
        // The row under the chat's input: the hint, and the mic at its right.
        "chat-mic" if chat && app.config.voice => r(left, win.height - STATUS_H - 40.0, centre, 40.0),
        // The Settings window (40 px inside the window, at most 1040 × 720), and Resources (90%).
        _ if settings_target(target).is_some() && app.settings.is_some() => {
            let (w, h) = ((win.width - 80.0).min(1040.0), (win.height - 80.0).min(720.0));
            r((win.width - w) / 2.0, (win.height - h) / 2.0, w, h)
        }
        "resources" if app.resources_open => {
            let w = (win.width * 0.9).max(720.0).min(win.width - 16.0).max(360.0);
            let h = (win.height * 0.9).max(440.0).min(win.height - 16.0).max(240.0);
            r((win.width - w) / 2.0, (win.height - h) / 2.0, w, h)
        }
        _ => None,
    }
}

/// The asset's file, absolute: old entries can hold a path relative to the tab they came from
/// (else its workspace's folder). None when there's no file, or nothing to resolve it against.
fn asset_path(store: &workspace::Store, a: &termcode_chat::sidebar::Asset) -> Option<PathBuf> {
    let path = sidebar::asset_file(&a.source)?;
    if path.is_absolute() {
        return Some(path);
    }
    let tab = store.workspaces.iter().flat_map(|w| &w.tabs).find(|t| Some(t.id) == a.origin.tab_id).map(|t| t.cwd.clone());
    Some(tab.or_else(|| store.get(a.origin.workspace).map(|w| w.root.clone()))?.join(path))
}

/// A file for a chat's input: an image as a chip (stored off the UI thread), else "@path ".
fn attach_file(app: &mut App, id: u64, path: PathBuf) -> Task<Message> {
    let Some(s) = app.chat_mut(id) else { return Task::none() };
    if images::read_image_file(&path).is_none() {
        let shown = path.strip_prefix(&s.cwd).unwrap_or(&path).to_string_lossy().into_owned();
        s.edit(iced::widget::text_editor::Action::Edit(iced::widget::text_editor::Edit::Paste(Arc::new(format!("@{shown} ")))));
        return iced::widget::operation::focus(chat::INPUT_ID);
    }
    off_thread(move || {
        let r = match images::read_image_file(&path) {
            Some(Ok(bytes)) => images::take(bytes, "dropped"),
            Some(Err(e)) => Err(e.to_string()),
            None => Err("It isn't an image any more.".into()),
        };
        Some(Message::ImageReady(id, r))
    })
}

/// The running Claude tabs, Chat or Native view (a stopped tab isn't running).
fn claude_tabs(app: &App) -> Vec<u64> {
    let claude = |id: u64| app.store.workspaces.iter().flat_map(|w| &w.tabs).any(|t| t.id == id && matches!(t.kind, Kind::Claude(_)));
    app.tabs.iter().map(|t| t.id).filter(|&id| claude(id)).collect()
}

/// Shows tab `id`, switching workspace when it's in another one.
fn show_tab(app: &mut App, id: u64) {
    if app.shown == Some(id) {
        return;
    }
    let Some((ws, ti)) = app.store.workspaces.iter().find_map(|w| Some((w.id, w.tabs.iter().position(|t| t.id == id)?))) else { return };
    if let Some(w) = app.store.get_mut(ws) {
        w.current_tab = ti;
    }
    app.store.current = Some(ws);
    app.show();
    app.save();
}

/// Assets dragged onto the main area (or added from the selection bar): into a chat's input (an
/// image as a chip, a file as "@path ", a link as its address), or their paths and addresses,
/// shell-quoted, into a shell.
fn drop_assets(app: &mut App, list: Vec<termcode_chat::sidebar::Asset>) -> Task<Message> {
    use termcode_chat::sidebar::Source;
    let Some(id) = app.shown else { return Task::none() };
    let chat = app.chat_mut(id).is_some();
    let mut tasks = Vec::new();
    let mut gone = Vec::new();
    let mut words = Vec::new();
    for a in list {
        if let Source::Url(u) = &a.source {
            if chat {
                tasks.push(update(app, Message::PasteInput(format!("{u} "))));
            } else {
                words.push(terminal::shell_quote(u));
            }
            continue;
        }
        let Some(path) = asset_path(&app.store, &a) else {
            gone.push(a.name.clone());
            continue;
        };
        if !chat {
            words.push(terminal::shell_quote(&path.to_string_lossy()));
            continue;
        }
        // An image throbac keeps is attached as it is, without a second copy.
        if let Source::Image(img) = &a.source {
            let media_type = match path.extension().and_then(|e| e.to_str()) {
                Some("jpg") => "image/jpeg",
                Some("webp") => "image/webp",
                _ => "image/png",
            };
            let stored = images::Stored { id: img.clone(), path, media_type, from: "dropped" };
            tasks.push(update(app, Message::ImageReady(id, Ok(stored))));
            continue;
        }
        tasks.push(attach_file(app, id, path));
    }
    if !words.is_empty() {
        tasks.push(update(app, Message::PasteInput(format!("{} ", words.join(" ")))));
    }
    if !gone.is_empty() {
        tasks.push(app.toasts.push(if gone.len() == 1 { "The file is gone" } else { "Some files are gone" }, gone.join(", "), false));
    }
    if chat {
        tasks.push(iced::widget::operation::focus(chat::INPUT_ID));
    }
    Task::batch(tasks)
}

/// Carries out what the sessions picker asks for. Its search box takes focus on open and after
/// every reload.
fn sessions_effect(app: &mut App, e: sessions::Effect) -> Task<Message> {
    use sessions::Effect;
    // Only a Resume uses it; anything else that closes the picker drops it.
    let resume_into = if matches!(e, Effect::None | Effect::Load { .. }) { None } else { app.resume_into.take() };
    match e {
        Effect::None => Task::none(),
        Effect::Close => {
            app.sessions = None;
            refocus_input(app)
        }
        Effect::Load { scope, here } => Task::batch([
            off_thread(move || Some(Message::Sessions(sessions::load(&claude_config(), scope, here.as_deref())))),
            iced::widget::operation::focus(sessions::SEARCH_ID),
        ]),
        Effect::Resume { id, title, folder } => {
            app.sessions = None;
            // /resume from a tab with nothing sent: the resumed session replaces it (never when
            // it picked that tab's own session, or when it is the only tab left).
            let tabs = || app.store.workspaces.iter().flat_map(|w| &w.tabs);
            let replace = resume_into.filter(|&old| {
                let own = tabs().any(|t| t.id == old && matches!(&t.kind, Kind::Claude(c) if c.session_id == id));
                !own && tabs().any(|t| t.id != old)
            });
            let task = app.resume_session(id, title, Some(folder));
            match replace {
                Some(old) => Task::batch([task, app.close(old)]),
                None => task,
            }
        }
        Effect::Group(chosen) => {
            app.sessions = None;
            open_group(app, chosen)
        }
        Effect::Browse(start) => {
            if app.browsing {
                return Task::none();
            }
            app.browsing = true;
            // Else the shown workspace's folder, else home.
            let start = start.or_else(|| app.workspace().map(|w| w.root.clone()).filter(|r| r.is_dir())).unwrap_or_else(modal::home);
            off_thread(move || Some(Message::FolderBrowsed(pick_folder(&start))))
        }
        Effect::Folder(dir) => {
            app.sessions = None;
            app.add_tab(app.folder_claude, Some(dir));
            app.save();
            Task::none()
        }
    }
}

/// Opens the rewind for chat tab `id`: your messages there, newest first.
fn open_rewind(app: &mut App, id: u64) -> Task<Message> {
    // A restore talks to Claude (rewind_files, then a restart): a sleeping tab wakes first.
    if let Err(e) = app.wake(id) {
        return app.toasts.push("Could not wake this tab", e, true);
    }
    let Some(s) = app.chat_mut(id) else { return Task::none() };
    let points = rewind::points(&s.chat.conv.items, &s.chat.conv.parents, &s.sent_at);
    if points.is_empty() {
        return app.toasts.push("Nothing to rewind yet", "Your messages in this tab are listed here once you send one.", false);
    }
    app.overlay = None;
    app.palette = None;
    app.esc_at = None;
    app.rewind = Some(rewind::Rewind::new(id, points));
    iced::widget::operation::focus(rewind::FOCUS_ID)
}

/// Carries out what the rewind list or dialog asks for.
fn rewind_update(app: &mut App, m: rewind::Msg) -> Task<Message> {
    let Some(r) = app.rewind.as_mut() else { return Task::none() };
    let tab = r.tab;
    match r.update(m) {
        rewind::Effect::None => Task::none(),
        rewind::Effect::Close => {
            app.rewind = None;
            refocus_input(app)
        }
        rewind::Effect::DryRun(uuid) => {
            let why = match app.chat_mut(tab).map(|s| s.chat.rewind_files(&uuid, true)) {
                Some(Ok(())) => return Task::none(),
                Some(Err(e)) => e.to_string(),
                None => "Claude isn't running in this tab.".to_owned(),
            };
            if let Some(r) = app.rewind.as_mut() {
                r.dry_run(&uuid, Err(why));
            }
            Task::none()
        }
        rewind::Effect::Restore(what, point) => {
            app.rewind = None;
            Task::batch([refocus_input(app), rewind_restore(app, tab, what, point)])
        }
    }
}

/// A picked restore. The code goes first, on the live process (`rewind_files`; "both" goes on
/// to the conversation only once Claude says it worked); the conversation restarts Claude.
fn rewind_restore(app: &mut App, id: u64, what: rewind::What, point: rewind::Point) -> Task<Message> {
    if app.rewind_runs.contains_key(&id) {
        return app.toasts.push("A rewind is still running in this tab", "", false);
    }
    // Closing stdin lets a turn run on; a restore waits for an idle Claude.
    if app.live(id) != Live::Quiet {
        return app.toasts.push("Claude is working", "Wait for it to finish (or press Esc to stop it), then rewind.", false);
    }
    let Some(uuid) = point.uuid.clone() else { return Task::none() };
    let run = Run { what, point, stage: RunStage::Code, at: None, fresh: None };
    if what == rewind::What::Conversation {
        return begin_restart(app, id, run);
    }
    let Some(s) = app.chat_mut(id) else { return Task::none() };
    if let Err(e) = s.chat.rewind_files(&uuid, false) {
        return app.toasts.push("Could not restore the code", e.to_string(), true);
    }
    app.rewind_runs.insert(id, run);
    Task::none()
}

/// The conversation's restore: ends the tab's Claude (one writer per session), to start it again
/// at the message before the picked one, or as a new session when that was the first.
fn begin_restart(app: &mut App, id: u64, mut run: Run) -> Task<Message> {
    use termcode_core::conversation::Parent;
    let sid = app.store.workspaces.iter().flat_map(|w| &w.tabs).find(|t| t.id == id).and_then(|t| match &t.kind {
        Kind::Claude(c) => Some(c.session_id.clone()),
        Kind::Shell => None,
    });
    let Some(sid) = sid else { return Task::none() };
    match &run.point.parent {
        Parent::Message(p) => run.at = Some(p.clone()),
        Parent::First => run.fresh = Some((sid, termcode_core::claude::new_uuid())),
        Parent::Unknown => {
            return app.toasts.push("Can't restore the conversation", "throbac doesn't know which message came before this one.", false);
        }
    }
    let Some(s) = app.chat_mut(id) else { return Task::none() };
    s.chat.close();
    run.stage = RunStage::Closing;
    app.rewind_runs.insert(id, run);
    // The usual view-switch guard: killed if it hasn't ended in time, no other switch meanwhile.
    app.switching.push(id);
    toast::after(SWITCH_GRACE, Message::SwitchTimeout(id))
}

/// After a chat tab's output: its rewind_files answers (the dialog's dry run, a restore's
/// result), and a restarted Claude being up.
fn rewind_out(app: &mut App, id: u64) -> Task<Message> {
    let Some(s) = app.chat_mut(id) else { return Task::none() };
    let answers = std::mem::take(&mut s.chat.rewinds);
    let ready = s.chat.ready();
    let mut tasks = Vec::new();
    for a in answers {
        if a.dry_run {
            if let Some(r) = app.rewind.as_mut().filter(|r| r.tab == id) {
                r.dry_run(&a.uuid, a.result);
            }
            continue;
        }
        let Some(run) = app.rewind_runs.remove(&id) else { continue };
        if run.stage != RunStage::Code || run.point.uuid.as_deref() != Some(a.uuid.as_str()) {
            app.rewind_runs.insert(id, run);
            continue;
        }
        match rewind::code_done(&a.result) {
            Ok(body) => {
                tasks.push(app.toasts.push("Restored the code", body, false));
                if run.what == rewind::What::Both {
                    tasks.push(begin_restart(app, id, run));
                }
            }
            // A failed code restore stops there: "both" leaves the conversation as it is.
            Err(why) => {
                let more = if run.what == rewind::What::Both { " The conversation was left as it is." } else { "" };
                tasks.push(app.toasts.push("Could not restore the code", format!("{why}{more}"), true));
            }
        }
    }
    if ready && app.rewind_runs.get(&id).is_some_and(|r| r.stage == RunStage::Starting) {
        tasks.push(rewind_ready(app, id));
    }
    Task::batch(tasks)
}

/// The restarted Claude answered `initialize` (`system/init` only comes with a prompt): the chat
/// drops the picked message and everything after it, and the message goes back in the input.
fn rewind_ready(app: &mut App, id: u64) -> Task<Message> {
    use termcode_core::conversation::Parent;
    let Some(run) = app.rewind_runs.remove(&id) else { return Task::none() };
    let shown = app.shown == Some(id);
    let Some(s) = app.chat_mut(id) else { return Task::none() };
    let (cut, tip) = match &run.at {
        Some(p) => (run.point.uuid.as_deref(), Parent::Message(p.clone())),
        None => (None, Parent::First),
    };
    s.rewound(cut, tip, &run.point.text);
    let body = if run.fresh.is_some() {
        "A new session in this tab, with your message back in the input."
    } else {
        "Claude is back at the message before yours, and it is in the input to send or edit."
    };
    let toast = app.toasts.push("Rewound the conversation", body, false);
    if shown && app.popup.is_none() { Task::batch([toast, iced::widget::operation::focus(chat::INPUT_ID)]) } else { toast }
}

/// The tab's Claude ended while a rewind runs: the old process (start Claude again at the
/// message), or the new one before it was up (a bad resume point exits at once: resume it plainly,
/// everything kept). None: not a rewind's exit, the usual handling applies.
fn rewind_exited(app: &mut App, id: u64, failed: bool, why: &str) -> Option<Task<Message>> {
    let stage = app.rewind_runs.get(&id)?.stage;
    if stage == RunStage::Code || (stage == RunStage::Starting && !failed) {
        app.rewind_runs.remove(&id);
        return None;
    }
    let mut run = app.rewind_runs.remove(&id)?;
    // What the chat shows stays on screen through the restart, until the cut.
    let shown = app.chat_mut(id).map(chat::Session::take_shown);
    app.stop(|t| t == id);
    if stage == RunStage::Closing {
        app.switching.retain(|&t| t != id);
        if let Some((_, new)) = &run.fresh {
            app.set_session(id, new);
        }
        app.restart_at(id, run.at.as_deref());
        if let (Some(s), Some(shown)) = (app.chat_mut(id), shown) {
            s.put_shown(shown);
            run.stage = RunStage::Starting;
            app.rewind_runs.insert(id, run);
        }
        return Some(Task::none());
    }
    app.switching.retain(|&t| t != id);
    if let Some((old, _)) = &run.fresh {
        app.set_session(id, old);
    }
    app.restart(id);
    if let (Some(s), Some(shown)) = (app.chat_mut(id), shown) {
        s.put_shown(shown);
    }
    let why = why.trim_end_matches(['.', '\n']);
    let body = if why.is_empty() { "Resumed it as it was.".to_owned() } else { format!("{why}. Resumed it as it was.") };
    Some(app.toasts.push("Could not rewind the conversation", body, true))
}

/// Sessions that are tabs, for the picker's rows: open, or in a closed workspace (its name).
fn session_marks(app: &App) -> Vec<(String, sessions::Mark)> {
    app.store
        .workspaces
        .iter()
        .flat_map(|w| {
            w.tabs.iter().filter_map(move |t| match &t.kind {
                Kind::Claude(c) => Some((
                    c.session_id.clone(),
                    if w.state == workspace::State::Open { sessions::Mark::Open } else { sessions::Mark::Closed(w.name.clone()) },
                )),
                Kind::Shell => None,
            })
        })
        .collect()
}

/// New workspace → From sessions…: a workspace at the first session's folder (named after it),
/// one Claude tab per session, each resumed in its own folder. A session that is already a tab
/// is skipped (never two Claudes on one session).
fn open_group(app: &mut App, chosen: Vec<sessions::Chosen>) -> Task<Message> {
    let taken: Vec<String> = session_marks(app).into_iter().map(|(id, _)| id).collect();
    let (fresh, skipped): (Vec<_>, Vec<_>) = chosen.into_iter().partition(|(id, _, _)| !taken.contains(id));
    let note = if skipped.is_empty() {
        Task::none()
    } else {
        let titles: Vec<String> = skipped.iter().map(|(_, t, _)| termcode_chat::sidebar::label(t, 40)).collect();
        let n = skipped.len();
        app.toasts.push(
            format!("Skipped {n} already open"),
            format!("{} already a tab: {}", if n == 1 { "It's" } else { "They're" }, titles.join(", ")),
            false,
        )
    };
    let Some(root) = fresh.first().map(|c| c.2.clone()) else { return note };
    let name =
        app.store.free_name(&root.file_name().map_or_else(|| root.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned()));
    let ws = app.store.create(&root, Some(&name));
    // Only the sessions: the new Claude tab create() starts with goes before anything runs.
    if let Some(w) = app.store.get_mut(ws) {
        w.tabs.clear();
    }
    for (id, title, folder) in fresh {
        let _ = app.resume_session(id, title, Some(folder));
    }
    if let Some(w) = app.store.get_mut(ws) {
        w.current_tab = 0;
    }
    app.panel = true;
    app.store.panel_shown = true;
    app.show();
    app.save();
    Task::batch([app.toasts.push(format!("Created workspace {name}"), "Each session resumes in its own folder.", false), note])
}

/// After the pop-up: a card waiting in the shown chat (with an empty input) takes the keys, as
/// when it arrived; otherwise the input.
fn refocus_chat(app: &App) -> Task<Message> {
    let card = app.shown.is_some_and(|id| {
        app.tabs.iter().any(|t| t.id == id && matches!(&t.body, Body::Chat(s) if s.card.is_some() && s.input.text().trim().is_empty()))
    });
    if card { iced::widget::operation::focus(card::FOCUS_ID) } else { refocus_input(app) }
}

/// Focus back in the chat input when the shown tab is a chat (after the palette closes).
fn refocus_input(app: &App) -> Task<Message> {
    let chat = app.shown.is_some_and(|id| app.tabs.iter().any(|t| t.id == id && matches!(t.body, Body::Chat(_))));
    if chat { iced::widget::operation::focus(chat::INPUT_ID) } else { Task::none() }
}

/// The palette's commands (group, label, shortcut) and what each runs.
fn palette_entries(app: &App) -> (Vec<picker::Entry>, Vec<Message>) {
    let chat = app.shown.filter(|&id| app.tabs.iter().any(|t| t.id == id && matches!(t.body, Body::Chat(_))));
    let mut all = vec![
        ("Tab", "New Claude Code tab", "", Message::NewTabKind(true)),
        ("Tab", "New shell tab", "Ctrl+Shift+T", Message::NewTabKind(false)),
        ("Tab", "Close tab", "Ctrl+Shift+W", Message::CloseActive),
        ("Tab", "Next tab", "Alt+Shift+→", Message::Step(1)),
        ("Tab", "Previous tab", "Alt+Shift+←", Message::Step(-1)),
        ("Tab", "Switch chat / native view", "Ctrl+Shift+M", Message::ToggleView),
        ("Workspace", "New workspace…", "", Message::NewWsOpen),
        ("Workspace", "Next workspace", "Alt+Shift+↓", Message::WorkspaceStep(1)),
        ("Workspace", "Previous workspace", "Alt+Shift+↑", Message::WorkspaceStep(-1)),
        ("Workspace", "Terminate all sessions…", "", Message::Ask(Confirm::TerminateAll)),
        ("View", "Show / hide the workspace panel", "Ctrl+Shift+E", Message::TogglePanel),
        ("View", "Show / hide the sidebar", "Ctrl+Alt+B", Message::Sidebar(sidebar::Msg::Toggle)),
        ("View", "Side quest", "Ctrl+Shift+B", Message::Sidebar(sidebar::Msg::ToggleBtw)),
        ("View", "Sidebar: MCP servers", "", Message::Sidebar(sidebar::Msg::Show(sidebar::Panel::Mcp))),
        ("View", "Sidebar: choose and order tabs…", "", Message::Sidebar(sidebar::Msg::Customize)),
        ("View", "Zoom in", "Ctrl+=", Message::Zoom(1)),
        ("View", "Zoom out", "Ctrl+-", Message::Zoom(-1)),
        ("View", "Reset zoom", "Ctrl+0", Message::ZoomReset),
        ("View", "Theme: throbac", "", Message::Appearance(Appearance::Termcode)),
        ("View", "Theme: Warm Light", "", Message::Appearance(Appearance::ClaudeLight)),
        ("View", "Theme: Warm Dark", "", Message::Appearance(Appearance::ClaudeDark)),
        ("View", "Theme: Match system", "", Message::Appearance(Appearance::System)),
        ("Settings", "Settings…", "Ctrl+,", Message::OpenSettings(settings::View::Main)),
        ("throbac", "Quit throbac", "", Message::QuitAsk),
        ("Settings", "Aliases…", "", Message::OpenSettings(settings::View::Aliases)),
        ("Settings", "Status line…", "", Message::OpenSettings(settings::View::StatusLine)),
        ("Settings", "Workspace profiles…", "", Message::OpenSettings(settings::View::Profiles)),
        ("Settings", "throbac's MCP server for Claude Code…", "", Message::OpenSettings(settings::View::Claude)),
        ("Help", "Guide", "?", Message::Guide),
        ("Help", "What's new in this version", "", Message::WhatsNewOpen),
        ("Help", "Welcome tour", "", Message::TourOpen),
        ("throbac", "Check for updates: throbac and Claude Code", "", Message::CheckAll),
        ("Claude", "Check Claude Code again", "/tc update", Message::RecheckClaude),
        ("View", "Resources…", "", Message::ResourcesOpen),
        ("Go", "Go to line…", "Ctrl+G", Message::Goto(goto::Msg::Open(true))),
        ("Tab", "Split right: a shell beside the tab", "Ctrl+\\", Message::Split(false)),
        ("Tab", "Split down: a shell below the tab", "", Message::Split(true)),
    ];
    // Windows: no Match system (it reads GNOME's setting).
    if cfg!(windows) {
        all.retain(|(_, label, _, _)| *label != "Theme: Match system");
    }
    all.push(if app.config.auto_continue {
        ("Claude", "Auto-continue after usage limits: turn off", "", Message::AutoContinue(false))
    } else {
        ("Claude", "Auto-continue after usage limits: turn on", "", Message::AutoContinue(true))
    });
    all.push(if app.config.keep_awake {
        ("throbac", "Keep the PC awake: turn off", "", Message::KeepAwake(false))
    } else {
        ("throbac", "Keep the PC awake: turn on", "", Message::KeepAwake(true))
    });
    if let Some(w) = app.workspace() {
        all.push(("Workspace", "Change this workspace's profile…", "", Message::ProfileDialog(w.id)));
    }
    match app.upd {
        Upd::Available(_) => all.push(("throbac", "Update throbac…", "", Message::UpdateMenu)),
        Upd::Ready => all.push(("throbac", "Restart into the updated throbac", "", Message::RestartApp)),
        _ => {}
    }
    if let Some(id) = app.shown.filter(|id| app.splits.contains_key(id)) {
        all.push(("Tab", "Close split", "Ctrl+\\", Message::SplitClose(id)));
    }
    // Claude Code updates: restart on the installed version (only while a tab is behind), update.
    if let Some(id) = app.shown.filter(|&id| claude_update::outdated(app, id)) {
        all.push(("Claude", "Restart on new Claude Code", "", Message::Cc(claude_update::Msg::Restart(id))));
    }
    if !claude_update::outdated_tabs(app).is_empty() {
        all.push(("Claude", "Restart all Claude tabs on new version", "", Message::Cc(claude_update::Msg::RestartAll)));
    }
    if app.cc.available().is_some() && !app.cc.updating {
        all.push(("Claude", "Update Claude Code", "claude update", Message::Cc(claude_update::Msg::Update)));
    }
    all.push(("Claude", "Check for Claude Code updates", "", Message::Cc(claude_update::Msg::CheckNow)));
    if let Some(id) = chat {
        all.push(("Claude", "Model and effort…", "Alt+P", Message::OpenPicker));
        all.push(("Claude", "Next permission mode", "Shift+Tab", Message::CycleMode(id)));
        all.push(("Claude", "Rewind…", "Esc Esc", Message::RewindOpen));
        all.push(("Claude", "Remote control", "/rc", Message::RemoteControl(id)));
        if app.config.voice {
            let on = app.voice.dictation.as_ref().is_some_and(|d| d.tab == id);
            all.push(("Claude", if on { "Stop voice input" } else { "Start voice input" }, "hold Space", Message::VoiceToggle));
        }
    }
    all.push(("Settings", "Voice…", "", Message::OpenSettings(settings::View::Voice)));
    all.into_iter()
        .map(|(group, label, hint, m)| (picker::Entry { group: group.into(), label: label.into(), hint: hint.into() }, m))
        .unzip()
}

/// The command palette: a scrim, and a box 60 px from the top with the query and the rows.
fn palette_view<'a>(app: &App, q: &'a str, cur: usize) -> Element<'a, Message> {
    let (entries, _) = palette_entries(app);
    let rows = column(picker::palette(&entries, q).into_iter().enumerate().map(|(row, (i, pos))| {
        let e = &entries[i];
        let on = row == cur;
        let (fg, dim) = if on { (p().on_picked, p().on_picked_dim) } else { (p().strong, p().dim) };
        let line = iced::widget::row![
            text(e.group.clone()).size(11).color(dim).width(84),
            container(chat::matched(&e.label, &pos, UI_FONT, 13.0, fg)).width(Length::Fill),
            text(e.hint.clone()).font(terminal::FONT).size(11).color(dim).shaping(text::Shaping::Advanced),
        ]
        .spacing(8)
        .align_y(Alignment::Center);
        button(line)
            .padding([6, 12])
            .width(Length::Fill)
            .on_press(Message::PaletteRun(Some(row)))
            .style(move |_, _| button::Style {
                background: on.then_some(Background::Color(p().picked)),
                border: Border { radius: shape().row.into(), ..Border::default() },
                ..Default::default()
            })
            .into()
    }));
    let input = iced::widget::text_input("Type a command", q)
        .id(PALETTE_ID)
        .on_input(Message::PaletteQuery)
        .on_submit(Message::PaletteRun(None))
        .size(14)
        .padding([10, 12])
        .style(|_, _| iced::widget::text_input::Style {
            background: Background::Color(p().panel),
            border: Border { color: p().border_hi, width: 1.0, radius: shape().control.into() },
            icon: p().strong,
            placeholder: p().placeholder_dim,
            value: p().strong,
            selection: p().selection_dim,
        });
    // × closes it, as do Esc and a click outside.
    let close = button(text("×").size(20)).padding([0, 6]).on_press(Message::Cancel).style(|_, status| button::Style {
        background: None,
        text_color: if status == button::Status::Hovered { p().strong } else { p().dim },
        ..button::Style::default()
    });
    let head = iced::widget::row![input, close].spacing(4).align_y(Alignment::Center);
    let width = (app.win().width * 0.92).min(640.0);
    let rows = iced::widget::scrollable(rows).height(Length::Shrink).spacing(4);
    let panel = container(column![head, rows].spacing(6)).padding(8).width(width).max_height(500).style(|_| container::Style {
        background: Some(Background::Color(p().element)),
        border: Border { color: p().border_hi, width: 1.0, radius: shape().surface.into() },
        ..Default::default()
    });
    // The scrim catches clicks outside the box and closes it; the box itself keeps its clicks.
    let scrim = mouse_area(container(Space::new()).width(Length::Fill).height(Length::Fill).style(|_| fill(p().scrim_soft)))
        .on_press(Message::Cancel)
        .on_right_press(Message::Cancel)
        .interaction(iced::mouse::Interaction::Idle);
    let placed = container(iced::widget::opaque(panel))
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::Center)
        .padding(iced::Padding { top: 60.0, ..Default::default() });
    iced::widget::opaque(iced::widget::stack![scrim, placed])
}

/// After a sleep: the tabs whose usage limit reset while the PC slept. They continue by
/// themselves when the countdown ends.
fn wake_dialog<'a>(app: &'a App, w: &Wake) -> Element<'a, Message> {
    let clock = |t: i64| termcode_chat::usage::clock_time(t + termcode_chat::usage::local_offset(t), app.config.clock);
    let names: Vec<String> = w.tabs.iter().map(|t| app.title(*t)).collect();
    let left = (w.until - termcode_chat::usage::now()).max(0);
    let n = w.tabs.len();
    let body = format!(
        "The PC slept from {} to {}, and the usage limit reset meanwhile for {n} {}: {}.\n\nThey continue in {left} s unless you say not to.",
        clock(w.from),
        clock(w.to),
        plural(n, "tab"),
        names.join(", ")
    );
    let buttons = vec![
        modal::action("Not now", Message::WakeAnswer(false), modal::Kind::Plain),
        modal::action("Continue now", Message::WakeAnswer(true), modal::Kind::Primary),
    ];
    // ×, a click outside and Esc are "Not now", as Cancel is in other dialogs.
    modal::sized_on(520.0, "Continue the tabs the usage limit stopped?".to_owned(), modal::body(body), buttons, Message::WakeAnswer(false))
}

/// "Quit throbac?": the busy tabs (why; a click shows one), the tabs waiting for a usage limit,
/// then the others, which simply resume next time.
fn quit_dialog(app: &App) -> Element<'_, Message> {
    let (busy, waits) = app.quit_stakes();
    let order = app.store.workspaces.iter().flat_map(|w| w.tabs.iter().map(|t| t.id));
    let idle: Vec<u64> = order.filter(|&id| app.running(id) && !busy.contains(&id) && !waits.contains(&id)).collect();
    let n = busy.len();
    let mut lead = Vec::new();
    if n > 0 {
        lead.push(format!(
            "{n} {} busy: quitting stops {}. A reply in progress is lost and background commands end.",
            if n == 1 { "tab is" } else { "tabs are" },
            if n == 1 { "it" } else { "them" }
        ));
    }
    if !waits.is_empty() {
        lead.push("Tabs waiting for the usage limit won't continue while throbac is closed.".to_owned());
    }
    lead.push("Every tab resumes next time you open throbac.".to_owned());
    let heading = |s: String| text(s).size(11).font(Font { weight: Weight::Bold, ..UI_FONT }).color(p().muted);
    let entry = |id: u64, why: String, color: Color| {
        let ws = app.store.workspaces.iter().find(|w| w.tabs.iter().any(|t| t.id == id)).map(|w| w.name.clone()).unwrap_or_default();
        let line = row![
            text(ws).size(12.5).color(p().dim).wrapping(text::Wrapping::None),
            text("·").size(12.5).color(p().dim),
            text(app.title(id))
                .size(12.5)
                .font(Font { weight: Weight::Semibold, ..UI_FONT })
                .color(p().strong)
                .wrapping(text::Wrapping::None),
            Space::new().width(Length::Fill),
            text(why).size(12).color(color).wrapping(text::Wrapping::None),
        ]
        .spacing(6)
        .align_y(Alignment::Center);
        button(line).width(Length::Fill).padding([4, 10]).on_press(Message::Cc(claude_update::Msg::ShowTab(id))).style(|_, status| {
            button::Style {
                background: (status == button::Status::Hovered).then_some(Background::Color(p().hover)),
                text_color: p().text,
                border: Border { radius: shape().control.into(), ..Border::default() },
                ..button::Style::default()
            }
        })
    };
    let mut list = column![].spacing(2);
    if !busy.is_empty() {
        list = list.push(heading(format!("BUSY · {}", busy.len())));
        for &id in &busy {
            list = list.push(entry(id, busy::line(&app.busy_why(id)), p().warn));
        }
    }
    if !waits.is_empty() {
        list = list.push(
            container(heading(format!("WAITING FOR THE USAGE LIMIT · {}", waits.len())))
                .padding(iced::Padding { top: 8.0, ..iced::Padding::ZERO }),
        );
        for &id in &waits {
            list = list.push(entry(id, "won't continue".to_owned(), p().warn));
        }
    }
    if !idle.is_empty() {
        list =
            list.push(container(heading(format!("NOT BUSY · {}", idle.len()))).padding(iced::Padding { top: 8.0, ..iced::Padding::ZERO }));
        for &id in &idle {
            list = list.push(entry(id, "idle".to_owned(), p().dim));
        }
    }
    let body = column![modal::body(lead.join(" ")), container(scrollable(list).height(Length::Shrink)).max_height(300.0)].spacing(12);
    let mut buttons = vec![modal::action("Cancel", Message::Cancel, modal::Kind::Plain)];
    if busy.is_empty() {
        buttons.push(modal::action("Quit", Message::Confirmed, modal::Kind::Danger));
    } else {
        let claude = busy.iter().any(|&id| app.busy_why(id).iter().any(busy::Why::is_claude));
        buttons.push(modal::action("Quit now", Message::Confirmed, modal::Kind::Danger));
        buttons.push(modal::action(
            if claude { "Quit when Claude finishes" } else { "Quit when it finishes" },
            Message::QuitWhenIdle,
            modal::Kind::Primary,
        ));
    }
    modal::sized_on(560.0, "Quit throbac?".to_owned(), body.into(), buttons, Message::Cancel)
}

/// The busy tabs finished while the question about them was open.
const NONE_BUSY: &str = "No tab is busy any more.";

/// Confirms in the small modal: Esc, ×, Cancel or the scrim cancel; Enter or the danger button confirm.
fn confirm_dialog(app: &App, c: Confirm) -> Element<'_, Message> {
    let (title, body, action) = match c {
        Confirm::ClaudeRestart => {
            return match &app.cc.ask {
                Some(a) => claude_update::ask_view(app, a),
                None => Space::new().into(),
            };
        }
        Confirm::Paste => {
            let n = app.paste_ask.as_ref().map_or(0, |(_, t)| t.lines().count());
            let lines = plural(n, "line");
            (
                format!("Paste {n} {lines} into the shell?"),
                format!("This text has {n} {lines}. This shell will run each line as you paste. Paste anyway?"),
                "Paste",
            )
        }
        Confirm::Restart => {
            // Each busy tab by name (any open workspace), with why; a click shows it.
            let busy = app.busy_tabs();
            let claude = busy.iter().any(|&id| app.busy_why(id).iter().any(busy::Why::is_claude));
            let n = busy.len();
            let after = "Claude tabs resume their conversations and shells start again in their folders.";
            let lead = if n == 0 {
                format!("{NONE_BUSY} {after}")
            } else {
                format!(
                    "{n} {} busy. Restarting now stops {}: a reply in progress is lost and background commands end. {after}",
                    if n == 1 { "tab is" } else { "tabs are" },
                    if n == 1 { "it" } else { "them" }
                )
            };
            let body = column![modal::body(lead), claude_update::busy_list(app, &busy, App::busy_why)].spacing(12);
            let mut buttons = vec![modal::action("Cancel", Message::Cancel, modal::Kind::Plain)];
            if n == 0 {
                buttons.push(modal::action("Restart", Message::Confirmed, modal::Kind::Primary));
            } else {
                let wait = if claude { "Restart when Claude finishes" } else { "Restart when it finishes" };
                buttons.push(modal::action("Restart now", Message::Confirmed, modal::Kind::Danger));
                buttons.push(modal::action(wait, Message::RestartWhenIdle, modal::Kind::Primary));
            }
            return modal::small("Restart throbac?".to_owned(), body.into(), buttons);
        }
        Confirm::Quit => return quit_dialog(app),
        Confirm::Delete(ws) => {
            let w = app.store.get(ws);
            let name = w.map_or(String::new(), |w| w.name.clone());
            let n = w.map_or(0, |w| w.tabs.len());
            let root = w.map_or(String::new(), |w| workspace::tilde(&w.root, &modal::home()));
            (
                format!("Delete {name}?"),
                format!(
                    "throbac forgets this workspace and stops its {n} {}. Files in {root} are not touched, and Claude's own session history stays in ~/.claude.",
                    plural(n, "session")
                ),
                "Delete workspace",
            )
        }
        Confirm::TerminateWorkspace(ws) => {
            let name = app.store.get(ws).map_or(String::new(), |w| w.name.clone());
            let n = app.tabs_of(ws).iter().filter(|&&t| app.running(t)).count();
            (
                format!("Terminate all in {name}?"),
                format!(
                    "This stops {n} running {} in {name}, including any Claude turn in progress and any waiting prompt. Tabs stay, and Enter in a tab resumes it.",
                    plural(n, "session")
                ),
                "Terminate all",
            )
        }
        Confirm::McpAdd => {
            let exe = mcp::exe().map_or_else(|| "throbac".to_owned(), |e| e.display().to_string());
            let body = format!(
                "• Claude can then find your workspaces, notes, pins and assets, in every project\n• It can change some settings, a workspace's profile, and the tab on screen: a notice says so each time\n• Private notes, and what looks like a key or token, stay hidden from it\n• Open Claude tabs see it after they restart\n• Remove it in Settings → Claude tabs any time\n\nThis runs:\nclaude mcp add --scope user {} -- {exe} {}",
                mcp::NAME,
                mcp::FLAG
            );
            let buttons = vec![
                modal::action("Cancel", Message::Cancel, modal::Kind::Plain),
                modal::action("Add to Claude Code", Message::Confirmed, modal::Kind::Primary),
            ];
            return modal::small("Add throbac's MCP server to Claude Code?".to_owned(), modal::body(body), buttons);
        }
        Confirm::GuardStop(id) => {
            let (title, body) = memguard::stop_question(app, id);
            let buttons = vec![
                modal::action("Cancel", Message::Cancel, modal::Kind::Plain),
                modal::action("Stop it", Message::Confirmed, modal::Kind::Danger),
            ];
            return modal::small(title, modal::body(body), buttons);
        }
        Confirm::CloseTab(id) => {
            let claude = app.row().iter().any(|t| t.id == id && matches!(t.kind, Kind::Claude(_)));
            let why = busy::line(&app.busy_why(id));
            let (state, resume) = (format!("This tab is busy ({why}). Closing stops it"), "the conversation is saved and can be resumed.");
            (
                format!("Close {}?", app.title(id)),
                match (why.is_empty(), claude) {
                    (false, true) => format!("{state}; {resume}"),
                    (false, false) => format!("{state}."),
                    // It finished while this was open.
                    (true, true) => format!("This tab isn't busy any more; {resume}"),
                    (true, false) => "This tab isn't busy any more.".to_owned(),
                },
                "Close tab",
            )
        }
        Confirm::CloseWorkspace(ws) => {
            let name = app.store.get(ws).map_or(String::new(), |w| w.name.clone());
            let busy: Vec<u64> = app.tabs_of(ws).into_iter().filter(|&t| app.busy(t)).collect();
            let n = busy.len();
            let after = "Conversations are saved, and reopening the workspace resumes them.";
            let lead = if n == 0 {
                format!("{NONE_BUSY} {after}")
            } else {
                format!(
                    "{n} {} busy. Closing stops {}: a reply in progress is lost and running commands end. {after}",
                    if n == 1 { "tab is" } else { "tabs are" },
                    if n == 1 { "it" } else { "them" }
                )
            };
            let body = column![modal::body(lead), claude_update::busy_list(app, &busy, App::busy_why)].spacing(12);
            let buttons = vec![
                modal::action("Cancel", Message::Cancel, modal::Kind::Plain),
                modal::action("Close workspace", Message::Confirmed, modal::Kind::Danger),
            ];
            return modal::small(format!("Close {name}?"), body.into(), buttons);
        }
        Confirm::DiscardMarks => (
            "Discard your marks?".to_owned(),
            "These marks and notes haven't been sent or saved editable. Closing throws them away.".to_owned(),
            "Discard",
        ),
        Confirm::TerminateAll => {
            let n = app.tabs.len();
            let ws = app.store.workspaces.iter().filter(|w| w.tabs.iter().any(|t| app.running(t.id))).count();
            (
                "Terminate all sessions?".to_owned(),
                format!(
                    "This stops {n} running {} in {ws} {}, including any Claude turn in progress and the waiting permission prompt. Tabs stay, and Enter in a tab resumes it.",
                    plural(n, "session"),
                    plural(ws, "workspace")
                ),
                "Terminate all",
            )
        }
    };
    let buttons =
        vec![modal::action("Cancel", Message::Cancel, modal::Kind::Plain), modal::action(action, Message::Confirmed, modal::Kind::Danger)];
    modal::small(title, modal::body(body), buttons)
}

/// Tab `from` dropped on tab `target`: (their workspace, where it goes, whether it lands before
/// `target`, coming from after it). None for itself or a tab of another workspace.
fn tab_move(store: &Store, from: u64, target: u64) -> Option<(u64, usize, bool)> {
    let place = |id: u64| store.workspaces.iter().find_map(|w| w.tabs.iter().position(|t| t.id == id).map(|i| (w.id, i)));
    let ((fw, fi), (tw, ti)) = (place(from)?, place(target)?);
    (fw == tw && from != target).then_some((tw, ti, fi > ti))
}

/// Workspace `ws` can take tab `tab` from another one: it's open and not the tab's own.
fn takes_tab(store: &Store, tab: u64, ws: u64) -> bool {
    store.get(ws).is_some_and(|w| w.state == workspace::State::Open) && store.workspace_of(tab).is_some_and(|w| w.id != ws)
}

/// A tab dropped on tab `target` of another open workspace: that workspace, and the place it
/// lands (before `target`).
fn tab_into(store: &Store, from: u64, target: u64) -> Option<(u64, usize)> {
    let w = store.workspace_of(target)?;
    takes_tab(store, from, w.id).then(|| (w.id, w.tabs.iter().position(|t| t.id == target).unwrap_or(w.tabs.len())))
}

/// While a tab is dragged over tab `target` (in the strip or the panel), where its marker goes:
/// Some(true) before `target`, Some(false) after; None when no tab drag is over it. A tab of
/// another workspace lands before it.
fn tab_landing(app: &App, target: u64) -> Option<bool> {
    let Some(Drag { carry: Carry::Tab(from, _), at: Some(_), .. }) = &app.drag else { return None };
    let over = app.hover_tab == Some(target) || app.hover_row == Some(target);
    if !over {
        return None;
    }
    tab_move(&app.store, *from, target).map(|(_, _, before)| before).or_else(|| tab_into(&app.store, *from, target).map(|_| true))
}

/// A click on `id` at `now` is the second of a double-click: the `last` click was on it, under
/// 400 ms before (a panel tab row's or workspace's rename).
fn second_click(last: Option<(u64, std::time::Instant)>, id: u64, now: std::time::Instant) -> bool {
    last.is_some_and(|(was, at)| was == id && now.saturating_duration_since(at) < std::time::Duration::from_millis(400))
}

/// The right-click entry that shows a tab's or workspace's folder in the file manager.
const OPEN_FOLDER: &str = if cfg!(windows) {
    "Open in Explorer"
} else if cfg!(target_os = "macos") {
    "Open in Finder"
} else {
    "Open in file manager"
};

fn workspace_menu(app: &App, w: &workspace::Workspace) -> Vec<menu::Entry> {
    let facts = WsMenuFacts {
        index: app.store.workspaces.iter().position(|x| x.id == w.id).unwrap_or(0),
        count: app.store.workspaces.len(),
        current: app.store.current == Some(w.id),
        running: w.tabs.iter().any(|t| app.running(t.id)),
        auto_global: app.config.auto_continue,
        sound: sound_state(app, w).1,
    };
    ws_menu(w, &facts)
}

/// What a workspace's menu shows besides the workspace itself.
struct WsMenuFacts {
    /// Its place in the list, and how many there are (the arrows; Delete needs another).
    index: usize,
    count: usize,
    /// It is the one shown (no Switch to).
    current: bool,
    /// A tab of it runs (Terminate all).
    running: bool,
    /// Settings' auto-continue switch.
    auto_global: bool,
    /// Its sounds, in a few words (`sound_state`).
    sound: &'static str,
}

/// The workspace menu: a first row of colour swatches with Move up / Move down arrows, then what
/// to do with it; Rename… just above Close workspace, Delete last after a line. A closed one has
/// Reopen and no running-tab rows.
fn ws_menu(w: &workspace::Workspace, f: &WsMenuFacts) -> Vec<menu::Entry> {
    use menu::Entry;
    let delete = Entry::danger("Delete workspace…", "forget it", (f.count > 1).then_some(Message::Ask(Confirm::Delete(w.id))));
    let rename = Entry::item("Rename…", "double-click", Some(Message::RenameStart(w.id)));
    // "None" first, then the palette; the workspace's own colour is marked.
    let swatches = std::iter::once((None, w.colour.is_none(), Message::WorkspaceColour(w.id, None)))
        .chain(
            workspace::COLOURS
                .iter()
                .map(|&c| (ws_colour(Some(c)), w.colour.as_deref() == Some(c), Message::WorkspaceColour(w.id, Some(c)))),
        )
        .collect();
    let up = (f.index > 0).then(|| Message::MoveWorkspace(w.id, f.index - 1));
    let down = (f.index + 1 < f.count).then(|| Message::MoveWorkspace(w.id, f.index + 1));
    let bar = Entry::Bar { swatches, buttons: vec![(icons::Icon::Up, up), (icons::Icon::Down, down)] };
    let pick_profile = Entry::item("Profile…", w.profile.title(), Some(Message::ProfileDialog(w.id)))
        .with_icon(profile_icon(w.profile), profile_colour(w.profile));
    let pick_sound = Entry::item("Sound…", f.sound, Some(Message::WsSoundMenu(w.id)));
    let open_folder = Entry::item(OPEN_FOLDER, "", Some(Message::OpenFolder(w.root.clone())));
    if w.state == workspace::State::Closed {
        return vec![
            bar,
            Entry::item("Reopen", "resumes everything", Some(Message::ShowWorkspace(w.id))),
            open_folder,
            pick_profile,
            pick_sound,
            rename,
            Entry::Sep,
            delete,
        ];
    }
    // Auto-continue here: the same switch as the header's (its override, else Settings');
    // flipping stores a value only where it differs from Settings.
    let auto = profile::auto_continue(w.auto_continue, f.auto_global);
    let flip = profile::auto_continue_flip(w.auto_continue, f.auto_global);
    vec![
        bar,
        Entry::item("Switch to", "", (!f.current).then_some(Message::ShowWorkspace(w.id))),
        open_folder,
        pick_profile,
        pick_sound,
        Entry::toggle("Auto-continue here", auto, Message::WsAutoContinue(w.id, flip)),
        Entry::item("Terminate all in this workspace…", "", f.running.then_some(Message::Ask(Confirm::TerminateWorkspace(w.id)))),
        rename,
        Entry::item("Close workspace", "save + stop", Some(Message::CloseWorkspace(w.id))),
        Entry::Sep,
        delete,
    ]
}

/// The profile `d` steps from `p` in the dialog's row (← →), stopping at the ends.
fn profile_step(p: workspace::Profile, d: isize) -> workspace::Profile {
    let all = workspace::Profile::ALL;
    let i = all.iter().position(|&x| x == p).unwrap_or(0) as isize;
    all[(i + d).clamp(0, all.len() as isize - 1) as usize]
}

/// The profile dialog (the workspace menu's Profile…, the header's tag): the profiles table, a
/// header click picks one (← → too); nothing changes until Apply.
fn profile_dialog(app: &App, ws: u64, picked: workspace::Profile) -> Element<'_, Message> {
    let Some(w) = app.store.get(ws) else { return Space::new().into() };
    let for_line = row![
        text(format!("For {} · now", w.name)).size(12).color(p().dim),
        icons::icon(profile_icon(w.profile), 11.0, profile_colour(w.profile)),
        text(w.profile.title()).size(12).color(p().dim),
    ]
    .spacing(5)
    .align_y(Alignment::Center);
    let table = modal::profile_table(picked, profile::Globals::of(&app.config), |x| Some(Message::ProfileChoose(x)));
    let body = column![for_line, table].spacing(14);
    let buttons = vec![
        modal::action("Cancel", Message::Cancel, modal::Kind::Plain),
        modal::action("Apply", Message::ProfileApply, modal::Kind::Primary),
    ];
    modal::sized(780.0, "Workspace profile".into(), body.into(), buttons)
}

/// A workspace's sounds as they come out (`profile::sound`), with a few words on why: the sound
/// button's icon and tooltip, and the workspace menu's hint.
fn sound_state(app: &App, w: &workspace::Workspace) -> (profile::Sounds, &'static str) {
    let state = profile::sound(w.sound, w.profile, app.sounds.mute);
    let why = match state {
        profile::Sounds::Always => "always on",
        profile::Sounds::On => "on, as Settings",
        profile::Sounds::Off if w.sound == workspace::Sound::Muted => "muted here",
        profile::Sounds::Off => "muted in Settings",
    };
    (state, why)
}

/// A workspace's sound picker (its header's sound button, ⋯ → Sound…): Follow Settings, Muted,
/// and in a Tasking workspace Always on; ✔ on the one in effect (Always outside Tasking is Follow).
fn sound_menu(app: &App, w: &workspace::Workspace) -> Vec<menu::Entry> {
    use workspace::Sound;
    let tasking = w.profile == workspace::Profile::Tasking;
    let current = if w.sound == Sound::Always && !tasking { Sound::Follow } else { w.sound };
    let pick = |s: Sound, label: &str, hint: &str| {
        menu::Entry::item(format!("{}{label}", if current == s { "✔ " } else { "   " }), hint, Some(Message::WsSound(w.id, s)))
    };
    let follow = if app.sounds.mute { "muted in Settings now" } else { "on in Settings now" };
    let mut entries = vec![
        menu::Entry::Head(format!("Sound · {}", w.name)),
        pick(Sound::Follow, "Follow Settings", follow),
        pick(Sound::Muted, "Muted", "no sounds here"),
    ];
    if tasking {
        entries.push(pick(Sound::Always, "Always on (Tasking)", "even when muted in Settings"));
    }
    entries
}

/// A profile's icon: a checklist (Standard), a dumbbell (Heavy), a book (Research), a bolt
/// (Tasking).
pub(crate) fn profile_icon(profile: workspace::Profile) -> icons::Icon {
    match profile {
        workspace::Profile::Standard => icons::Icon::Checklist,
        workspace::Profile::Heavy => icons::Icon::Dumbbell,
        workspace::Profile::Research => icons::Icon::Book,
        workspace::Profile::Tasking => icons::Icon::Bolt,
    }
}

/// A profile's colour, from the workspace colours' shades for the theme in use: Standard teal,
/// Heavy orange, Research purple, Tasking yellow.
pub(crate) fn profile_colour(profile: workspace::Profile) -> Color {
    let name = match profile {
        workspace::Profile::Standard => "teal",
        workspace::Profile::Heavy => "orange",
        workspace::Profile::Research => "purple",
        workspace::Profile::Tasking => "yellow",
    };
    theme::ws_shade(theme::current(), name).unwrap_or(p().text)
}

/// A workspace's profile as a small outlined tag (the panel, after its name; the header). `quiet`:
/// dimmer, for Standard in the header.
fn profile_tag<'a>(profile: workspace::Profile, quiet: bool) -> container::Container<'a, Message> {
    let label = text(profile.title())
        .size(10)
        .font(Font { weight: Weight::Semibold, ..UI_FONT })
        .color(if quiet { p().dim } else { p().text })
        .wrapping(text::Wrapping::None);
    let label = row![icons::icon(profile_icon(profile), 11.0, profile_colour(profile)), label].spacing(5).align_y(Alignment::Center);
    container(label).padding([2, 8]).style(move |_| container::Style {
        border: Border { color: if quiet { p().border } else { p().border_hi }, width: 1.0, radius: shape().control.into() },
        ..Default::default()
    })
}

/// The current workspace's header, above the tab row (View ▾ → Workspace header): its name (in
/// its colour), its profile (a click opens the picker), how many of its tabs run (a hover lists
/// them; "· 1 working" while Claude works in some), its auto-continue switch and its sound
/// button. None while hidden or with no workspace.
fn ws_header(app: &App) -> Option<Element<'_, Message>> {
    let w = app.workspace().filter(|_| app.store.header_shown)?;
    let semibold = Font { weight: Weight::Semibold, ..UI_FONT };
    let centre = centre_width(app);
    let name = text(&w.name)
        .size(12.5)
        .font(Font { weight: Weight::Bold, ..UI_FONT })
        .color(ws_colour(w.colour.as_deref()).unwrap_or(p().strong))
        .wrapping(text::Wrapping::None);
    let standard = w.profile.is_standard();
    let tag =
        button(profile_tag(w.profile, standard)).padding(0).on_press(Message::ProfileDialog(w.id)).style(|_, _| button::Style::default());
    let tag = path_tip(tag, format!("Profile: {}. Click to change it.", w.profile.title()));
    let mut left = row![name, tag].spacing(12).align_y(Alignment::Center);
    // Running: started and awake (a sleeping or ended Chat tab, or a stopped one, doesn't count).
    let running: Vec<&workspace::Tab> = w.tabs.iter().filter(|t| app.awake_tab(t.id)).collect();
    if centre >= 520.0 {
        let working = running.iter().filter(|t| app.live(t.id) == Live::Working).count();
        let count = match (running.len(), working) {
            (0, _) => "nothing running".to_owned(),
            (n, 0) => format!("{n} running"),
            (n, k) => format!("{n} running · {k} working"),
        };
        let label = text(count).size(11.5).color(p().muted).wrapping(text::Wrapping::None);
        let home = modal::home();
        // Claude tabs say what they're doing; shells only that they are one (their command is read
        // from /proc, too costly for every redraw).
        let list = running
            .iter()
            .map(|t| {
                let why = if matches!(t.kind, Kind::Shell) { "shell".to_owned() } else { busy::line(&app.own_why(t.id)) };
                format!("{} · {}", tab_name(t, &home), if why.is_empty() { "idle" } else { &why })
            })
            .collect::<Vec<_>>();
        left = left.push(if list.is_empty() { label.into() } else { path_tip(label, list.join("\n")) });
    }
    let left = container(left).width(Length::Fill).clip(true);
    // Auto-continue here: the same switch as the workspace menu's (its override, else
    // Settings'); filled while on.
    let auto = profile::auto_continue(w.auto_continue, app.config.auto_continue);
    let from = if w.auto_continue.is_some() { "set for this workspace" } else { "from Settings" };
    let flip = profile::auto_continue_flip(w.auto_continue, app.config.auto_continue);
    let auto_label = if centre < 400.0 {
        format!("↻ {}", if auto { "on" } else { "off" })
    } else {
        format!("↻ Auto-continue: {}", if auto { "on" } else { "off" })
    };
    let auto_button = button(text(auto_label).size(11).font(semibold).wrapping(text::Wrapping::None))
        .padding([2, 8])
        .on_press(Message::WsAutoContinue(w.id, flip))
        .style(move |_, st| button::Style {
            background: Some(Background::Color(match (auto, st) {
                (true, button::Status::Hovered) => p().fill_hover,
                (true, _) => p().fill,
                (false, button::Status::Hovered) => p().hover,
                (false, _) => p().element,
            })),
            text_color: if auto { p().on_fill } else { p().text },
            border: Border { radius: shape().control.into(), ..Border::default() },
            ..button::Style::default()
        });
    let auto_tip = format!(
        "After a usage limit, this workspace's tabs continue when it resets ({from}). Click to turn it {}.",
        if auto { "off" } else { "on" }
    );
    // Sounds here: the icon shows what they come to; a click opens the picker.
    let (state, why) = sound_state(app, w);
    let (glyph, tint) = match state {
        profile::Sounds::On => (icons::Icon::Sound, p().muted),
        profile::Sounds::Off => (icons::Icon::Muted, p().dim),
        profile::Sounds::Always => (icons::Icon::Loud, p().strong),
    };
    let sound =
        button(icons::icon(glyph, 14.0, tint)).padding([3, 6]).on_press(Message::WsSoundMenu(w.id)).style(|_, st| flat(p().panel, st));
    let sound = path_tip(sound, format!("Sounds: {why}. Click to choose."));
    let band = container(row![left, path_tip(auto_button, auto_tip), sound].spacing(8).align_y(Alignment::Center))
        .height(HEADER_H)
        .width(Length::Fill)
        .padding(iced::Padding { top: 0.0, right: 8.0, bottom: 0.0, left: 14.0 })
        .align_y(Alignment::Center)
        .style(|_| fill(p().panel));
    let line = container(Space::new()).width(Length::Fill).height(1).style(|_| fill(p().border));
    Some(column![band, line].into())
}

/// A workspace colour's shade (workspace::COLOURS) in the theme in use.
fn ws_colour(name: Option<&str>) -> Option<Color> {
    theme::ws_shade(theme::current(), name?)
}

/// The user's shell name (basename of $SHELL), for titles and hints.
#[cfg(not(windows))]
fn shell_name() -> String {
    std::env::var("SHELL").ok().and_then(|s| s.rsplit('/').next().map(str::to_owned)).unwrap_or_else(|| "shell".into())
}

/// The shell new terminal tabs run ("pwsh", "powershell" or "cmd"), for titles and hints.
#[cfg(windows)]
fn shell_name() -> String {
    let argv = termcode_core::platform::default_shell();
    argv.first().and_then(|p| Path::new(p).file_stem()).map_or_else(|| "shell".into(), |s| s.to_string_lossy().into_owned())
}

/// One workspace in the panel: name, meta line, and (when open) its tabs.
fn workspace_row<'a>(app: &'a App, w: &'a workspace::Workspace) -> Element<'a, Message> {
    let current = app.store.current == Some(w.id);
    let open = w.state == workspace::State::Open;
    // An open workspace's running count is in its footer.
    let running = w.tabs.iter().filter(|t| app.running(t.id)).count();
    let stopped = w.tabs.len() - running;
    let meta = if open {
        String::new()
    } else {
        let n = w.tabs.len();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let when = w.closed_at.map_or(String::new(), |t| format!(" {}", ago(now.saturating_sub(t))));
        format!("closed{when} · {n} session{} saved", if n == 1 { "" } else { "s" })
    };
    let bold = Font { weight: Weight::Bold, ..UI_FONT };
    let name: Element<'a, Message> = match &app.renaming {
        Some((id, value)) if *id == w.id => iced::widget::text_input("", value)
            .id(RENAME_ID)
            .on_input(Message::RenameEdit)
            .on_submit(Message::RenameCommit)
            .size(13.5)
            .font(bold)
            .padding([1, 4])
            .style(rename_field)
            .into(),
        _ => {
            let name = text(&w.name).size(13.5).font(bold).color(if open { p().strong } else { p().muted }).wrapping(text::Wrapping::None);
            // Its profile as a coloured icon before the name (its name on hover); a click opens
            // the profile picker.
            let mark = button(icons::icon(profile_icon(w.profile), 14.0, profile_colour(w.profile)))
                .padding(0)
                .on_press(Message::ProfileDialog(w.id))
                .style(|_, _| button::Style::default());
            let mark = path_tip(mark, format!("Profile: {}. Click to change it.", w.profile.title()));
            row![mark, name].spacing(6).align_y(Alignment::Center).into()
        }
    };
    // Its colour (⋯ → a swatch) tints the whole row, below.
    let colour = ws_colour(w.colour.as_deref());
    // A background workspace with tabs waiting on the user says so.
    let waiting = app.waiting(w);
    let mut meta_row = row![].spacing(6).align_y(Alignment::Center);
    if !meta.is_empty() {
        meta_row = meta_row.push(text(meta).size(11).color(p().dim));
    }
    if !current && waiting > 0 {
        meta_row = meta_row.push(badge(format!("{waiting} waiting")));
    }
    let unread = app.unread(w);
    if !current && unread > 0 {
        meta_row = meta_row.push(badge(format!("{unread} unread")));
    }
    // Auto-continue here (autocontinue.rs): on, or the tabs waiting for a usage limit and when
    // the first continues. Its switch is in the workspace's header and menu (right-click or ⋯).
    let mut head_col = column![];
    if open {
        let on = profile::auto_continue(w.auto_continue, app.config.auto_continue);
        let waiting: Vec<i64> =
            w.tabs.iter().filter_map(|t| app.waits.get(t.id)).filter(|x| !x.off).filter_map(autocontinue::Wait::due).collect();
        let line = match (on, waiting.iter().min()) {
            (true, Some(&due)) => Some((
                format!(
                    "↻ {} {} waiting · continues {}",
                    waiting.len(),
                    plural(waiting.len(), "tab"),
                    termcode_chat::usage::clock_time(due + termcode_chat::usage::local_offset(due), app.config.clock)
                ),
                p().warn,
            )),
            (true, None) => Some(("↻ Auto-continue on".to_owned(), p().dim)),
            (false, _) => None,
        };
        if let Some((line, color)) = line {
            head_col = head_col
                .push(text(line).size(10).font(Font { weight: Weight::Semibold, ..UI_FONT }).color(color).wrapping(text::Wrapping::None));
        }
    }
    let head_col = head_col.push(name).push(meta_row);
    // A press: a click shows it (on release), a double-click renames it, a drag onto another row
    // moves it there; a right-click opens its menu, as ⋯ does.
    let head = mouse_area(container(head_col).width(Length::Fill))
        .on_press(Message::WsPress(w.id))
        .on_right_press(Message::WorkspaceMenu(w.id))
        .interaction(iced::mouse::Interaction::Pointer);
    // The ⋯ on hover and on the current row; elsewhere its space stays empty.
    let shows = current || app.hover_ws == Some(w.id);
    let dots = card_button("⋯", shows.then_some(Message::WorkspaceMenu(w.id)));
    let dots: Element<'a, Message> = if shows { path_tip(dots, "Workspace menu".to_owned()) } else { dots.into() };
    // Beside it, "+": a new tab here (the tab strip's + menu); open workspaces only.
    let adds = shows && open;
    let plus = card_button("+", adds.then_some(Message::WsNewTab(w.id)));
    let plus: Element<'a, Message> = if adds { path_tip(plus, "New tab in this workspace".to_owned()) } else { plus.into() };
    // The card's side padding, given to its head and meters; the tab rows run edge to edge and
    // pad their own content the same, so their highlight spans the card.
    let edge_w = match (shape().bars, colour.is_some() && current) {
        (false, _) => 0.0,
        (true, true) => 4.0,
        (true, false) => 2.0,
    };
    let (pad_l, pad_r) = (12.0 + (2.0 - edge_w) - shape().inset, 12.0 - shape().inset);
    let padded = |e: Element<'a, Message>| container(e).padding(iced::Padding { left: pad_l, right: pad_r, ..Default::default() });
    let mut body = column![padded(row![head, plus, dots].spacing(4).align_y(Alignment::Start).into())].spacing(2);
    // Three clear parts: the head, the tab list, the footer, with room between.
    if open && !w.tabs.is_empty() {
        body = body.push(Space::new().height(4));
    }
    if open {
        // The row's width for name and folder: edge, padding, icon and its gap (less a mark's, below).
        let room = app.panel_w - 2.0 - 24.0 - 12.0;
        let home = modal::home();
        for (i, t) in w.tabs.iter().enumerate() {
            let needs = app.live(t.id) == Live::NeedsYou;
            // The tab's icon (`>` a shell, ✳ / ◐ Claude idle / working, ↻ waiting for a limit).
            let (glyph, tint) = tab_icon(app, t);
            let dot =
                container(text(glyph).size(12).font(Font { weight: Weight::Bold, ..FONT }).color(tint).wrapping(text::Wrapping::None))
                    .width(10)
                    .center_x(10);
            // Rows are muted and turn white on hover; the shown tab is bold on a band across
            // the whole card (throbac: black, as the shown tab in the tab strip; the Claude
            // themes: a wash of the accent). A shell not renamed is its folder; anything else is
            // its name, then the folder dim.
            let active = app.shown == Some(t.id);
            let name = tab_name(t, &home);
            let path = (t.name.is_some() || matches!(t.kind, Kind::Claude(_))).then(|| short_path(&t.cwd, &home));
            let label: Element<'a, Message> = match &app.renaming {
                Some((id, value)) if *id == t.id => iced::widget::text_input(&name, value)
                    .id(RENAME_ID)
                    .on_input(Message::RenameEdit)
                    .on_submit(Message::RenameCommit)
                    .size(12)
                    .font(FONT)
                    .padding([0, 4])
                    .style(rename_field)
                    .into(),
                _ => {
                    let room = if needs || t.unread { room - (MARK_SLOT + 6.0) } else { room };
                    let (name, path) = fit_row(&name, path.as_deref(), room);
                    let weight = if active { Weight::Bold } else { Weight::Normal };
                    let mut r = row![text(name).size(12).font(Font { weight, ..FONT }).wrapping(text::Wrapping::None)]
                        .spacing(6)
                        .align_y(Alignment::Center);
                    if let Some(path) = path {
                        r = r.push(text(path).size(11).font(FONT).color(p().dim).wrapping(text::Wrapping::None));
                    }
                    r.into()
                }
            };
            // The row starts flush with the workspace's name. Its own notification, when it has
            // one, goes first and pushes the icon and name right: Claude needs you there (a
            // permission, question or plan: the attention colour), else a reply you haven't seen
            // (the accent dot, as on the tab strip).
            let mark: Option<Element<'a, Message>> = if needs {
                Some(container(Space::new()).width(7).height(7).style(|_| rounded(p().warn, 3.5)).into())
            } else if t.unread {
                Some(unread_dot())
            } else {
                None
            };
            let mut line = row![].spacing(6).align_y(Alignment::Center);
            if let Some(mark) = mark {
                line = line.push(container(mark).width(MARK_SLOT).center_x(MARK_SLOT));
            }
            // A tab dragged over this row: a line where it would land (above when it comes from
            // below, else below). The edges are always there, empty, so nothing moves.
            let landing = tab_landing(app, t.id);
            let edge = move |on: bool| {
                container(Space::new())
                    .width(Length::Fill)
                    .height(LANDING_W)
                    .style(move |_| if on { fill(p().mark) } else { container::Style::default() })
            };
            let content = container(line.push(dot).push(label))
                .padding(iced::Padding { top: 4.5 - LANDING_W, bottom: 4.5 - LANDING_W, left: pad_l, right: pad_r })
                .width(Length::Fill);
            let hover = app.hover_row == Some(t.id);
            // A container, not a button: a press starts a drag, the click (RowClick) comes on a
            // release without moving.
            let row_box = container(column![edge(landing == Some(true)), content, edge(landing == Some(false))]).width(Length::Fill).style(
                move |_| container::Style {
                    // throbac: the text alone lights up on hover; the Claude themes add a band. The
                    // shown tab has its band in every theme.
                    background: if active {
                        Some(Background::Color(if shape().bars { p().bg } else { Color { a: 0.2, ..p().mark } }))
                    } else {
                        (hover && !shape().bars).then_some(Background::Color(p().hover))
                    },
                    text_color: Some(if hover || active { p().strong } else { p().muted }),
                    ..Default::default()
                },
            );
            body = body.push(
                mouse_area(path_tip(row_box, t.cwd.display().to_string()))
                    .on_press(Message::TabPress(t.id, Box::new(Message::RowClick(w.id, i, t.id))))
                    .on_right_press(Message::RowMenu(t.id))
                    .on_enter(Message::RowHover(t.id, true))
                    .on_exit(Message::RowHover(t.id, false))
                    .interaction(iced::mouse::Interaction::Pointer),
            );
        }
    }
    // Its footer, under a thin rule: how many tabs run, and what they use (resources.rs), sized
    // to the panel; a double-click opens the Resources view.
    if open {
        let t = app.resources.as_ref().and_then(|u| u.workspaces.get(&w.id)).copied();
        let ram = app.ram;
        let label = if stopped > 0 { format!("{running} of {} running", w.tabs.len()) } else { format!("{running} running") };
        let foot =
            iced::widget::responsive(move |size| resources::footer(label.clone(), t, ram, size.width)).width(Length::Fill).height(16);
        let rule = container(Space::new()).width(Length::Fill).height(1).style(|_| fill(Color { a: 0.6, ..p().border_hi }));
        let id = w.id;
        let foot = mouse_area(column![rule, foot].spacing(4)).on_press(Message::FootPress(id));
        body = body.push(padded(container(foot).padding(iced::Padding { top: 8.0, ..Default::default() }).into()));
    }
    // throbac: a 2px edge marks the current row, which runs the panel's width. The Claude
    // themes: the row is a pill inset from the panel's sides (current, or hovered), no edge; the
    // text stays where it was. A coloured workspace: the whole row is tinted with its colour
    // (more when current or hovered), and the current one's edge is the colour, 4px wide.
    let s = shape();
    let hovered = !s.bars && app.hover_ws == Some(w.id);
    let background = move || match colour {
        Some(c) => {
            let (rest, on) = theme::ws_tint_alpha(theme::current());
            theme::tint(
                p().panel,
                c,
                if current {
                    on
                } else if hovered {
                    (rest + on) / 2.0
                } else {
                    rest
                },
            )
        }
        None if current => p().current_row,
        None if hovered => p().hover,
        None => p().panel,
    };
    let edge_colour = move || match (current, colour) {
        (true, Some(c)) => c,
        (true, None) => p().mark,
        (false, _) => background(),
    };
    let edge = container(Space::new()).width(edge_w).height(Length::Fill).style(move |_| fill(edge_colour()));
    let content = container(body).padding(iced::Padding { top: 10.0, bottom: 6.0, ..Default::default() }).width(Length::Fill);
    let item = container(row![edge, content].height(Length::Shrink))
        .width(Length::Fill)
        .clip(true)
        .style(move |_| rounded(background(), shape().row));
    let item = container(item).padding([0.0, s.inset]);
    // A workspace dragged over this row: a white line where it would land (above when it
    // comes from below, below when it comes from above).
    let line = || container(Space::new()).width(Length::Fill).height(2).style(|_| fill(p().mark));
    let index = |id: u64| app.store.workspaces.iter().position(|x| x.id == id);
    let landing = match &app.drag {
        Some(Drag { carry: Carry::Workspace(from), at: Some(_), .. }) if *from != w.id && app.hover_ws == Some(w.id) => {
            index(*from).zip(index(w.id)).map(|(f, t)| f > t)
        }
        // A tab of another workspace over this card (not over one of its tab rows): it lands at
        // the end, so the line goes below.
        Some(Drag { carry: Carry::Tab(tab, _), at: Some(_), .. })
            if app.hover_ws == Some(w.id) && app.hover_row.is_none() && takes_tab(&app.store, *tab, w.id) =>
        {
            Some(false)
        }
        _ => None,
    };
    let item: Element<'a, Message> = match landing {
        Some(true) => column![line(), item].into(),
        Some(false) => column![item, line()].into(),
        None => item.into(),
    };
    mouse_area(item).on_enter(Message::WsHover(w.id, true)).on_exit(Message::WsHover(w.id, false)).into()
}

/// A workspace card's + or ⋯: a small outlined square, filled on hover. With no action (not
/// shown: another card, not hovered) it keeps its room but draws nothing.
fn card_button<'a>(label: &'a str, on: Option<Message>) -> button::Button<'a, Message> {
    let shown = on.is_some();
    // + in bold; ⋯ regular (bold dots run together into a dash).
    let weight = if label == "+" { Weight::Bold } else { Weight::Normal };
    let glyph = text(label)
        .size(13)
        .font(Font { weight, ..UI_FONT })
        .line_height(1.0)
        .align_x(iced::alignment::Horizontal::Center)
        .align_y(iced::alignment::Vertical::Center);
    button(container(glyph).center(20)).padding(0).width(20).height(20).on_press_maybe(on).style(move |_, st| {
        if !shown {
            return button::Style { text_color: Color::TRANSPARENT, ..button::Style::default() };
        }
        let hover = matches!(st, button::Status::Hovered | button::Status::Pressed);
        button::Style {
            background: Some(Background::Color(if hover { p().hover } else { p().element })),
            text_color: if hover { p().strong } else { p().text },
            border: Border { color: if hover { p().hover_edge } else { p().border_hi }, width: 1.0, radius: shape().control.into() },
            ..button::Style::default()
        }
    })
}

/// The panel search: `q` (any case, trimmed) in the workspace's name, its folder (as typed or
/// with "~") or a tab's name. Empty matches all.
fn ws_matches(w: &workspace::Workspace, q: &str, home: &Path) -> bool {
    let q = q.trim().to_lowercase();
    let has = |s: &str| s.to_lowercase().contains(&q);
    q.is_empty()
        || has(&w.name)
        || has(&w.root.to_string_lossy())
        || has(&workspace::tilde(&w.root, home))
        || w.tabs.iter().any(|t| has(&tab_name(t, home)))
}

/// The width of a panel tab row's notification dot (needs you, or unread), when it has one.
const MARK_SLOT: f32 = 7.0;

/// A panel tab row's name and folder within `px`. The name stays whole and the folder takes
/// what's left, its start cut ("…/code/gallery" → "…gallery"), or is dropped when under 6
/// chars would show. A name too long on its own is cut, at the end, or at the start when it is
/// itself a folder (an unnamed shell). Mono 12 is 7.2 px a char, Mono 11 6.6, the gap 6.
fn fit_row(name: &str, path: Option<&str>, px: f32) -> (String, Option<String>) {
    let len = name.chars().count();
    let fits = (px / 7.2).max(4.0) as usize;
    if len >= fits {
        let name = if path.is_none() { sidebar::ellipsize_start(name, fits) } else { sidebar::ellipsize_end(name, fits) };
        return (name, None);
    }
    let left = ((px - len as f32 * 7.2 - 6.0) / 6.6).max(0.0) as usize;
    (name.to_owned(), path.filter(|_| left >= 6).map(|p| sidebar::ellipsize_start(p, left)))
}

/// What a tab is called in the panel, the tab strip and its header: the user's name for it, else
/// a Claude tab's title (without a leading "user@host: "), else a shell's short folder.
fn tab_name(t: &workspace::Tab, home: &Path) -> String {
    match (&t.name, &t.kind) {
        (Some(n), _) => n.clone(),
        (None, Kind::Claude(_)) => strip_status(strip_user_host(&t.title)).to_owned(),
        // "parent/folder" (no leading "…/": the title reads from its start).
        (None, Kind::Shell) => {
            let p = short_path(&t.cwd, home);
            p.strip_prefix(&format!("…{}", std::path::MAIN_SEPARATOR)).map_or(p.clone(), str::to_owned)
        }
    }
}

/// `s` within `max` chars, its end replaced by "…" when cut.
fn ellipsize(s: &str, max: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= max || max == 0 {
        return s.to_owned();
    }
    format!("{}…", chars[..max.max(2) - 1].iter().collect::<String>().trim_end())
}

/// A Claude tab's title without the mark Claude Code puts before it (✳ idle, ◐ ◑ ◒ ◓ working):
/// the tab's icon shows the state instead.
fn strip_status(title: &str) -> &str {
    let t = title.trim_start();
    match t.chars().next() {
        Some('✳' | '✻' | '◐' | '◑' | '◒' | '◓') => t[t.chars().next().map_or(0, char::len_utf8)..].trim_start(),
        _ => title,
    }
}

/// The icon before a tab's name, in the panel and the tab strip: `>` for a shell; for a Claude
/// tab Claude Code's own marks (✳ idle, ◐ working; amber when it needs you), ↻ (amber) while it
/// waits for a usage limit to reset; dimmed when stopped.
fn tab_icon(app: &App, t: &workspace::Tab) -> (&'static str, Color) {
    let (glyph, color) = match t.kind {
        Kind::Shell => (">", p().muted),
        Kind::Claude(_) if app.waits.get(t.id).is_some() => ("↻", p().warn),
        Kind::Claude(_) => match app.live(t.id) {
            Live::Working => ("◐", p().mark),
            Live::NeedsYou => ("✳", p().warn),
            Live::Quiet => ("✳", p().muted),
        },
    };
    (glyph, if app.running(t.id) { color } else { p().dim })
}

/// A Claude tab's stored title that names nothing yet.
fn unnamed(title: &str) -> bool {
    title.trim().is_empty() || title == "claude"
}

/// A Claude tab's title after a turn: the session's /rename name, else (while it has none) its
/// first prompt. None: keep what it has (e.g. a resumed session's name).
fn turn_title(conv: &termcode_core::conversation::Conversation, current: &str) -> Option<String> {
    use termcode_core::conversation::Item;
    if let Some(t) = &conv.title {
        return Some(termcode_chat::sidebar::label(t, 40));
    }
    if !unnamed(current) {
        return None;
    }
    conv.items.iter().find_map(|i| match i {
        Item::User { text, .. } if !text.trim().is_empty() && !text.starts_with('/') => Some(termcode_chat::sidebar::label(text, 40)),
        _ => None,
    })
}

/// At start: the session names of Claude tabs still called "claude" (or nothing), looked up in
/// their folder's transcripts off the UI thread.
fn name_tabs(tabs: &[(u64, String, PathBuf)]) -> Task<Message> {
    if tabs.is_empty() {
        return Task::none();
    }
    let tabs = tabs.to_vec();
    off_thread(move || {
        let config = claude_config();
        let found: Vec<(u64, String)> = tabs
            .iter()
            .filter_map(|(tab, sid, cwd)| {
                let s = termcode_chat::sessions::list(&config, cwd).into_iter().find(|s| &s.id == sid)?;
                Some((*tab, termcode_chat::sidebar::label(s.name(), 40))).filter(|(_, n)| !n.is_empty())
            })
            .collect();
        (!found.is_empty()).then_some(Message::TabTitles(found))
    })
}

/// A title without a leading "user@host: " (bash's default shell title).
fn strip_user_host(title: &str) -> &str {
    match title.split_once(": ") {
        Some((head, rest)) if head.contains('@') && !head.contains(char::is_whitespace) => rest,
        _ => title,
    }
}

/// A folder as the rows show it: "~" for home, else at most its last two folders,
/// "…/parent/project" when there are more ("~/x" and "/etc" stay as they are).
fn short_path(p: &Path, home: &Path) -> String {
    let full = workspace::tilde(p, home);
    // `/`; `\` on Windows ("…\Projects\throbac").
    let sep = std::path::MAIN_SEPARATOR;
    let rest = full.strip_prefix(&format!("~{sep}")).or_else(|| full.strip_prefix(sep)).unwrap_or(&full);
    let parts: Vec<&str> = rest.split(sep).filter(|s| !s.is_empty()).collect();
    if parts.len() <= 2 { full } else { format!("…{sep}{}", parts[parts.len() - 2..].join(&sep.to_string())) }
}

/// `content` with a full path in a tooltip on hover.
fn path_tip<'a>(content: impl Into<Element<'a, Message>>, full: String) -> Element<'a, Message> {
    let tip = container(text(full).font(FONT).size(11).color(p().strong).wrapping(text::Wrapping::None)).padding([3, 8]).style(|_| {
        container::Style { border: Border { color: p().border_hi, width: 1.0, radius: shape().control.into() }, ..fill(p().element) }
    });
    iced::widget::tooltip(content, tip, iced::widget::tooltip::Position::Bottom).into()
}

/// An inline rename field (a workspace's or a tab's name).
fn rename_field(theme: &iced::Theme, status: iced::widget::text_input::Status) -> iced::widget::text_input::Style {
    iced::widget::text_input::Style {
        border: Border { color: p().mark, width: 1.0, radius: shape().control.into() },
        background: Background::Color(p().panel),
        value: p().strong,
        selection: p().selection[0],
        ..iced::widget::text_input::default(theme, status)
    }
}

/// "just now", "5m ago", "3h ago", "2d ago".
fn ago(secs: u64) -> String {
    match secs {
        0..60 => "just now".into(),
        60..3600 => format!("{}m ago", secs / 60),
        3600..86400 => format!("{}h ago", secs / 3600),
        _ => format!("{}d ago", secs / 86400),
    }
}

/// A tab drawn by throbac's chat view: the only kind with a "working" / "needs you" status.
fn chat_tab(t: &workspace::Tab) -> bool {
    matches!(&t.kind, Kind::Claude(c) if c.view == workspace::View::Chat)
}

/// A session tab: alternating shades; the active one black with a white top line and grey sides.
/// `live`, `icon`, `model`: what the tab is doing, its icon (`tab_icon`), and a Claude tab's model.
fn tab_button<'a>(
    i: usize,
    tab: &'a workspace::Tab,
    name: String,
    (active, hovered, landing): (bool, bool, Option<bool>),
    max_chars: usize,
    (live, icon, model): (Live, (&'static str, Color), Option<String>),
    fixed: Option<f32>,
) -> Element<'a, Message> {
    let (tab_id, full) = (tab.id, tab.cwd.display().to_string());
    let bg = if active {
        p().bg
    } else if i.is_multiple_of(2) {
        p().tab_odd
    } else {
        p().tab_even
    };
    let fg = if active { p().strong } else { p().muted };
    // Keep the start: a name, a first prompt and "parent/folder" all read from the left.
    let title = ellipsize(&name, max_chars);
    let weight = if active { Weight::Bold } else { Weight::Medium };
    // The × only on the active and the hovered tab; the others keep its space.
    let shows = active || hovered;
    let close =
        button(text("×").size(13)).padding([0, 4]).on_press_maybe(shows.then_some(Message::CloseTab(tab.id))).style(move |_, status| {
            button::Style {
                text_color: if !shows {
                    Color::TRANSPARENT
                } else if status == button::Status::Hovered {
                    p().strong
                } else {
                    fg
                },
                ..flat(bg, status)
            }
        });
    // Status after the name: "needs you" as a chip (working shows in the icon, ◐).
    let status: Element<'_, Message> = match live {
        Live::NeedsYou if chat_tab(tab) => container(badge("needs you".into())).width(TAB_STATUS_PX).into(),
        Live::NeedsYou => badge("needs you".into()),
        Live::Working | Live::Quiet => Space::new().width(0).into(),
    };
    // Unread: a dot in the title's left padding, so no width or × moves.
    let dot: Element<'_, Message> = if tab.unread { unread_dot() } else { Space::new().into() };
    let dot = container(dot).width(UNREAD_SLOT).center_x(UNREAD_SLOT);
    let icon = text(icon.0).size(12).font(Font { weight: Weight::Bold, ..FONT }).color(icon.1).wrapping(text::Wrapping::None);
    let title = row![dot, icon, Space::new().width(5), text(title).size(12).font(Font { weight, ..FONT }).wrapping(text::Wrapping::None)]
        .align_y(Alignment::Center);
    // A fixed-width tab: the title takes the room (clipped), so the status and × stay at its end.
    let title: Element<'_, Message> = if fixed.is_some() { container(title).width(Length::Fill).clip(true).into() } else { title.into() };
    // The model a Claude tab runs, short and in its colour, outside the
    // title's clip so a narrow tab keeps it.
    let chip = model.map(|m| {
        let colour = theme::chat(theme::Slot::Fg, statusline::model_color(&m));
        Element::from(
            text(chat::model_short(&m))
                .size(10.5)
                .font(Font { weight: Weight::Semibold, ..UI_FONT })
                .color(colour)
                .wrapping(text::Wrapping::None)
                .shaping(text::Shaping::Advanced),
        )
    });
    let mut parts = vec![title];
    parts.extend(chip);
    parts.extend([status, close.into()]);
    // The padding less the landing edges' 2 px each side (below), so no width changes.
    let label = iced::widget::Row::with_children(parts).spacing(8).align_y(Alignment::Center).padding(iced::Padding {
        left: 14.0 - UNREAD_SLOT - LANDING_W,
        right: 6.0 - LANDING_W,
        ..Default::default()
    });
    let top = container(Space::new()).width(Length::Fill).height(2).style(move |_| fill(if active { p().mark } else { bg }));
    // Clear of the rounded top corners (none in throbac).
    let top = container(top).padding([0.0, shape().control]);
    // A tab dragged over this one: a line at the edge where it would land (left when it comes
    // from the right, else right). The edges are always there, empty, so nothing moves.
    let edge = move |on: bool| {
        container(Space::new())
            .width(LANDING_W)
            .height(Length::Fill)
            .style(move |_| if on { fill(p().mark) } else { container::Style::default() })
    };
    let width = if fixed.is_some() { Length::Fill } else { Length::Shrink };
    let label = container(label).width(width).height(Length::Fill).align_y(Alignment::Center);
    let body = column![top, row![edge(landing == Some(true)), label, edge(landing == Some(false))].height(Length::Fill)].width(width);
    // A container, not a button: a press starts a drag (mouse_area below), the click comes on
    // release; the × (a button) takes its own press.
    let tab = container(body).width(fixed.map_or(Length::Shrink, Length::Fixed)).height(Length::Fill).style(move |_| container::Style {
        background: Some(Background::Color(bg)),
        text_color: Some(if hovered { p().strong } else { fg }),
        border: Border {
            color: if active { p().tab_edge } else { bg },
            width: if active { 1.0 } else { 0.0 },
            radius: iced::border::top(shape().control),
        },
        ..Default::default()
    });
    mouse_area(path_tip(tab, full))
        .on_press(Message::TabPress(tab_id, Box::new(Message::Select(i))))
        .on_right_press(Message::TabMenu(tab_id))
        .on_enter(Message::TabHover(tab_id, true))
        .on_exit(Message::TabHover(tab_id, false))
        .interaction(iced::mouse::Interaction::Pointer)
        .into()
}

/// A tab drag's landing line: its width, kept inside every tab (strip) and row (panel).
const LANDING_W: f32 = 2.0;

/// The tab strip in `width` px (the tab row left of its right end): every tab when they fit,
/// down to TAB_MIN_CHARS; else the ones that fit around the shown tab, then "▾ N" and "+".
fn tab_strip(app: &App, width: f32) -> Element<'_, Message> {
    // Titles shrink so all tabs and the "+" fit, down to TAB_MIN_CHARS. Past that the strip shows
    // as many as fit around the shown one, widened to use the room, and "▾ N" lists the rest.
    // `width` is measured each layout, so resizing moves tabs in and out of the list.
    let shown = app.row();
    let models: Vec<Option<String>> = shown.iter().map(|t| app.tab_model(t)).collect();
    // The status slot ("working", "needs you") and the model chip; a tab waiting for a usage
    // limit shows it in its icon (↻), not here.
    let status_w = |i: usize| {
        (if app.live(shown[i].id) == Live::NeedsYou { TAB_STATUS_PX } else { 0.0 }) + if models[i].is_some() { MODEL_CHIP_PX } else { 0.0 }
    };
    let room = width - NEW_TAB_PX;
    let home = modal::home();
    let names: Vec<String> = shown.iter().map(|t| tab_name(t, &home)).collect();
    let width = |i: usize, chars: usize| names[i].chars().count().min(chars) as f32 * TAB_CHAR_PX + TAB_CHROME_PX + status_w(i) + 1.0;
    // The longest titles (up to TAB_TITLE_CHARS) with which tabs `range` fit in `space`.
    let widest = |range: std::ops::Range<usize>, space: f32| {
        (TAB_MIN_CHARS..=TAB_TITLE_CHARS).rev().find(|&c| range.clone().map(|i| width(i, c)).sum::<f32>() <= space)
    };
    // Crowded: each shown tab gets its minimum (status included) plus an even share of what's
    // left, as a fixed width, so the tabs end exactly at "▾ N".
    let (first, count, max_chars, extra) = match widest(0..shown.len(), room) {
        Some(c) => (0, shown.len(), c, None),
        None => {
            // Fixed widths are exact, so the minimum is the title's room plus the measured chrome.
            let mins: Vec<f32> =
                (0..shown.len()).map(|i| TAB_MIN_CHARS as f32 * TAB_CHAR_PX + TAB_FIXED_CHROME_PX + status_w(i) + 1.0).collect();
            // All of them at their minimum: no "▾ N", so its room is theirs too.
            let avail = if mins.iter().sum::<f32>() <= room { room } else { room - TAB_LIST_PX };
            let active = shown.iter().position(|t| Some(t.id) == app.shown);
            let (first, count) = tab_window(&mins, avail, app.tab_first.get(), active);
            let used: f32 = mins[first..first + count].iter().sum();
            (first, count, TAB_MIN_CHARS, Some((mins, ((avail - used) / count as f32).max(0.0))))
        }
    };
    let fits = count == shown.len();
    app.tab_first.set(first);
    app.tab_count.set(count);
    // A divider between two tabs (the 1 px each tab's width counts), short of the row's edges.
    let divider = || {
        Element::from(
            container(container(Space::new()).width(1).height(Length::Fill).style(|_| fill(p().border_hi)))
                .padding([8, 0])
                .height(Length::Fill),
        )
    };
    let tabs = row(shown.iter().enumerate().skip(first).take(count).flat_map(|(i, t)| {
        // A fixed width: the title gets what its padding, × and status leave.
        let (fixed, chars) = match &extra {
            Some((mins, extra)) => {
                let w = mins[i] - 1.0 + extra;
                (Some(w), (((w - TAB_FIXED_CHROME_PX - status_w(i)) / TAB_CHAR_PX) as usize).clamp(1, TAB_TITLE_CHARS))
            }
            None => (None, max_chars),
        };
        let b = tab_button(
            i,
            t,
            names[i].clone(),
            (Some(t.id) == app.shown, app.hover_tab == Some(t.id), tab_landing(app, t.id)),
            chars,
            (app.live(t.id), tab_icon(app, t), models[i].clone()),
            fixed,
        );
        if i == first { vec![b] } else { vec![divider(), b] }
    }))
    .height(Length::Fill);
    let new_tab = button(container(text("+").size(17).color(p().muted)).height(Length::Fill).align_y(iced::alignment::Vertical::Center))
        .padding([0, 12])
        .height(Length::Fill)
        .on_press(Message::NewTabMenu)
        .style(|_, status| flat(p().panel, status));
    // The wheel over the tabs steps through them.
    let tabs = mouse_area(container(row![tabs, divider()].height(Length::Fill))).on_scroll(Message::TabWheel);
    // "+" sits right after the last tab; crowded, "▾ N" and "+" sit at the strip's end.
    let tab_row = if fits {
        row![container(row![tabs, new_tab].height(Length::Fill)).width(Length::Fill).height(Length::Fill).clip(true)]
    } else {
        let hidden = shown.len() - count;
        let list = button(
            container(text(format!("▾ {hidden}")).size(11.5).font(Font { weight: Weight::Semibold, ..UI_FONT }).color(p().muted))
                .height(Length::Fill)
                .align_y(iced::alignment::Vertical::Center),
        )
        .padding([0, 10])
        .height(Length::Fill)
        .on_press(Message::TabList)
        .style(|_, status| flat(p().panel, status));
        row![container(tabs).width(Length::Fill).height(Length::Fill).clip(true), list, new_tab]
    };
    tab_row.height(Length::Fill).into()
}

/// The crowded tab strip's window: from `first`, the tabs whose `widths` fit in `avail` (at least
/// one), moved just enough that `active` is among them, and drawn back when room is left at the
/// end. Returns (first, count).
fn tab_window(widths: &[f32], avail: f32, first: usize, active: Option<usize>) -> (usize, usize) {
    let n = widths.len();
    if n == 0 {
        return (0, 0);
    }
    let sum = |a: usize, b: usize| widths[a..b].iter().sum::<f32>();
    let mut first = first.min(n - 1);
    if let Some(a) = active.filter(|&a| a < n) {
        first = first.min(a);
        while first < a && sum(first, a + 1) > avail {
            first += 1;
        }
    }
    while first > 0 && sum(first - 1, n) <= avail {
        first -= 1;
    }
    let mut count = 1;
    while first + count < n && sum(first, first + count + 1) <= avail {
        count += 1;
    }
    (first, count)
}

/// The unread mark's slot in a tab's left padding.
const UNREAD_SLOT: f32 = 10.0;

/// The unread mark: a small dot in the accent colour.
fn unread_dot<'a>() -> Element<'a, Message> {
    container(Space::new()).width(6).height(6).style(|_| rounded(p().mark, 3.0)).into()
}

fn fill(c: Color) -> container::Style {
    container::Style { background: Some(Background::Color(c)), ..Default::default() }
}

/// `fill` with rounded corners.
fn rounded(c: Color, radius: f32) -> container::Style {
    container::Style { border: Border { radius: radius.into(), ..Border::default() }, ..fill(c) }
}

fn flat(bg: Color, status: button::Status) -> button::Style {
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: match status {
            button::Status::Hovered => p().strong,
            button::Status::Disabled => p().disabled,
            _ => p().muted,
        },
        border: Border::default(),
        shadow: Default::default(),
        snap: true,
    }
}

const ATTEMPT_VAR: &str = "TERMCODE_GPU_ATTEMPT";

/// `throbac [folder]`: the folder asked for on the command line, if any.
fn folder_arg() -> Option<PathBuf> {
    std::env::args_os().nth(1).map(PathBuf::from)
}

/// Windows: Node.js installed after this session's PATH was read (throbac's setup can install
/// it, then start throbac): its folder goes on throbac's PATH, so ccstatusline (npx) runs in
/// Native tabs, whose Claude inherits it. Nothing when Node isn't in its usual place.
#[cfg(windows)]
fn node_on_path() {
    let Some(dir) = std::env::var_os("ProgramFiles").map(|p| PathBuf::from(p).join("nodejs")) else { return };
    let path = std::env::var_os("PATH").unwrap_or_default();
    if !dir.join("node.exe").is_file() || std::env::split_paths(&path).any(|d| d == dir) {
        return;
    }
    if let Ok(joined) = std::env::join_paths(std::env::split_paths(&path).chain([dir])) {
        // SAFETY: no other threads exist yet.
        unsafe { std::env::set_var("PATH", joined) };
    }
}

/// The marker before the PATH in the login shell's output (its start-up files may print).
#[cfg(not(windows))]
const PATH_MARK: &str = "__termcode_path__";

/// Linux: throbac started from the desktop has the session's PATH, not the one the user's
/// terminal sets up (nvm, pyenv, cargo in `.bashrc`). Claude's hooks and tools then miss
/// programs (`node`: "hook failed, exit 127"). The user's shell is asked once, as a terminal
/// would start it, and its PATH comes first, throbac's own after. At most 3 s; on failure
/// throbac's PATH stays as it was.
#[cfg(not(windows))]
fn shell_path() {
    use std::process::{Command, Stdio};
    let Some(shell) = std::env::var_os("SHELL").filter(|s| !s.is_empty()) else {
        log::info!("app", "shell PATH: no SHELL set, PATH left as it is");
        return;
    };
    let started = std::time::Instant::now();
    // Into a file, not a pipe: something its start-up files leave running may keep a pipe open.
    let file = std::env::temp_dir().join(format!("throbac-path-{}.txt", std::process::id()));
    // create_new: never write through a file (or link) someone else put there.
    let child = std::fs::File::create_new(&file).and_then(|f| {
        Command::new(&shell)
            .args(["-ilc", &format!("echo {PATH_MARK}; printenv PATH")])
            .stdin(Stdio::null())
            .stdout(f)
            .stderr(Stdio::null())
            .spawn()
    });
    let mut child = match child {
        Ok(c) => c,
        Err(e) => {
            let _ = std::fs::remove_file(&file);
            log::warn!("app", "shell PATH: {} couldn't start: {e}", shell.to_string_lossy());
            return;
        }
    };
    // No threads yet (PATH is set below): poll for its end.
    let ended = loop {
        match child.try_wait() {
            Ok(Some(_)) => break true,
            Ok(None) if started.elapsed() < std::time::Duration::from_secs(3) => std::thread::sleep(std::time::Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break false;
            }
        }
    };
    let out = std::fs::read_to_string(&file).unwrap_or_default();
    let _ = std::fs::remove_file(&file);
    if !ended {
        log::warn!("app", "shell PATH: {} took over 3 s, PATH left as it is", shell.to_string_lossy());
        return;
    }
    let Some(found) = merged_path(&out, &std::env::var_os("PATH").unwrap_or_default()) else {
        log::warn!("app", "shell PATH: {} gave none, PATH left as it is", shell.to_string_lossy());
        return;
    };
    let added =
        std::env::split_paths(&found).count().saturating_sub(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).count());
    log::info!("app", "shell PATH: from {} in {} ms, {added} folders added", shell.to_string_lossy(), started.elapsed().as_millis());
    // SAFETY: no other threads exist yet.
    unsafe { std::env::set_var("PATH", found) };
}

/// The PATH after `PATH_MARK` in a shell's output, then `own`'s folders it lacks. None when the
/// output has no PATH.
#[cfg(not(windows))]
fn merged_path(out: &str, own: &std::ffi::OsStr) -> Option<std::ffi::OsString> {
    let line = out.lines().skip_while(|l| l.trim() != PATH_MARK).nth(1)?.trim();
    let mut dirs: Vec<PathBuf> = std::env::split_paths(line).filter(|d| !d.as_os_str().is_empty()).collect();
    if dirs.is_empty() {
        return None;
    }
    for d in std::env::split_paths(own) {
        if !d.as_os_str().is_empty() && !dirs.contains(&d) {
            dirs.push(d);
        }
    }
    std::env::join_paths(dirs).ok()
}

fn main() {
    // Claude's status-line command for Native tabs (relay.rs): no window, no lock.
    if std::env::args_os().nth(1).is_some_and(|a| a == relay::FLAG) {
        relay::run(&claude_config());
    }
    // Claude's hooks in Native tabs (relay.rs): the turn's events for the app. No window.
    if std::env::args_os().nth(1).is_some_and(|a| a == relay::HOOK_FLAG) {
        relay::hook();
    }
    // throbac's MCP server (mcp.rs), started by Claude Code: stdio only, no window, no lock.
    if std::env::args_os().nth(1).is_some_and(|a| a == mcp::FLAG) {
        mcp::run();
    }
    if let Some(a) = folder_arg().filter(|a| a.to_string_lossy().starts_with('-')) {
        let help = a == Path::new("-h") || a == Path::new("--help");
        let usage = "usage: throbac [folder]\n\nStarts throbac with your saved workspaces. With a folder, that folder's workspace\nis shown: reopened if it was closed, or made if there is none.";
        if help {
            println!("{usage}");
            std::process::exit(0);
        }
        eprintln!("throbac: unknown option {}\n\n{usage}", a.to_string_lossy());
        std::process::exit(2);
    }
    if !cfg!(windows) && ["WAYLAND_DISPLAY", "WAYLAND_SOCKET", "DISPLAY"].iter().all(|v| std::env::var_os(v).is_none()) {
        log::error!("app", "no graphical session (neither WAYLAND_DISPLAY nor DISPLAY is set).");
        std::process::exit(1);
    }
    termcode_core::platform::move_from_termcode();
    // Windows has no launcher keeping a second copy from starting (it would resume the same Claude
    // sessions twice): a lock file only one process can hold open, freed when it exits.
    #[cfg(windows)]
    let _one_copy = match one_copy() {
        Ok(lock) => lock,
        Err(why) => {
            // The running copy has the log open: only add the line.
            if let Some(path) = log::path() {
                log::init(path, false);
            }
            log::warn!("app", "{why}");
            std::process::exit(0);
        }
    };
    // This process is the app from here: its log goes to throbac.log too (log.rs).
    if let Some(path) = log::path() {
        log::init(path, true);
    }
    // An update moved the old exe aside while it ran; it isn't running now.
    update::cleanup();
    #[cfg(windows)]
    node_on_path();
    // Not again in a GPU re-exec: it inherits this PATH.
    #[cfg(not(windows))]
    if std::env::var_os(ATTEMPT_VAR).is_none() {
        shell_path();
    }
    // GPU choice: apply this start's attempt, and on failure before the first frame re-exec with the next.
    let n: usize = std::env::var(ATTEMPT_VAR).ok().and_then(|v| v.parse().ok()).unwrap_or(0);
    let user_override = n == 0 && gpu::USER_VARS.iter().any(|v| std::env::var_os(v).is_some());
    // Windows: one attempt, as is: wgpu's own choice (DX12, else Vulkan or GL), or the user's.
    let plan =
        if cfg!(windows) { gpu::attempts(None, true) } else { gpu::attempts(gpu::display_icd(Path::new("/sys/class/drm")), user_override) };
    let Some(attempt) = plan.get(n).cloned() else { gpu_failed(&plan) };
    for (k, v) in &attempt {
        // SAFETY: no other threads exist yet.
        unsafe { std::env::set_var(k, v) };
    }
    let gpu = match (&attempt[..], std::env::var("WGPU_BACKEND")) {
        ([], Ok(b)) => format!("WGPU_BACKEND={b} (set by you)"),
        ([], Err(_)) => "wgpu's own choice".to_owned(),
        (a, _) => a.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join(" "),
    };
    log::info!(
        "app",
        "throbac {} starting, pid {}, {} {}, GPU attempt {} of {}: {gpu}",
        memguard::version(),
        std::process::id(),
        std::env::consts::OS,
        std::env::consts::ARCH,
        n + 1,
        plan.len()
    );
    let retry = move || {
        if DRAWS.load(Ordering::Relaxed) >= 2 {
            return;
        }
        if n + 1 >= plan.len() {
            gpu_failed(&plan);
        }
        // A restart for the next attempt, not a crash (crash.rs).
        crash::clean_exit();
        // Also runs from the panic hook: never panic here.
        let exe = match std::env::current_exe() {
            Ok(exe) => exe,
            Err(e) => {
                log::error!("app", "could not restart for the next GPU attempt: {e}");
                std::process::exit(1);
            }
        };
        let mut cmd = std::process::Command::new(exe);
        cmd.args(std::env::args_os().skip(1)).env(ATTEMPT_VAR, (n + 1).to_string());
        for (k, _) in &attempt {
            cmd.env_remove(k);
        }
        // Only returns on failure. The old shells get SIGHUP: PTY masters are close-on-exec.
        #[cfg(unix)]
        let e = cmd.exec();
        // Windows has no exec: start the next attempt and end this one (its PTYs close with it).
        #[cfg(not(unix))]
        let e = match cmd.spawn() {
            Ok(_) => std::process::exit(0),
            Err(e) => e,
        };
        log::error!("app", "could not restart for the next GPU attempt: {e}");
        std::process::exit(1);
    };
    let retry = Arc::new(retry);
    let on_panic = retry.clone();
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        default_hook(info);
        let thread = std::thread::current().name().unwrap_or("unnamed").to_owned();
        log::error!("crash", "panic on thread {thread}: {info} (backtrace in crash.log)");
        // With a backtrace, for "closed unexpectedly" on the next start (crash.rs).
        crash::log_panic(&info.to_string());
        on_panic();
    }));

    let result = iced::application(boot, update_and_focus, view)
        .title("throbac")
        .exit_on_close_request(false)
        .subscription(subscription)
        .scale_factor(|app: &App| app.zoom)
        .theme(|_: &App| theme::iced_theme(theme::current()))
        .window(window::Settings {
            size: Size::new(1000.0, 650.0),
            // Windows: the title bar's and taskbar's icon (the exe's own is in its resources).
            // Linux shows the desktop entry's icon.
            icon: if cfg!(windows) { window_icon() } else { None },
            platform_specific: window::settings::PlatformSpecific {
                #[cfg(target_os = "linux")]
                application_id: "throbac".into(),
                ..Default::default()
            },
            ..Default::default()
        })
        // Static faces only: weight matching on variable files (Manrope, JetBrains Mono) picked a
        // fallback font.
        .font(include_bytes!("../../../assets/fonts/Manrope-Regular.ttf").as_slice())
        .font(include_bytes!("../../../assets/fonts/Manrope-Medium.ttf").as_slice())
        .font(include_bytes!("../../../assets/fonts/Manrope-SemiBold.ttf").as_slice())
        .font(include_bytes!("../../../assets/fonts/Manrope-Bold.ttf").as_slice())
        .font(include_bytes!("../../../assets/fonts/JetBrainsMono-Regular.ttf").as_slice())
        .font(include_bytes!("../../../assets/fonts/JetBrainsMono-Bold.ttf").as_slice())
        .font(include_bytes!("../../../assets/fonts/JetBrainsMono-Italic.ttf").as_slice())
        .font(include_bytes!("../../../assets/fonts/JetBrainsMono-BoldItalic.ttf").as_slice())
        .default_font(UI_FONT)
        .run();
    // Closed on purpose (the window, Quit): no "closed unexpectedly" next time.
    if result.is_ok() {
        log::info!("app", "closed");
        crash::clean_exit();
    }
    if let Err(e) = result {
        log::error!("app", "the window closed with an error: {e}");
        retry();
        std::process::exit(1);
    }
}

/// Windows: `%APPDATA%\throbac\throbac.lock`, opened with no sharing so a second copy can't
/// open it. Err (the reason to log) when another throbac holds it; Ok(None) when there's no
/// data folder to put it in.
#[cfg(windows)]
fn one_copy() -> Result<Option<std::fs::File>, String> {
    use std::os::windows::fs::OpenOptionsExt;
    let Some(dir) = log::dir() else { return Ok(None) };
    let _ = std::fs::create_dir_all(&dir);
    const ERROR_SHARING_VIOLATION: i32 = 32;
    // Started by a restart into an update: the old copy is still saving and closing; wait for it.
    let restarted = std::env::var_os(update::RESTARTED).is_some();
    if restarted {
        // SAFETY: no other threads exist yet. Not passed on to shells and Claude.
        unsafe { std::env::remove_var(update::RESTARTED) };
    }
    let until = std::time::Instant::now() + std::time::Duration::from_secs(if restarted { 30 } else { 0 });
    loop {
        match std::fs::OpenOptions::new().write(true).create(true).truncate(false).share_mode(0).open(dir.join("throbac.lock")) {
            Ok(f) => return Ok(Some(f)),
            Err(e) if e.raw_os_error() == Some(ERROR_SHARING_VIOLATION) => {
                if std::time::Instant::now() >= until {
                    return Err("throbac is already running; this copy closed.".to_owned());
                }
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
            Err(_) => return Ok(None),
        }
    }
}

/// The app icon for the window (launcher/throbac-48.png, the .ico's 48 px picture).
fn window_icon() -> Option<window::Icon> {
    let png = include_bytes!("../../../../launcher/throbac-48.png");
    let rgba = image::load_from_memory_with_format(png, image::ImageFormat::Png).ok()?.to_rgba8();
    let (w, h) = rgba.dimensions();
    window::icon::from_rgba(rgba.into_raw(), w, h).ok()
}

fn gpu_failed(plan: &[gpu::Attempt]) -> ! {
    let msg = format!(
        "could not open a window with any GPU setup. Tried: {plan:?}.\n\
         Check that a Vulkan or OpenGL driver is installed for the GPU driving your display, or pick \
         one yourself with WGPU_BACKEND=vulkan|gl and VK_LOADER_DRIVERS_SELECT=<driver>*."
    );
    log::error!("app", "{msg}");
    crash::clean_exit();
    std::process::exit(1);
}

/// Adds files (absolute path, where they came from) to the workspace of tab `id`, named relative
/// to `cwd` when inside it; saves when any is new.
fn add_assets(app: &mut App, id: u64, found: Vec<(PathBuf, &'static str)>, cwd: &Path) {
    use termcode_chat::sidebar::{Asset, Source};
    let assets = found
        .into_iter()
        .map(|(path, from)| {
            let name = path.strip_prefix(cwd).unwrap_or(&path).to_string_lossy().into_owned();
            let extra = [("from".to_owned(), serde_json::Value::from(from))].into_iter().collect();
            Asset {
                kind: termcode_chat::assets::kind(&path),
                source: Source::Path(path),
                name,
                tab: String::new(),
                origin: Default::default(),
                time: 0,
                extra,
            }
        })
        .collect();
    push_assets(app, id, assets);
}

/// Adds the assets to the app's list (their tab and origin set here: tab `id`, its session and
/// workspace), skipping ones that workspace has.
fn push_assets(app: &mut App, id: u64, assets: Vec<termcode_chat::sidebar::Asset>) {
    use termcode_chat::sidebar::{self, Asset};
    if assets.is_empty() {
        return;
    }
    let Some(origin) = pin_origin(app, id) else { return };
    let tab = app.title(id);
    let now = termcode_chat::sidebar::now();
    let mut added = false;
    for a in assets {
        let time = if a.time == 0 { now } else { a.time };
        added |= sidebar::add_asset(&mut app.store.assets, Asset { tab: tab.clone(), origin: origin.clone(), time, ..a });
    }
    if added {
        app.save();
    }
}

/// This chat tab's pinned messages (pins on its current session that are a message), as item
/// indices, for the gutter markers.
fn bookmarked(app: &App, tab: u64, s: &chat::Session) -> Vec<usize> {
    use termcode_chat::sidebar::{Entry, Pin};
    let Some(sid) = app.store.workspaces.iter().flat_map(|w| &w.tabs).find(|t| t.id == tab).and_then(|t| match &t.kind {
        Kind::Claude(c) => Some(c.session_id.as_str()),
        Kind::Shell => None,
    }) else {
        return Vec::new();
    };
    // Every frame: only this session's are parsed.
    let targets = app.store.pins.iter().filter(|v| v["session_id"] == sid).filter_map(|v| Pin::from_value(v)?.target);
    pinned_items(targets, &s.chat.conv.items)
}

/// The items pins point at: by uuid, or by index while that is still in the list (a rewind
/// can leave one past the end).
fn pinned_items(targets: impl Iterator<Item = termcode_chat::sidebar::Target>, items: &[termcode_core::conversation::Item]) -> Vec<usize> {
    use termcode_chat::sidebar::Target;
    targets
        .filter_map(|t| match t {
            Target::Index(i) => (i < items.len()).then_some(i),
            Target::Uuid(u) => {
                items.iter().position(|it| matches!(it, termcode_core::conversation::Item::User { uuid: Some(x), .. } if *x == u))
            }
        })
        .collect()
}

/// Where a pin made in tab `id` comes from: the tab, its Claude session, its workspace.
fn pin_origin(app: &App, id: u64) -> Option<termcode_chat::sidebar::Origin> {
    let w = app.store.workspaces.iter().find(|w| w.tabs.iter().any(|t| t.id == id))?;
    let session_id = w.tabs.iter().find(|t| t.id == id).and_then(|t| match &t.kind {
        Kind::Claude(c) => Some(c.session_id.clone()),
        Kind::Shell => None,
    });
    Some(termcode_chat::sidebar::Origin { tab_id: Some(id), session_id, workspace: w.id })
}

/// The hover bar's Copy and Pin (toggles: pins the message, or unpins it) on item `item` of the
/// shown chat. Bookmark is an alias for Pin.
fn message_act(app: &mut App, item: usize, act: chat::MsgAct) -> Task<Message> {
    use termcode_chat::sidebar::{self, Pin, Target};
    use termcode_core::conversation::Item;
    let Some(id) = app.shown else { return Task::none() };
    let Some(s) = app.chat_mut(id) else { return Task::none() };
    let (text, uuid) = match s.chat.conv.items.get(item) {
        Some(Item::User { text, uuid, .. }) => (text.clone(), uuid.clone()),
        Some(Item::Assistant { text, .. }) => (text.clone(), None),
        _ => return Task::none(),
    };
    if act == chat::MsgAct::Copy {
        return Task::batch([iced::clipboard::write(text), app.toasts.push("Copied", "", false)]);
    }
    let Some(origin) = pin_origin(app, id) else { return Task::none() };
    // An image-only prompt has no text; the pin still needs some to show.
    let text = if text.trim().is_empty() { "(a message)".to_owned() } else { text };
    let target = Some(uuid.map_or(Target::Index(item), Target::Uuid));
    let pin = Pin { text, tab: app.title(id), origin, target, time: sidebar::now(), ..Pin::default() };
    let added = sidebar::toggle_pin(&mut app.store.pins, pin);
    app.save();
    app.toasts.push(if added { "Pinned" } else { "Unpinned" }, "", false)
}

/// Carries out an open action (a link click, a sidebar asset): URLs, folders and files go to the
/// desktop through open::run; a windowed editor starts detached, a terminal one in a new shell
/// tab; View / Peek open the markdown panel or the peek.
fn open_action(app: &mut App, a: termcode_chat::open::Action) -> Task<Message> {
    use termcode_chat::open::{self, Action};
    match a {
        Action::Refused(why) => app.toasts.push("Can't open it", why, false),
        a @ (Action::View(_) | Action::Peek(..)) => open_panel(app, a),
        Action::Editor(p, line) => match open::editor_launch(app.config.editor, &p, line) {
            Err(why) => app.toasts.push("No editor to open it in", why, false),
            // A terminal editor (nvim) runs in a new shell tab in the file's folder.
            Ok(l) if l.editor.terminal() => {
                let Some(id) = app.store.current.and_then(|ws| app.store.add_tab(ws, false, &l.cwd).map(|id| (ws, id))).map(|(ws, id)| {
                    app.start_all(ws);
                    app.show();
                    id
                }) else {
                    return app.toasts.push("Open a workspace first", "Neovim opens in a new shell tab of the current workspace.", false);
                };
                app.save();
                let line =
                    std::iter::once("nvim".to_owned()).chain(l.args.iter().map(|a| terminal::shell_quote(a))).collect::<Vec<_>>().join(" ");
                if let Some(t) = app.tabs.iter().find(|t| t.id == id).and_then(Tab::term) {
                    t.input(format!("{line}\r").as_bytes());
                }
                Task::none()
            }
            Ok(l) => match open::spawn(&l) {
                Ok(()) => Task::none(),
                Err(e) => app.toasts.push("Could not start the editor", e.to_string(), true),
            },
        },
        a => match open::run(&a) {
            Ok(()) => Task::none(),
            Err(e) => app.toasts.push("Could not open it", e.to_string(), true),
        },
    }
}

/// The Settings modal's read-only inputs.
fn settings_ctx<R>(app: &App, f: impl FnOnce(&settings::Ctx) -> R) -> R {
    let session = app.shown.and_then(|id| app.tabs.iter().find(|t| t.id == id)).and_then(|t| match &t.body {
        Body::Chat(s) => Some(s),
        Body::Term(_) => None,
    });
    let models: Vec<(String, String)> = session
        .map(|s| s.chat.models.iter().filter(|m| m.value != "default").map(|m| (m.id.clone(), m.name.clone())).collect())
        .unwrap_or_default();
    let ctx = settings::Ctx {
        config: &app.config,
        statusline: &app.statusline,
        zoom: (app.zoom * 100.0).round() as u32,
        auto_zoom: (app.default_zoom * 100.0).round() as u32,
        models: &models,
        install: update::installed(),
        update: match &app.upd {
            // A check running (by hand or the 10-minute one), unless an update is.
            _ if app.upd_checking && !matches!(app.upd, Upd::Running | Upd::Ready) => settings::UpdateState::Checking,
            Upd::Unchecked => settings::UpdateState::Checking,
            Upd::Current => settings::UpdateState::UpToDate,
            Upd::Failed(why) => settings::UpdateState::CheckFailed(why.clone()),
            Upd::Available(update::Newer::Commits(c)) => settings::UpdateState::New(c.len()),
            Upd::Available(_) => settings::UpdateState::NewUnknown,
            Upd::Running => settings::UpdateState::Updating,
            Upd::Ready => settings::UpdateState::Ready,
        },
        checked: app.upd_checked.and_then(|t| t.elapsed().ok()).map(|d| d.as_secs()),
        claude_installed: app.cc.installed.clone(),
        claude: if app.cc.updating {
            settings::ClaudeState::Updating
        } else if app.cc.missing {
            settings::ClaudeState::Missing
        } else if app.cc.checking() {
            settings::ClaudeState::Checking
        } else if let Some(v) = app.cc.available() {
            settings::ClaudeState::Available(v.to_owned())
        } else if app.cc.installed_failed || app.cc.latest_failed {
            settings::ClaudeState::Failed
        } else if app.cc.installed.is_none() || app.cc.latest.is_none() {
            // Not read yet (the newest is first asked 20 s after start).
            settings::ClaudeState::Checking
        } else {
            settings::ClaudeState::UpToDate
        },
        claude_outdated: claude_update::outdated_tabs(app).len(),
        log: log::path(),
        images: app.images.stats,
        cleanup: app.images.cleanup,
        workspaces: app.store.workspaces.iter().map(|w| (w.id, w.name.clone(), ws_colour(w.colour.as_deref()), w.profile)).collect(),
        voice: match app.voice.status {
            voice::Status::Ready => "Running",
            voice::Status::Starting => "Starting…",
            voice::Status::Off => "Not running",
        },
        mcp: app.mcp_added,
        mcp_busy: app.mcp_busy,
    };
    f(&ctx)
}

/// Carries out what the Settings modal asked for.
fn settings_effect(app: &mut App, e: settings::Effect) -> Task<Message> {
    use settings::Effect;
    match e {
        Effect::None => Task::none(),
        Effect::Close => {
            app.settings = None;
            Task::none()
        }
        Effect::WsProfile(ws, pr) => app.set_profile(ws, pr),
        Effect::Config(c) => {
            app.sounds = c.sounds.clone();
            // Muting stops the alert, unless its tab's workspace keeps its sounds always on.
            app.hush_alert();
            let look = c.theme != app.config.theme;
            // Voice turned off: its engine ends; the input keeps what's in it.
            if !c.voice && app.config.voice {
                app.voice.stop();
            }
            app.config = c;
            app.sync_awake();
            if look { app.appearance_changed() } else { Task::none() }
        }
        Effect::TestSound => {
            // Plays even when muted: the user asked to hear it.
            alert::sound(&tones::Settings { mute: false, ..app.sounds.clone() }, app.config.sound_file.as_deref());
            Task::none()
        }
        Effect::Zoom(d) => update(app, Message::Zoom(d)),
        Effect::ZoomAuto => update(app, Message::ZoomReset),
        Effect::StatusLine(c) => {
            app.statusline = c;
            Task::none()
        }
        Effect::Aliases(list) => {
            let n = list.len();
            app.aliases = Arc::new(list);
            app.toasts.push("Aliases saved", format!("{n} {} loaded", if n == 1 { "alias" } else { "aliases" }), false)
        }
        Effect::Toast { title, body } => app.toasts.push(title, body, false),
        Effect::FocusTry => iced::widget::operation::focus(settings::TRY_ID),
        // Settings draws over menus and dialogs: close it so the menu or restart question shows.
        Effect::Update => {
            app.settings = None;
            update(app, Message::UpdateMenu)
        }
        Effect::Restart => {
            app.settings = None;
            update(app, Message::RestartApp)
        }
        Effect::CheckNow => update(app, Message::CheckAll),
        Effect::OpenReports => update(app, Message::OpenReports),
        Effect::OpenCode => open_action(app, termcode_chat::open::Action::Url(format!("https://github.com/{}", update::CODE))),
        Effect::OpenLog => match log::path().filter(|p| p.is_file()) {
            Some(p) => open_action(app, termcode_chat::open::Action::Reveal(p)),
            None => app.toasts.push("No log yet", "throbac hasn't written its log on this PC yet.", false),
        },
        Effect::CopyLog => match log::path() {
            Some(p) => off_thread(move || Some(Message::LogCopied(log::tail(&p, log::COPY_LINES)))),
            None => Task::none(),
        },
        Effect::CountImages => {
            if app.images.busy {
                return Task::none();
            }
            app.images.busy = true;
            app.images.cleanup = settings::Cleanup::Counting;
            let live = images_in_use(app);
            off_thread(move || Some(Message::ImagesCounted(images::cleanable(&live))))
        }
        Effect::CleanImages => {
            if app.images.busy {
                return Task::none();
            }
            app.images.busy = true;
            app.images.cleanup = settings::Cleanup::Running;
            let live = images_in_use(app);
            off_thread(move || Some(Message::ImagesCleaned(images::clean(&live), true)))
        }
        Effect::CleanCancel => {
            app.images.cleanup = settings::Cleanup::Idle;
            Task::none()
        }
        Effect::McpAsk => {
            app.confirm = Some(Confirm::McpAdd);
            Task::none()
        }
        Effect::McpRemove => update(app, Message::McpSet(false)),
        Effect::ClaudeUpdate => {
            app.settings = None;
            claude_update::update(app, claude_update::Msg::Update)
        }
        // ccstatusline's own editor (its TUI) on throbac's layout, in the pop-up.
        Effect::EditLine => {
            let (Some(layout), Some(runner)) = (relay::layout_file(), relay::ccstatusline_cached()) else {
                log::warn!("config", "ccstatusline isn't available (no Node.js)");
                return app.toasts.push("ccstatusline isn't available", "It needs Node.js (nodejs.org).", true);
            };
            app.settings = None;
            let mut argv: Vec<String> = runner.to_vec();
            argv.extend(["--config".to_owned(), layout.to_string_lossy().into_owned()]);
            // npm's ccstatusline / npx are .cmd files on Windows: through cmd.exe.
            let (program, args) = if cfg!(windows) {
                let comspec = std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".into());
                (comspec, ["/d".to_owned(), "/c".to_owned()].into_iter().chain(argv).collect())
            } else {
                (argv[0].clone(), argv[1..].to_vec())
            };
            let launch = workspace::Launch { program: Some(program), args, cwd: modal::home(), ..Default::default() };
            let note = format!(
                "throbac's layout for Native tabs ({}). Changes apply to tabs within seconds.",
                workspace::tilde(&layout, &modal::home())
            );
            app.open_popup_with(app.shown.unwrap_or(0), "ccstatusline".to_owned(), note, launch)
        }
        Effect::ResetLine => match relay::reset_layout() {
            Ok(_) => app.toasts.push(
                "Status line reset",
                "Native tabs use throbac's default ccstatusline layout again (the old one is kept as ccstatusline.json.bak).",
                false,
            ),
            Err(e) => {
                log::warn!("config", "couldn't reset the status line: {e}");
                app.toasts.push("Couldn't reset the status line", e.to_string(), true)
            }
        },
    }
}

/// What the app holds now that may point at stored images, as text for `images::unused`: each
/// Chat tab's draft chips, the annotator's image, and the assets, pins and notes in memory (saved
/// or not yet).
fn images_in_use(app: &App) -> String {
    let mut live = String::new();
    for t in &app.tabs {
        if let Body::Chat(s) = &t.body {
            for i in &s.images {
                live.push_str(&i.id);
                live.push('\n');
            }
        }
    }
    if let Some(id) = app.annot.as_ref().and_then(|a| a.image_id.as_deref()) {
        live.push_str(id);
        live.push('\n');
    }
    for list in [&app.store.assets, &app.store.pins, &app.store.notes] {
        live.push_str(&serde_json::Value::from(list.clone()).to_string());
        live.push('\n');
    }
    live
}

/// Where note texts are kept: `notes/` beside workspaces.json.
fn notes_dir(app: &App) -> PathBuf {
    app.store_path.as_deref().and_then(Path::parent).map(termcode_chat::notes::dir).unwrap_or_default()
}

/// Where throbac keeps its own asset copies (`termcode_chat::assets::import`): `assets/`
/// beside workspaces.json.
fn assets_dir(app: &App) -> PathBuf {
    app.store_path.as_deref().and_then(Path::parent).map(termcode_chat::assets::dir).unwrap_or_default()
}

/// The panels' read-only inputs.
fn panels_ctx(app: &App) -> panels::Ctx {
    let dialog = app.confirm.is_some()
        || app.new_ws.is_some()
        || app.profile_dialog.is_some()
        || app.settings.is_some()
        || app.md.as_ref().is_some_and(panels::MdPanel::asking);
    let private = app.md.as_ref().and_then(|p| p.note_id()).is_some_and(|id| note_private(app, id));
    panels::Ctx { scale: app.os_scale * app.zoom, keys: !dialog, editor: app.config.editor, private }
}

/// Opens a text file in the viewer, or a peek (what `open::Action::View` / `Peek` hand back).
fn open_panel(app: &mut App, a: termcode_chat::open::Action) -> Task<Message> {
    use termcode_chat::open::Action;
    match a {
        Action::View(path) => {
            if let Some(p) = &app.md
                && p.doc.dirty()
            {
                return app.toasts.push("Unsaved changes", format!("Save or close {} first.", p.doc.path.display()), false);
            }
            let place = app.md.as_ref().map(|p| p.place).filter(|&pl| pl == panels::Place::Wide).unwrap_or_default();
            match panels::MdPanel::open(&path) {
                Ok(mut p) => {
                    p.place = place;
                    app.md = Some(p);
                }
                Err(why) => return app.toasts.push("Can't open it", why, false),
            }
            Task::none()
        }
        Action::Peek(path, line) => {
            app.peek = Some(panels::Peek::open(&path, line));
            Task::none()
        }
        _ => Task::none(),
    }
}

/// Notes' "+" (New note): an empty note for the shown tab (or, with none, the current workspace),
/// opened to write in.
fn new_note(app: &mut App) -> Task<Message> {
    use termcode_chat::sidebar::{self, Entry, Note, Origin};
    let origin =
        app.shown.and_then(|id| pin_origin(app, id)).unwrap_or(Origin { workspace: app.store.current.unwrap_or(0), ..Origin::default() });
    let tab = app.shown.map(|id| app.title(id)).unwrap_or_default();
    let id = match termcode_chat::notes::create(&notes_dir(app)) {
        Ok(id) => id,
        Err(e) => return app.toasts.push("Couldn't make a note", e.to_string(), false),
    };
    app.store.notes.push(Note { id, tab, origin, time: sidebar::now(), ..Note::default() }.to_value());
    app.save();
    open_note(app, app.store.notes.len() - 1)
}

/// Opens note `i` in the markdown panel (Edit when it's empty). "Save to project…" saves into
/// its tab's folder, else its workspace's, else home.
fn open_note(app: &mut App, i: usize) -> Task<Message> {
    use termcode_chat::sidebar::{Entry, Note};
    let Some(n) = app.store.notes.get(i).and_then(Note::from_value) else { return Task::none() };
    if let Some(p) = &app.md
        && p.doc.dirty()
        && p.note_id() != Some(n.id.as_str())
    {
        return app.toasts.push("Unsaved changes", format!("Save or close {} first.", p.doc.path.display()), false);
    }
    let folder = app
        .store
        .workspaces
        .iter()
        .flat_map(|w| &w.tabs)
        .find(|t| Some(t.id) == n.origin.tab_id)
        .map(|t| t.cwd.clone())
        .or_else(|| app.store.get(n.origin.workspace).map(|w| w.root.clone()))
        .unwrap_or_else(modal::home);
    match panels::MdPanel::note(&n.file(&notes_dir(app)), n.id.clone(), n.path.is_none(), folder) {
        Ok(p) => {
            let edit = p.mode == panels::Mode::Edit;
            app.md = Some(p);
            if edit {
                return iced::widget::operation::focus(panels::EDITOR_ID);
            }
            Task::none()
        }
        Err(why) => app.toasts.push("Can't open the note", why, false),
    }
}

/// Forgets note `i`: throbac's copy is deleted; a project file it was saved to stays.
fn delete_note(app: &mut App, i: usize) -> Task<Message> {
    use termcode_chat::sidebar::{Entry, Note};
    let Some(n) = app.store.notes.get(i).and_then(Note::from_value) else { return Task::none() };
    if n.path.is_none()
        && let Err(e) = std::fs::remove_file(n.file(&notes_dir(app)))
        && e.kind() != std::io::ErrorKind::NotFound
    {
        return app.toasts.push("Couldn't delete the note", e.to_string(), false);
    }
    app.store.notes.remove(i);
    if app.md.as_ref().and_then(|p| p.note_id()) == Some(n.id.as_str()) {
        app.md = None;
    }
    app.save();
    Task::none()
}

/// Marks note `id` as private, or not any more: throbac's MCP server then keeps it from Claude.
fn flip_private(app: &mut App, id: &str) -> Task<Message> {
    let private = !note_private(app, id);
    let saved = note_field(app, id, "private", private.into());
    if !private {
        return saved;
    }
    let body = "• Claude can't see it with throbac's tools\n• It's a mark, not encryption: the file stays readable on this PC";
    Task::batch([saved, app.toasts.push_icon((icons::Icon::Locked, p().text), "Marked as private", body)])
}

fn note_private(app: &App, id: &str) -> bool {
    use termcode_chat::sidebar::{Entry, Note};
    app.store.notes.iter().filter_map(Note::from_value).any(|n| n.id == id && n.private)
}

/// Carries out what a panel asked for (`md`: it came from the markdown panel).
fn panels_effect(app: &mut App, e: panels::Effect, md: bool) -> Task<Message> {
    use panels::Effect;
    match e {
        Effect::None => Task::none(),
        Effect::Close if md => {
            app.md = None;
            Task::none()
        }
        Effect::Close => {
            app.peek = None;
            Task::none()
        }
        Effect::Toast { title, body } => app.toasts.push(title, body, false),
        Effect::Open(a) => open_action(app, a),
        Effect::SetEditor(e) => {
            app.config.editor = Some(e);
            app.save_config();
            Task::none()
        }
        Effect::FocusEditor => iced::widget::operation::focus(panels::EDITOR_ID),
        Effect::FocusName => iced::widget::operation::focus(panels::NAME_ID),
        Effect::NoteTitle { id, title } => note_field(app, &id, "title", title.into()),
        Effect::NotePrivate { id } => flip_private(app, &id),
        Effect::NoteMoved { id, path } => note_field(app, &id, "path", path.to_string_lossy().into_owned().into()),
    }
}

/// Sets `key` of note `id`'s index entry and saves.
fn note_field(app: &mut App, id: &str, key: &str, value: serde_json::Value) -> Task<Message> {
    if let Some(v) = app.store.notes.iter_mut().find(|v| v["id"] == id)
        && let Some(o) = v.as_object_mut()
    {
        o.insert(key.to_owned(), value);
        app.save();
    }
    Task::none()
}

#[cfg(test)]
mod tests {
    use super::{
        Key, Named, asset_path, ellipsize, fit_row, foreground_group, pinned_items, resume_query, short_path, strip_status,
        strip_user_host, tab_name, tab_window, turn_title, typed, ws_matches,
    };
    #[cfg(unix)]
    use super::{parse_picked, zenity_save_args};

    /// The shell's PATH comes first (what its start-up files printed is skipped), then the
    /// folders only throbac had; no marker or an empty PATH gives none.
    #[cfg(not(windows))]
    #[test]
    fn shell_path_goes_first() {
        use super::{PATH_MARK, merged_path};
        use std::ffi::OsStr;
        let out = format!("Welcome!\n{PATH_MARK}\n/home/u/.nvm/bin:/usr/bin\n");
        assert_eq!(merged_path(&out, OsStr::new("/home/u/.local/bin:/usr/bin")).unwrap(), "/home/u/.nvm/bin:/usr/bin:/home/u/.local/bin");
        assert_eq!(merged_path("/usr/bin\n", OsStr::new("/bin")), None);
        assert_eq!(merged_path(&format!("{PATH_MARK}\n\n"), OsStr::new("/bin")), None);
    }

    /// A pin is found by its first line with words, its marks off, cut at a word past 60.
    #[test]
    fn pins_are_found_by_their_first_words() {
        use super::pin_probe;
        assert_eq!(pin_probe("  \n- use a ring buffer\nsecond").as_deref(), Some("use a ring buffer"));
        assert_eq!(pin_probe("> ## Heading").as_deref(), Some("Heading"));
        assert_eq!(pin_probe("---\n\n"), None);
        let long = "the quick brown fox jumps over the lazy dog and keeps on running far away";
        let p = pin_probe(long).unwrap();
        assert!(p.len() <= 60 && long.starts_with(&p) && !p.ends_with(' '), "{p:?}");
        assert_eq!(p, "the quick brown fox jumps over the lazy dog and keeps on");
        let word: String = "x".repeat(80);
        assert_eq!(pin_probe(&word).map(|p| p.len()), Some(60));
    }

    /// A tab dropped for a view change or a restart: its terminal's late Exit (or anything else)
    /// doesn't reach the app, so it can't stop the tab started in its place.
    #[test]
    fn a_dropped_tabs_terminal_is_not_heard() {
        use termcode_core::Notice;
        let f = super::Flags::default();
        assert!(f.pass(&Notice::Exit, true));
        assert!(!f.pass(&Notice::Wakeup, true), "a hidden tab asks for no repaint");
        assert!(f.pass(&Notice::Wakeup, false));
        assert!(!f.pass(&Notice::Wakeup, false), "one Wakeup at a time");
        f.gone.store(true, std::sync::atomic::Ordering::Release);
        assert!(!f.pass(&Notice::Exit, true));
        assert!(!f.pass(&Notice::Title("x".into()), true));
    }

    /// The workspace menu's rows, as words: the bar, items and switches by label, "—" a line.
    fn menu_words(entries: &[crate::menu::Entry]) -> Vec<String> {
        use crate::menu::Entry;
        entries
            .iter()
            .map(|e| match e {
                Entry::Bar { buttons, .. } => format!("[swatches {}]", buttons.len()),
                Entry::Item { label, .. } | Entry::Toggle { label, .. } => label.clone(),
                Entry::Head(h) => format!("# {h}"),
                Entry::Sep => "—".to_owned(),
            })
            .collect()
    }

    /// The workspace menu: no name title; swatches and the two arrows
    /// first; auto-continue a switch; Rename… just above Close workspace; Delete last.
    #[test]
    fn workspace_menu_order() {
        use super::{Message, OPEN_FOLDER, WsMenuFacts, ws_menu};
        use crate::menu::Entry;
        let mut s = termcode_core::workspace::Store::default();
        let a = s.create(std::path::Path::new("/a"), None);
        let facts = WsMenuFacts { index: 0, count: 2, current: true, running: false, auto_global: true, sound: "on, as Settings" };
        let m = ws_menu(s.get(a).unwrap(), &facts);
        let open = [
            "[swatches 2]",
            "Switch to",
            OPEN_FOLDER,
            "Profile…",
            "Sound…",
            "Auto-continue here",
            "Terminate all in this workspace…",
            "Rename…",
            "Close workspace",
            "—",
            "Delete workspace…",
        ];
        assert_eq!(menu_words(&m), open);
        // The first is at the top: no Move up; Move down there is.
        let Entry::Bar { swatches, buttons } = &m[0] else { panic!("the bar first") };
        assert_eq!(swatches.len(), 1 + termcode_core::workspace::COLOURS.len());
        assert!(buttons[0].1.is_none() && matches!(buttons[1].1, Some(Message::MoveWorkspace(id, 1)) if id == a));
        // The switch shows what applies (Settings on) and flips it off for this workspace.
        assert!(matches!(&m[5], Entry::Toggle { value: true, on: Message::WsAutoContinue(id, Some(false)), .. } if *id == a));
        // Last of two: Move up only.
        let m = ws_menu(s.get(a).unwrap(), &WsMenuFacts { index: 1, ..facts });
        let Entry::Bar { buttons, .. } = &m[0] else { panic!() };
        assert!(matches!(buttons[0].1, Some(Message::MoveWorkspace(_, 0))) && buttons[1].1.is_none());
        // Closed: Reopen, no switch or Close; Rename… still just before the line.
        s.close(a);
        let m =
            ws_menu(s.get(a).unwrap(), &WsMenuFacts { index: 0, count: 2, current: false, running: false, auto_global: true, sound: "" });
        assert_eq!(menu_words(&m), ["[swatches 2]", "Reopen", OPEN_FOLDER, "Profile…", "Sound…", "Rename…", "—", "Delete workspace…"]);
    }

    /// A double-click: the same row twice within 400 ms (a workspace's head renames it).
    #[test]
    fn double_click() {
        use super::second_click;
        use std::time::{Duration, Instant};
        let t = Instant::now();
        assert!(second_click(Some((7, t)), 7, t + Duration::from_millis(250)));
        assert!(!second_click(Some((7, t)), 7, t + Duration::from_millis(400)), "too slow");
        assert!(!second_click(Some((7, t)), 8, t + Duration::from_millis(100)), "another row");
        assert!(!second_click(None, 7, t));
    }

    /// A tab dropped on another tab of its workspace goes to that tab's place, its marker on the
    /// side it lands (before when it comes from after); never onto itself or another workspace.
    #[test]
    fn tab_drop_target() {
        use super::tab_move;
        use std::path::Path;
        let mut s = termcode_core::workspace::Store::default();
        let (a, b) = (s.create(Path::new("/a"), None), s.create(Path::new("/b"), None));
        for ws in [a, b] {
            while s.get(ws).unwrap().tabs.len() < 3 {
                s.add_tab(ws, false, Path::new("/x"));
            }
        }
        let ids = |s: &termcode_core::workspace::Store, ws| s.get(ws).unwrap().tabs.iter().map(|t| t.id).collect::<Vec<_>>();
        let (ta, tb) = (ids(&s, a), ids(&s, b));
        assert_eq!(tab_move(&s, ta[0], ta[2]), Some((a, 2, false)), "rightwards: lands after it");
        assert_eq!(tab_move(&s, ta[2], ta[0]), Some((a, 0, true)), "leftwards: lands before it");
        assert_eq!(tab_move(&s, ta[1], ta[1]), None, "itself");
        assert_eq!(tab_move(&s, ta[0], tb[1]), None, "another workspace");
        // Moved as the marker says: rightwards onto the last, it ends last.
        assert!(s.move_tab(a, ta[0], 2));
        assert_eq!(ids(&s, a), [ta[1], ta[2], ta[0]]);
        // Another open workspace's tab: it lands before that tab; a closed workspace takes none.
        use super::{tab_into, takes_tab};
        assert_eq!(tab_into(&s, ta[0], tb[1]), Some((b, 1)));
        assert_eq!(tab_into(&s, ta[0], ta[1]), None, "its own workspace: tab_move's");
        assert!(takes_tab(&s, ta[0], b) && !takes_tab(&s, ta[0], a));
        s.get_mut(b).unwrap().state = termcode_core::workspace::State::Closed;
        assert_eq!(tab_into(&s, ta[0], tb[1]), None, "closed");
    }

    /// ← → in the profile dialog step through the four and stop at the ends.
    #[test]
    fn profile_dialog_steps() {
        use super::profile_step;
        use termcode_core::workspace::Profile::*;
        assert_eq!(profile_step(Standard, 1), Heavy);
        assert_eq!(profile_step(Tasking, 1), Tasking);
        assert_eq!(profile_step(Standard, -1), Standard);
        assert_eq!(profile_step(Tasking, -2), Heavy);
    }

    /// Windows reads numpad digits (Num Lock on) as arrows in `key`; `modified_key` has them.
    #[test]
    fn numpad_digits_are_digits() {
        let up = Key::Named(Named::ArrowUp);
        assert_eq!(typed(&up, &Key::Character("8".into())), Key::Character("8".into()));
        assert_eq!(typed(&up, &up), up, "a real arrow");
        assert_eq!(typed(&Key::Character("a".into()), &Key::Character("A".into())), Key::Character("a".into()), "letters keep `key`");
    }

    /// Pins after a rewind cut the list short: one by index past the end, or by a uuid that's
    /// gone, marks nothing (and never panics).
    #[test]
    fn pins_past_the_end_mark_nothing() {
        use termcode_chat::sidebar::Target;
        use termcode_core::conversation::Item;
        let items =
            vec![Item::User { text: "a".into(), images: 0, uuid: Some("u1".into()) }, Item::Assistant { text: "b".into(), done: true }];
        let targets = || [Target::Index(1), Target::Index(7), Target::Uuid("u1".into()), Target::Uuid("gone".into())].into_iter();
        assert_eq!(pinned_items(targets(), &items), [1, 0]);
        assert!(pinned_items(targets(), &[]).is_empty());
    }

    /// After a turn: a /rename name always wins; the first prompt only names a tab with none
    /// yet ("claude"), never a resumed session's name; slash commands never name it.
    #[test]
    fn turn_title_order() {
        use termcode_core::conversation::{Conversation, Item};
        let mut c = Conversation::default();
        c.items.push(Item::User { text: "/compact".into(), images: 0, uuid: None });
        assert_eq!(turn_title(&c, "claude"), None);
        c.items.push(Item::User { text: "Build my portfolio site\nwith a blog".into(), images: 0, uuid: None });
        assert_eq!(turn_title(&c, "claude").as_deref(), Some("Build my portfolio site"));
        assert_eq!(turn_title(&c, ""), Some("Build my portfolio site".into()));
        assert_eq!(turn_title(&c, "Portfolio work"), None);
        c.title = Some("portfolio".into());
        assert_eq!(turn_title(&c, "Portfolio work").as_deref(), Some("portfolio"));
    }

    /// Panel names: the last two folders, home as "~", "user@host: " gone, a rename first.
    #[test]
    fn tab_names_and_short_paths() {
        let home = Path::new("/home/user");
        // Claude Code's state mark leaves the title (the icon shows it).
        assert_eq!(
            (strip_status("✳ Price check"), strip_status("◐ fixing tests"), strip_status("plain"), strip_status("✳")),
            ("Price check", "fixing tests", "plain", "")
        );
        assert_eq!(short_path(Path::new("/home/user"), home), "~");
        assert_eq!(short_path(Path::new("/home/user/code"), home), "~/code");
        assert_eq!(short_path(Path::new("/home/user/code/throbac"), home), "~/code/throbac");
        assert_eq!(short_path(Path::new("/srv/work/Projects/throbac"), home), "…/Projects/throbac");
        assert_eq!(short_path(Path::new("/etc"), home), "/etc");
        assert_eq!(short_path(Path::new("/"), home), "/");
        assert_eq!(strip_user_host("user@host: /home/user/code"), "/home/user/code");
        assert_eq!(strip_user_host("Fix the decoder: part 2"), "Fix the decoder: part 2");
        assert_eq!(strip_user_host("vim"), "vim");
        let mut store = termcode_core::workspace::Store::default();
        let ws = store.create(Path::new("/srv/work/Projects/throbac"), None);
        // A new workspace starts with a Claude tab; a shell tab is named by its folder.
        let shell = store.add_tab(ws, false, Path::new("/srv/work/Projects/throbac")).unwrap();
        let named =
            |store: &termcode_core::workspace::Store| tab_name(store.get(ws).unwrap().tabs.iter().find(|t| t.id == shell).unwrap(), home);
        assert_eq!(named(&store), "Projects/throbac", "parent and folder, read from the start");
        assert_eq!(
            (ellipsize("Fix the decoder panic", 9), ellipsize("short", 9), ellipsize("Projects/throbac", 12)),
            ("Fix the…".to_owned(), "short".to_owned(), "Projects/th…".to_owned())
        );
        store.rename_tab(shell, "server");
        assert_eq!(named(&store), "server");
        let claude = store.add_tab(ws, true, Path::new("/home/user/x")).unwrap();
        let t = store.get(ws).unwrap().tabs.iter().find(|t| t.id == claude).unwrap().clone();
        assert_eq!(tab_name(&termcode_core::workspace::Tab { title: "user@host: Fix the decoder".into(), ..t }, home), "Fix the decoder");
    }

    /// A crowded strip shows the tabs that fit, keeps the shown one among them, and stays put
    /// while it can.
    #[test]
    fn crowded_tab_window() {
        let w = [100.0; 10];
        assert_eq!(tab_window(&w, 350.0, 0, Some(0)), (0, 3));
        assert_eq!(tab_window(&w, 350.0, 0, Some(5)), (3, 3), "moved just enough: 5 at the right end");
        assert_eq!(tab_window(&w, 350.0, 3, Some(4)), (3, 3), "4 already shows: no jump");
        assert_eq!(tab_window(&w, 350.0, 3, Some(1)), (1, 3), "back to 1 at the left end");
        assert_eq!(tab_window(&w, 350.0, 9, Some(9)), (7, 3), "no gap after the last tab");
        assert_eq!(tab_window(&w, 50.0, 0, Some(4)), (4, 1), "always the shown one, even when too wide");
        assert_eq!(tab_window(&[60.0, 300.0, 60.0], 380.0, 0, Some(2)), (1, 2));
        assert_eq!(tab_window(&w, 2000.0, 4, None), (0, 10));
        assert_eq!(tab_window(&[], 100.0, 3, Some(0)), (0, 0));
    }

    /// /resume in the chat opens the picker; the words after it are its search.
    #[test]
    fn resume_typed_in_the_chat() {
        assert_eq!(resume_query("/resume"), Some(""));
        assert_eq!(resume_query("  /resume  portfolio site "), Some("portfolio site"));
        assert_eq!(resume_query("/resumed"), None);
        assert_eq!(resume_query("please /resume"), None);
    }

    /// zenity's output: one path and a newline; nothing printed is no pick.
    #[cfg(unix)]
    #[test]
    fn picked_folder_from_zenity() {
        assert_eq!(parse_picked(b"/home/user/code/my app\n"), Some(&b"/home/user/code/my app"[..]));
        assert_eq!(parse_picked(b"/srv"), Some(&b"/srv"[..]));
        assert_eq!(parse_picked(b"\n"), None);
        assert_eq!(parse_picked(b""), None);
    }

    /// The save dialog starts at the suggested file, with its filter; zenity 3 asks before
    /// replacing a file.
    #[cfg(unix)]
    #[test]
    fn zenity_save_dialog() {
        let args = zenity_save_args("Save it", std::path::Path::new("/home/user/Pictures/my shot-marked.png"), ("PNG image", "*.png"));
        let args: Vec<String> = args.into_iter().map(|a| a.to_string_lossy().into_owned()).collect();
        assert_eq!(
            args,
            [
                "--file-selection",
                "--save",
                "--confirm-overwrite",
                "--title=Save it",
                "--filename=/home/user/Pictures/my shot-marked.png",
                "--file-filter=PNG image | *.png"
            ]
        );
    }

    /// Workspace search: name, folder (full or "~") and tab names, in any case; blank matches all.
    #[test]
    fn workspace_search_matches() {
        let home = Path::new("/home/user");
        let mut store = termcode_core::workspace::Store::default();
        let ws = store.create(Path::new("/home/user/code/portfolio"), Some("Site"));
        let t = store.get(ws).unwrap().tabs[0].id;
        store.rename_tab(t, "dev server");
        let w = store.get(ws).unwrap();
        for q in ["", "  ", "site", "PORTFOLIO", "~/code", "/home/user/code", "Dev Serv"] {
            assert!(ws_matches(w, q, home), "{q:?}");
        }
        assert!(!ws_matches(w, "throbac", home));
    }

    /// A narrow row keeps the name whole and cuts the folder's start, then drops it; a name too
    /// long on its own is cut (a shell's folder name keeps its end).
    #[test]
    fn panel_rows_keep_the_name() {
        let path = Some("…/code/3d-gallery-site");
        assert_eq!(fit_row("Release Notes v2", path, 400.0), ("Release Notes v2".into(), Some("…/code/3d-gallery-site".into())));
        // 16 chars of name = 115.2 px, then the 6 px gap: 70 px left = 10 chars of folder.
        assert_eq!(fit_row("Release Notes v2", path, 191.5), ("Release Notes v2".into(), Some("…lery-site".into())));
        assert_eq!(fit_row("Release Notes v2", path, 140.0), ("Release Notes v2".into(), None));
        assert_eq!(fit_row("Release Notes v2", path, 73.0), ("Release N…".into(), None));
        assert_eq!(fit_row("…/tools/throbac", None, 73.0), ("…s/throbac".into(), None));
    }
    use std::path::{Path, PathBuf};
    use termcode_chat::sidebar::{Asset, Origin, Source};

    /// A relative asset path resolves against its tab's folder, else its workspace's; with
    /// neither, there's nothing to drop.
    #[test]
    fn asset_path_resolves_relative_ones() {
        let mut store = termcode_core::workspace::Store::default();
        let ws = store.create(Path::new("/w/root"), None);
        let tab = store.add_tab(ws, false, Path::new("/w/root/sub")).unwrap();
        let at = |p: &str, tab_id, workspace| Asset {
            source: Source::Path(p.into()),
            origin: Origin { tab_id, session_id: None, workspace },
            ..Asset::image(String::new(), String::new(), "")
        };
        assert_eq!(asset_path(&store, &at("/abs/a.png", None, 0)), Some(PathBuf::from("/abs/a.png")));
        assert_eq!(asset_path(&store, &at("Cargo.toml", Some(tab), ws)), Some(PathBuf::from("/w/root/sub/Cargo.toml")));
        assert_eq!(asset_path(&store, &at("Cargo.toml", Some(999), ws)), Some(PathBuf::from("/w/root/Cargo.toml")));
        assert_eq!(asset_path(&store, &at("Cargo.toml", None, 999)), None);
    }

    #[test]
    fn foreground_job_from_stat() {
        // An idle bash owns its terminal (tpgid = its pgrp); `sleep` running makes them differ.
        assert_eq!(foreground_group("4242 (bash) S 4200 4242 4242 34817 4242 4194560 0"), None);
        assert_eq!(foreground_group("4242 (bash) S 4200 4242 4242 34817 4310 4194560 0"), Some(4310));
        // A comm with spaces and parentheses.
        assert_eq!(foreground_group("7 (my (odd) sh) S 1 7 7 34817 9 0"), Some(9));
        assert_eq!(foreground_group("garbage"), None);
        // No terminal (tpgid -1): nothing in the foreground.
        assert_eq!(foreground_group("7 (sh) S 1 7 7 0 -1 0"), None);
    }

    /// Esc / × on the annotator: unsaved marks ask, a confirm already open takes the Esc.
    #[test]
    fn annotator_close_asks_first() {
        use super::{AnnotClose, annot_close};
        assert_eq!(annot_close(false, false), AnnotClose::Close);
        assert_eq!(annot_close(false, true), AnnotClose::Ask, "dirty marks: ask before discarding");
        assert_eq!(annot_close(true, true), AnnotClose::CancelConfirm, "Esc cancels the confirm, not the viewer");
        assert_eq!(annot_close(true, false), AnnotClose::CancelConfirm);
    }

    /// A hidden usage probe that never answers is not retried on every tick: the next
    /// one waits `USAGE_EVERY` from when the last was started, unless forced.
    #[test]
    fn an_unanswered_usage_probe_waits_before_retrying() {
        use std::time::Duration;
        assert!(super::usage_probe_due(false, None), "never tried: due");
        assert!(!super::usage_probe_due(false, Some(Duration::from_secs(1))), "just tried: held off");
        assert!(!super::usage_probe_due(false, Some(Duration::from_secs(299))));
        assert!(super::usage_probe_due(false, Some(Duration::from_secs(300))), "USAGE_EVERY passed: due");
        assert!(super::usage_probe_due(true, Some(Duration::from_secs(1))), "forced: asks at once");
    }
}
