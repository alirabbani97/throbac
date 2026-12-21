//! The small modal and the New workspace form in it.

use std::path::{Path, PathBuf};

use iced::font::Weight;
use iced::widget::{Space, button, column, container, mouse_area, opaque, row, text, text_input};
use iced::{Alignment, Background, Border, Color, Element, Font, Length, Padding};
use termcode_core::workspace::{self, Store};

use crate::theme::{p, shape};
use crate::{FONT, Message, UI_FONT};

pub const FOLDER_ID: &str = "new-workspace-folder";
pub const NAME_ID: &str = "new-workspace-name";

pub enum Kind {
    Plain,
    Primary,
    Danger,
}

/// A dialog button: Cancel (element fill), primary (white) or danger (#5a1d28, hover #7a2a37).
pub fn action(label: &str, on: Message, kind: Kind) -> Element<'_, Message> {
    action_maybe(label, Some(on), kind)
}

/// `action`, greyed out and inert while `on` is None.
pub fn action_maybe(label: &str, on: Option<Message>, kind: Kind) -> Element<'_, Message> {
    let bold = Font { weight: Weight::Bold, ..UI_FONT };
    button(text(label).size(12.5).font(if matches!(kind, Kind::Plain) { UI_FONT } else { bold }))
        .padding([6, 14])
        .on_press_maybe(on)
        .style(move |_, status| {
            let hover = status == button::Status::Hovered;
            let (bg, fg) = match kind {
                _ if status == button::Status::Disabled => (p().element, p().disabled),
                Kind::Plain => (if hover { p().hover } else { p().element }, p().text),
                Kind::Primary => (if hover { p().fill_hover } else { p().fill }, p().on_fill),
                Kind::Danger => (if hover { p().danger_hi } else { p().danger }, p().on_danger),
            };
            button::Style {
                background: Some(Background::Color(bg)),
                text_color: fg,
                border: Border { radius: shape().control.into(), ..Border::default() },
                shadow: Default::default(),
                snap: true,
            }
        })
        .into()
}

/// One segment: (icon and its colour, label, picked, on press).
pub type Segment<'a, M> = (Option<(crate::icons::Icon, Color)>, &'a str, bool, M);

/// A segmented selector: one joined row of equal buttons, the picked one filled (the profile
/// dialog, the New workspace form, Settings → Profiles). Each: (icon and its colour, label,
/// picked, on press); the picked one's icon takes the fill's text colour so it stays readable.
pub fn segmented<'a, M: Clone + 'a>(items: Vec<Segment<'a, M>>) -> Element<'a, M> {
    let n = items.len();
    let segments = items.into_iter().enumerate().flat_map(|(i, (icon, label, picked, on))| {
        let semibold = Font { weight: Weight::Semibold, ..UI_FONT };
        let words = text(label).size(12.5).font(if picked { semibold } else { UI_FONT }).wrapping(text::Wrapping::None);
        let inner: Element<'a, M> = match icon {
            Some((icon, colour)) => row![crate::icons::icon(icon, 12.0, if picked { p().on_fill } else { colour }), words]
                .spacing(6)
                .align_y(Alignment::Center)
                .into(),
            None => words.into(),
        };
        let b = button(container(inner).center_x(Length::Fill)).padding([6, 8]).width(Length::Fill).on_press(on).style(move |_, status| {
            let hover = status == button::Status::Hovered;
            let (bg, fg) = match (picked, hover) {
                (true, _) => (p().fill, p().on_fill),
                (false, true) => (p().hover, p().strong),
                (false, false) => (p().element, p().text),
            };
            button::Style {
                background: Some(Background::Color(bg)),
                text_color: fg,
                border: Border::default(),
                shadow: Default::default(),
                snap: true,
            }
        });
        // A 1 px line between two segments.
        let line = (i + 1 < n).then(|| container(Space::new()).width(1).height(Length::Fill).style(|_| fill(p().border_hi)).into());
        std::iter::once(Element::from(b)).chain(line)
    });
    container(row(segments).height(Length::Shrink))
        .padding(1)
        .clip(true)
        .style(|_| container::Style {
            border: Border { color: p().border_hi, width: 1.0, radius: shape().control.into() },
            ..fill(p().element)
        })
        .into()
}

/// The four profiles as a segmented row, each with its coloured icon (`segmented`).
pub fn profile_picker<'a, M: Clone + 'a>(picked: workspace::Profile, on: impl Fn(workspace::Profile) -> M) -> Element<'a, M> {
    segmented(
        workspace::Profile::ALL
            .iter()
            .map(|&x| (Some((crate::profile_icon(x), crate::profile_colour(x))), x.title(), x == picked, on(x)))
            .collect(),
    )
}

/// A profile's description, the same everywhere: who it is for, then what it sets as bullet rows
/// (`profile::who`, `profile::bullets`).
/// `with_icon`: its icon before the first line (the dialogs; Settings shows it on the name).
pub fn profile_blurb<'a, M: 'a>(profile: workspace::Profile, with_icon: bool) -> Element<'a, M> {
    let words = text(crate::profile::who(profile)).size(12.5).font(Font { weight: Weight::Semibold, ..UI_FONT }).color(p().text);
    let mut who = row![].spacing(7).align_y(Alignment::Center);
    if with_icon {
        who = who.push(crate::icons::icon(crate::profile_icon(profile), 13.0, crate::profile_colour(profile)));
    }
    let who = who.push(words);
    let rows = crate::profile::bullets(profile)
        .iter()
        .map(|b| row![text("•").size(12).color(p().dim), text(*b).size(12).line_height(1.4).color(p().muted)].spacing(7).into());
    column![who, column(rows).spacing(2).padding(Padding { left: 4.0, ..Padding::ZERO })].spacing(4).into()
}

/// The width of the profiles table's first column (the settings' names).
const FEATURE_W: f32 = 150.0;

/// The profiles table (Settings → Workspace profiles, the profile dialog): a column per profile
/// with what it's for above its header, a row per setting it changes (`profile::table`), and the
/// picked one's summary below. `on` gives what clicking a header sends (None: not clickable).
pub fn profile_table<'a, M: Clone + 'a>(
    picked: workspace::Profile,
    globals: crate::profile::Globals,
    on: impl Fn(workspace::Profile) -> Option<M>,
) -> Element<'a, M> {
    use workspace::Profile;
    let semibold = Font { weight: Weight::Semibold, ..UI_FONT };
    let heads = Profile::ALL.map(|x| {
        let is = x == picked;
        let tags = text(crate::profile::tags(x).join(" · ")).size(11).color(p().dim).center().width(Length::Fill);
        let label = row![
            crate::icons::icon(crate::profile_icon(x), 12.0, if is { p().on_fill } else { crate::profile_colour(x) }),
            text(x.title()).size(12.5).font(if is { semibold } else { UI_FONT }).wrapping(text::Wrapping::None),
        ]
        .spacing(6)
        .align_y(Alignment::Center);
        let head = button(container(label).center_x(Length::Fill)).padding([6, 8]).width(Length::Fill).on_press_maybe(on(x)).style(
            move |_, status| {
                let (bg, fg) = match (is, status) {
                    (true, _) => (p().fill, p().on_fill),
                    (false, button::Status::Hovered) => (p().hover, p().strong),
                    _ => (p().element, p().text),
                };
                button::Style {
                    background: Some(Background::Color(bg)),
                    text_color: fg,
                    border: Border { color: p().border_hi, width: 1.0, radius: shape().control.into() },
                    ..button::Style::default()
                }
            },
        );
        column![container(tags).height(30).align_y(Alignment::End), head].spacing(4).width(Length::Fill).into()
    });
    let mut table = column![row![Space::new().width(FEATURE_W)].extend(heads).spacing(6)].spacing(0);
    for (name, cells) in crate::profile::table(globals) {
        let cells = Profile::ALL.into_iter().zip(cells).map(|(x, (words, follows))| {
            let colour = if follows {
                p().dim
            } else if x == picked {
                p().strong
            } else {
                p().text
            };
            container(text(words).size(12).line_height(1.35).color(colour).center().width(Length::Fill))
                .padding([7, 4])
                .width(Length::Fill)
                .style(move |_| if x == picked { fill(p().element) } else { container::Style::default() })
                .into()
        });
        let line = row![container(text(name).size(12).color(p().muted)).width(FEATURE_W).padding([7, 0])]
            .extend(cells)
            .spacing(6)
            .align_y(Alignment::Center);
        table = table.push(line).push(container(Space::new()).width(Length::Fill).height(1).style(|_| fill(p().border)));
    }
    let who = row![
        crate::icons::icon(crate::profile_icon(picked), 13.0, crate::profile_colour(picked)),
        text(format!("{}: {}", picked.title(), crate::profile::who(picked))).size(12.5).font(semibold).color(p().text),
    ]
    .spacing(7)
    .align_y(Alignment::Center);
    let notes = ["Grey values follow Settings", "Workspace overrides (set in its header or ⋯ menu) still win"]
        .map(|n| row![text("•").size(12).color(p().dim), text(n).size(12).color(p().muted)].spacing(7).into());
    column![table, column![who, column(notes).spacing(2)].spacing(6)].spacing(14).into()
}

/// The small modal, 520 wide: a 24/600 title band with × over a bottom border, the body, then the
/// buttons right-aligned. Clicks on the scrim cancel; clicks on the box don't.
pub fn small<'a>(title: String, body: Element<'a, Message>, buttons: Vec<Element<'a, Message>>) -> Element<'a, Message> {
    sized(520.0, title, body, buttons)
}

/// `small` at another width (780 for the medium one).
pub fn sized<'a>(width: f32, title: String, body: Element<'a, Message>, buttons: Vec<Element<'a, Message>>) -> Element<'a, Message> {
    sized_on(width, title, body, buttons, Message::Cancel)
}

/// `sized`, with × and the scrim sending `close` (a dialog with its own Esc handling).
pub fn sized_on<'a>(
    width: f32,
    title: String,
    body: Element<'a, Message>,
    buttons: Vec<Element<'a, Message>>,
    close: Message,
) -> Element<'a, Message> {
    framed(width, None, title, body, buttons, Some(close))
}

/// `sized_on` at a fixed height too (a big pop-up, as Resources): the body fills what the title
/// and buttons leave.
pub fn large<'a>(
    width: f32,
    height: f32,
    title: String,
    body: Element<'a, Message>,
    buttons: Vec<Element<'a, Message>>,
    close: Message,
) -> Element<'a, Message> {
    framed(width, Some(height), title, body, buttons, Some(close))
}

/// `sized` with no ×, and a click on the scrim does nothing: only its buttons answer it.
pub fn must_answer<'a>(width: f32, title: String, body: Element<'a, Message>, buttons: Vec<Element<'a, Message>>) -> Element<'a, Message> {
    framed(width, None, title, body, buttons, None)
}

fn framed<'a>(
    width: f32,
    height: Option<f32>,
    title: String,
    body: Element<'a, Message>,
    buttons: Vec<Element<'a, Message>>,
    close: Option<Message>,
) -> Element<'a, Message> {
    let close_x: Element<'a, Message> = match close.clone() {
        Some(close) => button(text("×").size(20))
            .padding([0, 6])
            .on_press(close)
            .style(|_, status| button::Style {
                background: None,
                text_color: if status == button::Status::Hovered { p().strong } else { p().dim },
                ..button::Style::default()
            })
            .into(),
        None => Space::new().into(),
    };
    let title = text(title).size(24).font(Font { weight: Weight::Semibold, ..UI_FONT }).color(p().strong);
    let head = row![title, Space::new().width(Length::Fill), close_x].align_y(Alignment::Center).padding(Padding {
        top: 22.0,
        right: 24.0,
        bottom: 14.0,
        left: 24.0,
    });
    let rule = container(Space::new()).width(Length::Fill).height(1).style(|_| fill(p().border));
    let buttons = row![Space::new().width(Length::Fill)].extend(buttons).spacing(8);
    let body = container(column![body, buttons].spacing(16).height(if height.is_some() { Length::Fill } else { Length::Shrink }))
        .padding(Padding { top: 18.0, right: 24.0, bottom: 22.0, left: 24.0 });
    let card = container(column![head, rule, body]).width(width).height(height.map_or(Length::Shrink, Length::Fixed)).style(|_| {
        container::Style { border: Border { color: p().border_hi, width: 1.0, radius: shape().surface.into() }, ..fill(p().panel) }
    });
    // Holds the pointer, so nothing under the dialog opens its tooltip over it.
    let scrim =
        mouse_area(container(opaque(card)).center(Length::Fill).style(|_| fill(p().scrim))).interaction(iced::mouse::Interaction::Idle);
    match close {
        Some(close) => scrim.on_press(close).into(),
        None => opaque(scrim),
    }
}

/// Confirm body text, UI 13/1.6.
pub fn body(s: String) -> Element<'static, Message> {
    text(s).size(13).line_height(1.6).color(p().muted).into()
}

/// The New workspace form.
#[derive(Debug, Default)]
pub struct NewWorkspace {
    pub folder: String,
    pub name: String,
    /// The user typed a name; it no longer follows the folder.
    named: bool,
    /// Completions for the folder, and whether each is already a workspace.
    matches: Vec<(String, bool)>,
    highlight: Option<usize>,
    pub error: Option<String>,
    /// The profile it gets (Standard unless picked).
    pub profile: workspace::Profile,
}

pub fn home() -> PathBuf {
    termcode_core::platform::home().unwrap_or_default()
}

impl NewWorkspace {
    pub fn set_folder(&mut self, folder: String, store: &Store) {
        let home = home();
        self.matches = workspace::folder_matches(&folder, &home, 6)
            .into_iter()
            .map(|m| {
                let taken = store.workspace_at(&workspace::expand(&m, &home)).is_some();
                (m, taken)
            })
            .collect();
        self.highlight = None;
        self.error = None;
        if !self.named {
            self.name = store.free_name(&workspace::folder_name(&folder));
        }
        self.folder = folder;
    }

    pub fn set_name(&mut self, name: String) {
        self.named = !name.is_empty();
        self.name = name;
        self.error = None;
    }

    /// Tab: the highlighted row, else the longest common prefix, else the first match.
    pub fn complete(&mut self, store: &Store) {
        let pick = match self.highlight {
            Some(i) => self.matches.get(i).map(|m| m.0.clone()),
            None => {
                let all: Vec<String> = self.matches.iter().map(|m| m.0.clone()).collect();
                let common = workspace::common_prefix(&all);
                if common.len() > self.folder.len() { Some(common) } else { all.first().cloned() }
            }
        };
        if let Some(p) = pick {
            self.set_folder(p, store);
        }
    }

    /// ↑ / ↓ over the matches.
    pub fn step(&mut self, down: bool) {
        let n = self.matches.len();
        if n == 0 {
            return;
        }
        self.highlight = Some(match (self.highlight, down) {
            (None, true) => 0,
            (None, false) => n - 1,
            (Some(i), true) => (i + 1) % n,
            (Some(i), false) => (i + n - 1) % n,
        });
    }

    /// Enter in the folder field takes the highlighted row; false means create.
    pub fn take_highlight(&mut self, store: &Store) -> bool {
        let Some(m) = self.highlight.and_then(|i| self.matches.get(i)).map(|m| m.0.clone()) else { return false };
        self.set_folder(m, store);
        true
    }

    /// `browsing`: the folder picker is open (Browse… waits for it).
    pub fn view<'a>(&'a self, store: &'a Store, browsing: bool) -> Element<'a, Message> {
        let home = home();
        let label = |s: &'a str| text(s).size(10).font(Font { weight: Weight::Bold, ..UI_FONT }).color(p().dim);
        let folder = text_input("~/code/…", &self.folder)
            .id(FOLDER_ID)
            .on_input(Message::NewWsFolder)
            .on_submit(Message::NewWsSubmit)
            .font(FONT)
            .size(13)
            .padding([7, 10])
            .style(field);
        // Browse…: the desktop's own folder picker (pick_folder in main.rs).
        // One picker at a time: it is its own window, and throbac can't hold it in front.
        let browse =
            if browsing { action_maybe("Browsing…", None, Kind::Plain) } else { action("Browse…", Message::NewWsBrowse, Kind::Plain) };
        let folder = row![folder, browse].spacing(6).align_y(Alignment::Center);
        let mut col = column![label("FOLDER"), folder].spacing(6);
        if !self.matches.is_empty() {
            let rows = self.matches.iter().enumerate().map(|(i, (m, taken))| {
                let on = Some(i) == self.highlight;
                let fg = if on { p().on_picked } else { p().muted };
                let tag = if *taken { "workspace" } else { "" };
                button(row![
                    text(m.as_str()).font(FONT).size(12).color(fg),
                    Space::new().width(Length::Fill),
                    text(tag).size(11).color(if on { p().on_picked } else { p().dim })
                ])
                .padding([3, 10])
                .width(Length::Fill)
                .on_press(Message::NewWsPick(m.clone()))
                .style(move |_, status| button::Style {
                    // The list's element fill is the box behind the rows.
                    background: if on {
                        Some(Background::Color(p().picked))
                    } else {
                        (status == button::Status::Hovered).then_some(Background::Color(p().hover))
                    },
                    text_color: fg,
                    border: Border { radius: shape().row.into(), ..Border::default() },
                    ..button::Style::default()
                })
                .into()
            });
            let list = container(column(rows)).padding(shape().inset / 2.0).style(|_| container::Style {
                border: Border { radius: shape().control.into(), ..Border::default() },
                ..fill(p().element)
            });
            col = col.push(list);
        }
        // Several workspaces may share a folder: say so, and allow it.
        if let Some(w) =
            (!self.folder.trim().is_empty()).then(|| store.workspace_at(&workspace::expand(self.folder.trim(), &home))).flatten()
        {
            col = col.push(text(format!("Also the folder of {}.", w.name)).size(12).color(p().muted));
        }
        let hint = if cfg!(windows) {
            "Type a folder (C:\\… or ~\\…) · Tab completes · Browse… picks one · Enter creates"
        } else {
            "Tab completes folders under ~ · Browse… picks one · Enter creates"
        };
        col = col.push(text(hint).size(11).color(p().dim));
        let recent = store.recent_folders();
        if !recent.is_empty() {
            let rows = recent.into_iter().map(|p| recent_row(store, p, &home));
            col = col.push(Space::new().height(6)).push(label("RECENT FOLDERS")).push(column(rows));
        }
        let name = text_input("defaults to the folder's name", &self.name)
            .id(NAME_ID)
            .on_input(Message::NewWsName)
            .on_submit(Message::NewWsCreate)
            .size(13)
            .padding([7, 10])
            .style(field);
        col = col.push(Space::new().height(6)).push(label("NAME")).push(name);
        // Its profile: a preset bundle of its settings (also in its menu later).
        let profiles = profile_picker(self.profile, Message::NewWsProfile);
        col = col.push(Space::new().height(6)).push(label("PROFILE")).push(profiles);
        col = col.push(profile_blurb(self.profile, true));
        col = col.push(text("Opens with one shell tab in that folder. Add a Claude tab from + in the tab row.").size(12).color(p().dim));
        if let Some(e) = &self.error {
            col = col.push(text(e.as_str()).font(FONT).size(12).color(p().err));
        }
        col.into()
    }
}

/// A recent folder, tagged when it's already a workspace's.
fn recent_row<'a>(store: &Store, path: PathBuf, home: &Path) -> Element<'a, Message> {
    let shown = workspace::tilde(&path, home);
    let taken = store.workspace_at(&path).map(|w| format!("also the folder of {}", w.name));
    let fg = p().muted;
    // Long paths end in "…" so the tag stays on one line: the 472 px body, Mono 12 at 7.2 px a
    // char, the tag at about 5.6 px a char.
    let tag_px = taken.as_ref().map_or(0.0, |t| t.chars().count() as f32 * 5.6 + 12.0);
    let path = container(text(end_ellipsis(&shown, ((472.0 - tag_px) / 7.2) as usize)).font(FONT).size(12).wrapping(text::Wrapping::None))
        .width(Length::Fill)
        .clip(true);
    button(row![path, text(taken.clone().unwrap_or_default()).size(11).wrapping(text::Wrapping::None)].spacing(12))
        .padding([3, 0])
        .width(Length::Fill)
        .on_press(Message::NewWsRecent(shown))
        .style(move |_, status| button::Style {
            background: None,
            text_color: if status == button::Status::Hovered { p().strong } else { fg },
            ..button::Style::default()
        })
        .into()
}

/// `s` cut to `max` chars, ending in "…" when cut.
fn end_ellipsis(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_owned();
    }
    s.chars().take(max.saturating_sub(1)).chain(['…']).collect()
}

/// A text field: the theme's input fill, a 1px border, the mark colour when focused.
fn field(theme: &iced::Theme, status: text_input::Status) -> text_input::Style {
    let focused = matches!(status, text_input::Status::Focused { .. });
    text_input::Style {
        background: Background::Color(p().input),
        border: Border { color: if focused { p().mark } else { p().border_hi }, width: 1.0, radius: shape().control.into() },
        value: p().strong,
        placeholder: p().placeholder_faint,
        selection: p().selection[0],
        ..text_input::default(theme, status)
    }
}

fn fill(c: Color) -> container::Style {
    container::Style { background: Some(Background::Color(c)), ..Default::default() }
}
