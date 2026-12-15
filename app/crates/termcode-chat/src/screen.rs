//! Claude Code commands that need its screen: machine mode (the Chat view) doesn't run them,
//! and typed there they would go to the model as text. Global ones open a fresh screen-mode
//! Claude in a pop-up; ones that act on the conversation run in the tab's Native view; a few
//! mean nothing in throbac.
use serde_json::Value;

use crate::picker::Command;

/// Where a screen-only command runs from the Chat view.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    /// A new screen-mode Claude in a pop-up, in the tab's folder; the chat is untouched.
    Popup,
    /// This conversation in the Native view (the tab switches, same session).
    Native,
    /// Meaningless in throbac's Chat view: why, and what to use instead.
    NotHere(&'static str),
}

impl Kind {
    /// The `/` menu's tag.
    pub fn tag(self) -> &'static str {
        match self {
            Kind::Popup => "pop-up",
            Kind::Native => "native view",
            Kind::NotHere(_) => "n/a",
        }
    }
}

/// One of Claude Code's screen-only commands.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cmd {
    pub name: &'static str,
    pub aliases: &'static [&'static str],
    pub description: &'static str,
    pub kind: Kind,
}

const fn cmd(name: &'static str, aliases: &'static [&'static str], description: &'static str, kind: Kind) -> Cmd {
    Cmd { name, aliases, description, kind }
}

use Kind::{Native, NotHere, Popup};

/// Claude Code's commands that need its screen (2.1.330). A command machine mode lists itself
/// (its initialize answer), unless it is in `terminal_slash_commands` or `SUMMARY_ONLY`, runs
/// there instead.
pub const COMMANDS: &[Cmd] = &[
    // Global: they don't touch the conversation.
    cmd("login", &[], "Sign in to your Anthropic account", Popup),
    cmd("logout", &[], "Sign out of your Anthropic account", Popup),
    cmd("doctor", &["checkup"], "Check Claude Code's install and setup", Popup),
    cmd("plugin", &[], "Manage plugins and marketplaces", Popup),
    cmd("permissions", &["allowed-tools"], "Allow and deny rules for tools", Popup),
    cmd("hooks", &[], "Hooks that run on tool events", Popup),
    cmd("memory", &[], "Edit Claude's memory files", Popup),
    cmd("statusline", &[], "Set up Claude Code's own status line", Popup),
    cmd("privacy-settings", &[], "Your privacy settings", Popup),
    cmd("install-github-app", &[], "Set up Claude GitHub Actions for a repository", Popup),
    cmd("install-slack-app", &[], "Install the Claude Slack app", Popup),
    cmd("mobile", &["ios", "android"], "A QR code for the Claude mobile app", Popup),
    cmd("upgrade", &[], "Upgrade your plan for higher limits", Popup),
    cmd("release-notes", &[], "Claude Code's release notes", Popup),
    cmd("keybindings", &[], "Claude Code's keybindings file", Popup),
    cmd("ide", &[], "IDE integrations and their status", Popup),
    cmd("chrome", &[], "Claude in Chrome settings", Popup),
    cmd("remote-env", &[], "The default remote environment for teleport", Popup),
    cmd("web-setup", &[], "Connect GitHub for Claude Code on the web", Popup),
    cmd("setup-bedrock", &[], "Set up Amazon Bedrock", Popup),
    cmd("setup-vertex", &[], "Set up Google Vertex AI", Popup),
    cmd("skills", &[], "The skills Claude can use", Popup),
    cmd("powerup", &[], "Discover Claude Code features", Popup),
    cmd("feedback", &[], "Send feedback about Claude Code", Popup),
    cmd("bug", &["share"], "Report a bug in Claude Code", Popup),
    cmd("passes", &[], "Share a free week of Claude Code", Popup),
    cmd("stickers", &[], "Order Claude Code stickers", Popup),
    cmd("reload-plugins", &[], "Activate pending plugin changes", Popup),
    cmd("mcp", &[], "Manage MCP servers", Popup),
    cmd("config", &["settings"], "Claude Code's settings", Popup),
    // They act on this conversation.
    cmd("export", &[], "Export the conversation to a file or the clipboard", Native),
    cmd("copy", &[], "Copy Claude's last reply", Native),
    cmd("status", &[], "Version, model, account and connections", Native),
    cmd("add-dir", &[], "Add a working folder", Native),
    cmd("cd", &[], "Change the working folder", Native),
    cmd("branch", &[], "Branch the conversation here", Native),
    cmd("fork", &[], "Fork the conversation into a new session", Native),
    cmd("background", &["bg"], "Send the running work to the background", Native),
    cmd("tasks", &["bashes"], "Background tasks", Native),
    cmd("subtask", &[], "Run a subtask from this conversation", Native),
    cmd("stop", &[], "Stop the running work", Native),
    cmd("teleport", &["tp"], "Bring a Claude Code on the web session here", Native),
    cmd("desktop", &["app"], "Continue this session in the desktop app", Native),
    cmd("diff", &[], "Changes made in this session", Native),
    cmd("voice", &[], "Talk to Claude (hold Space)", Native),
    cmd("sandbox", &[], "Sandbox for shell commands", Native),
    cmd("help", &[], "Claude Code's help and shortcuts", Native),
    cmd("artifacts", &[], "This session's artifacts", Native),
    cmd("workflows", &[], "Workflows", Native),
    cmd("restart", &["update"], "Restart Claude Code (updated)", Native),
    cmd("focus", &[], "Focus view: just your prompt and the reply", Native),
    cmd("color", &[], "The prompt bar's colour for this session", Native),
    // Meaningless in throbac's Chat view.
    cmd(
        "tui",
        &[],
        "throbac draws the chat; the Native view shows Claude's own screen",
        NotHere("throbac draws the chat; Ctrl+Shift+M shows Claude's own screen."),
    ),
    cmd("scroll-speed", &[], "throbac scrolls the chat itself", NotHere("throbac scrolls the chat itself.")),
    cmd(
        "terminal-setup",
        &[],
        "throbac's input already takes Shift+Enter",
        NotHere("throbac's input already takes Shift+Enter for a new line."),
    ),
    cmd("theme", &[], "throbac has its own: Settings → General", NotHere("throbac has its own: Settings → General.")),
    cmd(
        "vim",
        &[],
        "The Chat view's input has no vim mode",
        NotHere("The Chat view's input has no vim mode; the Native view (Ctrl+Shift+M) has Claude's."),
    ),
    cmd("exit", &["quit"], "Close the tab instead", NotHere("Close the tab instead (Ctrl+Shift+W).")),
];

/// Commands machine mode lists but that only Claude's own screen does properly: /mcp answers
/// with a one-line summary ("14 MCP servers: 5 connected … Use `/mcp` in the terminal for
/// details", 2.1.332), and /config's settings (the default permission mode among them) are a
/// screen of their own. Bare, they open in the pop-up; with arguments (`/mcp reconnect all`)
/// machine mode runs them on this session (the caller checks the arguments).
pub const SUMMARY_ONLY: &[&str] = &["mcp", "config"];

/// `terminal_slash_commands` as Claude Code 2.1.327–2.1.330 sent it, for a tab that hasn't had
/// its init yet (machine mode sends init with the first prompt's answer).
pub const TERMINAL_DEFAULT: [&str; 4] = ["doctor", "color", "focus", "reload-plugins"];

/// Machine mode's own commands from its initialize answer: (name or alias, the command's name).
pub fn machine_names(init: &Value) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for c in init["commands"].as_array().into_iter().flatten() {
        let Some(name) = c["name"].as_str() else { continue };
        out.push((name.to_owned(), name.to_owned()));
        for a in c["aliases"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            out.push((a.to_owned(), name.to_owned()));
        }
    }
    out
}

/// What the Chat view knows when it classifies a command.
pub struct Known<'a> {
    /// throbac's own commands and the user's aliases: they win over everything.
    pub own: &'a [&'a str],
    /// `machine_names`.
    pub machine: &'a [(String, String)],
    /// `terminal_slash_commands` (or `TERMINAL_DEFAULT` until known).
    pub terminal: &'a [String],
}

/// A command the Chat view catches: its name (an alias resolved) and where it runs.
#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub name: String,
    pub description: String,
    pub kind: Kind,
}

/// What `/name` typed in the Chat view is. None: not caught (throbac's own, one machine mode
/// runs, or unknown: it goes to Claude as typed). A screen-only one machine mode lists in
/// `terminal_slash_commands` but not in this table runs in the Native view.
pub fn classify(name: &str, k: &Known) -> Option<Hit> {
    if k.own.contains(&name) {
        return None;
    }
    let entry = COMMANDS.iter().find(|c| c.name == name || c.aliases.contains(&name));
    let screen = |n: &str| k.terminal.iter().any(|t| t == n) || SUMMARY_ONLY.contains(&n);
    // Machine mode runs it (by name or alias), unless it says it needs a screen.
    let machine = |n: &str| k.machine.iter().any(|(key, real)| key == n && !screen(real));
    if machine(name) || entry.is_some_and(|e| machine(e.name)) {
        return None;
    }
    if let Some(e) = entry {
        return Some(Hit { name: e.name.to_owned(), description: e.description.to_owned(), kind: e.kind });
    }
    let real = k.machine.iter().find(|(key, _)| key == name).map_or(name, |(_, real)| real.as_str());
    screen(real).then(|| Hit { name: real.to_owned(), description: String::new(), kind: Kind::Native })
}

/// The `/` menu's Claude commands: machine mode's, those it lists but can't run tagged with
/// where they run, then the rest of the table not shadowed by a working command.
pub fn menu(claude: Vec<Command>, k: &Known) -> Vec<Command> {
    let mut out: Vec<Command> = claude
        .into_iter()
        .map(|mut c| {
            if let Some(hit) = classify(&c.name, k) {
                c.tag = Some(hit.kind.tag().to_owned());
                if !hit.description.is_empty() {
                    c.description = hit.description;
                }
            }
            c
        })
        .collect();
    for e in COMMANDS {
        if out.iter().any(|c| c.name == e.name) {
            continue;
        }
        if let Some(hit) = classify(e.name, k) {
            out.push(Command { name: hit.name, description: hit.description, tag: Some(hit.kind.tag().to_owned()) });
        }
    }
    out
}

/// `/name args` typed at the start of a message: the name (without the slash) and the rest,
/// trimmed. None when the message isn't a command.
pub fn split(draft: &str) -> Option<(&str, &str)> {
    let rest = draft.trim().strip_prefix('/')?;
    let (name, args) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    (!name.is_empty()).then(|| (name, args.trim()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn machine() -> Vec<(String, String)> {
        // As 2.1.330 answers initialize: doctor and color listed (and in terminal_slash_commands),
        // config and mcp working, clear with aliases.
        machine_names(&serde_json::json!({"commands": [
            {"name": "doctor", "aliases": ["checkup"]},
            {"name": "color"},
            {"name": "config", "aliases": ["settings"]},
            {"name": "mcp"},
            {"name": "clear", "aliases": ["reset", "new"]},
            {"name": "lint-fix"},
        ]}))
    }

    fn kind(name: &str, own: &[&str], terminal: &[&str]) -> Option<(String, Kind)> {
        let terminal: Vec<String> = terminal.iter().map(|t| t.to_string()).collect();
        classify(name, &Known { own, machine: &machine(), terminal: &terminal }).map(|h| (h.name, h.kind))
    }

    #[test]
    fn classification() {
        let t = &TERMINAL_DEFAULT;
        let hit = |n: &str, k: Kind| Some((n.to_owned(), k));
        // Machine mode's working commands (and their aliases) win over the table.
        assert_eq!(kind("clear", &[], t), None);
        // ... unless only Claude's screen does them properly: /mcp and /config (and its alias).
        assert_eq!(kind("mcp", &[], t), hit("mcp", Popup));
        assert_eq!(kind("config", &[], t), hit("config", Popup));
        assert_eq!(kind("settings", &[], t), hit("config", Popup));
        assert_eq!(kind("new", &[], t), None);
        assert_eq!(kind("lint-fix", &[], t), None);
        // ... unless they're in terminal_slash_commands: the table says where they go.
        assert_eq!(kind("doctor", &[], t), hit("doctor", Popup));
        assert_eq!(kind("checkup", &[], t), hit("doctor", Popup));
        assert_eq!(kind("color", &[], t), hit("color", Native));
        // A terminal-only command the table doesn't know runs in the Native view.
        assert_eq!(kind("lint-fix", &[], &["lint-fix"]), hit("lint-fix", Native));
        // With a terminal list that no longer has doctor, machine mode runs it.
        assert_eq!(kind("doctor", &[], &["color"]), None);
        assert_eq!(kind("checkup", &[], &["color"]), None);
        // Aliases resolve.
        assert_eq!(kind("allowed-tools", &[], t), hit("permissions", Popup));
        assert_eq!(kind("bg", &[], t), hit("background", Native));
        assert_eq!(kind("bashes", &[], t), hit("tasks", Native));
        assert_eq!(kind("tp", &[], t), hit("teleport", Native));
        assert_eq!(kind("ios", &[], t), hit("mobile", Popup));
        assert_eq!(kind("quit", &[], t), Some(("exit".to_owned(), NotHere("Close the tab instead (Ctrl+Shift+W)."))));
        assert!(matches!(kind("theme", &[], t), Some((_, NotHere(h))) if h.contains("Settings → General")));
        assert_eq!(kind("login", &[], t), hit("login", Popup));
        assert_eq!(kind("export", &[], t), hit("export", Native));
        // throbac's own commands and aliases win over everything.
        assert_eq!(kind("status", &["status"], t), None);
        assert_eq!(kind("doctor", &["doctor"], t), None);
        // Unknown: not caught.
        assert_eq!(kind("nonsense", &[], t), None);
        // Before init: the default terminal list; with no list at all, machine-listed wins.
        assert_eq!(kind("doctor", &[], &[]), None);
        assert_eq!(kind("login", &[], &[]), hit("login", Popup));
    }

    #[test]
    fn menu_tags() {
        let terminal: Vec<String> = TERMINAL_DEFAULT.iter().map(|t| t.to_string()).collect();
        let m = machine();
        let k = Known { own: &["status"], machine: &m, terminal: &terminal };
        let c = |n: &str| Command { name: n.into(), description: format!("{n} from Claude"), tag: None };
        let all = menu(vec![c("clear"), c("doctor"), c("config"), c("color")], &k);
        let tag = |n: &str| all.iter().find(|c| c.name == n).map(|c| c.tag.clone());
        assert_eq!(tag("clear"), Some(None));
        assert_eq!(tag("config"), Some(Some("pop-up".into())), "Claude's settings screen");
        assert_eq!(tag("doctor"), Some(Some("pop-up".into())));
        assert_eq!(tag("color"), Some(Some("native view".into())));
        assert_eq!(tag("login"), Some(Some("pop-up".into())));
        assert_eq!(tag("export"), Some(Some("native view".into())));
        assert_eq!(tag("theme"), Some(Some("n/a".into())));
        assert_eq!(tag("status"), None, "throbac's own wins");
        assert_eq!(tag("mcp"), Some(Some("pop-up".into())), "machine mode only sums it up");
        assert_eq!(all.iter().filter(|c| c.name == "doctor").count(), 1, "listed once");
        assert!(all.iter().all(|c| c.name != "checkup"), "aliases aren't rows");
        assert_eq!(all.iter().find(|c| c.name == "doctor").unwrap().description, "Check Claude Code's install and setup");
        assert_eq!(&all[..4].iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), &["clear", "doctor", "config", "color"]);
    }

    #[test]
    fn splits_a_command() {
        assert_eq!(split("/rc"), Some(("rc", "")));
        assert_eq!(split("  /remote-control  my laptop \n"), Some(("remote-control", "my laptop")));
        assert_eq!(split("/export\nnotes.md"), Some(("export", "notes.md")));
        assert_eq!(split("rc"), None);
        assert_eq!(split("/"), None);
        assert_eq!(split("/ rc"), None);
    }
}
