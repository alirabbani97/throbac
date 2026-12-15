//! The Claude Code update guard. Claude Code updates itself, and the Chat view relies on its
//! machine interface, so each new version is checked once, at the first Chat-view handshake on
//! it: the `initialize` answer must still carry what throbac reads (its version, the model
//! list, the command list) and every line so far must have parsed. A version that fails opens
//! Claude tabs in the Native view until a newer Claude Code passes (or the user checks again).
//! The result lives in `claude-check.json` beside workspaces.json.
use std::path::Path;

use serde_json::{Value, json};

/// The last version checked and how it went.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct State {
    /// Empty: nothing checked yet.
    pub version: String,
    /// Why it failed; None when it passed.
    pub failed: Option<String>,
}

impl State {
    pub fn load(path: &Path) -> State {
        let Ok(text) = std::fs::read_to_string(path) else { return State::default() };
        let Ok(v) = serde_json::from_str::<Value>(&text) else { return State::default() };
        State {
            version: v["version"].as_str().unwrap_or_default().to_owned(),
            failed: v["failed"].as_str().map(str::to_owned),
        }
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let text = json!({"version": self.version, "failed": self.failed}).to_string();
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, text)?;
        std::fs::rename(tmp, path)
    }

    /// Chat-view tabs may start: no failure recorded (`seen` clears one for a newer version).
    pub fn chat_ok(&self) -> bool {
        self.failed.is_none()
    }

    /// A handshake on `version`: checked when it's a version not checked yet. Some(result) when
    /// it was checked now (the state changed and should be saved).
    pub fn handshake(&mut self, version: &str, init: &Value, unreadable: usize) -> Option<Result<(), String>> {
        if version.is_empty() || self.version == version {
            return None;
        }
        let result = check(init, unreadable);
        self.version = version.to_owned();
        self.failed = result.as_ref().err().cloned();
        Some(result)
    }

    /// Claude Code is now `version` (a Native tab's status line says so): a failure recorded for
    /// another version no longer applies. True when the state changed.
    pub fn seen(&mut self, version: &str) -> bool {
        if self.failed.is_some() && !version.is_empty() && version != self.version {
            *self = State::default();
            return true;
        }
        false
    }
}

/// What throbac needs from `initialize`, and from the lines read so far.
pub fn check(init: &Value, unreadable: usize) -> Result<(), String> {
    if init.get("claude_code_version").and_then(Value::as_str).is_none_or(str::is_empty) {
        return Err("its handshake no longer says its version".into());
    }
    let models = init.get("models").and_then(Value::as_array);
    if models.is_none_or(|m| m.is_empty() || m.iter().any(|m| m.get("value").and_then(Value::as_str).is_none())) {
        return Err("its model list changed shape".into());
    }
    if !init.get("commands").is_some_and(Value::is_array) {
        return Err("its command list changed shape".into());
    }
    if unreadable > 0 {
        return Err(format!("{unreadable} of its messages couldn't be read"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn good() -> Value {
        json!({"claude_code_version": "2.1.332", "models": [{"value": "default"}, {"value": "haiku"}], "commands": []})
    }

    #[test]
    fn checks_what_termcode_reads() {
        assert_eq!(check(&good(), 0), Ok(()));
        assert!(check(&good(), 2).unwrap_err().contains("2 of its messages"));
        let mut v = good();
        v["models"] = json!([{"name": "x"}]);
        assert_eq!(check(&v, 0), Err("its model list changed shape".into()));
        let mut v = good();
        v.as_object_mut().unwrap().remove("commands");
        assert_eq!(check(&v, 0), Err("its command list changed shape".into()));
        assert!(check(&json!({}), 0).is_err());
    }

    #[test]
    fn once_per_version_and_a_new_one_clears_a_failure() {
        let mut s = State::default();
        assert!(s.chat_ok());
        assert_eq!(s.handshake("2.1.332", &good(), 0), Some(Ok(())));
        assert_eq!(s.handshake("2.1.332", &json!({}), 0), None, "checked once per version");
        assert!(s.handshake("2.1.333", &json!({}), 0).unwrap().is_err());
        assert!(!s.chat_ok());
        assert!(!s.seen("2.1.333"), "the same version still fails");
        assert!(s.seen("2.1.334"));
        assert!(s.chat_ok() && s.version.is_empty());
    }

    #[test]
    fn saved_and_loaded() {
        let dir = std::env::temp_dir().join(format!("throbac-guard-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("claude-check.json");
        assert_eq!(State::load(&path), State::default(), "no file: nothing checked");
        let s = State { version: "2.1.333".into(), failed: Some("why".into()) };
        s.save(&path).unwrap();
        assert_eq!(State::load(&path), s);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
