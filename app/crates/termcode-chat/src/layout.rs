//! One conversation item → a `Block` of rows (section 9), in Claude Code's own format: ⏺ bullets,
//! markdown, `⏺ Name(arg)` tool calls with their `⎿` result, Edit/Write diffs, the collapsed
//! "✻ Thought" line and the one-line notes left by resolved requests.
use serde_json::Value;
use termcode_core::conversation::{Item, RequestState, TaskState, Tool};

use crate::build::{Builder, Span, deco, pad, spans};
use crate::diff::{self, Op};
use crate::{Block, Cell, Foot, Gate, Opts, Rgb, Row, Style, Turn, TurnState, md, style, syntax, took};

/// Your messages: text from col 2, the white line in col 0.
pub const USER_INDENT: usize = 2;
/// Claude's ⏺ column; its text starts two cells right, its grey line sits in col 3.
pub const BULLET: usize = 5;
/// Tool result lines start after "  ⎿  ".
const RESULT: usize = BULLET + 5;
/// Collapsed tool results show this many lines, then "… +N lines".
const RESULT_LINES: usize = 3;
/// Collapsed diffs show this many lines.
const DIFF_LINES: usize = 20;
/// A call's head shows at most this many rows, then "…", until the call is expanded.
const HEAD_ROWS: usize = 2;

/// Lays out one item. Pending requests and empty replies draw nothing.
pub fn layout(item: &Item, opts: &Opts) -> Block {
    let mut b = Builder::new(opts.cols);
    match item {
        Item::User { text, images, .. } => {
            let tags: String = (1..=*images).map(|n| format!("[Image #{n}] ")).collect();
            // A light grey band from col 1: col 0 stays clear, so the white line still shows.
            let mut indent = pad(1);
            indent.extend(deco(&" ".repeat(USER_INDENT - 1), Style { bg: Some(style::YOU_BG), ..Style::default() }));
            for line in (tags + text).split('\n') {
                let mut s = spans(&expand_tabs(line), Style::fg(style::WHITE));
                b.autolink(&mut s);
                b.line(&indent, &indent, &s, Some(style::YOU_BG));
            }
            b.rule(0, style::LINE_YOU);
            return b.block;
        }
        Item::Assistant { text, done } => {
            let text = if *done {
                text.into()
            } else {
                md::close_open(text)
            };
            if text.trim().is_empty() {
                return Block::default();
            }
            md::render(&mut b, &text, BULLET);
        }
        Item::Thinking { text, done } => {
            let head = if *done {
                "✻ Thought"
            } else {
                "✻ Thinking…"
            };
            // Upright: the fallback fonts have no italic face for the ✻.
            let mut row = pad(BULLET);
            row.extend(deco(head, Style::fg(style::DIM)));
            b.deco_row(row);
            time(&mut b, opts.took);
            if !text.trim().is_empty() {
                b.block.toggles.push(0);
            }
            if opts.expanded {
                plain(
                    &mut b,
                    text.trim(),
                    Style {
                        italic: true,
                        ..Style::fg(style::DIM)
                    },
                    BULLET + 2,
                );
            }
        }
        // Their request's note ("Answered:", "Plan approved") stands for these calls.
        Item::Tool(t) if matches!(t.name.as_str(), "AskUserQuestion" | "ExitPlanMode") => {
            return Block::default();
        }
        Item::Tool(t) => tool(&mut b, t, opts),
        Item::Request {
            tool_name,
            input,
            state,
            reply,
            tool_use_id,
            ..
        } => {
            // A permission request paired with its tool call: the call shows the outcome.
            let paired = tool_use_id.is_some()
                && !matches!(tool_name.as_str(), "AskUserQuestion" | "ExitPlanMode");
            if paired || !request(&mut b, tool_name, input, *state, reply.as_ref(), &opts.cwd) {
                return Block::default();
            }
            // Expanded, the plan note shows the plan itself.
            if tool_name == "ExitPlanMode" && input["plan"].is_string() {
                b.block.toggles.push(0);
            }
            if let ("ExitPlanMode", true, Some(plan)) =
                (tool_name.as_str(), opts.expanded, input["plan"].as_str())
            {
                b.blank();
                md::render_body(&mut b, plan, BULLET + 2);
            }
        }
        Item::Compacted { .. } => {
            let mut row = pad(BULLET);
            row.extend(deco("⏺ Conversation compacted", Style::fg(style::DIM)));
            b.deco_row(row);
        }
        // Item variants this crate doesn't know yet draw nothing, so core can add one first.
        #[allow(unreachable_patterns)]
        _ => return Block::default(),
    }
    b.rule(BULLET - 2, style::LINE_CLAUDE);
    b.block
}

/// Plain lines from column `col`, autolinked.
fn plain(b: &mut Builder, text: &str, st: Style, col: usize) {
    for line in text.split('\n') {
        let mut s = spans(&expand_tabs(line), st);
        b.autolink(&mut s);
        b.line(&pad(col), &pad(col), &s, None);
    }
}

/// The `⏺` head row: bullet in `bullet` colour, then `content`.
fn head(b: &mut Builder, bullet: Rgb, content: &[Span]) {
    head_lines(b, bullet, std::slice::from_ref(&content.to_vec()));
}

/// A head of several lines: the bullet on the first, the others in line with its text.
fn head_lines(b: &mut Builder, bullet: Rgb, lines: &[Vec<Span>]) {
    let mut first = pad(BULLET);
    first.extend(deco("⏺ ", Style::fg(bullet)));
    let cont = pad(BULLET + 2);
    for (k, l) in lines.iter().enumerate() {
        b.line(if k == 0 { &first } else { &cont }, &cont, l, None);
    }
}

/// Keeps the rows before `at`, the last of them ending in a dim "…" (dead: copy skips it).
fn cut(b: &mut Builder, at: usize) {
    b.block.rows.truncate(at);
    let cols = b.cols;
    if let Some(r) = b.block.rows.last_mut() {
        r.wrapped = false;
        while r.cells.len() >= cols {
            // A wide char goes whole.
            if r.cells.pop().is_some_and(|c| c.ch == '\0') {
                r.cells.pop();
            }
        }
        r.cells.push(Cell { ch: '…', style: Style::fg(style::DIM), dead: true, link: None });
    }
}

/// A steps toggle, on Claude's line between your message, its messages and its reply: `▸ 14 steps ·
/// 6 commands, 4 reads, 2 edits`, `▸ 9 steps · running: cargo test`, `▸ thought`; "· 1 failed"
/// red. Every cell is dead (copy and find skip it); a click on any of its rows opens the steps.
pub(crate) fn turn_block(t: &Turn, cols: usize) -> Block {
    let mut b = Builder::new(cols);
    let busy = matches!(t.state, TurnState::Live(_) | TurnState::Waiting);
    let mut parts: Vec<(String, Rgb)> = Vec::new();
    if t.steps > 0 {
        parts.push((format!("{} step{}", t.steps, if t.steps == 1 { "" } else { "s" }), style::MUTED));
        // While Claude works the current step matters more than the tally.
        if !busy && !t.kinds.is_empty() {
            parts.push((t.kinds.clone(), style::MUTED));
        }
    } else if t.thought && !matches!(t.state, TurnState::Live(_)) {
        parts.push(("thought".into(), style::MUTED));
    }
    if t.failed > 0 {
        parts.push((format!("{} failed", t.failed), style::ERR));
    }
    if let Some(ms) = t.took {
        parts.push((took(ms), style::DIM));
    }
    let used: usize = parts.iter().map(|p| p.0.chars().count() + 3).sum();
    match &t.state {
        TurnState::Done if parts.is_empty() => parts.push(("steps".into(), style::MUTED)),
        TurnState::Done => {}
        TurnState::Waiting => parts.push(("waiting for you".into(), style::WORKING)),
        TurnState::Interrupted => parts.push(("interrupted".into(), style::DIM)),
        TurnState::Live(now) => {
            // Cut to stay on one row where there is room for a dozen chars.
            let room = cols.saturating_sub(BULLET + 2 + used).max(12);
            let now = if now.chars().count() > room { now.chars().take(room - 1).collect::<String>() + "…" } else { now.clone() };
            parts.push((now, style::WORKING));
        }
    }
    let mut s: Vec<Span> = Vec::new();
    for (k, (text, fg)) in parts.iter().enumerate() {
        if k > 0 {
            s.extend(spans(" · ", Style::fg(style::DIM)));
        }
        s.extend(spans(text, Style::fg(*fg)));
    }
    let mut first = pad(BULLET);
    first.extend(deco("▸ ", Style::fg(style::DIM)));
    b.line(&first, &pad(BULLET + 2), &s, None);
    for c in b.block.rows.iter_mut().flat_map(|r| r.cells.iter_mut()) {
        c.dead = true;
    }
    b.block.toggles.extend(0..b.block.rows.len());
    b.rule(BULLET - 2, style::LINE_CLAUDE);
    b.block
}

/// How long a step took, right-aligned on its last row (the Steps tab); on a row of its own
/// when that one is full.
fn time(b: &mut Builder, ms: Option<u64>) {
    let Some(ms) = ms else { return };
    let label = took(ms);
    let w = label.chars().count();
    let cols = b.cols;
    let fits = b.block.rows.last().is_some_and(|r| r.cells.len() + 2 + w <= cols);
    if !fits {
        b.deco_row(pad(BULLET));
    }
    let Some(row) = b.block.rows.last_mut() else { return };
    let gap = cols.saturating_sub(row.cells.len() + w);
    row.cells.extend(pad(gap));
    row.cells.extend(deco(&label, Style::fg(style::DIM)));
}

/// The lines under a turn's reply: "✻ Worked for 4m 12s", then each command or agent it left
/// in the background and how it went ("Background: npm test · ran 6m 3s"). Dead cells: copy
/// and find skip them.
pub(crate) fn foot_rows(f: &Foot, cols: usize) -> Vec<Row> {
    if f.worked.is_none() && f.background.is_empty() {
        return Vec::new();
    }
    let mut b = Builder::new(cols);
    b.blank();
    if let Some(ms) = f.worked {
        let mut row = pad(BULLET);
        row.extend(deco(&format!("✻ Worked for {}", took(ms)), Style::fg(style::DIM)));
        b.deco_row(row);
    }
    for t in &f.background {
        let after = |what: &str, ms: Option<u64>| ms.map_or_else(|| what.to_owned(), |ms| format!("{what} after {}", took(ms)));
        let (how, fg) = match t.state {
            TaskState::Running => ("still running".to_owned(), style::WORKING),
            TaskState::Done => (t.took.map_or_else(|| "done".to_owned(), |ms| format!("ran {}", took(ms))), style::DIM),
            TaskState::Failed => (after("failed", t.took), style::ERR),
            TaskState::Stopped => (after("stopped", t.took), style::DIM),
        };
        let lead = "Background: ";
        let what = if t.what.trim().is_empty() { "a task" } else { t.what.trim() };
        let room = cols.saturating_sub(BULLET + 2 + lead.len() + 3 + how.chars().count()).max(8);
        let what = if what.chars().count() > room { what.chars().take(room - 1).collect::<String>() + "…" } else { what.to_owned() };
        let mut row = pad(BULLET + 2);
        row.extend(deco(lead, Style::fg(style::DIM)));
        row.extend(deco(&what, Style::fg(style::MUTED)));
        row.extend(deco(" · ", Style::fg(style::DIM)));
        row.extend(deco(&how, Style::fg(fg)));
        b.deco_row(row);
    }
    b.rule(BULLET - 2, style::LINE_CLAUDE);
    b.block.rows
}

/// A tool that runs a command line: Bash, or Claude Code's PowerShell tool (on by default on
/// Windows). Both take `command`, `description` and `run_in_background`.
pub fn is_shell(name: &str) -> bool {
    matches!(name, "Bash" | "PowerShell")
}

/// What a turn's calls were, by kind, in the order each kind first came: "6 commands, 4 reads,
/// 2 edits"; tools without a kind of their own are "1 other" / "3 others", last.
pub(crate) fn kinds(names: &[&str]) -> String {
    let kind = |name: &str| match name {
        "Bash" | "PowerShell" => ("command", "commands"),
        "Read" | "NotebookRead" => ("read", "reads"),
        "Grep" | "Glob" | "WebSearch" => ("search", "searches"),
        "Edit" | "MultiEdit" | "NotebookEdit" | "Write" => ("edit", "edits"),
        "WebFetch" => ("fetch", "fetches"),
        "Task" | "Agent" => ("agent", "agents"),
        _ => ("other", "others"),
    };
    let mut seen: Vec<((&str, &str), usize)> = Vec::new();
    for &name in names {
        let k = kind(name);
        match seen.iter_mut().find(|(s, _)| *s == k) {
            Some((_, n)) => *n += 1,
            None => seen.push((k, 1)),
        }
    }
    seen.sort_by_key(|((one, _), _)| *one == "other");
    seen.iter().map(|&((one, many), n)| format!("{n} {}", if n == 1 { one } else { many })).collect::<Vec<_>>().join(", ")
}

/// A running call, short, for its turn's toggle: a command's description (else its first line),
/// or "Read src/a.rs".
pub(crate) fn step_label(t: &Tool, cwd: &str) -> String {
    let input = if t.input.is_null() { serde_json::from_str(&t.partial).unwrap_or(Value::Null) } else { t.input.clone() };
    let arg = tool_arg(t);
    let first = arg.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or_default();
    let label = match input["description"].as_str().map(str::trim) {
        Some(d) if is_shell(&t.name) && !d.is_empty() => d.to_owned(),
        _ if is_shell(&t.name) => first.to_owned(),
        _ => format!("{} {}", display_name(&t.name), short(first, cwd)),
    };
    match label.trim() {
        "" => display_name(&t.name).to_owned(),
        l => l.to_owned(),
    }
}

/// Result lines under a tool head: "  ⎿  " on the first row, collapsed past `RESULT_LINES`.
/// True when collapsing hides some (a click can fold and unfold them).
fn result_lines(b: &mut Builder, text: &str, fg: Rgb, expanded: bool) -> bool {
    lines_with(b, text, expanded, |l| spans(l, Style::fg(fg)))
}

/// Tool output: dim, a failing / erroring line red, a warning yellow, ok / passed / ✓ green.
fn output_lines(b: &mut Builder, text: &str, expanded: bool) -> bool {
    lines_with(b, text, expanded, out_spans)
}

fn lines_with(b: &mut Builder, text: &str, expanded: bool, f: impl Fn(&str) -> Vec<Span>) -> bool {
    let lines: Vec<&str> = text.trim_end().split('\n').collect();
    let foldable = lines.len() > RESULT_LINES + 1;
    let shown = if expanded || !foldable {
        lines.len()
    } else {
        RESULT_LINES
    };
    for (i, l) in lines[..shown].iter().enumerate() {
        let mut s = f(&expand_tabs(l));
        b.autolink(&mut s);
        b.line(&gutter(i == 0), &pad(RESULT), &s, None);
    }
    more(b, lines.len() - shown);
    foldable
}

/// One output line in the prototype's colours (`outHtml`).
fn out_spans(line: &str) -> Vec<Span> {
    let low = line.to_lowercase();
    let words: Vec<&str> = low.split(|c: char| !c.is_alphanumeric()).collect();
    let failed = line.contains("FAILED")
        || low
            .split_whitespace()
            .collect::<Vec<_>>()
            .windows(2)
            .any(|w| w[1].starts_with("failed") && w[0].parse::<u32>().is_ok_and(|n| n > 0))
        || words.contains(&"error")
        || low.contains("panicked")
        || line.contains('✗');
    if failed {
        return spans(line, Style::fg(style::ERR));
    }
    if words.contains(&"warning") {
        return spans(line, Style::fg(style::WARN));
    }
    let mut s = spans(line, Style::fg(style::DIM));
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let j = (i..chars.len())
            .find(|&k| !chars[k].is_alphanumeric())
            .unwrap_or(chars.len())
            .max(i + 1);
        let word: String = chars[i..j].iter().collect();
        if matches!(word.as_str(), "ok" | "passed" | "✓") {
            s[i..j].iter_mut().for_each(|c| c.1.style.fg = style::OK);
        }
        i = j;
    }
    s
}
fn gutter(first: bool) -> Vec<Cell> {
    if !first {
        return pad(RESULT);
    }
    let mut g = pad(BULLET);
    g.extend(deco("  ⎿  ", Style::fg(style::DIM)));
    g
}

/// "… +N lines" under a collapsed result; a click on it unfolds the rest.
fn more(b: &mut Builder, hidden: usize) {
    if hidden > 0 {
        b.block.toggles.push(b.block.rows.len());
        let mut row = pad(RESULT);
        row.extend(deco(
            &format!("… +{hidden} line{}", if hidden == 1 { "" } else { "s" }),
            Style::fg(style::DIM),
        ));
        b.deco_row(row);
    }
}

/// A path as Claude Code shows it: relative to the tab's folder when it's inside it.
fn short<'a>(path: &'a str, cwd: &str) -> &'a str {
    match path.strip_prefix(cwd).and_then(|r| r.strip_prefix('/')) {
        Some(rel) if !cwd.is_empty() && !rel.is_empty() => rel,
        _ => path,
    }
}

/// Claude Code's names for some tools.
fn display_name(name: &str) -> &str {
    match name {
        "Edit" | "MultiEdit" => "Update",
        "Grep" => "Search",
        "TodoWrite" => "Update Todos",
        "WebFetch" => "Fetch",
        n => n,
    }
}
/// `Name(arg)` as spans: the name bold white, the arg a link where it is a path or URL; Bash
/// commands sit on the "shown" background like the prototype's command echo. One line (the
/// arg's line breaks as spaces); with `whole`, a command keeps its own lines.
fn call(b: &mut Builder, t: &Tool, cwd: &str, whole: bool) -> Vec<Vec<Span>> {
    let mut s = spans(
        display_name(&t.name),
        Style {
            bold: true,
            ..Style::fg(style::WHITE)
        },
    );
    let full = tool_arg(t);
    if full.is_empty() {
        return vec![s];
    }
    let bash = is_shell(&t.name);
    let st = if bash {
        Style {
            bg: Some(style::SHOWN_BG),
            ..Style::default()
        }
    } else {
        Style::default()
    };
    s.extend(spans("(", Style::default()));
    if bash && whole && full.contains('\n') {
        let mut out = Vec::new();
        for (k, l) in full.split('\n').enumerate() {
            let mut a = spans(&expand_tabs(l), st);
            b.autolink(&mut a);
            if k == 0 {
                s.extend(a);
                out.push(std::mem::take(&mut s));
            } else {
                out.push(a);
            }
        }
        if let Some(last) = out.last_mut() {
            last.extend(spans(")", Style::default()));
        }
        return out;
    }
    let one = full.replace('\n', " ");
    let arg = if bash { one.as_str() } else { short(&one, cwd) };
    let mut a = spans(arg, st);
    b.autolink(&mut a);
    // Shown relative, but the link opens the full path.
    if arg.len() < one.len() && a.iter().all(|c| c.1.link.is_some()) {
        let id = b.link(crate::LinkKind::Path, one.clone());
        a.iter_mut().for_each(|c| c.1.link = Some(id));
    }
    s.extend(a);
    s.extend(spans(")", Style::default()));
    vec![s]
}

/// A tool call: its head (at most `HEAD_ROWS` rows until expanded), then its result (or what
/// holds it up). Its head rows fold and unfold it when that shows more: a longer head, a longer
/// result.
fn tool(b: &mut Builder, t: &Tool, opts: &Opts) {
    let (expanded, cwd) = (opts.expanded, opts.cwd.as_str());
    let bullet = match t.result.as_ref() {
        _ if matches!(opts.gate, Some(Gate::Denied(_))) => style::ERR,
        None => style::DIM,
        Some(r) if r.is_error => style::ERR,
        Some(_) => style::OK,
    };
    let top = b.block.rows.len();
    let lines = call(b, t, cwd, expanded);
    head_lines(b, bullet, &lines);
    let long = if expanded {
        // Whether it is cut when folded.
        let mut folded = Builder::new(b.cols);
        let lines = call(&mut folded, t, cwd, false);
        head_lines(&mut folded, bullet, &lines);
        folded.block.rows.len() > HEAD_ROWS
    } else {
        b.block.rows.len() - top > HEAD_ROWS
    };
    if long && !expanded {
        cut(b, top + HEAD_ROWS);
    }
    time(b, opts.took);
    let heads = b.block.rows.len() - top;
    if outcome(b, t, opts) || long {
        b.block.toggles.splice(0..0, top..top + heads);
    }
}

/// What came of a call, under its head. True when its result folds (collapsed, some of it is
/// hidden).
fn outcome(b: &mut Builder, t: &Tool, opts: &Opts) -> bool {
    let (gate, expanded, cwd) = (opts.gate.as_ref(), opts.expanded, opts.cwd.as_str());
    let res = t.result.as_ref();
    let text = res.map(|r| result_text(&r.content)).unwrap_or_default();
    if let Some(Gate::Denied(msg)) = gate {
        let no = "No (tell Claude what to do differently)";
        let msg = msg.trim();
        let text = if msg.is_empty() {
            no.to_owned()
        } else {
            format!("{no}\n{msg}")
        };
        result_lines(b, &text, style::ERR, true);
        return false;
    }
    let Some(r) = res else {
        match gate {
            Some(Gate::Cancelled) => {
                result_lines(b, "Interrupted", style::DIM, true);
            }
            // Waiting for permission: the card in the dock asks; nothing runs yet.
            Some(Gate::Waiting) => {}
            _ if is_shell(&t.name) => {
                result_lines(b, "Running…", style::DIM, true);
            }
            _ => {}
        }
        return false;
    };
    if r.is_error {
        // A failing command's output keeps its line colours; other tools' errors are red.
        return if is_shell(&t.name) {
            output_lines(b, &text, expanded)
        } else {
            result_lines(b, &text, style::ERR, expanded)
        };
    }
    match t.name.as_str() {
        "Read" => {
            let n = text.lines().filter(|l| diff::numbered(l).is_some()).count();
            result_lines(
                b,
                &format!("Read {n} line{}", if n == 1 { "" } else { "s" }),
                style::DIM,
                true,
            );
            false
        }
        "Edit" | "MultiEdit" | "Write" => {
            let path = t.input["file_path"].as_str().unwrap_or_default();
            let hunks = hunks(t, &text);
            let (add, del) =
                hunks
                    .iter()
                    .flat_map(|h| &h.lines)
                    .fold((0, 0), |(a, d), (op, ..)| match op {
                        Op::Add => (a + 1, d),
                        Op::Del => (a, d + 1),
                        Op::Same => (a, d),
                    });
            summary(b, t.name == "Write", path, cwd, add, del);
            diff_rows(b, &hunks, expanded, syntax::lang_of_path(path), RESULT)
        }
        _ if text.trim().is_empty() => {
            result_lines(b, "(No content)", style::DIM, true);
            false
        }
        _ => output_lines(b, &text, expanded),
    }
}

/// "Updated <path> with N additions and M removals" / "Wrote N lines to <path>": the path bold
/// white (a link), the counts green and red; a zero count is left out, as in the prototype.
fn summary(b: &mut Builder, write: bool, path: &str, cwd: &str, add: usize, del: usize) {
    let dim = Style::fg(style::DIM);
    let plural =
        |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    let link = b.link(crate::LinkKind::Path, path.to_owned());
    let mut p = spans(
        short(path, cwd),
        Style {
            bold: true,
            ..Style::fg(style::WHITE)
        },
    );
    p.iter_mut().for_each(|c| c.1.link = Some(link));
    let mut s = Vec::new();
    if write {
        s.extend(spans(
            &format!("Wrote {} to ", plural(add, "line", "lines")),
            dim,
        ));
        s.extend(p);
    } else {
        s.extend(spans("Updated ", dim));
        s.extend(p);
        let parts: Vec<Vec<Span>> = [
            (add, "addition", "additions", style::OK),
            (del, "removal", "removals", style::ERR),
        ]
        .into_iter()
        .filter(|p| p.0 > 0)
        .map(|(n, one, many, fg)| spans(&plural(n, one, many), Style::fg(fg)))
        .collect();
        for (k, part) in parts.into_iter().enumerate() {
            s.extend(spans(if k == 0 { " with " } else { " and " }, dim));
            s.extend(part);
        }
    }
    b.line(&gutter(true), &pad(RESULT), &s, None);
}
/// One edit's diff and the file line it starts at (when the result snippet tells us).
struct Hunk<'a> {
    base: Option<usize>,
    lines: Vec<(Op, usize, &'a str)>,
}

/// The diffs of an Edit, MultiEdit or Write, from its input.
fn hunks<'a>(t: &'a Tool, result: &str) -> Vec<Hunk<'a>> {
    let one = |old: &'a str, new: &'a str| Hunk {
        base: new.lines().next().and_then(|f| diff::base_line(result, f)),
        lines: diff::lines(old, new),
    };
    let s = |v: &'a Value, k: &str| v[k].as_str().unwrap_or_default();
    match t.name.as_str() {
        "Write" => vec![Hunk {
            base: Some(1),
            lines: diff::lines("", s(&t.input, "content")),
        }],
        "MultiEdit" => t.input["edits"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|e| one(s(e, "old_string"), s(e, "new_string")))
            .collect(),
        _ => vec![one(s(&t.input, "old_string"), s(&t.input, "new_string"))],
    }
}

/// Diff rows from column `at` (`RESULT` under a tool call): a 4-digit line number, the sign, the code on the add/del
/// background. Numbers and signs are dead, so copy gives just the code.
fn diff_rows(
    b: &mut Builder,
    hunks: &[Hunk],
    expanded: bool,
    lang: Option<syntax::Lang>,
    at: usize,
) -> bool {
    let total: usize = hunks.iter().map(|h| h.lines.len()).sum();
    let mut left = if expanded {
        total
    } else {
        DIFF_LINES.min(total)
    };
    let hidden = total - left;
    for (k, h) in hunks.iter().enumerate() {
        if left == 0 {
            break;
        }
        if k > 0 {
            let mut row = pad(at + 6);
            row.extend(deco("⋯", Style::fg(style::DIM)));
            b.deco_row(row);
        }
        // Old and new text each carry their own comment / string state.
        let (mut old, mut new) = (syntax::State::default(), syntax::State::default());
        for &(op, idx, code) in h.lines.iter().take(left) {
            let (sign, bg) = match op {
                Op::Same => (' ', None),
                Op::Add => ('+', Some(style::ADD_BG)),
                Op::Del => ('-', Some(style::DEL_BG)),
            };
            let num = h.base.map_or(String::new(), |n| (n + idx).to_string());
            let mut first = pad(at);
            first.extend(deco(
                &format!("{num:>4} {sign} "),
                Style {
                    bg,
                    ..Style::fg(style::DIM)
                },
            ));
            let cont = pad(first.len());
            let code = expand_tabs(code);
            if let (Op::Same, Some(l)) = (op, lang) {
                syntax::colors(&code, l, &mut old);
            }
            let st = if op == Op::Del { &mut old } else { &mut new };
            let s = syntax::spans(
                &code,
                lang,
                st,
                Style {
                    bg,
                    ..Style::default()
                },
            );
            b.line(&first, &cont, &s, bg);
            left -= 1;
        }
    }
    more(b, hidden);
    total > DIFF_LINES
}

/// What a permission card shows for a tool call, laid out like the chat from column 0: a
/// Bash command highlighted, an Edit / MultiEdit / Write as its diff, a plan as markdown, any
/// other tool's input as JSON. AskUserQuestion draws nothing (its card has its own controls).
pub fn preview(tool_name: &str, input: &Value, cols: usize) -> Block {
    let mut b = Builder::new(cols);
    let t = Tool {
        id: String::new(),
        name: tool_name.into(),
        input: input.clone(),
        partial: String::new(),
        result: None,
    };
    match tool_name {
        "AskUserQuestion" => {}
        "ExitPlanMode" => md::render_body(&mut b, input["plan"].as_str().unwrap_or_default(), 0),
        "Edit" | "MultiEdit" | "Write" => {
            let path = input["file_path"].as_str().unwrap_or_default();
            diff_rows(&mut b, &hunks(&t, ""), true, syntax::lang_of_path(path), 0);
        }
        "Bash" | "PowerShell" => {
            let mut st = syntax::State::default();
            for l in input["command"].as_str().unwrap_or_default().split('\n') {
                let s = syntax::spans(
                    &expand_tabs(l),
                    Some(syntax::Lang::Shell),
                    &mut st,
                    Style::default(),
                );
                b.line(&[], &[], &s, None);
            }
        }
        _ => {
            let json = serde_json::to_string_pretty(input).unwrap_or_default();
            let mut st = syntax::State::default();
            for l in json.split('\n') {
                let s = syntax::spans(l, Some(syntax::Lang::Json), &mut st, Style::default());
                b.line(&[], &[], &s, None);
            }
        }
    }
    b.block
}

/// "Copy as patch": a unified diff of an Edit / MultiEdit / Write.
pub(crate) fn patch(item: &Item) -> Option<String> {
    let Item::Tool(t) = item else { return None };
    if !matches!(t.name.as_str(), "Edit" | "MultiEdit" | "Write") {
        return None;
    }
    let path = t.input["file_path"].as_str()?;
    let result = t
        .result
        .as_ref()
        .map(|r| result_text(&r.content))
        .unwrap_or_default();
    let from = if t.name == "Write" {
        "/dev/null".to_owned()
    } else {
        format!("a/{}", path.trim_start_matches('/'))
    };
    let mut out = format!("--- {from}\n+++ b/{}\n", path.trim_start_matches('/'));
    for h in hunks(t, &result) {
        let count = |op| {
            h.lines
                .iter()
                .filter(|l| l.0 == Op::Same || l.0 == op)
                .count()
        };
        let (old, new) = (count(Op::Del), count(Op::Add));
        let base = h.base.unwrap_or(1);
        let start = |n: usize| if n == 0 { base - 1 } else { base };
        out += &format!("@@ -{},{old} +{},{new} @@\n", start(old), start(new));
        for (op, _, l) in &h.lines {
            out.push(match op {
                Op::Same => ' ',
                Op::Del => '-',
                Op::Add => '+',
            });
            out += l;
            out.push('\n');
        }
    }
    Some(out)
}

/// A resolved request's one-line note. Returns false when it draws nothing: pending (the card is
/// in the dock) or an allowed tool permission (the tool call itself shows).
fn request(
    b: &mut Builder,
    tool_name: &str,
    input: &Value,
    state: RequestState,
    reply: Option<&Value>,
    cwd: &str,
) -> bool {
    let (ok, lead, text) = match (tool_name, state) {
        (_, RequestState::Pending) => return false,
        ("AskUserQuestion", RequestState::Allowed) => {
            // The reply is the updatedInput: `answers` maps each question's text to the choice(s).
            let answers = reply.map_or(&Value::Null, |r| &r["answers"]);
            let qs = input["questions"].as_array().into_iter().flatten();
            let text = qs
                .filter_map(|q| {
                    let header = q["header"].as_str().or(q["question"].as_str())?;
                    let a = match &answers[q["question"].as_str().unwrap_or_default()] {
                        Value::String(s) => s.clone(),
                        Value::Array(v) => v
                            .iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join(", "),
                        _ => return Some(header.to_owned()),
                    };
                    Some(format!("{header} → {a}"))
                })
                .collect::<Vec<_>>()
                .join(" · ");
            (true, "Answered:", text)
        }
        ("AskUserQuestion", _) => (false, "Skipped:", "Claude decides".into()),
        ("ExitPlanMode", RequestState::Allowed) => (true, "Plan approved", String::new()),
        // The user's feedback is the deny message (prototype: Kept planning: “…”).
        ("ExitPlanMode", _) => match reply.and_then(Value::as_str).map(str::trim) {
            Some(fb) if !fb.is_empty() => (false, "Kept planning:", format!("“{fb}”")),
            _ => (false, "Kept planning", String::new()),
        },
        (_, RequestState::Allowed) => return false,
        (name, s) => {
            let t = Tool {
                id: String::new(),
                name: name.into(),
                input: input.clone(),
                partial: String::new(),
                result: None,
            };
            let lead = if s == RequestState::Denied {
                "Denied:"
            } else {
                "Cancelled:"
            };
            (
                false,
                lead,
                format!(
                    "{}({})",
                    display_name(name),
                    short(&tool_arg(&t), cwd).replace('\n', " ")
                ),
            )
        }
    };
    let bullet = if ok {
        style::OK
    } else if state == RequestState::Denied
        && !matches!(tool_name, "AskUserQuestion" | "ExitPlanMode")
    {
        style::ERR
    } else {
        style::DIM
    };
    let mut s = spans(
        lead,
        Style {
            bold: true,
            ..Style::fg(style::WHITE)
        },
    );
    if !text.is_empty() {
        let mut t = spans(&format!(" {text}"), Style::fg(style::MUTED));
        b.autolink(&mut t);
        s.extend(t);
    }
    head(b, bullet, &s);
    true
}

/// The argument shown in `Name(arg)`: the command, path or pattern, else compact JSON.
pub(crate) fn tool_arg(t: &Tool) -> String {
    let input = if t.input.is_null() {
        serde_json::from_str(&t.partial).unwrap_or(Value::Null)
    } else {
        t.input.clone()
    };
    for key in [
        "command",
        "file_path",
        "path",
        "pattern",
        "url",
        "query",
        "description",
    ] {
        if let Some(s) = input[key].as_str() {
            return s.to_owned();
        }
    }
    match input {
        Value::Null => String::new(),
        v => v.to_string(),
    }
}

/// A tool result's text: a string, or the text parts of a content array.
pub(crate) fn result_text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|p| p["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Null => String::new(),
        v => v.to_string(),
    }
}

/// Tabs to spaces, to the next multiple of 4.
pub(crate) fn expand_tabs(line: &str) -> std::borrow::Cow<'_, str> {
    if !line.contains('\t') {
        return line.into();
    }
    let mut out = String::new();
    let mut n = 0;
    for c in line.chars() {
        if c == '\t' {
            let pad = 4 - n % 4;
            out.extend(std::iter::repeat_n(' ', pad));
            n += pad;
        } else {
            out.push(c);
            n += 1;
        }
    }
    out.into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use termcode_core::conversation::ToolResult;

    /// Rows as text: dead cells as '·' so the tests show what copy skips.
    fn show(b: &Block) -> Vec<String> {
        b.rows
            .iter()
            .map(|r| {
                r.cells
                    .iter()
                    .filter(|c| c.ch != '\0')
                    .map(|c| if c.dead && c.ch == ' ' { '·' } else { c.ch })
                    .collect::<String>()
            })
            .collect()
    }

    fn lay(item: Item, expanded: bool) -> Block {
        layout(
            &item,
            &Opts {
                cols: 40,
                expanded,
                ..Default::default()
            },
        )
    }

    fn tool(name: &str, input: Value, result: Option<(&str, bool)>) -> Item {
        Item::Tool(Tool {
            id: "t".into(),
            name: name.into(),
            input,
            partial: String::new(),
            result: result.map(|(c, e)| ToolResult {
                content: json!(c),
                is_error: e,
            }),
        })
    }

    #[test]
    fn markdown_blocks() {
        let md = "# Title\n\nSome **bold** and `code` in src/main.rs:12.\n\n- one\n- two\n  1. nested\n\n```rust\nfn x() {}\n```\n\n> quoted";
        let b = lay(
            Item::Assistant {
                text: md.into(),
                done: true,
            },
            false,
        );
        assert_eq!(
            show(&b),
            [
                "·····⏺·Title",
                "",
                "·······Some bold and code in ",
                "·······src/main.rs:12.",
                "",
                "·······- one",
                "·······- two",
                "·········1. nested",
                "",
                "·······▎·fn x() {}······················",
                "",
                "·······▎·quoted",
            ]
        );
        let cell = |r: usize, c: usize| &b.rows[r].cells[c];
        assert!(cell(0, 7).style.bold && cell(2, 12).style.bold && !cell(2, 7).style.bold);
        assert_eq!(cell(0, 7).style.fg, style::WHITE);
        let h3 = lay(
            Item::Assistant {
                text: "### Minor".into(),
                done: true,
            },
            false,
        );
        assert!(h3.rows[0].cells[7].style.bold && h3.rows[0].cells[7].style.fg == style::TEXT);
        assert_eq!(cell(2, 21).style.fg, style::CODE);
        assert_eq!(
            b.links[cell(3, 7).link.unwrap() as usize],
            crate::Link {
                kind: crate::LinkKind::FileLine,
                target: "src/main.rs:12".into()
            }
        );
        assert!(
            b.rows[9].cells[9..]
                .iter()
                .all(|c| c.style.bg == Some(style::CODE_BG))
        );
        assert!(
            b.rows
                .iter()
                .all(|r| r.rule == Some((3, style::LINE_CLAUDE)))
        );
        assert!(
            lay(
                Item::Assistant {
                    text: " ".into(),
                    done: false
                },
                false
            )
            .rows
            .is_empty()
        );
    }

    #[test]
    fn half_streamed_fence_still_draws_as_code() {
        let b = lay(
            Item::Assistant {
                text: "Here:\n\n```sh\nls".into(),
                done: false,
            },
            false,
        );
        assert_eq!(
            show(&b),
            [
                "·····⏺·Here:",
                "",
                ("·······▎·ls".to_owned() + &"·".repeat(29)).as_str()
            ]
        );
    }

    #[test]
    fn tool_results_collapse_and_expand() {
        let bash = || {
            tool(
                "Bash",
                json!({"command": "ls -la"}),
                Some(("a\nb\nc\nd\ne\nf", false)),
            )
        };
        let b = lay(bash(), false);
        assert_eq!(
            show(&b),
            [
                "·····⏺·Bash(ls -la)",
                "·······⎿··a",
                "··········b",
                "··········c",
                "··········…·+3·lines"
            ]
        );
        assert_eq!(b.rows[0].cells[5].style.fg, style::OK);
        assert_eq!(b.rows[0].cells[12].style.bg, Some(style::SHOWN_BG));
        assert_eq!(lay(bash(), true).rows.len(), 7);
        // Four lines show whole rather than "… +1 line".
        assert_eq!(
            lay(
                tool("Bash", json!({"command": "x"}), Some(("1\n2\n3\n4", false))),
                false
            )
            .rows
            .len(),
            5
        );
        assert_eq!(
            show(&lay(
                tool("Bash", json!({"command": "sleep 9"}), None),
                false
            ))[1],
            "·······⎿··Running…"
        );
        // Denied: told by the request (Doc pairs it by tool_use_id), not by the result's wording.
        let denied = |msg: &str| {
            let item = tool("Bash", json!({"command": "rm x"}), Some(("any text", true)));
            layout(
                &item,
                &Opts {
                    cols: 40,
                    gate: Some(Gate::Denied(msg.into())),
                    ..Default::default()
                },
            )
        };
        let no = denied("");
        assert_eq!(
            show(&no)[1..],
            [
                "·······⎿··No (tell Claude what to do ",
                "··········differently)"
            ]
        );
        assert_eq!(show(&denied("use trash"))[3], "··········use trash");
        let cut = |result| {
            let item = tool("Read", json!({"file_path": "/x"}), result);
            show(&layout(
                &item,
                &Opts {
                    cols: 40,
                    gate: Some(Gate::Cancelled),
                    ..Default::default()
                },
            ))
        };
        assert_eq!(cut(None), ["·····⏺·Read(/x)", "·······⎿··Interrupted"]);
        assert_eq!(cut(Some(("     1→a", false)))[1], "·······⎿··Read 1 line");
        let err = lay(
            tool(
                "Bash",
                json!({"command": "x"}),
                Some(("The user doesn't want to", true)),
            ),
            false,
        );
        assert_eq!(show(&err)[1], "·······⎿··The user doesn't want to");
        assert_eq!(no.rows[0].cells[5].style.fg, style::ERR);
        let read = lay(
            tool(
                "Read",
                json!({"file_path": "/x/a.rs"}),
                Some(("     1→a\n     2→b\n<system-reminder>", false)),
            ),
            false,
        );
        assert_eq!(
            show(&read),
            ["·····⏺·Read(/x/a.rs)", "·······⎿··Read 2 lines"]
        );
        assert_eq!(read.links[0].target, "/x/a.rs");
    }

    fn edit() -> Item {
        tool(
            "Edit",
            json!({"file_path": "/x/a.rs", "old_string": "a\nb\nc", "new_string": "a\nB\nc"}),
            Some(("updated:\n    10\ta\n    11\tB\n    12\tc", false)),
        )
    }

    #[test]
    fn edits_show_a_numbered_diff() {
        let b = lay(edit(), false);
        assert_eq!(
            show(&b),
            [
                "·····⏺·Update(/x/a.rs)",
                "·······⎿··Updated /x/a.rs with 1 ",
                "··········addition and 1 removal",
                "············10···a",
                "············11·-·b······················",
                "············11·+·B······················",
                "············12···c",
            ]
        );
        // Numbers and signs are dead (copy gives the code); the add row is green to the edge.
        assert!(b.rows[5].cells[..17].iter().all(|c| c.dead) && !b.rows[5].cells[17].dead);
        assert!(
            b.rows[5].cells[11..]
                .iter()
                .all(|c| c.style.bg == Some(style::ADD_BG))
        );
        assert_eq!(b.rows[4].cells[39].style.bg, Some(style::DEL_BG));
        let w = lay(
            tool(
                "Write",
                json!({"file_path": "n.md", "content": "x\ny"}),
                Some(("File created", false)),
            ),
            false,
        );
        assert_eq!(
            show(&w)[1..],
            [
                "·······⎿··Wrote 2 lines to n.md",
                ("·············1·+·x".to_owned() + &"·".repeat(22)).as_str(),
                ("·············2·+·y".to_owned() + &"·".repeat(22)).as_str()
            ]
        );
    }

    #[test]
    fn output_colours_and_summary_colours() {
        let out = lay(
            tool(
                "Bash",
                json!({"command": "t"}),
                Some((
                    "test a ... ok\nwarning: unused\ntest b ... FAILED\ndone",
                    false,
                )),
            ),
            true,
        );
        let fg = |r: usize, c: usize| out.rows[r].cells[c].style.fg;
        assert_eq!(
            (fg(1, 10), fg(1, 21), fg(2, 10), fg(3, 10), fg(4, 10)),
            (style::DIM, style::OK, style::WARN, style::ERR, style::DIM)
        );
        // A waiting call shows no "Running…": the card in the dock asks first.
        let wait = layout(
            &tool("Bash", json!({"command": "t"}), None),
            &Opts {
                cols: 40,
                gate: Some(Gate::Waiting),
                ..Default::default()
            },
        );
        assert_eq!(show(&wait), ["·····⏺·Bash(t)"]);
        // Summary: the path bold white, the count green, a zero count left out.
        let add = tool(
            "Edit",
            json!({"file_path": "a.rs", "old_string": "x", "new_string": "x\ny"}),
            Some(("ok", false)),
        );
        let b = lay(add, false);
        assert_eq!(show(&b)[1], "·······⎿··Updated a.rs with 1 addition");
        let c = &b.rows[1].cells;
        assert!(c[18].style.bold && c[18].style.fg == style::WHITE && c[18].link.is_some());
        assert_eq!((c[23].style.fg, c[28].style.fg), (style::DIM, style::OK));
    }

    #[test]
    fn previews_for_permission_cards() {
        let edit = preview(
            "Edit",
            &json!({"file_path": "a.rs", "old_string": "let a = 1;", "new_string": "let a = 2;"}),
            40,
        );
        // No line numbers before the edit is made; the code starts 7 cells in.
        assert_eq!(
            show(&edit),
            [
                "·····-·let a = 1;".to_owned() + &"·".repeat(23),
                "·····+·let a = 2;".to_owned() + &"·".repeat(23)
            ]
        );
        assert_eq!(
            (
                edit.rows[1].cells[7].style.fg,
                edit.rows[1].cells[0].style.bg
            ),
            (style::SYN_KEYWORD, Some(style::ADD_BG))
        );
        let plan = preview(
            "ExitPlanMode",
            &json!({"plan": "# Plan\n\n1. **Do** it"}),
            40,
        );
        assert_eq!(show(&plan), ["Plan", "", "1. Do it"]);
        let bash = preview("Bash", &json!({"command": "ls -la\necho hi"}), 40);
        assert_eq!(show(&bash), ["ls -la", "echo hi"]);
        assert_eq!(bash.rows[0].cells[3].style.fg, style::SYN_KEYWORD);
        assert_eq!(
            show(&preview("WebFetch", &json!({"url": "https://x.io"}), 40)),
            ["{", "  \"url\": \"https://x.io\"", "}"]
        );
        assert!(preview("AskUserQuestion", &json!({}), 40).rows.is_empty());
    }

    #[test]
    fn copy_as_patch() {
        assert_eq!(
            patch(&edit()).unwrap(),
            "--- a/x/a.rs\n+++ b/x/a.rs\n@@ -10,3 +10,3 @@\n a\n-b\n+B\n c\n"
        );
        let w = tool("Write", json!({"file_path": "n.md", "content": "x"}), None);
        assert_eq!(
            patch(&w).unwrap(),
            "--- /dev/null\n+++ b/n.md\n@@ -0,0 +1,1 @@\n+x\n"
        );
        assert_eq!(patch(&tool("Bash", json!({}), None)), None);
    }

    #[test]
    fn thinking_collapses_to_one_line() {
        let t = || Item::Thinking {
            text: "hmm, see /tmp/x.rs".into(),
            done: true,
        };
        let b = lay(t(), false);
        assert_eq!(show(&b), ["·····✻·Thought"]);
        assert!(b.rows[0].cells.iter().all(|c| c.dead));
        let b = lay(t(), true);
        assert_eq!(show(&b), ["·····✻·Thought", "·······hmm, see /tmp/x.rs"]);
        assert!(b.rows[1].cells[7].style.italic && b.rows[1].cells[7].style.fg == style::DIM);
        assert_eq!(
            show(&lay(
                Item::Thinking {
                    text: String::new(),
                    done: false
                },
                false
            )),
            ["·····✻·Thinking…"]
        );
    }

    #[test]
    fn resolved_requests_leave_one_line() {
        let req =
            |name: &str, input: Value, state| lay(crate::test_request(name, input, state), false);
        let path = json!({"file_path": "/etc/passwd"});
        assert!(
            req("Read", path.clone(), RequestState::Pending)
                .rows
                .is_empty()
        );
        assert!(
            req("Read", path.clone(), RequestState::Allowed)
                .rows
                .is_empty()
        );
        let d = req("Read", path.clone(), RequestState::Denied);
        assert_eq!(show(&d), ["·····⏺·Denied: Read(/etc/passwd)"]);
        assert_eq!(d.rows[0].cells[5].style.fg, style::ERR);
        assert_eq!(
            show(&req("Read", path, RequestState::Cancelled)),
            ["·····⏺·Cancelled: Read(/etc/passwd)"]
        );
        // Paired with its tool call (tool_use_id): the call shows the outcome, the request nothing.
        for state in [RequestState::Denied, RequestState::Cancelled] {
            let mut r = crate::test_request("Read", json!({"file_path": "/x"}), state);
            if let Item::Request { tool_use_id, .. } = &mut r {
                *tool_use_id = Some("t".into());
            }
            assert!(lay(r, false).rows.is_empty());
        }
        let qs = json!({"questions": [{"header": "Auth", "question": "Which auth?"}, {"header": "DB", "question": "Which DB?"}]});
        assert_eq!(
            show(&req("AskUserQuestion", qs.clone(), RequestState::Allowed)),
            ["·····⏺·Answered: Auth · DB"]
        );
        let mut answered =
            crate::test_request("AskUserQuestion", qs.clone(), RequestState::Allowed);
        if let Item::Request { reply, .. } = &mut answered {
            *reply = Some(
                json!({"answers": {"Which auth?": "OAuth", "Which DB?": ["Postgres", "SQLite"]}}),
            );
        }
        let wide = layout(
            &answered,
            &Opts {
                cols: 80,
                ..Default::default()
            },
        );
        assert_eq!(
            show(&wide),
            ["·····⏺·Answered: Auth → OAuth · DB → Postgres, SQLite"]
        );
        assert_eq!(
            show(&req("AskUserQuestion", qs, RequestState::Denied)),
            ["·····⏺·Skipped: Claude decides"]
        );
        assert_eq!(
            show(&req("ExitPlanMode", json!({}), RequestState::Allowed)),
            ["·····⏺·Plan approved"]
        );
        assert_eq!(
            show(&req("ExitPlanMode", json!({}), RequestState::Denied)),
            ["·····⏺·Kept planning"]
        );
        let mut fb = crate::test_request("ExitPlanMode", json!({}), RequestState::Denied);
        if let Item::Request { reply, .. } = &mut fb {
            *reply = Some(json!(" Split step 2 "));
        }
        let fb = lay(fb, false);
        assert_eq!(show(&fb), ["·····⏺·Kept planning: “Split step 2”"]);
        let plan = || {
            crate::test_request(
                "ExitPlanMode",
                json!({"plan": "# Plan\n\n1. Add **tests**"}),
                RequestState::Allowed,
            )
        };
        assert_eq!(show(&lay(plan(), false)), ["·····⏺·Plan approved"]);
        assert_eq!(
            show(&lay(plan(), true)),
            [
                "·····⏺·Plan approved",
                "",
                "·······Plan",
                "",
                "·······1. Add tests"
            ]
        );
        let c = lay(Item::Compacted { trigger: None }, false);
        assert_eq!(show(&c), ["·····⏺·Conversation·compacted"]);
        assert_eq!(c.rows[0].cells[7].style.fg, style::DIM);
        for name in ["AskUserQuestion", "ExitPlanMode"] {
            assert!(
                lay(tool(name, json!({"plan": "x"}), Some(("ok", false))), false)
                    .rows
                    .is_empty()
            );
        }
    }
}

#[cfg(test)]
mod step2 {
    use super::*;

    fn rows(text: &str, cols: usize) -> Vec<String> {
        let b = layout(
            &Item::Assistant {
                text: text.into(),
                done: false,
            },
            &Opts {
                cols,
                ..Default::default()
            },
        );
        b.rows
            .iter()
            .map(|r| {
                r.cells
                    .iter()
                    .filter(|c| c.ch != '\0')
                    .map(|c| if c.dead && c.ch == ' ' { '·' } else { c.ch })
                    .collect()
            })
            .collect()
    }

    #[test]
    fn tables_align_their_columns() {
        let t = "| Name | Size |\n|:-----|-----:|\n| a.rs | 12 |\n| **lib.rs** | 3400 |";
        assert_eq!(
            rows(t, 40),
            [
                "·····⏺·Name   │ Size",
                "·······───────┼─────",
                "·······a.rs   │   12",
                "·······lib.rs │ 3400"
            ]
        );
        let b = layout(
            &Item::Assistant {
                text: t.into(),
                done: true,
            },
            &Opts {
                cols: 40,
                ..Default::default()
            },
        );
        assert!(b.rows[0].cells[7].style.bold && !b.rows[2].cells[7].style.bold);
        // Padding and separators are text: a copied row stays aligned. The rule row is dead.
        assert!(!b.rows[2].cells[12].dead && b.rows[1].cells.iter().all(|c| c.dead));
        // Too wide for the view: narrower columns, each cell wrapped inside its own, a rule
        // between rows so a row's lines read together.
        assert_eq!(
            rows(t, 18),
            [
                "·····⏺·Name │ Size",
                "·······─────┼─────",
                "·······a.rs │   12",
                "·······─────┼─────",
                "·······lib. │ 3400",
                "·······rs   │"
            ]
        );
        // Too narrow even for 4-cell columns: unaligned rows that wrap, nothing lost.
        let narrow = rows(t, 12).concat();
        for word in ["Name", "Size", "a.rs", "12", "3400"] {
            assert!(narrow.contains(word), "{narrow}");
        }
    }

    /// A long-text table like Claude's comparisons: every row line keeps its separator in the
    /// same column, and no line is wider than the view.
    #[test]
    fn wide_tables_wrap_inside_columns() {
        let t = "| Need | Recommendation | Notes |\n|---|---|---|\n\
                 | AE control | **@kumo/mcp-aftereffects** | It supports AE 2024-2026 and needs no panel inside AE. It can import footage and render. |\n\
                 | SFX | Real-SFX (Clipwing/skills) | It's legitimate but only a month old. It outputs a separate track. |";
        let out = rows(t, 60);
        let bars = |r: &str| r.char_indices().filter(|(_, c)| *c == '│' || *c == '┼').map(|(i, _)| r[..i].chars().count()).collect::<Vec<_>>();
        let first = bars(&out[0]);
        assert_eq!(first.len(), 2, "{out:#?}");
        for r in &out {
            assert!(r.chars().count() <= 60, "{r}");
            let b = bars(r);
            assert!(b.is_empty() || b == first, "{out:#?}");
        }
        assert!(out.len() > 6, "cells wrapped onto more lines: {out:#?}");
    }

    #[test]
    fn streaming_closes_half_open_markers() {
        let c = |t: &str| md::close_open(t).into_owned();
        assert_eq!(c("Some **bol"), "Some **bol**");
        assert_eq!(c("Some **bold** and *it"), "Some **bold** and *it*");
        assert_eq!(c("run `cargo te"), "run `cargo te`");
        assert_eq!(c("so **"), "so ");
        assert_eq!(c("**bold*"), "**bold**");
        assert_eq!(c("a `"), "a ");
        assert_eq!(c("~~old"), "~~old~~");
        assert_eq!(c("see [docs](https://exa"), "see [docs](https://exa)");
        // Lists, products, code and earlier blocks are left alone.
        for t in ["* item", "2 * 3", "`a*b`", "**a**\n\n- x", "```\n**x"] {
            assert_eq!(c(t), t);
        }
        // A table waits until its delimiter row is complete.
        assert_eq!(c("Intro\n\n| a | b |\n|--"), "Intro\n\n");
        assert_eq!(c("| a | b |\n|---|---|\n| 1"), "| a | b |\n|---|---|\n| 1");
    }

    #[test]
    fn streaming_never_shows_raw_markers() {
        let full = "Use **bold**, *italic*, `code` and ~~old~~ with [a link](https://example.com).";
        let prefixes = full.char_indices().map(|(i, _)| &full[..i]).chain([full]);
        for p in prefixes {
            let shown = rows(p, 200).concat();
            for raw in ["**", "`", "~~", "]("] {
                assert!(!shown.contains(raw), "{p:?} shows {raw:?}: {shown}");
            }
        }
    }
}
