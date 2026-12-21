//! "What's new" after an update: the changelog's entries since the version last run, in a
//! pop-up. A change to the window (a `show:` marker) has Show me: the pop-up steps aside and a
//! spotlight dims everything but that part, with a note beside it; "Show me around" walks through
//! all of them. Bug fixes are listed, with no demo.
//!
//! The same spotlight gives the welcome tour on a first run: the workspaces, the tabs, Chat |
//! Native, the sidebar, usage and the input, then a card with the rest ("More in throbac") and
//! "Don't show this again".
use iced::font::Weight;
use iced::widget::text::Span;
use iced::widget::{Space, button, column, container, mouse_area, opaque, rich_text, row, scrollable, text};
use iced::{Alignment, Background, Border, Color, Element, Font, Length, Padding, Rectangle};
use termcode_chat::whatsnew::{self, Change, Point, Release};

use crate::theme::{p, shape};
use crate::{FONT, Message, UI_FONT, modal};

/// The public changelog, as of this build.
pub const CHANGELOG: &str = include_str!("../../../../launcher/public/CHANGELOG.md");
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone)]
pub enum Msg {
    Close,
    /// Show me on change `n` (its index in `demos`).
    Show(usize),
    /// Show me around: every demo in turn.
    Tour,
    /// The spotlight's Next / Done.
    Next,
    /// The welcome tour: Skip to its last card; that card's "Don't show this again".
    Skip,
    NeverAgain(bool),
}

/// The welcome tour's stops: (part of the window, title, text).
const WELCOME: &[(&str, &str, &str)] = &[
    (
        "workspace-panel",
        "Workspaces",
        "One per project folder, each with its own Claude and shell tabs, which keep running while you're elsewhere. Click a tab here to show it; right-click a workspace for its menu (colour, auto-continue, close). **Files** beside the title shows the workspace's folder. **+** makes one, **‹** hides the panel.",
    ),
    (
        "tab-strip",
        "Tabs",
        "This workspace's tabs. The icon says what each is doing: ✳ Claude idle, ◐ working, ✳ in amber when it needs you, ↻ waiting for a usage limit, **>** a shell. **+** opens a Claude tab or a shell; when they don't fit, **▾** lists the rest and the mouse wheel steps through them.",
    ),
    (
        "chat-native",
        "Chat or Native",
        "**Chat** is throbac's view of the conversation: cards for permissions, folded steps, pins. **Native** is Claude Code's own screen, for anything the chat doesn't do. Switch any time; it's the same conversation.",
    ),
    (
        "sidebar-tabs",
        "The sidebar",
        "**Side quest** asks a question on the side without adding to the conversation. **Pins** keep snippets, **Notes** are notes per tab or workspace, **Assets** has the images, documents and links a chat used, and Docs lists the project's own docs. **›** hides it (Ctrl+Alt+B).",
    ),
    (
        "usage",
        "Usage",
        "Your 5-hour and weekly limits with their reset times, and how full this tab's context is. When a limit stops Claude mid-work, throbac continues the tab after the reset.",
    ),
    (
        "chat-input",
        "Ask Claude",
        "Type here: **/** for commands, **@** for files, Tab completes, ↑ brings back what you sent. Under it: the permission mode (Shift+Tab cycles it), the model and the effort.",
    ),
];

/// The welcome tour's last card.
const MORE: &[&str] = &[
    "**Command palette** (Ctrl+Shift+P): every action, searchable. **?** opens the guide with all the shortcuts.",
    "**Auto-continue after usage limits**: a tab the limit stopped gets a short prompt a minute after the reset. throbac keeps the PC awake while it runs (the screen still locks).",
    "**Split panes** (`Ctrl+\\`): a shell beside or below any tab, in its folder.",
    "**Find** (Ctrl+F) and **Go to line** (Ctrl+G) in a chat; **/rewind** takes the conversation or the code back; **/resume** opens any past session.",
    "**Viewer and editor**: click a text file's path in the chat or in Docs: `.md` is rendered, `.txt`, logs, config and code show as they are. Its header's **expand** button widens it over the window (Esc docks it again), **minimize** keeps it as a chip in the status line. Other files open where they are.",
    "**Voice input**: click the mic under a chat's input, or hold Space in it, and talk; the words go in at the cursor. Esc stops it and keeps them.",
    "**Pin or copy** any message (hover it); select text and right-click for more.",
    "**Resources**: CPU, RAM and GPU per workspace; click the meters for every process, with End process.",
    "**Idle tabs can sleep** to free memory (Settings → Claude tabs; off unless you turn it on); your next message wakes them with the whole conversation.",
    "**Notifications**: a sound and a mark on the tab when Claude needs you or finishes.",
    "**Updates**: an Update button at the right of the tab row when a new version is out, and What's new after it.",
    "**Settings** (Ctrl+,): themes, sounds, zoom, the permission mode new tabs start in, auto-continue.",
];

/// The pop-up, and the spotlight while one shows.
pub struct WhatsNew {
    releases: Vec<Release>,
    /// The changes with a demo, in order: (target, title, text, the points under it).
    demos: Vec<(String, String, String, Vec<Point>)>,
    /// The demos being shown, and which one is on.
    spot: Option<(Vec<usize>, usize)>,
    /// The welcome tour: on its last card, and that card's "Don't show this again".
    welcome: Option<Welcome>,
}

#[derive(Debug, Clone, Copy, Default)]
struct Welcome {
    last: bool,
    never_again: bool,
}

impl WhatsNew {
    /// What came since `seen` up to this build; None when there's nothing to show.
    pub fn since(seen: &str) -> Option<WhatsNew> {
        let all = whatsnew::parse(CHANGELOG);
        let releases: Vec<Release> = whatsnew::since(&all, seen, VERSION).into_iter().cloned().collect();
        Self::from(releases)
    }

    /// This version's entry (the palette's "What's new"); older ones when it has none.
    pub fn latest() -> Option<WhatsNew> {
        let all = whatsnew::parse(CHANGELOG);
        let mine = whatsnew::since(&all, "", VERSION);
        Self::from(if mine.is_empty() { all.into_iter().take(1).collect() } else { mine.into_iter().cloned().collect() })
    }

    fn from(releases: Vec<Release>) -> Option<WhatsNew> {
        if releases.is_empty() {
            return None;
        }
        // A change without a lead of its own is titled by its group ("Improved").
        let demos = releases
            .iter()
            .flat_map(|r| r.groups.iter())
            .flat_map(|g| g.items.iter().map(move |c| (g, c)))
            .filter_map(|(g, c)| {
                let (title, rest) = c.split();
                Some((c.show.clone()?, if title.is_empty() { g.title.clone() } else { title }, rest, c.points.clone()))
            })
            .collect();
        Some(WhatsNew { releases, demos, spot: None, welcome: None })
    }

    /// The welcome tour, from its first stop.
    pub fn welcome() -> WhatsNew {
        let demos: Vec<(String, String, String, Vec<Point>)> =
            WELCOME.iter().map(|(t, h, b)| (t.to_string(), h.to_string(), b.to_string(), Vec::new())).collect();
        WhatsNew { releases: Vec::new(), spot: Some(((0..demos.len()).collect(), 0)), demos, welcome: Some(Welcome::default()) }
    }

    /// The welcome tour, closing with "Don't show this again" ticked.
    pub fn welcome_done(&self) -> bool {
        self.welcome.is_some_and(|w| w.never_again)
    }

    pub fn is_welcome(&self) -> bool {
        self.welcome.is_some()
    }

    /// The part of the window the spotlight is on now.
    pub fn target(&self) -> Option<&str> {
        let (list, at) = self.spot.as_ref()?;
        self.demos.get(*list.get(*at)?).map(|d| d.0.as_str())
    }

    /// Carries out `m`; false when the pop-up is done with.
    pub fn update(&mut self, m: Msg) -> bool {
        match m {
            // The welcome tour closes from anywhere (Esc, a click outside, ×).
            Msg::Close if self.welcome.is_some() => false,
            Msg::Close => {
                if self.spot.take().is_some() {
                    return true;
                }
                false
            }
            Msg::Skip => {
                self.spot = None;
                if let Some(w) = &mut self.welcome {
                    w.last = true;
                }
                true
            }
            Msg::NeverAgain(on) => {
                if let Some(w) = &mut self.welcome {
                    w.never_again = on;
                }
                true
            }
            Msg::Show(n) if n < self.demos.len() => {
                self.spot = Some((vec![n], 0));
                true
            }
            Msg::Show(_) => true,
            Msg::Tour => {
                self.spot = (!self.demos.is_empty()).then(|| ((0..self.demos.len()).collect(), 0));
                true
            }
            Msg::Next => {
                if let Some((list, at)) = &mut self.spot {
                    *at += 1;
                    if *at >= list.len() {
                        self.spot = None;
                        // The welcome tour ends on its card.
                        if let Some(w) = &mut self.welcome {
                            w.last = true;
                        }
                    }
                }
                true
            }
        }
    }

    /// The pop-up, or (a demo on) the spotlight around `hole`, in a window `win` big.
    pub fn view(&self, win: iced::Size, hole: Option<Rectangle>) -> Element<'_, Message> {
        let wrap = |m: Msg| Message::WhatsNew(m);
        if let Some((list, at)) = &self.spot {
            let (_, title, body, points) = &self.demos[list[*at]];
            let last = *at + 1 >= list.len();
            let step = if list.len() > 1 { format!("{} of {}", at + 1, list.len()) } else { String::new() };
            let skip = self.welcome.map(|_| wrap(Msg::Skip));
            let next = if last && self.welcome.is_none() { "Done" } else { "Next" };
            return spotlight(win, hole, (title, body, points), &step, (wrap(Msg::Next), next), skip, wrap(Msg::Close));
        }
        if let Some(w) = self.welcome {
            return more(win, w.never_again);
        }
        let mut col = column![].spacing(14);
        let mut n = 0;
        for r in &self.releases {
            let head = row![
                text(format!("throbac {}", r.version)).size(15).font(Font { weight: Weight::Bold, ..UI_FONT }).color(p().strong),
                text(r.date.clone()).size(12).color(p().dim),
            ]
            .spacing(10)
            .align_y(Alignment::Center);
            let mut rel = column![head].spacing(8);
            for g in &r.groups {
                if !g.title.is_empty() {
                    rel = rel.push(text(g.title.clone()).size(11.5).font(Font { weight: Weight::Bold, ..UI_FONT }).color(p().mark));
                }
                for c in &g.items {
                    let show = c.show.is_some().then(|| {
                        let i = n;
                        n += 1;
                        i
                    });
                    rel = rel.push(change(c, show.map(|i| wrap(Msg::Show(i)))));
                }
            }
            col = col.push(rel);
        }
        let body = container(scrollable(container(col).padding(Padding { right: 14.0, ..Padding::ZERO })).height(Length::Shrink))
            .max_height((win.height - 220.0).max(160.0));
        let mut buttons = vec![modal::action("Close", wrap(Msg::Close), modal::Kind::Plain)];
        if !self.demos.is_empty() {
            buttons.push(modal::action("Show me around", wrap(Msg::Tour), modal::Kind::Primary));
        }
        let title = match self.releases.as_slice() {
            [one] => format!("What's new in throbac {}", one.version),
            _ => "What's new in throbac".to_owned(),
        };
        modal::sized_on(640.0_f32.min(win.width - 40.0), title, body.into(), buttons, wrap(Msg::Close))
    }
}

/// A change's points: each a dot (or its number), the icon its `<!-- icon: … -->` names, and its
/// text.
fn point_list<'a>(points: &[Point], size: f32) -> Element<'a, Message> {
    let mut col = column![].spacing(3);
    for pt in points {
        let mark = match pt.number {
            Some(n) => text(format!("{n}.")).size(size).font(Font { weight: Weight::Semibold, ..UI_FONT }).color(p().muted),
            None => text("◦").size(size).color(p().dim),
        };
        let mut line = row![container(mark).width(16)].spacing(4).align_y(Alignment::Center);
        if let Some((icon, colour)) = pt.icon.as_deref().and_then(named_icon) {
            line = line.push(crate::icons::icon(icon, size + 2.0, colour));
        }
        col = col.push(line.push(rich_text(spans(&pt.text)).size(size).line_height(1.45).width(Length::Fill)));
    }
    col.into()
}

/// The icons a changelog point can name (`<!-- icon: bolt -->`), in the colours the app draws
/// them in.
fn named_icon(name: &str) -> Option<(crate::icons::Icon, Color)> {
    use crate::icons::Icon;
    use termcode_core::workspace::Profile;
    let profile = |pr: Profile| (crate::profile_icon(pr), crate::profile_colour(pr));
    Some(match name {
        "checklist" | "standard" => profile(Profile::Standard),
        "dumbbell" | "heavy" => profile(Profile::Heavy),
        "book" | "research" => profile(Profile::Research),
        "bolt" | "tasking" => profile(Profile::Tasking),
        "cpu" => (Icon::Cpu, p().text),
        "ram" => (Icon::Ram, p().text),
        "gpu" => (Icon::Gpu, p().text),
        "vram" => (Icon::Vram, p().text),
        "expand" => (Icon::Expand, p().text),
        "pin" => (Icon::Pin, p().text),
        "sound" => (Icon::Sound, p().text),
        "muted" => (Icon::Muted, p().text),
        "loud" => (Icon::Loud, p().text),
        "search" => (Icon::Search, p().text),
        "folder" => (Icon::Folder, p().text),
        "globe" => (Icon::Globe, p().text),
        "tab" => (Icon::Tab, p().text),
        "grid" => (Icon::Grid, p().text),
        "list" => (Icon::List, p().text),
        "details" => (Icon::Details, p().text),
        "link" => (Icon::Link, p().text),
        "page" => (Icon::Page, p().text),
        "drop" => (Icon::Drop, p().text),
        "mic" => (Icon::Mic, p().text),
        _ => return None,
    })
}

/// One change: a dot, its text (bold and `code` kept), its points under it, and Show me when it
/// has a demo.
fn change<'a>(c: &Change, show: Option<Message>) -> Element<'a, Message> {
    let line: Element<'a, Message> = if c.points.is_empty() {
        rich_text(spans(&c.text)).size(13).line_height(1.5).width(Length::Fill).into()
    } else {
        column![rich_text(spans(&c.text)).size(13).line_height(1.5).width(Length::Fill), point_list(&c.points, 12.5)]
            .spacing(3)
            .width(Length::Fill)
            .into()
    };
    let mut r = row![text("•").size(13).color(p().dim), line].spacing(8).align_y(Alignment::Start);
    if let Some(m) = show {
        let b = button(text("Show me").size(11.5).font(Font { weight: Weight::Semibold, ..UI_FONT })).padding([2, 8]).on_press(m).style(
            |_, st| button::Style {
                background: Some(Background::Color(if st == button::Status::Hovered { p().hover } else { p().element })),
                text_color: p().strong,
                border: Border { color: p().mark, width: 1.0, radius: shape().control.into() },
                ..Default::default()
            },
        );
        r = r.push(b);
    }
    r.into()
}

/// Markdown's **bold** and `code` as spans; the rest plain.
fn spans<'a>(md: &str) -> Vec<Span<'a, (), Font>> {
    let mut out = Vec::new();
    let (mut bold, mut code) = (false, false);
    let mut cur = String::new();
    let flush = |cur: &mut String, out: &mut Vec<Span<'a, (), Font>>, bold: bool, code: bool| {
        if cur.is_empty() {
            return;
        }
        let s = std::mem::take(cur);
        let span = if code {
            Span::new(s).font(FONT).color(p().strong)
        } else if bold {
            Span::new(s).font(Font { weight: Weight::Bold, ..UI_FONT }).color(p().strong)
        } else {
            Span::new(s).font(UI_FONT).color(p().text)
        };
        out.push(span);
    };
    let chars: Vec<char> = md.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if !code && chars[i] == '\\' && i + 1 < chars.len() {
            cur.push(chars[i + 1]);
            i += 2;
            continue;
        }
        if !code && chars[i] == '*' && chars.get(i + 1) == Some(&'*') {
            flush(&mut cur, &mut out, bold, code);
            bold = !bold;
            i += 2;
            continue;
        }
        if chars[i] == '`' {
            flush(&mut cur, &mut out, bold, code);
            code = !code;
            i += 1;
            continue;
        }
        cur.push(chars[i]);
        i += 1;
    }
    flush(&mut cur, &mut out, bold, code);
    out
}

/// Everything dimmed but `hole` (still usable: clicks there go through), an accent edge round it
/// and a note beside it.
/// No `hole` (that part isn't on screen): all dimmed, the note in the middle.
#[allow(clippy::too_many_arguments)]
fn spotlight<'a>(
    win: iced::Size,
    hole: Option<Rectangle>,
    (title, body, points): (&str, &str, &[Point]),
    step: &str,
    (next, next_label): (Message, &'a str),
    skip: Option<Message>,
    close: Message,
) -> Element<'a, Message> {
    const W: f32 = 320.0;
    const H: f32 = 190.0;
    let hole = hole.unwrap_or(Rectangle { x: (win.width - W) / 2.0, y: (win.height - H) / 2.0, width: 0.0, height: 0.0 });
    let hole = Rectangle {
        x: hole.x.max(0.0),
        y: hole.y.max(0.0),
        width: hole.width.min(win.width - hole.x.max(0.0)),
        height: hole.height.min(win.height - hole.y.max(0.0)),
    };
    // Idle, not None: the layers under the scrim don't see the pointer (no hover there).
    let scrim =
        || {
            mouse_area(container(Space::new()).width(Length::Fill).height(Length::Fill).style(|_| container::Style {
                background: Some(Background::Color(Color { a: 0.84, ..Color::BLACK })),
                ..Default::default()
            }))
            .on_press(close.clone())
            .interaction(iced::mouse::Interaction::Idle)
        };
    let edge = container(Space::new()).width(hole.width).height(hole.height).style(move |_| container::Style {
        border: Border { color: p().mark, width: if hole.width > 0.0 { 2.0 } else { 0.0 }, radius: shape().surface.into() },
        ..Default::default()
    });
    let middle =
        row![container(scrim()).width(hole.x).height(hole.height), edge, container(scrim()).width(Length::Fill).height(hole.height)];
    let dim =
        column![container(scrim()).width(Length::Fill).height(hole.y), middle, container(scrim()).width(Length::Fill).height(Length::Fill)];
    // The note: beside the hole when there's room, else under it, else over it; no hole: the
    // middle.
    let (x, y) = if hole.width == 0.0 {
        (hole.x, hole.y)
    } else if hole.x >= W + 24.0 {
        (hole.x - W - 16.0, hole.y + 24.0)
    } else if win.width - (hole.x + hole.width) >= W + 24.0 {
        (hole.x + hole.width + 16.0, hole.y + 24.0)
    } else if win.height - (hole.y + hole.height) >= H + 24.0 {
        ((hole.x + 16.0).min(win.width - W - 8.0), hole.y + hole.height + 12.0)
    } else {
        ((hole.x + 16.0).min(win.width - W - 8.0), (hole.y - H - 12.0).max(8.0))
    };
    let mut note = column![text(title.to_owned()).size(15).font(Font { weight: Weight::Bold, ..UI_FONT }).color(p().strong)].spacing(6);
    if !body.is_empty() {
        note = note.push(rich_text(spans(body)).size(12.5).line_height(1.5));
    }
    if !points.is_empty() {
        note = note.push(point_list(points, 12.5));
    }
    let mut foot =
        row![text(step.to_owned()).size(11.5).color(p().dim), Space::new().width(Length::Fill)].align_y(Alignment::Center).spacing(8);
    if let Some(m) = skip {
        foot = foot.push(modal::action("Skip", m, modal::Kind::Plain));
    }
    foot = foot.push(modal::action(next_label, next, modal::Kind::Primary));
    note = note.push(foot);
    let card = container(note).width(W).padding(16).style(|_| container::Style {
        background: Some(Background::Color(p().panel)),
        border: Border { color: p().mark, width: 1.0, radius: shape().surface.into() },
        ..Default::default()
    });
    let placed =
        column![Space::new().height(y.clamp(8.0, (win.height - H - 30.0).max(8.0))), row![Space::new().width(x.max(8.0)), opaque(card)]];
    iced::widget::stack![dim, placed].into()
}

/// The welcome tour's last card: the rest of throbac, and "Don't show this again".
fn more<'a>(win: iced::Size, never_again: bool) -> Element<'a, Message> {
    let wrap = |m: Msg| Message::WhatsNew(m);
    let items = MORE.iter().map(|m| {
        let line = rich_text(spans(m)).size(13).line_height(1.5).width(Length::Fill);
        row![text("•").size(13).color(p().dim), line].spacing(8).into()
    });
    let list =
        container(scrollable(container(column(items).spacing(8)).padding(Padding { right: 14.0, ..Padding::ZERO })).height(Length::Shrink))
            .max_height((win.height - 260.0).max(160.0));
    let tick = iced::widget::checkbox(never_again)
        .label("Don't show this again")
        .on_toggle(|on| Message::WhatsNew(Msg::NeverAgain(on)))
        .size(14)
        .spacing(6)
        .text_size(12.5)
        .style(|_, st| {
            use iced::widget::checkbox;
            let checked = matches!(st, checkbox::Status::Active { is_checked: true } | checkbox::Status::Hovered { is_checked: true });
            let hover = matches!(st, checkbox::Status::Hovered { .. });
            checkbox::Style {
                background: Background::Color(if checked { p().fill } else { p().input }),
                icon_color: p().on_fill,
                border: Border {
                    color: if checked {
                        p().fill
                    } else if hover {
                        p().hover_edge
                    } else {
                        p().border_hi
                    },
                    width: 1.0,
                    radius: (shape().control / 2.0).into(),
                },
                text_color: Some(p().text),
            }
        });
    let body = column![list, tick].spacing(14);
    let buttons = vec![modal::action("Done", wrap(Msg::Close), modal::Kind::Primary)];
    modal::sized_on(640.0_f32.min(win.width - 40.0), "More in throbac".to_owned(), body.into(), buttons, wrap(Msg::Close))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The welcome tour: every stop in turn, then the card; Skip goes straight there; it closes
    /// from anywhere, remembering "Don't show this again" only when ticked.
    #[test]
    fn welcome_tour_runs_to_its_card() {
        let mut w = WhatsNew::welcome();
        let mut seen = vec![w.target().unwrap().to_owned()];
        while w.target().is_some() {
            assert!(w.update(Msg::Next));
            seen.extend(w.target().map(str::to_owned));
        }
        assert_eq!(seen, WELCOME.iter().map(|s| s.0).collect::<Vec<_>>());
        assert!(w.welcome.unwrap().last && !w.welcome_done());
        assert!(w.update(Msg::NeverAgain(true)));
        assert!(!w.update(Msg::Close), "Done closes it");
        assert!(w.welcome_done());

        let mut w = WhatsNew::welcome();
        assert!(w.update(Msg::Skip));
        assert_eq!(w.target(), None);
        assert!(!w.update(Msg::Close));
        assert!(!w.welcome_done(), "closed without ticking: it comes back");
        assert!(WhatsNew::latest().is_some_and(|n| !n.is_welcome()), "this build's changelog has an entry");
    }

    /// This build's entry: its demos, in order, with clean titles, and every icon marker known.
    #[test]
    fn this_version_has_its_demos() {
        let w = WhatsNew::since("1.8.0").unwrap();
        let demos: Vec<(&str, &str)> = w.demos.iter().map(|d| (d.0.as_str(), d.1.as_str())).collect();
        assert_eq!(
            demos,
            [
                ("tab-strip", "Sleep a tab, or keep it awake"),
                ("workspace-panel", "Move a tab into another workspace"),
                ("settings-profiles", "Workspace profiles reworked"),
                ("settings-claude", "A note suggesting throbac's MCP server"),
                ("settings-claude", "throbac's MCP server: Claude can find your notes, pins and assets"),
                ("workspace-files", "Files: the workspace's folder in the panel"),
                ("mcp", "MCP tab in the sidebar"),
                ("sidebar-tabs", "Choose and order the sidebar's tabs"),
                ("workspace-panel", "Workspace cards read as three parts"),
                ("notes", "Notes: \"+\" makes a note"),
                ("settings-profiles", "Workspace profiles as a table"),
                ("settings-alerts", "Settings: each setting's controls sit right under its words"),
                ("settings-about", "throbac is open source"),
                ("chat-input", "Send now for a message sent while Claude works"),
                ("chat-input", "Live token count while Claude works"),
                ("chat-input", "\"Other\" answers are typed on the question card"),
                ("settings-general", "Auto permission mode"),
                ("usage", "Usage limits in Native tabs"),
                ("settings-general", "Idle tabs no longer sleep by default"),
                ("assets", "Zoom in the image viewer"),
                ("settings-about", "termcode keeps a log"),
                ("settings-general", "The image store cleans up after itself"),
                ("settings-general", "Settings → General"),
                ("resources", "Resources sets the app apart from your workspaces"),
            ]
        );
        for d in &w.demos {
            assert!(!d.1.contains("<!--") && !d.2.contains("<!--"), "{d:?}");
        }
        for r in whatsnew::parse(CHANGELOG) {
            for c in r.groups.iter().flat_map(|g| &g.items).flat_map(|c| &c.points) {
                if let Some(name) = c.icon.as_deref() {
                    assert!(named_icon(name).is_some(), "{} uses an unknown icon {name}", r.version);
                }
            }
        }
    }

    #[test]
    fn code_keeps_its_backslash() {
        let t: String = spans("**Split** (`Ctrl+\\`) and a\\*b").iter().map(|s| s.text.to_string()).collect();
        assert_eq!(t, "Split (Ctrl+\\) and a*b");
    }
}
