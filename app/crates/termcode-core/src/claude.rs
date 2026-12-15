//! Claude Code machine mode (`claude -p --input-format stream-json --output-format stream-json
//! --verbose --include-partial-messages --permission-prompt-tool stdio`): typed events from its
//! stdout, and the lines throbac writes to its stdin.
//!
//! The reader is lenient by design: Claude Code adds event types and fields often. Unknown event
//! and content-block types are skipped and counted; unknown fields are ignored. Every event keeps
//! its raw JSON. Only a line that isn't JSON, or a known event missing a field we need, is an error.

use std::collections::BTreeMap;
use std::fmt;

use serde_json::{Value, json};

/// One line of Claude's output.
#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub kind: Kind,
    pub raw: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    /// `system` / `init` (boxed: the biggest event, and the UI's messages carry events).
    Init(Box<Init>),
    /// Any other `system` subtype (status, commands_changed, ...).
    System {
        subtype: String,
    },
    /// A streamed piece of the message being written.
    Delta {
        index: u64,
        delta: Delta,
        parent_tool_use_id: Option<String>,
    },
    /// Any other `stream_event` (message_start, content_block_start/stop, message_delta/stop).
    Stream {
        event: String,
    },
    Assistant(Message),
    User(Message),
    Result(Outcome),
    ControlRequest {
        request_id: String,
        request: Request,
    },
    ControlResponse(ControlResponse),
    /// Claude withdrew a request it sent (e.g. after an interrupt).
    ControlCancel {
        request_id: String,
    },
    RateLimit {
        status: Option<String>,
        resets_at: Option<u64>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Init {
    pub session_id: String,
    pub model: String,
    pub permission_mode: Option<String>,
    pub version: Option<String>,
    pub commands: Vec<String>,
    /// `terminal_slash_commands`: commands machine mode lists but that need Claude's screen
    /// (2.1.327: doctor, color, focus, reload-plugins). None when the field is missing.
    pub terminal_commands: Option<Vec<String>>,
    /// The MCP servers the session started with (`mcp_servers`), with their tool counts.
    pub mcp: Vec<Mcp>,
}

/// An MCP server as the session started with it.
#[derive(Debug, Clone, PartialEq)]
pub struct Mcp {
    pub name: String,
    /// Claude Code's word for it: "connected", "failed", "needs-auth", "pending", …
    pub status: String,
    /// How many of its tools Claude was given (`mcp__<name>__…` in `tools`).
    pub tools: usize,
}

/// `init`'s MCP servers, each with its tools counted. Tool names carry the server's name with
/// anything but letters, digits, `_` and `-` as `_`.
fn mcp_servers(raw: &Value) -> Vec<Mcp> {
    let tools: Vec<&str> = raw["tools"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    let servers = raw["mcp_servers"].as_array().map(Vec::as_slice).unwrap_or_default();
    servers
        .iter()
        .filter_map(|m| {
            let name = m["name"].as_str()?.to_owned();
            let norm: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect();
            let prefix = format!("mcp__{norm}__");
            let tools = tools.iter().filter(|t| t.starts_with(&prefix)).count();
            Some(Mcp { name, status: m["status"].as_str().unwrap_or("unknown").to_owned(), tools })
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq)]
pub enum Delta {
    Text(String),
    Thinking(String),
    /// A fragment of a tool call's input JSON.
    ToolInput(String),
    /// signature_delta and anything newer.
    Other(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    pub id: Option<String>,
    pub uuid: Option<String>,
    /// Set inside a subagent's conversation.
    pub parent_tool_use_id: Option<String>,
    pub content: Vec<Block>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    Text(String),
    Thinking(String),
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
    /// `content` is a string or an array of blocks, as Claude sent it.
    ToolResult {
        tool_use_id: String,
        content: Value,
        is_error: bool,
    },
    Image {
        media_type: String,
        data: String,
    },
    /// A block type this reader doesn't know (counted in `Reader::skipped`).
    Other(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    pub subtype: String,
    pub is_error: bool,
    pub result: Option<String>,
    pub cost_usd: Option<f64>,
    pub usage: Option<Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Request {
    /// A permission question. AskUserQuestion and ExitPlanMode arrive this way too (by `tool_name`).
    CanUseTool { tool_name: String, input: Value, tool_use_id: Option<String> },
    /// interrupt, initialize, set_model, ... (also what our own writer sends).
    Other(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct ControlResponse {
    pub request_id: String,
    pub ok: bool,
    pub response: Option<Value>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ParseError {
    BadJson(String),
    Missing { event: &'static str, field: &'static str },
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            ParseError::BadJson(e) => write!(f, "not a JSON line: {e}"),
            ParseError::Missing { event, field } => write!(f, "{event} event without {field}"),
        }
    }
}

impl std::error::Error for ParseError {}

/// Parses lines; counts what it skipped so changes in Claude Code show up instead of failing.
#[derive(Debug, Default)]
pub struct Reader {
    /// Skipped event / content-block types ("block:<type>") → count.
    pub skipped: BTreeMap<String, usize>,
}

fn str_at(v: &Value, ptr: &str) -> Option<String> {
    v.pointer(ptr).and_then(Value::as_str).map(str::to_owned)
}

impl Reader {
    /// `Ok(None)` for blank lines and unknown event types.
    pub fn parse(&mut self, line: &str) -> Result<Option<Event>, ParseError> {
        if line.trim().is_empty() {
            return Ok(None);
        }
        let raw: Value = serde_json::from_str(line).map_err(|e| ParseError::BadJson(e.to_string()))?;
        let ty = str_at(&raw, "/type").unwrap_or_default();
        let need = |event: &'static str, ptr: &str, field: &'static str| str_at(&raw, ptr).ok_or(ParseError::Missing { event, field });
        let kind = match ty.as_str() {
            "system" => {
                let subtype = need("system", "/subtype", "subtype")?;
                if subtype == "init" {
                    Kind::Init(Box::new(Init {
                        session_id: need("init", "/session_id", "session_id")?,
                        model: need("init", "/model", "model")?,
                        permission_mode: str_at(&raw, "/permissionMode"),
                        version: str_at(&raw, "/claude_code_version"),
                        commands: raw["slash_commands"]
                            .as_array()
                            .map(|a| a.iter().filter_map(|c| c.as_str().map(str::to_owned)).collect())
                            .unwrap_or_default(),
                        terminal_commands: raw["terminal_slash_commands"]
                            .as_array()
                            .map(|a| a.iter().filter_map(|c| c.as_str().map(str::to_owned)).collect()),
                        mcp: mcp_servers(&raw),
                    }))
                } else {
                    Kind::System { subtype }
                }
            }
            "stream_event" => {
                let event = need("stream_event", "/event/type", "event.type")?;
                if event == "content_block_delta" {
                    let delta_type = need("content_block_delta", "/event/delta/type", "delta.type")?;
                    let text = |field: &'static str| need("content_block_delta", &format!("/event/delta/{field}"), field);
                    let delta = match delta_type.as_str() {
                        "text_delta" => Delta::Text(text("text")?),
                        "thinking_delta" => Delta::Thinking(text("thinking")?),
                        "input_json_delta" => Delta::ToolInput(text("partial_json")?),
                        _ => Delta::Other(delta_type),
                    };
                    let index = raw.pointer("/event/index").and_then(Value::as_u64).unwrap_or(0);
                    Kind::Delta { index, delta, parent_tool_use_id: str_at(&raw, "/parent_tool_use_id") }
                } else {
                    Kind::Stream { event }
                }
            }
            "assistant" | "user" => {
                let msg = self.message(&raw, if ty == "user" { "user" } else { "assistant" })?;
                if ty == "user" { Kind::User(msg) } else { Kind::Assistant(msg) }
            }
            "result" => Kind::Result(Outcome {
                subtype: need("result", "/subtype", "subtype")?,
                is_error: raw["is_error"].as_bool().unwrap_or(false),
                result: str_at(&raw, "/result"),
                cost_usd: raw["total_cost_usd"].as_f64(),
                usage: raw.get("usage").cloned(),
            }),
            "control_request" => {
                let request_id = need("control_request", "/request_id", "request_id")?;
                let subtype = need("control_request", "/request/subtype", "request.subtype")?;
                let request = if subtype == "can_use_tool" {
                    Request::CanUseTool {
                        tool_name: need("can_use_tool", "/request/tool_name", "tool_name")?,
                        input: raw
                            .pointer("/request/input")
                            .cloned()
                            .ok_or(ParseError::Missing { event: "can_use_tool", field: "input" })?,
                        tool_use_id: str_at(&raw, "/request/tool_use_id"),
                    }
                } else {
                    Request::Other(subtype)
                };
                Kind::ControlRequest { request_id, request }
            }
            "control_response" => Kind::ControlResponse(ControlResponse {
                request_id: need("control_response", "/response/request_id", "response.request_id")?,
                ok: need("control_response", "/response/subtype", "response.subtype")? == "success",
                response: raw.pointer("/response/response").cloned(),
                error: str_at(&raw, "/response/error"),
            }),
            "control_cancel_request" => Kind::ControlCancel { request_id: need("control_cancel_request", "/request_id", "request_id")? },
            "rate_limit_event" => Kind::RateLimit {
                status: str_at(&raw, "/rate_limit_info/status"),
                resets_at: raw.pointer("/rate_limit_info/resetsAt").and_then(Value::as_u64),
            },
            _ => {
                *self.skipped.entry(ty).or_default() += 1;
                return Ok(None);
            }
        };
        Ok(Some(Event { kind, raw }))
    }

    fn message(&mut self, raw: &Value, event: &'static str) -> Result<Message, ParseError> {
        let content = raw.pointer("/message/content").ok_or(ParseError::Missing { event, field: "message.content" })?;
        let blocks = match content {
            // A user turn may be a bare string.
            Value::String(s) => vec![Block::Text(s.clone())],
            Value::Array(items) => items.iter().map(|b| self.block(b)).collect::<Result<_, _>>()?,
            _ => return Err(ParseError::Missing { event, field: "message.content" }),
        };
        Ok(Message {
            id: str_at(raw, "/message/id"),
            uuid: str_at(raw, "/uuid"),
            parent_tool_use_id: str_at(raw, "/parent_tool_use_id"),
            content: blocks,
        })
    }

    fn block(&mut self, b: &Value) -> Result<Block, ParseError> {
        let ty = str_at(b, "/type").ok_or(ParseError::Missing { event: "content block", field: "type" })?;
        let need = |field: &'static str| str_at(b, &format!("/{field}")).ok_or(ParseError::Missing { event: "content block", field });
        Ok(match ty.as_str() {
            "text" => Block::Text(need("text")?),
            "thinking" => Block::Thinking(need("thinking")?),
            "tool_use" => Block::ToolUse { id: need("id")?, name: need("name")?, input: b["input"].clone() },
            "tool_result" => Block::ToolResult {
                tool_use_id: need("tool_use_id")?,
                content: b["content"].clone(),
                is_error: b["is_error"].as_bool().unwrap_or(false),
            },
            "image" => Block::Image {
                media_type: str_at(b, "/source/media_type").unwrap_or_default(),
                data: str_at(b, "/source/data").unwrap_or_default(),
            },
            _ => {
                *self.skipped.entry(format!("block:{ty}")).or_default() += 1;
                Block::Other(ty)
            }
        })
    }
}

// ---- Writer: one JSON line each (no trailing newline) for Claude's stdin. ----

/// Random v4 UUID for user messages and new session ids.
pub fn new_uuid() -> String {
    let mut b = random_16();
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..])
}

/// 16 random bytes from /dev/urandom.
#[cfg(unix)]
fn random_16() -> [u8; 16] {
    use std::io::Read;
    let mut b = [0u8; 16];
    if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
        let _ = f.read_exact(&mut b);
    }
    b
}

/// 16 random-enough bytes without /dev/urandom or a new crate: each half is a hash keyed by a
/// fresh `RandomState` (seeded from the OS's random source) over the time, a counter and the
/// process id. Unique ids are what's needed, not secrets.
#[cfg(not(unix))]
fn random_16() -> [u8; 16] {
    use std::hash::{BuildHasher, Hasher};
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let mut b = [0u8; 16];
    for (i, half) in b.chunks_mut(8).enumerate() {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u128(t);
        h.write_u64(N.fetch_add(1, Ordering::Relaxed));
        h.write_usize(i);
        h.write_u32(std::process::id());
        half.copy_from_slice(&h.finish().to_le_bytes());
    }
    b
}

/// A user turn: text plus an optional image as (media type, base64 data).
pub fn user_message(text: &str, image: Option<(&str, &str)>) -> String {
    let mut content = vec![json!({"type": "text", "text": text})];
    if let Some((media_type, data)) = image {
        content.push(json!({"type": "image", "source": {"type": "base64", "media_type": media_type, "data": data}}));
    }
    user_content(content)
}

/// A user turn with images as (media type, base64 data): each one after an "[Image #N]" label
/// block (`is_image_label`), then the text, if any.
pub fn user_message_images(text: &str, images: &[(&str, &str)]) -> String {
    let mut content = Vec::new();
    for (n, (media_type, data)) in images.iter().enumerate() {
        content.push(json!({"type": "text", "text": format!("[Image #{}]", n + 1)}));
        content.push(json!({"type": "image", "source": {"type": "base64", "media_type": media_type, "data": data}}));
    }
    if !text.is_empty() {
        content.push(json!({"type": "text", "text": text}));
    }
    user_content(content)
}

/// A text block that only labels the image after it ("[Image #2]").
pub fn is_image_label(text: &str) -> bool {
    text.strip_prefix("[Image #").and_then(|r| r.strip_suffix(']')).is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

fn user_content(content: Vec<Value>) -> String {
    json!({
        "type": "user",
        "uuid": new_uuid(),
        "session_id": "",
        "parent_tool_use_id": null,
        "message": {"role": "user", "content": content},
    })
    .to_string()
}

fn control(request_id: &str, request: Value) -> String {
    json!({"type": "control_request", "request_id": request_id, "request": request}).to_string()
}

pub fn initialize(request_id: &str) -> String {
    control(request_id, json!({"subtype": "initialize", "hooks": null}))
}

pub fn interrupt(request_id: &str) -> String {
    control(request_id, json!({"subtype": "interrupt"}))
}

/// An interrupt that is a Send now, not a Stop: every user message waiting at Claude Code
/// reaches Claude now; nothing queued is cancelled.
pub fn send_now(request_id: &str) -> String {
    control(request_id, json!({"subtype": "interrupt", "send_now": true}))
}

/// Stops one of Claude's tasks (a background command, a subagent) by its `task_id`.
pub fn stop_task(request_id: &str, task_id: &str) -> String {
    control(request_id, json!({"subtype": "stop_task", "task_id": task_id}))
}

/// `None` goes back to the default model.
pub fn set_model(request_id: &str, model: Option<&str>) -> String {
    control(request_id, json!({"subtype": "set_model", "model": model}))
}

/// Effort (low … max) for the rest of the session. Claude answers success even for a key it
/// doesn't know, so confirm with `get_settings`.
pub fn set_effort(request_id: &str, effort: &str) -> String {
    control(request_id, json!({"subtype": "apply_flag_settings", "settings": {"effortLevel": effort}}))
}

/// The context window breakdown (`termcode_chat::usage` reads the answer).
pub fn get_context_usage(request_id: &str) -> String {
    control(request_id, json!({"subtype": "get_context_usage"}))
}

/// The session's cost and lines changed, plus the plan's rate limits (`termcode_chat::usage`).
pub fn get_usage(request_id: &str) -> String {
    control(request_id, json!({"subtype": "get_usage"}))
}

/// Answers `{ effective, sources, applied: { model, effort, … } }`.
pub fn get_settings(request_id: &str) -> String {
    control(request_id, json!({"subtype": "get_settings"}))
}

/// default | acceptEdits | plan | bypassPermissions | ...
pub fn set_permission_mode(request_id: &str, mode: &str) -> String {
    control(request_id, json!({"subtype": "set_permission_mode", "mode": mode}))
}

/// Puts the files Claude edited back to their state before user message `user_message_id` (the
/// `uuid` throbac set on it). `dry_run`: only say what would change. Needs the process started
/// with `CLAUDE_CODE_ENABLE_SDK_FILE_CHECKPOINTING=true`; `rewound` reads the answer.
pub fn rewind_files(request_id: &str, user_message_id: &str, dry_run: bool) -> String {
    let mut request = json!({"subtype": "rewind_files", "user_message_id": user_message_id});
    if dry_run {
        request["dry_run"] = json!(true);
    }
    control(request_id, request)
}

/// What a `rewind_files` answer says. A dry run lists the files and line counts; a real one says
/// whether it could, and how many linked files it left alone.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Rewound {
    pub can_rewind: bool,
    /// Why not ("No file checkpoint found for this message.").
    pub error: Option<String>,
    /// Absolute paths.
    pub files: Vec<String>,
    pub insertions: u64,
    pub deletions: u64,
    /// Symlinked or hard-linked files Claude Code skips (they keep their contents).
    pub skipped: usize,
}

/// Reads a `rewind_files` answer (checked on Claude Code 2.1.327): success with `{canRewind,
/// filesChanged, insertions, deletions}` (dry run) or `{canRewind, skippedLinks}`, either with
/// `canRewind: false` and an `error`; or an error response (a real rewind with no checkpoint).
/// A missing `canRewind` counts as false: nothing is restored on a guess.
pub fn rewound(r: &ControlResponse) -> Result<Rewound, String> {
    if !r.ok {
        return Err(r.error.clone().unwrap_or_else(|| "Claude refused it.".to_owned()));
    }
    let v = r.response.clone().unwrap_or(Value::Null);
    let num = |k: &str| v.get(k).and_then(Value::as_u64).unwrap_or(0);
    let skipped = match v.get("skippedLinks") {
        Some(Value::Array(a)) => a.len(),
        Some(n) => n.as_u64().unwrap_or(0) as usize,
        None => 0,
    };
    Ok(Rewound {
        can_rewind: v.get("canRewind").and_then(Value::as_bool).unwrap_or(false),
        error: v.get("error").and_then(Value::as_str).filter(|e| !e.is_empty()).map(str::to_owned),
        files: v
            .get("filesChanged")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|f| f.as_str().map(str::to_owned)).collect())
            .unwrap_or_default(),
        insertions: num("insertions"),
        deletions: num("deletions"),
        skipped,
    })
}

fn reply(request_id: &str, response: Value) -> String {
    json!({"type": "control_response", "response": {"subtype": "success", "request_id": request_id, "response": response}}).to_string()
}

/// Allows a `can_use_tool` request. `input` is the tool input to run with (the original, or
/// edited: e.g. AskUserQuestion's answers).
pub fn allow(request_id: &str, input: &Value) -> String {
    reply(request_id, json!({"behavior": "allow", "updatedInput": input}))
}

/// Allows and adds `permissions` (the request's `permission_suggestions`, e.g. an addRules entry)
/// so Claude stops asking for the same thing.
pub fn allow_always(request_id: &str, input: &Value, permissions: &Value) -> String {
    reply(request_id, json!({"behavior": "allow", "updatedInput": input, "updatedPermissions": permissions}))
}

pub fn deny(request_id: &str, message: &str) -> String {
    reply(request_id, json!({"behavior": "deny", "message": message}))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SESSION: &str = include_str!("../tests/fixtures/haiku_deny_read.jsonl");
    const SENT: &str = include_str!("../tests/fixtures/haiku_deny_read_sent.jsonl");

    fn parse_all(text: &str) -> (Vec<Event>, Reader) {
        let mut r = Reader::default();
        let events = text.lines().filter_map(|l| r.parse(l).unwrap_or_else(|e| panic!("{e}: {l}"))).collect();
        (events, r)
    }

    #[test]
    fn init_mcp_servers_and_their_tools() {
        let mut r = Reader::default();
        let line = r#"{"type":"system","subtype":"init","session_id":"s","model":"m","tools":["Bash","mcp__github__get_issue","mcp__github__list_prs","mcp__my_files__read","mcp__githubx__x"],"mcp_servers":[{"name":"github","status":"connected"},{"name":"my files","status":"connected"},{"name":"figma","status":"needs-auth"},{"status":"odd"}]}"#;
        let Some(Kind::Init(i)) = r.parse(line).unwrap().map(|e| e.kind) else { panic!("no init") };
        let got: Vec<(&str, &str, usize)> = i.mcp.iter().map(|m| (m.name.as_str(), m.status.as_str(), m.tools)).collect();
        assert_eq!(got, [("github", "connected", 2), ("my files", "connected", 1), ("figma", "needs-auth", 0)]);
    }

    #[test]
    fn init_terminal_commands() {
        let mut r = Reader::default();
        let init = |r: &mut Reader, extra: &str| match r
            .parse(&format!(r#"{{"type":"system","subtype":"init","session_id":"s","model":"m"{extra}}}"#))
            .unwrap()
            .map(|e| e.kind)
        {
            Some(Kind::Init(i)) => i.terminal_commands,
            other => panic!("{other:?}"),
        };
        assert_eq!(init(&mut r, r#","terminal_slash_commands":["doctor","color"]"#), Some(vec!["doctor".to_owned(), "color".to_owned()]));
        assert_eq!(init(&mut r, ""), None);
    }

    #[test]
    fn parses_recorded_session() {
        let (events, reader) = parse_all(SESSION);
        assert_eq!(events.len(), SESSION.lines().count(), "every line is a known event");
        assert!(reader.skipped.is_empty(), "skipped: {:?}", reader.skipped);
        let kinds = |f: fn(&Kind) -> bool| events.iter().filter(|e| f(&e.kind)).count();

        let Some(Kind::Init(init)) = events.iter().map(|e| &e.kind).find(|k| matches!(k, Kind::Init(_))) else { panic!("no init") };
        assert!(init.mcp.is_empty(), "the recorded session had no MCP servers");
        assert_eq!(init.model, "claude-haiku-5-5");
        assert_eq!(init.permission_mode.as_deref(), Some("default"));
        assert!(init.version.is_some() && !init.commands.is_empty());

        let Some((id, Request::CanUseTool { tool_name, input, .. })) = events.iter().find_map(|e| match &e.kind {
            Kind::ControlRequest { request_id, request } => Some((request_id, request)),
            _ => None,
        }) else {
            panic!("no can_use_tool")
        };
        assert_eq!(tool_name, "Read");
        assert_eq!(input["file_path"], "/home/user/data/note.txt");

        // The tool input streams in fragments that join into the same JSON.
        let joined: String = events
            .iter()
            .filter_map(|e| match &e.kind {
                Kind::Delta { delta: Delta::ToolInput(s), .. } => Some(s.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(serde_json::from_str::<Value>(&joined).unwrap(), *input);

        // Our deny reached Claude as a failed tool result.
        assert!(events.iter().any(|e| matches!(&e.kind, Kind::User(m)
            if matches!(&m.content[..], [Block::ToolResult { is_error: true, .. }]))));
        assert!(kinds(|k| matches!(k, Kind::Delta { delta: Delta::Text(_), .. })) > 0);
        assert!(kinds(|k| matches!(k, Kind::Assistant(_))) > 0);
        assert_eq!(kinds(|k| matches!(k, Kind::RateLimit { .. })), 1);
        assert!(kinds(|k| matches!(k, Kind::ControlResponse(r) if r.ok && r.request_id == "req_init_1")) == 1);
        let Some(Kind::Result(out)) = events.last().map(|e| &e.kind) else { panic!("last is not result") };
        assert!(!out.is_error && out.cost_usd.is_some() && out.usage.is_some());
        assert!(!id.is_empty());
    }

    #[test]
    fn unknown_type_skipped_unknown_field_ignored() {
        let mut r = Reader::default();
        assert_eq!(r.parse(r#"{"type":"brand_new_event","x":1}"#), Ok(None));
        assert_eq!(r.skipped["brand_new_event"], 1);
        let e = r
            .parse(r#"{"type":"assistant","future_field":{"a":1},"message":{"content":[{"type":"text","text":"hi","new":2},{"type":"hologram"}]}}"#)
            .unwrap()
            .unwrap();
        assert_eq!(e.raw["future_field"]["a"], 1, "raw JSON kept");
        let Kind::Assistant(m) = e.kind else { panic!() };
        assert_eq!(m.content, vec![Block::Text("hi".into()), Block::Other("hologram".into())]);
        assert_eq!(r.skipped["block:hologram"], 1);
        assert_eq!(r.parse("   "), Ok(None));
    }

    #[test]
    fn broken_lines_are_errors() {
        let mut r = Reader::default();
        let line = SESSION.lines().next().unwrap();
        assert!(matches!(r.parse(&line[..line.len() / 2]), Err(ParseError::BadJson(_))), "truncated line");
        assert_eq!(
            r.parse(r#"{"type":"system","subtype":"init","model":"m"}"#),
            Err(ParseError::Missing { event: "init", field: "session_id" })
        );
        assert!(matches!(
            r.parse(r#"{"type":"control_request","request_id":"1","request":{"subtype":"can_use_tool","input":{}}}"#),
            Err(ParseError::Missing { field: "tool_name", .. })
        ));
    }

    #[test]
    fn writer_round_trips() {
        let mut r = Reader::default();
        let Kind::User(m) = r.parse(&user_message("look", Some(("image/png", "aGk=")))).unwrap().unwrap().kind else { panic!() };
        assert_eq!(m.content, vec![Block::Text("look".into()), Block::Image { media_type: "image/png".into(), data: "aGk=".into() }]);
        let Kind::User(m) = r.parse(&user_message_images("", &[("image/png", "aGk=")])).unwrap().unwrap().kind else { panic!() };
        assert_eq!(m.content, vec![Block::Text("[Image #1]".into()), Block::Image { media_type: "image/png".into(), data: "aGk=".into() }]);
        assert!(is_image_label("[Image #12]") && !is_image_label("[Image #]") && !is_image_label("[Image #1] see"));
        let uuid = m.uuid.unwrap();
        assert_eq!((uuid.len(), &uuid[14..15]), (36, "4"));
        assert_ne!(new_uuid(), new_uuid());

        for (line, subtype) in [
            (interrupt("r1"), "interrupt"),
            (set_model("r2", Some("haiku")), "set_model"),
            (set_permission_mode("r3", "plan"), "set_permission_mode"),
        ] {
            let e = r.parse(&line).unwrap().unwrap();
            assert_eq!(
                e.kind,
                Kind::ControlRequest { request_id: e.raw["request_id"].as_str().unwrap().into(), request: Request::Other(subtype.into()) }
            );
        }
        let Kind::ControlResponse(resp) = r.parse(&allow("r4", &json!({"a": 1}))).unwrap().unwrap().kind else { panic!() };
        assert_eq!((resp.request_id.as_str(), resp.ok), ("r4", true));
        assert_eq!(resp.response.unwrap()["updatedInput"]["a"], 1);

        // The recorder's initialize and deny lines (accepted by real Claude) match the writer exactly.
        let sent: Vec<Value> = SENT.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        let parse = |s: String| serde_json::from_str::<Value>(&s).unwrap();
        assert_eq!(parse(initialize("req_init_1")), sent[0]);
        let deny_id = sent[2]["response"]["request_id"].as_str().unwrap();
        assert_eq!(parse(deny(deny_id, "Denied by the throbac fixture recorder.")), sent[2]);
        assert!(r.skipped.is_empty());
    }

    /// rewind_files: the request as real Claude took it, and each answer shape it gave
    /// (2.1.327, Haiku in a scratch folder).
    #[test]
    fn rewind_files_requests_and_answers() {
        assert_eq!(
            serde_json::from_str::<Value>(&rewind_files("r1", "u-1", true)).unwrap(),
            json!({"type": "control_request", "request_id": "r1", "request": {"subtype": "rewind_files", "user_message_id": "u-1", "dry_run": true}})
        );
        assert!(!rewind_files("r2", "u-1", false).contains("dry_run"), "a real rewind has no dry_run");
        let mut r = Reader::default();
        let answer = |line: &str, r: &mut Reader| match r.parse(line).unwrap().unwrap().kind {
            Kind::ControlResponse(c) => rewound(&c),
            k => panic!("{k:?}"),
        };
        let dry = r#"{"type":"control_response","response":{"subtype":"success","request_id":"r1","response":{"canRewind":true,"filesChanged":["/w/a.txt","/w/src/b.rs"],"insertions":3,"deletions":1}}}"#;
        assert_eq!(
            answer(dry, &mut r),
            Ok(Rewound {
                can_rewind: true,
                files: vec!["/w/a.txt".into(), "/w/src/b.rs".into()],
                insertions: 3,
                deletions: 1,
                ..Rewound::default()
            })
        );
        let done = r#"{"type":"control_response","response":{"subtype":"success","request_id":"r2","response":{"canRewind":true,"skippedLinks":2}}}"#;
        assert_eq!(answer(done, &mut r), Ok(Rewound { can_rewind: true, skipped: 2, ..Rewound::default() }));
        let none = r#"{"type":"control_response","response":{"subtype":"success","request_id":"r3","response":{"canRewind":false,"error":"No file checkpoint found for this message."}}}"#;
        assert_eq!(
            answer(none, &mut r),
            Ok(Rewound { error: Some("No file checkpoint found for this message.".into()), ..Rewound::default() })
        );
        let refused = r#"{"type":"control_response","response":{"subtype":"error","request_id":"r4","error":"No file checkpoint found for this message."}}"#;
        assert_eq!(answer(refused, &mut r), Err("No file checkpoint found for this message.".into()));
        let odd = r#"{"type":"control_response","response":{"subtype":"success","request_id":"r5","response":{"skippedLinks":["/w/l"]}}}"#;
        assert_eq!(answer(odd, &mut r), Ok(Rewound { skipped: 1, ..Rewound::default() }), "no canRewind: not restored");
    }
}
