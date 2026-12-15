//! Workspace profiles (agreed with the user 2026-12-02: "some preset workspace profiles like if LLM
//! or heavy processes, Research mode, Tasking, which will set resource and monitoring profiles on
//! each workspace and other feature like auto-continue on the tasking one"). A profile is a preset
//! bundle of a workspace's settings, picked in its menu or when it is made; Standard is Settings as
//! they are. Each setting is worked out here, in one small function: a workspace's own switch (its
//! menu) wins over its profile, and its profile over Settings. Claude's model, effort, permission
//! mode and view are never touched, and safe mode after an unexpected close stays as it is for
//! every profile.

use termcode_chat::tones;
use termcode_core::workspace::{Profile, Sound};

/// Heavy's shell scrollback, in lines (noisy model logs; otherwise `termcode_core::SCROLLBACK`).
pub const HEAVY_SCROLLBACK: usize = 2_000;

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
        Profile::Heavy => &[
            "Idle Claude tabs sleep after 5 min",
            "No per-tab memory limit",
            "Alert when memory runs low",
            "Keeps the PC awake",
            "No auto-continue",
            "2,000 lines of shell history",
        ],
        Profile::Research => &["Idle Claude tabs sleep after 10 min", "No sounds", "No auto-continue"],
        Profile::Tasking => &[
            "Claude tabs never sleep",
            "Auto-continue after usage limits",
            "Keeps the PC awake",
            "Finished / needs-you alerts (follow Settings' Mute unless set to Always on)",
        ],
    }
}

/// Minutes before an idle Chat tab sleeps (0 never): the profile's, else Settings' `global`.
pub fn sleep_minutes(p: Profile, global: u32) -> u32 {
    match p {
        Profile::Standard => global,
        Profile::Heavy => 5,
        Profile::Research => 10,
        Profile::Tasking => 0,
    }
}

/// Auto-continue where a workspace's menu hasn't set it: the profile's, else Settings' `global`.
pub fn auto_continue_default(p: Profile, global: bool) -> bool {
    match p {
        Profile::Standard => global,
        Profile::Heavy | Profile::Research => false,
        Profile::Tasking => true,
    }
}

/// Auto-continue for a workspace's tabs: its own switch (`own`, from its menu), else its default.
pub fn auto_continue(p: Profile, own: Option<bool>, global: bool) -> bool {
    own.unwrap_or_else(|| auto_continue_default(p, global))
}

/// The workspace menu's switch: what flipping it stores. The new value only where it differs
/// from the workspace's default; None (follow the default) where it matches.
pub fn auto_continue_flip(p: Profile, own: Option<bool>, global: bool) -> Option<bool> {
    let on = auto_continue(p, own, global);
    // Flipping away from the default stores the new value; flipping back to it stores None.
    (on == auto_continue_default(p, global)).then_some(!on)
}

/// Where a workspace's auto-continue comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoFrom {
    /// Its own switch (the header, its menu, the usage panel).
    Here,
    /// Its profile (not Standard).
    Profile(Profile),
    Settings,
}

impl AutoFrom {
    /// Where it comes from, for a tooltip: "set for this workspace", "from its Heavy profile",
    /// "from Settings".
    pub fn words(self) -> String {
        match self {
            AutoFrom::Here => "set for this workspace".to_owned(),
            AutoFrom::Profile(p) => format!("from its {} profile", p.title()),
            AutoFrom::Settings => "from Settings".to_owned(),
        }
    }
}

/// A workspace's auto-continue as it comes out (`auto_continue`), and where from.
pub fn auto_continue_from(p: Profile, own: Option<bool>, global: bool) -> (bool, AutoFrom) {
    let on = auto_continue(p, own, global);
    let from = match own {
        Some(_) => AutoFrom::Here,
        None if p.is_standard() => AutoFrom::Settings,
        None => AutoFrom::Profile(p),
    };
    (on, from)
}

/// The usage panel's auto-continue line for the shown workspace: its state first ("Auto-continue
/// here: off"), then a dim note of where that comes from, with Settings' value where it differs
/// ("Heavy profile · Settings: on"); no note when it simply follows Settings.
pub fn auto_continue_line(p: Profile, own: Option<bool>, global: bool) -> (String, Option<String>) {
    let word = |on: bool| if on { "on" } else { "off" };
    let (on, from) = auto_continue_from(p, own, global);
    let line = format!("Auto-continue here: {}", word(on));
    let source = match from {
        AutoFrom::Settings => return (line, None),
        AutoFrom::Here => "set here".to_owned(),
        AutoFrom::Profile(p) => format!("{} profile", p.title()),
    };
    let note = if on == global { source } else { format!("{source} · Settings: {}", word(global)) };
    (line, Some(note))
}

/// Whether the PC is kept awake: Settings' switch (`global`), or an open workspace whose profile
/// keeps it awake (Heavy, Tasking) has a tab running. `open`: each open workspace's profile and
/// whether a tab runs in it.
pub fn keep_awake(global: bool, open: impl IntoIterator<Item = (Profile, bool)>) -> bool {
    global || open.into_iter().any(|(p, running)| running && matches!(p, Profile::Heavy | Profile::Tasking))
}

/// Whether the memory guard's per-tab limit applies to a tab: not in a Heavy workspace (heavy use
/// is expected there; spikes and the PC's free memory still warn), except in safe mode
/// (`strict`), which stays as built for every profile.
pub fn tab_limited(p: Profile, strict: bool) -> bool {
    strict || p != Profile::Heavy
}

/// What a workspace's sounds come to (the header's sound button shows it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sounds {
    /// They play, as Settings say.
    On,
    /// None here: muted in this workspace or in Settings, or a Research workspace following them.
    Off,
    /// A Tasking workspace's finished and needs-you sounds, even when muted in Settings.
    Always,
}

/// A workspace's sounds from its sound button's `choice`, its profile and Settings' Mute
/// (`muted`). Its own Muted wins; then Always (Tasking only; elsewhere it counts as Follow); then
/// Research's no sounds; then Settings.
pub fn sound(choice: Sound, p: Profile, muted: bool) -> Sounds {
    match choice {
        Sound::Muted => Sounds::Off,
        Sound::Always if p == Profile::Tasking => Sounds::Always,
        _ if p == Profile::Research || muted => Sounds::Off,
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
    /// No sounds (muted in its workspace, or Research), while its marks, notices and desktop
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
    (p == Profile::Heavy).then_some(HEAVY_SCROLLBACK)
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
    pub auto_continue: bool,
    pub keep_awake: bool,
    pub muted: bool,
}

impl Globals {
    /// The values in Settings now.
    pub fn of(c: &termcode_chat::settings::Settings) -> Globals {
        Globals { sleep: c.sleep_minutes(), auto_continue: c.auto_continue, keep_awake: c.keep_awake, muted: c.sounds.mute }
    }
}

/// A cell of the profiles table: its words, and whether they come from Settings.
pub type Cell = (String, bool);

/// The profiles table: one row per setting a profile changes, with its value under each profile
/// (in `Profile::ALL` order). Worked out from the same functions the app runs on, so the table
/// can't drift from what a profile does.
pub fn table(g: Globals) -> Vec<(&'static str, [Cell; 4])> {
    let yes = |on: bool| if on { "Yes" } else { "No" }.to_owned();
    let per = |f: &dyn Fn(Profile) -> Cell| Profile::ALL.map(f);
    vec![
        (
            "Idle Claude tabs sleep",
            per(&|p| {
                let m = sleep_minutes(p, g.sleep);
                (if m == 0 { "Never".to_owned() } else { format!("After {m} min") }, p.is_standard())
            }),
        ),
        ("Auto-continue after limits", per(&|p| (yes(auto_continue_default(p, g.auto_continue)), p.is_standard()))),
        (
            "Keeps the PC awake",
            per(&|p| match p {
                Profile::Heavy | Profile::Tasking => ("While a tab runs".to_owned(), false),
                _ => (yes(g.keep_awake), true),
            }),
        ),
        ("Per-tab memory limit", per(&|p| (yes(tab_limited(p, false)), false))),
        ("Low memory", per(&|p| (if ram_alert(p) { "Sound and notification" } else { "Notice" }.to_owned(), false))),
        (
            "Sounds",
            per(&|p| match p {
                Profile::Research => ("Off".to_owned(), false),
                Profile::Tasking => (if g.muted { "Muted, or Always on" } else { "On, or Always on" }.to_owned(), true),
                _ => (if g.muted { "Muted" } else { "On" }.to_owned(), true),
            }),
        ),
        (
            "Shell history",
            per(&|p| (format!("{} lines", thousands(scrollback(p).unwrap_or(termcode_core::SCROLLBACK))), false)),
        ),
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
        let g = Globals { sleep: 0, auto_continue: true, keep_awake: false, muted: false };
        let t = table(g);
        let row = |name: &str| t.iter().find(|r| r.0 == name).unwrap().1.clone();
        let words = |name: &str| row(name).map(|c| c.0);
        assert_eq!(words("Idle Claude tabs sleep"), ["Never", "After 5 min", "After 10 min", "Never"]);
        assert!(row("Idle Claude tabs sleep")[0].1 && !row("Idle Claude tabs sleep")[1].1, "only Standard follows Settings");
        assert_eq!(words("Auto-continue after limits"), ["Yes", "No", "No", "Yes"]);
        assert_eq!(words("Keeps the PC awake"), ["No", "While a tab runs", "No", "While a tab runs"]);
        assert_eq!(words("Per-tab memory limit"), ["Yes", "No", "Yes", "Yes"]);
        assert_eq!(words("Sounds")[2], "Off");
        assert_eq!(words("Shell history"), ["10,000 lines", "2,000 lines", "10,000 lines", "10,000 lines"]);
        let muted = table(Globals { muted: true, sleep: 15, ..g });
        assert_eq!(muted[0].1[0].0, "After 15 min");
        assert_eq!(muted.iter().find(|r| r.0 == "Sounds").unwrap().1[0].0, "Muted");
        for p in Profile::ALL {
            assert!(!tags(p).is_empty());
        }
    }

    #[test]
    fn idle_sleep() {
        // Standard follows Settings; the others set theirs, whatever Settings says.
        assert_eq!([0, 15, 60].map(|g| sleep_minutes(Standard, g)), [0, 15, 60]);
        assert_eq!([0, 15, 60].map(|g| sleep_minutes(Heavy, g)), [5; 3]);
        assert_eq!([0, 15, 60].map(|g| sleep_minutes(Research, g)), [10; 3]);
        assert_eq!([0, 15, 60].map(|g| sleep_minutes(Tasking, g)), [0; 3], "never");
    }

    #[test]
    fn auto_continue_order() {
        // The workspace's own switch wins; then the profile; then Settings.
        for p in Profile::ALL {
            for g in [true, false] {
                assert!(auto_continue(p, Some(true), g));
                assert!(!auto_continue(p, Some(false), g));
            }
        }
        assert!(auto_continue(Standard, None, true) && !auto_continue(Standard, None, false));
        assert!(!auto_continue(Heavy, None, true) && !auto_continue(Research, None, true));
        assert!(auto_continue(Tasking, None, false));
    }

    #[test]
    fn auto_continue_menu_flip() {
        // Tasking with Settings off: on by default; turning it off stores off; turning it back
        // on clears it (the default again), so the click always changes what shows.
        assert_eq!(auto_continue_flip(Tasking, None, false), Some(false));
        assert_eq!(auto_continue_flip(Tasking, Some(false), false), None);
        assert_eq!(auto_continue_flip(Heavy, None, true), Some(true));
        assert_eq!(auto_continue_flip(Heavy, Some(true), true), None);
        // Standard as before: against Settings.
        assert_eq!(auto_continue_flip(Standard, None, true), Some(false));
        assert_eq!(auto_continue_flip(Standard, Some(false), true), None);
        for p in Profile::ALL {
            for g in [true, false] {
                for own in [None, Some(true), Some(false)] {
                    assert_ne!(auto_continue(p, auto_continue_flip(p, own, g), g), auto_continue(p, own, g), "{p} {g} {own:?}");
                }
            }
        }
    }

    /// The usage panel says what applies in the shown workspace first, then where it comes from
    /// (the case the user hit: Settings on, the workspace off).
    #[test]
    fn auto_continue_line_says_the_workspace_first() {
        let line = |p, own, g| auto_continue_line(p, own, g);
        assert_eq!(line(Standard, None, true), ("Auto-continue here: on".to_owned(), None), "follows Settings: no note");
        assert_eq!(line(Standard, None, false), ("Auto-continue here: off".to_owned(), None));
        assert_eq!(line(Standard, Some(false), true), ("Auto-continue here: off".to_owned(), Some("set here · Settings: on".to_owned())));
        assert_eq!(line(Heavy, None, true), ("Auto-continue here: off".to_owned(), Some("Heavy profile · Settings: on".to_owned())));
        assert_eq!(line(Heavy, None, false), ("Auto-continue here: off".to_owned(), Some("Heavy profile".to_owned())), "same as Settings: no Settings part");
        assert_eq!(line(Tasking, None, false), ("Auto-continue here: on".to_owned(), Some("Tasking profile · Settings: off".to_owned())));
        assert_eq!(line(Research, Some(true), true), ("Auto-continue here: on".to_owned(), Some("set here".to_owned())));
        // The state always matches `auto_continue` (what the header and the tabs use).
        for p in Profile::ALL {
            for g in [true, false] {
                for own in [None, Some(true), Some(false)] {
                    let on = auto_continue(p, own, g);
                    assert_eq!(auto_continue_from(p, own, g).0, on);
                    assert!(line(p, own, g).0.ends_with(if on { ": on" } else { ": off" }));
                }
            }
        }
        assert_eq!(auto_continue_from(Tasking, Some(true), false).1, AutoFrom::Here);
        assert_eq!(AutoFrom::Profile(Heavy).words(), "from its Heavy profile");
    }

    #[test]
    fn awake() {
        assert!(keep_awake(true, []));
        assert!(!keep_awake(false, []));
        assert!(!keep_awake(false, [(Standard, true), (Research, true), (Heavy, false), (Tasking, false)]), "nothing running where it's wanted");
        assert!(keep_awake(false, [(Research, true), (Tasking, true)]));
        assert!(keep_awake(false, [(Heavy, true)]));
    }

    #[test]
    fn guard_tab_limit() {
        assert!(tab_limited(Standard, false) && tab_limited(Research, false) && tab_limited(Tasking, false));
        assert!(!tab_limited(Heavy, false));
        assert!(tab_limited(Heavy, true), "safe mode stays as built");
    }

    #[test]
    fn workspace_sound() {
        use Sound::*;
        use Sounds::{Always as AlwaysOn, Off, On};
        // Follow: Settings' Mute wins, for every profile (Tasking too); Research makes none.
        for p in [Standard, Heavy, Tasking] {
            assert_eq!(sound(Follow, p, false), On, "{p}");
            assert_eq!(sound(Follow, p, true), Off, "{p}");
        }
        assert_eq!(sound(Follow, Research, false), Off);
        assert_eq!(sound(Follow, Research, true), Off);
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
        let r = alerts(Research, Sound::Follow, &loud);
        assert!(r.quiet && !r.settings.mute, "the chime's rule (and so its notification) as set");
        assert!(r.audible().mute, "but no sound");
        // Muted here: quiet, so the finished notification still follows Settings' chime rule.
        let m = alerts(Standard, Sound::Muted, &loud);
        assert!(m.quiet && !m.settings.mute && m.audible().mute);
        assert!(!alerts(Standard, Sound::Follow, &loud).quiet);
    }

    #[test]
    fn heavy_only() {
        assert_eq!(Profile::ALL.map(ram_alert), [false, true, false, false]);
        assert_eq!(Profile::ALL.map(scrollback), [None, Some(HEAVY_SCROLLBACK), None, None]);
        assert!(Profile::ALL.iter().all(|&p| who(p).ends_with('.') && !bullets(p).is_empty()));
    }
}
