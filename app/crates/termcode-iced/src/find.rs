//! Find (Ctrl+F in the Chat view, Ctrl+Shift+F in shell and Native terminals, where Ctrl+F is
//! the program's): a bar over the tab's top right, every match highlighted, the current one
//! framed and scrolled to; "3/12", Enter next, Shift+Enter previous, Esc or × closes.

use iced::keyboard::Modifiers;
use iced::widget::{Space, button, container, row, text, text_input};
use iced::{Alignment, Background, Border, Element, Length, Padding, Task};
use termcode_chat::Hit;
use termcode_core::select::Pos;

use crate::theme::{p, shape};
use crate::{App, Body, Message, UI_FONT, chat, terminal};

/// Matches as a view draws them, and the current one.
pub type Found<'a, H> = (&'a [H], Option<usize>);

/// The bar's text field.
pub const FIND_ID: &str = "find-input";

/// The open find bar, over tab `tab`.
pub struct Find {
    pub tab: u64,
    pub query: String,
    /// A chat's matches, or a terminal's (absolute lines); in order.
    pub chat: Vec<Hit>,
    pub term: Vec<(Pos, Pos)>,
    pub cur: Option<usize>,
    /// What showing the current chat match unfolded (a folded result, a long command), folded
    /// again when the current match moves on.
    opened: Vec<usize>,
    /// The current match is one of a turn's steps: the matches in the Steps tab, which shows
    /// that turn, the current one there, and what showing it unfolded there.
    pub side: Vec<Hit>,
    pub side_cur: Option<usize>,
    side_opened: Vec<usize>,
}

#[derive(Debug, Clone)]
pub enum Msg {
    /// Ctrl+F (`false`: the Chat view only) or Ctrl+Shift+F (`true`: terminals too).
    Open(bool),
    Query(String),
    /// Enter in the field: the next match, the previous one with Shift.
    Submit,
    Step(isize),
    Mods(Modifiers),
    Close,
}

impl Find {
    fn len(&self) -> usize {
        self.chat.len().max(self.term.len())
    }

    /// "3/12", "No matches", or nothing before anything is typed.
    fn count(&self) -> String {
        match (self.query.is_empty(), self.cur) {
            (true, _) => String::new(),
            (false, Some(c)) => format!("{}/{}", c + 1, self.len()),
            (false, None) => "No matches".into(),
        }
    }
}

pub fn update(app: &mut App, m: Msg) -> Task<Message> {
    match m {
        Msg::Open(any) => {
            let Some((id, is_chat)) =
                app.shown.and_then(|id| app.tabs.iter().find(|t| t.id == id)).map(|t| (t.id, matches!(t.body, Body::Chat(_))))
            else {
                return Task::none();
            };
            if !any && !is_chat {
                return Task::none();
            }
            if app.find.as_ref().is_none_or(|f| f.tab != id) {
                close(app);
                let query = app.find_last.clone();
                app.find = Some(Find {
                    tab: id,
                    query,
                    chat: Vec::new(),
                    term: Vec::new(),
                    cur: None,
                    opened: Vec::new(),
                    side: Vec::new(),
                    side_cur: None,
                    side_opened: Vec::new(),
                });
                search(app, None);
            }
            return Task::batch([iced::widget::operation::focus(FIND_ID), iced::widget::operation::select_all(FIND_ID)]);
        }
        Msg::Query(q) => {
            if let Some(f) = app.find.as_mut() {
                f.query = q;
            }
            search(app, None);
        }
        Msg::Submit => search(app, Some(if app.find_shift { -1 } else { 1 })),
        Msg::Step(d) => search(app, Some(d)),
        Msg::Mods(m) => app.find_shift = m.shift(),
        Msg::Close => {
            let chat =
                app.find.as_ref().and_then(|f| app.tabs.iter().find(|t| t.id == f.tab)).is_some_and(|t| matches!(t.body, Body::Chat(_)));
            close(app);
            return iced::widget::operation::focus(if chat { chat::INPUT_ID } else { terminal::TERM_ID });
        }
    }
    Task::none()
}

/// A pin's text in the shown tab (`pin_probe`): the bar opens with it, the newest match current
/// and in view. False (the bar closed again) when the tab isn't running or has no match.
pub fn show(app: &mut App, query: String) -> bool {
    let Some(id) = app.shown.filter(|&id| app.tabs.iter().any(|t| t.id == id)) else { return false };
    close(app);
    app.find = Some(Find {
        tab: id,
        query,
        chat: Vec::new(),
        term: Vec::new(),
        cur: None,
        opened: Vec::new(),
        side: Vec::new(),
        side_cur: None,
        side_opened: Vec::new(),
    });
    search(app, Some(-1));
    if app.find.as_ref().is_some_and(|f| f.cur.is_some()) {
        return true;
    }
    app.find = None;
    false
}

/// Closes the bar, if open. What shows the current match stays open, so the view doesn't jump.
pub fn close(app: &mut App) {
    if let Some(f) = app.find.take() {
        app.find_last = f.query;
    }
}

/// Searches again (the tab changed under the matches since). `step`: move from the current
/// match by that many; None: start at the match nearest the view. Then shows the current one.
fn search(app: &mut App, step: Option<isize>) {
    let scale = app.os_scale * app.zoom;
    let Some(f) = app.find.as_mut() else { return };
    let Some(tab) = app.tabs.iter_mut().find(|t| t.id == f.tab) else { return };
    match &mut tab.body {
        Body::Chat(s) => {
            let mut doc = s.doc.borrow_mut();
            // Back to how the user left things, so the matches' places are their own.
            let had = !f.opened.is_empty();
            doc.unreveal(&std::mem::take(&mut f.opened));
            if let Some(v) = &s.steps {
                let mut side = v.doc.borrow_mut();
                if !f.side_opened.is_empty() {
                    v.pane.sel.borrow_mut().clear();
                }
                side.unreveal(&std::mem::take(&mut f.side_opened));
            }
            (f.side, f.side_cur) = (Vec::new(), None);
            let key = |h: &Hit| (h.item, h.from);
            let old = f.cur.and_then(|c| f.chat.get(c)).map(key);
            f.chat = doc.find(&f.query);
            let keys: Vec<_> = f.chat.iter().map(key).collect();
            f.cur = match step {
                Some(d) => stepped(&keys, old, d),
                None => nearest(&f.chat.iter().map(|h| doc.near(h)).collect::<Vec<_>>(), s.pane.seen.get()),
            };
            // A step's match: its turn's toggle in the chat, the match in the Steps tab.
            let mut step_of = None;
            if let Some((c, h)) = f.cur.and_then(|c| Some((c, f.chat.get(c)?))) {
                s.pane.show.set(Some(doc.near(h)));
                match h.turn {
                    None => f.opened = doc.reveal(h),
                    // Which of its item's matches it is, to find it again at the sidebar's width.
                    Some(turn) => step_of = Some((turn, h.item, f.chat[..c].iter().filter(|x| x.item == h.item).count())),
                }
            }
            // Rows came or went above a selection: it would point at other text now.
            if had || !f.opened.is_empty() {
                s.pane.sel.borrow_mut().clear();
            }
            drop(doc);
            if let Some((turn, item, nth)) = step_of {
                s.show_steps(turn);
                app.sidebar.show_steps();
                let cols = crate::chat::steps_cols(s, app.sidebar.width, scale);
                if let Some(v) = &s.steps {
                    // The match, not the turn's first failure, is what to show.
                    v.pane.jump.set(None);
                    let mut side = v.doc.borrow_mut();
                    side.sync(&s.chat.conv, cols);
                    f.side = side.find(&f.query);
                    let same: Vec<usize> = (0..f.side.len()).filter(|&i| f.side[i].item == item).collect();
                    f.side_cur = same.get(nth).or(same.last()).copied();
                    if let Some(h) = f.side_cur.map(|c| &f.side[c]) {
                        f.side_opened = side.reveal(h);
                        v.pane.show.set(Some(side.near(h)));
                    }
                }
            }
        }
        Body::Term(term) => {
            let old = f.cur.and_then(|c| f.term.get(c)).map(|h| h.0);
            f.term = term.find(&f.query);
            let keys: Vec<Pos> = f.term.iter().map(|h| h.0).collect();
            f.cur = match step {
                Some(d) => stepped(&keys, old, d),
                None => {
                    let (top, rows) = term.view();
                    let lines: Vec<usize> = keys.iter().map(|k| k.line.max(0) as usize).collect();
                    nearest(&lines, (top.max(0) as usize, top.max(0) as usize + rows))
                }
            };
            if let Some(h) = f.cur.and_then(|c| f.term.get(c)) {
                tab.frac.set(0.0);
                term.show_line(h.0.line);
            }
        }
    }
}

/// The match after (`d` > 0) or before the one at `old`, wrapping; with no `old`, the first or
/// the last. `keys` are in order; `old` may be gone (the text changed), then its place counts.
fn stepped<K: Ord + Copy>(keys: &[K], old: Option<K>, d: isize) -> Option<usize> {
    let n = keys.len() as isize;
    if n == 0 {
        return None;
    }
    let Some(old) = old else { return Some(if d > 0 { 0 } else { n as usize - 1 }) };
    let at = keys.partition_point(|k| *k < old) as isize;
    let here = keys.get(at as usize) == Some(&old);
    let i = if d > 0 { at + if here { d } else { d - 1 } } else { at + d };
    Some(i.rem_euclid(n) as usize)
}

/// The match to start at, by line: the first in view `seen` (first..last), else the nearest
/// above it, else the first.
fn nearest(lines: &[usize], (first, last): (usize, usize)) -> Option<usize> {
    if lines.is_empty() {
        return None;
    }
    lines.iter().position(|l| (first..last).contains(l)).or_else(|| lines.iter().rposition(|&l| l < first)).or(Some(0))
}

/// The bar, over the tab's top right; nothing when find is closed (an empty layer keeps the
/// tab's widget tree the same either way).
pub fn bar(f: Option<&Find>) -> Element<'_, Message> {
    let Some(f) = f else { return Space::new().into() };
    let field = text_input("Find", &f.query)
        .id(FIND_ID)
        .on_input(|q| Message::Find(Msg::Query(q)))
        .on_submit(Message::Find(Msg::Submit))
        .size(12)
        .font(terminal::FONT)
        .padding(5)
        .width(220)
        .style(crate::sidebar::input_style);
    let none = !f.query.is_empty() && f.cur.is_none();
    let count = text(f.count()).size(11).font(UI_FONT).color(if none { p().err } else { p().muted }).wrapping(text::Wrapping::None);
    let key = |label: &'static str, m: Msg, tip: bool| {
        button(text(label).size(13).color(p().muted).shaping(text::Shaping::Advanced))
            .padding([1, 6])
            .on_press_maybe(tip.then_some(Message::Find(m)))
            .style(|_, status| iced::widget::button::Style {
                background: matches!(status, iced::widget::button::Status::Hovered).then_some(Background::Color(p().hover)),
                border: Border { radius: shape().control.into(), ..Border::default() },
                ..Default::default()
            })
    };
    let any = f.cur.is_some();
    let face = row![
        field,
        container(count).width(Length::Fixed(72.0)),
        key("↑", Msg::Step(-1), any),
        key("↓", Msg::Step(1), any),
        key("×", Msg::Close, true)
    ]
    .spacing(4)
    .align_y(Alignment::Center);
    let boxed = container(face).padding([5, 6]).style(|_| iced::widget::container::Style {
        background: Some(Background::Color(p().element)),
        border: Border { color: p().border_hi, width: 1.0, radius: shape().surface.into() },
        ..Default::default()
    });
    container(boxed).align_right(Length::Fill).padding(Padding { top: 8.0, right: 18.0, ..Padding::ZERO }).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_wrap_and_survive_a_vanished_match() {
        let keys = [10, 20, 30];
        assert_eq!(stepped(&keys, Some(20), 1), Some(2));
        assert_eq!(stepped(&keys, Some(30), 1), Some(0), "wraps");
        assert_eq!(stepped(&keys, Some(10), -1), Some(2));
        // The old match is gone: the next after its place, or the one before it.
        assert_eq!(stepped(&keys, Some(25), 1), Some(2));
        assert_eq!(stepped(&keys, Some(25), -1), Some(1));
        assert_eq!(stepped(&keys, None, -1), Some(2));
        assert_eq!(stepped::<i32>(&[], Some(1), 1), None);
    }

    #[test]
    fn starts_at_the_match_nearest_the_view() {
        let lines = [2, 40, 90, 300];
        assert_eq!(nearest(&lines, (80, 120)), Some(2), "in view");
        assert_eq!(nearest(&lines, (100, 140)), Some(2), "else the nearest above");
        assert_eq!(nearest(&lines, (0, 1)), Some(0), "else the first");
        assert_eq!(nearest(&[], (0, 9)), None);
    }
}
