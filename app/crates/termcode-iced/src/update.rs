//! Update throbac. Two kinds of install:
//! - from a source folder: VERSION and SOURCE beside the binary, written by `launcher/install.sh`
//!   (Linux) or `launcher/install.ps1` (Windows). New commits in that folder are offered; Update
//!   runs the script again.
//! - a GitHub release: the commit is built in (`TERMCODE_COMMIT`, set by CI). New builds are read
//!   from the public releases repo's `latest.json` (Linux: `latest-linux.json`). Update downloads
//!   the Windows zip and swaps the exe; on Linux the .tar.gz (swapped the same way) or, for the
//!   .deb's copy in /usr, the new .deb, installed after Ubuntu's password prompt.
//!
//! Then the app restarts into the new copy (exec on Linux; start it and exit on Windows).

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::OnceLock;

/// The code's own repo (open source, MIT or Apache-2.0): Settings → About links to it.
pub const CODE: &str = "alirabbani97/throbac";

/// Where builds are published: a repo holding only releases, which installed copies check for
/// updates. CI may name another at build time.
pub const RELEASES: &str = match option_env!("TERMCODE_RELEASES") {
    Some(r) => r,
    None => "alirabbani97/throbac-releases",
};
const ZIP: &str = "throbac-windows-x64.zip";
const TAR: &str = "throbac-linux-x64.tar.gz";
const DEB: &str = "throbac-linux-amd64.deb";

/// The .deb's copy (`/usr/lib/throbac`): root's files, so Update installs the new .deb.
fn deb(i: &Install) -> bool {
    !cfg!(windows) && i.lib.starts_with("/usr")
}

/// A Windows install from before the rename that reached 2.0 through termcode's last release
/// (it still runs as termcode.exe): its Update downloads throbac's setup and runs it, which moves
/// it to `Programs\throbac` and removes termcode's folder and shortcuts.
fn moving(i: &Install) -> bool {
    cfg!(windows) && matches!(i.origin, Origin::Release(_)) && i.binary.file_name().is_some_and(|n| n.eq_ignore_ascii_case("termcode.exe"))
}

fn setup_path() -> PathBuf {
    std::env::temp_dir().join("throbac-setup.exe")
}

/// Where an install's updates come from.
#[derive(Debug, Clone, PartialEq)]
pub enum Origin {
    /// The throbac folder it was built from (SOURCE).
    Folder(PathBuf),
    /// The GitHub releases repo (`owner/name`).
    Release(&'static str),
}

/// The install this process runs from.
#[derive(Debug, Clone, PartialEq)]
pub struct Install {
    /// The folder the binary is in (`<prefix>/lib/throbac` from install.sh).
    pub lib: PathBuf,
    /// The installed commit (VERSION's first word: older installs wrote a short hash).
    pub version: String,
    pub origin: Origin,
    /// The binary to restart into.
    pub binary: PathBuf,
}

impl Install {
    /// Reads `lib`'s VERSION and SOURCE; None without a SOURCE (a dev build, an older install,
    /// or a copy that isn't a git checkout). `binary` is the file the install script puts there.
    fn read(lib: &Path, binary: &str) -> Option<Install> {
        let word = |f: &str| std::fs::read_to_string(lib.join(f)).ok()?.split_whitespace().next().map(str::to_owned);
        let source = std::fs::read_to_string(lib.join("SOURCE")).ok().map(|s| PathBuf::from(s.trim())).filter(|s| s.is_dir())?;
        Some(Install { lib: lib.to_path_buf(), version: word("VERSION")?, origin: Origin::Folder(source), binary: lib.join(binary) })
    }

    pub fn binary(&self) -> PathBuf {
        self.binary.clone()
    }

    /// The source folder, for an install built from one.
    pub fn source(&self) -> Option<&Path> {
        match &self.origin {
            Origin::Folder(p) => Some(p),
            Origin::Release(_) => None,
        }
    }

    /// The PREFIX install.sh was given (`<prefix>/lib/throbac`).
    pub fn prefix(&self) -> Option<&Path> {
        self.lib.parent()?.parent()
    }

    /// The commit as shown: 12 hex digits.
    pub fn short(&self) -> &str {
        &self.version[..self.version.len().min(12)]
    }
}

/// The install this binary runs from, read once at start (`current_exe` later points at a
/// replaced file). Call it early. On Windows: an install from a source folder (SOURCE beside the
/// exe), else a CI build (its commit built in); a plain `cargo build` has neither. Linux the same
/// (install.sh writes SOURCE; the .deb and .tar.gz are CI builds).
pub fn installed() -> Option<&'static Install> {
    static INSTALL: OnceLock<Option<Install>> = OnceLock::new();
    INSTALL
        .get_or_init(|| {
            let exe = std::env::current_exe().ok()?;
            let lib = exe.parent()?;
            let name = exe.file_name()?.to_str()?;
            Install::read(lib, name).or_else(|| {
                let commit = option_env!("TERMCODE_COMMIT").filter(|c| !c.is_empty())?;
                Some(Install { lib: lib.to_path_buf(), version: commit.to_owned(), origin: Origin::Release(RELEASES), binary: exe.clone() })
            })
        })
        .as_ref()
}

/// A commit the installed copy doesn't have.
#[derive(Debug, Clone, PartialEq)]
pub struct Commit {
    pub hash: String,
    pub subject: String,
}

/// What the source folder (or the latest release) has beyond the installed version.
#[derive(Debug, Clone, PartialEq)]
pub enum Newer {
    Nothing,
    /// Commits touching app/ or launcher/, newest first.
    Commits(Vec<Commit>),
    /// The installed version isn't in the history it's compared with (an older install, or a
    /// release older than its commit list): an update is offered without a list.
    Unknown,
}

fn git(source: &Path, args: &[&str]) -> Result<String, String> {
    let out = termcode_core::platform::command("git")
        .arg("-C")
        .arg(source)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("git: {e}"))?;
    if !out.status.success() {
        let why = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        return Err(if why.is_empty() { format!("git {} failed ({})", args.join(" "), out.status) } else { why });
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Compares the installed version with the source folder's HEAD, or with the latest release.
/// Blocking (git, or a download): run it off the UI thread. Only commits touching app/ or
/// launcher/ count (docs don't change the install).
pub fn check(i: &Install) -> Result<Newer, String> {
    if moving(i) {
        return Ok(Newer::Unknown);
    }
    match &i.origin {
        Origin::Folder(source) => check_folder(&i.version, source),
        Origin::Release(repo) => {
            let feed = if cfg!(windows) { "latest.json" } else { "latest-linux.json" };
            let body = fetch(&release_url(repo, feed), 30)?;
            let latest = String::from_utf8(body).map_err(|_| "latest.json isn't text".to_owned())?;
            newer_than(&i.version, &latest)
        }
    }
}

fn check_folder(version: &str, source: &Path) -> Result<Newer, String> {
    // No git, or SOURCE isn't a checkout any more: an error with git's reason, not an update.
    git(source, &["rev-parse", "HEAD"])?;
    let spec = format!("{version}^{{commit}}");
    if git(source, &["rev-parse", "--verify", "--quiet", &spec]).is_err() {
        return Ok(Newer::Unknown);
    }
    let range = format!("{version}..HEAD");
    let log = git(source, &["log", "--format=%h%x1f%s", &range, "--", "app", "launcher"])?;
    let commits: Vec<Commit> =
        log.lines().filter_map(|l| l.split_once('\u{1f}')).map(|(h, s)| Commit { hash: h.to_owned(), subject: s.to_owned() }).collect();
    Ok(if commits.is_empty() { Newer::Nothing } else { Newer::Commits(commits) })
}

/// `https://github.com/<repo>/releases/latest/download/<file>`: the newest version's. CI
/// publishes each build as its own release, `v<major>.<minor>.<patch>`, marked latest. Copies
/// from before versions read the rolling `windows-latest-build` release, which CI still keeps
/// up to date for them.
fn release_url(repo: &str, file: &str) -> String {
    format!("https://github.com/{repo}/releases/latest/download/{file}")
}

/// The version CI built this copy as ("0.1.4"); None for local builds.
pub fn version() -> Option<&'static str> {
    option_env!("TERMCODE_VERSION").filter(|v| !v.is_empty())
}

/// What CI publishes beside the zip, `latest.json`: `{"commit": <full hash>, "commits": [{"hash",
/// "subject", "app"}, …]}`, the main branch's last commits newest first (`app`: it touches app/
/// or launcher/). Compared with the installed commit: the app commits after it.
fn newer_than(installed: &str, latest: &str) -> Result<Newer, String> {
    let v: serde_json::Value = serde_json::from_str(latest).map_err(|e| format!("latest.json: {e}"))?;
    let commit = v["commit"].as_str().ok_or("latest.json has no commit")?;
    if commit == installed {
        return Ok(Newer::Nothing);
    }
    let list = v["commits"].as_array().map(Vec::as_slice).unwrap_or_default();
    let Some(at) = list.iter().position(|c| c["hash"].as_str() == Some(installed)) else { return Ok(Newer::Unknown) };
    let commits: Vec<Commit> = list[..at]
        .iter()
        .filter(|c| c["app"].as_bool().unwrap_or(true))
        .map(|c| {
            let hash = c["hash"].as_str().unwrap_or_default();
            Commit { hash: hash.get(..7).unwrap_or(hash).to_owned(), subject: c["subject"].as_str().unwrap_or_default().to_owned() }
        })
        .collect();
    Ok(if commits.is_empty() { Newer::Nothing } else { Newer::Commits(commits) })
}

/// curl: Windows' own (`system_tool`), elsewhere the one on PATH.
const CURL: &str = if cfg!(windows) { "curl.exe" } else { "curl" };

/// Windows' own curl (System32, since Windows 10 1803), not one found on PATH.
#[cfg(windows)]
fn system_tool(name: &str) -> PathBuf {
    let root = std::env::var_os("SystemRoot").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from);
    root.join("System32").join(name)
}

#[cfg(not(windows))]
fn system_tool(name: &str) -> PathBuf {
    PathBuf::from(name)
}

/// Downloads `url` (following redirects), giving up after `secs`. Err: curl's reason. Also
/// the Claude Code update check's (claude_update.rs).
pub(crate) fn fetch(url: &str, secs: u32) -> Result<Vec<u8>, String> {
    let out = termcode_core::platform::command(system_tool(CURL))
        .args(["--fail", "--silent", "--show-error", "--location", "--max-time", &secs.to_string(), url])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("curl: {e}"))?;
    if !out.status.success() {
        let why = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        // A 404: the releases repo or its first build isn't there yet.
        return Err(if why.is_empty() { format!("download failed ({})", out.status) } else { why });
    }
    Ok(out.stdout)
}

/// What a running install reports.
#[derive(Debug, Clone)]
pub enum Progress {
    /// A line of the install's output (cargo's progress included).
    Line(String),
    /// Finished: Ok, or the end of the log.
    Done(Result<(), String>),
}

/// Lines of the log kept for a failure.
const TAIL: usize = 12;

/// Installs the update on a thread, sending progress lines, then the result. A folder install
/// runs its install script with the install's PREFIX (install.sh) or folder (install.ps1); a
/// release downloads the zip and swaps the exe. Either way a failure keeps the installed copy.
pub fn run(i: &Install, send: impl Fn(Progress) + Send + Sync + 'static) {
    let i = i.clone();
    std::thread::spawn(move || match &i.origin {
        Origin::Folder(source) => {
            let mut cmd = if cfg!(windows) {
                let mut c = termcode_core::platform::command(system_tool(r"WindowsPowerShell\v1.0\powershell.exe"));
                c.args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File"])
                    .arg(source.join(r"launcher\install.ps1"))
                    .arg("-Dir")
                    .arg(&i.lib);
                c
            } else {
                let mut c = termcode_core::platform::command("bash");
                c.arg(source.join("launcher/install.sh"));
                if let Some(p) = i.prefix() {
                    c.env("PREFIX", p);
                }
                c
            };
            run_script(&mut cmd, &send);
        }
        Origin::Release(repo) => {
            let r = install_release(&i, repo, &|l: &str| send(Progress::Line(l.to_owned())));
            send(Progress::Done(r));
        }
    });
}

/// Runs an install script, sending each output line (stdout and stderr), then the result with
/// the log's last lines on a failure.
fn run_script(cmd: &mut std::process::Command, send: &(impl Fn(Progress) + Send + Sync + 'static)) {
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return send(Progress::Done(Err(format!("{:?}: {e}", cmd.get_program())))),
    };
    let tail = std::sync::Mutex::new(std::collections::VecDeque::new());
    // stdout and stderr (cargo writes its progress there) on a thread each, line by line.
    let pipes = [child.stdout.take().map(|o| Box::new(o) as Box<dyn std::io::Read + Send>), child.stderr.take().map(|e| Box::new(e) as _)];
    std::thread::scope(|s| {
        for r in pipes.into_iter().flatten() {
            let tail = &tail;
            s.spawn(move || {
                for line in BufReader::new(r).lines().map_while(Result::ok) {
                    let mut t = tail.lock().unwrap_or_else(|e| e.into_inner());
                    if t.len() == TAIL {
                        t.pop_front();
                    }
                    t.push_back(line.clone());
                    drop(t);
                    send(Progress::Line(line));
                }
            });
        }
    });
    let ok = child.wait().is_ok_and(|s| s.success());
    let log = tail.into_inner().unwrap_or_else(|e| e.into_inner()).into_iter().collect::<Vec<_>>().join("\n");
    send(Progress::Done(if ok { Ok(()) } else { Err(log) }));
}

/// The previous exe, moved aside by an update (a running exe can be renamed, not replaced).
fn old_binary(binary: &Path) -> PathBuf {
    binary.with_extension("old.exe")
}

/// Downloads the latest release's zip into `<lib>\.update`, unpacks it with Windows' tar, and
/// swaps the exe: the running one is renamed to `throbac.old.exe` (removed at the next start),
/// the new one takes its name. README.txt is replaced too.
fn install_release(i: &Install, repo: &str, say: &dyn Fn(&str)) -> Result<(), String> {
    if moving(i) {
        say("Downloading throbac's setup…");
        let setup = fetch(&release_url(repo, "throbac-setup.exe"), 600)?;
        return std::fs::write(setup_path(), setup).map_err(|e| format!("{}: {e}", setup_path().display()));
    }
    if !cfg!(windows) {
        return install_linux(i, repo, say);
    }
    let work = i.lib.join(".update");
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work).map_err(|e| format!("{}: {e}", work.display()))?;
    let done = (|| {
        say("Downloading the new build…");
        let zip = fetch(&release_url(repo, ZIP), 600)?;
        let zip_path = work.join(ZIP);
        std::fs::write(&zip_path, &zip).map_err(|e| format!("{}: {e}", zip_path.display()))?;
        say("Unpacking…");
        let out = termcode_core::platform::command(system_tool("tar.exe"))
            .arg("-xf")
            .arg(&zip_path)
            .arg("-C")
            .arg(&work)
            .stdin(Stdio::null())
            .output()
            .map_err(|e| format!("tar: {e}"))?;
        if !out.status.success() {
            return Err(format!("The download didn't unpack: {}", String::from_utf8_lossy(&out.stderr).trim()));
        }
        let new = work.join("throbac.exe");
        if std::fs::metadata(&new).map_or(true, |m| m.len() < 1_000_000) {
            return Err("The download has no throbac.exe.".to_owned());
        }
        say("Installing…");
        swap(&i.binary, &new)?;
        // Microsoft's ConPTY beside the exe (portable-pty loads it instead of Windows' own), when
        // this copy doesn't have it yet: a loaded one is in use and stays until the next update.
        for f in CONPTY {
            let (from, to) = (work.join(f), i.lib.join(f));
            if from.exists() && !to.exists() {
                let _ = std::fs::copy(&from, &to);
            }
        }
        // README.txt beside it, when the user kept it there.
        let readme = i.lib.join("README.txt");
        if readme.exists() {
            let _ = std::fs::copy(work.join("README.txt"), &readme);
        }
        Ok(())
    })();
    let _ = std::fs::remove_dir_all(&work);
    done
}

/// Linux: the .deb's copy installs the new .deb with apt (pkexec asks for the password); any other
/// downloads the .tar.gz into `<lib>/.update` and renames its binary over the running one (Linux
/// keeps running the old file until the restart).
fn install_linux(i: &Install, repo: &str, say: &dyn Fn(&str)) -> Result<(), String> {
    if deb(i) {
        say("Downloading the new .deb…");
        // The user's own runtime folder, not the shared /tmp: root installs whatever file is here.
        let file = std::env::var_os("XDG_RUNTIME_DIR").map_or_else(std::env::temp_dir, PathBuf::from).join(DEB);
        std::fs::write(&file, fetch(&release_url(repo, DEB), 600)?).map_err(|e| format!("{}: {e}", file.display()))?;
        say("Installing: enter your password in the box that opens…");
        let out = termcode_core::platform::command("pkexec")
            .args(["apt-get", "install", "-y", "--allow-downgrades"])
            .arg(&file)
            .stdin(Stdio::null())
            .output();
        let _ = std::fs::remove_file(&file);
        let out = out.map_err(|e| format!("pkexec: {e}. Install {DEB} from the releases page by hand."))?;
        return match out.status.code() {
            Some(0) => Ok(()),
            // pkexec: the password box was closed, or the user may not install software.
            Some(126 | 127) => Err("No password was given, so nothing was installed.".to_owned()),
            _ => {
                let err = String::from_utf8_lossy(&out.stderr);
                let lines: Vec<&str> = err.lines().collect();
                Err(lines[lines.len().saturating_sub(TAIL)..].join("\n"))
            }
        };
    }
    let work = i.lib.join(".update");
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work).map_err(|e| format!("{}: {e}", work.display()))?;
    let done = (|| {
        say("Downloading the new build…");
        let tar = work.join(TAR);
        std::fs::write(&tar, fetch(&release_url(repo, TAR), 600)?).map_err(|e| format!("{}: {e}", tar.display()))?;
        say("Installing…");
        unpack_tar(&tar, &work, &i.binary)
    })();
    let _ = std::fs::remove_dir_all(&work);
    done
}

/// Unpacks the .tar.gz (`throbac/throbac`, the launcher files beside it) into `work` and renames its
/// binary over `binary`.
// shortcut: only the binary is replaced, not the launcher command or menu entry; rerun
// throbac/launcher/install.sh from a new download if those ever change.
fn unpack_tar(tar: &Path, work: &Path, binary: &Path) -> Result<(), String> {
    let out = termcode_core::platform::command("tar")
        .arg("-xzf")
        .arg(tar)
        .arg("-C")
        .arg(work)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("tar: {e}"))?;
    if !out.status.success() {
        return Err(format!("The download didn't unpack: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    let new = work.join("throbac/throbac");
    if std::fs::metadata(&new).map_or(true, |m| m.len() < 1_000_000) {
        return Err("The download has no throbac.".to_owned());
    }
    std::fs::rename(&new, binary).map_err(|e| format!("{}: {e}", binary.display()))
}

/// Puts `new` in place of `binary`, keeping the old one as `*.old.exe`; on a failure the old one
/// goes back.
fn swap(binary: &Path, new: &Path) -> Result<(), String> {
    let old = old_binary(binary);
    let _ = std::fs::remove_file(&old);
    std::fs::rename(binary, &old).map_err(|e| format!("{} can't be replaced: {e}", binary.display()))?;
    if let Err(e) = std::fs::rename(new, binary).or_else(|_| std::fs::copy(new, binary).map(drop)) {
        let _ = std::fs::rename(&old, binary);
        return Err(format!("{}: {e}", binary.display()));
    }
    Ok(())
}

/// Microsoft's ConPTY, shipped beside the exe on Windows.
const CONPTY: [&str; 2] = ["conpty.dll", "OpenConsole.exe"];

/// Removes the files an earlier update moved aside (they were in use then). Windows only.
pub fn cleanup() {
    if !cfg!(windows) {
        return;
    }
    if let Some(i) = installed() {
        let _ = std::fs::remove_file(old_binary(&i.binary));
        for f in CONPTY {
            let p = i.lib.join(f);
            let ext = p.extension().map(|e| format!("old.{}", e.to_string_lossy())).unwrap_or_default();
            let _ = std::fs::remove_file(p.with_extension(ext));
        }
    }
}

/// Set on the copy a restart starts, so it waits for this one to let go of the one-copy lock.
#[cfg_attr(unix, allow(dead_code))]
pub const RESTARTED: &str = "TERMCODE_RESTARTED";

/// Replaces this process with the installed copy. Linux: exec, keeping the PID (the launcher's
/// flock waits on it, so the lock stays held). Windows: starts the new copy (which waits for the
/// lock) and exits. Only returns on failure.
pub fn exec(i: &Install) -> std::io::Error {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        std::process::Command::new(i.binary()).exec()
    }
    #[cfg(not(unix))]
    {
        let run = if moving(i) { setup_path() } else { i.binary() };
        match std::process::Command::new(run).env(RESTARTED, "1").stdin(Stdio::null()).spawn() {
            Ok(_) => std::process::exit(0),
            Err(e) => e,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A scratch git repo with an install of its first commit; then a docs commit and an app one.
    #[test]
    fn reads_install_and_counts_app_commits() {
        let tmp = std::env::temp_dir().join(format!("throbac-update-test-{}", std::process::id()));
        let (src, lib) = (tmp.join("src"), tmp.join("prefix/lib/throbac"));
        std::fs::create_dir_all(src.join("app")).unwrap();
        std::fs::create_dir_all(&lib).unwrap();
        let g = |args: &[&str]| {
            assert!(std::process::Command::new("git").arg("-C").arg(&src).args(args).output().unwrap().status.success(), "{args:?}")
        };
        g(&["init", "-q"]);
        g(&["config", "user.email", "t@t"]);
        g(&["config", "user.name", "t"]);
        let commit = |path: &str, msg: &str| {
            std::fs::write(src.join(path), msg).unwrap();
            g(&["add", "-A"]);
            // Whatever the user's git config says: no signing, no hooks.
            g(&["-c", "commit.gpgsign=false", "commit", "-q", "--no-verify", "-m", msg]);
        };
        commit("app/a.rs", "first");
        let head = git(&src, &["rev-parse", "HEAD"]).unwrap();
        std::fs::write(lib.join("VERSION"), head.trim()).unwrap();
        std::fs::write(lib.join("SOURCE"), format!("{}\n", src.display())).unwrap();
        let i = Install::read(&lib, "throbac").unwrap();
        assert_eq!((i.prefix(), i.short().len(), i.binary()), (Some(tmp.join("prefix").as_path()), 12, lib.join("throbac")));
        assert_eq!(i.source(), Some(src.as_path()));
        assert_eq!(check(&i), Ok(Newer::Nothing));
        commit("README.md", "docs only");
        assert_eq!(check(&i), Ok(Newer::Nothing), "docs don't count");
        commit("app/a.rs", "app change");
        let Ok(Newer::Commits(c)) = check(&i) else { panic!() };
        assert_eq!(c.iter().map(|c| c.subject.as_str()).collect::<Vec<_>>(), ["app change"]);
        // An older install: a short hash with words after it still reads; an unknown one offers an update.
        std::fs::write(lib.join("VERSION"), "0123abc with uncommitted changes\n").unwrap();
        assert_eq!(check(&Install::read(&lib, "throbac").unwrap()), Ok(Newer::Unknown));
        // A source folder that isn't a git checkout: a failed check, with git's reason.
        std::fs::create_dir_all(tmp.join("plain")).unwrap();
        std::fs::write(lib.join("SOURCE"), tmp.join("plain").display().to_string()).unwrap();
        let err = check(&Install::read(&lib, "throbac").unwrap()).unwrap_err();
        assert!(err.contains("not a git repository"), "{err}");
        std::fs::remove_file(lib.join("SOURCE")).unwrap();
        assert!(Install::read(&lib, "throbac").is_none(), "no SOURCE, no update");
        // Only what this test made: its own folder under the temp dir.
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    /// latest.json against the built-in commit: the app commits after it, newest first.
    #[test]
    fn reads_latest_json() {
        let latest = r#"{"commit":"ccc","commits":[
            {"hash":"ccc1234567","subject":"Docs: notes","app":false},
            {"hash":"bbb1234567","subject":"Chat: a fix","app":true},
            {"hash":"aaa","subject":"Before","app":true}]}"#;
        assert_eq!(newer_than("ccc", latest), Ok(Newer::Nothing), "the same build");
        let Ok(Newer::Commits(c)) = newer_than("aaa", latest) else { panic!() };
        assert_eq!(c, [Commit { hash: "bbb1234".into(), subject: "Chat: a fix".into() }], "docs left out, hash shortened");
        assert_eq!(newer_than("bbb1234567", latest), Ok(Newer::Nothing), "only docs since");
        assert_eq!(newer_than("zzz", latest), Ok(Newer::Unknown), "older than the list");
        assert!(newer_than("aaa", "not json").is_err());
        assert!(newer_than("aaa", "{}").is_err());
    }

    /// The .tar.gz's binary goes over the installed one; a download without it changes nothing.
    #[cfg(unix)]
    #[test]
    fn unpacks_the_tar() {
        let tmp = std::env::temp_dir().join(format!("throbac-tar-test-{}", std::process::id()));
        let (pack, work, bin) = (tmp.join("pack"), tmp.join("work"), tmp.join("throbac"));
        std::fs::create_dir_all(pack.join("throbac")).unwrap();
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(&bin, "old").unwrap();
        let tar = tmp.join(TAR);
        let make = || {
            assert!(std::process::Command::new("tar").arg("-czf").arg(&tar).arg("-C").arg(&pack).arg("throbac").status().unwrap().success())
        };
        make();
        assert!(unpack_tar(&tar, &work, &bin).is_err(), "no binary in it");
        assert_eq!(std::fs::read_to_string(&bin).unwrap(), "old");
        std::fs::write(pack.join("throbac/throbac"), vec![b'x'; 1_000_000]).unwrap();
        make();
        unpack_tar(&tar, &work, &bin).unwrap();
        assert_eq!(std::fs::metadata(&bin).unwrap().len(), 1_000_000);
        assert!(deb(&Install {
            lib: "/usr/lib/throbac".into(),
            version: String::new(),
            origin: Origin::Release(RELEASES),
            binary: "/usr/lib/throbac/throbac".into()
        }));
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    /// The exe swap keeps the old copy aside and puts it back when the new one can't go in.
    #[test]
    fn swaps_the_exe() {
        let tmp = std::env::temp_dir().join(format!("throbac-swap-test-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let (bin, new) = (tmp.join("throbac.exe"), tmp.join("new.exe"));
        std::fs::write(&bin, "old").unwrap();
        std::fs::write(&new, "new").unwrap();
        swap(&bin, &new).unwrap();
        assert_eq!(std::fs::read_to_string(&bin).unwrap(), "new");
        assert_eq!(std::fs::read_to_string(old_binary(&bin)).unwrap(), "old");
        // No new file: the old one is back under its own name.
        std::fs::write(&bin, "current").unwrap();
        assert!(swap(&bin, &tmp.join("missing.exe")).is_err());
        assert_eq!(std::fs::read_to_string(&bin).unwrap(), "current");
        std::fs::remove_dir_all(&tmp).unwrap();
    }
}
