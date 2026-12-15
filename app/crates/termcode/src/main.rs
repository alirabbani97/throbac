//! termcode Phase 0 spike: one gpui window rendering a termcode-core terminal.

use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use gpui::{
    App, Bounds, Context, ElementInputHandler, EntityInputHandler, FocusHandle, Font,
    FontStyle, FontWeight, Hsla, KeyDownEvent, MouseButton, MouseDownEvent, Pixels, Rgba, ScrollEvent, StrikethroughStyle, Task,
    TextAlign, TextRun, UTF16Selection, UnderlineStyle, Window, WindowBounds, WindowOptions, canvas,
    div, fill, font, outline, point, prelude::*, px, size,
};
use termcode_core::{CursorShape, Frame, Mods, Notice, Rgb, Terminal, encode_key};

const FONT_FAMILY: &str = "DejaVu Sans Mono";
const FONT_SIZE: f32 = 14.0;

fn hsla(c: Rgb) -> Hsla {
    Rgba { r: c.r as f32 / 255.0, g: c.g as f32 / 255.0, b: c.b as f32 / 255.0, a: 1.0 }.into()
}

struct TermView {
    term: Rc<Terminal>,
    focus: FocusHandle,
    font: Font,
    font_size: Pixels,
    cell: gpui::Size<Pixels>,
    scroll_px: Pixels,
    /// Where the cursor was last painted, for placing the IME popup.
    cursor_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// Top-left of the grid as last painted, for mapping clicks to cells.
    origin: Rc<Cell<gpui::Point<Pixels>>>,
    timing: Option<Rc<Timing>>,
    _notices: Task<()>,
}

impl TermView {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut font = font(FONT_FAMILY);
        // Without this, system fallback picks DejaVu Sans's monochrome emoji outlines.
        font.fallbacks = Some(gpui::FontFallbacks::from_fonts(vec!["Noto Color Emoji".into()]));
        let font_size = px(FONT_SIZE);
        let ts = window.text_system();
        let id = ts.resolve_font(&font);
        let width = ts.advance(id, font_size, 'm').map(|s| s.width).unwrap_or(font_size * 0.6);
        let height = (ts.ascent(id, font_size) + ts.descent(id, font_size).abs()).ceil();
        let cell = size(width, height);

        // Wakeups are coalesced: at most one is queued until the UI has handled it.
        let (tx, rx) = smol::channel::unbounded::<Notice>();
        let pending = Arc::new(AtomicBool::new(false));
        let queued = pending.clone();
        let initial = termcode_core::Size {
            cols: 80,
            rows: 24,
            cell_width: width.as_f32() as u16,
            cell_height: height.as_f32() as u16,
        };
        let term = Terminal::spawn(initial, move |n| {
            if n == Notice::Wakeup && queued.swap(true, Ordering::AcqRel) {
                return;
            }
            let _ = tx.try_send(n);
        })
        .expect("failed to spawn shell in a PTY");
        if let Some(pid) = term.pid() {
            eprintln!("termcode: pid {} shell pid {pid}", std::process::id());
        }

        let notices = cx.spawn_in(window, async move |this, cx| {
            while let Ok(n) = rx.recv().await {
                let alive = match n {
                    Notice::Wakeup => {
                        pending.store(false, Ordering::Release);
                        this.update(cx, |_, cx| cx.notify()).is_ok()
                    }
                    Notice::Title(t) => this.update_in(cx, |_, w, _| w.set_window_title(&t)).is_ok(),
                    Notice::Exit => {
                        let _ = cx.update(|_, cx| cx.quit());
                        false
                    }
                };
                if !alive {
                    break;
                }
            }
        });

        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        Self {
            term: Rc::new(term),
            focus,
            font,
            font_size,
            cell,
            scroll_px: px(0.),
            cursor_bounds: Rc::default(),
            origin: Rc::default(),
            timing: std::env::var_os("TERMCODE_PROBE_TIMING").map(|_| Rc::new(Timing::default())),
            _notices: notices,
        }
    }

    fn mark_key(&self) {
        if let Some(t) = &self.timing {
            t.key.set(Some(Instant::now()));
        }
    }

    fn key_down(&mut self, e: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let k = &e.keystroke;
        let m = k.modifiers;
        let paste = (m.control && m.shift && k.key == "v") || (m.shift && !m.control && k.key == "insert");
        if paste {
            if let Some(text) = cx.read_from_clipboard().and_then(|c| c.text()) {
                self.term.paste(&text);
            }
            cx.stop_propagation();
            return;
        }
        if m.platform || (m.control && m.shift && k.key == "c") {
            // shortcut: Ctrl+Shift+C is swallowed until selection exists (Phase 1).
            return;
        }
        self.mark_key();
        let mods = Mods { shift: m.shift, alt: m.alt, ctrl: m.control };
        if let Some(bytes) = encode_key(&k.key, mods, self.term.app_cursor(), 0) {
            self.term.input(&bytes);
            cx.stop_propagation();
        }
        // Otherwise plain text: gpui routes key_char / IME commits to our EntityInputHandler.
    }

    /// Phase 0 probe (TERMCODE_PROBE_CLICK=1): click-to-cursor by injecting arrow keys. Vertical first, then re-read the
    /// cursor (the app may clamp or jump columns) and correct horizontally.
    fn mouse_down(&mut self, e: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if std::env::var_os("TERMCODE_PROBE_CLICK").is_none() {
            return;
        }
        let rel = e.position - self.origin.get();
        let target = ((rel.y / self.cell.height).floor() as i32, (rel.x / self.cell.width).floor() as i32);
        let (line, col) = self.term.cursor();
        let dy = target.0 - line as i32;
        eprintln!("[probe click] target {target:?} cursor {:?} mouse_mode {:?} → dy {dy}", (line, col), self.term.mouse_mode());
        let app = self.term.app_cursor();
        self.term.input(&termcode_core::arrows(dy, 0, app));
        let term = self.term.clone();
        cx.spawn(async move |_, cx| {
            cx.background_executor().timer(Duration::from_millis(120)).await;
            let (line, col) = term.cursor();
            let dx = target.1 - col as i32;
            eprintln!("[probe click] after vertical: cursor {:?} (wanted line {}) → dx {dx}", (line, col), target.0);
            term.input(&termcode_core::arrows(0, dx, app));
            cx.background_executor().timer(Duration::from_millis(120)).await;
            eprintln!("[probe click] final cursor {:?} target {target:?}", term.cursor());
        })
        .detach();
    }

    fn scroll(&mut self, e: &ScrollEvent, _: &mut Window, _: &mut Context<Self>) {
        self.scroll_px += e.delta.pixel_delta(self.cell.height).y;
        let lines = (self.scroll_px / self.cell.height) as i32;
        if lines != 0 {
            self.scroll_px -= self.cell.height * lines as f32;
            self.term.scroll(lines);
        }
    }
}

impl Render for TermView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let term = self.term.clone();
        let cell = self.cell;
        let (font, font_size) = (self.font.clone(), self.font_size);
        let focus = self.focus.clone();
        let entity = cx.entity();
        let cursor_bounds = self.cursor_bounds.clone();
        let origin = self.origin.clone();
        let timing = self.timing.clone();

        div()
            .size_full()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key_down))
            .on_scroll(cx.listener(Self::scroll))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .child(
                canvas(
                    move |bounds, _, _| {
                        let cols = (bounds.size.width / cell.width).floor().max(1.0) as u16;
                        let rows = (bounds.size.height / cell.height).floor().max(1.0) as u16;
                        term.resize(termcode_core::Size {
                            cols,
                            rows,
                            cell_width: cell.width.as_f32() as u16,
                            cell_height: cell.height.as_f32() as u16,
                        });
                        term.frame(true)
                    },
                    move |bounds, frame, window, cx| {
                        origin.set(bounds.origin);
                        if let Some(t) = &timing {
                            t.painted();
                        }
                        paint_frame(&frame, bounds, cell, &font, font_size, &cursor_bounds, window, cx);
                        window.handle_input(&focus, ElementInputHandler::new(bounds, entity), cx);
                    },
                )
                .size_full(),
            )
    }
}

/// Phase 0 probe (TERMCODE_PROBE_TIMING=1): key → first painted frame, and paints per second.
/// Measured when the frame is painted on the CPU side; GPU present adds up to one vsync.
#[derive(Default)]
struct Timing {
    key: Cell<Option<Instant>>,
    window_start: Cell<Option<Instant>>,
    paints: Cell<u32>,
}

impl Timing {
    fn painted(&self) {
        let now = Instant::now();
        if let Some(k) = self.key.take() {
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

#[allow(clippy::too_many_arguments)]
fn paint_frame(
    frame: &Frame,
    bounds: Bounds<Pixels>,
    cell: gpui::Size<Pixels>,
    base: &Font,
    font_size: Pixels,
    cursor_bounds: &Cell<Option<Bounds<Pixels>>>,
    window: &mut Window,
    cx: &mut App,
) {
    window.paint_quad(fill(bounds, hsla(frame.background)));
    let at = |col: usize, line: usize| point(bounds.origin.x + cell.width * col as f32, bounds.origin.y + cell.height * line as f32);

    for (line, runs) in frame.lines.iter().enumerate() {
        for run in runs {
            let origin = at(run.col, line);
            if run.bg != frame.background {
                window.paint_quad(fill(Bounds::new(origin, size(cell.width * run.cells as f32, cell.height)), hsla(run.bg)));
            }
            if run.text.trim().is_empty() && !run.underline && !run.strikeout {
                continue;
            }
            let mut font = base.clone();
            if run.bold {
                font.weight = FontWeight::BOLD;
            }
            if run.italic {
                font.style = FontStyle::Italic;
            }
            let color = hsla(run.fg);
            let text_run = TextRun {
                len: run.text.len(),
                font,
                color,
                background_color: None,
                underline: run.underline.then_some(UnderlineStyle { thickness: px(1.), color: Some(color), wavy: false }),
                strikethrough: run.strikeout.then_some(StrikethroughStyle { thickness: px(1.), color: Some(color) }),
            };
            // Multi-char runs are ASCII only, so forcing the cell advance keeps them on the grid.
            let force = (run.cells > 1 && run.text.len() == run.cells).then_some(cell.width);
            let shaped = window.text_system().shape_line(run.text.clone().into(), font_size, &[text_run], force);
            let _ = shaped.paint(origin, cell.height, TextAlign::Left, None, window, cx);
        }
    }

    cursor_bounds.set(None);
    if let Some(c) = frame.cursor {
        let origin = at(c.col, c.line);
        let block = Bounds::new(origin, cell);
        cursor_bounds.set(Some(block));
        let color = hsla(c.color);
        match c.shape {
            CursorShape::Beam => window.paint_quad(fill(Bounds::new(origin, size(px(2.), cell.height)), color)),
            CursorShape::Underline => window.paint_quad(fill(
                Bounds::new(point(origin.x, origin.y + cell.height - px(2.)), size(cell.width, px(2.))),
                color,
            )),
            CursorShape::HollowBlock => window.paint_quad(outline(block, color, gpui::BorderStyle::Solid)),
            // Block is baked into the frame's runs; Hidden never reaches here.
            _ => {}
        }
    }
}

/// Text input path: typed characters and IME commits go to the PTY. Composition (preedit) is not
/// drawn yet; the IME window shows it next to the cursor.
impl EntityInputHandler for TermView {
    fn text_for_range(&mut self, _: Range<usize>, _: &mut Option<Range<usize>>, _: &mut Window, _: &mut Context<Self>) -> Option<String> {
        None
    }
    fn selected_text_range(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) -> Option<UTF16Selection> {
        Some(UTF16Selection { range: 0..0, reversed: false })
    }
    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        None
    }
    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {}
    fn replace_text_in_range(&mut self, _: Option<Range<usize>>, text: &str, _: &mut Window, _: &mut Context<Self>) {
        self.mark_key();
        self.term.input(text.as_bytes());
    }
    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        _: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) {
    }
    fn bounds_for_range(&mut self, _: Range<usize>, _: Bounds<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<Bounds<Pixels>> {
        self.cursor_bounds.get()
    }
    fn character_index_for_point(&mut self, _: gpui::Point<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        None
    }
}

fn main() {
    gpui_platform::application().run(|cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(1000.), px(650.)), cx);
        let opened = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(gpui::TitlebarOptions { title: Some("termcode".into()), ..Default::default() }),
                app_id: Some("termcode".into()),
                ..Default::default()
            },
            |window, cx| cx.new(|cx| TermView::new(window, cx)),
        );
        if let Err(e) = opened {
            eprintln!("termcode: failed to open window: {e:#}");
            // cx.quit() here leaves the event loop spinning at 100% CPU (no window ever opened).
            std::process::exit(1);
        }
        cx.on_window_closed(|cx, _| cx.quit()).detach();
        cx.activate(true);
    });
}
