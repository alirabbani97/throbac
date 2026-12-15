//! Terminal widget: draws a termcode-core `Terminal` and feeds it keys, IME text, paste and wheel.

use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use iced::advanced::input_method::{self, InputMethod, Purpose};
use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer::{self, Quad};
use iced::advanced::text::{self, Paragraph as _, Text};
use iced::advanced::widget::{self, Tree, Widget};
use iced::advanced::{Clipboard, Shell, clipboard};
use iced::alignment::Vertical;
use iced::font::{Style, Weight};
use iced::keyboard::{self, Key, key::Named};
use iced::{Background, Color, Event, Font, Length, Pixels, Point, Rectangle, Size, mouse, window};
use termcode_chat::Link;
use termcode_core::select::{self, Piece, Pos, Selection};
use termcode_core::{CursorShape, KeyEvent, Mods, Rgb, Terminal, encode_key_event, view};

use crate::theme::p;
use crate::{Message, shortcut};

pub const FONT: Font = Font::with_name("JetBrains Mono");
const FONT_SIZE: f32 = 13.0;
/// Row height at 100% zoom.
const LINE_HEIGHT: f32 = 18.0;
/// Clicks closer together than this count as double/triple clicks.
const MULTI_CLICK: Duration = Duration::from_millis(400);
/// Lines per mouse-wheel notch.
const WHEEL_LINES: f32 = 3.0;

/// Frames drawn so far. The second draw comes after the first present, so from then on the GPU path works.
pub static DRAWS: AtomicU32 = AtomicU32::new(0);

fn color(c: Rgb) -> Color {
    Color::from_rgb8(c.r, c.g, c.b)
}

/// `s` as one PowerShell word (the default shell on Windows): as it is when only safe characters
/// (a plain `C:\path\file.png`), else in single quotes with `'` doubled.
#[cfg(windows)]
pub fn shell_quote(s: &str) -> String {
    if !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "_-./:\\".contains(c)) {
        return s.to_owned();
    }
    format!("'{}'", s.replace('\'', "''"))
}

/// `s` as one shell word: as it is when only safe characters, else in single quotes.
#[cfg(not(windows))]
pub fn shell_quote(s: &str) -> String {
    if !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "_-./+@:,=%".contains(c)) {
        return s.to_owned();
    }
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// Pasting `text` would run its lines: it has a newline and the program hasn't turned on
/// bracketed paste (a plain shell, or `cat`), so each line runs as it arrives.
pub fn runs_lines(term: &Terminal, text: &str) -> bool {
    text.contains(['\n', '\r']) && !term.bracketed_paste()
}

/// The shown terminal's focus id (iced's focus: one field or the terminal takes the keys).
pub const TERM_ID: &str = "terminal";
/// A split's shell (main.rs `Split`).
pub const SPLIT_ID: &str = "split-terminal";

pub struct TermView<'a> {
    pub term: &'a Terminal,
    /// Pixel part of the scrollback position (0 ≤ frac < cell height). Kept per tab.
    pub frac: &'a Cell<f32>,
    /// Selection, kept per tab.
    pub sel: &'a RefCell<Selection>,
    /// OS scaling × zoom, so cells land on whole physical pixels.
    pub scale: f32,
    pub timing: Option<&'a Timing>,
    /// False while a dialog is open over the terminal: keys go to the dialog.
    pub keys: bool,
    /// The window has focus (with the terminal's own focus, a solid cursor; else hollow).
    pub window_focused: bool,
    /// Find's matches (absolute lines, oldest first) and the current one, highlighted.
    pub found: Option<crate::find::Found<'a, (Pos, Pos)>>,
    /// In a pop-up: every key is its program's (no app shortcuts, which would act on the tab
    /// under it), and a click elsewhere in the pop-up doesn't take the keys away.
    pub modal: bool,
    /// Claude Code runs here (the Native view, a pop-up), not a shell. On Windows its Ctrl+V
    /// works as in Windows Terminal: an image goes to Claude's own paste (Alt+V), text is pasted.
    pub claude: bool,
    /// Its focus id: `TERM_ID` for the tab's own terminal, `SPLIT_ID` for a split's shell (two
    /// terminals on screen, one taking the keys).
    pub focus_id: &'static str,
}

/// Kept by iced across view rebuilds.
#[derive(Default)]
struct State {
    /// The font's advance at FONT_SIZE, measured once with the real font.
    advance: Option<f32>,
    mods: keyboard::Modifiers,
    /// Pointer position from the latest CursorMoved. iced hands one cursor to a whole batch of
    /// events, so a press followed quickly by a move would otherwise anchor at the moved-to cell.
    pointer: Option<Point>,
    drag: Drag,
    /// Last press: time, cell, click count (1–3).
    click: Option<(Instant, Pos, u8)>,
    /// A press landed outside (a sidebar field, the markdown editor): keys aren't the terminal's
    /// until a press inside or `operation::focus(TERM_ID)`. Starts focused.
    unfocused: bool,
    /// The cell under the pointer, and the link there (its first and last cell, what it opens):
    /// underlined, with a hand pointer.
    hover_cell: Option<Pos>,
    hover: Option<(Pos, Pos, Link)>,
    /// A plain click on a link opens it once the double-click time has passed with no second
    /// press, so a double-click still selects the word.
    open_at: Option<(Instant, Link)>,
    /// A full-screen app's part of a wheel step not sent yet (a touchpad's pixels): kept here,
    /// not in `frac`, which is the scrollback offset the grid is drawn at.
    wheel_rest: f32,
}

impl widget::operation::Focusable for State {
    fn is_focused(&self) -> bool {
        !self.unfocused
    }

    fn focus(&mut self) {
        self.unfocused = false;
    }

    fn unfocus(&mut self) {
        self.unfocused = true;
    }
}

#[derive(Default, PartialEq)]
enum Drag {
    #[default]
    None,
    /// Button down, not moved off the first cell yet (a plain click if released here).
    Pending {
        from: Pos,
        rect: bool,
    },
    /// Dragging the last piece's free end.
    Piece,
    Lasso,
}

impl TermView<'_> {
    /// (font size, cell size) in logical px.
    fn metrics(&self, advance: f32) -> (f32, Size) {
        let (size, w, h) = view::cell_metrics(advance, FONT_SIZE, LINE_HEIGHT, self.scale);
        (size, Size::new(w, h))
    }

    /// Cell under `p` and the same point in cell units (x = column, y = absolute line).
    fn cell_at(&self, p: Point, bounds: Rectangle, cell: Size) -> (Pos, (f32, f32)) {
        let x = ((p.x - bounds.x) / cell.width).max(0.0);
        // `frac` shifts the grid only while scrolled into history (there is a row above to show):
        // a full-screen app, or the oldest line at the top, is drawn unshifted.
        let (offset, history, arrows) = self.term.scroll_state();
        let frac = if arrows || offset >= history { 0.0 } else { self.frac.get() };
        let y = (p.y - bounds.y - frac) / cell.height + self.term.top_line() as f32;
        let cols = (bounds.width / cell.width).floor().max(1.0) as usize;
        (Pos { line: y.floor() as i64, col: (x as usize).min(cols - 1) }, (x, y))
    }

    /// The text under a still pointer moved (a scroll): the hovered link is found again there,
    /// or the underline would stay on the row the pointer was over before.
    fn rehover(&self, tree: &mut Tree, bounds: Rectangle, cell: Size, shell: &mut Shell<'_, Message>) {
        let state = tree.state.downcast_mut::<State>();
        if state.drag != Drag::None {
            return;
        }
        let cell_now = state.pointer.filter(|p| bounds.contains(*p)).map(|p| self.cell_at(p, bounds, cell).0);
        state.hover_cell = cell_now;
        let link = cell_now.and_then(|at| self.link_at(at));
        if link != state.hover {
            state.hover = link;
            shell.request_redraw();
        }
    }

    /// The link at `at` (a URL, a path or `path:line`, found as the chat finds them, also across
    /// a soft wrap), with its first and last cell.
    fn link_at(&self, at: Pos) -> Option<(Pos, Pos, Link)> {
        let (text, cells) = self.term.with_grid(|g| select::logical_line(g, at));
        let i = cells.iter().position(|&c| c == at)?;
        let f = termcode_chat::links::find(&text).into_iter().find(|f| (f.start..f.end).contains(&i))?;
        Some((cells[f.start], cells[f.end - 1], Link { kind: f.kind, target: f.target }))
    }

    /// Copy the selection to the clipboard `kind`.
    fn copy(&self, clipboard: &mut dyn Clipboard, kind: clipboard::Kind) {
        let sel = self.sel.borrow();
        if !sel.pieces.is_empty() {
            let text = self.term.with_grid(|g| sel.text(g));
            clipboard.write(kind, text);
        }
    }

    /// Pastes, or asks the app first when the text would run lines (`runs_lines`).
    fn paste(&self, text: String, shell: &mut Shell<'_, Message>) {
        if runs_lines(self.term, &text) {
            shell.publish(Message::PasteInput(text));
        } else {
            self.frac.set(0.0);
            self.term.paste(&text);
        }
    }

    fn mark_key(&self) {
        if let Some(t) = self.timing {
            t.key.set(Some(Instant::now()));
            t.woke.set(false);
        }
    }
}

impl<Theme, R> Widget<Message, Theme, R> for TermView<'_>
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

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, _: &R, operation: &mut dyn widget::Operation) {
        operation.focusable(Some(&widget::Id::new(self.focus_id)), layout.bounds(), tree.state.downcast_mut::<State>());
    }

    fn layout(&mut self, tree: &mut Tree, _: &R, limits: &layout::Limits) -> layout::Node {
        let advance = *tree.state.downcast_mut::<State>().advance.get_or_insert_with(|| {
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
        });
        let (_, cell) = self.metrics(advance);
        let size = limits.max();
        self.term.resize(termcode_core::Size {
            cols: (size.width / cell.width).floor().max(1.0) as u16,
            rows: (size.height / cell.height).floor().max(1.0) as u16,
            // Apps that ask get physical pixels.
            cell_width: (cell.width * self.scale).round() as u16,
            cell_height: (cell.height * self.scale).round() as u16,
        });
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
        let (_, cell) = self.metrics(advance);
        let focused = !tree.state.downcast_ref::<State>().unfocused;
        match event {
            Event::Keyboard(keyboard::Event::KeyPressed { key, modified_key, modifiers: m, text, physical_key, repeat, .. })
                if self.keys && focused =>
            {
                // Numpad digits with Num Lock on are digits, not arrows (crate::typed).
                let key = &crate::typed(key, modified_key);
                let latin = key.to_latin(*physical_key).map(|c| c.to_ascii_lowercase());
                if !self.modal
                    && let Some(message) = shortcut(key, latin, *m)
                {
                    shell.publish(message);
                    shell.capture_event();
                    return;
                }
                // Windows: Claude Code reads clipboard images itself on Alt+V (Ctrl+V is the
                // terminal's text paste there), so Ctrl+V with a bitmap on the clipboard is sent
                // as Alt+V; otherwise it pastes text, as Windows Terminal does.
                #[cfg(windows)]
                if self.claude && m.control() && !m.shift() && !m.alt() && latin == Some('v') {
                    if crate::images::clipboard_has_bitmap() {
                        self.mark_key();
                        self.frac.set(0.0);
                        let alt = Mods { shift: false, alt: true, ctrl: false };
                        if let Some(bytes) = encode_key_event("v", alt, self.term.app_cursor(), self.term.kitty_flags(), KeyEvent::Press) {
                            self.term.input(&bytes);
                        }
                    } else if let Some(text) = clipboard.read(clipboard::Kind::Standard) {
                        self.paste(text, shell);
                    }
                    shell.capture_event();
                    return;
                }
                if (m.control() && m.shift() && latin == Some('v')) || (m.shift() && !m.control() && *key == Key::Named(Named::Insert)) {
                    if let Some(text) = clipboard.read(clipboard::Kind::Standard) {
                        self.paste(text, shell);
                    }
                    shell.capture_event();
                    return;
                }
                if m.control() && m.shift() && latin == Some('c') {
                    self.copy(clipboard, clipboard::Kind::Standard);
                    shell.capture_event();
                    return;
                }
                // Esc with a selection only clears it: in Claude Code Esc would also interrupt.
                if *key == Key::Named(Named::Escape) && m.is_empty() && !self.sel.borrow().is_empty() {
                    self.sel.borrow_mut().clear();
                    shell.request_redraw();
                    shell.capture_event();
                    return;
                }
                if m.logo() {
                    return;
                }
                self.mark_key();
                self.frac.set(0.0);
                let name = match key.as_ref() {
                    Key::Named(n) => named(n).map(str::to_owned),
                    Key::Character(_) => latin.map(|c| c.to_string()),
                    Key::Unidentified => None,
                };
                let mods = Mods { shift: m.shift(), alt: m.alt(), ctrl: m.control() };
                let event = if *repeat { KeyEvent::Repeat } else { KeyEvent::Press };
                if let Some(bytes) = name.and_then(|n| encode_key_event(&n, mods, self.term.app_cursor(), self.term.kitty_flags(), event)) {
                    self.term.input(&bytes);
                } else if let Some(t) = text.as_deref().filter(|t| !t.chars().any(char::is_control)) {
                    self.term.input(t.as_bytes());
                }
                shell.capture_event();
            }
            // A release, for apps that asked for event types (kitty flag 2): Claude Code's
            // hold-Space-to-talk stops on Space's release. Nothing for apps that didn't.
            Event::Keyboard(keyboard::Event::KeyReleased { key, modified_key, modifiers: m, physical_key, .. }) if self.keys && focused => {
                let key = &crate::typed(key, modified_key);
                let latin = key.to_latin(*physical_key).map(|c| c.to_ascii_lowercase());
                let name = match key.as_ref() {
                    Key::Named(n) => named(n).map(str::to_owned),
                    Key::Character(_) => latin.map(|c| c.to_string()),
                    Key::Unidentified => None,
                };
                let mods = Mods { shift: m.shift(), alt: m.alt(), ctrl: m.control() };
                if let Some(bytes) =
                    name.and_then(|n| encode_key_event(&n, mods, self.term.app_cursor(), self.term.kitty_flags(), KeyEvent::Release))
                {
                    self.term.input(&bytes);
                    shell.capture_event();
                }
            }
            Event::Keyboard(keyboard::Event::ModifiersChanged(m)) => {
                tree.state.downcast_mut::<State>().mods = *m;
            }
            // A press anywhere else hands the keys over (iced's fields focus the same way).
            Event::Mouse(mouse::Event::ButtonPressed(_)) if !cursor.is_over(layout.bounds()) && !self.modal => {
                let state = tree.state.downcast_mut::<State>();
                if !state.unfocused {
                    state.unfocused = true;
                    shell.request_redraw();
                }
            }
            Event::Mouse(mouse::Event::ButtonPressed(button)) => {
                let state = tree.state.downcast_mut::<State>();
                state.unfocused = false;
                // A second press (a double-click) cancels the link the first one would open.
                state.open_at = None;
                let Some(p) = state.pointer.or(cursor.position()) else { return };
                let (at, xy) = self.cell_at(p, layout.bounds(), cell);
                let (add, ctrl) = (state.mods.shift(), state.mods.control());
                let mut sel = self.sel.borrow_mut();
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
                                let (a, b) = self.term.with_grid(|g| select::word_at(g, at));
                                sel.pieces.push(Piece::Text(a, b));
                                state.drag = Drag::None;
                            }
                            _ => {
                                let (a, b) = self.term.with_grid(|g| select::line_at(g, at));
                                sel.pieces.pop(); // the word from the double click
                                sel.pieces.push(Piece::Text(a, b));
                                state.drag = Drag::None;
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
                        let text = self.term.with_grid(|g| sel.text(g));
                        shell.publish(Message::SelectionMenu(text));
                        shell.capture_event();
                        return;
                    }
                    mouse::Button::Middle => {
                        drop(sel);
                        if let Some(text) = clipboard.read(clipboard::Kind::Primary) {
                            self.paste(text, shell);
                        }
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
                    // Hovering: find the link under the pointer when it moves to another cell.
                    let cell_now = layout.bounds().contains(*position).then(|| self.cell_at(*position, layout.bounds(), cell).0);
                    if cell_now != state.hover_cell {
                        state.hover_cell = cell_now;
                        let link = cell_now.and_then(|at| self.link_at(at));
                        if link != state.hover {
                            state.hover = link;
                            shell.request_redraw();
                        }
                    }
                    return;
                }
                let (at, xy) = self.cell_at(*position, layout.bounds(), cell);
                let mut sel = self.sel.borrow_mut();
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
            Event::Mouse(mouse::Event::ButtonReleased(button @ (mouse::Button::Left | mouse::Button::Right))) => {
                let state = tree.state.downcast_mut::<State>();
                let drag = std::mem::take(&mut state.drag);
                // A plain click (no drag, not a double-click) on a link opens it shortly.
                let single = state.click.is_some_and(|(_, _, n)| n == 1);
                if *button == mouse::Button::Left
                    && single
                    && matches!(drag, Drag::Pending { .. })
                    && let Some(p) = state.pointer.filter(|p| layout.bounds().contains(*p))
                    && let Some((_, _, link)) = self.link_at(self.cell_at(p, layout.bounds(), cell).0)
                {
                    let at = Instant::now() + MULTI_CLICK;
                    state.open_at = Some((at, link));
                    shell.request_redraw_at(window::RedrawRequest::At(at));
                }
                if drag == Drag::Lasso {
                    let cols = (layout.bounds().width / cell.width).floor().max(1.0) as usize;
                    self.sel.borrow_mut().finish_lasso(cols);
                    shell.request_redraw();
                }
                // X11/Wayland convention: the selection is on PRIMARY for middle-click paste.
                self.copy(clipboard, clipboard::Kind::Primary);
            }
            Event::InputMethod(input_method::Event::Commit(text)) if focused => {
                self.mark_key();
                self.frac.set(0.0);
                self.term.input(text.as_bytes());
                shell.capture_event();
            }
            // Out of the window: no link is hovered any more.
            Event::Mouse(mouse::Event::CursorLeft) => {
                let state = tree.state.downcast_mut::<State>();
                state.hover_cell = None;
                if state.hover.take().is_some() {
                    shell.request_redraw();
                }
            }
            Event::Mouse(mouse::Event::WheelScrolled { delta }) if cursor.is_over(layout.bounds()) => {
                let dy = match delta {
                    mouse::ScrollDelta::Lines { y, .. } => y * WHEEL_LINES * cell.height,
                    mouse::ScrollDelta::Pixels { y, .. } => *y,
                };
                // The app asked for mouse reports (Claude Code's full-screen view): the wheel is
                // its, one report per notch (3 lines' worth of a touchpad's pixels). Shift+wheel
                // keeps throbac's own scrollback.
                let shift = tree.state.downcast_ref::<State>().mods.shift();
                if !shift && self.term.wants_mouse() {
                    let notch = WHEEL_LINES * cell.height;
                    let state = tree.state.downcast_mut::<State>();
                    let total = state.wheel_rest + dy;
                    let notches = (total / notch).trunc();
                    state.wheel_rest = total - notches * notch;
                    self.frac.set(0.0);
                    let b = layout.bounds();
                    let p = cursor.position().unwrap_or(b.position());
                    let col = ((p.x - b.x) / cell.width).floor().max(0.0) as usize;
                    let line = ((p.y - b.y) / cell.height).floor().max(0.0) as usize;
                    self.term.wheel(notches as i32, line, col);
                    self.rehover(tree, layout.bounds(), cell, shell);
                    shell.capture_event();
                    return;
                }
                let (offset, history, arrows) = self.term.scroll_state();
                if arrows {
                    // Full-screen app: whole lines become arrow keys; the rest waits in wheel_rest.
                    let state = tree.state.downcast_mut::<State>();
                    let total = state.wheel_rest + dy;
                    let lines = (total / cell.height).trunc();
                    state.wheel_rest = total - lines * cell.height;
                    self.frac.set(0.0);
                    if lines != 0.0 {
                        self.term.scroll(lines as i32);
                    }
                } else {
                    let (to, frac) = view::scroll_by(offset, history, self.frac.get(), dy, cell.height);
                    self.frac.set(frac);
                    if to != offset {
                        self.term.scroll(to as i32 - offset as i32);
                    }
                    // A sub-line move changes no terminal state, so nothing else asks for a frame.
                    shell.request_redraw();
                }
                self.rehover(tree, layout.bounds(), cell, shell);
                shell.capture_event();
            }
            Event::Window(window::Event::RedrawRequested(now)) => {
                let state = tree.state.downcast_mut::<State>();
                if state.open_at.as_ref().is_some_and(|(at, _)| now >= at)
                    && let Some((_, link)) = state.open_at.take()
                {
                    shell.publish(Message::OpenLink(link));
                }
                // Keep the IME popup next to the terminal cursor. Preedit is shown by the IME
                // itself (over-the-spot), not drawn in the grid.
                let (line, col) = self.term.cursor();
                let b = layout.bounds();
                shell.request_input_method(&InputMethod::<&str>::Enabled {
                    cursor: Rectangle::new(Point::new(b.x + cell.width * col as f32, b.y + cell.height * line as f32), cell),
                    purpose: Purpose::Terminal,
                    preedit: None,
                });
            }
            _ => {}
        }
    }

    fn mouse_interaction(&self, tree: &Tree, layout: Layout<'_>, cursor: mouse::Cursor, _: &Rectangle, _: &R) -> mouse::Interaction {
        let over = cursor.is_over(layout.bounds());
        if over && tree.state.downcast_ref::<State>().hover.is_some() { mouse::Interaction::Pointer } else { mouse::Interaction::None }
    }

    fn draw(&self, tree: &Tree, renderer: &mut R, _: &Theme, _: &renderer::Style, layout: Layout<'_>, _: mouse::Cursor, _: &Rectangle) {
        let Some(advance) = tree.state.downcast_ref::<State>().advance else { return };
        let (font_size, cell) = self.metrics(advance);
        DRAWS.fetch_add(1, Ordering::Relaxed);
        if let Some(t) = self.timing {
            t.painted();
        }
        let bounds = layout.bounds();
        let frame = self.term.frame(self.window_focused && !tree.state.downcast_ref::<State>().unfocused);
        let quad = |r: &mut R, b: Rectangle, c: Color| r.fill_quad(Quad { bounds: b, ..Quad::default() }, Background::Color(c));
        quad(renderer, bounds, color(frame.background));

        // Snap to physical pixels so every cell edge lands on one.
        let snap = |v: f32| (v * self.scale).round() / self.scale;
        let frac = if frame.above.is_empty() { 0.0 } else { snap(self.frac.get()) };
        let (x0, y0) = (snap(bounds.x), snap(bounds.y) + frac);
        let at = |col: usize, line: i32| Point::new(x0 + cell.width * col as f32, y0 + cell.height * line as f32);

        renderer.with_layer(bounds, |renderer| {
            let above = (frac > 0.0).then_some((-1, &frame.above));
            let rows = above.into_iter().chain(frame.lines.iter().enumerate().map(|(i, l)| (i as i32, l)));
            for (line, runs) in rows {
                for run in runs {
                    let origin = at(run.col, line);
                    let width = cell.width * run.cells as f32;
                    if run.bg != frame.background {
                        quad(renderer, Rectangle::new(origin, Size::new(width, cell.height)), color(run.bg));
                    }
                    let fg = color(run.fg);
                    if run.underline {
                        quad(renderer, Rectangle::new(Point::new(origin.x, origin.y + cell.height - 2.0), Size::new(width, 1.0)), fg);
                    }
                    if run.strikeout {
                        quad(renderer, Rectangle::new(Point::new(origin.x, origin.y + cell.height / 2.0), Size::new(width, 1.0)), fg);
                    }
                    if run.text.trim().is_empty() {
                        continue;
                    }
                    let font = Font {
                        weight: if run.bold { Weight::Bold } else { Weight::Normal },
                        style: if run.italic { Style::Italic } else { Style::Normal },
                        ..FONT
                    };
                    renderer.fill_text(
                        Text {
                            content: run.text.clone(),
                            // Width slack so a glyph wider than its cells (emoji) isn't clipped by layout.
                            bounds: Size::new(width + cell.width, cell.height),
                            size: Pixels(font_size),
                            line_height: text::LineHeight::Absolute(Pixels(cell.height)),
                            font,
                            align_x: text::Alignment::Left,
                            align_y: Vertical::Top,
                            // Multi-char runs are ASCII only; basic shaping skips font fallback, so
                            // non-ASCII (CJK, emoji) needs advanced.
                            shaping: if run.text.is_ascii() { text::Shaping::Basic } else { text::Shaping::Advanced },
                            wrapping: text::Wrapping::None,
                        },
                        origin,
                        fg,
                        bounds,
                    );
                }
            }

            // Find's matches in view, under the selection; the current one framed.
            if let Some((hits, cur)) = self.found {
                let (lo, hi) = (frame.top - 1, frame.top + frame.rows as i64);
                let start = hits.partition_point(|h| h.1.line < lo);
                for (n, (a, b)) in hits.iter().enumerate().skip(start) {
                    if a.line >= hi {
                        break;
                    }
                    for line in a.line.max(lo)..=b.line.min(hi - 1) {
                        let s = if line == a.line { a.col } else { 0 };
                        let e = if line == b.line { b.col + 1 } else { frame.cols };
                        let r = Rectangle::new(
                            at(s, (line - frame.top) as i32),
                            Size::new(cell.width * e.saturating_sub(s) as f32, cell.height),
                        );
                        quad(renderer, r, p().selection[1]);
                        if Some(n) == cur {
                            crate::chat::outline(renderer, r, p().mark);
                        }
                    }
                }
            }
            let sel = self.sel.borrow();
            for row in -1..frame.rows as i32 {
                for (s, e, piece) in sel.spans(frame.top + row as i64, frame.cols) {
                    let r = Rectangle::new(at(s, row), Size::new(cell.width * (e - s) as f32, cell.height));
                    // Under the text, by piece; later pieces cycle (theme.rs `selection`).
                    quad(renderer, r, p().selection[piece % 3]);
                }
            }
            // The hovered link: underlined in the link colour, across its rows.
            if let Some((a, b, _)) = &tree.state.downcast_ref::<State>().hover {
                for line in a.line..=b.line {
                    let row = (line - frame.top) as i32;
                    if !(-1..frame.rows as i32).contains(&row) {
                        continue;
                    }
                    let s = if line == a.line { a.col } else { 0 };
                    let e = if line == b.line { b.col } else { frame.cols.saturating_sub(1) };
                    let o = at(s, row);
                    quad(
                        renderer,
                        Rectangle::new(Point::new(o.x, o.y + cell.height - 2.0), Size::new(cell.width * (e + 1 - s) as f32, 1.0)),
                        p().link,
                    );
                }
            }
            // Lasso path while drawing it: a dot per mouse sample.
            for &(x, y) in &sel.lasso {
                let p = Point::new(x0 + x * cell.width - 1.0, y0 + (y - frame.top as f32) * cell.height - 1.0);
                quad(renderer, Rectangle::new(p, Size::new(2.0, 2.0)), crate::theme::p().mark);
            }

            if let Some(c) = frame.cursor {
                let origin = at(c.col, c.line as i32);
                let col = color(c.color);
                match c.shape {
                    CursorShape::Beam => quad(renderer, Rectangle::new(origin, Size::new(2.0, cell.height)), col),
                    CursorShape::Underline => {
                        quad(renderer, Rectangle::new(Point::new(origin.x, origin.y + cell.height - 2.0), Size::new(cell.width, 2.0)), col)
                    }
                    CursorShape::HollowBlock => renderer.fill_quad(
                        Quad {
                            bounds: Rectangle::new(origin, cell),
                            border: iced::Border { color: col, width: 1.0, radius: 0.0.into() },
                            ..Quad::default()
                        },
                        Background::Color(Color::TRANSPARENT),
                    ),
                    // Block is baked into the frame's runs; Hidden never reaches here.
                    _ => {}
                }
            }
        });
    }
}

impl<'a, Theme, R: text::Renderer<Font = Font> + 'a> From<TermView<'a>> for iced::Element<'a, Message, Theme, R> {
    fn from(view: TermView<'a>) -> Self {
        Self::new(view)
    }
}

/// iced named key → termcode-core key name.
fn named(n: Named) -> Option<&'static str> {
    Some(match n {
        Named::Enter => "enter",
        Named::Tab => "tab",
        Named::Backspace => "backspace",
        Named::Escape => "escape",
        Named::ArrowUp => "up",
        Named::ArrowDown => "down",
        Named::ArrowLeft => "left",
        Named::ArrowRight => "right",
        Named::Home => "home",
        Named::End => "end",
        Named::Insert => "insert",
        Named::Delete => "delete",
        Named::PageUp => "pageup",
        Named::PageDown => "pagedown",
        Named::Space => "space",
        Named::F1 => "f1",
        Named::F2 => "f2",
        Named::F3 => "f3",
        Named::F4 => "f4",
        Named::F5 => "f5",
        Named::F6 => "f6",
        Named::F7 => "f7",
        Named::F8 => "f8",
        Named::F9 => "f9",
        Named::F10 => "f10",
        Named::F11 => "f11",
        Named::F12 => "f12",
        _ => return None,
    })
}

/// Probe (TERMCODE_PROBE_TIMING=1): key → draw, and draws per second. Measured when the frame is
/// built on the CPU side; GPU present adds up to one vsync.
#[derive(Default)]
pub struct Timing {
    key: Cell<Option<Instant>>,
    /// PTY output arrived since the key. iced may redraw right after the key event itself, so
    /// only the first draw after the echo counts.
    pub woke: Cell<bool>,
    window_start: Cell<Option<Instant>>,
    paints: Cell<u32>,
}

impl Timing {
    fn painted(&self) {
        let now = Instant::now();
        if self.woke.get()
            && let Some(k) = self.key.take()
        {
            eprintln!("[probe timing] key→paint {:.2} ms", (now - k).as_secs_f64() * 1000.0);
        }
        let start = *self.window_start.get().get_or_insert(now);
        self.window_start.set(Some(start));
        self.paints.set(self.paints.get() + 1);
        if now - start >= Duration::from_secs(1) {
            eprintln!("[probe timing] {} paints in {:.2} s", self.paints.get(), (now - start).as_secs_f64());
            self.paints.set(0);
            self.window_start.set(Some(now));
        }
    }
}

// POSIX quoting; Windows quotes for PowerShell.
#[cfg(all(test, not(windows)))]
mod tests {
    use super::shell_quote;

    #[test]
    fn shell_quote_keeps_plain_paths_and_quotes_the_rest() {
        assert_eq!(shell_quote("/home/user/shot-1.png"), "/home/user/shot-1.png");
        assert_eq!(shell_quote("/home/user/My Shots/a b.png"), "'/home/user/My Shots/a b.png'");
        assert_eq!(shell_quote("it's $HOME;~"), r"'it'\''s $HOME;~'");
        assert_eq!(shell_quote(""), "''");
    }
}
