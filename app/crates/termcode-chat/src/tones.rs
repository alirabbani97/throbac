//! "Claude needs you" sounds (DESIGN §8; prototype `TONES`, `playTone`, `startAlert`): the four
//! tones as WAV bytes, a non-blocking player, and the repeat rule as pure logic.
//!
//! Tests never play audio (the user would hear it): they check the bytes and the schedule only.
use std::io;
use std::path::{Path, PathBuf};
#[cfg(not(windows))]
use std::process::Stdio;
use std::time::{Duration, Instant};

const RATE: u32 = 44_100;
const PEAK: f32 = 0.22;
const FLOOR: f32 = 0.0001;
const ATTACK: f32 = 0.012;
/// Each oscillator runs this long past its decay (the prototype's `o.stop(… + .05)`).
const TAIL: f32 = 0.05;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wave {
    Sine,
    Triangle,
    Square,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// sine 880 → 1320 Hz
    Chime,
    /// triangle 1250 Hz
    Ping,
    /// square 190 Hz × 2
    Knock,
    /// sine 660 + 990 Hz
    Bell,
}

impl Tone {
    pub const ALL: [Tone; 4] = [Tone::Chime, Tone::Ping, Tone::Knock, Tone::Bell];

    pub fn name(self) -> &'static str {
        match self {
            Tone::Chime => "chime",
            Tone::Ping => "ping",
            Tone::Knock => "knock",
            Tone::Bell => "bell",
        }
    }

    pub fn from_name(s: &str) -> Option<Tone> {
        Tone::ALL.into_iter().find(|t| t.name() == s)
    }

    pub fn wave(self) -> Wave {
        match self {
            Tone::Chime | Tone::Bell => Wave::Sine,
            Tone::Ping => Wave::Triangle,
            Tone::Knock => Wave::Square,
        }
    }

    /// (frequency Hz, start s, decay length s) for each note.
    pub fn notes(self) -> &'static [(f32, f32, f32)] {
        match self {
            Tone::Chime => &[(880.0, 0.0, 0.18), (1320.0, 0.16, 0.32)],
            Tone::Ping => &[(1250.0, 0.0, 0.3)],
            Tone::Knock => &[(190.0, 0.0, 0.06), (190.0, 0.15, 0.06)],
            Tone::Bell => &[(660.0, 0.0, 1.1), (990.0, 0.0, 0.6)],
        }
    }
}

/// One note's gain at `t` seconds after its start: exponential .0001 → .22 over 12 ms, then
/// exponential down to .0001 at `dur`, silent after the tail.
fn envelope(t: f32, dur: f32) -> f32 {
    let exp = |from: f32, to: f32, f: f32| from * (to / from).powf(f.clamp(0.0, 1.0));
    if t < 0.0 || t > dur + TAIL {
        0.0
    } else if t < ATTACK {
        exp(FLOOR, PEAK, t / ATTACK)
    } else if t < dur {
        exp(PEAK, FLOOR, (t - ATTACK) / (dur - ATTACK))
    } else {
        FLOOR
    }
}

fn osc(wave: Wave, phase: f32) -> f32 {
    let p = phase.fract();
    match wave {
        Wave::Sine => (p * std::f32::consts::TAU).sin(),
        Wave::Triangle => 1.0 - 4.0 * (p - 0.5).abs(),
        Wave::Square => {
            if p < 0.5 {
                1.0
            } else {
                -1.0
            }
        }
    }
}

/// The tone as samples in -1..1 at 44.1 kHz.
pub fn samples(tone: Tone) -> Vec<f32> {
    let notes = tone.notes();
    let len = notes
        .iter()
        .map(|(_, at, dur)| at + dur + TAIL)
        .fold(0.0, f32::max);
    let n = (len * RATE as f32).ceil() as usize;
    (0..n)
        .map(|i| {
            let t = i as f32 / RATE as f32;
            notes
                .iter()
                .map(|&(f, at, dur)| {
                    let local = t - at;
                    envelope(local, dur) * osc(tone.wave(), f * local.max(0.0))
                })
                .sum::<f32>()
                .clamp(-1.0, 1.0)
        })
        .collect()
}

/// A mono 16-bit PCM WAV file of the tone.
pub fn wav(tone: Tone) -> Vec<u8> {
    let pcm: Vec<u8> = samples(tone)
        .into_iter()
        .flat_map(|s| ((s * i16::MAX as f32) as i16).to_le_bytes())
        .collect();
    let mut out = Vec::with_capacity(44 + pcm.len());
    let u32le = |v: u32| v.to_le_bytes();
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&u32le(36 + pcm.len() as u32));
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&u32le(16));
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&u32le(RATE));
    out.extend_from_slice(&u32le(RATE * 2)); // bytes per second
    out.extend_from_slice(&2u16.to_le_bytes()); // block align
    out.extend_from_slice(&16u16.to_le_bytes()); // bits
    out.extend_from_slice(b"data");
    out.extend_from_slice(&u32le(pcm.len() as u32));
    out.extend(pcm);
    out
}

/// `$XDG_CACHE_HOME/throbac/tones`, else `~/.cache/throbac/tones`. Windows:
/// `%LOCALAPPDATA%\throbac\tones` (HOME is usually unset there).
pub fn cache_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    if let Some(d) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(d).join("throbac").join("tones"));
    }
    let base = std::env::var_os("XDG_CACHE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))?;
    Some(base.join("throbac/tones"))
}

/// The tone's WAV file in `dir`, written if it's missing or differs.
pub fn file_in(dir: &Path, tone: Tone) -> io::Result<PathBuf> {
    let path = dir.join(format!("{}.wav", tone.name()));
    let bytes = wav(tone);
    if std::fs::read(&path).ok().as_deref() != Some(bytes.as_slice()) {
        std::fs::create_dir_all(dir)?;
        std::fs::write(&path, bytes)?;
    }
    Ok(path)
}

/// The first of pw-play, paplay, aplay on PATH. None on Windows: sounds are off there for now.
pub fn player() -> Option<(PathBuf, &'static [&'static str])> {
    if cfg!(windows) {
        return None;
    }
    const PLAYERS: [(&str, &[&str]); 3] = [("pw-play", &[]), ("paplay", &[]), ("aplay", &["-q"])];
    let path = std::env::var_os("PATH")?;
    PLAYERS.into_iter().find_map(|(name, args)| {
        std::env::split_paths(&path)
            .map(|d| d.join(name))
            .find(|p| p.is_file())
            .map(|p| (p, args))
    })
}

/// Plays the tone from the cache dir. Returns at once; the player runs on its own.
pub fn play(tone: Tone) -> io::Result<()> {
    let dir = cache_dir().ok_or_else(|| io::Error::other("no cache dir (HOME unset)"))?;
    play_file(&file_in(&dir, tone)?)
}

/// Windows: plays a WAV file through the system's `PlaySound` (winmm), without waiting. A newer
/// sound replaces one still playing. Other formats fail with a reason (the custom sound).
#[cfg(windows)]
pub fn play_file(path: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "winmm")]
    unsafe extern "system" {
        fn PlaySoundW(sound: *const u16, module: *mut std::ffi::c_void, flags: u32) -> i32;
    }
    const SND_ASYNC: u32 = 0x0001;
    const SND_NODEFAULT: u32 = 0x0002;
    const SND_FILENAME: u32 = 0x0002_0000;
    if !path.is_file() {
        return Err(io::Error::new(io::ErrorKind::NotFound, format!("{} not found", path.display())));
    }
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: a NUL-terminated wide path that lives across the call; with SND_ASYNC PlaySound
    // has opened the file before it returns; no module handle.
    let ok = unsafe { PlaySoundW(wide.as_ptr(), std::ptr::null_mut(), SND_FILENAME | SND_ASYNC | SND_NODEFAULT) };
    if ok == 0 {
        return Err(io::Error::other(format!("{} can't be played (Windows plays .wav files)", path.display())));
    }
    Ok(())
}

/// Plays any sound file (the custom sound). Returns at once.
#[cfg(not(windows))]
pub fn play_file(path: &Path) -> io::Result<()> {
    let (bin, args) =
        player().ok_or_else(|| io::Error::other("no player: install pw-play, paplay or aplay"))?;
    let mut child = termcode_core::platform::command(bin)
        .args(args)
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    // Reap it so it doesn't linger as a zombie.
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// The notification settings (the prototype's `S.notify` sound part).
#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    /// `None`: the custom file.
    pub tone: Option<Tone>,
    /// 1, 2, 5 or 10 s in the settings.
    pub every: Duration,
    /// 30 s, 1, 2 or 5 min in the settings.
    pub max: Duration,
    /// Toast and notification still show; no sound.
    pub mute: bool,
    /// One chime when a reply finishes in a tab you aren't looking at.
    pub done_chime: bool,
    /// The events that raise the "needs you" alert at all (all three by default).
    pub events: Vec<Event>,
    /// Desktop notifications (toasts and sounds don't depend on it).
    pub desktop: bool,
}

/// What a "needs you" alert is for (the prototype's `events`: perm, question, plan).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    Permission,
    Question,
    Plan,
}

impl Event {
    pub const ALL: [Event; 3] = [Event::Permission, Event::Question, Event::Plan];

    /// The name in config.toml.
    pub fn key(self) -> &'static str {
        match self {
            Event::Permission => "permission",
            Event::Question => "question",
            Event::Plan => "plan",
        }
    }

    pub fn from_key(s: &str) -> Option<Event> {
        Event::ALL.into_iter().find(|e| e.key() == s)
    }

    /// The Settings checkbox label.
    pub fn title(self) -> &'static str {
        match self {
            Event::Permission => "Permission prompt",
            Event::Question => "Question",
            Event::Plan => "Plan approval",
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            tone: Some(Tone::Chime),
            every: Duration::from_secs(2),
            max: Duration::from_secs(120),
            mute: false,
            done_chime: true,
            events: Event::ALL.to_vec(),
            desktop: true,
        }
    }
}

/// Whether a "needs you" event (permission, question, plan) or a finished reply alerts at all:
/// not when that tab is current and the window has focus.
pub fn should_alert(tab_is_current: bool, window_focused: bool) -> bool {
    !(tab_is_current && window_focused)
}

/// Whether a "needs you" event alerts at all: its switch is on and you aren't looking at the tab
/// (the prototype's `needYou`). The desktop notification also needs `desktop`.
pub fn needs_you(s: &Settings, e: Event, tab_is_current: bool, window_focused: bool) -> bool {
    s.events.contains(&e) && should_alert(tab_is_current, window_focused)
}

/// Whether a finished reply plays its single chime (never repeated).
pub fn done_chime(s: &Settings, tab_is_current: bool, window_focused: bool) -> bool {
    s.done_chime && !s.mute && should_alert(tab_is_current, window_focused)
}

/// The one repeating alert (a new one replaces it). Feed it the clock and the user's moves;
/// it says when to play. Times are passed in, so it's testable without waiting.
#[derive(Debug, Clone, PartialEq)]
pub struct Alert {
    pub tab: u64,
    started: Instant,
    /// Sounds played so far, including the first.
    played: u32,
    /// The window lost focus (or was hidden) since the alert began.
    away: bool,
    mute: bool,
    every: Duration,
    max: Duration,
}

/// After this long, a click or key in the alerting tab counts as coming back.
pub const GRACE: Duration = Duration::from_millis(400);

impl Alert {
    /// Starts an alert for `tab`; returns it and whether to play now.
    pub fn start(s: &Settings, tab: u64, now: Instant, window_focused: bool) -> (Alert, bool) {
        let a = Alert {
            tab,
            started: now,
            played: u32::from(!s.mute),
            away: !window_focused,
            mute: s.mute,
            every: s.every.max(Duration::from_millis(100)),
            max: s.max,
        };
        (a, !s.mute)
    }

    /// When `tick` next needs calling: the next repeat, or the end when muted.
    pub fn next(&self) -> Instant {
        if self.mute {
            self.started + self.max
        } else {
            self.started + self.every * self.played
        }
    }

    /// Call at or after `next()`. `Some(true)`: play now; `Some(false)`: nothing yet;
    /// `None`: the alert is over (max reached), drop it.
    pub fn tick(&mut self, now: Instant) -> Option<bool> {
        if now.duration_since(self.started) >= self.max {
            return None;
        }
        if self.mute || now < self.next() {
            return Some(false);
        }
        // Catch up without a burst if ticks were late.
        let since = now.duration_since(self.started).as_millis() / self.every.as_millis();
        self.played = since as u32 + 1;
        Some(true)
    }

    /// The window lost focus or was hidden.
    pub fn blur(&mut self) {
        self.away = true;
    }

    /// True when the alert should stop: the window came back (focus / visible) on its tab after
    /// having been away.
    pub fn focus(&self, current_tab: u64) -> bool {
        self.away && current_tab == self.tab
    }

    /// True when the alert should stop: its tab was opened.
    pub fn opened(&self, tab: u64) -> bool {
        tab == self.tab
    }

    /// True when the alert should stop: a click or key in throbac while on its tab, after GRACE.
    pub fn input(&self, current_tab: u64, now: Instant) -> bool {
        current_tab == self.tab && now.duration_since(self.started) > GRACE
    }

    /// Sounds played so far.
    pub fn played(&self) -> u32 {
        self.played
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// By hand only (it makes a sound): `cargo test -p termcode-chat plays_a_tone -- --ignored`.
    #[test]
    #[ignore]
    fn plays_a_tone() {
        play(Tone::Chime).unwrap();
        std::thread::sleep(Duration::from_millis(1500));
        assert!(play_file(Path::new("missing.wav")).is_err());
    }

    #[test]
    fn wav_bytes() {
        for t in Tone::ALL {
            let w = wav(t);
            assert_eq!(&w[..4], b"RIFF");
            assert_eq!(&w[8..16], b"WAVEfmt ");
            let len = u32::from_le_bytes(w[40..44].try_into().unwrap()) as usize;
            assert_eq!(w.len(), 44 + len);
            assert_eq!(
                u32::from_le_bytes(w[4..8].try_into().unwrap()) as usize,
                w.len() - 8
            );
            assert_eq!(Tone::from_name(t.name()), Some(t));
        }
        // Lengths: last note end + 50 ms tail.
        let secs = |t| samples(t).len() as f32 / RATE as f32;
        assert!((secs(Tone::Chime) - 0.53).abs() < 0.001);
        assert!((secs(Tone::Bell) - 1.15).abs() < 0.001);
        // Peak .22 per note (the bell's two notes add up), reached after the 12 ms attack.
        let peak = |t| samples(t).iter().fold(0f32, |m, s| m.max(s.abs()));
        assert!(
            (peak(Tone::Knock) - PEAK).abs() < 0.01,
            "{}",
            peak(Tone::Knock)
        );
        assert!((peak(Tone::Ping) - PEAK).abs() < 0.01);
        assert!(peak(Tone::Bell) > PEAK && peak(Tone::Bell) <= 0.44);
        let ping = samples(Tone::Ping);
        let early = ping[..(0.005 * RATE as f32) as usize]
            .iter()
            .fold(0f32, |m, s| m.max(s.abs()));
        assert!(early < 0.05, "attack ramps up: {early}");
        // The knock is two bursts with silence between (60 ms + tail, then at 150 ms).
        let k = samples(Tone::Knock);
        let at = |s: f32| k[(s * RATE as f32) as usize].abs();
        assert!(at(0.03) > 0.01 && at(0.13) < 0.001 && at(0.16) > 0.01);
        // The chime's second note is 1320 Hz: count zero crossings over 10 ms at 0.3 s.
        let c = samples(Tone::Chime);
        let from = (0.3 * RATE as f32) as usize;
        let win = &c[from..from + RATE as usize / 100];
        let crossings = win
            .windows(2)
            .filter(|p| (p[0] < 0.0) != (p[1] < 0.0))
            .count();
        assert!((25..=28).contains(&crossings), "{crossings}");
    }

    #[test]
    fn cache_file_is_written_once() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
            "../../target/test-tmp/tones-{}",
            std::process::id()
        ));
        let p = file_in(&dir, Tone::Ping).unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), wav(Tone::Ping));
        let t = std::fs::metadata(&p).unwrap().modified().unwrap();
        file_in(&dir, Tone::Ping).unwrap();
        assert_eq!(std::fs::metadata(&p).unwrap().modified().unwrap(), t);
        std::fs::remove_file(&p).unwrap();
        std::fs::remove_dir(&dir).unwrap();
    }

    #[test]
    fn repeats_every_two_seconds_for_two_minutes() {
        let s = Settings::default();
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let (mut a, now) = Alert::start(&s, 7, t0, true);
        assert!(now);
        assert_eq!(a.next(), at(2000));
        assert_eq!(a.tick(at(1999)), Some(false));
        assert_eq!(a.tick(at(2000)), Some(true));
        assert_eq!(a.next(), at(4000));
        // A late tick plays once and realigns, no burst.
        assert_eq!(a.tick(at(9100)), Some(true));
        assert_eq!(a.next(), at(10_000));
        assert_eq!(a.tick(at(9500)), Some(false));
        // Played at 0, 2, 4 … 118 s: 60 sounds; at 120 s it's over.
        let mut a = Alert::start(&s, 7, t0, true).0;
        let mut n = 1;
        loop {
            match a.tick(a.next()) {
                Some(true) => n += 1,
                Some(false) => {}
                None => break,
            }
        }
        assert_eq!((n, a.played()), (60, 60));
    }

    #[test]
    fn stopping_and_muting() {
        let s = Settings::default();
        let t0 = Instant::now();
        // Looking at that tab in a focused window: no alert at all.
        assert!(!should_alert(true, true));
        assert!(should_alert(false, true) && should_alert(true, false));
        // An event switched off never alerts.
        let mut quiet = s.clone();
        quiet.events.retain(|e| *e != Event::Question);
        assert!(needs_you(&quiet, Event::Plan, false, true));
        assert!(!needs_you(&quiet, Event::Question, false, false));
        assert!(!needs_you(&s, Event::Question, true, true));
        // Returning to the window counts only after being away, and only on that tab.
        let (mut a, _) = Alert::start(&s, 3, t0, true);
        assert!(!a.focus(3));
        a.blur();
        assert!(!a.focus(4) && a.focus(3));
        let (b, _) = Alert::start(&s, 3, t0, false);
        assert!(b.focus(3));
        assert!(a.opened(3) && !a.opened(4));
        // A click or key on that tab counts after 400 ms.
        assert!(!a.input(3, t0 + Duration::from_millis(300)));
        assert!(a.input(3, t0 + Duration::from_millis(500)) && !a.input(4, t0 + GRACE * 2));
        // Muted: never plays, still ends at max.
        let m = Settings {
            mute: true,
            ..s.clone()
        };
        let (mut a, now) = Alert::start(&m, 3, t0, false);
        assert!(!now);
        assert_eq!(a.next(), t0 + m.max);
        assert_eq!(a.tick(t0 + Duration::from_secs(4)), Some(false));
        assert_eq!(a.tick(a.next()), None);
        // The finished-reply chime.
        assert!(done_chime(&s, false, true));
        assert!(!done_chime(&s, true, true));
        assert!(!done_chime(&m, false, false));
        assert!(!done_chime(
            &Settings {
                done_chime: false,
                ..s
            },
            false,
            false
        ));
    }
}
