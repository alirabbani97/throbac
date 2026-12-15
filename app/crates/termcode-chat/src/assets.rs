//! Asset files: throbac's own copies in the data folder's `assets/` (folder 0700, files 0600),
//! which kinds the Assets tab lists, and "Save to project…". The list itself is
//! `sidebar::Asset`, in assets.json.
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::sidebar::{Asset, AssetKind, Origin, Source};

/// The assets folder in throbac's data folder (where workspaces.json is).
pub fn dir(data: &Path) -> PathBuf {
    data.join("assets")
}

const IMAGES: &[&str] = &["png", "jpg", "jpeg", "gif", "webp", "bmp", "svg", "tif", "tiff", "ico", "heic", "avif"];
const VIDEO: &[&str] = &["mp4", "mov", "mkv", "webm", "avi", "m4v"];
const AUDIO: &[&str] = &["mp3", "wav", "flac", "ogg", "oga", "m4a", "aac", "opus"];
const DOCS: &[&str] =
    &["pdf", "md", "markdown", "txt", "rtf", "doc", "docx", "odt", "xls", "xlsx", "ods", "csv", "ppt", "pptx", "odp", "epub"];

fn ext(p: &Path) -> String {
    p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default()
}

/// Image or file, by the extension.
pub fn kind(p: &Path) -> AssetKind {
    if IMAGES.contains(&ext(p).as_str()) { AssetKind::Image } else { AssetKind::File }
}

/// An image, video, audio file or document: what the Assets tab draws (code is kept, not drawn).
pub fn listed(p: &Path) -> bool {
    let e = ext(p);
    [IMAGES, VIDEO, AUDIO, DOCS].iter().any(|l| l.contains(&e.as_str()))
}

/// Copies `src` into `assets_dir` (made owner-only; the copy 0600), keeping its file name, or
/// "name 2.ext", "name 3.ext"… when that's taken; never overwrites. The Asset to add (the app sets
/// its tab and origin): its source is the copy, its name the original's file name, and
/// `extra["original"]` is `src`.
pub fn import(src: &Path, assets_dir: &Path) -> io::Result<Asset> {
    let mut b = fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b.create(assets_dir)?;
    let name = src.file_name().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "not a file"))?.to_string_lossy().into_owned();
    let (stem, dot_ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s.to_owned(), format!(".{e}")),
        _ => (name.clone(), String::new()),
    };
    for n in 1..1000 {
        let dest = assets_dir.join(if n == 1 { name.clone() } else { format!("{stem} {n}{dot_ext}") });
        match copy_new(src, &dest, 0o600) {
            Ok(()) => {
                let extra = [("original".to_owned(), Value::from(src.to_string_lossy().into_owned()))].into_iter().collect();
                return Ok(Asset {
                    source: Source::Path(dest),
                    kind: kind(src),
                    name,
                    tab: String::new(),
                    origin: Origin::default(),
                    time: 0,
                    extra,
                });
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::other("no free name in the assets folder"))
}

/// A copy throbac keeps (in `assets_dir`), as opposed to the user's own file.
pub fn own(p: &Path, assets_dir: &Path) -> bool {
    !assets_dir.as_os_str().is_empty() && p.starts_with(assets_dir)
}

/// "Save to project…": copies `src` to `dest` (never over an existing file); then, when `src` is
/// throbac's own copy (`own`), removes it, since the project file is the asset from then on.
pub fn to_project(src: &Path, own: bool, dest: &Path) -> io::Result<()> {
    copy_new(src, dest, 0o644)?;
    match own.then(|| fs::remove_file(src)) {
        Some(Err(e)) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Docs by extension (lower case), for the Docs list's project files.
const DOC_TEXT: &[&str] = &["md", "markdown", "mdx", "txt", "text", "rst", "adoc", "asciidoc", "org"];
/// Docs by name with no extension (lower case).
const DOC_NAMES: &[&str] = &[
    "readme",
    "license",
    "licence",
    "copying",
    "changelog",
    "changes",
    "history",
    "todo",
    "notes",
    "authors",
    "contributors",
    "contributing",
    "notice",
    "roadmap",
    "security",
];
/// The project folders whose docs are listed, besides the root.
const DOC_DIRS: &[&str] = &["docs", "doc"];
/// At most this many project docs are listed.
pub const DOCS_CAP: usize = 300;
/// Folders a walk outside a git repo never enters.
const SKIP: &[&str] = &[".git", "node_modules", "target", ".venv", "venv", "dist", "build"];

/// A project file the Docs list shows: markdown or plain text by extension, or a README,
/// LICENSE, TODO… with none. `rel` uses `/`.
pub fn is_doc(rel: &str) -> bool {
    let name = rel.rsplit('/').next().unwrap_or(rel).to_lowercase();
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => DOC_TEXT.contains(&ext),
        _ => DOC_NAMES.contains(&name.as_str()),
    }
}

/// The project's docs under `root`: its own files and those under `docs/` or `doc/`, relative
/// with `/`, the root's first, then by path. In a git repo, what git lists (tracked and new,
/// minus ignored); else a walk that skips `SKIP`. At most `DOCS_CAP`. Blocking (git has a
/// time limit): call it off the UI thread.
pub fn project_docs(root: &Path) -> Vec<String> {
    let mut args = vec!["ls-files", "-co", "--exclude-standard", "-z", "--", ":(glob)*"];
    let globs: Vec<String> = DOC_DIRS.iter().map(|d| format!(":(glob){d}/**")).collect();
    args.extend(globs.iter().map(String::as_str));
    let mut out: Vec<String> = match crate::gitinfo::git(root, &args) {
        Some(list) => list.split('\0').filter(|p| !p.is_empty() && is_doc(p)).map(str::to_owned).collect(),
        None => walk_docs(root),
    };
    // The root's first, then by path; a file mid-merge is listed once per side.
    out.sort_by_key(|a| (a.contains('/'), a.to_lowercase()));
    out.dedup();
    out.truncate(DOCS_CAP);
    out
}

/// `project_docs` without git: the root's files, and `DOC_DIRS` four levels down.
fn walk_docs(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut queue: Vec<(String, usize)> = vec![(String::new(), 0)];
    while let Some((rel, depth)) = queue.pop() {
        let Ok(rd) = fs::read_dir(root.join(&rel)) else { continue };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let path = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() {
                let into = if depth == 0 { DOC_DIRS.contains(&name.as_str()) } else { depth < 4 && !SKIP.contains(&name.as_str()) };
                if into {
                    queue.push((path, depth + 1));
                }
            } else if ft.is_file() && is_doc(&path) {
                out.push(path);
                if out.len() >= DOCS_CAP * 2 {
                    return out;
                }
            }
        }
    }
    out
}

/// Copies to a path that must not exist yet (created with `mode`, less the umask), flushed to
/// disk; a failed copy leaves nothing behind.
fn copy_new(src: &Path, dest: &Path, mode: u32) -> io::Result<()> {
    let mut from = fs::File::open(src)?;
    let mut o = fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, mode);
    #[cfg(not(unix))]
    let _ = mode; // Windows: no Unix modes; the file gets its folder's permissions.
    let mut to = o.open(dest)?;
    let done = io::copy(&mut from, &mut to).and_then(|_| to.sync_all());
    if done.is_err() {
        let _ = fs::remove_file(dest);
    }
    done
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    /// The Docs list's project files: markdown and text at the root and under docs/, README and
    /// the like by name; code, ignored files and other folders aren't listed.
    #[test]
    fn project_docs_are_the_roots_and_docs_folders_text() {
        assert!(is_doc("TODO.md") && is_doc("docs/a/b.txt") && is_doc("LICENSE") && is_doc("README.rst"));
        assert!(!is_doc("main.rs") && !is_doc("Cargo.toml") && !is_doc(".md") && !is_doc("Makefile"));
        let d = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../target/test-tmp/docs-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        for f in [
            "TODO.md",
            "README",
            "notes.txt",
            "main.rs",
            "docs/guide.md",
            "docs/deep/more.md",
            "src/inner.md",
            "node_modules/x.md",
            "docs/node_modules/y.md",
        ] {
            fs::create_dir_all(d.join(f).parent().unwrap()).unwrap();
            fs::write(d.join(f), "x").unwrap();
        }
        let walked = {
            let mut w = walk_docs(&d);
            w.sort();
            w
        };
        assert_eq!(walked, ["README", "TODO.md", "docs/deep/more.md", "docs/guide.md", "notes.txt"]);
        // In a git repo: what git lists, minus ignored; a file added outside throbac is there.
        let git = |args: &[&str]| std::process::Command::new("git").arg("-C").arg(&d).args(args).output().is_ok_and(|o| o.status.success());
        if git(&["init", "-q"]) {
            fs::write(d.join(".gitignore"), "notes.txt\n").unwrap();
            assert_eq!(project_docs(&d), ["README", "TODO.md", "docs/deep/more.md", "docs/guide.md", "docs/node_modules/y.md"]);
            fs::write(d.join("PLAN.md"), "pulled").unwrap();
            assert!(project_docs(&d).contains(&"PLAN.md".to_owned()));
        }
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn import_keeps_names_and_never_overwrites() {
        let d = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../target/test-tmp/assets-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        let (home, store, proj) = (d.join("home"), dir(&d.join("data")), d.join("proj"));
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&proj).unwrap();
        fs::write(home.join("shot.png"), b"\x89PNG").unwrap();
        fs::write(home.join("Makefile"), "all:").unwrap();

        let a = import(&home.join("shot.png"), &store).unwrap();
        let b = import(&home.join("shot.png"), &store).unwrap();
        assert_eq!((a.source.clone(), b.source.clone()), (Source::Path(store.join("shot.png")), Source::Path(store.join("shot 2.png"))));
        assert_eq!((a.kind, a.name.as_str()), (AssetKind::Image, "shot.png"));
        assert_eq!(a.extra["original"], home.join("shot.png").to_string_lossy().as_ref());
        #[cfg(unix)]
        {
            let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!((mode(&store), mode(&store.join("shot.png"))), (0o700, 0o600));
        }
        assert_eq!(import(&home.join("Makefile"), &store).unwrap().source, Source::Path(store.join("Makefile")), "no extension");
        assert!(home.join("shot.png").exists(), "the original stays");

        assert!(own(&store.join("shot.png"), &store) && !own(&home.join("shot.png"), &store));
        to_project(&store.join("shot.png"), true, &proj.join("shot.png")).unwrap();
        assert!(!store.join("shot.png").exists() && proj.join("shot.png").exists(), "throbac's copy goes");
        to_project(&home.join("shot.png"), false, &proj.join("logo.png")).unwrap();
        assert!(home.join("shot.png").exists(), "the user's own file stays");
        let e = to_project(&store.join("shot 2.png"), true, &proj.join("shot.png")).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::AlreadyExists);
        assert!(store.join("shot 2.png").exists(), "nothing removed when it fails");
        let _ = fs::remove_dir_all(&d);

        assert!(listed(Path::new("a/Demo.MP4")) && listed(Path::new("notes.pdf")) && listed(Path::new("x.flac")));
        assert!(!listed(Path::new("src/main.rs")) && !listed(Path::new("Makefile")) && !listed(Path::new("app.tsx")));
        // An image file stored as "file" (older entries, files Claude wrote) is still an image.
        use crate::sidebar::Entry;
        let a = |v: serde_json::Value| Asset::from_value(&v).unwrap().kind;
        assert_eq!(a(serde_json::json!({"path": "/p/Shot.PNG", "kind": "file"})), AssetKind::Image);
        assert_eq!(a(serde_json::json!({"path": "/p/notes.pdf", "kind": "file"})), AssetKind::File);
        assert_eq!(a(serde_json::json!({"image": "img-1", "kind": "file"})), AssetKind::Image);
    }
}
