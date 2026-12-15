//! The sessions picker: the Claude sessions on this PC, searched, for "Resume a
//! Claude session…" (one) and New workspace → "From sessions…" (several, each in its own folder);
//! and the folders they ran in, for "New … tab in folder…".
//!
//! Self-contained like the sidebar: its own `Msg`, and `Effect`s the app carries out. The list
//! comes from the app: `Effect::Load` → `load` off the UI thread → its `Msg::Loaded`.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use iced::font::Weight;
use iced::keyboard::{Key, Modifiers, key::Named};
use iced::mouse::ScrollDelta;
use iced::widget::{Space, button, column, container, mouse_area, opaque, row, text, text_input};
use iced::{Alignment, Background, Border, Element, Font, Length, Padding};
use termcode_chat::sessions::SessionInfo;

use crate::UI_FONT;
use crate::sidebar::{ellipsize_end, ellipsize_start, tilde};
use crate::theme::{p, shape};

// Design tokens.

/// The search box: focus it when the picker opens.
pub const SEARCH_ID: &str = "sessions-search";
/// Rows drawn at once; the rest scroll (wheel, ↑↓). Only these are laid out, however long the list.
const ROWS: usize = 9;
const ROW_H: f32 = 46.0;

/// Which sessions: the shown tab's folder's, or every folder's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Folder,
    All,
}

/// Pick one session (Resume), several (From sessions…), or a folder (New … tab in folder…).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Single,
    Multi,
    Folder,
}

/// A session that is already a tab: open, or in a closed workspace (its name).
#[derive(Debug, Clone, PartialEq)]
pub enum Mark {
    Open,
    Closed(String),
}

/// A picked session: id, title, and the folder it runs in.
pub type Chosen = (String, String, PathBuf);

#[derive(Debug, Clone)]
pub enum Msg {
    /// The list for a scope (from `load`); one for a scope no longer shown is dropped.
    Loaded(Scope, Arc<Vec<SessionInfo>>),
    Search(String),
    Scope(Scope),
    Up,
    Down,
    /// Enter: resume the cursor row (Single) or tick it (Multi).
    Submit,
    /// Ctrl+Enter or the button (Multi): open the ticked sessions.
    Finish,
    /// A row clicked, by session id: as Submit on it.
    Click(String),
    /// The wheel over the list, in rows (down is positive).
    Wheel(f32),
    Close,
    /// Folder mode: Browse… (the desktop's folder picker).
    Browse,
}

/// What the app must do.
#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    None,
    /// Drop the picker.
    Close,
    /// Run `load(config_dir, scope, here)` off the UI thread and send its Msg back.
    Load {
        scope: Scope,
        here: Option<PathBuf>,
    },
    /// Single: resume this session, `claude --resume <id>` in `folder`.
    Resume {
        id: String,
        title: String,
        folder: PathBuf,
    },
    /// Multi: these sessions, each in its own folder, in the order ticked.
    Group(Vec<Chosen>),
    /// Folder: open the tab in this folder.
    Folder(PathBuf),
    /// Folder: open the desktop's folder picker, starting in this folder when there is one.
    Browse(Option<PathBuf>),
}

/// The scan for `Effect::Load`. Blocking: call it off the UI thread.
pub fn load(config_dir: &Path, scope: Scope, here: Option<&Path>) -> Msg {
    let list = match (scope, here) {
        (Scope::Folder, Some(h)) => termcode_chat::sessions::list(config_dir, h),
        _ => termcode_chat::sessions::list_all(config_dir),
    };
    Msg::Loaded(scope, Arc::new(without(list, crate::voice::dir().as_deref())))
}

/// `list` without the voice engine's folder (its hidden Claude is never given a prompt, so it
/// shouldn't have sessions; any it has aren't the user's).
fn without(mut list: Vec<SessionInfo>, voice: Option<&Path>) -> Vec<SessionInfo> {
    if let Some(v) = voice {
        list.retain(|s| !s.folder.as_deref().is_some_and(|f| f.starts_with(v)));
    }
    list
}

/// The picker's keys, for the app's key handler while it's open: ↑ ↓, Enter, Ctrl+Enter, Esc.
/// The search box has no on_submit, so Enter reaches the app; it does swallow Esc (it unfocuses),
/// so route Esc as the palette does.
pub fn on_key(key: &Key, mods: Modifiers) -> Option<Msg> {
    match key.as_ref() {
        Key::Named(Named::ArrowUp) => Some(Msg::Up),
        Key::Named(Named::ArrowDown) => Some(Msg::Down),
        Key::Named(Named::Enter) if mods.control() => Some(Msg::Finish),
        Key::Named(Named::Enter) => Some(Msg::Submit),
        Key::Named(Named::Escape) => Some(Msg::Close),
        _ => None,
    }
}

pub struct Picker {
    pub mode: Mode,
    /// The shown tab's folder ("This folder"); None: All folders only.
    here: Option<PathBuf>,
    scope: Scope,
    search: String,
    /// The scope's sessions once loaded.
    list: Option<Arc<Vec<SessionInfo>>>,
    /// The cursor row and the first row drawn, in `rows()`.
    cursor: usize,
    top: usize,
    /// Wheel movement not yet a whole row.
    wheel: f32,
    /// Multi: ticked, in order.
    chosen: Vec<Chosen>,
    /// Folder: the workspaces' roots, listed after the session folders.
    roots: Vec<PathBuf>,
}

/// A Folder-mode row: the folder, its label, and the hint (sessions there, or "Use").
struct FolderRow {
    path: PathBuf,
    /// Its last two folders ("/tools/throbac"); the full path shows dim after it.
    label: String,
    hint: String,
}

/// A folder as a row names it: its last two folders, "/tools/throbac" (all of a shorter one).
fn last_two(p: &Path) -> String {
    let parts: Vec<String> = p
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(n) => Some(n.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    format!("/{}", parts[parts.len().saturating_sub(2)..].join("/"))
}

/// A row as the view draws it, in any mode.
struct Line {
    /// What a click sends (`Msg::Click`): the session id, or the folder.
    key: String,
    title: String,
    /// Folder mode: the full path, dim after the title.
    full: Option<String>,
    meta: String,
    ok: bool,
    /// Multi: ticked or not.
    ticked: Option<bool>,
}

/// `q` when it is a folder that exists, written `/…`, `~` or `~/…` (on Windows also `~\…` and
/// `C:\…`).
fn typed_folder(q: &str) -> Option<PathBuf> {
    let home = termcode_core::platform::home;
    let p = match q {
        "~" => home()?,
        _ if q.starts_with("~/") || (cfg!(windows) && q.starts_with("~\\")) => home()?.join(&q[2..]),
        _ if q.starts_with('/') || Path::new(q).is_absolute() => PathBuf::from(q),
        _ => return None,
    };
    p.is_dir().then_some(p)
}

/// A row as drawn: the session, its title, and the folder it would run in.
struct Row<'a> {
    s: &'a SessionInfo,
    title: String,
    folder: Option<PathBuf>,
}

impl Row<'_> {
    /// It has a folder and that folder exists.
    fn ok(&self) -> bool {
        self.folder.is_some() && !self.s.gone
    }
}

impl Picker {
    /// Single opens on This folder (when there's a shown tab), Multi on All folders. The Effect
    /// loads the list; also focus `SEARCH_ID`.
    pub fn new(mode: Mode, here: Option<PathBuf>) -> (Picker, Effect) {
        let scope = if mode == Mode::Single && here.is_some() { Scope::Folder } else { Scope::All };
        let p = Picker {
            mode,
            here,
            scope,
            search: String::new(),
            list: None,
            cursor: 0,
            top: 0,
            wheel: 0.0,
            chosen: Vec::new(),
            roots: Vec::new(),
        };
        let e = p.load();
        (p, e)
    }

    /// Folder mode, for "New … tab in folder…": the folders sessions ran in, then `roots` (the
    /// workspaces' roots). The Effect loads every session; also focus `SEARCH_ID`.
    pub fn folders(roots: Vec<PathBuf>) -> (Picker, Effect) {
        let (mut p, e) = Picker::new(Mode::Folder, None);
        p.roots = roots;
        (p, e)
    }

    fn load(&self) -> Effect {
        Effect::Load { scope: self.scope, here: self.here.clone() }
    }

    /// The scope's sessions every search word matches, newest first.
    fn rows(&self) -> Vec<Row<'_>> {
        let Some(list) = &self.list else { return Vec::new() };
        let q = self.search.to_lowercase();
        let words: Vec<&str> = q.split_whitespace().collect();
        list.iter()
            .filter(|s| words.iter().all(|w| s.matches(w)))
            .map(|s| Row {
                s,
                title: s.name().to_owned(),
                // This folder's list keeps transcripts without a cwd line: they ran here.
                folder: s.folder.clone().or_else(|| if self.scope == Scope::Folder { self.here.clone() } else { None }),
            })
            .collect()
    }

    /// Folder mode's rows: a typed folder first ("Use …"), then the folders sessions ran in that
    /// still exist (newest use first, with how many sessions), then workspace roots not among
    /// them. Missing folders are left out.
    fn folder_rows(&self) -> Vec<FolderRow> {
        let q = self.search.trim();
        let mut out = Vec::new();
        if let Some(p) = typed_folder(q) {
            out.push(FolderRow { label: format!("Use {}", last_two(&p)), hint: "this folder".into(), path: p });
        }
        let words: Vec<String> = q.to_lowercase().split_whitespace().map(str::to_owned).collect();
        let hit = |p: &Path| {
            let (short, full) = (tilde(p).to_lowercase(), p.to_string_lossy().to_lowercase());
            words.iter().all(|w| short.contains(w) || full.contains(w))
        };
        // The list is newest first, so a folder's first session is its newest.
        let mut seen: Vec<(&PathBuf, usize, SystemTime)> = Vec::new();
        for s in self.list.iter().flat_map(|l| l.iter()).filter(|s| !s.gone) {
            let Some(f) = &s.folder else { continue };
            match seen.iter_mut().find(|x| x.0 == f) {
                Some(x) => x.1 += 1,
                None => seen.push((f, 1, s.modified)),
            }
        }
        let now = SystemTime::now();
        for (f, n, m) in &seen {
            if hit(f) {
                let age = crate::ago(now.duration_since(*m).map_or(0, |d| d.as_secs()));
                out.push(FolderRow {
                    path: (*f).clone(),
                    label: last_two(f),
                    hint: format!("{n} session{} · {age}", if *n == 1 { "" } else { "s" }),
                });
            }
        }
        for r in &self.roots {
            // Once each: a root shared by two workspaces, or already listed above.
            if !out.iter().any(|x| &x.path == r) && hit(r) && r.is_dir() {
                out.push(FolderRow { path: r.clone(), label: last_two(r), hint: "no sessions yet".into() });
            }
        }
        out
    }

    /// How many rows the mode shows.
    fn len(&self) -> usize {
        match self.mode {
            Mode::Folder => self.folder_rows().len(),
            _ => self.rows().len(),
        }
    }

    pub fn update(&mut self, msg: Msg) -> Effect {
        match msg {
            Msg::Loaded(scope, list) if scope == self.scope => {
                self.list = Some(list);
                self.step(0);
            }
            Msg::Loaded(..) => {}
            Msg::Search(q) => {
                // Multi: Space with nothing typed ticks the cursor row (no search starts with one).
                if self.mode == Mode::Multi && self.search.is_empty() && q == " " {
                    return self.pick(self.cursor);
                }
                self.search = q;
                (self.cursor, self.top) = (0, 0);
            }
            Msg::Scope(sc) if sc != self.scope && (sc == Scope::All || self.here.is_some()) => {
                (self.scope, self.list, self.cursor, self.top) = (sc, None, 0, 0);
                return self.load();
            }
            Msg::Scope(_) => {}
            Msg::Up => self.step(-1),
            Msg::Down => self.step(1),
            Msg::Wheel(rows) => {
                self.wheel += rows;
                let whole = self.wheel.trunc();
                self.wheel -= whole;
                let max = self.len().saturating_sub(ROWS) as isize;
                self.top = (self.top as isize + whole as isize).clamp(0, max) as usize;
            }
            Msg::Submit => return self.pick(self.cursor),
            Msg::Click(id) => {
                let i = match self.mode {
                    Mode::Folder => self.folder_rows().iter().position(|r| r.path.to_string_lossy() == id),
                    _ => self.rows().iter().position(|r| r.s.id == id),
                };
                let Some(i) = i else { return Effect::None };
                self.cursor = i;
                return self.pick(i);
            }
            Msg::Finish if self.mode == Mode::Multi && !self.chosen.is_empty() => return Effect::Group(self.chosen.clone()),
            Msg::Finish => {}
            Msg::Close => return Effect::Close,
            // Starts in a typed folder when it exists.
            Msg::Browse => return Effect::Browse(Some(PathBuf::from(self.search.trim())).filter(|p| p.is_absolute() && p.is_dir())),
        }
        Effect::None
    }

    /// Moves the cursor by `by` rows (0: just clamps it) and keeps it in the drawn window.
    fn step(&mut self, by: isize) {
        let n = self.len();
        self.cursor = (self.cursor as isize + by).clamp(0, n.saturating_sub(1) as isize) as usize;
        if self.cursor < self.top {
            self.top = self.cursor;
        } else if self.cursor >= self.top + ROWS {
            self.top = self.cursor + 1 - ROWS;
        }
        self.top = self.top.min(n.saturating_sub(ROWS));
    }

    /// Row `i`: Single resumes it, Multi ticks or unticks it. A row with no folder, or a gone
    /// one, can't be picked.
    fn pick(&mut self, i: usize) -> Effect {
        if self.mode == Mode::Folder {
            return self.folder_rows().get(i).map_or(Effect::None, |r| Effect::Folder(r.path.clone()));
        }
        let rows = self.rows();
        let Some(c) = rows.get(i).filter(|r| r.ok()).map(|r| (r.s.id.clone(), r.title.clone(), r.folder.clone().unwrap_or_default()))
        else {
            return Effect::None;
        };
        match self.mode {
            Mode::Single | Mode::Folder => Effect::Resume { id: c.0, title: c.1, folder: c.2 },
            Mode::Multi => {
                match self.chosen.iter().position(|x| x.0 == c.0) {
                    Some(k) => drop(self.chosen.remove(k)),
                    None => self.chosen.push(c),
                }
                Effect::None
            }
        }
    }

    /// The rows as drawn: sessions (title; folder, open mark, age) or folders (path; sessions).
    fn lines(&self, marks: &[(String, Mark)]) -> Vec<Line> {
        if self.mode == Mode::Folder {
            return self
                .folder_rows()
                .into_iter()
                .map(|r| Line {
                    key: r.path.to_string_lossy().into_owned(),
                    title: r.label,
                    full: Some(r.path.display().to_string()),
                    meta: r.hint,
                    ok: true,
                    ticked: None,
                })
                .collect();
        }
        let now = SystemTime::now();
        self.rows()
            .into_iter()
            .map(|r| {
                let place = match (&r.folder, r.s.gone) {
                    (None, _) => "folder unknown".to_owned(),
                    (Some(f), true) => format!("{} · folder missing", tilde(f)),
                    (Some(f), false) => tilde(f),
                };
                let mark = marks.iter().find(|(id, _)| *id == r.s.id).map(|(_, m)| match m {
                    Mark::Open => "open".to_owned(),
                    Mark::Closed(w) => format!("in {w} (closed)"),
                });
                let age = crate::ago(now.duration_since(r.s.modified).map_or(0, |d| d.as_secs()));
                let meta = [Some(place), mark, Some(age)].into_iter().flatten().collect::<Vec<_>>().join(" · ");
                let ticked = (self.mode == Mode::Multi).then(|| self.chosen.iter().any(|c| c.0 == r.s.id));
                Line { ok: r.ok(), key: r.s.id.clone(), title: r.title, full: None, meta, ticked }
            })
            .collect()
    }

    /// The picker over the window: search, This folder · All folders (not for folders), the rows,
    /// and in Multi the "Open N in a workspace" button. `marks`: sessions that are tabs.
    /// `browsing`: the desktop's folder picker is open (Folder mode's Browse… waits for it).
    pub fn view<'a>(&'a self, marks: &[(String, Mark)], browsing: bool) -> Element<'a, Msg> {
        let lines = self.lines(marks);
        let n = lines.len();
        let semi = Font { weight: Weight::Semibold, ..UI_FONT };
        let placeholder = match self.mode {
            Mode::Single => "Resume a Claude session",
            Mode::Multi => "Pick the sessions for a new workspace",
            Mode::Folder => "Pick a folder, or type its path",
        };
        let input = text_input(placeholder, &self.search).id(SEARCH_ID).on_input(Msg::Search).size(14).padding([10, 12]).style(|_, _| {
            text_input::Style {
                background: Background::Color(p().panel),
                border: Border { color: p().border_hi, width: 1.0, radius: shape().control.into() },
                icon: p().strong,
                placeholder: p().placeholder_dim,
                value: p().strong,
                selection: p().selection_dim,
            }
        });

        let seg = |label: &'static str, sc: Scope, enabled: bool| {
            let on = self.scope == sc;
            let fg = if on {
                p().strong
            } else if enabled {
                p().muted
            } else {
                p().faint
            };
            button(text(label).size(11.5).font(semi).color(fg)).padding([3, 10]).on_press_maybe(enabled.then_some(Msg::Scope(sc))).style(
                move |_, _| button::Style {
                    background: on.then_some(Background::Color(p().raised)),
                    border: if on { Border { color: p().mark, width: 1.0, radius: shape().control.into() } } else { Border::default() },
                    ..button::Style::default()
                },
            )
        };
        let switch =
            container(row![seg("This folder", Scope::Folder, self.here.is_some()), seg("All folders", Scope::All, true)]).style(|_| {
                container::Style {
                    border: Border { color: p().border_hi, width: 1.0, radius: shape().control.into() },
                    ..Default::default()
                }
            });
        let mut head = row![].spacing(10).align_y(Alignment::Center);
        if self.mode != Mode::Folder {
            head = head.push(switch);
        }
        if let (Scope::Folder, Some(h)) = (self.scope, &self.here) {
            head = head.push(text(ellipsize_start(&tilde(h), 48)).size(11).color(p().dim).wrapping(text::Wrapping::None));
        }
        let count = match &self.list {
            None => "Loading…".to_owned(),
            Some(_) if n > ROWS => format!("{}–{} of {n}", self.top + 1, (self.top + ROWS).min(n)),
            Some(_) => format!("{n} {}{}", if self.mode == Mode::Folder { "folder" } else { "session" }, if n == 1 { "" } else { "s" }),
        };
        head = head.push(Space::new().width(Length::Fill)).push(text(count).size(11).color(p().dim));

        let mut list = column![];
        for (k, r) in lines.into_iter().enumerate().skip(self.top).take(ROWS) {
            let on = k == self.cursor;
            let ok = r.ok;
            let (fg, dim) = match (on, ok) {
                (true, true) => (p().on_picked, p().on_picked_dim),
                (true, false) => (p().on_picked_off, p().on_picked_off_dim),
                (false, true) => (p().strong, p().dim),
                (false, false) => (p().faint, p().faint),
            };
            let mut line = row![].spacing(10).align_y(Alignment::Center);
            if let Some(ticked) = r.ticked {
                let mark_c = if on { p().on_picked } else { p().strong };
                let tick = container(Space::new()).width(12).height(12).style(move |_| container::Style {
                    background: ticked.then_some(Background::Color(mark_c)),
                    border: Border { color: if ok { mark_c } else { p().faint }, width: 1.0, radius: (shape().control / 2.0).into() },
                    ..Default::default()
                });
                line = line.push(tick);
            }
            // A folder: "/tools/throbac - /home/…/tools/throbac", the full path dim.
            let mut title = row![text(ellipsize_end(&r.title, 96)).size(13).color(fg).wrapping(text::Wrapping::None)];
            if let Some(full) = &r.full {
                title = title.push(text(format!(" - {}", ellipsize_start(full, 80))).size(13).color(dim).wrapping(text::Wrapping::None));
            }
            line = line.push(
                column![title, text(ellipsize_start(&r.meta, 110)).size(11).font(semi).color(dim).wrapping(text::Wrapping::None),]
                    .spacing(2)
                    .width(Length::Fill),
            );
            let face = container(line).padding([5, 12]).height(ROW_H).width(Length::Fill).align_y(Alignment::Center).clip(true);
            list = list.push(button(face).padding(0).width(Length::Fill).on_press_maybe(ok.then_some(Msg::Click(r.key))).style(
                move |_, st| button::Style {
                    background: if on {
                        Some(Background::Color(p().picked))
                    } else {
                        (st == button::Status::Hovered).then_some(Background::Color(p().hover))
                    },
                    border: Border { radius: shape().row.into(), ..Border::default() },
                    ..button::Style::default()
                },
            ));
        }
        let body: Element<'a, Msg> = if n == 0 && self.list.is_none() {
            empty("Loading sessions…")
        } else if n == 0 {
            empty(if self.mode == Mode::Folder {
                "No folders match. Type a folder's path (/… or ~/…) to use any folder."
            } else if !self.search.trim().is_empty() {
                "No sessions match."
            } else if self.scope == Scope::Folder {
                "No Claude sessions in this folder yet."
            } else {
                "No Claude sessions found."
            })
        } else {
            mouse_area(list)
                .on_scroll(|d| {
                    Msg::Wheel(match d {
                        ScrollDelta::Lines { y, .. } => -y * 3.0,
                        ScrollDelta::Pixels { y, .. } => -y / ROW_H,
                    })
                })
                .into()
        };

        let hint = |s: &'a str| text(s).size(11).color(p().dim);
        let foot: Element<'a, Msg> = match self.mode {
            Mode::Single => row![hint("↑↓ move · Enter resumes · Esc closes")].into(),
            Mode::Folder => row![hint("↑↓ move · Enter opens the tab there · Browse… picks any folder · Esc closes")].into(),
            Mode::Multi => {
                let k = self.chosen.len();
                let label = text(format!("Open {k} in a workspace"))
                    .size(12.5)
                    .font(Font { weight: Weight::Bold, ..UI_FONT })
                    .color(if k > 0 { p().on_fill } else { p().faint });
                let go = button(label).padding([5, 12]).on_press_maybe((k > 0).then_some(Msg::Finish)).style(move |_, st| button::Style {
                    background: Some(Background::Color(match (k > 0, st) {
                        (false, _) => p().hover,
                        (true, button::Status::Hovered) => p().fill_hover,
                        (true, _) => p().fill,
                    })),
                    border: Border { radius: shape().control.into(), ..Border::default() },
                    ..button::Style::default()
                });
                row![hint("Enter or Space ticks · Esc closes"), Space::new().width(Length::Fill), hint("Ctrl+Enter"), go]
                    .spacing(10)
                    .align_y(Alignment::Center)
                    .into()
            }
        };

        // As tall as the rows drawn (at least one), so a short list makes a short box.
        let body_h = ROW_H * n.clamp(1, ROWS) as f32;
        // Folder mode: Browse… beside the field; one picker at a time (it is its own window).
        let input: Element<'a, Msg> = if self.mode == Mode::Folder {
            let label = if browsing { "Browsing…" } else { "Browse…" };
            let browse = button(text(label).size(12.5).font(UI_FONT))
                .padding([9, 14])
                .on_press_maybe((!browsing).then_some(Msg::Browse))
                .style(|_, st| button::Style {
                    background: Some(Background::Color(if st == button::Status::Hovered { p().hover } else { p().panel })),
                    text_color: if st == button::Status::Disabled { p().disabled } else { p().text },
                    border: Border { color: p().border_hi, width: 1.0, radius: shape().control.into() },
                    ..button::Style::default()
                });
            row![input, browse].spacing(6).align_y(Alignment::Center).into()
        } else {
            input.into()
        };
        let panel = container(column![input, head, container(body).height(body_h), foot].spacing(8))
            .padding(8)
            .width(Length::Fill)
            .max_width(720)
            .style(|_| container::Style {
                background: Some(Background::Color(p().element)),
                border: Border { color: p().border_hi, width: 1.0, radius: shape().surface.into() },
                ..Default::default()
            });
        // A click on the dim backdrop closes; the panel (opaque) keeps its own clicks.
        let scrim = container(opaque(panel))
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .padding(Padding { top: 60.0, left: 16.0, right: 16.0, bottom: 0.0 })
            .style(|_| container::Style { background: Some(Background::Color(p().scrim_soft)), ..Default::default() });
        opaque(mouse_area(scrim).on_press(Msg::Close))
    }
}

fn empty<'a>(s: &'a str) -> Element<'a, Msg> {
    container(text(s).size(12).color(p().dim)).padding([12, 12]).into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn the_voice_folder_is_left_out() {
        let list = vec![
            s("a", "fix it", Some("/home/u/proj"), false, 1),
            s("b", "", Some("/home/u/.local/share/throbac/voice"), false, 2),
            s("c", "old", None, false, 3),
        ];
        let ids: Vec<String> =
            without(list.clone(), Some(Path::new("/home/u/.local/share/throbac/voice"))).into_iter().map(|s| s.id).collect();
        assert_eq!(ids, ["a", "c"]);
        assert_eq!(without(list, None).len(), 3);
    }

    fn s(id: &str, title: &str, folder: Option<&str>, gone: bool, mins: u64) -> SessionInfo {
        SessionInfo {
            id: id.into(),
            title: title.into(),
            summary: None,
            custom_title: None,
            folder: folder.map(PathBuf::from),
            gone,
            modified: SystemTime::UNIX_EPOCH + Duration::from_secs(mins * 60),
            size: 1,
        }
    }

    fn loaded(scope: Scope, l: Vec<SessionInfo>) -> Msg {
        Msg::Loaded(scope, Arc::new(l))
    }

    #[test]
    fn single_loads_by_scope_and_resumes_pickable_rows() {
        let here = PathBuf::from("/home/user/ferry");
        let (mut p, e) = Picker::new(Mode::Single, Some(here.clone()));
        assert_eq!(e, Effect::Load { scope: Scope::Folder, here: Some(here.clone()) });
        p.update(loaded(Scope::All, vec![s("stale", "x", None, false, 1)]));
        assert!(p.list.is_none(), "a list for another scope is dropped");
        // This folder: a transcript without a cwd ran here.
        p.update(loaded(Scope::Folder, vec![s("a", "Fix decode", None, false, 3), s("b", "Relay", Some("/home/user/ferry"), false, 2)]));
        assert_eq!(p.update(Msg::Submit), Effect::Resume { id: "a".into(), title: "Fix decode".into(), folder: here.clone() });

        assert_eq!(p.update(Msg::Scope(Scope::All)), Effect::Load { scope: Scope::All, here: Some(here.clone()) });
        assert!(p.list.is_none());
        p.update(loaded(
            Scope::All,
            vec![
                s("gone", "Old", Some("/tmp/gone"), true, 9),
                s("none", "No cwd", None, false, 8),
                s("ok", "Relay timeouts", Some("/home/user/relay"), false, 7),
            ],
        ));
        assert_eq!(p.update(Msg::Submit), Effect::None, "folder missing");
        p.update(Msg::Down);
        assert_eq!(p.update(Msg::Submit), Effect::None, "folder unknown");
        assert_eq!(p.update(Msg::Click("gone".into())), Effect::None);
        p.update(Msg::Search("RELAY time".into()));
        assert_eq!(p.rows().len(), 1, "every word matches, any case");
        assert_eq!(
            p.update(Msg::Submit),
            Effect::Resume { id: "ok".into(), title: "Relay timeouts".into(), folder: "/home/user/relay".into() }
        );
        assert_eq!(p.update(Msg::Close), Effect::Close);
        let _ = p.view(&[("ok".into(), Mark::Closed("relay".into()))], false);
    }

    #[test]
    fn multi_ticks_with_space_enter_and_click_then_finishes() {
        let (mut p, e) = Picker::new(Mode::Multi, Some("/home/user/ferry".into()));
        assert_eq!(e, Effect::Load { scope: Scope::All, here: Some("/home/user/ferry".into()) });
        p.update(loaded(
            Scope::All,
            (0..3).map(|i| s(&format!("s{i}"), &format!("Session {i}"), Some("/home/user/ferry"), false, 10 - i)).collect(),
        ));
        assert_eq!(p.update(Msg::Finish), Effect::None, "nothing ticked");
        assert_eq!(p.update(Msg::Search(" ".into())), Effect::None);
        assert_eq!((p.chosen.len(), p.search.as_str()), (1, ""), "Space ticks before anything is typed");
        p.update(Msg::Down);
        p.update(Msg::Down);
        p.update(Msg::Submit);
        p.update(Msg::Click("s1".into()));
        p.update(Msg::Click("s1".into()));
        let Effect::Group(g) = p.update(Msg::Finish) else { panic!() };
        assert_eq!(g.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(), ["s0", "s2"], "in tick order; s1 ticked then unticked");
        p.update(Msg::Search("s".into()));
        p.update(Msg::Search("s ".into()));
        assert_eq!(p.search, "s ", "once typing, Space is text");
        let _ = p.view(&[], true);
    }

    /// Folder rows are named by their last two folders.
    #[test]
    fn folder_rows_named_by_their_last_two_folders() {
        assert_eq!(last_two(Path::new("/home/user/code/tools/throbac")), "/tools/throbac");
        assert_eq!(last_two(Path::new("/home/user/Desktop/claude")), "/Desktop/claude");
        assert_eq!(last_two(Path::new("/etc")), "/etc");
        assert_eq!(last_two(Path::new("/")), "/");
    }

    /// Folders: newest use first with a count, workspace roots after, missing ones left out; a
    /// typed folder path is offered first.
    #[test]
    fn folder_mode_lists_folders_and_takes_a_typed_path() {
        let d = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../target/test-tmp/picker-folders-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let (ferry, relay, root, other) = (d.join("ferry"), d.join("relay"), d.join("ws-root"), d.join("other"));
        for f in [&ferry, &relay, &root, &other] {
            std::fs::create_dir_all(f).unwrap();
        }
        let f = |p: &Path| p.to_str().unwrap().to_owned();
        let (mut p, e) = Picker::folders(vec![ferry.clone(), root.clone(), root.clone(), d.join("gone-root")]);
        assert_eq!(e, Effect::Load { scope: Scope::All, here: None });
        p.update(loaded(
            Scope::All,
            vec![
                s("a", "t", Some(&f(&relay)), false, 9),
                s("b", "t", Some(&f(&ferry)), false, 8),
                s("c", "t", Some(&f(&relay)), false, 7),
                s("g", "t", Some("/gone"), true, 6),
                s("n", "t", None, false, 5),
            ],
        ));
        let rows = p.folder_rows();
        let got: Vec<(&Path, &str)> = rows.iter().map(|r| (r.path.as_path(), r.hint.split(" · ").next().unwrap())).collect();
        assert_eq!(got, [(relay.as_path(), "2 sessions"), (ferry.as_path(), "1 session"), (root.as_path(), "no sessions yet")]);
        p.update(Msg::Down);
        assert_eq!(p.update(Msg::Submit), Effect::Folder(ferry.clone()));
        assert_eq!(p.update(Msg::Click(f(&root))), Effect::Folder(root.clone()));

        p.update(Msg::Search(f(&other)));
        assert_eq!(p.folder_rows()[0].label, format!("Use {}", last_two(&other)));
        assert_eq!(p.update(Msg::Submit), Effect::Folder(other.clone()), "a typed folder, first");
        assert_eq!(p.update(Msg::Browse), Effect::Browse(Some(other.clone())), "Browse… starts in a typed folder");
        p.update(Msg::Search("ws-ro".into()));
        assert_eq!(p.folder_rows().len(), 1);
        assert_eq!(p.update(Msg::Browse), Effect::Browse(None), "search words aren't a folder");
        p.update(Msg::Search(f(&d.join("nope"))));
        assert!(p.folder_rows().is_empty(), "a path that isn't a folder");
        assert_eq!(p.update(Msg::Browse), Effect::Browse(None));
        let _ = p.view(&[], true);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn keys_and_the_drawn_window() {
        let k = |n: Named, m: Modifiers| on_key(&Key::Named(n), m);
        assert!(matches!(k(Named::Enter, Modifiers::CTRL), Some(Msg::Finish)));
        assert!(matches!(k(Named::Enter, Modifiers::empty()), Some(Msg::Submit)));
        assert!(matches!(k(Named::Escape, Modifiers::empty()), Some(Msg::Close)));
        assert!(k(Named::Tab, Modifiers::empty()).is_none());

        let (mut p, _) = Picker::new(Mode::Single, None);
        p.update(loaded(Scope::All, (0..20).map(|i| s(&format!("s{i}"), "t", Some("/x"), false, 100 - i)).collect()));
        for _ in 0..12 {
            p.update(Msg::Down);
        }
        assert_eq!((p.cursor, p.top), (12, 12 + 1 - ROWS));
        p.update(Msg::Wheel(100.0));
        assert_eq!(p.top, 20 - ROWS, "the wheel stops at the end");
        p.update(Msg::Wheel(-0.5));
        p.update(Msg::Wheel(-0.6));
        assert_eq!(p.top, 20 - ROWS - 1, "small wheel steps add up");
        assert_eq!(p.update(Msg::Scope(Scope::Folder)), Effect::None, "no shown tab: no This folder");
    }
}
