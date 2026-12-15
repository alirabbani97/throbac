//! Cards in the chat dock for a request Claude is waiting on: permission
//! (any tool), AskUserQuestion and ExitPlanMode. Nothing here ever allows on its own: every allow
//! comes from a key or a click, and plain keys are ignored for 500 ms after a card appears.
//! "Deny and explain" and "Keep planning" hand the input box over to the card (`Card::writing`):
//! Enter there sends the typed text, Esc comes back to the card. A question's "Other" is typed in
//! a field inside the card (`OTHER_ID`), so the chat's input and its draft stay as they are.

use std::time::{Duration, Instant};

use iced::font::Weight;
use iced::widget::{Space, button, column, container, row, scrollable, text};
use iced::{Background, Border, Color, Element, Font, Length, Padding};
use serde_json::{Map, Value, json};

use crate::terminal::FONT;
use crate::theme::{p, shape};
use crate::{Message, UI_FONT};

/// Plain keys are swallowed this long after a card appears or its tab is shown again.
pub const GUARD: Duration = Duration::from_millis(500);
/// Focusing this (no widget has it) takes focus away from the input box.
pub const FOCUS_ID: &str = "chat-card";
/// The card's own field for a question's "Other" answer.
pub const OTHER_ID: &str = "card-other";

const SKIPPED: &str = "The user skipped the question. Decide yourself.";

#[derive(Debug)]
pub enum Kind {
    Permission { title: String, note: String, always: Option<(String, Value)> },
    Question(Vec<Question>),
    Plan,
}

/// What the input box is typing for the card.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Write {
    /// The message that goes with a deny.
    Deny,
    /// A free-text answer to the question shown, in the card's own field.
    Other,
    /// Feedback on the plan.
    Plan,
}

impl Write {
    pub fn placeholder(self) -> &'static str {
        match self {
            Write::Deny => "Tell Claude what to do instead…",
            Write::Other => "Type your answer…",
            Write::Plan => "Tell Claude what to change in the plan…",
        }
    }
}

#[derive(Debug)]
pub struct Question {
    pub text: String,
    pub header: String,
    pub options: Vec<(String, String)>,
    pub multi: bool,
}

#[derive(Debug)]
pub struct Card {
    pub request_id: String,
    pub tool: String,
    pub input: Value,
    pub kind: Kind,
    /// Selected button (permission, plan) or option row (question).
    pub cursor: usize,
    /// Question shown, and the picked option indexes per question.
    pub question: usize,
    pub picks: Vec<Vec<usize>>,
    /// Typed "Other" answers per question.
    others: Vec<Option<String>>,
    pub writing: Option<Write>,
    /// What the card's "Other" field holds.
    pub draft: String,
    pub since: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Key {
    /// 1-based, as typed.
    Pick(usize),
    Up,
    Down,
    Left,
    Right,
    Enter,
    Esc,
    /// The Next / Submit button: on to the next question (Enter, except that on a "pick any"
    /// question Enter ticks the option under the cursor first).
    Submit,
}

/// What to send Claude.
#[derive(Debug, PartialEq)]
pub enum Answer {
    Allow(Value),
    /// Allow and add these permission rules.
    Always(Value, Value),
    /// Allow (plan approved), then switch the tab to this mode.
    AllowMode(Value, &'static str),
    /// Deny, with the user's message ("" for none).
    Deny(String),
    /// Not an answer yet: the input box now types for the card (`Card::writing`).
    Write,
}

/// A card for a pending request; None when its input can't be read (it then gets denied).
pub fn build(request_id: &str, tool_name: &str, input: &Value, request: Option<&Value>) -> Option<Card> {
    let kind = match tool_name {
        "AskUserQuestion" => Kind::Question(questions(input)?),
        "ExitPlanMode" => input.get("plan")?.as_str().map(|_| Kind::Plan)?,
        _ => permission(tool_name, input, request),
    };
    let n = if let Kind::Question(q) = &kind { q.len() } else { 0 };
    Some(Card {
        request_id: request_id.to_owned(),
        tool: tool_name.to_owned(),
        input: input.clone(),
        kind,
        cursor: 0,
        question: 0,
        picks: vec![Vec::new(); n],
        others: vec![None; n],
        writing: None,
        draft: String::new(),
        since: Instant::now(),
    })
}

fn questions(input: &Value) -> Option<Vec<Question>> {
    let list = input.get("questions")?.as_array()?;
    let out: Option<Vec<Question>> = list
        .iter()
        .map(|q| {
            let options = q.get("options")?.as_array()?;
            Some(Question {
                text: q.get("question")?.as_str()?.to_owned(),
                header: q.get("header").and_then(Value::as_str).unwrap_or("").to_owned(),
                options: options
                    .iter()
                    .map(|o| {
                        Some((o.get("label")?.as_str()?.to_owned(), o.get("description").and_then(Value::as_str).unwrap_or("").to_owned()))
                    })
                    .collect::<Option<_>>()?,
                multi: q.get("multiSelect").and_then(Value::as_bool).unwrap_or(false),
            })
        })
        .collect();
    out.filter(|q| !q.is_empty() && q.iter().all(|q| !q.options.is_empty()))
}

fn permission(tool: &str, input: &Value, request: Option<&Value>) -> Kind {
    let s = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).map(str::to_owned);
    let title = match tool {
        "Bash" | "PowerShell" => "Claude wants to run a command".to_owned(),
        "Read" | "Glob" | "Grep" => "Claude wants to read files".to_owned(),
        "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => "Claude wants to edit a file".to_owned(),
        "WebFetch" => "Claude wants to fetch a page".to_owned(),
        "WebSearch" => "Claude wants to search the web".to_owned(),
        t => format!("Claude wants to use {t}"),
    };
    let note = s(input, "description").or_else(|| request.and_then(|r| s(r, "decision_reason"))).unwrap_or_default();
    let always = request.and_then(|r| r.get("permission_suggestions")).filter(|v| v.as_array().is_some_and(|a| !a.is_empty())).map(|sug| {
        let rule = sug.pointer("/0/rules/0");
        let label = match rule.and_then(|r| Some((r.get("toolName")?.as_str()?, r.get("ruleContent").and_then(Value::as_str)))) {
            Some((t, Some(c))) => format!("Always allow {t}({c})"),
            Some((t, None)) => format!("Always allow {t}"),
            None => "Always allow".to_owned(),
        };
        // The full rule is the command above; a long one would squeeze the other buttons.
        let label = if label.chars().count() > 44 { label.chars().take(43).chain(['…']).collect() } else { label };
        (label, sug.clone())
    });
    Kind::Permission { title, note, always }
}

impl Card {
    /// The card's title, also the alert's text.
    pub fn title(&self) -> String {
        match &self.kind {
            Kind::Permission { title, .. } => title.clone(),
            Kind::Question(qs) if qs.len() == 1 => "Claude has a question".to_owned(),
            Kind::Question(qs) => format!("Claude has {} questions", qs.len()),
            Kind::Plan => "Claude's plan is ready".to_owned(),
        }
    }

    /// Plain keys don't count yet.
    pub fn guarded(&self) -> bool {
        self.since.elapsed() < GUARD
    }

    fn buttons(&self) -> usize {
        match &self.kind {
            Kind::Permission { always, .. } => 2 + always.is_some() as usize,
            // The options, then "Other".
            Kind::Question(q) => q[self.question].options.len() + 1,
            Kind::Plan => 3,
        }
    }

    fn answered(&self, q: usize) -> bool {
        !self.picks[q].is_empty() || self.others[q].is_some()
    }

    /// Esc in the input box while writing: back to the card. The guard restarts, so the same Esc
    /// can't also answer it.
    pub fn stop_writing(&mut self) {
        self.writing = None;
        self.since = Instant::now();
    }

    /// Enter in the input box while writing, with what was typed. Some = answered; None with
    /// `writing` cleared = on to the next question.
    pub fn reply(&mut self, text: String) -> Option<Answer> {
        match self.writing? {
            Write::Deny | Write::Plan => Some(Answer::Deny(text)),
            Write::Other if text.trim().is_empty() => None,
            Write::Other => {
                let Kind::Question(qs) = &self.kind else { return None };
                if !qs[self.question].multi {
                    self.picks[self.question].clear();
                }
                self.others[self.question] = Some(text);
                self.draft.clear();
                self.stop_writing();
                self.next()
            }
        }
    }

    /// The first unanswered question from the one shown, or all the answers.
    fn next(&mut self) -> Option<Answer> {
        let n = self.picks.len();
        match (0..n).map(|i| (self.question + i) % n).find(|&i| !self.answered(i)) {
            Some(q) => {
                self.question = q;
                self.cursor = 0;
                None
            }
            None => Some(Answer::Allow(self.answers())),
        }
    }

    /// A key (or a click, sent as the same key). Some = answered (or `Answer::Write`).
    pub fn key(&mut self, key: Key) -> Option<Answer> {
        // Only a question card has a Next button; elsewhere it is Enter.
        let key = if key == Key::Submit && !matches!(self.kind, Kind::Question(_)) { Key::Enter } else { key };
        let n = self.buttons();
        match key {
            Key::Up | Key::Left if !matches!(self.kind, Kind::Question(_)) || key == Key::Up => {
                self.cursor = (self.cursor + n - 1) % n;
                return None;
            }
            Key::Down | Key::Right if !matches!(self.kind, Kind::Question(_)) || key == Key::Down => {
                self.cursor = (self.cursor + 1) % n;
                return None;
            }
            _ => {}
        }
        match &mut self.kind {
            Kind::Permission { always, .. } => {
                // Buttons in order: Allow once, [Always …], Deny and explain.
                let deny = n;
                let pick = match key {
                    Key::Pick(k) => k,
                    Key::Enter => self.cursor + 1,
                    Key::Esc => return Some(Answer::Deny(String::new())),
                    _ => return None,
                };
                match (pick, always.as_ref()) {
                    (1, _) => Some(Answer::Allow(self.input.clone())),
                    (2, Some((_, rules))) => Some(Answer::Always(self.input.clone(), rules.clone())),
                    (k, _) if k == deny => {
                        self.cursor = deny - 1;
                        self.writing = Some(Write::Deny);
                        Some(Answer::Write)
                    }
                    _ => None,
                }
            }
            Kind::Plan => match key {
                Key::Pick(1) => Some(Answer::AllowMode(self.input.clone(), "default")),
                Key::Pick(2) => Some(Answer::AllowMode(self.input.clone(), "acceptEdits")),
                Key::Pick(3) => {
                    self.cursor = 2;
                    self.writing = Some(Write::Plan);
                    Some(Answer::Write)
                }
                Key::Esc => Some(Answer::Deny(String::new())),
                Key::Enter => self.key(Key::Pick(self.cursor + 1)),
                _ => None,
            },
            Kind::Question(_) if key == Key::Submit && self.writing == Some(Write::Other) => {
                let text = std::mem::take(&mut self.draft);
                self.reply(text)
            }
            Kind::Question(qs) => {
                let q = &qs[self.question];
                let other = q.options.len() + 1;
                match key {
                    Key::Esc => return Some(Answer::Deny(SKIPPED.to_owned())),
                    Key::Pick(k) if k == other => {
                        self.cursor = k - 1;
                        // One answer only: "Other" replaces the option ticked before.
                        if !q.multi {
                            self.picks[self.question].clear();
                        }
                        if self.writing != Some(Write::Other) {
                            self.draft = self.others[self.question].clone().unwrap_or_default();
                        }
                        self.writing = Some(Write::Other);
                        return Some(Answer::Write);
                    }
                    Key::Left | Key::Right => {
                        let n = qs.len();
                        self.question = (self.question + if key == Key::Left { n - 1 } else { 1 }) % n;
                        self.draft.clear();
                        self.writing = None;
                    }
                    Key::Pick(k) if (1..=q.options.len()).contains(&k) => {
                        let picks = &mut self.picks[self.question];
                        if q.multi {
                            match picks.iter().position(|&p| p == k - 1) {
                                Some(i) => drop(picks.remove(i)),
                                None => picks.push(k - 1),
                            }
                        } else {
                            *picks = vec![k - 1];
                            // ...and an option replaces a typed answer.
                            self.others[self.question] = None;
                            if self.writing == Some(Write::Other) {
                                self.draft.clear();
                                self.writing = None;
                            }
                        }
                        self.cursor = k - 1;
                    }
                    // "Pick any": Enter on an option not yet ticked ticks it and stays,
                    // as a click does; Enter again moves on.
                    Key::Enter if q.multi && self.cursor < q.options.len() && !self.picks[self.question].contains(&self.cursor) => {
                        self.picks[self.question].push(self.cursor);
                    }
                    Key::Enter | Key::Submit if !self.answered(self.question) && self.cursor + 1 == other => {
                        return self.key(Key::Pick(other));
                    }
                    Key::Enter | Key::Submit => {
                        if !self.answered(self.question) {
                            self.picks[self.question] = vec![self.cursor];
                        }
                        return self.next();
                    }
                    _ => {}
                }
                if self.cursor >= self.buttons() {
                    self.cursor = 0;
                }
                None
            }
        }
    }

    /// AskUserQuestion's input plus `answers`: question text → the picked label(s) and any typed
    /// answer, joined by ", ".
    fn answers(&self) -> Value {
        let Kind::Question(qs) = &self.kind else { return self.input.clone() };
        let answers: Map<String, Value> = qs
            .iter()
            .zip(self.picks.iter().zip(&self.others))
            .map(|(q, (p, other))| {
                let labels: Vec<&str> = p.iter().map(|&i| q.options[i].0.as_str()).chain(other.as_deref()).collect();
                (q.text.clone(), json!(labels.join(", ")))
            })
            .collect();
        let mut input = self.input.clone();
        if let Some(o) = input.as_object_mut() {
            o.insert("answers".into(), Value::Object(answers));
        }
        input
    }

    pub fn view(&self, id: u64, scale: f32) -> Element<'_, Message> {
        let bold = Font { weight: Weight::Bold, ..UI_FONT };
        let pick = move |k: usize| Message::CardClick(id, Key::Pick(k));
        // While the input box types for the card, say so under the buttons.
        let writing = self.writing.map(|w| {
            text(if w == Write::Other {
                "Enter keeps this answer · Esc goes back to the options"
            } else {
                "Type below · Enter sends · Esc goes back to the card"
            })
            .size(11)
            .color(p().dim)
        });
        let preview =
            || code_box(crate::chat::preview(&self.tool, &self.input, scale), if matches!(self.kind, Kind::Plan) { 300.0 } else { 240.0 });
        let content: Element<'_, Message> = match &self.kind {
            Kind::Permission { title, note, always } => {
                let mut labels = vec![("Allow once".to_owned(), 1)];
                if let Some((l, _)) = always {
                    labels.push((l.clone(), 2));
                }
                labels.push(("Deny and explain".to_owned(), labels.len() + 1));
                let buttons =
                    row(labels.into_iter().enumerate().map(|(i, (l, k))| choice(l, &k.to_string(), i == self.cursor, pick(k)))).spacing(6);
                let mut col = column![text(title.as_str()).size(15).font(bold).color(p().strong), preview()].spacing(6);
                if !note.is_empty() {
                    col = col.push(text(note.as_str()).size(12).color(p().muted));
                }
                col.push(Space::new().height(4)).push(buttons).push(writing).into()
            }
            Kind::Plan => {
                let labels = ["Approve", "Approve + accept edits", "Keep planning"];
                let buttons =
                    row(labels.iter().enumerate().map(|(i, l)| choice(l.to_string(), &(i + 1).to_string(), i == self.cursor, pick(i + 1))))
                        .spacing(6);
                let hint = ["Mode back to MANUAL.", "Mode ACCEPT EDITS.", "Stays in PLAN."][self.cursor.min(2)];
                column![
                    text(self.title()).size(15).font(bold).color(p().strong),
                    preview(),
                    Space::new().height(4),
                    buttons,
                    writing.unwrap_or_else(|| text(hint).size(11).color(p().dim))
                ]
                .spacing(6)
                .into()
            }
            Kind::Question(qs) => {
                let title = self.title();
                let chips = row(qs.iter().enumerate().map(|(i, q)| {
                    let done = self.answered(i);
                    let on = i == self.question;
                    let label = format!("{}{}", if done { "✔ " } else { "" }, q.header.to_uppercase());
                    let (bg, fg) = if on {
                        (p().fill, p().on_fill)
                    } else if done {
                        (p().ok, p().on_ok)
                    } else {
                        (p().element, p().muted)
                    };
                    container(text(label).size(10).font(bold).color(fg))
                        .padding([1, 6])
                        .style(move |_| container::Style {
                            background: Some(Background::Color(bg)),
                            border: Border { color: p().border_hi, width: 1.0, radius: shape().control.into() },
                            ..Default::default()
                        })
                        .into()
                }))
                .spacing(6);
                let q = &qs[self.question];
                let mut head =
                    row![text(q.text.as_str()).size(13.5).font(Font { weight: Weight::Semibold, ..UI_FONT }).color(p().strong)].spacing(6);
                if q.multi {
                    head = head.push(text("(pick any: Enter or a click ticks, Next goes on)").size(13.5).color(p().dim));
                }
                let other = self.others[self.question].as_deref();
                let other_desc = other.map_or("type your own answer".to_owned(), |t| format!("“{t}”"));
                let options = q.options.iter().cloned().chain([("Other…".to_owned(), other_desc)]);
                let rows = column(options.enumerate().map(|(i, (label, desc))| {
                    // "Other…" shows as picked while its answer is being typed.
                    let on = if i == q.options.len() {
                        other.is_some() || self.writing == Some(Write::Other)
                    } else {
                        self.picks[self.question].contains(&i)
                    };
                    let mark = match (q.multi, on) {
                        (false, false) => "( )",
                        (false, true) => "(•)",
                        (true, false) => "[ ]",
                        (true, true) => "[x]",
                    };
                    let cur = i == self.cursor;
                    let line = row![
                        text((i + 1).to_string()).font(FONT).size(12.5).color(p().dim),
                        text(mark).font(FONT).size(12.5).color(if on { p().strong } else { p().dim }),
                        text(label).font(Font { weight: Weight::Bold, ..FONT }).size(12.5).color(p().strong),
                        text(desc).font(FONT).size(12.5).color(p().muted),
                    ]
                    .spacing(10);
                    button(line)
                        .padding([4, 8])
                        .width(Length::Fill)
                        .on_press(pick(i + 1))
                        .style(move |_, _| button::Style {
                            background: cur.then_some(Background::Color(p().raised)),
                            border: Border {
                                color: if cur { p().mark } else { Color::TRANSPARENT },
                                width: 0.0,
                                radius: shape().row.into(),
                            },
                            ..button::Style::default()
                        })
                        .into()
                }));
                let field = (self.writing == Some(Write::Other)).then(|| {
                    iced::widget::text_input(Write::Other.placeholder(), &self.draft)
                        .id(OTHER_ID)
                        .on_input(move |t| Message::CardDraft(id, t))
                        .on_submit(Message::CardClick(id, Key::Submit))
                        .size(12.5)
                        .font(FONT)
                        .padding(6)
                        .style(crate::sidebar::input_style)
                });
                let last = (0..qs.len()).filter(|&i| i != self.question).all(|i| self.answered(i));
                let buttons = row![
                    choice((if last { "Submit" } else { "Next" }).to_owned(), "Enter", true, Message::CardClick(id, Key::Submit)),
                    choice("Skip, let Claude decide".to_owned(), "Esc", false, Message::CardClick(id, Key::Esc)),
                ]
                .spacing(6);
                column![
                    text(title).size(15).font(bold).color(p().strong),
                    chips,
                    head,
                    rows,
                    field,
                    Space::new().height(4),
                    buttons,
                    writing
                ]
                .spacing(8)
                .into()
            }
        };
        let edge = container(Space::new()).width(2).height(Length::Fill).style(|_| fill(p().lavender));
        // Kept clear of the rounded corners (none in throbac).
        let r = shape().surface;
        let edge = container(edge).height(Length::Fill).padding(Padding { top: r, bottom: r, ..Padding::ZERO });
        let body = container(content).padding(Padding { top: 12.0, right: 14.0, bottom: 12.0, left: 14.0 }).width(Length::Fill);
        container(row![edge, body].height(Length::Shrink))
            .width(Length::Fill)
            .style(|_| container::Style {
                background: Some(Background::Color(p().element)),
                border: Border { color: p().border_hi, width: 1.0, radius: shape().surface.into() },
                ..Default::default()
            })
            .into()
    }
}

/// A card button with its key in a kbd box: the selected one white with black text, the others
/// panel fill with a 1px border-hi.
pub fn choice(label: String, key: &str, on: bool, msg: Message) -> Element<'static, Message> {
    let bold = Font { weight: Weight::Bold, ..UI_FONT };
    let fg = if on { p().on_fill } else { p().strong };
    let kbd =
        container(text(key.to_owned()).font(FONT).size(10.5).color(fg).shaping(text::Shaping::Advanced)).padding([0, 4]).style(move |_| {
            container::Style {
                border: Border { color: if on { p().fill_edge } else { p().border_hi }, width: 1.0, radius: shape().key.into() },
                ..Default::default()
            }
        });
    let label = text(label).size(12.5).font(if on { bold } else { UI_FONT }).wrapping(text::Wrapping::None);
    button(row![label, kbd].spacing(8).align_y(iced::Alignment::Center))
        .padding([5, 12])
        .on_press(msg)
        .style(move |_, status| {
            let hover = status == button::Status::Hovered;
            button::Style {
                background: Some(Background::Color(if on {
                    p().fill
                } else if hover {
                    p().element
                } else {
                    p().panel
                })),
                text_color: if on { p().on_fill } else { p().strong },
                border: Border { color: if on { p().fill } else { p().border_hi }, width: 1.0, radius: shape().control.into() },
                ..button::Style::default()
            }
        })
        .into()
}

/// The tool call's preview: black, 1px border, scrolls past `max` px; never shortened.
fn code_box(content: Element<'_, Message>, max: f32) -> Element<'_, Message> {
    let t = container(content).padding([8, 10]).width(Length::Fill);
    container(scrollable(t).height(Length::Shrink))
        .max_height(max)
        .width(Length::Fill)
        .style(|_| container::Style {
            background: Some(Background::Color(p().bg)),
            border: Border { color: p().border, width: 1.0, radius: shape().control.into() },
            ..Default::default()
        })
        .into()
}

fn fill(c: Color) -> container::Style {
    container::Style { background: Some(Background::Color(c)), ..Default::default() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_request() -> Value {
        json!({"subtype": "can_use_tool", "tool_name": "Read", "input": {"file_path": "/x/note.txt"},
               "decision_reason": "Path is outside allowed working directories",
               "permission_suggestions": [{"type": "addRules", "rules": [{"toolName": "Read", "ruleContent": "//x/**"}], "behavior": "allow", "destination": "session"}]})
    }

    #[test]
    fn permission_card() {
        let r = read_request();
        let mut c = build("r1", "Read", &r["input"], Some(&r)).unwrap();
        let Kind::Permission { title, note, always } = &c.kind else { panic!() };
        assert_eq!(title, "Claude wants to read files");
        assert!(note.starts_with("Path is outside"));
        assert_eq!(always.as_ref().unwrap().0, "Always allow Read(//x/**)");
        assert!(c.guarded(), "fresh card: plain keys don't count yet");
        assert_eq!(c.key(Key::Pick(2)), Some(Answer::Always(r["input"].clone(), r["permission_suggestions"].clone())));
        assert_eq!(c.key(Key::Esc), Some(Answer::Deny(String::new())));
        // Deny and explain: the input box types the message; Esc there comes back to the card.
        assert_eq!(c.key(Key::Pick(3)), Some(Answer::Write));
        assert_eq!(c.writing, Some(Write::Deny));
        c.stop_writing();
        assert!(c.writing.is_none() && c.guarded(), "back on the card, the guard restarts");
        c.key(Key::Pick(3));
        assert_eq!(c.reply("use the cache".into()), Some(Answer::Deny("use the cache".into())));
        c.cursor = 0;
        c.key(Key::Down);
        c.key(Key::Down);
        assert_eq!(c.key(Key::Enter), Some(Answer::Write), "↓↓ Enter = the third button");
        c.key(Key::Down);
        assert_eq!(c.key(Key::Enter), Some(Answer::Allow(r["input"].clone())), "wraps to Allow once");
        // Without suggestions: two buttons, 2 is Deny.
        let mut c = build("r2", "Bash", &json!({"command": "rm -rf build", "description": "Clean"}), None).unwrap();
        let Kind::Permission { note, always, .. } = &c.kind else { panic!() };
        assert_eq!((note.as_str(), always.is_none()), ("Clean", true));
        assert_eq!(c.key(Key::Pick(7)), None);
        assert_eq!(c.key(Key::Pick(2)), Some(Answer::Write));
        assert_eq!(c.reply(String::new()), Some(Answer::Deny(String::new())), "an empty message denies with none");
        // A long suggested rule is shortened on its button.
        let long = json!([{"type": "addRules", "rules": [{"toolName": "Bash", "ruleContent": "touch made-by-test.txt && ls -l made-by-test.txt"}]}]);
        let c = build("r4", "Bash", &json!({"command": "x"}), Some(&json!({"permission_suggestions": long}))).unwrap();
        let Kind::Permission { always, .. } = &c.kind else { panic!() };
        assert_eq!(always.as_ref().unwrap().0, "Always allow Bash(touch made-by-test.txt &&…");
    }

    #[test]
    fn question_card() {
        let input = json!({"questions": [
            {"question": "Which db?", "header": "DB", "options": [{"label": "Postgres", "description": "big"}, {"label": "SQLite"}], "multiSelect": false},
            {"question": "Extras?", "header": "Extras", "options": [{"label": "Auth"}, {"label": "Logs"}, {"label": "CI"}], "multiSelect": true}
        ]});
        let mut c = build("q", "AskUserQuestion", &input, None).unwrap();
        assert_eq!(c.key(Key::Pick(2)), None);
        assert_eq!(c.key(Key::Enter), None, "first answered: on to the next");
        assert_eq!(c.question, 1);
        c.key(Key::Pick(1));
        c.key(Key::Pick(3));
        c.key(Key::Pick(1)); // toggles Auth off again
        c.key(Key::Pick(2));
        let Some(Answer::Allow(v)) = c.key(Key::Enter) else { panic!() };
        assert_eq!(v["answers"], json!({"Which db?": "SQLite", "Extras?": "CI, Logs"}));
        assert_eq!(v["questions"], input["questions"], "the input stays as it was");
        assert_eq!(build("q", "AskUserQuestion", &input, None).unwrap().key(Key::Esc), Some(Answer::Deny(SKIPPED.into())));
        // "Pick any" by keyboard: Enter ticks the option under the cursor and stays; Enter on a
        // ticked one moves on. Back on it, another can still be ticked.
        let mut c = build("q", "AskUserQuestion", &input, None).unwrap();
        c.key(Key::Pick(2));
        assert_eq!((c.key(Key::Enter), c.question), (None, 1));
        assert_eq!((c.key(Key::Enter), c.picks[1].clone()), (None, vec![0]), "ticked, still here");
        c.key(Key::Down);
        assert_eq!((c.key(Key::Enter), c.picks[1].clone(), c.question), (None, vec![0, 1], 1));
        c.key(Key::Left);
        c.key(Key::Right);
        c.key(Key::Down);
        c.key(Key::Enter);
        assert_eq!(c.picks[1], vec![0, 1, 2]);
        let Some(Answer::Allow(v)) = c.key(Key::Submit) else { panic!("the button submits") };
        assert_eq!(v["answers"], json!({"Which db?": "SQLite", "Extras?": "Auth, Logs, CI"}));
        // Other: a typed answer; empty text keeps writing.
        let mut c = build("q", "AskUserQuestion", &input, None).unwrap();
        assert_eq!(c.key(Key::Pick(3)), Some(Answer::Write));
        assert_eq!((c.reply("  ".into()), c.writing), (None, Some(Write::Other)));
        assert_eq!(c.reply("DuckDB".into()), None, "on to the next question");
        assert_eq!((c.question, c.writing), (1, None));
        c.key(Key::Pick(2));
        c.key(Key::Pick(4));
        let Some(Answer::Allow(v)) = c.reply("Docs".into()) else { panic!() };
        assert_eq!(v["answers"], json!({"Which db?": "DuckDB", "Extras?": "Logs, Docs"}));
        // One answer only: "Other" unticks the option picked before, and an option drops a typed
        // answer. Next sends what the card's field holds.
        let mut c = build("q", "AskUserQuestion", &input, None).unwrap();
        c.key(Key::Pick(1));
        assert_eq!(c.key(Key::Pick(3)), Some(Answer::Write));
        assert!(c.picks[0].is_empty(), "Postgres unticked");
        c.draft = "DuckDB".into();
        assert_eq!((c.key(Key::Submit), c.question), (None, 1));
        c.key(Key::Left);
        assert_eq!(c.key(Key::Pick(3)), Some(Answer::Write));
        assert_eq!(c.draft, "DuckDB", "back on Other, its answer is there to edit");
        c.key(Key::Pick(2));
        assert_eq!((c.picks[0].clone(), c.others[0].clone(), c.writing), (vec![1], None, None));
        // Malformed: no card (the request gets denied).
        assert!(build("q", "AskUserQuestion", &json!({"questions": "?"}), None).is_none());
        assert!(build("q", "AskUserQuestion", &json!({"questions": [{"question": "x", "options": []}]}), None).is_none());
        assert!(build("p", "ExitPlanMode", &json!({}), None).is_none());
    }

    #[test]
    fn plan_card() {
        let input = json!({"plan": "1. do it"});
        let mut c = build("p", "ExitPlanMode", &input, None).unwrap();
        assert_eq!(c.key(Key::Enter), Some(Answer::AllowMode(input.clone(), "default")));
        c.key(Key::Right);
        assert_eq!(c.key(Key::Enter), Some(Answer::AllowMode(input.clone(), "acceptEdits")));
        assert_eq!(c.key(Key::Esc), Some(Answer::Deny(String::new())));
        assert_eq!(c.key(Key::Pick(3)), Some(Answer::Write));
        assert_eq!(c.reply("split step 2".into()), Some(Answer::Deny("split step 2".into())));
    }
}
