//! The status line as data (prototype `wText` / `wHtml` / `slHtml`, DESIGN §3 and §1 meaning
//! colours): which widgets show, in what order, and the text and colour of each for a tab. The
//! config lives in `$XDG_CONFIG_HOME/throbac/statusline.toml`, a small TOML subset like the
//! aliases file.
use std::path::Path;
use std::time::Duration;

use crate::Rgb;
use crate::aliases::{config_file, strings};
use crate::style::{DIM, TEXT};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Widget {
    Mode,
    Model,
    Effort,
    Ctx,
    Usage,
    Cost,
    Branch,
    Time,
    Version,
    Diff,
    /// Shell tabs only, always first; not configurable.
    Folder,
}

impl Widget {
    /// The configurable widgets in the prototype's default order.
    pub const ALL: [Widget; 10] = [
        Widget::Mode,
        Widget::Model,
        Widget::Effort,
        Widget::Ctx,
        Widget::Usage,
        Widget::Cost,
        Widget::Branch,
        Widget::Time,
        Widget::Version,
        Widget::Diff,
    ];

    /// The name in the file.
    pub fn key(self) -> &'static str {
        match self {
            Widget::Mode => "mode",
            Widget::Model => "model",
            Widget::Effort => "effort",
            Widget::Ctx => "ctx",
            Widget::Usage => "usage",
            Widget::Cost => "cost",
            Widget::Branch => "branch",
            Widget::Time => "time",
            Widget::Version => "version",
            Widget::Diff => "diff",
            Widget::Folder => "folder",
        }
    }

    /// The name in the settings list.
    pub fn title(self) -> &'static str {
        match self {
            Widget::Mode => "Mode",
            Widget::Model => "Model",
            Widget::Effort => "Effort",
            Widget::Ctx => "Context %",
            Widget::Usage => "5-hour usage",
            Widget::Cost => "Cost",
            Widget::Branch => "Git branch",
            Widget::Time => "Session time",
            Widget::Version => "Claude Code version",
            Widget::Diff => "Lines changed",
            Widget::Folder => "Folder",
        }
    }

    fn from_key(k: &str) -> Option<Widget> {
        Widget::ALL.into_iter().find(|w| w.key() == k)
    }

    /// Hidden on a shell tab.
    fn claude_only(self) -> bool {
        matches!(
            self,
            Widget::Mode
                | Widget::Model
                | Widget::Effort
                | Widget::Ctx
                | Widget::Cost
                | Widget::Diff
        )
    }
}

/// Order and visibility of the widgets, the separator and whether values get labels.
#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    /// Every configurable widget once, in display order.
    pub order: Vec<Widget>,
    /// The shown ones.
    pub on: Vec<Widget>,
    /// One of │ ▏ · or a space in the settings; any string in the file.
    pub sep: String,
    pub labels: bool,
}

impl Default for Config {
    /// The prototype's: usage, version and diff hidden, "│", labels on.
    fn default() -> Self {
        use Widget::*;
        Config {
            order: Widget::ALL.to_vec(),
            on: vec![Mode, Model, Effort, Ctx, Cost, Branch, Time],
            sep: "│".into(),
            labels: true,
        }
    }
}

impl Config {
    pub fn shown(&self, w: Widget) -> bool {
        self.on.contains(&w)
    }

    pub fn set_shown(&mut self, w: Widget, on: bool) {
        self.on.retain(|x| *x != w);
        if on {
            self.on.push(w);
        }
    }

    /// Moves the widget at `i` up (`-1`) or down (`1`) in the order.
    pub fn shift(&mut self, i: usize, by: isize) {
        if let Some(j) = i.checked_add_signed(by)
            && i < self.order.len()
            && j < self.order.len()
        {
            self.order.swap(i, j);
        }
    }

    /// The file's text: every widget in order, then the hidden ones.
    pub fn to_toml(&self) -> String {
        let list = |all: bool| {
            self.order
                .iter()
                .filter(|w| all || !self.shown(**w))
                .map(|w| format!("\"{}\"", w.key()))
                .collect::<Vec<_>>()
                .join(", ")
        };
        format!(
            "# ~/.config/throbac/statusline.toml: throbac's built-in status line\nseparator = \"{}\"\nlabels = {}\nwidgets = [{}]\nhidden = [{}]\n",
            self.sep.replace('\\', "\\\\").replace('"', "\\\""),
            self.labels,
            list(true),
            list(false)
        )
    }

    /// Parses the file; errors read "line N: …" and leave the default for that key. `widgets`
    /// gives the order and `hidden` the ones not shown; widgets missing from `widgets` (as in the
    /// prototype's file, which lists only the shown ones) are hidden, at the end. A list may span
    /// lines.
    pub fn parse(src: &str) -> (Config, Vec<String>) {
        let mut c = Config::default();
        let mut errs = Vec::new();
        let (mut shown, mut hidden): (Option<Vec<Widget>>, Vec<Widget>) = (None, Vec::new());
        let mut lines = src.lines().enumerate();
        while let Some((i, line)) = lines.next() {
            let l = line.trim();
            if l.is_empty() || l.starts_with('#') {
                continue;
            }
            let n = i + 1;
            let Some((key, value)) = l.split_once('=').map(|(k, v)| (k.trim(), v.trim())) else {
                errs.push(format!("line {n}: not understood: {l}"));
                continue;
            };
            match key {
                "separator" => match strings(value).pop() {
                    Some(s) if value.starts_with('"') => c.sep = s,
                    _ => errs.push(format!("line {n}: separator must be a \"string\"")),
                },
                "labels" => match value {
                    "true" => c.labels = true,
                    "false" => c.labels = false,
                    _ => errs.push(format!("line {n}: labels must be true or false")),
                },
                "widgets" | "hidden" => {
                    let mut v = value.to_owned();
                    while v.starts_with('[') && !v.contains(']') {
                        match lines.next() {
                            Some((_, more)) => v += more.trim(),
                            None => break,
                        }
                    }
                    if !(v.starts_with('[') && v.ends_with(']')) {
                        errs.push(format!("line {n}: {key} must be a list: {key} = [\"…\"]"));
                        continue;
                    }
                    let mut list = Vec::new();
                    for k in strings(&v) {
                        match Widget::from_key(&k) {
                            Some(w) if !list.contains(&w) => list.push(w),
                            Some(_) => {}
                            None => errs.push(format!("line {n}: unknown widget \"{k}\"")),
                        }
                    }
                    if key == "widgets" {
                        shown = Some(list);
                    } else {
                        hidden = list;
                    }
                }
                _ => errs.push(format!("line {n}: not understood: {l}")),
            }
        }
        // `widgets` is the order; listed ones show unless `hidden`, unlisted ones are hidden.
        if let Some(listed) = shown {
            let rest = Widget::ALL.into_iter().filter(|w| !listed.contains(w));
            c.order = listed.iter().copied().chain(rest).collect();
            c.on = listed.into_iter().filter(|w| !hidden.contains(w)).collect();
        } else {
            c.on.retain(|w| !hidden.contains(w));
        }
        (c, errs)
    }

    /// The config in `path`, or the defaults when it doesn't exist; with the parse errors.
    pub fn load(path: &Path) -> std::io::Result<(Config, Vec<String>)> {
        match std::fs::read_to_string(path) {
            Ok(src) => Ok(Config::parse(&src)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                Ok((Config::default(), Vec::new()))
            }
            Err(e) => Err(e),
        }
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, self.to_toml())
    }
}

/// `$XDG_CONFIG_HOME/throbac/statusline.toml`, else `~/.config/throbac/statusline.toml`.
pub fn default_path() -> Option<std::path::PathBuf> {
    config_file("statusline.toml")
}

/// What the status line shows for one tab. Unknown values (`None`, empty) show as "–".
#[derive(Debug, Clone, Default, PartialEq)]
pub struct State {
    /// A shell tab: no Claude fields, the folder first.
    pub shell: bool,
    /// Claude Code's permission mode: default, acceptEdits, plan, auto, bypassPermissions.
    pub mode: String,
    /// The model id, e.g. claude-sonnet-5-5.
    pub model: String,
    pub effort: String,
    /// Context used and the window, in tokens.
    pub ctx: Option<(u64, u64)>,
    /// Auto-compact is on for this session: the Ctx widget ends in "↻".
    pub ctx_auto: bool,
    /// The 5-hour usage, percent.
    pub usage: Option<f64>,
    /// USD.
    pub cost: Option<f64>,
    /// `None` outside a repo ("no git").
    pub branch: Option<String>,
    pub session: Duration,
    /// Claude Code's version.
    pub version: Option<String>,
    /// Lines added and removed in this session.
    pub diff: (usize, usize),
    /// The tab's folder, as it should show (e.g. ~/code/ferry).
    pub folder: String,
}

/// One widget: `label` (dim, empty without labels) then `text` in `fg`. Draw `Config::sep` in
/// DIM between segments; the mode segment is bold UI type, the mode and model are clickable.
#[derive(Debug, Clone, PartialEq)]
pub struct Segment {
    pub widget: Widget,
    pub label: String,
    pub text: String,
    pub fg: Rgb,
}

/// The segments for a tab, in order.
pub fn segments(c: &Config, s: &State) -> Vec<Segment> {
    let ws: Vec<Widget> = if s.shell {
        std::iter::once(Widget::Folder)
            .chain(
                c.order
                    .iter()
                    .copied()
                    .filter(|w| c.shown(*w) && !w.claude_only()),
            )
            .collect()
    } else {
        c.order.iter().copied().filter(|w| c.shown(*w)).collect()
    };
    ws.into_iter().map(|w| segment(c, s, w)).collect()
}

const UNKNOWN: &str = "–";

fn segment(c: &Config, s: &State, w: Widget) -> Segment {
    let label = |l: &str| {
        if c.labels {
            format!("{l}: ")
        } else {
            String::new()
        }
    };
    let (label, text, fg) = match w {
        Widget::Mode => (String::new(), mode_label(&s.mode), mode_color(&s.mode)),
        Widget::Model => {
            let name = model_name(&s.model);
            let text = match model_family(&s.model) {
                Some(Family::Fable) => format!("✦ {name}"),
                _ if name.is_empty() => UNKNOWN.into(),
                _ => name,
            };
            (label("Model"), text, model_color(&s.model))
        }
        Widget::Effort => (
            label("Effort"),
            or_unknown(&s.effort),
            effort_color(&s.effort),
        ),
        Widget::Ctx => match s.ctx {
            Some((used, window)) if window > 0 => {
                let p = used as f64 * 100.0 / window as f64;
                (
                    label("Ctx"),
                    format!("{}% · {:.1}k{}", p.round(), used as f64 / 1000.0, if s.ctx_auto { " ↻" } else { "" }),
                    ramp(p),
                )
            }
            _ => (label("Ctx"), UNKNOWN.into(), TEXT),
        },
        Widget::Usage => (
            label("5h"),
            s.usage
                .map_or(UNKNOWN.into(), |u| format!("{}%", u.round())),
            TEXT,
        ),
        Widget::Cost => (
            label("Cost"),
            s.cost.map_or(UNKNOWN.into(), |c| format!("${c:.2}")),
            TEXT,
        ),
        Widget::Branch => (
            String::new(),
            format!("⎇ {}", s.branch.as_deref().unwrap_or("no git")),
            TEXT,
        ),
        Widget::Time => (label("Session"), duration(s.session), TEXT),
        Widget::Version => (
            String::new(),
            format!("CC {}", s.version.as_deref().unwrap_or(UNKNOWN)),
            TEXT,
        ),
        Widget::Diff => (String::new(), format!("+{} −{}", s.diff.0, s.diff.1), TEXT),
        Widget::Folder => (label("Folder"), or_unknown(&s.folder), TEXT),
    };
    Segment {
        widget: w,
        label,
        text,
        fg,
    }
}

fn or_unknown(s: &str) -> String {
    if s.is_empty() {
        UNKNOWN.into()
    } else {
        s.into()
    }
}

/// "4m 07s", "1h 0m 05s" (the prototype's fmtTime).
pub fn duration(d: Duration) -> String {
    let s = d.as_secs();
    let h = if s >= 3600 {
        format!("{}h ", s / 3600)
    } else {
        String::new()
    };
    format!("{h}{}m {:02}s", s / 60 % 60, s % 60)
}

const fn hex(v: u32) -> Rgb {
    ((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    Fable,
    Opus,
    Sonnet,
    Haiku,
}

/// The family named in a model id or alias ("claude-opus-5-5", "opus", "claude-3-5-haiku-…").
pub fn model_family(id: &str) -> Option<Family> {
    let id = id.to_lowercase();
    [
        ("fable", Family::Fable),
        ("opus", Family::Opus),
        ("sonnet", Family::Sonnet),
        ("haiku", Family::Haiku),
    ]
    .into_iter()
    .find(|(k, _)| id.contains(k))
    .map(|(_, f)| f)
}

/// The model's colour (DESIGN §1); TEXT for an unknown family.
pub fn model_color(id: &str) -> Rgb {
    match model_family(id) {
        Some(Family::Fable) => hex(0xc38bff),
        Some(Family::Opus) => hex(0xff7a2f),
        Some(Family::Sonnet) => hex(0xffd23f),
        Some(Family::Haiku) => hex(0x4ade80),
        None => TEXT,
    }
}

/// "claude-sonnet-5-5" → "Sonnet 5.5", "claude-opus-4-1-20250805" → "Opus 4.1",
/// "claude-3-5-haiku-20241022" → "Haiku 3.5", "sonnet[1m]" → "Sonnet". Without the Fable ✦
/// (the segment adds it). An id with no known family is returned as it is.
pub fn model_name(id: &str) -> String {
    let base = id.split('[').next().unwrap_or(id).trim();
    let Some(fam) = base.split('-').find(|p| model_family(p).is_some()) else {
        return base.to_owned();
    };
    let mut name: String = fam[..1].to_uppercase() + &fam[1..].to_lowercase();
    // Version parts are short numbers; an 8-digit date is not one.
    let version: Vec<&str> = base
        .split('-')
        .filter(|p| !p.is_empty() && p.len() <= 2 && p.chars().all(|c| c.is_ascii_digit()))
        .collect();
    if !version.is_empty() {
        name += " ";
        name += &version.join(".");
    }
    name
}

/// low green → max purple (DESIGN §1); TEXT for an unknown level.
pub fn effort_color(effort: &str) -> Rgb {
    match effort {
        "low" => hex(0x4ade80),
        "medium" => hex(0xffd23f),
        "high" => hex(0xff9f43),
        "xhigh" => hex(0xff5f3a),
        "max" => hex(0xc38bff),
        _ => TEXT,
    }
}

/// The context / usage ramp for a percentage: #f2f2f2 to 40, #ffd23f at 50, #ff8c32 at 75,
/// #ff4d4d from 100, linear in RGB between.
pub fn ramp(p: f64) -> Rgb {
    const STOPS: [(f64, [f64; 3]); 5] = [
        (0.0, [242.0, 242.0, 242.0]),
        (40.0, [242.0, 242.0, 242.0]),
        (50.0, [255.0, 210.0, 63.0]),
        (75.0, [255.0, 140.0, 50.0]),
        (100.0, [255.0, 77.0, 77.0]),
    ];
    for w in STOPS.windows(2) {
        let ((a, ca), (b, cb)) = (w[0], w[1]);
        if p <= b {
            let f = (p.max(a) - a) / (b - a);
            let ch = |j: usize| (ca[j] + (cb[j] - ca[j]) * f).round() as u8;
            return (ch(0), ch(1), ch(2));
        }
    }
    (255, 77, 77)
}

/// The tag for Claude Code's permission mode: default → MANUAL, acceptEdits → ACCEPT EDITS,
/// plan → PLAN, auto → AUTO, bypassPermissions → BYPASS; anything else upper-cased.
pub fn mode_label(mode: &str) -> String {
    match mode {
        "" | "default" => "MANUAL".into(),
        "acceptEdits" => "ACCEPT EDITS".into(),
        "plan" => "PLAN".into(),
        "auto" => "AUTO".into(),
        "bypassPermissions" => "BYPASS".into(),
        m => m.to_uppercase(),
    }
}

/// The mode's colour, captured from Claude Code (DESIGN §1); DIM for an unknown mode.
pub fn mode_color(mode: &str) -> Rgb {
    match mode {
        "" | "default" => hex(0x999999),
        "acceptEdits" => hex(0xaf87ff),
        "plan" => hex(0x48968c),
        "auto" => hex(0xffc107),
        "bypassPermissions" => hex(0xff6b80),
        _ => DIM,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn claude() -> State {
        State {
            mode: "default".into(),
            model: "claude-opus-5-5".into(),
            effort: "high".into(),
            ctx: Some((48_400, 200_000)),
            ctx_auto: false,
            usage: Some(64.0),
            cost: Some(1.284),
            branch: Some("fix/partial-frames".into()),
            session: Duration::from_secs(3 * 60 + 7),
            version: Some("2.1.320".into()),
            diff: (12, 3),
            folder: "~/code/ferry".into(),
            shell: false,
        }
    }

    fn texts(c: &Config, s: &State) -> Vec<String> {
        segments(c, s)
            .into_iter()
            .map(|g| g.label + &g.text)
            .collect()
    }

    #[test]
    fn claude_and_shell_tabs() {
        let c = Config::default();
        assert_eq!(
            texts(&c, &claude()),
            [
                "MANUAL",
                "Model: Opus 5.5",
                "Effort: high",
                "Ctx: 24% · 48.4k",
                "Cost: $1.28",
                "⎇ fix/partial-frames",
                "Session: 3m 07s"
            ]
        );
        // Auto-compact on: the context figure ends in ↻.
        let auto = State { ctx_auto: true, ..claude() };
        assert!(texts(&c, &auto).contains(&"Ctx: 24% · 48.4k ↻".to_owned()));
        let shell = State {
            shell: true,
            branch: None,
            ..claude()
        };
        assert_eq!(
            texts(&c, &shell),
            ["Folder: ~/code/ferry", "⎇ no git", "Session: 3m 07s"]
        );
        let mut all = Config {
            labels: false,
            ..Config::default()
        };
        for w in Widget::ALL {
            all.set_shown(w, true);
        }
        let t = texts(&all, &claude());
        assert_eq!(t[1], "Opus 5.5");
        assert_eq!(&t[7..], ["3m 07s", "CC 2.1.320", "+12 −3"]);
        assert_eq!(t[4], "64%");
        assert_eq!(
            texts(&all, &State::default())[..4],
            ["MANUAL", "–", "–", "–"]
        );
        let segs = segments(&c, &claude());
        assert_eq!(segs[0].fg, hex(0x999999));
        assert_eq!(segs[1].fg, hex(0xff7a2f));
        assert_eq!(segs[2].fg, hex(0xff9f43));
        assert_eq!(segs[3].fg, TEXT); // 24% is below the ramp
    }

    #[test]
    fn meaning_colours_and_names() {
        assert_eq!(model_name("claude-sonnet-5-5"), "Sonnet 5.5");
        assert_eq!(model_name("claude-opus-4-1-20250805"), "Opus 4.1");
        assert_eq!(model_name("claude-3-5-haiku-20241022"), "Haiku 3.5");
        assert_eq!(model_name("claude-fable-5-1[1m]"), "Fable 5.1");
        assert_eq!(model_name("sonnet"), "Sonnet");
        assert_eq!(model_name("gpt-x"), "gpt-x");
        assert_eq!(model_color("claude-haiku-5-5"), hex(0x4ade80));
        let fable = State {
            model: "claude-fable-5-1".into(),
            ..claude()
        };
        assert_eq!(segments(&Config::default(), &fable)[1].text, "✦ Fable 5.1");
        assert_eq!(effort_color("max"), hex(0xc38bff));
        assert_eq!(ramp(10.0), (242, 242, 242));
        assert_eq!(ramp(50.0), (255, 210, 63));
        assert_eq!(ramp(62.5), (255, 175, 57));
        assert_eq!(ramp(120.0), (255, 77, 77));
        assert_eq!(mode_label("acceptEdits"), "ACCEPT EDITS");
        assert_eq!(mode_label("dontAsk"), "DONTASK");
        assert_eq!(mode_color("plan"), hex(0x48968c));
        assert_eq!(duration(Duration::from_secs(3605)), "1h 0m 05s");
    }

    #[test]
    fn config_round_trips_and_tolerates_errors() {
        let mut c = Config::default();
        c.shift(0, 1); // model, mode, …
        c.set_shown(Widget::Diff, true);
        c.sep = "·".into();
        c.labels = false;
        let (back, errs) = Config::parse(&c.to_toml());
        assert!(errs.is_empty(), "{errs:?}");
        assert_eq!(back.order, c.order);
        assert_eq!(
            (back.sep.as_str(), back.labels, back.shown(Widget::Diff)),
            ("·", false, true)
        );
        // The prototype's multi-line list; missing widgets are hidden at the end.
        let (p, errs) = Config::parse(
            "separator = \"▏\"\nlabels = maybe\nwidgets = [\n  \"ctx\",\n  \"mode\", \"nope\",\n]\ncolour = 1",
        );
        assert_eq!(p.on, [Widget::Ctx, Widget::Mode]);
        assert_eq!(p.order[..3], [Widget::Ctx, Widget::Mode, Widget::Model]);
        assert_eq!(p.order.len(), 10);
        assert_eq!(p.sep, "▏");
        assert_eq!(
            errs,
            [
                "line 2: labels must be true or false",
                "line 3: unknown widget \"nope\"",
                "line 7: not understood: colour = 1"
            ]
        );
        let (d, errs) = Config::load(Path::new("/nonexistent/throbac/statusline.toml")).unwrap();
        assert_eq!((d, errs.len()), (Config::default(), 0));
    }
}
