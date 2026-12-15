//! Git facts for a folder: the repo root, its name, the branch, recent commits and the changed
//! file count (the status line's ⎇ branch, the tab header and the GitHub panel). Root, name and
//! branch come from the `.git` files; the log and status come from `git`, with a timeout. Never
//! fails: outside a repo (or without `git`) the answer is `None`, shown as "no git".
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// How long one `git` call may take.
pub const TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, PartialEq)]
pub struct Info {
    /// The work tree's top folder.
    pub root: PathBuf,
    /// The repo's name from the origin URL, else the root folder's name.
    pub name: String,
    /// "owner/name" from the origin URL, when it has one.
    pub remote: Option<String>,
    pub head: Head,
    /// Newest first. Empty in a repo without commits or when `git` failed.
    pub commits: Vec<Commit>,
    /// Files `git status` lists (changed, staged or untracked); `None` when `git` failed.
    pub changed: Option<usize>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Head {
    Branch(String),
    /// A detached HEAD: the short SHA.
    Detached(String),
}

impl Head {
    /// What the ⎇ segment shows: the branch, or the short SHA.
    pub fn label(&self) -> &str {
        match self {
            Head::Branch(b) | Head::Detached(b) => b,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Commit {
    pub sha: String,
    pub subject: String,
    /// "now", "5m", "2h", "1d", "3w", "4mo", "2y" (the prototype's GitHub panel).
    pub age: String,
}

/// Everything for `dir`, with the last `n` commits; `None` outside a repo.
pub fn info(dir: &Path, n: usize) -> Option<Info> {
    let (root, gitdir) = find(dir)?;
    let head = head(&gitdir)?;
    let (name, remote) = origin(&gitdir, &root);
    let commits = if n == 0 {
        Vec::new()
    } else {
        git(
            &root,
            &["log", &format!("-n{n}"), "--format=%h%x1f%s%x1f%ct"],
        )
        .map(|out| parse_log(&out, now()))
        .unwrap_or_default()
    };
    let changed = git(&root, &["status", "--porcelain"]).map(|out| out.lines().count());
    Some(Info {
        root,
        name,
        remote,
        head,
        commits,
        changed,
    })
}

/// Only the branch (cheap: no `git` call); `None` outside a repo.
pub fn branch(dir: &Path) -> Option<Head> {
    head(&find(dir)?.1)
}

/// The work tree root and its git dir: the nearest `.git` folder, or a `.git` file holding
/// `gitdir: <path>` (worktrees, submodules).
fn find(dir: &Path) -> Option<(PathBuf, PathBuf)> {
    let dir = termcode_core::platform::canonicalize(dir).ok()?;
    for d in dir.ancestors() {
        let dot = d.join(".git");
        if dot.is_dir() {
            return Some((d.to_path_buf(), dot));
        }
        if dot.is_file() {
            let text = std::fs::read_to_string(&dot).ok()?;
            let to = text.trim().strip_prefix("gitdir:")?.trim();
            return Some((d.to_path_buf(), d.join(to)));
        }
    }
    None
}

fn head(gitdir: &Path) -> Option<Head> {
    let text = std::fs::read_to_string(gitdir.join("HEAD")).ok()?;
    let text = text.trim();
    Some(match text.strip_prefix("ref:") {
        Some(r) => {
            let r = r.trim();
            Head::Branch(r.strip_prefix("refs/heads/").unwrap_or(r).to_owned())
        }
        None => Head::Detached(text.chars().take(7).collect()),
    })
}

/// The name and "owner/name" from `[remote "origin"] url`, else the root folder's name. A
/// worktree's config lives in the main git dir (`commondir`).
fn origin(gitdir: &Path, root: &Path) -> (String, Option<String>) {
    let common = std::fs::read_to_string(gitdir.join("commondir"))
        .map(|c| gitdir.join(c.trim()))
        .unwrap_or_else(|_| gitdir.to_path_buf());
    let url = std::fs::read_to_string(common.join("config"))
        .ok()
        .and_then(|c| origin_url(&c));
    let folder = || {
        root.file_name()
            .map_or("repo".into(), |f| f.to_string_lossy().into_owned())
    };
    match url.as_deref().map(slug) {
        Some((name, owner)) if !name.is_empty() => {
            let remote = owner.map(|o| format!("{o}/{name}"));
            (name, remote)
        }
        _ => (folder(), None),
    }
}

fn origin_url(config: &str) -> Option<String> {
    let mut in_origin = false;
    for line in config.lines() {
        let l = line.trim();
        if l.starts_with('[') {
            in_origin = l.replace(' ', "") == "[remote\"origin\"]";
        } else if in_origin
            && let Some((k, v)) = l.split_once('=')
            && k.trim() == "url"
        {
            return Some(v.trim().trim_matches('"').to_owned());
        }
    }
    None
}

/// "git@github.com:acme/ferry.git", "https://github.com/acme/ferry", "/srv/git/ferry.git" →
/// the name and the owner (the part before it, if the URL has a host).
fn slug(url: &str) -> (String, Option<String>) {
    let path = url.trim_end_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let mut parts = path.rsplit(['/', ':']);
    let name = parts.next().unwrap_or_default().to_owned();
    let has_host = url.contains("://") || (url.contains(':') && !url.starts_with('/'));
    let owner = parts
        .next()
        .filter(|o| has_host && !o.is_empty() && !o.contains('@') && !o.contains('.'))
        .map(str::to_owned);
    (name, owner)
}

fn parse_log(out: &str, now: u64) -> Vec<Commit> {
    out.lines()
        .filter_map(|l| {
            let mut f = l.split('\x1f');
            let (sha, subject, t) = (f.next()?, f.next()?, f.next()?);
            Some(Commit {
                sha: sha.to_owned(),
                subject: subject.to_owned(),
                age: age(now.saturating_sub(t.trim().parse().ok()?)),
            })
        })
        .collect()
}

/// A compact age for `secs` seconds.
pub fn age(secs: u64) -> String {
    let (m, h, d) = (60, 3600, 86400);
    match secs {
        s if s < m => "now".into(),
        s if s < h => format!("{}m", s / m),
        s if s < d => format!("{}h", s / h),
        s if s < 14 * d => format!("{}d", s / d),
        s if s < 60 * d => format!("{}w", s / (7 * d)),
        s if s < 365 * d => format!("{}mo", s / (30 * d)),
        s => format!("{}y", s / (365 * d)),
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// `git -C root <args>`'s stdout, or `None` if it fails, is missing or takes over TIMEOUT.
pub(crate) fn git(root: &Path, args: &[&str]) -> Option<String> {
    let mut child = termcode_core::platform::command("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0") // status must not take the index lock
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    // Read on a thread so a full pipe can't stall the wait.
    let reader = std::thread::spawn(move || {
        let mut s = String::new();
        stdout.read_to_string(&mut s).map(|_| s)
    });
    let end = Instant::now() + TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(5)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    let out = reader.join().ok()?.ok()?;
    status.success().then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh folder in the workspace's target dir (as core's tests do), removed when dropped.
    struct Temp(PathBuf);
    impl Temp {
        fn new(tag: &str) -> Temp {
            let p = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
                "../../target/test-tmp/gitinfo-{tag}-{}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(&p).unwrap();
            Temp(p)
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn run(dir: &Path, args: &[&str]) {
        let ok = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            // Isolated from the user's git config.
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@example.invalid")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@example.invalid")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    }

    #[test]
    fn a_temp_repo() {
        let t = Temp::new("repo");
        let r = &t.0;
        run(r, &["init", "-q", "-b", "main"]);
        // No commits yet: branch known, no log.
        let i = info(r, 5).unwrap();
        assert_eq!(i.head, Head::Branch("main".into()));
        assert!(i.commits.is_empty());
        std::fs::write(r.join("a.txt"), "1").unwrap();
        run(r, &["add", "."]);
        run(r, &["commit", "-q", "-m", "First"]);
        std::fs::write(r.join("a.txt"), "2").unwrap();
        run(r, &["commit", "-q", "-am", "Second"]);
        std::fs::write(r.join("a.txt"), "3").unwrap();
        std::fs::write(r.join("new.txt"), "x").unwrap();
        std::fs::create_dir(r.join("sub")).unwrap();
        run(
            r,
            &["remote", "add", "origin", "git@github.com:acme/ferry.git"],
        );

        let i = info(&r.join("sub"), 5).unwrap();
        assert_eq!(i.root, termcode_core::platform::canonicalize(r).unwrap());
        assert_eq!(
            (i.name.as_str(), i.remote.as_deref()),
            ("ferry", Some("acme/ferry"))
        );
        let subjects: Vec<&str> = i.commits.iter().map(|c| c.subject.as_str()).collect();
        assert_eq!(subjects, ["Second", "First"]);
        assert_eq!(i.commits[0].age, "now");
        assert_eq!(i.commits[0].sha.len(), 7);
        assert_eq!(i.changed, Some(2)); // a.txt modified, new.txt untracked
        assert_eq!(info(r, 1).unwrap().commits.len(), 1);

        let sha = i.commits[1].sha.clone();
        run(r, &["checkout", "-q", "-f", "--detach", "HEAD~1"]);
        assert_eq!(branch(r), Some(Head::Detached(sha)));
    }

    #[test]
    fn outside_a_repo_and_names() {
        if !Path::new("/.git").exists() {
            assert_eq!(info(Path::new("/"), 5), None);
            assert_eq!(branch(Path::new("/")), None);
        }
        assert_eq!(info(Path::new("/nonexistent/throbac"), 5), None);
        assert_eq!(
            slug("https://github.com/acme/ferry"),
            ("ferry".into(), Some("acme".into()))
        );
        assert_eq!(slug("/srv/git/ferry.git"), ("ferry".into(), None));
        assert_eq!(slug("git@host:ferry.git"), ("ferry".into(), None));
        assert_eq!(
            origin_url(
                "[core]\n\turl = x\n[remote \"origin\"]\n\tfetch = y\n\turl = \"a/b.git\"\n"
            ),
            Some("a/b.git".into())
        );
        assert_eq!(
            parse_log("abc1234\x1fFix: x\x1f1000\nbad\n", 1000 + 7200),
            [Commit {
                sha: "abc1234".into(),
                subject: "Fix: x".into(),
                age: "2h".into()
            }]
        );
        assert_eq!(
            [
                age(59),
                age(90 * 60),
                age(3 * 86400),
                age(20 * 86400),
                age(400 * 86400)
            ],
            ["now", "1h", "3d", "2w", "1y"]
        );
    }
}
