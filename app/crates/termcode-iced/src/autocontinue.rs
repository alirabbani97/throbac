//! Auto-continue: a Claude tab the usage limit stopped gets a short prompt a minute
//! after the limit resets, and once more five minutes later if it still hasn't started a turn.
//! throbac waits by itself: no model calls and nothing running in Claude meanwhile.
//!
//! Pure parts here (the waits, when each is due, a sleep gap, the reset in Claude Code's text);
//! main.rs finds the stops (a Chat tab's `Conversation::limit`, a Native tab's StopFailure hook)
//! and sends the prompts.

use std::collections::BTreeMap;

/// The first prompt, after the reset.
pub const FIRST: i64 = 60;
/// The retry, after the reset, for a tab that didn't start a turn.
pub const RETRY: i64 = 6 * 60;
/// Two ticks further apart than this: the PC slept (or the app was stopped).
pub const SLEPT: i64 = 90;
/// After a sleep, the prompt asking about overdue tabs continues them by itself after this.
pub const WAKE_GRACE: i64 = 60;

/// A tab waiting for the limit to reset.
#[derive(Debug, Clone, PartialEq)]
pub struct Wait {
    /// When the limit resets (Unix seconds).
    pub resets_at: i64,
    /// Prompts sent for this reset: 0, 1, or 2 (the retry too; no more after it).
    pub sent: u8,
    /// When the last one went (Unix seconds).
    pub last: Option<i64>,
    /// The user said not to continue it (this reset only).
    pub off: bool,
    /// Held while the after-sleep prompt asks about it.
    pub held: bool,
}

impl Wait {
    /// When its next prompt is due, if one is left.
    pub fn due(&self) -> Option<i64> {
        match self.sent {
            0 => Some(self.resets_at + FIRST),
            1 => Some((self.resets_at + RETRY).max(self.last.unwrap_or(0) + RETRY - FIRST)),
            _ => None,
        }
    }
}

#[derive(Debug, Default)]
pub struct Waits {
    tabs: BTreeMap<u64, Wait>,
    /// The reset and prompt count a tab last had, kept after its turn starts: a prompt that runs
    /// into the same limit again doesn't start the count over.
    past: BTreeMap<u64, (i64, u8)>,
}

impl Waits {
    pub fn get(&self, tab: u64) -> Option<&Wait> {
        self.tabs.get(&tab)
    }

    pub fn iter(&self) -> impl Iterator<Item = (u64, &Wait)> {
        self.tabs.iter().map(|(t, w)| (*t, w))
    }

    /// The limit stopped `tab`; it resets at `resets_at`. Nothing changes when it already waits
    /// for that reset.
    pub fn stopped(&mut self, tab: u64, resets_at: i64) {
        if self.tabs.get(&tab).is_some_and(|w| w.resets_at == resets_at) {
            return;
        }
        let sent = self.past.get(&tab).filter(|(r, _)| *r == resets_at).map_or(0, |(_, s)| *s);
        self.tabs.insert(tab, Wait { resets_at, sent, last: None, off: false, held: false });
    }

    /// A turn started in `tab` (a prompt went in, typed or sent by us): no more waiting.
    pub fn started(&mut self, tab: u64) {
        if let Some(w) = self.tabs.remove(&tab) {
            self.past.insert(tab, (w.resets_at, w.sent));
        }
    }

    /// The tab closed: forget it.
    pub fn forget(&mut self, tab: u64) {
        self.tabs.remove(&tab);
        self.past.remove(&tab);
    }

    /// "Don't continue" for this reset (or back on).
    pub fn set_off(&mut self, tab: u64, off: bool) {
        if let Some(w) = self.tabs.get_mut(&tab) {
            w.off = off;
        }
    }

    /// "Continue now": due at once.
    pub fn now(&mut self, tab: u64, now: i64) {
        if let Some(w) = self.tabs.get_mut(&tab).filter(|w| w.sent < 2) {
            w.off = false;
            w.held = false;
            w.resets_at = w.resets_at.min(now - RETRY);
            w.last = w.last.map(|l| l.min(now - RETRY));
        }
    }

    pub fn hold(&mut self, tabs: &[u64], held: bool) {
        for t in tabs {
            if let Some(w) = self.tabs.get_mut(t) {
                w.held = held;
            }
        }
    }

    /// The tabs whose prompt is due at `now` (each counted as sent), of those `on` allows.
    pub fn due(&mut self, now: i64, on: impl Fn(u64) -> bool) -> Vec<u64> {
        let mut out = Vec::new();
        for (tab, w) in &mut self.tabs {
            if w.off || w.held || !on(*tab) || w.due().is_none_or(|d| now < d) {
                continue;
            }
            w.sent += 1;
            w.last = Some(now);
            out.push(*tab);
        }
        out
    }

    /// The tabs whose next prompt fell due between `from` and `to` (a sleep), of those `on` allows.
    pub fn overdue(&self, from: i64, to: i64, on: impl Fn(u64) -> bool) -> Vec<u64> {
        self.tabs.iter().filter(|(t, w)| !w.off && on(**t) && w.due().is_some_and(|d| d > from && d <= to)).map(|(t, _)| *t).collect()
    }

    /// The soonest prompt still to come (for the wake timer), of those `on` allows.
    pub fn next(&self, on: impl Fn(u64) -> bool) -> Option<i64> {
        self.tabs.iter().filter(|(t, w)| !w.off && on(**t)).filter_map(|(_, w)| w.due()).min()
    }
}

/// What a waiting tab's line says: "continues at 17:01", "sent at 17:01 · again at 17:06", or
/// that both went unanswered. `clock` formats a time.
pub fn line(w: &Wait, on: bool, clock: impl Fn(i64) -> String) -> String {
    let reset = format!("Usage limit reached · resets {}", clock(w.resets_at));
    match (on && !w.off, w.sent, w.due()) {
        (false, _, _) => format!("{reset} · this tab won't continue by itself"),
        (true, 0, Some(d)) => format!("{reset} · throbac continues this tab at {}", clock(d)),
        (true, 1, Some(d)) => {
            format!("{reset} · continued at {} · tries again at {} if nothing happens", w.last.map(&clock).unwrap_or_default(), clock(d))
        }
        _ => format!("{reset} · sent twice, no turn started; send a prompt to continue"),
    }
}

/// The reset in Claude Code's limit line ("You've hit your limit · resets 5pm (Europe/Berlin)",
/// "resets 5:30pm", "resets Dec 3, 5pm"): the next such local time after `now`. `offset` gives
/// the local zone's offset (seconds east of UTC) at an instant.
pub fn reset_in_text(text: &str, now: i64, offset: impl Fn(i64) -> i64) -> Option<i64> {
    let rest = &text[text.find("resets ")? + "resets ".len()..];
    let words: Vec<&str> = rest.split_whitespace().take(4).collect();
    let (date, time) = match words.as_slice() {
        [m, d, t, ..] if month(m).is_some() => (Some((month(m)?, d.trim_end_matches(',').parse::<u32>().ok()?)), *t),
        [t, ..] => (None, *t),
        [] => return None,
    };
    let time = time.trim_end_matches([',', '.', ')']).to_ascii_lowercase();
    let (clock, pm) = match (time.strip_suffix("pm"), time.strip_suffix("am")) {
        (Some(c), _) => (c, Some(true)),
        (_, Some(c)) => (c, Some(false)),
        _ => (time.as_str(), None),
    };
    let (h, m) = clock.split_once(':').map_or((clock, "0"), |(h, m)| (h, m));
    let (mut h, m) = (h.parse::<i64>().ok()?, m.parse::<i64>().ok()?);
    if !(0..60).contains(&m) || !(0..24).contains(&h) {
        return None;
    }
    match pm {
        Some(true) if h < 12 => h += 12,
        Some(false) if h == 12 => h = 0,
        _ => {}
    }
    let local_day = |at: i64| (at + offset(at)).div_euclid(86_400);
    let at = |day: i64| {
        let naive = day * 86_400 + h * 3600 + m * 60;
        naive - offset(naive)
    };
    match date {
        Some((mon, d)) => {
            let (y, _, _) = civil(local_day(now));
            [y, y + 1].into_iter().map(|y| at(days(y, mon, d))).find(|&t| t > now - 3600)
        }
        None => {
            let today = local_day(now);
            Some(if at(today) > now - 60 { at(today) } else { at(today + 1) })
        }
    }
}

fn month(m: &str) -> Option<u32> {
    let i = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"]
        .iter()
        .position(|x| m.to_ascii_lowercase().starts_with(x))?;
    Some(i as u32 + 1)
}

/// Days since 1970-01-01 of a civil date (H. Hinnant's algorithm).
fn days(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Days since 1970-01-01 as (year, month 1–12, day 1–31) (Howard Hinnant's civil_from_days).
pub(crate) fn civil(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    const RESET: i64 = 1_767_632_400; // 2026-01-05 17:00 UTC

    #[test]
    fn first_prompt_then_one_retry() {
        let mut w = Waits::default();
        w.stopped(1, RESET);
        w.stopped(2, RESET);
        w.set_off(2, true);
        assert_eq!(w.due(RESET + 59, |_| true), Vec::<u64>::new(), "not yet");
        assert_eq!(w.due(RESET + 60, |_| true), [1], "a minute after; tab 2 said no");
        assert_eq!(w.due(RESET + 61, |_| true), Vec::<u64>::new(), "once");
        assert_eq!(w.get(1).unwrap().due(), Some(RESET + RETRY));
        assert_eq!(w.due(RESET + RETRY, |_| true), [1], "the retry, five minutes later");
        assert_eq!((w.get(1).unwrap().due(), w.due(RESET + 99_999, |_| true)), (None, vec![]), "no more after two");
        // A tab the workspace switch turns off waits, but isn't sent anything.
        w.stopped(3, RESET);
        assert_eq!(w.due(RESET + 60, |t| t != 3), Vec::<u64>::new());
    }

    #[test]
    fn a_started_turn_ends_the_wait_and_the_count_is_kept() {
        let mut w = Waits::default();
        w.stopped(1, RESET);
        assert_eq!(w.due(RESET + 60, |_| true), [1]);
        w.started(1);
        assert!(w.get(1).is_none());
        // The prompt ran into the same limit: only the retry is left, not a fresh first.
        w.stopped(1, RESET);
        assert_eq!((w.get(1).unwrap().sent, w.due(RESET + 70, |_| true)), (1, vec![]));
        assert_eq!(w.due(RESET + RETRY + 10, |_| true), [1]);
        // A new limit later: counted from zero.
        w.started(1);
        w.stopped(1, RESET + 18_000);
        assert_eq!(w.get(1).unwrap().sent, 0);
        // Woken late: the first goes now, the retry a full gap after it.
        let mut late = Waits::default();
        late.stopped(4, RESET);
        assert_eq!(late.due(RESET + 3600, |_| true), [4]);
        assert_eq!(late.get(4).unwrap().due(), Some(RESET + 3600 + RETRY - FIRST));
    }

    #[test]
    fn sleep_gaps_and_the_wake_timer() {
        let mut w = Waits::default();
        w.stopped(1, RESET);
        w.stopped(2, RESET + 7200);
        assert_eq!(w.overdue(RESET - 600, RESET + 1800, |_| true), [1], "slept past tab 1's time only");
        assert_eq!(w.next(|_| true), Some(RESET + FIRST));
        w.hold(&[1], true);
        assert_eq!(w.due(RESET + 1800, |_| true), Vec::<u64>::new(), "held while the wake prompt asks");
        w.hold(&[1], false);
        w.now(2, RESET + 1800);
        assert_eq!(w.due(RESET + 1800, |_| true), [1, 2], "Continue now");
        assert_eq!(w.next(|t| t != 1), Some(RESET + 1800 + RETRY - FIRST));
    }

    #[test]
    fn lines() {
        let clock = |t: i64| format!("{:02}:{:02}", (t % 86_400) / 3600, (t % 3600) / 60);
        let mut w = Wait { resets_at: RESET, sent: 0, last: None, off: false, held: false };
        assert_eq!(line(&w, true, clock), "Usage limit reached · resets 17:00 · throbac continues this tab at 17:01");
        assert_eq!(line(&w, false, clock), "Usage limit reached · resets 17:00 · this tab won't continue by itself");
        (w.sent, w.last) = (1, Some(RESET + 60));
        assert_eq!(
            line(&w, true, clock),
            "Usage limit reached · resets 17:00 · continued at 17:01 · tries again at 17:06 if nothing happens"
        );
        w.sent = 2;
        assert!(line(&w, true, clock).ends_with("sent twice, no turn started; send a prompt to continue"));
    }

    #[test]
    fn reset_times_in_claude_codes_text() {
        // Berlin in winter: UTC+1. 2026-01-05 10:00 local.
        let zone = |_: i64| 3600;
        let now = days(2026, 1, 5) * 86_400 + 9 * 3600;
        let local = |y, m, d, h: i64, min: i64| days(y, m, d) * 86_400 + h * 3600 + min * 60 - 3600;
        let r = |t: &str| reset_in_text(t, now, zone);
        assert_eq!(r("You've hit your limit · resets 5pm (Europe/Berlin)"), Some(local(2026, 1, 5, 17, 0)));
        assert_eq!(r("You've hit your session limit · resets 5:30am"), Some(local(2026, 1, 6, 5, 30)), "already past today: tomorrow");
        assert_eq!(r("resets 12am"), Some(local(2026, 1, 6, 0, 0)));
        assert_eq!(r("resets 12:15pm"), Some(local(2026, 1, 5, 12, 15)));
        assert_eq!(r("You've hit your weekly limit · resets Jan 9, 5pm (Europe/Berlin)"), Some(local(2026, 1, 9, 17, 0)));
        assert_eq!(r("resets Jan 2, 9am"), Some(local(2027, 1, 2, 9, 0)), "past this year: next year's");
        assert_eq!((r("You've hit your limit"), r("resets soon"), r("resets 25pm")), (None, None, None));
        assert_eq!(civil(days(2028, 2, 29)), (2028, 2, 29));
    }
}
