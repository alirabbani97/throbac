//! The right sidebar: Side quest, Pins, Notes, Assets, MCP and Steps, with the Usage block at
//! the bottom. Pins are app-wide, shown for this tab, this workspace or all; side quests and
//! assets belong to the current workspace; Steps shows the
//! turn picked in the current chat tab (its body comes from the app, which owns the chat).
//!
//! Self-contained: its own `Msg`, read-only inputs in `Ctx`, and `Effect`s the app carries out
//! (saving the lists, going to a pin, opening, toasts). The lists live in the workspace store as
//! raw JSON; termcode-chat's `sidebar` module reads and writes them.

use std::cell::RefCell;
use std::path::Path;
use std::time::Duration;

use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer;
use iced::advanced::text;
use iced::advanced::widget::{self, Tree, Widget};
use iced::font::Weight;
use iced::futures::channel::mpsc;
use iced::widget::{Space, button, column, container, mouse_area, row, scrollable, text as label, text_input};
use iced::{Alignment, Background, Border, Color, Element, Event, Font, Length, Padding, Rectangle, Size, Subscription, mouse};
use serde_json::{Value, json};
use termcode_chat::btw::{self, Btw};
use termcode_chat::settings::Clock;
use termcode_chat::sidebar::{self as data, Asset, AssetKind, BtwEntry, Entry, Here, Note, Pin, Scope, Source};
use termcode_chat::usage::{self, Context, Usage};
use termcode_chat::{open, statusline};
use termcode_core::conversation::Item;

use crate::UI_FONT;
use crate::icons::{self, Icon};
use crate::terminal::FONT;
use crate::theme::{p, shape};

mod assets;
pub(crate) use assets::day_time;
pub use assets::{AssetInfo, AssetMsg, AssetTab, View};

// Sizes.

/// Widths: default 304, 180–560; the drag handle is 5 wide.
pub const WIDTH: f32 = 304.0;
pub const MIN_WIDTH: f32 = 180.0;
pub const MAX_WIDTH: f32 = 560.0;
pub const HANDLE_W: f32 = 5.0;
/// Side quest body: Mono 12 / 1.6, on the chat's cell grid.
const BTW_SIZE: f32 = 12.0;
const BTW_ROW: f32 = 19.0;
/// The side quest box's widget id, for focusing it (`/btw`, Ctrl+Shift+B).
pub const BTW_INPUT_ID: &str = "sidebar-btw-input";
/// The side quest's model and effort to start with.
const DEFAULT_MODEL: &str = "haiku";
const DEFAULT_EFFORT: &str = "high";
/// An asset's "Save to project…" name box.
pub const ASSET_NAME_ID: &str = "sidebar-asset-name";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Panel {
    #[default]
    Btw,
    Pins,
    Notes,
    Assets,
    /// The shown Claude tab's MCP servers.
    Mcp,
    /// One turn's steps (a click on its toggle in the chat).
    Steps,
}

impl Panel {
    pub const ALL: [Panel; 6] = [Panel::Btw, Panel::Pins, Panel::Notes, Panel::Assets, Panel::Mcp, Panel::Steps];
    /// The tabs the user can hide and reorder (Steps comes and goes by itself).
    pub const CUSTOM: [Panel; 5] = [Panel::Btw, Panel::Pins, Panel::Notes, Panel::Assets, Panel::Mcp];

    pub fn label(self) -> &'static str {
        match self {
            Panel::Btw => "Side quest",
            Panel::Pins => "Pins",
            Panel::Notes => "Notes",
            Panel::Assets => "Assets",
            Panel::Mcp => "MCP",
            Panel::Steps => "Steps",
        }
    }

    fn key(self) -> &'static str {
        match self {
            Panel::Btw => "btw",
            Panel::Pins => "pins",
            Panel::Notes => "notes",
            Panel::Assets => "assets",
            Panel::Mcp => "mcp",
            Panel::Steps => "steps",
        }
    }
}

/// The sidebar's layout: the tabs in the user's order, each shown or
/// hidden, and whether the Usage section shows under them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TabLayout {
    pub tabs: [(Panel, bool); 5],
    pub usage: bool,
}

impl Default for TabLayout {
    fn default() -> Self {
        TabLayout { tabs: Panel::CUSTOM.map(|p| (p, true)), usage: true }
    }
}

impl TabLayout {
    /// The tabs shown, in order.
    pub fn visible(&self) -> impl Iterator<Item = Panel> + '_ {
        self.tabs.iter().filter(|t| t.1).map(|t| t.0)
    }

    pub fn shown(&self, p: Panel) -> bool {
        p == Panel::Steps || self.tabs.iter().any(|t| t.0 == p && t.1)
    }

    /// Shows or hides `p`; the last shown tab can't be hidden.
    pub fn set_shown(&mut self, p: Panel, on: bool) {
        if !on && self.visible().filter(|&x| x != p).count() == 0 {
            return;
        }
        if let Some(t) = self.tabs.iter_mut().find(|t| t.0 == p) {
            t.1 = on;
        }
    }

    /// Moves `p` one place left (`-1`) or right (`1`), stopping at the ends.
    pub fn moved(&mut self, p: Panel, d: isize) {
        let Some(i) = self.tabs.iter().position(|t| t.0 == p) else { return };
        let j = i as isize + d;
        if (0..self.tabs.len() as isize).contains(&j) {
            self.tabs.swap(i, j as usize);
        }
    }

    fn to_value(self) -> Value {
        json!({"tabs": self.tabs.map(|(p, on)| json!([p.key(), on])), "usage": self.usage})
    }

    /// Lenient: the saved order for the tabs it names, then any it doesn't (a new tab), shown.
    fn from_value(v: &Value) -> TabLayout {
        let mut tabs: Vec<(Panel, bool)> = v["tabs"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .filter_map(|t| Some((Panel::CUSTOM.into_iter().find(|p| t[0] == p.key())?, t[1].as_bool().unwrap_or(true))))
            .collect();
        // The first of a tab named twice wins.
        let mut seen = Vec::new();
        tabs.retain(|t| {
            !seen.contains(&t.0) && {
                seen.push(t.0);
                true
            }
        });
        for p in Panel::CUSTOM {
            if !tabs.iter().any(|t| t.0 == p) {
                tabs.push((p, true));
            }
        }
        let mut out = TabLayout { tabs: Panel::CUSTOM.map(|p| (p, true)), usage: v["usage"].as_bool().unwrap_or(true) };
        for (slot, t) in out.tabs.iter_mut().zip(tabs) {
            *slot = t;
        }
        if out.visible().next().is_none() {
            out.tabs[0].1 = true;
        }
        out
    }
}

/// What to remember between runs (Effect::Persist): open, width, the shown panel, the tabs'
/// layout, and the Assets panel's open list and views.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Prefs {
    pub open: bool,
    pub width: f32,
    pub panel: Panel,
    pub layout: TabLayout,
    pub assets_tab: AssetTab,
    pub image_view: View,
    pub doc_view: View,
    pub link_view: View,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs {
            open: true,
            width: WIDTH,
            panel: Panel::Btw,
            layout: TabLayout::default(),
            assets_tab: AssetTab::Images,
            image_view: View::Thumbs,
            doc_view: View::List,
            link_view: View::List,
        }
    }
}

impl Prefs {
    pub fn to_value(self) -> Value {
        json!({"open": self.open, "width": self.width, "panel": self.panel.key(), "layout": self.layout.to_value(), "assets_tab": self.assets_tab.key(),
               "image_view": self.image_view.key(), "doc_view": self.doc_view.key(), "link_view": self.link_view.key()})
    }

    /// Lenient: anything missing or odd keeps its default.
    pub fn from_value(v: &Value) -> Prefs {
        let d = Prefs::default();
        let view = |k: &str, d: View| v[k].as_str().and_then(View::from_key).unwrap_or(d);
        Prefs {
            open: v["open"].as_bool().unwrap_or(d.open),
            width: v["width"].as_f64().map_or(d.width, |w| (w as f32).clamp(MIN_WIDTH, MAX_WIDTH)),
            // "bookmarks": the Pins panel's key in older settings files.
            panel: Panel::ALL
                .into_iter()
                .find(|p| v["panel"] == p.key())
                .or((v["panel"] == "bookmarks").then_some(Panel::Pins))
                .unwrap_or(d.panel),
            layout: TabLayout::from_value(&v["layout"]),
            assets_tab: AssetTab::ALL.into_iter().find(|t| v["assets_tab"] == t.key()).unwrap_or(d.assets_tab),
            image_view: view("image_view", d.image_view),
            doc_view: view("doc_view", d.doc_view),
            link_view: view("link_view", d.link_view),
        }
    }
}

/// A side question still being answered.
struct Running {
    workspace: u64,
    entry: BtwEntry,
    btw: Btw,
}

pub struct Sidebar {
    pub open: bool,
    pub width: f32,
    pub panel: Panel,
    usage_open: bool,
    /// The tabs' order and which show, and the "⋯" menu that changes them.
    layout: TabLayout,
    customize: bool,
    /// The side quest box.
    input: String,
    /// The side quest's model (None: the tab's own) and effort (None: the model's own); Haiku
    /// at high effort to start with.
    model: Option<String>,
    effort: Option<String>,
    model_menu: bool,
    running: Vec<Running>,
    /// While dragging the edge: the first pointer x and the width then.
    drag: Option<Option<(f32, f32)>>,
    /// The Pins switch (This tab on start) and search box.
    scope: Scope,
    search: String,
    /// The pin or note under the pointer (its actions show), and why the last pin clicked
    /// couldn't open.
    hover: Option<usize>,
    note: Option<PinNote>,
    /// The Notes switch and search; the notes whose text matched it (ids, read when the search
    /// changed); the note asking "Delete this note?".
    notes_scope: Scope,
    notes_search: String,
    note_hits: Vec<String>,
    /// The note or asset asking "Delete …?" / "Remove …?".
    deleting: Option<usize>,
    /// The Assets switch and search; the asset being saved to the project (name box, why not).
    assets_scope: Scope,
    assets_search: String,
    saving: Option<AssetSave>,
    /// The Assets panel's open list and each list's view.
    assets_tab: AssetTab,
    image_view: View,
    doc_view: View,
    link_view: View,
    /// Select is on; the ticked assets (indices into `Ctx::assets`, in the order ticked); the
    /// bar asking "Remove N?".
    selecting: bool,
    ticked: Vec<usize>,
    ask_ticked: bool,
    /// The pin row pressed and not yet released (its release is a click), unless a drag began.
    pressed: Option<usize>,
    /// The same for an asset tile or row.
    asset_pressed: Option<usize>,
    /// Where the sidebar was (open, panel) before a toggle's click showed Steps; the same click
    /// again goes back there.
    back: Option<(bool, Panel)>,
}

/// "Save to project…" on an asset: the name typed and, after a try, why it can't be used.
#[derive(Debug, Clone, PartialEq)]
struct AssetSave {
    asset: usize,
    name: String,
    error: Option<String>,
}

/// Why a pin couldn't be gone to, shown under it; `reopen` labels the button that fixes that
/// (Effect::ReopenPin).
#[derive(Debug, Clone, PartialEq)]
pub struct PinNote {
    pub pin: usize,
    pub text: String,
    pub reopen: Option<String>,
}

/// The current tab, as the sidebar needs it.
#[derive(Debug, Clone, Copy)]
pub struct TabInfo<'a> {
    pub title: &'a str,
    /// The Claude session (None on a shell tab).
    pub session_id: Option<&'a str>,
    pub cwd: &'a Path,
    /// The tab's model id, if known.
    pub model: Option<&'a str>,
    /// The MCP servers its Claude started with (None: not a Claude tab, or not started yet).
    pub mcp: Option<&'a [termcode_core::claude::Mcp]>,
    /// It shows the Chat view (a Native tab's Claude doesn't tell throbac its servers).
    pub chat: bool,
}

/// Read-only inputs: the app's pins, the current workspace's lists, the current tab, usage.
pub struct Ctx<'a> {
    pub workspace: u64,
    pub pins: &'a [Value],
    /// The app's notes (index entries) and the folder their texts are in.
    pub notes: &'a [Value],
    pub notes_dir: &'a Path,
    /// The app's assets, and the folder throbac keeps its own copies in.
    pub assets: &'a [Value],
    pub assets_dir: &'a Path,
    /// Where the pins are looked at from.
    pub here: &'a Here,
    pub by_the_way: &'a [Value],
    pub tab: Option<TabInfo<'a>>,
    /// (id, name) for the side quest model menu, e.g. ("claude-haiku-5-5", "Haiku 5.5").
    pub models: &'a [(String, String)],
    pub usage: Option<&'a Usage>,
    /// 24- or 12-hour clock times (Settings → Time format).
    pub clock: Clock,
    pub context: Option<&'a Context>,
    pub usage_loading: bool,
    /// When usage was last fetched (Unix seconds).
    pub usage_at: Option<i64>,
    /// The window's zoom × OS scale, as the chat view gets it.
    pub scale: f32,
    /// Image asset thumbnails (≤120 px high) by image id; missing = not decoded (yet).
    pub thumbs: &'a std::collections::HashMap<String, iced::widget::image::Handle>,
    /// Assets' sizes, pixels and times, by the same keys (`thumb_key`).
    pub info: &'a std::collections::HashMap<String, AssetInfo>,
    /// Files are being dragged over the window: the Assets panel shows where to drop them.
    pub files_hovering: bool,
    /// The shown chat tab has a turn picked for the Steps tab.
    pub steps: bool,
    /// Auto-continue after usage limits is on (the app's switch, Settings → Usage limits).
    pub auto_continue: bool,
    /// The shown workspace's profile and its own auto-continue switch (None: no workspace). The
    /// usage panel's line says what applies there, and its click flips that switch.
    pub auto_continue_here: Option<(termcode_core::workspace::Profile, Option<bool>)>,
    /// The shown workspace's folder and its docs (`assets::project_docs`, relative), for the
    /// Docs list's "In the project" part.
    pub project: Option<(&'a Path, &'a [String])>,
}

#[derive(Debug, Clone)]
pub enum Msg {
    /// Ctrl+Alt+B, the › button.
    Toggle,
    Show(Panel),
    /// The tab row's "⋯": the menu that shows, hides and orders the tabs, and Usage.
    Customize,
    TabShown(Panel, bool),
    TabMove(Panel, isize),
    UsageShown(bool),
    /// Ctrl+Shift+B: the Side quest tab, or hide the sidebar if it's already showing it.
    ToggleBtw,
    /// `/btw <question>` from the input: show the tab and ask.
    AskFromInput(String),
    DragStart,
    DragTo(f32),
    DragEnd,
    DragReset,
    Input(String),
    Ask,
    /// × on a running question.
    Cancel(usize),
    ModelMenu,
    PickModel(Option<String>),
    PickEffort(Option<String>),
    /// By index into `Ctx::pins`.
    InsertPin(usize),
    CopyPin(usize),
    RemovePin(usize),
    OpenPin(usize),
    ReopenPin(usize),
    /// A pin row pressed (a drag may start: Effect::DragText) and released: on the same row,
    /// unless the app said `DragStarted` in between, that's a click (OpenPin).
    PinPress(usize),
    PinRelease(usize),
    /// The Assets panel.
    Assets(AssetMsg),
    /// From the app: the pointer moved far enough that the press is a drag, not a click.
    DragStarted,
    /// The pointer entered (true) or left pin or note `i`'s row.
    Hover(usize, bool),
    PinScope(Scope),
    PinSearch(String),
    /// By index into `Ctx::notes`.
    NewNote,
    OpenNote(usize),
    /// × asks first; Delete confirms.
    DeleteNote(usize),
    ConfirmDelete(usize),
    CancelDelete,
    NoteScope(Scope),
    NoteSearch(String),
    RemoveBtw(usize),
    UsageToggle,
    Refresh,
    /// The usage panel's auto-continue line: flip the shown workspace's switch (with no workspace,
    /// set the app's).
    AutoContinue(bool),
    /// From `subscription` while questions run: poll them.
    Wake,
}

/// What the app must do after an update.
#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    None,
    /// Replace the current workspace's side quest list, then save the store.
    Save {
        by_the_way: Vec<Value>,
    },
    /// Replace the app's assets, then save.
    SaveAssets(Vec<Value>),
    /// Replace the app's pins, then save.
    SavePins(Vec<Value>),
    /// Finished side questions: push each entry onto that workspace's `by_the_way`, then save.
    AddBtw(Vec<(u64, Value)>),
    /// Re-fetch usage (`get_usage`) and this tab's context (`get_context_usage`).
    RefreshUsage,
    /// Turn auto-continue after usage limits on or off for the whole app (no workspace shown).
    AutoContinue(bool),
    /// Flip the shown workspace's auto-continue switch (as its header and menu do).
    AutoContinueHere,
    /// Go to pin `i` of `Ctx::pins`: switch to its tab and, for a message, scroll to it and flash
    /// it (1.6 s). When it can't, the app says why with `Sidebar::pin_note`.
    OpenPin(usize),
    /// The note's button: reopen the pin's workspace, or open its conversation in a new tab.
    ReopenPin(usize),
    /// A press on an item that may become a drag: the text to drop (a pin's text). The app
    /// starts a drag past its threshold, says `Msg::DragStarted`, and pastes on a drop.
    DragText(String),
    /// The same for assets (one, or the ticked ones): dropped on the chat input they attach (an
    /// image as an image, a file as `@path`, a link as its address), on a terminal their paths.
    DragAssets(Vec<Asset>),
    /// Add these to the shown chat's input, as a drop there would.
    AddToChat(Vec<Asset>),
    /// "+" (New note): make one for the current tab and open it in the markdown panel.
    NewNote,
    /// Open note `i` of `Ctx::notes` in the markdown panel.
    OpenNote(usize),
    /// Forget note `i`, deleting throbac's copy (never a project file it was saved to).
    DeleteNote(usize),
    /// `open::run` it, or show Markdown / Peek in the app.
    Open(open::Action),
    /// An image asset clicked: the viewer and annotator (a file's path, or the image store's id),
    /// with its name.
    Annotate {
        path: Option<std::path::PathBuf>,
        image: Option<String>,
        name: String,
        tab: Option<u64>,
    },
    /// Put this text into the input (a terminal tab: paste it).
    Insert(String),
    /// Copy to the clipboard.
    Copy(String),
    Toast {
        title: String,
        body: String,
    },
    /// open / width / panel changed: save `prefs()`.
    Persist,
    /// Focus `BTW_INPUT_ID`.
    FocusInput,
    /// Focus `ASSET_NAME_ID`.
    FocusAssetName,
}

impl Sidebar {
    pub fn new(p: Prefs) -> Sidebar {
        Sidebar {
            open: p.open,
            width: p.width.clamp(MIN_WIDTH, MAX_WIDTH),
            panel: if p.layout.shown(p.panel) { p.panel } else { p.layout.visible().next().unwrap_or(Panel::Btw) },
            usage_open: true,
            layout: p.layout,
            customize: false,
            input: String::new(),
            model: Some(DEFAULT_MODEL.to_owned()),
            effort: Some(DEFAULT_EFFORT.to_owned()),
            model_menu: false,
            running: Vec::new(),
            drag: None,
            scope: Scope::Tab,
            search: String::new(),
            hover: None,
            note: None,
            notes_scope: Scope::Tab,
            notes_search: String::new(),
            note_hits: Vec::new(),
            deleting: None,
            assets_scope: Scope::Tab,
            assets_search: String::new(),
            saving: None,
            assets_tab: p.assets_tab,
            image_view: p.image_view,
            doc_view: p.doc_view,
            link_view: p.link_view,
            selecting: false,
            ticked: Vec::new(),
            ask_ticked: false,
            pressed: None,
            asset_pressed: None,
            back: None,
        }
    }

    /// The Assets panel's Docs list is on screen (its project files are kept fresh then).
    pub fn showing_docs(&self) -> bool {
        self.open && self.panel == Panel::Assets && self.assets_tab == AssetTab::Docs
    }

    /// Opens the Steps tab (a toggle was clicked), remembering where the sidebar was.
    pub fn show_steps(&mut self) {
        if !(self.open && self.panel == Panel::Steps) {
            self.back = Some((self.open, self.panel));
        }
        self.open = true;
        self.panel = Panel::Steps;
        self.model_menu = false;
    }

    /// The shown turn's toggle was clicked again: back to where the sidebar was (closed, if
    /// it was showing Steps already).
    pub fn hide_steps(&mut self) {
        let (open, panel) = self.back.take().unwrap_or((false, Panel::Btw));
        (self.open, self.panel) = (open, panel);
    }

    /// About how tall the Usage block at the bottom is (the welcome tour points at it).
    pub fn usage_height(&self) -> f32 {
        if !self.layout.usage {
            0.0
        } else if self.usage_open {
            192.0
        } else {
            34.0
        }
    }

    /// The Assets panel's open list.
    pub fn list(&self) -> AssetTab {
        self.assets_tab
    }

    /// Opens the Assets panel's `t` list (a file dropped there goes to its own list).
    pub fn show_list(&mut self, t: AssetTab) {
        if self.assets_tab != t {
            self.assets_tab = t;
            (self.deleting, self.saving, self.hover, self.ask_ticked) = (None, None, None, false);
            self.ticked.clear();
        }
    }

    /// Shows (or clears) why a pin couldn't be gone to.
    pub fn pin_note(&mut self, note: Option<PinNote>) {
        self.note = note;
    }

    /// Item text columns: the width less the body's padding (14 + 12).
    fn text_cols(&self) -> usize {
        ((self.width - 26.0) / ITEM_ADVANCE).floor() as usize
    }

    /// What to save. Steps isn't: its turn is gone after a restart, so where the sidebar was
    /// before it is saved instead.
    pub fn prefs(&self) -> Prefs {
        let (open, panel) = match (self.panel, self.back) {
            (Panel::Steps, Some(back)) => back,
            (Panel::Steps, None) => (self.open, Panel::Btw),
            _ => (self.open, self.panel),
        };
        Prefs {
            open,
            width: self.width,
            panel,
            layout: self.layout,
            assets_tab: self.assets_tab,
            image_view: self.image_view,
            doc_view: self.doc_view,
            link_view: self.link_view,
        }
    }

    /// Questions still running (in any workspace).
    #[cfg(test)]
    pub fn running(&self) -> usize {
        self.running.len()
    }

    pub fn update(&mut self, msg: Msg, ctx: &Ctx) -> Effect {
        match msg {
            Msg::Toggle => {
                self.open = !self.open;
                Effect::Persist
            }
            Msg::Show(p) => {
                // Steps remembers where it was opened from; another tab forgets that.
                self.back = match p {
                    Panel::Steps if !(self.open && self.panel == Panel::Steps) => Some((self.open, self.panel)),
                    Panel::Steps => self.back,
                    _ => None,
                };
                self.open = true;
                self.panel = p;
                self.model_menu = false;
                (self.hover, self.deleting, self.saving, self.ask_ticked) = (None, None, None, false);
                if p == Panel::Btw { Effect::FocusInput } else { Effect::Persist }
            }
            Msg::Customize => {
                self.customize = !self.customize;
                Effect::None
            }
            Msg::TabShown(p, on) => {
                self.layout.set_shown(p, on);
                if !self.layout.shown(self.panel) {
                    self.panel = self.layout.visible().next().unwrap_or(Panel::Btw);
                }
                Effect::Persist
            }
            Msg::TabMove(p, d) => {
                self.layout.moved(p, d);
                Effect::Persist
            }
            Msg::UsageShown(on) => {
                self.layout.usage = on;
                Effect::Persist
            }
            Msg::ToggleBtw if self.open && self.panel == Panel::Btw => {
                self.open = false;
                Effect::Persist
            }
            Msg::ToggleBtw => self.update(Msg::Show(Panel::Btw), ctx),
            Msg::AskFromInput(q) => {
                self.open = true;
                self.panel = Panel::Btw;
                if q.trim().is_empty() {
                    return Effect::FocusInput;
                }
                self.ask(q.trim().to_owned(), ctx)
            }
            Msg::DragStart => {
                self.drag = Some(None);
                Effect::None
            }
            Msg::DragTo(x) => {
                match self.drag {
                    Some(None) => self.drag = Some(Some((x, self.width))),
                    // The edge is on the left: moving left widens.
                    Some(Some((x0, w0))) => self.width = (w0 + x0 - x).clamp(MIN_WIDTH, MAX_WIDTH),
                    None => {}
                }
                Effect::None
            }
            Msg::DragEnd => {
                if self.drag.take().is_some() {
                    Effect::Persist
                } else {
                    Effect::None
                }
            }
            Msg::DragReset => {
                self.width = WIDTH;
                Effect::Persist
            }
            Msg::Input(s) => {
                self.input = s;
                Effect::None
            }
            Msg::Ask => {
                let q = self.input.trim().to_owned();
                if q.is_empty() {
                    return Effect::None;
                }
                let e = self.ask(q, ctx);
                if !matches!(e, Effect::Toast { .. }) {
                    self.input.clear();
                }
                e
            }
            Msg::Cancel(i) => {
                if i < self.running.len() {
                    let mut r = self.running.remove(i);
                    r.btw.cancel();
                }
                Effect::None
            }
            Msg::ModelMenu => {
                self.model_menu = !self.model_menu;
                Effect::None
            }
            Msg::PickModel(m) => {
                self.model = m;
                self.model_menu = false;
                Effect::None
            }
            Msg::PickEffort(e) => {
                self.effort = e;
                self.model_menu = false;
                Effect::None
            }
            Msg::InsertPin(i) => Pin::from_value(ctx.pins.get(i).unwrap_or(&Value::Null)).map_or(Effect::None, |p| Effect::Insert(p.text)),
            Msg::CopyPin(i) => Pin::from_value(ctx.pins.get(i).unwrap_or(&Value::Null)).map_or(Effect::None, |p| Effect::Copy(p.text)),
            // Hover is by index: a list that changes forgets it.
            Msg::RemovePin(i) => {
                (self.note, self.hover) = (None, None);
                let mut pins = ctx.pins.to_vec();
                if remove(&mut pins, i) { Effect::SavePins(pins) } else { Effect::None }
            }
            Msg::OpenPin(i) => {
                self.note = None;
                Effect::OpenPin(i)
            }
            Msg::PinPress(i) => {
                self.pressed = Some(i);
                ctx.pins.get(i).and_then(Pin::from_value).map_or(Effect::None, |p| Effect::DragText(p.text))
            }
            Msg::PinRelease(i) if self.pressed.take() == Some(i) => self.update(Msg::OpenPin(i), ctx),
            Msg::PinRelease(_) => Effect::None,
            Msg::Assets(m) => self.asset_update(m, ctx),
            Msg::DragStarted => {
                self.pressed = None;
                self.asset_pressed = None;
                Effect::None
            }
            Msg::ReopenPin(i) => {
                self.note = None;
                Effect::ReopenPin(i)
            }
            Msg::Hover(i, on) => {
                if on {
                    self.hover = Some(i);
                } else if self.hover == Some(i) {
                    self.hover = None;
                }
                Effect::None
            }
            Msg::PinScope(sc) => {
                self.scope = sc;
                self.note = None;
                Effect::None
            }
            Msg::PinSearch(q) => {
                self.search = q;
                Effect::None
            }
            Msg::NewNote => Effect::NewNote,
            Msg::OpenNote(i) => {
                self.deleting = None;
                Effect::OpenNote(i)
            }
            Msg::DeleteNote(i) => {
                self.deleting = Some(i);
                Effect::None
            }
            Msg::ConfirmDelete(i) => {
                (self.deleting, self.hover) = (None, None);
                Effect::DeleteNote(i)
            }
            Msg::CancelDelete => {
                self.deleting = None;
                Effect::None
            }
            Msg::NoteScope(sc) => {
                self.notes_scope = sc;
                Effect::None
            }
            Msg::NoteSearch(q) => {
                let needle = q.trim().to_lowercase();
                // The texts are read here, once per change of the search, never while drawing.
                self.note_hits = if needle.is_empty() {
                    Vec::new()
                } else {
                    ctx.notes
                        .iter()
                        .filter_map(Note::from_value)
                        .filter(|n| std::fs::read_to_string(n.file(ctx.notes_dir)).is_ok_and(|t| t.to_lowercase().contains(&needle)))
                        .map(|n| n.id)
                        .collect()
                };
                self.notes_search = q;
                Effect::None
            }
            Msg::RemoveBtw(i) => {
                let mut l = ctx.by_the_way.to_vec();
                if remove(&mut l, i) { Effect::Save { by_the_way: l } } else { Effect::None }
            }
            Msg::UsageToggle => {
                self.usage_open = !self.usage_open;
                Effect::None
            }
            Msg::Refresh => Effect::RefreshUsage,
            Msg::AutoContinue(on) if ctx.auto_continue_here.is_none() => Effect::AutoContinue(on),
            Msg::AutoContinue(_) => Effect::AutoContinueHere,
            Msg::Wake => self.wake(),
        }
    }

    /// A PNG, JPEG or WebP file by its name (what the viewer can open).
    fn image_file(p: &Path) -> bool {
        p.extension().and_then(|e| e.to_str()).is_some_and(|e| ["png", "jpg", "jpeg", "webp"].contains(&e.to_ascii_lowercase().as_str()))
    }

    /// Starts a side question on a fork of the current Claude tab.
    fn ask(&mut self, question: String, ctx: &Ctx) -> Effect {
        let Some((tab, sid)) = ctx.tab.and_then(|t| Some((t, t.session_id?))) else {
            return Effect::Toast {
                title: "Side quests need a Claude tab".into(),
                body: "Switch to a Claude tab in this workspace and ask again.".into(),
            };
        };
        let model = self.model.clone().or_else(|| tab.model.map(str::to_owned));
        let ask = btw::Ask {
            session_id: sid.to_owned(),
            cwd: tab.cwd.to_path_buf(),
            model: model.clone(),
            effort: self.effort.clone(),
            question: question.clone(),
            program: None,
        };
        match btw::ask(&ask, || {}) {
            Ok(b) => {
                let name = model.as_deref().map(|m| Self::model_title(Some(m), ctx)).unwrap_or_default();
                let entry = BtwEntry {
                    question,
                    model: match &self.effort {
                        Some(e) if !name.is_empty() => format!("{name} · {e}"),
                        _ => name,
                    },
                    tab: tab.title.to_owned(),
                    time: data::now(),
                    ..BtwEntry::default()
                };
                self.running.push(Running { workspace: ctx.workspace, entry, btw: b });
                Effect::None
            }
            Err(e) => Effect::Toast { title: "The side quest could not start".into(), body: format!("claude: {e}") },
        }
    }

    /// Polls running questions; finished ones go to their workspace's list.
    fn wake(&mut self) -> Effect {
        let mut done = Vec::new();
        let mut i = 0;
        while i < self.running.len() {
            let r = &mut self.running[i];
            r.btw.poll();
            match r.btw.state().clone() {
                btw::State::Running => i += 1,
                state => {
                    let mut r = self.running.remove(i);
                    if state == btw::State::Cancelled {
                        continue;
                    }
                    r.entry.answer = r.btw.answer();
                    if let btw::State::Failed(why) = state {
                        r.entry.extra.insert("error".into(), Value::String(why));
                    }
                    done.push((r.workspace, r.entry.to_value()));
                }
            }
        }
        if done.is_empty() { Effect::None } else { Effect::AddBtw(done) }
    }

    /// Ticks while questions run (Msg::Wake) and follows the pointer while the edge is dragged.
    pub fn subscription(&self) -> Subscription<Msg> {
        let drag = if self.drag.is_some() {
            iced::event::listen_with(|event, _, _| match event {
                Event::Mouse(mouse::Event::CursorMoved { position }) => Some(Msg::DragTo(position.x)),
                Event::Mouse(mouse::Event::ButtonReleased(_)) => Some(Msg::DragEnd),
                _ => None,
            })
        } else {
            Subscription::none()
        };
        let tick = if self.running.is_empty() { Subscription::none() } else { Subscription::run(ticks) };
        Subscription::batch([drag, tick])
    }

    /// The handle and the sidebar; nothing when it's hidden. Nothing in `ctx` is borrowed by the
    /// result, so the app can build `ctx` from temporaries. `wrap` turns the sidebar's messages
    /// into the app's; `steps` is the Steps tab's body (None: no turn picked in this tab).
    pub fn view<'a, M: 'a>(&'a self, ctx: &Ctx<'_>, wrap: fn(Msg) -> M, steps: Option<Element<'a, M>>) -> Element<'a, M> {
        if !self.open {
            return Space::new().width(0).height(0).into();
        }
        let handle: Element<'a, Msg> = mouse_area(container(Space::new()).width(HANDLE_W).height(Length::Fill).style(|_| fill(p().panel)))
            .on_press(Msg::DragStart)
            .on_double_click(Msg::DragReset)
            .interaction(mouse::Interaction::ResizingHorizontally)
            .into();
        let body: Element<'a, M> = match self.panel {
            Panel::Btw => self.btw_view(ctx).map(wrap),
            Panel::Pins => self.pins_view(ctx, self.text_cols()).map(wrap),
            Panel::Notes => self.notes_view(ctx).map(wrap),
            Panel::Assets => self.assets_view(ctx).map(wrap),
            Panel::Mcp => self.mcp_view(ctx).map(wrap),
            Panel::Steps => {
                steps.unwrap_or_else(|| panel_body(side(empty("Click a ▸ steps line in the chat to see what Claude did there."))).map(wrap))
            }
        };
        let mut side = column![self.tabs(ctx).map(wrap), hline(p().border).map(wrap)];
        if self.customize {
            side = side.push(self.customize_view().map(wrap)).push(hline(p().border).map(wrap));
        }
        side = side.push(container(body).height(Length::Fill));
        if self.layout.usage {
            side = side.push(hline(p().border).map(wrap)).push(self.usage_view(ctx).map(wrap));
        }
        let side = side.width(self.width).height(Length::Fill);
        row![handle.map(wrap), vline(p().border).map(wrap), container(side).height(Length::Fill).style(|_| fill(p().panel))].into()
    }

    /// The tab row: 32 high, odd / even shades, the active tab black with a white top line.
    fn tabs<'a>(&'a self, ctx: &Ctx<'_>) -> Element<'a, Msg> {
        let count = |p: Panel| match p {
            Panel::Btw => ctx.by_the_way.len() + self.running.iter().filter(|r| r.workspace == ctx.workspace).count(),
            Panel::Pins => self.pins(ctx).len(),
            Panel::Notes => self.notes(ctx).len(),
            Panel::Assets => self.assets(ctx).len(),
            // Only the servers that need a look (not connected).
            Panel::Mcp => ctx.tab.and_then(|t| t.mcp).map_or(0, |l| l.iter().filter(|m| m.status != "connected").count()),
            Panel::Steps => 0,
        };
        // The user's tabs in their order (one they hid still shows while it's open, as from a
        // shortcut), then Steps only while it is in use: the row is full at the default width.
        let mut shown: Vec<Panel> = self.layout.tabs.iter().filter(|t| t.1 || t.0 == self.panel).map(|t| t.0).collect();
        if ctx.steps || self.panel == Panel::Steps {
            shown.push(Panel::Steps);
        }
        let shown = shown.into_iter();
        let tabs = shown.enumerate().map(|(i, panel)| {
            let cur = panel == self.panel;
            let n = count(panel);
            let bold = Font { weight: if cur { Weight::Bold } else { Weight::Semibold }, ..UI_FONT };
            let mut inner = row![
                label(panel.label()).size(11.5).font(bold).color(if cur { p().strong } else { p().muted }).wrapping(text::Wrapping::None)
            ]
            .spacing(5)
            .align_y(Alignment::Center);
            if n > 0 {
                inner = inner.push(label(n.to_string()).size(10).font(Font { weight: Weight::Semibold, ..FONT }).color(if cur {
                    p().muted
                } else {
                    p().dim
                }));
            }
            let bg = if cur {
                p().bg
            } else if i % 2 == 0 {
                p().tab_odd
            } else {
                p().tab_even
            };
            // throbac's side edges; the Claude themes round the top corners instead (an edge
            // there would poke past the curve).
            let bars = shape().bars;
            let edge = move || {
                container(Space::new())
                    .width(1)
                    .height(Length::Fill)
                    .style(move |_| if bars { fill(if cur { p().tab_edge } else { bg }) } else { container::Style::default() })
            };
            let sides =
                row![edge(), container(inner).padding([0, 5]).height(Length::Fill).align_y(Alignment::Center), edge()].height(Length::Fill);
            // The 2px top line spans the tab: a layer over the face, sized by it.
            let top = container(Space::new()).width(Length::Fill).height(2).style(move |_| fill(if cur { p().mark } else { bg }));
            let top = container(top).padding([0.0, shape().control]);
            let face = iced::widget::stack![sides, top];
            let tab = button(face).padding(0).height(Length::Fill).on_press(Msg::Show(panel)).style(move |_, _| button::Style {
                border: Border { radius: iced::border::top(shape().control), ..Border::default() },
                ..bare(bg)
            });
            row![tab, container(Space::new()).width(1).height(Length::Fill).style(|_| fill(p().tab_gap))].into()
        });
        let collapse = button(label("›").size(13).color(p().muted))
            .padding([0, 8])
            .height(Length::Fill)
            .on_press(Msg::Toggle)
            .style(|_, s| flat(p().panel, s));
        let dots = button(label("⋯").size(13).color(if self.customize { p().strong } else { p().muted }))
            .padding([0, 4])
            .height(Length::Fill)
            .on_press(Msg::Customize)
            .style(|_, s| flat(p().panel, s));
        // The tabs clip at the edge; ⋯ and › always show.
        row![
            container(row(tabs)).width(Length::Fill).height(Length::Fill).clip(true),
            tip(dots, "Choose and order the sidebar's tabs"),
            collapse
        ]
        .height(32)
        .into()
    }

    /// The "⋯" menu: each tab with ✔ when shown (a click flips it) and ← → to move it, then
    /// Usage; under the tab row, over nothing.
    fn customize_view<'a>(&'a self) -> Element<'a, Msg> {
        let arrow = |s: &'a str, on: Option<Msg>| {
            button(label(s).size(12).color(if on.is_some() { p().text } else { p().dim }))
                .padding([1, 6])
                .on_press_maybe(on)
                .style(|_, st| flat(p().panel, st))
        };
        let tick = |on: bool, name: &'a str, msg: Msg| {
            let mark = label(if on { "✔" } else { "" }).size(11).color(p().strong).width(14);
            button(row![mark, label(name).size(12).color(if on { p().strong } else { p().muted })].spacing(6).align_y(Alignment::Center))
                .padding([3, 4])
                .width(Length::Fill)
                .on_press(msg)
                .style(|_, st| flat(p().panel, st))
        };
        let n = self.layout.tabs.len();
        let rows = self.layout.tabs.iter().enumerate().map(|(i, &(panel, on))| {
            let lone = on && self.layout.visible().count() == 1;
            let flip = (!lone).then_some(Msg::TabShown(panel, !on));
            let t = match flip {
                Some(m) => tick(on, panel.label(), m).into(),
                None => Element::from(tip(tick(on, panel.label(), Msg::Show(panel)), "One tab always shows")),
            };
            row![t, arrow("←", (i > 0).then_some(Msg::TabMove(panel, -1))), arrow("→", (i + 1 < n).then_some(Msg::TabMove(panel, 1)))]
                .spacing(2)
                .align_y(Alignment::Center)
                .into()
        });
        let title = label("SIDEBAR TABS").size(10).font(Font { weight: Weight::Bold, ..UI_FONT }).color(p().muted);
        let usage = tick(self.layout.usage, "Usage (under the tabs)", Msg::UsageShown(!self.layout.usage));
        container(column![title, column(rows).spacing(0), hline(p().hair), usage].spacing(4))
            .padding(Padding { top: 8.0, right: 12.0, bottom: 8.0, left: 10.0 })
            .into()
    }

    /// The model menu's choices: the tab's own, then Claude's models (from any chat tab), or,
    /// before any tab has said, the three families by alias.
    fn model_choices(ctx: &Ctx<'_>) -> Vec<(Option<String>, String)> {
        let mut out = vec![(None, "This tab's model".to_owned())];
        if ctx.models.is_empty() {
            out.extend([("haiku", "Haiku"), ("sonnet", "Sonnet"), ("opus", "Opus")].map(|(id, n)| (Some(id.to_owned()), n.to_owned())));
        } else {
            out.extend(ctx.models.iter().map(|(id, n)| (Some(id.clone()), n.clone())));
        }
        out
    }

    /// `id` as the menu names it: a listed model's name; an alias ("haiku") the listed model of
    /// that family, else the family.
    fn model_title(id: Option<&str>, ctx: &Ctx<'_>) -> String {
        let Some(id) = id else { return "This tab's model".to_owned() };
        ctx.models
            .iter()
            .find(|(i, _)| i == id || (!id.contains('-') && i.contains(id)))
            .map_or_else(|| statusline::model_name(id), |(_, n)| n.clone())
    }

    /// The model line (Model: Haiku 5.5 · high ▾, its menu), the questions and answers, and the
    /// question box at the bottom.
    fn btw_view<'a>(&'a self, ctx: &Ctx<'_>) -> Element<'a, Msg> {
        let id = self.model.as_deref();
        let mut picked =
            row![label(Self::model_title(id, ctx)).size(11.5).font(FONT).color(id.map_or(p().text, |i| color(statusline::model_color(i))))]
                .spacing(5)
                .align_y(Alignment::Center);
        if let Some(e) = &self.effort {
            picked = picked
                .push(label("·").size(11.5).color(p().dim))
                .push(label(e.clone()).size(11.5).font(FONT).color(color(statusline::effort_color(e))));
        }
        picked = picked.push(label("▾").size(11).color(p().muted));
        let picker = button(picked).padding([3, 8]).on_press(Msg::ModelMenu).style(|_, st| button::Style {
            background: Some(Background::Color(if st == button::Status::Hovered { p().hover } else { p().element })),
            border: Border { color: p().border_hi, width: 1.0, radius: shape().control.into() },
            ..Default::default()
        });
        let header = row![
            label("Model").size(11.5).font(Font { weight: Weight::Semibold, ..UI_FONT }).color(p().muted),
            picker,
            Space::new().width(Length::Fill)
        ]
        .spacing(8)
        .align_y(Alignment::Center);
        let mut top = column![container(header).padding(Padding { top: 8.0, right: 12.0, bottom: 6.0, left: 14.0 })];
        if self.model_menu {
            let items = Self::model_choices(ctx).into_iter().map(|(choice, name)| {
                let on = choice.as_deref() == id
                    || (choice.is_some() && Self::model_title(choice.as_deref(), ctx) == Self::model_title(id, ctx));
                let c = choice.as_deref().map_or(p().text, |i| color(statusline::model_color(i)));
                let mark = if on { "● " } else { "  " };
                button(label(format!("{mark}{name}")).size(12).color(c))
                    .width(Length::Fill)
                    .padding([4.0, 10.0 - shape().inset])
                    .on_press(Msg::PickModel(choice))
                    .style(|_, s| pill_hover(flat(p().element, s), s))
                    .into()
            });
            let efforts = ["low", "medium", "high", "xhigh", "max"].map(|e| {
                let on = self.effort.as_deref() == Some(e);
                button(label(e).size(11).font(FONT).color(if on { p().strong } else { color(statusline::effort_color(e)) }))
                    .padding([2, 6])
                    .on_press(Msg::PickEffort(Some(e.to_owned())))
                    .style(move |_, st| button::Style {
                        background: (on || st == button::Status::Hovered).then_some(Background::Color(p().hover)),
                        border: Border { radius: shape().control.into(), ..Border::default() },
                        ..Default::default()
                    })
                    .into()
            });
            let effort_row = row![label("Effort").size(11).color(p().dim)].spacing(2).align_y(Alignment::Center).extend(efforts);
            let menu = container(column![
                column(items),
                container(hline(p().border)).padding([4, 0]),
                container(effort_row).padding([2.0, 10.0 - shape().inset])
            ])
            .style(|_| bordered(p().element, p().border_hi, shape().surface))
            .padding([4.0, shape().inset]);
            top = top.push(container(menu).padding(Padding { top: 0.0, right: 12.0, bottom: 4.0, left: 14.0 }));
        }

        let mut list = column![].spacing(14);
        let entries: Vec<(usize, BtwEntry)> =
            ctx.by_the_way.iter().enumerate().filter_map(|(i, v)| Some((i, BtwEntry::from_value(v)?))).collect();
        for (i, e) in &entries {
            list = list.push(btw_entry(e, Some(*i), None, ctx.scale, ctx.clock));
        }
        for (i, r) in self.running.iter().enumerate().filter(|(_, r)| r.workspace == ctx.workspace) {
            list = list.push(btw_entry(&r.entry, None, Some((i, r.btw.conv.items.as_slice())), ctx.scale, ctx.clock));
        }
        let body: Element<'a, Msg> = if entries.is_empty() && !self.running.iter().any(|r| r.workspace == ctx.workspace) {
            empty("Ask about this chat on the side. Answers stay here, out of the conversation.")
        } else {
            list.into()
        };
        let list = scrollable(container(body).padding(Padding { top: 4.0, right: 12.0, bottom: 4.0, left: 14.0 }).width(Length::Fill))
            .anchor_bottom()
            .height(Length::Fill);

        // The question box stands out as the chat's does: the input colour, a bright edge, the
        // accent when focused, on a raised strip.
        let input = text_input("Ask a side question…", &self.input)
            .id(BTW_INPUT_ID)
            .on_input(Msg::Input)
            .on_submit(Msg::Ask)
            .size(12.5)
            .font(FONT)
            .padding([8, 10])
            .style(|theme, status| {
                let focused = matches!(status, text_input::Status::Focused { .. });
                text_input::Style {
                    border: Border {
                        color: if focused { p().mark } else { p().input_edge },
                        width: if focused { 2.0 } else { 1.0 },
                        radius: shape().input.into(),
                    },
                    background: Background::Color(p().input),
                    value: p().strong,
                    placeholder: p().placeholder,
                    selection: p().selection[0],
                    ..text_input::default(theme, status)
                }
            });
        let ask = button(label("Ask").size(12).font(Font { weight: Weight::Bold, ..UI_FONT })).padding([7, 12]).on_press(Msg::Ask).style(
            |_, st| button::Style {
                background: Some(Background::Color(if st == button::Status::Hovered { Color { a: 0.85, ..p().mark } } else { p().mark })),
                text_color: p().bg,
                border: Border { radius: shape().input.into(), ..Border::default() },
                ..Default::default()
            },
        );
        let dock = container(row![input, ask].spacing(6).align_y(Alignment::Center))
            .padding(Padding { top: 8.0, right: 10.0, bottom: 10.0, left: 12.0 })
            .style(|_| fill(p().element));
        column![top, list, hline(p().border), dock].height(Length::Fill).into()
    }

    /// The pins the switch and search let through, newest first, with their indices in
    /// `Ctx::pins` (unreadable entries are never shown, and stay where they are).
    fn pins(&self, ctx: &Ctx<'_>) -> Vec<(usize, Pin)> {
        let q = self.search.trim().to_lowercase();
        let mut out: Vec<(usize, Pin)> = ctx
            .pins
            .iter()
            .enumerate()
            .filter_map(|(i, v)| Some((i, Pin::from_value(v)?)))
            .filter(|(_, p)| p.origin.shown(self.scope, ctx.here) && p.matches(&q))
            .collect();
        out.reverse();
        out
    }

    /// Search, the This tab · Workspace · All switch, then the pins. Hover one: Insert, Copy,
    /// Unpin; click it to go to it.
    fn pins_view<'a>(&'a self, ctx: &Ctx<'_>, cols: usize) -> Element<'a, Msg> {
        let head = filter_head("pins", &self.search, Msg::PinSearch, self.scope, Msg::PinScope, None);
        let rows: Vec<Element<'a, Msg>> = self
            .pins(ctx)
            .into_iter()
            .map(|(i, pin)| {
                let meta = [pin.tab.as_str(), &hhmm(pin.time as i64, ctx.clock)]
                    .into_iter()
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join(" · ");
                // Press and release: a click goes to it; a press that moves on drags its text.
                let face = mouse_area(
                    container(
                        column![item_text(clamp2(&pin.text, cols)), container(item_meta(meta)).height(18).align_y(Alignment::Center)]
                            .spacing(2),
                    )
                    .padding([6, 0])
                    .width(Length::Fill),
                )
                .on_press(Msg::PinPress(i))
                .on_release(Msg::PinRelease(i))
                .interaction(iced::mouse::Interaction::Pointer);
                let mut layers = iced::widget::Stack::new().push(face);
                if self.hover == Some(i) {
                    let actions =
                        row![bar_button("Insert", Msg::InsertPin(i)), bar_button("Copy", Msg::CopyPin(i)), bar_x(Msg::RemovePin(i))]
                            .spacing(2);
                    // Over the meta line's right end.
                    let bar = container(container(actions).style(|_| fill(bar_bg())))
                        .align_right(Length::Fill)
                        .align_bottom(Length::Fill)
                        .padding(Padding { bottom: 6.0, ..Padding::ZERO });
                    layers = layers.push(bar);
                }
                let mut col =
                    column![pill(mouse_area(layers).on_enter(Msg::Hover(i, true)).on_exit(Msg::Hover(i, false)), self.hover == Some(i))];
                if let Some(n) = self.note.as_ref().filter(|n| n.pin == i) {
                    let mut why =
                        row![label(n.text.clone()).size(11.5).color(p().dim).width(Length::Fill)].spacing(6).align_y(Alignment::Center);
                    if let Some(r) = &n.reopen {
                        why = why.push(small_button(r, Msg::ReopenPin(i)));
                    }
                    col = col.push(side(container(why).padding(Padding { bottom: 6.0, ..Padding::ZERO })));
                }
                col.push(side(hline(p().hair))).into()
            })
            .collect();
        let none = if !self.search.trim().is_empty() {
            "No pins match."
        } else {
            match self.scope {
                Scope::Tab => "Nothing pinned in this tab. Hover a message and click Pin, or select text, right-click, Pin selection.",
                Scope::Workspace => "Nothing pinned in this workspace.",
                Scope::All => "Nothing pinned yet.",
            }
        };
        column![head, panel_body(list_or(rows, none))].height(Length::Fill).into()
    }

    /// The notes the switch and search let through, newest first, with their indices in
    /// `Ctx::notes`. Search: the title, the tab, and the text (`note_hits`).
    fn notes(&self, ctx: &Ctx<'_>) -> Vec<(usize, Note)> {
        let q = self.notes_search.trim().to_lowercase();
        let hit = |n: &Note| {
            q.is_empty() || n.title.to_lowercase().contains(&q) || n.tab.to_lowercase().contains(&q) || self.note_hits.contains(&n.id)
        };
        let mut out: Vec<(usize, Note)> = ctx
            .notes
            .iter()
            .enumerate()
            .filter_map(|(i, v)| Some((i, Note::from_value(v)?)))
            .filter(|(_, n)| n.origin.shown(self.notes_scope, ctx.here) && hit(n))
            .collect();
        out.reverse();
        out
    }

    /// "+" (a new note, left of the search), search and the switch, then the
    /// notes: title, tab · time. Click opens one in the markdown panel; hover: × (asks first).
    fn notes_view<'a>(&'a self, ctx: &Ctx<'_>) -> Element<'a, Msg> {
        let new = button(container(label("+").size(16).font(Font { weight: Weight::Semibold, ..UI_FONT })).center(Length::Fill))
            .padding(0)
            .width(28)
            .height(28)
            .on_press(Msg::NewNote)
            .style(|_, st| button::Style {
                border: Border { color: p().border_hi, width: 1.0, radius: shape().control.into() },
                ..flat(p().element, st)
            });
        let head = filter_head(
            "notes",
            &self.notes_search,
            Msg::NoteSearch,
            self.notes_scope,
            Msg::NoteScope,
            Some(tip(new, "New note (saves as you type)")),
        );
        let rows: Vec<Element<'a, Msg>> = self
            .notes(ctx)
            .into_iter()
            .map(|(i, n)| {
                let mut meta =
                    [n.tab.as_str(), &hhmm(n.time as i64, ctx.clock)].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
                if let Some(p) = &n.path {
                    meta =
                        format!("{meta} · {}", p.file_name().map_or_else(|| p.display().to_string(), |f| f.to_string_lossy().into_owned()));
                }
                let face = button(
                    column![item_text(n.name().to_owned()), container(item_meta(meta)).height(18).align_y(Alignment::Center)].spacing(2),
                )
                .padding([6, 0])
                .width(Length::Fill)
                .on_press(Msg::OpenNote(i))
                .style(|_, _| bare(if shape().bars { p().panel } else { Color::TRANSPARENT }));
                let mut layers = iced::widget::Stack::new().push(face);
                if self.hover == Some(i) && self.deleting != Some(i) {
                    let bar = container(container(bar_x(Msg::DeleteNote(i))).style(|_| fill(bar_bg())))
                        .align_right(Length::Fill)
                        .align_bottom(Length::Fill)
                        .padding(Padding { bottom: 6.0, ..Padding::ZERO });
                    layers = layers.push(bar);
                }
                let mut col = column![pill(
                    mouse_area(layers).on_enter(Msg::Hover(i, true)).on_exit(Msg::Hover(i, false)),
                    self.hover == Some(i) && self.deleting != Some(i)
                )];
                if self.deleting == Some(i) {
                    let what = if n.path.is_some() { "Remove it from the list? The project file stays." } else { "Delete this note?" };
                    let ask = row![
                        label(what).size(11.5).color(p().dim).width(Length::Fill),
                        small_button("Cancel", Msg::CancelDelete),
                        small_button("Delete", Msg::ConfirmDelete(i))
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center);
                    col = col.push(side(container(ask).padding(Padding { bottom: 6.0, ..Padding::ZERO })));
                }
                col.push(side(hline(p().hair))).into()
            })
            .collect();
        let none = if !self.notes_search.trim().is_empty() {
            "No notes match."
        } else {
            match self.notes_scope {
                Scope::Tab => "No notes in this tab. + (left of the search) writes one; it saves as you type.",
                Scope::Workspace => "No notes in this workspace.",
                Scope::All => "No notes yet.",
            }
        };
        column![head, panel_body(list_or(rows, none))].height(Length::Fill).into()
    }

    /// MCP: the shown Claude tab's servers as its session started with them: name, status (in
    /// colour only when it isn't connected) and how many tools Claude got from each.
    fn mcp_view<'a>(&'a self, ctx: &Ctx<'_>) -> Element<'a, Msg> {
        let tab = ctx.tab.filter(|t| t.session_id.is_some());
        let list = match (tab, tab.and_then(|t| t.mcp)) {
            (None, _) => return panel_body(side(empty("A Claude tab's MCP servers show here."))),
            (Some(t), None) if !t.chat => {
                return panel_body(side(empty(
                    "In the Native view, Claude's own /mcp shows this tab's servers. The Chat view lists them here.",
                )));
            }
            (Some(_), None) => return panel_body(side(empty("Shows once this tab's Claude has started: after your first message."))),
            (Some(_), Some([])) => {
                return panel_body(side(empty("No MCP servers in this session. Add one with claude mcp add, then restart the tab.")));
            }
            (Some(_), Some(list)) => list,
        };
        let rows: Vec<Element<'a, Msg>> = list
            .iter()
            .map(|m| {
                let colour = match m.status.as_str() {
                    "connected" => p().dim,
                    "failed" => p().err,
                    _ => p().warn,
                };
                let line = row![
                    container(item_text(m.name.clone())).width(Length::Fill),
                    label(m.status.clone()).size(10.5).font(Font { weight: Weight::Semibold, ..UI_FONT }).color(colour)
                ]
                .spacing(8)
                .align_y(Alignment::Center);
                // No count when none are listed: Claude Code can load a server's tools later.
                let mut col = column![line].spacing(2);
                if m.tools > 0 {
                    col = col.push(item_meta(if m.tools == 1 { "1 tool".to_owned() } else { format!("{} tools", m.tools) }));
                }
                column![side(col), side(hline(p().hair))].spacing(6).into()
            })
            .collect();
        let note = side(
            label("As the session started. /mcp in the Native view changes them; a restart of the tab shows the change.")
                .size(11)
                .color(p().dim),
        );
        panel_body(column![column(rows).spacing(6), note].spacing(10).into())
    }

    /// The Usage block: header, then rows (open) or one line (collapsed).
    fn usage_view<'a>(&'a self, ctx: &Ctx<'_>) -> Element<'a, Msg> {
        let lbl = Font { weight: Weight::Bold, ..UI_FONT };
        let toggle = button(label(format!("{} Usage", if self.usage_open { "▾" } else { "▸" })).size(11.5).font(lbl).color(p().strong))
            .padding([2, 0])
            .on_press(Msg::UsageToggle)
            .style(|_, s| flat(p().panel, s));
        let small = |s: String| label(s).size(11).font(Font { weight: Weight::Semibold, ..UI_FONT }).color(p().dim);
        let plan = ctx.usage.and_then(|u| u.plan.as_deref()).map(usage::plan_name).unwrap_or_default();
        let at = if ctx.usage_loading {
            "updating…".to_owned()
        } else {
            ctx.usage_at.map_or(String::new(), |t| format!("at {}", hhmm(t, ctx.clock)))
        };
        let refresh = button(label("↻").size(13).color(p().muted))
            .padding([0, 4])
            .on_press_maybe((!ctx.usage_loading).then_some(Msg::Refresh))
            .style(|_, s| flat(p().panel, s));
        let header = row![toggle, small(plan), Space::new().width(Length::Fill), small(at), refresh].spacing(8).align_y(Alignment::Center);
        let now = usage::now();
        let rows = usage::rows(ctx.usage.unwrap_or(&Usage::default()), ctx.context, now, usage::local_offset, ctx.clock);
        let mono = |s: String, size: f32, c: Color, bold: bool| {
            label(s).size(size).font(Font { weight: if bold { Weight::Semibold } else { Weight::Normal }, ..FONT }).color(c)
        };
        let body: Element<'a, Msg> = if self.usage_open {
            column(rows.into_iter().map(|r| {
                let c = color(r.color);
                let mut name = row![label(r.label).size(12).color(p().text)].spacing(5).align_y(Alignment::Center);
                if let Some(tag) = r.tag {
                    name = name.push(label(tag).size(10.5).color(p().dim));
                }
                let top =
                    row![name, Space::new().width(Length::Fill), mono(usage::percent(r.percent), 12.0, c, true)].align_y(Alignment::Center);
                let pct = r.percent.unwrap_or(0.0).clamp(0.0, 100.0);
                let filled = (pct * 10.0).round() as u16;
                let mut bar = row![].height(3);
                if filled > 0 {
                    bar = bar.push(container(Space::new()).width(Length::FillPortion(filled)).height(3).style(move |_| fill(c)));
                }
                if filled < 1000 {
                    bar = bar.push(container(Space::new()).width(Length::FillPortion(1000 - filled)).height(3).style(|_| fill(p().raised)));
                }
                let mut block = column![top, container(bar).padding([3, 0])].spacing(0);
                if !r.note.is_empty() {
                    block = block.push(mono(r.note, 11.0, p().dim, false));
                }
                block.into()
            }))
            .spacing(8)
            .into()
        } else {
            row(rows.into_iter().map(|r| {
                row![label(r.short).size(12).color(p().text), mono(usage::percent(r.percent), 12.0, color(r.color), true)].spacing(4).into()
            }))
            .spacing(12)
            .wrap()
            .into()
        };
        // Auto-continue: tabs the limit stops continue after it resets. What applies in the shown
        // workspace first (its own switch, else its profile, else Settings), then a dim note of
        // where that comes from; a click flips that workspace's switch, as its header does.
        let (on, line, note) = match ctx.auto_continue_here {
            Some((p, own)) => {
                let (line, note) = crate::profile::auto_continue_line(p, own, ctx.auto_continue);
                (crate::profile::auto_continue(p, own, ctx.auto_continue), line, note)
            }
            None => (ctx.auto_continue, format!("Auto-continue after reset: {}", if ctx.auto_continue { "on" } else { "off" }), None),
        };
        let mut words = row![label(line).size(11).font(UI_FONT)].spacing(6).align_y(Alignment::Center);
        if let Some(note) = note {
            words = words.push(label(note).size(10.5).font(UI_FONT).color(p().dim));
        }
        let switch = button(words).padding([1, 0]).on_press(Msg::AutoContinue(!on)).style(move |_, s| button::Style {
            text_color: if matches!(s, button::Status::Hovered) {
                p().strong
            } else if on {
                p().text
            } else {
                p().dim
            },
            ..flat(p().panel, s)
        });
        container(column![header, body, switch].spacing(8))
            .padding(Padding { top: 8.0, right: 12.0, bottom: 10.0, left: 14.0 })
            .width(Length::Fill)
            .into()
    }
}

/// One question and its answer: `saved` is its index in the list (removable), `live` a running
/// question's index and its conversation so far.
fn btw_entry<'a>(e: &BtwEntry, saved: Option<usize>, live: Option<(usize, &[Item])>, scale: f32, clock: Clock) -> Element<'a, Msg> {
    let ui = |s: String, c: Color| label(s).size(10.5).font(Font { weight: Weight::Semibold, ..UI_FONT }).color(c);
    let question = Item::User { text: e.question.clone(), images: 0, uuid: None };
    let mut col = column![blocks(vec![question], scale)];
    if !e.tab.is_empty() {
        col = col.push(container(ui(format!("from: {}", e.tab), p().dim)).padding(Padding { top: 2.0, left: 10.0, ..Padding::ZERO }));
    }
    let answer: Vec<Item> = match live {
        Some((_, items)) => items.iter().filter(|i| matches!(i, Item::Assistant { text, .. } if !text.is_empty())).cloned().collect(),
        None if e.answer.is_empty() => Vec::new(),
        None => vec![Item::Assistant { text: e.answer.clone(), done: true }],
    };
    let error = e.extra.get("error").and_then(Value::as_str);
    let pad = Padding { top: 6.0, left: 16.0, ..Padding::ZERO };
    if !answer.is_empty() {
        col = col.push(container(blocks(answer, scale)).padding(Padding { top: 6.0, ..Padding::ZERO }));
    } else if live.is_some() {
        col = col.push(container(label("✻ reading the conversation…").size(12).font(FONT).color(p().dim)).padding(pad));
    }
    if let Some(why) = error {
        col = col.push(container(label(why.to_owned()).size(11.5).font(FONT).color(p().err)).padding(pad));
    }
    let mut meta = row![].spacing(0).align_y(Alignment::Center);
    let when = format!("{} · {}", if e.model.is_empty() { "This tab's model" } else { &e.model }, hhmm(e.time as i64, clock));
    meta = meta.push(ui(when, p().dim));
    if live.is_none() && error.is_none() {
        meta = meta.push(ui(" · ".into(), p().dim)).push(ui("not sent to the session".into(), p().ok));
    }
    meta = meta.push(Space::new().width(Length::Fill));
    match (live, saved) {
        (Some((i, _)), _) => meta = meta.push(x_button(Msg::Cancel(i), "Cancel")),
        (None, Some(i)) => meta = meta.push(x_button(Msg::RemoveBtw(i), "Remove")),
        _ => {}
    }
    col.push(container(meta).padding(Padding { top: 4.0, left: 16.0, ..Padding::ZERO })).into()
}

/// `p` with the home folder as `~`.
pub(crate) fn tilde(p: &Path) -> String {
    match termcode_core::platform::home() {
        Some(h) if !h.as_os_str().is_empty() => {
            p.strip_prefix(&h).map_or_else(|_| p.display().to_string(), |r| format!("~/{}", r.display()))
        }
        _ => p.display().to_string(),
    }
}

fn item_text<'a>(s: String) -> Element<'a, Msg> {
    label(s).size(11.5).font(FONT).color(p().text).into()
}

fn item_meta<'a>(s: String) -> Element<'a, Msg> {
    label(s).size(10.5).font(Font { weight: Weight::Semibold, ..UI_FONT }).color(p().dim).wrapping(text::Wrapping::None).into()
}

/// Mono 11.5's advance, for fitting item text to the width before layout.
const ITEM_ADVANCE: f32 = 6.9;

/// `s` within `max` chars, its start replaced by "…" (a path keeps its file name).
pub(crate) fn ellipsize_start(s: &str, max: usize) -> String {
    let n = s.chars().count();
    if n <= max || max == 0 {
        return s.to_owned();
    }
    format!("…{}", s.chars().skip(n + 1 - max).collect::<String>())
}

/// `s` cut to `max` chars, ending "…" when cut (at least "x…").
pub(crate) fn ellipsize_end(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_owned();
    }
    format!("{}…", s.chars().take(max.max(2) - 1).collect::<String>())
}

/// The first two visual lines at `cols` chars per line, the second ending "…" if more follows
/// (clamped to 2 lines).
fn clamp2(s: &str, cols: usize) -> String {
    let cols = cols.max(8);
    let mut lines: Vec<String> = Vec::new();
    for line in s.lines().filter(|l| !l.trim().is_empty()) {
        let chars: Vec<char> = line.trim_end().chars().collect();
        lines.extend(chars.chunks(cols).map(|c| c.iter().collect::<String>()));
    }
    if lines.len() > 2 {
        let mut second: String = lines[1].chars().take(cols - 1).collect();
        second.push('…');
        lines.truncate(1);
        lines.push(second);
    }
    lines.join("\n")
}

fn list_or<'a>(rows: Vec<Element<'a, Msg>>, empty_text: &'a str) -> Element<'a, Msg> {
    if rows.is_empty() { side(empty(empty_text)) } else { column(rows).into() }
}

fn empty<'a>(s: &'a str) -> Element<'a, Msg> {
    container(label(s).size(12).color(p().dim)).padding([2, 0]).into()
}

/// Pins, Notes, Assets: scrolling, pad 8 12 10 14. The Claude themes take `shape().inset` off
/// the sides for the rows' hover pills, and every child gives it back (`side`, `pill`).
fn panel_body(content: Element<'_, Msg>) -> Element<'_, Msg> {
    let k = shape().inset;
    scrollable(container(content).padding(Padding { top: 8.0, right: 12.0 - k, bottom: 10.0, left: 14.0 - k }).width(Length::Fill))
        .height(Length::Fill)
        .into()
}

/// A Pins / Notes / Assets child that isn't a row: padded back in line with the rows' text.
fn side<'a>(e: impl Into<Element<'a, Msg>>) -> Element<'a, Msg> {
    container(e).padding([0.0, shape().inset]).into()
}

/// A Pins / Notes / Assets row: a rounded hover fill in the Claude themes, reaching `side`'s
/// padding past the text (the throbac theme: no fill).
fn pill<'a>(e: impl Into<Element<'a, Msg>>, hovered: bool) -> Element<'a, Msg> {
    container(e)
        .padding([0.0, shape().inset])
        .style(move |_| if hovered && !shape().bars { rounded(p().hover, shape().row) } else { container::Style::default() })
        .into()
}

/// What a hovered row's action bar sits on: the panel, or the row's pill in the Claude themes.
fn bar_bg() -> Color {
    if shape().bars { p().panel } else { p().hover }
}

/// `small_button` on a hovered row's action bar.
fn bar_button<'a>(s: &'a str, on: Msg) -> Element<'a, Msg> {
    button(label(s).size(10.5).font(Font { weight: Weight::Semibold, ..UI_FONT }))
        .padding([0, 5])
        .on_press(on)
        .style(|_, s| flat(bar_bg(), s))
        .into()
}

/// `x_button` on a hovered row's action bar.
fn bar_x<'a>(on: Msg) -> Element<'a, Msg> {
    button(label("×").size(13)).padding([0, 5]).on_press(on).style(|_, s| flat(bar_bg(), s)).into()
}

fn small_button<'a>(s: &'a str, on: Msg) -> Element<'a, Msg> {
    button(label(s).size(10.5).font(Font { weight: Weight::Semibold, ..UI_FONT }))
        .padding([0, 5])
        .on_press(on)
        .style(|_, s| flat(p().panel, s))
        .into()
}

/// × (UI 13, muted, white on hover).
fn x_button<'a>(on: Msg, _what: &str) -> Element<'a, Msg> {
    button(label("×").size(13)).padding([0, 5]).on_press(on).style(|_, s| flat(p().panel, s)).into()
}

/// The asset's file: its path, or where the image store keeps it.
pub fn asset_file(s: &Source) -> Option<std::path::PathBuf> {
    match s {
        Source::Path(p) => Some(p.clone()),
        Source::Image(id) => crate::images::path_of(id),
        Source::Url(_) => None,
    }
}

/// What a drag of the asset shows: its name, else its file or address.
pub fn asset_label(a: &Asset) -> String {
    assets::display_name(a)
}

/// The asset's key in `Ctx::thumbs`: the image store id, or the path.
pub fn thumb_key(s: &Source) -> String {
    match s {
        Source::Image(id) => id.clone(),
        Source::Path(p) => p.to_string_lossy().into_owned(),
        Source::Url(u) => u.clone(),
    }
}

/// A file name with no folder in it (on Windows `\` and a drive like `C:` count as folders).
pub(crate) fn bare_name(name: &str) -> bool {
    let mut parts = Path::new(name).components();
    !name.contains(['/', std::path::MAIN_SEPARATOR])
        && matches!((parts.next(), parts.next()), (Some(std::path::Component::Normal(_)), None))
}

/// Copies asset `i` into the shown tab's folder as `name` (never over a file). Then the project
/// file is the asset, and throbac's own copy goes. `Err`: why not, shown under the name box.
fn save_asset(ctx: &Ctx, i: usize, name: &str) -> Result<Effect, String> {
    let Some(mut a) = ctx.assets.get(i).and_then(Asset::from_value) else { return Ok(Effect::None) };
    if !bare_name(name) {
        return Err("Type a file name (no folders).".into());
    }
    let folder = ctx.tab.map(|t| t.cwd).ok_or("Open a tab to save into its folder.")?;
    let src = asset_file(&a.source).ok_or("throbac no longer has that image.")?;
    let own = matches!(&a.source, Source::Path(p) if termcode_chat::assets::own(p, ctx.assets_dir));
    let dest = folder.join(name);
    termcode_chat::assets::to_project(&src, own, &dest)
        .map_err(|e| if e.kind() == std::io::ErrorKind::AlreadyExists { format!("{name} already exists there.") } else { e.to_string() })?;
    a.source = Source::Path(dest);
    a.name = name.to_owned();
    let mut list = ctx.assets.to_vec();
    list[i] = a.to_value();
    Ok(Effect::SaveAssets(list))
}

/// Pins', Notes' and Assets' top: one search box, a magnifier at its left and the This tab ·
/// This workspace · All icons docked at its right; its placeholder says which is on ("Search this
/// tab's pins"). `extra` sits right of the box.
fn filter_head<'a>(
    what: &str,
    value: &str,
    on_input: fn(String) -> Msg,
    scope: Scope,
    on: fn(Scope) -> Msg,
    extra: Option<Element<'a, Msg>>,
) -> Element<'a, Msg> {
    let placeholder = match scope {
        Scope::Tab => format!("Search this tab's {what}"),
        Scope::Workspace => format!("Search workspace {what}"),
        Scope::All => format!("Search all {what}"),
    };
    let input = text_input(&placeholder, value)
        .on_input(on_input)
        .size(12)
        .font(FONT)
        .padding(Padding { top: 5.0, right: 2.0, bottom: 5.0, left: 2.0 })
        .style(bare_input);
    let scopes = [
        (Scope::Tab, Icon::Tab, "This tab's"),
        (Scope::Workspace, Icon::Folder, "This workspace's"),
        (Scope::All, Icon::Globe, "Every workspace's"),
    ]
    .map(|(sc, ic, tip_text)| {
        let cur = sc == scope;
        tip(icon_button(icons::icon(ic, 13.0, if cur { p().strong } else { p().dim }), cur, on(sc)), tip_text)
    });
    let field = container(
        row![icons::icon(Icon::Search, 13.0, p().dim), container(input).width(Length::Fill), row(scopes).spacing(1)]
            .spacing(4)
            .align_y(Alignment::Center),
    )
    .padding(Padding { top: 0.0, right: 3.0, bottom: 0.0, left: 8.0 })
    .width(Length::Fill)
    .style(|_| bordered(p().input, p().border_hi, shape().control));
    // `extra` (Notes' "+") goes first, left of the search.
    let mut r = row![].spacing(6).align_y(Alignment::Center);
    if let Some(e) = extra {
        r = r.push(e);
    }
    let r = r.push(field);
    container(r).padding(Padding { top: 8.0, right: 12.0, bottom: 4.0, left: 14.0 }).into()
}

/// A text box drawn by its container (the search box): no fill, no edge.
fn bare_input(theme: &iced::Theme, status: text_input::Status) -> text_input::Style {
    text_input::Style {
        border: Border { width: 0.0, ..Border::default() },
        background: Background::Color(Color::TRANSPARENT),
        value: p().text,
        placeholder: p().placeholder,
        selection: p().selection[0],
        ..text_input::default(theme, status)
    }
}

/// A small icon button (scopes, views, Select): `on` shows it as picked.
fn icon_button<'a>(content: Element<'a, Msg>, on: bool, msg: Msg) -> Element<'a, Msg> {
    button(content)
        .padding(3)
        .on_press(msg)
        .style(move |_, st| button::Style {
            background: match (on, st) {
                (true, _) => Some(Background::Color(p().element)),
                (false, button::Status::Hovered) => Some(Background::Color(p().hover)),
                _ => None,
            },
            border: Border { radius: shape().control.into(), ..Border::default() },
            ..Default::default()
        })
        .into()
}

/// `content` with `text` in a tooltip under it.
fn tip<'a>(content: impl Into<Element<'a, Msg>>, text: &'a str) -> Element<'a, Msg> {
    let t = container(label(text).size(11).color(p().strong).wrapping(text::Wrapping::None))
        .padding([3, 8])
        .style(|_| bordered(p().element, p().border_hi, shape().control));
    iced::widget::tooltip(content, t, iced::widget::tooltip::Position::Bottom).into()
}

/// The text boxes: black, a border-hi edge, white when focused.
pub(crate) fn input_style(theme: &iced::Theme, status: text_input::Status) -> text_input::Style {
    text_input::Style {
        border: Border {
            color: if matches!(status, text_input::Status::Focused { .. }) { p().mark } else { p().border_hi },
            width: 1.0,
            radius: shape().control.into(),
        },
        background: Background::Color(p().input),
        value: p().text,
        placeholder: p().placeholder,
        selection: p().selection[0],
        ..text_input::default(theme, status)
    }
}

/// Removes by the raw index (unreadable entries keep their place and are never dropped).
fn remove(list: &mut Vec<Value>, i: usize) -> bool {
    (i < list.len()).then(|| list.remove(i)).is_some()
}

/// "14:05" in local time.
fn hhmm(t: i64, clock: Clock) -> String {
    if t <= 0 {
        return String::new();
    }
    usage::clock_time(t + usage::local_offset(t), clock)
}

/// Msg::Wake every 120 ms while questions run. The thread-pool executor has no timer, so a thread
/// sleeps; it ends when the subscription drops the receiver.
fn ticks() -> mpsc::UnboundedReceiver<Msg> {
    let (tx, rx) = mpsc::unbounded();
    std::thread::spawn(move || {
        while tx.unbounded_send(Msg::Wake).is_ok() {
            std::thread::sleep(Duration::from_millis(120));
        }
    });
    rx
}

/// A termcode-chat text colour (a model's, the usage ramp) in the theme in use.
fn color(c: termcode_chat::Rgb) -> Color {
    crate::theme::chat(crate::theme::Slot::Fg, c)
}

fn fill(c: Color) -> container::Style {
    container::Style { background: Some(Background::Color(c)), ..Default::default() }
}

fn bordered(bg: Color, edge: Color, radius: f32) -> container::Style {
    container::Style {
        background: Some(Background::Color(bg)),
        border: Border { color: edge, width: 1.0, radius: radius.into() },
        ..Default::default()
    }
}

fn rounded(bg: Color, radius: f32) -> container::Style {
    container::Style {
        background: Some(Background::Color(bg)),
        border: Border { radius: radius.into(), ..Border::default() },
        ..Default::default()
    }
}

/// A menu row's hover in the Claude themes: a rounded fill (throbac: the text alone lights up).
fn pill_hover(st: button::Style, status: button::Status) -> button::Style {
    if matches!(status, button::Status::Hovered) && !shape().bars {
        button::Style {
            background: Some(Background::Color(p().hover)),
            border: Border { radius: shape().row.into(), ..Border::default() },
            ..st
        }
    } else {
        st
    }
}

fn hline<'a>(c: Color) -> Element<'a, Msg> {
    container(Space::new()).width(Length::Fill).height(1).style(move |_| fill(c)).into()
}

fn vline<'a>(c: Color) -> Element<'a, Msg> {
    container(Space::new()).width(1).height(Length::Fill).style(move |_| fill(c)).into()
}

/// A button that draws only its content (rows, tiles, tabs).
fn bare(bg: Color) -> button::Style {
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: p().text,
        border: Border::default(),
        shadow: Default::default(),
        snap: true,
    }
}

/// Muted text, white on hover.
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

/// Conversation items laid out by termcode-chat on the chat's cell grid (Mono 12 / 19 px rows),
/// as tall as their rows; laid out again when the width or the items change.
fn blocks<'a>(items: Vec<Item>, scale: f32) -> Element<'a, Msg> {
    Element::new(Blocks { items, scale })
}

struct Blocks {
    items: Vec<Item>,
    scale: f32,
}

#[derive(Default)]
struct BlocksState {
    advance: Option<f32>,
    key: Option<(Vec<Item>, usize)>,
    rows: RefCell<Vec<termcode_chat::Row>>,
}

impl Blocks {
    /// Cell size and font size at BTW_SIZE, from the chat font's measured advance at 13 px.
    fn metrics(&self, advance13: f32) -> (f32, f32, f32) {
        termcode_core::view::cell_metrics(advance13 * BTW_SIZE / 13.0, BTW_SIZE, BTW_ROW, self.scale)
    }
}

impl<Theme, R: text::Renderer<Font = Font>> Widget<Msg, Theme, R> for Blocks {
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Shrink)
    }

    fn tag(&self) -> widget::tree::Tag {
        widget::tree::Tag::of::<BlocksState>()
    }

    fn state(&self) -> widget::tree::State {
        widget::tree::State::new(BlocksState::default())
    }

    fn layout(&mut self, tree: &mut Tree, _: &R, limits: &layout::Limits) -> layout::Node {
        let st = tree.state.downcast_mut::<BlocksState>();
        let advance = *st.advance.get_or_insert_with(crate::chat::measure::<R>);
        let (_, w, h) = self.metrics(advance);
        let width = limits.max().width;
        let cols = ((width / w).floor() as usize).max(20);
        if st.key.as_ref().is_none_or(|(items, c)| *c != cols || *items != self.items) {
            let opts = termcode_chat::Opts { cols, ..Default::default() };
            let mut rows = Vec::new();
            for (k, item) in self.items.iter().enumerate() {
                if k > 0 {
                    rows.push(termcode_chat::Row::default());
                }
                rows.extend(termcode_chat::layout(item, &opts).rows);
            }
            *st.rows.borrow_mut() = rows;
            st.key = Some((self.items.clone(), cols));
        }
        layout::Node::new(Size::new(width, st.rows.borrow().len() as f32 * h))
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut R,
        _: &Theme,
        _: &renderer::Style,
        layout: Layout<'_>,
        _: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let st = tree.state.downcast_ref::<BlocksState>();
        let Some(advance) = st.advance else { return };
        let (font_size, w, h) = self.metrics(advance);
        let b = layout.bounds();
        let Some(clip) = b.intersection(viewport) else { return };
        let rows = st.rows.borrow();
        let first = ((clip.y - b.y) / h).floor().max(0.0) as usize;
        let last = (((clip.y + clip.height - b.y) / h).ceil() as usize).min(rows.len());
        // Your question in the Claude themes: one rounded box, as the chat draws your messages
        // (a row's radius: there are no blank rows around it to grow into).
        let boxed = shape().you_box;
        if boxed {
            let cols = st.key.as_ref().map_or(0, |(_, c)| *c);
            let bg = Background::Color(crate::theme::chat(crate::theme::Slot::Bg, termcode_chat::style::YOU_BG));
            for (top, bottom) in crate::chat::you_spans(|l| rows.get(l).is_some_and(crate::chat::is_you), first, last, rows.len()) {
                let r =
                    Rectangle::new(iced::Point::new(b.x, b.y + top as f32 * h), Size::new(cols as f32 * w, (bottom - top + 1) as f32 * h));
                renderer.fill_quad(
                    renderer::Quad { bounds: r, border: Border { radius: shape().row.into(), ..Border::default() }, ..Default::default() },
                    bg,
                );
            }
        }
        for (i, row) in rows.iter().enumerate().take(last).skip(first) {
            crate::chat::paint_row(renderer, row, iced::Point::new(b.x, b.y + i as f32 * h), Size::new(w, h), font_size, clip, boxed, &[]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bare_names_only() {
        assert!(bare_name("shot.png") && bare_name("a b.md"));
        for bad in ["", ".", "..", "a/b", "/x", "dir/"] {
            assert!(!bare_name(bad), "{bad}");
        }
        if cfg!(windows) {
            assert!(!bare_name("..\\x") && !bare_name("C:x"));
        }
    }

    #[test]
    fn ellipsize_start_keeps_the_end() {
        assert_eq!(ellipsize_start("/home/user/code/ferry/src/codec/tests.rs", 16), "…/codec/tests.rs");
        assert_eq!(ellipsize_start("src/a.rs", 16), "src/a.rs");
        assert_eq!(ellipsize_start("src/a.rs", 0), "src/a.rs");
        assert_eq!(ellipsize_end("Relay timeouts", 6), "Relay…");
        assert_eq!((ellipsize_end("ab", 2), ellipsize_end("abc", 0)), ("ab".to_owned(), "a…".to_owned()));
    }

    fn ctx<'a>(pins: &'a [Value], btws: &'a [Value], assets: &'a [Value], tab: Option<TabInfo<'a>>) -> Ctx<'a> {
        Ctx {
            workspace: 1,
            pins,
            notes: &[],
            notes_dir: Path::new("/nonexistent"),
            assets,
            assets_dir: Path::new("/nonexistent"),
            here: Box::leak(Box::new(Here {
                tab_id: Some(7),
                session_id: Some("abc".into()),
                workspace: 1,
                tabs: vec![(7, Some("abc".into())), (8, None)],
            })),
            by_the_way: btws,
            tab,
            models: &[],
            usage: None,
            clock: Clock::H24,
            context: None,
            usage_loading: false,
            usage_at: None,
            scale: 1.0,
            thumbs: Box::leak(Box::default()),
            info: Box::leak(Box::default()),
            files_hovering: false,
            steps: false,
            auto_continue: true,
            auto_continue_here: None,
            project: None,
        }
    }

    #[test]
    fn notes_switch_search_and_delete() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../target/test-tmp/side-notes-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("na.md"), "# Plan\nraise the relay read_timeout").unwrap();
        std::fs::write(dir.join("nb.md"), "Shopping").unwrap();
        let notes = [
            json!({"id": "na", "title": "Plan", "tab_id": 7, "workspace": 1, "time": 1}),
            json!({"id": "nb", "title": "Shopping", "tab_id": 8, "workspace": 1, "time": 2}),
            json!({"id": "../x", "title": "odd"}),
        ];
        let c = Ctx { notes: &notes, notes_dir: &dir, ..ctx(&[], &[], &[], None) };
        let mut s = Sidebar::new(Prefs::default());
        let shown = |s: &Sidebar| s.notes(&c).into_iter().map(|(i, _)| i).collect::<Vec<_>>();
        assert_eq!(shown(&s), [0], "this tab first");
        s.update(Msg::NoteScope(Scope::Workspace), &c);
        assert_eq!(shown(&s), [1, 0]);
        s.update(Msg::NoteSearch("READ_TIMEOUT".into()), &c);
        assert_eq!(shown(&s), [0], "the text is searched too");
        s.update(Msg::NoteSearch("shop".into()), &c);
        assert_eq!(shown(&s), [1]);
        assert_eq!(s.update(Msg::NewNote, &c), Effect::NewNote);
        assert_eq!(s.update(Msg::OpenNote(1), &c), Effect::OpenNote(1));
        // × asks first.
        assert_eq!(s.update(Msg::DeleteNote(1), &c), Effect::None);
        assert_eq!(s.update(Msg::CancelDelete, &c), Effect::None);
        s.update(Msg::DeleteNote(1), &c);
        assert_eq!(s.update(Msg::ConfirmDelete(1), &c), Effect::DeleteNote(1));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The usage panel's auto-continue line flips the shown workspace's switch; with no workspace
    /// it sets the app's.
    #[test]
    fn usage_auto_continue_flips_the_workspace() {
        let mut c = ctx(&[], &[], &[], None);
        let mut s = Sidebar::new(Prefs::default());
        assert_eq!(s.update(Msg::AutoContinue(false), &c), Effect::AutoContinue(false));
        c.auto_continue_here = Some((termcode_core::workspace::Profile::Heavy, None));
        assert_eq!(s.update(Msg::AutoContinue(true), &c), Effect::AutoContinueHere);
    }

    /// Press then release on the same pin is a click; once the app says a drag began it isn't.
    #[test]
    fn pin_press_drags_text_and_release_clicks() {
        let pins = [json!({"text": "use a ring buffer", "tab": "s1", "tab_id": 7, "workspace": 1})];
        let c = ctx(&pins, &[], &[], None);
        let mut s = Sidebar::new(Prefs::default());
        assert_eq!(s.update(Msg::PinPress(0), &c), Effect::DragText("use a ring buffer".into()));
        assert_eq!(s.update(Msg::PinRelease(0), &c), Effect::OpenPin(0));
        assert_eq!(s.update(Msg::PinRelease(0), &c), Effect::None, "a release without a press");
        s.update(Msg::PinPress(0), &c);
        s.update(Msg::DragStarted, &c);
        assert_eq!(s.update(Msg::PinRelease(0), &c), Effect::None, "a drag dropped back on the row");
    }

    #[test]
    fn assets_filter_remove_and_save_to_project() {
        let d = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../target/test-tmp/side-assets-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let (store, proj) = (d.join("assets"), d.join("proj"));
        std::fs::create_dir_all(&proj).unwrap();
        std::fs::write(proj.join("demo.mp4"), "v").unwrap();
        let mine = termcode_chat::assets::import(&proj.join("demo.mp4"), &store).unwrap();
        std::fs::write(proj.join("spec.pdf"), "pdf").unwrap();
        let p = |path: &Path, tab_id: u64| json!({"path": path, "name": path.file_name().unwrap().to_string_lossy(), "kind": "file", "tab_id": tab_id, "workspace": 1});
        let assets = [
            p(&proj.join("spec.pdf"), 7),
            p(&proj.join("main.rs"), 7),
            json!({"path": store.join("demo.mp4"), "name": "demo.mp4", "kind": "file", "tab_id": 8, "workspace": 1, "original": mine.extra["original"]}),
            json!({"url": "https://docs.rs/iced", "name": "https://docs.rs/iced", "tab_id": 7, "workspace": 1}),
            json!({"image": "img-1", "name": "Image #1", "tab_id": 7, "workspace": 1}),
        ];
        let tab = TabInfo { title: "s1", session_id: None, cwd: &proj, model: None, mcp: None, chat: false };
        let c = Ctx { assets_dir: &store, ..ctx(&[], &[], &assets, Some(tab)) };
        let mut s = Sidebar::new(Prefs::default());
        let a = |m: AssetMsg| Msg::Assets(m);
        let shown = |s: &Sidebar| s.shown_assets(&c).into_iter().map(|(i, _)| i).collect::<Vec<_>>();
        assert_eq!(shown(&s), [4], "Images first, this tab");
        assert_eq!(s.update(a(AssetMsg::Tab(AssetTab::Docs)), &c), Effect::Persist);
        assert_eq!(shown(&s), [0], "this tab; main.rs is code, kept but not drawn");
        s.update(a(AssetMsg::Scope(Scope::Workspace)), &c);
        assert_eq!(shown(&s), [2, 0]);
        s.update(a(AssetMsg::Search("DEMO".into())), &c);
        assert_eq!(shown(&s), [2]);
        s.update(a(AssetMsg::Search(String::new())), &c);
        assert_eq!(s.view_mode(), View::List, "Docs have no thumbnails");

        // Remove asks on the item; it deletes throbac's copy, never the user's file.
        s.update(Msg::Hover(2, true), &c);
        assert_eq!(s.update(a(AssetMsg::Remove(2)), &c), Effect::None);
        assert_eq!(s.deleting, Some(2));
        match s.update(a(AssetMsg::ConfirmRemove(2)), &c) {
            Effect::SaveAssets(l) => assert_eq!(l, [&assets[..2], &assets[3..]].concat()),
            e => panic!("{e:?}"),
        }
        assert!(!store.join("demo.mp4").exists() && proj.join("demo.mp4").exists());
        assert_eq!(s.hover, None, "hover is by index: a changed list forgets it");
        assert!(matches!(s.update(a(AssetMsg::ConfirmRemove(0)), &c), Effect::SaveAssets(_)));
        assert!(proj.join("spec.pdf").exists(), "a project file stays");

        // Save to project: the name box starts with the file name; a taken name says so.
        assert_eq!(s.update(a(AssetMsg::Save(0)), &c), Effect::FocusAssetName);
        assert_eq!(s.saving.as_ref().unwrap().name, "spec.pdf");
        assert_eq!(s.update(a(AssetMsg::SaveGo), &c), Effect::FocusAssetName);
        assert!(s.saving.as_ref().unwrap().error.as_deref().unwrap().contains("already exists"));
        s.update(a(AssetMsg::SaveName("spec-v2.pdf".into())), &c);
        match s.update(a(AssetMsg::SaveGo), &c) {
            Effect::SaveAssets(l) => assert_eq!(l[0]["path"], proj.join("spec-v2.pdf").to_string_lossy().as_ref()),
            e => panic!("{e:?}"),
        }
        assert!(proj.join("spec.pdf").exists() && proj.join("spec-v2.pdf").exists(), "a copy; the user's file stays");
        assert_eq!(s.saving, None);

        // Links: Copy gives the address; a click opens it in the browser.
        s.update(a(AssetMsg::Tab(AssetTab::Links)), &c);
        assert_eq!(shown(&s), [3]);
        assert_eq!(s.update(a(AssetMsg::Copy(3)), &c), Effect::Copy("https://docs.rs/iced".into()));
        assert_eq!(s.update(a(AssetMsg::Open(3)), &c), Effect::Open(open::Action::Url("https://docs.rs/iced".into())));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Select: a click ticks instead of opening; a press on a ticked one drags all the ticked;
    /// Add and Remove act on them (Remove asks first).
    #[test]
    fn assets_select_several() {
        let assets = [
            json!({"image": "img-1", "name": "Image #1", "tab_id": 7, "workspace": 1}),
            json!({"image": "img-2", "name": "Image #2", "tab_id": 7, "workspace": 1}),
            json!({"image": "img-3", "name": "Image #3", "tab_id": 7, "workspace": 1}),
        ];
        let c = ctx(&[], &[], &assets, None);
        let mut s = Sidebar::new(Prefs::default());
        let a = |m: AssetMsg| Msg::Assets(m);
        // Off: press offers that one to drag, release opens it.
        assert!(matches!(s.update(a(AssetMsg::Press(1)), &c), Effect::DragAssets(l) if l.len() == 1));
        assert!(matches!(s.update(a(AssetMsg::Release(1)), &c), Effect::Annotate { .. }));
        s.update(a(AssetMsg::Select), &c);
        s.update(a(AssetMsg::Press(0)), &c);
        assert_eq!(s.update(a(AssetMsg::Release(0)), &c), Effect::None);
        s.update(a(AssetMsg::Tick(2)), &c);
        assert_eq!(s.ticked, [0, 2]);
        match s.update(a(AssetMsg::Press(2)), &c) {
            Effect::DragAssets(l) => {
                assert_eq!(l.iter().map(|x| x.name.as_str()).collect::<Vec<_>>(), ["Image #1", "Image #3"], "in the order ticked")
            }
            e => panic!("{e:?}"),
        }
        s.update(a(AssetMsg::Release(2)), &c);
        assert_eq!(s.ticked, [0], "a click on a ticked one unticks it");
        assert!(matches!(s.update(a(AssetMsg::Press(1)), &c), Effect::DragAssets(l) if l.len() == 1), "an unticked one drags alone");
        s.update(a(AssetMsg::Release(1)), &c);
        s.update(a(AssetMsg::TickAll(true)), &c);
        assert_eq!(s.ticked.len(), 3);
        assert_eq!(s.update(a(AssetMsg::RemoveTicked), &c), Effect::None);
        assert!(s.ask_ticked);
        match s.update(a(AssetMsg::ConfirmRemoveTicked), &c) {
            Effect::SaveAssets(l) => assert!(l.is_empty()),
            e => panic!("{e:?}"),
        }
        assert!(!s.selecting && s.ticked.is_empty());
        s.update(a(AssetMsg::Tick(1)), &c);
        assert!(s.selecting, "ticking turns Select on");
        match s.update(a(AssetMsg::AddTicked), &c) {
            Effect::AddToChat(l) => assert_eq!(l.len(), 1),
            e => panic!("{e:?}"),
        }
    }

    #[test]
    fn prefs_round_trip_and_tolerate_junk() {
        let mut layout = TabLayout::default();
        layout.moved(Panel::Mcp, -1);
        layout.set_shown(Panel::Pins, false);
        layout.usage = false;
        let p = Prefs {
            open: false,
            width: 400.0,
            panel: Panel::Assets,
            layout,
            assets_tab: AssetTab::Links,
            image_view: View::Details,
            doc_view: View::Details,
            link_view: View::List,
        };
        assert_eq!(Prefs::from_value(&p.to_value()), p);
        assert_eq!(Prefs::from_value(&json!({"image_view": "nope"})).image_view, View::Thumbs);
        assert_eq!(Prefs::from_value(&json!({"width": 9999, "panel": "nope"})), Prefs { width: MAX_WIDTH, ..Prefs::default() });
        assert_eq!(Prefs::from_value(&Value::Null), Prefs::default());
        assert_eq!(Prefs::from_value(&json!({"panel": "bookmarks"})).panel, Panel::Pins, "bookmarks became pins");
    }

    #[test]
    fn tab_layout() {
        let mut l = TabLayout::default();
        assert_eq!(l.visible().collect::<Vec<_>>(), Panel::CUSTOM);
        // Moving stops at the ends.
        l.moved(Panel::Btw, -1);
        l.moved(Panel::Mcp, 1);
        assert_eq!(l.tabs.map(|t| t.0), Panel::CUSTOM);
        l.moved(Panel::Mcp, -1);
        assert_eq!(l.tabs.map(|t| t.0)[3], Panel::Mcp);
        // The last shown tab stays.
        for p in Panel::CUSTOM {
            l.set_shown(p, false);
        }
        assert_eq!(l.visible().count(), 1);
        // A saved layout from before a tab existed gets it, shown, at the end; junk is dropped.
        let old =
            TabLayout::from_value(&json!({"tabs": [["notes", true], ["btw", false], ["nope", true], ["notes", false]], "usage": false}));
        assert_eq!(old.tabs, [(Panel::Notes, true), (Panel::Btw, false), (Panel::Pins, true), (Panel::Assets, true), (Panel::Mcp, true)]);
        assert!(!old.usage);
        let none = json!({"tabs": Panel::CUSTOM.map(|p| json!([p.key(), false]))});
        assert_eq!(TabLayout::from_value(&none).visible().collect::<Vec<_>>(), [Panel::Btw], "never none shown");
        // Hiding the shown tab moves to the first one still shown; Steps always counts as shown.
        let c = ctx(&[], &[], &[], None);
        let mut s = Sidebar::new(Prefs::default());
        s.update(Msg::Show(Panel::Btw), &c);
        s.update(Msg::TabShown(Panel::Btw, false), &c);
        assert_eq!(s.panel, Panel::Pins);
        assert!(s.layout.shown(Panel::Steps));
    }

    #[test]
    fn toggles_and_drag() {
        let c = ctx(&[], &[], &[], None);
        let mut s = Sidebar::new(Prefs::default());
        assert_eq!(s.update(Msg::Show(Panel::Pins), &c), Effect::Persist);
        // Ctrl+Shift+B shows Side quest, and hides the sidebar when it's already showing it.
        assert_eq!(s.update(Msg::ToggleBtw, &c), Effect::FocusInput);
        assert!(s.open && s.panel == Panel::Btw);
        assert_eq!(s.update(Msg::ToggleBtw, &c), Effect::Persist);
        assert!(!s.open);
        s.update(Msg::Toggle, &c);
        // Dragging the left edge: first move anchors, moving left widens, clamped.
        s.update(Msg::DragStart, &c);
        s.update(Msg::DragTo(1000.0), &c);
        s.update(Msg::DragTo(950.0), &c);
        assert_eq!(s.width, WIDTH + 50.0);
        s.update(Msg::DragTo(-2000.0), &c);
        assert_eq!(s.width, MAX_WIDTH);
        assert_eq!(s.update(Msg::DragEnd, &c), Effect::Persist);
        assert_eq!(s.update(Msg::DragEnd, &c), Effect::None, "a release without a drag");
        s.update(Msg::DragReset, &c);
        assert_eq!(s.width, WIDTH);
    }

    /// A toggle opens Steps and the same toggle goes back; Steps itself is never saved.
    #[test]
    fn steps_open_and_go_back() {
        let c = ctx(&[], &[], &[], None);
        let mut s = Sidebar::new(Prefs { open: false, panel: Panel::Pins, ..Prefs::default() });
        s.show_steps();
        assert!(s.open && s.panel == Panel::Steps);
        assert_eq!((s.prefs().open, s.prefs().panel), (false, Panel::Pins), "saved as it was");
        // Another turn's toggle keeps where it came from.
        s.show_steps();
        s.hide_steps();
        assert!(!s.open && s.panel == Panel::Pins);
        // Opened from another tab: back to it.
        s.update(Msg::Show(Panel::Notes), &c);
        s.show_steps();
        s.hide_steps();
        assert!(s.open && s.panel == Panel::Notes);
        // Picked by hand from Assets, then a toggle clicked twice: back to Assets.
        s.update(Msg::Show(Panel::Assets), &c);
        s.update(Msg::Show(Panel::Steps), &c);
        s.show_steps();
        s.hide_steps();
        assert!(s.open && s.panel == Panel::Assets);
        // Nowhere to go back to: the sidebar closes.
        let mut s = Sidebar::new(Prefs { open: true, panel: Panel::Steps, ..Prefs::default() });
        assert_eq!(s.prefs().panel, Panel::Btw);
        s.hide_steps();
        assert!(!s.open);
    }

    #[test]
    fn list_actions_keep_unreadable_entries() {
        let pins = [
            json!("junk"),
            json!({"text": "cargo test", "tab": "s1", "tab_id": 7, "workspace": 1, "time": 5}),
            json!({"text": "Why?", "session_id": "abc", "uuid": "u-9", "workspace": 2}),
            json!({"text": "ls", "tab_id": 8, "workspace": 1}),
            json!({"text": "make", "session_id": "other", "workspace": 3}),
        ];
        let assets = [
            json!({"path": "Cargo.toml", "kind": "file", "name": "Cargo.toml"}),
            json!({"image": "img-1", "name": "Image #1", "tab_id": 7, "workspace": 1}),
            json!({"path": "/a/shot.throbac-marks 2.json", "kind": "file", "name": "shot.throbac-marks.json", "tab_id": 8, "workspace": 1}),
        ];
        let c = ctx(
            &pins,
            &[],
            &assets,
            Some(TabInfo {
                title: "s1",
                session_id: None,
                cwd: Path::new(env!("CARGO_MANIFEST_DIR")),
                model: None,
                mcp: None,
                chat: false,
            }),
        );
        let mut s = Sidebar::new(Prefs::default());
        assert_eq!(s.update(Msg::InsertPin(1), &c), Effect::Insert("cargo test".into()));
        assert_eq!(s.update(Msg::CopyPin(1), &c), Effect::Copy("cargo test".into()));
        assert_eq!(s.update(Msg::InsertPin(0), &c), Effect::None);
        match s.update(Msg::RemovePin(1), &c) {
            Effect::SavePins(p) => assert_eq!(p, [&pins[..1], &pins[2..]].concat(), "the unreadable entry stays"),
            e => panic!("{e:?}"),
        }
        assert_eq!(s.update(Msg::RemovePin(70), &c), Effect::None);
        // The switch (This tab first) and search, newest first, by index into the list.
        let shown = |s: &Sidebar| s.pins(&c).into_iter().map(|(i, _)| i).collect::<Vec<_>>();
        assert_eq!(shown(&s), [2, 1], "this tab's id or session");
        s.update(Msg::PinScope(Scope::Workspace), &c);
        assert_eq!(shown(&s), [3, 2, 1]);
        s.update(Msg::PinScope(Scope::All), &c);
        assert_eq!(shown(&s), [4, 3, 2, 1]);
        s.update(Msg::PinSearch(" WHY ".into()), &c);
        assert_eq!(shown(&s), [2]);
        // A click goes to it; the note the app gives back goes on the next click.
        assert_eq!(s.update(Msg::OpenPin(2), &c), Effect::OpenPin(2));
        s.pin_note(Some(PinNote { pin: 2, text: "Its workspace is closed.".into(), reopen: Some("Reopen".into()) }));
        assert_eq!(s.update(Msg::ReopenPin(2), &c), Effect::ReopenPin(2));
        assert_eq!(s.note, None);
        s.update(Msg::Hover(2, true), &c);
        s.update(Msg::Hover(1, false), &c);
        assert_eq!(s.hover, Some(2), "leaving another row keeps this one");
        let cargo = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        let a = |m: AssetMsg| Msg::Assets(m);
        // Docs' "In the project": a file opens in the viewer; one gone since the look is refused.
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let files = ["Cargo.toml".to_owned(), "gone.md".to_owned()];
        let pc = Ctx { project: Some((root, &files)), ..ctx(&[], &[], &[], None) };
        assert_eq!(s.project_docs(&pc).len(), 2);
        assert_eq!(s.update(a(AssetMsg::ProjectDoc(0)), &pc), Effect::Open(open::Action::View(cargo.clone())));
        assert!(matches!(s.update(a(AssetMsg::ProjectDoc(1)), &pc), Effect::Toast { .. }));
        assert_eq!(s.update(a(AssetMsg::ProjectDoc(5)), &pc), Effect::None);
        assert_eq!(s.update(a(AssetMsg::Open(0)), &c), Effect::Open(open::Action::View(cargo.clone())));
        // Assets press and release like pins: the press offers the asset to drag.
        assert!(
            matches!(s.update(a(AssetMsg::Press(0)), &c), Effect::DragAssets(l) if matches!(&l[0].source, Source::Path(p) if p == Path::new("Cargo.toml")))
        );
        assert_eq!(s.update(a(AssetMsg::Release(0)), &c), Effect::Open(open::Action::View(cargo.clone())));
        s.update(a(AssetMsg::Press(0)), &c);
        s.update(Msg::DragStarted, &c);
        assert_eq!(s.update(a(AssetMsg::Release(0)), &c), Effect::None, "a drag dropped back on it");
        assert_eq!(s.update(a(AssetMsg::Release(0)), &c), Effect::None, "a release without a press");
        assert!(matches!(s.update(a(AssetMsg::Open(1)), &c), Effect::Annotate { image: Some(_), tab: Some(7), .. }));
        // A copy saved from the annotator (numbered on import) opens there too, for its tab.
        assert_eq!(
            s.update(a(AssetMsg::Open(2)), &c),
            Effect::Annotate {
                path: Some("/a/shot.throbac-marks 2.json".into()),
                image: None,
                name: "shot.throbac-marks.json".into(),
                tab: Some(8)
            }
        );
        // No Claude tab: asking explains instead of starting anything.
        s.update(Msg::Input("why?".into()), &c);
        assert!(matches!(s.update(Msg::Ask, &c), Effect::Toast { .. }));
        assert_eq!(s.running(), 0);
        assert_eq!(clamp2("a\n\nb\nc", 10), "a\nb…");
        assert_eq!(clamp2(&"x".repeat(25), 10), format!("{}\n{}…", "x".repeat(10), "x".repeat(9)));
        assert_eq!(clamp2("short", 10), "short");
    }
}
