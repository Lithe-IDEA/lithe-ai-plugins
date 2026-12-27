//! `codex.sessions.scan` and `codex.sessions.read`: Codex's session files as
//! Lithe session records.
//!
//! Codex writes one JSON object per line, `{timestamp, type, payload}`, to
//! `sessions/YYYY/MM/DD/rollout-<time>-<thread>.jsonl`, and moves the files
//! of archived sessions to `archived_sessions/`. The first line,
//! `session_meta`, names the file's thread and the session it belongs to: a
//! subagent runs in a thread and a file of its own, whose session is the
//! conversation that started it. Every model response is a
//! `token_usage_record` line, and the conversation is in `item_completed`
//! events.
//!
//! A `task_complete` event times the turn it ends: when the turn made only
//! one model call, that is the call's time to first token and duration.
//!
//! When Core asks for `threads`, a subagent's file also describes its thread
//! from its `session_meta`: `source.subagent` names what started it, either a
//! word (`review`, `compact`, `memory_consolidation`), `{"other": <name>}`
//! (such as `guardian`), or `{"thread_spawn": {parent_thread_id, agent_role,
//! ...}}` for an agent another thread spawned. The word, the other name or the
//! spawned agent's role is the thread's kind, and the spawning thread its
//! parent unless that is the session's main thread. What the thread was asked
//! to do reaches it in developer messages or a fixed review template, so no
//! title is reported.
//!
//! A subagent's file may start with what it inherited from the thread it
//! forked from: Codex copies the parent's records into the child's file and
//! names, in `session_meta.subagent_history_start_ordinal`, the first record
//! ordinal (each record's `ordinal`) that is the child's own; the records
//! before it "are inherited model context and stay out of child turn/item
//! projection". A child that does not fork may still be given some of its
//! parent's messages, each marked `metadata.inherited_user_message`. Both
//! are the parent's own conversation, already recorded in the parent's file,
//! so a subagent's scan skips them: the session's search would show them
//! twice.
//!
//! Older Codex versions gave a subagent's file a session of its own: its
//! `session_id` is its thread's. Its session is then the parent thread
//! `session_meta` names, or, for a reviewer of approvals from before it did,
//! the one its first instructions name ("Reviewed Codex session id: ...").
//! When Codex converted these files it marked their every record as inherited
//! although the records are the subagent's own, so that mark is not used.
//! One that names no other session stays a session.
//!
//! When Core asks for `promptRanges`, each call also names the line of the
//! user's prompt that began its turn: the latest prompt the user typed (the
//! context Codex adds as user messages is not one), until the turn completes
//! or is aborted. A turn that started without a prompt, such as a subagent's
//! inherited one, names none.
//!
//! Scanning never reads anything but the lines Core hands over, and the
//! state it keeps between chunks holds only IDs, model settings, flags, the
//! token counts of the open turn's call and the offsets of its prompt.

use std::collections::{BTreeMap, BTreeSet};

use lithe_plugin_sdk::{FunctionError, PluginError};
use serde_json::{json, Map, Value};

use crate::launch::AGENT;
use crate::line_range::Range;
use crate::text::{head, one_line, timestamp_ms, token};
use crate::usage::{self, Counts};

/// `agents[].sessionSources[].id` in plugin.json: live and archived sessions.
pub const SOURCES: &[&str] = &["sessions", "archived"];

/// Searchable text of one span.
const MAX_SPAN: usize = 256 * 1024;
/// Longest working directory Core accepts.
const MAX_CWD: usize = 4096;
/// Title Core keeps.
const MAX_TITLE: usize = 512;
/// Messages of one read item.
const MAX_MESSAGES: usize = 2048;
/// Text of one message.
const MAX_MESSAGE: usize = 256 * 1024;
/// Encoded size of all the messages of one read, which must fit Core's 1 MiB
/// function result with room for the envelope. Messages past it are left
/// out; a host that pages a record in ranges well below it never meets it.
const MAX_MESSAGES_BYTES: usize = 896 * 1024;
/// Longest tool name of a message.
const MAX_TOOL_NAME: usize = 256;
/// Core's bound of a recorded tool call's title and location paths.
const MAX_CALL_LABEL: usize = 1000;
/// Quota windows of one report.
const MAX_WINDOWS: usize = 8;

/// Codex's built-in providers whose ID is also models.dev's. Any other
/// provider is one the user configured, whose name says nothing about
/// prices, so calls through it name no provider.
const KNOWN_PROVIDERS: &[&str] = &["openai", "ollama", "lmstudio"];

fn check_source(params: &Value) -> Result<(), FunctionError> {
    let source = params["sourceID"].as_str().unwrap_or_default();
    if params["agentID"] == AGENT && SOURCES.contains(&source) {
        return Ok(());
    }
    Err(PluginError::new(
        "codex.sessions.unknownSource",
        "This plugin reads only Codex's sessions and archived sessions.",
    )
    .into())
}

fn string<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn token_of<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    string(value, key).filter(|value| token(value))
}

/// What a file's scans remember, so a later chunk, which has no
/// `session_meta`, still knows the file: its session, its thread when it is a
/// subagent's, the model settings of the latest turn, whether the start and
/// the title were reported, whether the file records items, the turn whose
/// calls it saw last, where the prompt of the open turn is and how many tool
/// calls the response being recorded asked for so far.
#[derive(Default)]
struct State {
    session: Option<String>,
    thread: Option<String>,
    /// What a subagent's thread is for (`subagent_purpose`); the main
    /// thread's calls are `main`.
    purpose: Option<String>,
    /// The first record ordinal a subagent's file holds of its own.
    history_start: Option<u64>,
    started: bool,
    titled: bool,
    items: bool,
    seen: Vec<String>,
    model: Option<String>,
    effort: Option<String>,
    provider: Option<String>,
    turn: Option<Turn>,
    prompt: Option<Range>,
    /// Tool calls the file recorded since its latest model call: Codex writes
    /// a response's items before the usage record that closes it.
    tools: u64,
}

/// The turn a file's latest model calls belong to. Codex times a turn when it
/// completes; the timing is a call's only when the turn made just that call.
struct Turn {
    id: String,
    calls: u64,
    /// The turn's call as reported, without its range, while it is the
    /// turn's only one: a turn that completes in a later chunk reports the
    /// call again with its timing.
    call: Option<Value>,
}

impl Turn {
    fn load(value: &Value) -> Option<Self> {
        let call = value
            .get("call")
            .filter(|call| call.is_object() && token_of(call, "key").is_some())
            .cloned();
        Some(Self {
            id: token_of(value, "id")?.to_string(),
            calls: value["calls"].as_u64()?,
            call,
        })
    }

    fn save(&self) -> Value {
        let mut turn = json!({ "id": self.id, "calls": self.calls });
        if let Some(call) = &self.call {
            turn["call"] = call.clone();
        }
        turn
    }
}

/// A call as the state keeps it: without the range, which only the chunk
/// that reports it can name.
fn without_range(call: &Value) -> Value {
    let mut call = call.clone();
    if let Some(call) = call.as_object_mut() {
        call.remove("range");
    }
    call
}

impl State {
    fn load(value: &Value) -> Self {
        if value["v"] != 1 {
            return Self::default();
        }
        let id = |key: &str| token_of(value, key).map(str::to_string);
        Self {
            session: id("session"),
            thread: id("thread"),
            purpose: id("purpose"),
            history_start: value["historyStart"].as_u64(),
            started: value["started"] == true,
            titled: value["titled"] == true,
            items: value["items"] == true,
            seen: value["seen"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .filter(|id| token(id))
                .take(256)
                .map(str::to_string)
                .collect(),
            model: id("model"),
            effort: id("effort"),
            provider: id("provider"),
            turn: Turn::load(&value["turn"]),
            prompt: Range::load(&value["prompt"]),
            tools: value["tools"].as_u64().unwrap_or(0).min(MAX_TOOL_USES),
        }
    }

    fn save(&self) -> Value {
        let mut state = json!({ "v": 1, "started": self.started, "titled": self.titled,
            "items": self.items });
        for (key, value) in [
            ("session", &self.session),
            ("thread", &self.thread),
            ("purpose", &self.purpose),
            ("model", &self.model),
            ("effort", &self.effort),
            ("provider", &self.provider),
        ] {
            if let Some(value) = value {
                state[key] = value.as_str().into();
            }
        }
        if let Some(start) = self.history_start {
            state["historyStart"] = start.into();
        }
        if !self.seen.is_empty() {
            state["seen"] = json!(self.seen);
        }
        if let Some(turn) = &self.turn {
            state["turn"] = turn.save();
        }
        if let Some(prompt) = self.prompt {
            state["prompt"] = prompt.json();
        }
        if self.tools > 0 {
            state["tools"] = self.tools.into();
        }
        state
    }

    /// A subagent's file: its calls belong to the session that started it,
    /// which this file does not describe.
    fn subagent(&self) -> bool {
        self.thread.is_some()
    }

    /// Whether `line` of a subagent's file is what it inherited from the
    /// thread it forked from rather than its own.
    fn inherited(&self, line: &Value) -> bool {
        if !self.subagent() {
            return false;
        }
        let before_start = self
            .history_start
            .zip(line["ordinal"].as_u64())
            .is_some_and(|(start, ordinal)| ordinal < start);
        before_start || line["metadata"]["inherited_user_message"] == true
    }
}

impl Range {
    /// A range the state kept.
    fn load(value: &Value) -> Option<Self> {
        let start = value["start"].as_u64()?;
        let end = value["end"].as_u64()?;
        (start < end).then_some(Self { start, end })
    }
}

/// The records of one chunk.
#[derive(Default)]
struct Chunk {
    record: Map<String, Value>,
    /// What a subagent's `session_meta` says of its thread.
    thread: Map<String, Value>,
    calls: BTreeMap<String, Value>,
    spans: Vec<Value>,
    compactions: Vec<String>,
    /// The session an older reviewer's instructions name.
    reviewed: Option<String>,
    windows: BTreeMap<String, Value>,
    limits_at: Option<i64>,
    plan: Option<String>,
}

/// Answers a scan request with the chunk's records.
/// The response items that are tool calls the model asked for.
const TOOL_CALLS: &[&str] = &[
    "function_call",
    "custom_tool_call",
    "local_shell_call",
    "web_search_call",
    "tool_search_call",
];

/// Most tool calls Core takes for one model call.
const MAX_TOOL_USES: u64 = 1_000_000;

pub fn scan(params: &Value) -> Result<Value, FunctionError> {
    check_source(params)?;
    let mut state = params.get("state").map(State::load).unwrap_or_default();
    let mut chunk = Chunk::default();
    let lines = params["lines"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    for chunk_line in lines {
        let Some(range) = Range::of(chunk_line) else {
            continue;
        };
        let Ok(line @ Value::Object(_)) =
            serde_json::from_str::<Value>(string(chunk_line, "text").unwrap_or_default())
        else {
            continue;
        };
        if state.inherited(&line) {
            continue;
        }
        if state.session.is_none() && line["type"] == "session_meta" {
            chunk.reviewed = reviewed_session(&line["payload"], lines);
        }
        let at = string(&line, "timestamp").and_then(timestamp_ms);
        scan_line(&mut state, &mut chunk, &line, at, range);
        if let (Some(at), Some(_)) = (at, &state.session) {
            if !state.started {
                state.started = true;
                chunk.record.insert("startedAtMs".into(), at.into());
            }
            chunk.record.insert("updatedAtMs".into(), at.into());
        }
    }
    // The response that compacted the context is a call of its own, and that
    // is what it was for.
    for key in &chunk.compactions {
        if let Some(call) = chunk.calls.get_mut(key) {
            call["compaction"] = true.into();
            call["purpose"] = "compact".into();
        }
    }
    // Only a Core that asks takes the prompts: an older one refuses the field.
    if params["promptRanges"] != true {
        for call in chunk.calls.values_mut() {
            if let Some(call) = call.as_object_mut() {
                call.remove("promptRange");
            }
        }
    }
    // An open turn remembers its call as this chunk reports it.
    if let Some(turn) = state.turn.as_mut() {
        let reported = turn
            .call
            .as_ref()
            .and_then(|call| string(call, "key"))
            .and_then(|key| chunk.calls.get(key))
            .map(without_range);
        if reported.is_some() {
            turn.call = reported;
        }
    }
    let mut sessions = Vec::new();
    let mut threads = Vec::new();
    match (&state.session, &state.thread) {
        (Some(session), None) if !chunk.record.is_empty() => {
            chunk
                .record
                .insert("sessionID".into(), session.as_str().into());
            sessions.push(Value::Object(chunk.record));
        }
        // A subagent's file describes its thread, with the times its lines
        // carry, but only to a Core that asks: an older one refuses the field.
        (Some(session), Some(thread)) if params["threads"] == true => {
            let mut described = chunk.thread;
            for key in ["startedAtMs", "updatedAtMs"] {
                if let Some(at) = chunk.record.remove(key) {
                    described.insert(key.into(), at);
                }
            }
            if !described.is_empty() {
                described.insert("sessionID".into(), session.as_str().into());
                described.insert("threadID".into(), thread.as_str().into());
                threads.push(Value::Object(described));
            }
        }
        _ => {}
    }
    let mut answer = json!({
        "sessions": sessions,
        "calls": chunk.calls.into_values().collect::<Vec<_>>(),
        "spans": chunk.spans,
        "state": state.save(),
    });
    if params["threads"] == true {
        answer["threads"] = threads.into();
    }
    if let (Some(at), false) = (chunk.limits_at, chunk.windows.is_empty()) {
        let windows: Vec<Value> = chunk.windows.into_values().collect();
        let mut limits = json!({ "atMs": at, "windows": windows });
        if let Some(plan) = chunk.plan {
            limits["plan"] = plan.into();
        }
        answer["rateLimits"] = limits;
    }
    Ok(answer)
}

fn scan_line(state: &mut State, chunk: &mut Chunk, line: &Value, at: Option<i64>, range: Range) {
    let payload = &line["payload"];
    // Newer files record a tool call as an item too; the response item is
    // the one every file has.
    if line["type"] == "response_item"
        && string(payload, "type").is_some_and(|kind| TOOL_CALLS.contains(&kind))
    {
        state.tools = (state.tools + 1).min(MAX_TOOL_USES);
    }
    match (string(line, "type"), string(payload, "type")) {
        (Some("session_meta"), _) => meta(state, chunk, payload),
        (Some("turn_context"), _) => {
            state.model = token_of(payload, "model").map(str::to_string);
            state.effort = token_of(payload, "effort").map(str::to_string);
        }
        (Some("event_msg"), Some("thread_settings_applied")) => {
            let settings = &payload["thread_settings"];
            state.model = token_of(settings, "model").map(str::to_string);
            state.effort = token_of(settings, "reasoning_effort").map(str::to_string);
            if let Some(provider) = token_of(settings, "model_provider_id") {
                state.provider = Some(provider.to_string());
            }
        }
        (Some("token_usage_record"), _) => {
            let mut call = call(state, payload, at, range);
            // The tool calls recorded since the previous call are this one's.
            if let Some((_, call)) = call.as_mut() {
                call["toolUses"] = state.tools.into();
            }
            state.tools = 0;
            count_call(state, token_of(payload, "turn_id"), call.as_ref());
            if let Some((key, call)) = call {
                chunk.calls.insert(key, call);
            }
        }
        (Some("event_msg"), Some("task_complete")) => complete(state, chunk, payload, range),
        (Some("event_msg"), Some("turn_aborted")) => {
            // A response cut off leaves no usage record, so its tool calls
            // are no call's; Codex records no call to mark cancelled.
            state.turn = None;
            state.prompt = None;
            state.tools = 0;
        }
        (Some("compacted"), _) => {
            if let Some(key) = token_of(payload, "compaction_response_id") {
                chunk.compactions.push(key.to_string());
            }
        }
        (Some("event_msg"), Some("token_count")) => rate_limits(chunk, &payload["rate_limits"], at),
        (Some("event_msg"), Some("item_completed" | "user_message" | "agent_message"))
        | (Some("response_item"), _) => {
            state.items |= completed(line).is_some();
            for message in line_messages(line, false) {
                let role = string(&message, "role").unwrap_or_default();
                if !matches!(role, "user" | "assistant") {
                    continue;
                }
                let text = string(&message, "text").unwrap_or_default();
                let key = string(&message, "id")
                    .map(str::to_string)
                    .unwrap_or_else(|| fingerprint(&format!("{role}:{at:?}:{text}")));
                if state.seen.contains(&key) {
                    continue;
                }
                state.seen.push(key);
                if state.seen.len() > 256 {
                    state.seen.remove(0);
                }
                conversation(
                    state,
                    chunk,
                    Some(text.to_string()),
                    role == "user",
                    at,
                    range,
                );
            }
        }
        _ => {}
    }
}

/// The file's first `session_meta`. A file Codex appended a second one to
/// keeps the first.
fn meta(state: &mut State, chunk: &mut Chunk, payload: &Value) {
    if state.session.is_some() {
        return;
    }
    let Some(thread) = token_of(payload, "id") else {
        return;
    };
    let named = token_of(payload, "session_id").unwrap_or(thread);
    let started_by = (named == thread && payload["source"]["subagent"] != Value::Null)
        .then(|| parent_thread(payload).or(chunk.reviewed.as_deref()))
        .flatten()
        .filter(|parent| *parent != thread)
        .map(str::to_string);
    let session = started_by.as_deref().unwrap_or(named);
    state.session = Some(session.to_string());
    state.thread = (thread != session).then(|| thread.to_string());
    state.provider = token_of(payload, "model_provider").map(str::to_string);
    state.history_start = payload["subagent_history_start_ordinal"]
        .as_u64()
        .filter(|_| started_by.is_none());
    if state.subagent() {
        state.purpose = Some(subagent_purpose(payload).to_string());
        chunk.thread = subagent_thread(payload, session, thread);
        return;
    }
    let record = &mut chunk.record;
    if let Some(cwd) = string(payload, "cwd")
        .filter(|cwd| !cwd.is_empty() && cwd.len() <= MAX_CWD && !cwd.chars().any(char::is_control))
    {
        record.insert("cwd".into(), cwd.into());
    }
    if let Some(version) = token_of(payload, "cli_version") {
        record.insert("agentVersion".into(), version.into());
    }
    if let Some(parent) = token_of(payload, "forked_from_id") {
        record.insert("parentSessionID".into(), parent.into());
    }
}

/// What a subagent's thread is for, as Codex names what started it: its word
/// (`review`, `compact`, `memory_consolidation`), its other name (such as
/// `guardian`, the reviewer of approvals), or `subagent` for an agent another
/// thread spawned, whatever its role. A source that is none of these is a
/// `subagent` too.
fn subagent_purpose(payload: &Value) -> &str {
    let source = &payload["source"]["subagent"];
    match source {
        Value::String(kind) if token(kind) => kind,
        Value::Object(_) => string(source, "other")
            .filter(|name| token(name))
            .unwrap_or(SUBAGENT),
        _ => SUBAGENT,
    }
}

/// The purpose of an agent another thread spawned.
const SUBAGENT: &str = "subagent";

/// The thread a subagent's `session_meta` payload says started it.
fn parent_thread(payload: &Value) -> Option<&str> {
    token_of(
        &payload["source"]["subagent"]["thread_spawn"],
        "parent_thread_id",
    )
    .or_else(|| token_of(payload, "parent_thread_id"))
}

/// Lines after `session_meta` in which a reviewer's instructions are.
const INSTRUCTION_LINES: usize = 32;

/// The session a reviewer of approvals was started for, when its file's first
/// `lines` say so in the text Codex gives every reviewer.
fn reviewed_session(payload: &Value, lines: &[Value]) -> Option<String> {
    if payload["source"]["subagent"]["other"] != "guardian" || parent_thread(payload).is_some() {
        return None;
    }
    lines
        .iter()
        .take(INSTRUCTION_LINES)
        .filter_map(|line| serde_json::from_str::<Value>(string(line, "text")?).ok())
        .filter(|line| line["type"] == "response_item" && line["payload"]["type"] == "message")
        .find_map(|line| {
            let blocks = line["payload"]["content"].as_array()?;
            blocks.iter().find_map(|block| {
                let id = string(block, "text")?.strip_prefix("Reviewed Codex session id: ")?;
                let id = id.trim_end();
                let uuid = id.len() == 36 && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-');
                uuid.then(|| id.to_string())
            })
        })
}

/// The parent and kind of a subagent's thread `thread` in session `session`,
/// from its `session_meta` payload. A parent that is the session's main thread
/// or the thread itself is left out, and so is a kind that is not a label.
fn subagent_thread(payload: &Value, session: &str, thread: &str) -> Map<String, Value> {
    let source = &payload["source"]["subagent"];
    let spawn = &source["thread_spawn"];
    let mut described = Map::new();
    let kind = match source {
        Value::String(kind) => Some(kind.as_str()),
        Value::Object(_) => string(source, "other").or_else(|| string(spawn, "agent_role")),
        _ => None,
    };
    if let Some(kind) = kind.filter(|kind| token(kind)) {
        described.insert("kind".into(), kind.into());
    }
    if let Some(parent) =
        parent_thread(payload).filter(|parent| *parent != session && *parent != thread)
    {
        described.insert("parentThreadID".into(), parent.into());
    }
    described
}

/// A prompt or a reply: searchable, and the first prompt of a session is its
/// title.
fn conversation(
    state: &mut State,
    chunk: &mut Chunk,
    text: Option<String>,
    user: bool,
    at: Option<i64>,
    range: Range,
) {
    let (Some(session), Some(text)) = (&state.session, text) else {
        return;
    };
    let text = text.trim();
    if text.is_empty() {
        return;
    }
    let mut span = json!({ "sessionID": session, "range": range.json(),
        "text": head(text, MAX_SPAN) });
    if let Some(at) = at {
        span["atMs"] = at.into();
    }
    chunk.spans.push(span);
    if user {
        state.prompt = Some(range);
    }
    if user && !state.titled && !state.subagent() {
        state.titled = true;
        chunk.record.insert("titleRange".into(), range.json());
    }
}

/// The model call a `token_usage_record` line records, keyed by its response.
fn call(state: &State, payload: &Value, at: Option<i64>, range: Range) -> Option<(String, Value)> {
    let at = at?;
    let key = token_of(payload, "response_id")?;
    let session = token_of(payload, "session_id").or(state.session.as_deref())?;
    let mut call = json!({ "key": key, "sessionID": session, "startedAtMs": at,
        "tokens": Value::Object(Counts::snake(&payload["usage"]).tokens()),
        "compaction": false, "range": range.json(),
        "purpose": state.purpose.as_deref().unwrap_or("main") });
    let thread = token_of(payload, "thread_id").or(state.thread.as_deref());
    if let Some(thread) = thread.filter(|thread| *thread != session) {
        call["threadID"] = thread.into();
    }
    if let Some(model) = &state.model {
        call["model"] = model.as_str().into();
    }
    if let Some(effort) = &state.effort {
        call["effort"] = effort.as_str().into();
    }
    if let Some(provider) = state
        .provider
        .as_deref()
        .filter(|provider| KNOWN_PROVIDERS.contains(provider))
    {
        call["provider"] = provider.into();
    }
    if let Some(prompt) = state.prompt.filter(|prompt| prompt.end <= range.end) {
        call["promptRange"] = prompt.json();
    }
    Some((key.to_string(), call))
}

/// Counts a model call toward its turn. A call without a turn ends what the
/// file knew of the turn before it.
fn count_call(state: &mut State, turn: Option<&str>, call: Option<&(String, Value)>) {
    let Some(id) = turn else {
        state.turn = None;
        return;
    };
    let mut turn = match state.turn.take() {
        Some(turn) if turn.id == id => turn,
        _ => Turn {
            id: id.to_string(),
            calls: 0,
            call: None,
        },
    };
    turn.calls += 1;
    turn.call = match (turn.calls, call) {
        (1, Some((_, call))) => Some(without_range(call)),
        _ => None,
    };
    state.turn = Some(turn);
}

/// A `task_complete` event: the timing of the turn it ends becomes its call's
/// when the turn made one call and did not fail. A time to first token that
/// is not shorter than the turn tells nothing and is left out.
fn complete(state: &mut State, chunk: &mut Chunk, payload: &Value, range: Range) {
    // The next turn begins with a prompt of its own, or with none.
    state.prompt = None;
    let Some(turn) = state.turn.take() else {
        return;
    };
    if string(payload, "turn_id") != Some(turn.id.as_str())
        || turn.calls != 1
        || !payload["error"].is_null()
    {
        return;
    }
    let (Some(call), Some(duration)) = (
        turn.call,
        payload["duration_ms"].as_u64().filter(|ms| *ms > 0),
    ) else {
        return;
    };
    let Some(key) = string(&call, "key").map(str::to_string) else {
        return;
    };
    // A call an earlier chunk reported is reported again under its key, at
    // this line, and replaces the earlier report.
    let call = chunk.calls.entry(key).or_insert_with(|| {
        let mut call = call;
        call["range"] = range.json();
        call
    });
    call["durationMs"] = duration.into();
    if let Some(first) = payload["time_to_first_token_ms"]
        .as_u64()
        .filter(|first| *first < duration)
    {
        call["firstTokenMs"] = first.into();
    }
}

/// The quota a `token_count` line shows. A line names the windows of one
/// limit; the chunk reports the latest of each window it saw.
fn rate_limits(chunk: &mut Chunk, limits: &Value, at: Option<i64>) {
    let limit = string(limits, "limit_id");
    let name = string(limits, "limit_name");
    let mut seen = false;
    for key in ["primary", "secondary"] {
        let window = &limits[key];
        let id = usage::window_id(limit, key);
        if chunk.windows.len() >= MAX_WINDOWS && !chunk.windows.contains_key(&id) {
            continue;
        }
        let minutes = window["window_minutes"]
            .as_u64()
            .or_else(|| window["window_duration_mins"].as_u64());
        if let Some(entry) = usage::window(
            &id,
            name,
            window["used_percent"].as_f64(),
            minutes,
            window["resets_at"].as_i64(),
        ) {
            chunk.windows.insert(id, entry);
            seen = true;
        }
    }
    if seen {
        chunk.limits_at = at.or(chunk.limits_at);
        if let Some(plan) = token_of(limits, "plan_type") {
            chunk.plan = Some(plan.to_string());
        }
    }
}

/// The text parts of a user message item, without its images.
fn user_text(item: &Value) -> Option<String> {
    let text = item["content"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter(|part| part["type"] == "text")
        .filter_map(|part| string(part, "text"))
        .collect::<Vec<_>>()
        .join("\n");
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

/// The text parts of a content list, joined.
fn content_text(content: &Value) -> String {
    content
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(|part| string(part, "text"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// A command as the user would type it: the script of `sh -c`, or the
/// arguments joined.
fn command_text(command: &Value) -> String {
    match command {
        Value::String(command) => command.clone(),
        Value::Array(arguments) => {
            let arguments: Vec<&str> = arguments.iter().filter_map(Value::as_str).collect();
            match arguments.as_slice() {
                [_, flag, script] if matches!(*flag, "-c" | "-lc") => script.to_string(),
                _ => arguments.join(" "),
            }
        }
        _ => String::new(),
    }
}

/// Answers a read request: each item's title or messages.
pub fn read(params: &Value) -> Result<Value, FunctionError> {
    check_source(params)?;
    let titles = match string(params, "mode") {
        Some("titles") => true,
        Some("messages") => false,
        _ => {
            return Err(PluginError::new(
                "codex.sessions.unknownMode",
                "Session records are read as titles or messages.",
            )
            .into())
        }
    };
    let items: Vec<Value> = params["items"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .map(|item| {
            let lines: Vec<Value> = item["lines"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default()
                .iter()
                .filter_map(Value::as_str)
                .filter_map(|line| serde_json::from_str(line).ok())
                .filter(Value::is_object)
                .collect();
            if titles {
                match title(&lines) {
                    Some(title) => json!({ "title": title }),
                    None => json!({}),
                }
            } else {
                let mut messages = messages(&lines, params["toolCalls"] == true);
                // Older Core revisions strictly decode the original message shape.
                // IDs are an opt-in of the new paged reader, not a manifest version.
                if params["messageIDs"] != true {
                    for message in &mut messages {
                        message.as_object_mut().unwrap().remove("id");
                    }
                }
                // A shell call's command line goes only to a Core that takes it.
                if params["toolCommands"] != true {
                    for message in &mut messages {
                        message.as_object_mut().unwrap().remove("command");
                    }
                }
                json!({ "messages": messages })
            }
        })
        .collect();
    Ok(json!({ "items": items }))
}

/// The completed item of an `item_completed` line.
fn completed(line: &Value) -> Option<&Value> {
    let payload = &line["payload"];
    (line["type"] == "event_msg" && payload["type"] == "item_completed").then(|| &payload["item"])
}

/// The older event of a prompt, reply or reasoning: its role and text.
fn legacy(line: &Value) -> Option<(&'static str, &str)> {
    let payload = &line["payload"];
    if line["type"] != "event_msg" {
        return None;
    }
    match string(payload, "type")? {
        "user_message" => Some(("user", string(payload, "message")?)),
        "agent_message" => Some(("assistant", string(payload, "message")?)),
        "agent_reasoning" => Some(("thought", string(payload, "text")?)),
        _ => None,
    }
}

/// The title a title range holds: the session's first prompt.
fn title(lines: &[Value]) -> Option<String> {
    messages(lines, false).iter().find_map(|message| {
        if message["role"] != "user" {
            return None;
        }
        let text = one_line(string(message, "text")?);
        let text = head(&text, MAX_TITLE).trim_end();
        (!text.is_empty()).then(|| text.to_string())
    })
}

/// A stable opaque key for mirrors, without keeping the conversation in scan state.
fn fingerprint(text: &str) -> String {
    let hash = text.bytes().fold(0xcbf29ce484222325u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
    });
    format!("{hash:016x}")
}

/// User response items also contain injected instructions. Modern metadata explicitly
/// marks those; older files used the environment and instruction wrappers.
fn response_user_text(item: &Value) -> Option<String> {
    let metadata = &item["metadata"]["internal_chat_message_metadata_passthrough"];
    if let Some(kinds) = metadata["content_item_kinds"].as_array() {
        if !kinds.iter().any(|kind| kind == "user.text") {
            return None;
        }
    }
    let text = content_text(&item["content"]);
    let text = text.trim();
    if text.starts_with("<environment_context>")
        || text.starts_with("<INSTRUCTIONS>")
        || text.starts_with("# AGENTS.md instructions")
    {
        return None;
    }
    (!text.is_empty()).then(|| text.to_string())
}

fn readable_value(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        _ => value.to_string(),
    }
}

/// Interpret each format independently. A completed item elsewhere in a byte window says
/// nothing about the older records in that window; mirrors instead share a message ID.
/// With `details`, tool items carry the live `toolCall` fields, computed by the live
/// translator, so a recorded turn shows exactly as it did when it ran.
fn line_messages(line: &Value, details: bool) -> Vec<Value> {
    let at = string(line, "timestamp").and_then(timestamp_ms);
    let mut out = Vec::new();
    let item = completed(line);
    let response = (line["type"] == "response_item").then(|| &line["payload"]);
    let mut push_call = |role: &str,
                         text: String,
                         tool: Option<&str>,
                         suffix: &str,
                         call: Option<Map<String, Value>>| {
        let text = text.trim();
        if text.is_empty() && call.is_none() {
            return;
        }
        let mut message = json!({"role": role, "text": head(text, MAX_MESSAGE)});
        if let Some(at) = at {
            message["atMs"] = at.into();
        }
        if let Some(tool) = tool.filter(|name| !name.is_empty()) {
            message["toolName"] = head(tool, MAX_TOOL_NAME).into();
        }
        let payload = &line["payload"];
        let source = item.or(response).unwrap_or(payload);
        let turn = string(payload, "turn_id").or_else(|| {
            string(
                &source["metadata"]["internal_chat_message_metadata_passthrough"],
                "turn_id",
            )
        });
        let key = if role == "user" {
            turn.map(|turn| format!("user:{turn}:{}", fingerprint(text)))
        } else {
            token_of(source, "call_id")
                .or_else(|| token_of(source, "id"))
                .map(|id| format!("{role}:{id}:{suffix}"))
        };
        if let Some(key) = key {
            message["id"] = fingerprint(&key).into();
        }
        if let Some(call) = call {
            message.as_object_mut().unwrap().extend(call);
        }
        out.push(message);
    };
    if details {
        if let Some(item) = item {
            if let Some((kind, live, name)) = live_tool(item) {
                let id = token_of(item, "id").unwrap_or_default();
                if let Some(call) = recorded_call(id, kind, &live) {
                    let output = call
                        .get("output")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    let mut fields = call;
                    fields.remove("output");
                    push_call("tool", output, Some(&name), "completed", Some(fields));
                }
                return out;
            }
        } else if let Some(item) = response {
            match string(item, "type").unwrap_or_default() {
                "function_call" | "custom_tool_call" => {
                    let name = string(item, "name").unwrap_or_default();
                    if let (Some(id), false) = (token_of(item, "call_id"), name == PLAN_TOOL) {
                        let call = response_call(id, name, item);
                        push_call("tool", String::new(), Some(name), "call", Some(call));
                    }
                    return out;
                }
                "function_call_output" | "custom_tool_call_output" => {
                    if let Some(id) = token_of(item, "call_id") {
                        let (status, text) = response_output(&readable_value(&item["output"]));
                        if text != PLAN_OUTPUT {
                            let mut call = Map::new();
                            call.insert("toolCallID".into(), id.into());
                            call.insert("status".into(), status.into());
                            push_call("tool", text, None, "output", Some(call));
                        }
                    }
                    return out;
                }
                _ => {}
            }
        }
    }
    let mut push = |role: &str, text: String, tool: Option<&str>, suffix: &str| {
        push_call(role, text, tool, suffix, None)
    };
    if let Some(item) = item {
        match string(item, "type").unwrap_or_default() {
            "UserMessage" => push("user", user_text(item).unwrap_or_default(), None, ""),
            "AgentMessage" => push("assistant", content_text(&item["content"]), None, ""),
            "Reasoning" => {
                let text = item["summary_text"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join("\n\n");
                push("thought", text, None, "");
            }
            "CommandExecution" => {
                let command = command_text(&item["command"]);
                let output = string(item, "aggregated_output").unwrap_or_default();
                let text = if output.is_empty() {
                    command
                } else {
                    format!("{command}\n{output}")
                };
                push("tool", text, Some("shell"), "completed");
            }
            "FileChange" => {
                let paths = item["changes"]
                    .as_object()
                    .into_iter()
                    .flat_map(|changes| changes.keys())
                    .map(String::as_str)
                    .collect::<Vec<_>>()
                    .join(", ");
                push("tool", paths, Some("apply_patch"), "");
            }
            "McpToolCall" => {
                let name = format!(
                    "{}/{}",
                    string(item, "server").unwrap_or_default(),
                    string(item, "tool").unwrap_or_default()
                );
                let text = format!(
                    "{name}\n{}\n{}",
                    readable_value(&item["arguments"]),
                    readable_value(&item["result"])
                );
                push("tool", text, Some(&name), "");
            }
            "WebSearch" => push(
                "tool",
                string(item, "query").unwrap_or_default().into(),
                Some("web_search"),
                "",
            ),
            "ImageView" => push(
                "tool",
                string(item, "path").unwrap_or_default().into(),
                Some("view_image"),
                "",
            ),
            "CollabAgentToolCall" => {
                let tool = string(item, "tool").unwrap_or("agent");
                push("tool", tool.into(), Some(tool), "");
            }
            _ => {}
        }
    } else if let Some(item) = response {
        match string(item, "type").unwrap_or_default() {
            "message" => match string(item, "role") {
                Some("user") => push(
                    "user",
                    response_user_text(item).unwrap_or_default(),
                    None,
                    "",
                ),
                Some("assistant") => push("assistant", content_text(&item["content"]), None, ""),
                _ => {}
            },
            "reasoning" => push("thought", content_text(&item["summary"]), None, ""),
            "function_call" | "custom_tool_call" => push(
                "tool",
                readable_value(item.get("arguments").unwrap_or(&item["input"])),
                string(item, "name"),
                "call",
            ),
            "function_call_output" | "custom_tool_call_output" => {
                push("tool", readable_value(&item["output"]), None, "output")
            }
            _ => {}
        }
    } else if let Some((role, text)) = legacy(line) {
        push(role, text.to_string(), None, "");
    }
    out
}

/// Codex's plan tool: the live session shows it as the plan, not as a tool call.
const PLAN_TOOL: &str = "update_plan";
const PLAN_OUTPUT: &str = "Plan updated";

/// A recorded tool item in the app server's live item shape: its kind, the item and the
/// tool name the record has always shown. The live translator then decides its kind,
/// title, locations, status and output, as it did while the turn ran.
fn live_tool(item: &Value) -> Option<(&'static str, Value, String)> {
    let status = item["status"].clone();
    let file = |path: &str| path.strip_prefix("file://").unwrap_or(path).to_string();
    Some(match string(item, "type")? {
        "CommandExecution" => {
            let actions: Vec<Value> = item["parsed_cmd"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default()
                .iter()
                .map(|action| {
                    let kind = match string(action, "type") {
                        Some("read") => "read",
                        Some("search") => "search",
                        Some("list_files") => "listFiles",
                        _ => "unknown",
                    };
                    json!({ "type": kind, "path": action["path"] })
                })
                .collect();
            let live = json!({ "command": command_text(&item["command"]), "commandActions": actions,
                "aggregatedOutput": item["aggregated_output"], "status": status });
            ("commandExecution", live, "shell".into())
        }
        "FileChange" => {
            let changes: Vec<Value> = item["changes"]
                .as_object()
                .into_iter()
                .flatten()
                .map(|(path, change)| {
                    let diff = change
                        .get("unified_diff")
                        .or_else(|| change.get("content"))
                        .cloned()
                        .unwrap_or(Value::Null);
                    json!({ "path": path, "diff": diff,
                        "kind": { "type": change["type"], "move_path": change["move_path"] } })
                })
                .collect();
            let live = json!({ "changes": changes, "status": status });
            ("fileChange", live, "apply_patch".into())
        }
        "McpToolCall" => {
            let name = format!(
                "{}/{}",
                string(item, "server").unwrap_or_default(),
                string(item, "tool").unwrap_or_default()
            );
            let live = json!({ "server": item["server"], "tool": item["tool"], "status": status,
                "result": item["result"], "error": item["error"] });
            ("mcpToolCall", live, name)
        }
        "WebSearch" => (
            "webSearch",
            json!({ "query": item["query"], "status": status }),
            "web_search".into(),
        ),
        "ImageView" => (
            "imageView",
            json!({ "path": string(item, "path").map(file), "status": status }),
            "view_image".into(),
        ),
        "CollabAgentToolCall" => {
            let tool = string(item, "tool").unwrap_or("agent").to_string();
            let live = json!({ "tool": tool, "status": status });
            ("collabAgentToolCall", live, tool)
        }
        _ => return None,
    })
}

/// The live translator's tool call for a recorded item, as record message fields.
fn recorded_call(id: &str, kind: &str, live: &Value) -> Option<Map<String, Value>> {
    if id.is_empty() {
        return None;
    }
    let event = crate::translate::tool_call(0, id, kind, live, true)?;
    let mut fields = event.as_object()?.clone();
    for key in ["kind", "turn", "diff"] {
        fields.remove(key);
    }
    // Live locations allow longer paths than a record page does; keep the ones Core takes.
    if let Some(Value::Array(locations)) = fields.get_mut("locations") {
        locations.retain(|location| {
            string(location, "path").is_some_and(|path| path.len() <= MAX_CALL_LABEL)
        });
        if locations.is_empty() {
            fields.remove("locations");
        }
    }
    Some(fields)
}

/// A model's function call before its item completed: the command it asked to run.
fn response_call(id: &str, name: &str, item: &Value) -> Map<String, Value> {
    let arguments: Value = string(item, "arguments")
        .and_then(|text| serde_json::from_str(text).ok())
        .unwrap_or(Value::Null);
    let command = string(&arguments, "cmd")
        .map(str::to_string)
        .or_else(|| (!arguments["command"].is_null()).then(|| command_text(&arguments["command"])));
    let (kind, title) = match command {
        Some(command) => ("execute", command),
        None => ("other", name.to_string()),
    };
    let mut call = Map::new();
    call.insert("toolCallID".into(), id.into());
    call.insert("status".into(), "inProgress".into());
    call.insert("toolKind".into(), kind.into());
    if let Some(title) = crate::text::label(&title, MAX_CALL_LABEL) {
        call.insert("title".into(), title.into());
    }
    if kind == "execute" && !title.trim().is_empty() && title.len() <= MAX_COMMAND {
        call.insert("command".into(), title.into());
    }
    call
}

/// Longest command line a record message may carry, as the live event's.
const MAX_COMMAND: usize = 1024 * 1024;

/// A function output as the live tool output: unified exec's header removed, its exit
/// code deciding the status.
fn response_output(output: &str) -> (&'static str, String) {
    let Some((header, body)) = output.split_once("\nOutput:\n") else {
        return ("completed", output.to_string());
    };
    if !header.starts_with("Chunk ID:") && !header.starts_with("Wall time:") {
        return ("completed", output.to_string());
    }
    let failed = header
        .lines()
        .filter_map(|line| line.strip_prefix("Process exited with code "))
        .any(|code| code.trim() != "0");
    let status = if failed { "failed" } else { "completed" };
    (status, crate::text::tail(body, MAX_MESSAGE).to_string())
}

/// Bound the encoded answer, and deduplicate mirrors by identity rather than suppressing an
/// entire format. IDs also let Core's consumers deduplicate across byte-page boundaries.
fn messages(lines: &[Value], details: bool) -> Vec<Value> {
    let mut messages = Vec::new();
    let mut seen = BTreeSet::new();
    let mut size = 0;
    for message in lines.iter().flat_map(|line| line_messages(line, details)) {
        if let Some(id) = string(&message, "id") {
            if !seen.insert(id.to_string()) {
                continue;
            }
        }
        let bytes = message.to_string().len() + 1;
        if messages.len() >= MAX_MESSAGES || size + bytes > MAX_MESSAGES_BYTES {
            break;
        }
        size += bytes;
        messages.push(message);
    }
    messages
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Frames `values` as Core hands a chunk over, from `offset`.
    fn chunk(offset: u64, values: &[Value]) -> Vec<Value> {
        let mut at = offset;
        values
            .iter()
            .map(|value| {
                let text = value.to_string();
                let length = text.len() as u64 + 1;
                let line = json!({ "offset": at, "length": length, "text": text });
                at += length;
                line
            })
            .collect()
    }

    fn params(source: &str, lines: Vec<Value>, state: Option<Value>) -> Value {
        let mut params = json!({ "agentID": "codex", "sourceID": source,
            "path": "/h/.codex/sessions/2026/11/28/rollout.jsonl", "lines": lines });
        if let Some(state) = state {
            params["state"] = state;
        }
        params
    }

    const S: &str = "019ac8f2-0000-7000-8000-000000000001";
    const SUB: &str = "019ac8f2-0000-7000-8000-000000000002";

    fn line(at: &str, kind: &str, payload: Value) -> Value {
        json!({ "timestamp": at, "type": kind, "payload": payload })
    }

    fn item(at: &str, item: Value) -> Value {
        line(
            at,
            "event_msg",
            json!({ "type": "item_completed", "thread_id": S,
            "turn_id": "t1", "item": item }),
        )
    }

    fn usage_record(at: &str, response: &str, thread: &str, input: u64) -> Value {
        line(
            at,
            "token_usage_record",
            json!({ "response_id": response, "session_id": S,
            "thread_id": thread, "turn_id": "t1", "root_turn_id": "t1",
            "usage": { "input_tokens": input, "cached_input_tokens": 60, "cache_write_input_tokens": 0,
                "output_tokens": 30, "reasoning_output_tokens": 10, "total_tokens": input + 30 } }),
        )
    }

    fn session_lines() -> Vec<Value> {
        vec![
            line(
                "2026-11-28T00:00:00.000Z",
                "session_meta",
                json!({ "id": S, "session_id": S,
                "cwd": "/w/app", "cli_version": "0.172.0", "model_provider": "openai",
                "base_instructions": { "text": "never-read" } }),
            ),
            line(
                "2026-11-28T00:00:01.000Z",
                "turn_context",
                json!({ "turn_id": "t1",
                "model": "gpt-5.5", "effort": "high", "cwd": "/w/app" }),
            ),
            item(
                "2026-11-28T00:00:01.000Z",
                json!({ "type": "UserMessage", "id": "u1",
                "content": [{ "type": "text", "text": "Fix the build\nplease", "text_elements": [] },
                    { "type": "local_image", "path": "/w/shot.png" }] }),
            ),
            item(
                "2026-11-28T00:00:02.000Z",
                json!({ "type": "Reasoning", "id": "r1",
                "summary_text": ["Looking."], "raw_content": [] }),
            ),
            item(
                "2026-11-28T00:00:03.000Z",
                json!({ "type": "CommandExecution", "id": "c1",
                "command": ["/bin/zsh", "-lc", "cargo build"], "parsed_cmd": [],
                "aggregated_output": "ok", "exit_code": 0, "status": "completed" }),
            ),
            item(
                "2026-11-28T00:00:04.000Z",
                json!({ "type": "AgentMessage", "id": "m1",
                "content": [{ "type": "Text", "text": "Done." }], "phase": "final_answer" }),
            ),
            usage_record("2026-11-28T00:00:04.000Z", "resp_1", S, 100),
            line(
                "2026-11-28T00:00:04.000Z",
                "event_msg",
                json!({ "type": "token_count",
                "info": null, "rate_limits": { "limit_id": "codex", "plan_type": "plus",
                    "primary": { "used_percent": 12.5, "window_minutes": 300, "resets_at": 1_795_840_000 },
                    "secondary": null } }),
            ),
        ]
    }

    /// `params` with Core asking for the prompt of each call.
    fn asking(mut params: Value) -> Value {
        params["promptRanges"] = true.into();
        params
    }

    #[test]
    fn names_the_prompt_of_each_call_only_when_asked() {
        let lines = chunk(100, &session_lines());
        let answer = scan(&asking(params("sessions", lines.clone(), None))).expect("scan");
        assert_eq!(answer["calls"][0]["promptRange"], range_of(&lines[2]));
        assert!(!answer["state"].to_string().contains("Fix the build"));
        // An older Core does not ask, and refuses the field.
        let plain = scan(&params("sessions", lines.clone(), None)).expect("plain");
        assert!(plain["calls"][0].get("promptRange").is_none());

        // A later call of the turn names the prompt an earlier chunk held.
        let later = chunk(
            9000,
            &[usage_record("2026-11-28T00:00:05.000Z", "resp_2", S, 80)],
        );
        let next = scan(&asking(params(
            "sessions",
            later,
            Some(answer["state"].clone()),
        )))
        .expect("next");
        assert_eq!(next["calls"][0]["promptRange"], range_of(&lines[2]));

        // The turn completes; the context Codex adds as a user message is no
        // prompt, so the call after it names none.
        let context = line(
            "2026-11-28T00:00:07.000Z",
            "response_item",
            json!({ "type": "message", "role": "user", "content": [
                { "type": "input_text", "text": "<environment_context>cwd</environment_context>" }] }),
        );
        let after = scan(&asking(params(
            "sessions",
            chunk(
                12000,
                &[
                    task_complete("2026-11-28T00:00:06.000Z", "t1", 4000, None),
                    context,
                    usage_record("2026-11-28T00:00:08.000Z", "resp_3", S, 50),
                ],
            ),
            Some(next["state"].clone()),
        )))
        .expect("after");
        let resp_3 = after["calls"]
            .as_array()
            .unwrap()
            .iter()
            .find(|call| call["key"] == "resp_3")
            .expect("resp_3");
        assert!(resp_3.get("promptRange").is_none());
        assert!(after["state"].get("prompt").is_none());

        // An aborted turn ends its prompt too.
        let aborted = scan(&asking(params(
            "sessions",
            chunk(
                15000,
                &[
                    line(
                        "2026-11-28T00:00:09.000Z",
                        "event_msg",
                        json!({ "type": "turn_aborted", "turn_id": "t1" }),
                    ),
                    usage_record("2026-11-28T00:00:10.000Z", "resp_4", S, 50),
                ],
            ),
            Some(answer["state"].clone()),
        )))
        .expect("aborted");
        assert!(aborted["calls"][0].get("promptRange").is_none());
    }

    #[test]
    fn scans_sessions_calls_spans_and_limits() {
        let lines = chunk(100, &session_lines());
        let answer = scan(&params("sessions", lines.clone(), None)).expect("scan");
        assert_eq!(
            answer["sessions"],
            json!([{ "sessionID": S, "cwd": "/w/app", "agentVersion": "0.172.0",
                "startedAtMs": 1_795_824_000_000_i64, "updatedAtMs": 1_795_824_004_000_i64,
                "titleRange": { "start": lines[2]["offset"],
                    "end": lines[2]["offset"].as_u64().unwrap() + lines[2]["length"].as_u64().unwrap() } }])
        );
        assert_eq!(
            answer["calls"],
            json!([{ "key": "resp_1", "sessionID": S, "startedAtMs": 1_795_824_004_000_i64,
                "tokens": { "input": 40, "output": 30, "cacheRead": 60, "reasoning": 10 },
                "compaction": false, "purpose": "main", "model": "gpt-5.5", "effort": "high", "provider": "openai", "toolUses": 0,
                "range": { "start": lines[6]["offset"],
                    "end": lines[6]["offset"].as_u64().unwrap() + lines[6]["length"].as_u64().unwrap() } }])
        );
        let texts: Vec<&Value> = answer["spans"]
            .as_array()
            .unwrap()
            .iter()
            .map(|span| &span["text"])
            .collect();
        assert_eq!(texts, vec!["Fix the build\nplease", "Done."]);
        assert_eq!(
            answer["rateLimits"],
            json!({ "atMs": 1_795_824_004_000_i64, "plan": "plus", "windows": [
                { "id": "primary", "usedPercent": 12.5, "windowMinutes": 300,
                  "resetsAtMs": 1_795_840_000_000_i64 }] })
        );
        assert!(!answer.to_string().contains("never-read"));

        // The next chunk has no session_meta: the state still knows the
        // session and its model, and the start and title stay reported.
        let next = scan(&params(
            "sessions",
            chunk(
                9000,
                &[
                    item(
                        "2026-11-28T01:00:00.000Z",
                        json!({ "type": "UserMessage", "id": "u2",
                        "content": [{ "type": "text", "text": "more" }] }),
                    ),
                    usage_record("2026-11-28T01:00:01.000Z", "resp_2", S, 200),
                    line(
                        "2026-11-28T01:00:02.000Z",
                        "compacted",
                        json!({ "compaction_response_id": "resp_2", "message": "summary" }),
                    ),
                ],
            ),
            Some(answer["state"].clone()),
        ))
        .expect("next");
        let session = &next["sessions"][0];
        assert!(session.get("startedAtMs").is_none());
        assert!(session.get("titleRange").is_none());
        assert_eq!(session["updatedAtMs"], 1_795_827_602_000_i64);
        assert_eq!(next["calls"][0]["model"], "gpt-5.5");
        assert_eq!(next["calls"][0]["compaction"], true);
        assert_eq!(next["calls"][0]["purpose"], "compact");
        assert!(next.get("rateLimits").is_none());
        assert!(!next["state"].to_string().contains("more"));
    }

    #[test]
    fn a_subagent_file_adds_calls_to_its_session_as_a_thread() {
        let answer = scan(&params(
            "archived",
            chunk(
                0,
                &[
                    line(
                        "2026-11-28T00:00:00.000Z",
                        "session_meta",
                        json!({ "id": SUB,
                        "session_id": S, "parent_thread_id": S, "cwd": "/w/app",
                        "model_provider": "my-proxy" }),
                    ),
                    line(
                        "2026-11-28T00:00:01.000Z",
                        "turn_context",
                        json!({ "model": "gpt-5.5-mini", "effort": null }),
                    ),
                    usage_record("2026-11-28T00:00:02.000Z", "resp_s", SUB, 5),
                ],
            ),
            None,
        ))
        .expect("scan");
        assert_eq!(answer["sessions"], json!([]));
        let call = &answer["calls"][0];
        assert_eq!(call["sessionID"], S);
        assert_eq!(call["threadID"], SUB);
        assert_eq!(call["model"], "gpt-5.5-mini");
        // A source Codex does not name is an agent another thread spawned.
        assert_eq!(call["purpose"], "subagent");
        // A provider the user named is not a models.dev ID.
        assert!(call.get("provider").is_none());
        assert!(call.get("effort").is_none());
        // Core did not ask for threads: an older Core refuses the field.
        assert!(answer.get("threads").is_none());
    }

    #[test]
    fn a_subagent_thread_reports_what_started_it_as_its_purpose() {
        for (source, purpose) in [
            (json!({ "other": "guardian" }), "guardian"),
            (json!("review"), "review"),
            (json!("memory_consolidation"), "memory_consolidation"),
            (
                json!({ "thread_spawn": { "parent_thread_id": S, "agent_role": "explorer" } }),
                "subagent",
            ),
            (json!({ "other": "not a label" }), "subagent"),
        ] {
            let first = scan(&params(
                "archived",
                chunk(
                    0,
                    &[
                        line(
                            "2026-11-28T00:00:00.000Z",
                            "session_meta",
                            json!({ "id": SUB, "session_id": S, "cwd": "/w/app",
                                "source": { "subagent": source } }),
                        ),
                        usage_record("2026-11-28T00:00:02.000Z", "resp_s", SUB, 5),
                    ],
                ),
                None,
            ))
            .expect("scan");
            assert_eq!(first["calls"][0]["purpose"], purpose, "{source}");
            // A later chunk has no session_meta: the state keeps the purpose.
            let later = scan(&params(
                "archived",
                chunk(
                    5000,
                    &[usage_record("2026-11-28T00:00:09.000Z", "resp_t", SUB, 5)],
                ),
                Some(first["state"].clone()),
            ))
            .expect("later");
            assert_eq!(later["calls"][0]["purpose"], purpose, "{source}");
        }
    }

    /// A subagent's `session_meta` the way Codex 0.173 writes it, with
    /// synthetic IDs: `id` is the subagent's thread, `session_id` the
    /// conversation that started it, `source.subagent` what started it.
    fn subagent_meta(at: &str, thread: &str, parent: &str, subagent: Value) -> Value {
        line(
            at,
            "session_meta",
            json!({ "id": thread, "session_id": S, "parent_thread_id": parent,
                "cwd": "/w/app", "cli_version": "0.173.0", "source": { "subagent": subagent },
                "thread_source": "subagent", "base_instructions": { "text": "never-read" } }),
        )
    }

    /// `value` as a paginated record numbered `ordinal`.
    fn ordered(ordinal: u64, mut value: Value) -> Value {
        value["ordinal"] = ordinal.into();
        value
    }

    /// A message response item; `inherited` marks it copied from the parent.
    fn message(at: &str, role: &str, text: &str, inherited: bool) -> Value {
        let mut value = line(
            at,
            "response_item",
            json!({ "type": "message", "role": role,
                "content": [{ "type": "output_text", "text": text }] }),
        );
        if inherited {
            value["metadata"] = json!({ "client_authored": false, "inherited_user_message": true });
        }
        value
    }

    fn span_texts(answer: &Value) -> Vec<String> {
        answer["spans"]
            .as_array()
            .expect("spans")
            .iter()
            .map(|span| span["text"].as_str().expect("text").to_string())
            .collect()
    }

    #[test]
    fn a_forked_subagent_skips_the_history_it_inherited() {
        // A forked agent's file the way Codex 0.173 writes it: its own
        // session_meta names the first record of its own, and the parent's
        // records come before it, with the parent's session_meta.
        let mut meta = subagent_meta(
            "2026-11-28T00:00:10.000Z",
            SUB,
            S,
            json!({ "thread_spawn": { "parent_thread_id": S, "depth": 1, "agent_role": "worker" } }),
        );
        meta["payload"]["forked_from_id"] = S.into();
        meta["payload"]["history_mode"] = "paginated".into();
        meta["payload"]["subagent_history_start_ordinal"] = 5.into();
        let file = [
            ordered(0, meta),
            ordered(
                1,
                line(
                    "2026-11-28T00:00:10.000Z",
                    "session_meta",
                    json!({ "id": S, "session_id": S, "cwd": "/w/app" }),
                ),
            ),
            ordered(
                2,
                message("2026-11-28T00:00:10.000Z", "user", "Parent prompt", true),
            ),
            ordered(
                3,
                message(
                    "2026-11-28T00:00:10.000Z",
                    "assistant",
                    "Parent reply",
                    true,
                ),
            ),
            // Before the start, even without the mark, a record is the parent's.
            ordered(
                4,
                line(
                    "2026-11-28T00:00:10.000Z",
                    "turn_context",
                    json!({ "turn_id": "tp", "model": "gpt-parent" }),
                ),
            ),
            ordered(
                5,
                line(
                    "2026-11-28T00:00:11.000Z",
                    "turn_context",
                    json!({ "turn_id": "t1", "model": "gpt-5.5" }),
                ),
            ),
            ordered(
                6,
                message("2026-11-28T00:00:12.000Z", "assistant", "Own reply", false),
            ),
            ordered(
                7,
                usage_record("2026-11-28T00:00:12.000Z", "resp_own", SUB, 50),
            ),
        ];
        let whole = threads_of(chunk(0, &file), None);
        assert_eq!(span_texts(&whole), ["Own reply"]);
        assert_eq!(whole["calls"].as_array().map(Vec::len), Some(1));
        assert_eq!(whole["calls"][0]["model"], "gpt-5.5");
        assert_eq!(whole["threads"][0]["kind"], "worker");
        assert_eq!(whole["threads"][0]["startedAtMs"], 1_795_824_010_000_i64);

        // Split anywhere, the later chunk still knows where the file's own
        // records start.
        let first = threads_of(chunk(0, &file[..4]), None);
        assert_eq!(span_texts(&first), Vec::<String>::new());
        assert_eq!(first["state"]["historyStart"], 5);
        let offset = chunk(0, &file[..4])
            .last()
            .map(|line| line["offset"].as_u64().unwrap() + line["length"].as_u64().unwrap())
            .unwrap();
        let later = threads_of(chunk(offset, &file[4..]), Some(first["state"].clone()));
        assert_eq!(span_texts(&later), ["Own reply"]);

        // A child that did not fork may still be given its parent's messages,
        // marked as inherited.
        let fresh = threads_of(
            chunk(
                0,
                &[
                    subagent_meta(
                        "2026-11-28T00:00:20.000Z",
                        SUB,
                        S,
                        json!({ "thread_spawn": { "parent_thread_id": S, "agent_role": "worker" } }),
                    ),
                    message("2026-11-28T00:00:20.000Z", "user", "Retained prompt", true),
                    message("2026-11-28T00:00:21.000Z", "user", "Child task", false),
                ],
            ),
            None,
        );
        assert_eq!(span_texts(&fresh), ["Child task"]);

        // The session's own file keeps every message it holds.
        let main = scan(&params(
            "sessions",
            chunk(
                0,
                &[
                    line(
                        "2026-11-28T00:00:00.000Z",
                        "session_meta",
                        json!({ "id": S, "session_id": S, "subagent_history_start_ordinal": 5 }),
                    ),
                    ordered(
                        1,
                        message("2026-11-28T00:00:01.000Z", "user", "Main prompt", true),
                    ),
                ],
            ),
            None,
        ))
        .expect("scan");
        assert_eq!(span_texts(&main), ["Main prompt"]);
    }

    fn threads_of(lines: Vec<Value>, state: Option<Value>) -> Value {
        let mut params = params("sessions", lines, state);
        params["threads"] = true.into();
        scan(&params).expect("scan")
    }

    /// The `session_meta` of a reviewer Codex converted from an older format:
    /// a session of its own, with every record marked as inherited.
    fn converted_reviewer(parent: Option<&str>) -> Value {
        let mut meta = json!({ "id": SUB, "session_id": SUB, "cwd": "/w/app",
            "history_mode": "paginated", "subagent_history_start_ordinal": 3,
            "source": { "subagent": { "other": "guardian" } }, "thread_source": "subagent" });
        if let Some(parent) = parent {
            meta["parent_thread_id"] = parent.into();
        }
        ordered(0, line("2026-05-09T00:00:00.000Z", "session_meta", meta))
    }

    fn reviewer_instructions(blocks: &[&str]) -> Value {
        let content: Vec<Value> = blocks
            .iter()
            .map(|text| json!({ "type": "input_text", "text": text }))
            .collect();
        ordered(
            1,
            line(
                "2026-05-09T00:00:01.000Z",
                "response_item",
                json!({ "type": "message", "role": "user", "content": content }),
            ),
        )
    }

    #[test]
    fn a_converted_reviewer_joins_the_session_it_reviewed() {
        let reply = || {
            ordered(
                2,
                message("2026-05-09T00:00:02.000Z", "assistant", "Allowed", false),
            )
        };
        let named = format!("Reviewed Codex session id: {S}\n");
        for file in [
            vec![converted_reviewer(Some(S)), reply()],
            vec![
                converted_reviewer(None),
                reviewer_instructions(&["TRANSCRIPT END\n", &named]),
                reply(),
            ],
        ] {
            let answer = threads_of(chunk(0, &file), None);
            assert_eq!(answer["sessions"], json!([]));
            assert_eq!(
                answer["threads"],
                json!([{ "sessionID": S, "threadID": SUB, "kind": "guardian",
                    "startedAtMs": 1_778_284_800_000_i64,
                    "updatedAtMs": 1_778_284_802_000_i64 }])
            );
            // Its later records are its own as well.
            let later = threads_of(
                chunk(
                    9000,
                    &[usage_record("2026-05-09T00:00:03.000Z", "resp_g", SUB, 5)],
                ),
                Some(answer["state"].clone()),
            );
            assert_eq!(later["calls"][0]["sessionID"], S);
            assert_eq!(later["calls"][0]["threadID"], SUB);
        }

        // The words inside the reviewed conversation name nothing, and a
        // reviewer that names no session stays one.
        let quoted = format!("they wrote: {named}");
        let alone = threads_of(
            chunk(
                0,
                &[converted_reviewer(None), reviewer_instructions(&[&quoted])],
            ),
            None,
        );
        assert_eq!(alone["sessions"][0]["sessionID"], SUB);
        assert_eq!(alone["threads"], json!([]));
    }

    #[test]
    fn a_subagent_file_describes_its_thread_when_asked() {
        const NESTED: &str = "019ac8f2-0000-7000-8000-000000000009";
        // A spawned agent: its role is the kind, the spawning thread its
        // parent. Codex appends the parent's own session_meta after it.
        let spawned = threads_of(
            chunk(
                0,
                &[
                    subagent_meta(
                        "2026-11-28T00:00:00.000Z",
                        NESTED,
                        SUB,
                        json!({ "thread_spawn": { "parent_thread_id": SUB, "depth": 2,
                            "agent_nickname": "Synthetic", "agent_path": "/root/worker",
                            "agent_role": "worker" } }),
                    ),
                    line(
                        "2026-11-28T00:00:00.000Z",
                        "session_meta",
                        json!({ "id": S, "session_id": S, "cwd": "/w/app" }),
                    ),
                    usage_record("2026-11-28T00:00:03.000Z", "resp_n", NESTED, 5),
                ],
            ),
            None,
        );
        assert_eq!(spawned["sessions"], json!([]));
        assert_eq!(
            spawned["threads"],
            json!([{ "sessionID": S, "threadID": NESTED, "parentThreadID": SUB,
                "kind": "worker", "startedAtMs": 1_795_824_000_000_i64,
                "updatedAtMs": 1_795_824_003_000_i64 }])
        );
        assert_eq!(spawned["calls"][0]["threadID"], NESTED);
        assert!(!spawned.to_string().contains("never-read"));
        assert!(!spawned.to_string().contains("Synthetic"));

        // A later chunk only moves the thread's change time.
        let later = threads_of(
            chunk(
                9000,
                &[usage_record(
                    "2026-11-28T00:01:00.000Z",
                    "resp_m",
                    NESTED,
                    5,
                )],
            ),
            Some(spawned["state"].clone()),
        );
        assert_eq!(
            later["threads"],
            json!([{ "sessionID": S, "threadID": NESTED,
                "updatedAtMs": 1_795_824_060_000_i64 }])
        );

        // A reviewer Codex started: `{"other": "guardian"}`. The main thread
        // started it, so it names no parent.
        let guardian = threads_of(
            chunk(
                0,
                &[subagent_meta(
                    "2026-11-28T00:00:00.000Z",
                    SUB,
                    S,
                    json!({ "other": "guardian" }),
                )],
            ),
            None,
        );
        assert_eq!(
            guardian["threads"],
            json!([{ "sessionID": S, "threadID": SUB, "kind": "guardian",
                "startedAtMs": 1_795_824_000_000_i64, "updatedAtMs": 1_795_824_000_000_i64 }])
        );

        // A word names the kind itself; a role that is no label is left out.
        let review = threads_of(
            chunk(
                0,
                &[subagent_meta(
                    "2026-11-28T00:00:00.000Z",
                    SUB,
                    S,
                    json!("review"),
                )],
            ),
            None,
        );
        assert_eq!(review["threads"][0]["kind"], "review");
        let unnamed = threads_of(
            chunk(
                0,
                &[subagent_meta(
                    "2026-11-28T00:00:00.000Z",
                    SUB,
                    S,
                    json!({ "thread_spawn": { "parent_thread_id": S, "agent_role": "two words" } }),
                )],
            ),
            None,
        );
        assert!(unnamed["threads"][0].get("kind").is_none());
        assert!(unnamed["threads"][0].get("parentThreadID").is_none());

        // The main thread's file describes no thread.
        let main = threads_of(chunk(0, &session_lines()), None);
        assert_eq!(main["threads"], json!([]));
        assert_eq!(main["sessions"][0]["sessionID"], S);
    }

    fn task_complete(at: &str, turn: &str, duration: u64, first: Option<u64>) -> Value {
        line(
            at,
            "event_msg",
            json!({ "type": "task_complete", "turn_id": turn, "root_turn_id": turn,
            "started_at": 1_795_824_001_i64, "completed_at": 1_795_824_005_i64,
            "duration_ms": duration, "time_to_first_token_ms": first,
            "last_agent_message": "never-read" }),
        )
    }

    fn range_of(line: &Value) -> Value {
        let start = line["offset"].as_u64().unwrap();
        json!({ "start": start, "end": start + line["length"].as_u64().unwrap() })
    }

    #[test]
    fn each_call_counts_the_tool_calls_recorded_before_its_usage() {
        let at = "2026-11-28T00:00:02.000Z";
        let tool = |kind: &str| {
            line(
                at,
                "response_item",
                json!({ "type": kind, "name": "exec_command", "call_id": "c", "arguments": "{}" }),
            )
        };
        let first = chunk(
            0,
            &[
                session_lines()[0].clone(),
                tool("function_call"),
                tool("custom_tool_call"),
                line(
                    at,
                    "response_item",
                    json!({ "type": "function_call_output", "call_id": "c", "output": "ok" }),
                ),
                // Newer files record the same tool call as an item too.
                item(at, json!({ "type": "CommandExecution", "id": "c" })),
                usage_record(at, "resp_a", S, 100),
                usage_record(at, "resp_b", S, 100),
                tool("tool_search_call"),
            ],
        );
        let end = first
            .last()
            .map(|line| line["offset"].as_u64().unwrap() + line["length"].as_u64().unwrap())
            .unwrap();
        let answer = scan(&params("sessions", first, None)).expect("scan");
        let calls = answer["calls"].as_array().unwrap();
        let uses =
            |key: &str| calls.iter().find(|call| call["key"] == key).unwrap()["toolUses"].clone();
        assert_eq!(uses("resp_a"), 2);
        assert_eq!(uses("resp_b"), 0);
        assert_eq!(answer["state"]["tools"], 1);

        // The response's usage record comes in the next chunk.
        let second = chunk(
            end,
            &[tool("web_search_call"), usage_record(at, "resp_c", S, 100)],
        );
        let answer =
            scan(&params("sessions", second, Some(answer["state"].clone()))).expect("scan");
        assert_eq!(answer["calls"][0]["toolUses"], 2);
        assert!(answer["state"].get("tools").is_none());

        // A turn cut off leaves its tool calls to no call.
        let cut = chunk(
            0,
            &[
                session_lines()[0].clone(),
                tool("function_call"),
                line(
                    at,
                    "event_msg",
                    json!({ "type": "turn_aborted", "turn_id": "t1" }),
                ),
                usage_record(at, "resp_d", S, 100),
            ],
        );
        let answer = scan(&params("sessions", cut, None)).expect("scan");
        assert_eq!(answer["calls"][0]["toolUses"], 0);
        assert!(answer["calls"][0].get("cancelled").is_none());
    }

    #[test]
    fn a_turn_of_one_call_times_the_call() {
        let mut values = session_lines();
        values.push(task_complete(
            "2026-11-28T00:00:05.000Z",
            "t1",
            4000,
            Some(1500),
        ));
        let lines = chunk(0, &values);
        let answer = scan(&params("sessions", lines.clone(), None)).expect("scan");
        let call = &answer["calls"][0];
        assert_eq!(call["key"], "resp_1");
        assert_eq!(call["durationMs"], 4000);
        assert_eq!(call["firstTokenMs"], 1500);
        assert_eq!(call["range"], range_of(&lines[6]));
        assert!(answer["state"].get("turn").is_none());
        assert!(!answer.to_string().contains("never-read"));
    }

    #[test]
    fn a_turn_completed_in_a_later_chunk_reports_its_call_again() {
        let first = scan(&params("sessions", chunk(0, &session_lines()), None)).expect("scan");
        let reported = first["calls"][0].clone();
        assert!(reported.get("durationMs").is_none());
        let turn = &first["state"]["turn"];
        assert_eq!(turn["id"], "t1");
        assert_eq!(turn["calls"], 1);
        assert!(turn["call"].get("range").is_none());

        let lines = chunk(
            9000,
            &[task_complete("2026-11-28T00:00:05.000Z", "t1", 4000, None)],
        );
        let next = scan(&params(
            "sessions",
            lines.clone(),
            Some(first["state"].clone()),
        ))
        .expect("next");
        let mut expected = reported;
        expected["range"] = range_of(&lines[0]);
        expected["durationMs"] = 4000.into();
        assert_eq!(next["calls"], json!([expected]));
        assert!(next["state"].get("turn").is_none());
    }

    #[test]
    fn only_a_completed_turn_of_one_call_is_timed() {
        let base = session_lines();
        let timed = |extra: &[Value]| -> Vec<Value> {
            let mut values = base.clone();
            values.extend_from_slice(extra);
            let answer = scan(&params("sessions", chunk(0, &values), None)).expect("scan");
            answer["calls"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|call| call.get("durationMs").is_some())
                .cloned()
                .collect()
        };
        let complete = task_complete("2026-11-28T00:00:09.000Z", "t1", 4000, Some(1500));
        // A turn of two calls times neither.
        let second = usage_record("2026-11-28T00:00:08.000Z", "resp_2", S, 300);
        assert!(timed(&[second, complete.clone()]).is_empty());
        // A failed turn is not timed.
        let mut failed = complete.clone();
        failed["payload"]["error"] = json!({ "message": "never-read" });
        assert!(timed(&[failed]).is_empty());
        // An aborted turn is over: a later completion is another turn's.
        let aborted = line(
            "2026-11-28T00:00:06.000Z",
            "event_msg",
            json!({ "type": "turn_aborted", "turn_id": "t1", "duration_ms": 2000 }),
        );
        assert!(timed(&[aborted, complete.clone()]).is_empty());
        // Another turn's completion times nothing.
        assert!(timed(&[task_complete("2026-11-28T00:00:09.000Z", "t2", 4000, None)]).is_empty());
        // A first token no sooner than the end is left out.
        let late = task_complete("2026-11-28T00:00:09.000Z", "t1", 4000, Some(4000));
        let calls = timed(&[late]);
        assert_eq!(calls[0]["durationMs"], 4000);
        assert!(calls[0].get("firstTokenMs").is_none());
    }

    #[test]
    fn a_fork_names_the_session_it_came_from() {
        let answer = scan(&params(
            "sessions",
            chunk(
                0,
                &[line(
                    "2026-11-28T00:00:00.000Z",
                    "session_meta",
                    json!({ "id": SUB,
                    "session_id": SUB, "forked_from_id": S, "cwd": "/w" }),
                )],
            ),
            None,
        ))
        .expect("scan");
        assert_eq!(answer["sessions"][0]["sessionID"], SUB);
        assert_eq!(answer["sessions"][0]["parentSessionID"], S);
    }

    #[test]
    fn older_files_record_the_conversation_as_events() {
        let values = [
            line(
                "2026-11-28T00:00:00.000Z",
                "session_meta",
                json!({ "id": S, "cwd": "/w" }),
            ),
            line(
                "2026-11-28T00:00:01.000Z",
                "event_msg",
                json!({ "type": "user_message", "message": "hello" }),
            ),
            line(
                "2026-11-28T00:00:02.000Z",
                "event_msg",
                json!({ "type": "agent_message", "message": "hi" }),
            ),
        ];
        let answer = scan(&params("sessions", chunk(0, &values), None)).expect("scan");
        assert_eq!(answer["spans"].as_array().map(Vec::len), Some(2));
        assert!(answer["sessions"][0].get("titleRange").is_some());
        // Mixed-format files can still append legacy events after completed items.
        let state = json!({ "v": 1, "session": S, "started": true, "titled": true, "items": true });
        let later =
            scan(&params("sessions", chunk(500, &values[1..]), Some(state))).expect("later");
        assert_eq!(later["spans"].as_array().map(Vec::len), Some(2));
    }

    #[test]
    fn refuses_other_sources_and_skips_bad_lines() {
        assert!(scan(&params("projects", Vec::new(), None)).is_err());
        let lines = vec![
            json!({ "offset": 0, "length": 4, "text": "{no" }),
            json!({ "offset": 4, "length": 0, "text": "{}" }),
        ];
        let answer = scan(&params(
            "sessions",
            lines,
            Some(json!({ "v": 9, "session": S })),
        ))
        .expect("scan");
        assert_eq!(answer["sessions"], json!([]));
        assert_eq!(
            answer["state"],
            json!({ "v": 1, "started": false, "titled": false, "items": false })
        );
    }

    #[test]
    fn tool_calls_carry_the_live_details_when_asked() {
        let at = "2026-11-28T10:00:00.000Z";
        let lines = [
            line(at, "response_item", json!({ "type": "function_call", "name": "exec_command",
                "call_id": "c1", "arguments": "{\"cmd\":\"cat main.go\"}" })),
            item(at, json!({ "type": "CommandExecution", "id": "c1",
                "command": ["/bin/zsh", "-lc", "cat main.go"], "status": "completed",
                "parsed_cmd": [{ "type": "read", "cmd": "cat main.go", "path": "/w/main.go" }],
                "aggregated_output": "package main" })),
            line(at, "response_item", json!({ "type": "function_call_output", "call_id": "c1",
                "output": "Chunk ID: a\nWall time: 0.1 seconds\nProcess exited with code 2\nOutput:\nboom" })),
            item(at, json!({ "type": "FileChange", "id": "c2", "status": "completed",
                "changes": { "/w/a.go": { "type": "update", "unified_diff": "@@ -1 +1 @@\n-a\n+b\n" } } })),
            line(at, "response_item", json!({ "type": "function_call", "name": "update_plan",
                "call_id": "c3", "arguments": "{}" })),
            line(at, "response_item", json!({ "type": "function_call_output", "call_id": "c3",
                "output": "Plan updated" })),
        ]
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>();
        let answer = read(
            &json!({ "agentID": "codex", "sourceID": "sessions", "mode": "messages",
            "toolCalls": true, "items": [{ "path": "/p", "lines": lines }] }),
        )
        .expect("messages");
        let mut messages = answer["items"][0]["messages"].as_array().unwrap().clone();
        for message in &mut messages {
            message.as_object_mut().unwrap().remove("atMs");
        }
        assert_eq!(
            messages,
            vec![
                json!({ "role": "tool", "text": "", "toolName": "exec_command", "toolCallID": "c1",
                    "status": "inProgress", "toolKind": "execute", "title": "cat main.go" }),
                json!({ "role": "tool", "text": "package main", "toolName": "shell", "toolCallID": "c1",
                    "status": "completed", "toolKind": "read", "title": "cat main.go",
                    "locations": [{ "path": "/w/main.go" }] }),
                json!({ "role": "tool", "text": "boom", "toolCallID": "c1", "status": "failed" }),
                json!({ "role": "tool", "text": "", "toolName": "apply_patch", "toolCallID": "c2",
                    "status": "completed", "toolKind": "edit", "title": "/w/a.go",
                    "locations": [{ "path": "/w/a.go" }] }),
            ]
        );
        // With `toolCommands`, the call that runs carries its command line.
        let answer = read(
            &json!({ "agentID": "codex", "sourceID": "sessions", "mode": "messages",
            "toolCalls": true, "toolCommands": true, "items": [{ "path": "/p", "lines": lines }] }),
        )
        .expect("messages");
        let messages = answer["items"][0]["messages"].as_array().unwrap();
        assert_eq!(messages[0]["command"], "cat main.go");
        assert!(messages[1].get("command").is_none());
        assert!(messages[3].get("command").is_none());
    }

    #[test]
    fn reads_titles_and_messages() {
        let text =
            |values: &[Value]| -> Vec<String> { values.iter().map(Value::to_string).collect() };
        let lines = text(&session_lines());
        let answer = read(
            &json!({ "agentID": "codex", "sourceID": "sessions", "mode": "titles",
            "items": [
                { "path": "/p", "lines": [lines[2]] },
                { "path": "/p", "lines": text(&[line("2026-11-28T00:00:00.000Z", "event_msg",
                    json!({ "type": "user_message", "message": "old\nstyle" }))]) },
                { "path": "/p", "lines": [] }
            ] }),
        )
        .expect("titles");
        assert_eq!(
            answer,
            json!({ "items": [{ "title": "Fix the build please" }, { "title": "old style" }, {}] })
        );

        let answer = read(
            &json!({ "agentID": "codex", "sourceID": "archived", "mode": "messages",
            "items": [{ "path": "/p", "lines": lines }] }),
        )
        .expect("messages");
        let messages = answer["items"][0]["messages"].as_array().expect("messages");
        let roles: Vec<&Value> = messages.iter().map(|m| &m["role"]).collect();
        assert_eq!(roles, vec!["user", "thought", "tool", "assistant"]);
        assert_eq!(
            messages[2],
            json!({ "role": "tool", "text": "cargo build\nok", "toolName": "shell",
                "atMs": 1_795_824_003_000_i64 })
        );
        assert!(read(
            &json!({ "agentID": "codex", "sourceID": "sessions", "mode": "x", "items": [] })
        )
        .is_err());
    }

    #[test]
    fn a_read_answer_fits_cores_result_bound() {
        // Eight prompts of 200 KiB each hold more than one answer may carry.
        let lines: Vec<String> = (0..8)
            .map(|n| {
                let message = format!("{n}{}", "x".repeat(200 * 1024));
                line(
                    "2026-11-28T00:00:00.000Z",
                    "event_msg",
                    json!({ "type": "user_message", "message": message }),
                )
                .to_string()
            })
            .collect();
        let answer = read(
            &json!({ "agentID": "codex", "sourceID": "sessions", "mode": "messages",
            "items": [{ "path": "/p", "lines": lines }] }),
        )
        .expect("messages");
        assert!(answer.to_string().len() < 1024 * 1024);
        let messages = answer["items"][0]["messages"].as_array().expect("messages");
        assert_eq!(messages.len(), 4);
        for (n, message) in messages.iter().enumerate() {
            assert!(message["text"]
                .as_str()
                .unwrap()
                .starts_with(&n.to_string()));
        }
    }
    #[test]
    fn reads_mixed_records_and_tool_outputs_without_injected_instructions() {
        let values = vec![
            line(
                "2026-11-28T00:00:00Z",
                "event_msg",
                json!({"type":"user_message", "message":"Earlier prompt"}),
            ),
            item(
                "2026-11-28T00:00:01Z",
                json!({"type":"AgentMessage", "id":"a1", "content":[{"text":"Earlier answer"}]}),
            ),
            line(
                "2026-11-28T00:00:01Z",
                "response_item",
                json!({"type":"message", "id":"a1", "role":"assistant", "content":[{"type":"output_text", "text":"Earlier answer"}]}),
            ),
            line(
                "2026-11-28T00:00:02Z",
                "response_item",
                json!({"type":"message", "role":"developer", "content":[{"text":"hidden instruction"}]}),
            ),
            line(
                "2026-11-28T00:00:02Z",
                "response_item",
                json!({"type":"function_call", "name":"exec_command", "call_id":"c1", "arguments":"{\"cmd\":\"cargo test\"}"}),
            ),
            line(
                "2026-11-28T00:00:03Z",
                "response_item",
                json!({"type":"function_call_output", "call_id":"c1", "output":"tests passed"}),
            ),
            line(
                "2026-11-28T00:00:04Z",
                "response_item",
                json!({"type":"message", "role":"assistant", "content":[{"text":"Legacy reply"}]}),
            ),
        ];
        let got = messages(&values, false);
        let texts: Vec<&str> = got.iter().map(|m| m["text"].as_str().unwrap()).collect();
        assert_eq!(
            texts,
            [
                "Earlier prompt",
                "Earlier answer",
                "{\"cmd\":\"cargo test\"}",
                "tests passed",
                "Legacy reply"
            ]
        );
    }

    #[test]
    fn mirror_ids_survive_separate_reads_and_are_only_returned_when_requested() {
        let response = line(
            "2026-11-28T00:00:01Z",
            "response_item",
            json!({
                "type": "message", "role": "user", "content": [{"text": "Earlier question"}],
                "metadata": {"internal_chat_message_metadata_passthrough": {
                    "turn_id": "t1", "content_item_kinds": ["user.text"]
                }}
            }),
        );
        let mirror = item(
            "2026-11-28T00:00:01Z",
            json!({
                "type": "UserMessage", "id": "u1", "content": [{"type": "text", "text": "Earlier question"}]
            }),
        );
        let mut request = json!({"agentID": "codex", "sourceID": "sessions", "mode": "messages",
            "items": [{"path": "/p", "lines": [response.to_string(), mirror.to_string()]}]});
        let old = read(&request).unwrap();
        assert_eq!(old["items"][0]["messages"].as_array().unwrap().len(), 1);
        assert!(old["items"][0]["messages"][0].get("id").is_none());
        request["messageIDs"] = true.into();
        let mut ids = Vec::new();
        for value in [&response, &mirror] {
            request["items"][0]["lines"] = json!([value.to_string()]);
            let answer = read(&request).unwrap();
            ids.push(
                answer["items"][0]["messages"][0]["id"]
                    .as_str()
                    .unwrap()
                    .to_string(),
            );
        }
        assert_eq!(ids[0], ids[1]);
        assert!(!ids[0].is_empty());
        let first = scan(&params(
            "sessions",
            chunk(0, &[session_lines()[0].clone(), response.clone()]),
            None,
        ))
        .unwrap();
        let next = scan(&params(
            "sessions",
            chunk(4000, &[mirror]),
            Some(first["state"].clone()),
        ))
        .unwrap();
        assert_eq!(first["spans"].as_array().unwrap().len(), 1);
        assert_eq!(next["spans"], json!([]));
        let mut injected = response;
        injected["payload"]["metadata"]["internal_chat_message_metadata_passthrough"]
            ["content_item_kinds"] = json!(["environment"]);
        assert!(messages(&[injected], false).is_empty());
    }
}
