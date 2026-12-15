//! Chat view: a Claude tab in machine mode, its conversation laid out
//! by termcode-chat on a cell grid and drawn here. Only visible rows are drawn; the transcript
//! sticks to the bottom while it streams unless the user scrolled up.

use std::cell::{Cell, RefCell};
use std::time::Instant;

use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer::{self, Quad};
use iced::advanced::text::{self, Paragraph as _, Text};
use iced::advanced::widget::{self, Tree, Widget};
use iced::advanced::{Clipboard, Shell, clipboard};
use iced::alignment::Vertical;
use iced::font::{Style as FontStyle, Weight};
use iced::keyboard::{self, Key, key::Named};
use iced::widget::text_editor::{self, Binding, Cursor, Edit, Motion};
use iced::{Background, Border, Color, Event, Font, Length, Padding, Pixels, Point, Rectangle, Size, mouse};
use termcode_chat::aliases::Alias;
use termcode_chat::{Doc, Rgb, complete, files, picker, screen, statusline, style};
use termcode_core::machine;
use termcode_core::select::{self, Piece, Pos, Selection};
use termcode_core::view;

use crate::terminal::FONT;
use crate::theme::{Slot, p, shape};
use crate::{Message, UI_FONT, card, shortcut};

const FONT_SIZE: f32 = 13.0;
/// The input box's mono size.
const INPUT_SIZE: f32 = 13.5;
/// Chat rows are taller than terminal rows.
const ROW_HEIGHT: f32 = 21.0;
const MIN_COLS: usize = 48;
const MAX_COLS: usize = 108;
const WHEEL_ROWS: f32 = 3.0;
/// Space above the first row and below the last.
const PAD: f32 = 24.0;
/// Clicks closer than this make a double or triple click.
const MULTI_CLICK: std::time::Duration = std::time::Duration::from_millis(400);
/// The jump control: a filled button, 12/700, right 18, bottom 10.
const JUMP_LABEL: &str = "↓ Latest";
const JUMP_SIZE: Size = Size::new(80.0, 24.0);
/// JetBrains Mono's advance at 13 px, until the first layout measures it.
const ADVANCE: f32 = 7.8;

/// The input box's widget id; one chat view is on screen at a time.
pub const INPUT_ID: &str = "chat-input";
/// Undo steps kept per input.
const UNDO_MAX: usize = 200;

/// A running chat tab.
pub struct Session {
    pub chat: machine::Chat,
    pub doc: RefCell<Doc>,
    /// The chat view's scroll, selection and jump.
    pub pane: Pane,
    /// The input box: this tab's draft.
    pub input: text_editor::Content,
    undo: Vec<(String, Cursor)>,
    redo: Vec<(String, Cursor)>,
    /// The last edit typed a word character: the next one joins its undo step.
    typing: bool,
    /// ↑ / ↓ through what was sent: how far back (0 = the newest) and the draft put aside.
    recall: Option<(usize, String)>,
    /// Each can_use_tool request as Claude sent it (for its permission_suggestions), by id.
    requests: std::collections::HashMap<String, serde_json::Value>,
    /// The card for the oldest pending request.
    pub card: Option<card::Card>,
    /// The draft put aside while the input box types for the card.
    stash: Option<String>,
    /// The model / effort picker (Alt+P, or a click on the footer's model).
    pub picker: Option<Picker>,
    /// The tab's stored effort and mode, applied once Claude has answered `initialize`.
    pub restore_effort: Option<String>,
    pub restore_mode: Option<String>,
    /// The tab's folder (the `@` menu's root).
    pub cwd: std::path::PathBuf,
    /// The `/` or `@` menu over the input, while the word at the caret calls for one.
    pub menu: Option<InputMenu>,
    /// Terms from this chat, for Tab's ghost completion.
    pub complete: complete::Index,
    /// The folder's files, loaded off the UI thread.
    pub files: Option<std::sync::Arc<files::Index>>,
    /// Items already checked for files Claude wrote (`written_files`) and for links (`new_links`).
    assets_seen: usize,
    links_seen: usize,
    /// Images attached to the draft (chips above the box), sent with it as "Image #N".
    pub images: Vec<crate::images::Stored>,
    /// When the running turn was sent: files changed since then are "made by Claude".
    pub turn_start: Option<std::time::SystemTime>,
    /// When each of your messages was sent (Unix seconds), by uuid: the rewind list's times.
    pub sent_at: std::collections::HashMap<String, i64>,
    /// The turn the sidebar's Steps tab shows (a click on its toggle picked it).
    pub steps: Option<Steps>,
    /// Idle-tab sleep: throbac closed this tab's Claude to free memory (the conversation stays
    /// on screen); the next message starts it again with `--resume` (`wake`).
    pub asleep: bool,
    /// Claude's last output or your last message: how long the tab has been idle.
    pub active_at: std::time::Instant,
    /// The update guard has seen this Claude's handshake.
    pub checked: bool,
}

/// One turn's steps, as the sidebar's Steps tab draws them: a second Doc over the same
/// conversation, at the sidebar's width, with its own scroll and selection.
pub struct Steps {
    /// The item the turn starts at (`termcode_chat::Click::Steps`).
    pub turn: usize,
    pub doc: RefCell<Doc>,
    pub pane: Pane,
}

/// What a chat shows, carried from a process that ends to the one replacing it (rewind).
pub struct Shown {
    items: Vec<termcode_core::conversation::Item>,
    stamps: Vec<termcode_core::conversation::Stamp>,
    ends: Vec<termcode_core::conversation::TurnEnd>,
    parents: std::collections::HashMap<String, termcode_core::conversation::Parent>,
    sent_at: std::collections::HashMap<String, i64>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MenuKind {
    Slash,
    Files,
}

/// The input's `/` (commands and aliases) or `@` (files) menu.
#[derive(Debug)]
pub struct InputMenu {
    pub kind: MenuKind,
    pub rows: Vec<picker::Row>,
    pub cur: usize,
    /// The chars a pick replaces (the `/word` or `@word`).
    range: (usize, usize),
}

/// An input menu action, from a key or a click.
#[derive(Debug, Clone)]
pub enum MenuAct {
    Step(isize),
    Pick,
    Click(usize),
    Close,
}

/// Rows shown at most.
const MENU_ROWS: usize = 40;

/// throbac's own commands, which win over Claude's: the `/` menu's TERMCODE ones (/rewind and
/// /resume among them), /rc and the user's aliases.
pub fn own_commands(aliases: &[Alias]) -> Vec<&str> {
    let mut own: Vec<&str> = picker::TC_COMMANDS.iter().map(|(n, _)| *n).collect();
    own.push("rc");
    own.extend(aliases.iter().map(|a| a.name.as_str()));
    own
}

/// The caret as a char offset into `text` (iced's column is a byte offset in its line).
fn caret_offset(text: &str, c: Cursor) -> usize {
    let mut lines = text.split('\n');
    let before: usize = lines.by_ref().take(c.position.line).map(|l| l.chars().count() + 1).sum();
    let line = text.split('\n').nth(c.position.line).unwrap_or_default();
    before + line.get(..c.position.column).map_or(c.position.column, |l| l.chars().count())
}

/// The line and byte column of char `offset` in `text`.
fn position_of(text: &str, offset: usize) -> text_editor::Position {
    let head: String = text.chars().take(offset).collect();
    let line = head.matches('\n').count();
    let column = head.rsplit('\n').next().unwrap_or_default().len();
    text_editor::Position { line, column }
}

/// How long a jumped-to item flashes.
pub const FLASH: std::time::Duration = std::time::Duration::from_millis(1600);

/// The highlighted model row and the effort chosen for it.
#[derive(Debug, Clone, PartialEq)]
pub struct Picker {
    pub row: usize,
    pub effort: Option<String>,
    /// The pointer is over the picker: a press elsewhere closes it.
    pub hover: bool,
}

/// A picker action, from a key or a click.
#[derive(Debug, Clone)]
pub enum Pick {
    Open,
    Row(usize),
    /// ↑ / ↓.
    Step(isize),
    Effort(String),
    /// ← / →.
    Shift(isize),
    Apply,
    Close,
    /// The pointer entered (true) or left the picker.
    Hover(bool),
}

/// MANUAL → ACCEPT EDITS → PLAN → AUTO (when the model has it) → MANUAL. Bypass is never cycled
/// into (Claude refuses it unless launched for it); from bypass the cycle goes to MANUAL.
pub fn next_mode(mode: &str, auto: bool) -> &'static str {
    match mode {
        "" | "default" => "acceptEdits",
        "acceptEdits" => "plan",
        "plan" if auto => "auto",
        _ => "default",
    }
}

/// The models row Claude is running now.
pub fn current_model(chat: &machine::Chat) -> Option<usize> {
    let now = chat.conv.model.as_deref()?;
    chat.models.iter().position(|m| m.id == now || m.value == now)
}

impl Session {
    pub fn new(chat: machine::Chat) -> Session {
        Session {
            chat,
            doc: RefCell::new(Doc::new()),
            pane: Pane::new(),
            input: text_editor::Content::new(),
            undo: Vec::new(),
            redo: Vec::new(),
            typing: false,
            recall: None,
            requests: std::collections::HashMap::new(),
            card: None,
            stash: None,
            picker: None,
            restore_effort: None,
            restore_mode: None,
            cwd: std::path::PathBuf::new(),
            menu: None,
            complete: complete::Index::new(),
            files: None,
            assets_seen: 0,
            links_seen: 0,
            turn_start: None,
            images: Vec::new(),
            sent_at: std::collections::HashMap::new(),
            steps: None,
            asleep: false,
            active_at: std::time::Instant::now(),
            checked: false,
        }
    }

    /// Could sleep now: nothing under way (no turn, card, background task or pending answer),
    /// and idle for `after`.
    pub fn can_sleep(&self, after: std::time::Duration) -> bool {
        use termcode_core::conversation::Status;
        !self.asleep
            && self.chat.ready()
            && self.chat.exited.is_none()
            && !matches!(self.chat.conv.status, Status::Working | Status::Waiting)
            && self.card.is_none()
            && !self.chat.conv.pending()
            && self.chat.conv.background().next().is_none()
            && !self.chat.usage_pending()
            && self.active_at.elapsed() >= after
    }

    /// Go to line: chat line `line` (from 0) comes into view, its item flashing.
    pub fn go_to(&self, line: usize) {
        self.pane.show.set(Some(line));
        if let Some(item) = self.doc.borrow().item_at(line) {
            self.pane.flash.set(Some((item, Instant::now())));
        }
    }

    /// A restart ends this Claude mid-way: nothing stays under way (no turn, card or task).
    pub fn settle(&mut self) {
        self.chat.conv.settle();
        self.sync_card();
    }

    /// Puts the tab to sleep: Claude gets EOF and exits; its Exited is then expected.
    pub fn sleep(&mut self) {
        self.asleep = true;
        self.chat.close();
    }

    /// A sleeping tab's new Claude (started with `--resume`): it takes over the conversation as
    /// shown, so nothing on screen changes.
    pub fn wake(&mut self, chat: machine::Chat) {
        let conv = std::mem::take(&mut self.chat.conv);
        self.chat = chat;
        self.chat.conv = conv;
        // Its models come later: a picker left open would point past them.
        self.picker = None;
        self.requests.clear();
        self.checked = false;
        self.asleep = false;
        self.active_at = std::time::Instant::now();
    }

    /// Shows turn `turn`'s steps in the sidebar: at its first failed step (flashing), at the top
    /// of a finished turn, or following a live one at the bottom. The turn already shown keeps
    /// its scroll.
    pub fn show_steps(&mut self, turn: usize) {
        if self.steps.as_ref().is_some_and(|v| v.turn == turn) {
            return;
        }
        let mut doc = Doc::steps(turn);
        doc.set_cwd(&self.cwd.to_string_lossy());
        let pane = Pane::new();
        let flow = self.doc.borrow();
        // Newest first: it opens at the top, where a live turn's new steps arrive.
        if let Some(i) = flow.first_failed(turn) {
            pane.jump.set(Some(i));
        }
        drop(flow);
        self.steps = Some(Steps { turn, doc: RefCell::new(doc), pane });
    }

    /// The Steps tab's run when it is Claude's latest (it follows Claude to the next one).
    fn watching_run(&self) -> Option<usize> {
        self.steps.as_ref().map(|v| v.turn).filter(|&t| termcode_chat::run_after(&self.chat.conv.items, t).is_none())
    }

    /// The Steps tab watching run `watching` moves on to Claude's next run in the same turn. The
    /// flow learns of the new run first, or the tab would show nothing until the next frame.
    fn follow_run(&mut self, watching: Option<usize>) {
        let Some(next) = watching.and_then(|t| termcode_chat::run_after(&self.chat.conv.items, t)) else { return };
        let cols = self.doc.borrow().cols();
        if cols > 0 {
            self.doc.borrow_mut().sync(&self.chat.conv, cols);
        }
        self.show_steps(next);
    }

    /// The Steps tab's turn, while the chat still has it (a rewind or /clear can take it away).
    pub fn shown_steps(&self) -> Option<&Steps> {
        self.steps.as_ref().filter(|v| self.doc.borrow().turn(v.turn).is_some())
    }

    /// Takes what the chat shows (rewind: the old process is ending).
    pub fn take_shown(&mut self) -> Shown {
        let conv = &mut self.chat.conv;
        Shown {
            items: std::mem::take(&mut conv.items),
            stamps: std::mem::take(&mut conv.stamps),
            ends: std::mem::take(&mut conv.ends),
            parents: std::mem::take(&mut conv.parents),
            sent_at: std::mem::take(&mut self.sent_at),
        }
    }

    /// Shows what an ended process showed, until the rewind's cut. The list is replaced, not
    /// grown, so the caches start over.
    pub fn put_shown(&mut self, shown: Shown) {
        self.chat.conv.items = shown.items;
        self.chat.conv.stamps = shown.stamps;
        self.chat.conv.ends = shown.ends;
        self.chat.conv.parents = shown.parents;
        self.sent_at = shown.sent_at;
        let mut doc = Doc::new();
        doc.set_cwd(&self.cwd.to_string_lossy());
        self.doc = RefCell::new(doc);
        self.complete = complete::Index::new();
        self.complete.sync(&self.chat.conv.items);
        self.steps = None;
    }

    /// The rewound Claude is up: drops your message `cut` and everything after it (`None`:
    /// everything, a new session), puts its text back in an empty input, and sets the parent
    /// of the next prompt. What pointed into the dropped part starts over, as after /clear.
    /// False when the message isn't shown any more.
    pub fn rewound(&mut self, cut: Option<&str>, tip: termcode_core::conversation::Parent, text: &str) -> bool {
        use termcode_core::conversation::Item;
        let items = &mut self.chat.conv.items;
        let at = match cut {
            None => Some(0),
            Some(u) => items.iter().position(|i| matches!(i, Item::User { uuid: Some(x), .. } if x == u)),
        };
        let Some(at) = at else { return false };
        items.truncate(at);
        self.chat.conv.stamps.truncate(at);
        self.chat.conv.ends.retain(|e| e.items <= at);
        if self.steps.as_ref().is_some_and(|v| v.turn >= at) {
            self.steps = None;
        }
        self.chat.conv.tip = tip;
        self.assets_seen = self.assets_seen.min(at);
        self.links_seen = self.links_seen.min(at);
        self.recall = None;
        self.pane.sel.borrow_mut().clear();
        self.pane.top.set(None);
        self.pane.jump.set(None);
        // A Doc not laid out yet (no frame since put_shown) waits for the view's width.
        let cols = self.doc.borrow().cols();
        if cols > 0 {
            self.doc.borrow_mut().sync(&self.chat.conv, cols);
        }
        self.complete.sync(&self.chat.conv.items);
        if self.input.text().trim().is_empty() {
            self.set_input(text);
        }
        true
    }

    /// Files Claude created or edited (successful Write / Edit / MultiEdit / NotebookEdit) since
    /// the last call, as (path, "created by Claude" | "edited by Claude").
    pub fn written_files(&mut self) -> Vec<(String, &'static str)> {
        let items = &self.chat.conv.items;
        let mut out = Vec::new();
        let mut i = self.assets_seen;
        while let Some(item) = items.get(i) {
            if let termcode_core::conversation::Item::Tool(t) = item {
                // shortcut: a call that never gets a result (an interrupted turn) holds back the
                // ones after it; rescan from 0 if that shows up in practice.
                let Some(r) = &t.result else { break };
                let from = match t.name.as_str() {
                    "Write" => Some("created by Claude"),
                    "Edit" | "MultiEdit" | "NotebookEdit" => Some("edited by Claude"),
                    _ => None,
                };
                let path = t.input.get("file_path").or_else(|| t.input.get("notebook_path")).and_then(serde_json::Value::as_str);
                if let (Some(from), Some(p), false) = (from, path, r.is_error) {
                    out.push((p.to_owned(), from));
                }
            }
            i += 1;
        }
        self.assets_seen = i;
        out
    }

    /// Web pages since the last call: ones Claude fetched (a WebFetch that worked) and links in
    /// your messages and Claude's finished replies, as (url, where from). Stops at a reply still
    /// streaming or a tool still running, to read them whole next time.
    pub fn new_links(&mut self) -> Vec<(String, &'static str)> {
        use termcode_core::conversation::Item;
        let items = &self.chat.conv.items;
        let mut out: Vec<(String, &'static str)> = Vec::new();
        let mut push = |url: String, from: &'static str| {
            let url = url.trim_end_matches(['*', '_', '~']).to_owned();
            if url.len() > 10 && !out.iter().any(|(u, _)| *u == url) {
                out.push((url, from));
            }
        };
        let urls = |text: &str| {
            termcode_chat::links::find(text)
                .into_iter()
                .filter(|f| f.kind == termcode_chat::LinkKind::Url)
                .map(|f| f.target)
                .collect::<Vec<_>>()
        };
        let mut i = self.links_seen;
        while let Some(item) = items.get(i) {
            match item {
                Item::User { text, .. } => urls(text).into_iter().for_each(|u| push(u, "you sent")),
                Item::Assistant { done: false, .. } => break,
                Item::Assistant { text, .. } => urls(text).into_iter().for_each(|u| push(u, "from Claude")),
                Item::Tool(t) if t.result.is_none() => break,
                Item::Tool(t) if t.name == "WebFetch" && t.result.as_ref().is_some_and(|r| !r.is_error) => {
                    if let Some(u) = t
                        .input
                        .get("url")
                        .and_then(serde_json::Value::as_str)
                        .filter(|u| u.starts_with("http://") || u.starts_with("https://"))
                    {
                        push(u.to_owned(), "fetched by Claude");
                    }
                }
                _ => {}
            }
            i += 1;
        }
        self.links_seen = i;
        out
    }

    /// Where `/name` runs when it is one of Claude Code's screen-only commands (`screen`);
    /// `terminal`: `terminal_slash_commands` as known (see `terminal_commands` in main). None for
    /// anything else. Before Claude's initialize answer its own commands aren't known: the table
    /// catches all of its commands then (each works in a screen), so none reaches the model.
    pub fn screen_cmd(&self, name: &str, aliases: &[Alias], terminal: &[String]) -> Option<screen::Hit> {
        let own = own_commands(aliases);
        let machine = self.chat.init_response.as_ref().map(screen::machine_names).unwrap_or_default();
        screen::classify(name, &screen::Known { own: &own, machine: &machine, terminal })
    }

    /// Opens, updates or closes the `/` / `@` menu for the word at the caret.
    pub fn refresh_menu(&mut self, aliases: &[Alias], terminal: &[String]) {
        let text = self.input.text();
        let chars: Vec<char> = text.chars().collect();
        let caret = caret_offset(&text, self.input.cursor()).min(chars.len());
        let start = chars[..caret].iter().rposition(|c| c.is_whitespace()).map_or(0, |i| i + 1);
        let end = chars[caret..].iter().position(|c| c.is_whitespace()).map_or(chars.len(), |i| caret + i);
        let word: String = chars[start..caret].iter().collect();
        self.menu = None;
        let (kind, rows) = if start == 0 && word.starts_with('/') {
            // Commands only at the start of the message.
            let init = self.chat.init_response.as_ref();
            let own = own_commands(aliases);
            let machine = init.map(screen::machine_names).unwrap_or_default();
            let known = screen::Known { own: &own, machine: &machine, terminal };
            let claude = screen::menu(init.map(|v| picker::claude_commands(v, &[])).unwrap_or_default(), &known);
            (MenuKind::Slash, picker::slash(&claude, aliases, &picker::TC_COMMANDS, &word[1..]))
        } else if let (Some(query), Some(index)) = (word.strip_prefix('@'), self.files.as_ref()) {
            let recent = files::mentioned(&self.chat.conv.items, &self.cwd);
            let hits = index.lookup(query, &recent, MENU_ROWS);
            (
                MenuKind::Files,
                hits.into_iter()
                    .map(|h| picker::Row { name: h.path, description: String::new(), tag: String::new(), pos: h.pos })
                    .collect(),
            )
        } else {
            return;
        };
        if !rows.is_empty() {
            let rows = rows.into_iter().take(MENU_ROWS).collect();
            self.menu = Some(InputMenu { kind, rows, cur: 0, range: (start, end) });
        }
    }

    /// The highlighted `/` row is exactly the typed word: Enter then sends instead of picking.
    pub fn menu_exact(&self) -> bool {
        let Some(m) = self.menu.as_ref().filter(|m| m.kind == MenuKind::Slash) else { return false };
        let word: String = self.input.text().chars().skip(m.range.0).take(m.range.1 - m.range.0).collect();
        m.rows.get(m.cur).is_some_and(|r| word == format!("/{}", r.name))
    }

    /// A menu key or click. True when it picked (the caller puts focus back in the input).
    pub fn menu_act(&mut self, act: MenuAct) -> bool {
        let Some(m) = self.menu.as_mut() else { return false };
        let n = m.rows.len();
        let pick = match act {
            MenuAct::Step(d) => {
                m.cur = (m.cur as isize + d).rem_euclid(n as isize) as usize;
                return false;
            }
            MenuAct::Close => {
                self.menu = None;
                return false;
            }
            MenuAct::Pick => m.cur,
            MenuAct::Click(i) => i,
        };
        let Some(m) = self.menu.take() else { return false };
        let Some(row) = m.rows.get(pick) else { return false };
        let with = match m.kind {
            MenuKind::Slash => format!("/{} ", row.name),
            MenuKind::Files => format!("@{} ", row.name),
        };
        self.replace(m.range, &with);
        true
    }

    /// The ghost completion for the word at the caret (only at the end, with no menu open).
    pub fn ghost(&self) -> Option<complete::Ghost> {
        if self.menu.is_some() {
            return None;
        }
        let text = self.input.text();
        self.complete.ghost(&text, caret_offset(&text, self.input.cursor()), &[])
    }

    /// Tab with a ghost: types its suffix.
    pub fn accept_ghost(&mut self) {
        if let Some(g) = self.ghost() {
            self.edit(text_editor::Action::Edit(Edit::Paste(std::sync::Arc::new(g.suffix))));
        }
    }

    /// Replaces chars `a..b` of the input with `with` (one undo step); the caret ends after it.
    fn replace(&mut self, (a, b): (usize, usize), with: &str) {
        let text = self.input.text();
        let new: String = text.chars().take(a).chain(with.chars()).chain(text.chars().skip(b)).collect();
        self.undo.push((text, self.input.cursor()));
        self.redo.clear();
        self.typing = false;
        self.input = text_editor::Content::with_text(&new);
        self.input.move_to(Cursor { position: position_of(&new, a + with.chars().count()), selection: None });
    }

    /// A picker action. Some((model value, effort)) when it applied a change, for the stored tab.
    pub fn pick(&mut self, p: Pick) -> std::io::Result<Option<(String, Option<String>)>> {
        let models = &self.chat.models;
        if let Pick::Open = p {
            self.picker = (!models.is_empty()).then(|| Picker {
                row: current_model(&self.chat).unwrap_or(0),
                effort: self.chat.effort.clone(),
                hover: false,
            });
            return Ok(None);
        }
        let Some(pk) = self.picker.as_mut() else { return Ok(None) };
        let n = models.len();
        // The models changed under an open picker (a woken tab's Claude hasn't listed them yet).
        if pk.row >= n {
            self.picker = None;
            return Ok(None);
        }
        match p {
            Pick::Open => {}
            Pick::Row(i) => pk.row = i.min(n - 1),
            Pick::Step(d) => pk.row = (pk.row as isize + d).rem_euclid(n as isize) as usize,
            Pick::Effort(e) => pk.effort = Some(e),
            Pick::Shift(d) => {
                let levels = &models[pk.row].efforts;
                if !levels.is_empty() {
                    let at = pk.effort.as_ref().and_then(|e| levels.iter().position(|l| l == e));
                    let i = at.map_or(if d > 0 { 0 } else { levels.len() - 1 }, |i| {
                        (i as isize + d).clamp(0, levels.len() as isize - 1) as usize
                    });
                    pk.effort = Some(levels[i].clone());
                }
            }
            Pick::Close => self.picker = None,
            Pick::Hover(h) => pk.hover = h,
            Pick::Apply => {
                let Some(pk) = self.picker.take() else { return Ok(None) };
                let m = models[pk.row].clone();
                // An effort the new model doesn't have isn't sent.
                let effort = pk.effort.filter(|e| m.efforts.contains(e));
                if current_model(&self.chat) != Some(pk.row) {
                    self.chat.set_model(&m.value)?;
                }
                if let Some(e) = effort.as_ref().filter(|e| self.chat.effort.as_ref() != Some(*e)) {
                    self.chat.set_effort(e)?;
                }
                return Ok(Some((m.value, effort)));
            }
        }
        Ok(None)
    }

    /// The input box types for the card (a deny message, plan feedback; not "Other", which has
    /// the card's own field).
    pub fn writing(&self) -> bool {
        self.card.as_ref().is_some_and(|c| c.writing.is_some_and(|w| w != card::Write::Other))
    }

    /// The card's button asked for text: the input box types for it. A draft there is put aside
    /// until the cards are gone (card keys only count with an empty box).
    pub fn start_writing(&mut self) {
        let draft = self.input.text();
        if !draft.trim().is_empty() {
            self.stash = Some(match self.stash.take() {
                Some(old) => old + "\n" + &draft,
                None => draft,
            });
        }
        self.set_input("");
    }

    /// Esc while typing for the card: back to the card. False when it wasn't typing for one.
    pub fn cancel_writing(&mut self) -> bool {
        let Some(c) = self.card.as_mut().filter(|c| c.writing.is_some_and(|w| w != card::Write::Other)) else { return false };
        c.stop_writing();
        self.set_input("");
        true
    }

    /// Enter while typing for the card: sends the answer, or moves on to the next question.
    pub fn send_writing(&mut self) -> std::io::Result<()> {
        let Some(c) = self.card.as_mut() else { return Ok(()) };
        let answer = c.reply(self.input.text().trim().to_owned());
        if c.writing.is_none() || answer.is_some() {
            self.set_input("");
        }
        match answer {
            Some(a) => self.answer(a),
            None => Ok(()),
        }
    }

    /// Adds `text` to the draft on a line of its own (the annotator's lines).
    pub fn append_input(&mut self, text: &str) {
        let draft = self.input.text();
        let draft = draft.trim_end();
        let all = if draft.is_empty() { text.to_owned() } else { format!("{draft}\n{text}") };
        self.set_input(&all);
    }

    /// The draft and its caret (a char offset).
    pub fn input_at(&self) -> (String, usize) {
        let text = self.input.text();
        let caret = caret_offset(&text, self.input.cursor());
        (text, caret)
    }

    /// Voice's words in the draft: `text` with the caret at char `caret`. `undo_to`: the draft
    /// before the dictation, for Ctrl+Z (set when the words are final).
    pub fn put_input(&mut self, text: &str, caret: usize, undo_to: Option<(&str, usize)>) {
        if let Some((before, at)) = undo_to {
            self.undo.push((before.to_owned(), Cursor { position: position_of(before, at), selection: None }));
            if self.undo.len() > UNDO_MAX {
                self.undo.remove(0);
            }
            self.redo.clear();
        }
        self.input = text_editor::Content::with_text(text);
        self.input.move_to(Cursor { position: position_of(text, caret), selection: None });
        self.typing = false;
    }

    fn set_input(&mut self, text: &str) {
        self.input = text_editor::Content::with_text(text);
        self.input.perform(text_editor::Action::Move(Motion::DocumentEnd));
        self.undo.clear();
        self.redo.clear();
        self.typing = false;
    }

    /// Folds Claude's output in and keeps the card in step. True when a new card appeared.
    pub fn apply(&mut self, out: machine::Output) -> bool {
        if let machine::Output::Line(Ok(ev)) = &out
            && let termcode_core::claude::Kind::ControlRequest { request_id, .. } = &ev.kind
        {
            self.requests.insert(request_id.clone(), ev.raw["request"].clone());
        }
        let before = self.chat.conv.session_id.clone();
        let watching = self.watching_run();
        self.active_at = std::time::Instant::now();
        self.chat.apply(out);
        self.follow_run(watching);
        // /clear emptied the conversation (a new session id): what pointed into it starts over.
        if before.is_some() && self.chat.conv.session_id != before {
            self.assets_seen = 0;
            self.links_seen = 0;
            self.steps = None;
            self.pane.sel.borrow_mut().clear();
            self.pane.top.set(None);
            self.pane.jump.set(None);
            let cols = self.doc.borrow().cols();
            self.doc.borrow_mut().sync(&self.chat.conv, cols);
        }
        self.complete.sync(&self.chat.conv.items);
        self.sync_card()
    }

    /// Shows a card for the oldest pending request; one that can't be read is denied instead.
    fn sync_card(&mut self) -> bool {
        use termcode_core::conversation::{Item, RequestState};
        let pending = self.chat.conv.items.iter().find_map(|i| match i {
            Item::Request { request_id, tool_name, input, state: RequestState::Pending, .. } => {
                Some((request_id.clone(), tool_name.clone(), input.clone()))
            }
            _ => None,
        });
        match pending {
            None => {
                self.card = None;
                // The cards are gone: the draft put aside comes back.
                if let Some(draft) = self.stash.take() {
                    self.set_input(&draft);
                }
                false
            }
            Some((id, ..)) if self.card.as_ref().is_some_and(|c| c.request_id == id) => false,
            Some((id, tool, input)) => match card::build(&id, &tool, &input, self.requests.get(&id)) {
                Some(c) => {
                    // The card takes the picker's place (and its keys).
                    self.picker = None;
                    self.card = Some(c);
                    true
                }
                None => {
                    let _ = self.chat.deny(&id, "throbac could not read this request, so it was denied.");
                    self.sync_card()
                }
            },
        }
    }

    /// Sends the card's answer.
    pub fn answer(&mut self, a: card::Answer) -> std::io::Result<()> {
        let Some(c) = self.card.take() else { return Ok(()) };
        let id = &c.request_id;
        match a {
            card::Answer::Allow(input) => self.chat.allow(id, &input)?,
            card::Answer::Always(input, rules) => self.chat.allow_always(id, &input, &rules)?,
            card::Answer::AllowMode(input, mode) => {
                self.chat.allow(id, &input)?;
                self.chat.set_mode(mode)?;
            }
            card::Answer::Deny(message) => self.chat.deny(id, &message)?,
            card::Answer::Write => {
                self.card = Some(c);
                return Ok(());
            }
        }
        self.sync_card();
        Ok(())
    }

    /// Applies an input-box action. Edits are undoable; a run of typed word characters is one step.
    pub fn edit(&mut self, action: text_editor::Action) {
        if action.is_edit() {
            let word = matches!(action, text_editor::Action::Edit(Edit::Insert(c)) if !c.is_whitespace());
            if !(word && self.typing) {
                let now = (self.input.text(), self.input.cursor());
                self.undo.push(now);
                if self.undo.len() > UNDO_MAX {
                    self.undo.remove(0);
                }
            }
            self.typing = word;
            self.redo.clear();
        } else {
            self.typing = false;
        }
        self.input.perform(action);
    }

    pub fn undo(&mut self) {
        Self::step(&mut self.undo, &mut self.redo, &mut self.input);
        self.typing = false;
    }

    pub fn redo(&mut self) {
        Self::step(&mut self.redo, &mut self.undo, &mut self.input);
        self.typing = false;
    }

    /// Restores the newest state of `from`, keeping the current one in `to`.
    fn step(from: &mut Vec<(String, Cursor)>, to: &mut Vec<(String, Cursor)>, input: &mut text_editor::Content) {
        let Some((text, cursor)) = from.pop() else { return };
        to.push((input.text(), input.cursor()));
        *input = text_editor::Content::with_text(&text);
        // The caret only: a restored selection would be replaced by the next key.
        input.move_to(Cursor { selection: None, ..cursor });
    }

    /// Takes the draft to send, leaving the box empty. None when there is nothing to send.
    pub fn take_input(&mut self) -> Option<String> {
        let text = self.input.text().trim_end().to_owned();
        if text.trim().is_empty() {
            return None;
        }
        self.set_input("");
        self.recall = None;
        Some(text)
    }

    /// ↑ (`back`) or ↓ through the messages sent in this tab, Claude Code's way: past the newest,
    /// ↓ brings back the draft. False when there is nothing to step to.
    pub fn recall(&mut self, back: bool) -> bool {
        let sent = sent_texts(&self.chat.conv.items);
        let Some(i) = recall_step(self.recall.as_ref().map(|r| r.0), back, sent.len()) else { return false };
        let draft = match self.recall.take() {
            Some((_, d)) => d,
            None => self.input.text(),
        };
        match i {
            Some(i) => {
                self.set_input(&sent[sent.len() - 1 - i]);
                self.recall = Some((i, draft));
            }
            None => self.set_input(draft.trim_end_matches('\n')),
        }
        true
    }
}

/// What this tab sent, oldest first: your messages' text, a repeat of the one before skipped.
fn sent_texts(items: &[termcode_core::conversation::Item]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for i in items {
        if let termcode_core::conversation::Item::User { text, .. } = i
            && !text.trim().is_empty()
            && out.last() != Some(text)
        {
            out.push(text.clone());
        }
    }
    out
}

/// One ↑ / ↓ step: from `at` (how far back, None = the draft) over `n` sent messages. Some(None)
/// is back at the draft; None, nothing to step to.
fn recall_step(at: Option<usize>, back: bool, n: usize) -> Option<Option<usize>> {
    match (at, back) {
        (None, true) if n > 0 => Some(Some(0)),
        (Some(i), true) if i + 1 < n => Some(Some(i + 1)),
        (Some(0), false) => Some(None),
        (Some(i), false) => Some(Some(i - 1)),
        _ => None,
    }
}

/// The input dock: the box, then the footer with the mode tag, model, effort and hints.
/// A tab the usage limit stopped (auto-continue): its line, whether auto-continue applies to it,
/// and whether the user said not to for this reset.
pub struct LimitStrip {
    pub line: String,
    pub on: bool,
    pub off: bool,
}

/// The input's mic (voice.rs), as the dock draws it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mic {
    /// Voice is off in Settings: no button.
    Off,
    Idle,
    /// The engine is starting; it records once it's up.
    Starting,
    Listening,
    /// Let go: the last words are on their way.
    Finishing,
}

pub fn dock(id: u64, s: &Session, scale: f32, limit: Option<LimitStrip>, mic: Mic) -> iced::Element<'_, Message> {
    use iced::widget::{Space, button, column, container, row, text};
    let placeholder = match mic {
        Mic::Starting => "starting voice…",
        Mic::Listening => "listening…",
        Mic::Finishing => "transcribing…",
        Mic::Off | Mic::Idle => s
            .card
            .as_ref()
            .and_then(|c| c.writing)
            .filter(|&w| w != card::Write::Other)
            .map_or("Ask Claude…   / for commands · Tab completes terms from this chat", card::Write::placeholder),
    };
    let ghost = s.ghost();
    // A card or the picker owns the popup slot; the menu (hidden then) doesn't take keys.
    let menu_open = s.menu.is_some() && s.card.is_none() && s.picker.is_none();
    let has_ghost = ghost.is_some();
    // ↑ on the first line and ↓ on the last step through what was sent.
    let line = s.input.cursor().position.line;
    let edges = (line == 0, line + 1 >= s.input.line_count());
    let editor = iced::widget::text_editor(&s.input)
        .id(INPUT_ID)
        .placeholder(placeholder)
        .on_action(move |a| Message::ChatEdit(id, a))
        .key_binding(move |k| keys(id, k, menu_open, has_ghost, edges, mic != Mic::Off))
        .font(FONT)
        .size(INPUT_SIZE)
        .line_height(text::LineHeight::Absolute(Pixels(20.0)))
        .padding(Padding { top: 10.0, right: 8.0, bottom: 10.0, left: 12.0 })
        .max_height(220.0 + 20.0)
        .style(|_, status| {
            let focused = matches!(status, text_editor::Status::Focused { .. });
            text_editor::Style {
                background: Background::Color(p().input),
                // Focus: white border plus a 1px outline, a 2px edge.
                border: Border {
                    color: if focused { p().mark } else { p().input_edge },
                    width: if focused { 2.0 } else { 1.0 },
                    radius: shape().input.into(),
                },
                placeholder: p().placeholder,
                value: p().strong,
                selection: p().selection[0],
            }
        });
    let conv = &s.chat.conv;
    let mode = conv.permission_mode.as_deref().unwrap_or("");
    let model = conv.model.as_deref().unwrap_or("");
    let dim = p().dim;
    let plain = |_: &iced::Theme, _| iced::widget::button::Style::default();
    let tag = button(
        text(statusline::mode_label(mode))
            .size(10.5)
            .font(Font { weight: Weight::Bold, ..UI_FONT })
            .color(color(statusline::mode_color(mode))),
    )
    .padding(0)
    .on_press(Message::CycleMode(id))
    .style(plain);
    // The model and effort open the picker.
    let mut picked =
        row![text(model_label(model)).size(11.5).font(FONT).shaping(text::Shaping::Advanced).color(color(statusline::model_color(model)))]
            .spacing(6);
    if let Some(e) = s.chat.effort.as_deref() {
        picked = picked
            .push(text("·").size(11.5).color(dim))
            .push(text(e.to_owned()).size(11.5).font(FONT).color(color(statusline::effort_color(e))));
    }
    let picked = button(picked).padding(0).on_press(Message::Picker(id, Pick::Open)).style(plain);
    // The hint on one line: shorter when the column is narrow.
    let narrow =
        (s.doc.borrow().cols().max(MIN_COLS) as f32) * view::cell_metrics(s.pane.advance.get(), FONT_SIZE, ROW_HEIGHT, scale).1 < 640.0;
    let hint = match (s.asleep, narrow) {
        (true, false) => "Asleep to save memory · your next message wakes Claude",
        (true, true) => "Asleep · your next message wakes it",
        (false, false) => "Enter send · Shift+Enter new line · Shift+Tab mode",
        (false, true) => "Shift+Tab mode",
    };
    // While dictating, the hint says what the mic is doing.
    let (hint, hint_color) = match mic {
        Mic::Starting => ("starting voice…", p().warn),
        Mic::Listening => ("● listening… · Esc stops", p().err),
        Mic::Finishing => ("transcribing…", p().warn),
        Mic::Off | Mic::Idle => (hint, dim),
    };
    let mut footer = row![tag, picked]
        .spacing(12)
        .align_y(iced::Alignment::Center)
        .push(Space::new().width(Length::Fill))
        .push(text(hint).size(11.5).color(hint_color).wrapping(text::Wrapping::None));
    if mic != Mic::Off {
        footer = footer.push(mic_button(id, mic));
    }
    // The card slot is always there: iced keys widget state by position, so a card pushed in
    // front of the box would reset the box's state and drop its focus mid-typing. A container,
    // because Column drops zero-size children.
    let popup = s
        .card
        .as_ref()
        .map(|c| c.view(id, scale))
        .or_else(|| s.picker.as_ref().map(|p| picker_view(id, s, p)))
        .or_else(|| s.menu.as_ref().map(|m| menu_view(id, m)));
    let slot = container(popup)
        .padding(Padding { bottom: if s.card.is_some() || s.picker.is_some() || s.menu.is_some() { 8.0 } else { 0.0 }, ..Padding::ZERO });
    // As wide as the chat column (its columns × the cell width).
    let cols = s.doc.borrow().cols().max(MIN_COLS);
    s.pane.cols.set(cols);
    let (_, cw, _) = view::cell_metrics(s.pane.advance.get(), FONT_SIZE, ROW_HEIGHT, scale);
    let width = cols as f32 * cw;
    // The ghost: dim text right after the last char, where the box's mono advance puts it. Not
    // drawn when the last line wraps (its end is then somewhere else).
    let ghost = ghost.and_then(|g| {
        let text = s.input.text();
        let last = text.rsplit('\n').next().unwrap_or_default().chars().count();
        let line = text.matches('\n').count();
        let advance = s.pane.advance.get() * INPUT_SIZE / FONT_SIZE;
        let x = 12.0 + last as f32 * advance;
        (x + g.suffix.chars().count() as f32 * advance < width - 8.0 && line < 11).then(|| {
            container(
                iced::widget::text(g.suffix)
                    .font(FONT)
                    .size(INPUT_SIZE)
                    .line_height(text::LineHeight::Absolute(Pixels(20.0)))
                    .color(p().placeholder_dim),
            )
            .padding(Padding { top: 10.0 + line as f32 * 20.0, left: x, ..Padding::ZERO })
        })
    });
    let mut boxed = iced::widget::Stack::new().push(editor);
    if let Some(g) = ghost {
        boxed = boxed.push(g);
    }
    // Attached images, removable. Always in the tree (see the card slot).
    let chips = (!s.images.is_empty()).then(|| {
        let chip = |n: usize| {
            let face = row![text(format!("Image #{}", n + 1)).size(11.5).font(UI_FONT).color(p().strong), text("×").size(13.0).color(dim)]
                .spacing(8)
                .align_y(iced::Alignment::Center);
            button(face).padding([3, 8]).on_press(Message::ImageRemove(id, n)).style(|_, status| iced::widget::button::Style {
                background: Some(Background::Color(p().chip)),
                border: Border {
                    color: if matches!(status, iced::widget::button::Status::Hovered) { p().hover_edge } else { p().chip_edge },
                    width: 1.0,
                    radius: shape().control.into(),
                },
                ..Default::default()
            })
        };
        iced::widget::Row::with_children((0..s.images.len()).map(|n| chip(n).into())).spacing(6).wrap().vertical_spacing(6)
    });
    let chips = container(chips).padding(Padding { bottom: if s.images.is_empty() { 0.0 } else { 6.0 }, ..Padding::ZERO });
    // What Claude runs in the background (a command, a subagent), above the box. Always in
    // the tree (see the card slot).
    let tasks: Vec<&termcode_core::conversation::Task> = s.chat.conv.background().collect();
    let strip = (!tasks.is_empty()).then(|| background_view(id, &tasks));
    let strip = container(strip).padding(Padding { bottom: if tasks.is_empty() { 0.0 } else { 8.0 }, ..Padding::ZERO });
    let limited = limit.is_some();
    let limit = container(limit.map(|l| limit_view(id, l))).padding(Padding { bottom: if limited { 8.0 } else { 0.0 }, ..Padding::ZERO });
    // The working line (an orange "Pondering…"): while Claude is on a turn and no
    // card waits, with how long the turn has run. Always in the tree (see the card slot).
    let working = (matches!(conv.status, termcode_core::conversation::Status::Working) && s.card.is_none()).then(|| {
        let secs = s.turn_start.and_then(|t| t.elapsed().ok()).map_or(0, |d| d.as_secs());
        let orange = crate::theme::chat(crate::theme::Slot::Fg, termcode_chat::style::WORKING);
        row![
            text(format!("✻ {}…", working_verb(conv))).size(12.5).font(FONT).color(orange).shaping(text::Shaping::Advanced),
            text(match conv.turn_tokens() {
                0 => format!("{} · Esc to interrupt", short_time(secs)),
                n if n < 1000 => format!("{} · ↓ {n} tokens · Esc to interrupt", short_time(secs)),
                n => format!("{} · ↓ {:.1}k tokens · Esc to interrupt", short_time(secs), n as f64 / 1000.0),
            })
            .size(11.5)
            .font(FONT)
            .color(dim)
            .shaping(text::Shaping::Advanced),
        ]
        .spacing(10)
        .align_y(iced::Alignment::Center)
        // Messages sent mid-turn wait for Claude's current step, as in Claude's own screen.
        .push((!conv.waiting.is_empty()).then(|| {
            let n = conv.waiting.len();
            row![
                text(format!("· {n} {} waiting", if n == 1 { "message" } else { "messages" })).size(11.5).font(FONT).color(dim),
                link("Send now", Message::SendNow(id)),
            ]
            .spacing(6)
            .align_y(iced::Alignment::Center)
        }))
    });
    let working = container(working).padding(Padding {
        bottom: if matches!(conv.status, termcode_core::conversation::Status::Working) && s.card.is_none() { 8.0 } else { 0.0 },
        ..Padding::ZERO
    });
    let inner = column![slot, limit, strip, working, chips, column![boxed, footer].spacing(6)].max_width(width);
    let rule = container(iced::widget::Space::new()).width(Length::Fill).height(1).style(|_| fill(p().border));
    column![rule, container(inner).padding([10, 24]).width(Length::Fill).center_x(Length::Fill).style(|_| fill(p().panel))].into()
}

/// The mic at the input's bottom right: click to talk, click again to stop (or hold Space).
fn mic_button<'a>(id: u64, mic: Mic) -> iced::Element<'a, Message> {
    use iced::widget::{button, container, text, tooltip};
    let (icon, color, tip) = match mic {
        Mic::Listening => (crate::icons::Icon::MicOn, p().err, "Stop: click, let go of Space, or Esc"),
        Mic::Starting | Mic::Finishing => (crate::icons::Icon::Mic, p().warn, "Stop: click, or Esc"),
        Mic::Off | Mic::Idle => (crate::icons::Icon::Mic, p().dim, "Voice: click to talk, click again to stop · or hold Space"),
    };
    let b = button(crate::icons::icon(icon, 15.0, color)).padding([1, 3]).on_press(Message::VoiceMic(id)).style(|_, st| {
        iced::widget::button::Style {
            background: matches!(st, iced::widget::button::Status::Hovered).then(|| Background::Color(p().hover)),
            border: Border { radius: shape().control.into(), ..Border::default() },
            ..Default::default()
        }
    });
    let tip = container(text(tip).size(11.5).color(p().strong).wrapping(text::Wrapping::None)).padding([3, 8]).style(|_| {
        iced::widget::container::Style {
            border: Border { color: p().border_hi, width: 1.0, radius: shape().control.into() },
            ..fill(p().element)
        }
    });
    tooltip(b, tip, tooltip::Position::Top).into()
}

/// What the working line says Claude is doing, from the conversation's last item.
fn working_verb(conv: &termcode_core::conversation::Conversation) -> &'static str {
    use termcode_core::conversation::Item;
    match conv.items.last() {
        Some(Item::Thinking { done: false, .. }) => "Thinking",
        Some(Item::Assistant { done: false, .. }) => "Writing",
        Some(Item::Tool(t)) => match t.name.as_str() {
            "Bash" | "PowerShell" => "Running",
            "Read" | "Grep" | "Glob" | "LS" => "Reading",
            "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => "Editing",
            "WebFetch" | "WebSearch" => "Searching the web",
            "Task" | "Agent" => "Running an agent",
            _ => "Working",
        },
        _ => "Working",
    }
}

/// "8s", "1m 05s", "1h 02m": the working line's time.
fn short_time(secs: u64) -> String {
    match secs {
        0..60 => format!("{secs}s"),
        60..3600 => format!("{}m {:02}s", secs / 60, secs % 60),
        _ => format!("{}h {:02}m", secs / 3600, secs / 60 % 60),
    }
}

/// The most background tasks listed; the rest are counted.
const TASKS_SHOWN: usize = 4;

/// "Running in the background": each task (newest first) with how long it has run, Show (its
/// step in the Steps tab) and Stop.
fn background_view<'a>(id: u64, tasks: &[&termcode_core::conversation::Task]) -> iced::Element<'a, Message> {
    use iced::widget::{button, column, container, row, text};
    let dim = p().dim;
    let head = row![
        container(iced::widget::Space::new()).width(6).height(6).style(|_| iced::widget::container::Style {
            background: Some(Background::Color(p().mark)),
            border: Border { radius: 3.0.into(), ..Border::default() },
            ..Default::default()
        }),
        text(format!("{} running in the background", tasks.len()))
            .size(11.5)
            .font(Font { weight: Weight::Semibold, ..UI_FONT })
            .color(p().strong),
    ]
    .spacing(8)
    .align_y(iced::Alignment::Center);
    let link = |label: &'static str, on: Message, danger: bool| {
        button(text(label).size(11).font(UI_FONT)).padding([1, 6]).on_press(on).style(move |_, status| iced::widget::button::Style {
            background: matches!(status, iced::widget::button::Status::Hovered).then_some(Background::Color(p().hover)),
            text_color: match status {
                iced::widget::button::Status::Hovered if danger => p().err,
                iced::widget::button::Status::Hovered => p().strong,
                _ => p().muted,
            },
            border: Border { radius: shape().control.into(), ..Border::default() },
            ..Default::default()
        })
    };
    let mut list = column![head].spacing(3);
    for t in tasks.iter().rev().take(TASKS_SHOWN) {
        let what = if t.description.is_empty() { t.kind.as_deref().unwrap_or("task").to_owned() } else { t.description.clone() };
        let mut name = row![text(what).size(12).font(FONT).color(p().text).wrapping(text::Wrapping::None)].spacing(8);
        if let Some(sum) = &t.summary {
            name = name.push(text(sum.clone()).size(11).color(dim).wrapping(text::Wrapping::None));
        }
        let mut line =
            row![container(name).width(Length::Fill).clip(true), text(elapsed(t.started.elapsed())).size(11).font(FONT).color(dim)]
                .spacing(10)
                .align_y(iced::Alignment::Center);
        if let Some(tool) = &t.tool_use_id {
            line = line.push(link("Show", Message::TaskShow(id, tool.clone()), false));
        }
        line = line.push(link("Stop", Message::TaskStop(id, t.id.clone()), true));
        list = list.push(container(line).padding(Padding { left: 14.0, ..Padding::ZERO }));
    }
    if tasks.len() > TASKS_SHOWN {
        list = list.push(
            container(text(format!("+{} more", tasks.len() - TASKS_SHOWN)).size(11).color(dim))
                .padding(Padding { left: 14.0, ..Padding::ZERO }),
        );
    }
    container(list)
        .padding([6, 10])
        .width(Length::Fill)
        .style(|_| iced::widget::container::Style {
            background: Some(Background::Color(p().element)),
            border: Border { color: p().border, width: 1.0, radius: shape().input.into() },
            ..Default::default()
        })
        .into()
}

/// "Usage limit reached · resets 17:00 · throbac continues this tab at 17:01", with Continue now
/// and Don't continue (or back on).
/// A small text button in the dock (the limit strip, the working line).
fn link<'a>(label: &'static str, on: Message) -> iced::widget::Button<'a, Message> {
    use iced::widget::{button, text};
    button(text(label).size(11).font(UI_FONT)).padding([1, 6]).on_press(on).style(move |_, status| iced::widget::button::Style {
        background: matches!(status, iced::widget::button::Status::Hovered).then_some(Background::Color(p().hover)),
        text_color: if matches!(status, iced::widget::button::Status::Hovered) { p().strong } else { p().muted },
        border: Border { radius: shape().control.into(), ..Border::default() },
        ..Default::default()
    })
}

fn limit_view<'a>(id: u64, l: LimitStrip) -> iced::Element<'a, Message> {
    use iced::widget::{container, row, text};
    let dot = container(iced::widget::Space::new()).width(6).height(6).style(|_| iced::widget::container::Style {
        background: Some(Background::Color(p().warn)),
        border: Border { radius: 3.0.into(), ..Border::default() },
        ..Default::default()
    });
    let mut line = row![dot, container(text(l.line).size(11.5).font(UI_FONT).color(p().text)).width(Length::Fill)]
        .spacing(8)
        .align_y(iced::Alignment::Center);
    line = line.push(link("Continue now", Message::ContinueNow(id)));
    if l.on {
        line = line.push(if l.off {
            link("Continue after reset", Message::ContinueOff(id, false))
        } else {
            link("Don't continue", Message::ContinueOff(id, true))
        });
    }
    container(line)
        .padding([6, 10])
        .width(Length::Fill)
        .style(|_| iced::widget::container::Style {
            background: Some(Background::Color(p().element)),
            border: Border { color: p().border, width: 1.0, radius: shape().input.into() },
            ..Default::default()
        })
        .into()
}

/// "8s", "3m 04s", "1h 02m".
fn elapsed(d: std::time::Duration) -> String {
    let s = d.as_secs();
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m {:02}s", s / 60, s % 60),
        _ => format!("{}h {:02}m", s / 3600, s % 3600 / 60),
    }
}

/// `s` with the chars at `pos` (char indices) bold: a fuzzy match, as typed.
pub fn matched<'a, M: 'a>(s: &str, pos: &[usize], font: Font, size: f32, color: Color) -> iced::Element<'a, M> {
    let mut runs: Vec<(bool, String)> = Vec::new();
    for (i, c) in s.chars().enumerate() {
        let hit = pos.contains(&i);
        match runs.last_mut() {
            Some((h, run)) if *h == hit => run.push(c),
            _ => runs.push((hit, c.to_string())),
        }
    }
    iced::widget::Row::with_children(runs.into_iter().map(|(hit, run)| {
        let font = if hit { Font { weight: Weight::Bold, ..font } } else { font };
        iced::widget::text(run).font(font).size(size).color(color).wrapping(text::Wrapping::None).shaping(text::Shaping::Advanced).into()
    }))
    .into()
}

/// The model's family alone ("Opus", "✦ Fable"): a tab's model chip. An unknown model keeps its
/// name's first word.
pub fn model_short(id: &str) -> String {
    let name = statusline::model_name(id);
    let first = name.split_whitespace().next().unwrap_or(&name).to_owned();
    match statusline::model_family(id) {
        Some(statusline::Family::Fable) => format!("✦ {first}"),
        _ => first,
    }
}

/// The model's display name, with the ✦ a Fable model gets (as the status line shows it).
fn model_label(id: &str) -> String {
    match statusline::model_family(id) {
        Some(statusline::Family::Fable) => format!("✦ {}", statusline::model_name(id)),
        _ => statusline::model_name(id),
    }
}

/// The `/` / `@` menu: Mono 12 rows, the name column 16ch, the current row white.
fn menu_view(id: u64, m: &InputMenu) -> iced::Element<'_, Message> {
    use iced::widget::{button, container, row, scrollable, text};
    let rows = iced::widget::column(m.rows.iter().enumerate().map(|(i, r)| {
        let on = i == m.cur;
        let (fg, dim) = if on { (p().on_picked, p().on_picked_dim) } else { (p().strong, p().dim) };
        // The slash isn't part of the name the match positions count in.
        let (name, shift) = match m.kind {
            MenuKind::Slash => (format!("/{}", r.name), 1),
            MenuKind::Files => (r.name.clone(), 0),
        };
        let pos: Vec<usize> = r.pos.iter().map(|p| p + shift).collect();
        let name = container(matched(&name, &pos, FONT, 12.0, fg)).width(if m.kind == MenuKind::Slash {
            Length::Fixed(16.0 * 7.2 + 8.0)
        } else {
            Length::Shrink
        });
        let mut line = row![name].spacing(10).align_y(iced::Alignment::Center);
        if !r.tag.is_empty() {
            line = line.push(text(r.tag.to_uppercase()).size(9).font(Font { weight: Weight::Bold, ..UI_FONT }).color(dim));
        }
        line = line.push(text(r.description.clone()).size(12).color(dim).wrapping(text::Wrapping::None).shaping(text::Shaping::Advanced));
        button(line)
            .padding([4.0, 10.0 - shape().inset])
            .width(Length::Fill)
            .on_press(Message::InputMenu(id, MenuAct::Click(i)))
            .style(move |_, status| {
                // throbac: the current row's band only; the Claude themes add a hover pill.
                let hover = matches!(status, iced::widget::button::Status::Hovered) && !shape().bars;
                let bg = if on { Some(p().picked) } else { hover.then_some(p().hover) };
                iced::widget::button::Style {
                    background: bg.map(Background::Color),
                    border: Border { radius: shape().row.into(), ..Border::default() },
                    ..Default::default()
                }
            })
            .into()
    }));
    let k = shape().inset;
    container(scrollable(container(rows).padding([k / 2.0, k])).height(Length::Shrink))
        .max_height(280)
        .width(Length::Fill)
        .clip(true)
        .style(|_| iced::widget::container::Style {
            background: Some(Background::Color(p().element)),
            border: Border { color: p().border_hi, width: 1.0, radius: shape().surface.into() },
            ..Default::default()
        })
        .into()
}

/// The model picker: a row per model (name in its colour, ✔ on the one running), the
/// effort as a segmented control, then Apply.
fn picker_view<'a>(id: u64, s: &'a Session, p: &'a Picker) -> iced::Element<'a, Message> {
    use iced::widget::{Space, button, column, container, row, text};
    let (dim, muted, raised) = (crate::theme::p().dim, crate::theme::p().muted, crate::theme::p().raised);
    let current = current_model(&s.chat);
    // throbac marks the current row with a 2px edge; the Claude themes' rounded row is enough.
    let edge_w = if shape().bars { 2.0 } else { 0.0 };
    let rows = iced::widget::column(s.chat.models.iter().enumerate().map(|(i, m)| {
        let on = i == p.row;
        let edge = container(Space::new())
            .width(edge_w)
            .height(Length::Fill)
            .style(move |_| fill(if on { crate::theme::p().mark } else { Color::TRANSPARENT }));
        let line = row![
            text(m.name.clone())
                .font(FONT)
                .size(12.5)
                .color(color(statusline::model_color(&m.id)))
                .width(180)
                .wrapping(text::Wrapping::None),
            text(if Some(i) == current { "✔" } else { "" })
                .size(12.5)
                .color(crate::theme::p().strong)
                .width(16)
                .shaping(text::Shaping::Advanced),
            text(m.description.clone()).size(12).color(muted).wrapping(text::Wrapping::None),
        ]
        .spacing(8)
        .padding(Padding { top: 5.0, right: 8.0, bottom: 5.0, left: 8.0 + (2.0 - edge_w) });
        let face = if edge_w > 0.0 { row![edge, line] } else { row![line] };
        button(face.height(Length::Shrink))
            .padding(0)
            .width(Length::Fill)
            .on_press(Message::Picker(id, Pick::Row(i)))
            .style(move |_, _| iced::widget::button::Style {
                background: on.then_some(Background::Color(raised)),
                border: Border { radius: shape().row.into(), ..Border::default() },
                ..Default::default()
            })
            .into()
    }));
    let levels = s.chat.models.get(p.row).map(|m| m.efforts.as_slice()).unwrap_or_default();
    let mut effort = row![text("Effort").size(11).color(dim).width(52)].spacing(4).align_y(iced::Alignment::Center);
    if levels.is_empty() {
        effort = effort.push(text("not adjustable for this model").size(11).color(dim));
    }
    for l in levels {
        let on = p.effort.as_ref() == Some(l);
        effort = effort.push(
            button(text(l.clone()).font(FONT).size(12).color(if on { color(statusline::effort_color(l)) } else { muted }))
                .padding([3, 10])
                .on_press(Message::Picker(id, Pick::Effort(l.clone())))
                .style(move |_, _| iced::widget::button::Style {
                    background: on.then_some(Background::Color(raised)),
                    border: Border {
                        color: if on { crate::theme::p().mark } else { Color::TRANSPARENT },
                        width: 1.0,
                        radius: shape().control.into(),
                    },
                    ..Default::default()
                }),
        );
    }
    let apply = card::choice("Apply".to_owned(), "Enter", true, Message::Picker(id, Pick::Apply));
    let head = row![
        text("Model · ↑↓ Enter · Esc").size(11).color(dim).shaping(text::Shaping::Advanced),
        Space::new().width(Length::Fill),
        button(text("×").size(18)).padding([0, 6]).on_press(Message::Picker(id, Pick::Close)).style(move |_, st| {
            iced::widget::button::Style {
                background: None,
                text_color: if st == iced::widget::button::Status::Hovered { crate::theme::p().strong } else { dim },
                ..Default::default()
            }
        }),
    ]
    .align_y(iced::Alignment::Center);
    let body = column![head, rows, row![effort, Space::new().width(Length::Fill), apply].align_y(iced::Alignment::Center),].spacing(8);
    let card = container(body).padding([10, 12]).width(Length::Fill).style(|_| iced::widget::container::Style {
        background: Some(Background::Color(crate::theme::p().element)),
        border: Border { color: crate::theme::p().border_hi, width: 1.0, radius: shape().surface.into() },
        ..Default::default()
    });
    // Where the pointer is, so a press anywhere else closes the picker (Message::PickerPress).
    iced::widget::mouse_area(card).on_enter(Message::Picker(id, Pick::Hover(true))).on_exit(Message::Picker(id, Pick::Hover(false))).into()
}

fn fill(c: Color) -> iced::widget::container::Style {
    iced::widget::container::Style { background: Some(Background::Color(c)), ..Default::default() }
}

/// Input keys: Enter sends, Shift+Enter breaks the line, Ctrl+Backspace/Delete delete a word,
/// Ctrl+Z / Ctrl+Y (Ctrl+Shift+Z) undo and redo, Esc interrupts, Shift+Tab cycles the mode; the
/// rest as iced does it.
/// `edges`: the caret is on the first line, on the last (↑ / ↓ there recall sent messages).
fn keys(id: u64, mut k: text_editor::KeyPress, menu: bool, ghost: bool, edges: (bool, bool), voice: bool) -> Option<Binding<Message>> {
    use text_editor::Status;
    if !matches!(k.status, Status::Focused { .. }) {
        return None;
    }
    // Numpad digits with Num Lock on are digits, not ↑ ↓ (crate::typed).
    k.key = crate::typed(&k.key, &k.modified_key);
    let m = k.modifiers;
    let latin = k.key.to_latin(k.physical_key).map(|c| c.to_ascii_lowercase());
    // App shortcuts (Ctrl+Shift+T, Alt+Shift+arrows, zoom, ...) go to the app, not the box.
    if let Some(message) = shortcut(&k.key, latin, m) {
        return Some(Binding::Custom(message));
    }
    // The `/` / `@` menu takes ↑ ↓ Enter Tab Esc while it's open; Tab also takes a ghost.
    if menu && m.is_empty() {
        let act = match k.key.as_ref() {
            Key::Named(Named::ArrowUp) => Some(MenuAct::Step(-1)),
            Key::Named(Named::ArrowDown) => Some(MenuAct::Step(1)),
            Key::Named(Named::Enter | Named::Tab) => Some(MenuAct::Pick),
            Key::Named(Named::Escape) => Some(MenuAct::Close),
            _ => None,
        };
        if let Some(act) = act {
            return Some(Binding::Custom(Message::InputMenu(id, act)));
        }
    }
    if ghost && m.is_empty() && k.key == Key::Named(Named::Tab) {
        return Some(Binding::Custom(Message::Ghost(id)));
    }
    match k.key.as_ref() {
        Key::Named(Named::ArrowUp) if m.is_empty() && edges.0 => Some(Binding::Custom(Message::ChatRecall(id, true))),
        Key::Named(Named::ArrowDown) if m.is_empty() && edges.1 => Some(Binding::Custom(Message::ChatRecall(id, false))),
        Key::Named(Named::Enter) if m.shift() => Some(Binding::Enter),
        Key::Named(Named::Enter) => Some(Binding::Custom(Message::ChatSend(id))),
        Key::Named(Named::Backspace) if m.control() => Some(Binding::Sequence(vec![Binding::Select(Motion::WordLeft), Binding::Backspace])),
        Key::Named(Named::Delete) if m.control() => Some(Binding::Sequence(vec![Binding::Select(Motion::WordRight), Binding::Delete])),
        Key::Named(Named::Escape) => Some(Binding::Custom(Message::ChatEscape(id))),
        Key::Named(Named::Tab) if m.shift() => Some(Binding::Custom(Message::CycleMode(id))),
        // Voice on: the app types Space, so holding it can take back what it typed (voice.rs).
        Key::Named(Named::Space) if voice && m.is_empty() => Some(Binding::Custom(Message::ChatSpace(id))),
        _ if m.control() && !m.shift() && !m.alt() && latin == Some('f') => {
            Some(Binding::Custom(Message::Find(crate::find::Msg::Open(false))))
        }
        _ if m.control() && !m.shift() && !m.alt() && latin == Some('g') => {
            Some(Binding::Custom(Message::Goto(crate::goto::Msg::Open(false))))
        }
        _ if m.control() && latin == Some('z') && m.shift() => Some(Binding::Custom(Message::ChatRedo(id))),
        _ if m.control() && latin == Some('z') => Some(Binding::Custom(Message::ChatUndo(id))),
        _ if m.control() && latin == Some('y') => Some(Binding::Custom(Message::ChatRedo(id))),
        // Text pastes as iced does it; an image on the clipboard becomes a chip.
        _ if m.control() && !m.alt() && latin == Some('v') => {
            Some(Binding::Sequence(vec![Binding::Paste, Binding::Custom(Message::PasteImage(id))]))
        }
        _ => Binding::from_key_press(k),
    }
}

/// A ChatView's own state: scroll, selection, a pending jump, and (for a Block) its layout.
pub struct Pane {
    /// Pixels scrolled from the top; None = stuck to the bottom.
    pub top: Cell<Option<f32>>,
    pub sel: RefCell<Selection>,
    /// Where to scroll on the next layout: for a chat, an item (a bookmark or pin: two rows
    /// from the top, then it flashes); for a Block, a row index, centred.
    pub jump: Cell<Option<usize>>,
    flash: Cell<Option<(usize, Instant)>>,
    /// A line to bring into view on the next layout (find's current match), in the middle when
    /// it is off screen.
    pub show: Cell<Option<usize>>,
    /// The lines last drawn, `first..last` (find starts at the match nearest them).
    pub seen: Cell<(usize, usize)>,
    /// The font's measured advance, and the columns last laid out for (the chat's dock is
    /// exactly as wide as the chat column).
    advance: Cell<f32>,
    cols: Cell<usize>,
    /// A Block source's rows, laid out for `BlockRows::cols` (0 = lay out again).
    block: RefCell<BlockRows>,
}

impl Default for Pane {
    fn default() -> Self {
        Pane {
            top: Cell::new(None),
            sel: RefCell::default(),
            jump: Cell::new(None),
            flash: Cell::new(None),
            show: Cell::new(None),
            seen: Cell::new((0, 0)),
            advance: Cell::new(ADVANCE),
            cols: Cell::new(0),
            block: RefCell::default(),
        }
    }
}

impl Pane {
    pub fn new() -> Pane {
        Pane::default()
    }

    /// Lay a Block source out again on the next layout (its text or file changed).
    pub fn invalidate(&self) {
        self.block.borrow_mut().cols = 0;
    }

    /// A Block source's selection as text (copy rules); "" when nothing is selected.
    pub fn copy(&self) -> String {
        self.sel.borrow().text(&*self.block.borrow())
    }
}

/// What a ChatView shows: a chat's transcript, or a plain Block (the markdown viewer, the peek)
/// laid out by the caller for a column count.
pub enum Source<'a> {
    /// `marks`: the pinned items, drawn with a marker. `found`: find's matches and the current
    /// one, highlighted. `picked`: the turn the Steps tab shows, its toggle highlighted. `side`:
    /// in the sidebar (one turn's steps): as narrow as 20 columns.
    Chat {
        doc: &'a RefCell<Doc>,
        conv: &'a termcode_core::conversation::Conversation,
        marks: Vec<usize>,
        found: Option<crate::find::Found<'a, termcode_chat::Hit>>,
        picked: Option<usize>,
        side: bool,
    },
    Block(Box<dyn Fn(usize) -> termcode_chat::Block + 'a>),
}

/// Rows a ChatView draws and selects across: the chat's Doc or a Block.
trait Rows: select::Grid {
    fn len(&self) -> usize;
    fn styled(&self, line: usize) -> Option<&termcode_chat::Row>;
    fn item_at(&self, line: usize) -> Option<usize>;
    fn link_at(&self, line: usize, col: usize) -> Option<&termcode_chat::Link>;
    /// The turn whose steps toggle `line` is part of.
    fn steps_at(&self, _: usize) -> Option<usize> {
        None
    }
}

impl Rows for Doc {
    fn len(&self) -> usize {
        Doc::len(self)
    }
    fn steps_at(&self, line: usize) -> Option<usize> {
        Doc::steps_at(self, line)
    }
    fn styled(&self, line: usize) -> Option<&termcode_chat::Row> {
        Doc::row(self, line)
    }
    fn item_at(&self, line: usize) -> Option<usize> {
        Doc::item_at(self, line)
    }
    fn link_at(&self, line: usize, col: usize) -> Option<&termcode_chat::Link> {
        Doc::link_at(self, line, col)
    }
}

#[derive(Default)]
struct BlockRows {
    block: termcode_chat::Block,
    cols: usize,
}

impl select::Grid for BlockRows {
    fn cols(&self) -> usize {
        self.cols
    }
    // As the Doc does: dead cells read as '\0', which copying skips.
    fn row(&self, line: i64) -> Option<(Vec<char>, bool)> {
        let row = self.block.rows.get(usize::try_from(line).ok()?)?;
        Some((row.cells.iter().map(|c| if c.dead { '\0' } else { c.ch }).collect(), row.wrapped))
    }
}

impl Rows for BlockRows {
    fn len(&self) -> usize {
        self.block.rows.len()
    }
    fn styled(&self, line: usize) -> Option<&termcode_chat::Row> {
        self.block.rows.get(line)
    }
    fn item_at(&self, _: usize) -> Option<usize> {
        None
    }
    fn link_at(&self, line: usize, col: usize) -> Option<&termcode_chat::Link> {
        let idx = self.block.rows.get(line)?.cells.get(col)?.link?;
        self.block.links.get(idx as usize)
    }
}

pub struct ChatView<'a> {
    pub pane: &'a Pane,
    pub source: Source<'a>,
    /// OS scaling × zoom, so cells land on whole physical pixels.
    pub scale: f32,
    /// False while a dialog is open: keys go to the dialog.
    pub keys: bool,
}

#[derive(Default)]
struct State {
    advance: Option<f32>,
    mods: keyboard::Modifiers,
    pointer: Option<Point>,
    /// The message under the pointer: its hover bar shows.
    hover: Option<usize>,
    drag: Drag,
    click: Option<(Instant, Pos, u8)>,
}

#[derive(Default, PartialEq)]
enum Drag {
    #[default]
    None,
    Pending {
        from: Pos,
        rect: bool,
    },
    Piece,
    Lasso,
    /// The scrollbar's thumb, held this far below its top.
    Bar(f32),
}

/// The scrollbar: its hit strip at the right edge, the thumb's width, and the least thumb height.
const BAR_HIT: f32 = 12.0;
const BAR_W: f32 = 5.0;
const BAR_MIN: f32 = 28.0;

/// Where the grid sits in the widget, for one frame.
struct Geometry {
    cell: Size,
    font_size: f32,
    /// Left edge of column 0 and the y of line 0 (scroll applied).
    x0: f32,
    y0: f32,
    top: f32,
    max_top: f32,
}

/// A termcode-chat text colour in the theme in use (theme::chat_colour).
fn color(c: Rgb) -> Color {
    crate::theme::chat(Slot::Fg, c)
}

/// Columns for a widget `width` px wide: as many as fit, within 48–108.
pub fn columns(width: f32, cell_width: f32) -> usize {
    ((width / cell_width).floor() as usize).clamp(MIN_COLS, MAX_COLS)
}

/// Columns in a side panel `width` px wide, which may be narrower than the chat's minimum.
fn side_columns(width: f32, cell_width: f32) -> usize {
    ((width / cell_width).floor() as usize).clamp(20, MAX_COLS)
}

/// The columns the Steps tab lays a chat's steps out at, in a sidebar `width` px wide (as its
/// `ChatView` will, so find can lay them out before it is drawn).
pub fn steps_cols(s: &Session, width: f32, scale: f32) -> usize {
    let (_, w, _) = view::cell_metrics(s.pane.advance.get(), FONT_SIZE, ROW_HEIGHT, scale);
    side_columns(width, w)
}

/// Images, video, audio and documents a turn made: files under `dir` changed since `since` (its
/// file index: `git ls-files` minus ignored, else a capped walk without .git, node_modules and
/// target), and existing ones `reply` names. Blocking: run it off the UI thread.
pub fn made_files(dir: &std::path::Path, since: std::time::SystemTime, reply: &str) -> Vec<std::path::PathBuf> {
    use termcode_chat::assets::listed;
    // File times can be a second coarse.
    let since = since - std::time::Duration::from_secs(1);
    let index = files::Index::load(dir);
    let mut out: Vec<std::path::PathBuf> = index
        .files()
        .iter()
        .map(|f| dir.join(f))
        .filter(|p| listed(p) && p.metadata().and_then(|m| m.modified()).is_ok_and(|t| t >= since))
        .collect();
    let home = termcode_core::platform::home().unwrap_or_default();
    for w in reply.split(|c: char| c.is_whitespace() || "()[]{}<>\"'`|*".contains(c)) {
        let w = w.trim_end_matches(['.', ',', ';', ':', '!', '?']);
        let p = match w.strip_prefix("~/") {
            Some(rest) => home.join(rest),
            None => dir.join(w),
        };
        if !w.is_empty() && listed(&p) && p.is_file() && !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

/// The hover bar's actions on a chat message.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MsgAct {
    Copy,
    /// Pins the message, or unpins it.
    Pin,
}

/// The hover bar: UI 11 labels, 20 px high, just above the message's top right.
const BAR_H: f32 = 20.0;

impl ChatView<'_> {
    /// The message (a prompt or a reply) at `p`, in a chat.
    fn message_at(&self, g: &Geometry, p: Point) -> Option<usize> {
        let Source::Chat { conv, .. } = &self.source else { return None };
        let (at, _) = self.cell_at(g, p);
        let line = usize::try_from(at.line).ok()?;
        // A turn's toggle belongs to its first step, which may be a note: no bar there.
        if self.rows().steps_at(line).is_some() {
            return None;
        }
        let item = self.rows().item_at(line)?;
        matches!(
            conv.items.get(item),
            Some(termcode_core::conversation::Item::User { .. } | termcode_core::conversation::Item::Assistant { .. })
        )
        .then_some(item)
    }

    /// The hover bar's buttons for `item`: where, what, and the label.
    fn bar(&self, g: &Geometry, item: usize) -> Vec<(Rectangle, MsgAct, &'static str)> {
        let rows = self.rows();
        let Some(first) = (0..rows.len()).find(|&l| rows.item_at(l) == Some(item)) else { return Vec::new() };
        let marked = matches!(&self.source, Source::Chat { marks, .. } if marks.contains(&item));
        let right = g.x0 + rows.cols() as f32 * g.cell.width;
        // Above the message's first line (the gap between messages), touching it so the pointer
        // goes straight from the message onto the bar; on the view's top edge when that line is
        // scrolled off.
        let view_top = g.y0 - PAD + g.top;
        let y = (g.y0 + first as f32 * g.cell.height - BAR_H).max(view_top + 2.0);
        let mut x = right;
        let mut out = Vec::new();
        for (act, label) in [(MsgAct::Pin, if marked { "Unpin" } else { "Pin" }), (MsgAct::Copy, "Copy")] {
            let w = label.chars().count() as f32 * 6.4 + 16.0;
            x -= w;
            out.push((Rectangle::new(Point::new(x, y), Size::new(w, BAR_H)), act, label));
        }
        out
    }

    /// The rows on show.
    fn rows(&self) -> std::cell::Ref<'_, dyn Rows> {
        match &self.source {
            Source::Chat { doc, .. } => std::cell::Ref::map(doc.borrow(), |d| d as &dyn Rows),
            Source::Block(_) => std::cell::Ref::map(self.pane.block.borrow(), |b| b as &dyn Rows),
        }
    }

    /// The chat flow grows at its bottom and sticks there; a turn's steps (newest first) and a
    /// Block start at their top.
    fn bottom_up(&self) -> bool {
        matches!(self.source, Source::Chat { side: false, .. })
    }

    fn geometry(&self, advance: f32, bounds: Rectangle) -> Geometry {
        let (font_size, w, h) = view::cell_metrics(advance, FONT_SIZE, ROW_HEIGHT, self.scale);
        let cell = Size::new(w, h);
        let snap = |v: f32| (v * self.scale).round() / self.scale;
        let doc = self.rows();
        let max_top = (doc.len() as f32 * h + 2.0 * PAD - bounds.height).max(0.0);
        // Unscrolled: a chat sticks to its bottom; a turn's steps (newest first) and a Block (a
        // file) to their top.
        let unscrolled = if self.bottom_up() { max_top } else { 0.0 };
        let top = snap(self.pane.top.get().unwrap_or(unscrolled).clamp(0.0, max_top));
        let x0 = snap(bounds.x + ((bounds.width - doc.cols() as f32 * w) / 2.0).max(0.0));
        Geometry { cell, font_size, x0, y0: bounds.y + PAD - top, top, max_top }
    }

    fn cell_at(&self, g: &Geometry, p: Point) -> (Pos, (f32, f32)) {
        let cols = self.rows().cols().max(1);
        let x = ((p.x - g.x0) / g.cell.width).max(0.0);
        let y = (p.y - g.y0) / g.cell.height;
        (Pos { line: y.floor() as i64, col: (x as usize).min(cols - 1) }, (x, y))
    }

    /// The scrollbar, when there is more than a view: the hit strip along the right edge and the
    /// thumb (its height the share in view, its place the scroll).
    fn scrollbar(&self, g: &Geometry, bounds: Rectangle) -> Option<(Rectangle, Rectangle)> {
        if g.max_top < 1.0 {
            return None;
        }
        let rail = Rectangle::new(
            Point::new(bounds.x + bounds.width - BAR_HIT, bounds.y + 4.0),
            Size::new(BAR_HIT, (bounds.height - 8.0).max(0.0)),
        );
        let thumb_h = (rail.height * bounds.height / (g.max_top + bounds.height)).clamp(BAR_MIN.min(rail.height), rail.height);
        let y = rail.y + (rail.height - thumb_h) * (g.top / g.max_top);
        let thumb = Rectangle::new(Point::new(bounds.x + bounds.width - BAR_W - 3.0, y), Size::new(BAR_W, thumb_h));
        Some((rail, thumb))
    }

    /// Scrolls so the thumb's top is at `y` (a drag on the scrollbar).
    fn scroll_bar_to(&self, g: &Geometry, bounds: Rectangle, y: f32) {
        let Some((rail, thumb)) = self.scrollbar(g, bounds) else { return };
        let span = (rail.height - thumb.height).max(1.0);
        let top = ((y - rail.y) / span).clamp(0.0, 1.0) * g.max_top;
        // At the end it sticks to: stick again, as the wheel does.
        self.pane.top.set(if self.bottom_up() { (top < g.max_top - 0.5).then_some(top) } else { (top > 0.5).then_some(top) });
    }

    /// The "↓ Latest" button, when scrolled up in a chat (a Block doesn't stream: none).
    fn jump_rect(&self, g: &Geometry, bounds: Rectangle) -> Option<Rectangle> {
        (self.bottom_up() && g.top < g.max_top - g.cell.height).then(|| {
            Rectangle::new(
                Point::new(bounds.x + bounds.width - 18.0 - JUMP_SIZE.width, bounds.y + bounds.height - 10.0 - JUMP_SIZE.height),
                JUMP_SIZE,
            )
        })
    }

    fn copy(&self, clipboard: &mut dyn Clipboard, kind: clipboard::Kind) -> bool {
        let sel = self.pane.sel.borrow();
        if sel.pieces.is_empty() {
            return false;
        }
        clipboard.write(kind, sel.text(&*self.rows()));
        true
    }
}

impl<Theme, R> Widget<Message, Theme, R> for ChatView<'_>
where
    R: text::Renderer<Font = Font>,
{
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn tag(&self) -> widget::tree::Tag {
        widget::tree::Tag::of::<State>()
    }

    fn state(&self) -> widget::tree::State {
        widget::tree::State::new(State::default())
    }

    fn layout(&mut self, tree: &mut Tree, _: &R, limits: &layout::Limits) -> layout::Node {
        let advance = *tree.state.downcast_mut::<State>().advance.get_or_insert_with(measure::<R>);
        self.pane.advance.set(advance);
        let (_, w, _) = view::cell_metrics(advance, FONT_SIZE, ROW_HEIGHT, self.scale);
        let size = limits.max();
        match &self.source {
            Source::Chat { doc, conv, side, .. } => {
                let mut d = doc.borrow_mut();
                let (len, cols) = (d.len(), d.cols());
                d.sync(conv, if *side { side_columns(size.width, w) } else { columns(size.width, w) });
                // A turn's steps, newest first: what arrives (or a reply leaving) is above what
                // the user scrolled to; move with it so it stays put. Not after a resize.
                if *side
                    && d.cols() == cols
                    && d.len() != len
                    && let Some(top) = self.pane.top.get()
                {
                    let (_, _, h) = view::cell_metrics(advance, FONT_SIZE, ROW_HEIGHT, self.scale);
                    self.pane.top.set(Some((top + (d.len() as f32 - len as f32) * h).max(0.0)));
                }
            }
            Source::Block(render) => {
                // A side panel may be narrower than the chat's minimum.
                let cols = side_columns(size.width, w);
                let mut b = self.pane.block.borrow_mut();
                if b.cols != cols {
                    *b = BlockRows { block: render(cols), cols };
                }
            }
        }
        // A Block's jump: that row in the middle of the view.
        if matches!(self.source, Source::Block(_))
            && let Some(row) = self.pane.jump.take()
        {
            let (_, _, h) = view::cell_metrics(advance, FONT_SIZE, ROW_HEIGHT, self.scale);
            self.pane.top.set(Some((row as f32 * h + PAD - (size.height - h) / 2.0).max(0.0)));
        }
        // Find's current match: in the middle of the view, unless it shows already.
        if let Some(line) = self.pane.show.take() {
            let (_, _, h) = view::cell_metrics(advance, FONT_SIZE, ROW_HEIGHT, self.scale);
            let max_top = (self.rows().len() as f32 * h + 2.0 * PAD - size.height).max(0.0);
            let up = self.bottom_up();
            let top = self.pane.top.get().unwrap_or(if up { max_top } else { 0.0 }).clamp(0.0, max_top);
            let y = line as f32 * h + PAD;
            if y < top || y + h > top + size.height {
                let to = (y - (size.height - h) / 2.0).clamp(0.0, max_top);
                // At the end it sticks to: stick to it again, as the wheel does.
                self.pane.top.set(if up { (to < max_top - 0.5).then_some(to) } else { (to > 0.5).then_some(to) });
            }
        }
        // A jump: the item's first row two rows from the top, then it flashes.
        if let Some(item) = self.pane.jump.take() {
            let doc = self.rows();
            if let Some(line) = (0..doc.len()).find(|&l| doc.item_at(l) == Some(item)) {
                let (_, _, h) = view::cell_metrics(advance, FONT_SIZE, ROW_HEIGHT, self.scale);
                self.pane.top.set(Some((line as f32 * h + PAD - 2.0 * h).max(0.0)));
                self.pane.flash.set(Some((item, Instant::now())));
            }
        }
        layout::Node::new(size)
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _: &R,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        _: &Rectangle,
    ) {
        let Some(advance) = tree.state.downcast_ref::<State>().advance else { return };
        // The column count changed after the dock was built (a resize, the panel): build again.
        let cols = self.rows().cols();
        if self.pane.cols.replace(cols) != cols {
            shell.publish(Message::Relayout);
        }
        let bounds = layout.bounds();
        let g = self.geometry(advance, bounds);
        match event {
            // App shortcuts come from the input box when it has focus, else from the app's
            // listener for uncaptured keys; handling them here too would run them twice.
            Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers: m, physical_key, .. }) if self.keys => {
                let latin = key.to_latin(*physical_key).map(|c| c.to_ascii_lowercase());
                // Ctrl+Shift+C, or plain Ctrl+C while the chat has a selection.
                if m.control() && latin == Some('c') && self.copy(clipboard, clipboard::Kind::Standard) {
                    shell.capture_event();
                    return;
                }
                if *key == Key::Named(Named::Escape) && m.is_empty() && !self.pane.sel.borrow().is_empty() {
                    self.pane.sel.borrow_mut().clear();
                    shell.request_redraw();
                    shell.capture_event();
                }
            }
            Event::Keyboard(keyboard::Event::ModifiersChanged(m)) => {
                tree.state.downcast_mut::<State>().mods = *m;
            }
            Event::Mouse(mouse::Event::ButtonPressed(button)) if cursor.is_over(bounds) => {
                let state = tree.state.downcast_mut::<State>();
                let Some(p) = state.pointer.or(cursor.position()) else { return };
                if *button == mouse::Button::Left
                    && let Some(item) = state.hover
                    && let Some((_, act, _)) = self.bar(&g, item).into_iter().find(|(r, _, _)| r.contains(p))
                {
                    shell.publish(Message::MessageAct(item, act));
                    shell.capture_event();
                    return;
                }
                // The scrollbar: grab the thumb, or a press beside it brings the thumb there.
                if *button == mouse::Button::Left
                    && let Some((rail, thumb)) = self.scrollbar(&g, bounds)
                    && rail.contains(p)
                    && !self.jump_rect(&g, bounds).is_some_and(|r| r.contains(p))
                {
                    let grab = if (thumb.y..thumb.y + thumb.height).contains(&p.y) { p.y - thumb.y } else { thumb.height / 2.0 };
                    if grab == thumb.height / 2.0 {
                        self.scroll_bar_to(&g, bounds, p.y - grab);
                    }
                    state.drag = Drag::Bar(grab);
                    shell.request_redraw();
                    shell.capture_event();
                    return;
                }
                if *button == mouse::Button::Left && self.jump_rect(&g, bounds).is_some_and(|r| r.contains(p)) {
                    self.pane.top.set(None);
                    shell.request_redraw();
                    shell.capture_event();
                    return;
                }
                let (at, xy) = self.cell_at(&g, p);
                let (add, ctrl) = (state.mods.shift(), state.mods.control());
                let doc = self.rows();
                let mut sel = self.pane.sel.borrow_mut();
                match button {
                    mouse::Button::Left => {
                        let now = Instant::now();
                        let count = match state.click {
                            Some((t, pos, n)) if pos == at && now - t < MULTI_CLICK => n % 3 + 1,
                            _ => 1,
                        };
                        state.click = Some((now, at, count));
                        match count {
                            1 => {
                                if !add {
                                    sel.clear();
                                }
                                state.drag = Drag::Pending { from: at, rect: ctrl };
                            }
                            2 => {
                                let (a, b) = select::word_at(&*doc, at);
                                sel.pieces.push(Piece::Text(a, b));
                            }
                            _ => {
                                let (a, b) = select::line_at(&*doc, at);
                                sel.pieces.pop();
                                sel.pieces.push(Piece::Text(a, b));
                            }
                        }
                    }
                    mouse::Button::Right if ctrl => {
                        if !add {
                            sel.clear();
                        }
                        sel.lasso = vec![xy];
                        state.drag = Drag::Lasso;
                    }
                    // A plain right-click on a selection: Copy, Pin selection, Paste as input.
                    mouse::Button::Right if !sel.is_empty() => {
                        shell.publish(Message::SelectionMenu(sel.text(&*doc)));
                        shell.capture_event();
                        return;
                    }
                    _ => return,
                }
                shell.request_redraw();
                shell.capture_event();
            }
            Event::Mouse(mouse::Event::CursorMoved { position }) => {
                let state = tree.state.downcast_mut::<State>();
                state.pointer = Some(*position);
                if state.drag == Drag::None {
                    // The hover bar follows the message under the pointer (and stays while the
                    // pointer is on the bar itself, which can overhang the message above).
                    let on_bar = state.hover.is_some_and(|i| self.bar(&g, i).iter().any(|(r, _, _)| r.contains(*position)));
                    let hover = if on_bar { state.hover } else { cursor.is_over(bounds).then(|| self.message_at(&g, *position)).flatten() };
                    if hover != state.hover {
                        state.hover = hover;
                        shell.request_redraw();
                    }
                    return;
                }
                if let Drag::Bar(grab) = state.drag {
                    self.scroll_bar_to(&g, bounds, position.y - grab);
                    shell.request_redraw();
                    return;
                }
                let (at, xy) = self.cell_at(&g, *position);
                let mut sel = self.pane.sel.borrow_mut();
                match state.drag {
                    Drag::Pending { from, rect } if at != from => {
                        sel.pieces.push(if rect { Piece::Rect(from, at) } else { Piece::Text(from, at) });
                        state.drag = Drag::Piece;
                    }
                    Drag::Piece => sel.drag_to(at),
                    Drag::Lasso => sel.lasso.push(xy),
                    _ => return,
                }
                shell.request_redraw();
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left | mouse::Button::Right)) => {
                let state = tree.state.downcast_mut::<State>();
                let drag = std::mem::take(&mut state.drag);
                if matches!(drag, Drag::Bar(_)) {
                    shell.request_redraw();
                    return;
                }
                if drag == Drag::Lasso {
                    let cols = self.rows().cols();
                    self.pane.sel.borrow_mut().finish_lasso(cols);
                    shell.request_redraw();
                }
                // A plain single click (no drag, no modifier) on a link opens it.
                if let Drag::Pending { from, rect: false } = drag
                    && state.mods.is_empty()
                    && state.click.is_some_and(|(_, _, n)| n == 1)
                    && let Some(link) = usize::try_from(from.line).ok().and_then(|l| self.rows().link_at(l, from.col).cloned())
                {
                    shell.publish(Message::OpenLink(link));
                    shell.capture_event();
                    return;
                }
                // A plain click on a folding item's head folds or unfolds it; on a turn's toggle it
                // asks for the turn's steps.
                if let (Drag::Pending { from, rect: false }, Source::Chat { doc, .. }) = (&drag, &self.source)
                    && state.mods.is_empty()
                    && state.click.is_some_and(|(_, _, n)| n == 1)
                    && let Some(click) = usize::try_from(from.line).ok().and_then(|l| doc.borrow_mut().click(l))
                {
                    if let termcode_chat::Click::Steps(turn) = click {
                        shell.publish(Message::Steps(turn));
                    }
                    shell.request_redraw();
                    shell.capture_event();
                    return;
                }
                self.copy(clipboard, clipboard::Kind::Primary);
            }
            Event::Mouse(mouse::Event::WheelScrolled { delta }) if cursor.is_over(bounds) => {
                let dy = match delta {
                    mouse::ScrollDelta::Lines { y, .. } => y * WHEEL_ROWS * g.cell.height,
                    mouse::ScrollDelta::Pixels { y, .. } => *y,
                };
                let top = (g.top - dy).clamp(0.0, g.max_top);
                // Back at a chat's bottom (a turn's steps: their top): stick again, so new
                // output keeps showing.
                self.pane.top.set(if self.bottom_up() { (top < g.max_top - 0.5).then_some(top) } else { (top > 0.5).then_some(top) });
                // The text moved under a still pointer: the hover bar goes with the message now
                // under it, not the one it was over before.
                let state = tree.state.downcast_mut::<State>();
                if state.drag == Drag::None
                    && let Some(p) = state.pointer
                {
                    let g = self.geometry(advance, bounds);
                    state.hover = self.message_at(&g, p);
                }
                shell.request_redraw();
                shell.capture_event();
            }
            _ => {}
        }
    }

    fn mouse_interaction(&self, tree: &Tree, layout: Layout<'_>, cursor: mouse::Cursor, _: &Rectangle, _: &R) -> mouse::Interaction {
        let Some(advance) = tree.state.downcast_ref::<State>().advance else { return mouse::Interaction::default() };
        let Some(p) = cursor.position_over(layout.bounds()) else { return mouse::Interaction::default() };
        let g = self.geometry(advance, layout.bounds());
        if self.jump_rect(&g, layout.bounds()).is_some_and(|r| r.contains(p)) {
            return mouse::Interaction::Pointer;
        }
        if self.scrollbar(&g, layout.bounds()).is_some_and(|(rail, _)| rail.contains(p))
            || matches!(tree.state.downcast_ref::<State>().drag, Drag::Bar(_))
        {
            return mouse::Interaction::default();
        }
        let (at, _) = self.cell_at(&g, p);
        let link = usize::try_from(at.line).ok().is_some_and(|l| self.rows().link_at(l, at.col).is_some());
        let fold =
            matches!(&self.source, Source::Chat { doc, .. } if usize::try_from(at.line).ok().is_some_and(|l| doc.borrow().clickable(l)));
        if link || fold { mouse::Interaction::Pointer } else { mouse::Interaction::Text }
    }

    fn draw(&self, tree: &Tree, renderer: &mut R, _: &Theme, _: &renderer::Style, layout: Layout<'_>, _: mouse::Cursor, _: &Rectangle) {
        let Some(advance) = tree.state.downcast_ref::<State>().advance else { return };
        let bounds = layout.bounds();
        let g = self.geometry(advance, bounds);
        let quad = |r: &mut R, b: Rectangle, c: Color| r.fill_quad(Quad { bounds: b, ..Quad::default() }, Background::Color(c));
        let rquad = |r: &mut R, b: Rectangle, c: Color, radius: f32| {
            r.fill_quad(
                Quad { bounds: b, border: Border { radius: radius.into(), ..Border::default() }, ..Quad::default() },
                Background::Color(c),
            )
        };
        let s = shape();
        quad(renderer, bounds, p().bg);
        let doc = self.rows();
        let sel = self.pane.sel.borrow();
        let cw = g.cell.width;
        let at = |col: usize, line: usize| Point::new(g.x0 + cw * col as f32, g.y0 + g.cell.height * line as f32);
        let first = ((g.top - PAD) / g.cell.height).floor().max(0.0) as usize;
        let last = (((g.top - PAD + bounds.height) / g.cell.height).ceil().max(0.0) as usize).min(doc.len());
        self.pane.seen.set((first, last));
        // Find's matches on the rows in view: (line, start, end, current).
        let mut found: Vec<(usize, usize, usize, bool)> = Vec::new();
        if let Source::Chat { doc, found: Some((hits, cur)), .. } = &self.source {
            let doc = doc.borrow();
            for (n, h) in hits.iter().enumerate() {
                for row in h.from.line..=h.to.line {
                    let Some(line) = doc.line_of(h, row).filter(|l| (first..last).contains(l)) else { continue };
                    let s = if row == h.from.line { h.from.col } else { 0 };
                    let e = if row == h.to.line { h.to.col + 1 } else { usize::MAX };
                    found.push((line, s, e, Some(n) == *cur));
                }
            }
        }
        renderer.with_layer(bounds, |renderer| {
            // Your messages in the Claude themes: one rounded box each, reaching a little into the
            // blank rows around them; `paint_row` then leaves out their band and line.
            if s.you_box {
                for (a, b) in you_spans(|l| doc.styled(l).is_some_and(is_you), first, last, doc.len()) {
                    let top = at(0, a);
                    let size = Size::new(cw * doc.cols() as f32, g.cell.height * (b - a + 1) as f32 + 2.0 * YOU_GROW);
                    rquad(
                        renderer,
                        Rectangle::new(Point::new(top.x, top.y - YOU_GROW), size),
                        crate::theme::chat(Slot::Bg, style::YOU_BG),
                        s.surface,
                    );
                }
            }
            // The jumped-to item: the theme's flash colour behind its rows, and an outline.
            if let Some((item, _)) = self.pane.flash.get().filter(|(_, since)| since.elapsed() < FLASH) {
                let lines: Vec<usize> = (first..last).filter(|&l| doc.item_at(l) == Some(item)).collect();
                if let (Some(&a), Some(&b)) = (lines.first(), lines.last()) {
                    let r = Rectangle::new(at(0, a), Size::new(cw * doc.cols() as f32, g.cell.height * (b - a + 1) as f32));
                    if s.surface > 0.0 {
                        // The Claude themes: one rounded quad, its outline drawn as its border;
                        // over your message, as big as its box.
                        let grow = if s.you_box && doc.styled(a).is_some_and(is_you) { YOU_GROW } else { 0.0 };
                        let r = Rectangle::new(Point::new(r.x, r.y - grow), Size::new(r.width, r.height + 2.0 * grow));
                        renderer.fill_quad(
                            Quad { bounds: r, border: Border { color: p().mark, width: 1.0, radius: s.surface.into() }, ..Quad::default() },
                            Background::Color(p().flash),
                        );
                    } else {
                        quad(renderer, r, p().flash);
                        for edge in [
                            Rectangle::new(r.position(), Size::new(r.width, 1.0)),
                            Rectangle::new(Point::new(r.x, r.y + r.height - 1.0), Size::new(r.width, 1.0)),
                            Rectangle::new(r.position(), Size::new(1.0, r.height)),
                            Rectangle::new(Point::new(r.x + r.width - 1.0, r.y), Size::new(1.0, r.height)),
                        ] {
                            quad(renderer, edge, p().mark);
                        }
                    }
                }
            }
            let picked = match &self.source {
                Source::Chat { picked, .. } => *picked,
                Source::Block(_) => None,
            };
            for line in first..last {
                let Some(row) = doc.styled(line) else { continue };
                // The toggle of the turn the Steps tab shows: a band from its arrow to its end.
                if picked.is_some() && doc.steps_at(line) == picked {
                    let a = row.cells.iter().position(|c| c.ch != ' ').unwrap_or(0).saturating_sub(1);
                    let b = row.cells.iter().rposition(|c| c.ch != ' ').map_or(a, |i| i + 2).min(doc.cols());
                    rquad(renderer, Rectangle::new(at(a, line), Size::new(cw * (b - a) as f32, g.cell.height)), p().selection_dim, s.row);
                }
                // A row with no cells (a separator) draws no highlight.
                let spans = if row.cells.is_empty() { Vec::new() } else { sel.spans(line as i64, doc.cols()) };
                // A text selection stops at the row's last character (rectangles keep their width).
                let text_end = row.cells.iter().rposition(|c| c.ch != ' ' && !c.dead).map_or(0, |i| i + 1);
                // The highlight, painted by paint_row over the cells' own backgrounds: find's
                // matches, then the selection over them.
                let mut lit: Vec<(usize, usize, Color)> = Vec::new();
                let mut current: Vec<(usize, usize)> = Vec::new();
                for &(_, s, mut e, cur) in found.iter().filter(|f| f.0 == line) {
                    e = e.min(row.cells.len());
                    // A wide char's second half goes with it.
                    while row.cells.get(e).is_some_and(|c| c.ch == '\0') {
                        e += 1;
                    }
                    let from = lit.len();
                    live_spans(row, s, e, p().selection[1], &mut lit);
                    if cur {
                        current.extend(lit[from..].iter().map(|&(a, b, _)| (a, b)));
                    }
                }
                for (s, mut e, piece) in spans {
                    if matches!(sel.pieces.get(piece), Some(Piece::Text(..))) {
                        e = e.min(text_end);
                    }
                    live_spans(row, s, e, p().selection[piece % 3], &mut lit);
                }
                paint_row(renderer, row, at(0, line), g.cell, g.font_size, bounds, s.you_box, &lit);
                for (a, b) in current {
                    outline(renderer, Rectangle::new(at(a, line), Size::new(cw * (b - a) as f32, g.cell.height)), p().mark);
                }
            }
            for &(x, y) in &sel.lasso {
                let p = Point::new(g.x0 + x * cw - 1.0, g.y0 + y * g.cell.height - 1.0);
                quad(renderer, Rectangle::new(p, Size::new(2.0, 2.0)), crate::theme::p().mark);
            }
            // Pinned messages: a white tab in the gutter at their first row.
            if let Source::Chat { marks, .. } = &self.source {
                for &item in marks {
                    if let Some(line) =
                        (first..last).find(|&l| doc.item_at(l) == Some(item)).filter(|&l| l == 0 || doc.item_at(l - 1) != Some(item))
                    {
                        let p = at(0, line);
                        // Inside the view even when the column fills it.
                        let x = (p.x - 14.0).max(bounds.x + 2.0);
                        quad(
                            renderer,
                            Rectangle::new(Point::new(x, p.y + 3.0), Size::new(5.0, g.cell.height - 6.0)),
                            crate::theme::p().mark,
                        );
                    }
                }
            }
        });
        // The hover bar: element fill, 1px border-hi, labels muted (white on hover).
        let hover = tree.state.downcast_ref::<State>().hover;
        let pointer = tree.state.downcast_ref::<State>().pointer;
        if let Some(item) = hover {
            drop(doc);
            let buttons = self.bar(&g, item);
            renderer.with_layer(bounds, |renderer| {
                if let (Some(a), Some(b)) = (buttons.last(), buttons.first()) {
                    let all = Rectangle::new(a.0.position(), Size::new(b.0.x + b.0.width - a.0.x, BAR_H));
                    let outer = Rectangle::new(Point::new(all.x - 1.0, all.y - 1.0), Size::new(all.width + 2.0, all.height + 2.0));
                    if s.control > 0.0 {
                        renderer.fill_quad(
                            Quad {
                                bounds: outer,
                                border: Border { color: p().border_hi, width: 1.0, radius: s.control.into() },
                                ..Quad::default()
                            },
                            Background::Color(p().element),
                        );
                    } else {
                        quad(renderer, outer, p().border_hi);
                        quad(renderer, all, p().element);
                    }
                }
                for (r, _, label) in &buttons {
                    let on = pointer.is_some_and(|p| r.contains(p));
                    if on {
                        rquad(renderer, *r, p().bar_hover, s.control);
                    }
                    renderer.fill_text(
                        Text {
                            content: (*label).to_owned(),
                            bounds: r.size(),
                            size: Pixels(11.0),
                            line_height: text::LineHeight::Absolute(Pixels(BAR_H)),
                            font: UI_FONT,
                            align_x: text::Alignment::Center,
                            align_y: Vertical::Top,
                            shaping: text::Shaping::Basic,
                            wrapping: text::Wrapping::None,
                        },
                        Point::new(r.center_x(), r.y),
                        if on { p().strong } else { p().muted },
                        *r,
                    );
                }
            });
        }
        // The scrollbar's thumb: faint, brighter while the pointer is on its strip or holds it.
        if let Some((rail, thumb)) = self.scrollbar(&g, bounds) {
            let state = tree.state.downcast_ref::<State>();
            let held = matches!(state.drag, Drag::Bar(_));
            let near = held || state.pointer.is_some_and(|p| rail.contains(p));
            let c = if near { p().scroll_hi } else { p().scroll };
            let thumb =
                if near { Rectangle::new(Point::new(thumb.x - 1.0, thumb.y), Size::new(thumb.width + 2.0, thumb.height)) } else { thumb };
            renderer.with_layer(bounds, |renderer| rquad(renderer, thumb, c, thumb.width / 2.0));
        }
        if let Some(r) = self.jump_rect(&g, bounds) {
            renderer.with_layer(bounds, |renderer| {
                rquad(renderer, r, p().fill, s.control);
                renderer.fill_text(
                    Text {
                        content: JUMP_LABEL.to_owned(),
                        bounds: r.size(),
                        size: Pixels(12.0),
                        line_height: text::LineHeight::Absolute(Pixels(r.height)),
                        font: Font { weight: Weight::Bold, ..UI_FONT },
                        align_x: text::Alignment::Center,
                        align_y: Vertical::Top,
                        shaping: text::Shaping::Advanced,
                        wrapping: text::Wrapping::None,
                    },
                    Point::new(r.center_x(), r.y),
                    p().on_fill,
                    r,
                );
            });
        }
    }
}

impl<'a, Theme, R: text::Renderer<Font = Font> + 'a> From<ChatView<'a>> for iced::Element<'a, Message, Theme, R> {
    fn from(view: ChatView<'a>) -> Self {
        Self::new(view)
    }
}

/// The font's advance (one cell's width before snapping).
pub(crate) fn measure<R: text::Renderer<Font = Font>>() -> f32 {
    R::Paragraph::with_text(Text {
        content: "m",
        bounds: Size::INFINITE,
        size: Pixels(FONT_SIZE),
        line_height: text::LineHeight::default(),
        font: FONT,
        align_x: text::Alignment::Left,
        align_y: Vertical::Top,
        shaping: text::Shaping::Basic,
        wrapping: text::Wrapping::None,
    })
    .min_width()
}

/// How far your messages' boxes reach past their rows, into the blank rows around them.
const YOU_GROW: f32 = 4.0;

/// One of your messages' rows: they carry your line at column 0.
pub(crate) fn is_you(row: &termcode_chat::Row) -> bool {
    row.rule == Some((0, style::LINE_YOU))
}

/// Your messages in rows `first..last` of `len`, as `(top, bottom)` rows inclusive: a message
/// is a run of rows `is_you` says yes to. Each looks one row past the view's edges, so a box the
/// edge cuts has its rounded end out of sight rather than at the edge.
pub(crate) fn you_spans(is_you: impl Fn(usize) -> bool, first: usize, last: usize, len: usize) -> Vec<(usize, usize)> {
    let (lo, hi) = (first.saturating_sub(1), (last + 1).min(len));
    let mut out = Vec::new();
    let mut l = lo;
    while l < hi {
        if is_you(l) {
            let top = l;
            while l + 1 < hi && is_you(l + 1) {
                l += 1;
            }
            out.push((top, l));
        }
        l += 1;
    }
    out
}

/// Columns `s..e` of `row` as highlight spans in `color`, leaving out dead cells (indent, rule
/// column, bullets), which are never highlighted.
fn live_spans(row: &termcode_chat::Row, s: usize, e: usize, color: Color, lit: &mut Vec<(usize, usize, Color)>) {
    let dead = |c: usize| row.cells.get(c).is_some_and(|c| c.dead);
    let mut col = s;
    while col < e {
        if dead(col) {
            col += 1;
            continue;
        }
        let start = col;
        while col < e && !dead(col) {
            col += 1;
        }
        lit.push((start, col, color));
    }
}

/// A 1px frame around `r` (find's current match), drawn under the text.
pub(crate) fn outline<R: renderer::Renderer>(renderer: &mut R, r: Rectangle, color: Color) {
    for edge in [
        Rectangle::new(r.position(), Size::new(r.width, 1.0)),
        Rectangle::new(Point::new(r.x, r.y + r.height - 1.0), Size::new(r.width, 1.0)),
        Rectangle::new(r.position(), Size::new(1.0, r.height)),
        Rectangle::new(Point::new(r.x + r.width - 1.0, r.y), Size::new(1.0, r.height)),
    ] {
        renderer.fill_quad(Quad { bounds: edge, ..Quad::default() }, Background::Color(color));
    }
}

/// One laid-out row at `origin` (column 0): its rule, backgrounds, lines and text. `boxed`: your
/// messages' band and line are left out, their rounded box being drawn behind (`you_spans`).
/// `lit`: the selected columns `[start, end)` and their highlight, drawn over the cells' own
/// backgrounds (code, your messages' band) and under the text.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_row<R: text::Renderer<Font = Font>>(
    renderer: &mut R,
    row: &termcode_chat::Row,
    origin: Point,
    cell: Size,
    font_size: f32,
    clip: Rectangle,
    boxed: bool,
    lit: &[(usize, usize, Color)],
) {
    let quad = |r: &mut R, b: Rectangle, c: Color| r.fill_quad(Quad { bounds: b, ..Quad::default() }, Background::Color(c));
    let x = |col: usize| origin.x + cell.width * col as f32;
    let boxed = boxed && is_you(row);
    if let Some((col, rgb)) = row.rule.filter(|_| !boxed) {
        quad(renderer, Rectangle::new(Point::new(x(col), origin.y), Size::new(2.0, cell.height)), crate::theme::chat(Slot::Rule, rgb));
    }
    let runs = runs(&row.cells);
    for run in &runs {
        if let Some(bg) = run.style.bg.filter(|&bg| !(boxed && bg == style::YOU_BG)) {
            quad(
                renderer,
                Rectangle::new(Point::new(x(run.col), origin.y), Size::new(cell.width * run.cells as f32, cell.height)),
                crate::theme::chat(Slot::Bg, bg),
            );
        }
    }
    for &(s, e, c) in lit {
        quad(renderer, Rectangle::new(Point::new(x(s), origin.y), Size::new(cell.width * e.saturating_sub(s) as f32, cell.height)), c);
    }
    for run in runs {
        let at = Point::new(x(run.col), origin.y);
        let width = cell.width * run.cells as f32;
        let fg = color(run.style.fg);
        if run.style.underline {
            quad(renderer, Rectangle::new(Point::new(at.x, at.y + cell.height - 3.0), Size::new(width, 1.0)), fg);
        }
        if run.style.strike {
            quad(renderer, Rectangle::new(Point::new(at.x, at.y + cell.height / 2.0), Size::new(width, 1.0)), fg);
        }
        if run.text.trim().is_empty() {
            continue;
        }
        let ascii = run.text.is_ascii();
        let font = Font {
            weight: if run.style.bold { Weight::Bold } else { Weight::Normal },
            // Fallback fonts for symbols (✻) have no italic face; asking for one gave tofu.
            style: if run.style.italic && ascii { FontStyle::Italic } else { FontStyle::Normal },
            ..FONT
        };
        renderer.fill_text(
            Text {
                content: run.text,
                bounds: Size::new(width + cell.width, cell.height),
                size: Pixels(font_size),
                line_height: text::LineHeight::Absolute(Pixels(cell.height)),
                font,
                align_x: text::Alignment::Left,
                align_y: Vertical::Top,
                shaping: if ascii { text::Shaping::Basic } else { text::Shaping::Advanced },
                wrapping: text::Wrapping::None,
            },
            at,
            fg,
            clip,
        );
    }
}

/// A tool call drawn as termcode-chat lays it out for a card (`termcode_chat::preview`): as tall
/// as its rows, laid out again when the width or the call changes.
pub fn preview<'a>(tool: &'a str, input: &'a serde_json::Value, scale: f32) -> iced::Element<'a, Message> {
    iced::Element::new(Preview { tool, input, scale })
}

struct Preview<'a> {
    tool: &'a str,
    input: &'a serde_json::Value,
    scale: f32,
}

#[derive(Default)]
struct PreviewState {
    advance: Option<f32>,
    /// What `block` was laid out from.
    key: Option<(String, serde_json::Value, usize)>,
    block: termcode_chat::Block,
}

impl<Theme, R: text::Renderer<Font = Font>> Widget<Message, Theme, R> for Preview<'_> {
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Shrink)
    }

    fn tag(&self) -> widget::tree::Tag {
        widget::tree::Tag::of::<PreviewState>()
    }

    fn state(&self) -> widget::tree::State {
        widget::tree::State::new(PreviewState::default())
    }

    fn layout(&mut self, tree: &mut Tree, _: &R, limits: &layout::Limits) -> layout::Node {
        let st = tree.state.downcast_mut::<PreviewState>();
        let advance = *st.advance.get_or_insert_with(measure::<R>);
        let (_, w, h) = view::cell_metrics(advance, FONT_SIZE, ROW_HEIGHT, self.scale);
        let width = limits.max().width;
        let cols = ((width / w).floor() as usize).max(1);
        let fresh = st.key.as_ref().is_some_and(|(t, i, c)| t == self.tool && i == self.input && *c == cols);
        if !fresh {
            st.block = termcode_chat::preview(self.tool, self.input, cols);
            st.key = Some((self.tool.to_owned(), self.input.clone(), cols));
        }
        layout::Node::new(Size::new(width, st.block.rows.len() as f32 * h))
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
        let st = tree.state.downcast_ref::<PreviewState>();
        let Some(advance) = st.advance else { return };
        let (font_size, w, h) = view::cell_metrics(advance, FONT_SIZE, ROW_HEIGHT, self.scale);
        let b = layout.bounds();
        let Some(clip) = b.intersection(viewport) else { return };
        // Only the rows inside the scroll box's viewport.
        let first = ((clip.y - b.y) / h).floor().max(0.0) as usize;
        let last = (((clip.y + clip.height - b.y) / h).ceil() as usize).min(st.block.rows.len());
        for (i, row) in st.block.rows.iter().enumerate().take(last).skip(first) {
            paint_row(renderer, row, Point::new(b.x, b.y + i as f32 * h), Size::new(w, h), font_size, clip, false, &[]);
        }
    }
}

struct Run {
    col: usize,
    cells: usize,
    text: String,
    style: termcode_chat::Style,
}

/// Cells grouped into same-style runs. Non-ASCII chars get a run each (advanced shaping); a wide
/// char's second half (`'\0'`) only adds width.
fn runs(cells: &[termcode_chat::Cell]) -> Vec<Run> {
    let mut out: Vec<Run> = Vec::new();
    for (col, c) in cells.iter().enumerate() {
        if c.ch == '\0' {
            if let Some(r) = out.last_mut() {
                r.cells += 1;
            }
            continue;
        }
        match out.last_mut() {
            Some(r) if r.style == c.style && c.ch.is_ascii() && r.text.is_ascii() => {
                r.text.push(c.ch);
                r.cells += 1;
            }
            _ => out.push(Run { col, cells: 1, text: c.ch.to_string(), style: c.style }),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn background_times() {
        let t = |s| elapsed(std::time::Duration::from_secs(s));
        assert_eq!((t(8), t(184), t(3725)), ("8s".to_owned(), "3m 04s".to_owned(), "1h 02m".to_owned()));
    }

    /// ↑ goes back through what was sent (a repeat counted once), ↓ forward and then to the draft.
    #[test]
    fn recall_steps_through_sent_messages() {
        use termcode_core::conversation::Item;
        let you = |t: &str| Item::User { text: t.into(), images: 0, uuid: None };
        let items = [you("one"), Item::Assistant { text: "ok".into(), done: true }, you("two"), you("two"), you(" ")];
        assert_eq!(sent_texts(&items), ["one", "two"]);
        assert_eq!(recall_step(None, true, 2), Some(Some(0)));
        assert_eq!(recall_step(Some(0), true, 2), Some(Some(1)));
        assert_eq!(recall_step(Some(1), true, 2), None, "the oldest: nothing further back");
        assert_eq!(recall_step(Some(1), false, 2), Some(Some(0)));
        assert_eq!(recall_step(Some(0), false, 2), Some(None), "past the newest: the draft");
        assert_eq!(recall_step(None, false, 2), None);
        assert_eq!(recall_step(None, true, 0), None, "nothing sent yet");
    }

    /// Your messages' boxes: a run of your rows each, looking one row past the view's edges.
    #[test]
    fn you_spans_finds_each_message() {
        use termcode_core::conversation::Item;
        let opts = termcode_chat::Opts { cols: 40, ..Default::default() };
        let you = termcode_chat::layout(&Item::User { text: "one\ntwo".into(), images: 0, uuid: None }, &opts).rows;
        let reply = termcode_chat::layout(&Item::Assistant { text: "fine".into(), done: true }, &opts).rows;
        assert!(you.len() == 2 && you.iter().all(is_you) && !reply.iter().any(is_you));
        // Rows 2-4 and 7 are yours.
        let mine = |l: usize| matches!(l, 2..=4 | 7);
        assert_eq!(you_spans(mine, 0, 10, 10), vec![(2, 4), (7, 7)]);
        // Showing rows 4 and 5: rows 3 to 6 are looked at.
        assert_eq!(you_spans(mine, 4, 6, 10), vec![(3, 4)]);
        assert_eq!(you_spans(|_| true, 0, 3, 3), vec![(0, 2)]);
        assert!(you_spans(mine, 0, 0, 0).is_empty());
    }

    /// A turn's files: new or changed media and documents (not code, not node_modules, not older
    /// ones), plus an older document the reply names.
    #[test]
    fn made_files_finds_new_media_and_named_ones() {
        let tmp = std::env::temp_dir().join(format!("throbac-made-{}", std::process::id()));
        std::fs::create_dir_all(tmp.join("node_modules")).unwrap();
        std::fs::create_dir_all(tmp.join("out")).unwrap();
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        for (f, t) in
            [("old.png", Some(old)), ("out/report.pdf", Some(old)), ("new.png", None), ("main.rs", None), ("node_modules/x.png", None)]
        {
            let file = std::fs::File::create(tmp.join(f)).unwrap();
            if let Some(t) = t {
                file.set_modified(t).unwrap();
            }
        }
        let since = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
        let mut got = made_files(&tmp, since, "Saved the chart and `out/report.pdf`, see main.rs.");
        got.sort();
        assert_eq!(got, [tmp.join("new.png"), tmp.join("out/report.pdf")]);
        // Only what this test made: its own folder under the temp dir.
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn rewind_cut_keeps_what_came_before() {
        use termcode_core::conversation::{Item, Parent};
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let launch = termcode_core::workspace::Launch {
            program: Some(dir.join("../termcode-core/tests/fixtures/fake_claude.sh").display().to_string()),
            args: vec![],
            cwd: dir.to_path_buf(),
            ..Default::default()
        };
        let mut s = Session::new(machine::Chat::start(&launch, |_| {}).unwrap());
        let you = |t: &str, u: &str| Item::User { text: t.into(), images: 0, uuid: Some(u.into()) };
        let said = |t: &str| Item::Assistant { text: t.into(), done: true };
        s.chat.conv.items = vec![you("one", "u1"), said("1"), you("two", "u2"), said("2"), you("three", "u3")];
        s.doc.borrow_mut().sync(&s.chat.conv, 60);
        s.assets_seen = 5;
        s.recall = Some((2, String::new()));
        // Carried over to the restarted process, then cut once it is up.
        let shown = s.take_shown();
        assert!(s.chat.conv.items.is_empty());
        s.put_shown(shown);
        s.doc.borrow_mut().sync(&s.chat.conv, 60); // a frame drawn before Claude was up
        assert!(s.rewound(Some("u2"), Parent::Message("a1".into()), "two"));
        assert_eq!(s.chat.conv.items, [you("one", "u1"), said("1")]);
        assert_eq!(
            (s.input.text(), s.chat.conv.tip.clone(), s.assets_seen, s.recall.is_none()),
            ("two".to_owned(), Parent::Message("a1".into()), 2, true)
        );
        assert_eq!(s.doc.borrow().item_at(s.doc.borrow().len() - 1), Some(1), "the Doc took the shorter list");
        assert!(!s.rewound(Some("u3"), Parent::First, "three"), "gone already");
        // A draft typed meanwhile stays; a new session starts empty.
        s.set_input("mine");
        assert!(s.rewound(None, Parent::First, "one"));
        assert_eq!((s.chat.conv.items.len(), s.input.text()), (0, "mine".to_owned()));
    }

    /// The Steps tab on Claude's latest run follows it to the next run, shown at once; one on an
    /// older run stays.
    #[test]
    fn steps_tab_follows_claudes_next_run() {
        use termcode_core::conversation::{Item, Tool, ToolResult};
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let launch = termcode_core::workspace::Launch {
            program: Some(dir.join("../termcode-core/tests/fixtures/fake_claude.sh").display().to_string()),
            args: vec![],
            cwd: dir.to_path_buf(),
            ..Default::default()
        };
        let mut s = Session::new(machine::Chat::start(&launch, |_| {}).unwrap());
        let call = |id: &str| {
            Item::Tool(Tool {
                id: id.into(),
                name: "Bash".into(),
                input: serde_json::json!({"command": "ls"}),
                partial: String::new(),
                result: Some(ToolResult { content: serde_json::json!("ok"), is_error: false }),
            })
        };
        let said = |t: &str| Item::Assistant { text: t.into(), done: true };
        s.chat.conv.items = vec![Item::User { text: "q".into(), images: 0, uuid: None }, call("a")];
        s.doc.borrow_mut().sync(&s.chat.conv, 60);
        s.show_steps(1);
        let watching = s.watching_run();
        assert_eq!(watching, Some(1));
        s.chat.conv.items.extend([said("Next."), call("b")]);
        s.follow_run(watching);
        assert_eq!(s.shown_steps().map(|v| v.turn), Some(3), "moved, and shown before a frame syncs the flow");
        // Picked again on the older run: Claude's next run leaves it there.
        s.show_steps(1);
        let watching = s.watching_run();
        s.chat.conv.items.extend([said("More."), call("c")]);
        s.follow_run(watching);
        assert_eq!((watching, s.shown_steps().map(|v| v.turn)), (None, Some(1)));
    }

    #[test]
    fn undo_steps() {
        use text_editor::Action;
        let (mut chat, _rx) = {
            let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
            let launch = termcode_core::workspace::Launch {
                program: Some(dir.join("../termcode-core/tests/fixtures/fake_claude.sh").display().to_string()),
                args: vec![],
                cwd: dir.to_path_buf(),
                ..Default::default()
            };
            let (tx, rx) = std::sync::mpsc::channel();
            (machine::Chat::start(&launch, move |o| drop(tx.send(o))).unwrap(), rx)
        };
        let _ = &mut chat;
        let mut s = Session::new(chat);
        let typed = |s: &mut Session, t: &str| t.chars().for_each(|c| s.edit(Action::Edit(Edit::Insert(c))));
        typed(&mut s, "hello world");
        assert_eq!(s.input.text(), "hello world");
        s.undo();
        assert_eq!(s.input.text(), "hello ", "a word is one step");
        s.undo();
        assert_eq!(s.input.text(), "hello");
        s.redo();
        s.redo();
        assert_eq!(s.input.text(), "hello world");
        s.undo();
        typed(&mut s, "x");
        s.redo();
        assert_eq!(s.input.text(), "hello x", "a new edit drops the redo steps");
        assert_eq!(s.take_input().as_deref(), Some("hello x"));
        assert!(s.input.text().is_empty() && s.take_input().is_none());
        typed(&mut s, "  \n ");
        assert!(s.take_input().is_none(), "blank input isn't sent");
    }

    #[test]
    fn block_pane_selects_and_copies() {
        let pane = Pane::new();
        let render = |cols| termcode_chat::doc::markdown("Some **bold** text", cols);
        *pane.block.borrow_mut() = BlockRows { block: render(40), cols: 40 };
        assert_eq!(pane.copy(), "", "nothing selected");
        pane.sel.borrow_mut().pieces.push(Piece::Text(Pos { line: 0, col: 0 }, Pos { line: 0, col: 39 }));
        assert_eq!(pane.copy(), "Some bold text", "the same copy rules as the chat");
        pane.invalidate();
        assert_eq!(pane.block.borrow().cols, 0, "laid out again on the next layout");
    }

    #[test]
    fn input_menus_and_ghost() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let launch = termcode_core::workspace::Launch {
            program: Some(dir.join("../termcode-core/tests/fixtures/fake_claude.sh").display().to_string()),
            args: vec![],
            cwd: dir.to_path_buf(),
            ..Default::default()
        };
        let mut s = Session::new(machine::Chat::start(&launch, |_| {}).unwrap());
        let aliases = termcode_chat::aliases::parse(termcode_chat::aliases::DEFAULT).0;
        let typed = |s: &mut Session, t: &str| {
            s.set_input(t);
            s.refresh_menu(&aliases, &[]);
        };
        // `/so` at the start: the alias; Enter puts "/sonnet " in.
        typed(&mut s, "/so");
        let m = s.menu.as_ref().expect("slash menu");
        assert_eq!((m.kind, m.rows[0].name.as_str(), m.rows[0].tag.as_str()), (MenuKind::Slash, "sonnet", "ALIAS"));
        assert!(!s.menu_exact());
        assert!(s.menu_act(MenuAct::Pick));
        assert_eq!(s.input.text(), "/sonnet ");
        // Typed in full: Enter sends rather than picks.
        typed(&mut s, "/sonnet");
        assert!(s.menu_exact());
        // Not at the start of the message: no menu.
        typed(&mut s, "hi /so");
        assert!(s.menu.is_none());
        // `@` needs the index; then it lists files, and a pick replaces the word.
        typed(&mut s, "look at @cha");
        assert!(s.menu.is_none());
        s.files = Some(std::sync::Arc::new(files::Index::load(dir)));
        typed(&mut s, "look at @chat.r");
        let m = s.menu.as_ref().expect("files menu");
        assert_eq!(m.rows[0].name, "src/chat.rs");
        assert!(s.menu_act(MenuAct::Pick));
        assert_eq!(s.input.text(), "look at @src/chat.rs ");
        assert_eq!(caret_offset(&s.input.text(), s.input.cursor()), 21, "caret after the pick");
        // Ghost: a term from the chat, only at the end of the input.
        s.chat.conv.items.push(termcode_core::conversation::Item::Assistant { text: "refactor the reconnect backoff".into(), done: true });
        s.complete.sync(&s.chat.conv.items);
        typed(&mut s, "fix the recon");
        assert_eq!(s.ghost().map(|g| g.suffix), Some("nect".into()));
        s.accept_ghost();
        assert_eq!(s.input.text(), "fix the reconnect");
        // Multi-byte text before the caret: offsets stay in chars.
        let t = "é\nab";
        assert_eq!(position_of(t, 3), text_editor::Position { line: 1, column: 1 });
        assert_eq!(caret_offset(t, Cursor { position: text_editor::Position { line: 0, column: 2 }, selection: None }), 1);
    }

    #[test]
    fn picker_and_mode_cycle() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let launch = termcode_core::workspace::Launch {
            program: Some(dir.join("../termcode-core/tests/fixtures/fake_claude.sh").display().to_string()),
            args: vec![],
            cwd: dir.to_path_buf(),
            ..Default::default()
        };
        let mut s = Session::new(machine::Chat::start(&launch, |_| {}).unwrap());
        assert_eq!(s.pick(Pick::Open).unwrap(), None);
        assert!(s.picker.is_none(), "no models yet: no picker");
        let model = |value: &str, id: &str, efforts: &[&str]| machine::Model {
            value: value.into(),
            id: id.into(),
            name: value.into(),
            description: String::new(),
            efforts: efforts.iter().map(|e| e.to_string()).collect(),
            auto_mode: false,
        };
        s.chat.models = vec![model("default", "claude-opus-5-5", &["low", "high"]), model("haiku", "claude-haiku-5-5", &[])];
        s.chat.conv.model = Some("claude-haiku-5-5".into());
        s.chat.effort = Some("high".into());
        s.pick(Pick::Open).unwrap();
        assert_eq!(s.picker, Some(Picker { row: 1, effort: Some("high".into()), hover: false }), "opens on the running model");
        s.pick(Pick::Step(1)).unwrap();
        s.pick(Pick::Shift(-1)).unwrap();
        assert_eq!(s.picker, Some(Picker { row: 0, effort: Some("low".into()), hover: false }), "wraps; ← lowers the effort");
        s.pick(Pick::Hover(true)).unwrap();
        assert!(s.picker.as_ref().is_some_and(|p| p.hover), "the pointer is over it");
        s.pick(Pick::Hover(false)).unwrap();
        assert!(s.picker.as_ref().is_some_and(|p| !p.hover), "a press now would close it");
        assert_eq!(s.pick(Pick::Apply).unwrap(), Some(("default".into(), Some("low".into()))));
        assert!(s.picker.is_none());
        // An effort the picked model doesn't have isn't kept.
        s.pick(Pick::Open).unwrap();
        s.pick(Pick::Effort("max".into())).unwrap();
        assert_eq!(s.pick(Pick::Apply).unwrap(), Some(("haiku".into(), None)));

        assert_eq!(next_mode("default", false), "acceptEdits");
        assert_eq!(next_mode("acceptEdits", false), "plan");
        assert_eq!((next_mode("plan", false), next_mode("plan", true)), ("default", "auto"));
        assert_eq!((next_mode("auto", true), next_mode("bypassPermissions", true)), ("default", "default"), "bypass is never cycled into");
    }

    #[test]
    fn columns_clamp() {
        assert_eq!(columns(200.0, 8.0), 48);
        assert_eq!(columns(800.0, 8.0), 100);
        assert_eq!(columns(2000.0, 8.0), 108);
    }

    #[test]
    fn runs_split_on_style_and_wide_chars() {
        let st = termcode_chat::Style::default();
        let bold = termcode_chat::Style { bold: true, ..st };
        let cell = |ch, style| termcode_chat::Cell { ch, style, dead: false, link: None };
        let cells = [cell('a', st), cell('b', st), cell('漢', st), cell('\0', st), cell('c', st), cell('d', bold)];
        let r = runs(&cells);
        let got: Vec<_> = r.iter().map(|r| (r.col, r.cells, r.text.as_str())).collect();
        assert_eq!(got, [(0, 2, "ab"), (2, 2, "漢"), (4, 1, "c"), (5, 1, "d")]);
    }
}
