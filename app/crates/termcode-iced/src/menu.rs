//! The floating menu: one component for the workspace ⋯ menu, the
//! new-tab menu and the tab right-click menu. Shown as a window-wide layer; a click outside closes it.
//! A pick closes it, except a switch's and a bar's buttons: those keep it open, rebuilt from
//! `Menu::again`, so the change shows in place.

use std::sync::atomic::{AtomicU64, Ordering};

use iced::font::Weight;
use iced::widget::{Space, button, column, container, mouse_area, row, text};
use iced::{Alignment, Background, Border, Color, Element, Font, Length, Padding, Point, Size};

use crate::Message;
use crate::icons::{self, Icon};
use crate::theme::{p, shape};

const MIN_WIDTH: f32 = 230.0;
/// Row and separator heights, for keeping the menu inside the window before it is laid out.
const ROW_H: f32 = 26.0;
const SEP_H: f32 = 9.0;
/// A swatch: its square, the 2 px ring room around it, and the gap to the next.
const SWATCH: f32 = 14.0;
const SWATCH_STEP: f32 = SWATCH + 4.0 + 4.0;
/// A bar's icon button: the icon and its padding, and the gap to the next.
const BAR_ICON: f32 = 12.0;
const BAR_STEP: f32 = BAR_ICON + 8.0 + 2.0;
/// A switch's track and knob.
const TRACK: (f32, f32) = (26.0, 14.0);
const KNOB: f32 = 10.0;

#[derive(Debug, Clone)]
pub enum Entry {
    /// `.lbl` style heading.
    Head(String),
    /// `icon`: drawn before the hint, in its colour (a workspace's profile).
    Item {
        label: String,
        hint: String,
        on: Option<Message>,
        danger: bool,
        icon: Option<(Icon, Color)>,
    },
    Sep,
    /// A row, ROW_H tall, of colour squares on the left ((colour, None = "no colour"; picked; on
    /// press), a press closes the menu) and small icon buttons on the right (None: greyed out;
    /// they keep the menu open).
    Bar {
        swatches: Vec<(Option<Color>, bool, Message)>,
        buttons: Vec<(Icon, Option<Message>)>,
    },
    /// A row with an on/off switch at its right (and the word, for the square theme); a press
    /// sends `on` and keeps the menu open.
    Toggle {
        label: String,
        value: bool,
        on: Message,
    },
}

impl Entry {
    pub fn item(label: impl Into<String>, hint: impl Into<String>, on: Option<Message>) -> Entry {
        Entry::Item { label: label.into(), hint: hint.into(), on, danger: false, icon: None }
    }

    /// The item with `icon` before its hint.
    pub fn with_icon(mut self, glyph: Icon, colour: Color) -> Entry {
        if let Entry::Item { icon, .. } = &mut self {
            *icon = Some((glyph, colour));
        }
        self
    }

    pub fn danger(label: impl Into<String>, hint: impl Into<String>, on: Option<Message>) -> Entry {
        Entry::Item { label: label.into(), hint: hint.into(), on, danger: true, icon: None }
    }

    pub fn toggle(label: impl Into<String>, value: bool, on: Message) -> Entry {
        Entry::Toggle { label: label.into(), value, on }
    }
}

#[derive(Debug, Clone)]
pub struct Menu {
    /// Top-left corner, in window coordinates (zoomed units).
    pub at: Point,
    pub entries: Vec<Entry>,
    /// What builds this menu again (a switch's or a bar button's press keeps it open, rebuilt at
    /// the same spot); None: those close it too.
    pub again: Option<Message>,
}

/// Last pointer position in window coordinates, packed as two f32s. Kept outside the app state so
/// pointer moves don't rebuild the view; read when a menu opens.
static POINTER: AtomicU64 = AtomicU64::new(0);

pub fn track_pointer(p: Point) {
    POINTER.store(((p.x.to_bits() as u64) << 32) | p.y.to_bits() as u64, Ordering::Relaxed);
}

pub fn pointer() -> Point {
    let v = POINTER.load(Ordering::Relaxed);
    Point::new(f32::from_bits((v >> 32) as u32), f32::from_bits(v as u32))
}

/// The zoom changed from `from` to `to`: the remembered pointer in the new units. iced sends no
/// pointer move for it, so a menu opened before the next move would use the old ones.
pub fn rezoom_pointer(from: f32, to: f32) {
    track_pointer(rezoomed(pointer(), from, to));
}

/// A point in the view's units at zoom `from`, in its units at zoom `to`.
fn rezoomed(p: Point, from: f32, to: f32) -> Point {
    Point::new(p.x * from / to, p.y * from / to)
}

/// A window size in OS-logical pixels (zoom 100%) in the view's units at `zoom`. iced reports
/// sizes in the units of the zoom at that moment and sends nothing when the zoom changes, so the
/// app keeps the OS-pixel size and converts it at view time.
pub fn zoomed(os: Size, zoom: f32) -> Size {
    Size::new(os.width / zoom, os.height / zoom)
}

impl Menu {
    /// A menu just below and right of the pointer (the clicked button or the right-click spot).
    pub fn at_pointer(entries: Vec<Entry>) -> Menu {
        let p = pointer();
        Menu { at: Point::new(p.x - 6.0, p.y + 10.0), entries, again: None }
    }

    /// Kept open by its switches and bar buttons: `again` builds it anew after their press.
    pub fn again(self, again: Message) -> Menu {
        Menu { again: Some(again), ..self }
    }

    /// Box width: the widest row (label + gap + hint, estimated from character counts) or the
    /// 230 px minimum.
    fn width(&self) -> f32 {
        let widest = self
            .entries
            .iter()
            .map(|e| match e {
                Entry::Item { label, hint, icon, .. } => {
                    label.chars().count() as f32 * 7.2 + hint.chars().count() as f32 * 6.4 + 48.0 + if icon.is_some() { 16.0 } else { 0.0 }
                }
                Entry::Head(h) => h.chars().count() as f32 * 7.5 + 24.0,
                Entry::Sep => 0.0,
                Entry::Bar { swatches, buttons } => swatches.len() as f32 * SWATCH_STEP + buttons.len() as f32 * BAR_STEP + 16.0 + 24.0,
                Entry::Toggle { label, .. } => label.chars().count() as f32 * 7.2 + 3.0 * 6.4 + TRACK.0 + 16.0 + 8.0 + 24.0,
            })
            .fold(0.0, f32::max);
        widest.max(MIN_WIDTH)
    }

    fn height(&self) -> f32 {
        8.0 + self.entries.iter().map(|e| if matches!(e, Entry::Sep) { SEP_H } else { ROW_H }).sum::<f32>()
    }

    /// Top-left corner kept 4–8 px inside a `window`-sized window.
    pub fn place(&self, window: Size) -> Point {
        let x = self.at.x.min(window.width - self.width() - 8.0).max(4.0);
        let y = self.at.y.min(window.height - self.height() - 8.0).max(4.0);
        Point::new(x, y)
    }

    /// The window-wide layer: the menu box at its place over a click-catcher that closes it.
    pub fn view(&self, window: Size) -> Element<'_, Message> {
        let rows = self.entries.iter().map(|e| -> Element<'_, Message> {
            match e {
                Entry::Head(h) => container(
                    text(h.to_uppercase()).size(10).font(Font { weight: Weight::Bold, ..Font::with_name("Manrope") }).color(p().muted),
                )
                .padding([5, 12])
                .into(),
                Entry::Sep => {
                    container(container(Space::new()).width(Length::Fill).height(1).style(|_| fill(p().border))).padding([4, 0]).into()
                }
                Entry::Item { label, hint, on, danger, icon } => {
                    let danger = *danger;
                    let off = on.is_none();
                    // Disabled rows at .45 opacity.
                    let a = if off { 0.45 } else { 1.0 };
                    let hint = text(hint.as_str()).size(11).color(Color { a, ..p().dim }).wrapping(text::Wrapping::None);
                    let hint: Element<'_, Message> = match icon {
                        Some((glyph, colour)) => {
                            row![icons::icon(*glyph, 11.0, Color { a, ..*colour }), hint].spacing(5).align_y(Alignment::Center).into()
                        }
                        None => hint.into(),
                    };
                    let line = row![
                        text(label.as_str()).size(12.5).color(Color { a, ..p().text }).wrapping(text::Wrapping::None),
                        Space::new().width(Length::Fill),
                        hint
                    ]
                    .spacing(16)
                    .align_y(Alignment::Center);
                    // A pill in the Claude themes: the hover inset from the card's sides, the text
                    // where it was.
                    let inset = shape().inset;
                    let item = button(line)
                        .padding([5.0, 12.0 - inset])
                        .width(Length::Fill)
                        .on_press_maybe(on.clone().map(|m| Message::MenuPick(Box::new(m))))
                        .style(move |_, status| button::Style {
                            background: (status == button::Status::Hovered).then_some(Background::Color(if danger {
                                p().danger_hover
                            } else {
                                p().hover
                            })),
                            text_color: p().text,
                            border: Border { radius: shape().row.into(), ..Border::default() },
                            shadow: Default::default(),
                            snap: true,
                        });
                    container(item).padding([0.0, inset]).into()
                }
                Entry::Bar { swatches, buttons } => {
                    let buttons = buttons.iter().map(|(icon, on)| -> Element<'_, Message> {
                        let off = on.is_none();
                        button(icons::icon(*icon, BAR_ICON, if off { p().disabled } else { p().text }))
                            .padding(4)
                            .on_press_maybe(on.clone().map(|m| Message::MenuKeep(Box::new(m))))
                            .style(move |_, status| button::Style {
                                background: (status == button::Status::Hovered).then_some(Background::Color(p().hover)),
                                border: Border { radius: shape().control.into(), ..Border::default() },
                                ..button::Style::default()
                            })
                            .into()
                    });
                    let line =
                        row![swatch_row(swatches), Space::new().width(Length::Fill), row(buttons).spacing(2).align_y(Alignment::Center)]
                            .spacing(16)
                            .align_y(Alignment::Center);
                    container(line)
                        .padding(Padding { left: 12.0, right: 8.0, ..Padding::ZERO })
                        .height(ROW_H)
                        .align_y(Alignment::Center)
                        .into()
                }
                Entry::Toggle { label, value, on } => {
                    let value = *value;
                    let line = row![
                        text(label.as_str()).size(12.5).color(p().text).wrapping(text::Wrapping::None),
                        Space::new().width(Length::Fill),
                        text(if value { "on" } else { "off" })
                            .size(11)
                            .color(if value { p().text } else { p().dim })
                            .wrapping(text::Wrapping::None),
                        switch(value),
                    ]
                    .spacing(8)
                    .align_y(Alignment::Center);
                    let inset = shape().inset;
                    let item = button(line)
                        .padding([5.0, 12.0 - inset])
                        .width(Length::Fill)
                        .on_press(Message::MenuKeep(Box::new(on.clone())))
                        .style(move |_, status| button::Style {
                            background: (status == button::Status::Hovered).then_some(Background::Color(p().hover)),
                            text_color: p().text,
                            border: Border { radius: shape().row.into(), ..Border::default() },
                            shadow: Default::default(),
                            snap: true,
                        });
                    container(item).padding([0.0, inset]).into()
                }
            }
        });
        let at = self.place(window);
        let rows = column(rows).width(self.width());
        let card = container(rows).padding([4, 0]).style(|_| container::Style {
            background: Some(Background::Color(p().element)),
            border: Border { color: p().border_hi, width: 1.0, radius: shape().surface.into() },
            ..Default::default()
        });
        let card = container(card).width(Length::Shrink).max_width(window.width - 8.0);
        let placed = container(iced::widget::column![card].width(Length::Shrink))
            .padding(Padding { left: at.x, top: at.y, ..Default::default() })
            .width(Length::Fill)
            .height(Length::Fill);
        // The catcher sits under the card; clicks on it (outside the card) close the menu.
        // It also holds the pointer (Idle, not None), so the rows under the menu don't count as
        // hovered and their tooltips don't open over it.
        iced::widget::stack![
            mouse_area(Space::new().width(Length::Fill).height(Length::Fill))
                .on_press(Message::CloseMenu)
                .on_right_press(Message::CloseMenu)
                .interaction(iced::mouse::Interaction::Idle),
            placed
        ]
        .into()
    }
}

/// Colour squares: "no colour" hollow, the picked one ringed; a press picks and closes the menu.
fn swatch_row(swatches: &[(Option<Color>, bool, Message)]) -> Element<'_, Message> {
    let squares = swatches.iter().map(|(colour, picked, on)| -> Element<'_, Message> {
        let (colour, picked) = (*colour, *picked);
        // "No colour" is a hollow square; the picked one has a white ring.
        let square = container(Space::new()).width(SWATCH).height(SWATCH).style(move |_| container::Style {
            background: colour.map(Background::Color),
            border: Border {
                color: if colour.is_none() { p().dim } else { Color::TRANSPARENT },
                width: 1.0,
                radius: shape().control.into(),
            },
            ..Default::default()
        });
        button(square)
            .padding(1)
            .on_press(Message::MenuPick(Box::new(on.clone())))
            .style(move |_, status| button::Style {
                background: None,
                text_color: p().text,
                border: Border {
                    color: if picked {
                        p().text
                    } else if status == button::Status::Hovered {
                        p().border_hi
                    } else {
                        Color::TRANSPARENT
                    },
                    width: 1.0,
                    radius: shape().control.into(),
                },
                shadow: Default::default(),
                snap: true,
            })
            .into()
    });
    row(squares).spacing(4).align_y(Alignment::Center).into()
}

/// An on/off switch: the knob right on a filled track while on, left on an outlined one while
/// off. A pill in the Claude themes, square in throbac's.
fn switch<'a>(on: bool) -> Element<'a, Message> {
    let round = shape().control > 0.0;
    let (track_r, knob_r) = if round { (TRACK.1 / 2.0, KNOB / 2.0) } else { (0.0, 0.0) };
    let knob = container(Space::new()).width(KNOB).height(KNOB).style(move |_| container::Style {
        border: Border { radius: knob_r.into(), ..Border::default() },
        ..fill(if on { p().on_fill } else { p().muted })
    });
    let inner = if on { row![Space::new().width(Length::Fill), knob] } else { row![knob, Space::new().width(Length::Fill)] };
    container(inner.align_y(Alignment::Center))
        .padding(1)
        .width(TRACK.0)
        .height(TRACK.1)
        .align_y(Alignment::Center)
        .style(move |_| container::Style {
            background: on.then(|| Background::Color(p().fill)),
            border: Border { color: if on { p().fill } else { p().border_hi }, width: 1.0, radius: track_r.into() },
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

    #[test]
    fn stays_inside_the_window() {
        let m = Menu {
            at: Point::new(990.0, 600.0),
            entries: vec![Entry::item("a", "", None), Entry::Sep, Entry::item("b", "", None)],
            again: None,
        };
        let p = m.place(Size::new(1000.0, 650.0));
        assert_eq!(p.x, 1000.0 - MIN_WIDTH - 8.0, "short rows: the 230 minimum");
        assert_eq!(p.y, 650.0 - (8.0 + ROW_H * 2.0 + SEP_H) - 8.0);
        let m = Menu { at: Point::new(-20.0, -5.0), entries: vec![], again: None };
        assert_eq!(m.place(Size::new(1000.0, 650.0)), Point::new(4.0, 4.0));
        track_pointer(Point::new(12.5, 300.25));
        assert_eq!(pointer(), Point::new(12.5, 300.25));
    }

    /// The workspace menu's first row (nine swatches and two arrows) is wider than the minimum;
    /// the menu is kept inside the window at that width.
    #[test]
    fn bar_row_widens_the_menu() {
        let swatches = (0..9).map(|_| (None, false, Message::CloseMenu)).collect();
        let bar = Entry::Bar { swatches, buttons: vec![(Icon::Up, None), (Icon::Down, Some(Message::CloseMenu))] };
        let m = Menu {
            at: Point::new(990.0, 10.0),
            entries: vec![bar, Entry::toggle("Auto-continue here", true, Message::CloseMenu)],
            again: None,
        };
        let w = m.width();
        assert!(w > MIN_WIDTH && (270.0..300.0).contains(&w), "{w}");
        assert_eq!(m.place(Size::new(1000.0, 650.0)).x, 1000.0 - w - 8.0);
    }

    /// The bug from a screenshot: at 125% the View menu opened ~600 px left of its button. The
    /// window size was kept in the units of an older zoom (or never set), so the menu was kept
    /// inside a window narrower than the real one.
    #[test]
    fn placed_against_the_window_at_the_current_zoom() {
        // A 1920×1080 window (OS px) is 1536×864 in the view's units at 125%.
        let os = Size::new(1920.0, 1080.0);
        let win = zoomed(os, 1.25);
        assert_eq!(win, Size::new(1536.0, 864.0));
        // Ten rows as wide as View ▾'s widest ("Previous workspace   Alt+Shift+↑").
        let entries: Vec<Entry> = (0..10).map(|_| Entry::item("Previous workspace", "Alt+Shift+↑", None)).collect();
        let w = Menu { at: Point::ORIGIN, entries: entries.clone(), again: None }.width();
        assert!((240.0..260.0).contains(&w), "the width estimate stays near the real ~250 px: {w}");
        // The pointer on View ▾ near the right edge: moved left only enough to fit, so the menu
        // still lies under the pointer.
        let pointer = Point::new(1411.0, 30.0);
        let m = Menu { at: Point::new(pointer.x - 6.0, pointer.y + 10.0), entries: entries.clone(), again: None };
        let at = m.place(win);
        assert_eq!(at.x, 1536.0 - w - 8.0);
        assert!(at.x <= pointer.x && pointer.x <= at.x + w, "{at:?}");
        assert_eq!(at.y, pointer.y + 10.0, "room below: not moved up");
        // Near the bottom: moved up just enough to fit.
        let m = Menu { at: Point::new(300.0, 800.0), entries: entries.clone(), again: None };
        let at = m.place(win);
        assert_eq!(at, Point::new(300.0, 864.0 - m.height() - 8.0));
        // A zoom change: the same OS-px window at 150% is narrower in the view's units, at 100%
        // wider; the menu follows each. Kept in the old zoom's units, it would land elsewhere.
        let m = Menu { at: Point::new(1250.0, 30.0), entries: entries.clone(), again: None };
        assert_eq!(m.place(zoomed(os, 1.5)).x, 1280.0 - w - 8.0);
        assert_eq!(m.place(zoomed(os, 1.0)).x, 1250.0);
        // The pointer follows the zoom too: 1000 px at 100% is 800 at 125%, and back.
        assert_eq!(rezoomed(Point::new(1000.0, 500.0), 1.0, 1.25), Point::new(800.0, 400.0));
        assert_eq!(rezoomed(Point::new(800.0, 400.0), 1.25, 1.0), Point::new(1000.0, 500.0));
    }
}
