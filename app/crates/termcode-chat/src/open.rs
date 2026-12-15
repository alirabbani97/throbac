//! What clicking a link in the chat does (DESIGN §8 "Clickable paths"), safety first: a URL opens
//! only if it is http(s); a folder opens in the file manager; a file is only *revealed* in the
//! file manager, never executed or opened with its default app; text files (`.md` rendered, the
//! rest as they are) go to the viewer and `file:line` to a peek. Paths resolve against the tab's
//! folder and must exist.
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use crate::{Link, LinkKind};

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// An http(s) URL for the browser.
    Url(String),
    /// Open this folder in the file manager.
    Folder(PathBuf),
    /// Show this file selected in its folder.
    Reveal(PathBuf),
    /// Show in throbac's viewer: markdown rendered, any other text as it is (`viewable`).
    View(PathBuf),
    /// Show around this line (1-based).
    Peek(PathBuf, u32),
    /// Open this file at this line (1-based) in the user's editor: `editor_launch`.
    Editor(PathBuf, u32),
    /// Nothing to do, and why (for a toast).
    Refused(String),
}

/// The action for a link found in the chat.
pub fn action(link: &Link, cwd: &Path) -> Action {
    match link.kind {
        LinkKind::Url => url(&link.target),
        LinkKind::Path | LinkKind::FileLine => path_action(&link.target, cwd),
    }
}

fn url(u: &str) -> Action {
    let ok = (u.starts_with("https://") || u.starts_with("http://"))
        && u.len() > "http://".len()
        && !u.chars().any(|c| c.is_whitespace() || c.is_control());
    if ok {
        Action::Url(u.to_owned())
    } else {
        Action::Refused(format!("Only http and https links open: {u}"))
    }
}

/// `path`, `path:line` or `path:line:col`, with `~` and relative paths resolved.
pub fn path_action(target: &str, cwd: &Path) -> Action {
    let resolve = |p: &str| -> PathBuf {
        let p = match p
            .strip_prefix("~/")
            .or(if p == "~" { Some("") } else { None })
        {
            Some(rest) => termcode_core::platform::home().map_or(PathBuf::from(p), |h| h.join(rest)),
            None => PathBuf::from(p),
        };
        cwd.join(p) // an absolute p replaces cwd
    };
    // A name that really contains ":12" wins over the line reading.
    let whole = resolve(target);
    let (path, line) = if whole.exists() {
        (whole, None)
    } else {
        let (p, l) = split_line(target);
        (resolve(p), l)
    };
    let Ok(meta) = std::fs::metadata(&path) else {
        return Action::Refused(format!("Not found: {}", path.display()));
    };
    if meta.is_dir() {
        return Action::Folder(path);
    }
    match line {
        Some(n) => Action::Peek(path, n),
        None if viewable(&path) => Action::View(path),
        None => Action::Reveal(path),
    }
}

/// Markdown: the viewer renders it (and notes are written in it).
const MARKDOWN: &[&str] = &["md", "markdown", "mdx"];

/// Text the viewer shows as it is, by extension (lower case).
const TEXT: &[&str] = &[
    "txt", "text", "log", "json", "jsonl", "ndjson", "json5", "toml", "yaml", "yml", "ini", "cfg", "conf",
    "config", "properties", "env", "example", "sample", "csv", "tsv", "xml", "xsd", "html", "htm", "xhtml", "css",
    "scss", "sass", "less", "js", "mjs", "cjs", "ts", "mts", "cts", "jsx", "tsx", "vue", "svelte", "rs", "py", "pyi",
    "sh", "bash", "zsh", "fish", "ps1", "psm1", "bat", "cmd", "go", "java", "kt", "kts", "scala", "groovy", "gradle",
    "c", "h", "cpp", "cc", "cxx", "hpp", "hh", "hxx", "m", "mm", "cs", "fs", "swift", "dart", "rb", "php", "pl", "pm",
    "lua", "r", "jl", "zig", "nim", "ex", "exs", "erl", "hrl", "hs", "ml", "mli", "clj", "cljs", "el", "vim", "sql",
    "graphql", "gql", "proto", "tf", "hcl", "nix", "cmake", "mk", "make", "dockerfile", "lock", "diff", "patch",
    "rst", "adoc", "asciidoc", "org", "tex", "bib", "srt", "vtt", "gitignore", "gitattributes", "editorconfig",
];

/// Text the viewer shows, by file name (lower case), whatever their extension says.
const TEXT_NAMES: &[&str] = &[
    "readme", "license", "licence", "copying", "authors", "contributors", "changelog", "changes", "notice", "todo",
    "makefile", "gnumakefile", "dockerfile", "containerfile", "gemfile", "rakefile", "procfile", "vagrantfile",
    "justfile", "brewfile", "jenkinsfile", "codeowners", ".gitignore", ".gitattributes", ".gitmodules",
    ".editorconfig", ".dockerignore", ".npmrc", ".nvmrc", ".prettierrc", ".eslintrc", ".env.example",
];

fn lower_ext(p: &Path) -> String {
    p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default()
}

/// Rendered as markdown in the viewer.
pub fn is_markdown(p: &Path) -> bool {
    MARKDOWN.contains(&lower_ext(p).as_str())
}

/// The viewer shows it: markdown, a known kind of text (by extension or name), or a file with no
/// extension whose start reads as text (`doc::looks_text`). Binary files are refused when opened.
pub fn viewable(p: &Path) -> bool {
    let name = p.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    let ext = lower_ext(p);
    is_markdown(p)
        || TEXT.contains(&ext.as_str())
        || TEXT_NAMES.contains(&name.as_str())
        || (ext.is_empty() && crate::doc::looks_text(p))
}

/// "a.rs:12:3" → ("a.rs", Some(12)); no trailing number → (target, None).
fn split_line(target: &str) -> (&str, Option<u32>) {
    match strip_num(target) {
        Some((p, n)) => match strip_num(p) {
            Some((p, line)) => (p, line.parse().ok()),
            None => (p, n.parse().ok()),
        },
        None => (target, None),
    }
}

/// "x:12" → ("x", "12").
fn strip_num(s: &str) -> Option<(&str, &str)> {
    s.rsplit_once(':')
        .filter(|(p, n)| !p.is_empty() && !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
}

/// `file://` URI for a path: every byte outside A–Z a–z 0–9 - . _ ~ / percent-encoded (so the
/// URI is also safe inside gdbus's `['…']` and dbus-send's comma lists).
pub fn file_uri(p: &Path) -> String {
    let mut out = String::from("file://");
    for b in p.to_string_lossy().bytes() {
        if b.is_ascii_alphanumeric() || b"-._~/".contains(&b) {
            out.push(b as char);
        } else {
            out += &format!("%{b:02X}");
        }
    }
    out
}

/// The commands to try, in order, until one succeeds; empty for actions throbac shows itself.
/// Windows: the URL handler for links (no cmd.exe, so a `&` in a URL is only a character) and
/// Explorer for folders and files. Explorer exits 1 even when it worked, so each action there
/// has one command and nothing after it. Its arguments are its command line as written (see
/// `run`): paths in quotes, since it splits at commas.
#[cfg(windows)]
pub fn commands(a: &Action) -> Vec<Vec<String>> {
    // Windows paths can't hold `"`, so quoting is just wrapping.
    let quoted = |p: &Path| format!("\"{}\"", p.display());
    match a {
        Action::Url(u) => vec![vec!["rundll32.exe".into(), "url.dll,FileProtocolHandler".into(), u.clone()]],
        Action::Folder(d) => vec![vec!["explorer.exe".into(), quoted(d)]],
        Action::Reveal(f) => vec![vec!["explorer.exe".into(), format!("/select,{}", quoted(f))]],
        Action::View(_) | Action::Peek(..) | Action::Editor(..) | Action::Refused(_) => Vec::new(),
    }
}

/// The commands to try, in order, until one succeeds; empty for actions throbac shows itself.
#[cfg(not(windows))]
pub fn commands(a: &Action) -> Vec<Vec<String>> {
    let v = |args: &[&str]| args.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let fm = |method: &str, uri: &str| {
        vec![
            v(&[
                "gdbus",
                "call",
                "--session",
                "--dest",
                "org.freedesktop.FileManager1",
                "--object-path",
                "/org/freedesktop/FileManager1",
                "--method",
                &format!("org.freedesktop.FileManager1.{method}"),
                &format!("['{uri}']"),
                "",
            ]),
            v(&[
                "dbus-send",
                "--session",
                "--print-reply",
                "--dest=org.freedesktop.FileManager1",
                "/org/freedesktop/FileManager1",
                &format!("org.freedesktop.FileManager1.{method}"),
                &format!("array:string:{uri}"),
                "string:",
            ]),
        ]
    };
    match a {
        Action::Url(u) => vec![v(&["xdg-open", u])],
        Action::Folder(p) => {
            let mut c = fm("ShowFolders", &file_uri(p));
            // xdg-open on a folder opens the file manager (inode/directory); never a file.
            c.push(vec!["xdg-open".into(), file_uri(p)]);
            c
        }
        Action::Reveal(p) => {
            let mut c = fm("ShowItems", &file_uri(p));
            if let Some(parent) = p.parent() {
                c.extend(
                    commands(&Action::Folder(parent.to_path_buf()))
                        .into_iter()
                        .skip(2),
                );
            }
            c
        }
        Action::View(_) | Action::Peek(..) | Action::Editor(..) | Action::Refused(_) => {
            Vec::new()
        }
    }
}

/// The editors "Open in editor" knows (`editor` in config.toml), in the order tried when none
/// is set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Editor {
    Code,
    Zed,
    Nvim,
}

impl Editor {
    pub const ALL: [Editor; 3] = [Editor::Code, Editor::Zed, Editor::Nvim];

    /// The name in config.toml, and the program on PATH.
    pub fn key(self) -> &'static str {
        match self {
            Editor::Code => "code",
            Editor::Zed => "zed",
            Editor::Nvim => "nvim",
        }
    }

    pub fn from_key(s: &str) -> Option<Editor> {
        Editor::ALL.into_iter().find(|e| e.key() == s)
    }

    pub fn title(self) -> &'static str {
        match self {
            Editor::Code => "VS Code",
            Editor::Zed => "Zed",
            Editor::Nvim => "Neovim",
        }
    }

    /// Runs inside a terminal (a new shell tab), not as its own window.
    pub fn terminal(self) -> bool {
        self == Editor::Nvim
    }
}

/// How to start the editor: argv only, never a shell string.
#[derive(Debug, Clone, PartialEq)]
pub struct Launch {
    pub editor: Editor,
    pub program: PathBuf,
    pub args: Vec<String>,
    /// The file's folder.
    pub cwd: PathBuf,
}

/// `program` in the folders of a PATH value, if it is an executable file there. On Windows
/// `program.exe`, else `program.cmd` in each folder (VS Code's `code` is a `.cmd`; the bare
/// `code` beside it is a sh script Windows can't start).
pub fn find_in(path_var: &std::ffi::OsStr, program: &str) -> Option<PathBuf> {
    let names: Vec<String> = if cfg!(windows) {
        vec![format!("{program}.exe"), format!("{program}.cmd")]
    } else {
        vec![program.to_owned()]
    };
    std::env::split_paths(path_var)
        .flat_map(|d| names.iter().map(move |n| d.join(n)))
        .find(|p| {
            let Ok(m) = std::fs::metadata(p) else {
                return false;
            };
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                m.is_file() && m.permissions().mode() & 0o111 != 0
            }
            #[cfg(not(unix))]
            {
                m.is_file()
            }
        })
}

/// The editor to open `file` at `line` with: the setting, else the first of code, zed, nvim on
/// PATH. `Err` is the toast text; there is no fallback to xdg-open.
pub fn editor_launch(setting: Option<Editor>, file: &Path, line: u32) -> Result<Launch, String> {
    editor_launch_in(
        &std::env::var_os("PATH").unwrap_or_default(),
        setting,
        file,
        line,
    )
}

fn editor_launch_in(
    path_var: &std::ffi::OsStr,
    setting: Option<Editor>,
    file: &Path,
    line: u32,
) -> Result<Launch, String> {
    let found = |e: Editor| find_in(path_var, e.key()).map(|p| (e, p));
    let (editor, program) = match setting {
        Some(e) => found(e)
            .ok_or_else(|| format!("{} not found. Choose another editor in Settings.", e.title()))?,
        None => Editor::ALL.into_iter().find_map(found).ok_or_else(|| {
            "No editor found (code, zed or nvim). Choose one in Settings.".to_owned()
        })?,
    };
    let f = file.to_string_lossy();
    let line = line.max(1);
    let args = match editor {
        Editor::Code => vec!["-g".into(), format!("{f}:{line}")],
        Editor::Zed => vec![format!("{f}:{line}")],
        Editor::Nvim => vec![format!("+{line}"), f.into_owned()],
    };
    let cwd = file
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .map_or_else(|| PathBuf::from("/"), Path::to_path_buf);
    Ok(Launch {
        editor,
        program,
        args,
        cwd,
    })
}

/// Starts a windowed editor (not `terminal()` ones: those go to a new shell tab), detached.
pub fn spawn(l: &Launch) -> io::Result<()> {
    let mut child = termcode_core::platform::command(&l.program)
        .args(&l.args)
        .current_dir(&l.cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    // Reaped on a thread so it never lingers as a zombie.
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// How long one command may take before the next is tried.
const STEP: Duration = Duration::from_secs(3);

/// Runs `commands(a)` on a thread, stopping at the first that exits 0. Returns at once.
pub fn run(a: &Action) -> io::Result<()> {
    let cmds = commands(a);
    if cmds.is_empty() {
        return Ok(());
    }
    std::thread::spawn(move || {
        for argv in cmds {
            let mut cmd = termcode_core::platform::command(&argv[0]);
            #[cfg(windows)]
            if argv[0] == "explorer.exe" {
                use std::os::windows::process::CommandExt;
                for a in &argv[1..] {
                    cmd.raw_arg(a);
                }
            } else {
                cmd.args(&argv[1..]);
            }
            #[cfg(not(windows))]
            cmd.args(&argv[1..]);
            let Ok(mut child) = cmd
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
            else {
                continue;
            };
            let end = Instant::now() + STEP;
            let ok = loop {
                match child.try_wait() {
                    Ok(Some(s)) => break s.success(),
                    Ok(None) if Instant::now() < end => {
                        std::thread::sleep(Duration::from_millis(20))
                    }
                    // Still running (xdg-open handing over): treat as done, reap later.
                    Ok(None) => {
                        std::thread::spawn(move || child.wait());
                        break true;
                    }
                    Err(_) => break false,
                }
            };
            if ok {
                return;
            }
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(kind: LinkKind, t: &str) -> Link {
        Link {
            kind,
            target: t.into(),
        }
    }

    #[test]
    fn urls_only_http() {
        let cwd = Path::new("/");
        assert_eq!(
            action(&link(LinkKind::Url, "https://example.com/a?b=1"), cwd),
            Action::Url("https://example.com/a?b=1".into())
        );
        for bad in [
            "javascript:alert(1)",
            "file:///etc/passwd",
            "ftp://x",
            "https://a b",
            "http://",
        ] {
            assert!(
                matches!(action(&link(LinkKind::Url, bad), cwd), Action::Refused(_)),
                "{bad}"
            );
        }
        #[cfg(not(windows))]
        assert_eq!(
            commands(&Action::Url("https://example.com".into())),
            [["xdg-open", "https://example.com"]]
        );
        #[cfg(windows)]
        assert_eq!(
            commands(&Action::Url("https://example.com/?a=1&b=2".into())),
            [["rundll32.exe", "url.dll,FileProtocolHandler", "https://example.com/?a=1&b=2"]]
        );
    }

    /// The viewer takes markdown and common text, by extension or name; other files are
    /// revealed. A file with no extension is read: text opens, binary doesn't.
    #[test]
    fn text_files_open_in_the_viewer() {
        for f in ["a.md", "A.MARKDOWN", "notes.txt", "run.log", "x.jsonl", "Cargo.toml", "c.yml", "s.tsx", "m.rs", "q.sql", "web/.env.example", "Makefile", "Dockerfile", "README", "LICENSE", ".gitignore"] {
            assert!(viewable(Path::new(f)), "{f}");
        }
        for f in ["a.png", "b.pdf", "c.zip", "d.exe", "e.so"] {
            assert!(!viewable(Path::new(f)), "{f}");
        }
        assert!(is_markdown(Path::new("x/Y.Md")) && !is_markdown(Path::new("y.txt")));
        let d = std::env::temp_dir().join(format!("throbac-open-test-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("NOTES"), "plain words\n").unwrap();
        std::fs::write(d.join("blob"), b"\x7fELF\0\0\x01").unwrap();
        assert!(viewable(&d.join("NOTES")));
        assert!(!viewable(&d.join("blob")));
        assert_eq!(path_action("NOTES", &d), Action::View(d.join("NOTES")));
        assert_eq!(path_action("blob", &d), Action::Reveal(d.join("blob")));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn paths_resolve_and_must_exist() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let p = |t: &str| path_action(t, root);
        assert_eq!(p("src"), Action::Folder(root.join("src")));
        assert_eq!(p("Cargo.toml"), Action::View(root.join("Cargo.toml")));
        assert_eq!(
            p("src/lib.rs:12"),
            Action::Peek(root.join("src/lib.rs"), 12)
        );
        assert_eq!(
            p("src/lib.rs:12:5"),
            Action::Peek(root.join("src/lib.rs"), 12)
        );
        let md = root.join("../../../prototype/DESIGN.md");
        if md.exists() {
            assert_eq!(p("../../../prototype/DESIGN.md"), Action::View(md));
        }
        assert!(matches!(p("src/nope.rs"), Action::Refused(_)));
        assert!(matches!(p("src/nope.rs:3"), Action::Refused(_)));
        // Absolute paths ignore cwd; ~ is HOME.
        #[cfg(unix)]
        assert_eq!(path_action("/", root), Action::Folder("/".into()));
        if let Some(h) = termcode_core::platform::home() {
            assert_eq!(path_action("~", root), Action::Folder(h));
        }
        assert_eq!(split_line("a:b:3"), ("a:b", Some(3)));
        assert_eq!(split_line("C:x"), ("C:x", None));
    }

    #[cfg(not(windows))]
    #[test]
    fn files_are_revealed_never_opened() {
        let f = PathBuf::from("/home/u/my dir/it's,odd.sh");
        let uri = file_uri(&f);
        assert_eq!(uri, "file:///home/u/my%20dir/it%27s%2Codd.sh");
        let c = commands(&Action::Reveal(f));
        assert_eq!(c.len(), 3);
        assert_eq!(c[0][0], "gdbus");
        assert_eq!(c[0][8], "org.freedesktop.FileManager1.ShowItems");
        assert_eq!(c[0][9], format!("['{uri}']"));
        assert_eq!(c[1][0], "dbus-send");
        assert_eq!(c[1][6], format!("array:string:{uri}"));
        // The fallback opens the parent folder (the same D-Bus service is down), never the file.
        assert_eq!(c[2], ["xdg-open", "file:///home/u/my%20dir"]);
        assert!(!c.iter().any(|a| a[0] == "xdg-open" && a[1] == uri));
        assert!(commands(&Action::Peek("/x".into(), 1)).is_empty());
        assert!(commands(&Action::View("/x.md".into())).is_empty());
        assert!(commands(&Action::Editor("/x.rs".into(), 3)).is_empty());
    }

    /// Windows: Explorer shows the folder, or the file selected in its folder; it never opens it.
    #[cfg(windows)]
    #[test]
    fn explorer_reveals_never_opens() {
        let f = PathBuf::from(r"C:\Users\u\my dir\it's,odd.sh");
        assert_eq!(commands(&Action::Reveal(f)), [["explorer.exe", r#"/select,"C:\Users\u\my dir\it's,odd.sh""#]]);
        assert_eq!(commands(&Action::Folder(r"C:\a,b".into())), [["explorer.exe", r#""C:\a,b""#]]);
        assert!(commands(&Action::Peek(r"C:\x".into(), 1)).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn editor_choice_and_argv() {
        use std::os::unix::fs::PermissionsExt;
        let bin = std::env::temp_dir().join(format!("throbac-editor-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&bin);
        std::fs::create_dir_all(&bin).unwrap();
        let tool = |name: &str, exec: bool| {
            let p = bin.join(name);
            std::fs::write(&p, "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(
                &p,
                std::fs::Permissions::from_mode(if exec { 0o755 } else { 0o644 }),
            )
            .unwrap();
        };
        tool("zed", true);
        tool("code", false); // not executable: doesn't count
        tool("nvim", true);
        let path = std::env::join_paths([Path::new("/nonexistent-dir"), &bin]).unwrap();
        // A name with spaces and quotes stays one argument.
        let file = Path::new("/w/my dir/it's \"odd\".rs");
        // Unset: the first found in order (code isn't executable, so zed).
        let l = editor_launch_in(&path, None, file, 12).unwrap();
        assert_eq!(
            (l.editor, l.program.clone()),
            (Editor::Zed, bin.join("zed"))
        );
        assert_eq!(l.args, ["/w/my dir/it's \"odd\".rs:12"]);
        assert_eq!(l.cwd, Path::new("/w/my dir"));
        // An explicit setting wins; Neovim's line comes first and the file is one argument.
        let l = editor_launch_in(&path, Some(Editor::Nvim), file, 0).unwrap();
        assert_eq!(l.args, ["+1", "/w/my dir/it's \"odd\".rs"]);
        assert!(l.editor.terminal());
        // The chosen one missing: a toast, no fallback.
        assert_eq!(
            editor_launch_in(&path, Some(Editor::Code), file, 1).unwrap_err(),
            "VS Code not found. Choose another editor in Settings."
        );
        assert!(
            editor_launch_in(std::ffi::OsStr::new(""), None, file, 1)
                .unwrap_err()
                .starts_with("No editor found")
        );
        tool("code", true);
        let l = editor_launch_in(&path, None, file, 5).unwrap();
        assert_eq!(l.args, ["-g", "/w/my dir/it's \"odd\".rs:5"]);
        assert_eq!(Editor::from_key("zed"), Some(Editor::Zed));
        std::fs::remove_dir_all(&bin).unwrap();
    }
}
