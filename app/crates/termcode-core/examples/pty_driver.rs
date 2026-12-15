//! Drive a program in a hidden termcode-core terminal (no window) and read its
//! screen back as text. Used to test hand-over between Claude's machine mode and screen mode,
//! and voice read-back from a hidden native Claude.
//!
//! Usage: SHELL=/path/to/wrapper.sh cargo run --example pty_driver -- [cols rows] < script
//! Script lines (one per line):
//!   t <text>            type text (sent as-is)
//!   p <text>            paste (bracketed if the app enabled it); "\n" in text becomes a newline
//!   k <key>             enter | esc | tab | up | down | left | right | ctrl-<letter> | space
//!   w <ms>              sleep
//!   u <ms> <substring>  wait until the screen contains substring (prints found/timeout + ms)
//!   d                   dump the screen (trailing spaces trimmed) and the cursor position
//!   c                   dump the screen's styled runs (column, foreground colour, bold, dim)
//!   m                   print the kitty keyboard flags the app pushed
//!   s                   print the scroll state (history, wheel-as-arrows) and mouse modes
//!   q                   quit (drops the terminal, killing the child)

use std::io::BufRead;
use std::time::{Duration, Instant};

use termcode_core::{Frame, Mods, Notice, Size, Terminal, encode_key};

fn screen(frame: &Frame) -> Vec<String> {
    frame
        .lines
        .iter()
        .map(|runs| {
            let mut line = String::new();
            let mut col = 0;
            for r in runs {
                line.extend(std::iter::repeat_n(' ', r.col.saturating_sub(col)));
                line.push_str(&r.text);
                col = r.col + r.cells;
            }
            line.trim_end().to_owned()
        })
        .collect()
}

fn main() {
    let args: Vec<u16> = std::env::args().skip(1).filter_map(|a| a.parse().ok()).collect();
    let (cols, rows) = (*args.first().unwrap_or(&120), *args.get(1).unwrap_or(&40));
    let size = Size { cols, rows, cell_width: 8, cell_height: 17 };
    let term = Terminal::spawn(size, |n| {
        if n == Notice::Exit {
            println!("[exit]");
        }
    })
    .expect("spawn");
    println!("[pid] {}", term.pid().unwrap_or(0));
    let none = Mods::default();
    for line in std::io::stdin().lock().lines() {
        let line = line.unwrap();
        let (cmd, rest) = line.split_once(' ').unwrap_or((line.as_str(), ""));
        match cmd {
            "t" => term.input(rest.as_bytes()),
            "p" => term.paste(&rest.replace("\\n", "\n")),
            "k" => {
                let bytes = match rest.strip_prefix("ctrl-") {
                    Some(k) => encode_key(k, Mods { ctrl: true, ..none }, false, term.kitty_flags()),
                    None => encode_key(rest, none, term.app_cursor(), term.kitty_flags()),
                };
                term.input(&bytes.unwrap_or_else(|| rest.as_bytes().to_vec()));
            }
            "m" => println!("[kitty] {}", term.kitty_flags()),
            "s" => {
                let (offset, history, arrows) = term.scroll_state();
                println!("[scroll] offset {offset} history {history} wheel-sends-arrows {arrows} mouse {:?}", term.mouse_mode());
            }
            "w" => std::thread::sleep(Duration::from_millis(rest.parse().unwrap_or(100))),
            "u" => {
                let (ms, needle) = rest.split_once(' ').unwrap_or((rest, ""));
                let start = Instant::now();
                let limit = Duration::from_millis(ms.parse().unwrap_or(5000));
                let found = loop {
                    if screen(&term.frame(true)).iter().any(|l| l.contains(needle)) {
                        break true;
                    }
                    if start.elapsed() > limit {
                        break false;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                };
                println!("[{}] {needle:?} after {} ms", if found { "found" } else { "timeout" }, start.elapsed().as_millis());
            }
            "d" => {
                let lines = screen(&term.frame(true));
                let last = lines.iter().rposition(|l| !l.is_empty()).map_or(0, |i| i + 1);
                println!("=== screen (cursor {:?})", term.cursor());
                for l in &lines[..last] {
                    println!("|{l}");
                }
                println!("=== end");
            }
            "c" => {
                // The screen's styled runs: `[col fg] text` for each run that draws something.
                let frame = term.frame(true);
                println!("=== runs");
                for (i, runs) in frame.lines.iter().enumerate() {
                    let shown: Vec<String> = runs
                        .iter()
                        .filter(|r| !r.text.trim().is_empty())
                        .map(|r| {
                            format!(
                                "[{} {:02x}{:02x}{:02x}{}{}] {}",
                                r.col,
                                r.fg.r,
                                r.fg.g,
                                r.fg.b,
                                if r.bold { " b" } else { "" },
                                if r.dim { " dim" } else { "" },
                                r.text
                            )
                        })
                        .collect();
                    if !shown.is_empty() {
                        println!("{i:2}: {}", shown.join(" "));
                    }
                }
                println!("=== end");
            }
            "q" => break,
            _ => {}
        }
    }
}
