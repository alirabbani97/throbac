//! A benchmark, not a check: layout timings for a 500- and a 5,000-item conversation.
//! `cargo test -p termcode-chat --release --test perf -- --ignored --nocapture`
use std::hint::black_box;
use std::time::Instant;

use serde_json::json;
use termcode_chat::Doc;
use termcode_core::conversation::{Conversation, Item, Tool, ToolResult};

/// A realistic mix: prompts, markdown replies with code, tool calls with results, edits.
fn conversation(n: usize) -> Conversation {
    let mut c = Conversation::default();
    for i in 0..n {
        c.items.push(match i % 5 {
            0 => Item::User { text: format!("Please look at src/mod_{i}.rs and fix the bug in parse()"), images: 0, uuid: None },
            1 => Item::Assistant {
                text: format!("I'll check **mod_{i}**. The issue is in `parse`:\n\n```rust\nfn parse(s: &str) -> u32 {{\n    s.trim().parse().unwrap_or({i})\n}}\n```\n\n- first point\n- second point with a link https://example.com/{i}"),
                done: true,
            },
            2 => Item::Tool(Tool {
                id: format!("t{i}"),
                name: "Bash".into(),
                input: json!({"command": format!("cargo test -p mod_{i}")}),
                partial: String::new(),
                result: Some(ToolResult { content: json!("running 12 tests\ntest a ... ok\ntest b ... ok\ntest c ... ok\ntest result: ok. 12 passed"), is_error: false }),
            }),
            3 => Item::Tool(Tool {
                id: format!("t{i}"),
                name: "Edit".into(),
                input: json!({"file_path": format!("src/mod_{i}.rs"), "old_string": "let a = 1;\nlet b = 2;", "new_string": "let a = 1;\nlet b = 3;\nlet c = 4;"}),
                partial: String::new(),
                result: Some(ToolResult { content: json!("    10\tlet a = 1;\n    11\tlet b = 3;"), is_error: false }),
            }),
            _ => Item::Thinking { text: "Considering the options here.".into(), done: true },
        });
    }
    c
}

/// µs per call: the best of 5 rounds of `runs` calls (the machine may be busy).
fn time<T>(runs: u32, mut f: impl FnMut() -> T) -> f64 {
    (0..5)
        .map(|_| {
            let t = Instant::now();
            for _ in 0..runs {
                black_box(f());
            }
            t.elapsed().as_secs_f64() * 1e6 / f64::from(runs)
        })
        .fold(f64::MAX, f64::min)
}

#[test]
#[ignore = "benchmark: run with --release -- --ignored --nocapture"]
fn five_thousand_items() {
    for n in [500, 5000] {
        let mut c = conversation(n);
        let mut d = Doc::new();
        let full = time(1, || {
            d = Doc::new();
            d.sync(&c, 108)
        });
        // One streaming delta: the last reply grows.
        c.items.push(Item::Assistant {
            text: "Streaming".into(),
            done: false,
        });
        d.sync(&c, 108);
        let mut k = 0;
        let delta = time(200, || {
            k += 1;
            if let Some(Item::Assistant { text, .. }) = c.items.last_mut() {
                text.push_str(&format!(" word{k}"));
            }
            d.sync(&c, 108)
        });
        let idle = time(200, || d.sync(&c, 108));
        let lines = d.len();
        let row = time(1, || (0..lines).filter_map(|l| d.row(l)).count()) / lines as f64;
        let item_at = time(1, || (0..lines).filter_map(|l| d.item_at(l)).count()) / lines as f64;
        let mut w = 90;
        let resize = time(1, || {
            w ^= 1; // 90 / 91: every round is a real resize
            d.sync(&c, w)
        });
        println!(
            "{n:>5} items, {lines:>6} rows: full sync {full:>6.0} µs | delta {delta:>5.1} µs | no change {idle:.1} µs | row {row:.3} µs | item_at {item_at:.3} µs | resize {resize:>6.0} µs"
        );
    }
}
