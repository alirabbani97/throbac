//! The resource viewer: what each
//! workspace's tabs use, summed over each tab's process tree (its shell or Claude and everything
//! it started), plus throbac itself (its window, terminal hosts and helpers). The app's own row
//! is set apart (a workspace can be called "throbac" too): its own heading,
//! "throbac app" with the app's icon and an edge, a tooltip saying what it counts. A line under each
//! workspace in the panel (`meters`), and the Resources pop-up: one table with one set of columns
//! (Name · PID · CPU · RAM · GPU · VRAM · Trend) where throbac, each workspace, its tabs and
//! their processes line up top to bottom. A header click sorts (again: the other way), within
//! each level; Flat lists every process in one sorted list; rows fold; a right-click on a row
//! pins it to a strip on top, on the header hides columns; workspaces and tabs also show a pin on
//! hover (filled while pinned). Figures come from `termcode_core::procs`, sampled every 2 s on a
//! thread, always: the memory guard (memguard.rs) checks each sample and leaves a heartbeat from
//! them. The summary on top adds the whole PC (CPU, each core, GPU use, its memory, temperatures)
//! from a second thread that runs only while the view shows (`pc_stream`).
//!
//! The table itself (`Tree`, `layout`, `columns`) is pure: built from a sample and a plain list
//! of workspaces and tabs, so its sorting, folding and pins are unit-tested; `view` only paints
//! what `layout` gives.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use iced::font::Weight;
use iced::widget::canvas::{self, Frame, Geometry, Path, Stroke};
use iced::widget::{Space, button, column, container, mouse_area, row, scrollable, text};
use iced::{Alignment, Background, Border, Color, Element, Font, Length, Point, Rectangle, Renderer, Theme, mouse};
use serde_json::{Value, json};
use termcode_core::procs::{GpuStat, Memory, Pc, PcSampler, Proc, Sample, Sampler, Totals};
use termcode_core::workspace::{self, Kind};

use crate::icons::{self, Icon};
use crate::memguard::Subject;
use crate::menu::{self, Entry};
use crate::terminal::FONT;
use crate::theme::{p, shape};
use crate::{App, Body, Message, UI_FONT, modal};

/// Between samples.
const EVERY: Duration = Duration::from_secs(2);

/// The app's own row: never just "throbac", which a workspace can be called too.
pub const APP_NAME: &str = "throbac app";
/// Its tooltip: what it counts.
const APP_TIP: &str = "The app itself, not a workspace: throbac's window, its terminal hosts and its helpers (the voice engine, the usage check, pop-ups, git). Your tabs are counted under their workspaces below.";

/// Samples on its own thread, every 2 s, while the subscription runs (always).
pub fn stream() -> impl iced::futures::Stream<Item = Message> {
    let (mut tx, rx) = iced::futures::channel::mpsc::channel(1);
    std::thread::spawn(move || {
        let mut sampler = Sampler::new();
        while !tx.is_closed() {
            let s = sampler.sample();
            // Full: the last one isn't drawn yet; this one is dropped.
            let _ = tx.try_send(Message::Resources(Arc::new(s)));
            std::thread::sleep(EVERY);
        }
    });
    rx
}

/// The whole PC's figures (`Pc`: CPU, each core, temperatures, graphics cards) on a thread of its
/// own, only while the view shows (main.rs subscribes then; closing it ends the thread): the first
/// 0.3 s after it opens (CPU use is between two readings), then every 2 s. nvidia-smi runs here,
/// once a reading, never on the UI thread; the memory guard's sampling (`stream`) is untouched.
pub fn pc_stream() -> impl iced::futures::Stream<Item = Message> {
    let (mut tx, rx) = iced::futures::channel::mpsc::channel(1);
    std::thread::spawn(move || {
        let mut pc = PcSampler::new();
        std::thread::sleep(Duration::from_millis(300));
        while !tx.is_closed() {
            let at = Instant::now();
            let _ = tx.try_send(Message::Pc(Arc::new(pc.read())));
            std::thread::sleep(EVERY.saturating_sub(at.elapsed()));
        }
    });
    rx
}

/// One sample, split by tab and workspace.
#[derive(Debug, Clone, Default)]
pub struct Usage {
    pub sample: Arc<Sample>,
    /// Tab id → its processes (its root first) and their sum.
    pub tabs: HashMap<u64, (Vec<u32>, Totals)>,
    pub workspaces: HashMap<u64, Totals>,
    /// throbac's own process and what it started that isn't a tab's (terminal hosts, the
    /// hidden usage Claude, pop-ups, git).
    pub own: (Vec<u32>, Totals),
}

impl Usage {
    /// `roots`: (workspace id, tab id, the tab's process id) for every running tab.
    pub fn new(sample: Arc<Sample>, roots: &[(u64, u64, u32)]) -> Usage {
        let mut tabs = HashMap::new();
        let mut workspaces: HashMap<u64, Totals> = HashMap::new();
        let mut taken = HashSet::new();
        for &(ws, tab, pid) in roots {
            let pids = sample.tree(pid);
            let t = sample.total(&pids);
            let w = workspaces.entry(ws).or_default();
            w.cpu += t.cpu;
            w.mem += t.mem;
            w.count += t.count;
            w.gpu = add(w.gpu, t.gpu, |a, b| (a + b).min(100.0));
            w.vram = add(w.vram, t.vram, |a, b| a + b);
            taken.extend(pids.iter().copied());
            tabs.insert(tab, (pids, t));
        }
        let own: Vec<u32> = sample.tree(std::process::id()).into_iter().filter(|p| !taken.contains(p)).collect();
        let own_t = sample.total(&own);
        Usage { sample, tabs, workspaces, own: (own, own_t) }
    }
}

fn add<T: Copy>(a: Option<T>, b: Option<T>, f: impl Fn(T, T) -> T) -> Option<T> {
    match (a, b) {
        (Some(a), Some(b)) => Some(f(a, b)),
        (a, b) => a.or(b),
    }
}

/// "980 MB", "1.2 GB".
pub fn bytes(n: u64) -> String {
    let mb = n as f64 / (1024.0 * 1024.0);
    if mb >= 1024.0 { format!("{:.1} GB", mb / 1024.0) } else { format!("{mb:.0} MB") }
}

/// "384M", "1.2G": a figure for a meter.
fn short(n: u64) -> String {
    let mb = n as f64 / (1024.0 * 1024.0);
    if mb >= 1024.0 { format!("{:.1}G", mb / 1024.0) } else { format!("{mb:.0}M") }
}

/// The footer's gap between figures.
const FOOT_GAP: f32 = 9.0;

/// About how wide the footer's figures are side by side: each a 13 px icon, 4 px, then its value
/// in mono 11 (about 6.7 px a character).
fn cells_width(values: &[&str]) -> f32 {
    values.iter().map(|v| 13.0 + 4.0 + v.chars().count() as f32 * 6.7 + FOOT_GAP).sum::<f32>() - FOOT_GAP
}

/// A workspace card's footer, `width` wide: how many of its tabs run on the left; on the right
/// what they use (`t`, when sampled), each a small icon and its figure (CPU, RAM, and GPU and
/// VRAM where they can be read), amber or red near the limit. When they don't all fit they
/// collapse into one CPU icon (with its figure where that fits). Hovering says it all in words.
/// It isn't a button: a double-click opens Resources (the card's `FootPress`).
pub fn footer<'a>(running: String, t: Option<Totals>, ram: u64, width: f32) -> Element<'a, Message> {
    use crate::icons::{Icon, icon};
    // Rough widths: UI 11 about 6 px a character, mono 11 about 6.7.
    let label_w = running.chars().count() as f32 * 6.0;
    let left = text(running).size(11).color(p().dim).wrapping(text::Wrapping::None);
    let Some(t) = t else {
        return row![left].width(Length::Fill).into();
    };
    let share = (ram > 0).then(|| t.mem as f64 / ram as f64);
    let tint = |f: Option<f64>| f.map_or(p().muted, |f| if f > 0.75 { level(f) } else { p().muted });
    let mut cells: Vec<(Icon, String, Color)> =
        vec![(Icon::Cpu, pct(t.cpu), tint(Some(t.cpu / 100.0))), (Icon::Ram, short(t.mem), tint(share))];
    if let Some(g) = t.gpu {
        cells.push((Icon::Gpu, pct(g), tint(Some(g / 100.0))));
    }
    if let Some(v) = t.vram {
        cells.push((Icon::Vram, short(v), p().muted));
    }
    let room = width - label_w - 12.0;
    let values: Vec<&str> = cells.iter().map(|c| c.1.as_str()).collect();
    let all = cells_width(&values);
    let cell = |(which, value, colour): (Icon, String, Color)| -> Element<'a, Message> {
        row![icon(which, 13.0, p().dim), text(value).size(11).font(FONT).color(colour).wrapping(text::Wrapping::None)]
            .spacing(4)
            .align_y(Alignment::Center)
            .into()
    };
    let stats: Element<'a, Message> = if all <= room {
        iced::widget::Row::with_children(cells.into_iter().map(cell)).spacing(FOOT_GAP).align_y(Alignment::Center).into()
    } else {
        // Too narrow for them all: the CPU icon, with its figure when that fits.
        let cpu = cells.swap_remove(0);
        if cells_width(&[cpu.1.as_str()]) <= room { cell(cpu) } else { icon(Icon::Cpu, 13.0, cpu.2) }
    };
    let words = format!(
        "This workspace's tabs: CPU {} · RAM {}{} · GPU {} · VRAM {}\nThe throbac app itself is listed apart in Resources\nDouble-click for Resources",
        pct(t.cpu),
        short(t.mem),
        share.map_or(String::new(), |f| format!(" ({:.0}% of this PC)", f * 100.0)),
        t.gpu.map_or_else(|| "not read".to_owned(), pct),
        t.vram.map_or_else(|| "not read".to_owned(), short)
    );
    row![left, Space::new().width(Length::Fill), crate::path_tip(stats, words)].align_y(Alignment::Center).width(Length::Fill).into()
}

/// One meter: "CPU      12%" over a 3px bar filled to `frac` (amber past 75%, red past 90%).
fn meter<'a>(label: &'static str, value: String, frac: Option<f64>) -> Element<'a, Message> {
    gauge(label, figure(value, p().muted), bar(frac))
}

/// A meter's figure, in the mono font.
fn figure<'a>(value: String, colour: Color) -> Element<'a, Message> {
    text(value).size(10.5).font(FONT).color(colour).wrapping(text::Wrapping::None).into()
}

/// A meter's parts: the label, the figure at the right end, and what goes under (its bar).
fn gauge<'a>(label: &'static str, value: Element<'a, Message>, under: Element<'a, Message>) -> Element<'a, Message> {
    let head = row![
        text(label).size(9.5).font(Font { weight: Weight::Semibold, ..UI_FONT }).color(p().dim),
        Space::new().width(Length::Fill),
        value
    ]
    .align_y(Alignment::Center);
    column![head, under].spacing(3).width(Length::FillPortion(1)).into()
}

/// A bar's colour at `f` of its whole: amber past 75%, red past 90%.
fn level(f: f64) -> Color {
    if f > 0.9 {
        p().err
    } else if f > 0.75 {
        p().warn
    } else {
        p().muted
    }
}

/// A meter's 3px bar filled to `frac` (None: no bar, the room kept).
fn bar<'a>(frac: Option<f64>) -> Element<'a, Message> {
    match frac {
        None => Space::new().height(3).into(),
        Some(f) => {
            let f = f.clamp(0.0, 1.0);
            let colour = level(f);
            let filled = (f * 1000.0).round() as u16;
            let part =
                |portion: u16, c: Color| container(Space::new()).width(Length::FillPortion(portion)).height(3).style(move |_| fill(c));
            let track = match filled {
                0 => row![part(1, p().border_hi)],
                1000.. => row![part(1, colour)],
                n => row![part(n, colour), part(1000 - n, p().border_hi)],
            };
            container(track)
                .clip(true)
                .style(|_| container::Style { border: Border { radius: 1.5.into(), ..Border::default() }, ..Default::default() })
                .into()
        }
    }
}

fn pct(v: f64) -> String {
    if v > 0.0 && v < 1.0 { "<1%".to_owned() } else { format!("{v:.0}%") }
}

// ---- The table: columns, rows, prefs -------------------------------------------------------

/// A column of the table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Col {
    Name,
    Pid,
    Cpu,
    Ram,
    Gpu,
    Vram,
    Trend,
}

impl Col {
    /// The columns after Name, in order; each can be hidden.
    pub const FIGURES: [Col; 6] = [Col::Pid, Col::Cpu, Col::Ram, Col::Gpu, Col::Vram, Col::Trend];

    fn key(self) -> &'static str {
        match self {
            Col::Name => "name",
            Col::Pid => "pid",
            Col::Cpu => "cpu",
            Col::Ram => "ram",
            Col::Gpu => "gpu",
            Col::Vram => "vram",
            Col::Trend => "trend",
        }
    }

    fn from_key(k: &str) -> Option<Col> {
        [Col::Name].into_iter().chain(Col::FIGURES).find(|c| c.key() == k)
    }

    pub fn label(self) -> &'static str {
        match self {
            Col::Name => "Name",
            Col::Pid => "PID",
            Col::Cpu => "CPU",
            Col::Ram => "RAM",
            Col::Gpu => "GPU",
            Col::Vram => "VRAM",
            Col::Trend => "Trend",
        }
    }

    /// Its fixed width (Name takes what is left).
    fn width(self) -> f32 {
        match self {
            Col::Name => 0.0,
            Col::Pid => 60.0,
            Col::Cpu | Col::Gpu => 50.0,
            Col::Ram | Col::Vram => 72.0,
            Col::Trend => TREND_W,
        }
    }

    /// The header's tooltip: what the figure is.
    fn tip(self) -> &'static str {
        match self {
            Col::Name => "The throbac app itself, then each workspace, its tabs and their processes",
            Col::Pid => "Process id (a tab's: its shell or Claude)",
            Col::Cpu => "Share of the whole PC, all cores together, over the last 2 s",
            Col::Ram if cfg!(windows) => "Private memory: what the process holds for itself",
            Col::Ram => "Resident memory: what the process holds in RAM now",
            Col::Gpu => "The busiest GPU engine's use",
            Col::Vram => "Dedicated GPU memory",
            Col::Trend => "RAM over the last 2 minutes (not sortable)",
        }
    }

    /// The first click on a column: figures biggest first, names and ids from the top.
    fn first_desc(self) -> bool {
        !matches!(self, Col::Name | Col::Pid)
    }
}

/// A row of the table: throbac, a workspace, a tab, a process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RowId {
    Termcode,
    Ws(u64),
    Tab(u64),
    Proc(u32),
}

impl RowId {
    /// Workspaces and tabs as kept in the store; processes are pinned for this run only.
    fn to_value(self) -> Option<Value> {
        match self {
            RowId::Ws(id) => Some(json!({"ws": id})),
            RowId::Tab(id) => Some(json!({"tab": id})),
            RowId::Termcode | RowId::Proc(_) => None,
        }
    }

    fn from_value(v: &Value) -> Option<RowId> {
        v["ws"].as_u64().map(RowId::Ws).or_else(|| v["tab"].as_u64().map(RowId::Tab))
    }

    /// The last tie-break, so equal rows keep their places.
    fn order(self) -> u64 {
        match self {
            RowId::Termcode => 0,
            RowId::Ws(id) | RowId::Tab(id) => id,
            RowId::Proc(pid) => pid.into(),
        }
    }
}

/// What the view remembers between runs (in the store, beside the sidebar's): the sort, the
/// columns hidden by hand, Flat, Hide idle, and the pinned rows (processes too while running,
/// but only workspaces and tabs are saved).
#[derive(Debug, Clone, PartialEq)]
pub struct Prefs {
    pub sort: Col,
    pub desc: bool,
    pub hidden: Vec<Col>,
    pub flat: bool,
    pub hide_idle: bool,
    /// In the order pinned.
    pub pins: Vec<RowId>,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs { sort: Col::Ram, desc: true, hidden: Vec::new(), flat: false, hide_idle: false, pins: Vec::new() }
    }
}

impl Prefs {
    pub fn to_value(&self) -> Value {
        json!({
            "sort": self.sort.key(),
            "desc": self.desc,
            "hidden": self.hidden.iter().map(|c| c.key()).collect::<Vec<_>>(),
            "flat": self.flat,
            "hide_idle": self.hide_idle,
            "pins": self.pins.iter().filter_map(|id| id.to_value()).collect::<Vec<_>>(),
        })
    }

    /// Lenient: anything missing or odd keeps its default.
    pub fn from_value(v: &Value) -> Prefs {
        let d = Prefs::default();
        let sort = v["sort"].as_str().and_then(Col::from_key).filter(|c| *c != Col::Trend).unwrap_or(d.sort);
        let mut hidden: Vec<Col> = Vec::new();
        for c in v["hidden"].as_array().into_iter().flatten().filter_map(|k| k.as_str().and_then(Col::from_key)) {
            if c != Col::Name && !hidden.contains(&c) {
                hidden.push(c);
            }
        }
        let mut pins: Vec<RowId> = Vec::new();
        for id in v["pins"].as_array().into_iter().flatten().filter_map(RowId::from_value) {
            if !pins.contains(&id) {
                pins.push(id);
            }
        }
        Prefs {
            sort,
            desc: v["desc"].as_bool().unwrap_or_else(|| sort.first_desc()),
            hidden,
            flat: v["flat"].as_bool().unwrap_or(d.flat),
            hide_idle: v["hide_idle"].as_bool().unwrap_or(d.hide_idle),
            pins,
        }
    }

    /// A header click: sort by `c`, or the other way when it already is.
    pub fn sort_by(&mut self, c: Col) {
        if c == Col::Trend {
            return;
        }
        if self.sort == c {
            self.desc = !self.desc;
        } else {
            self.sort = c;
            self.desc = c.first_desc();
        }
    }

    pub fn toggle_pin(&mut self, id: RowId) {
        match self.pins.iter().position(|x| *x == id) {
            Some(i) => {
                self.pins.remove(i);
            }
            None => self.pins.push(id),
        }
    }

    pub fn toggle_column(&mut self, c: Col) {
        match self.hidden.iter().position(|x| *x == c) {
            Some(i) => {
                self.hidden.remove(i);
            }
            None if c != Col::Name => self.hidden.push(c),
            None => {}
        }
    }
}

/// The figure columns shown, in order: those not hidden by hand, less GPU and VRAM while no
/// process has those figures (Linux today; Windows before its second sample for GPU).
pub fn columns(hidden: &[Col], gpu: bool, vram: bool) -> Vec<Col> {
    Col::FIGURES
        .into_iter()
        .filter(|c| !hidden.contains(c))
        .filter(|c| match c {
            Col::Gpu => gpu,
            Col::Vram => vram,
            _ => true,
        })
        .collect()
}

/// Samples kept per row: 2 minutes, one every 2 s.
pub const TREND: usize = 60;

/// Each row's memory over the last `TREND` samples, for its sparkline. Rows that leave a sample
/// are dropped with their history, so it never grows past the rows on screen.
#[derive(Debug, Default)]
pub struct History {
    rows: HashMap<RowId, Ring>,
}

#[derive(Debug)]
struct Ring {
    /// A process's name: a pid the OS has handed to another program starts afresh.
    name: String,
    mem: VecDeque<u64>,
}

impl History {
    /// One sample: (row, its process's name or "", its memory).
    pub fn push(&mut self, now: &[(RowId, &str, u64)]) {
        let present: HashSet<RowId> = now.iter().map(|r| r.0).collect();
        self.rows.retain(|id, _| present.contains(id));
        for &(id, name, mem) in now {
            let r = self.rows.entry(id).or_insert_with(|| Ring { name: name.to_owned(), mem: VecDeque::with_capacity(TREND) });
            if r.name != name {
                r.name = name.to_owned();
                r.mem.clear();
            }
            if r.mem.len() == TREND {
                r.mem.pop_front();
            }
            r.mem.push_back(mem);
        }
    }

    pub fn get(&self, id: RowId) -> Option<&VecDeque<u64>> {
        self.rows.get(&id).map(|r| &r.mem)
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.rows.len()
    }
}

/// A sparkline's points, 0 (low) to 1 (high): from the window's lowest figure to its highest,
/// but never over a span under a tenth of the highest, so a steady figure's small changes draw a
/// flat line near the top and real growth climbs.
pub fn spark(vals: &VecDeque<u64>) -> Vec<f32> {
    let (Some(&lo), Some(&hi)) = (vals.iter().min(), vals.iter().max()) else { return Vec::new() };
    let span = (hi - lo).max(hi / 10).max(1) as f64;
    let base = hi as f64 - span;
    vals.iter().map(|&v| ((v as f64 - base) / span) as f32).collect()
}

/// What a tab row offers besides Pin: Sleep (a running Chat tab) or Stop… (a running shell or
/// Native tab; asks first).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabAct {
    Sleep,
    Stop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabState {
    Running,
    Asleep,
    NotRunning,
}

/// A tab as the table lists it.
#[derive(Debug, Clone)]
pub struct TabIn {
    pub id: u64,
    pub name: String,
    pub claude: bool,
    pub state: TabState,
    pub act: Option<TabAct>,
    /// The memory guard has warned about it.
    pub warned: bool,
}

/// An open workspace and all its tabs, in the panel's order.
#[derive(Debug, Clone)]
pub struct WsIn {
    pub id: u64,
    pub name: String,
    pub tabs: Vec<TabIn>,
}

/// What a row is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum What {
    Termcode,
    Ws,
    Tab { claude: bool, act: Option<TabAct> },
    Proc,
}

/// A row's figures (None: blank, as an idle tab's or a workspace's PID).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Fig {
    pub pid: Option<u32>,
    pub cpu: Option<f64>,
    pub mem: Option<u64>,
    pub gpu: Option<f64>,
    pub vram: Option<u64>,
}

impl Fig {
    fn of(t: &Totals, pid: Option<u32>) -> Fig {
        Fig { pid, cpu: Some(t.cpu), mem: Some(t.mem), gpu: t.gpu, vram: t.vram }
    }

    fn proc(pid: u32, p: &Proc) -> Fig {
        Fig { pid: Some(pid), cpu: Some(p.cpu), mem: Some(p.mem), gpu: p.gpu, vram: p.vram }
    }

    /// The figure in `c` as shown ("12%", "386 MB"): rows sort by what they show, so two that
    /// look equal don't swap places every sample.
    fn rank(&self, c: Col) -> Option<f64> {
        let pct = |v: f64| {
            if v <= 0.0 {
                0.0
            } else if v < 1.0 {
                0.5
            } else {
                v.round()
            }
        };
        let size = |n: u64| {
            let mb = n as f64 / (1024.0 * 1024.0);
            if mb >= 1024.0 { (mb / 102.4).round() * 102.4 } else { mb.round() }
        };
        match c {
            Col::Pid => self.pid.map(f64::from),
            Col::Cpu => self.cpu.map(pct),
            Col::Ram => self.mem.map(size),
            Col::Gpu => self.gpu.map(pct),
            Col::Vram => self.vram.map(size),
            Col::Name | Col::Trend => None,
        }
    }

    /// The cell's text.
    fn show(&self, c: Col) -> String {
        match c {
            Col::Pid => self.pid.map(|p| p.to_string()),
            Col::Cpu => self.cpu.map(pct),
            Col::Ram => self.mem.map(bytes),
            Col::Gpu => self.gpu.map(pct),
            Col::Vram => self.vram.map(bytes),
            Col::Name | Col::Trend => None,
        }
        .unwrap_or_default()
    }
}

/// A row and the rows under it.
#[derive(Debug, Clone)]
pub struct Node {
    pub id: RowId,
    pub what: What,
    pub name: String,
    /// A tab's number among tabs of the same name in its workspace.
    pub num: Option<usize>,
    /// "asleep", "not running": a tab (or a workspace) with nothing running.
    pub idle: Option<&'static str>,
    pub fig: Fig,
    /// Where it belongs, shown in Flat and the pinned strip: "throbac app", "my-app · main".
    pub owner: String,
    /// The memory guard has warned about it.
    pub warned: bool,
    pub kids: Vec<Node>,
}

impl Node {
    /// "main #2".
    fn label(&self) -> String {
        match self.num {
            Some(k) => format!("{} #{k}", self.name),
            None => self.name.clone(),
        }
    }

    fn find(&self, id: RowId) -> Option<&Node> {
        if self.id == id {
            return Some(self);
        }
        self.kids.iter().find_map(|k| k.find(id))
    }
}

/// For each name, its number among equal names (1, 2, …), or None when it's the only one.
pub fn numbers(names: &[&str]) -> Vec<Option<usize>> {
    let mut count: HashMap<&str, usize> = HashMap::new();
    for n in names {
        *count.entry(n).or_default() += 1;
    }
    let mut seen: HashMap<&str, usize> = HashMap::new();
    names
        .iter()
        .map(|n| {
            (count[n] > 1).then(|| {
                let k = seen.entry(n).or_default();
                *k += 1;
                *k
            })
        })
        .collect()
}

/// Names in any case, without allocating.
fn by_name(a: &str, b: &str) -> Ordering {
    a.chars().flat_map(char::to_lowercase).cmp(b.chars().flat_map(char::to_lowercase))
}

/// `a` before `b` by `col` (reversed when `desc`). Rows without that figure come last either
/// way; ties go by name, number, then id, so equal rows keep their places between samples.
fn order(a: &Node, b: &Node, col: Col, desc: bool) -> Ordering {
    let by = match col {
        Col::Name => by_name(&a.name, &b.name),
        Col::Trend => Ordering::Equal,
        _ => match (a.fig.rank(col), b.fig.rank(col)) {
            (Some(x), Some(y)) => x.total_cmp(&y),
            (Some(_), None) => return Ordering::Less,
            (None, Some(_)) => return Ordering::Greater,
            (None, None) => Ordering::Equal,
        },
    };
    let by = if desc { by.reverse() } else { by };
    by.then_with(|| by_name(&a.name, &b.name)).then_with(|| a.num.cmp(&b.num)).then_with(|| a.id.order().cmp(&b.id.order()))
}

/// The whole table before sorting and folding: throbac (with its own processes) and each open
/// workspace (its tabs, their processes).
#[derive(Debug, Clone)]
pub struct Tree {
    pub own: Node,
    pub ws: Vec<Node>,
}

impl Tree {
    pub fn new(u: &Usage, ws: &[WsIn], own_warned: bool) -> Tree {
        let s = &u.sample;
        let procs = |pids: &[u32], owner: &str| -> Vec<Node> {
            pids.iter()
                .filter_map(|&pid| {
                    let pr = s.procs.get(&pid)?;
                    Some(Node {
                        id: RowId::Proc(pid),
                        what: What::Proc,
                        name: pr.name.clone(),
                        num: None,
                        idle: None,
                        fig: Fig::proc(pid, pr),
                        owner: owner.to_owned(),
                        warned: false,
                        kids: Vec::new(),
                    })
                })
                .collect()
        };
        let own = Node {
            id: RowId::Termcode,
            what: What::Termcode,
            name: APP_NAME.into(),
            num: None,
            idle: None,
            fig: Fig::of(&u.own.1, u.own.0.first().copied()),
            owner: String::new(),
            warned: own_warned,
            kids: procs(&u.own.0, APP_NAME),
        };
        let ws = ws
            .iter()
            .map(|w| {
                let nums = numbers(&w.tabs.iter().map(|t| t.name.as_str()).collect::<Vec<_>>());
                let tabs: Vec<Node> = w
                    .tabs
                    .iter()
                    .zip(nums)
                    .map(|(t, num)| {
                        let used = u.tabs.get(&t.id).filter(|(pids, _)| t.state == TabState::Running && !pids.is_empty());
                        let label = match num {
                            Some(k) => format!("{} #{k}", t.name),
                            None => t.name.clone(),
                        };
                        let idle = match t.state {
                            TabState::Running => None,
                            TabState::Asleep => Some("asleep"),
                            TabState::NotRunning => Some("not running"),
                        };
                        Node {
                            id: RowId::Tab(t.id),
                            what: What::Tab { claude: t.claude, act: t.act },
                            name: t.name.clone(),
                            num,
                            idle,
                            fig: used.map(|(pids, tot)| Fig::of(tot, pids.first().copied())).unwrap_or_default(),
                            owner: w.name.clone(),
                            warned: t.warned,
                            kids: used.map(|(pids, _)| procs(pids, &format!("{} · {label}", w.name))).unwrap_or_default(),
                        }
                    })
                    .collect();
                let running = tabs.iter().any(|t| t.idle.is_none());
                Node {
                    id: RowId::Ws(w.id),
                    what: What::Ws,
                    name: w.name.clone(),
                    num: None,
                    idle: (!running).then_some("not running"),
                    fig: u.workspaces.get(&w.id).filter(|_| running).map(|t| Fig::of(t, None)).unwrap_or_default(),
                    owner: String::new(),
                    warned: false,
                    kids: tabs,
                }
            })
            .collect();
        Tree { own, ws }
    }

    /// Each level sorted on its own: workspaces by their totals, tabs within their workspace,
    /// processes within their tab (throbac stays first, its processes sorted too).
    pub fn sort(&mut self, col: Col, desc: bool) {
        fn level(nodes: &mut [Node], col: Col, desc: bool) {
            nodes.sort_by(|a, b| order(a, b, col, desc));
            for n in nodes {
                level(&mut n.kids, col, desc);
            }
        }
        level(&mut self.own.kids, col, desc);
        level(&mut self.ws, col, desc);
    }

    pub fn find(&self, id: RowId) -> Option<&Node> {
        self.own.find(id).or_else(|| self.ws.iter().find_map(|w| w.find(id)))
    }

    /// Every row with rows under it (Collapse all folds these).
    pub fn groups(&self) -> HashSet<RowId> {
        fn walk(n: &Node, out: &mut HashSet<RowId>) {
            if !n.kids.is_empty() {
                out.insert(n.id);
                for k in &n.kids {
                    walk(k, out);
                }
            }
        }
        let mut out = HashSet::new();
        walk(&self.own, &mut out);
        for w in &self.ws {
            walk(w, &mut out);
        }
        out
    }

    /// Every process row: throbac's, then each tab's.
    fn procs(&self) -> impl Iterator<Item = &Node> {
        self.own.kids.iter().chain(self.ws.iter().flat_map(|w| &w.kids).flat_map(|t| &t.kids))
    }

    /// Whether any process has a GPU figure, a VRAM figure.
    pub fn gpu_figures(&self) -> (bool, bool) {
        self.procs().fold((false, false), |(g, v), n| (g || n.fig.gpu.is_some(), v || n.fig.vram.is_some()))
    }
}

/// One row on screen.
#[derive(Debug, Clone, Copy)]
pub struct Line<'a> {
    pub node: &'a Node,
    /// Its level in the tree (0 in Flat and the pinned strip).
    pub depth: usize,
    /// Some(open) when rows sit under it.
    pub fold: Option<bool>,
    /// Shows where it belongs (Flat, the pinned strip).
    pub owner: bool,
}

/// The rows from top to bottom: the pinned strip (in the order pinned, whatever the sort) and
/// the body (the sorted tree as folded, idle tabs left out with Hide idle; or with Flat, every
/// process in one sorted list).
#[derive(Debug)]
pub struct Layout<'a> {
    pub pinned: Vec<Line<'a>>,
    pub body: Vec<Line<'a>>,
}

/// `t` sorted already (`Tree::sort`).
pub fn layout<'a>(t: &'a Tree, prefs: &Prefs, folded: &HashSet<RowId>) -> Layout<'a> {
    let pinned = prefs.pins.iter().filter_map(|&id| t.find(id)).map(|node| Line { node, depth: 0, fold: None, owner: true }).collect();
    let mut body = Vec::new();
    if prefs.flat {
        let mut all: Vec<&Node> = t.procs().collect();
        all.sort_by(|a, b| order(a, b, prefs.sort, prefs.desc));
        body.extend(all.into_iter().map(|node| Line { node, depth: 0, fold: None, owner: true }));
    } else {
        fn push<'a>(body: &mut Vec<Line<'a>>, node: &'a Node, depth: usize, folded: &HashSet<RowId>, hide_idle: bool) {
            if hide_idle && node.idle.is_some() {
                return;
            }
            let open = !folded.contains(&node.id);
            body.push(Line { node, depth, fold: (!node.kids.is_empty()).then_some(open), owner: false });
            if open {
                for k in &node.kids {
                    push(body, k, depth + 1, folded, hide_idle);
                }
            }
        }
        push(&mut body, &t.own, 0, folded, prefs.hide_idle);
        for w in &t.ws {
            push(&mut body, w, 0, folded, prefs.hide_idle);
        }
    }
    Layout { pinned, body }
}

// ---- State and messages --------------------------------------------------------------------

/// The view's state in the app: its prefs, what is folded (this run), the End question, the row
/// under the pointer, each row's trend, the PC's memory, and command lines read on hover.
#[derive(Debug, Default)]
pub struct Table {
    pub prefs: Prefs,
    pub folded: HashSet<RowId>,
    /// The process whose End is being asked about ("End?").
    pub ask: Option<u32>,
    pub hover: Option<RowId>,
    pub history: History,
    /// The PC's memory at the last sample (the summary strip).
    pub memory: Option<Memory>,
    /// The whole PC's last reading while the view shows (`pc_stream`; cleared on opening).
    pub pc: Option<Arc<Pc>>,
    /// Linux: a process's command line, read the first time its row is hovered (None: none
    /// readable); dropped when it ends.
    cmd: HashMap<u32, Option<String>>,
}

#[derive(Debug, Clone)]
pub enum Msg {
    /// A header click.
    Sort(Col),
    /// ▾ / ▸ on a row.
    Fold(RowId),
    /// Collapse all (true) / Expand all.
    FoldAll(bool),
    Flat,
    HideIdle,
    /// Show or hide a column (the header's menu).
    Column(Col),
    /// Right-clicks: the header, a row.
    HeaderMenu,
    RowMenu(RowId),
    Pin(RowId),
    Hover(RowId),
    Unhover(RowId),
}

/// The running tabs' roots for `Usage::new`: (workspace, tab, root pid). A sleeping or ended
/// Chat tab has none: its Claude has exited, and its old pid may already be another program's.
pub fn roots(app: &App) -> Vec<(u64, u64, u32)> {
    app.store
        .workspaces
        .iter()
        .flat_map(|w| w.tabs.iter().map(move |t| (w.id, t.id)))
        .filter_map(|(ws, tab)| {
            let pid = match &app.tabs.iter().find(|t| t.id == tab)?.body {
                Body::Term(t) => t.pid()?,
                Body::Chat(s) if s.asleep || s.chat.exited.is_some() => return None,
                Body::Chat(s) => s.chat.pid(),
            };
            Some((ws, tab, pid))
        })
        .collect()
}

/// After each sample (`app.resources` is the new one): each row's memory into its trend (rows
/// gone are dropped), and pins, the End question and command lines of ended processes let go;
/// pins of deleted workspaces and tabs too (saved).
pub fn sampled(app: &mut App, memory: Option<Memory>) {
    app.res.memory = memory;
    let Some(u) = &app.resources else { return };
    let mut now: Vec<(RowId, &str, u64)> = vec![(RowId::Termcode, "", u.own.1.mem)];
    now.extend(u.workspaces.iter().map(|(&ws, t)| (RowId::Ws(ws), "", t.mem)));
    now.extend(u.tabs.iter().filter(|(_, (pids, _))| !pids.is_empty()).map(|(&tab, (_, t))| (RowId::Tab(tab), "", t.mem)));
    for &pid in u.own.0.iter().chain(u.tabs.values().flat_map(|(pids, _)| pids)) {
        if let Some(pr) = u.sample.procs.get(&pid) {
            now.push((RowId::Proc(pid), pr.name.as_str(), pr.mem));
        }
    }
    app.res.history.push(&now);
    let alive = |pid: u32| u.sample.procs.contains_key(&pid);
    app.res.cmd.retain(|pid, _| alive(*pid));
    if app.res.ask.is_some_and(|pid| !alive(pid)) {
        app.res.ask = None;
    }
    let store = &app.store;
    let known = |id: &RowId| match *id {
        RowId::Proc(pid) => alive(pid),
        RowId::Ws(ws) => store.workspaces.iter().any(|w| w.id == ws),
        RowId::Tab(tab) => store.workspaces.iter().flat_map(|w| &w.tabs).any(|t| t.id == tab),
        RowId::Termcode => true,
    };
    let saved = app.res.prefs.pins.iter().filter(|id| id.to_value().is_some()).count();
    app.res.prefs.pins.retain(known);
    if app.res.prefs.pins.iter().filter(|id| id.to_value().is_some()).count() != saved {
        app.save();
    }
}

/// The open workspaces and all their tabs, named as the panel names them, with each tab's state.
fn inputs(app: &App) -> Vec<WsIn> {
    let home = modal::home();
    app.store
        .workspaces
        .iter()
        .filter(|w| w.state == workspace::State::Open)
        .map(|w| WsIn {
            id: w.id,
            name: w.name.clone(),
            tabs: w
                .tabs
                .iter()
                .map(|t| {
                    let claude = matches!(t.kind, Kind::Claude(_));
                    let (state, act) = match app.tabs.iter().find(|r| r.id == t.id).map(|r| &r.body) {
                        None => (TabState::NotRunning, None),
                        Some(Body::Chat(s)) if s.asleep => (TabState::Asleep, None),
                        Some(Body::Chat(s)) if s.chat.exited.is_some() => (TabState::NotRunning, None),
                        Some(Body::Chat(_)) => (TabState::Running, Some(TabAct::Sleep)),
                        Some(Body::Term(_)) => (TabState::Running, Some(TabAct::Stop)),
                    };
                    let name = crate::tab_name(t, &home);
                    let name = if name.trim().is_empty() { (if claude { "Claude" } else { "shell" }).to_owned() } else { name };
                    TabIn { id: t.id, name, claude, state, act, warned: app.mem.watch.warned(Subject::Tab(t.id)) }
                })
                .collect(),
        })
        .collect()
}

/// The table as it stands, sorted: None before the first sample.
fn tree(app: &App) -> Option<Tree> {
    let u = app.resources.as_ref()?;
    let mut t = Tree::new(u, &inputs(app), app.mem.watch.warned(Subject::Termcode));
    t.sort(app.res.prefs.sort, app.res.prefs.desc);
    Some(t)
}

pub fn update(app: &mut App, m: Msg) -> iced::Task<Message> {
    match m {
        Msg::Sort(c) => {
            app.res.prefs.sort_by(c);
            app.save();
        }
        Msg::Fold(id) => {
            if !app.res.folded.remove(&id) {
                app.res.folded.insert(id);
            }
        }
        Msg::FoldAll(fold) => {
            let folded = if fold { tree(app).map(|t| t.groups()).unwrap_or_default() } else { HashSet::new() };
            app.res.folded = folded;
        }
        Msg::Flat => {
            app.res.prefs.flat = !app.res.prefs.flat;
            app.save();
        }
        Msg::HideIdle => {
            app.res.prefs.hide_idle = !app.res.prefs.hide_idle;
            app.save();
        }
        Msg::Column(c) => {
            app.res.prefs.toggle_column(c);
            app.save();
        }
        Msg::Pin(id) => {
            app.res.prefs.toggle_pin(id);
            if id.to_value().is_some() {
                app.save();
            }
        }
        Msg::Hover(id) => {
            app.res.hover = Some(id);
            if let RowId::Proc(pid) = id {
                app.res.cmd.entry(pid).or_insert_with(|| termcode_core::procs::cmdline(pid));
            }
        }
        Msg::Unhover(id) => {
            if app.res.hover == Some(id) {
                app.res.hover = None;
            }
        }
        Msg::HeaderMenu => {
            let (gpu, vram) = tree(app).map_or((false, false), |t| t.gpu_figures());
            let mut entries = vec![Entry::Head("Columns".into())];
            for c in Col::FIGURES {
                let none = (c == Col::Gpu && !gpu) || (c == Col::Vram && !vram);
                entries.push(if none {
                    Entry::item(c.label(), "none here", None)
                } else {
                    Entry::item(c.label(), if app.res.prefs.hidden.contains(&c) { "" } else { "✔" }, Some(Message::ResView(Msg::Column(c))))
                });
            }
            app.overlay = Some(menu::Menu::at_pointer(entries));
        }
        Msg::RowMenu(id) => {
            let Some(t) = tree(app) else { return iced::Task::none() };
            let Some(n) = t.find(id) else { return iced::Task::none() };
            let pinned = app.res.prefs.pins.contains(&id);
            let mut entries = vec![Entry::item(if pinned { "Unpin" } else { "Pin to top" }, "", Some(Message::ResView(Msg::Pin(id))))];
            if !n.kids.is_empty() && !app.res.prefs.flat {
                let open = !app.res.folded.contains(&id);
                entries.push(Entry::item(if open { "Collapse" } else { "Expand" }, "", Some(Message::ResView(Msg::Fold(id)))));
            }
            match (n.id, n.what) {
                (RowId::Tab(tab), What::Tab { act: Some(TabAct::Sleep), .. }) => {
                    entries.push(Entry::Sep);
                    entries.push(Entry::item("Sleep", "closes its Claude, keeps the chat", Some(Message::GuardSleep(tab))));
                }
                (RowId::Tab(tab), What::Tab { act: Some(TabAct::Stop), .. }) => {
                    entries.push(Entry::Sep);
                    entries.push(Entry::danger("Stop…", "", Some(Message::GuardStopAsk(tab))));
                }
                (RowId::Proc(pid), _) if pid != std::process::id() => {
                    entries.push(Entry::Sep);
                    entries.push(Entry::danger("End process", "asks first", Some(Message::EndAsk(pid))));
                }
                _ => {}
            }
            app.overlay = Some(menu::Menu::at_pointer(entries));
        }
    }
    iced::Task::none()
}

// ---- The view ------------------------------------------------------------------------------

/// Gaps between cells; a level's indent; the fold toggle's and a tab's icon's width.
const GAP: f32 = 10.0;
const INDENT: f32 = 16.0;
const FOLD_W: f32 = 14.0;
const ICON_W: f32 = 16.0;
/// The actions cell (× / End?, Sleep or Stop… and a pin), kept when empty so columns don't move.
const ACT_W: f32 = 70.0;
/// The sparkline's cell.
const TREND_W: f32 = 92.0;
/// Room on the right of header, strip and body for the (floating) scrollbar.
const GUTTER: f32 = 14.0;
/// A row's own padding left and right (its hover fill).
const ROW_PAD: f32 = 6.0;
/// Every row's height (header, pinned strip, body), so actions shown on hover can't change it.
const ROW_H: f32 = 24.0;
/// Rough width of a character of a name (UI 12.5, Mono 11.5) and of the dim words after it.
const CHAR_PX: f32 = 7.0;
const SMALL_PX: f32 = 6.2;

fn fill(c: Color) -> container::Style {
    container::Style { background: Some(Background::Color(c)), ..Default::default() }
}

/// `s` within `max` chars, ending in "…" when cut.
fn cut(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_owned();
    }
    s.chars().take(max.max(2) - 1).chain(['…']).collect()
}

/// A plain text button (no fill until hovered): fold toggles, header labels, row actions.
fn quiet(status: button::Status, colour: Color) -> button::Style {
    let hover = status == button::Status::Hovered;
    button::Style {
        background: hover.then_some(Background::Color(p().hover)),
        text_color: if hover { p().strong } else { colour },
        border: Border { radius: shape().control.into(), ..Border::default() },
        ..button::Style::default()
    }
}

/// A tooltip box, as the app's others.
fn tip<'a>(content: impl Into<Element<'a, Message>>, words: String, mono: bool) -> Element<'a, Message> {
    let t = text(words).size(11).color(p().strong);
    let t = if mono { t.font(FONT) } else { t.font(UI_FONT) };
    let tip = container(t).max_width(560).padding([3, 8]).style(|_| container::Style {
        border: Border { color: p().border_hi, width: 1.0, radius: shape().control.into() },
        ..fill(p().element)
    });
    iced::widget::tooltip(content, tip, iced::widget::tooltip::Position::Bottom).delay(Duration::from_millis(450)).into()
}

/// The one row layout every line uses (header, pinned strip, body), so columns line up: the
/// name fills what's left, each figure column has its fixed width, the actions cell last.
fn cells<'a>(
    cols: &[Col],
    name: Element<'a, Message>,
    mut cell: impl FnMut(Col) -> Element<'a, Message>,
    act: Element<'a, Message>,
) -> Element<'a, Message> {
    let mut r = iced::widget::Row::new().spacing(GAP).align_y(Alignment::Center);
    r = r.push(container(name).width(Length::Fill).clip(true));
    for &c in cols {
        r = r.push(container(cell(c)).width(c.width()).align_right(c.width()).clip(true));
    }
    r.push(container(act).width(ACT_W).align_right(ACT_W)).into()
}

/// A row's sparkline: memory over the last 2 minutes, newest at the right.
struct Spark {
    pts: Vec<f32>,
    colour: Color,
}

impl<M> canvas::Program<M> for Spark {
    type State = ();

    fn draw(&self, _: &(), renderer: &Renderer, _: &Theme, bounds: Rectangle, _: mouse::Cursor) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let (w, h) = (bounds.width, bounds.height);
        let step = w / (TREND - 1) as f32;
        let x0 = w - step * (self.pts.len().saturating_sub(1)) as f32;
        let at = |i: usize, v: f32| Point::new(x0 + step * i as f32, (h - 1.5) - v * (h - 3.0));
        let path = Path::new(|b| {
            for (i, &v) in self.pts.iter().enumerate() {
                if i == 0 { b.move_to(at(i, v)) } else { b.line_to(at(i, v)) }
            }
        });
        frame.stroke(&path, Stroke::default().with_color(self.colour).with_width(1.2));
        if let Some(&last) = self.pts.last() {
            frame.fill(&Path::circle(at(self.pts.len() - 1, last), 1.6), self.colour);
        }
        vec![frame.into_geometry()]
    }
}

fn trend<'a>(h: Option<&VecDeque<u64>>, warned: bool) -> Element<'a, Message> {
    match h.filter(|h| h.len() >= 2) {
        Some(h) => canvas::Canvas::new(Spark { pts: spark(h), colour: if warned { p().warn } else { p().muted } })
            .width(Length::Fixed(TREND_W - 4.0))
            .height(Length::Fixed(16.0))
            .into(),
        None => Space::new().into(),
    }
}

/// What the view needs to paint a row.
struct Ctx<'t> {
    table: &'t Table,
    cols: Vec<Col>,
    /// The name cell's width.
    name_w: f32,
}

fn row_view<'a>(cx: &Ctx, l: &Line, strip: bool) -> Element<'a, Message> {
    let n = l.node;
    let group = matches!(n.what, What::Termcode | What::Ws);
    let hovered = cx.table.hover == Some(n.id);
    let idle = n.idle.is_some();
    // The name cell: indent, ▾/▸, a tab's kind, the name (cut to fit), dim words after it.
    let indent = l.depth as f32 * INDENT;
    let fold: Element<'a, Message> = match l.fold {
        Some(open) => button(text(if open { "▾" } else { "▸" }).size(11).font(FONT))
            .padding(0)
            .width(FOLD_W)
            .on_press(Message::ResView(Msg::Fold(n.id)))
            .style(|_, st| quiet(st, p().dim))
            .into(),
        None => Space::new().width(FOLD_W).into(),
    };
    let icon: Option<Element<'a, Message>> = match n.what {
        What::Termcode => Some(container(iced::widget::image(app_icon()).width(14).height(14)).width(ICON_W).into()),
        // As the panel draws a tab's kind.
        What::Tab { claude, .. } => Some(
            text(if claude { "✳" } else { ">" })
                .size(12)
                .font(Font { weight: Weight::Bold, ..FONT })
                .color(if idle { p().dim } else { p().muted })
                .wrapping(text::Wrapping::None)
                .width(ICON_W)
                .into(),
        ),
        _ => None,
    };
    let mut after: Vec<String> = Vec::new();
    if let Some(s) = n.idle {
        after.push(s.to_owned());
    }
    if l.owner && !n.owner.is_empty() {
        after.push(n.owner.clone());
    }
    let after = after.join(" · ");
    let room = cx.name_w - indent - FOLD_W - if icon.is_some() { ICON_W } else { 0.0 } - 8.0;
    // The dim words get at most half the room; the name the rest.
    let after_chars = ((room / 2.0) / SMALL_PX).max(0.0) as usize;
    let after = cut(&after, after_chars);
    let name_chars = (((room - after.chars().count() as f32 * SMALL_PX - 10.0) / CHAR_PX).max(4.0)) as usize;
    let label = n.label();
    let shown = cut(&label, name_chars);
    let (size, font, colour) = match n.what {
        What::Termcode | What::Ws => (12.5, Font { weight: Weight::Semibold, ..UI_FONT }, p().strong),
        What::Tab { .. } => (12.5, Font { weight: Weight::Medium, ..UI_FONT }, if idle { p().muted } else { p().text }),
        What::Proc => (11.5, FONT, p().text),
    };
    let mut name_el: Element<'a, Message> = text(shown.clone()).size(size).font(font).color(colour).wrapping(text::Wrapping::None).into();
    // The full name when cut; a process's command line where it can be read (Linux).
    let full = match n.id {
        RowId::Proc(pid) => cx.table.cmd.get(&pid).cloned().flatten().unwrap_or_else(|| label.clone()),
        _ => label.clone(),
    };
    if n.what == What::Termcode {
        name_el = tip(name_el, APP_TIP.into(), false);
    } else if shown != label || full != label {
        name_el = tip(name_el, full, matches!(n.what, What::Proc));
    }
    let mut name = row![Space::new().width(indent), fold].align_y(Alignment::Center);
    if let Some(i) = icon {
        name = name.push(i);
    }
    name = name.push(name_el);
    if !after.is_empty() {
        name = name.push(Space::new().width(8)).push(text(after).size(11).font(UI_FONT).color(p().dim).wrapping(text::Wrapping::None));
    }
    // Figures: totals in bold, processes plain; a warned row's RAM in amber.
    let bold = !matches!(n.what, What::Proc);
    let figure = |c: Col| -> Element<'a, Message> {
        if c == Col::Trend {
            return trend(cx.table.history.get(n.id), n.warned);
        }
        let colour = match c {
            Col::Ram if n.warned => p().warn,
            Col::Pid => p().dim,
            _ if bold => p().strong,
            _ => p().muted,
        };
        let font = if bold && c != Col::Pid { Font { weight: Weight::Bold, ..FONT } } else { FONT };
        text(n.fig.show(c)).size(11.5).font(font).color(colour).wrapping(text::Wrapping::None).into()
    };
    let act = actions(cx.table, n, hovered);
    let line = cells(&cx.cols, name.into(), figure, act);
    let band = group && !strip;
    // The app's row has an edge too: it isn't one of the workspaces.
    let app = n.what == What::Termcode && !strip;
    let r = container(line).padding([0.0, ROW_PAD]).width(Length::Fill).center_y(ROW_H).style(move |_| container::Style {
        background: if hovered { Some(Background::Color(p().hover)) } else { band.then_some(Background::Color(p().element)) },
        border: Border { radius: shape().row.into(), color: p().border_hi, width: if app { 1.0 } else { 0.0 } },
        ..Default::default()
    });
    mouse_area(r)
        .on_enter(Message::ResView(Msg::Hover(n.id)))
        .on_exit(Message::ResView(Msg::Unhover(n.id)))
        .on_right_press(Message::ResView(Msg::RowMenu(n.id)))
        .into()
}

/// The actions cell: a process's quiet × on hover ("End?" in red once asked, until answered);
/// a running tab's Sleep or Stop… on hover; a workspace's or tab's pin on hover, and filled while
/// it's pinned (a click pins or unpins, as the row menu's Pin to top). Right-aligned in a cell of
/// fixed width, so nothing moves when they show.
fn actions<'a>(t: &Table, n: &Node, hovered: bool) -> Element<'a, Message> {
    let small = |label: &'static str, on: Message, colour: Color| -> Element<'a, Message> {
        button(text(label).size(11).font(UI_FONT)).padding([1, 6]).on_press(on).style(move |_, st| quiet(st, colour)).into()
    };
    let main: Option<Element<'a, Message>> = match (n.id, n.what) {
        (RowId::Proc(pid), _) if t.ask == Some(pid) => Some(
            button(text("End?").size(11).font(Font { weight: Weight::Bold, ..UI_FONT }))
                .padding([1, 8])
                .on_press(Message::EndProcess(pid))
                .style(|_, st| button::Style {
                    background: Some(Background::Color(if st == button::Status::Hovered { p().danger_hi } else { p().danger })),
                    text_color: p().on_danger,
                    border: Border { radius: shape().control.into(), ..Border::default() },
                    ..button::Style::default()
                })
                .into(),
        ),
        (RowId::Proc(pid), _) if hovered && pid != std::process::id() => Some(tip(
            button(text("×").size(14).font(UI_FONT)).padding([0, 6]).on_press(Message::EndAsk(pid)).style(|_, st| quiet(st, p().dim)),
            "End this process (asks first)".into(),
            false,
        )),
        (RowId::Tab(id), What::Tab { act: Some(TabAct::Sleep), .. }) if hovered => Some(tip(
            small("Sleep", Message::GuardSleep(id), p().dim),
            "Close its Claude; the chat stays, and your next message starts it again".into(),
            false,
        )),
        (RowId::Tab(id), What::Tab { act: Some(TabAct::Stop), .. }) if hovered => Some(small("Stop…", Message::GuardStopAsk(id), p().dim)),
        _ => None,
    };
    let pinned = t.prefs.pins.contains(&n.id);
    let pin = (matches!(n.what, What::Ws | What::Tab { .. }) && (hovered || pinned)).then(|| {
        let (icon, colour, words) = if pinned { (Icon::Pinned, p().strong, "Unpin") } else { (Icon::Pin, p().dim, "Pin to top") };
        tip(
            button(icons::icon(icon, 12.0, colour))
                .padding([2, 3])
                .on_press(Message::ResView(Msg::Pin(n.id)))
                .style(|_, st| quiet(st, p().dim)),
            words.into(),
            false,
        )
    });
    match (main, pin) {
        (Some(m), Some(pin)) => row![m, pin].spacing(2).align_y(Alignment::Center).into(),
        (Some(e), None) | (None, Some(e)) => e,
        (None, None) => Space::new().into(),
    }
}

/// The header: each column's label (a click sorts, again: the other way; an arrow shows which),
/// its meaning on hover; a right-click picks the columns.
fn header<'a>(prefs: &Prefs, cols: &[Col]) -> Element<'a, Message> {
    let label = |c: Col| -> Element<'a, Message> {
        let on = prefs.sort == c;
        let arrow = match (on, prefs.desc) {
            (false, _) => "",
            (true, true) => " ↓",
            (true, false) => " ↑",
        };
        let t =
            text(format!("{}{arrow}", c.label())).size(10.5).font(Font { weight: Weight::Bold, ..UI_FONT }).wrapping(text::Wrapping::None);
        // No padding on the right: the label ends where the figures below end.
        let pad = iced::Padding { top: 1.0, bottom: 1.0, left: 4.0, right: 0.0 };
        let face: Element<'a, Message> = if c == Col::Trend {
            container(t.color(p().dim)).padding(pad).into()
        } else {
            button(t)
                .padding(pad)
                .on_press(Message::ResView(Msg::Sort(c)))
                .style(move |_, st| quiet(st, if on { p().strong } else { p().dim }))
                .into()
        };
        tip(face, c.tip().into(), false)
    };
    let name = row![Space::new().width(FOLD_W - 4.0), label(Col::Name)].align_y(Alignment::Center);
    let line = cells(cols, name.into(), label, Space::new().into());
    mouse_area(container(line).padding([0.0, ROW_PAD]).width(Length::Fill).center_y(ROW_H))
        .on_right_press(Message::ResView(Msg::HeaderMenu))
        .into()
}

/// A switch in the toolbar: filled while on.
fn switch<'a>(label: &'static str, on: bool, msg: Msg) -> Element<'a, Message> {
    button(text(label).size(11.5).font(UI_FONT))
        .padding([3, 10])
        .on_press(Message::ResView(msg))
        .style(move |_, st| button::Style {
            background: Some(Background::Color(match (on, st) {
                (true, button::Status::Hovered) => p().fill_hover,
                (true, _) => p().fill,
                (false, button::Status::Hovered) => p().hover,
                (false, _) => p().element,
            })),
            text_color: if on { p().on_fill } else { p().text },
            border: Border { radius: shape().control.into(), ..Border::default() },
            ..button::Style::default()
        })
        .into()
}

/// The summary's figures over every graphics card: the busiest one's use, their memory in use
/// added up (and their memory in all, when every card using some gives its size), the hottest.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct GpuSum {
    pub busy: Option<f64>,
    pub used: Option<u64>,
    pub total: Option<u64>,
    pub temp: Option<f64>,
}

pub fn gpu_sum(gpus: &[GpuStat]) -> GpuSum {
    let using: Vec<&GpuStat> = gpus.iter().filter(|g| g.used.is_some()).collect();
    GpuSum {
        busy: gpus.iter().filter_map(|g| g.busy).reduce(f64::max),
        used: using.iter().filter_map(|g| g.used).reduce(|a, b| a + b),
        total: using.iter().map(|g| g.total).sum::<Option<u64>>().filter(|_| !using.is_empty()),
        temp: gpus.iter().filter_map(|g| g.temp).reduce(f64::max),
    }
}

/// Each card on a line, for the GPU meter's tooltip: "Quadro K2200: 12% · 790 MB of 4.0 GB · 40 °C".
fn gpu_lines(gpus: &[GpuStat]) -> String {
    let line = |i: usize, g: &GpuStat| {
        let name = if g.name.is_empty() { format!("GPU {}", i + 1) } else { g.name.clone() };
        let mut parts: Vec<String> = g.busy.map(pct).into_iter().collect();
        match (g.used, g.total) {
            (Some(u), Some(t)) => parts.push(format!("{} of {}", bytes(u), bytes(t))),
            (Some(u), None) => parts.push(bytes(u)),
            (None, Some(t)) => parts.push(format!("{} memory", bytes(t))),
            (None, None) => {}
        }
        parts.extend(g.temp.map(|c| format!("{c:.0} °C")));
        format!("{name}: {}", parts.join(" · "))
    };
    let mut lines: Vec<String> = gpus.iter().enumerate().map(|(i, g)| line(i, g)).collect();
    if gpus.len() > 1 {
        lines.insert(0, "The busiest card's use; memory of all cards together:".into());
    }
    lines.join("\n")
}

/// Each core's use for the CPUS tooltip, 4 a line (8 past 16 cores): " 1  12%    2   <1% …".
fn core_lines(cores: &[f64]) -> String {
    let per = if cores.len() > 16 { 8 } else { 4 };
    let w = cores.len().to_string().len();
    let rows: Vec<String> = cores
        .chunks(per)
        .enumerate()
        .map(|(r, ch)| {
            ch.iter().enumerate().map(|(i, &v)| format!("{:>w$} {:>4}", r * per + i + 1, pct(v))).collect::<Vec<_>>().join("   ")
        })
        .collect();
    format!("Each core, over the last 2 s:\n{}", rows.join("\n"))
}

/// How hot: 0 fine, 1 hot (from 80 °C), 2 very hot (from 90 °C).
fn heat(c: f64) -> u8 {
    if c >= 90.0 {
        2
    } else if c >= 80.0 {
        1
    } else {
        0
    }
}

/// Each core's use as a thin bar filled from the bottom, coloured as the meters' bars.
struct CoreBars {
    vals: Vec<f32>,
    colours: Vec<Color>,
    track: Color,
}

impl<M> canvas::Program<M> for CoreBars {
    type State = ();

    fn draw(&self, _: &(), renderer: &Renderer, _: &Theme, bounds: Rectangle, _: mouse::Cursor) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let n = self.vals.len().max(1) as f32;
        // A pixel between bars while each gets 3 or more; touching when there are very many.
        let gap = if bounds.width / n >= 3.0 { 1.0 } else { 0.0 };
        let w = ((bounds.width - gap * (n - 1.0)) / n).max(0.5);
        let h = bounds.height;
        for (i, (&v, &c)) in self.vals.iter().zip(&self.colours).enumerate() {
            let x = i as f32 * (w + gap);
            frame.fill_rectangle(Point::new(x, 0.0), iced::Size::new(w, h), self.track);
            let up = if v > 0.0 { (v.min(1.0) * h).max(1.0) } else { 0.0 };
            frame.fill_rectangle(Point::new(x, h - up), iced::Size::new(w, up), c);
        }
        vec![frame.into_geometry()]
    }
}

/// The CPUS meter: "4 cores" over a bar per core (10px tall), 4px a core within 84–180px.
fn cores_meter<'a>(cores: &[f64]) -> (f32, Element<'a, Message>) {
    let w = (cores.len() as f32 * 4.0).clamp(84.0, 180.0);
    let bars = CoreBars {
        vals: cores.iter().map(|&c| (c / 100.0) as f32).collect(),
        colours: cores.iter().map(|&c| level(c / 100.0)).collect(),
        track: p().border_hi,
    };
    let under = canvas::Canvas::new(bars).width(Length::Fill).height(Length::Fixed(10.0));
    (w, gauge("CPUS", figure(format!("{} cores", cores.len()), p().muted), under.into()))
}

/// The TEMP meter: "CPU 52 °C  GPU 40 °C", each amber from 80 °C and red from 90 °C.
fn temps_meter<'a>(temps: &[(&'static str, f64)]) -> Element<'a, Message> {
    let mut value = iced::widget::Row::new().spacing(8).align_y(Alignment::Center);
    for &(what, c) in temps {
        let colour = match heat(c) {
            2 => p().err,
            1 => p().warn,
            _ => p().muted,
        };
        value = value.push(
            row![text(what).size(9.5).font(UI_FONT).color(p().dim), figure(format!("{c:.0} °C"), colour)]
                .spacing(4)
                .align_y(Alignment::Center),
        );
    }
    gauge("TEMP", value.into(), bar(None))
}

/// The top strip, each meter only where throbac can read it: RAM used of all (with a bar), free
/// RAM, the whole PC's CPU use, each core's, the busiest graphics card's use, its memory in use
/// (of all, with a bar, where the size is known), the CPU's and GPU's temperature. One line where
/// it fits, wrapped when narrow; the memory guard's current warnings under it.
fn summary<'a>(app: &App, u: &Usage) -> Element<'a, Message> {
    let cell = |w: f32, e: Element<'a, Message>| -> Element<'a, Message> { container(e).width(w).into() };
    let mut cells: Vec<Element<'a, Message>> = Vec::new();
    if let Some(m) = app.res.memory.filter(|m| m.ram > 0) {
        let used = m.ram.saturating_sub(m.avail);
        cells.push(cell(180.0, meter("RAM USED", format!("{} of {}", bytes(used), bytes(m.ram)), Some(used as f64 / m.ram as f64))));
        cells.push(cell(76.0, meter("FREE", bytes(m.avail), None)));
    }
    let pc = app.res.pc.as_deref();
    if let Some(c) = pc.and_then(|p| p.cpu) {
        cells.push(tip(
            cell(60.0, meter("CPU", pct(c), Some(c / 100.0))),
            "The whole PC, all cores together, over the last 2 s".into(),
            false,
        ));
    }
    if let Some(cores) = pc.map(|p| p.cores.as_slice()).filter(|c| c.len() > 1) {
        let (w, m) = cores_meter(cores);
        cells.push(tip(cell(w, m), core_lines(cores), true));
    }
    let gpus = pc.map_or(&[][..], |p| p.gpus.as_slice());
    let g = gpu_sum(gpus);
    if let Some(b) = g.busy {
        cells.push(tip(cell(60.0, meter("GPU", pct(b), Some(b / 100.0))), gpu_lines(gpus), false));
    }
    // The cards' own figure; else (Windows, before the first reading) every program's added up.
    let vram =
        g.used.map(|v| (v, g.total)).or_else(|| u.sample.procs.values().filter_map(|p| p.vram).reduce(|a, b| a + b).map(|v| (v, None)));
    if let Some((used, total)) = vram {
        let (w, m) = match total.filter(|&t| t > 0) {
            Some(t) => (150.0, meter("VRAM", format!("{} of {}", bytes(used), bytes(t)), Some(used as f64 / t as f64))),
            None => (84.0, meter("VRAM", bytes(used), None)),
        };
        cells.push(tip(cell(w, m), "Dedicated GPU memory in use, all programs".into(), false));
    }
    let temps: Vec<(&'static str, f64)> =
        [("CPU", pc.and_then(|p| p.cpu_temp)), ("GPU", g.temp)].into_iter().filter_map(|(what, c)| Some((what, c?))).collect();
    if !temps.is_empty() {
        let w = 34.0 + 62.0 * temps.len() as f32;
        cells.push(tip(cell(w, temps_meter(&temps)), "CPU and GPU temperature: amber from 80 °C, red from 90 °C".into(), false));
    }
    let mut col = column![iced::widget::Row::with_children(cells).spacing(14).wrap().vertical_spacing(8)].spacing(6);
    let warn: Vec<String> = app
        .mem
        .watch
        .warnings()
        .into_iter()
        .map(|s| match s {
            Subject::Termcode => format!("the throbac app is using {}", bytes(u.own.1.mem)),
            Subject::Tab(id) => {
                let mem = u.tabs.get(&id).map_or(String::new(), |t| format!(" is using {}", bytes(t.1.mem)));
                format!("{}{mem}", crate::memguard::label(app, id))
            }
            Subject::Free => format!("free memory is low ({})", app.res.memory.map_or(String::new(), |m| bytes(m.avail))),
        })
        .collect();
    if !warn.is_empty() {
        col = col.push(
            row![
                text("⚠").size(12).font(FONT).color(p().warn),
                text(format!("Memory guard: {}", warn.join(" · "))).size(12).font(UI_FONT).color(p().warn)
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        );
    }
    col.into()
}

/// The app's icon (launcher/throbac-48.png), decoded once.
fn app_icon() -> iced::widget::image::Handle {
    static ICON: std::sync::LazyLock<iced::widget::image::Handle> = std::sync::LazyLock::new(|| {
        let png = include_bytes!("../../../../launcher/throbac-48.png");
        match image::load_from_memory_with_format(png, image::ImageFormat::Png) {
            Ok(img) => {
                let rgba = img.to_rgba8();
                let (w, h) = rgba.dimensions();
                iced::widget::image::Handle::from_rgba(w, h, rgba.into_raw())
            }
            Err(_) => iced::widget::image::Handle::from_rgba(1, 1, vec![0, 0, 0, 0]),
        }
    });
    ICON.clone()
}

/// Header, pinned strip and body leave the same room on the right, for the body's scrollbar.
fn pad<'a>(e: Element<'a, Message>) -> Element<'a, Message> {
    container(e).padding(iced::Padding { right: GUTTER, ..Default::default() }).into()
}

fn rule<'a>() -> Element<'a, Message> {
    container(Space::new()).width(Length::Fill).height(1).style(|_| fill(p().border)).into()
}

/// The Resources pop-up: most of the window (90%, at least 720 × 440 where the window allows).
pub fn view(app: &App) -> Element<'_, Message> {
    let win = app.win();
    let w = (win.width * 0.9).max(720.0).min(win.width - 16.0).max(360.0);
    let h = (win.height * 0.9).max(440.0).min(win.height - 16.0).max(240.0);
    let close = || vec![modal::action("Close", Message::ResourcesClose, modal::Kind::Plain)];
    let (Some(u), Some(t)) = (app.resources.as_ref(), tree(app)) else {
        return modal::large(w, h, "Resources".into(), modal::body("Measuring…".into()), close(), Message::ResourcesClose);
    };
    let st = &app.res;
    let (gpu, vram) = t.gpu_figures();
    let cols = columns(&st.prefs.hidden, gpu, vram);
    // The table's width: the card less its 24 px sides; the name cell gets what the rest leaves.
    let fixed: f32 = cols.iter().map(|c| c.width()).sum::<f32>() + GAP * (cols.len() + 1) as f32 + ACT_W;
    let name_w = (w - 48.0 - GUTTER - 2.0 * ROW_PAD - fixed).max(120.0);
    let cx = Ctx { table: st, cols, name_w };
    let lay = layout(&t, &st.prefs, &st.folded);

    let flat = st.prefs.flat;
    let fold_btn = |label: &'static str, all: bool| {
        button(text(label).size(11.5).font(UI_FONT))
            .padding([3, 8])
            .on_press_maybe((!flat).then_some(Message::ResView(Msg::FoldAll(all))))
            .style(|_, st| quiet(st, p().muted))
    };
    let controls = row![
        switch("Flat", flat, Msg::Flat),
        switch("Hide idle", st.prefs.hide_idle, Msg::HideIdle),
        fold_btn("Collapse all", true),
        fold_btn("Expand all", false)
    ]
    .spacing(6)
    .align_y(Alignment::Center);
    let top = row![container(summary(app, u)).width(Length::Fill), controls].spacing(16).align_y(Alignment::Start);

    let mut fixed_part = column![top, Space::new().height(4), pad(header(&st.prefs, &cx.cols)), rule()].spacing(4);
    if !lay.pinned.is_empty() {
        let head = text("PINNED").size(9.5).font(Font { weight: Weight::Bold, ..UI_FONT }).color(p().dim);
        let mut strip = column![container(head).padding(iced::Padding { left: ROW_PAD + FOLD_W, ..Default::default() })].spacing(1);
        for l in &lay.pinned {
            strip = strip.push(row_view(&cx, l, true));
        }
        fixed_part = fixed_part.push(pad(strip.into())).push(rule());
    }
    let mut body = column![].spacing(1);
    let heading = |words: &'static str| {
        container(text(words).size(9.5).font(Font { weight: Weight::Bold, ..UI_FONT }).color(p().dim)).padding(iced::Padding {
            left: ROW_PAD + FOLD_W,
            top: 2.0,
            bottom: 2.0,
            ..Default::default()
        })
    };
    let mut workspaces_head = false;
    for (i, l) in lay.body.iter().enumerate() {
        // Headings (not in Flat): the app itself, then the workspaces, apart.
        if !flat && l.depth == 0 {
            if l.node.what == What::Termcode {
                body = body.push(heading("THE APP ITSELF · ALL WORKSPACES"));
            } else if !workspaces_head {
                workspaces_head = true;
                if i > 0 {
                    body = body.push(Space::new().height(10));
                }
                body = body.push(heading("WORKSPACES · THEIR TABS"));
            } else {
                // A little air above each workspace.
                body = body.push(Space::new().height(6));
            }
        }
        body = body.push(row_view(&cx, l, false));
    }
    if lay.body.is_empty() {
        body = body.push(text("Nothing running.").size(12).color(p().dim));
    }
    let body = scrollable(pad(body.into())).height(Length::Fill);
    let hint = text("Every 2 s. Click a column to sort it; pin a workspace or tab with its pin (on hover), any row with a right-click; right-click the header to choose columns.").size(11).color(p().dim);
    let content = column![fixed_part, body, hint].spacing(6).height(Length::Fill);
    modal::large(w, h, "Resources".into(), content.into(), close(), Message::ResourcesClose)
}

#[cfg(test)]
mod tests {
    use super::*;
    use termcode_core::procs::Proc;

    fn pr(ppid: u32, name: &str, cpu: f64, mem: u64) -> Proc {
        Proc { ppid, name: name.into(), cpu, mem, gpu: None, vram: None }
    }

    #[test]
    fn splits_by_tab_and_workspace() {
        let me = std::process::id();
        let p = |ppid, cpu, mem| Proc { gpu: Some(1.0), vram: Some(10), ..pr(ppid, "", cpu, mem) };
        // throbac (me) → tab roots 10 and 20 (20 has a child 21), and a terminal host 30.
        let s = Arc::new(Sample {
            procs: HashMap::from([
                (me, p(1, 1.0, 100)),
                (10, p(me, 2.0, 200)),
                (20, p(me, 3.0, 300)),
                (21, p(20, 4.0, 400)),
                (30, p(me, 0.5, 50)),
            ]),
        });
        let u = Usage::new(s, &[(1, 100, 10), (1, 200, 20), (2, 300, 99)]);
        assert_eq!(u.tabs[&200].0, [20, 21]);
        assert_eq!((u.tabs[&200].1.mem, u.tabs[&300].1.count), (700, 0), "a stopped tab's root isn't running");
        let w = u.workspaces[&1];
        assert_eq!((w.cpu, w.mem, w.count, w.gpu, w.vram), (9.0, 900, 3, Some(3.0), Some(30)));
        assert_eq!(u.own.0, [me, 30], "throbac and what isn't a tab's");
    }

    #[test]
    fn figures() {
        assert_eq!((bytes(1536 << 20), bytes(9 << 20), bytes(386 << 20)), ("1.5 GB".to_owned(), "9 MB".to_owned(), "386 MB".to_owned()));
        assert_eq!((pct(0.4), pct(0.0), pct(12.4)), ("<1%".to_owned(), "0%".to_owned(), "12%".to_owned()));
        // The meters' short figures.
        assert_eq!((short(1536 << 20), short(210 << 20)), ("1.5G".to_string(), "210M".to_string()));
    }

    const MB: u64 = 1 << 20;

    /// throbac (me, 40 MB, with a host 30 of 10 MB); workspace 1 "alpha": tab 100 "main"
    /// (root 10: 100 MB, child 11: 500 MB), tab 200 "main" (root 20: 300 MB), tab 300 "shell"
    /// asleep; workspace 2 "beta": tab 400 "shell" (root 40: 2 GB), tab 500 "notes" not running.
    fn fixture() -> (Usage, Vec<WsIn>) {
        let me = std::process::id();
        let s = Arc::new(Sample {
            procs: HashMap::from([
                (me, pr(1, "throbac", 1.0, 40 * MB)),
                (30, pr(me, "host", 0.0, 10 * MB)),
                (10, pr(me, "claude", 0.2, 100 * MB)),
                (11, pr(10, "node", 3.0, 500 * MB)),
                (20, pr(me, "claude", 0.0, 300 * MB)),
                (40, pr(me, "bash", 9.0, 2048 * MB)),
            ]),
        });
        let u = Usage::new(s, &[(1, 100, 10), (1, 200, 20), (2, 400, 40)]);
        let tab = |id, name: &str, claude, state| TabIn { id, name: name.into(), claude, state, act: None, warned: false };
        let ws = vec![
            WsIn {
                id: 1,
                name: "alpha".into(),
                tabs: vec![
                    tab(100, "main", true, TabState::Running),
                    tab(200, "main", true, TabState::Running),
                    tab(300, "shell", false, TabState::Asleep),
                ],
            },
            WsIn {
                id: 2,
                name: "beta".into(),
                tabs: vec![tab(400, "shell", false, TabState::Running), tab(500, "notes", true, TabState::NotRunning)],
            },
        ];
        (u, ws)
    }

    fn ids(lines: &[Line]) -> Vec<RowId> {
        lines.iter().map(|l| l.node.id).collect()
    }

    #[test]
    fn the_app_row_is_not_a_workspace() {
        // A workspace named "throbac" sorts among the workspaces; the app's row stays first,
        // named apart.
        let (u, mut ws) = fixture();
        ws[0].name = "throbac".into();
        let mut t = Tree::new(&u, &ws, false);
        t.sort(Col::Name, false);
        let lay = layout(&t, &Prefs::default(), &HashSet::new());
        assert_eq!((lay.body[0].node.what, lay.body[0].node.name.as_str()), (What::Termcode, APP_NAME));
        assert!(lay.body.iter().any(|l| l.node.what == What::Ws && l.node.name == "throbac"));
        assert_ne!(APP_NAME, "throbac");
    }

    #[test]
    fn sorts_within_each_level() {
        let (u, ws) = fixture();
        let me = std::process::id();
        let mut t = Tree::new(&u, &ws, false);
        t.sort(Col::Ram, true);
        let lay = layout(&t, &Prefs::default(), &HashSet::new());
        use RowId::*;
        // throbac first; beta (2 GB) above alpha (900 MB); in alpha, tab 100 (600 MB) above 200
        // (300 MB), the asleep tab last; in tab 100, node (500) above claude (100).
        assert_eq!(
            ids(&lay.body),
            [
                Termcode,
                Proc(me),
                Proc(30),
                Ws(2),
                Tab(400),
                Proc(40),
                Tab(500),
                Ws(1),
                Tab(100),
                Proc(11),
                Proc(10),
                Tab(200),
                Proc(20),
                Tab(300)
            ]
        );
        // The depth makes the tree; groups fold, idle tabs and processes don't.
        let depth: Vec<usize> = lay.body.iter().map(|l| l.depth).collect();
        assert_eq!(depth, [0, 1, 1, 0, 1, 2, 1, 0, 1, 2, 2, 1, 2, 1]);
        assert_eq!((lay.body[0].fold, lay.body[6].fold, lay.body[13].fold, lay.body[1].fold), (Some(true), None, None, None));
        // By name, A to Z, at each level.
        t.sort(Col::Name, false);
        let lay = layout(&t, &Prefs::default(), &HashSet::new());
        assert_eq!(ids(&lay.body)[3..9], [Ws(1), Tab(100), Proc(10), Proc(11), Tab(200), Proc(20)]);
        // CPU, biggest first: ties (0%) keep a fixed order (by name, then id).
        t.sort(Col::Cpu, true);
        let lay = layout(&t, &Prefs::default(), &HashSet::new());
        assert_eq!(ids(&lay.body)[..3], [Termcode, Proc(me), Proc(30)]);
        assert_eq!(ids(&lay.body)[7..], [Ws(1), Tab(100), Proc(11), Proc(10), Tab(200), Proc(20), Tab(300)]);
    }

    #[test]
    fn header_clicks() {
        let mut p = Prefs::default();
        assert_eq!((p.sort, p.desc), (Col::Ram, true), "RAM, biggest first");
        p.sort_by(Col::Ram);
        assert!(!p.desc, "again: the other way");
        p.sort_by(Col::Name);
        assert_eq!((p.sort, p.desc), (Col::Name, false), "names A to Z first");
        p.sort_by(Col::Cpu);
        assert_eq!((p.sort, p.desc), (Col::Cpu, true));
        p.sort_by(Col::Trend);
        assert_eq!(p.sort, Col::Cpu, "Trend doesn't sort");
    }

    #[test]
    fn shown_figures_rank_equal() {
        // 386.2 MB and 386.4 MB both show "386 MB": a tie, so they don't swap each sample.
        let a = Fig { mem: Some(386 * MB + MB / 5), ..Fig::default() };
        let b = Fig { mem: Some(386 * MB + 2 * MB / 5), ..Fig::default() };
        assert_eq!(a.rank(Col::Ram), b.rank(Col::Ram));
        assert_eq!(
            Fig { cpu: Some(0.2), ..Fig::default() }.rank(Col::Cpu),
            Fig { cpu: Some(0.7), ..Fig::default() }.rank(Col::Cpu),
            "both <1%"
        );
        assert_eq!(Fig::default().rank(Col::Ram), None);
    }

    #[test]
    fn flat_lists_every_process() {
        let (u, ws) = fixture();
        let me = std::process::id();
        let mut t = Tree::new(&u, &ws, false);
        t.sort(Col::Ram, true);
        let prefs = Prefs { flat: true, ..Prefs::default() };
        let lay = layout(&t, &prefs, &HashSet::new());
        use RowId::*;
        assert_eq!(ids(&lay.body), [Proc(40), Proc(11), Proc(20), Proc(10), Proc(me), Proc(30)]);
        assert!(lay.body.iter().all(|l| l.depth == 0 && l.fold.is_none() && l.owner));
        let owners: Vec<&str> = lay.body.iter().map(|l| l.node.owner.as_str()).collect();
        assert_eq!(owners, ["beta · shell", "alpha · main #1", "alpha · main #2", "alpha · main #1", "throbac app", "throbac app"]);
        // Folds don't apply in Flat.
        let lay = layout(&t, &prefs, &t.groups());
        assert_eq!(lay.body.len(), 6);
    }

    #[test]
    fn pins_sit_on_top_whatever_the_sort() {
        let (u, ws) = fixture();
        let mut t = Tree::new(&u, &ws, false);
        use RowId::*;
        let mut prefs = Prefs::default();
        prefs.toggle_pin(Tab(200));
        prefs.toggle_pin(Ws(1));
        prefs.toggle_pin(Proc(9999));
        for (col, desc) in [(Col::Ram, true), (Col::Ram, false), (Col::Name, false), (Col::Cpu, true)] {
            t.sort(col, desc);
            let lay = layout(&t, &prefs, &HashSet::new());
            assert_eq!(ids(&lay.pinned), [Tab(200), Ws(1)], "in the order pinned; a gone process isn't shown");
            assert!(lay.pinned.iter().all(|l| l.depth == 0 && l.fold.is_none() && l.owner));
            assert_eq!(lay.pinned[0].node.owner, "alpha");
            assert!(ids(&lay.body).contains(&Tab(200)), "still in its place below");
        }
        prefs.toggle_pin(Tab(200));
        assert_eq!(prefs.pins, [Ws(1), Proc(9999)], "unpinned");
    }

    #[test]
    fn folding_and_hide_idle() {
        let (u, ws) = fixture();
        let mut t = Tree::new(&u, &ws, false);
        t.sort(Col::Ram, true);
        use RowId::*;
        let folded = HashSet::from([Ws(1), Termcode]);
        let lay = layout(&t, &Prefs::default(), &folded);
        assert_eq!(ids(&lay.body), [Termcode, Ws(2), Tab(400), Proc(40), Tab(500), Ws(1)]);
        assert_eq!((lay.body[0].fold, lay.body[5].fold), (Some(false), Some(false)));
        // Collapse all: every row with rows under it.
        assert_eq!(t.groups(), HashSet::from([Termcode, Ws(1), Ws(2), Tab(100), Tab(200), Tab(400)]));
        let lay = layout(&t, &Prefs::default(), &t.groups());
        assert_eq!(ids(&lay.body), [Termcode, Ws(2), Ws(1)]);
        // Hide idle: the asleep and stopped tabs go; a workspace with nothing running too.
        let prefs = Prefs { hide_idle: true, ..Prefs::default() };
        let lay = layout(&t, &prefs, &HashSet::new());
        assert!(!ids(&lay.body).contains(&Tab(300)) && !ids(&lay.body).contains(&Tab(500)));
        let idle: Vec<&str> = t.ws.iter().flat_map(|w| &w.kids).filter_map(|n| n.idle).collect();
        assert_eq!(idle, ["not running", "asleep"]);
        let mut sleepy = ws.clone();
        sleepy[1].tabs[0].state = TabState::Asleep;
        let mut t = Tree::new(&u, &sleepy, false);
        t.sort(Col::Ram, true);
        assert_eq!(t.find(Ws(2)).and_then(|n| n.idle), Some("not running"));
        assert!(!ids(&layout(&t, &prefs, &HashSet::new()).body).contains(&Ws(2)));
        assert_eq!(t.find(Tab(400)).map(|n| (n.fig, n.kids.len())), Some((Fig::default(), 0)), "an asleep tab's old pid shows nothing");
    }

    #[test]
    fn same_names_numbered() {
        assert_eq!(numbers(&["main", "shell", "main", "main"]), [Some(1), None, Some(2), Some(3)]);
        assert_eq!(numbers(&["a", "b"]), [None, None]);
        let (u, ws) = fixture();
        let t = Tree::new(&u, &ws, false);
        let tab = |id| t.find(RowId::Tab(id)).unwrap();
        assert_eq!(
            (tab(100).label(), tab(200).label(), tab(300).label()),
            ("main #1".to_owned(), "main #2".to_owned(), "shell".to_owned())
        );
        assert_eq!(tab(400).label(), "shell", "numbered within its own workspace");
        assert_eq!(tab(100).what, What::Tab { claude: true, act: None });
    }

    #[test]
    fn columns_hidden_by_hand_and_by_gpu() {
        use Col::*;
        assert_eq!(columns(&[], false, false), [Pid, Cpu, Ram, Trend], "no GPU figures (Linux): GPU and VRAM go");
        assert_eq!(columns(&[], true, true), [Pid, Cpu, Ram, Gpu, Vram, Trend]);
        assert_eq!(columns(&[Pid, Trend], false, true), [Cpu, Ram, Vram]);
        let mut p = Prefs::default();
        p.toggle_column(Pid);
        p.toggle_column(Name);
        assert_eq!(p.hidden, [Pid], "Name can't be hidden");
        p.toggle_column(Pid);
        assert!(p.hidden.is_empty());
        let (u, ws) = fixture();
        assert_eq!(Tree::new(&u, &ws, false).gpu_figures(), (false, false));
    }

    #[test]
    fn prefs_round_trip() {
        let p = Prefs {
            sort: Col::Cpu,
            desc: false,
            hidden: vec![Col::Pid, Col::Gpu],
            flat: true,
            hide_idle: true,
            pins: vec![RowId::Tab(7), RowId::Proc(42), RowId::Ws(3)],
        };
        let back = Prefs::from_value(&p.to_value());
        assert_eq!(back, Prefs { pins: vec![RowId::Tab(7), RowId::Ws(3)], ..p }, "processes aren't kept");
        assert_eq!(Prefs::from_value(&Value::Null), Prefs::default());
        let odd =
            json!({"sort": "trend", "hidden": ["name", "pid", "pid", "nope"], "pins": [{"ws": 1}, {"ws": 1}, {"x": 2}], "flat": "yes"});
        assert_eq!(Prefs::from_value(&odd), Prefs { hidden: vec![Col::Pid], pins: vec![RowId::Ws(1)], ..Prefs::default() });
    }

    #[test]
    fn history_is_bounded() {
        let mut h = History::default();
        for i in 0..100u64 {
            h.push(&[(RowId::Termcode, "", i), (RowId::Proc(7), "node", i * 2)]);
        }
        assert_eq!(h.get(RowId::Termcode).map(VecDeque::len), Some(TREND));
        assert_eq!(h.get(RowId::Termcode).and_then(|r| r.front().copied()), Some(40), "the oldest dropped");
        // A row that leaves a sample is forgotten; a pid now another program's starts afresh.
        h.push(&[(RowId::Proc(7), "python", 5)]);
        assert_eq!((h.len(), h.get(RowId::Proc(7)).map(|r| r.iter().copied().collect::<Vec<_>>())), (1, Some(vec![5])));
        assert!(h.get(RowId::Termcode).is_none());
    }

    #[test]
    fn sparkline_points() {
        let v = |xs: &[u64]| xs.iter().copied().collect::<VecDeque<u64>>();
        // Steady with a little noise: near the top, flat.
        let pts = spark(&v(&[1000 * MB, 1001 * MB, 1000 * MB]));
        assert!(pts.iter().all(|&y| y > 0.98), "{pts:?}");
        // Real growth climbs from the bottom to the top.
        let pts = spark(&v(&[100 * MB, 300 * MB, 500 * MB]));
        assert_eq!((pts[0], pts[2]), (0.0, 1.0));
        assert!(spark(&v(&[])).is_empty());
        assert_eq!(spark(&v(&[0, 0])), [1.0, 1.0], "nothing used: no division by zero");
    }

    #[test]
    fn gpu_summary() {
        let g = |busy, used, total, temp| GpuStat { busy, used, total, temp, ..GpuStat::default() };
        assert_eq!(gpu_sum(&[]), GpuSum::default(), "no cards: no GPU or VRAM meter");
        // This PC's one card.
        let one = gpu_sum(&[g(Some(0.0), Some(790 * MB), Some(4096 * MB), Some(40.0))]);
        assert_eq!(one, GpuSum { busy: Some(0.0), used: Some(790 * MB), total: Some(4096 * MB), temp: Some(40.0) });
        // Two: the busiest one's use, memory added up, the hottest.
        let two = gpu_sum(&[g(Some(10.0), Some(MB), Some(128 * MB), None), g(Some(60.0), Some(2048 * MB), Some(8192 * MB), Some(71.0))]);
        assert_eq!(two, GpuSum { busy: Some(60.0), used: Some(2049 * MB), total: Some(8320 * MB), temp: Some(71.0) });
        // A card using memory of an unknown size: no "of" and no bar; one giving only its size
        // doesn't add to the whole.
        assert_eq!(gpu_sum(&[g(None, Some(MB), None, None), g(None, Some(MB), Some(MB), None)]).total, None);
        assert_eq!(gpu_sum(&[g(Some(5.0), None, Some(MB), None), g(None, Some(MB), Some(2 * MB), None)]).total, Some(2 * MB));
        let k2200 = GpuStat { name: "Quadro K2200".into(), ..g(Some(12.0), Some(790 * MB), Some(4096 * MB), Some(40.0)) };
        assert_eq!(gpu_lines(&[k2200]), "Quadro K2200: 12% · 790 MB of 4.0 GB · 40 °C");
        assert_eq!(
            gpu_lines(&[g(None, None, None, Some(50.0)), g(Some(1.0), Some(MB), None, None)]),
            "The busiest card's use; memory of all cards together:\nGPU 1: 50 °C\nGPU 2: 1% · 1 MB"
        );
    }

    #[test]
    fn cores_and_temperatures() {
        assert_eq!(core_lines(&[12.4, 0.3, 0.0, 100.0]), "Each core, over the last 2 s:\n1  12%   2  <1%   3   0%   4 100%");
        let many = core_lines(&[0.0; 20]);
        assert_eq!(many.lines().count(), 4, "a heading, then 8 a line");
        assert!(many.lines().nth(3).is_some_and(|l| l.starts_with("17   0%")), "{many}");
        assert_eq!((heat(79.9), heat(80.0), heat(89.9), heat(90.0)), (0, 1, 1, 2), "amber from 80 °C, red from 90 °C");
    }

    #[test]
    fn names_cut_to_fit() {
        assert_eq!(cut("node_modules/.bin/vite", 10), "node_modu…");
        assert_eq!(cut("bash", 10), "bash");
    }

    /// The footer shows every figure only where they fit beside the running count.
    #[test]
    fn footer_figures_fit() {
        let four = cells_width(&["17%", "1.2G", "4%", "1.1G"]);
        let two = cells_width(&["17%", "1.2G"]);
        assert!(two < four);
        // A 240 px panel's footer (about 214 px) with "4 running" (about 54 px): two fit, not four.
        let room = 214.0 - 9.0 * 6.0 - 12.0;
        assert!(two <= room && four > room);
    }
}
