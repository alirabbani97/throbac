//! Keyboard → bytes (xterm encoding) and paste encoding. UI-agnostic: keys arrive as names.

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Mods {
    pub shift: bool,
    pub alt: bool,
    pub ctrl: bool,
}

impl Mods {
    /// xterm modifier parameter: 1 + shift + 2*alt + 4*ctrl.
    fn param(self) -> u8 {
        1 + self.shift as u8 + 2 * self.alt as u8 + 4 * self.ctrl as u8
    }
}

/// Kitty keyboard protocol flags (pushed by the app with `CSI > flags u`) that change encoding.
pub const KITTY_DISAMBIGUATE: u8 = 1;
/// Report repeats and releases too (Claude Code's hold-to-talk waits for Space's release).
pub const KITTY_EVENT_TYPES: u8 = 2;
pub const KITTY_ALL_KEYS: u8 = 8;

/// What happened to a key: the kitty protocol's event types 1, 2 and 3.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyEvent {
    Press = 1,
    Repeat = 2,
    Release = 3,
}

/// `encode_key` for a press, a repeat or a release. Without event types (kitty flag 2) a repeat
/// is a press again and a release sends nothing. With them, a key sent as an escape code says
/// `:2` / `:3` after its modifiers; a repeated text key is its text again, as in kitty; a released
/// text key is `CSI code ; mods:3 u`. Enter, Tab and Backspace report no release unless every
/// key is an escape code (flag 8), so `reset` still types after a crashed app.
pub fn encode_key_event(key: &str, mods: Mods, app_cursor: bool, kitty: u8, event: KeyEvent) -> Option<Vec<u8>> {
    let types = kitty & KITTY_EVENT_TYPES != 0;
    let all = kitty & KITTY_ALL_KEYS != 0;
    match event {
        KeyEvent::Press => encode_key(key, mods, app_cursor, kitty),
        KeyEvent::Repeat if types && kitty & (KITTY_DISAMBIGUATE | KITTY_ALL_KEYS) != 0 => {
            encode_kitty_event(key, mods, all, KeyEvent::Repeat).or_else(|| encode_key(key, mods, app_cursor, kitty))
        }
        KeyEvent::Repeat => encode_key(key, mods, app_cursor, kitty),
        KeyEvent::Release if types => encode_kitty_event(key, mods, all, KeyEvent::Release),
        KeyEvent::Release => None,
    }
}

/// Encode a key press. `key` is the key name (`"enter"`, `"up"`, `"f5"`, `"a"`, …); letters come
/// unshifted (lowercase). `kitty` is the app's kitty keyboard flags, 0 for legacy (xterm) encoding.
/// Returns `None` for plain text input, which the UI should deliver through its text-input/IME path.
pub fn encode_key(key: &str, mods: Mods, app_cursor: bool, kitty: u8) -> Option<Vec<u8>> {
    if kitty & (KITTY_DISAMBIGUATE | KITTY_ALL_KEYS) != 0
        && let Some(bytes) = encode_kitty(key, mods, kitty & KITTY_ALL_KEYS != 0)
    {
        return Some(bytes);
    }
    let m = mods.param();
    let esc = |s: &str| -> Vec<u8> {
        let mut v = if mods.alt { vec![0x1b] } else { vec![] };
        v.extend_from_slice(s.as_bytes());
        v
    };
    // CSI final-letter keys (arrows, home/end): SS3 in app-cursor mode, CSI 1;m X with modifiers.
    let letter = |c: char| -> Vec<u8> {
        match (m, app_cursor) {
            (1, true) => format!("\x1bO{c}"),
            (1, false) => format!("\x1b[{c}"),
            _ => format!("\x1b[1;{m}{c}"),
        }
        .into_bytes()
    };
    let tilde = |n: u8| -> Vec<u8> {
        if m == 1 { format!("\x1b[{n}~") } else { format!("\x1b[{n};{m}~") }.into_bytes()
    };
    let ss3_f = |c: char| -> Vec<u8> {
        if m == 1 { format!("\x1bO{c}") } else { format!("\x1b[1;{m}{c}") }.into_bytes()
    };

    Some(match key {
        // Shift+Enter → ESC CR, which Claude Code (and readline) treat as "insert newline".
        "enter" => if mods.shift || mods.alt { b"\x1b\r".to_vec() } else { b"\r".to_vec() },
        "tab" => if mods.shift { b"\x1b[Z".to_vec() } else { esc("\t") },
        // Ctrl+Backspace = Alt+Backspace (ESC DEL): backward-kill-word in readline, zsh, fish, Claude Code.
        "backspace" => if mods.ctrl || mods.alt { b"\x1b\x7f".to_vec() } else { b"\x7f".to_vec() },
        "escape" => esc("\x1b"),
        "up" => letter('A'),
        "down" => letter('B'),
        "right" => letter('C'),
        "left" => letter('D'),
        "home" => letter('H'),
        "end" => letter('F'),
        "insert" => tilde(2),
        // Ctrl+Delete = Alt+D: kill-word forward.
        "delete" if mods.ctrl => b"\x1bd".to_vec(),
        "delete" => tilde(3),
        "pageup" => tilde(5),
        "pagedown" => tilde(6),
        "f1" => ss3_f('P'),
        "f2" => ss3_f('Q'),
        "f3" => ss3_f('R'),
        "f4" => ss3_f('S'),
        "f5" => tilde(15),
        "f6" => tilde(17),
        "f7" => tilde(18),
        "f8" => tilde(19),
        "f9" => tilde(20),
        "f10" => tilde(21),
        "f11" => tilde(23),
        "f12" => tilde(24),
        "space" if mods.ctrl => esc("\0"),
        "space" if mods.alt => esc(" "),
        _ => {
            let mut chars = key.chars();
            let (Some(c), None) = (chars.next(), chars.next()) else { return None };
            if mods.ctrl {
                let byte = match c.to_ascii_lowercase() {
                    c @ 'a'..='z' => c as u8 - b'a' + 1,
                    '@' | '2' => 0,
                    '[' | '3' => 0x1b,
                    '\\' | '4' => 0x1c,
                    ']' | '5' => 0x1d,
                    '^' | '6' => 0x1e,
                    '_' | '/' | '-' | '7' => 0x1f,
                    '8' => 0x7f,
                    _ => return None,
                };
                let mut v = if mods.alt { vec![0x1b] } else { vec![] };
                v.push(byte);
                v
            } else if mods.alt {
                let c = if mods.shift { c.to_ascii_uppercase() } else { c };
                esc(&c.to_string())
            } else {
                return None;
            }
        }
    })
}

/// Kitty keyboard protocol encoding (sw.kovidgoyal.net/kitty/keyboard-protocol). `None` means the
/// key is sent as in legacy mode: unmodified Enter/Tab/Backspace (so `reset` still works after a
/// crashed app), unmodified cursor/F1–F4 keys (keeps DECCKM), and plain or Shift-only text.
/// `all_keys` (flag 8) turns every key into an escape code, text included.
/// shortcut: no modifier-key, alternate-key (flag 4) or associated-text (flag 16) reports; add
/// them when an app we care about needs them. Repeats and releases: `encode_key_event`.
fn encode_kitty(key: &str, mods: Mods, all_keys: bool) -> Option<Vec<u8>> {
    encode_kitty_event(key, mods, all_keys, KeyEvent::Press)
}

/// `encode_kitty` for any event type. A repeat or release always carries the mods field
/// (`CSI code ; mods:event end`); a release is never legacy, except Enter/Tab/Backspace (none).
fn encode_kitty_event(key: &str, mods: Mods, all_keys: bool, event: KeyEvent) -> Option<Vec<u8>> {
    let m = mods.param();
    let e = event as u8;
    // CSI code ; mods end, dropping a default code of 1 and default mods.
    let csi = |code: u32, end: char| -> Option<Vec<u8>> {
        Some(match (code, m, e) {
            (_, _, 2 | 3) => format!("\x1b[{code};{m}:{e}{end}"),
            (1, 1, _) => format!("\x1b[{end}"),
            (_, 1, _) => format!("\x1b[{code}{end}"),
            _ => format!("\x1b[{code};{m}{end}"),
        }.into_bytes())
    };
    let release = event == KeyEvent::Release;
    if release && !all_keys && matches!(key, "enter" | "tab" | "backspace") {
        return None;
    }
    let legacy_when_plain = m == 1 && !all_keys && !release;
    let text_key = |code: u32| if all_keys || mods.ctrl || mods.alt || release { csi(code, 'u') } else { None };
    match key {
        "escape" => csi(27, 'u'),
        "enter" | "tab" | "backspace" if legacy_when_plain => None,
        "enter" => csi(13, 'u'),
        "tab" => csi(9, 'u'),
        "backspace" => csi(127, 'u'),
        "up" | "down" | "right" | "left" | "home" | "end" | "f1" | "f2" | "f3" | "f4" if legacy_when_plain => None,
        "up" => csi(1, 'A'),
        "down" => csi(1, 'B'),
        "right" => csi(1, 'C'),
        "left" => csi(1, 'D'),
        "home" => csi(1, 'H'),
        "end" => csi(1, 'F'),
        "f1" => csi(1, 'P'),
        "f2" => csi(1, 'Q'),
        "f3" => csi(13, '~'), // not CSI R: that is a cursor position report
        "f4" => csi(1, 'S'),
        "insert" => csi(2, '~'),
        "delete" => csi(3, '~'),
        "pageup" => csi(5, '~'),
        "pagedown" => csi(6, '~'),
        "f5" => csi(15, '~'),
        "f6" => csi(17, '~'),
        "f7" => csi(18, '~'),
        "f8" => csi(19, '~'),
        "f9" => csi(20, '~'),
        "f10" => csi(21, '~'),
        "f11" => csi(23, '~'),
        "f12" => csi(24, '~'),
        "space" => text_key(32),
        _ => {
            let mut chars = key.chars();
            let (Some(c), None) = (chars.next(), chars.next()) else { return None };
            text_key(c as u32)
        }
    }
}

/// Arrow presses moving a cursor `dy` lines and `dx` cells (positive = down/right).
/// Phase 0 probe for click-to-cursor in apps that don't do mouse reporting.
pub fn arrows(dy: i32, dx: i32, app_cursor: bool) -> Vec<u8> {
    let key = |c: char| if app_cursor { format!("\x1bO{c}") } else { format!("\x1b[{c}") };
    let v = key(if dy < 0 { 'A' } else { 'B' }).repeat(dy.unsigned_abs() as usize);
    let h = key(if dx < 0 { 'D' } else { 'C' }).repeat(dx.unsigned_abs() as usize);
    (v + &h).into_bytes()
}

/// Text for a paste: bracketed if the app asked for it, newlines as CR otherwise.
pub fn paste_bytes(text: &str, bracketed: bool) -> String {
    if bracketed {
        // Strip ESC so pasted text can't end the bracket early and inject commands.
        format!("\x1b[200~{}\x1b[201~", text.replace('\x1b', ""))
    } else {
        text.replace("\r\n", "\r").replace('\n', "\r")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: Mods = Mods { shift: false, alt: false, ctrl: false };
    const CTRL: Mods = Mods { shift: false, alt: false, ctrl: true };

    const SHIFT: Mods = Mods { shift: true, alt: false, ctrl: false };

    fn enc(key: &str, mods: Mods) -> Option<Vec<u8>> {
        encode_key(key, mods, false, 0)
    }

    /// Event types (flag 2), as Claude Code asks for them (flags 3): held Space types spaces and
    /// its release is CSI 32;1:3u; keys sent as escape codes say :2 / :3; without flag 2 a release
    /// sends nothing and a repeat is a press.
    #[test]
    fn kitty_event_types() {
        let ev = |k: &str, m: Mods, flags: u8, e: KeyEvent| encode_key_event(k, m, false, flags, e).map(|b| String::from_utf8(b).unwrap());
        assert_eq!(ev("space", NONE, 3, KeyEvent::Press), None, "text: the UI types it");
        assert_eq!(ev("space", NONE, 3, KeyEvent::Repeat), None, "a repeated text key is text again");
        assert_eq!(ev("space", NONE, 3, KeyEvent::Release).as_deref(), Some("\x1b[32;1:3u"));
        assert_eq!(ev("a", SHIFT, 3, KeyEvent::Release).as_deref(), Some("\x1b[97;2:3u"));
        assert_eq!(ev("escape", NONE, 3, KeyEvent::Repeat).as_deref(), Some("\x1b[27;1:2u"));
        assert_eq!(ev("up", NONE, 3, KeyEvent::Release).as_deref(), Some("\x1b[1;1:3A"));
        assert_eq!(ev("up", NONE, 3, KeyEvent::Repeat).as_deref(), Some("\x1b[A"), "plain arrows stay legacy on repeat");
        assert_eq!(ev("enter", NONE, 3, KeyEvent::Release), None, "Enter/Tab/Backspace: no release without flag 8");
        assert_eq!(ev("enter", NONE, 11, KeyEvent::Release).as_deref(), Some("\x1b[13;1:3u"));
        assert_eq!(ev("space", NONE, 1, KeyEvent::Release), None, "no flag 2: no release");
        assert_eq!(ev("escape", NONE, 1, KeyEvent::Repeat).as_deref(), Some("\x1b[27u"), "no flag 2: a repeat is a press");
        assert_eq!(ev("space", NONE, 0, KeyEvent::Release), None);
    }

    fn kitty(key: &str, mods: Mods, flags: u8) -> Option<Vec<u8>> {
        encode_key(key, mods, false, flags)
    }

    #[test]
    fn keys() {
        assert_eq!(enc("a", NONE), None);
        assert_eq!(enc("c", CTRL).unwrap(), b"\x03");
        assert_eq!(enc("u", CTRL).unwrap(), b"\x15");
        assert_eq!(enc("up", NONE).unwrap(), b"\x1b[A");
        assert_eq!(encode_key("up", NONE, true, 0).unwrap(), b"\x1bOA");
        assert_eq!(enc("left", CTRL).unwrap(), b"\x1b[1;5D");
        assert_eq!(enc("delete", NONE).unwrap(), b"\x1b[3~");
        assert_eq!(enc("f5", Mods { shift: true, ..NONE }).unwrap(), b"\x1b[15;2~");
        assert_eq!(enc("tab", Mods { shift: true, ..NONE }).unwrap(), b"\x1b[Z");
        assert_eq!(enc("enter", Mods { shift: true, ..NONE }).unwrap(), b"\x1b\r");
        assert_eq!(enc("b", Mods { alt: true, ..NONE }).unwrap(), b"\x1bb");
        // Word deletion, as readline/zsh/fish/Claude Code expect it.
        assert_eq!(enc("backspace", CTRL).unwrap(), b"\x1b\x7f");
        assert_eq!(enc("backspace", NONE).unwrap(), b"\x7f");
        assert_eq!(enc("delete", CTRL).unwrap(), b"\x1bd");
        assert_eq!(enc("right", CTRL).unwrap(), b"\x1b[1;5C");
    }

    #[test]
    fn kitty_disambiguate() {
        let k = |key, mods| kitty(key, mods, KITTY_DISAMBIGUATE);
        assert_eq!(k("backspace", CTRL).unwrap(), b"\x1b[127;5u");
        assert_eq!(k("enter", SHIFT).unwrap(), b"\x1b[13;2u");
        assert_eq!(k("delete", CTRL).unwrap(), b"\x1b[3;5~");
        assert_eq!(k("escape", NONE).unwrap(), b"\x1b[27u");
        assert_eq!(k("c", CTRL).unwrap(), b"\x1b[99;5u");
        assert_eq!(k("a", Mods { ctrl: true, shift: true, alt: false }).unwrap(), b"\x1b[97;6u");
        assert_eq!(k("left", CTRL).unwrap(), b"\x1b[1;5D");
        assert_eq!(k("f3", NONE).unwrap(), b"\x1bOR"); // unmodified: legacy
        assert_eq!(k("f3", CTRL).unwrap(), b"\x1b[13;5~");
        // Unchanged: plain/Shift text goes through the text path, plain Enter/Backspace stay legacy.
        assert_eq!(k("a", NONE), None);
        assert_eq!(k("a", SHIFT), None);
        assert_eq!(k("space", NONE), None);
        assert_eq!(k("enter", NONE).unwrap(), b"\r");
        assert_eq!(k("backspace", NONE).unwrap(), b"\x7f");
        assert_eq!(encode_key("up", NONE, true, KITTY_DISAMBIGUATE).unwrap(), b"\x1bOA");
    }

    #[test]
    fn kitty_all_keys() {
        let k = |key, mods| kitty(key, mods, KITTY_DISAMBIGUATE | KITTY_ALL_KEYS);
        assert_eq!(k("a", NONE).unwrap(), b"\x1b[97u");
        assert_eq!(k("a", SHIFT).unwrap(), b"\x1b[97;2u");
        assert_eq!(k("enter", NONE).unwrap(), b"\x1b[13u");
        assert_eq!(k("space", NONE).unwrap(), b"\x1b[32u");
        assert_eq!(k("up", NONE).unwrap(), b"\x1b[A");
        assert_eq!(k("f1", NONE).unwrap(), b"\x1b[P");
        assert_eq!(k("backspace", CTRL).unwrap(), b"\x1b[127;5u");
    }

    #[test]
    fn paste() {
        assert_eq!(paste_bytes("a\nb", false), "a\rb");
        assert_eq!(paste_bytes("x\x1b[201~y", true), "\x1b[200~x[201~y\x1b[201~");
    }

    #[test]
    fn arrow_moves() {
        assert_eq!(arrows(-2, 1, false), b"\x1b[A\x1b[A\x1b[C");
        assert_eq!(arrows(1, -1, true), b"\x1bOB\x1bOD");
        assert!(arrows(0, 0, false).is_empty());
    }
}
