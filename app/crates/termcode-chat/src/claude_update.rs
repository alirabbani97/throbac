//! Claude Code updates: which version is installed, which is newest, and which Claude tabs still
//! run an older one. Claude Code updates itself on disk (the native installer in the background,
//! npm installs with `npm update -g`), but a running `claude` keeps the version it started with
//! until it restarts. throbac shows which tabs are behind and restarts them when asked (or, with
//! the switch on, by itself when they are idle; config.toml's `claude_auto_restart`).
use std::cmp::Ordering;
use std::path::Path;
use std::time::Duration;

/// Where the newest released version is read: npm's record of the latest Claude Code.
pub const REGISTRY_URL: &str = "https://registry.npmjs.org/@anthropic-ai/claude-code/latest";

/// How often the installed version is read again (`claude --version`).
pub const INSTALLED_EVERY: Duration = Duration::from_secs(30 * 60);
/// A window regaining focus reads it again, but not more often than this.
pub const FOCUS_EVERY: Duration = Duration::from_secs(5 * 60);
/// How often the newest release is asked for.
pub const LATEST_EVERY: Duration = Duration::from_secs(60 * 60);
/// A Native-view tab restarts by itself only after this long without activity.
pub const NATIVE_QUIET: Duration = Duration::from_secs(10 * 60);

/// A version's numbers ("2.1.334" → [2, 1, 334]) and whether a suffix follows them ("-beta.1":
/// a pre-release). A leading "v" is allowed. None when it doesn't start with a number.
fn parts(v: &str) -> Option<(Vec<u64>, bool)> {
    let v = v.trim();
    let v = v.strip_prefix('v').unwrap_or(v);
    let end = v.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(v.len());
    let (nums, rest) = v.split_at(end);
    let nums: Vec<u64> = nums.split('.').filter(|n| !n.is_empty()).map(str::parse).collect::<Result<_, _>>().ok()?;
    if nums.is_empty() {
        return None;
    }
    Some((nums, !rest.is_empty()))
}

/// Compares two versions by their numbers ("2.1.10" is newer than "2.1.9"; missing places count
/// as 0). With equal numbers a pre-release ("2.2.0-beta") is older than the release. None when
/// either isn't a version.
pub fn compare(a: &str, b: &str) -> Option<Ordering> {
    let ((a, a_pre), (b, b_pre)) = (parts(a)?, parts(b)?);
    let n = a.len().max(b.len());
    let at = |v: &[u64], i: usize| v.get(i).copied().unwrap_or(0);
    let nums = (0..n).map(|i| at(&a, i).cmp(&at(&b, i))).find(|o| o.is_ne()).unwrap_or(Ordering::Equal);
    // A suffix makes it older than the same numbers without one.
    Some(nums.then(b_pre.cmp(&a_pre)))
}

/// `a` is a newer version than `b`. False when either isn't a version.
pub fn newer(a: &str, b: &str) -> bool {
    compare(a, b) == Some(Ordering::Greater)
}

/// The version in `claude --version`'s output ("2.1.334 (Claude Code)" → "2.1.334").
pub fn version_of(output: &str) -> Option<String> {
    output
        .split_whitespace()
        .map(|w| w.trim_matches(|c: char| matches!(c, ',' | ';' | '(' | ')')))
        .find(|w| parts(w).is_some())
        .map(|w| w.strip_prefix('v').unwrap_or(w).to_owned())
}

/// The `"version"` in npm's record of the latest release.
pub fn latest_of(json: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let version = v.get("version")?.as_str()?;
    parts(version).is_some().then(|| version.to_owned())
}

/// A tab running `running` is behind the installed version: it is older, compared by number
/// (never just different, as the installed one may be the older after a downgrade). Unknown
/// versions are never behind.
pub fn outdated(running: Option<&str>, installed: Option<&str>) -> bool {
    matches!((running, installed), (Some(r), Some(i)) if newer(i, r))
}

/// "Claude Code <v> available": the newest release is newer than the installed one, and an
/// update that already ran didn't stop at the same installed version (a channel behind npm's
/// latest, say: `stuck_at` is what an update left installed while `latest` was out).
pub fn available<'a>(installed: Option<&str>, latest: Option<&'a str>, stuck_at: Option<&(String, String)>) -> Option<&'a str> {
    let (i, l) = (installed?, latest?);
    let stuck = stuck_at.is_some_and(|(at, was_latest)| at == i && was_latest == l);
    (newer(l, i) && !stuck).then_some(l)
}

/// A Claude tab's view, for the restart rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    Chat,
    Native,
}

/// Restart all: the outdated tabs `(id, busy)` split into those that restart now (idle) and those
/// the user is asked about (busy), each in the order given.
pub fn split(tabs: &[(u64, bool)]) -> (Vec<u64>, Vec<u64>) {
    let ids = |busy: bool| tabs.iter().filter(|t| t.1 == busy).map(|t| t.0).collect();
    (ids(false), ids(true))
}

/// With "Restart tabs automatically" on: may an outdated tab restart by itself now? A Chat-view
/// tab when nothing is under way (no turn, card or background work); a Native-view tab, where
/// throbac can't always tell Claude is mid-reply, only when it shows no sign of work and has
/// been quiet for `NATIVE_QUIET`.
pub fn auto_ok(view: View, busy: bool, quiet: Duration) -> bool {
    match view {
        View::Chat => !busy,
        View::Native => !busy && quiet >= NATIVE_QUIET,
    }
}

/// `claude update` failed: how to update by hand, from where `claude` is installed. The native
/// installer keeps it under `.local` (`~/.local/bin`, `~/.local/share/claude`); npm under a
/// `node_modules` or npm folder.
pub fn by_hand(claude_path: Option<&Path>) -> &'static str {
    let p = claude_path.map(|p| p.to_string_lossy().replace('\\', "/").to_lowercase()).unwrap_or_default();
    if p.contains("node_modules") || p.contains("/npm/") || p.ends_with(".cmd") {
        "Claude Code came from npm: run \"npm install -g @anthropic-ai/claude-code@latest\" in a terminal."
    } else if p.contains("/.local/") {
        "Claude Code came from its native installer: run \"claude update\" in a terminal, or install it again from claude.ai/install."
    } else {
        "Run \"claude update\" in a terminal. For an npm install: \"npm install -g @anthropic-ai/claude-code@latest\"."
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_by_number() {
        assert!(newer("2.1.10", "2.1.9"));
        assert!(newer("2.2.0", "2.1.334"));
        assert!(newer("3", "2.9.9"));
        assert!(!newer("2.1.334", "2.1.334"));
        assert!(!newer("2.1.9", "2.1.10"));
        assert_eq!(compare("2.1", "2.1.0"), Some(Ordering::Equal));
        assert_eq!(compare("v2.1.334", "2.1.334"), Some(Ordering::Equal));
        // A pre-release is older than its release, newer than the one before.
        assert!(newer("2.2.0", "2.2.0-beta.1"));
        assert!(newer("2.2.0-beta.1", "2.1.999"));
        assert_eq!(compare("2.2.0-beta.1", "2.2.0-rc.1"), Some(Ordering::Equal));
        assert_eq!(compare("next", "2.1.0"), None);
        assert!(!newer("", "2.1.0") && !newer("2.1.0", ""));
    }

    /// Real outputs, 2026-12-02: `claude --version` and npm's latest record (cut down).
    #[test]
    fn versions_from_claude_and_npm() {
        assert_eq!(version_of("2.1.334 (Claude Code)\n").as_deref(), Some("2.1.334"));
        assert_eq!(version_of("claude v2.1.334").as_deref(), Some("2.1.334"));
        assert_eq!(version_of("command not found"), None);
        assert_eq!(version_of(""), None);
        let npm = r#"{"bin":{"claude":"bin/claude.exe"},"name":"@anthropic-ai/claude-code","version":"2.1.334","dist":{"fileCount":7}}"#;
        assert_eq!(latest_of(npm).as_deref(), Some("2.1.334"));
        assert_eq!(latest_of(r#"{"error":"Not found"}"#), None);
        assert_eq!(latest_of(r#"{"version":"latest"}"#), None);
        assert_eq!(latest_of("<html>"), None);
    }

    #[test]
    fn outdated_only_when_older() {
        assert!(outdated(Some("2.1.332"), Some("2.1.334")));
        assert!(!outdated(Some("2.1.334"), Some("2.1.334")));
        assert!(!outdated(Some("2.1.335"), Some("2.1.334")), "a downgrade isn't an update");
        assert!(!outdated(None, Some("2.1.334")));
        assert!(!outdated(Some("2.1.332"), None));
    }

    #[test]
    fn available_until_an_update_stops_short() {
        assert_eq!(available(Some("2.1.332"), Some("2.1.334"), None), Some("2.1.334"));
        assert_eq!(available(Some("2.1.334"), Some("2.1.334"), None), None);
        assert_eq!(available(Some("2.1.335"), Some("2.1.334"), None), None, "ahead of npm");
        assert_eq!(available(None, Some("2.1.334"), None), None);
        // `claude update` ran and left 2.1.332 (its channel isn't at 2.1.334 yet): not offered again.
        let stuck = ("2.1.332".to_owned(), "2.1.334".to_owned());
        assert_eq!(available(Some("2.1.332"), Some("2.1.334"), Some(&stuck)), None);
        // A newer release than the one it stopped short of is offered.
        assert_eq!(available(Some("2.1.332"), Some("2.1.335"), Some(&stuck)), Some("2.1.335"));
    }

    #[test]
    fn restart_all_splits_idle_from_busy() {
        assert_eq!(split(&[(1, false), (2, true), (3, false), (4, true)]), (vec![1, 3], vec![2, 4]));
        assert_eq!(split(&[]), (vec![], vec![]));
        assert_eq!(split(&[(7, true)]), (vec![], vec![7]));
    }

    #[test]
    fn auto_restart_rules() {
        let min = |m: u64| Duration::from_secs(m * 60);
        assert!(auto_ok(View::Chat, false, Duration::ZERO), "an idle Chat tab, at once");
        assert!(!auto_ok(View::Chat, true, min(60)), "never mid-turn or with background work");
        assert!(auto_ok(View::Native, false, min(10)), "a Native tab quiet for 10 minutes");
        assert!(!auto_ok(View::Native, false, min(9)), "not before");
        assert!(!auto_ok(View::Native, true, min(60)), "nor while it shows work");
    }

    #[test]
    fn update_by_hand_names_the_install() {
        assert!(by_hand(Some(Path::new("/home/a/.local/bin/claude"))).contains("native installer"));
        assert!(by_hand(Some(Path::new(r"C:\Users\a\.local\bin\claude.exe"))).contains("native installer"));
        assert!(by_hand(Some(Path::new(r"C:\Users\a\AppData\Roaming\npm\claude.cmd"))).contains("npm install -g"));
        assert!(by_hand(Some(Path::new("/usr/lib/node_modules/@anthropic-ai/claude-code/cli.js"))).contains("came from npm"));
        assert!(by_hand(None).contains("claude update"));
    }
}
