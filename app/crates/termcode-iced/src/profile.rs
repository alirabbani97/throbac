//! Workspace profiles: presets for the kind of work a workspace does (Heavy for local models and
//! big builds, Research, Tasking for long unattended runs), setting its idle sleep, per-tab memory
//! limit, low-memory alert and shell history. A profile is picked in the workspace's menu or when it
//! is made; Standard is Settings as they are. Auto-continue, keeping the PC awake and sounds are the
//! same for every profile: Settings, unless a workspace override (its header or ⋯ menu) says
//! otherwise. Claude's model, effort, permission mode and view are never touched, and safe mode
//! after an unexpected close stays as it is for every profile.

use termcode_chat::tones;
use termcode_core::workspace::{Profile, Sound};

/// Research's shell scrollback, in lines (reading needs little; otherwise `termcode_core::SCROLLBACK`).
pub const RESEARCH_SCROLLBACK: usize = 2_000;
/// The per-tab memory limit, percent of RAM: Heavy's, and Research's and Tasking's (Standard: Settings').
pub const HEAVY_TAB: u32 = 90;
pub const LIGHT_TAB: u32 = 40;

/// Who a profile is for, in one line. With `bullets`, the one text every place shows it with
/// (the profile dialog, the New workspace form, Settings, the toast on a change).
pub fn who(p: Profile) -> &'static str {
    match p {
        Profile::Standard => "Everyday coding.",
        Profile::Heavy => "Local LLMs, image and video generation, other resource-heavy work.",
        Profile::Research => "Reading, exploring, long research sessions.",
        Profile::Tasking => "Long unattended jobs and AI automations.",
    }
}

/// What a profile sets, as short bullets.
pub fn bullets(p: Profile) -> &'static [&'static str] {
    match p {
        Profile::Standard => &["throbac's normal settings"],
        Profile::Heavy => &["Claude tabs never sleep", "A tab may use up to 90% of RAM", "Alert when memory runs low"],
        Profile::Research => &["Idle Claude tabs sleep after 10 min", "A tab may use up to 40% of RAM", "2,000 lines of shell history"],
        Profile::Tasking => &[
            "Claude tabs never sleep",
            "A tab may use up to 40% of RAM",
            "Sounds can be Always on (its sound button), even when muted in Settings",
        ],
    }
}

/// Minutes before an idle Chat tab sleeps (0 never): the profile's, else Settings' `global`.
pub fn sleep_minutes(p: Profile, global: u32) -> u32 {
    match p {
        Profile::Standard => global,
        Profile::Research => 10,
        Profile::Heavy | Profile::Tasking => 0,
    }
}

/// Auto-continue for a workspace's tabs: its override (`own`, its header or ⋯ menu), else Settings'
/// `global`, whatever its profile.
pub fn auto_continue(own: Option<bool>, global: bool) -> bool {
    own.unwrap_or(global)
}

/// What flipping the workspace's switch stores: the new value where it differs from Settings;
/// None (follow Settings again) where it matches, so the click always changes what shows.
pub fn auto_continue_flip(own: Option<bool>, global: bool) -> Option<bool> {
    let on = auto_continue(own, global);
    (on == global).then_some(!on)
}

/// The usage panel's auto-continue line for the shown workspace: its state ("Auto-continue
/// here: off"), and, when an override sets it, a dim note with Settings' value where it differs.
pub fn auto_continue_line(own: Option<bool>, global: bool) -> (String, Option<String>) {
    let word = |on: bool| if on { "on" } else { "off" };
    let on = auto_continue(own, global);
    let line = format!("Auto-continue here: {}", word(on));
    let note = own.map(|_| if on == global { "set here".to_owned() } else { format!("set here · Settings: {}", word(global)) });
    (line, note)
}

/// A tab's memory limit, percent of RAM: Heavy 90, Research and Tasking 40, Standard Settings'
/// `global`. Safe mode (`strict`) stays as built: Settings' for every profile.
pub fn tab_limit(p: Profile, global: u32, strict: bool) -> u32 {
    match p {
        _ if strict => global,
        Profile::Standard => global,
        Profile::Heavy => HEAVY_TAB,
        Profile::Research | Profile::Tasking => LIGHT_TAB,
    }
}

/// What a workspace's sounds come to (the header's sound button shows it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sounds {
    /// They play, as Settings say.
    On,
    /// None here: muted in this workspace or in Settings.
    Off,
    /// A Tasking workspace's finished and needs-you sounds, even when muted in Settings.
    Always,
}

/// A workspace's sounds from its sound button's `choice`, its profile and Settings' Mute
/// (`muted`). Its own Muted wins; then Always (Tasking only; elsewhere it counts as Follow); then
/// Settings.
pub fn sound(choice: Sound, p: Profile, muted: bool) -> Sounds {
    match choice {
        Sound::Muted => Sounds::Off,
        Sound::Always if p == Profile::Tasking => Sounds::Always,
        _ if muted => Sounds::Off,
        _ => Sounds::On,
    }
}

/// Whether a workspace's sounds play (`sound` isn't Off).
pub fn plays(choice: Sound, p: Profile, muted: bool) -> bool {
    sound(choice, p, muted) != Sounds::Off
}

/// A tab's alerts: the sound settings it uses, and whether it is quiet (no sounds at all).
#[derive(Debug, Clone, PartialEq)]
pub struct Alerts {
    pub settings: tones::Settings,
    /// No sounds (muted in its workspace), while its marks, notices and desktop
    /// notifications stay as Settings have them.
    pub quiet: bool,
}

impl Alerts {
    /// The settings sounds play with: muted when quiet.
    pub fn audible(&self) -> tones::Settings {
        tones::Settings { mute: self.settings.mute || self.quiet, ..self.settings.clone() }
    }
}

/// A tab's alerts in a workspace with profile `p` and sound button `choice`, from Settings'
/// `global`. Always (Tasking): the finished and needs-you alerts on (not muted, the finished
/// chime, every kind of request); desktop notifications stay as set. Off: quiet. Else: as
/// Settings.
pub fn alerts(p: Profile, choice: Sound, global: &tones::Settings) -> Alerts {
    let sounds = sound(choice, p, global.mute);
    let settings = match sounds {
        Sounds::Always => tones::Settings { mute: false, done_chime: true, events: tones::Event::ALL.to_vec(), ..global.clone() },
        _ => global.clone(),
    };
    Alerts { settings, quiet: sounds == Sounds::Off }
}

/// Heavy: a sound and a desktop notification when free memory runs low (elsewhere, the notice
/// alone).
pub fn ram_alert(p: Profile) -> bool {
    p == Profile::Heavy
}

/// Lines of scrollback its shells keep; None: the default.
pub fn scrollback(p: Profile) -> Option<usize> {
    (p == Profile::Research).then_some(RESEARCH_SCROLLBACK)
}

/// A few words on what a profile is for, shown above its column in the profiles table.
pub fn tags(p: Profile) -> &'static [&'static str] {
    match p {
        Profile::Standard => &["Everyday coding"],
        Profile::Heavy => &["Local LLMs", "Image & video"],
        Profile::Research => &["Reading", "Exploring"],
        Profile::Tasking => &["Unattended jobs", "Automations"],
    }
}

/// Settings' own values, which Standard (and some cells of the others) follow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Globals {
    /// Idle sleep in minutes (0 never).
    pub sleep: u32,
    /// The per-tab memory limit, percent of RAM.
    pub tab: u32,
}

impl Globals {
    /// The values in Settings now.
    pub fn of(c: &termcode_chat::settings::Settings) -> Globals {
        Globals { sleep: c.sleep_minutes(), tab: c.memory_guard.tab }
    }
}

/// A cell of the profiles table: its words, and whether they come from Settings.
pub type Cell = (String, bool);

/// The profiles table: one row per setting a profile changes, with its value under each profile
/// (in `Profile::ALL` order). Worked out from the same functions the app runs on, so the table
/// can't drift from what a profile does.
pub fn table(g: Globals) -> Vec<(&'static str, [Cell; 4])> {
    let per = |f: &dyn Fn(Profile) -> Cell| Profile::ALL.map(f);
    vec![
        (
            "Idle Claude tabs sleep",
            per(&|p| {
                let m = sleep_minutes(p, g.sleep);
                (if m == 0 { "Never".to_owned() } else { format!("After {m} min") }, p.is_standard())
            }),
        ),
        ("Per-tab memory limit", per(&|p| (format!("{}% of RAM", tab_limit(p, g.tab, false)), p.is_standard()))),
        ("Low memory", per(&|p| (if ram_alert(p) { "Sound and notification" } else { "Notice" }.to_owned(), false))),
        ("Shell history", per(&|p| (format!("{} lines", thousands(scrollback(p).unwrap_or(termcode_core::SCROLLBACK))), false))),
    ]
}

/// 10000 → "10,000".
fn thousands(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use Profile::*;

    #[test]
    fn table_follows_the_rules() {
        let g = Globals { sleep: 0, tab: 50 };
        let t = table(g);
        let row = |name: &str| t.iter().find(|r| r.0 == name).unwrap().1.clone();
        let words = |name: &str| row(name).map(|c| c.0);
        assert_eq!(words("Idle Claude tabs sleep"), ["Never", "Never", "After 10 min", "Never"]);
        assert!(row("Idle Claude tabs sleep")[0].1 && !row("Idle Claude tabs sleep")[1].1, "only Standard follows Settings");
        assert_eq!(words("Per-tab memory limit"), ["50% of RAM", "90% of RAM", "40% of RAM", "40% of RAM"]);
        assert_eq!(words("Shell history"), ["10,000 lines", "10,000 lines", "2,000 lines", "10,000 lines"]);
        // The same for every profile: not rows.
        assert!(t.iter().all(|r| !["Auto-continue after limits", "Keeps the PC awake", "Sounds"].contains(&r.0)));
        assert_eq!(table(Globals { sleep: 15, tab: 30 })[0].1[0].0, "After 15 min");
        for p in Profile::ALL {
            assert!(!tags(p).is_empty());
        }
    }

    #[test]
    fn idle_sleep() {
        // Standard follows Settings; the others set theirs, whatever Settings says.
        assert_eq!([0, 15, 60].map(|g| sleep_minutes(Standard, g)), [0, 15, 60]);
        assert_eq!([0, 15, 60].map(|g| sleep_minutes(Heavy, g)), [0; 3], "heavy work: never");
        assert_eq!([0, 15, 60].map(|g| sleep_minutes(Research, g)), [10; 3]);
        assert_eq!([0, 15, 60].map(|g| sleep_minutes(Tasking, g)), [0; 3], "never");
    }

    #[test]
    fn auto_continue_override() {
        // The workspace override wins; else Settings, for every profile.
        for g in [true, false] {
            assert!(auto_continue(Some(true), g) && !auto_continue(Some(false), g));
            assert_eq!(auto_continue(None, g), g);
            for own in [None, Some(true), Some(false)] {
                assert_ne!(auto_continue(auto_continue_flip(own, g), g), auto_continue(own, g), "{g} {own:?}");
                assert!(auto_continue_line(own, g).0.ends_with(if auto_continue(own, g) { ": on" } else { ": off" }));
            }
        }
        assert_eq!(auto_continue_flip(None, true), Some(false));
        assert_eq!(auto_continue_flip(Some(false), true), None, "back to Settings");
        assert_eq!(auto_continue_line(None, true), ("Auto-continue here: on".to_owned(), None), "follows Settings: no note");
        assert_eq!(auto_continue_line(Some(false), true).1.as_deref(), Some("set here · Settings: on"));
        assert_eq!(auto_continue_line(Some(true), true).1.as_deref(), Some("set here"));
    }

    #[test]
    fn guard_tab_limit() {
        assert_eq!(Profile::ALL.map(|p| tab_limit(p, 50, false)), [50, HEAVY_TAB, LIGHT_TAB, LIGHT_TAB]);
        assert_eq!(Profile::ALL.map(|p| tab_limit(p, 50, true)), [50; 4], "safe mode stays as built");
    }

    #[test]
    fn workspace_sound() {
        use Sound::*;
        use Sounds::{Always as AlwaysOn, Off, On};
        // Follow: Settings' Mute wins, for every profile.
        for p in Profile::ALL {
            assert_eq!(sound(Follow, p, false), On, "{p}");
            assert_eq!(sound(Follow, p, true), Off, "{p}");
        }
        // Muted: none, whatever Settings say.
        for p in Profile::ALL {
            for m in [true, false] {
                assert_eq!(sound(Muted, p, m), Off, "{p} {m}");
            }
        }
        // Always: only in Tasking, where it beats Settings' Mute; elsewhere it is Follow.
        assert_eq!(sound(Always, Tasking, true), AlwaysOn);
        assert_eq!(sound(Always, Tasking, false), AlwaysOn);
        for p in [Standard, Heavy, Research] {
            for m in [true, false] {
                assert_eq!(sound(Always, p, m), sound(Follow, p, m), "{p} {m}");
            }
        }
        for p in Profile::ALL {
            for c in [Follow, Muted, Always] {
                for m in [true, false] {
                    assert_eq!(plays(c, p, m), sound(c, p, m) != Off);
                }
            }
        }
    }

    #[test]
    fn tab_alerts() {
        let global = tones::Settings { mute: true, done_chime: false, events: vec![tones::Event::Plan], ..tones::Settings::default() };
        let a = alerts(Standard, Sound::Follow, &global);
        assert_eq!(a.settings, global);
        assert_eq!(alerts(Heavy, Sound::Follow, &global).settings, global);
        // Tasking follows Settings until its sound button says Always.
        let t = alerts(Tasking, Sound::Follow, &global);
        assert_eq!(t.settings, global);
        assert!(t.audible().mute);
        let t = alerts(Tasking, Sound::Always, &global);
        assert!(!t.settings.mute && t.settings.done_chime && t.settings.events == tones::Event::ALL && !t.quiet);
        assert_eq!(t.settings.desktop, global.desktop, "notifications as set");
        assert!(!t.audible().mute);
        // Always outside Tasking is Follow.
        assert_eq!(alerts(Standard, Sound::Always, &global).settings, global);
        let loud = tones::Settings { mute: false, ..tones::Settings::default() };
        assert!(!alerts(Research, Sound::Follow, &loud).quiet, "Research plays sounds too");
        // Muted here: quiet, so the finished notification still follows Settings' chime rule.
        let m = alerts(Standard, Sound::Muted, &loud);
        assert!(m.quiet && !m.settings.mute && m.audible().mute);
        assert!(!alerts(Standard, Sound::Follow, &loud).quiet);
    }

    #[test]
    fn alert_and_history() {
        assert_eq!(Profile::ALL.map(ram_alert), [false, true, false, false]);
        assert_eq!(Profile::ALL.map(scrollback), [None, None, Some(RESEARCH_SCROLLBACK), None]);
        assert!(Profile::ALL.iter().all(|&p| who(p).ends_with('.') && !bullets(p).is_empty()));
    }
}
