//! Go to line (Ctrl+G in the Chat view, Ctrl+Shift+G in shell and Native terminals, where Ctrl+G
//! is the program's): a small bar at the tab's top, "Go to line [ n ] of N chat lines"; Enter
//! brings that line into view (in the middle, the chat's item flashing) and closes; Esc closes.

use iced::widget::{Space, container, row, text, text_input};
use iced::{Alignment, Background, Border, Element, Length, Padding, Task};

use crate::theme::{p, shape};
use crate::{App, Body, Message, UI_FONT, chat, terminal};

/// The bar's field.
pub const GOTO_ID: &str = "goto-input";

/// The open bar, over tab `tab`, with what's typed and whether the last Enter was out of range.
pub struct Goto {
    pub tab: u64,
    pub value: String,
    pub bad: bool,
}

#[derive(Debug, Clone)]
pub enum Msg {
    /// Ctrl+G (`false`: the Chat view only) or Ctrl+Shift+G (`true`: terminals too).
    Open(bool),
    Input(String),
    Submit,
    Close,
}

/// The lines tab `tab` has (a chat's rows, a terminal's scrollback and screen), and what to call
/// them.
fn lines(app: &App, tab: u64) -> Option<(usize, &'static str)> {
    let t = app.tabs.iter().find(|t| t.id == tab)?;
    Some(match &t.body {
        Body::Chat(s) => (s.doc.borrow().len(), "chat lines"),
        Body::Term(term) => {
            let (_, history, _) = term.scroll_state();
            (history + term.view().1, "lines")
        }
    })
}

/// `n` as typed: a line number from 1, within `max`.
fn parse(value: &str, max: usize) -> Option<usize> {
    value.trim().parse::<usize>().ok().filter(|&n| (1..=max).contains(&n))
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
            app.goto = Some(Goto { tab: id, value: String::new(), bad: false });
            iced::widget::operation::focus(GOTO_ID)
        }
        Msg::Input(v) => {
            if let Some(g) = app.goto.as_mut() {
                // Digits only.
                g.value = v.chars().filter(char::is_ascii_digit).take(9).collect();
                g.bad = false;
            }
            Task::none()
        }
        Msg::Submit => {
            let Some(g) = app.goto.as_ref() else { return Task::none() };
            let tab = g.tab;
            let Some((max, _)) = lines(app, tab) else { return close(app) };
            let Some(n) = parse(&g.value, max) else {
                if let Some(g) = app.goto.as_mut() {
                    g.bad = true;
                }
                return Task::none();
            };
            if let Some(t) = app.tabs.iter().find(|t| t.id == tab) {
                match &t.body {
                    Body::Chat(s) => s.go_to(n - 1),
                    Body::Term(term) => {
                        t.frac.set(0.0);
                        term.show_line(n as i64 - 1);
                    }
                }
            }
            close(app)
        }
        Msg::Close => close(app),
    }
}

/// Closes the bar and gives the keys back to the tab.
pub fn close(app: &mut App) -> Task<Message> {
    let Some(g) = app.goto.take() else { return Task::none() };
    let chat = app.tabs.iter().find(|t| t.id == g.tab).is_some_and(|t| matches!(t.body, Body::Chat(_)));
    iced::widget::operation::focus(if chat { chat::INPUT_ID } else { terminal::TERM_ID })
}

/// The bar over tab `tab`, when it's open there.
pub fn bar(app: &App, tab: u64) -> Element<'_, Message> {
    let Some(g) = app.goto.as_ref().filter(|g| g.tab == tab) else { return Space::new().into() };
    let (max, what) = lines(app, tab).unwrap_or((0, "lines"));
    let field = text_input("", &g.value)
        .id(GOTO_ID)
        .on_input(|v| Message::Goto(Msg::Input(v)))
        .on_submit(Message::Goto(Msg::Submit))
        .size(12)
        .font(terminal::FONT)
        .padding(5)
        .width(84)
        .style(crate::sidebar::input_style);
    let of = if g.bad { format!("1 to {max} only") } else { format!("of {max} {what}") };
    let face = row![
        text("Go to line").size(12).font(UI_FONT).color(p().strong),
        field,
        text(of).size(11).font(UI_FONT).color(if g.bad { p().err } else { p().dim }).wrapping(text::Wrapping::None),
        text("Enter").size(10.5).font(UI_FONT).color(p().faint),
    ]
    .spacing(8)
    .align_y(Alignment::Center);
    let boxed = container(face).padding([5, 10]).style(|_| iced::widget::container::Style {
        background: Some(Background::Color(p().element)),
        border: Border { color: p().border_hi, width: 1.0, radius: shape().surface.into() },
        ..Default::default()
    });
    container(boxed).center_x(Length::Fill).padding(Padding { top: 8.0, ..Padding::ZERO }).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_numbers_from_one() {
        assert_eq!(parse("12", 40), Some(12));
        assert_eq!(parse(" 1 ", 40), Some(1));
        assert_eq!((parse("0", 40), parse("41", 40), parse("", 40)), (None, None, None));
    }
}
