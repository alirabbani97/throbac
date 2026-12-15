//! A hand-made session that exercises every chat block (tests/fixtures/rich.jsonl, also
//! replayed by core's fake_claude.sh for trying the app by hand), replayed through Reader + Conversation into a Doc,
//! answering its permission requests the way a user would.
use serde_json::{Value, json};
use termcode_chat::Doc;
use termcode_core::claude::{self, Reader};
use termcode_core::conversation::Conversation;

const RICH: &str = include_str!("fixtures/rich.jsonl");

/// The session replayed, and its chat flow laid out at `cols`.
fn replay(cols: usize) -> (Conversation, Doc) {
    let (mut c, mut r, mut d) = (Conversation::default(), Reader::default(), Doc::new());
    let mut feed = |c: &mut Conversation, line: &str| {
        if let Some(ev) = r.parse(line).unwrap() {
            c.apply(&ev);
        }
    };
    feed(
        &mut c,
        &claude::user_message("Fix the split-header panic in the decoder", None),
    );
    for line in RICH.lines() {
        feed(&mut c, line);
        let v: Value = serde_json::from_str(line).unwrap();
        if v["request"]["subtype"] == "can_use_tool" {
            let id = v["request_id"].as_str().unwrap();
            let input = &v["request"]["input"];
            let reply = match v["request"]["tool_name"].as_str().unwrap() {
                "Bash" if input["command"].as_str().unwrap().starts_with("rm") => {
                    claude::deny(id, "keep the target folder")
                }
                "AskUserQuestion" => {
                    let mut answered = input.clone();
                    answered["answers"] = json!({
                        "Where should the frame format be documented?": "docs/FORMAT.md",
                        "Which limits should the tests cover?": "Empty body, Max frame"
                    });
                    claude::allow(id, &answered)
                }
                _ => claude::allow(id, input),
            };
            feed(&mut c, &reply);
        }
        d.sync(&c, cols);
    }
    (c, d)
}

fn rows(d: &Doc) -> Vec<String> {
    (0..d.len()).map(|l| d.row(l).unwrap().cells.iter().map(|c| c.ch).filter(|&c| c != '\0').collect()).collect()
}

/// The flow with each turn's steps laid out after its toggle, as the sidebar draws them.
fn everything(c: &Conversation, d: &Doc, cols: usize) -> Vec<String> {
    let flow = rows(d);
    let mut out = Vec::new();
    for (l, row) in flow.into_iter().enumerate() {
        out.push(row);
        if let Some(t) = d.steps_at(l).filter(|&t| l == 0 || d.steps_at(l - 1) != Some(t)) {
            let mut s = Doc::steps(t);
            s.sync(c, cols);
            assert!((0..s.len()).all(|l| s.row(l).unwrap().cells.len() <= cols), "{cols}");
            out.extend(rows(&s));
        }
    }
    out
}

#[test]
fn every_block_renders() {
    let (c, d) = replay(108);
    let rows = everything(&c, &d, 108);
    let dump = rows.join("\n");
    if std::env::var_os("DUMP").is_some() {
        println!("{dump}");
    }
    let has = |s: &str| rows.iter().any(|r| r.contains(s));
    for want in [
        "  Fix the split-header panic in the decoder",
        "     ✻ Thought",
        "     ⏺ Read(/home/user/code/ferry/src/codec.rs)",
        "       ⎿  Read 15 lines",
        "     ⏺ Bash(cargo test --lib codec -- --nocapture)",
        "… +",
        "     ⏺ What's wrong",
        "       Case         │ Before │ After",
        "       ▎ pub fn decode(buf: &mut BytesMut) -> Option<Frame> {",
        "     ⏺ Update(/home/user/code/ferry/src/codec.rs)",
        "Updated /home/user/code/ferry/src/codec.rs with 4 additions and 1 removal",
        "     ⏺ Bash(rm -rf target/ && cargo clean)",
        "       ⎿  No (tell Claude what to do differently)",
        "          keep the target folder",
        "     ⏺ Answered: Docs → docs/FORMAT.md · Limits → Empty body, Max frame",
        "     ⏺ Conversation compacted",
        "     ⏺ Plan approved",
        "     ⏺ Write(/home/user/code/ferry/docs/FORMAT.md)",
        "Wrote 4 lines to /home/user/code/ferry/docs/FORMAT.md",
        "     ⏺ Done.",
    ] {
        assert!(has(want), "missing {want:?} in:\n{dump}");
    }
    // Hidden: the raw question / plan calls and the paired permission notes.
    for gone in ["AskUserQuestion(", "ExitPlanMode(", "Denied:"] {
        assert!(!has(gone), "{gone:?} shown in:\n{dump}");
    }
}

/// The flow shows your messages, Claude's replies and a toggle per turn with steps; the calls
/// themselves aren't in it.
#[test]
fn steps_fold_behind_toggles() {
    let (_, d) = replay(108);
    let rows = rows(&d);
    let dump = rows.join("\n");
    if std::env::var_os("DUMP").is_some() {
        println!("{dump}");
    }
    assert!(!rows.iter().any(|r| r.contains("⏺ Read(") || r.contains("⏺ Bash(") || r.contains("✻ Thought")), "{dump}");
    let toggles: Vec<&String> = rows.iter().filter(|r| r.starts_with("     ▸ ")).collect();
    assert!(toggles.len() >= 2, "{dump}");
    // The failing test run and the denied command are counted, in red.
    assert!(toggles.iter().any(|t| t.contains("failed")), "{dump}");
    assert!(rows.iter().any(|r| r.starts_with("     ⏺ Done. decode now waits")), "{dump}");
}

#[test]
fn every_width_lays_out() {
    for cols in [20, 48, 60, 80, 108] {
        let (c, d) = replay(cols);
        let rows = everything(&c, &d, cols);
        assert!(
            rows.len() > 100 && (0..d.len()).all(|l| d.row(l).unwrap().cells.len() <= cols),
            "{cols}"
        );
    }
}
