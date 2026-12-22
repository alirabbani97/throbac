//! history: an invented transcript with Claude Code's shapes → the Items the live view makes.
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use termcode_chat::{Doc, history};
use termcode_core::conversation::{Conversation, Item, RequestState, Tool, ToolResult};

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/transcript.jsonl")
}

fn user(text: &str, images: usize, uuid: &str) -> Item {
    Item::User { text: text.into(), images, uuid: Some(uuid.into()) }
}

fn said(text: &str) -> Item {
    Item::Assistant { text: text.into(), done: true }
}

#[test]
fn transcript_to_items() {
    let h = history::load(&fixture()).unwrap();
    let read = Tool {
        id: "toolu_1".into(),
        name: "Read".into(),
        input: json!({"file_path": "/home/user/project/src/main.rs"}),
        partial: String::new(),
        result: Some(ToolResult { content: json!("     1→fn main() {}\n"), is_error: false }),
    };
    let Item::Tool(bash) = &h.items[6] else { panic!("{:#?}", h.items) };
    assert_eq!((bash.id.as_str(), bash.result.as_ref().map(|r| r.is_error)), ("toolu_2", Some(true)));
    let Item::Request { tool_name, state, tool_use_id, reply, .. } = &h.items[7] else { panic!("{:#?}", h.items) };
    assert_eq!(
        (tool_name.as_str(), *state, tool_use_id.as_deref(), reply.as_ref()),
        ("Bash", RequestState::Denied, Some("toolu_2"), Some(&json!("keep the build folder")))
    );
    // Hidden: summary, snapshot, meta caveat, /model echo and output, sidechain, hook system line,
    // the interrupt marker, the compaction summary.
    assert_eq!(
        [&h.items[..6], &h.items[8..]].concat(),
        [
            user("Count the lines in src/main.rs", 0, "u-2"),
            Item::Thinking { text: "I should read the file first.".into(), done: true },
            said("I'll read it."),
            Item::Tool(read),
            said("It has **1** line."),
            user("What is in this picture?", 1, "u-10"),
            Item::Compacted { trigger: Some("manual".into()) },
            user("Thanks", 0, "u-16"),
            said("You're welcome."),
        ]
    );
    // Skipped and counted: the unknown "queue-operation" line and the half-written last line.
    assert_eq!(h.skipped, 2);
}

#[test]
fn rejected_call_draws_like_a_live_denial() {
    let mut c = Conversation::default();
    c.items = history::load(&fixture()).unwrap().items;
    let mut d = Doc::new();
    d.sync(&c, 80);
    let text = |d: &Doc| -> Vec<String> {
        (0..d.len()).map(|l| d.row(l).unwrap().cells.iter().map(|c| c.ch).filter(|&c| c != '\0').collect()).collect()
    };
    let flow = text(&d);
    assert!(flow.iter().any(|r| r == "     ⏺ Conversation compacted"));
    // The call is one of its turn's steps: drawn in the sidebar, as a live denial is.
    let bash = c.items.iter().position(|i| matches!(i, termcode_core::conversation::Item::Tool(t) if t.name == "Bash")).unwrap();
    let mut s = Doc::steps(d.turn_of(bash).expect("a step"));
    s.sync(&c, 80);
    let rows = text(&s);
    let call = rows.iter().position(|r| r.contains("⏺ Bash(rm -rf build)")).expect("bash row");
    assert_eq!(rows[call + 1].trim(), "⎿  No (tell Claude what to do differently)");
    assert_eq!(rows[call + 2].trim(), "keep the build folder");
    assert!(!rows.iter().chain(&flow).any(|r| r.contains("Denied:") || r.contains("Subagent")));
}

#[test]
fn tail_loads_the_last_turns() {
    let p = fixture();
    let tail = |n| history::load_tail(&p, n).unwrap().items;
    assert_eq!(tail(1), [user("Thanks", 0, "u-16"), said("You're welcome.")]);
    let two = tail(2);
    assert_eq!(two[0], user("What is in this picture?", 1, "u-10"));
    assert_eq!(two.len(), 6);
    assert_eq!(tail(99), history::load(&p).unwrap().items);
    assert!(tail(0).is_empty());
}

#[test]
fn tail_reads_a_big_file_from_the_end() {
    // ~1.2 MB: the first 256 KB window holds the last turns; asking for more grows the window.
    let pad = "x".repeat(400);
    let mut text = String::new();
    for i in 0..3000 {
        let prompt = json!({"type": "user", "uuid": format!("p{i}"), "message": {"role": "user", "content": format!("prompt {i}")}});
        let reply = json!({"type": "assistant", "message": {"id": format!("m{i}"), "content": [{"type": "text", "text": format!("reply {i} {pad}")}]}});
        text += &format!("{prompt}\n{reply}\n");
    }
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join("history_big.jsonl");
    std::fs::write(&path, text).unwrap();
    let items = history::load_tail(&path, 2).unwrap().items;
    assert_eq!(items.len(), 4);
    assert_eq!(items[0], user("prompt 2998", 0, "p2998"));
    let many = history::load_tail(&path, 1500).unwrap().items;
    assert_eq!((many.len(), &many[0]), (3000, &user("prompt 1500", 0, "p1500")));
    assert_eq!(history::load(&path).unwrap().items.len(), 6000);
}

#[test]
fn junk_and_missing_files() {
    let h = history::parse("not json\n{\"type\":\"user\"}\n{\"type\":\"assistant\",\"message\":{\"content\":7}}\n\n");
    assert!(h.items.is_empty());
    assert_eq!(h.skipped, 3);
    assert!(history::load(Path::new("/nonexistent/x.jsonl")).is_err());
}

/// What Claude Code sent itself isn't your message, nor a turn of yours to load from.
#[test]
fn claude_codes_own_lines_stay_hidden() {
    let line = |id: &str, origin: Value, text: &str| json!({"type": "user", "uuid": id, "origin": origin, "message": {"role": "user", "content": text}});
    let lines = [
        line("u1", json!({"kind": "human"}), "Run the build"),
        line("n1", json!({"kind": "task-notification"}), "<task-notification>\n<task-id>b1</task-id>\n</task-notification>"),
        line("n2", Value::Null, "<task-notification>\n<task-id>b2</task-id>\n</task-notification>"),
        line("n3", json!({"kind": "peer"}), "Hello from another session"),
        line("u2", Value::Null, "Thanks"),
    ];
    let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
    assert_eq!(history::parse(&text).items, [user("Run the build", 0, "u1"), user("Thanks", 0, "u2")]);
}

/// After a rewind the transcript holds both branches: only the live one shows, followed across
/// a compaction, with your messages' parents and times for the next rewind.
#[test]
fn follows_the_live_branch() {
    use termcode_core::conversation::Parent;
    let line = |id: &str, parent: &str, text: &str| json!({"type": "user", "uuid": id, "parentUuid": parent, "isSidechain": false, "timestamp": "2026-11-18T10:00:00.000Z", "message": {"role": "user", "content": text}});
    let answer = |id: &str, parent: &str, text: &str| json!({"type": "assistant", "uuid": id, "parentUuid": parent, "isSidechain": false, "message": {"id": format!("m-{id}"), "role": "assistant", "content": [{"type": "text", "text": text}]}});
    let lines = [
        json!({"type": "attachment", "uuid": "at-0", "parentUuid": null, "isSidechain": false}),
        line("u1", "at-0", "First question"),
        answer("a1", "u1", "First answer"),
        line("u2", "a1", "Abandoned question"),
        answer("a2", "u2", "Abandoned answer"),
        json!({"type": "last-prompt", "lastPrompt": "Abandoned question"}),
        line("u3", "a1", "Second question"),
        json!({"type": "attachment", "uuid": "at-1", "parentUuid": "u3", "isSidechain": false}),
        answer("a3", "at-1", "Second answer"),
        json!({"type": "system", "subtype": "compact_boundary", "uuid": "c1", "parentUuid": null, "logicalParentUuid": "a3", "isSidechain": false, "compactMetadata": {"trigger": "manual"}}),
        json!({"type": "user", "uuid": "s1", "parentUuid": "c1", "isSidechain": false, "isCompactSummary": true, "message": {"role": "user", "content": "This session is being continued…"}}),
        line("u4", "s1", "After the compaction"),
        answer("a4", "u4", "Fourth answer"),
        json!({"type": "cost-state"}),
        // A subagent's line is never the leaf.
        json!({"type": "assistant", "uuid": "side-1", "parentUuid": "elsewhere", "isSidechain": true, "message": {"id": "m-s", "content": [{"type": "text", "text": "inside"}]}}),
    ];
    let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join("history_branches.jsonl");
    std::fs::write(&path, &text).unwrap();
    let h = history::load(&path).unwrap();
    assert_eq!(
        h.items,
        [
            user("First question", 0, "u1"),
            said("First answer"),
            user("Second question", 0, "u3"),
            said("Second answer"),
            Item::Compacted { trigger: Some("manual".into()) },
            user("After the compaction", 0, "u4"),
            said("Fourth answer"),
        ]
    );
    assert_eq!(h.parents.get("u1"), Some(&Parent::First), "only an attachment before it");
    assert_eq!(h.parents.get("u3"), Some(&Parent::Message("a1".into())));
    assert_eq!(h.parents.get("u4"), Some(&Parent::Message("s1".into())), "the compaction summary");
    assert!(!h.parents.contains_key("u2"), "abandoned");
    assert_eq!(h.times.get("u1"), Some(&termcode_chat::usage::rfc3339("2026-11-18T10:00:00.000Z").unwrap()));
    assert_eq!(h.tip, Parent::Message("a4".into()));
    // The tail counts only live prompts.
    let tail = |n| history::load_tail(&path, n).unwrap();
    assert_eq!(tail(1).items, [user("After the compaction", 0, "u4"), said("Fourth answer")]);
    let two = tail(2);
    assert_eq!(two.items[0], user("Second question", 0, "u3"));
    assert_eq!((two.items.len(), two.parents.get("u3")), (5, Some(&Parent::Message("a1".into()))));
    assert_eq!(tail(3).items, h.items);
}

/// A chain that breaks (a parent missing from the file) or a file without links loads whole,
/// never empty; nothing in it can be rewound to a known point.
#[test]
fn broken_links_load_everything() {
    use termcode_core::conversation::Parent;
    let h = history::parse(concat!(
        r#"{"type":"user","uuid":"u1","parentUuid":null,"message":{"content":"one"}}"#,
        "\n",
        r#"{"type":"assistant","uuid":"a1","parentUuid":"u1","message":{"id":"m1","content":[{"type":"text","text":"1"}]}}"#,
        "\n",
        r#"{"type":"user","uuid":"u2","parentUuid":"gone","message":{"content":"two"}}"#,
        "\n",
        r#"{"type":"assistant","uuid":"a2","parentUuid":"u2","message":{"id":"m2","content":[{"type":"text","text":"2"}]}}"#,
        "\n",
    ));
    assert_eq!(h.items, [user("one", 0, "u1"), said("1"), user("two", 0, "u2"), said("2")]);
    assert_eq!((h.parents.get("u1"), &h.tip), (Some(&Parent::Unknown), &Parent::Unknown));
    // The recorded fixture has no links: unchanged, as `transcript_to_items` checks.
    let f = history::load(&fixture()).unwrap();
    assert!(f.parents.values().all(|p| *p == Parent::Unknown) && f.tip == Parent::Unknown);
}

/// A big linked file: the tail window's walk leaves the window at its edge, which isn't a break.
#[test]
fn tail_window_edge_is_not_a_break() {
    use termcode_core::conversation::Parent;
    let pad = "x".repeat(400);
    let mut text = String::new();
    for i in 0..3000 {
        let parent = if i == 0 { Value::Null } else { json!(format!("r{}", i - 1)) };
        let prompt = json!({"type": "user", "uuid": format!("p{i}"), "parentUuid": parent, "message": {"role": "user", "content": format!("prompt {i}")}});
        let reply = json!({"type": "assistant", "uuid": format!("r{i}"), "parentUuid": format!("p{i}"), "message": {"id": format!("m{i}"), "content": [{"type": "text", "text": format!("reply {i} {pad}")}]}});
        text += &format!("{prompt}\n{reply}\n");
    }
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join("history_big_linked.jsonl");
    std::fs::write(&path, text).unwrap();
    let h = history::load_tail(&path, 2).unwrap();
    assert_eq!((h.items.len(), &h.items[0]), (4, &user("prompt 2998", 0, "p2998")));
    assert_eq!((h.parents.get("p2998"), &h.tip), (Some(&Parent::Message("r2997".into())), &Parent::Message("r2999".into())));
    let all = history::load(&path).unwrap();
    assert_eq!((all.items.len(), all.parents.get("p0")), (6000, Some(&Parent::First)));
}

/// Parallel tool calls, each result hung off its own call: every call keeps its result on the live branch, and an
/// abandoned branch still stays hidden.
#[test]
fn parallel_tool_results_stay() {
    let call = |id: &str, parent: &str, tool: &str| json!({"type": "assistant", "uuid": id, "parentUuid": parent, "isSidechain": false, "message": {"id": "m1", "content": [{"type": "tool_use", "id": tool, "name": "Read", "input": {"file_path": format!("/w/{tool}")}}]}});
    let result = |id: &str, parent: &str, tool: &str| json!({"type": "user", "uuid": id, "parentUuid": parent, "isSidechain": false, "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": tool, "content": "ok"}]}});
    let prompt = |id: &str, parent: Value, text: &str| json!({"type": "user", "uuid": id, "parentUuid": parent, "isSidechain": false, "message": {"role": "user", "content": text}});
    let reply = |id: &str, parent: &str, msg: &str, text: &str| json!({"type": "assistant", "uuid": id, "parentUuid": parent, "isSidechain": false, "message": {"id": msg, "content": [{"type": "text", "text": text}]}});
    let lines = [
        prompt("u1", Value::Null, "Read both"),
        call("a1", "u1", "t1"),
        call("a2", "a1", "t2"),
        result("r1", "a1", "t1"),
        result("r2", "a2", "t2"),
        reply("a3", "r2", "m2", "Both read."),
        prompt("u2", json!("a3"), "Abandoned"),
        reply("a4", "u2", "m3", "Abandoned answer"),
        prompt("u3", json!("a3"), "Live"),
        reply("a5", "u3", "m4", "Live answer"),
    ];
    let h = history::parse(&lines.iter().map(|l| format!("{l}\n")).collect::<String>());
    let tools: Vec<(&str, bool)> = h
        .items
        .iter()
        .filter_map(|i| match i {
            Item::Tool(t) => Some((t.id.as_str(), t.result.is_some())),
            _ => None,
        })
        .collect();
    assert_eq!(tools, [("t1", true), ("t2", true)], "{:#?}", h.items);
    let you: Vec<&Item> = h.items.iter().filter(|i| matches!(i, Item::User { .. })).collect();
    assert_eq!(you, [&user("Read both", 0, "u1"), &user("Live", 0, "u3")]);
    assert_eq!(h.items.last(), Some(&said("Live answer")));
}

/// A resumed chat: each old turn's steps behind its toggle, none of them read as cut short.
#[test]
fn resumed_turns_fold_their_steps() {
    for items in [history::load(&fixture()).unwrap().items, history::load_tail(&fixture(), 2).unwrap().items] {
        let mut c = Conversation::default();
        c.items = items;
        let mut d = Doc::new();
        d.sync(&c, 80);
        let rows: Vec<String> =
            (0..d.len()).map(|l| d.row(l).unwrap().cells.iter().map(|c| c.ch).filter(|&c| c != '\0').collect()).collect();
        let dump = rows.join("\n");
        if std::env::var_os("DUMP").is_some() {
            println!("{dump}\n----");
        }
        assert!(!rows.iter().any(|r| r.contains("⏺ Bash(") || r.contains("⏺ Read(")), "{dump}");
        assert!(!rows.iter().any(|r| r.contains("interrupted") || r.contains("running")), "{dump}");
    }
}
