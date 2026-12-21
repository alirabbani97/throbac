//! throbac's own settings file (`~/.config/throbac/config.toml`, edited in Settings):
//! the "Claude needs you" sounds and switches, the zoom and the theme. The same small TOML subset as
//! statusline.toml: `key = value` lines, `#` comments; errors are reported by line and leave that
//! key at its default, never fatal. The status line and the aliases keep their own files.
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::aliases::{config_file, strings};
use crate::open::Editor;
use crate::tones::{self, Event, Tone};

/// The Settings choices for the repeat interval and the stop time, in seconds (any whole number
/// of seconds is accepted from the file).
pub const EVERY: [u64; 4] = [1, 2, 5, 10];
pub const STOP_AFTER: [u64; 4] = [30, 60, 120, 300];
/// The zoom range in percent (termcode_core::view's steps run 50–200).
pub const ZOOM: (u32, u32) = (50, 200);

/// The look (Settings → Appearance). The UI maps it to its themes; `System` follows the desktop's
/// light / dark setting with Warm Light or Warm Dark.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Appearance {
    #[default]
    Termcode,
    ClaudeLight,
    ClaudeDark,
    System,
}

impl Appearance {
    pub const ALL: [Appearance; 4] = [Appearance::Termcode, Appearance::ClaudeLight, Appearance::ClaudeDark, Appearance::System];

    /// The name in config.toml.
    pub fn key(self) -> &'static str {
        match self {
            Appearance::Termcode => "throbac",
            Appearance::ClaudeLight => "claude-light",
            Appearance::ClaudeDark => "claude-dark",
            Appearance::System => "system",
        }
    }

    pub fn from_key(s: &str) -> Option<Appearance> {
        // "termcode": written by 1.x, before the rename.
        Appearance::ALL.into_iter().find(|a| a.key() == s).or((s == "termcode").then_some(Appearance::Termcode))
    }

    pub fn title(self) -> &'static str {
        match self {
            Appearance::Termcode => "throbac",
            Appearance::ClaudeLight => "Warm Light",
            Appearance::ClaudeDark => "Warm Dark",
            Appearance::System => "Match system",
        }
    }
}

impl std::fmt::Display for Appearance {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.title())
    }
}

/// What Claude's own status line shows in Native-view tabs (throbac's footer fills in either
/// way): ccstatusline with throbac's layout, the user's own `statusLine` from Claude's
/// settings, or nothing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum NativeLine {
    #[default]
    Ccstatusline,
    Claude,
    Off,
}

impl NativeLine {
    pub const ALL: [NativeLine; 3] = [NativeLine::Ccstatusline, NativeLine::Claude, NativeLine::Off];

    /// The name in config.toml.
    pub fn key(self) -> &'static str {
        match self {
            NativeLine::Ccstatusline => "ccstatusline",
            NativeLine::Claude => "claude",
            NativeLine::Off => "off",
        }
    }

    pub fn from_key(s: &str) -> Option<NativeLine> {
        NativeLine::ALL.into_iter().find(|c| c.key() == s)
    }
}

impl std::fmt::Display for NativeLine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            NativeLine::Ccstatusline => "ccstatusline (throbac's layout)",
            NativeLine::Claude => "Claude Code's statusLine setting",
            NativeLine::Off => "None",
        })
    }
}

/// How clock times show (the usage panel's reset times): 24-hour, or 12-hour with AM/PM.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Clock {
    #[default]
    H24,
    H12,
}

impl Clock {
    pub const ALL: [Clock; 2] = [Clock::H24, Clock::H12];

    /// The name in config.toml.
    pub fn key(self) -> &'static str {
        match self {
            Clock::H24 => "24h",
            Clock::H12 => "12h",
        }
    }

    pub fn from_key(s: &str) -> Option<Clock> {
        Clock::ALL.into_iter().find(|c| c.key() == s)
    }
}

impl std::fmt::Display for Clock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Clock::H24 => "24-hour (14:30)",
            Clock::H12 => "12-hour (2:30 PM)",
        })
    }
}

/// The permission mode a new Claude tab starts in (Settings → Claude). A tab keeps the mode it
/// was last in; this is only for tabs that have none yet. Changing a tab's mode (Shift+Tab)
/// also makes it this default. Bypass is never offered (it needs a launch
/// flag). Auto works only on models that have it; on others Claude refuses it and says so.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum StartMode {
    #[default]
    Manual,
    AcceptEdits,
    Plan,
    Auto,
}

impl StartMode {
    pub const ALL: [StartMode; 4] = [StartMode::Manual, StartMode::AcceptEdits, StartMode::Plan, StartMode::Auto];

    /// Claude Code's name for it, which is also the key in config.toml.
    pub fn key(self) -> &'static str {
        match self {
            StartMode::Manual => "default",
            StartMode::AcceptEdits => "acceptEdits",
            StartMode::Plan => "plan",
            StartMode::Auto => "auto",
        }
    }

    pub fn from_key(s: &str) -> Option<StartMode> {
        StartMode::ALL.into_iter().find(|m| m.key() == s)
    }
}

impl std::fmt::Display for StartMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            StartMode::Manual => "Manual (ask before edits and commands)",
            StartMode::AcceptEdits => "Accept edits",
            StartMode::Plan => "Plan",
            StartMode::Auto => "Auto (on models that have it)",
        })
    }
}

/// When the voice engine starts: the hidden Claude Code whose dictation the Chat view's mic
/// uses. In the background a little after throbac opens (so the first press is quick), or at
/// the first press (then it stays until throbac closes).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum VoiceStart {
    #[default]
    Background,
    FirstUse,
}

impl VoiceStart {
    pub const ALL: [VoiceStart; 2] = [VoiceStart::Background, VoiceStart::FirstUse];

    /// The name in config.toml.
    pub fn key(self) -> &'static str {
        match self {
            VoiceStart::Background => "background",
            VoiceStart::FirstUse => "first-use",
        }
    }

    pub fn from_key(s: &str) -> Option<VoiceStart> {
        VoiceStart::ALL.into_iter().find(|v| v.key() == s)
    }
}

impl std::fmt::Display for VoiceStart {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            VoiceStart::Background => "In the background after throbac opens",
            VoiceStart::FirstUse => "When I first use the mic",
        })
    }
}

/// Minutes a Chat-view Claude tab may sit idle before throbac stops its Claude to free memory
/// (it resumes on the next message); 0 never.
pub const SLEEP_AFTER: [u32; 5] = [0, 5, 15, 30, 60];

/// The memory guard (Settings → Memory guard): it warns, writes a report and offers to act when
/// throbac or a tab uses too much of the PC's memory, grows fast, or the PC runs low. Limits are
/// percentages of the PC's RAM; a spike is growth of more than `spike_gb` within `spike_secs`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryGuard {
    pub on: bool,
    pub throbac: u32,
    pub tab: u32,
    pub free: u32,
    pub spike_gb: u32,
    pub spike_secs: u32,
}

impl Default for MemoryGuard {
    fn default() -> MemoryGuard {
        MemoryGuard { on: true, throbac: 15, tab: 50, free: 10, spike_gb: 2, spike_secs: 30 }
    }
}

/// The Settings lists for the guard (any value in range is accepted from the file).
pub const GUARD_THROBAC: [u32; 7] = [5, 10, 15, 20, 25, 30, 50];
pub const GUARD_TAB: [u32; 7] = [10, 20, 30, 40, 50, 60, 75];
pub const GUARD_FREE: [u32; 5] = [5, 10, 15, 20, 25];
pub const GUARD_SPIKE_GB: [u32; 4] = [1, 2, 4, 8];
pub const GUARD_SPIKE_SECS: [u32; 4] = [10, 30, 60, 120];

/// What auto-continue sends a tab the usage limit stopped, once the limit resets.
pub const CONTINUE_PROMPT: &str =
    "The usage limit has reset. Continue the work you were doing when it stopped you. If that work was already finished, reply only: idle";

#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    /// `sounds.tone` is None when `sound = "custom"`; the file is then `sound_file`.
    pub sounds: tones::Settings,
    pub sound_file: Option<PathBuf>,
    /// Percent; None is the automatic default for the screen.
    pub zoom: Option<u32>,
    /// "Open in editor"; None is the first of code, zed, nvim on PATH.
    pub editor: Option<Editor>,
    pub theme: Appearance,
    /// Reset times in the usage panel.
    pub clock: Clock,
    /// Claude's own status line in Native tabs.
    pub native_line: NativeLine,
    /// Hold off the PC's automatic sleep while throbac runs.
    pub keep_awake: bool,
    /// Continue Claude tabs the usage limit stopped, after it resets.
    pub auto_continue: bool,
    /// What auto-continue sends.
    pub continue_prompt: String,
    /// The mode new Claude tabs start in.
    pub start_mode: StartMode,
    /// Idle Chat-view tabs sleep after this many minutes; None is the default
    /// (`SLEEP_DEFAULT`: never), Some(0) never.
    pub sleep_after: Option<u32>,
    /// Restart Claude tabs by themselves when Claude Code updates (off: they show a dot to click).
    pub claude_auto_restart: bool,
    /// The memory guard.
    pub memory_guard: MemoryGuard,
    /// Voice input in the Chat view (the mic button, holding Space).
    pub voice: bool,
    /// When its engine starts.
    pub voice_start: VoiceStart,
    /// Suggest adding throbac's MCP server to Claude Code while it isn't there.
    pub mcp_nudge: bool,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            sounds: tones::Settings::default(),
            sound_file: None,
            zoom: None,
            editor: None,
            theme: Appearance::default(),
            clock: Clock::default(),
            native_line: NativeLine::default(),
            keep_awake: true,
            auto_continue: true,
            continue_prompt: CONTINUE_PROMPT.to_owned(),
            start_mode: StartMode::default(),
            sleep_after: None,
            claude_auto_restart: false,
            memory_guard: MemoryGuard::default(),
            voice: true,
            voice_start: VoiceStart::default(),
            mcp_nudge: true,
        }
    }
}

/// Idle-tab sleep's default, in minutes.
pub const SLEEP_DEFAULT: u32 = 0;

impl Settings {
    /// Minutes before an idle Chat-view tab sleeps; 0 never.
    pub fn sleep_minutes(&self) -> u32 {
        self.sleep_after.unwrap_or(SLEEP_DEFAULT)
    }

    /// What auto-continue sends: the set prompt, or the default when it's left empty.
    pub fn prompt(&self) -> &str {
        if self.continue_prompt.trim().is_empty() { CONTINUE_PROMPT } else { &self.continue_prompt }
    }

    /// The file's text, every key written.
    pub fn to_toml(&self) -> String {
        let q = |s: &str| format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""));
        let s = &self.sounds;
        let sound = s.tone.map_or("custom", Tone::name);
        let file = self.sound_file.as_ref().map_or(String::new(), |p| p.to_string_lossy().into_owned());
        let events = s.events.iter().map(|e| q(e.key())).collect::<Vec<_>>().join(", ");
        let zoom = self.zoom.map_or(q("auto"), |z| z.to_string());
        let editor = q(self.editor.map_or("auto", Editor::key));
        let theme = q(self.theme.key());
        let clock = q(self.clock.key());
        let native_line = q(self.native_line.key());
        let start_mode = q(self.start_mode.key());
        let sleep = self.sleep_minutes();
        let prompt = q(&self.prompt().replace('\n', " "));
        let g = &self.memory_guard;
        format!(
            "# ~/.config/throbac/config.toml: throbac's settings (Ctrl+,)\n\
             \n\
             # When Claude needs you: chime, ping, knock, bell, or custom (then sound_file).\n\
             sound = {}\n\
             sound_file = {}\n\
             # Seconds between repeats, and when to stop repeating.\n\
             interval = {}\n\
             max = {}\n\
             mute = {}\n\
             # One chime when a reply finishes in a tab you're not looking at.\n\
             done_chime = {}\n\
             # Which requests raise the alert: permission, question, plan.\n\
             events = [{}]\n\
             desktop_notifications = {}\n\
             \n\
             # \"auto\" or a percent from 50 to 200.\n\
             zoom = {}\n\
             \n\
             # \"Open in editor\": code, zed, nvim, or \"auto\" (the first of them found).\n\
             editor = {}\n\
             \n\
             # throbac, claude-light, claude-dark, or system (Warm Light or Dark, as the desktop is).\n\
             theme = {}\n\
             \n\
             # Clock times (usage resets): 24h, or 12h with AM/PM.\n\
             clock = {}\n\
             \n\
             # Claude's own status line in Native tabs: ccstatusline (throbac's layout in\n\
             # ccstatusline.json beside this file), claude (your statusLine in Claude's settings), or off.\n\
             native_status_line = {}\n\
             \n\
             # Hold off the PC's automatic sleep while throbac runs (locking and sleeping by hand still work).\n\
             keep_awake = {}\n\
             # Continue Claude tabs the usage limit stopped: a minute after it resets, again 5 minutes later.\n\
             auto_continue = {}\n\
             continue_prompt = {}\n\
             \n\
             # The permission mode new Claude tabs start in: default (Manual), acceptEdits, plan or auto.\n\
             default_mode = {}\n\
             \n\
             # Minutes before an idle Chat-view Claude tab is put to sleep to free memory (it\n\
             # resumes on your next message); 0 never.\n\
             sleep_after = {}\n\
             \n\
             # Claude Code updates itself; open Claude tabs keep the old version until they restart.\n\
             # true: idle Chat-view tabs restart on the new one by themselves, Native-view tabs after\n\
             # 10 quiet minutes. false: tabs show a green dot to click.\n\
             claude_auto_restart = {}\n\
             \n\
             # Memory guard: warns, writes a report (reports/ beside this file) and offers to act when\n\
             # throbac or a tab uses more than these percentages of the PC's RAM, when free RAM falls\n\
             # under guard_free percent, or when throbac or a tab grows by more than guard_spike_gb\n\
             # within guard_spike_seconds. guard_tab_limit is a Standard workspace's tab (Heavy 90,\n\
             # Research and Tasking 40).\n\
             memory_guard = {}\n\
             guard_throbac = {}\n\
             guard_tab_limit = {}\n\
             guard_free = {}\n\
             guard_spike_gb = {}\n\
             guard_spike_seconds = {}\n\
             \n\
             # Voice input in the Chat view: Claude Code's own dictation (needs a Claude.ai login).\n\
             voice = {}\n\
             # When its engine starts: background (a little after throbac opens) or first-use.\n\
             voice_start = {}\n\
             \n\
             # Suggest adding throbac's MCP server to Claude Code (a note a little after start, while\n\
             # it isn't added). Settings > Claude tabs adds it any time.\n\
             mcp_nudge = {}\n",
            q(sound),
            q(&file),
            s.every.as_secs(),
            s.max.as_secs(),
            s.mute,
            s.done_chime,
            events,
            s.desktop,
            zoom,
            editor,
            theme,
            clock,
            native_line,
            self.keep_awake,
            self.auto_continue,
            prompt,
            start_mode,
            sleep,
            self.claude_auto_restart,
            g.on,
            g.throbac,
            g.tab,
            g.free,
            g.spike_gb,
            g.spike_secs,
            self.voice,
            q(self.voice_start.key()),
            self.mcp_nudge
        )
    }

    /// Parses the file; errors read "line N: …".
    pub fn parse(src: &str) -> (Settings, Vec<String>) {
        let mut c = Settings::default();
        let mut errs = Vec::new();
        let mut custom = None;
        // guard_tab: the key before 2.13.0, read only without guard_tab_limit; its old default
        // (40) moves to the new one.
        let (mut old_tab, mut new_tab) = (None, false);
        for (i, line) in src.lines().enumerate() {
            let l = line.trim();
            if l.is_empty() || l.starts_with('#') {
                continue;
            }
            let n = i + 1;
            let Some((key, value)) = l.split_once('=').map(|(k, v)| (k.trim(), v.trim())) else {
                errs.push(format!("line {n}: not understood: {l}"));
                continue;
            };
            let string = || strings(value).pop().filter(|_| value.starts_with('"'));
            let flag = |errs: &mut Vec<String>| match value {
                "true" => Some(true),
                "false" => Some(false),
                _ => {
                    errs.push(format!("line {n}: {key} must be true or false"));
                    None
                }
            };
            let number = |errs: &mut Vec<String>, range: std::ops::RangeInclusive<u32>, what: &str| match value.parse::<u32>() {
                Ok(v) if range.contains(&v) => Some(v),
                _ => {
                    errs.push(format!("line {n}: {key} must be {what} from {} to {}", range.start(), range.end()));
                    None
                }
            };
            let secs = |errs: &mut Vec<String>| match value.parse::<u64>() {
                Ok(v) if v > 0 => Some(Duration::from_secs(v)),
                _ => {
                    errs.push(format!("line {n}: {key} must be a number of seconds"));
                    None
                }
            };
            match key {
                "sound" => match string().as_deref() {
                    Some("custom") => custom = Some(n),
                    Some(s) if Tone::from_name(s).is_some() => c.sounds.tone = Tone::from_name(s),
                    _ => errs.push(format!("line {n}: sound must be \"chime\", \"ping\", \"knock\", \"bell\" or \"custom\"")),
                },
                "sound_file" => match string() {
                    Some(s) if s.is_empty() => {}
                    Some(s) => c.sound_file = Some(PathBuf::from(s)),
                    None => errs.push(format!("line {n}: sound_file must be a \"path\"")),
                },
                "interval" => c.sounds.every = secs(&mut errs).unwrap_or(c.sounds.every),
                "max" => c.sounds.max = secs(&mut errs).unwrap_or(c.sounds.max),
                "mute" => c.sounds.mute = flag(&mut errs).unwrap_or(c.sounds.mute),
                "done_chime" => c.sounds.done_chime = flag(&mut errs).unwrap_or(c.sounds.done_chime),
                "desktop_notifications" => c.sounds.desktop = flag(&mut errs).unwrap_or(c.sounds.desktop),
                "events" => {
                    if !(value.starts_with('[') && value.ends_with(']')) {
                        errs.push(format!("line {n}: events must be a list: events = [\"permission\", …]"));
                        continue;
                    }
                    let mut list = Vec::new();
                    for k in strings(value) {
                        match Event::from_key(&k) {
                            Some(e) if !list.contains(&e) => list.push(e),
                            Some(_) => {}
                            None => errs.push(format!("line {n}: unknown event \"{k}\"")),
                        }
                    }
                    c.sounds.events = list;
                }
                "zoom" => match (string().as_deref(), value.parse::<u32>()) {
                    (Some("auto"), _) => c.zoom = None,
                    (None, Ok(z)) if (ZOOM.0..=ZOOM.1).contains(&z) => c.zoom = Some(z),
                    _ => errs.push(format!("line {n}: zoom must be \"auto\" or {}–{}", ZOOM.0, ZOOM.1)),
                },
                "editor" => match string().as_deref() {
                    Some("auto") => c.editor = None,
                    Some(k) if Editor::from_key(k).is_some() => c.editor = Editor::from_key(k),
                    _ => errs.push(format!("line {n}: editor must be \"code\", \"zed\", \"nvim\" or \"auto\"")),
                },
                "theme" => match string().as_deref().and_then(Appearance::from_key) {
                    Some(a) => c.theme = a,
                    None => errs.push(format!("line {n}: theme must be \"throbac\", \"claude-light\", \"claude-dark\" or \"system\"")),
                },
                "clock" => match string().as_deref().and_then(Clock::from_key) {
                    Some(k) => c.clock = k,
                    None => errs.push(format!("line {n}: clock must be \"24h\" or \"12h\"")),
                },
                "native_status_line" => match string().as_deref().and_then(NativeLine::from_key) {
                    Some(k) => c.native_line = k,
                    None => errs.push(format!("line {n}: native_status_line must be \"ccstatusline\", \"claude\" or \"off\"")),
                },
                "default_mode" => match string().as_deref().and_then(StartMode::from_key) {
                    Some(m) => c.start_mode = m,
                    None => errs.push(format!("line {n}: default_mode must be \"default\", \"acceptEdits\", \"plan\" or \"auto\"")),
                },
                "sleep_after" => match value.parse::<u32>() {
                    Ok(m) if m <= 24 * 60 => c.sleep_after = (m != SLEEP_DEFAULT).then_some(m),
                    _ => errs.push(format!("line {n}: sleep_after must be a number of minutes (0 never)")),
                },
                "keep_awake" => c.keep_awake = flag(&mut errs).unwrap_or(c.keep_awake),
                "voice" => c.voice = flag(&mut errs).unwrap_or(c.voice),
                "mcp_nudge" => c.mcp_nudge = flag(&mut errs).unwrap_or(c.mcp_nudge),
                "voice_start" => match string().as_deref().and_then(VoiceStart::from_key) {
                    Some(v) => c.voice_start = v,
                    None => errs.push(format!("line {n}: voice_start must be \"background\" or \"first-use\"")),
                },
                "auto_continue" => c.auto_continue = flag(&mut errs).unwrap_or(c.auto_continue),
                "claude_auto_restart" => c.claude_auto_restart = flag(&mut errs).unwrap_or(c.claude_auto_restart),
                "memory_guard" => c.memory_guard.on = flag(&mut errs).unwrap_or(c.memory_guard.on),
                // "guard_termcode": the key before the rename.
                "guard_throbac" | "guard_termcode" => {
                    c.memory_guard.throbac = number(&mut errs, 1..=95, "a percent").unwrap_or(c.memory_guard.throbac)
                }
                "guard_tab" => old_tab = number(&mut errs, 1..=95, "a percent").or(old_tab),
                "guard_tab_limit" => {
                    new_tab = true;
                    c.memory_guard.tab = number(&mut errs, 1..=95, "a percent").unwrap_or(c.memory_guard.tab);
                }
                "guard_free" => c.memory_guard.free = number(&mut errs, 1..=50, "a percent").unwrap_or(c.memory_guard.free),
                "guard_spike_gb" => {
                    c.memory_guard.spike_gb = number(&mut errs, 1..=256, "a number of GB").unwrap_or(c.memory_guard.spike_gb)
                }
                "guard_spike_seconds" => {
                    c.memory_guard.spike_secs = number(&mut errs, 2..=3600, "a number of seconds").unwrap_or(c.memory_guard.spike_secs)
                }
                "continue_prompt" => match string() {
                    Some(s) if !s.trim().is_empty() => c.continue_prompt = s,
                    _ => errs.push(format!("line {n}: continue_prompt must be a \"text\"")),
                },
                _ => errs.push(format!("line {n}: not understood: {l}")),
            }
        }
        if let Some(t) = old_tab.filter(|_| !new_tab) {
            c.memory_guard.tab = if t == 40 { MemoryGuard::default().tab } else { t };
        }
        // Custom needs a file; without one the tone stays.
        match (custom, &c.sound_file) {
            (Some(_), Some(_)) => c.sounds.tone = None,
            (Some(n), None) => errs.push(format!("line {n}: sound = \"custom\" needs sound_file = \"path\"")),
            _ => {}
        }
        (c, errs)
    }

    /// The settings in `path`, or the defaults when it doesn't exist; with the parse errors.
    pub fn load(path: &Path) -> std::io::Result<(Settings, Vec<String>)> {
        match std::fs::read_to_string(path) {
            Ok(src) => Ok(Settings::parse(&src)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok((Settings::default(), Vec::new())),
            Err(e) => Err(e),
        }
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        // Whole or not at all: a crash mid-write never leaves a cut-off config.
        crate::doc::atomic_write(path, self.to_toml().as_bytes())
    }
}

/// `$XDG_CONFIG_HOME/throbac/config.toml`, else `~/.config/throbac/config.toml`.
pub fn default_path() -> Option<PathBuf> {
    config_file("config.toml")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_round_trip() {
        let d = Settings::default();
        assert_eq!(Settings::parse(""), (d.clone(), vec![]));
        assert_eq!(Settings::parse(&d.to_toml()), (d.clone(), vec![]));
        let mut c = Settings::default();
        c.sounds.tone = None;
        c.sound_file = Some("/snd/my \"ding\".wav".into());
        c.sounds.every = Duration::from_secs(5);
        c.sounds.max = Duration::from_secs(30);
        c.sounds.mute = true;
        c.sounds.done_chime = false;
        c.sounds.events = vec![Event::Plan, Event::Permission];
        c.sounds.desktop = false;
        c.zoom = Some(125);
        c.editor = Some(Editor::Nvim);
        c.theme = Appearance::ClaudeLight;
        c.clock = Clock::H12;
        c.native_line = NativeLine::Off;
        c.start_mode = StartMode::AcceptEdits;
        c.sleep_after = Some(15);
        assert_eq!(Settings::parse(&c.to_toml()), (c.clone(), vec![]));
        c.sleep_after = Some(30);
        assert_eq!(Settings::parse(&c.to_toml()), (c.clone(), vec![]));
        assert_eq!(Settings::parse("sleep_after = 0").0.sleep_after, None, "the default (never) is stored as None");
        c.start_mode = StartMode::Auto;
        assert_eq!(Settings::parse(&c.to_toml()), (c.clone(), vec![]));
        assert_eq!(
            Settings::parse("default_mode = \"bypassPermissions\"").1,
            ["line 1: default_mode must be \"default\", \"acceptEdits\", \"plan\" or \"auto\""]
        );
        c.keep_awake = false;
        c.auto_continue = false;
        c.continue_prompt = "Go on: \"next\" step".into();
        assert_eq!(Settings::parse(&c.to_toml()), (c.clone(), vec![]));
        assert!(d.keep_awake && d.auto_continue, "both on by default");
        assert_eq!(Settings::parse("clock = \"am/pm\"").1, ["line 1: clock must be \"24h\" or \"12h\""]);
        for a in Appearance::ALL {
            c.theme = a;
            assert_eq!(Settings::parse(&c.to_toml()).0.theme, a);
        }
        assert_eq!(
            Settings::parse("theme = \"sepia\"").1,
            ["line 1: theme must be \"throbac\", \"claude-light\", \"claude-dark\" or \"system\""]
        );
    }

    #[test]
    fn errors_keep_defaults() {
        let src = "sound = \"gong\"\ninterval = 0\nmax = soon\nmute = yes\nevents = [\"plan\", \"nap\"]\nzoom = 400\ncolour = 1\nloose\n";
        let (c, errs) = Settings::parse(src);
        let d = Settings::default();
        assert_eq!(c.sounds.tone, d.sounds.tone);
        assert_eq!((c.sounds.every, c.sounds.max, c.sounds.mute), (d.sounds.every, d.sounds.max, false));
        assert_eq!(c.sounds.events, [Event::Plan]);
        assert_eq!(c.zoom, None);
        let lines: Vec<&str> = errs.iter().map(|e| e.split(':').next().unwrap()).collect();
        assert_eq!(lines, ["line 1", "line 2", "line 3", "line 4", "line 5", "line 6", "line 7", "line 8"]);
        // Custom without a file keeps the tone.
        let (c, errs) = Settings::parse("sound = \"custom\"\nzoom = \"auto\"\n");
        assert_eq!((c.sounds.tone, c.zoom), (Some(Tone::Chime), None));
        assert_eq!(errs, ["line 1: sound = \"custom\" needs sound_file = \"path\""]);
        assert_eq!(Settings::parse("events = []").0.sounds.events, []);
    }

    /// "Restart tabs automatically when Claude Code updates": off by default, also in a
    /// config.toml written before it existed; round-trips.
    #[test]
    fn claude_auto_restart() {
        assert!(!Settings::default().claude_auto_restart);
        let old = "theme = \"claude-dark\"\nkeep_awake = true\nsleep_after = 30\n";
        let (c, errs) = Settings::parse(old);
        assert!(errs.is_empty() && !c.claude_auto_restart && c.theme == Appearance::ClaudeDark);
        let on = Settings { claude_auto_restart: true, ..Settings::default() };
        assert_eq!(Settings::parse(&on.to_toml()), (on.clone(), vec![]));
        assert_eq!(Settings::parse("claude_auto_restart = sometimes").1, ["line 1: claude_auto_restart must be true or false"]);
    }

    /// The MCP note: on by default, also in an older config.toml; "Don't ask again" round-trips.
    #[test]
    fn mcp_nudge() {
        assert!(Settings::default().mcp_nudge && Settings::parse("voice = true\n").0.mcp_nudge);
        let off = Settings { mcp_nudge: false, ..Settings::default() };
        assert_eq!(Settings::parse(&off.to_toml()), (off.clone(), vec![]));
    }

    #[test]
    fn voice() {
        // On, started in the background; an older file without the keys keeps those defaults.
        let d = Settings::default();
        assert!(d.voice && d.voice_start == VoiceStart::Background);
        let (c, errs) = Settings::parse("theme = \"claude-dark\"\n");
        assert!(errs.is_empty() && c.voice && c.voice_start == VoiceStart::Background);
        let off = Settings { voice: false, voice_start: VoiceStart::FirstUse, ..Settings::default() };
        assert!(off.to_toml().contains("voice_start = \"first-use\""));
        assert_eq!(Settings::parse(&off.to_toml()), (off.clone(), vec![]));
        assert_eq!(Settings::parse("voice_start = \"later\"").1, ["line 1: voice_start must be \"background\" or \"first-use\""]);
    }

    /// The memory guard: on with the default limits (also in an older file), round-trips,
    /// and out-of-range numbers keep the default.
    #[test]
    fn memory_guard() {
        let d = Settings::default().memory_guard;
        assert_eq!((d.on, d.throbac, d.tab, d.free, d.spike_gb, d.spike_secs), (true, 15, 50, 10, 2, 30));
        assert_eq!(Settings::parse("theme = \"claude-dark\"\n").0.memory_guard, d);
        let set = Settings {
            memory_guard: MemoryGuard { on: false, throbac: 25, tab: 60, free: 5, spike_gb: 4, spike_secs: 60 },
            ..Settings::default()
        };
        assert_eq!(Settings::parse(&set.to_toml()), (set.clone(), vec![]));
        let (c, errs) = Settings::parse("guard_tab = 0\nguard_free = lots\nguard_spike_gb = 3\n");
        assert_eq!((c.memory_guard.tab, c.memory_guard.free, c.memory_guard.spike_gb), (50, 10, 3));
        assert_eq!(errs, ["line 1: guard_tab must be a percent from 1 to 95", "line 2: guard_free must be a percent from 1 to 50"]);
    }

    /// guard_tab (before 2.13.0): its old default 40 becomes 50 once (the file is then written with
    /// guard_tab_limit); another value stays; guard_tab_limit wins over it.
    #[test]
    fn old_tab_limit_moves() {
        let tab = |src: &str| Settings::parse(src).0.memory_guard.tab;
        assert_eq!(tab("guard_tab = 40\n"), 50);
        assert_eq!(tab("guard_tab = 30\n"), 30);
        assert_eq!(tab("guard_tab = 40\nguard_tab_limit = 40\n"), 40);
        assert_eq!(tab("guard_tab_limit = 40\nguard_tab = 60\n"), 40);
        assert!(Settings::default().to_toml().contains("guard_tab_limit = 50\n") && !Settings::default().to_toml().contains("guard_tab ="));
    }

    #[test]
    fn missing_file_is_defaults() {
        let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/no-such-config.toml");
        assert_eq!(Settings::load(&p).unwrap(), (Settings::default(), vec![]));
    }
}
