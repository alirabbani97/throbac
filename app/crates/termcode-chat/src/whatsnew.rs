//! "What's new": the public changelog (launcher/public/CHANGELOG.md, built into the app) read
//! into releases, so throbac can show what changed since the version last run. A bullet can end
//! with `<!-- show: assets -->` (invisible on GitHub): the part of the window its demo lights up.

/// One `## x.y.z (date)` section.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Release {
    pub version: String,
    pub date: String,
    pub groups: Vec<Group>,
}

/// `### New`, `### Improved`, `### Fixed`; `title` is empty for bullets before any heading.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Group {
    pub title: String,
    pub items: Vec<Change>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Change {
    /// The bullet's Markdown, its wrapped lines joined, the marker taken out.
    pub text: String,
    /// The `show:` marker's target, if any (on the bullet or one of its points).
    pub show: Option<String>,
    /// Its sub-bullets ("  - …") or numbered steps ("  1. …"), in order.
    pub points: Vec<Point>,
}

/// A sub-bullet or numbered step under a change. `<!-- icon: bolt -->` in it (invisible on
/// GitHub) puts that icon before its text in the app.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Point {
    pub text: String,
    pub icon: Option<String>,
    /// Its number, for a numbered step.
    pub number: Option<u32>,
}

/// "  - text" → (None, text); "  2. text" → (Some(2), text); anything else None.
fn point_start(line: &str) -> Option<(Option<u32>, &str)> {
    let s = line.trim_start();
    if line.len() - s.len() < 2 {
        return None;
    }
    if let Some(rest) = s.strip_prefix("- ").or_else(|| s.strip_prefix("* ")) {
        return Some((None, rest));
    }
    let digits = s.find(|c: char| !c.is_ascii_digit())?;
    let rest = s[digits..].strip_prefix(". ")?;
    Some((s[..digits].parse().ok(), rest))
}

/// Takes the `<!-- key: value -->` markers out of `text`: (the text, show, icon).
fn markers(text: &str) -> (String, Option<String>, Option<String>) {
    let (mut out, mut show, mut icon) = (text.to_owned(), None, None);
    while let Some(at) = out.find("<!--") {
        let end = out[at..].find("-->").map_or(out.len(), |e| at + e + 3);
        let inner = out[at + 4..end.saturating_sub(3).max(at + 4)].trim().to_owned();
        let value = |key: &str| inner.strip_prefix(key).map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
        show = show.or_else(|| value("show:"));
        icon = icon.or_else(|| value("icon:"));
        out = format!("{} {}", out[..at].trim_end(), out[end..].trim_start()).trim().to_owned();
    }
    (out, show, icon)
}

impl Change {
    /// The bold lead ("**Side quest**: …" → "Side quest") and the rest; no lead: ("", text).
    pub fn split(&self) -> (String, String) {
        if let Some(rest) = self.text.strip_prefix("**")
            && let Some((lead, tail)) = rest.split_once("**")
        {
            let tail = tail.trim_start_matches([':', ',', ' ', '.']).trim_start_matches(['—', '-']).trim();
            return (lead.to_owned(), tail.to_owned());
        }
        // "Tabs: names cut at the end…": a short head before the first colon.
        if let Some((head, tail)) = self.text.split_once(": ")
            && head.chars().count() <= 40
            && !head.contains(['`', '(', '*'])
        {
            return (head.to_owned(), tail.trim().to_owned());
        }
        (String::new(), self.text.clone())
    }
}

/// The changelog's releases, newest first as written.
pub fn parse(md: &str) -> Vec<Release> {
    let mut out: Vec<Release> = Vec::new();
    let mut in_item = false;
    for line in md.lines() {
        let t = line.trim_end();
        if let Some(head) = t.strip_prefix("## ") {
            let (version, date) = match head.split_once(' ') {
                Some((v, d)) => (v.to_owned(), d.trim().trim_start_matches('(').trim_end_matches(')').to_owned()),
                None => (head.trim().to_owned(), String::new()),
            };
            out.push(Release { version, date, groups: Vec::new() });
            in_item = false;
            continue;
        }
        let Some(rel) = out.last_mut() else { continue };
        if let Some(title) = t.strip_prefix("### ") {
            rel.groups.push(Group { title: title.trim().to_owned(), items: Vec::new() });
            in_item = false;
        } else if let Some(item) = t.strip_prefix("- ") {
            if rel.groups.is_empty() {
                rel.groups.push(Group::default());
            }
            rel.groups.last_mut().expect("pushed").items.push(Change { text: item.trim().to_owned(), ..Change::default() });
            in_item = true;
        } else if in_item && t.starts_with("  ") && !t.trim().is_empty() {
            let c = rel.groups.last_mut().and_then(|g| g.items.last_mut()).expect("an item");
            match point_start(t) {
                Some((number, text)) => c.points.push(Point { text: text.trim().to_owned(), icon: None, number }),
                None => {
                    // A wrapped line: of the last point, else of the bullet.
                    let to = match c.points.last_mut() {
                        Some(p) => &mut p.text,
                        None => &mut c.text,
                    };
                    to.push(' ');
                    to.push_str(t.trim());
                }
            }
        } else {
            in_item = false;
        }
    }
    for c in out.iter_mut().flat_map(|r| r.groups.iter_mut()).flat_map(|g| g.items.iter_mut()) {
        let (text, show, _) = markers(&c.text);
        c.text = text;
        c.show = show;
        for p in &mut c.points {
            let (text, show, icon) = markers(&p.text);
            p.text = text;
            p.icon = icon;
            c.show = c.show.take().or(show);
        }
    }
    out
}

/// "0.4.0" → (0, 4, 0).
pub fn semver(v: &str) -> Option<(u32, u32, u32)> {
    let mut p = v.trim().trim_start_matches('v').split('.').map(|n| n.parse::<u32>().ok());
    Some((p.next()??, p.next()??, p.next().flatten().unwrap_or(0)))
}

/// The releases after `seen` up to and including `current` (newest first). `seen` unreadable:
/// just `current`'s.
pub fn since<'a>(releases: &'a [Release], seen: &str, current: &str) -> Vec<&'a Release> {
    let cur = semver(current);
    let old = semver(seen);
    releases
        .iter()
        .filter(|r| {
            let v = semver(&r.version);
            v.is_some() && v <= cur && old.map_or(r.version == current, |o| v > Some(o))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const MD: &str = "# Changelog\n\nIntro text.\n\n## 0.4.0 (2026-12-01)\n\n### New\n- **Side quest** (was By the way): Haiku at high effort to start\n  with. <!-- show: side-quest -->\n- `/cmd` works.\n\n### Fixed\n- A crash.\n\n## 0.3.0 (2026-11-30)\n\n### New\n- **Split panes** (Ctrl+\\\\): a shell beside a tab.\n\n## 0.1.0 (2026-11-28)\n\nThe first numbered version.\n\n- **Chat**: Claude Code as a chat.\n";

    #[test]
    fn two_digit_versions_order_as_numbers() {
        let md = "# Changelog\n\n## 2.10.0 (2026-12-15)\n\n- **Ten**\n\n## 2.9.0 (2026-12-15)\n\n- **Nine**\n";
        let r = parse(md);
        let got: Vec<&str> = since(&r, "2.9.0", "2.10.0").iter().map(|x| x.version.as_str()).collect();
        assert_eq!(got, ["2.10.0"]);
        assert!(since(&r, "2.10.0", "2.10.0").is_empty());
    }

    #[test]
    fn reads_releases_groups_and_markers() {
        let r = parse(MD);
        assert_eq!(r.iter().map(|r| r.version.as_str()).collect::<Vec<_>>(), ["0.4.0", "0.3.0", "0.1.0"]);
        assert_eq!(r[0].date, "2026-12-01");
        assert_eq!(r[0].groups.iter().map(|g| g.title.as_str()).collect::<Vec<_>>(), ["New", "Fixed"]);
        let side = &r[0].groups[0].items[0];
        assert_eq!(side.text, "**Side quest** (was By the way): Haiku at high effort to start with.");
        assert_eq!(side.show.as_deref(), Some("side-quest"));
        assert_eq!(side.split(), ("Side quest".to_owned(), "(was By the way): Haiku at high effort to start with.".to_owned()));
        assert_eq!(r[0].groups[0].items[1].show, None);
        let plain = |t: &str| Change { text: t.into(), ..Change::default() }.split();
        assert_eq!(plain("Tabs: names cut at the end."), ("Tabs".to_owned(), "names cut at the end.".to_owned()));
        assert_eq!(plain("No colon here").0, "");
        assert_eq!(plain("**Profile icons**, in colour:"), ("Profile icons".to_owned(), "in colour:".to_owned()));
        assert_eq!(r[2].groups[0].title, "", "bullets before any heading");
        assert_eq!(r[2].groups[0].items[0].split().0, "Chat");
    }

    #[test]
    fn picks_what_came_since() {
        let r = parse(MD);
        let v = |l: Vec<&Release>| l.iter().map(|r| r.version.clone()).collect::<Vec<_>>();
        assert_eq!(v(since(&r, "0.3.0", "0.4.0")), ["0.4.0"]);
        assert_eq!(v(since(&r, "0.1.0", "0.4.0")), ["0.4.0", "0.3.0"]);
        assert_eq!(v(since(&r, "0.4.0", "0.4.0")), Vec::<String>::new());
        assert_eq!(v(since(&r, "", "0.4.0")), ["0.4.0"], "unknown: this version's");
        assert_eq!(v(since(&r, "0.1.0", "0.3.5")), ["0.3.0"], "nothing newer than this build");
        assert_eq!((semver("v0.10.2"), semver("1.2"), semver("x")), (Some((0, 10, 2)), Some((1, 2, 0)), None));
    }

    /// Sub-bullets and numbered steps under a change, with icons; the show marker may sit on a
    /// point.
    #[test]
    fn points_and_icons() {
        let md = "## 1.0.0 (2026-12-03)\n\n### Improved\n- **Profile icons** before each name:\n  - <!-- icon: bolt --> Tasking\n  - <!-- icon: book --> Research, a long line\n    wrapped. <!-- show: workspace-panel -->\n  1. Then this.\n- Plain.\n";
        let r = parse(md);
        let c = &r[0].groups[0].items[0];
        assert_eq!(c.text, "**Profile icons** before each name:");
        assert_eq!(c.show.as_deref(), Some("workspace-panel"));
        let pts: Vec<(&str, Option<&str>, Option<u32>)> = c.points.iter().map(|p| (p.text.as_str(), p.icon.as_deref(), p.number)).collect();
        assert_eq!(
            pts,
            [("Tasking", Some("bolt"), None), ("Research, a long line wrapped.", Some("book"), None), ("Then this.", None, Some(1))]
        );
        assert_eq!(r[0].groups[0].items[1].text, "Plain.");
        assert!(r[0].groups[0].items[1].points.is_empty());
    }
}
