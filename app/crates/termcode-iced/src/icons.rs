//! Small line icons drawn as vectors (the bundled fonts have no search, folder or grid glyphs,
//! and system fonts differ between Windows and Linux). Each is drawn on a 16-unit grid scaled to
//! the icon's size, so they stay crisp at any zoom.
use iced::widget::canvas::{self, Frame, Geometry, Path, Stroke};
use iced::{Color, Element, Length, Point, Rectangle, Renderer, Size, Theme, mouse};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    /// A magnifier.
    Search,
    /// The scopes: one tab, a workspace (a folder), everything (a globe).
    Tab,
    Folder,
    Globe,
    /// The views: thumbnails (a 2×2 grid), a list, details (a picture and lines a row).
    Grid,
    List,
    Details,
    /// Selection: an empty box, a ticked one.
    Box,
    Ticked,
    /// A page with a folded corner (a document), a chain link.
    Page,
    Link,
    /// ×, for the red remove box.
    Cross,
    /// A tray with an arrow into it (drop files here).
    Drop,
    /// Corners pointing out (widen), corners pointing in (dock back), a bar (minimize).
    Expand,
    Dock,
    Minimize,
    /// A push pin: as an outline (pin it), filled (pinned).
    Pin,
    Pinned,
    /// A speaker: with a wave (sounds on), crossed out (muted), filled with two waves (always on).
    Sound,
    Muted,
    Loud,
    /// Arrows: move up (earlier), move down (later).
    Up,
    Down,
    /// What a workspace uses: a chip with pins (CPU), a memory stick (RAM), a graphics card with
    /// its fan (GPU), a card's memory as stacked layers (VRAM).
    Cpu,
    Ram,
    Gpu,
    Vram,
    /// Workspace profiles: a checklist (Standard), a dumbbell (Heavy), an open book (Research),
    /// a lightning bolt (Tasking).
    Checklist,
    Dumbbell,
    Book,
    Bolt,
    /// A microphone (voice input), and filled while it records.
    Mic,
    MicOn,
}

/// `icon` at `size` px, in `color`.
pub fn icon<'a, M: 'a>(icon: Icon, size: f32, color: Color) -> Element<'a, M> {
    canvas::Canvas::new(Draw { icon, color }).width(Length::Fixed(size)).height(Length::Fixed(size)).into()
}

struct Draw {
    icon: Icon,
    color: Color,
}

impl<M> canvas::Program<M> for Draw {
    type State = ();

    fn draw(&self, _: &(), renderer: &Renderer, _: &Theme, bounds: Rectangle, _: mouse::Cursor) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let k = bounds.width.min(bounds.height) / 16.0;
        let pt = |x: f32, y: f32| Point::new(x * k, y * k);
        let sz = |w: f32, h: f32| Size::new(w * k, h * k);
        let c = self.color;
        // Lines 1.4 units wide, at least a pixel.
        let line = Stroke::default()
            .with_color(c)
            .with_width((1.4 * k).max(1.0))
            .with_line_cap(canvas::LineCap::Round)
            .with_line_join(canvas::LineJoin::Round);
        let rect = |f: &mut Frame, x, y, w, h, r: f32| f.stroke(&Path::rounded_rectangle(pt(x, y), sz(w, h), (r * k).into()), line);
        let solid = |f: &mut Frame, x, y, w, h, r: f32| f.fill(&Path::rounded_rectangle(pt(x, y), sz(w, h), (r * k).into()), c);
        let seg = |f: &mut Frame, a: (f32, f32), b: (f32, f32)| f.stroke(&Path::line(pt(a.0, a.1), pt(b.0, b.1)), line);
        let poly = |f: &mut Frame, pts: &[(f32, f32)], close: bool| {
            let p = Path::new(|b| {
                b.move_to(pt(pts[0].0, pts[0].1));
                for &(x, y) in &pts[1..] {
                    b.line_to(pt(x, y));
                }
                if close {
                    b.close();
                }
            });
            f.stroke(&p, line);
        };
        let f = &mut frame;
        match self.icon {
            Icon::Search => {
                f.stroke(&Path::circle(pt(6.8, 6.8), 4.6 * k), line);
                seg(f, (10.3, 10.3), (14.2, 14.2));
            }
            Icon::Tab => {
                // A window with its title bar filled.
                rect(f, 2.0, 3.0, 12.0, 10.0, 1.6);
                solid(f, 2.0, 3.0, 12.0, 3.4, 1.4);
            }
            Icon::Folder => poly(f, &[(1.8, 4.0), (6.2, 4.0), (7.8, 5.8), (14.2, 5.8), (14.2, 13.0), (1.8, 13.0)], true),
            Icon::Globe => {
                f.stroke(&Path::circle(pt(8.0, 8.0), 6.0 * k), line);
                seg(f, (2.2, 8.0), (13.8, 8.0));
                let meridian = Path::new(|b| {
                    b.ellipse(canvas::path::arc::Elliptical {
                        center: pt(8.0, 8.0),
                        radii: iced::Vector::new(2.6 * k, 6.0 * k),
                        rotation: iced::Radians(0.0),
                        start_angle: iced::Radians(0.0),
                        end_angle: iced::Radians(std::f32::consts::TAU),
                    })
                });
                f.stroke(&meridian, line);
            }
            Icon::Grid => {
                for (x, y) in [(2.0, 2.0), (9.0, 2.0), (2.0, 9.0), (9.0, 9.0)] {
                    solid(f, x, y, 5.0, 5.0, 1.2);
                }
            }
            Icon::List => {
                for y in [3.5, 8.0, 12.5] {
                    solid(f, 1.6, y - 1.0, 2.0, 2.0, 1.0);
                    seg(f, (6.0, y), (14.4, y));
                }
            }
            Icon::Details => {
                for y in [2.0, 9.0] {
                    solid(f, 1.6, y, 5.0, 5.0, 1.0);
                    seg(f, (8.6, y + 1.2), (14.4, y + 1.2));
                    seg(f, (8.6, y + 3.8), (12.4, y + 3.8));
                }
            }
            Icon::Box => rect(f, 2.0, 2.0, 12.0, 12.0, 2.6),
            Icon::Ticked => {
                solid(f, 1.3, 1.3, 13.4, 13.4, 3.0);
                // Black on a light box (throbac's white accent), white on a dark one.
                let light = 0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b > 0.6;
                let tick = Stroke { style: canvas::Style::Solid(if light { Color::BLACK } else { Color::WHITE }), ..line };
                let p = Path::new(|b| {
                    b.move_to(pt(4.4, 8.2));
                    b.line_to(pt(7.0, 10.8));
                    b.line_to(pt(11.8, 5.4));
                });
                f.stroke(&p, Stroke { width: (1.8 * k).max(1.0), ..tick });
            }
            Icon::Page => {
                poly(f, &[(3.0, 1.6), (9.6, 1.6), (13.0, 5.0), (13.0, 14.4), (3.0, 14.4)], true);
                poly(f, &[(9.4, 1.8), (9.4, 5.2), (12.8, 5.2)], false);
                seg(f, (5.6, 8.6), (10.4, 8.6));
                seg(f, (5.6, 11.4), (10.4, 11.4));
            }
            Icon::Link => {
                // Two rounded links, crossing at the middle.
                for (x, y) in [(1.4, 6.0), (6.6, 6.0)] {
                    rect(f, x, y, 8.0, 4.4, 2.2);
                }
            }
            Icon::Cross => {
                seg(f, (4.5, 4.5), (11.5, 11.5));
                seg(f, (11.5, 4.5), (4.5, 11.5));
            }
            Icon::Expand => {
                for (a, b, c) in [
                    ((2.0, 6.0), (2.0, 2.0), (6.0, 2.0)),
                    ((10.0, 2.0), (14.0, 2.0), (14.0, 6.0)),
                    ((14.0, 10.0), (14.0, 14.0), (10.0, 14.0)),
                    ((6.0, 14.0), (2.0, 14.0), (2.0, 10.0)),
                ] {
                    poly(f, &[a, b, c], false);
                }
            }
            Icon::Dock => {
                for (a, b, c) in [
                    ((2.0, 6.0), (6.0, 6.0), (6.0, 2.0)),
                    ((10.0, 2.0), (10.0, 6.0), (14.0, 6.0)),
                    ((14.0, 10.0), (10.0, 10.0), (10.0, 14.0)),
                    ((6.0, 14.0), (6.0, 10.0), (2.0, 10.0)),
                ] {
                    poly(f, &[a, b, c], false);
                }
            }
            Icon::Minimize => seg(f, (3.0, 12.5), (13.0, 12.5)),
            Icon::Pin | Icon::Pinned => {
                // Its head, a body widening to a collar, the needle below.
                seg(f, (5.0, 1.8), (11.0, 1.8));
                let body = [(6.4, 1.8), (9.6, 1.8), (10.0, 7.0), (12.6, 9.6), (3.4, 9.6), (6.0, 7.0)];
                if self.icon == Icon::Pinned {
                    let p = Path::new(|b| {
                        b.move_to(pt(body[0].0, body[0].1));
                        for &(x, y) in &body[1..] {
                            b.line_to(pt(x, y));
                        }
                        b.close();
                    });
                    f.fill(&p, c);
                }
                poly(f, &body, true);
                seg(f, (8.0, 9.6), (8.0, 14.6));
            }
            Icon::Sound | Icon::Muted | Icon::Loud => {
                // The box and its cone.
                let cone = [(1.8, 6.0), (4.6, 6.0), (8.2, 2.8), (8.2, 13.2), (4.6, 10.0), (1.8, 10.0)];
                if self.icon == Icon::Loud {
                    let p = Path::new(|b| {
                        b.move_to(pt(cone[0].0, cone[0].1));
                        for &(x, y) in &cone[1..] {
                            b.line_to(pt(x, y));
                        }
                        b.close();
                    });
                    f.fill(&p, c);
                }
                poly(f, &cone, true);
                let wave = |f: &mut Frame, r: f32| {
                    let arc = Path::new(|b| {
                        b.arc(canvas::path::Arc {
                            center: pt(8.2, 8.0),
                            radius: r * k,
                            start_angle: iced::Radians(-0.85),
                            end_angle: iced::Radians(0.85),
                        });
                    });
                    f.stroke(&arc, line);
                };
                match self.icon {
                    Icon::Muted => {
                        seg(f, (10.6, 5.6), (14.6, 10.4));
                        seg(f, (14.6, 5.6), (10.6, 10.4));
                    }
                    Icon::Loud => {
                        wave(f, 3.2);
                        wave(f, 6.0);
                    }
                    _ => wave(f, 3.6),
                }
            }
            Icon::Up | Icon::Down => {
                // A shaft and its head, pointing up; flipped for down.
                let y = |v: f32| if self.icon == Icon::Up { v } else { 16.0 - v };
                seg(f, (8.0, y(2.6)), (8.0, y(13.6)));
                poly(f, &[(3.4, y(7.2)), (8.0, y(2.6)), (12.6, y(7.2))], false);
            }
            Icon::Cpu => {
                rect(f, 3.6, 3.6, 8.8, 8.8, 1.4);
                solid(f, 6.4, 6.4, 3.2, 3.2, 0.6);
                for v in [6.4, 9.6] {
                    seg(f, (v, 1.2), (v, 3.6));
                    seg(f, (v, 12.4), (v, 14.8));
                    seg(f, (1.2, v), (3.6, v));
                    seg(f, (12.4, v), (14.8, v));
                }
            }
            Icon::Ram => {
                rect(f, 1.2, 4.2, 13.6, 6.6, 1.0);
                for x in [3.4, 6.6, 9.8] {
                    solid(f, x, 6.0, 2.4, 3.0, 0.4);
                }
                for x in [3.0, 5.0, 7.0, 9.0, 11.0, 13.0] {
                    seg(f, (x, 10.8), (x, 13.0));
                }
            }
            Icon::Gpu => {
                rect(f, 1.6, 3.6, 12.8, 8.4, 1.2);
                f.stroke(&Path::circle(pt(6.4, 7.8), 2.4 * k), line);
                solid(f, 10.0, 6.0, 2.6, 1.4, 0.4);
                solid(f, 10.0, 8.4, 2.6, 1.4, 0.4);
                seg(f, (4.0, 12.0), (4.0, 14.2));
                seg(f, (4.0, 14.2), (11.0, 14.2));
            }
            Icon::Vram => {
                for y in [2.6, 6.6, 10.6] {
                    rect(f, 2.0, y, 12.0, 2.8, 0.8);
                }
            }
            Icon::Checklist => {
                for (k, y) in [3.6, 8.0, 12.4].into_iter().enumerate() {
                    if k < 2 {
                        poly(f, &[(1.4, y), (2.8, y + 1.3), (5.0, y - 1.4)], false);
                    } else {
                        rect(f, 1.6, y - 1.6, 3.2, 3.2, 0.6);
                    }
                    seg(f, (7.2, y), (14.4, y));
                }
            }
            Icon::Dumbbell => {
                seg(f, (4.2, 8.0), (11.8, 8.0));
                solid(f, 2.6, 3.6, 2.4, 8.8, 0.8);
                solid(f, 11.0, 3.6, 2.4, 8.8, 0.8);
                solid(f, 0.8, 5.8, 2.2, 4.4, 0.6);
                solid(f, 13.0, 5.8, 2.2, 4.4, 0.6);
            }
            Icon::Book => {
                poly(f, &[(8.0, 4.2), (8.0, 14.0), (1.4, 12.4), (1.4, 2.6)], true);
                poly(f, &[(8.0, 4.2), (14.6, 2.6), (14.6, 12.4), (8.0, 14.0)], true);
                seg(f, (3.4, 5.6), (6.2, 6.3));
                seg(f, (3.4, 8.4), (6.2, 9.1));
                seg(f, (9.8, 6.3), (12.6, 5.6));
                seg(f, (9.8, 9.1), (12.6, 8.4));
            }
            Icon::Bolt => {
                let pts = [(9.8, 1.0), (3.0, 9.2), (7.4, 9.2), (6.2, 15.0), (13.0, 6.6), (8.6, 6.6), (9.8, 1.0)];
                let bolt = Path::new(|b| {
                    b.move_to(pt(pts[0].0, pts[0].1));
                    for &(x, y) in &pts[1..] {
                        b.line_to(pt(x, y));
                    }
                    b.close();
                });
                f.fill(&bolt, c);
                f.stroke(&bolt, Stroke { width: (0.8 * k).max(0.8), ..line });
            }
            Icon::Mic | Icon::MicOn => {
                if self.icon == Icon::MicOn {
                    solid(f, 5.6, 1.4, 4.8, 8.6, 2.4);
                } else {
                    rect(f, 5.6, 1.4, 4.8, 8.6, 2.4);
                }
                // The stand: a half ring under it, a stem, a foot.
                let arc: Vec<(f32, f32)> = (0..=10)
                    .map(|i| {
                        let a = std::f32::consts::PI * i as f32 / 10.0;
                        (8.0 + 4.6 * a.cos(), 7.4 + 4.6 * a.sin())
                    })
                    .collect();
                poly(f, &arc, false);
                seg(f, (8.0, 12.0), (8.0, 14.4));
                seg(f, (5.4, 14.4), (10.6, 14.4));
            }
            Icon::Drop => {
                poly(f, &[(2.0, 9.0), (2.0, 14.0), (14.0, 14.0), (14.0, 9.0)], false);
                seg(f, (8.0, 1.8), (8.0, 10.0));
                poly(f, &[(4.8, 7.0), (8.0, 10.2), (11.2, 7.0)], false);
            }
        }
        vec![frame.into_geometry()]
    }
}
