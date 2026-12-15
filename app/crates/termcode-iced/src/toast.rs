//! Toasts: bottom-right stack, max 3, 5.2 s then a 300 ms fade.
//! A keyed toast (`set`) stays until it is removed or closed, and can be updated in place
//! (progress), carry a log (`pre`) and an action button.

use std::time::{Duration, Instant};

use iced::font::Weight;
use iced::futures::channel::oneshot;
use iced::widget::{Space, button, column, container, row, scrollable, text};
use iced::{Alignment, Background, Border, Color, Element, Font, Length, Padding, Task};

use crate::Message;
use crate::theme::{p, shape};

const SHOW: Duration = Duration::from_millis(5200);
const FADE: Duration = Duration::from_millis(300);
const MAX: usize = 3;

struct Toast {
    title: String,
    body: String,
    alert: bool,
    born: Instant,
    /// Keyed toasts don't time out.
    key: Option<&'static str>,
    /// A log shown in Mono under the body (max 132 high).
    pre: Option<String>,
    action: Option<(String, Message)>,
    /// A quiet second action beside it ("Show report").
    link: Option<(String, Message)>,
    /// Drawn before the title in its colour (a workspace's new profile).
    icon: Option<(crate::icons::Icon, Color)>,
}

#[derive(Default)]
pub struct Toasts {
    list: Vec<Toast>,
}

/// `message` after `delay`. The thread-pool executor has no timer, so a thread sleeps instead;
/// toasts need only a handful of these.
pub fn after(delay: Duration, message: Message) -> Task<Message> {
    let (tx, rx) = oneshot::channel();
    std::thread::spawn(move || {
        std::thread::sleep(delay);
        let _ = tx.send(());
    });
    Task::perform(rx, move |_| message.clone())
}

impl Toasts {
    /// `push` with `icon` before the title.
    pub fn push_icon(&mut self, icon: (crate::icons::Icon, Color), title: impl Into<String>, body: impl Into<String>) -> Task<Message> {
        let task = self.push(title, body, false);
        if let Some(t) = self.list.last_mut() {
            t.icon = Some(icon);
        }
        task
    }

    /// Shows a toast; the oldest goes when there are more than three.
    pub fn push(&mut self, title: impl Into<String>, body: impl Into<String>, alert: bool) -> Task<Message> {
        self.list.push(Toast {
            title: title.into(),
            body: body.into(),
            alert,
            born: Instant::now(),
            key: None,
            pre: None,
            action: None,
            link: None,
            icon: None,
        });
        self.trim();
        after(SHOW, Message::ToastTick)
    }

    /// Shows or updates the toast `key`; it stays until `remove` (or its ×).
    pub fn set(
        &mut self,
        key: &'static str,
        title: impl Into<String>,
        body: impl Into<String>,
        alert: bool,
        pre: Option<String>,
        action: Option<(String, Message)>,
    ) {
        let t = Toast {
            title: title.into(),
            body: body.into(),
            alert,
            born: Instant::now(),
            key: Some(key),
            pre,
            action,
            link: None,
            icon: None,
        };
        match self.list.iter_mut().find(|t| t.key == Some(key)) {
            Some(old) => *old = t,
            None => {
                self.list.push(t);
                self.trim();
            }
        }
    }

    /// Adds a quiet link ("Show report") to the keyed toast `key`, beside its action.
    pub fn set_link(&mut self, key: &'static str, label: impl Into<String>, on: Message) {
        if let Some(t) = self.list.iter_mut().find(|t| t.key == Some(key)) {
            t.link = Some((label.into(), on));
        }
    }

    /// Toasts showing (the memory report counts them).
    pub fn count(&self) -> usize {
        self.list.len()
    }

    pub fn remove(&mut self, key: &'static str) {
        self.list.retain(|t| t.key != Some(key));
    }

    /// Over three: the oldest timed one goes (keyed ones stay).
    fn trim(&mut self) {
        if self.list.len() > MAX
            && let Some(i) = self.list.iter().position(|t| t.key.is_none())
        {
            self.list.remove(i);
        }
    }

    /// Drops faded toasts; keeps ticking while one is fading.
    pub fn tick(&mut self) -> Task<Message> {
        self.list.retain(|t| t.key.is_some() || t.born.elapsed() < SHOW + FADE);
        if self.list.iter().any(|t| t.key.is_none() && t.born.elapsed() >= SHOW) {
            after(Duration::from_millis(50), Message::ToastTick)
        } else {
            Task::none()
        }
    }

    /// The stack, laid over the whole window (bottom right, 16 from the side, 38 from the bottom).
    pub fn view(&self) -> Option<Element<'_, Message>> {
        if self.list.is_empty() {
            return None;
        }
        let cards = self.list.iter().map(|t| {
            let fade = if t.key.is_some() { 0.0 } else { t.born.elapsed().saturating_sub(SHOW).as_secs_f32() / FADE.as_secs_f32() };
            let a = (1.0 - fade).clamp(0.0, 1.0);
            let with = move |c: Color| Color { a: c.a * a, ..c };
            let edge = container(Space::new()).width(2).height(Length::Fill).style(move |_| container::Style {
                background: Some(Background::Color(with(if t.alert { p().warn } else { p().mark }))),
                ..Default::default()
            });
            // Kept clear of the rounded corners (none in throbac).
            let r = shape().surface;
            let edge = container(edge).height(Length::Fill).padding(Padding { top: r, bottom: r, ..Padding::ZERO });
            let bold = Font { weight: Weight::Bold, ..Font::with_name("Manrope") };
            let mut title = row![].spacing(6).align_y(Alignment::Center);
            if let Some((glyph, colour)) = t.icon {
                title = title.push(crate::icons::icon(glyph, 13.0, with(colour)));
            }
            title = title.push(text(&t.title).size(13).font(bold).color(with(p().strong))).push(Space::new().width(Length::Fill));
            if let Some(key) = t.key {
                title = title.push(
                    button(text("×").size(13).color(p().muted))
                        .padding([0, 4])
                        .on_press(Message::ToastClose(key))
                        .style(|_, _| button::Style::default()),
                );
            }
            let mut body = column![title].spacing(2);
            if !t.body.is_empty() {
                body = body.push(text(&t.body).size(12).color(with(p().muted)));
            }
            if let Some(pre) = &t.pre {
                let log = text(pre).size(11.5).font(crate::terminal::FONT).color(p().muted);
                body = body.push(container(scrollable(log).anchor_bottom()).max_height(132).padding([4, 0]));
            }
            let mut buttons = row![].spacing(10).align_y(Alignment::Center);
            if let Some((label, m)) = &t.action {
                let b = button(text(label.clone()).size(12).font(bold).color(p().on_fill)).padding([4, 10]).on_press(m.clone()).style(
                    |_, _| button::Style {
                        background: Some(Background::Color(p().fill)),
                        border: Border { radius: shape().control.into(), ..Border::default() },
                        ..Default::default()
                    },
                );
                buttons = buttons.push(b);
            }
            if let Some((label, m)) = &t.link {
                let b = button(text(label.clone()).size(12).color(p().muted)).padding([4, 2]).on_press(m.clone()).style(|_, st| {
                    button::Style {
                        text_color: if st == button::Status::Hovered { p().strong } else { p().muted },
                        ..button::Style::default()
                    }
                });
                buttons = buttons.push(b);
            }
            if t.action.is_some() || t.link.is_some() {
                body = body.push(container(buttons).padding(Padding { top: 6.0, ..Padding::ZERO }));
            }
            container(
                row![edge, container(body).padding(Padding { top: 9.0, right: 12.0, bottom: 9.0, left: 12.0 })].height(Length::Shrink),
            )
            .width(400)
            .style(move |_| container::Style {
                background: Some(Background::Color(with(p().element))),
                border: Border { color: with(p().border_hi), width: 1.0, radius: shape().surface.into() },
                ..Default::default()
            })
            .into()
        });
        let stack = column(cards).spacing(8).align_x(Alignment::End);
        Some(
            container(stack)
                .width(Length::Fill)
                .height(Length::Fill)
                .align_right(Length::Fill)
                .align_bottom(Length::Fill)
                .padding(Padding { right: 16.0, bottom: 38.0, ..Default::default() })
                .into(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_three_newest() {
        let mut t = Toasts::default();
        for i in 0..5 {
            let _ = t.push(format!("t{i}"), "", false);
        }
        let titles: Vec<_> = t.list.iter().map(|t| t.title.as_str()).collect();
        assert_eq!(titles, ["t2", "t3", "t4"]);
        t.list[0].born -= SHOW + FADE;
        let _ = t.tick();
        assert_eq!(t.list.len(), 2);
        // A keyed toast updates in place, outlives the timer and isn't pushed out.
        t.set("update", "Updating", "1", false, None, None);
        t.set("update", "Updating", "2", false, None, None);
        for i in 0..4 {
            let _ = t.push(format!("u{i}"), "", false);
        }
        t.list.iter_mut().for_each(|t| t.born -= SHOW + FADE);
        let _ = t.tick();
        assert_eq!(t.list.iter().map(|t| t.body.as_str()).collect::<Vec<_>>(), ["2"]);
        t.remove("update");
        assert!(t.list.is_empty());
    }
}
