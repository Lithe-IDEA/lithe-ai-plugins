//! Pi's session files as Lithe usage records.
//!
//! A Pi session is JSON Lines: a `session` header, then append-only entries
//! (`message`, `usage`, `compaction`, `session_info`, ...). The header names
//! the CLI's session ID, working directory and parent session; an assistant
//! message carries the model, provider, usage and stop reason of one model
//! call. When Core asks for `promptRanges`, each call but a compaction also
//! names the line of the user's latest prompt before it. Scanning never reads
//! anything but the lines Core hands over, and the scan state Core stores
//! between chunks is a small JSON object of IDs, times and offsets.

use std::collections::BTreeMap;

use lithe_plugin_sdk::{FunctionError, PluginError};
use serde_json::{json, Map, Value};

use crate::text::{head, one_line, timestamp_ms, token};
use crate::usage::Counts;

/// `sessionSources[].id` in plugin.json.
pub const SOURCES: [&str; 1] = ["sessions"];
/// `sessionSources[].scan` in plugin.json.
pub const SCAN: &str = "pi.sessions.scan";
/// `sessionSources[].read` in plugin.json.
pub const READ: &str = "pi.sessions.read";
/// Longest text of one span (contract limit).
const MAX_TEXT: usize = 256 * 1024;
/// Encoded size of all the messages of one read, fitting Core's 1 MiB RPC limit.
const MAX_MESSAGES_BYTES: usize = 896 * 1024;
/// Longest title the read function answers.
const MAX_TITLE: usize = 512;
/// Most messages one read answers.
const MAX_MESSAGES: usize = 2048;
/// Longest tool name Core accepts.
const MAX_TOOL_NAME: usize = 256;
/// Longest working directory Core accepts.
const MAX_CWD: usize = 4096;

fn valid_cwd(cwd: &str) -> bool {
    !cwd.is_empty() && cwd.len() <= MAX_CWD && !cwd.chars().any(char::is_control)
}

fn string(value: &Value, key: &str) -> Option<String> {
    value[key].as_str().map(str::to_string)
}

/// A line's byte range in its file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Range {
    start: u64,
    end: u64,
}

impl Range {
    fn of(line: &Value) -> Option<Self> {
        let start = line["offset"].as_u64()?;
        let end = start.checked_add(line["length"].as_u64()?)?;
        (start < end).then_some(Self { start, end })
    }

    fn json(self) -> Value {
        json!({ "start": self.start, "end": self.end })
    }
}

/// What a scan remembers between chunks of one file.
#[derive(Default)]
struct State {
    session: String,
    cwd: Option<String>,
    started: Option<i64>,
    updated: Option<i64>,
    parent: Option<String>,
    named: bool,
    titled: bool,
    /// The user's latest prompt.
    prompt: Option<Range>,
}

impl State {
    fn load(value: &Value) -> Self {
        let range = |start: &str, end: &str| {
            Some(Range {
                start: value[start].as_u64()?,
                end: value[end].as_u64()?,
            })
        };
        let named =
            value["named"].as_bool().unwrap_or(false) || range("titleStart", "titleEnd").is_some();
        let titled = named
            || value["titled"].as_bool().unwrap_or(false)
            || range("firstStart", "firstEnd").is_some();
        Self {
            session: value["session"].as_str().unwrap_or_default().to_string(),
            cwd: value["cwd"]
                .as_str()
                .filter(|cwd| valid_cwd(cwd))
                .map(str::to_string),
            started: value["started"].as_i64(),
            updated: value["updated"].as_i64(),
            parent: value["parent"]
                .as_str()
                .filter(|parent| token(parent))
                .map(str::to_string),
            named,
            titled,
            prompt: range("promptStart", "promptEnd").filter(|prompt| prompt.start < prompt.end),
        }
    }

    fn save(&self) -> Value {
        let mut state = json!({
            "v": 1,
            "session": self.session,
            "named": self.named,
            "titled": self.titled,
        });
        if let Some(cwd) = &self.cwd {
            state["cwd"] = json!(cwd);
        }
        if let Some(started) = self.started {
            state["started"] = json!(started);
        }
        if let Some(updated) = self.updated {
            state["updated"] = json!(updated);
        }
        if let Some(parent) = &self.parent {
            state["parent"] = json!(parent);
        }
        if let Some(prompt) = self.prompt {
            state["promptStart"] = json!(prompt.start);
            state["promptEnd"] = json!(prompt.end);
        }
        state
    }

    /// Names in `call`, the model call at `range`, the user's latest prompt
    /// before it.
    fn name_prompt(&self, call: &mut Value, range: Range) {
        if let Some(prompt) = self.prompt.filter(|prompt| prompt.end <= range.end) {
            call["promptRange"] = prompt.json();
        }
    }
}

/// The records of one chunk.
#[derive(Default)]
struct Chunk {
    calls: BTreeMap<String, Value>,
    spans: Vec<Value>,
    title_range: Option<Range>,
}

fn check(params: &Value) -> Result<(), FunctionError> {
    if params["agentID"] != crate::launch::AGENT {
        return Err(PluginError::new(
            "pi.sessions.unknownAgent",
            "This plugin reads only the pi agent's sessions.",
        )
        .into());
    }
    if params["sourceID"] != SOURCES[0] {
        return Err(PluginError::new(
            "pi.sessions.unknownSource",
            "This plugin has one session source, sessions.",
        )
        .into());
    }
    Ok(())
}

/// Answers a scan request with the chunk's records.
pub fn scan(params: &Value) -> Result<Value, FunctionError> {
    check(params)?;
    let mut state = params.get("state").map(State::load).unwrap_or_default();
    let mut chunk = Chunk::default();
    let lines = params["lines"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    for line in lines {
        let Some(range) = Range::of(line) else {
            continue;
        };
        let Ok(value @ Value::Object(_)) =
            serde_json::from_str::<Value>(line["text"].as_str().unwrap_or_default())
        else {
            continue;
        };
        let at = string(&value, "timestamp").and_then(|time| timestamp_ms(&time));
        scan_line(&mut state, &mut chunk, &value, at, range);
    }
    // Only a Core that asks takes the prompts: an older one refuses the field.
    if params["promptRanges"] != true {
        for call in chunk.calls.values_mut() {
            if let Some(call) = call.as_object_mut() {
                call.remove("promptRange");
            }
        }
    }
    let mut sessions = Vec::new();
    if !state.session.is_empty() && token(&state.session) {
        let mut record = Map::new();
        record.insert("sessionID".into(), state.session.clone().into());
        if let Some(cwd) = state.cwd.as_deref().filter(|cwd| valid_cwd(cwd)) {
            record.insert("cwd".into(), cwd.into());
        }
        if let Some(started) = state.started {
            record.insert("startedAtMs".into(), started.into());
        }
        if let Some(updated) = state.updated {
            record.insert("updatedAtMs".into(), updated.into());
        }
        if let Some(parent) = state.parent.as_deref().filter(|parent| token(parent)) {
            record.insert("parentSessionID".into(), parent.into());
        }
        if let Some(title) = chunk.title_range {
            record.insert("titleRange".into(), title.json());
        }
        sessions.push(Value::Object(record));
    }
    Ok(json!({
        "sessions": sessions,
        "calls": chunk.calls.into_values().collect::<Vec<_>>(),
        "spans": chunk.spans,
        "state": state.save(),
    }))
}

fn scan_line(state: &mut State, chunk: &mut Chunk, value: &Value, at: Option<i64>, range: Range) {
    if let Some(at) = at {
        state.updated = Some(state.updated.map_or(at, |known| known.max(at)));
    }
    match value["type"].as_str().unwrap_or_default() {
        "session" => {
            let Some(id) = string(value, "id").filter(|id| token(id)) else {
                return;
            };
            state.session = id;
            state.cwd = string(value, "cwd").filter(|cwd| valid_cwd(cwd));
            state.started = at;
            state.updated = at;
            state.parent = value["parentSession"]
                .as_str()
                .and_then(|parent| {
                    if crate::launch::session_id(parent) {
                        Some(parent.to_string())
                    } else {
                        parent_id(parent)
                    }
                })
                .or_else(|| value["parentSessionID"].as_str().map(str::to_string))
                .filter(|parent| token(parent));
            state.named = false;
            state.titled = false;
            state.prompt = None;
            chunk.title_range = None;
        }
        "message" => {
            let Some(message) = value.get("message").filter(|message| message.is_object()) else {
                return;
            };
            match message["role"].as_str().unwrap_or_default() {
                "user" => {
                    let text = content_text(message);
                    if text.trim().is_empty() {
                        return;
                    }
                    if !state.named && !state.titled {
                        state.titled = true;
                        chunk.title_range = Some(range);
                    }
                    state.prompt = Some(range);
                    span(chunk, state, range, at, &text);
                }
                "assistant" => {
                    let call = call_of(state, value, message, range, at, false);
                    if let Some(call) = call {
                        chunk.calls.insert(call_key(value, range), call);
                    }
                    for block in message["content"]
                        .as_array()
                        .map(Vec::as_slice)
                        .unwrap_or(&[])
                    {
                        if block["type"] == "text" {
                            if let Some(text) =
                                block["text"].as_str().filter(|text| !text.is_empty())
                            {
                                span(chunk, state, range, at, text);
                            }
                        } else if block["type"] == "thinking" && block["redacted"] != true {
                            if let Some(text) =
                                block["thinking"].as_str().filter(|text| !text.is_empty())
                            {
                                span(chunk, state, range, at, text);
                            }
                        }
                    }
                }
                "toolResult" => {}
                _ => {}
            }
        }
        "usage" => {
            let Some(usage) = value.get("usage") else {
                return;
            };
            let call = usage_call(state, value, usage, range, at, false);
            if let Some(call) = call {
                chunk.calls.insert(call_key(value, range), call);
            }
        }
        "compaction" | "branch_summary" => {
            if let Some(summary) = value["summary"]
                .as_str()
                .filter(|summary| !summary.is_empty())
            {
                span(chunk, state, range, at, summary);
            }
            let usage = value
                .get("usage")
                .or_else(|| value.get("result").and_then(|r| r.get("usage")));
            if let Some(usage) = usage {
                let call = usage_call(state, value, usage, range, at, true);
                if let Some(call) = call {
                    chunk.calls.insert(call_key(value, range), call);
                }
            }
        }
        "custom_message" => {
            if value["display"] != false {
                let text = content_text(value);
                span(chunk, state, range, at, &text);
            }
        }
        "session_info" => {
            if value["name"]
                .as_str()
                .is_some_and(|name| !name.trim().is_empty())
            {
                state.named = true;
                state.titled = true;
                chunk.title_range = Some(range);
            } else {
                state.named = false;
            }
        }
        _ => {}
    }
}

fn call_key(value: &Value, range: Range) -> String {
    string(value, "id")
        .or_else(|| string(&value["message"], "responseId"))
        .or_else(|| string(&value["message"], "id"))
        .filter(|key| token(key))
        .unwrap_or_else(|| format!("call-{}", range.start))
}

fn assistant_model(message: &Value) -> Option<String> {
    string(message, "responseModel").or_else(|| string(message, "model"))
}

/// Most tool calls Core takes for one model call.
const MAX_TOOL_USES: usize = 1_000_000;

/// The purpose a call reports, which Core groups and filters usage by: `main`
/// for the conversation, `compact` for a summary Pi made of it (a compaction
/// or the summary of a branch the user left). Pi has no subagents.
fn purpose(compaction: bool) -> &'static str {
    if compaction {
        "compact"
    } else {
        "main"
    }
}

fn call_of(
    state: &State,
    value: &Value,
    message: &Value,
    range: Range,
    at: Option<i64>,
    compaction: bool,
) -> Option<Value> {
    let usage = message.get("usage")?;
    let counts = Counts::of(usage);
    if !counts.reported() {
        return None;
    }
    let duration = message["durationMs"].as_u64();
    let started = at.map(|at| {
        i64::try_from(duration.unwrap_or(0))
            .map(|duration| at.saturating_sub(duration))
            .unwrap_or(at)
    })?;
    let mut call = json!({
        "sessionID": state.session,
        "key": call_key(value, range),
        "startedAtMs": started,
        "tokens": Value::Object(counts.tokens()),
        "compaction": compaction,
        "purpose": purpose(compaction),
        "range": range.json(),
    });
    if let Some(model) = assistant_model(message).filter(|model| token(model)) {
        call["model"] = json!(model);
    }
    if let Some(requested) = string(message, "model").filter(|requested| token(requested)) {
        call["requestedModel"] = json!(requested);
    }
    if let Some(provider) = string(message, "provider").filter(|provider| token(provider)) {
        call["provider"] = json!(provider);
    }
    if let Some(effort) = string(message, "thinkingLevel")
        .or_else(|| string(message, "providerThinkingLevel"))
        .filter(|effort| token(effort))
    {
        call["effort"] = json!(effort);
    }
    if let Some(duration) = duration.filter(|duration| *duration > 0) {
        call["durationMs"] = json!(duration);
    }
    if let Some(request) = string(message, "responseId").filter(|request| token(request)) {
        call["requestID"] = json!(request);
    }
    match message["stopReason"].as_str() {
        Some("error") => call["errorCategory"] = json!("provider"),
        // The user stopped the reply before it finished.
        Some("aborted") => call["cancelled"] = json!(true),
        _ => {}
    }
    if let Some(blocks) = message["content"].as_array() {
        let asked = blocks
            .iter()
            .filter(|block| block["type"] == "toolCall")
            .count();
        call["toolUses"] = json!(asked.min(MAX_TOOL_USES));
    }
    if !compaction {
        state.name_prompt(&mut call, range);
    }
    Some(call)
}

fn usage_call(
    state: &State,
    value: &Value,
    usage: &Value,
    range: Range,
    at: Option<i64>,
    compaction: bool,
) -> Option<Value> {
    let counts = Counts::of(usage);
    if !counts.reported() {
        return None;
    }
    let at = at?;
    let mut call = json!({
        "sessionID": state.session,
        "key": call_key(value, range),
        "startedAtMs": at,
        "tokens": Value::Object(counts.tokens()),
        "compaction": compaction,
        "purpose": purpose(compaction),
        "range": range.json(),
    });
    if let Some(model) = string(value, "model").filter(|model| token(model)) {
        call["model"] = json!(model);
    }
    if let Some(provider) = string(value, "provider").filter(|provider| token(provider)) {
        call["provider"] = json!(provider);
    }
    if let Some(effort) = string(value, "thinkingLevel").filter(|effort| token(effort)) {
        call["effort"] = json!(effort);
    }
    if !compaction {
        state.name_prompt(&mut call, range);
    }
    Some(call)
}

fn span(chunk: &mut Chunk, state: &State, range: Range, at: Option<i64>, text: &str) {
    if state.session.is_empty() {
        return;
    }
    let text = head(text, MAX_TEXT);
    if text.trim().is_empty() {
        return;
    }
    let mut span = json!({
        "sessionID": state.session,
        "range": range.json(),
        "text": text,
    });
    if let Some(at) = at {
        span["atMs"] = json!(at);
    }
    chunk.spans.push(span);
}

fn content_text(message: &Value) -> String {
    message["content"]
        .as_array()
        .map(|blocks| {
            blocks
                .iter()
                .filter_map(|block| {
                    (block["type"] == "text")
                        .then(|| block["text"].as_str())
                        .flatten()
                })
                .collect::<Vec<_>>()
                .join(
                    "
",
                )
        })
        .or_else(|| message["content"].as_str().map(str::to_string))
        .unwrap_or_default()
}

/// The session ID in a parent session path: the UUID after the timestamp.
fn parent_id(path: &str) -> Option<String> {
    let name = path.rsplit(['/', '\\']).next()?;
    let name = name.strip_suffix(".jsonl")?;
    let id = name.rsplit('_').next()?;
    (id.len() >= 16 && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-'))
        .then(|| id.to_string())
}

/// The title a title range holds: the session's name, else its first prompt.
fn title(lines: &[Value]) -> Option<String> {
    let mut first = None;
    for line in lines {
        let Some(raw) = line.as_str() else {
            continue;
        };
        let Ok(value) = serde_json::from_str::<Value>(raw) else {
            continue;
        };
        if value["type"] == "session_info" {
            if let Some(name) = value["name"]
                .as_str()
                .filter(|name| !name.trim().is_empty())
            {
                return Some(head(one_line(name).as_str(), MAX_TITLE).to_string());
            }
        }
        if value["type"] == "message" && value["message"]["role"] == "user" && first.is_none() {
            let text = content_text(&value["message"]);
            if !text.trim().is_empty() {
                first = Some(head(one_line(&text).as_str(), MAX_TITLE).to_string());
            }
        }
    }
    first
}

/// The conversation of the lines, as much of it as one read answers.
fn messages(lines: &[Value]) -> Vec<Value> {
    let mut messages = Vec::new();
    let mut size = 0usize;
    for line in lines {
        if messages.len() >= MAX_MESSAGES || size >= MAX_MESSAGES_BYTES {
            break;
        }
        let Some(raw) = line.as_str() else {
            continue;
        };
        let Ok(value) = serde_json::from_str::<Value>(raw) else {
            continue;
        };
        if matches!(
            value["type"].as_str(),
            Some("compaction" | "branch_summary")
        ) {
            if let Some(summary) = value["summary"]
                .as_str()
                .filter(|summary| !summary.is_empty())
            {
                let at = string(&value, "timestamp").and_then(|time| timestamp_ms(&time));
                push_message(&mut messages, &mut size, "assistant", None, summary, at);
            }
            continue;
        }
        if value["type"] != "message" {
            continue;
        }
        let message = &value["message"];
        let at = message["timestamp"]
            .as_i64()
            .or_else(|| string(&value, "timestamp").and_then(|time| timestamp_ms(&time)));
        match message["role"].as_str().unwrap_or_default() {
            "user" => {
                let text = content_text(message);
                push_message(&mut messages, &mut size, "user", None, &text, at);
            }
            "assistant" => {
                for block in message["content"]
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or(&[])
                {
                    match block["type"].as_str().unwrap_or_default() {
                        "text" => {
                            if let Some(text) = block["text"].as_str() {
                                push_message(&mut messages, &mut size, "assistant", None, text, at);
                            }
                        }
                        "thinking" => {
                            if block["redacted"] != true {
                                if let Some(text) = block["thinking"].as_str() {
                                    push_message(
                                        &mut messages,
                                        &mut size,
                                        "thought",
                                        None,
                                        text,
                                        at,
                                    );
                                }
                            }
                        }
                        "toolCall" => {
                            let name = block["name"].as_str().unwrap_or("tool");
                            let text = block["arguments"].to_string();
                            push_message(&mut messages, &mut size, "tool", Some(name), &text, at);
                        }
                        _ => {}
                    }
                }
            }
            "toolResult" => {
                let text = content_text(message);
                let name = message["toolName"].as_str();
                push_message(&mut messages, &mut size, "tool", name, &text, at);
            }
            "bashExecution" => {
                let mut text = string(message, "command").unwrap_or_default();
                if let Some(output) = string(message, "output") {
                    text.push('\n');
                    text.push_str(&output);
                }
                push_message(&mut messages, &mut size, "tool", Some("bash"), &text, at);
            }
            _ => {}
        }
    }
    messages
}

fn push_message(
    messages: &mut Vec<Value>,
    size: &mut usize,
    role: &str,
    tool: Option<&str>,
    text: &str,
    at: Option<i64>,
) {
    if text.trim().is_empty() || messages.len() >= MAX_MESSAGES || *size >= MAX_MESSAGES_BYTES {
        return;
    }
    let mut message = json!({ "role": role, "text": head(text, MAX_TEXT) });
    if let Some(tool) = tool.map(str::trim).filter(|name| !name.is_empty()) {
        message["toolName"] = json!(head(tool, MAX_TOOL_NAME));
    }
    if let Some(at) = at {
        message["atMs"] = json!(at);
    }
    *size += message.to_string().len() + 1;
    if *size <= MAX_MESSAGES_BYTES {
        messages.push(message);
    } else {
        *size = MAX_MESSAGES_BYTES;
    }
}

/// Answers a read request with titles or messages.
pub fn read(params: &Value) -> Result<Value, FunctionError> {
    check(params)?;
    let mode = match params["mode"].as_str() {
        Some("titles") => "titles",
        Some("messages") => "messages",
        _ => {
            return Err(PluginError::new(
                "pi.sessions.unknownMode",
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
            let lines = item["lines"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default();
            if mode == "titles" {
                match title(lines) {
                    Some(title) => json!({ "title": title }),
                    None => json!({}),
                }
            } else {
                json!({ "messages": messages(lines) })
            }
        })
        .collect();
    Ok(json!({ "items": items }))
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: &str = "01a22786-3119-737e-9fe8-5c7e35ab0732";

    fn line(offset: u64, value: Value) -> Value {
        let text = value.to_string();
        json!({ "offset": offset, "length": text.len(), "text": text })
    }

    fn session() -> Vec<Value> {
        vec![
            line(
                0,
                json!({ "type": "session", "version": 3, "id": S,
                "timestamp": "2026-11-28T00:00:00.000Z", "cwd": "/w" }),
            ),
            line(
                100,
                json!({ "type": "message", "id": "u1",
                "timestamp": "2026-11-28T00:00:01.000Z",
                "message": { "role": "user", "content": [{ "type": "text", "text": "Fix the build" }],
                    "timestamp": 1795824001000u64 } }),
            ),
            line(
                200,
                json!({ "type": "message", "id": "a1",
                "timestamp": "2026-11-28T00:00:02.000Z",
                "message": { "role": "assistant", "content": [{ "type": "text", "text": "Done." }],
                    "model": "m1", "provider": "p", "responseId": "r1",
                    "usage": { "input": 10, "output": 2, "cacheRead": 5, "cacheWrite": 0 },
                    "stopReason": "stop", "durationMs": 1000, "timestamp": 1795824002000u64 } }),
            ),
            line(
                300,
                json!({ "type": "session_info", "id": "i1",
                "timestamp": "2026-11-28T00:00:03.000Z", "name": "Build fixes" }),
            ),
        ]
    }

    fn params(lines: Vec<Value>, state: Option<Value>) -> Value {
        let mut params = json!({ "agentID": "pi", "sourceID": "sessions",
            "path": "/h/.pi/agent/sessions/p/s.jsonl", "lines": lines });
        if let Some(state) = state {
            params["state"] = state;
        }
        params
    }

    #[test]
    fn scan_names_the_prompt_of_each_call_only_when_asked() {
        let lines = session();
        let prompt = json!({ "start": 100, "end": 100 + lines[1]["length"].as_u64().unwrap() });
        let mut asked = params(lines.clone(), None);
        asked["promptRanges"] = true.into();
        let answer = scan(&asked).expect("scan");
        assert_eq!(answer["calls"][0]["promptRange"], prompt);
        assert!(!answer["state"].to_string().contains("Fix the build"));
        // An older Core does not ask, and refuses the field.
        let plain = scan(&params(lines, None)).expect("plain");
        assert!(plain["calls"][0].get("promptRange").is_none());

        // A later chunk's call names the prompt the state kept; a compaction
        // names none.
        let later = vec![
            line(
                1000,
                json!({ "type": "message", "id": "a2",
                "timestamp": "2026-11-28T00:01:00.000Z",
                "message": { "role": "assistant", "content": [],
                    "usage": { "input": 4, "output": 1 }, "stopReason": "stop" } }),
            ),
            line(
                1200,
                json!({ "type": "compaction", "id": "c1",
                "timestamp": "2026-11-28T00:02:00.000Z", "summary": "Earlier work",
                "usage": { "input": 40, "output": 8 } }),
            ),
        ];
        let mut next = params(later, Some(answer["state"].clone()));
        next["promptRanges"] = true.into();
        let next = scan(&next).expect("next");
        let call = |key: &str| {
            next["calls"]
                .as_array()
                .unwrap()
                .iter()
                .find(|call| call["key"] == key)
                .cloned()
                .expect("call")
        };
        assert_eq!(call("a2")["promptRange"], prompt);
        assert!(call("c1").get("promptRange").is_none());
        // The conversation and the summary Pi made of it are told apart.
        assert_eq!(call("a2")["purpose"], "main");
        assert_eq!(call("c1")["purpose"], "compact");
    }

    #[test]
    fn scan_reports_the_session_its_calls_and_its_spans() {
        let lines = session();
        let answer = scan(&params(lines.clone(), None)).expect("scan");
        let session = &answer["sessions"][0];
        assert_eq!(session["sessionID"], S);
        assert_eq!(session["cwd"], "/w");
        assert_eq!(
            session["titleRange"],
            json!({ "start": 300,
            "end": 300 + lines[3]["length"].as_u64().unwrap() })
        );
        let call = &answer["calls"][0];
        assert_eq!(call["key"], "a1");
        assert_eq!(call["model"], "m1");
        assert_eq!(call["tokens"]["cacheRead"], 5);
        assert_eq!(call["durationMs"], 1000);
        assert_eq!(answer["spans"].as_array().unwrap().len(), 2);
        assert_eq!(answer["state"]["session"], S);
    }

    #[test]
    fn scan_counts_tool_calls_and_marks_a_stopped_reply_cancelled() {
        let reply = |at: u64, id: &str, stop: &str, content: Value| {
            line(
                at,
                json!({ "type": "message", "id": id, "timestamp": "2026-11-28T00:00:02.000Z",
                "message": { "role": "assistant", "content": content,
                    "usage": { "input": 4, "output": 1 }, "stopReason": stop } }),
            )
        };
        let tool = json!({ "type": "toolCall", "id": "t", "name": "read", "arguments": {} });
        let mut lines = session();
        lines.extend([
            reply(
                1000,
                "a2",
                "toolUse",
                json!([{ "type": "text", "text": "Reading" }, tool, tool]),
            ),
            reply(
                1200,
                "a3",
                "aborted",
                json!([{ "type": "text", "text": "Half" }]),
            ),
            reply(1400, "a4", "error", json!([])),
        ]);
        let answer = scan(&params(lines, None)).expect("scan");
        let call = |key: &str| {
            answer["calls"]
                .as_array()
                .unwrap()
                .iter()
                .find(|call| call["key"] == key)
                .cloned()
                .expect("call")
        };
        assert_eq!(call("a1")["toolUses"], 0);
        assert_eq!(call("a2")["toolUses"], 2);
        assert_eq!(call("a3")["cancelled"], true);
        assert!(call("a3").get("errorCategory").is_none());
        assert_eq!(call("a4")["errorCategory"], "provider");
        assert!(call("a4").get("cancelled").is_none());
        for key in ["a1", "a2"] {
            assert!(call(key).get("cancelled").is_none());
        }
    }

    #[test]
    fn a_later_chunk_keeps_the_state() {
        let first = scan(&params(session(), None)).expect("first");
        let state = first["state"].clone();
        let next = vec![line(
            400,
            json!({ "type": "message", "id": "u2",
            "timestamp": "2026-11-28T00:00:04.000Z",
            "message": { "role": "user", "content": [{ "type": "text", "text": "Thanks" }] } }),
        )];
        let answer = scan(&params(next, Some(state))).expect("next");
        assert_eq!(answer["sessions"][0]["sessionID"], S);
        assert_eq!(answer["spans"][0]["text"], "Thanks");
    }

    #[test]
    fn reads_titles_and_messages() {
        let lines: Vec<Value> = session()
            .into_iter()
            .map(|entry| entry["text"].clone())
            .collect();
        let answer = read(
            &json!({ "agentID": "pi", "sourceID": "sessions", "mode": "titles",
            "items": [{ "path": "/p", "lines": lines.clone() }] }),
        )
        .expect("titles");
        assert_eq!(answer["items"][0]["title"], "Build fixes");
        let answer = read(&json!({ "agentID": "pi", "sourceID": "sessions",
            "mode": "messages", "items": [{ "path": "/p", "lines": lines }] }))
        .expect("messages");
        let messages = answer["items"][0]["messages"].as_array().expect("messages");
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[1]["role"], "assistant");
        assert_eq!(messages[1]["text"], "Done.");

        let long_tool = "t".repeat(400);
        let tool_line = json!({
            "type": "message",
            "id": "a2",
            "timestamp": "2026-11-28T00:00:04.000Z",
            "message": {
                "role": "assistant",
                "content": [{ "type": "toolCall", "id": "tc1", "name": long_tool, "arguments": { "a": 1 } }]
            }
        })
        .to_string();
        let answer = read(&json!({
            "agentID": "pi",
            "sourceID": "sessions",
            "mode": "messages",
            "items": [{ "path": "/p", "lines": [tool_line] }]
        }))
        .expect("tool message");
        let tool_msgs = answer["items"][0]["messages"].as_array().expect("messages");
        assert_eq!(tool_msgs.len(), 1);
        assert_eq!(tool_msgs[0]["toolName"].as_str().unwrap().len(), 256);
    }

    /// Pi keeps no thread other than the session's own: its subagents are
    /// extensions running other `pi` processes, a branch of the session tree
    /// is the same conversation, and a usage entry an extension appends
    /// names no thread. So threads are never reported, even when asked, and
    /// a usage entry stays a call of the session.
    #[test]
    fn no_thread_is_reported_when_threads_are_asked_for() {
        let mut lines = session();
        lines.push(line(
            400,
            json!({ "type": "usage", "id": "x1", "parentId": "a1",
                "timestamp": "2026-11-28T00:00:05.000Z", "kind": "subagent",
                "note": "explorer", "provider": "p", "model": "m2",
                "usage": { "input": 4, "output": 1, "cacheRead": 0, "cacheWrite": 0 } }),
        ));
        let mut asked = params(lines, None);
        asked["threads"] = json!(true);
        let answer = scan(&asked).expect("scan");
        assert!(answer.get("threads").is_none());
        let calls = answer["calls"].as_array().expect("calls");
        assert_eq!(calls.len(), 2);
        assert!(calls.iter().all(|call| call.get("threadID").is_none()));
    }

    #[test]
    fn a_parent_path_names_the_parent_session() {
        assert_eq!(
            parent_id("/h/2026-11-28T00-00-00-000Z_01a22786-3119-737e-9fe8-5c7e35ab0732.jsonl"),
            Some(S.to_string())
        );
        assert_eq!(parent_id("/h/not-a-session.jsonl"), None);
    }
}
