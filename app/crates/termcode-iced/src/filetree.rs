//! The workspace panel's Files tab (user, 2026-12-10/15): the current workspace's folder as a
//! tree, not a full file explorer. Folders open and close with a click; a file opens as a link
//! in the chat would (`open::path_action`: text in the viewer, anything else shown in its folder).
//! A folder is read when it is first shown and kept until ↻ (or the tab is clicked again).
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// The most entries a folder shows (a huge one says how many it left out).
pub const CAP: usize = 400;

/// One folder's entries: folders first, then files, each by name (case ignored).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Listing {
    pub entries: Vec<Entry>,
    /// Entries past `CAP`, not shown.
    pub more: usize,
    /// Why it couldn't be read.
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub name: String,
    pub path: PathBuf,
    pub dir: bool,
}

/// Folders that are usually big and generated: shown dim, as hidden ones are.
const QUIET: [&str; 6] = ["node_modules", "target", "dist", "build", "__pycache__", ".venv"];

impl Entry {
    /// Hidden (dot) entries and generated folders: dim.
    pub fn quiet(&self) -> bool {
        self.name.starts_with('.') || (self.dir && QUIET.contains(&self.name.as_str()))
    }
}

pub fn read(dir: &Path) -> Listing {
    let rd = match std::fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) => return Listing { error: Some(e.to_string()), ..Listing::default() },
    };
    let mut entries: Vec<Entry> = rd
        .filter_map(Result::ok)
        .map(|e| {
            let path = e.path();
            // A link to a folder is a folder here (file_type alone says "symlink").
            let dir = path.is_dir();
            Entry { name: e.file_name().to_string_lossy().into_owned(), path, dir }
        })
        .collect();
    entries.sort_by(|a, b| b.dir.cmp(&a.dir).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    let more = entries.len().saturating_sub(CAP);
    entries.truncate(CAP);
    Listing { entries, more, error: None }
}

/// Which folders are open, and what was read of each.
#[derive(Debug, Default)]
pub struct Tree {
    pub open: HashSet<PathBuf>,
    // The view reads a folder the first time it draws it (it only has `&App`).
    // shortcut: read on the UI thread, whole folder before the cap; move off-thread if a huge
    // folder (tens of thousands of entries) ever stalls a frame.
    cache: RefCell<HashMap<PathBuf, Listing>>,
}

impl Tree {
    /// `dir`'s listing, read now if it hasn't been.
    pub fn listing(&self, dir: &Path) -> Listing {
        self.cache.borrow_mut().entry(dir.to_path_buf()).or_insert_with(|| read(dir)).clone()
    }

    pub fn toggle(&mut self, dir: PathBuf) {
        if !self.open.remove(&dir) {
            // Read again on opening, so a folder shows what's there now.
            self.cache.get_mut().remove(&dir);
            self.open.insert(dir);
        }
    }

    /// Forget every listing: each is read again when next drawn.
    pub fn refresh(&mut self) {
        self.cache.get_mut().clear();
    }

    /// The rows to draw under `root`: each entry with its depth, open folders' entries after
    /// them; then, per folder, a row for what it left out or couldn't read.
    pub fn rows(&self, root: &Path) -> Vec<Row> {
        let mut out = Vec::new();
        self.walk(root, 0, &mut out);
        out
    }

    fn walk(&self, dir: &Path, depth: usize, out: &mut Vec<Row>) {
        let l = self.listing(dir);
        if let Some(e) = l.error {
            out.push(Row::Note(depth, format!("Can't read it: {e}")));
            return;
        }
        if l.entries.is_empty() && depth > 0 {
            out.push(Row::Note(depth, "Empty".to_owned()));
        }
        for e in l.entries {
            let open = e.dir && self.open.contains(&e.path);
            let path = e.path.clone();
            out.push(Row::Entry(depth, e, open));
            if open {
                self.walk(&path, depth + 1, out);
            }
        }
        if l.more > 0 {
            out.push(Row::Note(depth, format!("… {} more", l.more)));
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Row {
    /// An entry at a depth, and whether it's an open folder.
    Entry(usize, Entry, bool),
    /// A dim line at a depth: "… 12 more", "Empty", or why a folder couldn't be read.
    Note(usize, String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_first_open_ones_nested() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../target/test-tmp/tree-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src/inner")).unwrap();
        std::fs::create_dir_all(root.join("node_modules")).unwrap();
        for f in ["b.txt", "A.md", ".env", "src/main.rs"] {
            std::fs::write(root.join(f), "x").unwrap();
        }
        let mut t = Tree::default();
        let names = |t: &Tree| {
            t.rows(&root)
                .into_iter()
                .map(|r| match r {
                    Row::Entry(d, e, open) => format!("{d}{}{}", e.name, if open { "/open" } else { "" }),
                    Row::Note(d, n) => format!("{d}:{n}"),
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(names(&t), ["0node_modules", "0src", "0.env", "0A.md", "0b.txt"]);
        t.toggle(root.join("src"));
        assert_eq!(names(&t), ["0node_modules", "0src/open", "1inner", "1main.rs", "0.env", "0A.md", "0b.txt"]);
        t.toggle(root.join("src/inner"));
        assert!(names(&t).contains(&"2:Empty".to_owned()));
        // A file made later shows after a refresh.
        std::fs::write(root.join("c.txt"), "x").unwrap();
        assert!(!names(&t).contains(&"0c.txt".to_owned()));
        t.refresh();
        assert!(names(&t).contains(&"0c.txt".to_owned()));
        t.toggle(root.join("src"));
        assert!(!names(&t).iter().any(|n| n.starts_with('1')), "closed again");
        let quiet: Vec<bool> = read(&root).entries.iter().map(Entry::quiet).collect();
        assert_eq!(quiet, [true, false, true, false, false, false]);
        assert!(read(&root.join("nope")).error.is_some());
        let _ = std::fs::remove_dir_all(&root);
    }
}
