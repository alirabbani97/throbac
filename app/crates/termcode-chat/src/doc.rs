//! Files shown in side panels (DESIGN.md §11): the markdown panel's document and the `file:line`
//! peek. UI-agnostic: loading, dirty tracking and a safe save for the document; a bounded window
//! of lines for the peek (never the whole file); and both laid out on the chat's cell grid.
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::build::{Builder, deco, pad};
use crate::layout::expand_tabs;
use crate::{Block, Style, md, style, syntax};

/// The viewer opens files up to this size whole (it holds the whole file to edit it).
pub const MAX_DOC: u64 = 4 << 20;
/// A bigger file shows only its first this many bytes (cut at a line), read-only.
pub const MAX_SHOWN: u64 = 1 << 20;
/// How much of a file's start is read to tell text from binary.
const SNIFF: usize = 8 << 10;
/// A peek line longer than this many bytes is cut, with "…" (minified files).
pub const MAX_LINE: usize = 2000;
/// Lines shown above and below the peek's target line.
pub const AROUND: usize = 40;

/// What the file looked like when we last read or wrote it, to notice outside changes.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Stamp {
    modified: Option<SystemTime>,
    len: u64,
}

fn stamp(path: &Path) -> Option<Stamp> {
    let m = fs::metadata(path).ok()?;
    Some(Stamp {
        modified: m.modified().ok(),
        len: m.len(),
    })
}

/// A text file open for viewing and editing. `text` is what the editor holds, with `\n` line
/// ends; a file that used `\r\n` gets them back on save.
#[derive(Debug, Clone)]
pub struct Doc {
    pub path: PathBuf,
    pub text: String,
    /// Only the file's start is open (it is bigger than `MAX_DOC`): its whole size. Read-only.
    pub cut: Option<u64>,
    saved: String,
    crlf: bool,
    stamp: Option<Stamp>,
}

#[derive(Debug)]
pub enum SaveError {
    /// The file changed on disk since it was opened or last saved; `save(true)` overwrites it.
    Changed,
    Io(io::Error),
}

impl std::fmt::Display for SaveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SaveError::Changed => f.write_str("the file changed on disk since it was opened"),
            SaveError::Io(e) => e.fmt(f),
        }
    }
}

impl Doc {
    /// Reads `path` as UTF-8 text: whole up to `MAX_DOC`, else its first `MAX_SHOWN` bytes up to
    /// the last whole line (`cut`, read-only). A binary file (a NUL early on, or bytes that
    /// aren't UTF-8) is an error.
    pub fn open(path: &Path) -> io::Result<Doc> {
        let len = fs::metadata(path)?.len();
        let cut = len > MAX_DOC;
        let mut bytes = Vec::new();
        File::open(path)?.take(if cut { MAX_SHOWN } else { MAX_DOC }).read_to_end(&mut bytes)?;
        let binary = || io::Error::new(io::ErrorKind::InvalidData, "a binary file, not text");
        if bytes[..bytes.len().min(SNIFF)].contains(&0) {
            return Err(binary());
        }
        let raw = match String::from_utf8(bytes) {
            Ok(s) => s,
            // The cut can split a character: only its end may be incomplete.
            Err(e) if cut && e.utf8_error().error_len().is_none() => {
                let n = e.utf8_error().valid_up_to();
                let mut b = e.into_bytes();
                b.truncate(n);
                String::from_utf8(b).map_err(|_| binary())?
            }
            Err(_) => return Err(binary()),
        };
        let raw = match raw.rfind('\n') {
            Some(i) if cut => raw[..=i].to_owned(),
            _ => raw,
        };
        let crlf = raw.contains("\r\n");
        let text = if crlf { raw.replace("\r\n", "\n") } else { raw };
        Ok(Doc {
            path: path.to_path_buf(),
            saved: text.clone(),
            text,
            cut: cut.then_some(len),
            crlf,
            stamp: stamp(path),
        })
    }

    /// Edits not saved yet.
    pub fn dirty(&self) -> bool {
        self.text != self.saved
    }

    /// Back to the last saved text.
    pub fn revert(&mut self) {
        self.text = self.saved.clone();
    }

    /// The file on disk is no longer what we read or wrote.
    pub fn changed_on_disk(&self) -> bool {
        stamp(&self.path) != self.stamp
    }

    /// Writes `text` (atomically). Refuses with `Changed` when the file changed on disk, unless
    /// `force`.
    pub fn save(&mut self, force: bool) -> Result<(), SaveError> {
        // Saving only the start would cut the file short.
        if self.cut.is_some() {
            return Err(SaveError::Io(io::Error::other("only the start of this file is open")));
        }
        if !force && self.changed_on_disk() {
            return Err(SaveError::Changed);
        }
        let out = if self.crlf {
            self.text.replace('\n', "\r\n")
        } else {
            self.text.clone()
        };
        atomic_write(&self.path, out.as_bytes()).map_err(SaveError::Io)?;
        self.saved = self.text.clone();
        self.stamp = stamp(&self.path);
        Ok(())
    }
}

/// Writes `bytes` to `path` so a crash never leaves it half-written: a temp file in the same
/// folder, synced, given the old file's permissions, then renamed over it. A symlink is followed,
/// so the link stays a link.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let path = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let dir = path
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let name = path
        .file_name()
        .map_or_else(|| "file".into(), |n| n.to_string_lossy().into_owned());
    let tmp = dir.join(format!(".{name}.throbac-{}.tmp", std::process::id()));
    let write = || -> io::Result<()> {
        let mut o = OpenOptions::new();
        o.write(true).create(true).truncate(true);
        // Owner-only until the old file's permissions are copied over, so a private file is
        // never briefly readable by others.
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
        let _ = fs::remove_file(&tmp); // a leftover would keep its old mode
        let mut f = o.open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        if let Ok(m) = fs::metadata(&path) {
            fs::set_permissions(&tmp, m.permissions())?;
        }
        fs::rename(&tmp, &path)
    };
    write().inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })
}

/// The file's start reads as text: no NUL byte, and UTF-8 (a character cut at the end of what
/// was read is fine). An empty file is text; one that can't be read isn't.
pub fn looks_text(path: &Path) -> bool {
    let mut buf = Vec::new();
    let Ok(f) = File::open(path) else { return false };
    if f.take(SNIFF as u64).read_to_end(&mut buf).is_err() || buf.contains(&0) {
        return false;
    }
    match std::str::from_utf8(&buf) {
        Ok(_) => true,
        Err(e) => e.error_len().is_none(),
    }
}

/// Lines `first..` of a file around a target line.
#[derive(Debug, Clone, PartialEq)]
pub struct Window {
    /// The line number (1-based) of `lines[0]`.
    pub first: usize,
    pub lines: Vec<String>,
    /// The line asked for.
    pub target: usize,
    /// The file's line count, when the window reached its end.
    pub total: Option<usize>,
}

/// Up to `around` lines either side of `line` (1-based), reading only as far as the window's
/// end and keeping at most `MAX_LINE` bytes of any line. A NUL byte means a binary file: an
/// error. Line ends (`\n`, `\r\n`) are dropped.
pub fn window(path: &Path, line: usize, around: usize) -> io::Result<Window> {
    let target = line.max(1);
    let first = target.saturating_sub(around).max(1);
    let last = target + around;
    let mut r = BufReader::new(File::open(path)?);
    let mut w = Window {
        first,
        lines: Vec::new(),
        target,
        total: None,
    };
    let (mut n, mut cur, mut long, mut started) = (1usize, Vec::new(), false, false);
    loop {
        let buf = r.fill_buf()?;
        if buf.is_empty() {
            // The end: a last line without "\n" still counts.
            if started {
                if n >= first {
                    w.lines.push(text(&cur, long));
                }
                w.total = Some(n);
            } else {
                w.total = Some(n - 1);
            }
            break;
        }
        let (chunk, newline) = match buf.iter().position(|&b| b == b'\n') {
            Some(i) => (&buf[..i], true),
            None => (buf, false),
        };
        if chunk.contains(&0) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "binary file"));
        }
        if n >= first {
            let room = MAX_LINE.saturating_sub(cur.len());
            cur.extend_from_slice(&chunk[..chunk.len().min(room)]);
            long |= chunk.len() > room;
        }
        started = true;
        let used = chunk.len() + newline as usize;
        r.consume(used);
        if newline {
            if n >= first {
                w.lines.push(text(&cur, long));
            }
            (cur, long, started) = (Vec::new(), false, false);
            n += 1;
            if n > last {
                // Past the window; the end is only known if nothing follows.
                if r.fill_buf()?.is_empty() {
                    w.total = Some(n - 1);
                }
                break;
            }
        }
    }
    Ok(w)
}

fn text(bytes: &[u8], long: bool) -> String {
    let mut s = String::from_utf8_lossy(bytes).into_owned();
    if s.ends_with('\r') {
        s.pop();
    }
    if long {
        // The cut may split a character; lossy decoding already turned that into U+FFFD.
        s.push('…');
    }
    s
}

/// The markdown panel's view: `text` laid out like Claude's markdown in the chat, from column 0.
pub fn markdown(text: &str, cols: usize) -> Block {
    let mut b = Builder::new(cols);
    md::render_body(&mut b, text, 0);
    b.block
}

/// `markdown` for a file in `base`: a relative path link (`../notes.md`, `a.rs:9`) that exists
/// in that folder points there. Others stay as written and resolve against the tab's folder like
/// a chat link: Claude writes paths from the project root (`src/a.rs:9` in `docs/X.md`).
pub fn markdown_in(text: &str, cols: usize, base: &Path) -> Block {
    let mut b = markdown(text, cols);
    for l in &mut b.links {
        let rel = !(l.target.starts_with('/') || l.target.starts_with('~'));
        if l.kind == crate::LinkKind::Url {
            continue;
        }
        // `a.rs:9` or `a.rs:9:3` (also as a markdown link, `[x](../a.rs:9)`): the file before the
        // numbers, unless a file really has that name.
        let file = if base.join(&l.target).exists() { l.target.as_str() } else { strip_line(&l.target) };
        if rel && base.join(file).exists() {
            // `docs/../src/a.rs` shown as `src/a.rs`, when that is the same file (a symlinked
            // `docs` can make it another).
            let (full, tidy) = (base.join(file), tidy(&base.join(file)));
            let dir = if fs::canonicalize(&tidy).ok().is_some_and(|t| fs::canonicalize(&full).ok() == Some(t)) { tidy } else { full };
            l.target = format!("{}{}", dir.to_string_lossy(), &l.target[file.len()..]);
        }
    }
    b
}

/// `p` without `.` and `a/..` parts (by the text, not the disk).
fn tidy(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir if out.file_name().is_some() => {
                out.pop();
            }
            c => out.push(c),
        }
    }
    out
}

fn strip_line(t: &str) -> &str {
    let mut t = t;
    while let Some((head, n)) = t.rsplit_once(':')
        && !n.is_empty()
        && n.bytes().all(|c| c.is_ascii_digit())
    {
        t = head;
    }
    t
}

/// The viewer's body for a text file that isn't markdown: a dim line-number gutter and the
/// lines as they are (syntax colours where the extension is known), wrapped under the gutter;
/// a line longer than `MAX_LINE` is cut with "…". `cut`: only the file's start is open (its
/// whole size), said on top.
pub fn text_view(text: &str, path: &Path, cols: usize, cut: Option<u64>) -> Block {
    let mut b = Builder::new(cols);
    if let Some(len) = cut {
        let mb = |n: u64| format!("{:.1} MB", n as f64 / (1u64 << 20) as f64);
        b.deco_row(deco(
            &format!("Only the first {} of {} shows here, read-only. Open it in your editor for the rest.", mb(MAX_SHOWN), mb(len)),
            Style::fg(style::DIM),
        ));
    }
    let lang = syntax::lang_of_path(&path.to_string_lossy());
    let total = text.lines().count().max(1);
    let digits = total.to_string().len().max(3);
    let cont = pad(digits + 2);
    let mut st = syntax::State::default();
    for (i, l) in text.lines().enumerate() {
        let gutter = deco(&format!("{:>digits$}  ", i + 1), Style::fg(style::DIM));
        let l = expand_tabs(l).to_string();
        let l = match l.char_indices().nth(MAX_LINE) {
            Some((at, _)) => format!("{}…", &l[..at]),
            None => l,
        };
        let spans = syntax::spans(&l, lang, &mut st, Style::default());
        b.line(&gutter, &cont, &spans, None);
    }
    b.block
}

/// The peek's body: a dim line-number gutter, the code in syntax colours (from the file's
/// extension), the target line on the hover grey with a white number. Long lines wrap under the
/// gutter. The colours start fresh at the window's first line (a block comment opened above it
/// isn't known).
pub fn peek(w: &Window, path: &Path, cols: usize) -> Block {
    let mut b = Builder::new(cols);
    let lang = syntax::lang_of_path(&path.to_string_lossy());
    let last = w.first + w.lines.len().saturating_sub(1);
    let digits = last.max(w.target).to_string().len().max(4);
    let gw = digits + 2;
    let mut st = syntax::State::default();
    if w.lines.is_empty() || w.target > last {
        let note = match w.total {
            Some(t) => format!("line {} is past the end ({t} lines)", w.target),
            None => format!("line {} isn't in this window", w.target),
        };
        b.deco_row(deco(
            &format!("{:>digits$}  {note}", "⋯"),
            Style::fg(style::DIM),
        ));
    }
    for (i, l) in w.lines.iter().enumerate() {
        let n = w.first + i;
        let here = n == w.target;
        let num = Style {
            bold: here,
            ..Style::fg(if here { style::WHITE } else { style::DIM })
        };
        let mut gutter = deco(&format!("{n:>digits$}  "), num);
        let spans = syntax::spans(&expand_tabs(l), lang, &mut st, Style::default());
        let fill = here.then_some(style::HOVER);
        if let Some(bg) = fill {
            for c in &mut gutter {
                c.style.bg = Some(bg);
            }
        }
        let mut cont = pad(gw);
        if let Some(bg) = fill {
            for c in &mut cont {
                c.style.bg = Some(bg);
            }
        }
        b.line(&gutter, &cont, &spans, fill);
    }
    b.block
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A scratch folder under the system temp dir (never the user's files).
    fn scratch(name: &str) -> PathBuf {
        let d =
            std::env::temp_dir().join(format!("throbac-doc-test-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    /// The viewer opens text whole, refuses binary, and shows only the start of a big file,
    /// read-only, up to a whole line.
    #[test]
    fn the_viewer_takes_text_refuses_binary_and_cuts_big_files() {
        let d = scratch("viewer");
        fs::write(d.join("a.txt"), "one\r\ntwo\r\n").unwrap();
        let doc = Doc::open(&d.join("a.txt")).unwrap();
        assert_eq!((doc.text.as_str(), doc.cut), ("one\ntwo\n", None));
        fs::write(d.join("b.bin"), b"PK\x03\x04\0\0rest").unwrap();
        assert_eq!(Doc::open(&d.join("b.bin")).unwrap_err().kind(), io::ErrorKind::InvalidData);
        fs::write(d.join("c.dat"), [0xff, 0xfe, b'a', b'b']).unwrap();
        assert!(Doc::open(&d.join("c.dat")).is_err(), "not UTF-8");
        assert!(looks_text(&d.join("a.txt")) && !looks_text(&d.join("b.bin")) && !looks_text(&d.join("c.dat")));
        // Over MAX_DOC: the first MAX_SHOWN bytes, to the last whole line; never saved.
        let line = "é".repeat(30) + "\n";
        let big: String = line.repeat((MAX_DOC as usize) / line.len() + 10);
        fs::write(d.join("big.log"), &big).unwrap();
        let mut doc = Doc::open(&d.join("big.log")).unwrap();
        assert_eq!(doc.cut, Some(big.len() as u64));
        assert!(doc.text.len() as u64 <= MAX_SHOWN && doc.text.ends_with('\n') && big.starts_with(&doc.text));
        assert!(doc.save(true).is_err());
        let b = text_view(&doc.text, &d.join("big.log"), 80, doc.cut);
        assert!(row_text(&b, 0).contains("Only the first 1.0 MB"), "{:?}", row_text(&b, 0));
        let _ = fs::remove_dir_all(&d);
    }

    /// Plain text: numbered lines, as they are, wrapped under the gutter.
    #[test]
    fn text_shows_numbered_lines() {
        let b = text_view("fn main() {}\n\nlast line here", Path::new("x.rs"), 12, None);
        let rows: Vec<String> = (0..b.rows.len()).map(|r| row_text(&b, r)).collect();
        assert!(rows[0].starts_with("  1  fn"), "{rows:?}");
        assert!(rows.iter().any(|r| r.starts_with("  3  last")), "{rows:?}");
    }

    fn row_text(b: &Block, r: usize) -> String {
        b.rows[r].cells.iter().map(|c| c.ch).filter(|&c| c != '\0').collect()
    }

    fn numbered(n: usize) -> String {
        (1..=n).map(|i| format!("line {i}\n")).collect()
    }

    #[test]
    fn window_reads_only_around_the_line() {
        let d = scratch("window");
        let f = d.join("a.rs");
        fs::write(&f, numbered(1000)).unwrap();
        let w = window(&f, 500, 3).unwrap();
        assert_eq!((w.first, w.target, w.total), (497, 500, None));
        assert_eq!(
            w.lines,
            [
                "line 497", "line 498", "line 499", "line 500", "line 501", "line 502", "line 503"
            ]
        );
        // Near the start and the end.
        let w = window(&f, 2, 3).unwrap();
        assert_eq!((w.first, w.lines.len()), (1, 5));
        let w = window(&f, 999, 3).unwrap();
        assert_eq!((w.first, w.lines.len(), w.total), (996, 5, Some(1000)));
        // Exactly at the end: the end is noticed.
        let w = window(&f, 997, 3).unwrap();
        assert_eq!((w.lines.len(), w.total), (7, Some(1000)));
        // Past the end.
        let w = window(&f, 2000, 3).unwrap();
        assert_eq!((w.lines.len(), w.total), (0, Some(1000)));
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn window_edges() {
        let d = scratch("edges");
        let f = d.join("x.txt");
        // No final newline, CRLF, an over-long line, an empty file, a binary file.
        fs::write(&f, "a\r\nb\r\nc").unwrap();
        let w = window(&f, 3, 5).unwrap();
        assert_eq!(
            (w.lines.clone(), w.total),
            (vec!["a".to_owned(), "b".into(), "c".into()], Some(3))
        );
        fs::write(&f, format!("short\n{}\nend\n", "x".repeat(MAX_LINE * 3))).unwrap();
        let w = window(&f, 2, 1).unwrap();
        assert_eq!(w.lines[1].chars().count(), MAX_LINE + 1);
        assert!(w.lines[1].ends_with('…'));
        assert_eq!(w.lines[2], "end");
        fs::write(&f, "").unwrap();
        assert_eq!(window(&f, 1, 5).unwrap().total, Some(0));
        fs::write(&f, b"ok\n\0\x01\x02\n").unwrap();
        assert_eq!(
            window(&f, 1, 5).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert!(window(&d.join("missing"), 1, 5).is_err());
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn doc_dirty_save_and_outside_changes() {
        let d = scratch("doc");
        let f = d.join("README.md");
        fs::write(&f, "# Title\r\n\r\nBody\r\n").unwrap();
        let mut doc = Doc::open(&f).unwrap();
        assert_eq!(doc.text, "# Title\n\nBody\n");
        assert!(!doc.dirty());
        doc.text.push_str("More\n");
        assert!(doc.dirty());
        doc.save(false).unwrap();
        assert!(!doc.dirty());
        // CRLF kept; no temp file left behind.
        assert_eq!(
            fs::read_to_string(&f).unwrap(),
            "# Title\r\n\r\nBody\r\nMore\r\n"
        );
        assert_eq!(fs::read_dir(&d).unwrap().count(), 1);
        // Someone else writes the file: a plain save refuses, a forced one overwrites.
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(&f, "theirs, longer than before\n").unwrap();
        doc.text = "mine\n".into();
        assert!(matches!(doc.save(false), Err(SaveError::Changed)));
        assert_eq!(
            fs::read_to_string(&f).unwrap(),
            "theirs, longer than before\n"
        );
        doc.save(true).unwrap();
        assert_eq!(fs::read_to_string(&f).unwrap(), "mine\r\n");
        doc.text = "edited\n".into();
        doc.revert();
        assert!(!doc.dirty());
        fs::remove_dir_all(&d).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn save_keeps_permissions_and_symlinks() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let d = scratch("perm");
        let f = d.join("notes.md");
        fs::write(&f, "a\n").unwrap();
        fs::set_permissions(&f, fs::Permissions::from_mode(0o640)).unwrap();
        let link = d.join("link.md");
        symlink(&f, &link).unwrap();
        let mut doc = Doc::open(&link).unwrap();
        doc.text = "b\n".into();
        doc.save(false).unwrap();
        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(fs::read_to_string(&f).unwrap(), "b\n");
        assert_eq!(
            fs::metadata(&f).unwrap().permissions().mode() & 0o777,
            0o640
        );
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn cuts_big_and_refuses_binary_docs() {
        let d = scratch("big");
        let f = d.join("big.md");
        fs::write(&f, vec![b'a'; MAX_DOC as usize + 1]).unwrap();
        assert_eq!(Doc::open(&f).unwrap().cut, Some(MAX_DOC + 1));
        fs::write(&f, [0xff, 0xfe, 0x00]).unwrap();
        assert_eq!(
            Doc::open(&f).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn layouts() {
        let b = markdown("# Head\n\nSome `code` here.\n\n- one\n- two\n", 40);
        let rows: Vec<String> = b
            .rows
            .iter()
            .map(|r| {
                r.cells
                    .iter()
                    .map(|c| c.ch)
                    .collect::<String>()
                    .trim_end()
                    .to_owned()
            })
            .collect();
        assert!(rows.contains(&"Head".to_owned()), "{rows:?}");
        assert!(rows.iter().any(|r| r.contains("- one")), "{rows:?}");
        // Relative links point into the file's folder only when the file is there.
        let d = scratch("md-in");
        std::fs::write(d.join("a.rs"), "").unwrap();
        let name = d.file_name().unwrap().to_string_lossy().into_owned();
        let b = markdown_in(&format!("See a.rs:9:3, src/codec.rs:9, /etc/hosts and https://x.dev/a, [the decoder](../{name}/a.rs:12)"), 60, &d);
        let t: Vec<&str> = b.links.iter().map(|l| l.target.as_str()).collect();
        let near = format!("{}:9:3", d.join("a.rs").display());
        assert!(t.contains(&near.as_str()) && t.contains(&"src/codec.rs:9") && t.contains(&"/etc/hosts") && t.contains(&"https://x.dev/a"), "{t:?}");
        let up = format!("{}:12", d.join("a.rs").display());
        assert!(t.contains(&up.as_str()), "a markdown link with a line, from the file's folder: {t:?}");
        std::fs::remove_dir_all(&d).unwrap();
        let w = Window {
            first: 9,
            lines: vec!["let a = 1;".into(), "fn main() {}".into()],
            target: 10,
            total: None,
        };
        let b = peek(&w, Path::new("x.rs"), 60);
        let row = |i: usize| b.rows[i].cells.iter().map(|c| c.ch).collect::<String>();
        assert!(row(0).starts_with("   9  let a = 1;"));
        assert!(row(1).starts_with("  10  fn main()"));
        // The target row: grey background to the edge, a white bold number, dead gutter cells.
        assert!(
            b.rows[1]
                .cells
                .iter()
                .all(|c| c.style.bg == Some(style::HOVER))
        );
        assert_eq!(b.rows[1].cells.len(), 60);
        assert!(b.rows[1].cells[3].style.bold && b.rows[1].cells[3].dead);
        assert_eq!(b.rows[1].cells[6].style.fg, style::SYN_KEYWORD);
        // Past the end: a note row.
        let w = Window {
            first: 1,
            lines: vec![],
            target: 50,
            total: Some(3),
        };
        let b = peek(&w, Path::new("x.rs"), 60);
        assert!(
            b.rows[0]
                .cells
                .iter()
                .map(|c| c.ch)
                .collect::<String>()
                .contains("line 50 is past the end (3 lines)")
        );
    }
}
