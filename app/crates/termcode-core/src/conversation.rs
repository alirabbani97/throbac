//! The conversation the chat view draws, folded from Claude machine-mode events. Pure state:
//! `apply` each event (Claude's output, and the lines throbac itself sent, parsed back with the
//! same `Reader`); no I/O.

use serde_json::Value;

use crate::claude::{Block, Delta, Event, Kind, Request};

#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    /// A prompt we sent. `uuid` dedupes it if Claude echoes it back.
    User {
        text: String,
        images: usize,
        uuid: Option<String>,
    },
    /// Grows from deltas; `done` once the full message replaced it.
    Assistant {
        text: String,
        done: bool,
    },
    /// Drawn collapsed.
    Thinking {
        text: String,
        done: bool,
    },
    Tool(Tool),
    /// A question Claude is waiting on (permission, AskUserQuestion, ExitPlanMode).
    /// `tool_use_id` pairs it with its Tool item; `reply` is what we answered (the updatedInput on
    /// allow, the message on deny), set when our reply line is applied.
    Request {
        request_id: String,
        tool_name: String,
        input: Value,
        tool_use_id: Option<String>,
        state: RequestState,
        reply: Option<Value>,
    },
    /// The context was compacted here (/compact or auto): `trigger` is "manual" / "auto" when
    /// Claude says.
    Compacted {
        trigger: Option<String>,
    },
}

/// When an item started and when it was done (Unix milliseconds; 0 = not known): when its first
/// event came, and its result (a tool call), its full text (a reply, a thought) or itself (your
/// message, a compaction). Taken from the event's `timestamp` where it has one (a transcript's
/// lines, and some live ones), else from the clock when throbac read it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Stamp {
    pub at: i64,
    pub end: i64,
}

/// The end of one of Claude's turns: a `result`, or in a transcript a `turn_duration` line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TurnEnd {
    /// The items there were then: the turn's last item is `items - 1`.
    pub items: usize,
    /// When (Unix ms).
    pub at: i64,
    /// How long it took, by Claude Code's own count (`duration_ms`, `durationMs`).
    pub took: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Tool {
    pub id: String,
    pub name: String,
    /// Final input (from the full message); `Value::Null` while it streams.
    pub input: Value,
    /// Input JSON fragments as they stream in.
    pub partial: String,
    pub result: Option<ToolResult>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolResult {
    pub content: Value,
    pub is_error: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RequestState {
    Pending,
    Allowed,
    Denied,
    /// Claude withdrew it, or the turn ended first.
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Status {
    #[default]
    Idle,
    Working,
    /// A request is pending: Claude waits for the user.
    Waiting,
    /// The last turn ended in an error.
    Error,
}

/// The message a prompt follows in Claude's transcript, which rewind's `--resume-session-at`
/// goes back to: none (the session's first), a message's uuid, or not known.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum Parent {
    #[default]
    First,
    Message(String),
    Unknown,
}

/// A task Claude Code runs beside the turn (`system` / `task_started` … `task_notification`):
/// a command sent to the background, a subagent.
#[derive(Debug, Clone, PartialEq)]
pub struct Task {
    pub id: String,
    /// The tool call that started it.
    pub tool_use_id: Option<String>,
    pub description: String,
    /// `local_bash`, `local_agent`, ... (None when Claude didn't say).
    pub kind: Option<String>,
    /// Running in the background, the turn not waiting on it.
    pub background: bool,
    pub state: TaskState,
    /// When throbac heard of it.
    pub started: std::time::Instant,
    /// When it started and ended (Unix ms; `end` 0 while it runs).
    pub at: i64,
    pub end: i64,
    /// Its last progress line, or how it ended.
    pub summary: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TaskState {
    Running,
    Done,
    Failed,
    Stopped,
}

/// A turn the usage limit stopped (read from Claude Code 2.1.332's code): a `rate_limit_event` with status "rejected" and `resetsAt`, then the turn's reply as an
/// assistant message with `error: "rate_limit"` ("You've hit your limit · resets 5pm"). A short
/// 429 that Claude Code retries by itself (`system` / `api_retry`) ends no turn, so isn't one.
#[derive(Debug, Clone, PartialEq)]
pub struct Limit {
    /// When it resets (Unix seconds), if Claude Code said.
    pub resets_at: Option<i64>,
    /// Claude Code's line about it.
    pub text: String,
}

/// The most finished tasks kept (running ones are always kept).
const TASKS_KEPT: usize = 30;

#[derive(Debug, Default)]
pub struct Conversation {
    pub items: Vec<Item>,
    /// When each item started and ended, by item (kept as long as `items`).
    pub stamps: Vec<Stamp>,
    /// Where each of Claude's turns ended, oldest first.
    pub ends: Vec<TurnEnd>,
    /// The time of the event being applied (Unix ms).
    now: i64,
    /// Each of your messages' parent, by its uuid (rewind).
    pub parents: std::collections::HashMap<String, Parent>,
    /// The parent the next prompt gets: the last assistant message or tool result Claude streamed
    /// (not a subagent's; `system` events have uuids that aren't messages). A resume seeds it
    /// from the transcript.
    pub tip: Parent,
    pub status: Status,
    pub session_id: Option<String>,
    pub model: Option<String>,
    pub permission_mode: Option<String>,
    /// From the last result.
    pub usage: Option<Value>,
    pub cost_usd: Option<f64>,
    /// The session's name from /rename (system/session_title_changed).
    pub title: Option<String>,
    /// Init's `terminal_slash_commands` (see `claude::Init`); None until init, which machine
    /// mode sends with the first prompt's answer.
    pub terminal_commands: Option<Vec<String>>,
    /// The MCP servers this session started with (Claude Code's `init`).
    pub mcp: Vec<crate::claude::Mcp>,
    /// Tasks Claude Code told us about, oldest first.
    pub tasks: Vec<Task>,
    /// The usage limit stopped the last turn; None again once a prompt goes in.
    pub limit: Option<Limit>,
    /// A `rate_limit_event` in this turn said "rejected" (the limit is reached), with its reset
    /// (Unix seconds) when it gave one. One saying "allowed", or a new prompt, clears it: an old
    /// one must not turn a later error (an interrupt, an outage) into a limit stop.
    rejected: Option<Option<i64>>,
    /// This turn's reply was Claude Code's "You've hit your limit …" (`error: "rate_limit"`).
    limit_text: Option<String>,
    /// A turn failed because Claude's login is gone or was refused (`error:
    /// "authentication_failed"`, or a reply pointing to /login). The UI takes it and says so.
    pub signed_out: bool,
    /// Your messages sent while Claude works (their uuids), until Claude takes them in at its
    /// next step. The app adds them as it sends, so a resumed transcript never has any.
    pub waiting: Vec<String>,
    /// Output tokens of this turn's finished messages (each `message_delta`'s usage), and the
    /// characters streamed since the last one: `turn_tokens` adds them up.
    turn_out: u64,
    live_chars: u64,
    /// Message being streamed, and its content-block index → item.
    streaming: Option<String>,
    live: Vec<(String, u64, usize)>,
    /// The status before the requests now pending came: what answering the last one goes back
    /// to (a request from a background agent while Claude is idle leaves it idle).
    before_wait: Status,
}

impl Conversation {
    /// The tasks running in the background now, oldest first: sent there (Claude Code doesn't
    /// always say so), or still running while Claude is idle, which is the same thing.
    pub fn background(&self) -> impl Iterator<Item = &Task> {
        let idle = !matches!(self.status, Status::Working | Status::Waiting);
        self.tasks.iter().filter(move |t| t.state == TaskState::Running && (t.background || idle))
    }

    /// Claude's process was ended on purpose mid-turn (a restart): nothing is under way any more.
    /// Pending requests are withdrawn, the reply being streamed stops where it is, and the
    /// conversation is idle, so the next process starts from a quiet state.
    pub fn settle(&mut self) {
        self.cancel(|_| true);
        self.waiting.clear();
        self.streaming = None;
        self.live.clear();
        self.end_tasks();
        if matches!(self.status, Status::Working | Status::Waiting) {
            self.status = Status::Idle;
        }
    }

    /// Claude's process ended: its tasks went with it.
    pub fn end_tasks(&mut self) {
        let now = now_ms();
        for t in self.tasks.iter_mut().filter(|t| t.state == TaskState::Running) {
            t.state = TaskState::Stopped;
            t.end = now;
        }
    }

    /// `task_started` adds a task; `task_updated`, `task_progress` and `task_notification`
    /// change it. Housekeeping tasks (`skip_transcript`) aren't kept.
    fn task(&mut self, subtype: &str, raw: &Value) {
        let Some(id) = raw.get("task_id").and_then(Value::as_str) else { return };
        let text = |v: &Value| v.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
        if subtype == "task_started" {
            if raw.get("skip_transcript").and_then(Value::as_bool) == Some(true) {
                return;
            }
            self.tasks.retain(|t| t.id != id);
            self.tasks.push(Task {
                id: id.to_owned(),
                tool_use_id: text(&raw["tool_use_id"]),
                description: text(&raw["description"]).unwrap_or_default(),
                kind: text(&raw["task_type"]),
                background: raw.get("is_backgrounded").and_then(Value::as_bool).unwrap_or(false),
                state: TaskState::Running,
                started: std::time::Instant::now(),
                at: self.now,
                end: 0,
                summary: None,
            });
            // Keep every running task and the last finished ones.
            let done = self.tasks.iter().filter(|t| t.state != TaskState::Running).count();
            let mut drop = done.saturating_sub(TASKS_KEPT);
            self.tasks.retain(|t| {
                let gone = drop > 0 && t.state != TaskState::Running;
                drop -= usize::from(gone);
                !gone
            });
            return;
        }
        let now = self.now;
        let Some(t) = self.tasks.iter_mut().find(|t| t.id == id) else { return };
        let was = t.state;
        let state = |s: &str| match s {
            "completed" => Some(TaskState::Done),
            "failed" => Some(TaskState::Failed),
            "stopped" | "killed" => Some(TaskState::Stopped),
            "running" | "pending" | "paused" => Some(TaskState::Running),
            _ => None,
        };
        match subtype {
            "task_updated" => {
                let patch = &raw["patch"];
                if let Some(s) = patch["status"].as_str().and_then(state) {
                    t.state = s;
                }
                if let Some(d) = text(&patch["description"]) {
                    t.description = d;
                }
                if let Some(b) = patch["is_backgrounded"].as_bool() {
                    t.background = b;
                }
                if let Some(e) = text(&patch["error"]) {
                    t.summary = Some(e);
                }
            }
            "task_progress" => {
                if let Some(d) = text(&raw["description"]) {
                    t.description = d;
                }
                if let Some(s) = text(&raw["summary"]).or_else(|| text(&raw["last_tool_name"])) {
                    t.summary = Some(s);
                }
            }
            "task_notification" => {
                t.state = raw["status"].as_str().and_then(state).unwrap_or(TaskState::Done);
                if let Some(s) = text(&raw["summary"]) {
                    t.summary = Some(s);
                }
            }
            _ => {}
        }
        if t.state == TaskState::Running {
            t.end = 0;
        } else if was == TaskState::Running || t.end == 0 {
            t.end = now;
        }
    }

    /// Tokens Claude has written in the current (or last) turn, as Claude Code's "↓ 1.2k tokens".
    /// shortcut: the message still streaming counts 4 characters a token; exact once it ends.
    pub fn turn_tokens(&self) -> u64 {
        self.turn_out + self.live_chars / 4
    }

    pub fn apply(&mut self, ev: &Event) {
        let now = ev.raw.get("timestamp").and_then(Value::as_str).and_then(rfc3339_ms).unwrap_or_else(now_ms);
        self.now = now;
        self.event(ev);
        // A /clear started over (and reset `now`); items cut or replaced from outside.
        self.now = now;
        self.align();
    }

    /// Keeps a stamp per item: items added without one get the event's time.
    fn align(&mut self) {
        self.stamps.truncate(self.items.len());
        let now = self.now;
        self.stamps.resize(self.items.len(), Stamp { at: now, end: 0 });
    }

    /// Adds an item, started now; a message or a compaction is done as it comes.
    fn push(&mut self, item: Item) {
        self.align();
        let done = matches!(
            item,
            Item::User { .. } | Item::Compacted { .. } | Item::Assistant { done: true, .. } | Item::Thinking { done: true, .. }
        );
        self.items.push(item);
        self.stamps.push(Stamp { at: self.now, end: if done { self.now } else { 0 } });
    }

    /// Item `k` is done now (the first time only).
    fn done(&mut self, k: usize) {
        self.align();
        if let Some(s) = self.stamps.get_mut(k)
            && s.end == 0
        {
            s.end = self.now;
        }
    }

    /// One of Claude's turns ended now. A second end with nothing new since (a transcript's
    /// `turn_duration` and a `result` for the same turn) fills in what the first lacked.
    fn turn_end(&mut self, took: Option<u64>) {
        let items = self.items.len();
        match self.ends.last_mut() {
            Some(e) if e.items == items => e.took = e.took.or(took),
            _ => self.ends.push(TurnEnd { items, at: self.now, took }),
        }
    }

    fn event(&mut self, ev: &Event) {
        match &ev.kind {
            Kind::Init(init) => {
                // A new session id in the same process is /clear: the conversation starts empty,
                // as Claude Code shows it (and as a restart on that id would).
                if self.session_id.as_ref().is_some_and(|s| *s != init.session_id) {
                    *self = Conversation::default();
                }
                self.session_id = Some(init.session_id.clone());
                self.model = Some(init.model.clone());
                self.permission_mode = init.permission_mode.clone();
                self.terminal_commands = init.terminal_commands.clone();
                self.mcp = init.mcp.clone();
            }
            Kind::Stream { event } => self.stream(event, &ev.raw),
            Kind::Delta { index, delta, .. } => self.delta(*index, delta),
            Kind::Assistant(m) => {
                // A subagent's message (a background one's comes after the turn ended) isn't
                // the main conversation working.
                if m.parent_tool_use_id.is_none() {
                    self.working();
                    self.tip = m.uuid.clone().map_or(Parent::Unknown, Parent::Message);
                    if ev.raw.get("error").and_then(Value::as_str) == Some("authentication_failed") {
                        self.signed_out = true;
                    }
                    if ev.raw.get("error").and_then(Value::as_str) == Some("rate_limit") {
                        let text: String =
                            m.content.iter().filter_map(|b| if let Block::Text(t) = b { Some(t.as_str()) } else { None }).collect();
                        self.limit_text = Some(text);
                    }
                }
                let msg_id = m.id.clone().unwrap_or_default();
                for block in &m.content {
                    self.full_block(&msg_id, block);
                }
            }
            Kind::User(m) => {
                if m.uuid.is_some() && self.items.iter().any(|i| matches!(i, Item::User { uuid, .. } if *uuid == m.uuid)) {
                    return;
                }
                let mut text = String::new();
                let mut images = 0;
                let mut result = false;
                for block in &m.content {
                    match block {
                        Block::ToolResult { tool_use_id, content, is_error } => {
                            result = true;
                            if let Some(k) = self.tool_at(tool_use_id)
                                && let Item::Tool(t) = &mut self.items[k]
                            {
                                t.result = Some(ToolResult { content: content.clone(), is_error: *is_error });
                                self.done(k);
                            }
                        }
                        // The view shows its own "[Image #N]" tags.
                        Block::Text(t) if crate::claude::is_image_label(t) => {}
                        Block::Text(t) => text += t,
                        Block::Image { .. } => images += 1,
                        _ => {}
                    }
                }
                if from_claude(&ev.raw) {
                    // A command that answers only this way ("/compact" with nothing to compact).
                    if let Some(out) = command_output(&text)
                        && matches!(self.items.last(), Some(Item::User { text, .. }) if text.starts_with('/'))
                    {
                        self.push(Item::Assistant { text: out.to_owned(), done: true });
                    }
                } else if !text.is_empty() || images > 0 {
                    // Sent while a turn runs: where it lands in the transcript isn't known, and
                    // resuming at the last message seen would cut that turn in half.
                    if let Some(u) = &m.uuid {
                        let parent =
                            if matches!(self.status, Status::Working | Status::Waiting) { Parent::Unknown } else { self.tip.clone() };
                        self.parents.insert(u.clone(), parent);
                    }
                    self.push(Item::User { text, images, uuid: m.uuid.clone() });
                    // A subagent's prompt isn't a turn of the main conversation.
                    if m.parent_tool_use_id.is_none() {
                        // A message sent while Claude works joins that turn (and its count).
                        if !matches!(self.status, Status::Working | Status::Waiting) {
                            (self.turn_out, self.live_chars) = (0, 0);
                        }
                        self.status = Status::Working;
                    }
                    self.limit = None;
                    self.limit_text = None;
                    self.rejected = None;
                }
                if result && m.parent_tool_use_id.is_none() {
                    self.tip = m.uuid.clone().map_or(Parent::Unknown, Parent::Message);
                }
            }
            // The mode changed on Claude's side (after ExitPlanMode, or our set_permission_mode).
            Kind::System { subtype } if subtype == "status" => {
                if let Some(m) = ev.raw.get("permissionMode").and_then(Value::as_str) {
                    self.permission_mode = Some(m.to_owned());
                }
            }
            Kind::System { subtype } if subtype == "session_title_changed" => {
                self.title = ev.raw.get("title").and_then(Value::as_str).map(str::to_owned).filter(|t| !t.trim().is_empty());
            }
            Kind::System { subtype } if subtype.starts_with("task_") => self.task(subtype, &ev.raw),
            // A transcript's note of how long a turn took (Claude Code writes it for some turns).
            Kind::System { subtype } if subtype == "turn_duration" => self.turn_end(ev.raw.get("durationMs").and_then(Value::as_u64)),
            Kind::System { subtype } if subtype == "compact_boundary" => {
                // Transcript files may spell it camelCase too; accept both.
                let trigger = ["/compact_metadata/trigger", "/compactMetadata/trigger"]
                    .iter()
                    .find_map(|p| ev.raw.pointer(p).and_then(Value::as_str))
                    .map(str::to_owned);
                self.push(Item::Compacted { trigger });
            }
            Kind::ControlRequest { request_id, request: Request::CanUseTool { tool_name, input, tool_use_id } } => {
                self.push(Item::Request {
                    request_id: request_id.clone(),
                    tool_name: tool_name.clone(),
                    input: input.clone(),
                    tool_use_id: tool_use_id.clone(),
                    state: RequestState::Pending,
                    reply: None,
                });
                if self.status != Status::Waiting {
                    self.before_wait = self.status;
                }
                self.status = Status::Waiting;
            }
            // Our allow/deny reply, parsed back: resolves the matching request.
            Kind::ControlResponse(r) => {
                let behavior = r.response.as_ref().and_then(|v| v["behavior"].as_str());
                let allowed = behavior == Some("allow");
                let answer = r.response.as_ref().map(|v| if allowed { v["updatedInput"].clone() } else { v["message"].clone() });
                for item in &mut self.items {
                    if let Item::Request { request_id, state, reply, .. } = item
                        && *request_id == r.request_id
                        && *state == RequestState::Pending
                    {
                        *state = if allowed { RequestState::Allowed } else { RequestState::Denied };
                        *reply = answer.clone();
                    }
                }
                self.answered();
            }
            Kind::ControlCancel { request_id } => {
                self.cancel(|id| id == request_id);
                self.answered();
            }
            Kind::Result(out) => {
                self.turn_end(ev.raw.get("duration_ms").and_then(Value::as_u64));
                self.cancel(|_| true);
                self.status = if out.is_error { Status::Error } else { Status::Idle };
                self.usage = out.usage.clone();
                self.cost_usd = out.cost_usd;
                self.streaming = None;
                self.live.clear();
                // The limit stopped this turn: its reply said so, or Claude Code said the limit is
                // reached and the turn ended in an error.
                let text = self
                    .limit_text
                    .take()
                    .or_else(|| (out.is_error && self.rejected.is_some()).then(|| out.result.clone().unwrap_or_default()));
                self.limit = text.map(|text| Limit { resets_at: self.rejected.flatten(), text });
                if out.is_error && out.result.as_deref().is_some_and(login_error) {
                    self.signed_out = true;
                }
            }
            Kind::RateLimit { status, resets_at } => match status.as_deref() {
                Some("rejected") => self.rejected = Some(resets_at.map(|r| r as i64)),
                Some(_) => self.rejected = None,
                None => {}
            },
            _ => {}
        }
    }

    /// Any request still waiting for the user.
    pub fn pending(&self) -> bool {
        self.items.iter().any(|i| matches!(i, Item::Request { state: RequestState::Pending, .. }))
    }

    fn cancel(&mut self, which: impl Fn(&str) -> bool) {
        for item in &mut self.items {
            if let Item::Request { request_id, state: state @ RequestState::Pending, .. } = item
                && which(request_id)
            {
                *state = RequestState::Cancelled;
            }
        }
    }

    /// The last pending request was answered or withdrawn: back to what Claude was doing before
    /// (working on its turn, or idle when a background agent asked).
    fn answered(&mut self) {
        if self.status == Status::Waiting && !self.pending() {
            self.status = if self.before_wait == Status::Working { Status::Working } else { Status::Idle };
        }
    }

    fn working(&mut self) {
        if self.status != Status::Waiting {
            self.status = Status::Working;
        }
    }

    /// The latest tool call with this id.
    fn tool_at(&self, id: &str) -> Option<usize> {
        self.items.iter().rposition(|i| matches!(i, Item::Tool(t) if t.id == id))
    }

    fn stream(&mut self, event: &str, raw: &Value) {
        match event {
            "message_start" => {
                // A subagent's stream doesn't make the main conversation work.
                if raw.get("parent_tool_use_id").is_none_or(Value::is_null) {
                    self.working();
                    // Claude's next step starts with what was waiting.
                    self.waiting.clear();
                }
                self.streaming = raw.pointer("/event/message/id").and_then(Value::as_str).map(str::to_owned);
                // A message cut off before its `message_delta` keeps its estimate.
                self.turn_out += std::mem::take(&mut self.live_chars) / 4;
            }
            "message_delta" => {
                if let Some(n) = raw.pointer("/event/usage/output_tokens").and_then(Value::as_u64) {
                    self.turn_out += n;
                    self.live_chars = 0;
                }
            }
            "content_block_start" => {
                let (Some(msg), Some(index), Some(block)) =
                    (self.streaming.clone(), raw.pointer("/event/index").and_then(Value::as_u64), raw.pointer("/event/content_block"))
                else {
                    return;
                };
                let s = |k: &str| block[k].as_str().unwrap_or_default().to_owned();
                let item = match block["type"].as_str() {
                    Some("text") => Item::Assistant { text: s("text"), done: false },
                    Some("thinking") => Item::Thinking { text: s("thinking"), done: false },
                    Some("tool_use") => {
                        Item::Tool(Tool { id: s("id"), name: s("name"), input: Value::Null, partial: String::new(), result: None })
                    }
                    _ => return,
                };
                self.push(item);
                self.live.push((msg, index, self.items.len() - 1));
            }
            _ => {}
        }
    }

    fn delta(&mut self, index: u64, delta: &Delta) {
        if let Delta::Text(t) | Delta::Thinking(t) | Delta::ToolInput(t) = delta {
            self.live_chars += t.chars().count() as u64;
        }
        let Some(msg) = &self.streaming else { return };
        let Some(&(_, _, at)) = self.live.iter().find(|(m, i, _)| m == msg && *i == index) else { return };
        match (&mut self.items[at], delta) {
            (Item::Assistant { text, .. }, Delta::Text(t)) | (Item::Thinking { text, .. }, Delta::Thinking(t)) => text.push_str(t),
            (Item::Tool(tool), Delta::ToolInput(t)) => tool.partial.push_str(t),
            _ => {}
        }
    }

    /// A block of a full assistant message: replaces the live item it streamed into, if any.
    fn full_block(&mut self, msg_id: &str, block: &Block) {
        let live: Vec<usize> = self.live.iter().filter(|(m, _, _)| m == msg_id).map(|l| l.2).collect();
        let slot = live.into_iter().find(|&at| match (&self.items[at], block) {
            (Item::Assistant { done: false, .. }, Block::Text(_)) | (Item::Thinking { done: false, .. }, Block::Thinking(_)) => true,
            (Item::Tool(t), Block::ToolUse { id, .. }) => t.id == *id,
            _ => false,
        });
        let full = match block {
            Block::Text(t) => Item::Assistant { text: t.clone(), done: true },
            // Thinking may come back redacted (empty): keep what streamed.
            Block::Thinking(t) => Item::Thinking { text: t.clone(), done: true },
            Block::ToolUse { id, name, input } => {
                Item::Tool(Tool { id: id.clone(), name: name.clone(), input: input.clone(), partial: String::new(), result: None })
            }
            _ => return,
        };
        let Some(at) = slot else {
            self.push(full);
            return;
        };
        if !matches!(full, Item::Tool(_)) {
            self.done(at);
        }
        match (&mut self.items[at], full) {
            (Item::Tool(t), Item::Tool(f)) => t.input = f.input,
            (Item::Thinking { text, done }, Item::Thinking { text: f, .. }) => {
                if !f.is_empty() {
                    *text = f;
                }
                *done = true;
            }
            (slot, full) => *slot = full,
        }
    }
}

/// A live "user" line Claude Code wrote itself: a command's output, the summary after a
/// compaction, "[Request interrupted by user]", a subagent's prompt. Its text isn't yours: your
/// own lines are applied as throbac sends them, with an empty `session_id`. A transcript's lines
/// (`sessionId`) are sorted by termcode-chat's `history`.
fn from_claude(raw: &Value) -> bool {
    raw["session_id"].as_str().is_some_and(|s| !s.is_empty()) && raw["sessionId"].is_null()
}

/// The text in "<local-command-stdout>…</local-command-stdout>" (or stderr), if there is any.
fn command_output(text: &str) -> Option<&str> {
    ["stdout", "stderr"].iter().find_map(|k| {
        let out = text.trim().strip_prefix(&format!("<local-command-{k}>"))?.strip_suffix(&format!("</local-command-{k}>"))?.trim();
        (!out.is_empty()).then_some(out)
    })
}

/// The clock, in Unix milliseconds.
pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

/// "2026-12-03T13:58:33.778Z" (or with an offset, "+05:00") → Unix milliseconds.
pub fn rfc3339_ms(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    let n = |r: std::ops::Range<usize>| -> Option<i64> { s.get(r)?.parse::<i64>().ok() };
    if b.len() < 19 || b[4] != b'-' || b[7] != b'-' || !matches!(b[10], b'T' | b't' | b' ') || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let (y, mo, d, h, mi, se) = (n(0..4)?, n(5..7)?, n(8..10)?, n(11..13)?, n(14..16)?, n(17..19)?);
    let mut i = 19;
    let mut ms = 0;
    if b.get(i) == Some(&b'.') {
        i += 1;
        let start = i;
        while b.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        let frac = &s[start..i];
        let digits: String = frac.chars().chain("000".chars()).take(3).collect();
        ms = digits.parse::<i64>().ok()?;
    }
    let offset = match b.get(i) {
        None | Some(b'Z' | b'z') => 0,
        Some(b'+' | b'-') => {
            let sign = if b[i] == b'-' { -1 } else { 1 };
            sign * (n(i + 1..i + 3)? * 3600 + n(i + 4..i + 6)? * 60)
        }
        _ => return None,
    };
    // Days from 1970-01-01 (Howard Hinnant's days_from_civil).
    let y = if mo <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (mo + if mo > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(((days * 86_400 + h * 3600 + mi * 60 + se) - offset) * 1000 + ms)
}

/// A failed turn's text that means the login is gone or refused: Claude Code's "… · Please run
/// /login", "Invalid API key", an expired or revoked OAuth token, or an HTTP 401.
pub fn login_error(text: &str) -> bool {
    let t = text.to_lowercase();
    t.contains("/login") || t.contains("invalid api key") || t.contains("oauth token") || (t.contains("401") && t.contains("auth"))
}

#[cfg(test)]
mod tests {

    /// A turn refused for the login: flagged from the reply's error, or from the result's text.
    #[test]
    fn notices_a_lost_login() {
        let (mut c, mut r) = (Conversation::default(), Reader::default());
        feed(
            &mut c,
            &mut r,
            r#"{"type":"assistant","message":{"id":"m1","role":"assistant","content":[{"type":"text","text":"Invalid API key · Please run /login"}]},"error":"authentication_failed","session_id":"s"}"#,
        );
        assert!(std::mem::take(&mut c.signed_out));
        feed(
            &mut c,
            &mut r,
            r#"{"type":"result","subtype":"success","is_error":true,"result":"OAuth token has expired · Please run /login","session_id":"s"}"#,
        );
        assert!(c.signed_out);
        assert!(login_error("API Error: 401 {\"type\":\"authentication_error\"}") && !login_error("API Error: 529 Overloaded"));
    }
    use super::*;
    use crate::claude::{self, Reader};

    const SESSION: &str = include_str!("../tests/fixtures/haiku_deny_read.jsonl");
    const SENT: &str = include_str!("../tests/fixtures/haiku_deny_read_sent.jsonl");

    fn feed(c: &mut Conversation, r: &mut Reader, line: &str) {
        if let Some(ev) = r.parse(line).unwrap() {
            c.apply(&ev);
        }
    }

    /// The task events as Claude Code 2.1.332 declares them: a command started in the
    /// foreground, moved to the background (Ctrl+B), its progress, then its end.
    #[test]
    fn background_tasks() {
        let (mut c, mut r) = (Conversation::default(), Reader::default());
        let sys = |rest: &str| format!(r#"{{"type":"system","uuid":"u","session_id":"s",{rest}}}"#);
        feed(
            &mut c,
            &mut r,
            &sys(
                r#""subtype":"task_started","task_id":"b1","tool_use_id":"toolu_1","description":"Download the dataset","task_type":"local_bash","is_backgrounded":false"#,
            ),
        );
        feed(&mut c, &mut r, &sys(r#""subtype":"task_started","task_id":"h","description":"housekeeping","skip_transcript":true"#));
        assert_eq!(c.tasks.len(), 1, "housekeeping isn't kept");
        c.status = Status::Working;
        assert_eq!(c.background().count(), 0, "the turn waits on it");
        feed(&mut c, &mut r, &sys(r#""subtype":"task_updated","task_id":"b1","patch":{"is_backgrounded":true}"#));
        let t = c.background().next().unwrap();
        assert_eq!(
            (t.description.as_str(), t.kind.as_deref(), t.tool_use_id.as_deref()),
            ("Download the dataset", Some("local_bash"), Some("toolu_1"))
        );
        feed(
            &mut c,
            &mut r,
            &sys(
                r#""subtype":"task_progress","task_id":"b1","description":"Download the dataset","usage":{"total_tokens":0,"tool_uses":0,"duration_ms":5},"summary":"62% done""#,
            ),
        );
        assert_eq!(c.tasks[0].summary.as_deref(), Some("62% done"));
        feed(
            &mut c,
            &mut r,
            &sys(
                r#""subtype":"task_notification","task_id":"b1","status":"completed","output_file":"/tmp/b1.out","summary":"Downloaded 1.2 GB""#,
            ),
        );
        assert_eq!(
            (c.tasks[0].state, c.tasks[0].summary.as_deref(), c.background().count()),
            (TaskState::Done, Some("Downloaded 1.2 GB"), 0)
        );
        // Running while Claude is idle: in the background, whatever it was started as.
        feed(
            &mut c,
            &mut r,
            &sys(r#""subtype":"task_started","task_id":"f1","description":"ping -n 60 localhost","task_type":"local_bash""#),
        );
        assert_eq!(c.background().count(), 0, "Claude works on");
        c.status = Status::Idle;
        assert_eq!(c.background().map(|t| t.id.as_str()).collect::<Vec<_>>(), ["f1"]);
        feed(&mut c, &mut r, &sys(r#""subtype":"task_notification","task_id":"f1","status":"completed","output_file":"","summary":"""#));
        // A process that ends takes its running tasks with it.
        feed(&mut c, &mut r, &sys(r#""subtype":"task_started","task_id":"b2","description":"npm run dev","is_backgrounded":true"#));
        assert_eq!(c.background().count(), 1);
        c.end_tasks();
        assert_eq!((c.background().count(), c.tasks[2].state), (0, TaskState::Stopped));
        assert_eq!(
            claude::stop_task("7", "b2"),
            r#"{"request":{"subtype":"stop_task","task_id":"b2"},"request_id":"7","type":"control_request"}"#
        );
    }

    /// The usage limit stopping a turn, in the shapes Claude Code 2.1.332 builds: the rejected
    /// rate_limit_event, its "You've hit your limit" reply (`error: "rate_limit"`), the result.
    /// A prompt clears it; a 429 Claude Code retries by itself, or a reply that only talks about
    /// limits, isn't it.
    #[test]
    fn usage_limit_stops_a_turn() {
        let (mut c, mut r) = (Conversation::default(), Reader::default());
        let prompt = r#"{"type":"user","message":{"role":"user","content":"go on"},"uuid":"p1","session_id":"","parent_tool_use_id":null}"#;
        let rejected = r#"{"type":"rate_limit_event","rate_limit_info":{"status":"rejected","resetsAt":1767632400,"rateLimitType":"five_hour"},"uuid":"r1","session_id":"s"}"#;
        let hit = r#"{"type":"assistant","message":{"id":"m1","role":"assistant","content":[{"type":"text","text":"You've hit your limit · resets 5pm"}]},"error":"rate_limit","parent_tool_use_id":null,"uuid":"a1","session_id":"s"}"#;
        let end = r#"{"type":"result","subtype":"success","is_error":true,"result":"You've hit your limit · resets 5pm","session_id":"s"}"#;
        let talk = r#"{"type":"assistant","message":{"id":"m2","role":"assistant","content":[{"type":"text","text":"You've hit your limit is what Claude Code says."}]},"parent_tool_use_id":null,"uuid":"a2","session_id":"s"}"#;
        let ok = r#"{"type":"result","subtype":"success","is_error":false,"result":"done","session_id":"s"}"#;
        let retry = r#"{"type":"system","subtype":"api_retry","attempt":1,"max_retries":10,"retry_delay_ms":500,"error_status":429,"error":"rate_limit","uuid":"y1","session_id":"s"}"#;
        for line in [prompt, rejected, hit, end] {
            feed(&mut c, &mut r, line);
        }
        assert_eq!(c.limit, Some(Limit { resets_at: Some(1767632400), text: "You've hit your limit · resets 5pm".into() }));
        feed(&mut c, &mut r, &prompt.replace("p1", "p2"));
        assert_eq!(c.limit, None, "a prompt went in");
        // An error after an earlier turn's rejection (an interrupt, say) isn't a limit stop.
        feed(&mut c, &mut r, end);
        assert_eq!(c.limit, None);
        // Rejected in this turn, and it ended in an error: stopped even without the reply's flag.
        feed(&mut c, &mut r, &prompt.replace("p1", "p4"));
        feed(&mut c, &mut r, rejected);
        feed(&mut c, &mut r, end);
        assert_eq!(c.limit.as_ref().and_then(|l| l.resets_at), Some(1767632400));
        // The limit line without this turn's event: stopped, its reset left to the line's text.
        feed(&mut c, &mut r, &prompt.replace("p1", "p5"));
        feed(&mut c, &mut r, hit);
        feed(&mut c, &mut r, end);
        assert_eq!(c.limit.as_ref().map(|l| (l.resets_at, l.text.as_str())), Some((None, "You've hit your limit · resets 5pm")));
        // Allowed again: replies about limits, and Claude Code's own retries, stop nothing.
        let allowed = rejected.replace("rejected", "allowed");
        for line in [prompt.replace("p1", "p3").as_str(), allowed.as_str(), retry, talk, ok] {
            feed(&mut c, &mut r, line);
        }
        assert_eq!((c.limit.as_ref(), c.status), (None, Status::Idle));
    }

    #[test]
    fn replays_recorded_session() {
        let (mut c, mut r) = (Conversation::default(), Reader::default());
        let sent: Vec<&str> = SENT.lines().collect();
        feed(&mut c, &mut r, sent[1]); // our prompt, as we sent it
        assert_eq!(c.status, Status::Working);
        for line in SESSION.lines() {
            feed(&mut c, &mut r, line);
            if line.contains("\"can_use_tool\"") {
                assert_eq!(c.status, Status::Waiting);
                feed(&mut c, &mut r, sent[2]); // our deny, parsed back
                assert_eq!(c.status, Status::Working);
            }
        }
        assert_eq!(c.model.as_deref(), Some("claude-haiku-5-5"));
        assert!(c.session_id.is_some());
        assert_eq!(c.permission_mode.as_deref(), Some("default"));

        let [
            Item::User { text, .. },
            Item::Tool(tool),
            Item::Request { tool_name, state, tool_use_id, reply, .. },
            Item::Thinking { done: true, .. },
            Item::Assistant { text: answer, done: true },
        ] = &c.items[..]
        else {
            panic!("unexpected items: {:#?}", c.items)
        };
        assert!(text.starts_with("Use the Read tool"));
        assert_eq!((tool.name.as_str(), tool.input["file_path"].as_str()), ("Read", Some("/home/user/data/note.txt")));
        assert_eq!(serde_json::from_str::<Value>(&tool.partial).unwrap(), tool.input, "live fragments = final input");
        assert!(tool.result.as_ref().is_some_and(|r| r.is_error), "denied result paired by tool_use_id");
        assert_eq!((tool_name.as_str(), *state), ("Read", RequestState::Denied));
        assert_eq!(tool_use_id.as_deref(), Some(tool.id.as_str()), "request paired with its tool call");
        assert_eq!(reply.as_ref().and_then(Value::as_str), Some("Denied by the throbac fixture recorder."));
        assert!(answer.contains("denied"));
        assert_eq!(c.status, Status::Idle);
        assert!(c.cost_usd.is_some_and(|x| x > 0.0) && c.usage.is_some());
    }

    /// /rename (recorded from claude 2.1.326): the new name, then Claude Code's own reply line.
    #[test]
    fn rename_sets_the_title() {
        let (mut c, mut r) = (Conversation::default(), Reader::default());
        feed(&mut c, &mut r, r#"{"type":"system","subtype":"session_title_changed","title":"test-name","session_id":"s1","uuid":"u1"}"#);
        feed(
            &mut c,
            &mut r,
            r#"{"type":"assistant","message":{"id":"m1","model":"<synthetic>","role":"assistant","content":[{"type":"text","text":"Session renamed to: test-name"}]},"session_id":"s1"}"#,
        );
        assert_eq!(c.title.as_deref(), Some("test-name"));
        assert!(matches!(&c.items[0], Item::Assistant { text, .. } if text == "Session renamed to: test-name"));
    }

    #[test]
    fn waiting_ends_at_claudes_next_step() {
        let (mut c, mut r) = (Conversation::default(), Reader::default());
        c.waiting.push("u1".into());
        feed(&mut c, &mut r, r#"{"type":"stream_event","parent_tool_use_id":"t9","event":{"type":"message_start","message":{"id":"s1"}}}"#);
        assert_eq!(c.waiting, ["u1"], "a subagent's step doesn't take it in");
        feed(&mut c, &mut r, r#"{"type":"stream_event","event":{"type":"message_start","message":{"id":"m1"}}}"#);
        assert!(c.waiting.is_empty());
        c.waiting.push("u2".into());
        c.settle();
        assert!(c.waiting.is_empty(), "Claude gone: nothing waits");
    }

    #[test]
    fn counts_the_turns_tokens() {
        let (mut c, mut r) = (Conversation::default(), Reader::default());
        feed(&mut c, &mut r, r#"{"type":"user","message":{"role":"user","content":"hi"}}"#);
        feed(&mut c, &mut r, r#"{"type":"stream_event","event":{"type":"message_start","message":{"id":"m1"}}}"#);
        feed(
            &mut c,
            &mut r,
            r#"{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}}"#,
        );
        feed(
            &mut c,
            &mut r,
            r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"12345678"}}}"#,
        );
        assert_eq!(c.turn_tokens(), 2);
        feed(&mut c, &mut r, r#"{"type":"stream_event","event":{"type":"message_delta","delta":{},"usage":{"output_tokens":5}}}"#);
        assert_eq!(c.turn_tokens(), 5);
        feed(&mut c, &mut r, r#"{"type":"stream_event","event":{"type":"message_start","message":{"id":"m2"}}}"#);
        feed(&mut c, &mut r, r#"{"type":"stream_event","event":{"type":"message_delta","delta":{},"usage":{"output_tokens":7}}}"#);
        assert_eq!(c.turn_tokens(), 12);
        feed(&mut c, &mut r, r#"{"type":"result","subtype":"success","is_error":false,"result":"ok"}"#);
        feed(&mut c, &mut r, r#"{"type":"user","message":{"role":"user","content":"again"}}"#);
        assert_eq!(c.turn_tokens(), 0);
    }

    #[test]
    fn deltas_then_full_message_no_duplicate() {
        let (mut c, mut r) = (Conversation::default(), Reader::default());
        let lines = [
            r#"{"type":"stream_event","event":{"type":"message_start","message":{"id":"m1"}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Hel"}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"lo"}}}"#,
        ];
        for l in lines {
            feed(&mut c, &mut r, l);
        }
        assert_eq!(c.items, vec![Item::Assistant { text: "Hello".into(), done: false }]);
        assert_eq!(c.status, Status::Working);
        feed(&mut c, &mut r, r#"{"type":"assistant","message":{"id":"m1","content":[{"type":"text","text":"Hello!"}]}}"#);
        assert_eq!(c.items, vec![Item::Assistant { text: "Hello!".into(), done: true }]);
        // Without streaming (no partial messages), the full message is simply added.
        feed(&mut c, &mut r, r#"{"type":"assistant","message":{"id":"m2","content":[{"type":"text","text":"Bye"}]}}"#);
        assert_eq!(c.items.len(), 2);
        // An echoed prompt (same uuid) is not added twice.
        let prompt = claude::user_message("hi", None);
        feed(&mut c, &mut r, &prompt);
        feed(&mut c, &mut r, &prompt);
        assert_eq!(c.items.len(), 3);
        // The same id again (Claude sends init each turn) keeps the conversation; a new one (/clear)
        // starts it empty.
        let init = |id: &str| format!(r#"{{"type":"system","subtype":"init","session_id":"{id}","model":"m"}}"#);
        feed(&mut c, &mut r, &init("s1"));
        feed(&mut c, &mut r, &init("s1"));
        assert_eq!(c.items.len(), 3);
        feed(&mut c, &mut r, &init("cleared"));
        assert!(c.items.is_empty() && c.session_id.as_deref() == Some("cleared") && c.status == Status::Idle);
        // Image labels aren't text: the view tags images itself.
        feed(&mut c, &mut r, &claude::user_message_images("what's this", &[("image/png", "aGk="), ("image/png", "aGk=")]));
        assert!(matches!(&c.items[0], Item::User { text, images: 2, .. } if text == "what's this"));
        feed(&mut c, &mut r, r#"{"type":"result","subtype":"error_during_execution","is_error":true}"#);
        assert_eq!(c.status, Status::Error);
    }

    /// Rewind's parents: each prompt follows the last assistant message or tool result Claude
    /// streamed; subagents' messages, our own prompts and system uuids don't count.
    #[test]
    fn prompts_remember_their_parent() {
        let (mut c, mut r) = (Conversation::default(), Reader::default());
        let uuid_of = |line: &str| serde_json::from_str::<Value>(line).unwrap()["uuid"].as_str().unwrap().to_owned();
        let p1 = claude::user_message("first", None);
        feed(&mut c, &mut r, &p1);
        assert_eq!(c.parents[&uuid_of(&p1)], Parent::First, "a new session's first prompt");
        feed(&mut c, &mut r, r#"{"type":"system","subtype":"init","session_id":"s","model":"m","uuid":"sys-1"}"#);
        feed(
            &mut c,
            &mut r,
            r#"{"type":"assistant","uuid":"a-1","message":{"id":"m1","content":[{"type":"tool_use","id":"t1","name":"Read","input":{}}]}}"#,
        );
        feed(
            &mut c,
            &mut r,
            r#"{"type":"user","uuid":"r-1","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"ok"}]}}"#,
        );
        // A subagent's messages are on their own chain.
        feed(
            &mut c,
            &mut r,
            r#"{"type":"assistant","uuid":"sub-1","parent_tool_use_id":"t9","message":{"id":"m2","content":[{"type":"text","text":"inside"}]}}"#,
        );
        feed(&mut c, &mut r, r#"{"type":"result","subtype":"success","is_error":false,"uuid":"res-1"}"#);
        assert_eq!(c.tip, Parent::Message("r-1".into()));
        let p2 = claude::user_message("second", None);
        feed(&mut c, &mut r, &p2);
        assert_eq!(c.parents[&uuid_of(&p2)], Parent::Message("r-1".into()));
        assert_eq!(c.tip, Parent::Message("r-1".into()), "our prompt isn't a parent");
        // A message without a uuid: the next prompt's parent isn't known.
        feed(&mut c, &mut r, r#"{"type":"assistant","message":{"id":"m3","content":[{"type":"text","text":"hm"}]}}"#);
        feed(&mut c, &mut r, r#"{"type":"result","subtype":"success","is_error":false}"#);
        let p3 = claude::user_message("third", None);
        feed(&mut c, &mut r, &p3);
        assert_eq!(c.parents[&uuid_of(&p3)], Parent::Unknown);
        // Sent mid-turn (Claude still working on p3): not known either.
        feed(&mut c, &mut r, r#"{"type":"assistant","uuid":"a-4","message":{"id":"m4","content":[{"type":"text","text":"working"}]}}"#);
        let p4 = claude::user_message("queued", None);
        feed(&mut c, &mut r, &p4);
        assert_eq!(c.parents[&uuid_of(&p4)], Parent::Unknown);
        feed(&mut c, &mut r, r#"{"type":"result","subtype":"success","is_error":false}"#);
        let p5 = claude::user_message("after", None);
        feed(&mut c, &mut r, &p5);
        assert_eq!(c.parents[&uuid_of(&p5)], Parent::Message("a-4".into()), "idle again");
        // /clear: a new session, and its first prompt again.
        feed(&mut c, &mut r, r#"{"type":"system","subtype":"init","session_id":"s2","model":"m"}"#);
        assert!(c.parents.is_empty() && c.tip == Parent::First);
    }

    /// A restart ends Claude mid-turn: the card, the reply in progress and the tasks stop, idle.
    #[test]
    fn settle_after_a_restart() {
        let (mut c, mut r) = (Conversation::default(), Reader::default());
        feed(&mut c, &mut r, &claude::user_message("go", None));
        feed(
            &mut c,
            &mut r,
            r#"{"type":"system","subtype":"task_started","task_id":"b1","description":"npm run dev","is_backgrounded":true,"uuid":"u","session_id":"s"}"#,
        );
        feed(
            &mut c,
            &mut r,
            r#"{"type":"control_request","request_id":"p1","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{}}}"#,
        );
        assert_eq!((c.status, c.pending(), c.background().count()), (Status::Waiting, true, 1));
        c.settle();
        assert_eq!((c.status, c.pending(), c.background().count()), (Status::Idle, false, 0));
        // A finished turn's error stays as it was.
        c.status = Status::Error;
        c.settle();
        assert_eq!(c.status, Status::Error);
    }

    /// Events that aren't a turn of the main conversation (after the turn's result) don't leave
    /// it Working with nothing to end it.
    #[test]
    fn idle_stays_idle_without_a_turn() {
        let (mut c, mut r) = (Conversation::default(), Reader::default());
        feed(&mut c, &mut r, &claude::user_message("go", None));
        feed(&mut c, &mut r, r#"{"type":"result","subtype":"success","is_error":false}"#);
        assert_eq!(c.status, Status::Idle);
        // A background agent's messages and stream after the turn ended.
        feed(
            &mut c,
            &mut r,
            r#"{"type":"assistant","uuid":"s1","parent_tool_use_id":"t9","message":{"id":"m9","content":[{"type":"text","text":"still digging"}]}}"#,
        );
        feed(
            &mut c,
            &mut r,
            r#"{"type":"stream_event","parent_tool_use_id":"t9","event":{"type":"message_start","message":{"id":"m10"}}}"#,
        );
        feed(
            &mut c,
            &mut r,
            r#"{"type":"user","uuid":"s2","parent_tool_use_id":"t9","message":{"content":"Look in src/ for the parser"}}"#,
        );
        assert_eq!(c.status, Status::Idle, "a subagent working isn't the conversation working");
        // Its permission request: waiting for you, then idle again once answered (or withdrawn).
        feed(
            &mut c,
            &mut r,
            r#"{"type":"control_request","request_id":"b1","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{}}}"#,
        );
        assert_eq!(c.status, Status::Waiting);
        feed(&mut c, &mut r, &claude::allow("b1", &serde_json::json!({})));
        assert_eq!(c.status, Status::Idle);
        feed(
            &mut c,
            &mut r,
            r#"{"type":"control_request","request_id":"b2","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{}}}"#,
        );
        feed(&mut c, &mut r, r#"{"type":"control_cancel_request","request_id":"b2"}"#);
        assert_eq!(c.status, Status::Idle);
        // The main conversation's own events still make it work.
        feed(
            &mut c,
            &mut r,
            r#"{"type":"stream_event","parent_tool_use_id":null,"event":{"type":"message_start","message":{"id":"m11"}}}"#,
        );
        assert_eq!(c.status, Status::Working);
    }

    #[test]
    fn compact_boundary() {
        let (mut c, mut r) = (Conversation::default(), Reader::default());
        feed(
            &mut c,
            &mut r,
            r#"{"type":"system","subtype":"compact_boundary","session_id":"s","compact_metadata":{"trigger":"manual","pre_tokens":51234}}"#,
        );
        feed(&mut c, &mut r, r#"{"type":"system","subtype":"compact_boundary","session_id":"s"}"#);
        feed(&mut c, &mut r, r#"{"type":"system","subtype":"compact_boundary","compactMetadata":{"trigger":"auto"}}"#);
        feed(&mut c, &mut r, r#"{"type":"system","subtype":"status"}"#);
        feed(&mut c, &mut r, r#"{"type":"system","subtype":"status","permissionMode":"acceptEdits"}"#);
        assert_eq!(c.permission_mode.as_deref(), Some("acceptEdits"), "a status event carries the mode");
        assert_eq!(
            c.items,
            [
                Item::Compacted { trigger: Some("manual".into()) },
                Item::Compacted { trigger: None },
                Item::Compacted { trigger: Some("auto".into()) }
            ]
        );
    }

    /// Claude Code's own "user" lines (recorded from 2.1.354) aren't your messages, and don't
    /// make an idle conversation look like it's working.
    #[test]
    fn claudes_user_lines_are_not_yours() {
        let (mut c, mut r) = (Conversation::default(), Reader::default());
        let line = |uuid: &str, text: &str| {
            serde_json::json!({"type": "user", "uuid": uuid, "session_id": "s", "parent_tool_use_id": null, "message": {"role": "user", "content": text}})
                .to_string()
        };
        feed(&mut c, &mut r, &line("n1", "<local-command-stdout>Set model to `opus (claude-opus-5-6)`</local-command-stdout>"));
        assert_eq!((c.items.len(), c.status), (0, Status::Idle), "a model picked in the header");
        feed(&mut c, &mut r, &claude::user_message("hi", None));
        for (uuid, text) in [
            ("n2", "[Request interrupted by user]"),
            ("n3", "This session is being continued from a previous conversation that ran out of context."),
            ("n4", "<task-notification>\n<task-id>b1</task-id>\n</task-notification>"),
            ("n5", "<local-command-stdout>Compacted </local-command-stdout>"),
        ] {
            feed(&mut c, &mut r, &line(uuid, text));
        }
        feed(
            &mut c,
            &mut r,
            r#"{"type":"user","uuid":"n6","session_id":"s","parent_tool_use_id":"t9","message":{"content":"Look in src/ for the parser"}}"#,
        );
        assert!(matches!(&c.items[..], [Item::User { text, .. }] if text == "hi"), "{:#?}", c.items);
        // A command of yours that answers only this way: its words, as a reply.
        feed(&mut c, &mut r, &claude::user_message("/compact", None));
        feed(&mut c, &mut r, &line("n7", "<local-command-stderr>Not enough messages to compact.</local-command-stderr>"));
        assert!(matches!(c.items.last(), Some(Item::Assistant { text, done: true }) if text == "Not enough messages to compact."));
        assert_eq!(c.items.len(), 3);
    }

    #[test]
    fn requests_resolve_on_our_reply() {
        let (mut c, mut r) = (Conversation::default(), Reader::default());
        let ask = |id: &str, tool: &str| {
            format!(
                r#"{{"type":"control_request","request_id":"{id}","request":{{"subtype":"can_use_tool","tool_name":"{tool}","input":{{}}}}}}"#
            )
        };
        // On a turn: the prompt, then Claude's tool calls asking.
        feed(&mut c, &mut r, &claude::user_message("plan it", None));
        feed(&mut c, &mut r, &ask("q1", "AskUserQuestion"));
        feed(&mut c, &mut r, &ask("p1", "ExitPlanMode"));
        assert_eq!(c.status, Status::Waiting);
        feed(&mut c, &mut r, &claude::allow("q1", &serde_json::json!({"answers": {}})));
        assert_eq!(c.status, Status::Waiting, "one still pending");
        feed(&mut c, &mut r, &claude::deny("p1", "keep planning"));
        assert_eq!(c.status, Status::Working);
        let states: Vec<_> = c
            .items
            .iter()
            .filter_map(|i| if let Item::Request { state, reply, .. } = i { Some((*state, reply.clone())) } else { None })
            .collect();
        assert_eq!(
            states,
            [(RequestState::Allowed, Some(serde_json::json!({"answers": {}}))), (RequestState::Denied, Some(Value::from("keep planning")))],
            "the reply is what we answered"
        );

        // Claude withdraws one (interrupt); a turn ending cancels any left over.
        feed(&mut c, &mut r, &ask("x1", "Bash"));
        feed(&mut c, &mut r, &ask("x2", "Bash"));
        feed(&mut c, &mut r, r#"{"type":"control_cancel_request","request_id":"x1"}"#);
        assert_eq!(c.status, Status::Waiting);
        feed(&mut c, &mut r, r#"{"type":"result","subtype":"success","is_error":false}"#);
        assert!(!c.pending());
        assert_eq!(c.status, Status::Idle);
        assert!(c.items.iter().all(|i| !matches!(i, Item::Request { request_id, state, .. }
            if request_id.starts_with('x') && *state != RequestState::Cancelled)));
    }

    /// Each item's start and end, from the events' timestamps; a turn's end with Claude Code's
    /// own duration; a background task's run.
    #[test]
    fn stamps_and_turn_ends() {
        let (mut c, mut r) = (Conversation::default(), Reader::default());
        let at = |t: &str| format!("2026-12-03T10:00:{t}Z");
        feed(&mut c, &mut r, &format!(r#"{{"type":"user","timestamp":"{}","uuid":"p1","message":{{"content":"go"}}}}"#, at("00.000")));
        feed(
            &mut c,
            &mut r,
            &format!(
                r#"{{"type":"assistant","timestamp":"{}","message":{{"id":"m1","content":[{{"type":"tool_use","id":"t1","name":"Bash","input":{{"command":"make"}}}}]}}}}"#,
                at("02.500")
            ),
        );
        feed(
            &mut c,
            &mut r,
            &format!(
                r#"{{"type":"system","subtype":"task_started","timestamp":"{}","task_id":"b1","tool_use_id":"t1","description":"make","is_backgrounded":true,"session_id":"s"}}"#,
                at("03.000")
            ),
        );
        feed(
            &mut c,
            &mut r,
            &format!(
                r#"{{"type":"user","timestamp":"{}","message":{{"content":[{{"type":"tool_result","tool_use_id":"t1","content":"started"}}]}}}}"#,
                at("04.000")
            ),
        );
        feed(
            &mut c,
            &mut r,
            &format!(
                r#"{{"type":"assistant","timestamp":"{}","message":{{"id":"m2","content":[{{"type":"text","text":"Done."}}]}}}}"#,
                at("09.000")
            ),
        );
        feed(
            &mut c,
            &mut r,
            &format!(r#"{{"type":"result","subtype":"success","is_error":false,"duration_ms":9100,"timestamp":"{}"}}"#, at("09.200")),
        );
        feed(
            &mut c,
            &mut r,
            &format!(
                r#"{{"type":"system","subtype":"task_notification","timestamp":"{}","task_id":"b1","status":"completed","session_id":"s"}}"#,
                at("40.000")
            ),
        );
        let base = rfc3339_ms(&at("00.000")).unwrap();
        let rel: Vec<(i64, i64)> = c.stamps.iter().map(|s| (s.at - base, if s.end == 0 { -1 } else { s.end - base })).collect();
        assert_eq!(rel, [(0, 0), (2500, 4000), (9000, 9000)]);
        assert_eq!(c.ends, [TurnEnd { items: 3, at: base + 9200, took: Some(9100) }]);
        let t = &c.tasks[0];
        assert_eq!((t.at - base, t.end - base, t.state), (3000, 40_000, TaskState::Done));
        // A transcript's turn_duration for the same turn only fills in.
        feed(&mut c, &mut r, &format!(r#"{{"type":"system","subtype":"turn_duration","durationMs":1,"timestamp":"{}"}}"#, at("41.000")));
        assert_eq!(c.ends.len(), 1);
        assert_eq!(c.ends[0].took, Some(9100));
    }

    #[test]
    fn rfc3339_to_ms() {
        assert_eq!(rfc3339_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(rfc3339_ms("2026-12-03T13:58:33.778Z"), Some(1_796_306_313_778));
        assert_eq!(rfc3339_ms("2026-12-03T18:58:33.7+05:00"), Some(1_796_306_313_700));
        assert_eq!(rfc3339_ms("yesterday"), None);
    }
}
