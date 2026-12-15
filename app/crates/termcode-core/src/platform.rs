//! What differs on Windows, in one place: where throbac and Claude Code keep their files, how
//! `claude` and the default shell are found, and background programs without a console window.
//! On Linux every function here gives exactly what throbac used before.

use std::ffi::OsStr;
#[cfg(windows)]
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The home folder: `$HOME`. On Windows `%USERPROFILE%` first, as Node's `os.homedir()` (so
/// Claude Code's `.claude` folder is found there), else `$HOME`.
pub fn home() -> Option<PathBuf> {
    #[cfg(windows)]
    if let Some(p) = std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(p));
    }
    std::env::var_os("HOME").map(PathBuf::from)
}

/// The folder throbac's data folder (`throbac/`) goes in: `$XDG_DATA_HOME`, else
/// `~/.local/share`. On Windows `%APPDATA%`.
#[cfg(not(windows))]
pub fn data_home() -> Option<PathBuf> {
    xdg("XDG_DATA_HOME", ".local/share")
}

/// The folder throbac's config folder (`throbac/`) goes in: `$XDG_CONFIG_HOME`, else
/// `~/.config`. On Windows `%APPDATA%` (config and data share `%APPDATA%\throbac`).
#[cfg(not(windows))]
pub fn config_home() -> Option<PathBuf> {
    xdg("XDG_CONFIG_HOME", ".config")
}

/// `$<var>` when set and not empty, else `~/<fallback>`.
#[cfg(not(windows))]
fn xdg(var: &str, fallback: &str) -> Option<PathBuf> {
    std::env::var_os(var)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(fallback)))
}

/// `%APPDATA%` (`C:\Users\<you>\AppData\Roaming`): throbac's data and config on Windows.
#[cfg(windows)]
pub fn data_home() -> Option<PathBuf> {
    std::env::var_os("APPDATA").filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// `%APPDATA%`, as `data_home`: config and data share `%APPDATA%\throbac` on Windows.
#[cfg(windows)]
pub fn config_home() -> Option<PathBuf> {
    data_home()
}

/// 2.0 renamed the app: termcode's data and config folders become throbac's (renamed in the
/// same parent, so nothing is copied). Only while throbac's window has never run here (no
/// workspaces.json yet): what's in throbac's folders then came from Claude's status line or hooks
/// calling throbac while termcode was still open, so termcode's files win.
pub fn move_from_termcode() {
    let never_ran = data_home().is_some_and(|d| !d.join("throbac/workspaces.json").exists());
    if never_ran {
        for base in [data_home(), config_home()].into_iter().flatten() {
            move_folder(&base);
        }
    }
}

fn move_folder(base: &Path) {
    let (old, new) = (base.join("termcode"), base.join("throbac"));
    if !old.is_dir() {
        return;
    }
    if std::fs::rename(&old, &new).is_err() {
        merge(&old, &new);
    }
}

/// Moves `from`'s entries into `to`, replacing files there; folders on both sides are merged.
/// `from` goes once it's empty.
fn merge(from: &Path, to: &Path) {
    for e in std::fs::read_dir(from).into_iter().flatten().flatten() {
        let (src, dst) = (e.path(), to.join(e.file_name()));
        if src.is_dir() && dst.is_dir() {
            merge(&src, &dst);
        } else {
            let _ = std::fs::rename(&src, &dst);
        }
    }
    let _ = std::fs::remove_dir(from);
}

/// Marks `cmd` as a background program. On Windows it gets no console window: without this a
/// console flashes up for every git or machine-mode claude the windowed app starts. Nothing on
/// Linux.
pub fn background(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// A background `Command` (see `background`) for `program`. On Windows the bare name `claude`
/// is looked up as a user's shell would (`find_claude`); every other program, and every
/// program on Linux, runs as given.
pub fn command(program: impl AsRef<OsStr>) -> Command {
    let program = program.as_ref();
    #[cfg(windows)]
    let mut cmd = match find_claude().filter(|_| program == "claude") {
        // Rust runs a .cmd through cmd.exe itself, quoting the arguments for it.
        Some(Claude::Exe(p) | Claude::Cmd(p)) => Command::new(p),
        None => Command::new(program),
    };
    #[cfg(not(windows))]
    let mut cmd = Command::new(program);
    background(&mut cmd);
    cmd
}

/// Where `claude` is, as a background `claude` would run it: on Windows as `command` finds it;
/// elsewhere the first `claude` on PATH with its links followed (the native installer links
/// `~/.local/bin/claude` into `~/.local/share/claude/versions`). None when there's none.
pub fn claude_path() -> Option<PathBuf> {
    #[cfg(windows)]
    return find_claude().map(|c| match c {
        Claude::Exe(p) | Claude::Cmd(p) => p,
    });
    #[cfg(not(windows))]
    {
        let path = std::env::var_os("PATH")?;
        std::env::split_paths(&path).map(|d| d.join("claude")).find(|p| p.is_file()).map(|p| std::fs::canonicalize(&p).unwrap_or(p))
    }
}

/// The argv a terminal (PTY) tab runs for `program`: `claude` found as in `command`, a
/// `claude.cmd` (npm) through `cmd.exe /d /c`; anything else as given.
#[cfg(windows)]
pub fn pty_argv(program: &str) -> Vec<OsString> {
    match find_claude().filter(|_| program == "claude") {
        Some(Claude::Exe(p)) => vec![p.into_os_string()],
        Some(Claude::Cmd(p)) => {
            let comspec = std::env::var_os("COMSPEC").filter(|v| !v.is_empty()).unwrap_or_else(|| "cmd.exe".into());
            vec![comspec, "/d".into(), "/c".into(), p.into_os_string()]
        }
        None => vec![program.into()],
    }
}

/// How Claude Code is installed on Windows.
#[cfg(any(windows, test))]
#[derive(Debug, Clone, PartialEq)]
enum Claude {
    /// `claude.exe`: the native installer.
    Exe(PathBuf),
    /// `claude.cmd`: an npm install; runs through cmd.exe.
    Cmd(PathBuf),
}

/// `claude` on this Windows machine: see `choose_claude`.
#[cfg(windows)]
fn find_claude() -> Option<Claude> {
    let dirs: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    let profile = std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()).map(PathBuf::from);
    choose_claude(&dirs, profile.as_deref(), |p| p.is_file())
}

/// Which `claude` to run on Windows: `claude.exe` in the first PATH folder that has one, else
/// in `<profile>\.local\bin` (where the native installer puts it; an app started from the Start
/// menu may not have it on PATH yet), else `claude.cmd` in the first PATH folder that has one.
#[cfg(any(windows, test))]
fn choose_claude(path: &[PathBuf], profile: Option<&Path>, is_file: impl Fn(&Path) -> bool) -> Option<Claude> {
    let first = |name: &str| path.iter().map(|d| d.join(name)).find(|p| is_file(p));
    first("claude.exe")
        .or_else(|| profile.map(|h| h.join(".local").join("bin").join("claude.exe")).filter(|p| is_file(p)))
        .map(Claude::Exe)
        .or_else(|| first("claude.cmd").map(Claude::Cmd))
}

/// The shell a new terminal tab runs on Windows, as argv: PowerShell 7 (`pwsh.exe`) when it's on
/// PATH, else Windows PowerShell, else `%COMSPEC%` (cmd.exe).
#[cfg(windows)]
pub fn default_shell() -> Vec<OsString> {
    let dirs: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    let comspec = std::env::var_os("COMSPEC").filter(|v| !v.is_empty()).map(PathBuf::from);
    choose_shell(&dirs, comspec, |p| p.is_file())
}

/// `default_shell`'s choice from the PATH folders and `%COMSPEC%`. The PowerShells start
/// without their banner.
#[cfg(any(windows, test))]
fn choose_shell(path: &[PathBuf], comspec: Option<PathBuf>, is_file: impl Fn(&Path) -> bool) -> Vec<std::ffi::OsString> {
    let first = |name: &str| path.iter().map(|d| d.join(name)).find(|p| is_file(p));
    match first("pwsh.exe").or_else(|| first("powershell.exe")) {
        Some(ps) => vec![ps.into_os_string(), "-NoLogo".into()],
        None => vec![comspec.unwrap_or_else(|| PathBuf::from("cmd.exe")).into_os_string()],
    }
}

/// `fs::canonicalize`, without Windows' `\\?\` prefix: `\\?\C:\x` → `C:\x`, `\\?\UNC\s\x` →
/// `\\s\x`. cmd.exe can't start in a `\\?\` folder, and Claude Code would name its transcript
/// folder after it. The same as `fs::canonicalize` on Linux.
pub fn canonicalize(p: &Path) -> std::io::Result<PathBuf> {
    let real = std::fs::canonicalize(p)?;
    #[cfg(windows)]
    let real = strip_verbatim(real);
    Ok(real)
}

#[cfg(any(windows, test))]
fn strip_verbatim(p: PathBuf) -> PathBuf {
    let Some(rest) = p.to_str().and_then(|s| s.strip_prefix(r"\\?\")) else { return p };
    if let Some(share) = rest.strip_prefix(r"UNC\") {
        return PathBuf::from(format!(r"\\{share}"));
    }
    match rest.as_bytes() {
        [drive, b':', ..] if drive.is_ascii_alphabetic() => PathBuf::from(rest),
        _ => p,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn files(list: &[PathBuf]) -> impl Fn(&Path) -> bool + use<> {
        let set: HashSet<PathBuf> = list.iter().cloned().collect();
        move |p: &Path| set.contains(p)
    }

    #[test]
    fn termcode_folder_moves_once() {
        let base = std::env::temp_dir().join(format!("throbac-move-test-{}", std::process::id()));
        std::fs::create_dir_all(base.join("termcode")).unwrap();
        std::fs::write(base.join("termcode/workspaces.json"), "{}").unwrap();
        move_folder(&base);
        assert!(base.join("throbac/workspaces.json").exists() && !base.join("termcode").exists());
        // throbac's folder made first (Claude's status line ran throbac): termcode's files win.
        std::fs::create_dir_all(base.join("termcode/status")).unwrap();
        std::fs::write(base.join("termcode/ccstatusline.json"), "mine").unwrap();
        std::fs::write(base.join("termcode/status/a.json"), "old").unwrap();
        std::fs::create_dir_all(base.join("throbac/status")).unwrap();
        std::fs::write(base.join("throbac/ccstatusline.json"), "default").unwrap();
        std::fs::write(base.join("throbac/status/b.json"), "new").unwrap();
        move_folder(&base);
        let read = |f: &str| std::fs::read_to_string(base.join("throbac").join(f)).unwrap();
        assert_eq!((read("ccstatusline.json"), read("status/a.json"), read("status/b.json")), ("mine".into(), "old".into(), "new".into()));
        assert!(base.join("throbac/workspaces.json").exists() && !base.join("termcode").exists());
        std::fs::remove_dir_all(&base).unwrap();
    }

    /// claude.exe anywhere on PATH, then the native installer's folder, then claude.cmd (npm).
    #[test]
    fn claude_exe_before_cmd() {
        let (npm, local, sys) =
            (PathBuf::from(r"C:\Users\a\AppData\Roaming\npm"), PathBuf::from(r"C:\tools"), PathBuf::from(r"C:\Windows"));
        let profile = Path::new(r"C:\Users\a");
        let native = profile.join(".local").join("bin").join("claude.exe");
        let path = [sys.clone(), npm.clone(), local.clone()];
        let both = files(&[npm.join("claude.cmd"), local.join("claude.exe")]);
        assert_eq!(
            choose_claude(&path, Some(profile), both),
            Some(Claude::Exe(local.join("claude.exe"))),
            "an exe later on PATH wins over an earlier cmd"
        );
        let off_path = files(&[npm.join("claude.cmd"), native.clone()]);
        assert_eq!(choose_claude(&path, Some(profile), off_path), Some(Claude::Exe(native.clone())), "the native install, not on PATH yet");
        let npm_only = files(&[npm.join("claude.cmd")]);
        assert_eq!(choose_claude(&path, Some(profile), &npm_only), Some(Claude::Cmd(npm.join("claude.cmd"))));
        assert_eq!(choose_claude(&path, None, &npm_only), Some(Claude::Cmd(npm.join("claude.cmd"))));
        // A bare `claude` (npm's sh script for Git Bash) isn't something Windows can start.
        let script = files(&[npm.join("claude")]);
        assert_eq!(choose_claude(&path, Some(profile), script), None);
        assert_eq!(choose_claude(&[], None, files(&[])), None);
    }

    #[test]
    fn shell_pwsh_then_powershell_then_comspec() {
        let (ps7, ps5) = (PathBuf::from(r"C:\Program Files\PowerShell\7"), PathBuf::from(r"C:\Windows\System32\WindowsPowerShell\v1.0"));
        let path = [ps5.clone(), ps7.clone()];
        let comspec = Some(PathBuf::from(r"C:\Windows\system32\cmd.exe"));
        let both = files(&[ps7.join("pwsh.exe"), ps5.join("powershell.exe")]);
        assert_eq!(choose_shell(&path, comspec.clone(), both), [ps7.join("pwsh.exe").into_os_string(), "-NoLogo".into()]);
        let old = files(&[ps5.join("powershell.exe")]);
        assert_eq!(choose_shell(&path, comspec.clone(), old), [ps5.join("powershell.exe").into_os_string(), "-NoLogo".into()]);
        assert_eq!(choose_shell(&path, comspec, files(&[])), [std::ffi::OsString::from(r"C:\Windows\system32\cmd.exe")]);
        assert_eq!(choose_shell(&[], None, files(&[])), [std::ffi::OsString::from("cmd.exe")]);
    }

    #[test]
    fn verbatim_prefix_dropped() {
        let s = |p: &str| strip_verbatim(PathBuf::from(p)).to_string_lossy().into_owned();
        assert_eq!(s(r"\\?\C:\Users\a\proj"), r"C:\Users\a\proj");
        assert_eq!(s(r"\\?\UNC\server\share\x"), r"\\server\share\x");
        assert_eq!(s(r"\\?\Volume{1234}\x"), r"\\?\Volume{1234}\x");
        assert_eq!(s("/home/a/proj"), "/home/a/proj");
    }
}
