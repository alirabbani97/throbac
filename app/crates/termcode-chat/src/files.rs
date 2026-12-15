//! The input's `@` menu: the workspace's files and a fuzzy lookup that favours the file name over
//! its folder and puts paths the conversation already mentioned first.
use std::collections::{HashMap, VecDeque};
use std::path::Path;

use termcode_core::conversation::Item;

use crate::gitinfo;
use crate::picker::fuzzy;

/// At most this many files are indexed.
pub const CAP: usize = 50_000;
/// Folders the walk outside a repo never enters.
const SKIP: [&str; 3] = [".git", "node_modules", "target"];
/// A file-name match outranks a folder match by this much.
const NAME_BONUS: i32 = 32;
/// A mentioned path outranks any other match.
const RECENT_BONUS: i32 = 10_000;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Index {
    /// Relative to the root, with `/`.
    files: Vec<String>,
    /// More files existed than CAP.
    pub truncated: bool,
}

/// A lookup result: the path and the matched char indices in it.
#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub path: String,
    pub pos: Vec<usize>,
}

impl Index {
    /// The files under `root`: `git ls-files -co --exclude-standard` in a repo (tracked and
    /// untracked, minus ignored), else a walk. Blocking (git has a 2 s timeout): call it off the
    /// UI thread.
    pub fn load(root: &Path) -> Index {
        let git = gitinfo::git(root, &["ls-files", "-co", "--exclude-standard", "-z"]);
        match git {
            Some(out) => {
                Index::from_paths(out.split('\0').filter(|p| !p.is_empty()).map(str::to_owned))
            }
            None => Index::walk(root),
        }
    }

    fn from_paths(paths: impl Iterator<Item = String>) -> Index {
        let mut files: Vec<String> = paths.take(CAP + 1).collect();
        let truncated = files.len() > CAP;
        files.truncate(CAP);
        Index { files, truncated }
    }

    /// A breadth-first walk, sorted per folder, not following links, skipping SKIP.
    fn walk(root: &Path) -> Index {
        let mut files = Vec::new();
        let mut queue = VecDeque::from([String::new()]);
        while let Some(rel) = queue.pop_front() {
            let Ok(rd) = std::fs::read_dir(root.join(&rel)) else {
                continue;
            };
            let mut entries: Vec<_> = rd.flatten().collect();
            entries.sort_by_key(|e| e.file_name());
            for e in entries {
                let name = e.file_name().to_string_lossy().into_owned();
                let path = if rel.is_empty() {
                    name.clone()
                } else {
                    format!("{rel}/{name}")
                };
                let Ok(ft) = e.file_type() else { continue };
                if ft.is_dir() {
                    if !SKIP.contains(&name.as_str()) {
                        queue.push_back(path);
                    }
                } else if files.len() == CAP {
                    return Index {
                        files,
                        truncated: true,
                    };
                } else {
                    files.push(path);
                }
            }
        }
        Index {
            files,
            truncated: false,
        }
    }

    pub fn files(&self) -> &[String] {
        &self.files
    }

    /// The best `limit` files for `query`. `recent` (newest first, e.g. from `mentioned`) come
    /// first when they match; an empty query lists them, then the rest in index order.
    pub fn lookup(&self, query: &str, recent: &[String], limit: usize) -> Vec<Hit> {
        let rank: HashMap<&str, usize> = recent
            .iter()
            .enumerate()
            .map(|(i, p)| (p.as_str(), i))
            .collect();
        let mut hits: Vec<(i32, usize, Hit)> = self
            .files
            .iter()
            .enumerate()
            .filter_map(|(i, path)| {
                let (score, pos) = score(query, path)?;
                let bonus = rank
                    .get(path.as_str())
                    .map_or(0, |r| RECENT_BONUS - (*r as i32).min(RECENT_BONUS / 2));
                Some((
                    score + bonus,
                    i,
                    Hit {
                        path: path.clone(),
                        pos,
                    },
                ))
            })
            .collect();
        hits.sort_by_key(|&(s, i, _)| (std::cmp::Reverse(s), i));
        hits.truncate(limit);
        hits.into_iter().map(|(_, _, h)| h).collect()
    }
}

/// A file name match (with NAME_BONUS, positions shifted into the path), else a whole-path one.
fn score(query: &str, path: &str) -> Option<(i32, Vec<usize>)> {
    let (dir, name) = path.rsplit_once('/').map_or(("", path), |(d, n)| (d, n));
    let shift = if dir.is_empty() {
        0
    } else {
        dir.chars().count() + 1
    };
    if let Some(m) = fuzzy(query, name) {
        return Some((
            m.score + NAME_BONUS,
            m.pos.into_iter().map(|p| p + shift).collect(),
        ));
    }
    fuzzy(query, path).map(|m| (m.score, m.pos))
}

/// Paths the conversation's tools touched (file_path / notebook_path / path), newest first,
/// once each, relative to `root` when inside it.
pub fn mentioned(items: &[Item], root: &Path) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for item in items.iter().rev() {
        let Item::Tool(t) = item else { continue };
        for key in ["file_path", "notebook_path", "path"] {
            let Some(p) = t.input.get(key).and_then(|v| v.as_str()) else {
                continue;
            };
            let rel = Path::new(p)
                .strip_prefix(root)
                .map_or(p.to_owned(), |r| r.to_string_lossy().into_owned());
            if !rel.is_empty() && !out.contains(&rel) {
                out.push(rel);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use termcode_core::conversation::Tool;

    fn ix(paths: &[&str]) -> Index {
        Index::from_paths(paths.iter().map(|p| p.to_string()))
    }

    #[test]
    fn name_beats_folder_and_mentioned_first() {
        let i = ix(&[
            "codec/mod.rs",
            "src/codec.rs",
            "crates/ferry-proto/tests/frame_roundtrip.rs",
            "docs/relay-timeouts.md",
            "src/relay.rs",
        ]);
        let paths = |hits: Vec<Hit>| hits.into_iter().map(|h| h.path).collect::<Vec<_>>();
        // "codec" names src/codec.rs; codec/mod.rs only matches in its folder.
        assert_eq!(
            paths(i.lookup("codec", &[], 10)),
            ["src/codec.rs", "codec/mod.rs"]
        );
        let h = i.lookup("frt", &[], 1);
        assert_eq!(h[0].path, "crates/ferry-proto/tests/frame_roundtrip.rs");
        assert_eq!(h[0].pos, [25, 31, 36]); // in the name, shifted into the path
        // A mentioned path comes first among matches, newest mention first.
        let recent = [
            "src/relay.rs".to_string(),
            "docs/relay-timeouts.md".to_string(),
        ];
        assert_eq!(
            paths(i.lookup("relay", &recent, 10)),
            ["src/relay.rs", "docs/relay-timeouts.md"]
        );
        let all = paths(i.lookup("", &recent, 3));
        assert_eq!(
            all,
            ["src/relay.rs", "docs/relay-timeouts.md", "codec/mod.rs"]
        );
        assert!(i.lookup("zzz", &recent, 10).is_empty());
    }

    #[test]
    fn mentioned_paths_from_tools() {
        let tool = |name: &str, input| {
            Item::Tool(Tool {
                id: name.into(),
                name: name.into(),
                input,
                partial: String::new(),
                result: None,
            })
        };
        let items = [
            tool("Read", json!({"file_path": "/w/ferry/src/codec.rs"})),
            tool("Bash", json!({"command": "ls"})),
            tool("Edit", json!({"file_path": "/w/ferry/src/relay.rs"})),
            tool("Read", json!({"file_path": "/w/ferry/src/codec.rs"})),
            tool("Grep", json!({"pattern": "x", "path": "/etc"})),
        ];
        assert_eq!(
            mentioned(&items, Path::new("/w/ferry")),
            ["/etc", "src/codec.rs", "src/relay.rs"]
        );
    }

    #[test]
    fn git_and_walk() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
            "../../target/test-tmp/files-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        for d in ["src", "node_modules/x", "target/debug", "deep/a/b"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        for f in [
            "README.md",
            "src/main.rs",
            "node_modules/x/i.js",
            "target/debug/out",
            "deep/a/b/c.txt",
            ".gitignore",
        ] {
            std::fs::write(root.join(f), "").unwrap();
        }
        // Outside a repo (the test dir lives inside throbac's repo, so check the walk directly).
        let w = Index::walk(&root);
        assert_eq!(
            w.files(),
            [".gitignore", "README.md", "src/main.rs", "deep/a/b/c.txt"]
        );
        assert!(!w.truncated);
        // In a repo: git's list, honouring .gitignore.
        std::fs::write(root.join(".gitignore"), "deep/\n").unwrap();
        let ok = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(&root)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .status()
            .unwrap()
            .success();
        assert!(ok);
        // (The user's global excludes may hide more, so check only what must be there or not.)
        let g = Index::load(&root);
        for f in [".gitignore", "README.md", "src/main.rs"] {
            assert!(g.files().iter().any(|x| x == f), "{f} in {:?}", g.files());
        }
        assert!(!g.files().iter().any(|x| x.starts_with("deep/")));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Run with `cargo test --release -p termcode-chat files::tests::lookup_speed -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn lookup_speed() {
        let paths: Vec<String> = (0..CAP)
            .map(|i| {
                format!(
                    "crates/part-{}/src/module_{}/file_name_{i}.rs",
                    i % 37,
                    i % 101
                )
            })
            .collect();
        let ix = Index::from_paths(paths.into_iter());
        for q in ["f", "fn12", "modfile", "crates/part-3"] {
            let t = std::time::Instant::now();
            let n = ix.lookup(q, &[], 50).len();
            println!("{q:>14}: {n} hits in {:?}", t.elapsed());
        }
    }
}
