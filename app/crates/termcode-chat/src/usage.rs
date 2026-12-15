//! Claude Code's context and plan usage (control requests `get_context_usage` and `get_usage`,
//! shapes captured from 2.1.325, see tests/fixtures/usage.json) and the Usage block's rows in
//! the prototype's wording. Both calls are experimental upstream, so every field is optional and
//! parsing never fails: a missing piece shows as "–".
use serde_json::Value;

use crate::Rgb;
use crate::settings::Clock;
use crate::statusline::ramp;
use crate::style::DIM;

/// One slice of the context window.
#[derive(Debug, Clone, PartialEq)]
pub struct Category {
    pub id: String,
    pub name: String,
    pub tokens: u64,
    /// used, deferred, buffer, free …
    pub kind: String,
}

/// `get_context_usage`'s answer.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Context {
    pub used: Option<u64>,
    pub max: Option<u64>,
    pub percent: Option<f64>,
    pub model: Option<String>,
    pub categories: Vec<Category>,
    /// Where auto-compact kicks in (tokens), if it's on.
    pub auto_compact_at: Option<u64>,
    /// The model's own window. `max` is smaller when an auto-compact window is set (the
    /// `/autocompact` command, the `autoCompactWindow` setting, `CLAUDE_CODE_AUTO_COMPACT_WINDOW`).
    pub raw_max: Option<u64>,
    /// Where the auto-compact window comes from, as Claude Code names it ("model-default", …).
    pub compact_source: Option<String>,
}

impl Context {
    pub fn parse(v: &Value) -> Context {
        let u = |k: &str| v.get(k).and_then(Value::as_u64);
        let on = v.get("isAutoCompactEnabled").and_then(Value::as_bool) != Some(false);
        Context {
            used: u("totalTokens"),
            max: u("maxTokens"),
            percent: v.get("percentage").and_then(Value::as_f64).or_else(|| {
                let (used, max) = (u("totalTokens")?, u("maxTokens")?);
                (max > 0).then(|| used as f64 * 100.0 / max as f64)
            }),
            model: v.get("model").and_then(Value::as_str).map(str::to_owned),
            categories: v
                .get("categories")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|c| {
                    Some(Category {
                        id: c.get("id")?.as_str()?.to_owned(),
                        name: c
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned(),
                        tokens: c.get("tokens").and_then(Value::as_u64).unwrap_or(0),
                        kind: c
                            .get("kind")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned(),
                    })
                })
                .collect(),
            auto_compact_at: u("autoCompactThreshold").filter(|_| on),
            raw_max: u("rawMaxTokens"),
            compact_source: v.get("autocompactSource").and_then(Value::as_str).map(str::to_owned),
        }
    }
}

/// A rate-limit window.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Window {
    pub percent: Option<f64>,
    /// Unix seconds (UTC).
    pub resets_at: Option<i64>,
}

/// `get_usage`'s answer.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Usage {
    /// subscription_type: pro, max …
    pub plan: Option<String>,
    pub cost_usd: Option<f64>,
    pub lines_added: Option<u64>,
    pub lines_removed: Option<u64>,
    /// The 5-hour window.
    pub session: Option<Window>,
    /// The weekly window for all models.
    pub weekly: Option<Window>,
    /// Weekly windows for one model ("Fable", …).
    pub scoped: Vec<(String, Window)>,
}

impl Usage {
    /// Prefers `rate_limits.limits[]` (kind session / weekly_all / weekly_scoped) and falls back
    /// to `five_hour` / `seven_day` / `model_scoped`.
    pub fn parse(v: &Value) -> Usage {
        let s = &v["session"];
        let rl = &v["rate_limits"];
        let window = |w: &Value, pct: &str| -> Option<Window> {
            w.is_object().then(|| Window {
                percent: w.get(pct).and_then(Value::as_f64),
                resets_at: w.get("resets_at").and_then(Value::as_str).and_then(rfc3339),
            })
        };
        let limits: Vec<&Value> = rl
            .get("limits")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .collect();
        let kind = |k: &str| {
            limits
                .iter()
                .find(|l| l["kind"] == k)
                .and_then(|l| window(l, "percent"))
        };
        let mut scoped: Vec<(String, Window)> = limits
            .iter()
            .filter(|l| l["kind"] == "weekly_scoped")
            .filter_map(|l| {
                let name = l.pointer("/scope/model/display_name")?.as_str()?;
                Some((name.to_owned(), window(l, "percent")?))
            })
            .collect();
        if scoped.is_empty() {
            scoped = rl
                .get("model_scoped")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|m| {
                    Some((
                        m.get("display_name")?.as_str()?.to_owned(),
                        window(m, "utilization")?,
                    ))
                })
                .collect();
        }
        Usage {
            plan: v
                .get("subscription_type")
                .and_then(Value::as_str)
                .map(str::to_owned),
            cost_usd: s.get("total_cost_usd").and_then(Value::as_f64),
            lines_added: s.get("total_lines_added").and_then(Value::as_u64),
            lines_removed: s.get("total_lines_removed").and_then(Value::as_u64),
            session: kind("session").or_else(|| window(&rl["five_hour"], "utilization")),
            weekly: kind("weekly_all").or_else(|| window(&rl["seven_day"], "utilization")),
            scoped,
        }
    }
}

impl Usage {
    /// The limits in a Native tab's status-line JSON (Claude Code's `rate_limits`: `five_hour` and
    /// `seven_day`, each `used_percentage` and `resets_at` in Unix seconds). None when it has none
    /// (a session that hasn't asked the API anything yet).
    pub fn from_status_line(v: &Value) -> Option<Usage> {
        let rl = v.get("rate_limits").filter(|r| r.is_object())?;
        let window = |w: &Value| -> Option<Window> {
            w.is_object().then(|| Window { percent: w.get("used_percentage").and_then(Value::as_f64), resets_at: w.get("resets_at").and_then(Value::as_i64) })
        };
        let u = Usage { session: window(&rl["five_hour"]), weekly: window(&rl["seven_day"]), ..Default::default() };
        (u.session.is_some() || u.weekly.is_some()).then_some(u)
    }
}

/// "2026-01-05T14:00:00.568179+00:00" (or …Z) → Unix seconds.
pub fn rfc3339(s: &str) -> Option<i64> {
    let n = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let (y, mo, d, h, mi, se) = (
        n(0..4)?,
        n(5..7)?,
        n(8..10)?,
        n(11..13)?,
        n(14..16)?,
        n(17..19)?,
    );
    let rest = s
        .get(19..)?
        .trim_start_matches(|c: char| c == '.' || c.is_ascii_digit());
    let offset = match rest {
        "Z" | "z" | "" => 0,
        _ => {
            let sign = match rest.as_bytes()[0] {
                b'+' => 1,
                b'-' => -1,
                _ => return None,
            };
            let oh: i64 = rest.get(1..3)?.parse().ok()?;
            let om: i64 = rest.get(4..6)?.parse().ok()?;
            sign * (oh * 3600 + om * 60)
        }
    };
    Some(days_from_civil(y, mo, d) * 86400 + h * 3600 + mi * 60 + se - offset)
}

/// Days since 1970-01-01 (Howard Hinnant's algorithm).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The time of day of `local` (Unix seconds already shifted to local time): "14:05", or
/// "2:05 PM" with the 12-hour clock.
pub fn clock_time(local: i64, clock: Clock) -> String {
    let secs = local.rem_euclid(86400);
    let (h, m) = (secs / 3600, secs % 3600 / 60);
    match clock {
        Clock::H24 => format!("{h:02}:{m:02}"),
        Clock::H12 => format!("{}:{m:02} {}", (h + 11) % 12 + 1, if h < 12 { "AM" } else { "PM" }),
    }
}

/// "resets 14:20" when it's within a day, else "resets Thu 09:00"; with the 12-hour clock
/// "resets 2:20 PM" / "resets Thu 9:00 AM". `offset` is the local UTC offset in seconds at that
/// time.
pub fn resets(at: i64, now: i64, offset: i64, clock: Clock) -> String {
    let local = at + offset;
    let days = local.div_euclid(86400);
    let hm = clock_time(local, clock);
    if at - now < 86400 {
        format!("resets {hm}")
    } else {
        const DAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"]; // 1970-01-01 was a Thursday
        format!("resets {} {hm}", DAYS[days.rem_euclid(7) as usize])
    }
}

/// The local UTC offset in seconds at Unix time `at` (DST-aware), from the C library's zone data.
#[cfg(unix)]
pub fn local_offset(at: i64) -> i64 {
    let t = at as libc::time_t;
    // SAFETY: localtime_r is the reentrant form: it reads `t` and writes only into `tm`, a
    // zero-initialised value we own (all-zero is a valid `tm`); a null return means failure.
    let tm = unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        (!libc::localtime_r(&t, &mut tm).is_null()).then_some(tm)
    };
    #[allow(clippy::useless_conversion)] // c_long is i32 on 32-bit targets
    tm.map_or(0, |tm| i64::from(tm.tm_gmtoff))
}

/// Windows: the C runtime's `_localtime64_s`, which reads the system time zone (DST-aware), turned
/// back into seconds: local wall time minus `at`.
#[cfg(windows)]
pub fn local_offset(at: i64) -> i64 {
    /// The CRT's `struct tm`: nine ints.
    #[repr(C)]
    #[derive(Default)]
    struct Tm {
        sec: i32,
        min: i32,
        hour: i32,
        mday: i32,
        mon: i32,
        year: i32,
        wday: i32,
        yday: i32,
        isdst: i32,
    }
    unsafe extern "C" {
        fn _localtime64_s(tm: *mut Tm, t: *const i64) -> i32;
    }
    let mut tm = Tm::default();
    // SAFETY: the reentrant form: reads `at`, writes only into `tm`, a value we own; non-zero
    // is an error (then UTC).
    if unsafe { _localtime64_s(&mut tm, &at) } != 0 {
        return 0;
    }
    let day = days_from_civil(i64::from(tm.year) + 1900, i64::from(tm.mon) + 1, i64::from(tm.mday));
    day * 86400 + i64::from(tm.hour) * 3600 + i64::from(tm.min) * 60 + i64::from(tm.sec) - at
}

/// Other targets: UTC until they get their own zone lookup.
#[cfg(not(any(unix, windows)))]
pub fn local_offset(_at: i64) -> i64 {
    0
}

/// Now, in Unix seconds.
pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// The plan's name as Claude Code shows it in its header ("Ultra"): `oauthAccount.planDisplayName`
/// in its global config (`~/.claude.json`), stored from the account's profile. `subscription_type`
/// alone can say "max" for a plan with its own name.
pub fn plan_display(claude_json: &str) -> Option<String> {
    let v: Value = serde_json::from_str(claude_json).ok()?;
    let name = v.get("oauthAccount")?.get("planDisplayName")?.as_str()?.trim();
    (!name.is_empty()).then(|| name.to_owned())
}

/// "Pro", "Max" …
pub fn plan_name(plan: &str) -> String {
    let mut c = plan.chars();
    c.next().map_or(String::new(), |f| {
        f.to_uppercase().collect::<String>() + c.as_str()
    })
}

/// "48k", "1M", "200k".
pub fn tokens(n: u64) -> String {
    if n >= 1_000_000 && n.is_multiple_of(100_000) {
        let m = n as f64 / 1_000_000.0;
        format!(
            "{}M",
            if m.fract() == 0.0 {
                format!("{m:.0}")
            } else {
                format!("{m:.1}")
            }
        )
    } else {
        format!("{}k", (n as f64 / 1000.0).round())
    }
}

/// One row of the Usage block.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    /// "Session", "Weekly · all models", "Weekly · Fable", "Context".
    pub label: String,
    /// For the collapsed one-line summary: "Session", "Week", "Fable", "Context".
    pub short: String,
    /// "5-hour", "this tab".
    pub tag: Option<&'static str>,
    pub percent: Option<f64>,
    /// "resets 14:20", "48k / 1M".
    pub note: String,
    /// The ramp colour for the percentage and the bar; DIM when unknown.
    pub color: Rgb,
}

/// The rows, as in the prototype: session, weekly, each scoped weekly, then this tab's context.
/// `offset` gives the local UTC offset at a time: `local_offset` in the app, `|_| 0` for UTC.
pub fn rows(u: &Usage, ctx: Option<&Context>, now: i64, offset: impl Fn(i64) -> i64, clock: Clock) -> Vec<Row> {
    let row = |label: String, short: &str, tag, percent: Option<f64>, note: String| Row {
        color: percent.map_or(DIM, ramp),
        label,
        short: short.to_owned(),
        tag,
        percent,
        note,
    };
    let note = |w: &Window| {
        w.resets_at
            .map_or(String::new(), |t| resets(t, now, offset(t), clock))
    };
    let mut out = Vec::new();
    let s = u.session.unwrap_or_default();
    out.push(row(
        "Session".into(),
        "Session",
        Some("5-hour"),
        s.percent,
        note(&s),
    ));
    let w = u.weekly.unwrap_or_default();
    out.push(row(
        "Weekly · all models".into(),
        "Week",
        None,
        w.percent,
        note(&w),
    ));
    for (name, w) in &u.scoped {
        out.push(row(
            format!("Weekly · {name}"),
            name,
            None,
            w.percent,
            note(w),
        ));
    }
    let c = ctx.cloned().unwrap_or_default();
    let size = context_note(&c);
    out.push(row(
        "Context".into(),
        "Context",
        Some("this tab"),
        c.percent,
        size,
    ));
    out
}

/// The Context row's note: used / window, where auto-compact runs, and, when the window is an
/// auto-compact window smaller than the model's, the model's window and who set it.
pub fn context_note(c: &Context) -> String {
    let (Some(used), Some(max)) = (c.used, c.max) else { return String::new() };
    let mut s = format!("{} / {}", tokens(used), tokens(max));
    if let Some(at) = c.auto_compact_at {
        s += &format!(" · auto-compact at {}", tokens(at));
    }
    if let Some(raw) = c.raw_max.filter(|&r| r > max) {
        let by = match c.compact_source.as_deref() {
            Some(src) if src != "model-default" => format!(" ({})", src.replace('-', " ")),
            _ => String::new(),
        };
        s += &format!("\nmodel window {}; {} is the auto-compact window{by}", tokens(raw), tokens(max));
    }
    s
}

/// A percentage as shown: "64%", or "–".
pub fn percent(p: Option<f64>) -> String {
    p.map_or("–".into(), |p| format!("{}%", p.round()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample() -> Value {
        serde_json::from_str(include_str!("../tests/fixtures/usage.json")).unwrap()
    }

    /// Windows: the offset matches the system time zone's, as .NET reports it (TZ unset, as
    /// for a user's apps).
    #[cfg(windows)]
    #[test]
    fn windows_offset_is_the_system_zone() {
        if std::env::var_os("TZ").is_some() {
            return;
        }
        let at = now();
        let ps = std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command", "[int][TimeZoneInfo]::Local.GetUtcOffset([DateTimeOffset]::UtcNow).TotalSeconds"])
            .output()
            .unwrap();
        let want: i64 = String::from_utf8_lossy(&ps.stdout).trim().parse().unwrap();
        assert_eq!(local_offset(at), want);
    }

    #[test]
    fn parses_the_captured_shapes() {
        let v = sample();
        let c = Context::parse(&v["get_context_usage"]);
        assert_eq!(
            (c.used, c.max, c.percent),
            (Some(48_400), Some(1_000_000), Some(24.0))
        );
        assert_eq!(c.model.as_deref(), Some("claude-sonnet-5-5"));
        assert_eq!(c.categories.len(), 9);
        assert_eq!(c.categories[2].kind, "deferred");
        assert_eq!(c.auto_compact_at, Some(967_000));
        assert_eq!((c.raw_max, c.compact_source.as_deref()), (Some(1_000_000), Some("model-default")));
        assert_eq!(context_note(&c), "48k / 1M · auto-compact at 967k");
        // An auto-compact window under the model's: said, with who set it.
        let small = Context { max: Some(500_000), auto_compact_at: Some(483_000), compact_source: Some("user-setting".into()), ..c.clone() };
        assert_eq!(context_note(&small), "48k / 500k · auto-compact at 483k\nmodel window 1M; 500k is the auto-compact window (user setting)");
        let off = Context { auto_compact_at: None, ..c.clone() };
        assert_eq!(context_note(&off), "48k / 1M");

        let u = Usage::parse(&v["get_usage"]);
        assert_eq!(u.plan.as_deref(), Some("max"));
        assert_eq!(
            (u.cost_usd, u.lines_added, u.lines_removed),
            (Some(1.84), Some(12), Some(3))
        );
        let jan5_14h = rfc3339("2026-01-05T14:00:00Z").unwrap();
        assert_eq!(
            u.session,
            Some(Window {
                percent: Some(64.0),
                resets_at: Some(jan5_14h)
            })
        );
        assert_eq!(u.weekly.unwrap().percent, Some(41.0));
        assert_eq!(u.scoped.len(), 1);
        assert_eq!(
            (u.scoped[0].0.as_str(), u.scoped[0].1.percent),
            ("Fable", Some(18.0))
        );
    }

    #[test]
    fn falls_back_and_never_fails() {
        // No limits[]: five_hour / seven_day / model_scoped.
        let mut v = sample()["get_usage"].clone();
        v["rate_limits"].as_object_mut().unwrap().remove("limits");
        v["rate_limits"]["five_hour"]["utilization"] = json!(70);
        let u = Usage::parse(&v);
        assert_eq!(u.session.unwrap().percent, Some(70.0));
        assert_eq!(u.scoped[0].0, "Fable");
        // Anything else: empty, no panic.
        for junk in [
            json!(null),
            json!([]),
            json!("x"),
            json!({"rate_limits": 3, "session": []}),
        ] {
            assert_eq!(Usage::parse(&junk), Usage::default());
            assert_eq!(Context::parse(&junk), Context::default());
        }
        // A percentage missing but tokens there.
        let c = Context::parse(&json!({"totalTokens": 50, "maxTokens": 200}));
        assert_eq!(c.percent, Some(25.0));
        let rows = rows(&Usage::default(), None, 0, |_| 0, Clock::H24);
        assert_eq!(rows.len(), 3);
        assert!(
            rows.iter()
                .all(|r| r.percent.is_none() && r.color == DIM && r.note.is_empty())
        );
        assert_eq!(percent(None), "–");
        // Whatever the machine's zone: whole minutes, within ±14 h.
        let off = local_offset(now());
        assert!(off.abs() <= 14 * 3600 && off % 60 == 0, "{off}");
    }

    #[test]
    fn times_and_rows_in_the_prototypes_wording() {
        assert_eq!(rfc3339("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            rfc3339("2026-01-05T14:00:00.568179+00:00"),
            Some(1_767_621_600)
        );
        assert_eq!(rfc3339("2026-01-05T16:00:00+02:00"), Some(1_767_621_600));
        assert_eq!(rfc3339("2026-01-05"), None);
        let at = 1_767_621_600; // Mon 2026-01-05 14:00 UTC
        assert_eq!(resets(at, at - 3600, 0, Clock::H24), "resets 14:00");
        assert_eq!(resets(at, at - 3600, 5 * 3600, Clock::H24), "resets 19:00");
        assert_eq!(resets(at, at - 3 * 86400, 0, Clock::H24), "resets Mon 14:00");
        assert_eq!(resets(at, at - 3 * 86400, 11 * 3600, Clock::H24), "resets Tue 01:00");
        // 12-hour: noon is 12 PM, midnight 12 AM, no leading zero.
        assert_eq!(resets(at, at - 3600, 5 * 3600, Clock::H12), "resets 7:00 PM");
        assert_eq!(resets(at, at - 3 * 86400, 11 * 3600, Clock::H12), "resets Tue 1:00 AM");
        assert_eq!(resets(at, at - 3600, -2 * 3600, Clock::H12), "resets 12:00 PM");
        assert_eq!(resets(at, at - 3600, 10 * 3600, Clock::H12), "resets 12:00 AM");

        let v = sample();
        let u = Usage::parse(&v["get_usage"]);
        let c = Context::parse(&v["get_context_usage"]);
        let now = at - 107 * 60;
        let r = rows(&u, Some(&c), now, |_| 0, Clock::H24);
        let shown: Vec<(String, &str, String, String)> = r
            .iter()
            .map(|r| {
                (
                    r.label.clone(),
                    r.short.as_str(),
                    percent(r.percent),
                    r.note.clone(),
                )
            })
            .collect();
        assert_eq!(
            shown,
            [
                (
                    "Session".into(),
                    "Session",
                    "64%".into(),
                    "resets 14:00".into()
                ),
                (
                    "Weekly · all models".into(),
                    "Week",
                    "41%".into(),
                    "resets Thu 04:00".into()
                ),
                (
                    "Weekly · Fable".into(),
                    "Fable",
                    "18%".into(),
                    "resets Thu 03:59".into()
                ),
                ("Context".into(), "Context", "24%".into(), "48k / 1M · auto-compact at 967k".into()),
            ]
        );
        assert_eq!((r[0].tag, r[3].tag), (Some("5-hour"), Some("this tab")));
        assert_eq!(r[0].color, ramp(64.0));
        assert_eq!(
            (tokens(200_000), tokens(1_500_000), plan_name("max")),
            ("200k".into(), "1.5M".into(), "Max".into())
        );
    }

    #[test]
    fn plan_display_from_claude_json() {
        assert_eq!(plan_display(r#"{"oauthAccount":{"planDisplayName":"Ultra","billingType":"stripe_subscription"}}"#).as_deref(), Some("Ultra"));
        assert_eq!(plan_display(r#"{"oauthAccount":{"planDisplayName":""}}"#), None);
        assert_eq!(plan_display(r#"{"oauthAccount":{}}"#), None);
        assert_eq!(plan_display("not json"), None);
    }

    /// A Native tab's status line carries the limits as percentages and Unix-second resets.
    #[test]
    fn limits_from_the_status_line() {
        let v: Value = serde_json::from_str(r#"{"rate_limits":{"five_hour":{"used_percentage":3,"resets_at":1796939400},"seven_day":{"used_percentage":48,"resets_at":1797134400}}}"#).unwrap();
        let u = Usage::from_status_line(&v).unwrap();
        assert_eq!(u.session, Some(Window { percent: Some(3.0), resets_at: Some(1796939400) }));
        assert_eq!(u.weekly.and_then(|w| w.percent), Some(48.0));
        assert_eq!(Usage::from_status_line(&serde_json::json!({"model": {}})), None);
    }
}
