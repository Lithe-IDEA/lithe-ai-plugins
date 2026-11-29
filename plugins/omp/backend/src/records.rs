//! Omp's session files as Lithe usage records.
//!
//! An OMP session is JSON Lines: a fixed 256-byte `title` slot, a `session`
//! header, then append-only entries (`message`, `usage`, `model_usage`,
//! `title_change`, `compaction`, ...). The header names the CLI's session ID,
//! working directory and parent session; an assistant message carries the
//! model, provider, usage and stop reason of one model call. Scanning never reads anything but the lines Core hands over, and the
//! scan state Core stores between chunks is a small JSON object.

use std::collections::BTreeMap;

use lithe_plugin_sdk::{FunctionError, PluginError};
use serde_json::{json, Map, Value};

use crate::text::{head, one_line, timestamp_ms, token};
use crate::usage::Counts;

/// `sessionSources[].id` in plugin.json.
pub const SOURCES: [&str; 1] = ["sessions"];
/// `sessionSources[].scan` in plugin.json.
pub const SCAN: &str = "omp.sessions.scan";
/// `sessionSources[].read` in plugin.json.
pub const READ: &str = "omp.sessions.read";
/// Longest text of one span or message (contract limit).
const MAX_TEXT: usize = 1024 * 1024;
/// Longest title the read function answers.
const MAX_TITLE: usize = 512;
/// Most messages one read answers.
const MAX_MESSAGES: usize = 2048;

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
    title: Option<Range>,
    first_user: Option<Range>,
}

impl State {
    fn load(value: &Value) -> Self {
        let range = |start: &str, end: &str| {
            Some(Range {
                start: value[start].as_u64()?,
                end: value[end].as_u64()?,
            })
        };
        Self {
            session: value["session"].as_str().unwrap_or_default().to_string(),
            cwd: value["cwd"].as_str().map(str::to_string),
            started: value["started"].as_i64(),
            updated: value["updated"].as_i64(),
            parent: value["parent"].as_str().map(str::to_string),
            title: range("titleStart", "titleEnd"),
            first_user: range("firstStart", "firstEnd"),
        }
    }

    fn save(&self) -> Value {
        let mut state = json!({
            "v": 1,
            "session": self.session,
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
        if let Some(title) = self.title {
            state["titleStart"] = json!(title.start);
            state["titleEnd"] = json!(title.end);
        }
        if let Some(first) = self.first_user {
            state["firstStart"] = json!(first.start);
            state["firstEnd"] = json!(first.end);
        }
        state
    }

    fn title_range(&self) -> Option<Range> {
        self.title.or(self.first_user)
    }
}

/// The records of one chunk.
#[derive(Default)]
struct Chunk {
    calls: BTreeMap<String, Value>,
    spans: Vec<Value>,
}

fn check(params: &Value) -> Result<(), FunctionError> {
    if params["agentID"] != crate::launch::AGENT {
        return Err(PluginError::new(
            "omp.sessions.unknownAgent",
            "This plugin reads only the omp agent's sessions.",
        )
        .into());
    }
    if params["sourceID"] != SOURCES[0] {
        return Err(PluginError::new(
            "omp.sessions.unknownSource",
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
    let mut sessions = Vec::new();
    if !state.session.is_empty() {
        let mut record = Map::new();
        record.insert("sessionID".into(), state.session.clone().into());
        if let Some(cwd) = &state.cwd {
            record.insert("cwd".into(), cwd.clone().into());
        }
        if let Some(started) = state.started {
            record.insert("startedAtMs".into(), started.into());
        }
        if let Some(updated) = state.updated {
            record.insert("updatedAtMs".into(), updated.into());
        }
        if let Some(parent) = &state.parent {
            record.insert("parentSessionID".into(), parent.clone().into());
        }
        if let Some(title) = state.title_range() {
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
        "title" => {
            state.title = value["title"]
                .as_str()
                .filter(|title| !title.trim().is_empty())
                .map(|_| range);
        }
        "session" => {
            let Some(id) = string(value, "id").filter(|id| token(id)) else {
                return;
            };
            state.session = id;
            state.cwd = string(value, "cwd");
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
                .or_else(|| value["parentSessionID"].as_str().map(str::to_string));
            if value["title"]
                .as_str()
                .is_some_and(|title| !title.trim().is_empty())
            {
                state.title = Some(range);
            }
            state.first_user = None;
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
                    if state.first_user.is_none() {
                        state.first_user = Some(range);
                    }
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
        "usage" | "model_usage" => {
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
        "session_info" | "title_change" => {
            let title = if value["type"] == "title_change" {
                value["title"].as_str()
            } else {
                value["name"].as_str()
            };
            if title.is_some_and(|title| !title.trim().is_empty()) {
                state.title = Some(range);
            } else {
                state.title = None;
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

/// A call's duration: Pi's `durationMs`, or Omp's fractional `duration`.
fn duration_ms(value: &Value) -> Option<u64> {
    value["durationMs"]
        .as_u64()
        .or_else(|| {
            value["duration"]
                .as_f64()
                .filter(|duration| *duration > 0.0)
                .map(|duration| duration.round() as u64)
        })
        .filter(|duration| *duration > 0)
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
    let duration = duration_ms(message);
    let started = at.map(|at| {
        i64::try_from(duration.unwrap_or(0))
            .map(|duration| at.saturating_sub(duration))
            .unwrap_or(at)
    });
    let mut call = json!({
        "sessionID": state.session,
        "key": call_key(value, range),
        "tokens": Value::Object(counts.tokens()),
        "compaction": compaction,
        "range": range.json(),
    });
    if let Some(model) = assistant_model(message) {
        call["model"] = json!(model);
    }
    if let Some(requested) = string(message, "model") {
        call["requestedModel"] = json!(requested);
    }
    if let Some(provider) = string(message, "provider") {
        call["provider"] = json!(provider);
    }
    if let Some(effort) =
        string(message, "thinkingLevel").or_else(|| string(message, "providerThinkingLevel"))
    {
        call["effort"] = json!(effort);
    }
    if let Some(started) = started {
        call["startedAtMs"] = json!(started);
    }
    if let Some(duration) = duration.filter(|duration| *duration > 0) {
        call["durationMs"] = json!(duration);
    }
    if let Some(request) = string(message, "responseId") {
        call["requestID"] = json!(request);
    }
    if message["stopReason"] == "error" {
        call["errorCategory"] = json!("provider");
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
    let mut call = json!({
        "sessionID": state.session,
        "key": call_key(value, range),
        "tokens": Value::Object(counts.tokens()),
        "compaction": compaction,
        "range": range.json(),
    });
    if let Some(model) = string(value, "model") {
        call["model"] = json!(model);
    }
    if let Some(provider) = string(value, "provider") {
        call["provider"] = json!(provider);
    }
    if let Some(effort) = string(value, "thinkingLevel") {
        call["effort"] = json!(effort);
    }
    let duration = duration_ms(value);
    if let Some(started) = at.map(|at| {
        i64::try_from(duration.unwrap_or(0))
            .map(|duration| at.saturating_sub(duration))
            .unwrap_or(at)
    }) {
        call["startedAtMs"] = json!(started);
    }
    if let Some(duration) = duration {
        call["durationMs"] = json!(duration);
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
    let mut named = None;
    let mut first = None;
    for line in lines {
        let Ok(value) = serde_json::from_str::<Value>(line["text"].as_str().unwrap_or_default())
        else {
            continue;
        };
        let candidate = match value["type"].as_str() {
            Some("title" | "title_change") => value["title"].as_str(),
            Some("session_info") => value["name"].as_str(),
            Some("session") => value["title"].as_str(),
            _ => None,
        };
        if let Some(candidate) = candidate {
            named = if candidate.trim().is_empty() {
                None
            } else {
                Some(head(one_line(candidate).as_str(), MAX_TITLE).to_string())
            };
        }
        if value["type"] == "message" && value["message"]["role"] == "user" && first.is_none() {
            let text = content_text(&value["message"]);
            if !text.trim().is_empty() {
                first = Some(head(one_line(&text).as_str(), MAX_TITLE).to_string());
            }
        }
    }
    named.or(first)
}

/// The conversation of the lines, as much of it as one read answers.
fn messages(lines: &[Value]) -> Vec<Value> {
    let mut messages = Vec::new();
    for line in lines {
        if messages.len() >= MAX_MESSAGES {
            break;
        }
        let Ok(value) = serde_json::from_str::<Value>(line["text"].as_str().unwrap_or_default())
        else {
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
                push_message(&mut messages, "assistant", None, summary, at);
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
                push_message(&mut messages, "user", None, &text, at);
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
                                push_message(&mut messages, "assistant", None, text, at);
                            }
                        }
                        "thinking" => {
                            if block["redacted"] != true {
                                if let Some(text) = block["thinking"].as_str() {
                                    push_message(&mut messages, "thought", None, text, at);
                                }
                            }
                        }
                        "toolCall" => {
                            let name = block["name"].as_str().unwrap_or("tool");
                            let text = block["arguments"].to_string();
                            push_message(&mut messages, "tool", Some(name), &text, at);
                        }
                        _ => {}
                    }
                }
            }
            "toolResult" => {
                let text = content_text(message);
                let name = message["toolName"].as_str();
                push_message(&mut messages, "tool", name, &text, at);
            }
            "bashExecution" => {
                let mut text = string(message, "command").unwrap_or_default();
                if let Some(output) = string(message, "output") {
                    text.push('\n');
                    text.push_str(&output);
                }
                push_message(&mut messages, "tool", Some("bash"), &text, at);
            }
            _ => {}
        }
    }
    messages
}

fn push_message(
    messages: &mut Vec<Value>,
    role: &str,
    tool: Option<&str>,
    text: &str,
    at: Option<i64>,
) {
    if text.trim().is_empty() {
        return;
    }
    let mut message = json!({ "role": role, "text": head(text, MAX_TEXT) });
    if let Some(tool) = tool {
        message["toolName"] = json!(head(tool, 1024));
    }
    if let Some(at) = at {
        message["atMs"] = json!(at);
    }
    messages.push(message);
}

/// Answers a read request with titles or messages.
pub fn read(params: &Value) -> Result<Value, FunctionError> {
    check(params)?;
    let mode = match params["mode"].as_str() {
        Some("titles") => "titles",
        Some("messages") => "messages",
        _ => {
            return Err(PluginError::new(
                "omp.sessions.unknownMode",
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
        let mut params = json!({ "agentID": "omp", "sourceID": "sessions",
            "path": "/h/.omp/agent/sessions/p/s.jsonl", "lines": lines });
        if let Some(state) = state {
            params["state"] = state;
        }
        params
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
    fn the_title_slot_is_the_session_title() {
        let title = line(
            0,
            json!({ "type": "title", "v": 1, "title": "Fix the build",
                "updatedAt": "2026-11-28T00:00:00.000Z", "pad": "" }),
        );
        let header = line(
            100,
            json!({ "type": "session", "version": 3, "id": S,
                "timestamp": "2026-11-28T00:00:00.000Z", "cwd": "/w" }),
        );
        let user = line(
            200,
            json!({ "type": "message", "id": "u1",
                "timestamp": "2026-11-28T00:00:01.000Z",
                "message": { "role": "user", "content": [
                    { "type": "text", "text": "Hello" } ] } }),
        );
        let lines = vec![title, header, user];
        let answer = scan(&params(lines.clone(), None)).expect("scan");
        assert_eq!(answer["sessions"][0]["titleRange"]["start"], 0);
        let read = read(&json!({ "agentID": "omp", "sourceID": "sessions",
            "mode": "titles", "items": [{ "path": "/p", "lines": lines }] }))
        .expect("title");
        assert_eq!(read["items"][0]["title"], "Fix the build");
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
        let lines = session();
        let answer = read(
            &json!({ "agentID": "omp", "sourceID": "sessions", "mode": "titles",
            "items": [{ "path": "/p", "lines": lines }] }),
        )
        .expect("titles");
        assert_eq!(answer["items"][0]["title"], "Build fixes");
        let answer = read(&json!({ "agentID": "omp", "sourceID": "sessions",
            "mode": "messages", "items": [{ "path": "/p", "lines": session() }] }))
        .expect("messages");
        let messages = answer["items"][0]["messages"].as_array().expect("messages");
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[1]["role"], "assistant");
        assert_eq!(messages[1]["text"], "Done.");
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
