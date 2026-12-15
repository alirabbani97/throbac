//! Rewind in the Chat view: Esc Esc with an empty input, `/rewind` or the
//! palette's "Rewind…" lists your messages in the tab, newest first; pick one, then restore the
//! conversation (Claude restarts at the message before it), the code (`rewind_files`), or both.
//!
//! Pure parts here (the Esc decision, the rows, the dialog's texts) and the two views; main.rs
//! carries out the `Effect`s and keeps the restore running across the restart.

use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, Instant};

use iced::font::Weight;
use iced::keyboard::{Key, Modifiers, key::Named};
use iced::mouse::ScrollDelta;
use iced::widget::{Space, button, column, container, mouse_area, opaque, row, text};
use iced::{Alignment, Background, Border, Element, Font, Length, Padding};
use termcode_core::claude::Rewound;
use termcode_core::conversation::{Item, Parent};

use crate::theme::{p, shape};
use crate::{Message, UI_FONT, modal};

/// Focused while the rewind is open: no widget has it, so the chat input lets go of the keys
/// (↑ there would step through sent messages).
pub const FOCUS_ID: &str = "rewind";
/// The second Esc of Esc Esc comes within this.
pub const DOUBLE_ESC: Duration = Duration::from_millis(500);
/// Rows drawn at once; the rest scroll (wheel, ↑↓).
const ROWS: usize = 9;
const ROW_H: f32 = 44.0;
/// File names listed in the dialog; the rest are counted.
const FILES_SHOWN: usize = 6;

/// What one Esc in a chat tab does: the first that applies.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum EscDoes {
    /// Typing for a card: back to the card.
    StopWriting,
    /// A menu, the Guide or a drag: closes it.
    CloseLayer,
    /// The markdown panel asks about its edits: cancels that.
    CancelMdAsk,
    ClosePeek,
    /// Claude is working or waiting: stops it.
    Interrupt,
    Nothing,
}

pub fn esc_does(writing: bool, layer: bool, md_asking: bool, peek: bool, busy: bool) -> EscDoes {
    if writing {
        EscDoes::StopWriting
    } else if layer {
        EscDoes::CloseLayer
    } else if md_asking {
        EscDoes::CancelMdAsk
    } else if peek {
        EscDoes::ClosePeek
    } else if busy {
        EscDoes::Interrupt
    } else {
        EscDoes::Nothing
    }
}

/// Esc Esc: this Esc did nothing in tab `tab` with an empty input, and so did the one before it,
/// in the same tab, under `DOUBLE_ESC` ago, with Esc `released` in between (a held Esc repeats
/// without one). Returns (open the rewind, the press to remember).
pub fn esc_esc(
    prev: Option<(u64, Instant)>,
    tab: u64,
    now: Instant,
    does: EscDoes,
    empty: bool,
    released: bool,
) -> (bool, Option<(u64, Instant)>) {
    if does != EscDoes::Nothing || !empty {
        return (false, None);
    }
    match prev {
        Some((t, at)) if released && t == tab && now.saturating_duration_since(at) <= DOUBLE_ESC => (true, None),
        _ => (false, Some((tab, now))),
    }
}

/// "/rewind" typed in the chat.
pub fn typed(draft: &str) -> bool {
    draft.trim() == "/rewind"
}

/// One of your messages, as a row and a rewind point.
#[derive(Debug, Clone, PartialEq)]
pub struct Point {
    pub uuid: Option<String>,
    pub parent: Parent,
    /// The whole text: it goes back in the input.
    pub text: String,
    pub images: usize,
    /// Sent at (Unix seconds), when known.
    pub at: Option<i64>,
}

impl Point {
    /// The row's label: the first line with text, or the images it had.
    pub fn label(&self) -> String {
        let line = self.text.lines().map(str::trim).find(|l| !l.is_empty());
        match (line, self.images) {
            (Some(l), _) => l.to_owned(),
            (None, 1) => "(an image)".to_owned(),
            (None, n) => format!("({n} images)"),
        }
    }
}

/// Your messages in the chat, newest first. Messages without a uuid are listed (they can't be
/// rewound to).
pub fn points(items: &[Item], parents: &HashMap<String, Parent>, times: &HashMap<String, i64>) -> Vec<Point> {
    items
        .iter()
        .rev()
        .filter_map(|i| match i {
            Item::User { text, images, uuid } => Some(Point {
                parent: uuid.as_ref().and_then(|u| parents.get(u)).cloned().unwrap_or(Parent::Unknown),
                at: uuid.as_ref().and_then(|u| times.get(u)).copied(),
                uuid: uuid.clone(),
                text: text.clone(),
                images: *images,
            }),
            _ => None,
        })
        .collect()
}

/// "14:05" within a day, else "3d ago".
pub fn when(at: i64, now: i64) -> String {
    if now - at < 86_400 {
        let s = (at + termcode_chat::usage::local_offset(at)).rem_euclid(86_400);
        format!("{:02}:{:02}", s / 3600, s % 3600 / 60)
    } else {
        crate::ago((now - at).max(0) as u64)
    }
}

/// The dry run as one line: "2 files · +3 −1", or that nothing changed.
pub fn dry_summary(r: &Rewound) -> String {
    match r.files.len() {
        0 => "No file changes since this message".to_owned(),
        n => format!("{n} {} · +{} −{}", if n == 1 { "file" } else { "files" }, r.insertions, r.deletions),
    }
}

/// A changed file as the dialog lists it: relative to the tab's folder when inside it.
pub fn shown_path(path: &str, cwd: &Path) -> String {
    Path::new(path)
        .strip_prefix(cwd)
        .ok()
        .filter(|r| !r.as_os_str().is_empty())
        .map_or_else(|| path.to_owned(), |r| r.to_string_lossy().into_owned())
}

/// The code dry run: asked, or Claude's answer.
#[derive(Debug, Clone, PartialEq)]
pub enum Dry {
    Asking,
    Answer(Result<Rewound, String>),
}

/// Whether "Restore code" (and "… and code") can run, else why not. An empty dry run still can:
/// it only says "No file changes" (a turn that only created files listed none in a real check).
pub fn code_state(dry: &Dry) -> Result<(), String> {
    match dry {
        Dry::Asking => Err("Checking the files…".to_owned()),
        Dry::Answer(Err(e)) => Err(format!("Can't restore code: {e}")),
        Dry::Answer(Ok(r)) if !r.can_rewind => Err(format!(
            "Can't restore code: {}",
            r.error.as_deref().unwrap_or(
                "Claude Code has no file checkpoint for this message (sent before checkpoints were on, or while Claude was working)."
            )
        )),
        Dry::Answer(Ok(_)) => Ok(()),
    }
}

/// What restoring the conversation does for this message, or why it can't.
pub fn conversation_state(parent: &Parent) -> Result<&'static str, &'static str> {
    match parent {
        Parent::Message(_) => Ok(
            "Restoring the conversation restarts Claude in this tab at the message before this one, and puts this message back in the input.",
        ),
        Parent::First => Ok(
            "This is the conversation's first message: restoring the conversation starts a new session in this tab, with this message in the input.",
        ),
        Parent::Unknown => Err("throbac doesn't know which message came before this one, so the conversation can't be restored to it."),
    }
}

/// A real `rewind_files` answer as a toast's body, or why it failed.
pub fn code_done(answer: &Result<Rewound, String>) -> Result<String, String> {
    match answer {
        Err(e) => Err(e.clone()),
        Ok(r) if !r.can_rewind => Err(r.error.clone().unwrap_or_else(|| "Claude Code has no file checkpoint for this message.".to_owned())),
        Ok(r) if r.skipped > 0 => Ok(format!(
            "Files are back to their state before your message, but {} linked {} (symlinks, hard links) kept {} contents.",
            r.skipped,
            if r.skipped == 1 { "file" } else { "files" },
            if r.skipped == 1 { "its" } else { "their" }
        )),
        Ok(_) => Ok("Files Claude edited are back to their state before your message.".to_owned()),
    }
}

/// Bash isn't tracked (code.claude.com/docs/en/checkpointing, "Limitations").
pub const NOT_TRACKED: &str = "Restoring code overwrites files on disk with their state before this message. Only edits made with Claude's file tools are tracked: a file that only shell commands (Bash, PowerShell) changed isn't restored and stays as it is (use Git for those).";

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum What {
    Both,
    Conversation,
    Code,
}

#[derive(Debug, Clone)]
pub enum Msg {
    Up,
    Down,
    Enter,
    Esc,
    /// The wheel over the list, in rows (down is positive).
    Wheel(f32),
    Click(usize),
    /// The dialog's Cancel: back to the list.
    Back,
    /// × or a click outside: closes it all.
    Close,
    Restore(What),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    None,
    Close,
    /// Ask Claude for the dry run of this message (its uuid).
    DryRun(String),
    Restore(What, Point),
}

/// The rewind's keys, for the app's key handler while it's open (no widget has focus). Not Esc:
/// that comes as the app's Escape, so one press is handled once.
pub fn on_key(key: &Key, mods: Modifiers) -> Option<Msg> {
    if !mods.is_empty() {
        return None;
    }
    match key.as_ref() {
        Key::Named(Named::ArrowUp) => Some(Msg::Up),
        Key::Named(Named::ArrowDown) => Some(Msg::Down),
        Key::Named(Named::Enter) => Some(Msg::Enter),
        _ => None,
    }
}

/// The list, then the dialog for a picked row.
pub struct Rewind {
    /// The chat tab it rewinds.
    pub tab: u64,
    pub points: Vec<Point>,
    cursor: usize,
    top: usize,
    wheel: f32,
    /// The picked row and its dry run.
    pub dialog: Option<(usize, Dry)>,
}

impl Rewind {
    pub fn new(tab: u64, points: Vec<Point>) -> Rewind {
        Rewind { tab, points, cursor: 0, top: 0, wheel: 0.0, dialog: None }
    }

    pub fn update(&mut self, msg: Msg) -> Effect {
        if let Some((i, dry)) = &self.dialog {
            return match msg {
                Msg::Esc | Msg::Back => {
                    self.dialog = None;
                    Effect::None
                }
                Msg::Close => Effect::Close,
                Msg::Restore(what) => {
                    let point = &self.points[*i];
                    let code = matches!(what, What::Code | What::Both);
                    let conv = matches!(what, What::Conversation | What::Both);
                    // The buttons are greyed out then; a stray message mustn't run either.
                    if (code && code_state(dry).is_err()) || (conv && conversation_state(&point.parent).is_err()) {
                        return Effect::None;
                    }
                    Effect::Restore(what, point.clone())
                }
                _ => Effect::None,
            };
        }
        match msg {
            Msg::Up => self.step(-1),
            Msg::Down => self.step(1),
            Msg::Wheel(rows) => {
                self.wheel += rows;
                let whole = self.wheel.trunc();
                self.wheel -= whole;
                let max = self.points.len().saturating_sub(ROWS) as isize;
                self.top = (self.top as isize + whole as isize).clamp(0, max) as usize;
            }
            Msg::Enter => return self.pick(self.cursor),
            Msg::Click(i) => {
                self.cursor = i.min(self.points.len().saturating_sub(1));
                return self.pick(i);
            }
            Msg::Esc | Msg::Close => return Effect::Close,
            Msg::Back | Msg::Restore(_) => {}
        }
        Effect::None
    }

    fn step(&mut self, by: isize) {
        let n = self.points.len();
        self.cursor = (self.cursor as isize + by).clamp(0, n.saturating_sub(1) as isize) as usize;
        if self.cursor < self.top {
            self.top = self.cursor;
        } else if self.cursor >= self.top + ROWS {
            self.top = self.cursor + 1 - ROWS;
        }
    }

    /// Row `i` opens the dialog; one without a uuid can't be picked.
    fn pick(&mut self, i: usize) -> Effect {
        let Some(uuid) = self.points.get(i).and_then(|p| p.uuid.clone()) else { return Effect::None };
        self.dialog = Some((i, Dry::Asking));
        Effect::DryRun(uuid)
    }

    /// Claude's dry-run answer for message `uuid`, if the dialog still waits for it.
    pub fn dry_run(&mut self, uuid: &str, answer: Result<Rewound, String>) {
        if let Some((i, dry @ Dry::Asking)) = &mut self.dialog
            && self.points[*i].uuid.as_deref() == Some(uuid)
        {
            *dry = Dry::Answer(answer);
        }
    }

    /// The list (60 px from the top, as the palette) or the dialog. `busy`: Claude is working or
    /// waiting in the tab (restores wait for it); `cwd`: the tab's folder; `now`: Unix seconds.
    pub fn view<'a>(&'a self, busy: bool, cwd: &'a Path, now: i64) -> Element<'a, Message> {
        match &self.dialog {
            Some((i, dry)) => self.dialog_view(&self.points[*i], dry, busy, cwd),
            None => self.list_view(now),
        }
    }

    fn list_view(&self, now: i64) -> Element<'_, Message> {
        let semi = Font { weight: Weight::Semibold, ..UI_FONT };
        let msg = |m: Msg| Message::Rewind(m);
        let close = button(text("×").size(20)).padding([0, 6]).on_press(msg(Msg::Close)).style(|_, status| button::Style {
            background: None,
            text_color: if status == button::Status::Hovered { p().strong } else { p().dim },
            ..button::Style::default()
        });
        let head = row![
            text("Rewind").size(14).font(semi).color(p().strong),
            text("Pick a message to restore the conversation or the code to before it")
                .size(11.5)
                .color(p().dim)
                .wrapping(text::Wrapping::None),
            Space::new().width(Length::Fill),
            close
        ]
        .spacing(10)
        .align_y(Alignment::Center)
        .padding(Padding { left: 4.0, ..Padding::ZERO });
        let mut list = column![];
        for (k, pt) in self.points.iter().enumerate().skip(self.top).take(ROWS) {
            let on = k == self.cursor;
            let ok = pt.uuid.is_some();
            let (fg, dim) = match (on, ok) {
                (true, true) => (p().on_picked, p().on_picked_dim),
                (true, false) => (p().on_picked_off, p().on_picked_off_dim),
                (false, true) => (p().strong, p().dim),
                (false, false) => (p().faint, p().faint),
            };
            let meta = match (ok, pt.at) {
                (false, _) => "no rewind point".to_owned(),
                (true, Some(at)) => when(at, now),
                (true, None) => String::new(),
            };
            let line = row![
                container(text(crate::sidebar::ellipsize_end(&pt.label(), 90)).size(13).color(fg).wrapping(text::Wrapping::None))
                    .width(Length::Fill)
                    .clip(true),
                text(meta).size(11).font(semi).color(dim).wrapping(text::Wrapping::None),
            ]
            .spacing(12)
            .align_y(Alignment::Center);
            let face = container(line).padding([5, 12]).height(ROW_H).width(Length::Fill).align_y(Alignment::Center);
            list = list.push(button(face).padding(0).width(Length::Fill).on_press_maybe(ok.then_some(msg(Msg::Click(k)))).style(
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
        let n = self.points.len();
        let list = mouse_area(list).on_scroll(|d| {
            Message::Rewind(Msg::Wheel(match d {
                ScrollDelta::Lines { y, .. } => -y * 3.0,
                ScrollDelta::Pixels { y, .. } => -y / ROW_H,
            }))
        });
        let count = if n > ROWS {
            format!("{}–{} of {n}", self.top + 1, (self.top + ROWS).min(n))
        } else {
            format!("{n} {}", if n == 1 { "message" } else { "messages" })
        };
        let foot = row![
            text("↑↓ move · Enter picks · Esc closes").size(11).color(p().dim),
            Space::new().width(Length::Fill),
            text(count).size(11).color(p().dim)
        ]
        .padding([0, 4]);
        let panel = container(column![head, container(list).height(ROW_H * n.clamp(1, ROWS) as f32), foot].spacing(8))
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
        opaque(mouse_area(scrim).on_press(msg(Msg::Close)))
    }

    fn dialog_view<'a>(&'a self, pt: &'a Point, dry: &'a Dry, busy: bool, cwd: &'a Path) -> Element<'a, Message> {
        let label = |s: &'a str| text(s).size(10).font(Font { weight: Weight::Bold, ..UI_FONT }).color(p().dim);
        let note = |s: String| text(s).size(12.5).line_height(1.5).color(p().muted);
        // The message, its first lines.
        let shown: String = pt.text.lines().take(4).collect::<Vec<_>>().join("\n");
        let more = pt.text.lines().count() > 4;
        let quote = container(
            text(if more {
                format!("{shown}\n…")
            } else if shown.is_empty() {
                pt.label()
            } else {
                shown
            })
            .size(13)
            .color(p().strong)
            .shaping(text::Shaping::Advanced),
        )
        .padding([8, 12])
        .width(Length::Fill)
        .style(|_| container::Style {
            background: Some(Background::Color(p().element)),
            border: Border { radius: shape().control.into(), ..Border::default() },
            ..Default::default()
        });
        let mut code = column![label("CODE")].spacing(6);
        match (dry, code_state(dry)) {
            (Dry::Answer(Ok(r)), Ok(())) if r.files.is_empty() => code = code.push(note(dry_summary(r))),
            (Dry::Answer(Ok(r)), Ok(())) => {
                let counts = row![
                    text(format!("{} {}", r.files.len(), if r.files.len() == 1 { "file" } else { "files" })).size(13).color(p().strong),
                    text("·").size(13).color(p().dim),
                    text(format!("+{}", r.insertions)).size(13).font(crate::FONT).color(p().ok),
                    text(format!("−{}", r.deletions)).size(13).font(crate::FONT).color(p().err),
                ]
                .spacing(6);
                code = code.push(counts);
                for f in r.files.iter().take(FILES_SHOWN) {
                    code = code.push(
                        text(crate::sidebar::ellipsize_start(&shown_path(f, cwd), 70))
                            .size(12)
                            .font(crate::FONT)
                            .color(p().muted)
                            .wrapping(text::Wrapping::None),
                    );
                }
                if r.files.len() > FILES_SHOWN {
                    code = code.push(text(format!("and {} more", r.files.len() - FILES_SHOWN)).size(12).color(p().dim));
                }
            }
            (_, Err(why)) => code = code.push(note(why)),
            (_, Ok(())) => {}
        }
        code = code.push(text(NOT_TRACKED).size(11.5).line_height(1.5).color(p().dim));
        let conversation = column![label("CONVERSATION"), note(conversation_state(&pt.parent).unwrap_or_else(|e| e).to_owned())].spacing(6);
        let mut body = column![quote, code, conversation].spacing(16);
        if busy {
            body = body.push(
                text("Claude is working in this tab. Wait for it to finish (or press Esc in the input to stop it), then rewind.")
                    .size(12.5)
                    .color(p().warn),
            );
        }
        let code_ok = !busy && code_state(dry).is_ok();
        let conv_ok = !busy && conversation_state(&pt.parent).is_ok();
        let go = |w: What, on: bool| on.then_some(Message::Rewind(Msg::Restore(w)));
        let buttons = vec![
            modal::action("Cancel", Message::Rewind(Msg::Back), modal::Kind::Plain),
            modal::action_maybe("Restore code", go(What::Code, code_ok), modal::Kind::Danger),
            modal::action_maybe("Restore conversation", go(What::Conversation, conv_ok), modal::Kind::Plain),
            modal::action_maybe("Restore conversation and code", go(What::Both, code_ok && conv_ok), modal::Kind::Danger),
        ];
        modal::sized_on(640.0, "Rewind to this message?".to_owned(), body.into(), buttons, Message::Rewind(Msg::Close))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One Esc does the first thing that applies, in ChatEscape's order.
    #[test]
    fn esc_does_the_first_that_applies() {
        use EscDoes::*;
        assert_eq!(esc_does(true, true, true, true, true), StopWriting);
        assert_eq!(esc_does(false, true, true, true, true), CloseLayer);
        assert_eq!(esc_does(false, false, true, true, true), CancelMdAsk);
        assert_eq!(esc_does(false, false, false, true, true), ClosePeek);
        assert_eq!(esc_does(false, false, false, false, true), Interrupt);
        assert_eq!(esc_does(false, false, false, false, false), Nothing);
    }

    /// Esc Esc opens the rewind only when both presses did nothing, in one tab, with an empty
    /// input, the second within 500 ms.
    #[test]
    fn esc_esc_needs_two_idle_presses() {
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        let (open, prev) = esc_esc(None, 1, t0, EscDoes::Nothing, true, true);
        assert_eq!((open, prev), (false, Some((1, t0))));
        assert_eq!(esc_esc(prev, 1, ms(400), EscDoes::Nothing, true, true), (true, None));
        assert_eq!(esc_esc(prev, 1, ms(400), EscDoes::Nothing, true, false), (false, Some((1, ms(400)))), "held: key repeat, no release");
        assert_eq!(esc_esc(prev, 1, ms(700), EscDoes::Nothing, true, true), (false, Some((1, ms(700)))), "too slow: a new first press");
        assert_eq!(esc_esc(prev, 2, ms(100), EscDoes::Nothing, true, true), (false, Some((2, ms(100)))), "another tab");
        assert_eq!(esc_esc(prev, 1, ms(100), EscDoes::Nothing, false, true), (false, None), "text in the input");
        assert_eq!(esc_esc(prev, 1, ms(100), EscDoes::Interrupt, true, true), (false, None), "the second did something");
        // The first stopped Claude: the next one is only a first press.
        let (_, prev) = esc_esc(None, 1, t0, EscDoes::Interrupt, true, true);
        assert_eq!(esc_esc(prev, 1, ms(100), EscDoes::Nothing, true, true), (false, Some((1, ms(100)))));
        assert!(typed(" /rewind ") && !typed("/rewind now") && !typed("/rewinds"));
    }

    #[test]
    fn rows_newest_first_with_their_facts() {
        let items = vec![
            Item::User { text: "first\nmore".into(), images: 0, uuid: Some("u1".into()) },
            Item::Assistant { text: "a".into(), done: true },
            Item::User { text: String::new(), images: 2, uuid: None },
            Item::User { text: "\n  third  ".into(), images: 0, uuid: Some("u3".into()) },
        ];
        let parents = HashMap::from([("u1".to_owned(), Parent::First), ("u3".to_owned(), Parent::Message("a1".into()))]);
        let times = HashMap::from([("u1".to_owned(), 1000)]);
        let pts = points(&items, &parents, &times);
        let got: Vec<(String, Option<&str>, &Parent, Option<i64>)> =
            pts.iter().map(|p| (p.label(), p.uuid.as_deref(), &p.parent, p.at)).collect();
        assert_eq!(
            got,
            [
                ("third".to_owned(), Some("u3"), &Parent::Message("a1".into()), None),
                ("(2 images)".to_owned(), None, &Parent::Unknown, None),
                ("first".to_owned(), Some("u1"), &Parent::First, Some(1000)),
            ]
        );
        assert_eq!(when(1000, 1000 + 3 * 86_400), "3d ago");
        assert_eq!(when(1000, 1060).len(), 5, "a clock time within a day");
    }

    /// The dialog's code line: the counts, nothing changed, or why the code can't be restored.
    #[test]
    fn dry_run_texts() {
        let r = |files: &[&str], can: bool| Rewound {
            can_rewind: can,
            files: files.iter().map(|f| f.to_string()).collect(),
            insertions: 3,
            deletions: 1,
            ..Rewound::default()
        };
        assert_eq!(dry_summary(&r(&["/w/a.rs", "/w/b.rs"], true)), "2 files · +3 −1");
        assert_eq!(dry_summary(&r(&["/w/a.rs"], true)), "1 file · +3 −1");
        assert_eq!(dry_summary(&r(&[], true)), "No file changes since this message");
        assert_eq!(code_state(&Dry::Answer(Ok(r(&["/w/a.rs"], true)))), Ok(()));
        assert_eq!(code_state(&Dry::Answer(Ok(r(&[], true)))), Ok(()), "nothing listed: said, not greyed out");
        let none = Rewound { error: Some("No file checkpoint found for this message.".into()), ..Rewound::default() };
        assert_eq!(code_state(&Dry::Answer(Ok(none))), Err("Can't restore code: No file checkpoint found for this message.".into()));
        assert!(code_state(&Dry::Answer(Ok(r(&["/w/a.rs"], false)))).unwrap_err().contains("no file checkpoint"));
        assert_eq!(code_state(&Dry::Answer(Err("boom".into()))), Err("Can't restore code: boom".into()));
        assert!(code_state(&Dry::Asking).is_err());
        assert_eq!(shown_path("/w/src/a.rs", Path::new("/w")), "src/a.rs");
        assert_eq!(shown_path("/elsewhere/a.rs", Path::new("/w")), "/elsewhere/a.rs");
        assert_eq!(shown_path("/w", Path::new("/w")), "/w");
        assert!(conversation_state(&Parent::Unknown).is_err() && conversation_state(&Parent::First).unwrap().contains("new session"));
        assert!(NOT_TRACKED.contains("Bash"));
    }

    #[test]
    fn code_restore_results() {
        assert_eq!(
            code_done(&Ok(Rewound { can_rewind: true, ..Rewound::default() })),
            Ok("Files Claude edited are back to their state before your message.".into())
        );
        assert!(code_done(&Ok(Rewound { can_rewind: true, skipped: 2, ..Rewound::default() })).unwrap().contains("2 linked files"));
        assert_eq!(
            code_done(&Ok(Rewound { error: Some("No file checkpoint found for this message.".into()), ..Rewound::default() })),
            Err("No file checkpoint found for this message.".into())
        );
        assert_eq!(code_done(&Err("refused".into())), Err("refused".into()));
    }

    /// ↑↓ Enter Esc and clicks; a row without a uuid can't be picked; the dialog's Esc goes back
    /// to the list; a greyed-out option never runs.
    #[test]
    fn list_and_dialog_keys() {
        let pt = |u: Option<&str>, parent: Parent| Point { uuid: u.map(str::to_owned), parent, text: "x".into(), images: 0, at: None };
        let mut r =
            Rewind::new(7, vec![pt(Some("u3"), Parent::Message("a2".into())), pt(None, Parent::Unknown), pt(Some("u1"), Parent::First)]);
        assert!(matches!(on_key(&Key::Named(Named::Enter), Modifiers::empty()), Some(Msg::Enter)));
        assert!(on_key(&Key::Named(Named::Escape), Modifiers::empty()).is_none(), "Esc comes as the app's Escape");
        assert!(on_key(&Key::Named(Named::ArrowUp), Modifiers::SHIFT).is_none());
        r.update(Msg::Down);
        assert_eq!(r.update(Msg::Enter), Effect::None, "no rewind point");
        assert_eq!(r.update(Msg::Click(2)), Effect::DryRun("u1".into()));
        assert_eq!(r.update(Msg::Restore(What::Code)), Effect::None, "the dry run hasn't answered");
        r.dry_run("u1", Ok(Rewound { can_rewind: true, files: vec!["/w/a".into()], ..Rewound::default() }));
        assert!(matches!(r.update(Msg::Restore(What::Both)), Effect::Restore(What::Both, p) if p.uuid.as_deref() == Some("u1")));
        assert_eq!(r.update(Msg::Esc), Effect::None);
        assert!(r.dialog.is_none(), "back to the list");
        r.update(Msg::Up);
        r.update(Msg::Up);
        assert_eq!(r.update(Msg::Enter), Effect::DryRun("u3".into()));
        r.dry_run("u3", Ok(Rewound { error: Some("No file checkpoint found for this message.".into()), ..Rewound::default() }));
        assert_eq!(r.update(Msg::Restore(What::Code)), Effect::None, "no checkpoint");
        assert_eq!(r.update(Msg::Restore(What::Both)), Effect::None);
        assert!(matches!(r.update(Msg::Restore(What::Conversation)), Effect::Restore(What::Conversation, _)));
        assert_eq!(r.update(Msg::Close), Effect::Close);
        let _ = r.view(false, Path::new("/w"), 0);
        r.dialog = None;
        let _ = r.view(true, Path::new("/w"), 0);
    }
}
