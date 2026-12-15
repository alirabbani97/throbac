//! The viewer (markdown rendered, other text as it is) and the
//! `file:line` peek, what `open::Action::View` and `open::Action::Peek` hand back.
//!
//! Both draw their body with the chat's own `ChatView` over a Block (`chat::Source::Block`), so
//! selection, copy and link clicks are the chat's. Their chrome has its own `Msg`; `view` maps it
//! into the app's `Message` with `wrap`. File handling (reading, the window of lines, saving,
//! dirty tracking) lives in termcode_chat::doc.

use std::path::{Path, PathBuf};

use iced::font::Weight;
use iced::keyboard;
use iced::widget::{Column, Space, button, column, container, mouse_area, opaque, row, stack, text, text_editor, text_input};
use iced::{Alignment, Background, Border, Color, Element, Font, Length, Padding};
use termcode_chat::doc::{self, Doc, SaveError, Window};
use termcode_chat::notes;
use termcode_chat::open::{self, Editor};

use crate::chat::{ChatView, Pane, Source};
use crate::icons::Icon;
use crate::terminal::FONT;
use crate::theme::{p, shape};
use crate::{Message, UI_FONT};

/// The markdown panel's editor id (focused on Edit).
pub const EDITOR_ID: &str = "markdown-panel-editor";
/// "Save to project…"'s name box.
pub const NAME_ID: &str = "markdown-panel-save-name";

/// The read-only inputs both panels need.
pub struct Ctx {
    /// OS scaling × zoom.
    pub scale: f32,
    /// False while a dialog is open.
    pub keys: bool,
    /// `editor` from config.toml (None: the first found).
    pub editor: Option<Editor>,
}

/// What the app must do.
#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    None,
    /// Drop the panel.
    Close,
    Toast {
        title: String,
        body: String,
    },
    /// Reveal in the file manager, or open in the editor: the app's usual open action.
    Open(open::Action),
    /// The ▾ menu picked an editor: set `editor` in config.toml and save it.
    SetEditor(Editor),
    /// Focus `EDITOR_ID`.
    FocusEditor,
    /// Focus `NAME_ID`.
    FocusName,
    /// A note's first line changed: its new title, for the Notes list.
    NoteTitle {
        id: String,
        title: String,
    },
    /// A note was saved into the project: that file is the note now.
    NoteMoved {
        id: String,
        path: PathBuf,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    #[default]
    Preview,
    Edit,
}

/// A question the markdown panel is asking (drawn by `dialog`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ask {
    /// Unsaved edits and a close (or another file) was asked for.
    Close,
    /// The file changed on disk since it was opened; Save would overwrite it.
    Overwrite,
    /// A note's "Save to project…": the name box.
    SaveTo,
    /// The note looks like it holds a key or token (what, said for the warning).
    Secret(&'static str),
}

/// A note open in the panel: saved as you type, titled by its first line.
struct NoteMode {
    id: String,
    title: String,
    /// Where "Save to project…" saves: the tab's folder.
    folder: PathBuf,
    /// The text is throbac's copy (not yet saved into a project).
    own: bool,
    /// Why the last save failed, until one works.
    error: Option<String>,
    /// The name box, and why that name can't be used.
    name: String,
    name_error: Option<String>,
}

/// Where the viewer shows: docked beside the main area, wide over the window, or
/// minimized to a chip in the status line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Place {
    #[default]
    Docked,
    Wide,
    Min,
}

/// The viewer: one text file, Preview (View for text that isn't markdown) or Edit; only its
/// start, read-only, when it is too big to hold whole.
pub struct MdPanel {
    pub doc: Doc,
    /// Rendered as markdown (else shown as it is, lines numbered).
    markdown: bool,
    pub mode: Mode,
    pub place: Place,
    editor: text_editor::Content,
    pane: Pane,
    menu: bool,
    ask: Option<Ask>,
    note: Option<NoteMode>,
    /// What the header folded into ▾ at its last layout (`md_fold`); the menu reads it.
    fold: std::cell::Cell<u8>,
}

#[derive(Debug, Clone)]
pub enum MdMsg {
    Mode(Mode),
    Edit(text_editor::Action),
    Save,
    Menu,
    Reveal,
    OpenEditor,
    Revert,
    /// × or Esc: closes, or asks first when there are unsaved edits. Wide: docks it again.
    Close,
    /// Expand (wide over the window), Dock (back beside the main area), Minimize (a chip).
    Place(Place),
    // The dialog's buttons.
    SaveAndClose,
    Discard,
    Overwrite,
    Cancel,
    // A note's "Save to project…".
    SaveTo,
    SaveName(String),
    SaveToGo,
    SaveAnyway,
}

impl MdPanel {
    /// Opens `path`; `Err` is the toast text (too big, not text, unreadable).
    pub fn open(path: &Path) -> Result<MdPanel, String> {
        let doc = Doc::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(MdPanel {
            editor: text_editor::Content::with_text(&doc.text),
            markdown: open::is_markdown(path),
            doc,
            mode: Mode::Preview,
            place: Place::Docked,
            pane: Pane::new(),
            menu: false,
            ask: None,
            note: None,
            fold: Default::default(),
        })
    }

    /// Opens note `id` (its text at `path`; `own`: throbac's copy, not a project file): Edit
    /// when it's empty, else Preview. `folder` is where "Save to project…" saves.
    pub fn note(path: &Path, id: String, own: bool, folder: PathBuf) -> Result<MdPanel, String> {
        let mut p = MdPanel::open(path)?;
        if p.doc.text.trim().is_empty() {
            p.mode = Mode::Edit;
        }
        p.note = Some(NoteMode { id, title: notes::title(&p.doc.text), folder, own, error: None, name: String::new(), name_error: None });
        Ok(p)
    }

    /// The note shown, if it is one.
    pub fn note_id(&self) -> Option<&str> {
        self.note.as_ref().map(|n| n.id.as_str())
    }

    /// A dialog is showing (Esc should answer it with Cancel).
    pub fn asking(&self) -> bool {
        self.ask.is_some()
    }

    pub fn update(&mut self, msg: MdMsg) -> Effect {
        if !matches!(msg, MdMsg::Menu) {
            self.menu = false;
        }
        match msg {
            // Only the start of a big file is open: never edited (a save would cut it short).
            MdMsg::Mode(Mode::Edit) if self.doc.cut.is_some() => {}
            MdMsg::Mode(m) => {
                self.mode = m;
                if m == Mode::Edit {
                    return Effect::FocusEditor;
                }
                self.pane.invalidate();
            }
            MdMsg::Edit(a) => {
                let edit = a.is_edit();
                self.editor.perform(a);
                if edit {
                    self.doc.text = editor_text(&self.editor, &self.doc.text);
                    if self.note.is_some() {
                        return self.save(false, false);
                    }
                }
            }
            MdMsg::Save if self.doc.cut.is_some() => {}
            MdMsg::Save => return self.save(false, false),
            MdMsg::SaveTo => {
                let Some(n) = &mut self.note else { return Effect::None };
                let stem: String = n.title.chars().map(|c| if c.is_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).collect();
                let stem = stem.split('-').filter(|w| !w.is_empty()).collect::<Vec<_>>().join("-");
                n.name = format!("{}.md", if stem.is_empty() { "note" } else { &stem });
                n.name_error = None;
                self.ask = Some(Ask::SaveTo);
                return Effect::FocusName;
            }
            MdMsg::SaveName(s) => {
                if let Some(n) = &mut self.note {
                    (n.name, n.name_error) = (s, None);
                }
            }
            MdMsg::SaveToGo => match notes::secret(&self.doc.text) {
                Some(what) => self.ask = Some(Ask::Secret(what)),
                None => return self.save_to_project(),
            },
            MdMsg::SaveAnyway => return self.save_to_project(),
            MdMsg::Menu => self.menu = !self.menu,
            MdMsg::Reveal => return Effect::Open(open::Action::Reveal(self.doc.path.clone())),
            MdMsg::OpenEditor => return Effect::Open(open::Action::Editor(self.doc.path.clone(), 1)),
            MdMsg::Revert => {
                self.doc.revert();
                self.reload_editor();
            }
            MdMsg::Close if self.doc.dirty() => self.ask = Some(Ask::Close),
            MdMsg::Close if self.place == Place::Wide => self.place = Place::Docked,
            MdMsg::Close => return Effect::Close,
            MdMsg::Place(p) => {
                self.place = p;
                self.menu = false;
            }
            MdMsg::SaveAndClose => return self.save(false, true),
            MdMsg::Discard => return Effect::Close,
            MdMsg::Overwrite => return self.save(true, false),
            MdMsg::Cancel => self.ask = None,
        }
        Effect::None
    }

    /// Saves. A note: a failure shows in the header (every edit tries again), and a new title
    /// goes to the Notes list.
    fn save(&mut self, force: bool, close: bool) -> Effect {
        self.ask = None;
        let r = self.doc.save(force);
        if let Some(n) = &mut self.note {
            n.error = match &r {
                Err(SaveError::Io(e)) => Some(e.to_string()),
                _ => None,
            };
        }
        match r {
            Ok(()) if close => Effect::Close,
            Ok(()) => match &mut self.note {
                Some(n) if notes::title(&self.doc.text) != n.title => {
                    n.title = notes::title(&self.doc.text);
                    Effect::NoteTitle { id: n.id.clone(), title: n.title.clone() }
                }
                _ => Effect::None,
            },
            Err(SaveError::Changed) => {
                self.ask = Some(Ask::Overwrite);
                Effect::None
            }
            Err(SaveError::Io(_)) if self.note.is_some() => Effect::None,
            Err(SaveError::Io(e)) => Effect::Toast { title: "Not saved".into(), body: format!("{}: {e}", self.doc.path.display()) },
        }
    }

    /// Writes the note into its folder under the name typed (never over a file), then the note is
    /// that file and throbac's copy goes.
    fn save_to_project(&mut self) -> Effect {
        let Some(n) = &mut self.note else { return Effect::None };
        let name = n.name.trim();
        if name.is_empty() || name.contains('/') || name == "." || name == ".." {
            n.name_error = Some("Type a file name (no folders).".into());
            self.ask = Some(Ask::SaveTo);
            return Effect::FocusName;
        }
        let dest = n.folder.join(name);
        // Only throbac's own copy goes; a project file the note already was stays.
        match notes::to_project(&self.doc.text, n.own.then_some(self.doc.path.as_path()), &dest) {
            Ok(()) => match Doc::open(&dest) {
                Ok(d) => {
                    self.ask = None;
                    self.doc = d;
                    n.own = false;
                    Effect::NoteMoved { id: n.id.clone(), path: dest }
                }
                Err(e) => Effect::Toast { title: "Saved, but can't open it".into(), body: format!("{}: {e}", dest.display()) },
            },
            Err(e) => {
                n.name_error = Some(if e.kind() == std::io::ErrorKind::AlreadyExists {
                    format!("{name} already exists there.")
                } else {
                    e.to_string()
                });
                self.ask = Some(Ask::SaveTo);
                Effect::FocusName
            }
        }
    }

    fn reload_editor(&mut self) {
        self.editor = text_editor::Content::with_text(&self.doc.text);
        self.pane.invalidate();
    }

    /// The panel (header and body). The app sizes it: 46% of the main area.
    /// What the header calls it: a note's title, else the file's short path.
    pub fn name(&self) -> String {
        match &self.note {
            Some(n) if n.title.is_empty() => "Untitled note".to_owned(),
            Some(n) => n.title.clone(),
            None => short_path(&self.doc.path),
        }
    }

    pub fn view<'a>(&'a self, ctx: &Ctx, wrap: fn(MdMsg) -> Message) -> Element<'a, Message> {
        let name = self.name();
        // Never silent: a failed save says why until one works.
        let state = match &self.note {
            Some(NoteMode { error: Some(e), .. }) => Some((format!("Not saved: {e}"), p().warn)),
            _ if self.doc.dirty() => Some(("● unsaved".to_owned(), p().warn)),
            Some(_) => Some(("Saved".to_owned(), p().dim)),
            None => None,
        };
        let seg = |label: &'static str, m: Mode| {
            let on = self.mode == m;
            button(text(label).size(11.5).font(Font { weight: Weight::Semibold, ..UI_FONT }))
                .padding([3, 10])
                .on_press(MdMsg::Mode(m))
                .style(move |_, _| button::Style {
                    background: on.then_some(Background::Color(p().raised)),
                    text_color: if on { p().strong } else { p().muted },
                    border: (if on { edge(p().mark) } else { Border::default() }).rounded(shape().control),
                    ..button::Style::default()
                })
        };
        let editor_name =
            open::editor_launch(ctx.editor, &self.doc.path, 1).map_or_else(|_| "editor".to_owned(), |l| l.editor.title().to_owned());
        let note = self.note.is_some();
        // Only a big file's start: no Edit, no Save.
        let read_only = self.doc.cut.is_some();
        let shown = if self.markdown { "Preview" } else { "View" };
        // Laid out at the header's width: the name and state are cut with "…", and what doesn't
        // fit folds into ▾ (the switch, then Save), so × is always on screen.
        let head = iced::widget::responsive(move |size| {
            let room = size.width - 26.0; // padding 18 + 8
            let fold = if read_only { 2 } else { md_fold(room, note) };
            self.fold.set(fold);
            let mut controls = vec![];
            if fold == 0 {
                controls.push(
                    container(row![seg(shown, Mode::Preview), seg("Edit", Mode::Edit)])
                        .style(|_| container::Style { border: edge(p().border_hi).rounded(shape().control), ..Default::default() })
                        .into(),
                );
            }
            // A note saves as you type: no Save button.
            controls.push(if note || fold == 2 {
                cta("▾", MdMsg::Menu)
            } else {
                row![cta("Save", MdMsg::Save), cta("▾", MdMsg::Menu)].spacing(1).into()
            });
            // Expand or dock, minimize, then ×.
            let wide = self.place == Place::Wide;
            controls
                .push(icon_x(if wide { Icon::Dock } else { Icon::Expand }, MdMsg::Place(if wide { Place::Docked } else { Place::Wide })));
            controls.push(icon_x(Icon::Minimize, MdMsg::Place(Place::Min)));
            controls.push(close_x(MdMsg::Close));
            // UI 14 semibold is about 7.5 px a char, UI 11 about 6.3.
            let mut left = (room - md_controls(fold, note || read_only) - 10.0).max(0.0);
            let mut title = row![].spacing(10).align_y(Alignment::Center);
            let state = state.as_ref().map(|(s, c)| {
                let w = (s.chars().count() as f32 * 6.3).min(left * 0.5);
                left -= w + 10.0;
                text(crate::sidebar::ellipsize_end(s, (w / 6.3) as usize))
                    .size(11)
                    .font(Font { weight: Weight::Semibold, ..UI_FONT })
                    .color(*c)
                    .wrapping(text::Wrapping::None)
            });
            title = title.push(
                text(crate::sidebar::ellipsize_end(&name, (left / 7.5) as usize))
                    .size(14)
                    .font(Font { weight: Weight::Semibold, ..UI_FONT })
                    .color(p().strong)
                    .wrapping(text::Wrapping::None),
            );
            if let Some(s) = state {
                title = title.push(s);
            }
            let r = row![container(title).width(Length::Fill).clip(true)].extend(controls).spacing(10).align_y(Alignment::Center);
            container(r).padding(Padding { top: 6.0, right: 8.0, bottom: 6.0, left: 18.0 }).width(Length::Fill).into()
        })
        .height(Length::Shrink);
        let chrome: Element<'a, Message> = Element::from(column![head, hrule()]).map(wrap);
        let menu = self.menu.then(|| {
            // What the header folded, first.
            let fold = self.fold.get();
            let mut items = column![];
            if fold >= 1 && !read_only {
                let mark = |m: Mode, s: &str| format!("{}{s}", if self.mode == m { "✔ " } else { "   " });
                items = items
                    .push(menu_row(mark(Mode::Preview, shown), Some(MdMsg::Mode(Mode::Preview))))
                    .push(menu_row(mark(Mode::Edit, "Edit"), Some(MdMsg::Mode(Mode::Edit))));
            }
            if fold == 2 && !note && !read_only {
                items = items.push(menu_row("Save".into(), Some(MdMsg::Save)));
            }
            let items = if note {
                items
                    .push(menu_row("Save to project…".into(), Some(MdMsg::SaveTo)))
                    .push(menu_row("Show in file manager".into(), Some(MdMsg::Reveal)))
                    .push(menu_row(format!("Open in {editor_name}"), Some(MdMsg::OpenEditor)))
            } else {
                items
                    .push(menu_row("Show in file manager".into(), Some(MdMsg::Reveal)))
                    .push(menu_row(format!("Open in {editor_name}"), Some(MdMsg::OpenEditor)))
                    .push(menu_row("Revert unsaved changes".into(), self.doc.dirty().then_some(MdMsg::Revert)))
            };
            dropdown(items).map(wrap)
        });
        let body: Element<'a, Message> = match self.mode {
            Mode::Preview => {
                let text = &self.doc.text;
                // A note's links are its tab's folder's (its own file is in throbac's data).
                let base = match &self.note {
                    Some(n) if n.own => n.folder.clone(),
                    _ => self.doc.path.parent().unwrap_or(Path::new("/")).to_path_buf(),
                };
                let source = if self.markdown {
                    Source::Block(Box::new(move |cols| doc::markdown_in(text, cols, &base)))
                } else {
                    let (path, cut) = (&self.doc.path, self.doc.cut);
                    Source::Block(Box::new(move |cols| doc::text_view(text, path, cols, cut)))
                };
                ChatView { pane: &self.pane, source, scale: ctx.scale, keys: ctx.keys }.into()
            }
            Mode::Edit => {
                let ed = text_editor(&self.editor)
                    .id(EDITOR_ID)
                    .on_action(MdMsg::Edit)
                    .key_binding(editor_keys)
                    .font(FONT)
                    .size(12.5)
                    .line_height(1.6)
                    .height(Length::Fill)
                    .padding(10)
                    .style(|_, st| text_editor::Style {
                        background: Background::Color(p().input),
                        border: edge(if matches!(st, text_editor::Status::Focused { .. }) { p().mark } else { p().border_hi })
                            .rounded(shape().control),
                        placeholder: p().dim,
                        value: p().text,
                        selection: p().selection[0],
                    });
                Element::from(container(ed).padding(Padding { top: 20.0, right: 26.0, bottom: 20.0, left: 26.0 })).map(wrap)
            }
        };
        let body = container(body).padding(if self.mode == Mode::Preview {
            Padding { top: 10.0, right: 8.0, bottom: 0.0, left: 18.0 }
        } else {
            Padding::ZERO
        });
        side(column![chrome, over(body.into(), menu)].into())
    }

    /// The question being asked, as a modal over the window; `None` when there is none.
    pub fn dialog<'a>(&'a self, wrap: fn(MdMsg) -> Message) -> Option<Element<'a, Message>> {
        let name = self.doc.path.file_name().map_or_else(|| self.doc.path.display().to_string(), |n| n.to_string_lossy().into_owned());
        let say = |s: String| -> Element<'a, MdMsg> { text(s).size(13).line_height(1.6).color(p().muted).into() };
        let (title, body, buttons): (String, Element<'a, MdMsg>, Vec<Element<'a, MdMsg>>) = match self.ask? {
            Ask::Close => (
                format!("Unsaved changes in {name}"),
                say("Save them before closing?".into()),
                vec![plain("Cancel", MdMsg::Cancel), plain("Discard", MdMsg::Discard), cta("Save", MdMsg::SaveAndClose)],
            ),
            Ask::Overwrite => (
                format!("{name} changed on disk"),
                say("It changed since it was opened here. Saving replaces those changes with yours.".into()),
                vec![plain("Cancel", MdMsg::Cancel), cta("Overwrite", MdMsg::Overwrite)],
            ),
            Ask::SaveTo => {
                let n = self.note.as_ref()?;
                let input = text_input("name.md", &n.name)
                    .id(NAME_ID)
                    .on_input(MdMsg::SaveName)
                    .on_submit(MdMsg::SaveToGo)
                    .size(13)
                    .font(FONT)
                    .padding(7)
                    .style(|_, st| text_input::Style {
                        background: Background::Color(p().input),
                        border: edge(if matches!(st, text_input::Status::Focused { .. }) { p().mark } else { p().border_hi })
                            .rounded(shape().control),
                        icon: p().dim,
                        placeholder: p().dim,
                        value: p().text,
                        selection: p().selection[0],
                    });
                let mut col = column![say(format!("In {}", tilde(&n.folder))), input].spacing(8);
                if let Some(e) = &n.name_error {
                    col = col.push(text(e.clone()).size(12).color(p().warn));
                }
                ("Save to project".into(), col.into(), vec![plain("Cancel", MdMsg::Cancel), cta("Save", MdMsg::SaveToGo)])
            }
            Ask::Secret(what) => (
                "This note may hold a secret".into(),
                say(format!("It looks like it has {what} in it. Saved into the project, it could end up in git. Save anyway?")),
                vec![plain("Cancel", MdMsg::Cancel), cta("Save anyway", MdMsg::SaveAnyway)],
            ),
        };
        let head = row![text(title).size(24).font(Font { weight: Weight::Semibold, ..UI_FONT }).color(p().strong)].padding(Padding {
            top: 22.0,
            right: 24.0,
            bottom: 14.0,
            left: 24.0,
        });
        let buttons = row![Space::new().width(Length::Fill)].extend(buttons).spacing(8);
        let body = container(column![body, buttons].spacing(16)).padding(Padding { top: 18.0, right: 24.0, bottom: 22.0, left: 24.0 });
        let card = container(column![head, hrule(), body]).width(520).style(|_| container::Style {
            background: Some(Background::Color(p().panel)),
            border: edge(p().border_hi).rounded(shape().surface),
            ..Default::default()
        });
        let scrim = mouse_area(
            container(opaque(card))
                .center(Length::Fill)
                .style(|_| container::Style { background: Some(Background::Color(p().scrim)), ..Default::default() }),
        )
        .on_press(MdMsg::Cancel)
        .interaction(iced::mouse::Interaction::Idle);
        Some(Element::from(scrim).map(wrap))
    }
}

/// Ctrl+S saves while the editor has focus; everything else is the editor's own.
fn editor_keys(k: text_editor::KeyPress) -> Option<text_editor::Binding<MdMsg>> {
    if !matches!(k.status, text_editor::Status::Focused { .. }) {
        return None;
    }
    let s = k.key.to_latin(k.physical_key).map(|c| c.to_ascii_lowercase());
    if k.modifiers.command() && !k.modifiers.shift() && !k.modifiers.alt() && s == Some('s') {
        return Some(text_editor::Binding::Custom(MdMsg::Save));
    }
    if k.key == keyboard::Key::Named(keyboard::key::Named::Escape) {
        return Some(text_editor::Binding::Custom(MdMsg::Close));
    }
    text_editor::Binding::from_key_press(k)
}

/// The editor's text, keeping the file's final newline the way it was (the editor drops it).
fn editor_text(c: &text_editor::Content, before: &str) -> String {
    let mut t = c.text();
    let had = before.ends_with('\n');
    match (had, t.ends_with('\n')) {
        (true, false) => t.push('\n'),
        (false, true) if !before.is_empty() => {
            t.pop();
        }
        _ => {}
    }
    t
}

/// The `file:line` peek: read-only, a window of lines around the target.
pub struct Peek {
    pub path: PathBuf,
    pub line: u32,
    window: Result<Window, String>,
    pane: Pane,
    /// Centre the target row on the first layout.
    center: std::cell::Cell<bool>,
    menu: bool,
    /// "Open in …" is folded into ▾ (the header is narrow); the menu reads it.
    fold: std::cell::Cell<bool>,
}

#[derive(Debug, Clone)]
pub enum PeekMsg {
    OpenEditor,
    Menu,
    PickEditor(Editor),
    Close,
}

impl Peek {
    pub fn open(path: &Path, line: u32) -> Peek {
        let window = doc::window(path, line as usize, doc::AROUND).map_err(|e| e.to_string());
        Peek {
            path: path.to_path_buf(),
            line,
            window,
            pane: Pane::new(),
            center: std::cell::Cell::new(true),
            menu: false,
            fold: Default::default(),
        }
    }

    pub fn update(&mut self, msg: PeekMsg) -> Effect {
        match msg {
            PeekMsg::OpenEditor => {
                self.menu = false;
                Effect::Open(open::Action::Editor(self.path.clone(), self.line))
            }
            PeekMsg::Menu => {
                self.menu = !self.menu;
                Effect::None
            }
            PeekMsg::PickEditor(e) => {
                self.menu = false;
                Effect::SetEditor(e)
            }
            PeekMsg::Close => Effect::Close,
        }
    }

    /// The peek. Place it over the main area: right-aligned, min(640, 64%) wide,
    /// from below the tab header to the bottom.
    pub fn view<'a>(&'a self, ctx: &Ctx, wrap: fn(PeekMsg) -> Message) -> Element<'a, Message> {
        let found = open::editor_launch(ctx.editor, &self.path, self.line).ok().map(|l| l.editor);
        let label = format!("Open in {}", found.or(ctx.editor).map_or("editor", Editor::title));
        let name = self.path.file_name().map_or_else(|| self.path.display().to_string(), |n| n.to_string_lossy().into_owned());
        let meta = match &self.window {
            Ok(w) if w.lines.is_empty() || w.target > w.first + w.lines.len() - 1 => match w.total {
                Some(t) => format!("line {} is past the end ({t} lines)", w.target),
                None => self.folder(),
            },
            Ok(_) => self.folder(),
            Err(e) => e.clone(),
        };
        let title = format!("{name}:{}", self.line);
        let path_meta = meta == self.folder();
        let open_label = label.clone();
        // Laid out at the header's width: "Open in …" folds into ▾ when it doesn't fit, and the
        // name and folder are cut with "…", so × is always on screen.
        let head = iced::widget::responsive(move |size| {
            let room = size.width - 24.0; // padding 16 + 8
            let fold = peek_fold(room, open_label.chars().count());
            self.fold.set(fold);
            let buttons = if fold {
                row![cta("▾", PeekMsg::Menu)]
            } else {
                row![cta_owned(open_label.clone(), PeekMsg::OpenEditor), cta("▾", PeekMsg::Menu)].spacing(1)
            };
            // UI 17 semibold is about 9.5 px a char, UI 11 about 6.3.
            let left = (room - peek_controls(fold, open_label.chars().count()) - 12.0).max(0.0);
            let meta = if path_meta {
                crate::sidebar::ellipsize_start(&meta, (left / 6.3) as usize)
            } else {
                crate::sidebar::ellipsize_end(&meta, (left / 6.3) as usize)
            };
            let titles = column![
                text(crate::sidebar::ellipsize_end(&title, (left / 9.5) as usize))
                    .size(17)
                    .font(Font { weight: Weight::Semibold, ..UI_FONT })
                    .color(p().strong)
                    .wrapping(text::Wrapping::None),
                text(meta).size(11).font(Font { weight: Weight::Medium, ..UI_FONT }).color(p().muted).wrapping(text::Wrapping::None),
            ]
            .spacing(2);
            let r = row![container(titles).width(Length::Fill).clip(true), buttons, close_x(PeekMsg::Close)]
                .spacing(12)
                .align_y(Alignment::Center);
            container(r).padding(Padding { top: 10.0, right: 8.0, bottom: 10.0, left: 16.0 }).width(Length::Fill).into()
        })
        .height(Length::Shrink);
        let chrome: Element<'a, Message> = Element::from(column![head, hrule()]).map(wrap);
        let menu = self.menu.then(|| {
            let mut items = column![];
            if self.fold.get() {
                items = items.push(menu_row(label.clone(), Some(PeekMsg::OpenEditor)));
            }
            let items = items.extend(Editor::ALL.map(|e| {
                let mark = if ctx.editor == Some(e) { "✔ " } else { "   " };
                menu_row(format!("{mark}{}", e.title()), Some(PeekMsg::PickEditor(e)))
            }));
            dropdown(items).map(wrap)
        });
        let body: Element<'a, Message> = match &self.window {
            Ok(w) => {
                let path = &self.path;
                let (pane, center) = (&self.pane, &self.center);
                let render = move |cols: usize| {
                    let b = doc::peek(w, path, cols);
                    // First layout: centre the target line (its row is the one on the hover grey).
                    if center.replace(false)
                        && let Some(row) =
                            b.rows.iter().position(|r| r.cells.first().is_some_and(|c| c.style.bg == Some(termcode_chat::style::HOVER)))
                    {
                        pane.jump.set(Some(row));
                    }
                    b
                };
                ChatView { pane: &self.pane, source: Source::Block(Box::new(render)), scale: ctx.scale, keys: ctx.keys }.into()
            }
            Err(_) => Element::from(container(text("Nothing to show.").size(12).color(p().dim)).padding(16)).map(wrap),
        };
        side(column![chrome, over(container(body).padding(Padding { top: 10.0, ..Padding::ZERO }).into(), menu)].into())
    }

    fn folder(&self) -> String {
        self.path.parent().map_or_else(String::new, tilde)
    }
}

// Header widths (estimates, UI font): × 28, ▾ 32, Save 56 (+1), Preview/Edit 116, gaps 10;
// a name keeps at least 90 before anything folds.
const TITLE_MIN: f32 = 90.0;

/// The markdown header's controls' width at a fold level, gaps included.
fn md_controls(fold: u8, note: bool) -> f32 {
    let save = if note || fold == 2 { 0.0 } else { 57.0 };
    let segs = if fold == 0 { 126.0 } else { 0.0 };
    // ×, ▾, expand and minimize (24 each), with their gaps.
    28.0 + 10.0 + 32.0 + 10.0 + 2.0 * (24.0 + 10.0) + save + segs
}

/// What the markdown header folds into ▾ in `room` px: 0 nothing, 1 the Preview/Edit switch,
/// 2 Save too.
fn md_fold(room: f32, note: bool) -> u8 {
    (0..2).find(|&f| room >= TITLE_MIN + md_controls(f, note)).unwrap_or(2)
}

/// The peek header's controls' width: × 28, ▾ 32, "Open in …" (UI 12.5 bold, ~7.2 px a char,
/// pad 24) unless folded, gaps 12.
fn peek_controls(fold: bool, label_chars: usize) -> f32 {
    28.0 + 12.0 + 32.0 + if fold { 0.0 } else { label_chars as f32 * 7.2 + 25.0 }
}

/// Whether the peek header folds "Open in …" into ▾ in `room` px.
fn peek_fold(room: f32, label_chars: usize) -> bool {
    room < TITLE_MIN + peek_controls(false, label_chars)
}

/// A ▾ menu: 240 wide, right-aligned under the header, floating over the body.
fn dropdown<'a, M: 'a>(items: Column<'a, M>) -> Element<'a, M> {
    let card = container(items).width(240).padding([4, 0]).style(|_| container::Style {
        background: Some(Background::Color(p().element)),
        border: edge(p().border_hi).rounded(shape().surface),
        ..Default::default()
    });
    container(opaque(card)).padding([0, 8]).align_right(Length::Fill).into()
}

fn over<'a>(body: Element<'a, Message>, menu: Option<Element<'a, Message>>) -> Element<'a, Message> {
    match menu {
        Some(m) => stack![body, m].into(),
        None => body,
    }
}

/// `panel` fill with the 1px border-hi left edge.
fn side(content: Element<'_, Message>) -> Element<'_, Message> {
    row![
        container(Space::new())
            .width(1)
            .height(Length::Fill)
            .style(|_| container::Style { background: Some(Background::Color(p().border_hi)), ..Default::default() }),
        container(content)
            .width(Length::Fill)
            .height(Length::Fill)
            .style(|_| container::Style { background: Some(Background::Color(p().panel)), ..Default::default() })
    ]
    .into()
}

fn edge(c: Color) -> Border {
    Border { color: c, width: 1.0, radius: 0.0.into() }
}

fn hrule<'a, M: 'a>() -> Element<'a, M> {
    container(Space::new())
        .width(Length::Fill)
        .height(1)
        .style(|_| container::Style { background: Some(Background::Color(p().border)), ..Default::default() })
        .into()
}

/// The split CTA's parts: the theme's strong fill, bold text, lighter on hover.
fn cta<'a, M: Clone + 'a>(s: &'a str, on: M) -> Element<'a, M> {
    cta_owned(s.to_owned(), on)
}

fn cta_owned<'a, M: Clone + 'a>(s: String, on: M) -> Element<'a, M> {
    button(text(s).size(12.5).font(Font { weight: Weight::Bold, ..UI_FONT }).color(p().on_fill))
        .padding([5, 12])
        .on_press(on)
        .style(|_, st| button::Style {
            background: Some(Background::Color(if st == button::Status::Hovered { p().fill_hover } else { p().fill })),
            text_color: p().on_fill,
            border: Border { radius: shape().control.into(), ..Border::default() },
            ..button::Style::default()
        })
        .into()
}

/// A dialog's plain button (element fill).
fn plain<'a, M: Clone + 'a>(s: &'a str, on: M) -> Element<'a, M> {
    button(text(s).size(12.5).font(UI_FONT))
        .padding([6, 14])
        .on_press(on)
        .style(|_, st| button::Style {
            background: Some(Background::Color(if st == button::Status::Hovered { p().hover } else { p().element })),
            text_color: p().text,
            border: Border { radius: shape().control.into(), ..Border::default() },
            ..button::Style::default()
        })
        .into()
}

/// A header icon button (expand, dock, minimize): dim, white on hover.
fn icon_x<'a, M: Clone + 'a>(icon: Icon, on: M) -> Element<'a, M> {
    button(crate::icons::icon(icon, 14.0, p().muted))
        .padding(5)
        .on_press(on)
        .style(|_, st| button::Style {
            background: (st == button::Status::Hovered).then_some(Background::Color(p().hover)),
            border: Border { radius: shape().control.into(), ..Border::default() },
            ..button::Style::default()
        })
        .into()
}

fn close_x<'a, M: Clone + 'a>(on: M) -> Element<'a, M> {
    button(text("×").size(18))
        .padding([0, 6])
        .on_press(on)
        .style(|_, st| button::Style {
            background: None,
            text_color: if st == button::Status::Hovered { p().strong } else { p().dim },
            ..button::Style::default()
        })
        .into()
}

/// A menu row (pad 5 12, hover #2a2a2a); `None` draws it disabled. A pill in the Claude themes
/// (the hover inset from the menu's sides, the text where it was).
fn menu_row<'a, M: Clone + 'a>(s: String, on: Option<M>) -> Element<'a, M> {
    let enabled = on.is_some();
    let inset = shape().inset;
    let row = button(text(s).size(12).color(if enabled { p().text } else { p().dim }))
        .width(Length::Fill)
        .padding([5.0, 12.0 - inset])
        .on_press_maybe(on)
        .style(move |_, st| button::Style {
            background: (enabled && st == button::Status::Hovered).then_some(Background::Color(p().hover)),
            text_color: p().text,
            border: Border { radius: shape().row.into(), ..Border::default() },
            ..button::Style::default()
        });
    container(row).padding([0.0, inset]).into()
}

/// The last two parts of a path, `…/docs/FORMAT.md`.
fn short_path(p: &Path) -> String {
    let parts: Vec<_> = p.iter().map(|c| c.to_string_lossy()).collect();
    if parts.len() <= 3 {
        return p.display().to_string();
    }
    format!("…/{}", parts[parts.len() - 2..].join("/"))
}

fn tilde(p: &Path) -> String {
    match termcode_core::platform::home() {
        Some(h) if !h.as_os_str().is_empty() => {
            p.strip_prefix(&h).map_or_else(|_| p.display().to_string(), |r| format!("~/{}", r.display()))
        }
        _ => p.display().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Narrower headers fold one more control into ▾ each step; × never folds.
    #[test]
    fn headers_fold_so_close_stays_on_screen() {
        assert_eq!((md_fold(600.0, false), md_fold(TITLE_MIN + md_controls(1, false), false), md_fold(150.0, false)), (0, 1, 2));
        assert_eq!(md_fold(150.0, true), 2, "a note has no Save to fold");
        assert_eq!(md_controls(2, false), md_controls(2, true));
        assert!(!peek_fold(600.0, 15) && peek_fold(250.0, 15));
    }

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("throbac-panels-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn typed(p: &mut MdPanel, s: &str) {
        for c in s.chars() {
            p.update(MdMsg::Edit(text_editor::Action::Edit(text_editor::Edit::Insert(c))));
        }
    }

    /// The viewer: markdown rendered, other text as it is and editable; a big file's start is
    /// read-only (no Edit, no Save); binary is refused.
    #[test]
    fn the_viewer_shows_text_and_keeps_big_files_read_only() {
        let d = scratch("viewer");
        std::fs::write(d.join("todo.txt"), "buy milk\n").unwrap();
        let mut p = MdPanel::open(&d.join("todo.txt")).unwrap();
        assert!(!p.markdown && MdPanel::open(&d.join("todo.txt")).is_ok());
        assert_eq!(p.update(MdMsg::Mode(Mode::Edit)), Effect::FocusEditor);
        let big = "a line of a long log\n".repeat((termcode_chat::doc::MAX_DOC as usize) / 20 + 5);
        std::fs::write(d.join("run.log"), big).unwrap();
        let mut p = MdPanel::open(&d.join("run.log")).unwrap();
        assert!(p.doc.cut.is_some());
        assert_eq!(p.update(MdMsg::Mode(Mode::Edit)), Effect::None);
        assert_eq!(p.mode, Mode::Preview);
        assert_eq!(p.update(MdMsg::Save), Effect::None);
        std::fs::write(d.join("x.png"), b"\x89PNG\r\n\x1a\n\0\0").unwrap();
        assert!(MdPanel::open(&d.join("x.png")).err().is_some_and(|e| e.contains("binary")));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn edit_save_and_close_asks_only_when_dirty() {
        let d = scratch("md");
        let f = d.join("NOTES.md");
        std::fs::write(&f, "# Notes\n\nfirst\n").unwrap();
        let mut p = MdPanel::open(&f).unwrap();
        // Opening Edit or moving the cursor doesn't dirty it; the final newline survives.
        assert_eq!(p.update(MdMsg::Mode(Mode::Edit)), Effect::FocusEditor);
        p.update(MdMsg::Edit(text_editor::Action::Move(text_editor::Motion::DocumentEnd)));
        assert!(!p.doc.dirty());
        assert_eq!(p.update(MdMsg::Close), Effect::Close);
        typed(&mut p, "x");
        assert!(p.doc.dirty());
        assert!(p.doc.text.ends_with('\n'), "{:?}", p.doc.text);
        // Close with edits asks; Cancel keeps it; Save in the dialog writes and closes.
        assert_eq!(p.update(MdMsg::Close), Effect::None);
        assert!(p.asking());
        p.update(MdMsg::Cancel);
        assert!(!p.asking());
        p.update(MdMsg::Close);
        assert_eq!(p.update(MdMsg::SaveAndClose), Effect::Close);
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "# Notes\n\nfirst\nx\n");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_note_saves_as_you_type_and_moves_into_the_project() {
        let d = scratch("note");
        let (notes, proj) = (d.join("notes"), d.join("proj"));
        std::fs::create_dir_all(&proj).unwrap();
        let id = termcode_chat::notes::create(&notes).unwrap();
        let f = notes.join(format!("{id}.md"));
        let mut p = MdPanel::note(&f, id.clone(), true, proj.clone()).unwrap();
        assert_eq!((p.mode, p.note_id()), (Mode::Edit, Some(id.as_str())), "a new note opens to write in");
        // Every edit is on disk at once; the first line is the title.
        assert_eq!(p.update(MdMsg::Edit(text_editor::Action::Edit(text_editor::Edit::Insert('#')))), Effect::None, "no title yet");
        assert_eq!(p.update(MdMsg::Edit(text_editor::Action::Edit(text_editor::Edit::Insert(' ')))), Effect::None);
        assert_eq!(
            p.update(MdMsg::Edit(text_editor::Action::Edit(text_editor::Edit::Insert('P')))),
            Effect::NoteTitle { id: id.clone(), title: "P".into() }
        );
        typed(&mut p, "lan");
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "# Plan");
        assert!(!p.doc.dirty() && p.note.as_ref().unwrap().title == "Plan");
        assert_eq!(p.update(MdMsg::Close), Effect::Close, "nothing to save first");

        // A failed save says why, and the next edit tries again.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&notes, std::fs::Permissions::from_mode(0o500)).unwrap();
            typed(&mut p, "!");
            assert!(p.note.as_ref().unwrap().error.is_some() && p.doc.dirty());
            std::fs::set_permissions(&notes, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        typed(&mut p, "\nkey sk-proj-abcdefghijklmnop1234");
        assert!(p.note.as_ref().unwrap().error.is_none() && !p.doc.dirty());

        // Save to project: a name from the title; a key in it asks first; a taken name says so.
        assert_eq!(p.update(MdMsg::SaveTo), Effect::FocusName);
        assert_eq!(p.note.as_ref().unwrap().name, "plan.md");
        std::fs::write(proj.join("plan.md"), "theirs").unwrap();
        p.update(MdMsg::SaveToGo);
        assert_eq!(p.ask, Some(Ask::Secret("an API key (sk-…)")));
        assert_eq!(p.update(MdMsg::SaveAnyway), Effect::FocusName);
        assert!(p.note.as_ref().unwrap().name_error.as_deref().is_some_and(|e| e.contains("already exists")));
        assert_eq!(std::fs::read_to_string(proj.join("plan.md")).unwrap(), "theirs", "never overwritten");
        p.update(MdMsg::SaveName("relay-plan.md".into()));
        assert_eq!(p.update(MdMsg::SaveAnyway), Effect::NoteMoved { id: id.clone(), path: proj.join("relay-plan.md") });
        assert!(!f.exists(), "throbac's copy goes");
        // From now on the project file is the note, and an outside change asks before autosave.
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(proj.join("relay-plan.md"), "changed by Claude\n").unwrap();
        typed(&mut p, "?");
        assert_eq!(p.ask, Some(Ask::Overwrite));
        assert_eq!(std::fs::read_to_string(proj.join("relay-plan.md")).unwrap(), "changed by Claude\n");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn outside_change_asks_before_overwriting() {
        let d = scratch("disk");
        let f = d.join("a.md");
        std::fs::write(&f, "one\n").unwrap();
        let mut p = MdPanel::open(&f).unwrap();
        typed(&mut p, "z");
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(&f, "someone else's text\n").unwrap();
        assert_eq!(p.update(MdMsg::Save), Effect::None);
        assert!(p.asking());
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "someone else's text\n");
        p.update(MdMsg::Overwrite);
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "zone\n");
        // Revert, and Discard closes without writing.
        typed(&mut p, "q");
        p.update(MdMsg::Revert);
        assert!(!p.doc.dirty());
        typed(&mut p, "q");
        p.update(MdMsg::Close);
        assert_eq!(p.update(MdMsg::Discard), Effect::Close);
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "zone\n");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn peek_and_editor_effects() {
        let d = scratch("peek");
        let f = d.join("a b.rs");
        std::fs::write(&f, (1..=200).map(|i| format!("let x{i} = {i};\n")).collect::<String>()).unwrap();
        let mut p = Peek::open(&f, 120);
        let w = p.window.clone().unwrap();
        assert_eq!((w.first, w.lines.len()), (80, 81));
        assert_eq!(p.update(PeekMsg::PickEditor(Editor::Zed)), Effect::SetEditor(Editor::Zed));
        assert_eq!(p.update(PeekMsg::OpenEditor), Effect::Open(open::Action::Editor(f.clone(), 120)));
        assert!(MdPanel::open(&d.join("missing.md")).is_err());
        assert_eq!(short_path(Path::new("/very/long/path/docs/FORMAT.md")), "…/docs/FORMAT.md");
        assert_eq!(short_path(Path::new("/docs/FORMAT.md")), "/docs/FORMAT.md");
        std::fs::remove_dir_all(&d).unwrap();
    }
}
