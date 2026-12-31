//! Is a tab busy, and why: the one answer every "are tabs busy?" check uses (restarting
//! throbac into an update, closing a tab, restarting Claude tabs on a new Claude Code). The app
//! gathers a tab's facts (`Facts`); `classify` turns them into reasons, empty when the tab is
//! idle. Each reason says what restarting or closing the tab would interrupt.

/// What a running tab is doing, as the app sees it.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum Facts {
    /// Not running, or nothing throbac can read (a stopped tab, a sleeping Chat tab).
    #[default]
    Nothing,
    /// A Chat-view Claude.
    Chat {
        /// Claude is on a turn (`Status::Working`).
        working: bool,
        /// A card or request waits for the user (`Status::Waiting`, a card shown).
        waiting: bool,
        /// Background tasks still running: commands (Bash, PowerShell), and the others
        /// (subagents and anything Claude Code didn't name).
        commands: usize,
        others: usize,
    },
    /// A Native-view Claude: its hooks say it waits for the user; its title (Claude Code puts a
    /// spinner before it while busy, ✳ when idle) says working, idle or nothing.
    Native { needs_you: bool, title: Title },
    /// A shell: the command running in the foreground (its name), if any.
    Shell { job: Option<String> },
}

/// What a Native-view Claude's terminal title says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Title {
    /// ◐ / ◑ before the title.
    Working,
    /// ✳ before the title.
    Idle,
    /// Neither (Claude Code set none): throbac can't tell.
    #[default]
    Unknown,
}

impl Title {
    pub fn of(title: &str) -> Title {
        match title.chars().next() {
            Some('\u{25D0}' | '\u{25D1}' | '\u{25D2}' | '\u{25D3}') => Title::Working,
            Some('\u{2733}') => Title::Idle,
            _ => Title::Unknown,
        }
    }
}

/// Why a tab counts as busy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Why {
    /// Claude is on a turn.
    Replying,
    /// A permission, question or plan waits for the user.
    WaitingForYou,
    /// Background commands Claude started (restarting stops them).
    Commands(usize),
    /// Other background tasks (subagents).
    Tasks(usize),
    /// A Native-view Claude whose title shows it working.
    NativeReplying,
    /// A Native-view Claude waiting on the user.
    NativeWaiting,
    /// A shell running a command (its name when known).
    Command(Option<String>),
    /// The same in the tab's split shell.
    Split(Option<String>),
}

impl Why {
    /// "replying", "waiting for you", "2 background commands".
    pub fn label(&self) -> String {
        let n = |k: usize, one: &str, many: &str| format!("{k} {}", if k == 1 { one } else { many });
        match self {
            Why::Replying => "replying".into(),
            Why::WaitingForYou => "waiting for you".into(),
            Why::Commands(k) => n(*k, "background command", "background commands"),
            Why::Tasks(k) => n(*k, "background task", "background tasks"),
            Why::NativeReplying => "Native view: replying".into(),
            Why::NativeWaiting => "Native view: waiting for you".into(),
            Why::Command(Some(c)) => format!("running {c}"),
            Why::Command(None) => "running a command".into(),
            Why::Split(Some(c)) => format!("split shell: running {c}"),
            Why::Split(None) => "split shell: running a command".into(),
        }
    }

    /// Claude is what's busy, not a shell's command.
    pub fn is_claude(&self) -> bool {
        !matches!(self, Why::Command(_) | Why::Split(_))
    }
}

/// The reasons a tab is busy; empty when it's idle. Only what throbac can see counts: a
/// Native-view Claude counts only when its hooks or title say so (its screen redraws for its
/// status line every few seconds, so output alone means nothing).
pub fn classify(f: &Facts) -> Vec<Why> {
    let mut why = Vec::new();
    match f {
        Facts::Nothing => {}
        Facts::Chat { working, waiting, commands, others } => {
            if *waiting {
                why.push(Why::WaitingForYou);
            } else if *working {
                why.push(Why::Replying);
            }
            if *commands > 0 {
                why.push(Why::Commands(*commands));
            }
            if *others > 0 {
                why.push(Why::Tasks(*others));
            }
        }
        Facts::Native { needs_you, title } => {
            if *needs_you {
                why.push(Why::NativeWaiting);
            } else if *title == Title::Working {
                why.push(Why::NativeReplying);
            }
        }
        Facts::Shell { job: Some(name) } if name.is_empty() => why.push(Why::Command(None)),
        Facts::Shell { job: Some(name) } => why.push(Why::Command(Some(name.clone()))),
        Facts::Shell { job: None } => {}
    }
    why
}

/// A tab's own reasons, and the command its split shell runs (as `Facts::Shell`'s).
pub fn with_split(mut own: Vec<Why>, job: Option<String>) -> Vec<Why> {
    own.extend(job.map(|name| Why::Split((!name.is_empty()).then_some(name))));
    own
}

/// The reasons as one line: "replying · 2 background commands".
pub fn line(why: &[Why]) -> String {
    why.iter().map(Why::label).collect::<Vec<_>>().join(" · ")
}

/// A background task's kind (`local_bash`, `local_agent`, …) is a command's.
pub fn is_command(kind: Option<&str>) -> bool {
    kind.is_some_and(|k| {
        let k = k.to_ascii_lowercase();
        k.contains("bash") || k.contains("shell")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chat(working: bool, waiting: bool, commands: usize, others: usize) -> Facts {
        Facts::Chat { working, waiting, commands, others }
    }

    #[test]
    fn chat_tabs() {
        assert_eq!(classify(&chat(false, false, 0, 0)), []);
        assert_eq!(classify(&chat(true, false, 0, 0)), [Why::Replying]);
        assert_eq!(classify(&chat(true, true, 0, 0)), [Why::WaitingForYou], "a card while working is waiting for you");
        assert_eq!(classify(&chat(false, false, 2, 1)), [Why::Commands(2), Why::Tasks(1)]);
        assert_eq!(line(&classify(&chat(true, false, 2, 0))), "replying · 2 background commands");
        assert_eq!(line(&classify(&chat(false, false, 1, 0))), "1 background command");
    }

    /// A Native tab is busy only by its hooks or its title; an idle or silent title isn't.
    #[test]
    fn native_tabs() {
        let native = |needs_you, title| classify(&Facts::Native { needs_you, title });
        assert_eq!(native(false, Title::Idle), []);
        assert_eq!(native(false, Title::Unknown), [], "no title: nothing to go on, so not busy");
        assert_eq!(native(false, Title::Working), [Why::NativeReplying]);
        assert_eq!(native(true, Title::Idle), [Why::NativeWaiting]);
        assert_eq!(Title::of("◐ Fixing the parser"), Title::Working);
        assert_eq!(Title::of("◑ x"), Title::Working);
        assert_eq!(Title::of("✳ Fixing the parser"), Title::Idle);
        assert_eq!(Title::of("claude"), Title::Unknown);
        assert_eq!(Title::of(""), Title::Unknown);
    }

    #[test]
    fn shells_and_nothing() {
        assert_eq!(classify(&Facts::Nothing), []);
        assert_eq!(classify(&Facts::Shell { job: None }), []);
        assert_eq!(classify(&Facts::Shell { job: Some("npm".into()) }), [Why::Command(Some("npm".into()))]);
        assert_eq!(line(&classify(&Facts::Shell { job: Some(String::new()) })), "running a command");
    }

    /// A command in the split makes an idle tab busy, and adds to a busy one's reasons.
    #[test]
    fn split_shells() {
        assert_eq!(with_split(vec![], None), []);
        assert_eq!(line(&with_split(vec![], Some("npm".into()))), "split shell: running npm");
        assert_eq!(line(&with_split(vec![Why::Replying], Some(String::new()))), "replying · split shell: running a command");
        assert!(Why::Replying.is_claude() && !Why::Split(None).is_claude() && !Why::Command(None).is_claude());
    }

    #[test]
    fn task_kinds() {
        assert!(is_command(Some("local_bash")) && is_command(Some("PowerShell")));
        assert!(!is_command(Some("local_agent")) && !is_command(None));
    }
}
