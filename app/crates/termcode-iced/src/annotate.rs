//! The image viewer and annotator (an asset image opens here): the image, fitted to
//! the window, with tools to mark it up (rectangle, ellipse, arrow, freehand; red, yellow or
//! blue), each mark numbered with a note beside the image. "Send to Claude" draws the marks into
//! a copy of the image (its pixels: no vector layer), stores it with the original, and puts both
//! with a line per mark (what and where it is) into a Claude tab's input: a Chat tab's as images,
//! a Native tab's as the files' paths, which Claude Code turns into images. Nothing is sent: you
//! read it over and press Enter.
//!
//! "Save editable…" writes a `.throbac-marks.json` that holds the image (as PNG, base64) and the
//! marks, so it opens here again (from Assets, or dropped on the window) to go on marking;
//! "Save PNG…" writes the marked copy as an image.
//!
//! Marks live in image pixels; the stage converts to and from the screen. They are drawn with
//! quads (round dots along a stroke), so no canvas feature is needed, and the copy sent to Claude
//! is rasterised here the same way.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer::{self, Quad};
use iced::advanced::text::{self as atext, Text};
use iced::advanced::widget::{self, Tree, Widget};
use iced::advanced::{Clipboard, Shell};
use iced::alignment::Vertical;
use iced::font::Weight;
use iced::widget::{Space, button, column, container, row, scrollable, text, text_input};
use iced::{Alignment, Background, Border, Color, Element, Event, Font, Length, Pixels, Point, Rectangle, Size, mouse};
use image::RgbaImage;

use crate::theme::{p, shape};
use crate::{Message, UI_FONT};

/// The longest side kept (Claude's limit, as images.rs prepares them).
const MAX_SIDE: u32 = 2000;
/// The most the viewer zooms: 400% of the image's own pixels.
const MAX_SCALE: f32 = 4.0;
/// One zoom step (Ctrl+= / Ctrl+-, the buttons, a wheel notch).
pub const ZOOM_STEP: f32 = 1.25;
const CIRCLED: [&str; 20] = ["①", "②", "③", "④", "⑤", "⑥", "⑦", "⑧", "⑨", "⑩", "⑪", "⑫", "⑬", "⑭", "⑮", "⑯", "⑰", "⑱", "⑲", "⑳"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    Select,
    Rect,
    Ellipse,
    Arrow,
    Free,
}

impl Tool {
    const ALL: [(Tool, &'static str, &'static str); 5] = [
        (Tool::Select, "Select", "V"),
        (Tool::Rect, "Rectangle", "R"),
        (Tool::Ellipse, "Ellipse", "E"),
        (Tool::Arrow, "Arrow", "A"),
        (Tool::Free, "Freehand", "F"),
    ];

    fn noun(self) -> &'static str {
        match self {
            Tool::Rect => "rectangle",
            Tool::Ellipse => "ellipse",
            Tool::Arrow => "arrow",
            Tool::Free | Tool::Select => "freehand mark",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Colour {
    Red,
    Yellow,
    Blue,
}

impl Colour {
    const ALL: [Colour; 3] = [Colour::Red, Colour::Yellow, Colour::Blue];

    fn rgb(self) -> [u8; 3] {
        match self {
            Colour::Red => [0xff, 0x4d, 0x5e],
            Colour::Yellow => [0xff, 0xc8, 0x3d],
            Colour::Blue => [0x1e, 0x9b, 0xff],
        }
    }

    fn color(self) -> Color {
        let [r, g, b] = self.rgb();
        Color::from_rgb8(r, g, b)
    }

    /// The number's colour on this mark's badge.
    fn on(self) -> [u8; 3] {
        if self == Colour::Yellow { [0x14, 0x14, 0x13] } else { [0xff, 0xff, 0xff] }
    }

    fn name(self) -> &'static str {
        match self {
            Colour::Red => "red",
            Colour::Yellow => "yellow",
            Colour::Blue => "blue",
        }
    }
}

/// One mark, in image pixels: two corners (rectangle, ellipse), from and to (arrow), or the
/// points of a freehand line.
#[derive(Debug, Clone, PartialEq)]
pub struct Mark {
    pub kind: Tool,
    pub colour: Colour,
    pub pts: Vec<(f32, f32)>,
    pub note: String,
}

impl Mark {
    /// Left, top, right, bottom.
    fn bbox(&self) -> (f32, f32, f32, f32) {
        let xs = self.pts.iter().map(|p| p.0);
        let ys = self.pts.iter().map(|p| p.1);
        (xs.clone().fold(f32::MAX, f32::min), ys.clone().fold(f32::MAX, f32::min), xs.fold(f32::MIN, f32::max), ys.fold(f32::MIN, f32::max))
    }

    /// Where its number sits: the box's top left; an arrow's or a line's start.
    fn anchor(&self) -> (f32, f32) {
        match self.kind {
            Tool::Arrow | Tool::Free => self.pts[0],
            _ => {
                let (l, t, _, _) = self.bbox();
                (l, t)
            }
        }
    }

    /// The lines it's drawn with, in image pixels.
    fn strokes(&self, head: f32) -> Vec<((f32, f32), (f32, f32))> {
        let (a, b) = (self.pts[0], *self.pts.last().unwrap_or(&self.pts[0]));
        match self.kind {
            Tool::Rect | Tool::Select => {
                let (l, t, r, btm) = self.bbox();
                vec![((l, t), (r, t)), ((r, t), (r, btm)), ((r, btm), (l, btm)), ((l, btm), (l, t))]
            }
            Tool::Ellipse => {
                let (l, t, r, btm) = self.bbox();
                let (cx, cy, rx, ry) = ((l + r) / 2.0, (t + btm) / 2.0, ((r - l) / 2.0).max(1.0), ((btm - t) / 2.0).max(1.0));
                let n = 96;
                let at = |i: usize| {
                    let th = i as f32 / n as f32 * std::f32::consts::TAU;
                    (cx + rx * th.cos(), cy + ry * th.sin())
                };
                (0..n).map(|i| (at(i), at(i + 1))).collect()
            }
            Tool::Arrow => {
                let ang = (b.1 - a.1).atan2(b.0 - a.0);
                let wing = |d: f32| (b.0 - head * (ang + d).cos(), b.1 - head * (ang + d).sin());
                vec![(a, b), (b, wing(-0.45)), (b, wing(0.45))]
            }
            Tool::Free => self.pts.windows(2).map(|w| (w[0], w[1])).collect(),
        }
    }

    /// Close enough to `p` (within `tol` image pixels) to pick it.
    fn hit(&self, p: (f32, f32), tol: f32) -> bool {
        match self.kind {
            Tool::Rect | Tool::Ellipse | Tool::Select => {
                let (l, t, r, b) = self.bbox();
                p.0 >= l - tol && p.0 <= r + tol && p.1 >= t - tol && p.1 <= b + tol
            }
            _ => self.strokes(0.0).iter().any(|&(a, b)| dist_seg(p, a, b) < tol),
        }
    }

    /// Big enough to keep (a click without a drag makes nothing).
    fn kept(&self) -> bool {
        let (l, t, r, b) = self.bbox();
        r - l >= 6.0 || b - t >= 6.0
    }

    fn shift(&mut self, dx: f32, dy: f32) {
        for p in &mut self.pts {
            p.0 += dx;
            p.1 += dy;
        }
    }
}

fn dist_seg(p: (f32, f32), a: (f32, f32), b: (f32, f32)) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let l = dx * dx + dy * dy;
    let t = if l > 0.0 { (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / l).clamp(0.0, 1.0) } else { 0.0 };
    ((p.0 - a.0 - t * dx).powi(2) + (p.1 - a.1 - t * dy).powi(2)).sqrt()
}

/// Line width and badge radius in image pixels, for an image whose longer side is `long`.
fn sizes(long: f32) -> (f32, f32) {
    ((long / 450.0).max(3.0), (long / 75.0).max(12.0))
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Drag {
    Draw,
    Move((f32, f32), bool),
}

/// The open viewer.
pub struct Annotator {
    /// The image, or the marks file it was opened from.
    pub path: PathBuf,
    pub name: String,
    /// The image store's id when it's one of throbac's images (it's then the original as is).
    pub image_id: Option<String>,
    /// The tab the image came from, when known (Send goes there first).
    pub tab: Option<u64>,
    pixels: Arc<RgbaImage>,
    handle: iced::widget::image::Handle,
    pub marks: Vec<Mark>,
    hist: Vec<Vec<Mark>>,
    tool: Tool,
    colour: Colour,
    sel: Option<usize>,
    drag: Option<Drag>,
    /// Sending (drawing and storing the copy, off the UI thread).
    pub sending: bool,
    /// A save dialog is open, or the file is being written.
    pub saving: bool,
    /// The stage's size on screen (from the stage itself), for zooming from keys and buttons.
    stage: Size,
    /// Times the fitted size (1: the whole image fits, as it opens).
    zoom: f32,
    /// The image point (in its pixels) at the stage's centre.
    centre: (f32, f32),
}

#[derive(Debug, Clone)]
pub enum Msg {
    Tool(Tool),
    Colour(Colour),
    /// Pointer on the image, in image pixels.
    Press((f32, f32)),
    Drag((f32, f32)),
    Release,
    Note(usize, String),
    Pick(usize),
    Undo,
    Delete,
    Send,
    Save(Save),
    Close,
    /// A key nothing else took (no note field has focus).
    Key(char),
    /// The stage's size on screen changed.
    Stage(Size),
    /// Zoom by a factor, keeping the point this far (screen pixels) from the stage's centre in
    /// place: the pointer's, or (0, 0) for the keys and buttons.
    ZoomAt(f32, (f32, f32)),
    /// Move the zoomed image by this much on screen (a middle drag, the wheel).
    Pan(f32, f32),
    /// Back to the whole image.
    Fit,
}

/// The two saves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Save {
    /// The image and its marks, to open here again (`.throbac-marks.json`).
    Editable,
    /// The marked copy as a PNG.
    Png,
}

/// The image at `path`, downscaled to 2000 px on its longer side. Run off the UI thread.
pub fn load(path: &Path) -> Result<RgbaImage, String> {
    let img = image::ImageReader::open(path)
        .map_err(|e| e.to_string())?
        .with_guessed_format()
        .map_err(|e| e.to_string())?
        .decode()
        .map_err(|e| format!("It can't be read: {e}"))?;
    let img =
        if img.width().max(img.height()) > MAX_SIDE { img.resize(MAX_SIDE, MAX_SIDE, image::imageops::FilterType::Triangle) } else { img };
    Ok(img.to_rgba8())
}

/// What opening found: the pixels, and the marks and name a marks file kept.
#[derive(Debug, Clone)]
pub struct Opened {
    pub pixels: Arc<RgbaImage>,
    pub marks: Vec<Mark>,
    pub name: Option<String>,
}

/// An image, or a marks file with its image and marks. Run off the UI thread.
pub fn open(path: &Path) -> Result<Opened, String> {
    if is_marks_file(path) {
        let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
        return from_json(&text);
    }
    Ok(Opened { pixels: Arc::new(load(path)?), marks: Vec::new(), name: None })
}

/// The ending of a saved copy's file.
pub const MARKS_EXT: &str = ".throbac-marks.json";

/// A saved copy (by its name), which opens in the annotator with its marks. Also a copy the
/// Assets list numbered on a name clash ("shot.throbac-marks 2.json").
pub fn is_marks_file(path: &Path) -> bool {
    path.file_name().is_some_and(|n| {
        n.to_string_lossy()
            .to_ascii_lowercase()
            .strip_suffix(".json")
            .is_some_and(|s| s.contains(".throbac-marks") || s.contains(".termcode-marks"))
    })
}

impl Tool {
    fn key(self) -> &'static str {
        match self {
            Tool::Rect | Tool::Select => "rect",
            Tool::Ellipse => "ellipse",
            Tool::Arrow => "arrow",
            Tool::Free => "free",
        }
    }

    fn from_key(k: &str) -> Option<Tool> {
        [Tool::Rect, Tool::Ellipse, Tool::Arrow, Tool::Free].into_iter().find(|t| t.key() == k)
    }
}

/// A saved copy: the image as PNG (base64), its size (the marks are in its pixels), the marks,
/// and where the image was first opened from (for reference only).
pub fn to_json(pixels: &RgbaImage, marks: &[Mark], name: &str, source: &Path) -> Result<String, String> {
    use base64::Engine;
    let png = png_bytes(pixels)?;
    let marks: Vec<serde_json::Value> = marks
        .iter()
        .map(|m| serde_json::json!({"kind": m.kind.key(), "colour": m.colour.name(), "pts": m.pts.iter().map(|p| [p.0, p.1]).collect::<Vec<_>>(), "note": m.note}))
        .collect();
    let v = serde_json::json!({
        "throbac": "marks",
        "version": 1,
        "name": name,
        "source": source.to_string_lossy(),
        "width": pixels.width(),
        "height": pixels.height(),
        "image": base64::engine::general_purpose::STANDARD.encode(png),
        "marks": marks,
    });
    serde_json::to_string_pretty(&v).map_err(|e| e.to_string())
}

/// Reads a saved copy. Marks that don't make sense (no points, an unknown kind, points that
/// aren't numbers, too small to see) are left out, points are kept on the image, and an unknown
/// colour is red.
pub fn from_json(text: &str) -> Result<Opened, String> {
    use base64::Engine;
    let v: serde_json::Value = serde_json::from_str(text).map_err(|e| format!("It isn't a throbac marks file: {e}"))?;
    if v["throbac"] != "marks" && v["termcode"] != "marks" {
        return Err("It isn't a throbac marks file.".into());
    }
    let png =
        v["image"].as_str().and_then(|s| base64::engine::general_purpose::STANDARD.decode(s).ok()).ok_or("The file has no image in it.")?;
    let img = image::load_from_memory(&png).map_err(|e| format!("Its image can't be read: {e}"))?;
    let img =
        if img.width().max(img.height()) > MAX_SIDE { img.resize(MAX_SIDE, MAX_SIDE, image::imageops::FilterType::Triangle) } else { img };
    let pixels = img.to_rgba8();
    let (w, h) = (pixels.width() as f32, pixels.height() as f32);
    // Marks are in the pixels of the size saved with them; a different image size scales them.
    let (sx, sy) = match (v["width"].as_f64(), v["height"].as_f64()) {
        (Some(sw), Some(sh)) if sw > 0.0 && sh > 0.0 => (w / sw as f32, h / sh as f32),
        _ => (1.0, 1.0),
    };
    let colour = |s: &str| Colour::ALL.into_iter().find(|c| c.name() == s);
    let marks = v["marks"]
        .as_array()
        .map(|a| a.as_slice())
        .unwrap_or_default()
        .iter()
        .filter_map(|m| {
            let kind = Tool::from_key(m["kind"].as_str()?)?;
            let colour = m["colour"].as_str().and_then(colour).unwrap_or(Colour::Red);
            let pts: Option<Vec<(f32, f32)>> = m["pts"]
                .as_array()?
                .iter()
                .map(|p| {
                    let (x, y) = (p[0].as_f64()? as f32 * sx, p[1].as_f64()? as f32 * sy);
                    (x.is_finite() && y.is_finite()).then(|| (x.clamp(0.0, w), y.clamp(0.0, h)))
                })
                .collect();
            let mut pts = pts?;
            if pts.is_empty() {
                return None;
            }
            if kind != Tool::Free {
                // Two points: the corners, or from and to.
                pts = vec![pts[0], *pts.last().unwrap_or(&pts[0])];
            }
            Some(Mark { kind, colour, pts, note: m["note"].as_str().unwrap_or_default().to_owned() })
        })
        // Too small to see, as a click without a drag.
        .filter(Mark::kept)
        .collect();
    Ok(Opened { pixels: Arc::new(pixels), marks, name: v["name"].as_str().filter(|n| !n.trim().is_empty()).map(str::to_owned) })
}

fn png_bytes(img: &RgbaImage) -> Result<Vec<u8>, String> {
    let mut png = std::io::Cursor::new(Vec::new());
    img.write_to(&mut png, image::ImageFormat::Png).map_err(|e| e.to_string())?;
    Ok(png.into_inner())
}

/// A file name made from the image's name: no image or marks-file ending, no characters a file
/// name can't have; the image file's own name when nothing is left.
pub fn file_stem(name: &str, path: &Path) -> String {
    let lower = name.to_ascii_lowercase();
    let mut s = name;
    if lower.ends_with(MARKS_EXT) {
        s = &name[..name.len() - MARKS_EXT.len()];
    } else if let Some((stem, ext)) = name.rsplit_once('.')
        && ["png", "jpg", "jpeg", "webp"].contains(&ext.to_ascii_lowercase().as_str())
    {
        s = stem;
    }
    let clean: String = s.chars().filter(|c| !"/\\:*?\"<>|#".contains(*c) && !c.is_control()).collect();
    let clean = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    if clean.is_empty() || clean.starts_with('.') {
        let own = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        return if own.is_empty() || own == name { "image".into() } else { file_stem(&own, Path::new("")) };
    }
    clean
}

/// The save dialog's first name: "shot.throbac-marks.json", "shot-marked.png".
pub fn save_name(kind: Save, name: &str, path: &Path) -> String {
    let stem = file_stem(name, path);
    match kind {
        Save::Editable => format!("{stem}{MARKS_EXT}"),
        Save::Png => format!("{stem}-marked.png"),
    }
}

/// The path picked in the save dialog, with the ending its kind needs (a marks file only opens
/// here again by its ending).
pub fn with_ending(kind: Save, picked: PathBuf) -> PathBuf {
    let name = picked.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let lower = name.to_ascii_lowercase();
    let fixed = match kind {
        Save::Editable if is_marks_file(&picked) => return picked,
        Save::Editable => format!("{}{MARKS_EXT}", name.strip_suffix(".json").unwrap_or(&name)),
        Save::Png if lower.ends_with(".png") => return picked,
        Save::Png => format!("{name}.png"),
    };
    picked.with_file_name(fixed)
}

/// Where Send goes: the tab the image came from while it's a running Claude tab, else the
/// shown tab when it's one. `claude`: the running Claude tabs, Chat or Native view.
pub fn target(origin: Option<u64>, shown: Option<u64>, claude: &[u64]) -> Option<u64> {
    origin.filter(|t| claude.contains(t)).or_else(|| shown.filter(|t| claude.contains(t)))
}

/// The message's text after its images. `first`: what the first image is called ("Image #3",
/// "The first image"); `second` the original's. No marks: nothing to say.
pub fn message_text(first: &str, second: &str, lines: &[String]) -> Option<String> {
    (!lines.is_empty()).then(|| format!("{first} is my marked-up copy of {second}.\n{}", lines.join("\n")))
}

/// What a Native-view Claude gets, as two pastes: the files' paths, the marked copy first
/// (Claude Code turns a pasted image path into an image), then the text. Without bracketed
/// paste every line break would be Enter, so the text is then one line: nothing is sent.
pub fn native_pastes(marked: Option<&Path>, original: &Path, lines: &[String], bracketed: bool) -> (String, Option<String>) {
    let quote = |p: &Path| crate::terminal::shell_quote(&p.to_string_lossy());
    let paths = marked.into_iter().chain([original]).map(quote).collect::<Vec<_>>().join(" ");
    let lines: Vec<String> = lines.iter().map(|l| l.replace(['\n', '\r'], " ")).collect();
    let text = message_text("The first image", "the second (the original)", &lines)
        .map(|t| format!(" {}", if bracketed { t } else { t.replace('\n', " · ") }));
    (paths, text)
}

impl Annotator {
    pub fn new(path: PathBuf, name: String, image_id: Option<String>, tab: Option<u64>, opened: Opened) -> Annotator {
        let pixels = opened.pixels;
        let handle = iced::widget::image::Handle::from_rgba(pixels.width(), pixels.height(), pixels.as_raw().clone());
        let name = opened.name.unwrap_or(name);
        let centre = (pixels.width() as f32 / 2.0, pixels.height() as f32 / 2.0);
        Annotator {
            path,
            name,
            image_id,
            tab,
            pixels,
            handle,
            marks: opened.marks,
            hist: Vec::new(),
            tool: Tool::Rect,
            colour: Colour::Red,
            sel: None,
            drag: None,
            sending: false,
            saving: false,
            stage: Size::ZERO,
            zoom: 1.0,
            centre,
        }
    }

    /// Screen pixels per image pixel in a stage of `view`: the fit (never enlarged) times the zoom.
    fn scale_in(&self, view: Size) -> f32 {
        let (w, h) = self.size();
        let fit = if view.width > 0.0 && view.height > 0.0 { (view.width / w).min(view.height / h).min(1.0) } else { 1.0 };
        fit * self.zoom
    }

    /// The zoom as a percentage of the image's own pixels.
    pub fn percent(&self) -> u32 {
        (self.scale_in(self.stage) * 100.0).round() as u32
    }

    /// `centre` moved so the image covers the stage where it's bigger than it, and is centred
    /// where it's smaller.
    fn kept_centre(&self, centre: (f32, f32), view: Size) -> (f32, f32) {
        let (w, h) = self.size();
        let s = self.scale_in(view);
        let axis = |c: f32, len: f32, v: f32| if len * s <= v { len / 2.0 } else { c.clamp(v / (2.0 * s), len - v / (2.0 * s)) };
        (axis(centre.0, w, view.width), axis(centre.1, h, view.height))
    }

    /// The image's rectangle on screen in a stage at `bounds`, and its scale.
    fn placed(&self, bounds: Rectangle) -> (Rectangle, f32) {
        let s = self.scale_in(bounds.size());
        let (w, h) = self.size();
        let c = self.kept_centre(self.centre, bounds.size());
        (Rectangle::new(Point::new(bounds.center_x() - c.0 * s, bounds.center_y() - c.1 * s), Size::new(w * s, h * s)), s)
    }

    fn size(&self) -> (f32, f32) {
        (self.pixels.width() as f32, self.pixels.height() as f32)
    }

    fn snap(&mut self) {
        self.hist.push(self.marks.clone());
    }

    /// Applies `m`. True when the note list changed shape (focus may need moving).
    pub fn update(&mut self, m: Msg) -> bool {
        let (w, h) = self.size();
        let clamp = |p: (f32, f32)| (p.0.clamp(0.0, w), p.1.clamp(0.0, h));
        match m {
            Msg::Tool(t) => {
                self.tool = t;
                if t != Tool::Select {
                    self.sel = None;
                }
            }
            Msg::Colour(c) => {
                self.colour = c;
                // A picked mark takes the colour too.
                if let Some(i) = self.sel {
                    self.snap();
                    self.marks[i].colour = c;
                }
            }
            Msg::Press(pt) => {
                let pt = clamp(pt);
                if self.tool == Tool::Select {
                    let tol = 10.0 * (w.max(h) / 1000.0).max(1.0);
                    self.sel = self.marks.iter().rposition(|m| m.hit(pt, tol));
                    if self.sel.is_some() {
                        self.snap();
                        self.drag = Some(Drag::Move(pt, false));
                    }
                } else {
                    self.snap();
                    let pts = if self.tool == Tool::Free { vec![pt] } else { vec![pt, pt] };
                    self.marks.push(Mark { kind: self.tool, colour: self.colour, pts, note: String::new() });
                    self.sel = Some(self.marks.len() - 1);
                    self.drag = Some(Drag::Draw);
                }
            }
            Msg::Drag(pt) => {
                let pt = clamp(pt);
                match (self.drag, self.sel) {
                    (Some(Drag::Draw), Some(i)) => {
                        let m = &mut self.marks[i];
                        if m.kind == Tool::Free {
                            let last = *m.pts.last().unwrap_or(&pt);
                            if (pt.0 - last.0).hypot(pt.1 - last.1) > 2.0 {
                                m.pts.push(pt);
                            }
                        } else {
                            m.pts[1] = pt;
                        }
                    }
                    (Some(Drag::Move(from, _)), Some(i)) => {
                        self.marks[i].shift(pt.0 - from.0, pt.1 - from.1);
                        self.drag = Some(Drag::Move(pt, true));
                    }
                    _ => {}
                }
            }
            Msg::Release => match self.drag.take() {
                Some(Drag::Draw) => {
                    if self.sel.is_some_and(|i| !self.marks[i].kept()) {
                        self.marks.pop();
                        self.hist.pop();
                        self.sel = None;
                    }
                    return true;
                }
                // A click that didn't move: nothing to undo.
                Some(Drag::Move(_, false)) => {
                    self.hist.pop();
                }
                _ => {}
            },
            Msg::Note(i, s) => {
                if let Some(m) = self.marks.get_mut(i) {
                    m.note = s;
                }
            }
            Msg::Pick(i) => self.sel = (i < self.marks.len()).then_some(i),
            Msg::Undo => {
                if let Some(prev) = self.hist.pop() {
                    self.marks = prev;
                    self.sel = None;
                    return true;
                }
            }
            Msg::Delete => {
                if let Some(i) = self.sel.take() {
                    self.snap();
                    self.marks.remove(i);
                    return true;
                }
            }
            Msg::Key(c) => {
                let tool = match c {
                    'v' => Some(Tool::Select),
                    'r' => Some(Tool::Rect),
                    'e' => Some(Tool::Ellipse),
                    'a' => Some(Tool::Arrow),
                    'f' => Some(Tool::Free),
                    _ => None,
                };
                if let Some(t) = tool {
                    return self.update(Msg::Tool(t));
                }
            }
            Msg::Stage(size) => {
                self.stage = size;
                self.centre = self.kept_centre(self.centre, size);
            }
            Msg::ZoomAt(by, off) => {
                let old = self.scale_in(self.stage);
                let at = (self.centre.0 + off.0 / old, self.centre.1 + off.1 / old);
                let fit = old / self.zoom;
                self.zoom = (self.zoom * by).clamp(1.0, (MAX_SCALE / fit).max(1.0));
                let new = self.scale_in(self.stage);
                self.centre = self.kept_centre((at.0 - off.0 / new, at.1 - off.1 / new), self.stage);
            }
            Msg::Pan(dx, dy) => {
                let s = self.scale_in(self.stage);
                self.centre = self.kept_centre((self.centre.0 - dx / s, self.centre.1 - dy / s), self.stage);
            }
            Msg::Fit => {
                self.zoom = 1.0;
                self.centre = (w / 2.0, h / 2.0);
            }
            Msg::Send | Msg::Save(_) | Msg::Close => {}
        }
        false
    }

    /// What Send needs, to finish off the UI thread.
    pub fn job(&self) -> Job {
        Job { pixels: self.pixels.clone(), marks: self.marks.clone(), path: self.path.clone(), image_id: self.image_id.clone() }
    }

    /// What a save needs: the dialog's first path and the file's bytes, made off the UI thread.
    /// The dialog starts in the image's folder when it's the user's file, else in the home
    /// folder's Pictures (or home).
    pub fn save_job(&self, kind: Save, home: &Path) -> SaveJob {
        let dir = match self.path.parent() {
            Some(d) if self.image_id.is_none() && !d.as_os_str().is_empty() => d.to_path_buf(),
            _ => Some(home.join("Pictures")).filter(|p| p.is_dir()).unwrap_or_else(|| home.to_path_buf()),
        };
        // A marks file saves over itself by default (its edits).
        let first = if kind == Save::Editable && is_marks_file(&self.path) {
            self.path.clone()
        } else {
            dir.join(save_name(kind, &self.name, &self.path))
        };
        SaveJob { kind, first, pixels: self.pixels.clone(), marks: self.marks.clone(), name: self.name.clone(), source: self.path.clone() }
    }
}

/// A save: where the dialog starts, and what's written.
#[derive(Debug, Clone)]
pub struct SaveJob {
    pub kind: Save,
    pub first: PathBuf,
    pixels: Arc<RgbaImage>,
    marks: Vec<Mark>,
    name: String,
    source: PathBuf,
}

impl SaveJob {
    pub fn title(&self) -> &'static str {
        match self.kind {
            Save::Editable => "Save a copy you can edit again",
            Save::Png => "Save the marked image as PNG",
        }
    }

    /// (filter name, pattern), for the dialog.
    pub fn filter(&self) -> (&'static str, &'static str) {
        match self.kind {
            Save::Editable => ("throbac marks", "*.throbac-marks.json"),
            Save::Png => ("PNG image", "*.png"),
        }
    }

    /// Writes the file at `picked` (its ending added when missing); the path written. A name
    /// the ending changed isn't the one the dialog asked about, so it never replaces a file.
    pub fn write(self, picked: PathBuf) -> Result<PathBuf, String> {
        let to = with_ending(self.kind, picked.clone());
        if to != picked && to.exists() {
            return Err(format!("{} is already there. Save again and pick it by name to replace it.", to.display()));
        }
        let bytes = match self.kind {
            Save::Editable => to_json(&self.pixels, &self.marks, &self.name, &self.source)?.into_bytes(),
            Save::Png => png_bytes(&render(&self.pixels, &self.marks))?,
        };
        std::fs::write(&to, bytes).map_err(|e| format!("{}: {e}", to.display()))?;
        Ok(to)
    }
}

/// Send's work: draw the copy, store it, and the original.
#[derive(Debug, Clone)]
pub struct Job {
    pixels: Arc<RgbaImage>,
    marks: Vec<Mark>,
    path: PathBuf,
    image_id: Option<String>,
}

/// What Send made: the marked copy (none without marks), the original, a line per mark.
#[derive(Debug, Clone)]
pub struct Sent {
    pub marked: Option<crate::images::Stored>,
    pub original: crate::images::Stored,
    pub lines: Vec<String>,
}

impl Job {
    pub fn run(self) -> Result<Sent, String> {
        let marked = if self.marks.is_empty() {
            None
        } else {
            Some(crate::images::take(png_bytes(&render(&self.pixels, &self.marks))?, "annotated")?)
        };
        let original = match &self.image_id {
            Some(id) => {
                let media = match self.path.extension().and_then(|e| e.to_str()) {
                    Some("jpg") => "image/jpeg",
                    Some("webp") => "image/webp",
                    _ => "image/png",
                };
                crate::images::Stored { id: id.clone(), path: self.path.clone(), media_type: media, from: "pasted" }
            }
            // A marks file's image is the one inside it.
            None if is_marks_file(&self.path) => crate::images::take(png_bytes(&self.pixels)?, "dropped")?,
            None => crate::images::take(std::fs::read(&self.path).map_err(|e| e.to_string())?, "dropped")?,
        };
        Ok(Sent { marked, original, lines: describe(&self.marks, self.pixels.width() as f32, self.pixels.height() as f32) })
    }
}

/// "top-left", "center", "bottom": where a box sits, by thirds.
fn place(b: (f32, f32, f32, f32), w: f32, h: f32) -> String {
    let (cx, cy) = ((b.0 + b.2) / 2.0, (b.1 + b.3) / 2.0);
    let v = if cy < h / 3.0 {
        "top"
    } else if cy > 2.0 * h / 3.0 {
        "bottom"
    } else {
        "middle"
    };
    let hz = if cx < w / 3.0 {
        "left"
    } else if cx > 2.0 * w / 3.0 {
        "right"
    } else {
        "center"
    };
    match (v, hz) {
        ("middle", "center") => "center".into(),
        ("middle", hz) => hz.into(),
        (v, "center") => v.into(),
        (v, hz) => format!("{v}-{hz}"),
    }
}

/// One line per mark: "① red rectangle, top-left (x 10–200, y 30–90): the note".
pub fn describe(marks: &[Mark], w: f32, h: f32) -> Vec<String> {
    marks
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let b = m.bbox();
            let n = CIRCLED.get(i).map_or_else(|| format!("({})", i + 1), |c| (*c).to_owned());
            let mut line = format!(
                "{n} {} {}, {} (x {}–{}, y {}–{})",
                m.colour.name(),
                m.kind.noun(),
                place(b, w, h),
                b.0.round(),
                b.2.round(),
                b.1.round(),
                b.3.round()
            );
            if m.kind == Tool::Arrow {
                let end = *m.pts.last().unwrap_or(&m.pts[0]);
                line += &format!(", pointing at x {}, y {}", end.0.round(), end.1.round());
            }
            let note = m.note.trim();
            line + ": " + if note.is_empty() { "(no note)" } else { note }
        })
        .collect()
}

/// A dot of radius `r` at (x, y), anti-aliased, blended over `img`.
fn stamp(img: &mut RgbaImage, (x, y): (f32, f32), r: f32, rgb: [u8; 3]) {
    let (w, h) = (img.width() as i64, img.height() as i64);
    let (x0, x1) = (((x - r - 1.0).floor() as i64).max(0), ((x + r + 1.0).ceil() as i64).min(w - 1));
    let (y0, y1) = (((y - r - 1.0).floor() as i64).max(0), ((y + r + 1.0).ceil() as i64).min(h - 1));
    for py in y0..=y1 {
        for px in x0..=x1 {
            let d = ((px as f32 + 0.5 - x).powi(2) + (py as f32 + 0.5 - y).powi(2)).sqrt();
            let a = (r + 0.5 - d).clamp(0.0, 1.0);
            if a <= 0.0 {
                continue;
            }
            let p = img.get_pixel_mut(px as u32, py as u32);
            for c in 0..3 {
                p[c] = (p[c] as f32 + (rgb[c] as f32 - p[c] as f32) * a).round() as u8;
            }
            p[3] = p[3].max((a * 255.0) as u8);
        }
    }
}

/// A line of width `2r`: dots along it.
fn line(img: &mut RgbaImage, a: (f32, f32), b: (f32, f32), r: f32, rgb: [u8; 3]) {
    let len = (b.0 - a.0).hypot(b.1 - a.1);
    let n = (len / (r * 0.5).max(0.75)).ceil().max(1.0) as usize;
    for i in 0..=n {
        let t = i as f32 / n as f32;
        stamp(img, (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t), r, rgb);
    }
}

/// 3×5 digits for the badges' numbers (the copy has no font renderer).
const DIGITS: [[u8; 5]; 10] = [
    [0b111, 0b101, 0b101, 0b101, 0b111],
    [0b010, 0b110, 0b010, 0b010, 0b111],
    [0b111, 0b001, 0b111, 0b100, 0b111],
    [0b111, 0b001, 0b111, 0b001, 0b111],
    [0b101, 0b101, 0b111, 0b001, 0b001],
    [0b111, 0b100, 0b111, 0b001, 0b111],
    [0b111, 0b100, 0b111, 0b101, 0b111],
    [0b111, 0b001, 0b001, 0b001, 0b001],
    [0b111, 0b101, 0b111, 0b101, 0b111],
    [0b111, 0b101, 0b111, 0b001, 0b111],
];

/// Number `n` centred on (x, y), `height` px tall.
fn number(img: &mut RgbaImage, n: usize, (x, y): (f32, f32), height: f32, rgb: [u8; 3]) {
    let digits: Vec<usize> = n.to_string().bytes().map(|b| (b - b'0') as usize).collect();
    let cell = height / 5.0;
    let width = digits.len() as f32 * 4.0 * cell - cell;
    let (x0, y0) = (x - width / 2.0, y - height / 2.0);
    for (k, d) in digits.iter().enumerate() {
        for (row, bits) in DIGITS[*d].iter().enumerate() {
            for col in 0..3 {
                if bits & (0b100 >> col) != 0 {
                    let (cx, cy) = (x0 + (k as f32 * 4.0 + col as f32 + 0.5) * cell, y0 + (row as f32 + 0.5) * cell);
                    // A square cell: a few dots fill it.
                    for (ox, oy) in [(-0.25, -0.25), (0.25, -0.25), (-0.25, 0.25), (0.25, 0.25)] {
                        stamp(img, (cx + ox * cell, cy + oy * cell), cell * 0.36, rgb);
                    }
                }
            }
        }
    }
}

/// `base` with `marks` drawn into it, each with its numbered badge.
pub fn render(base: &RgbaImage, marks: &[Mark]) -> RgbaImage {
    let mut img = base.clone();
    let (lw, badge) = sizes(img.width().max(img.height()) as f32);
    for m in marks {
        for (a, b) in m.strokes(lw * 5.0) {
            line(&mut img, a, b, lw / 2.0, m.colour.rgb());
        }
    }
    for (i, m) in marks.iter().enumerate() {
        let at = m.anchor();
        stamp(&mut img, at, badge, m.colour.rgb());
        number(&mut img, i + 1, at, badge * 0.95, m.colour.on());
    }
    img
}

/// The image with its marks, and the pointer's way in: fitted (never enlarged) and centred, or
/// zoomed around `Annotator::centre`.
struct Stage<'a> {
    a: &'a Annotator,
}

#[derive(Default)]
struct StageState {
    down: bool,
    /// The last left click, to tell a double click.
    click: Option<iced::advanced::mouse::Click>,
    /// A middle drag: where the pointer was.
    pan: Option<Point>,
    mods: iced::keyboard::Modifiers,
}

impl Stage<'_> {
    fn fit(&self, bounds: Rectangle) -> (Rectangle, f32) {
        self.a.placed(bounds)
    }
}

impl<Theme, R: atext::Renderer<Font = Font> + iced::advanced::image::Renderer<Handle = iced::widget::image::Handle>>
    Widget<Message, Theme, R> for Stage<'_>
{
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn tag(&self) -> widget::tree::Tag {
        widget::tree::Tag::of::<StageState>()
    }

    fn state(&self) -> widget::tree::State {
        widget::tree::State::new(StageState::default())
    }

    fn layout(&mut self, _: &mut Tree, _: &R, limits: &layout::Limits) -> layout::Node {
        layout::Node::new(limits.max())
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _: &R,
        _: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        _: &Rectangle,
    ) {
        let bounds = layout.bounds();
        if bounds.size() != self.a.stage {
            shell.publish(Message::Annotate(Msg::Stage(bounds.size())));
        }
        let (r, s) = self.fit(bounds);
        let to_img = |p: Point| ((p.x - r.x) / s, (p.y - r.y) / s);
        let from_centre = |p: Point| (p.x - bounds.center_x(), p.y - bounds.center_y());
        let state = tree.state.downcast_mut::<StageState>();
        match event {
            Event::Keyboard(iced::keyboard::Event::ModifiersChanged(m)) => state.mods = *m,
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if let Some(p) = cursor.position().filter(|p| r.contains(*p)) {
                    let click = iced::advanced::mouse::Click::new(p, mouse::Button::Left, state.click);
                    state.click = Some(click);
                    // A double click zooms in there (the first click drew nothing: too small).
                    if click.kind() == iced::advanced::mouse::click::Kind::Double {
                        shell.publish(Message::Annotate(Msg::ZoomAt(2.0, from_centre(p))));
                    } else {
                        state.down = true;
                        shell.publish(Message::Annotate(Msg::Press(to_img(p))));
                    }
                    shell.capture_event();
                }
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Middle)) => {
                if let Some(p) = cursor.position().filter(|p| bounds.contains(*p)) {
                    state.pan = Some(p);
                    shell.capture_event();
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { position }) if state.pan.is_some() => {
                if let Some(from) = state.pan.replace(*position) {
                    shell.publish(Message::Annotate(Msg::Pan(position.x - from.x, position.y - from.y)));
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Middle)) if state.pan.is_some() => state.pan = None,
            Event::Mouse(mouse::Event::WheelScrolled { delta }) => {
                let Some(p) = cursor.position().filter(|p| bounds.contains(*p)) else { return };
                // In screen pixels, a notch as 40.
                let (dx, dy) = match *delta {
                    mouse::ScrollDelta::Lines { x, y } => (x * 40.0, y * 40.0),
                    mouse::ScrollDelta::Pixels { x, y } => (x, y),
                };
                if state.mods.control() {
                    shell.publish(Message::Annotate(Msg::ZoomAt(ZOOM_STEP.powf(dy / 40.0), from_centre(p))));
                } else if self.a.zoom > 1.0 {
                    let (dx, dy) = if state.mods.shift() { (dy, dx) } else { (dx, dy) };
                    shell.publish(Message::Annotate(Msg::Pan(dx, dy)));
                } else {
                    return;
                }
                shell.capture_event();
            }
            Event::Mouse(mouse::Event::CursorMoved { position }) if state.down => {
                shell.publish(Message::Annotate(Msg::Drag(to_img(*position))));
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) if state.down => {
                state.down = false;
                shell.publish(Message::Annotate(Msg::Release));
            }
            _ => {}
        }
    }

    fn mouse_interaction(&self, tree: &Tree, layout: Layout<'_>, cursor: mouse::Cursor, _: &Rectangle, _: &R) -> mouse::Interaction {
        let (r, s) = self.fit(layout.bounds());
        if tree.state.downcast_ref::<StageState>().pan.is_some() {
            return mouse::Interaction::Grabbing;
        }
        let Some(p) = cursor.position().filter(|p| r.contains(*p) && layout.bounds().contains(*p)) else {
            return mouse::Interaction::default();
        };
        if self.a.tool != Tool::Select {
            return mouse::Interaction::Crosshair;
        }
        let at = ((p.x - r.x) / s, (p.y - r.y) / s);
        if self.a.marks.iter().any(|m| m.hit(at, 10.0 / s)) { mouse::Interaction::Grab } else { mouse::Interaction::default() }
    }

    fn draw(&self, _: &Tree, renderer: &mut R, _: &Theme, _: &renderer::Style, layout: Layout<'_>, _: mouse::Cursor, _: &Rectangle) {
        let bounds = layout.bounds();
        let (r, s) = self.fit(bounds);
        let (w, h) = self.a.size();
        let (lw, badge) = sizes(w.max(h));
        let at = |p: (f32, f32)| Point::new(r.x + p.0 * s, r.y + p.1 * s);
        let dot = |rd: &mut R, c: Point, rad: f32, col: Color| {
            rd.fill_quad(
                Quad {
                    bounds: Rectangle::new(Point::new(c.x - rad, c.y - rad), Size::new(2.0 * rad, 2.0 * rad)),
                    border: Border { radius: rad.into(), ..Border::default() },
                    ..Quad::default()
                },
                Background::Color(col),
            );
        };
        // Zoomed, the image is bigger than the stage: everything is clipped to it.
        let clip = r.intersection(&bounds).unwrap_or(Rectangle::new(bounds.position(), Size::ZERO));
        renderer.draw_image(iced::advanced::image::Image::new(self.a.handle.clone()), r, clip);
        renderer.with_layer(clip, |rd| {
            let rad = (lw * s / 2.0).max(1.2);
            for m in &self.a.marks {
                let col = m.colour.color();
                for (a, b) in m.strokes(lw * 5.0) {
                    let (a, b) = (at(a), at(b));
                    let n = ((b.x - a.x).hypot(b.y - a.y) / (rad * 0.6)).ceil().max(1.0) as usize;
                    for i in 0..=n {
                        let t = i as f32 / n as f32;
                        dot(rd, Point::new(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t), rad, col);
                    }
                }
            }
            // The picked mark: a dashed box around it.
            if let Some(m) = self.a.sel.and_then(|i| self.a.marks.get(i)) {
                let (l, t, rr, b) = m.bbox();
                let (tl, br) = (at((l, t)), at((rr, b)));
                let (x0, y0, x1, y1) = (tl.x - 5.0, tl.y - 5.0, br.x + 5.0, br.y + 5.0);
                let dash = |rd: &mut R, x: f32, y: f32, horiz: bool, len: f32| {
                    let mut k = 0.0;
                    while k < len {
                        let seg = 5.0f32.min(len - k);
                        let b = if horiz {
                            Rectangle::new(Point::new(x + k, y), Size::new(seg, 1.0))
                        } else {
                            Rectangle::new(Point::new(x, y + k), Size::new(1.0, seg))
                        };
                        rd.fill_quad(Quad { bounds: b, ..Quad::default() }, Background::Color(Color::WHITE));
                        k += 9.0;
                    }
                };
                dash(rd, x0, y0, true, x1 - x0);
                dash(rd, x0, y1, true, x1 - x0);
                dash(rd, x0, y0, false, y1 - y0);
                dash(rd, x1, y0, false, y1 - y0);
            }
            for (i, m) in self.a.marks.iter().enumerate() {
                let c = at(m.anchor());
                let br = (badge * s).max(10.0);
                dot(rd, c, br, m.colour.color());
                let [r8, g8, b8] = m.colour.on();
                rd.fill_text(
                    Text {
                        content: (i + 1).to_string(),
                        bounds: Size::new(2.0 * br, 2.0 * br),
                        size: Pixels(br * 1.05),
                        line_height: atext::LineHeight::Absolute(Pixels(2.0 * br)),
                        font: Font { weight: Weight::Bold, ..UI_FONT },
                        align_x: atext::Alignment::Center,
                        align_y: Vertical::Top,
                        shaping: atext::Shaping::Basic,
                        wrapping: atext::Wrapping::None,
                    },
                    Point::new(c.x, c.y - br),
                    Color::from_rgb8(r8, g8, b8),
                    clip,
                );
            }
        });
    }
}

impl<'a, Theme: 'a, R: atext::Renderer<Font = Font> + iced::advanced::image::Renderer<Handle = iced::widget::image::Handle> + 'a>
    From<Stage<'a>> for iced::Element<'a, Message, Theme, R>
{
    fn from(s: Stage<'a>) -> Self {
        Self::new(s)
    }
}

/// The note field of mark `i`.
pub fn note_id(i: usize) -> String {
    format!("annotate-note-{i}")
}

fn seg_button<'a>(label: String, on: bool, m: Msg) -> Element<'a, Message> {
    button(text(label).size(12).font(UI_FONT).shaping(text::Shaping::Advanced))
        .padding([4, 10])
        .on_press(Message::Annotate(m))
        .style(move |_, status| button::Style {
            background: Some(Background::Color(if on {
                p().fill
            } else if status == button::Status::Hovered {
                p().hover
            } else {
                Color::TRANSPARENT
            })),
            text_color: if on { p().on_fill } else { p().text },
            border: Border { radius: shape().control.into(), ..Border::default() },
            ..button::Style::default()
        })
        .into()
}

/// The whole viewer: a bar of tools, the image with its marks, the notes beside it.
pub fn view(a: &Annotator) -> Element<'_, Message> {
    let (w, h) = (a.pixels.width(), a.pixels.height());
    let title = row![
        text(a.name.clone()).size(16).font(Font { weight: Weight::Bold, ..UI_FONT }).color(p().strong).wrapping(text::Wrapping::None),
        text(format!("{w}×{h}")).size(11.5).font(UI_FONT).color(p().dim),
    ]
    .spacing(8)
    .align_y(Alignment::Center);
    let tools = row(Tool::ALL.iter().map(|&(t, label, key)| seg_button(format!("{label}  {key}"), a.tool == t, Msg::Tool(t)))).spacing(2);
    let swatch = |c: Colour| {
        let on = a.colour == c;
        button(container(Space::new()).width(14).height(14).style(move |_| container::Style {
            background: Some(Background::Color(c.color())),
            border: Border { radius: 7.0.into(), ..Border::default() },
            ..Default::default()
        }))
        .padding(3)
        .on_press(Message::Annotate(Msg::Colour(c)))
        .style(move |_, _| button::Style {
            border: Border { color: if on { p().mark } else { Color::TRANSPARENT }, width: 2.0, radius: 10.0.into() },
            ..button::Style::default()
        })
    };
    let colours = row(Colour::ALL.map(|c| swatch(c).into())).spacing(2).align_y(Alignment::Center);
    let plain =
        |label: &'static str, m: Option<Msg>| crate::modal::action_maybe(label, m.map(Message::Annotate), crate::modal::Kind::Plain);
    let send_label = if a.sending { "Sending…" } else { "Send to Claude" };
    let send = crate::modal::action_maybe(send_label, (!a.sending).then_some(Message::Annotate(Msg::Send)), crate::modal::Kind::Primary);
    // Short labels (the bar is full); the tooltip says what each saves.
    let save =
        |label: &'static str, tip: &str, kind: Save| crate::path_tip(plain(label, (!a.saving).then_some(Msg::Save(kind))), tip.to_owned());
    let close = button(text("×").size(20)).padding([0, 8]).on_press(Message::Annotate(Msg::Close)).style(|_, status| button::Style {
        text_color: if status == button::Status::Hovered { p().strong } else { p().dim },
        ..button::Style::default()
    });
    // Zoom: out, the percentage (click: the whole image), in.
    let zoom = row![
        crate::path_tip(seg_button("−".into(), false, Msg::ZoomAt(1.0 / ZOOM_STEP, (0.0, 0.0))), "Zoom out (Ctrl+-)".to_owned()),
        crate::path_tip(seg_button(format!("{}%", a.percent()), false, Msg::Fit), "Fit the whole image (Ctrl+0)".to_owned()),
        crate::path_tip(
            seg_button("+".into(), false, Msg::ZoomAt(ZOOM_STEP, (0.0, 0.0))),
            "Zoom in (Ctrl+=, Ctrl+scroll or double-click)".to_owned()
        ),
    ]
    .spacing(2)
    .align_y(Alignment::Center);
    let bar = row![
        title,
        Space::new().width(16),
        tools,
        colours,
        plain("Undo", (!a.hist.is_empty()).then_some(Msg::Undo)),
        plain("Delete mark", a.sel.map(|_| Msg::Delete)),
        zoom,
        Space::new().width(Length::Fill),
        save("Save editable…", "Save a copy you can open here again to go on marking (.throbac-marks.json)", Save::Editable),
        save("Save PNG…", "Save the marked image as a PNG", Save::Png),
        send,
        close
    ]
    .spacing(10)
    .align_y(Alignment::Center);
    let bar = container(bar)
        .padding([10, 16])
        .width(Length::Fill)
        .style(|_| container::Style { background: Some(Background::Color(p().panel)), ..Default::default() });

    let stage = container(Stage { a }).padding(20).width(Length::Fill).height(Length::Fill);

    let notes: Element<'_, Message> = if a.marks.is_empty() {
        text("Drag on the image to mark it. Each mark gets a number and a note: what should change there.")
            .size(12)
            .font(UI_FONT)
            .color(p().dim)
            .into()
    } else {
        let rows = a.marks.iter().enumerate().map(|(i, m)| {
            let picked = a.sel == Some(i);
            let n = button(text(CIRCLED.get(i).copied().unwrap_or("•")).size(15).color(m.colour.color()).shaping(text::Shaping::Advanced))
                .padding([0, 2])
                .on_press(Message::Annotate(Msg::Pick(i)))
                .style(|_, _| button::Style::default());
            let field = text_input("What should change here?", &m.note)
                .id(note_id(i))
                .on_input(move |s| Message::Annotate(Msg::Note(i, s)))
                .size(12)
                .padding(6)
                .style(crate::sidebar::input_style);
            container(row![n, field].spacing(6).align_y(Alignment::Center))
                .padding([3, 6])
                .style(move |_| container::Style {
                    background: picked.then_some(Background::Color(p().raised)),
                    border: Border { radius: shape().row.into(), ..Border::default() },
                    ..Default::default()
                })
                .into()
        });
        scrollable(column(rows).spacing(4)).into()
    };
    let side = column![text("Marks").size(12).font(Font { weight: Weight::Bold, ..UI_FONT }).color(p().muted), notes].spacing(10);
    let side = container(side)
        .padding(16)
        .width(280)
        .height(Length::Fill)
        .style(|_| container::Style { background: Some(Background::Color(p().panel)), ..Default::default() });
    let rule = |vertical: bool| {
        let c =
            container(Space::new()).style(|_| container::Style { background: Some(Background::Color(p().border)), ..Default::default() });
        if vertical { c.width(1).height(Length::Fill) } else { c.width(Length::Fill).height(1) }
    };
    let foot = text("Drag to draw · V select, then drag a mark to move it · Delete removes · Ctrl+Z undo · Ctrl+scroll or double-click zooms, Ctrl+0 fits · scroll or middle-drag moves · Esc closes. Send puts the marked copy, the original and your notes into the Claude tab's message (Chat or Native); Enter there sends it.")
        .size(11.5)
        .font(UI_FONT)
        .color(p().dim);
    let foot = container(foot)
        .padding([7, 16])
        .width(Length::Fill)
        .style(|_| container::Style { background: Some(Background::Color(p().panel)), ..Default::default() });
    let body = row![stage, rule(true), side].height(Length::Fill);
    let all = column![bar, rule(false), body, rule(false), foot];
    iced::widget::opaque(
        container(all)
            .width(Length::Fill)
            .height(Length::Fill)
            .style(|_| container::Style { background: Some(Background::Color(p().bg)), ..Default::default() }),
    )
}

/// Keys for the viewer that nothing else took (no note field focused): V R E A F pick a tool,
/// Delete / Backspace removes the picked mark, Ctrl+Z undoes.
pub fn on_key(key: &iced::keyboard::Key, m: iced::keyboard::Modifiers) -> Option<Msg> {
    use iced::keyboard::{Key, key::Named};
    match key.as_ref() {
        Key::Named(Named::Delete | Named::Backspace) if m.is_empty() => Some(Msg::Delete),
        Key::Character(c) if m.control() && !m.shift() && c.eq_ignore_ascii_case("z") => Some(Msg::Undo),
        Key::Character(c) if m.is_empty() => c.chars().next().map(|c| Msg::Key(c.to_ascii_lowercase())),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mark(kind: Tool, pts: Vec<(f32, f32)>) -> Mark {
        Mark { kind, colour: Colour::Red, pts, note: String::new() }
    }

    #[test]
    fn zoom_keeps_the_point_under_the_pointer() {
        // A 2000×1000 image in a 1000×1000 stage: fitted at 50%.
        let mut a = Annotator::new(
            "x.png".into(),
            "x".into(),
            None,
            None,
            Opened { pixels: Arc::new(RgbaImage::new(2000, 1000)), marks: Vec::new(), name: None },
        );
        a.update(Msg::Stage(Size::new(1000.0, 1000.0)));
        assert_eq!(a.percent(), 50);
        // The pointer 200 px right of centre: image x 1000 + 200 / 0.5 = 1400 stays under it.
        a.update(Msg::ZoomAt(2.0, (200.0, 0.0)));
        assert_eq!(a.percent(), 100);
        let s = a.scale_in(a.stage);
        assert!((a.centre.0 + 200.0 / s - 1400.0).abs() < 0.01);
        // Moving can't take the image off the stage; it's no taller than the stage, so it stays centred.
        a.update(Msg::Pan(-10_000.0, -500.0));
        assert_eq!(a.centre, (1500.0, 500.0));
        // At most 400% of its pixels, never below the fit.
        a.update(Msg::ZoomAt(100.0, (0.0, 0.0)));
        assert_eq!(a.percent(), 400);
        a.update(Msg::ZoomAt(0.001, (0.0, 0.0)));
        assert_eq!(a.percent(), 50);
        a.update(Msg::ZoomAt(3.0, (0.0, 0.0)));
        a.update(Msg::Fit);
        assert_eq!((a.percent(), a.centre), (50, (1000.0, 500.0)));
    }

    #[test]
    fn draw_move_undo() {
        let mut a = Annotator::new(
            "x.png".into(),
            "x".into(),
            None,
            None,
            Opened { pixels: Arc::new(RgbaImage::new(400, 300)), marks: Vec::new(), name: None },
        );
        a.update(Msg::Press((10.0, 10.0)));
        a.update(Msg::Drag((100.0, 80.0)));
        a.update(Msg::Release);
        assert_eq!(a.marks.len(), 1);
        assert_eq!(a.marks[0].bbox(), (10.0, 10.0, 100.0, 80.0));
        // A click without a drag makes nothing.
        a.update(Msg::Press((200.0, 200.0)));
        a.update(Msg::Release);
        assert_eq!(a.marks.len(), 1);
        a.update(Msg::Tool(Tool::Select));
        a.update(Msg::Press((50.0, 40.0)));
        a.update(Msg::Drag((60.0, 50.0)));
        a.update(Msg::Release);
        assert_eq!(a.marks[0].bbox(), (20.0, 20.0, 110.0, 90.0));
        a.update(Msg::Undo);
        assert_eq!(a.marks[0].bbox(), (10.0, 10.0, 100.0, 80.0));
        // Points stay on the image.
        a.update(Msg::Tool(Tool::Arrow));
        a.update(Msg::Press((390.0, 290.0)));
        a.update(Msg::Drag((900.0, -50.0)));
        a.update(Msg::Release);
        assert_eq!(a.marks[1].pts[1], (400.0, 0.0));
        a.update(Msg::Pick(1));
        a.update(Msg::Delete);
        assert_eq!(a.marks.len(), 1);
    }

    #[test]
    fn lines_say_what_and_where() {
        let mut m = mark(Tool::Rect, vec![(10.0, 10.0), (90.0, 60.0)]);
        m.note = "  make it bigger ".into();
        let arrow = mark(Tool::Arrow, vec![(650.0, 500.0), (800.0, 590.0)]);
        let lines = describe(&[m, arrow], 900.0, 600.0);
        assert_eq!(lines[0], "① red rectangle, top-left (x 10–90, y 10–60): make it bigger");
        assert_eq!(lines[1], "② red arrow, bottom-right (x 650–800, y 500–590), pointing at x 800, y 590: (no note)");
    }

    #[test]
    fn marks_are_drawn_into_the_pixels() {
        let base = RgbaImage::from_pixel(200, 100, image::Rgba([255, 255, 255, 255]));
        let out = render(&base, &[mark(Tool::Rect, vec![(40.0, 30.0), (160.0, 80.0)])]);
        // On the rectangle's bottom edge: red; well inside it: untouched.
        assert_eq!(out.get_pixel(100, 80).0[..3], [0xff, 0x4d, 0x5e]);
        assert_eq!(out.get_pixel(100, 55).0, [255, 255, 255, 255]);
        // The badge sits on the top-left corner, with a white number on it.
        let near =
            (30..50).flat_map(|x| (20..40).map(move |y| (x, y))).filter(|&(x, y)| out.get_pixel(x, y).0[..3] == [255, 255, 255]).count();
        assert!(near > 0, "the number shows on the badge");
        assert_eq!(base.get_pixel(100, 80).0, [255, 255, 255, 255], "the original is kept");
    }

    /// A saved copy opens with its image, marks (kinds, colours, points, notes) and name.
    #[test]
    fn marks_file_round_trip() {
        let mut img = RgbaImage::from_pixel(120, 80, image::Rgba([10, 20, 30, 255]));
        img.put_pixel(5, 6, image::Rgba([200, 100, 50, 255]));
        let mut rect = mark(Tool::Rect, vec![(10.0, 10.0), (60.0, 40.0)]);
        rect.note = "bigger \"title\"".into();
        let mut free = mark(Tool::Free, vec![(1.0, 2.0), (3.5, 4.25), (9.0, 9.0)]);
        free.colour = Colour::Blue;
        let marks =
            vec![rect, mark(Tool::Ellipse, vec![(0.0, 0.0), (120.0, 80.0)]), mark(Tool::Arrow, vec![(5.0, 5.0), (100.0, 70.0)]), free];
        let json = to_json(&img, &marks, "Image #2", Path::new("/tmp/x.png")).unwrap();
        let back = from_json(&json).unwrap();
        assert_eq!(back.marks, marks);
        assert_eq!(back.name.as_deref(), Some("Image #2"));
        assert_eq!(*back.pixels, img, "the image comes back as it was (PNG is lossless)");
    }

    /// Nonsense in a marks file is left out instead of breaking the viewer.
    #[test]
    fn marks_file_bad_parts() {
        let img = RgbaImage::from_pixel(100, 50, image::Rgba([0, 0, 0, 255]));
        let good = to_json(&img, &[], "x", Path::new("x.png")).unwrap();
        let mut v: serde_json::Value = serde_json::from_str(&good).unwrap();
        v["marks"] = serde_json::json!([
            {"kind": "rect", "colour": "red", "pts": [], "note": ""},
            {"kind": "select", "colour": "red", "pts": [[1, 1], [9, 9]]},
            {"kind": "blob", "colour": "red", "pts": [[1, 1], [9, 9]]},
            {"kind": "arrow", "colour": "red", "pts": [[1, "a"], [9, 9]]},
            {"kind": "rect", "pts": [[1, 1]]},
            {"kind": "rect", "colour": "green", "pts": [[-20, 10], [500, 900], [30, 30]]},
        ]);
        let back = from_json(&v.to_string()).unwrap();
        // Only the last one stays: kept on the image, two corners, an unknown colour red.
        assert_eq!(back.marks, vec![mark(Tool::Rect, vec![(0.0, 10.0), (30.0, 30.0)])]);
        assert!(from_json("{}").is_err());
        assert!(from_json("not json").is_err());
        v["image"] = "%%%".into();
        assert!(from_json(&v.to_string()).is_err());
    }

    #[test]
    fn save_names() {
        let store = Path::new("/data/throbac/images/ab12.png");
        assert_eq!(save_name(Save::Png, "shot.png", Path::new("/p/shot.png")), "shot-marked.png");
        assert_eq!(save_name(Save::Editable, "shot.PNG", Path::new("/p/shot.PNG")), "shot.throbac-marks.json");
        assert_eq!(save_name(Save::Png, "Image #1", store), "Image 1-marked.png");
        assert_eq!(save_name(Save::Editable, "a/b: c?", store), "ab c.throbac-marks.json");
        assert_eq!(save_name(Save::Png, "#", store), "ab12-marked.png");
        assert_eq!(save_name(Save::Png, "shot.throbac-marks.json", Path::new("/p/shot.throbac-marks.json")), "shot-marked.png");
        assert!(is_marks_file(Path::new("/p/Shot.Termcode-Marks.json")));
        assert!(!is_marks_file(Path::new("/p/shot.json")));
        assert!(is_marks_file(Path::new("/assets/shot.throbac-marks 2.json")), "numbered on import");
        assert!(!is_marks_file(Path::new("/p/shot.throbac-marks.png")));
        assert_eq!(with_ending(Save::Editable, "/p/a.json".into()), PathBuf::from("/p/a.throbac-marks.json"));
        assert_eq!(with_ending(Save::Editable, "/p/a".into()), PathBuf::from("/p/a.throbac-marks.json"));
        assert_eq!(with_ending(Save::Editable, "/p/a.throbac-marks.json".into()), PathBuf::from("/p/a.throbac-marks.json"));
        assert_eq!(with_ending(Save::Png, "/p/a".into()), PathBuf::from("/p/a.png"));
        assert_eq!(with_ending(Save::Png, "/p/a.PNG".into()), PathBuf::from("/p/a.PNG"));
    }

    /// A name the ending was added to never replaces a file; the dialog's own pick does.
    #[test]
    fn save_never_replaces_unasked() {
        let dir = std::env::temp_dir().join(format!("throbac-annotate-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let img = RgbaImage::from_pixel(20, 10, image::Rgba([1, 2, 3, 255]));
        let job = |kind| SaveJob {
            kind,
            first: dir.join("x"),
            pixels: Arc::new(img.clone()),
            marks: vec![mark(Tool::Rect, vec![(1.0, 1.0), (15.0, 8.0)])],
            name: "x".into(),
            source: dir.join("x.png"),
        };
        let first = job(Save::Editable).write(dir.join("notes")).unwrap();
        assert_eq!(first, dir.join("notes.throbac-marks.json"));
        assert!(from_json(&std::fs::read_to_string(&first).unwrap()).unwrap().marks.len() == 1);
        assert!(job(Save::Editable).write(dir.join("notes")).is_err(), "notes.throbac-marks.json wasn't the name asked about");
        assert_eq!(job(Save::Editable).write(first.clone()).unwrap(), first, "picked by name: replaced");
        let png = job(Save::Png).write(dir.join("shot")).unwrap();
        assert_eq!(image::open(&png).unwrap().to_rgba8(), render(&img, &[mark(Tool::Rect, vec![(1.0, 1.0), (15.0, 8.0)])]));
        for f in [first, png] {
            std::fs::remove_file(f).unwrap();
        }
        std::fs::remove_dir(&dir).unwrap();
    }

    /// The tab the image came from while it runs Claude, else the shown Claude tab, else none.
    #[test]
    fn send_target() {
        let claude = [3, 7];
        assert_eq!(target(Some(7), Some(3), &claude), Some(7));
        assert_eq!(target(Some(9), Some(3), &claude), Some(3), "its tab closed or stopped: the shown one");
        assert_eq!(target(None, Some(3), &claude), Some(3));
        assert_eq!(target(None, Some(4), &claude), None, "a shell isn't a Claude tab");
        assert_eq!(target(Some(9), None, &claude), None);
    }

    /// A Native tab gets the paths, then the text; Enter is never in it.
    #[test]
    fn native_paste_text() {
        let lines = vec!["① red rectangle, center (x 1–2, y 3–4): bigger".to_owned(), "② red arrow\nsplit".to_owned()];
        let (paths, text) = native_pastes(Some(Path::new("/i/a.png")), Path::new("/i/my shot.png"), &lines, true);
        assert_eq!(paths, "/i/a.png '/i/my shot.png'");
        let text = text.unwrap();
        assert_eq!(
            text,
            " The first image is my marked-up copy of the second (the original).\n① red rectangle, center (x 1–2, y 3–4): bigger\n② red arrow split"
        );
        // Without bracketed paste a line break would send it: one line then.
        let (_, flat) = native_pastes(Some(Path::new("/i/a.png")), Path::new("/i/b.png"), &lines, false);
        assert!(!flat.unwrap().contains(['\n', '\r']));
        // No marks: the image alone.
        let (paths, text) = native_pastes(None, Path::new("/i/b.png"), &[], true);
        assert_eq!((paths.as_str(), text), ("/i/b.png", None));
        assert_eq!(
            message_text("Image #3", "Image #4", &lines[..1]).unwrap(),
            "Image #3 is my marked-up copy of Image #4.\n① red rectangle, center (x 1–2, y 3–4): bigger"
        );
    }
}
