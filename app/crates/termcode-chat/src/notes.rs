//! Notes' text files: `notes/<id>.md` in the data folder (folder 0700, files 0600), the title
//! taken from the first line, and the check made before a note is saved into a project.
//! The index (who wrote it, where, when) is `sidebar::Note`, in notes.json.
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// Titles are cut to this many chars.
const TITLE_MAX: usize = 80;

/// The notes folder in throbac's data folder (where workspaces.json is).
pub fn dir(data: &Path) -> PathBuf {
    data.join("notes")
}

/// Makes a new empty note file (and the folder) owner-only; its id.
pub fn create(dir: &Path) -> io::Result<String> {
    let mut b = fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b.create(dir)?;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    for n in 0..100u32 {
        let id = format!("n{nanos:x}{n:02}");
        let mut o = fs::OpenOptions::new();
        o.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
        match o.open(dir.join(format!("{id}.md"))) {
            Ok(_) => return Ok(id),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::other("no free note name"))
}

/// An id is safe as a file name: made by `create`, or at least nothing that could leave the
/// folder (notes.json can be edited by hand).
pub fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// The first non-empty line without leading `#` marks, on one line, cut to TITLE_MAX chars;
/// empty for an empty note.
pub fn title(text: &str) -> String {
    let line = text
        .lines()
        .map(|l| l.trim().trim_start_matches('#').trim())
        .find(|l| !l.is_empty())
        .unwrap_or("");
    if line.chars().count() <= TITLE_MAX {
        line.to_owned()
    } else {
        line.chars().take(TITLE_MAX - 1).collect::<String>() + "…"
    }
}

/// What in `text` looks like a key or token, said for a warning ("an AWS access key"); `None`
/// when nothing does.
pub fn secret(text: &str) -> Option<&'static str> {
    if text.contains("-----BEGIN ") && text.contains("KEY-----") {
        return Some("a private key");
    }
    let tokens = text.split(|c: char| !(c.is_ascii_alphanumeric() || "+/_-".contains(c)));
    for t in tokens {
        let body = |prefix: &str| t.strip_prefix(prefix).map_or(0, str::len);
        if body("sk-") >= 16 {
            return Some("an API key (sk-…)");
        }
        if body("ghp_") >= 20 || body("gho_") >= 20 || body("github_pat_") >= 20 {
            return Some("a GitHub token");
        }
        if t.len() == 20 && t.starts_with("AKIA") && t.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit()) {
            return Some("an AWS access key");
        }
        // Long and mixed: upper, lower and digits (a lowercase hex hash is not flagged).
        let has = |f: fn(&char) -> bool| t.chars().any(|c| f(&c));
        if t.len() >= 32 && has(char::is_ascii_uppercase) && has(char::is_ascii_lowercase) && has(char::is_ascii_digit) {
            return Some("a long random-looking string");
        }
    }
    None
}

/// "Save to project…": writes `text` to `dest` (never over an existing file), then removes
/// `own`, throbac's copy (None: the note was already a project file, which stays). The note
/// is `dest` from then on.
pub fn to_project(text: &str, own: Option<&Path>, dest: &Path) -> io::Result<()> {
    let mut f = fs::OpenOptions::new().write(true).create_new(true).open(dest)?;
    f.write_all(text.as_bytes())?;
    f.sync_all()?;
    match own.map(fs::remove_file) {
        Some(Err(e)) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn create_title_and_save_to_project() {
        let data = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../target/test-tmp/notes-{}", std::process::id()));
        let _ = fs::remove_dir_all(&data);
        let d = dir(&data);
        let (a, b) = (create(&d).unwrap(), create(&d).unwrap());
        assert!(a != b && valid_id(&a));
        #[cfg(unix)]
        {
            let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!((mode(&d), mode(&d.join(format!("{a}.md")))), (0o700, 0o600));
        }
        assert!(!valid_id("../x") && !valid_id("") && !valid_id("a/b"));

        let from = d.join(format!("{a}.md"));
        let proj = data.join("proj");
        fs::create_dir_all(&proj).unwrap();
        to_project("# Plan\n", Some(&from), &proj.join("plan.md")).unwrap();
        assert!(!from.exists());
        assert_eq!(fs::read_to_string(proj.join("plan.md")).unwrap(), "# Plan\n");
        to_project("# Plan\n", None, &proj.join("plan-2.md")).unwrap();
        assert!(proj.join("plan.md").exists(), "a project note saved again keeps its file");
        let e = to_project("x", Some(&d.join(format!("{b}.md"))), &proj.join("plan.md")).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::AlreadyExists, "never over an existing file");
        assert!(d.join(format!("{b}.md")).exists(), "and the note stays");
        let _ = fs::remove_dir_all(&data);

        assert_eq!(title("\n\n  ## Relay timeouts  \nbody"), "Relay timeouts");
        assert_eq!(title(" \n"), "");
        assert_eq!(title(&"x".repeat(100)).chars().count(), TITLE_MAX);
    }

    #[test]
    fn secrets_are_spotted() {
        assert_eq!(secret("key = sk-proj-abcdefghijklmnop1234"), Some("an API key (sk-…)"));
        assert_eq!(secret("export GH=ghp_abcdefghijklmnopqrstuvwx"), Some("a GitHub token"));
        assert_eq!(secret("AKIAIOSFODNN7EXAMPLE"), Some("an AWS access key"));
        assert_eq!(secret("-----BEGIN OPENSSH PRIVATE KEY-----\nb3Blbn\n-----END OPENSSH PRIVATE KEY-----"), Some("a private key"));
        assert_eq!(secret("token: Xq9vT2mLp8RzW4kNc7HyB3dFg6JsA1eU"), Some("a long random-looking string"));
        // Ordinary notes: a commit hash, a path, a task list, an sk- word.
        assert_eq!(secret("fixed in 3f2a9c1e8b7d6a5f4e3d2c1b0a9f8e7d6c5b4a39"), None);
        assert_eq!(secret("see src/relay/timeouts.rs and docs/FORMAT.md\n- [ ] sk-learn upgrade"), None);
    }
}
