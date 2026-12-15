//! The right sidebar's lists, typed: pins (app-wide, `Store::pins`), and each workspace's By the
//! way entries and assets (`Workspace::{by_the_way, assets}`). Core keeps them as raw JSON;
//! `load` reads those leniently and `save` writes them back. Keys this
//! version doesn't know are kept in `extra` and written back, so a newer throbac's data
//! survives an older one.
use std::path::PathBuf;

use serde_json::{Map, Value, json};

/// Unknown keys of an entry, kept as they were.
pub type Extra = Map<String, Value>;

/// A JSON entry of a sidebar list.
pub trait Entry: Sized {
    /// `None` when the entry lacks what it can't do without (a pin's text, …).
    fn from_value(v: &Value) -> Option<Self>;
    fn to_value(&self) -> Value;
}

/// The entries that can be read; unreadable ones are dropped.
pub fn load<T: Entry>(values: &[Value]) -> Vec<T> {
    values.iter().filter_map(T::from_value).collect()
}

pub fn save<T: Entry>(list: &[T]) -> Vec<Value> {
    list.iter().map(T::to_value).collect()
}

/// Moves the entry at `from` to `to` (both clamped); the others keep their order.
pub fn reorder<T>(list: &mut Vec<T>, from: usize, to: usize) {
    if from < list.len() {
        let e = list.remove(from);
        list.insert(to.min(list.len()), e);
    }
}

/// A message's first non-empty line, at most `max` chars (with "…" when cut): a bookmark's label.
pub fn label(text: &str, max: usize) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    if line.chars().count() <= max {
        line.to_owned()
    } else {
        line.chars().take(max.saturating_sub(1)).collect::<String>() + "…"
    }
}

/// Now, in Unix seconds (the `time` fields).
pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn s(v: &Value, k: &str) -> Option<String> {
    v.get(k).and_then(Value::as_str).map(str::to_owned)
}

fn t(v: &Value) -> u64 {
    v.get("time").and_then(Value::as_u64).unwrap_or(0)
}

/// `v`'s keys other than `known`.
fn extra(v: &Value, known: &[&str]) -> Extra {
    v.as_object()
        .map(|o| {
            o.iter()
                .filter(|(k, _)| !known.contains(&k.as_str()))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect()
        })
        .unwrap_or_default()
}

/// `extra` plus `fields`; `null` fields are left out.
fn with(extra: &Extra, fields: Value) -> Value {
    let mut o = extra.clone();
    if let Value::Object(f) = fields {
        o.extend(f.into_iter().filter(|(_, v)| !v.is_null()));
    }
    Value::Object(o)
}

/// Where an entry was made. Pins use it now; notes and assets will too. Tab ids are unique
/// across workspaces; a shell tab has no session.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Origin {
    pub tab_id: Option<u64>,
    pub session_id: Option<String>,
    pub workspace: u64,
}

/// The Pins (later Notes, Assets) switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Scope {
    #[default]
    Tab,
    Workspace,
    All,
}

/// Where a list is looked at from: the shown tab and its workspace's tabs.
#[derive(Debug, Clone, Default)]
pub struct Here {
    pub tab_id: Option<u64>,
    pub session_id: Option<String>,
    pub workspace: u64,
    /// The workspace's tabs: (id, Claude session).
    pub tabs: Vec<(u64, Option<String>)>,
}

impl Origin {
    /// Made in tab `id`, or in Claude session `sid` (which may since be in another tab).
    fn made_in(&self, id: Option<u64>, sid: Option<&str>) -> bool {
        (self.tab_id.is_some() && self.tab_id == id) || (self.session_id.is_some() && self.session_id.as_deref() == sid)
    }

    /// This tab: same tab or session. Workspace: its tab or session is in this workspace, or it
    /// was made here. All: everything.
    pub fn shown(&self, scope: Scope, here: &Here) -> bool {
        match scope {
            Scope::All => true,
            Scope::Tab => self.made_in(here.tab_id, here.session_id.as_deref()),
            Scope::Workspace => self.workspace == here.workspace || here.tabs.iter().any(|(id, sid)| self.made_in(Some(*id), sid.as_deref())),
        }
    }

    /// Same session, or (shell tabs) same tab.
    fn same(&self, o: &Origin) -> bool {
        match (&self.session_id, &o.session_id) {
            (Some(a), Some(b)) => a == b,
            (None, None) => self.tab_id == o.tab_id && self.workspace == o.workspace,
            _ => false,
        }
    }

    fn read(v: &Value) -> Origin {
        Origin {
            tab_id: v.get("tab_id").and_then(Value::as_u64),
            session_id: s(v, "session_id"),
            workspace: v.get("workspace").and_then(Value::as_u64).unwrap_or(0),
        }
    }
}

/// Text pinned from a message, a selection or the terminal (old bookmarks are pins with a
/// `target`). Stored app-wide, in `pins.json`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Pin {
    pub text: String,
    /// The tab's title then, for show.
    pub tab: String,
    pub origin: Origin,
    /// The message it is, when it came from one.
    pub target: Option<Target>,
    pub time: u64,
    pub extra: Extra,
}

impl Entry for Pin {
    fn from_value(v: &Value) -> Option<Pin> {
        let target = s(v, "uuid").map(Target::Uuid).or_else(|| v.get("index").and_then(Value::as_u64).map(|i| Target::Index(i as usize)));
        Some(Pin {
            text: s(v, "text").filter(|t| !t.is_empty())?,
            tab: s(v, "tab").unwrap_or_default(),
            origin: Origin::read(v),
            target,
            time: t(v),
            extra: extra(v, &["text", "tab", "tab_id", "session_id", "workspace", "uuid", "index", "time"]),
        })
    }
    fn to_value(&self) -> Value {
        let (uuid, index) = match &self.target {
            Some(Target::Uuid(u)) => (Some(u.as_str()), None),
            Some(Target::Index(i)) => (None, Some(*i)),
            None => (None, None),
        };
        let o = &self.origin;
        with(
            &self.extra,
            json!({"text": self.text, "tab": self.tab, "tab_id": o.tab_id, "session_id": o.session_id,
                   "workspace": o.workspace, "uuid": uuid, "index": index, "time": self.time}),
        )
    }
}

impl Pin {
    /// Search: case-insensitive, in the text or the tab's title. `q` is lowercase.
    pub fn matches(&self, q: &str) -> bool {
        q.is_empty() || self.text.to_lowercase().contains(q) || self.tab.to_lowercase().contains(q)
    }

    /// The same message pinned again, or the same text from the same place.
    fn same(&self, p: &Pin) -> bool {
        self.origin.same(&p.origin) && self.target == p.target && (self.target.is_some() || self.text == p.text)
    }
}

/// Adds the pin unless it's already pinned; true if added. Works on the stored values so
/// entries this version can't read stay where they are.
pub fn add_pin(list: &mut Vec<Value>, p: Pin) -> bool {
    let dup = list.iter().filter_map(Pin::from_value).any(|x| x.same(&p));
    if !dup {
        list.push(p.to_value());
    }
    !dup
}

/// Pins the message, or unpins it if it is pinned; true if pinned.
pub fn toggle_pin(list: &mut Vec<Value>, p: Pin) -> bool {
    match list.iter().position(|v| Pin::from_value(v).is_some_and(|x| x.same(&p))) {
        Some(i) => {
            list.remove(i);
            false
        }
        None => {
            list.push(p.to_value());
            true
        }
    }
}

/// A note's index entry (notes.json). Its text is a file: `notes/<id>.md`, or the project file
/// it was saved to.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Note {
    pub id: String,
    /// Its first line (`notes::title`), kept in step as it's edited.
    pub title: String,
    /// The tab's title then, for show.
    pub tab: String,
    pub origin: Origin,
    /// After "Save to project…": that file is the note.
    pub path: Option<PathBuf>,
    pub time: u64,
    pub extra: Extra,
}

impl Entry for Note {
    fn from_value(v: &Value) -> Option<Note> {
        Some(Note {
            id: s(v, "id").filter(|i| crate::notes::valid_id(i))?,
            title: s(v, "title").unwrap_or_default(),
            tab: s(v, "tab").unwrap_or_default(),
            origin: Origin::read(v),
            path: s(v, "path").map(PathBuf::from),
            time: t(v),
            extra: extra(v, &["id", "title", "tab", "tab_id", "session_id", "workspace", "path", "time"]),
        })
    }
    fn to_value(&self) -> Value {
        let o = &self.origin;
        with(
            &self.extra,
            json!({"id": self.id, "title": self.title, "tab": self.tab, "tab_id": o.tab_id, "session_id": o.session_id,
                   "workspace": o.workspace, "path": self.path, "time": self.time}),
        )
    }
}

impl Note {
    /// Where its text is.
    pub fn file(&self, notes_dir: &std::path::Path) -> PathBuf {
        self.path.clone().unwrap_or_else(|| notes_dir.join(format!("{}.md", self.id)))
    }

    /// As listed: its title, or "Untitled note".
    pub fn name(&self) -> &str {
        if self.title.is_empty() { "Untitled note" } else { &self.title }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    /// The message's uuid (stable across reloads).
    Uuid(String),
    /// Its item index, when it has no uuid.
    Index(usize),
}

/// One By the way question and its answer.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct BtwEntry {
    pub question: String,
    /// Empty while it's being answered.
    pub answer: String,
    /// The model's display name, e.g. "Sonnet 5.5".
    pub model: String,
    /// The tab it was asked from ("from: <tab>").
    pub tab: String,
    pub time: u64,
    pub extra: Extra,
}

impl Entry for BtwEntry {
    fn from_value(v: &Value) -> Option<BtwEntry> {
        Some(BtwEntry {
            question: s(v, "question")?,
            answer: s(v, "answer").unwrap_or_default(),
            model: s(v, "model").unwrap_or_default(),
            tab: s(v, "tab").unwrap_or_default(),
            time: t(v),
            extra: extra(v, &["question", "answer", "model", "tab", "time"]),
        })
    }
    fn to_value(&self) -> Value {
        with(
            &self.extra,
            json!({"question": self.question, "answer": self.answer, "model": self.model,
                   "tab": self.tab, "time": self.time}),
        )
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Source {
    Path(PathBuf),
    /// An image throbac keeps (pasted, annotated), by its id.
    Image(String),
    /// A web page (http or https).
    Url(String),
}

/// Which of the Assets panel's lists it is in: Images, Docs (`File`: documents, video, audio)
/// or Links.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AssetKind {
    Image,
    #[default]
    File,
    Link,
}

/// A file, image or link a chat used, or one added to the Assets tab. Stored app-wide, in
/// `assets.json`.
#[derive(Debug, Clone, PartialEq)]
pub struct Asset {
    pub source: Source,
    pub kind: AssetKind,
    /// As shown, e.g. "Image #1" or a relative path.
    pub name: String,
    /// The tab it came from (its title then).
    pub tab: String,
    pub origin: Origin,
    /// When it was added (Unix seconds); 0 for entries from before throbac kept it.
    pub time: u64,
    pub extra: Extra,
}

impl Asset {
    /// An image in throbac's image store (pasted or dropped into the input). Its tab and origin
    /// are set when it's added.
    pub fn image(id: String, name: String, from: &str) -> Asset {
        Asset {
            source: Source::Image(id),
            kind: AssetKind::Image,
            name,
            tab: String::new(),
            origin: Origin::default(),
            time: 0,
            extra: [("from".to_owned(), Value::from(from))].into_iter().collect(),
        }
    }

    /// A web page Claude fetched or a message named ("fetched by Claude", "from Claude", …).
    /// Its name is the address; its tab and origin are set when it's added.
    pub fn link(url: String, from: &str) -> Asset {
        Asset {
            name: url.clone(),
            source: Source::Url(url),
            kind: AssetKind::Link,
            tab: String::new(),
            origin: Origin::default(),
            time: 0,
            extra: [("from".to_owned(), Value::from(from))].into_iter().collect(),
        }
    }

    /// Shown in the Assets tab: images, video, audio, documents and links; code and other files
    /// stay stored but aren't drawn.
    pub fn listed(&self) -> bool {
        match &self.source {
            Source::Image(_) | Source::Url(_) => true,
            Source::Path(p) => crate::assets::listed(p),
        }
    }

    /// Search: case-insensitive, in the name, the address or the tab's title. `q` is lowercase.
    pub fn matches(&self, q: &str) -> bool {
        let url = match &self.source {
            Source::Url(u) => u.to_lowercase().contains(q),
            _ => false,
        };
        q.is_empty() || url || self.name.to_lowercase().contains(q) || self.tab.to_lowercase().contains(q)
    }

    /// Where it came from, as the Assets panel says it ("pasted", "made by Claude", …).
    pub fn from(&self) -> &str {
        self.extra.get("from").and_then(Value::as_str).unwrap_or_default()
    }
}

impl Entry for Asset {
    fn from_value(v: &Value) -> Option<Asset> {
        let source = s(v, "path")
            .map(|p| Source::Path(p.into()))
            .or_else(|| s(v, "image").map(Source::Image))
            .or_else(|| s(v, "url").filter(|u| u.starts_with("http://") || u.starts_with("https://")).map(Source::Url))?;
        let kind = match (&source, v.get("kind").and_then(Value::as_str)) {
            (Source::Url(_), _) => AssetKind::Link,
            (Source::Image(_), _) | (_, Some("image")) => AssetKind::Image,
            // By the extension: an image file stored as "file" still shows as an image.
            (Source::Path(p), _) => crate::assets::kind(p),
        };
        Some(Asset {
            source,
            kind,
            name: s(v, "name").unwrap_or_default(),
            tab: s(v, "tab").unwrap_or_default(),
            origin: Origin::read(v),
            time: t(v),
            extra: extra(v, &["path", "image", "url", "kind", "name", "tab", "tab_id", "session_id", "workspace", "time"]),
        })
    }
    fn to_value(&self) -> Value {
        let (path, image, url) = match &self.source {
            Source::Path(p) => (Some(p.to_string_lossy().into_owned()), None, None),
            Source::Image(i) => (None, Some(i.as_str()), None),
            Source::Url(u) => (None, None, Some(u.as_str())),
        };
        let kind = match self.kind {
            AssetKind::Image => "image",
            AssetKind::File => "file",
            AssetKind::Link => "link",
        };
        let o = &self.origin;
        // No time (an entry from before it was kept) stays without one.
        let time = (self.time > 0).then_some(self.time);
        with(
            &self.extra,
            json!({"path": path, "image": image, "url": url, "kind": kind, "name": self.name, "tab": self.tab,
                   "tab_id": o.tab_id, "session_id": o.session_id, "workspace": o.workspace, "time": time}),
        )
    }
}

/// Adds the asset unless that file or image is already in the list for the same workspace; true
/// if added. Works on the stored values so entries this version can't read stay where they are.
pub fn add_asset(list: &mut Vec<Value>, a: Asset) -> bool {
    let dup = list.iter().filter_map(Asset::from_value).any(|x| x.source == a.source && x.origin.workspace == a.origin.workspace);
    if !dup {
        list.push(a.to_value());
    }
    !dup
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_keeps_unknown_fields() {
        let raw = vec![
            json!({"text": "cargo test -p ferry-proto", "tab": "Fix decode panic", "session_id": "7c1e9b04", "workspace": 3, "time": 5, "colour": "yellow"}),
            json!({"text": ""}),
            json!("garbage"),
            json!({"text": "ls", "tab": "bash"}),
        ];
        let pins: Vec<Pin> = load(&raw);
        assert_eq!(pins.len(), 2);
        assert_eq!(pins[0].origin.session_id.as_deref(), Some("7c1e9b04"));
        assert_eq!(pins[1].origin, Origin::default());
        let back = save(&pins);
        assert_eq!(back[0], raw[0]);
        assert_eq!(back[1], json!({"text": "ls", "tab": "bash", "workspace": 0, "time": 0}));

        // An old bookmark, migrated: a pin with a target; its label and role kept as they were.
        let b = json!({"text": "Why?", "tab": "", "session_id": "s", "tab_id": 3, "workspace": 1, "index": 4, "label": "Why?", "role": "assistant", "time": 9});
        let marks: Vec<Pin> = load(&[b.clone(), json!({"session_id": "s"})]);
        assert_eq!(marks.len(), 1);
        assert_eq!(marks[0].target, Some(Target::Index(4)));
        assert_eq!(save(&marks), [b]);

        let q = json!({"question": "which timeout?", "answer": "read_timeout", "model": "Haiku 5.5", "tab": "s1", "time": 1});
        assert_eq!(save(&load::<BtwEntry>(std::slice::from_ref(&q))), [q]);

        let assets: Vec<Asset> = load(&[
            json!({"image": "img-1", "name": "Image #1", "tab": "s1", "from": "annotated"}),
            json!({"path": "docs/relay-timeouts.md", "kind": "file", "name": "docs/relay-timeouts.md"}),
            json!({"name": "no source"}),
        ]);
        assert_eq!(assets.len(), 2);
        assert_eq!(assets[0].kind, AssetKind::Image);
        assert_eq!(save(&assets)[0]["from"], "annotated");
        assert_eq!(save(&assets)[0]["kind"], "image");
        let shot = Asset::image("img-2".into(), "Image #2".into(), "pasted");
        assert_eq!(Asset::from_value(&shot.to_value()), Some(shot.clone()));
        assert!(shot.listed() && assets[1].listed(), "an image and a .md document are listed");

        // Links: a web address only; the time survives, and an older entry has none.
        let links: Vec<Asset> = load(&[
            json!({"url": "https://docs.rs/iced", "name": "https://docs.rs/iced", "from": "fetched by Claude", "time": 7}),
            json!({"url": "file:///etc/passwd"}),
            json!({"url": "javascript:alert(1)", "path": "x.md"}),
        ]);
        assert_eq!(links.len(), 2, "a file: url isn't a link");
        assert_eq!((links[0].kind, links[0].time, links[0].from()), (AssetKind::Link, 7, "fetched by Claude"));
        assert_eq!(links[1].source, Source::Path("x.md".into()), "a path wins");
        assert_eq!(save(&links[..1])[0]["time"], 7);
        assert!(save(&assets)[1].get("time").is_none(), "no time stays without one");
        let l = Asset::link("https://example.com/a".into(), "from Claude");
        assert_eq!(Asset::from_value(&l.to_value()), Some(l.clone()));
        assert!(l.listed() && l.matches("example") && !l.matches("relay"));
    }

    #[test]
    fn add_remove_reorder() {
        let mut pins = Vec::new();
        let names = ["a", "b", "c"];
        for n in names {
            assert!(add_pin(&mut pins, Pin { text: n.into(), origin: Origin { session_id: Some("s".into()), ..Origin::default() }, ..Pin::default() }));
        }
        reorder(&mut pins, 2, 0);
        reorder(&mut pins, 0, 99);
        let order: Vec<String> = load::<Pin>(&pins).iter().map(|x| x.text.clone()).collect();
        assert_eq!(order[..3], ["a", "b", "c"]);
        reorder(&mut pins, 70, 0); // out of range: nothing
        assert_eq!(pins.len(), 3);
        let a = Pin { text: "a".into(), origin: Origin { tab_id: Some(9), session_id: Some("s".into()), workspace: 2 }, ..Pin::default() };
        assert!(!add_pin(&mut pins, a.clone()), "same text, same session");
        // A shell tab's pins are told apart by tab.
        let shell = |tab| Pin { text: "a".into(), origin: Origin { tab_id: Some(tab), ..Origin::default() }, ..Pin::default() };
        assert!(add_pin(&mut pins, shell(4)) && !add_pin(&mut pins, shell(4)) && add_pin(&mut pins, shell(5)));
        assert_eq!(pins.len(), 5);

        // A message pin toggles; junk in the list stays put.
        let msg = |u: &str| Pin { text: "Fix it".into(), origin: Origin { session_id: Some("s".into()), ..Origin::default() }, target: Some(Target::Uuid(u.into())), ..Pin::default() };
        let mut marks = vec![json!("junk")];
        assert!(toggle_pin(&mut marks, msg("x")) && toggle_pin(&mut marks, msg("y")));
        assert!(!toggle_pin(&mut marks, msg("x")));
        assert_eq!(marks.len(), 2);
        assert_eq!(marks[0], json!("junk"));
        assert!(add_pin(&mut marks, Pin { target: None, ..msg("y") }), "the text alone is not that message");
        assert_eq!(label("\n  Fix the decode panic in src/codec.rs and add a test  \nmore", 24), "Fix the decode panic in…");

        let a = |p: &str, workspace| Asset {
            source: Source::Path(p.into()),
            kind: AssetKind::File,
            name: p.into(),
            tab: String::new(),
            origin: Origin { workspace, ..Origin::default() },
            time: 0,
            extra: Extra::new(),
        };
        let mut assets = vec![json!("junk")];
        assert!(add_asset(&mut assets, a("x.pdf", 1)) && !add_asset(&mut assets, a("x.pdf", 1)) && add_asset(&mut assets, a("y.pdf", 1)));
        assert!(add_asset(&mut assets, a("x.pdf", 2)), "the same file used in another workspace");
        assert_eq!((assets.len(), &assets[0]), (4, &json!("junk")));
        assert_eq!(label("short", 24), "short");
    }

    /// An old-shape workspaces.json (pins and bookmarks per workspace): nothing is lost, each entry
    /// gets its workspace and tab, the old file is kept once, and migrating again (even after a
    /// crash between pins.json and workspaces.json) adds nothing.
    #[test]
    fn old_workspace_pins_and_bookmarks_move_to_pins_json() {
        use termcode_core::workspace::Store;
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../target/test-tmp/pins-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("workspaces.json");
        let tab = |id: u64, kind: Value| json!({"id": id, "title": "t", "cwd": "/home/user/ferry", "kind": kind});
        let claude = |sid: &str| json!({"type": "claude", "session_id": sid, "view": "chat", "model": null, "effort": null, "permission_mode": null});
        let old = json!({"version": 1, "current": 1, "next_id": 9, "workspaces": [
            {"id": 1, "name": "ferry", "root": "/home/user/ferry", "current_tab": 0, "state": "open",
             "tabs": [tab(2, json!({"type": "shell"})), tab(3, claude("s3"))],
             "pins": [{"text": "cargo test", "tab": "claude", "session_id": "s3", "time": 5, "colour": "red"},
                      {"text": "ls -la", "tab": "shell", "time": 6},
                      "junk"],
             "bookmarks": [{"session_id": "s3", "uuid": "u-1", "label": "Fix the decode panic", "role": "user", "time": 7},
                           {"session_id": "gone", "index": 4, "label": "", "role": "assistant", "time": 8}],
             "by_the_way": [{"question": "q"}], "assets": []},
            {"id": 4, "name": "relay", "root": "/home/user/relay", "current_tab": 0, "state": "closed", "closed_at": 100,
             "tabs": [tab(5, claude("s5"))],
             "pins": [{"text": "make", "tab": "claude", "session_id": "s5", "time": 9}], "bookmarks": []}]});
        std::fs::write(&path, old.to_string()).unwrap();

        let (s, warning) = Store::load(&path);
        assert_eq!(warning, None);
        assert_eq!(s.pins.len(), 6, "every entry kept, junk too");
        assert!(s.pins.contains(&json!("junk")));
        let pins: Vec<Pin> = load(&s.pins);
        let get = |text: &str| pins.iter().find(|p| p.text == text).unwrap();
        assert_eq!(get("cargo test").origin, Origin { tab_id: Some(3), session_id: Some("s3".into()), workspace: 1 });
        assert_eq!(get("cargo test").extra["colour"], "red");
        assert_eq!(get("ls -la").origin, Origin { tab_id: None, session_id: None, workspace: 1 }, "a shell pin: its workspace");
        let mark = get("Fix the decode panic");
        assert_eq!((mark.target.clone(), mark.origin.tab_id, mark.tab.as_str()), (Some(Target::Uuid("u-1".into())), Some(3), "t"));
        let gone = get("(a message)");
        assert_eq!((gone.target.clone(), gone.origin.tab_id, gone.origin.workspace), (Some(Target::Index(4)), None, 1));
        assert_eq!(get("make").origin, Origin { tab_id: Some(5), session_id: Some("s5".into()), workspace: 4 }, "closed workspace");
        assert_eq!(s.workspaces[0].by_the_way.len(), 1, "other lists stay");
        let bak = dir.join("workspaces.json.pre-pins.bak");
        assert_eq!(std::fs::read_to_string(&bak).unwrap(), old.to_string());

        // A crash after pins.json was written: the old lists are still in workspaces.json.
        std::fs::write(dir.join("pins.json"), serde_json::to_string(&s.pins).unwrap()).unwrap();
        assert_eq!(Store::load(&path).0.pins, s.pins, "nothing doubled");
        // Saved: the old lists are gone, and load → save → load is stable.
        s.save(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("\"pins\"") && !text.contains("bookmarks"));
        let (again, _) = Store::load(&path);
        assert_eq!(again, s);
        again.save(&path).unwrap();
        assert_eq!(Store::load(&path).0, s);
        std::fs::write(&bak, "kept").unwrap();
        std::fs::write(&path, old.to_string()).unwrap();
        let _ = Store::load(&path);
        assert_eq!(std::fs::read_to_string(&bak).unwrap(), "kept", "the first copy is never overwritten");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Old workspace assets move to assets.json: none lost, each with its workspace and, when its
    /// tab name is unique there, that tab; the old file kept once; migrating again adds nothing.
    #[test]
    fn old_workspace_assets_move_to_assets_json() {
        use termcode_core::workspace::Store;
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../target/test-tmp/assets-mig-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("workspaces.json");
        let tab = |id: u64, title: &str, kind: Value| json!({"id": id, "title": title, "cwd": "/home/user/ferry", "kind": kind});
        let claude = json!({"type": "claude", "session_id": "s3", "view": "chat", "model": null, "effort": null, "permission_mode": null});
        let old = json!({"version": 1, "current": 1, "next_id": 9, "workspaces": [
            {"id": 1, "name": "ferry", "root": "/home/user/ferry", "current_tab": 0, "state": "open",
             "tabs": [tab(2, "shell", json!({"type": "shell"})), tab(4, "shell", json!({"type": "shell"})), tab(3, "Fix decode panic", claude)],
             "pins": [], "bookmarks": [],
             "assets": [{"image": "img-1", "name": "Image #1", "tab": "Fix decode panic", "from": "pasted"},
                        {"path": "/home/user/ferry/docs/FORMAT.md", "kind": "file", "name": "docs/FORMAT.md", "tab": "shell"},
                        {"path": "/home/user/ferry/src/codec.rs", "kind": "file", "name": "src/codec.rs", "tab": "gone"},
                        "junk"]},
            {"id": 5, "name": "relay", "root": "/home/user/relay", "current_tab": 0, "state": "closed", "tabs": [],
             "assets": [{"path": "/home/user/relay/out.mp4", "name": "out.mp4"}]}]});
        std::fs::write(&path, old.to_string()).unwrap();

        let (s, warning) = Store::load(&path);
        assert_eq!(warning, None);
        assert_eq!(s.assets.len(), 5, "every entry kept, junk too");
        let assets: Vec<Asset> = load(&s.assets);
        let get = |name: &str| assets.iter().find(|a| a.name == name).unwrap();
        assert_eq!(get("Image #1").origin, Origin { tab_id: Some(3), session_id: Some("s3".into()), workspace: 1 });
        assert_eq!(get("Image #1").extra["from"], "pasted");
        assert_eq!(get("docs/FORMAT.md").origin, Origin { tab_id: None, session_id: None, workspace: 1 }, "two tabs called shell");
        assert_eq!(get("src/codec.rs").origin.workspace, 1);
        assert!(!get("src/codec.rs").listed(), "code is kept but not drawn");
        assert_eq!(get("out.mp4").origin.workspace, 5);
        assert_eq!(std::fs::read_to_string(dir.join("workspaces.json.pre-assets.bak")).unwrap(), old.to_string());

        // A crash after assets.json was written: the old lists are still in workspaces.json.
        std::fs::write(dir.join("assets.json"), serde_json::to_string(&s.assets).unwrap()).unwrap();
        assert_eq!(Store::load(&path).0.assets, s.assets, "nothing doubled");
        s.save(&path).unwrap();
        assert!(!std::fs::read_to_string(&path).unwrap().contains("\"assets\""));
        assert_eq!(Store::load(&path).0, s, "load → save → load is stable");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn notes_round_trip_and_refuse_odd_ids() {
        let n = json!({"id": "n18f3a", "title": "Plan", "tab": "s1", "tab_id": 3, "session_id": "s", "workspace": 1, "time": 4, "pinned": 1});
        let notes: Vec<Note> = load(&[n.clone(), json!({"id": "../../etc/passwd"}), json!({"title": "no id"})]);
        assert_eq!(notes.len(), 1);
        assert_eq!(save(&notes), [n]);
        let dir = std::path::Path::new("/data/notes");
        assert_eq!(notes[0].file(dir), dir.join("n18f3a.md"));
        let moved = Note { path: Some("/home/user/ferry/plan.md".into()), title: String::new(), ..notes[0].clone() };
        assert_eq!(moved.file(dir), PathBuf::from("/home/user/ferry/plan.md"));
        assert_eq!(moved.name(), "Untitled note");
        assert_eq!(Note::from_value(&moved.to_value()), Some(moved));
    }

    #[test]
    fn scope_and_search() {
        // Tab 1 (session s1) and tab 2 (shell) in workspace 10; tab 3 (session s3) in 20.
        let here = Here { tab_id: Some(1), session_id: Some("s1".into()), workspace: 10, tabs: vec![(1, Some("s1".into())), (2, None)] };
        let o = |tab_id, sid: Option<&str>, workspace| Origin { tab_id, session_id: sid.map(str::to_owned), workspace };
        let shown = |o: &Origin| [Scope::Tab, Scope::Workspace, Scope::All].map(|sc| o.shown(sc, &here));
        assert_eq!(shown(&o(Some(1), Some("s0"), 10)), [true, true, true], "this tab, before a /clear");
        assert_eq!(shown(&o(Some(3), Some("s1"), 20)), [true, true, true], "this session, made in another tab");
        assert_eq!(shown(&o(Some(2), None, 10)), [false, true, true], "the shell tab next door");
        assert_eq!(shown(&o(None, None, 10)), [false, true, true], "an old shell pin: its workspace only");
        assert_eq!(shown(&o(Some(3), Some("s3"), 20)), [false, false, true]);
        assert_eq!(shown(&o(Some(3), Some("s3"), 10)), [false, true, true], "made here, its tab moved away");

        let p = Pin { text: "cargo Test -p ferry".into(), tab: "Build".into(), ..Pin::default() };
        assert!(p.matches("") && p.matches("test") && p.matches("build") && !p.matches("relay"));
    }
}
