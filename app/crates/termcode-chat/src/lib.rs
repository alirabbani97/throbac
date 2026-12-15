//! The chat view's layout engine (prototype DESIGN.md section 9): lays each conversation item out
//! on a fixed-width cell grid, so the terminal's selection code (text, rectangle, lasso, pieces,
//! clean copy) works in the chat too. UI-agnostic: the UI draws `Row`s of `Cell`s.

pub mod aliases;
pub mod assets;
pub mod btw;
pub mod claude_update;
mod build;
pub mod complete;
mod diff;
pub mod doc;
pub mod files;
pub mod gitinfo;
pub mod guard;
pub mod history;
mod layout;
pub mod links;
pub mod whatsnew;
mod md;
pub mod notes;
pub mod open;
pub mod picker;
pub mod screen;
pub mod sessions;
pub mod settings;
pub mod sidebar;
pub mod statusline;
pub mod style;
mod syntax;
pub mod tones;
pub mod usage;
mod wrap;

use std::collections::HashMap;

use termcode_core::conversation::{Conversation, Item, RequestState, Stamp, Status, TaskState};
use termcode_core::select::{self, Grid, Selection};

pub use layout::{layout, preview};
pub use md::plain_line;

pub type Rgb = (u8, u8, u8);

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Style {
    pub fg: Rgb,
    pub bg: Option<Rgb>,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
}

impl Style {
    pub const fn fg(fg: Rgb) -> Self {
        Style {
            fg,
            bg: None,
            bold: false,
            italic: false,
            underline: false,
            strike: false,
        }
    }
}

impl Default for Style {
    fn default() -> Self {
        Style::fg(style::TEXT)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Cell {
    /// `'\0'` = second half of a wide char.
    pub ch: char,
    pub style: Style,
    /// Never selected or copied: indent, left-line column, bullets, gutters.
    pub dead: bool,
    /// Index into `Block::links`.
    pub link: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Row {
    /// At most `cols`; trailing blanks may be omitted.
    pub cells: Vec<Cell>,
    /// Soft-wraps into the next row (copy re-joins).
    pub wrapped: bool,
    /// A 2px vertical line at the left edge of this column.
    pub rule: Option<(usize, Rgb)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkKind {
    Url,
    Path,
    FileLine,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Link {
    pub kind: LinkKind,
    pub target: String,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Block {
    pub rows: Vec<Row>,
    pub links: Vec<Link>,
    /// Rows a click acts on: a folding call's head, "… +N lines", "✻ Thought" fold or unfold
    /// the item; a turn's toggle opens its steps. Empty when the item draws the same either way.
    pub toggles: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Opts {
    pub cols: usize,
    /// Show the whole thinking / tool result / long command.
    pub expanded: bool,
    /// For a tool call with a permission request: waiting for it, or how it ended when the call
    /// didn't go ahead.
    pub gate: Option<Gate>,
    /// The tab's folder: paths under it show relative, as Claude Code shows them ("" = none).
    pub cwd: String,
    /// How long this step took (the sidebar's Steps tab), at the end of its head row.
    pub took: Option<u64>,
}

/// Where a tool call's permission request stands, when it holds the call up.
#[derive(Debug, Clone, PartialEq)]
pub enum Gate {
    /// The request is still waiting for an answer.
    Waiting,
    /// The user said no; their message ("" when none).
    Denied(String),
    /// Claude withdrew it, or the turn ended first.
    Cancelled,
}

/// A steps toggle: a run of Claude's work between two of its messages (tool calls, thinking),
/// which the chat folds into one row and the sidebar's Steps tab shows. Claude's messages, in
/// between runs or as its reply, show in the chat.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Turn {
    /// Tool calls ("14 steps"); thinking isn't counted.
    pub steps: usize,
    /// Claude thought ("thought", when that is all it did).
    pub thought: bool,
    /// What the calls were: "6 commands, 4 reads, 2 edits".
    pub kinds: String,
    /// Calls that failed or were denied.
    pub failed: usize,
    pub state: TurnState,
    /// How long the run took (ms), once it is over: from Claude's words or your message before
    /// it to its last step's end.
    pub took: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub enum TurnState {
    #[default]
    Done,
    /// Claude is on it; what it is doing ("running: cargo test", "thinking…").
    Live(String),
    /// A permission request or a question waits for you.
    Waiting,
    /// It stopped before it finished.
    Interrupted,
}

/// What a click on a row did.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Click {
    /// Folded or unfolded an item.
    Fold,
    /// A toggle: show the steps of the run that starts at this item.
    Steps(usize),
}

/// An item's place in the chat flow.
#[derive(Debug, Clone, Default, PartialEq)]
struct Place {
    /// A step of the turn that starts at this item: it draws in the sidebar, not in the flow.
    turn: Option<usize>,
    /// The turn's toggle, on its first item.
    head: Option<Turn>,
    /// Under Claude's reply at the end of one of its turns: how long it worked, and the commands
    /// and agents it left running in the background.
    foot: Option<Foot>,
}

/// The lines under a turn's reply.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Foot {
    /// From your message (or what woke Claude) to its reply, background work not counted (ms).
    pub worked: Option<u64>,
    pub background: Vec<Bg>,
}

/// A command or agent the turn sent to the background.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Bg {
    pub what: String,
    pub state: TaskState,
    /// How long it ran (ms), once it ended.
    pub took: Option<u64>,
}

/// A duration as the chat writes it: "0.4s", "8.2s", "42s", "4m 12s", "1h 05m".
pub fn took(ms: u64) -> String {
    let s = ms / 1000;
    match ms {
        0..10_000 => format!("{:.1}s", ms as f64 / 1000.0),
        10_000..60_000 => format!("{s}s"),
        60_000..3_600_000 => format!("{}m {}s", s / 60, s % 60),
        _ => format!("{}h {:02}m", s / 3600, s / 60 % 60),
    }
}

/// When item `k` was done: its end, else its start; None when not known.
fn done_at(stamps: &[Stamp], k: usize) -> Option<i64> {
    let s = stamps.get(k)?;
    Some(if s.end > 0 { s.end } else { s.at }).filter(|&t| t > 0)
}

/// `to - from` as a duration, when both are known and in order.
fn span(from: Option<i64>, to: Option<i64>) -> Option<u64> {
    let (a, b) = (from?, to?);
    (b >= a).then(|| (b - a) as u64)
}

struct Entry {
    item: Item,
    /// What `block` was laid out with.
    opts: Opts,
    place: Place,
    block: Block,
}

/// Your messages and compactions start a new turn.
fn boundary(item: &Item) -> bool {
    matches!(item, Item::User { .. } | Item::Compacted { .. })
}

/// What makes a turn have steps: a tool call, its permission request, a thought.
fn is_step(item: &Item) -> bool {
    matches!(item, Item::Tool(_) | Item::Request { .. } | Item::Thinking { .. })
}

fn card(name: &str) -> bool {
    matches!(name, "AskUserQuestion" | "ExitPlanMode")
}

/// Claude's words: a message that shows in the chat and ends a run of steps.
fn says(item: &Item) -> bool {
    matches!(item, Item::Assistant { text, .. } if !text.trim().is_empty())
}

/// Where a run of steps ends: at your message, a compaction or Claude's words.
fn ends_run(item: &Item) -> bool {
    boundary(item) || says(item)
}

/// Where the conversation's last run of steps starts, when it comes after run `run` in the same
/// turn (Claude's words between them, no message of yours): the run a Steps tab watching `run`
/// moves on to.
pub fn run_after(items: &[Item], run: usize) -> Option<usize> {
    let step = (run..items.len()).rev().find(|&k| is_step(&items[k]))?;
    let mut a = step;
    while a > 0 && !ends_run(&items[a - 1]) {
        a -= 1;
    }
    (a > run && !items[run..a].iter().any(boundary)).then_some(a)
}

/// The steps of the run whose items start at `a` (the conversation's start, or the item after
/// your message, a compaction or Claude's words): everything up to and including its last step,
/// or, while Claude is still on it (`working` and nothing follows), everything so far. None when
/// it has no steps, or `a` doesn't start a run.
fn steps_of(items: &[Item], a: usize, working: bool) -> Option<std::ops::Range<usize>> {
    if a >= items.len() || ends_run(&items[a]) || (a > 0 && !ends_run(&items[a - 1])) {
        return None;
    }
    let e = (a..items.len()).find(|&k| ends_run(&items[k])).unwrap_or(items.len());
    let last = (a..e).rev().find(|&k| is_step(&items[k]))?;
    Some(a..if e == items.len() && working { e } else { last + 1 })
}

/// A find match: in item `item`'s whole layout (expanded), from cell `from` to cell `to`
/// inclusive (`line` = the row in that layout).
#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub item: usize,
    pub from: select::Pos,
    pub to: select::Pos,
    /// The rows show without expanding the item.
    pub folded_ok: bool,
    /// A step of this turn: it shows in the sidebar's Steps tab, not in the chat flow.
    pub turn: Option<usize>,
}

/// The whole transcript as one grid. Caches a `Block` per item; `sync` re-lays out only the items
/// that changed, so streaming stays cheap. One blank row separates items; items that draw nothing
/// (pending requests, a turn's steps) take no rows.
///
/// In the chat flow each run of steps (what Claude did between two of its messages) takes no
/// rows; its first item carries the run's toggle row instead. Claude's messages draw in the flow.
/// `Doc::steps` makes a Doc of one run's steps, all drawn (the sidebar): its items keep their
/// conversation indices.
///
/// `sync` only re-checks items that can still change, so its cost doesn't grow with the
/// transcript. Contract: a *settled* item (your prompt, a done reply or thought, a tool call with
/// its result, a resolved request, a compaction) is not edited afterwards, which is how
/// `Conversation::apply` works. To replace history wholesale (a resume), use a new `Doc`.
#[derive(Default)]
pub struct Doc {
    cols: usize,
    entries: Vec<Entry>,
    /// Entries whose item may still change (streaming, waiting for a result or an answer).
    open: Vec<usize>,
    /// Tool call id → its entry, and how its permission request ended (when it didn't go ahead).
    tools: HashMap<String, usize>,
    gates: HashMap<String, Gate>,
    cwd: String,
    /// Lay everything out on the next sync (the cwd changed).
    stale: bool,
    /// First line of each entry's block; entries with an empty block start where the next one does.
    starts: Vec<usize>,
    len: usize,
    /// Layouts done, for tests of the cache.
    layouts: usize,
    /// Each item's place in the flow (by item; empty for a Doc of one turn's steps).
    places: Vec<Place>,
    /// Claude's status at the last sync.
    status: Status,
    /// Items there were when Claude was last seen idle: a call among them that never finished
    /// was interrupted; a later one may still be running (a message sent mid-turn ends that
    /// turn's toggle while its calls go on).
    idle: usize,
    /// Some(t): only the steps of the turn starting at item `t`, all drawn (entry 0 is item t).
    only: Option<usize>,
    /// The background tasks at the last sync and how they stood: a change redraws their turn's
    /// foot.
    bg: Vec<(String, TaskState)>,
}

static BLANK: Row = Row {
    cells: Vec::new(),
    wrapped: false,
    rule: None,
};
/// The blank row between two Claude items: Claude's left line runs on through a turn.
static BRIDGE: Row = Row {
    cells: Vec::new(),
    wrapped: false,
    rule: Some((layout::BULLET - 2, style::LINE_CLAUDE)),
};

impl Doc {
    pub fn new() -> Self {
        Self::default()
    }

    /// The steps of the run starting at item `turn` (a `Click::Steps`), each drawn as the chat
    /// drew it: tool calls folded, thoughts collapsed.
    pub fn steps(turn: usize) -> Self {
        Doc { only: Some(turn), ..Doc::default() }
    }

    /// The conversation index of entry 0.
    fn base(&self) -> usize {
        self.only.unwrap_or(0)
    }

    /// Entry ↔ place in the drawing order (its own inverse). A turn's steps (the sidebar) draw
    /// newest first, so what Claude is doing now is at the top; the chat draws in order.
    fn flip(&self, x: usize) -> usize {
        if self.only.is_some() { self.entries.len() - 1 - x } else { x }
    }

    /// The entry of conversation item `item`.
    fn local(&self, item: usize) -> Option<usize> {
        item.checked_sub(self.base()).filter(|&i| i < self.entries.len())
    }

    pub fn sync(&mut self, conv: &Conversation, cols: usize) {
        let working = matches!(conv.status, Status::Working | Status::Waiting);
        let items: &[Item] = match self.only {
            None => &conv.items,
            Some(t) => {
                let r = steps_of(&conv.items, t, working).unwrap_or(0..0);
                &conv.items[r]
            }
        };
        let n = items.len();
        if n < self.entries.len() {
            if self.only.is_some() {
                // The turn ended: its reply left the steps.
                self.cut(n);
            } else {
                // History was cut: start over (keeping the folder).
                *self = Doc {
                    layouts: self.layouts,
                    cwd: std::mem::take(&mut self.cwd),
                    ..Doc::default()
                };
            }
        }
        // Re-check the open entries and the new ones, or everything after a resize.
        let all = cols != self.cols || self.stale;
        let todo: Vec<usize> = if all {
            self.cols = cols;
            self.stale = false;
            (0..n).collect()
        } else {
            self.open
                .iter()
                .copied()
                .chain(self.entries.len()..n)
                .collect()
        };
        let mut dirty = todo.clone();
        let mut open = Vec::new();
        for &i in &todo {
            let item = &items[i];
            if !settled(item) {
                open.push(i);
            }
            if let Item::Tool(t) = item {
                self.tools.insert(t.id.clone(), i);
            }
            // A resolved permission request: its tool call draws the outcome.
            if let Item::Request {
                state,
                tool_use_id: Some(id),
                reply,
                ..
            } = item
            {
                let gate = match state {
                    RequestState::Pending => Some(Gate::Waiting),
                    RequestState::Denied => Some(Gate::Denied(
                        reply
                            .as_ref()
                            .and_then(|r| r.as_str())
                            .unwrap_or_default()
                            .to_owned(),
                    )),
                    RequestState::Cancelled => Some(Gate::Cancelled),
                    RequestState::Allowed => None,
                };
                if self.gates.get(id) != gate.as_ref() {
                    match gate {
                        Some(g) => self.gates.insert(id.clone(), g),
                        None => self.gates.remove(id),
                    };
                    if let Some(&t) = self.tools.get(id) {
                        dirty.push(t);
                    }
                }
            }
        }
        self.open = open;
        if self.only.is_none() {
            // The turns around what changed. Claude going idle can end every turn since it was
            // last idle; starting again makes the last one live.
            let old_idle = self.idle;
            if !working {
                self.idle = n;
            }
            let mut from = dirty.iter().min().copied();
            if conv.status != self.status {
                self.status = conv.status;
                from = Some(from.map_or(n, |f| f.min(n)).min(old_idle));
            }
            // A background task started, ended or moved there: its turn's foot changes.
            let bg: Vec<(String, TaskState)> = conv.tasks.iter().filter(|t| t.background).map(|t| (t.id.clone(), t.state)).collect();
            if bg != self.bg {
                let moved = conv.tasks.iter().filter(|t| t.background && !self.bg.iter().any(|(id, st)| *id == t.id && *st == t.state));
                let first = moved.filter_map(|t| self.tools.get(t.tool_use_id.as_ref()?).copied()).min();
                self.bg = bg;
                if let Some(k) = first {
                    from = Some(from.map_or(k, |f| f.min(k)));
                }
            }
            if let Some(f) = from {
                let (start, places) = self.shape(conv, f, working);
                dirty.extend(self.set_places(start, places));
            }
        }
        dirty.sort_unstable();
        dirty.dedup();
        let mut changed: Option<usize> = None;
        for i in dirty {
            // The Steps tab notes how long each step took.
            let took = if self.only.is_some() { step_took(&conv.stamps, self.base() + i, &items[i]) } else { None };
            if self.check(i, &items[i], took) {
                changed = Some(changed.map_or(i, |c| c.min(i)));
            }
        }
        if let Some(from) = changed {
            self.reindex(from);
        }
    }

    /// Drops the entries from `n` on.
    fn cut(&mut self, n: usize) {
        self.entries.truncate(n);
        self.starts.truncate(n);
        self.open.retain(|&i| i < n);
        self.tools.retain(|_, i| *i < n);
        // An empty last block started where the (gone) next one did.
        self.reindex(n.saturating_sub(1));
    }

    /// The places of items `start..`, where `start` begins the turn holding item `from`.
    fn shape(&self, conv: &Conversation, from: usize, working: bool) -> (usize, Vec<Place>) {
        let items = &conv.items[..];
        let st = &conv.stamps[..];
        let n = items.len();
        let mut start = from.min(n);
        while start > 0 && !boundary(&items[start - 1]) {
            start -= 1;
        }
        let mut out = vec![Place::default(); n - start];
        let mut a = start;
        while a < n {
            if boundary(&items[a]) {
                a += 1;
                continue;
            }
            let b = (a..n).find(|&k| boundary(&items[k])).unwrap_or(n);
            // Its runs of steps, each between Claude's words.
            let mut r0 = a;
            while r0 < b {
                if says(&items[r0]) {
                    r0 += 1;
                    continue;
                }
                let e = (r0..b).find(|&k| says(&items[k])).unwrap_or(b);
                if let Some(r) = steps_of(items, r0, working) {
                    for k in r.clone() {
                        out[k - start].turn = Some(r0);
                    }
                    let mut t = self.summary(items, r.clone(), b, working);
                    if matches!(t.state, TurnState::Done | TurnState::Interrupted) {
                        // From your message or Claude's words before it to its last step's end.
                        let before = if r0 > 0 { done_at(st, r0 - 1) } else { st.get(r0).map(|s| s.at).filter(|&t| t > 0) };
                        t.took = span(before, r.filter_map(|k| done_at(st, k)).max());
                    }
                    out[r0 - start].head = Some(t);
                }
                r0 = e;
            }
            self.feet(conv, a, b, working, start, &mut out);
            a = b;
        }
        (start, out)
    }

    /// The feet under the replies of the turn in items `a..b` (`a` follows your message or a
    /// compaction), into `out` (places from item `start`). Each of Claude's turns in it (a
    /// `result`; a background task finishing can start another) puts how long it worked under its
    /// last words: Claude Code's own count, else from your message (or the first item after the
    /// last end) to the end. A turn read back from a transcript without an end counts from your
    /// message to its last item. The background tasks the turn's calls started go under its last
    /// foot.
    fn feet(&self, conv: &Conversation, a: usize, b: usize, working: bool, start: usize, out: &mut [Place]) {
        let (items, st) = (&conv.items[..], &conv.stamps[..]);
        let n = items.len();
        let known = |k: usize| st.get(k).map(|s| s.at).filter(|&t| t > 0);
        let sent = if a > 0 && matches!(items[a - 1], Item::User { .. }) { known(a - 1) } else { None };
        let last_words = |from: usize, to: usize| (from..to.min(n)).rev().find(|&k| says(&items[k]));
        let mut placed = None;
        let mut seg = a;
        let ends: Vec<_> = conv.ends.iter().filter(|e| e.items > a && e.items <= b).collect();
        for (j, e) in ends.iter().enumerate() {
            let began = if j == 0 { sent } else { known(seg) };
            if let Some(r) = last_words(seg, e.items) {
                out[r - start].foot = Some(Foot { worked: e.took.or_else(|| span(began, Some(e.at))), background: Vec::new() });
                placed = Some(r);
            }
            seg = e.items;
        }
        let over = b < n || !working;
        if ends.is_empty() && over && let Some(r) = last_words(a, b) {
            let worked = span(sent, (a..b).filter_map(|k| done_at(st, k)).max());
            if worked.is_some() {
                out[r - start].foot = Some(Foot { worked, background: Vec::new() });
                placed = Some(r);
            }
        }
        let background: Vec<Bg> = conv
            .tasks
            .iter()
            .filter(|t| t.background && t.tool_use_id.as_ref().and_then(|id| self.tools.get(id)).is_some_and(|&k| (a..b).contains(&k)))
            .map(|t| Bg { what: t.description.clone(), state: t.state, took: (t.end > 0).then(|| span(Some(t.at).filter(|&a| a > 0), Some(t.end))).flatten() })
            .collect();
        if !background.is_empty()
            && let Some(r) = placed.or_else(|| if over { last_words(a, b) } else { None })
        {
            out[r - start].foot.get_or_insert_with(Foot::default).background = background;
        }
    }

    /// The toggle of the run whose steps are `steps`, in the turn that ends before item `b`.
    /// It is live while it reaches the end, or a call in it still runs.
    fn summary(&self, items: &[Item], steps: std::ops::Range<usize>, b: usize, working: bool) -> Turn {
        let mut t = Turn::default();
        let mut names = Vec::new();
        // The latest call still running, and signs the turn was cut short.
        let mut running = None;
        let (mut unfinished, mut cancelled, mut waiting) = (false, false, false);
        for k in steps.clone() {
            match &items[k] {
                Item::Tool(c) => {
                    if !card(&c.name) {
                        names.push(c.name.as_str());
                        t.steps += 1;
                        let denied = matches!(self.gates.get(&c.id), Some(Gate::Denied(_)));
                        if denied || c.result.as_ref().is_some_and(|r| r.is_error) {
                            t.failed += 1;
                        }
                    }
                    if c.result.is_none() {
                        if k >= self.idle {
                            running = Some(c);
                        } else {
                            unfinished = true;
                        }
                    }
                }
                Item::Request { state, .. } => {
                    if member(&items[k]) == Member::Draws {
                        t.steps += 1;
                    }
                    waiting |= *state == RequestState::Pending;
                    cancelled |= *state == RequestState::Cancelled;
                }
                Item::Thinking { done, .. } => {
                    t.thought = true;
                    unfinished |= !done && k < self.idle;
                }
                Item::Assistant { text, done } => {
                    if !text.trim().is_empty() {
                        t.steps += 1;
                    }
                    unfinished |= !done && k < self.idle;
                }
                _ => {}
            }
        }
        t.kinds = layout::kinds(&names);
        // Claude's words after it in its turn; a message cut short there (Claude stopped) is
        // the turn's last run's to say.
        let reply = items[steps.end..b].iter().any(says);
        let final_run = !items[steps.end..b].iter().any(is_step);
        unfinished |= final_run && items[steps.end..b].iter().any(|i| matches!(i, Item::Assistant { done: false, .. })) && b <= self.idle;
        let last = b == items.len();
        t.state = if waiting {
            TurnState::Waiting
        } else if working && (steps.end == items.len() || running.is_some()) {
            let now = match (running, &items[steps.end - 1]) {
                (Some(c), _) => format!("running: {}", layout::step_label(c, &self.cwd)),
                (None, Item::Thinking { .. }) => "thinking…".into(),
                (None, Item::Assistant { .. }) => "writing…".into(),
                _ => "working…".into(),
            };
            TurnState::Live(now)
        } else if b <= self.idle && (unfinished || ((cancelled || (last && self.status == Status::Error)) && !reply)) {
            TurnState::Interrupted
        } else {
            TurnState::Done
        };
        t
    }

    /// Stores the places of items `start..`; the items whose place changed.
    fn set_places(&mut self, start: usize, places: Vec<Place>) -> Vec<usize> {
        self.places.resize(start + places.len(), Place::default());
        let mut changed = Vec::new();
        for (k, p) in places.into_iter().enumerate() {
            if self.places[start + k] != p {
                self.places[start + k] = p;
                changed.push(start + k);
            }
        }
        changed
    }

    /// Lays entry `i` out again if its item, options or place changed; true when it did.
    fn check(&mut self, i: usize, item: &Item, took: Option<u64>) -> bool {
        let gate = match item {
            Item::Tool(t) => self.gates.get(&t.id).cloned(),
            _ => None,
        };
        let expanded = self.entries.get(i).is_some_and(|e| e.opts.expanded);
        let opts = Opts {
            cols: self.cols,
            expanded,
            gate,
            cwd: self.cwd.clone(),
            took,
        };
        let place = self.places.get(i).cloned().unwrap_or_default();
        if self
            .entries
            .get(i)
            .is_some_and(|e| e.item == *item && e.opts == opts && e.place == place)
        {
            return false;
        }
        let block = lay(item, &opts, &place);
        self.layouts += 1;
        let entry = Entry {
            item: item.clone(),
            opts,
            place,
            block,
        };
        match self.entries.get_mut(i) {
            Some(e) => *e = entry,
            None => self.entries.push(entry),
        }
        true
    }

    /// Line starts (by place in the drawing order) from entry `from` on; the ones before it are
    /// unchanged. Newest first, a change moves everything below it: all of them then.
    fn reindex(&mut self, from: usize) {
        let from = if self.only.is_some() { 0 } else { from };
        self.starts.truncate(from);
        // Where the previous entry's rows end (an empty block ends where it starts).
        let mut line = from
            .checked_sub(1)
            .map_or(0, |j| self.starts[j] + self.entries[self.flip(j)].block.rows.len());
        for k in from..self.entries.len() {
            let rows = self.entries[self.flip(k)].block.rows.len();
            if rows > 0 && line > 0 {
                line += 1; // the blank row between items
            }
            self.starts.push(line);
            line += rows;
        }
        self.len = line;
    }

    /// Rows in total.
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn cols(&self) -> usize {
        self.cols
    }

    /// The entry holding `line` and the row index inside its block; `None` on a blank separator.
    fn locate(&self, line: usize) -> Option<(usize, usize)> {
        if line >= self.len {
            return None;
        }
        let k = self.starts.partition_point(|&s| s <= line).checked_sub(1)?;
        // Empty blocks share a start with what follows: the line belongs to the last entry with
        // rows at or before it (skipping only empties), or to the blank row after it.
        let k = (0..=k)
            .rev()
            .find(|&j| !self.entries[self.flip(j)].block.rows.is_empty())?;
        let i = self.flip(k);
        (line < self.starts[k] + self.entries[i].block.rows.len())
            .then(|| (i, line - self.starts[k]))
    }

    pub fn row(&self, line: usize) -> Option<&Row> {
        if line >= self.len {
            return None;
        }
        Some(match self.locate(line) {
            Some((i, r)) => &self.entries[i].block.rows[r],
            None if self.joins(line) => &BRIDGE,
            None => &BLANK,
        })
    }

    /// The blank row at `line` sits between two items drawn with Claude's left line.
    fn joins(&self, line: usize) -> bool {
        let p = self.starts.partition_point(|&s| s <= line);
        let rows = |j: usize| &self.entries[self.flip(j)].block.rows;
        let before = (0..p)
            .rev()
            .find(|&j| !rows(j).is_empty())
            .and_then(|j| rows(j).last());
        let after = (p..self.entries.len())
            .find(|&j| !rows(j).is_empty())
            .and_then(|j| rows(j).first());
        before
            .zip(after)
            .is_some_and(|(a, b)| a.rule == BRIDGE.rule && b.rule == BRIDGE.rule)
    }

    /// The tab's folder, so paths under it show relative ("" for none). Lays everything out again
    /// when it changes.
    pub fn set_cwd(&mut self, cwd: &str) {
        let cwd = cwd.trim_end_matches('/');
        if cwd != self.cwd {
            self.cwd = cwd.to_owned();
            self.stale = true;
        }
    }

    /// Which conversation item a row belongs to (`None` for the blank rows between items). A
    /// turn's toggle belongs to the turn's first item.
    pub fn item_at(&self, line: usize) -> Option<usize> {
        self.locate(line).map(|(i, _)| self.base() + i)
    }

    /// The turn whose toggle `line` is part of (the item the turn starts at).
    pub fn steps_at(&self, line: usize) -> Option<usize> {
        self.locate(line).filter(|&(i, _)| self.entries[i].place.head.is_some()).map(|(i, _)| self.base() + i)
    }

    /// The toggle of the turn starting at item `turn`, if it has steps.
    pub fn turn(&self, turn: usize) -> Option<&Turn> {
        self.places.get(turn)?.head.as_ref()
    }

    /// The turn whose steps item `item` is part of (drawn in the sidebar, not the flow).
    pub fn turn_of(&self, item: usize) -> Option<usize> {
        self.places.get(item)?.turn
    }

    /// The first line of the turn's toggle.
    pub fn turn_line(&self, turn: usize) -> Option<usize> {
        self.turn(turn).and(self.starts.get(turn).copied())
    }

    /// The turn's first step that failed or was denied.
    pub fn first_failed(&self, turn: usize) -> Option<usize> {
        (turn..self.entries.len()).take_while(|&k| self.places.get(k).is_some_and(|p| p.turn == Some(turn))).find(|&k| match &self.entries[k].item {
            Item::Tool(t) if !card(&t.name) => matches!(self.gates.get(&t.id), Some(Gate::Denied(_))) || t.result.as_ref().is_some_and(|r| r.is_error),
            _ => false,
        })
    }

    /// Expands or collapses an item (thinking, long tool results).
    pub fn toggle(&mut self, item: usize) {
        let Some(i) = self.local(item) else { return };
        let e = &mut self.entries[i];
        e.opts.expanded = !e.opts.expanded;
        e.block = lay(&e.item, &e.opts, &e.place);
        self.layouts += 1;
        self.reindex(i);
    }

    /// A click on `line`: a turn's toggle asks for its steps; a folding item's head, its
    /// "… +N lines" or a "✻ Thought" folds or unfolds it. None when the line does neither.
    pub fn click(&mut self, line: usize) -> Option<Click> {
        let (i, _) = self.locate(line).filter(|&(i, r)| self.entries[i].block.toggles.contains(&r))?;
        if self.entries[i].place.head.is_some() {
            return Some(Click::Steps(self.base() + i));
        }
        self.toggle(self.base() + i);
        Some(Click::Fold)
    }

    /// A click on `line` would do something (the pointer shows a hand).
    pub fn clickable(&self, line: usize) -> bool {
        self.locate(line).is_some_and(|(i, r)| self.entries[i].block.toggles.contains(&r))
    }

    /// Every match of `query` (ignoring case) in what the items draw expanded, folded results and
    /// a turn's steps included, in order. Items whose rows all show are searched as laid out;
    /// the others are laid out expanded for the search (not kept).
    pub fn find(&self, query: &str) -> Vec<Hit> {
        let mut out = Vec::new();
        if query.is_empty() {
            return out;
        }
        for (i, e) in self.entries.iter().enumerate() {
            let item = self.base() + i;
            let turn = e.place.turn;
            let folds = !e.block.toggles.is_empty();
            if turn.is_none() && (e.opts.expanded || !folds) {
                let rows = &e.block.rows;
                let whole = BlockGrid(rows, self.cols);
                // Nothing folded away: these rows show however the item is folded, unless it
                // is expanded and folds (then folding it hides some).
                let ok = !e.opts.expanded || !folds;
                out.extend(select::find(&whole, 0..rows.len() as i64, query).into_iter().map(|(from, to)| Hit { item, from, to, folded_ok: ok, turn: None }));
                continue;
            }
            let whole = layout(&e.item, &Opts { expanded: true, ..e.opts.clone() });
            let hits = select::find(&BlockGrid(&whole.rows, self.cols), 0..whole.rows.len() as i64, query);
            if hits.is_empty() {
                continue;
            }
            // Rows that show folded: the ones the folded layout has the same.
            let shown = if turn.is_some() {
                0
            } else if whole.toggles.is_empty() {
                whole.rows.len()
            } else {
                let folded = layout(&e.item, &Opts { expanded: false, ..e.opts.clone() });
                folded.rows.iter().zip(&whole.rows).take_while(|(a, b)| a == b).count()
            };
            out.extend(hits.into_iter().map(|(from, to)| Hit { item, from, to, folded_ok: (to.line as usize) < shown, turn }));
        }
        out
    }

    /// Where row `row` of a hit's item (in its whole layout) is drawn now, if it shows.
    pub fn line_of(&self, hit: &Hit, row: i64) -> Option<usize> {
        let i = self.local(hit.item)?;
        let e = &self.entries[i];
        if e.place.turn.is_some() || !(e.opts.expanded || hit.folded_ok) {
            return None;
        }
        let r = usize::try_from(row).ok()?;
        (r < e.block.rows.len()).then(|| self.starts[self.flip(i)] + r)
    }

    /// A line to sort a hit by and scroll to: its own, or its turn's toggle while it is a step.
    pub fn near(&self, hit: &Hit) -> usize {
        self.line_of(hit, hit.from.line)
            .or_else(|| self.local(hit.item).and_then(|i| self.starts.get(self.flip(self.entries[i].place.turn.map_or(i, |t| t - self.base()))).copied()))
            .unwrap_or(0)
    }

    /// Unfolds what keeps a hit from showing (its folded result), and says which items it
    /// unfolded so `unreveal` can fold them again. A step's hit shows in the sidebar instead.
    pub fn reveal(&mut self, hit: &Hit) -> Vec<usize> {
        let shut = self.local(hit.item).is_some_and(|i| self.entries[i].place.turn.is_none() && !self.entries[i].opts.expanded);
        if !hit.folded_ok && shut {
            self.toggle(hit.item);
            return vec![hit.item];
        }
        Vec::new()
    }

    /// Folds again what `reveal` unfolded (what is gone or folded already is left alone).
    pub fn unreveal(&mut self, opened: &[usize]) {
        for &item in opened.iter().rev() {
            if self.local(item).is_some_and(|i| self.entries[i].opts.expanded) {
                self.toggle(item);
            }
        }
    }

    pub fn link_at(&self, line: usize, col: usize) -> Option<&Link> {
        let (i, r) = self.locate(line)?;
        let block = &self.entries[i].block;
        let idx = block.rows[r].cells.get(col)?.link?;
        block.links.get(idx as usize)
    }

    /// "Copy as patch" for an Edit / MultiEdit / Write item: a unified diff.
    pub fn patch(&self, item: usize) -> Option<String> {
        layout::patch(&self.entries.get(self.local(item)?)?.item)
    }

    /// Section 9 copy: no dead cells, soft wraps re-joined, trailing spaces trimmed, pieces one
    /// per line in the order they were made.
    pub fn copy(&self, sel: &Selection) -> String {
        sel.text(self)
    }
}

/// An item's block: its layout, or in the flow a step's (nothing, or its turn's toggle).
fn lay(item: &Item, opts: &Opts, place: &Place) -> Block {
    match place {
        Place { turn: Some(_), head: Some(t), .. } => layout::turn_block(t, opts.cols),
        Place { turn: Some(_), head: None, .. } => Block::default(),
        Place { foot: Some(f), .. } => {
            let mut b = layout(item, opts);
            if !b.rows.is_empty() {
                b.rows.extend(layout::foot_rows(f, opts.cols));
            }
            b
        }
        _ => layout(item, opts),
    }
}

/// How long step `k` took, once it is over: a call from its start to its result, a thought
/// until its full text came.
fn step_took(stamps: &[Stamp], k: usize, item: &Item) -> Option<u64> {
    let over = match item {
        Item::Tool(t) => t.result.is_some(),
        Item::Thinking { done, .. } => *done,
        _ => false,
    };
    let s = stamps.get(k)?;
    if !over || s.at <= 0 || s.end <= 0 {
        return None;
    }
    span(Some(s.at), Some(s.end))
}

/// Whether an item draws anything in a turn's steps.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Member {
    Draws,
    /// A paired or pending permission request, an empty reply, a question's or plan's own call.
    Quiet,
}

fn member(item: &Item) -> Member {
    match item {
        Item::Tool(t) if card(&t.name) => Member::Quiet,
        Item::Assistant { text, .. } if text.trim().is_empty() => Member::Quiet,
        // As `layout` draws them: nothing while pending, nor for an allowed or paired one.
        Item::Request { tool_name, tool_use_id, state, .. } => {
            let silent = *state == RequestState::Pending || (!card(tool_name) && (tool_use_id.is_some() || *state == RequestState::Allowed));
            if silent { Member::Quiet } else { Member::Draws }
        }
        _ => Member::Draws,
    }
}

/// An item `Conversation::apply` won't edit again.
fn settled(item: &Item) -> bool {
    match item {
        Item::User { .. } | Item::Compacted { .. } => true,
        Item::Assistant { done, .. } | Item::Thinking { done, .. } => *done,
        Item::Tool(t) => t.result.is_some(),
        Item::Request { state, .. } => *state != RequestState::Pending,
        #[allow(unreachable_patterns)]
        _ => false, // a variant this crate doesn't know yet: always re-checked
    }
}

/// Tests build every `Item::Request` here, so new core fields touch one place.
#[cfg(test)]
pub(crate) fn test_request(
    tool_name: &str,
    input: serde_json::Value,
    state: termcode_core::conversation::RequestState,
) -> Item {
    Item::Request {
        request_id: "r".into(),
        tool_name: tool_name.into(),
        input,
        state,
        tool_use_id: None,
        reply: None,
    }
}

/// Some laid-out rows as a selection grid (find searches them): dead cells read as `'\0'`.
struct BlockGrid<'a>(&'a [Row], usize);

impl Grid for BlockGrid<'_> {
    fn cols(&self) -> usize {
        self.1
    }

    fn row(&self, line: i64) -> Option<(Vec<char>, bool)> {
        let row = self.0.get(usize::try_from(line).ok()?)?;
        Some((row.cells.iter().map(|c| if c.dead { '\0' } else { c.ch }).collect(), row.wrapped))
    }
}

/// Dead cells read as `'\0'`, which selection skips when copying, like the second half of a wide
/// char.
impl Grid for Doc {
    fn cols(&self) -> usize {
        self.cols
    }

    fn row(&self, line: i64) -> Option<(Vec<char>, bool)> {
        let row = Doc::row(self, usize::try_from(line).ok()?)?;
        Some((
            row.cells
                .iter()
                .map(|c| if c.dead { '\0' } else { c.ch })
                .collect(),
            row.wrapped,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use termcode_core::conversation::RequestState;
    use termcode_core::select::{Piece, Pos};

    fn text(row: &Row) -> String {
        row.cells
            .iter()
            .map(|c| c.ch)
            .filter(|&c| c != '\0')
            .collect()
    }

    fn conv(items: Vec<Item>) -> Conversation {
        let mut c = Conversation::default();
        c.items = items;
        c
    }

    fn user(t: &str) -> Item {
        Item::User {
            text: t.into(),
            images: 0,
            uuid: None,
        }
    }

    fn claude(t: &str) -> Item {
        Item::Assistant {
            text: t.into(),
            done: true,
        }
    }

    fn p(line: i64, col: usize) -> Pos {
        Pos { line, col }
    }

    #[test]
    fn indents_rules_and_blank_rows() {
        let mut d = Doc::new();
        d.sync(&conv(vec![user("hi"), claude("hello there")]), 40);
        assert_eq!(d.len(), 3);
        let u = d.row(0).unwrap();
        // Your message: a grey band to the edge, beside the white line in col 0.
        assert_eq!(text(u).trim_end(), "  hi");
        assert!(u.cells[..2].iter().all(|c| c.dead) && !u.cells[2].dead);
        assert_eq!((u.cells.len(), u.cells[0].style.bg, u.cells[1].style.bg, u.cells[39].style.bg), (40, None, Some(style::YOU_BG), Some(style::YOU_BG)));
        assert_eq!(u.rule, Some((0, style::LINE_YOU)));
        assert_eq!(d.row(1), Some(&BLANK));
        assert_eq!(d.item_at(1), None);
        let a = d.row(2).unwrap();
        assert_eq!(text(a), "     ⏺ hello there");
        assert!(a.cells[..7].iter().all(|c| c.dead) && !a.cells[7].dead);
        assert_eq!(a.rule, Some((3, style::LINE_CLAUDE)));
        assert_eq!(
            (d.item_at(0), d.item_at(2), d.item_at(3)),
            (Some(0), Some(1), None)
        );
        assert_eq!(d.row(3), None);
    }

    #[test]
    fn pending_requests_take_no_rows() {
        let req = |state| test_request("Bash", serde_json::json!({}), state);
        // In the flow the request is the turn's step: a toggle, then the reply.
        let c = conv(vec![user("a"), req(RequestState::Pending), claude("b")]);
        let mut d = Doc::new();
        d.sync(&c, 40);
        assert_eq!(rows(&d), ["  a", "", "     ▸ waiting for you", "", "     ⏺ b"]);
        // In the sidebar the pending one draws nothing (its card is in the dock).
        let mut s = Doc::steps(1);
        s.sync(&c, 40);
        assert!(s.is_empty());
        s.sync(&conv(vec![user("a"), req(RequestState::Denied), claude("b")]), 40);
        assert_eq!(rows(&s), ["     ⏺ Denied: Bash({})"]);
        assert_eq!(s.item_at(0), Some(1), "conversation indices");
    }

    #[test]
    fn copy_rejoins_wraps_and_skips_dead_cells() {
        let mut d = Doc::new();
        // Claude's text column is 7..22: 15 cells. Two lines (hard break) of one paragraph.
        d.sync(
            &conv(vec![claude(
                "the quick brown fox jumps over the lazy dog  \nsecond line",
            )]),
            22,
        );
        let rows: Vec<String> = (0..d.len()).map(|l| text(d.row(l).unwrap())).collect();
        assert_eq!(
            rows,
            [
                "     ⏺ the quick ",
                "       brown fox ",
                "       jumps over the ",
                "       lazy dog",
                "       second line"
            ]
        );
        assert!(d.row(0).unwrap().wrapped && !d.row(3).unwrap().wrapped);
        let all = Selection {
            pieces: vec![Piece::Text(p(0, 0), p(4, 21))],
            lasso: vec![],
        };
        assert_eq!(
            d.copy(&all),
            "the quick brown fox jumps over the lazy dog\nsecond line"
        );
        // A rectangle over the indent and bullet copies only text cells.
        let rect = Selection {
            pieces: vec![Piece::Rect(p(0, 0), p(1, 10))],
            lasso: vec![],
        };
        assert_eq!(d.copy(&rect), "the\nbrow");
    }

    #[test]
    fn sync_relays_out_only_changed_items() {
        let mut d = Doc::new();
        let mut c = conv(vec![
            user("q"),
            Item::Assistant {
                text: "Hel".into(),
                done: false,
            },
        ]);
        d.sync(&c, 40);
        assert_eq!(d.layouts, 2);
        c.items[1] = Item::Assistant {
            text: "Hello".into(),
            done: false,
        };
        d.sync(&c, 40);
        assert_eq!(d.layouts, 3);
        d.sync(&c, 40);
        assert_eq!(d.layouts, 3);
        d.sync(&c, 50); // a resize lays everything out again
        assert_eq!(d.layouts, 5);
        c.items.pop();
        d.sync(&c, 50);
        assert_eq!(d.len(), 1);
    }

    /// A rewind cuts the list short: the Doc draws what a fresh one would (the folder kept),
    /// nothing past the new end, and grows again from there.
    #[test]
    fn sync_takes_a_shorter_list() {
        let tool = |id: &str| {
            Item::Tool(termcode_core::conversation::Tool {
                id: id.into(),
                name: "Read".into(),
                input: serde_json::json!({"file_path": "/w/src/a.rs"}),
                partial: String::new(),
                result: None,
            })
        };
        let mut c = conv(vec![user("one"), claude("1"), user("two"), tool("t1"), claude("2"), user("three"), claude("3")]);
        let mut d = Doc::new();
        d.set_cwd("/w");
        d.sync(&c, 60);
        let long = d.len();
        c.items.truncate(2);
        d.sync(&c, 60);
        let mut fresh = Doc::new();
        fresh.set_cwd("/w");
        fresh.sync(&c, 60);
        assert!(d.len() < long);
        assert_eq!(d.len(), fresh.len());
        assert!((0..d.len()).all(|l| d.row(l).map(text) == fresh.row(l).map(text)));
        assert_eq!((d.row(d.len()), d.item_at(long - 1)), (None, None), "nothing past the end");
        // Growing again after the cut: the new items, laid out fresh (the folder still applies).
        c.items.extend([user("two again"), tool("t2")]);
        d.sync(&c, 60);
        assert_eq!(d.item_at(d.len() - 1), Some(3));
        // (Its call never got a result, and Claude is idle.)
        assert_eq!(text(d.row(d.len() - 1).unwrap()), "     ▸ 1 step · 1 read · interrupted");
        let mut s = Doc::steps(3);
        s.set_cwd("/w");
        s.sync(&c, 60);
        assert_eq!(text(s.row(0).unwrap()), "     ⏺ Read(src/a.rs)", "relative to the folder");
    }

    #[test]
    fn a_delta_costs_the_same_at_any_length() {
        let mut items: Vec<Item> = (0..5000)
            .map(|i| {
                if i % 2 == 0 {
                    user(&format!("q{i}"))
                } else {
                    claude(&format!("a{i}"))
                }
            })
            .collect();
        items.push(Item::Assistant {
            text: "Str".into(),
            done: false,
        });
        let mut c = conv(items);
        let mut d = Doc::new();
        d.sync(&c, 60);
        assert_eq!((d.layouts, d.open.as_slice()), (5001, &[5000][..]));
        c.items[5000] = Item::Assistant {
            text: "Streaming".into(),
            done: false,
        };
        d.sync(&c, 60);
        // Only the open reply was looked at and laid out again.
        assert_eq!(d.layouts, 5002);
        assert_eq!(text(d.row(d.len() - 1).unwrap()), "     ⏺ Streaming");
        // Rows and items are found by binary search, blank separators included.
        let mid = d.starts[2500];
        assert_eq!((d.item_at(mid), d.item_at(mid - 1)), (Some(2500), None));
    }

    #[test]
    fn a_request_resolving_redraws_its_earlier_tool_call() {
        let tool = Item::Tool(termcode_core::conversation::Tool {
            id: "t1".into(),
            name: "Read".into(),
            input: serde_json::json!({"file_path": "/x"}),
            partial: String::new(),
            result: None,
        });
        let mut req = test_request(
            "Read",
            serde_json::json!({"file_path": "/x"}),
            RequestState::Pending,
        );
        if let Item::Request { tool_use_id, .. } = &mut req {
            *tool_use_id = Some("t1".into());
        }
        let mut c = conv(vec![tool, req]);
        let mut d = Doc::steps(0);
        d.sync(&c, 60);
        if let Item::Request { state, reply, .. } = &mut c.items[1] {
            *state = RequestState::Denied;
            *reply = Some(serde_json::json!("not that file"));
        }
        d.sync(&c, 60);
        let rows: Vec<String> = (0..d.len()).map(|l| text(d.row(l).unwrap())).collect();
        assert_eq!(
            rows,
            [
                "     ⏺ Read(/x)",
                "       ⎿  No (tell Claude what to do differently)",
                "          not that file"
            ]
        );
        // The request is settled; the tool stays open until its (error) result comes.
        assert_eq!(d.open, [0]);
    }

    #[test]
    fn claude_line_runs_through_a_turn_and_paths_show_relative() {
        let tool = |id: &str, path: &str| {
            Item::Tool(termcode_core::conversation::Tool {
                id: id.into(),
                name: "Read".into(),
                input: serde_json::json!({"file_path": path}),
                partial: String::new(),
                result: Some(termcode_core::conversation::ToolResult {
                    content: serde_json::json!("     1→x"),
                    is_error: false,
                }),
            })
        };
        let c = conv(vec![
            user("q"),
            claude("a"),
            tool("t", "/w/p/src/a.rs"),
            claude("b"),
            tool("u", "/elsewhere/b.rs"),
            claude("done"),
        ]);
        // The flow: q, blank, a, then each call's toggle between Claude's messages, all on
        // Claude's line.
        let mut f = Doc::new();
        f.sync(&c, 60);
        assert_eq!(shown(&f), ["  q", "     ⏺ a", "     ▸ 1 step · 1 read", "     ⏺ b", "     ▸ 1 step · 1 read", "     ⏺ done"]);
        assert_eq!(f.row(1).unwrap().rule, None);
        assert!((3..f.len()).step_by(2).all(|l| f.row(l).unwrap().rule == Some((3, style::LINE_CLAUDE))));
        // A toggle's steps: its call alone; Claude's messages aren't steps.
        let mut d = Doc::steps(2);
        d.set_cwd("/w/p/");
        d.sync(&c, 60);
        assert_eq!(text(d.row(0).unwrap()), "     ⏺ Read(src/a.rs)");
        assert_eq!((d.len(), d.item_at(0)), (2, Some(2)));
        // Shown relative, the link still opens the full path.
        assert_eq!(
            d.link_at(0, 12).map(|l| l.target.as_str()),
            Some("/w/p/src/a.rs")
        );
        d.set_cwd("");
        d.sync(&c, 60);
        assert_eq!(text(d.row(0).unwrap()), "     ⏺ Read(/w/p/src/a.rs)");
        let mut e = Doc::steps(4);
        e.set_cwd("/w/p/");
        e.sync(&c, 60);
        assert_eq!(text(e.row(0).unwrap()), "     ⏺ Read(/elsewhere/b.rs)");
        // A message starts no run.
        let mut m = Doc::steps(1);
        m.sync(&c, 60);
        assert!(m.is_empty());
    }

    fn call(id: &str, name: &str, arg: &str, result: Option<(&str, bool)>) -> Item {
        Item::Tool(termcode_core::conversation::Tool {
            id: id.into(),
            name: name.into(),
            input: serde_json::json!({"command": arg, "file_path": arg, "pattern": arg}),
            partial: String::new(),
            result: result.map(|(c, e)| termcode_core::conversation::ToolResult { content: serde_json::json!(c), is_error: e }),
        })
    }

    fn rows(d: &Doc) -> Vec<String> {
        (0..d.len()).map(|l| text(d.row(l).unwrap()).trim_end().to_owned()).collect()
    }

    fn think(t: &str) -> Item {
        Item::Thinking { text: t.into(), done: true }
    }

    /// Rows of the flow that aren't blank.
    fn shown(d: &Doc) -> Vec<String> {
        rows(d).into_iter().filter(|r| !r.is_empty()).collect()
    }

    #[test]
    fn kinds_count_each_kind() {
        let s = |names: &[&str]| layout::kinds(names);
        assert_eq!(s(&["Bash", "Read", "Bash", "Grep", "Bash", "Read", "Bash"]), "4 commands, 2 reads, 1 search");
        assert_eq!(s(&["Edit", "Write", "MultiEdit", "Glob"]), "3 edits, 1 search");
        assert_eq!(s(&["mcp__x__y", "Read", "Task", "Task"]), "1 read, 2 agents, 1 other");
        assert_eq!(s(&["WebFetch", "WebFetch"]), "2 fetches");
        // Claude Code's PowerShell tool (Windows) runs commands too.
        assert_eq!(s(&["PowerShell", "Bash"]), "2 commands");
        assert_eq!(s(&[]), "");
    }

    /// Claude's messages show in the flow; each run of steps between them (calls and thinking)
    /// folds into a toggle of its own. A message you send mid-turn ends the run too; a turn of
    /// only text has no toggle.
    #[test]
    fn turns_split_into_runs_of_steps_and_messages() {
        let ok = Some(("fine", false));
        let c = conv(vec![
            user("q"),
            think("plan"),
            call("a", "Bash", "ls", ok),
            claude("Now the file."),
            think("hm"),
            call("b", "Read", "/x", Some(("     1→x", false))),
            claude("All good."),
            user("and?"),
            claude("Nothing else."),
        ]);
        let mut d = Doc::new();
        d.sync(&c, 60);
        assert_eq!(shown(&d), ["  q", "     ▸ 1 step · 1 command", "     ⏺ Now the file.", "     ▸ 1 step · 1 read", "     ⏺ All good.", "  and?", "     ⏺ Nothing else."]);
        assert_eq!((d.turn(1).map(|t| t.steps), d.turn(4).map(|t| t.steps), d.turn(3), d.turn(8)), (Some(1), Some(1), None, None));
        assert_eq!((d.turn_of(2), d.turn_of(4), d.turn_of(5), d.turn_of(3), d.turn_of(6), d.turn_of(0)), (Some(1), Some(4), Some(4), None, None, None));
        // Steps take no rows; the toggle belongs to the run's first item.
        let toggle = d.turn_line(1).unwrap();
        assert_eq!((toggle, d.item_at(toggle), d.steps_at(toggle), d.steps_at(0)), (2, Some(1), Some(1), None));
        assert_eq!((d.item_at(4), d.steps_at(6), d.item_at(8)), (Some(3), Some(4), Some(6)), "the message, the second toggle, the reply");
        // Live: Claude's messages show as they come; only the run at the end is live.
        let mut c = conv(c.items[..6].to_vec());
        c.status = Status::Working;
        let mut d = Doc::new();
        d.sync(&c, 60);
        assert_eq!(shown(&d), ["  q", "     ▸ 1 step · 1 command", "     ⏺ Now the file.", "     ▸ 1 step · working…"]);
        c.items.push(Item::Assistant { text: "All".into(), done: false });
        d.sync(&c, 60);
        assert_eq!(shown(&d), ["  q", "     ▸ 1 step · 1 command", "     ⏺ Now the file.", "     ▸ 1 step · 1 read", "     ⏺ All"]);
        c.items[6] = claude("All good.");
        c.status = Status::Idle;
        d.sync(&c, 60);
        assert_eq!(shown(&d), ["  q", "     ▸ 1 step · 1 command", "     ⏺ Now the file.", "     ▸ 1 step · 1 read", "     ⏺ All good."]);
        // Sent while Claude works: a new turn, its steps a toggle of their own.
        c.status = Status::Working;
        c.items.extend([user("also this"), call("c", "Bash", "make", None)]);
        d.sync(&c, 60);
        assert_eq!(&shown(&d)[4..], ["     ⏺ All good.", "  also this", "     ▸ 1 step · running: make"]);
        // Only text: no toggle, as before (also while it streams).
        let mut c = conv(vec![user("hi"), Item::Assistant { text: "Hel".into(), done: false }]);
        c.status = Status::Working;
        let mut d = Doc::new();
        d.sync(&c, 60);
        assert_eq!(shown(&d), ["  hi", "     ⏺ Hel"]);
        // Thinking then the reply: "thought".
        let mut d = Doc::new();
        d.sync(&conv(vec![user("hi"), think("x"), claude("Hello")]), 60);
        assert_eq!(shown(&d), ["  hi", "     ▸ thought", "     ⏺ Hello"]);
        // A compaction starts a turn too.
        let mut d = Doc::new();
        d.sync(&conv(vec![call("a", "Bash", "ls", ok), Item::Compacted { trigger: None }, call("b", "Bash", "ls", ok), claude("ok")]), 60);
        assert_eq!(shown(&d), ["     ▸ 1 step · 1 command", "     ⏺ Conversation compacted", "     ▸ 1 step · 1 command", "     ⏺ ok"]);
    }

    /// The toggle's words: counts, failures (red), and how the turn stands.
    #[test]
    fn toggle_says_how_the_turn_went() {
        let ok = Some(("fine", false));
        let mut req = test_request("Bash", serde_json::json!({"command": "rm x"}), RequestState::Pending);
        if let Item::Request { tool_use_id, .. } = &mut req {
            *tool_use_id = Some("c".into());
        }
        let mut c = conv(vec![
            user("q"),
            call("a", "Bash", "cargo test", Some(("error: 1 failed", true))),
            call("b", "Edit", "/x", ok),
            Item::Tool(termcode_core::conversation::Tool {
                id: "c".into(),
                name: "Bash".into(),
                input: serde_json::json!({"command": "rm x", "description": "Remove the old build"}),
                partial: String::new(),
                result: None,
            }),
            req,
        ]);
        c.status = Status::Waiting;
        let mut d = Doc::new();
        d.sync(&c, 80);
        let toggle = |d: &Doc| text(d.row(d.turn_line(1).unwrap()).unwrap());
        assert_eq!(toggle(&d), "     ▸ 3 steps · 1 failed · waiting for you");
        // The failed count is red; the rest isn't copied.
        let row = d.row(2).unwrap();
        let at = toggle(&d).find("1 failed").unwrap();
        assert_eq!(row.cells[toggle(&d)[..at].chars().count()].style.fg, style::ERR);
        assert!(row.cells.iter().all(|c| c.dead));
        // Allowed: running, by its description.
        if let Item::Request { state, .. } = &mut c.items[4] {
            *state = RequestState::Allowed;
        }
        c.status = Status::Working;
        d.sync(&c, 80);
        assert_eq!(toggle(&d), "     ▸ 3 steps · 1 failed · running: Remove the old build");
        // Interrupted: the call never finished and Claude stopped.
        c.status = Status::Error;
        d.sync(&c, 80);
        assert_eq!(toggle(&d), "     ▸ 3 steps · 2 commands, 1 edit · 1 failed · interrupted");
        // Denied, then a reply: one more failure, not interrupted.
        if let (Item::Request { state, .. }, Item::Tool(t)) = (&mut c.items[4].clone(), &mut c.items[3]) {
            let _ = state;
            t.result = Some(termcode_core::conversation::ToolResult { content: serde_json::json!("denied"), is_error: true });
        }
        if let Item::Request { state, .. } = &mut c.items[4] {
            *state = RequestState::Denied;
        }
        c.items.push(claude("I left it."));
        c.status = Status::Idle;
        d.sync(&c, 80);
        assert_eq!(toggle(&d), "     ▸ 3 steps · 2 commands, 1 edit · 2 failed");
        assert_eq!(d.first_failed(1), Some(1));
        // A long current step is cut to stay on one row.
        let mut c = conv(vec![user("q"), call("a", "Read", &format!("/{}", "long/".repeat(30)), None)]);
        c.status = Status::Working;
        let mut d = Doc::new();
        d.sync(&c, 60);
        let t = toggle(&d);
        assert!(t.starts_with("     ▸ 1 step · running: Read /long/long/") && t.ends_with('…') && t.chars().count() == 60, "{t}");
    }

    /// A message sent while a call runs ends that turn's toggle, not the call: it still says
    /// it runs; its result makes the turn done, Claude stopping instead makes it interrupted.
    #[test]
    fn a_call_runs_on_under_a_later_message() {
        let toggle = |d: &Doc| text(d.row(d.turn_line(1).unwrap()).unwrap());
        for finish in [true, false] {
            let mut c = conv(vec![user("q"), call("a", "Bash", "make", None)]);
            c.status = Status::Working;
            let mut d = Doc::new();
            d.sync(&c, 60);
            c.items.push(user("also"));
            d.sync(&c, 60);
            assert_eq!(toggle(&d), "     ▸ 1 step · running: make");
            if finish {
                if let Item::Tool(t) = &mut c.items[1] {
                    t.result = Some(termcode_core::conversation::ToolResult { content: serde_json::json!("ok"), is_error: false });
                }
                d.sync(&c, 60);
                assert_eq!(toggle(&d), "     ▸ 1 step · 1 command");
            } else {
                c.status = Status::Idle;
                d.sync(&c, 60);
                assert_eq!(toggle(&d), "     ▸ 1 step · 1 command · interrupted");
            }
        }
    }

    #[test]
    fn steps_fold_and_unfold_in_the_sidebar() {
        let c = conv(vec![user("q"), call("a", "Bash", "seq 6", Some(("1\n2\n3\n4\n5\n6", false))), claude("x")]);
        let mut d = Doc::steps(1);
        d.sync(&c, 60);
        assert_eq!(rows(&d)[4], "          … +3 lines");
        assert!(d.clickable(0) && d.clickable(4) && !d.clickable(1));
        assert_eq!(d.click(4), Some(Click::Fold));
        assert_eq!(rows(&d).last().unwrap(), "          6");
        assert_eq!(d.click(0), Some(Click::Fold), "the head folds it again");
        assert_eq!(rows(&d)[4], "          … +3 lines");
        assert_eq!(d.click(1), None);
        // In the flow, a click on the toggle asks for the steps.
        let mut f = Doc::new();
        f.sync(&c, 60);
        assert!(f.clickable(2) && !f.clickable(0));
        assert_eq!(f.click(2), Some(Click::Steps(1)));
    }

    /// The sidebar follows a live run, newest on top, and lets go of what isn't a step: a reply
    /// starting (still empty) stays in, its words leave.
    #[test]
    fn a_live_runs_steps_grow_and_leave_claudes_words() {
        let ok = Some(("fine", false));
        let mut c = conv(vec![user("q"), call("a", "Bash", "ls", ok)]);
        c.status = Status::Working;
        let mut d = Doc::steps(1);
        d.sync(&c, 60);
        assert_eq!(rows(&d), ["     ⏺ Bash(ls)", "       ⎿  fine"]);
        c.items.push(call("b", "Bash", "pwd", None));
        d.sync(&c, 60);
        assert_eq!(rows(&d)[0], "     ⏺ Bash(pwd)", "the newest on top");
        c.items.push(Item::Assistant { text: String::new(), done: false });
        d.sync(&c, 60);
        assert_eq!(d.item_at(0), Some(2), "an empty reply draws nothing");
        c.items[3] = Item::Assistant { text: "Done here.".into(), done: false };
        d.sync(&c, 60);
        assert_eq!(d.item_at(0), Some(2), "Claude's words aren't steps");
        c.items[3] = claude("Done here.");
        c.status = Status::Idle;
        d.sync(&c, 60);
        assert_eq!((rows(&d)[0].as_str(), d.item_at(d.len() - 1)), ("     ⏺ Bash(pwd)", Some(1)));
        // Not a run's start, or gone: nothing.
        for at in [2, 3, 9] {
            let mut d = Doc::steps(at);
            d.sync(&c, 60);
            assert!(d.is_empty(), "{at}");
        }
    }

    #[test]
    fn a_later_run_in_the_same_turn_follows() {
        let ok = Some(("fine", false));
        let mut items = vec![user("q"), call("a", "Bash", "ls", ok)];
        assert_eq!(run_after(&items, 1), None, "still the last run");
        items.push(claude("Next."));
        assert_eq!(run_after(&items, 1), None, "words alone start no run");
        items.extend([think("hm"), call("b", "Bash", "make", None)]);
        assert_eq!(run_after(&items, 1), Some(3));
        items.extend([user("stop"), call("c", "Bash", "ls", ok)]);
        assert_eq!(run_after(&items, 1), None, "not past your message");
    }

    /// Thinking and an empty reply stay in a run; Claude's words end it. Only the run at the end
    /// is live; a message cut short marks the turn's last run interrupted, not the ones before.
    #[test]
    fn runs_split_only_at_claudes_words() {
        let ok = Some(("fine", false));
        let mut c = conv(vec![
            user("q"),
            claude("First."),
            think("hm"),
            Item::Assistant { text: " ".into(), done: true },
            call("a", "Bash", "ls", ok),
            claude("Then."),
            call("b", "Bash", "make", None),
        ]);
        c.status = Status::Working;
        let mut d = Doc::new();
        d.sync(&c, 60);
        assert_eq!(shown(&d), ["  q", "     ⏺ First.", "     ▸ 1 step · 1 command", "     ⏺ Then.", "     ▸ 1 step · running: make"]);
        assert_eq!((d.turn(2).map(|t| t.state.clone()), d.turn_of(3), d.turn_of(4)), (Some(TurnState::Done), Some(2), Some(2)));
        let mut s = Doc::steps(6);
        s.sync(&c, 60);
        assert_eq!((rows(&s)[0].as_str(), s.item_at(0)), ("     ⏺ Bash(make)", Some(6)));
        let mut s = Doc::steps(2);
        s.sync(&c, 60);
        assert_eq!((s.item_at(0), s.item_at(s.len() - 1)), (Some(4), Some(2)), "the call, then the thought");
        // Claude stopped: the running call's run is interrupted, the one before isn't.
        c.status = Status::Idle;
        d.sync(&c, 60);
        assert_eq!(&shown(&d)[2..], ["     ▸ 1 step · 1 command", "     ⏺ Then.", "     ▸ 1 step · 1 command · interrupted"]);
        // A reply cut short: only the last run says so.
        let mut c = conv(vec![user("q"), call("a", "Bash", "ls", ok), claude("Mid."), call("b", "Read", "/x", ok), Item::Assistant { text: "Hal".into(), done: false }]);
        let mut d = Doc::new();
        d.sync(&c, 60);
        c.status = Status::Idle;
        d.sync(&c, 60);
        assert_eq!(shown(&d), ["  q", "     ▸ 1 step · 1 command", "     ⏺ Mid.", "     ▸ 1 step · 1 read · interrupted", "     ⏺ Hal"]);
    }

    #[test]
    fn find_sees_steps_and_folded_text() {
        let c = conv(vec![
            user("Find the needle"),
            call("a", "Bash", "seq", Some(("1\n2\n3\n4\nneedle here\n6", false))),
            think("a needle in thought"),
            claude("The needle was in the output."),
        ]);
        let mut d = Doc::new();
        d.sync(&c, 60);
        let hits = d.find("needle");
        assert_eq!(hits.iter().map(|h| (h.item, h.turn)).collect::<Vec<_>>(), [(0, None), (1, Some(1)), (2, Some(1)), (3, None)]);
        assert_eq!(d.line_of(&hits[0], 0), Some(0), "your message shows");
        assert_eq!(d.line_of(&hits[3], 0), Some(4), "so does the reply");
        // A step's match isn't in the flow: it sorts and scrolls by its turn's toggle, and the
        // flow opens nothing for it.
        assert!(d.line_of(&hits[1], hits[1].from.line).is_none());
        assert_eq!(d.near(&hits[2]), 2);
        assert!(d.reveal(&hits[1]).is_empty());
        // In the sidebar's Doc the same matches show, unfolding what hides them.
        let mut s = Doc::steps(1);
        s.sync(&c, 60);
        let side = s.find("needle");
        assert_eq!(side.iter().map(|h| (h.item, h.turn)).collect::<Vec<_>>(), [(1, None), (2, None)]);
        assert!(s.line_of(&side[0], side[0].from.line).is_none(), "folded away");
        assert_eq!(s.reveal(&side[0]), [1]);
        let line = s.line_of(&side[0], side[0].from.line).unwrap();
        assert_eq!(text(s.row(line).unwrap()).trim_end(), "          needle here");
        s.unreveal(&[1]);
        assert!(s.line_of(&side[0], side[0].from.line).is_none());
        assert_eq!(s.reveal(&side[1]), [2], "the thought unfolds");
        assert!(d.find("").is_empty() && d.find("haystack").is_empty());
    }

    /// A long command shows 2 rows and "…" until its call is clicked; then all of it, a
    /// command's own lines kept.
    #[test]
    fn long_commands_show_two_rows_until_clicked() {
        let script = "python3 - <<'EOF'\nimport sys\nfor line in sys.stdin:\n    print(line.upper())\nEOF";
        let c = conv(vec![user("q"), call("a", "Bash", script, Some(("ok", false))), claude("x")]);
        let mut d = Doc::steps(1);
        d.sync(&c, 40);
        assert_eq!(rows(&d), ["     ⏺ Bash(python3 - <<'EOF' import", "       sys for line in sys.stdin:     …", "       ⎿  ok"]);
        assert!(d.clickable(0) && d.clickable(1) && !d.clickable(2));
        let all = Selection { pieces: vec![select::Piece::Text(p(0, 0), p(1, 39))], lasso: vec![] };
        assert!(!d.copy(&all).contains('…'), "the cut mark isn't copied");
        assert_eq!(d.click(1), Some(Click::Fold));
        assert_eq!(
            rows(&d),
            ["     ⏺ Bash(python3 - <<'EOF'", "       import sys", "       for line in sys.stdin:", "           print(line.upper())", "       EOF)", "       ⎿  ok"]
        );
        // Find sees the cut part, and unfolds the call for it.
        d.click(0);
        let hit = d.find("upper").remove(0);
        assert!(d.line_of(&hit, hit.from.line).is_none());
        d.reveal(&hit);
        assert_eq!(rows(&d)[d.line_of(&hit, hit.from.line).unwrap()], "           print(line.upper())");
        // A short one is left alone (and doesn't fold).
        let mut d = Doc::steps(1);
        d.sync(&conv(vec![user("q"), call("a", "Bash", "ls", Some(("ok", false)))]), 40);
        assert_eq!(rows(&d), ["     ⏺ Bash(ls)", "       ⎿  ok"]);
        assert!(!d.clickable(0));
    }

    #[test]
    fn grid_marks_dead_cells() {
        let mut d = Doc::new();
        d.sync(&conv(vec![user("ab")]), 10);
        // The grey band's fill to the edge is dead too.
        let mut row = vec!['\0', '\0', 'a', 'b'];
        row.resize(10, '\0');
        assert_eq!(Grid::row(&d, 0), Some((row, false)));
        assert_eq!(Grid::row(&d, 1), None);
        assert_eq!(Grid::row(&d, -1), None);
    }

    /// A run's time on its toggle, how long the turn worked under the reply, its background
    /// work below that, and each step's time in the Steps tab.
    #[test]
    fn timings() {
        use termcode_core::conversation::{Task, Tool, ToolResult, TurnEnd};
        let bash = |id: &str| {
            Item::Tool(Tool {
                id: id.into(),
                name: "Bash".into(),
                input: serde_json::json!({"command": "make"}),
                partial: String::new(),
                result: Some(ToolResult { content: "ok".into(), is_error: false }),
            })
        };
        let mut c = conv(vec![user("go"), bash("t1"), bash("t2"), claude("Done.")]);
        let st = |at: i64, end: i64| Stamp { at, end };
        // Sent at 1 000; the calls end at 3 500 and 65 000; the reply at 70 000.
        c.stamps = vec![st(1_000, 1_000), st(2_000, 3_500), st(4_000, 65_000), st(70_000, 70_000)];
        c.ends = vec![TurnEnd { items: 4, at: 70_200, took: None }];
        c.tasks = vec![Task {
            id: "b1".into(),
            tool_use_id: Some("t2".into()),
            description: "npm test".into(),
            kind: Some("local_bash".into()),
            background: true,
            state: TaskState::Running,
            started: std::time::Instant::now(),
            at: 64_000,
            end: 0,
            summary: None,
        }];
        let mut d = Doc::new();
        d.sync(&c, 60);
        assert_eq!(
            rows(&d),
            ["  go", "", "     ▸ 2 steps · 2 commands · 1m 4s", "", "     ⏺ Done.", "", "     ✻ Worked for 1m 9s", "       Background: npm test · still running"]
        );
        // The task ends: only its line changes.
        c.tasks[0].state = TaskState::Done;
        c.tasks[0].end = 424_000;
        d.sync(&c, 60);
        assert_eq!(rows(&d).last().unwrap(), "       Background: npm test · ran 6m 0s");
        // Claude Code's own count wins.
        c.ends[0].took = Some(68_000);
        let mut d = Doc::new();
        d.sync(&c, 60);
        assert!(rows(&d).contains(&"     ✻ Worked for 1m 8s".to_owned()));
        // The Steps tab: each call's time at its head's right edge (newest first).
        let mut s = Doc::steps(1);
        s.sync(&c, 40);
        let r = rows(&s);
        assert_eq!(r[0], format!("{:<35}1m 1s", "     ⏺ Bash(make)"));
        assert!(r.contains(&format!("{:<36}1.5s", "     ⏺ Bash(make)")), "{r:?}");
        // Without known times nothing is added.
        let mut d = Doc::new();
        d.sync(&conv(vec![user("go"), bash("t1"), claude("Done.")]), 60);
        assert_eq!(rows(&d), ["  go", "", "     ▸ 1 step · 1 command", "", "     ⏺ Done."]);
    }

    #[test]
    fn durations() {
        assert_eq!([took(400), took(8_250), took(42_900), took(252_000), took(3_900_000)], ["0.4s", "8.2s", "42s", "4m 12s", "1h 05m"]);
    }

}
