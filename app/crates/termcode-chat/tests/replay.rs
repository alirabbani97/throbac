//! Replays a recorded Claude session (termcode-core's fixture) through Reader + Conversation into
//! a Doc, syncing after every line like the UI does while streaming.
use termcode_chat::Doc;
use termcode_core::claude::Reader;
use termcode_core::conversation::Conversation;
use termcode_core::select::{Piece, Pos, Selection};

const SESSION: &str = include_str!("../../termcode-core/tests/fixtures/haiku_deny_read.jsonl");
const SENT: &str = include_str!("../../termcode-core/tests/fixtures/haiku_deny_read_sent.jsonl");

fn text(d: &Doc, line: usize) -> String {
    d.row(line)
        .unwrap()
        .cells
        .iter()
        .map(|c| c.ch)
        .filter(|&c| c != '\0')
        .collect()
}

#[test]
fn replays_recorded_session_into_rows() {
    let (mut c, mut r, mut d) = (Conversation::default(), Reader::default(), Doc::new());
    // The sidebar's view of the turn (your prompt is item 0), synced alongside.
    let mut s = Doc::steps(1);
    let mut feed = |c: &mut Conversation, line: &str| {
        if let Some(ev) = r.parse(line).unwrap() {
            c.apply(&ev);
        }
    };
    let sent: Vec<&str> = SENT.lines().collect();
    feed(&mut c, sent[1]);
    for line in SESSION.lines() {
        feed(&mut c, line);
        if line.contains("\"can_use_tool\"") {
            d.sync(&c, 60);
            s.sync(&c, 60);
            // The pending request draws nothing; its card is in the dock.
            assert!((0..s.len()).all(|l| !text(&s, l).contains("Denied")));
            assert!((0..d.len()).any(|l| text(&d, l).ends_with("waiting for you")));
            feed(&mut c, sent[2]);
        }
        d.sync(&c, 60);
        s.sync(&c, 60);
        // Every row fits the width, at every step of the stream.
        assert!((0..d.len()).all(|l| d.row(l).unwrap().cells.len() <= 60));
        assert!((0..s.len()).all(|l| s.row(l).unwrap().cells.len() <= 60));
    }
    let flow: Vec<String> = (0..d.len()).map(|l| text(&d, l)).collect();
    assert!(flow[0].starts_with("  Use the Read tool"), "{}", flow.join("\n"));
    // The run's time comes from the fixture's timestamps and the clock (the stream events have
    // none): only that it shows.
    assert!(flow.iter().any(|r| r.starts_with("     ▸ 1 step · 1 read · 1 failed · ") && r.ends_with('s')), "{}", flow.join("\n"));
    assert!(flow.iter().any(|r| r.starts_with("       word.")), "the reply shows");
    // Under it, how long the turn took by Claude Code's count (the result's duration_ms).
    assert_eq!(flow.last().unwrap(), "     ✻ Worked for 2.9s");
    let d = s;
    let rows: Vec<String> = (0..d.len()).map(|l| text(&d, l)).collect();
    let dump = rows.join("\n");
    // The Read call is paired with its denied request: red "No", plus the deny message.
    let call = rows
        .iter()
        .position(|r| r.starts_with("     ⏺ Read(/home/user/data/note.txt)"))
        .expect(&dump);
    assert_eq!(
        rows[call + 1],
        "       ⎿  No (tell Claude what to do differently)",
        "{dump}"
    );
    assert_eq!(
        rows[call + 2],
        "          Denied by the throbac fixture recorder.",
        "{dump}"
    );
    assert!(rows.iter().any(|r| r == "     ✻ Thought"), "{dump}");
    // The request is paired with the call, so it adds no "Denied:" line of its own.
    assert!(!dump.contains("Denied:"), "{dump}");
    // The path in the call is a link.
    let col = rows[call]
        .find("/home")
        .map(|b| rows[call][..b].chars().count())
        .unwrap();
    assert_eq!(
        d.link_at(call, col).map(|l| l.target.as_str()),
        Some("/home/user/data/note.txt")
    );
    // Newest first: Claude thought after the denied Read.
    assert_eq!(rows[0], "     ✻ Thought", "{dump}");
    // Copy of everything: no bullets, gutters or indents (the thought's label isn't text).
    let all = Selection {
        pieces: vec![Piece::Text(
            Pos { line: 0, col: 0 },
            Pos {
                line: d.len() as i64 - 1,
                col: 59,
            },
        )],
        lasso: vec![],
    };
    let copied = d.copy(&all);
    assert!(
        !copied.contains('⏺') && !copied.contains('⎿') && copied.trim_start().starts_with("Read(/home/user/data/note.txt)"),
        "{copied}
---
{dump}"
    );
    // Tiny widths lay out without panicking (rows may then overflow their prefix).
    let mut d = d;
    let mut flow = Doc::new();
    for cols in 1..=12 {
        d.sync(&c, cols);
        flow.sync(&c, cols);
        assert!(!d.is_empty() && !flow.is_empty());
    }
}
