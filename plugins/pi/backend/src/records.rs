//! Pi's session files as Lithe usage records.
//!
//! A Pi session is JSON Lines: a `session` header, then append-only entries
//! (`message`, `usage`, `compaction`, `session_info`, ...). The header names
//! the CLI's session ID, working directory and parent session; an assistant
//! message carries the model, provider, usage and stop reason of one model
//! call. When Core asks for `promptRanges`, each call but a compaction also
//! names the line of the user's latest prompt before it.
//!
//! Oh My Pi (`omp`) writes the same entries with a few of its own: the file
//! starts with a `title` line it rewrites in place, `title_change` renames the
//! session, and `model_usage` is a call outside the conversation, such as a
//! title's. A subagent has a file of its own in a directory named like its
//! session's file, so its records become a thread of that session. A session
//! forked off another names it (`parentSession`) and is reported with that
//! parent; one that only continues another in a new file (`continuationOf`)
//! is no fork and names none. Pi and Oh My Pi can be told to share one agent
//! directory; each agent then leaves out the other's files.
//!
//! Scanning never reads anything but the lines Core hands over, and the scan state Core stores
//! between chunks is a small JSON object of IDs, times and offsets.

use std::collections::BTreeMap;

use lithe_plugin_sdk::{FunctionError, PluginError};
use serde_json::{json, Map, Value};

use crate::launch::Cli;
use crate::line_range::Range;
use crate::text::{head, one_line, timestamp_ms, token};
use crate::usage::Counts;

/// `sessionSources[].id` of Pi in plugin.json.
pub const SOURCES: [&str; 1] = ["sessions"];
/// `sessionSources[].id` of Oh My Pi in plugin.json: the agent directory, its
/// profiles and the XDG data directory.
pub const OMP_SOURCES: [&str; 3] = ["sessions", "profiles", "xdg"];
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

/// What a scan remembers between chunks of one file.
#[derive(Default)]
struct State {
    /// The session the file's records belong to.
    session: String,
    /// The file's own session ID, when it is a subagent's.
    thread: Option<String>,
    /// The subagent's type.
    kind: Option<String>,
    /// The file is the other CLI's: nothing of it is reported.
    foreign: bool,
    /// The thinking level Oh My Pi set last; its messages do not repeat it.
    effort: Option<String>,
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
        let id = |key: &str| string(value, key).filter(|id| token(id));
        let named =
            value["named"].as_bool().unwrap_or(false) || range("titleStart", "titleEnd").is_some();
        let titled = named
            || value["titled"].as_bool().unwrap_or(false)
            || range("firstStart", "firstEnd").is_some();
        Self {
            session: value["session"].as_str().unwrap_or_default().to_string(),
            thread: id("thread"),
            kind: id("kind"),
            foreign: value["foreign"] == true,
            effort: id("effort"),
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
        for (key, value) in [
            ("parent", &self.parent),
            ("thread", &self.thread),
            ("kind", &self.kind),
            ("effort", &self.effort),
        ] {
            if let Some(value) = value {
                state[key] = json!(value);
            }
        }
        if self.foreign {
            state["foreign"] = json!(true);
        }
        if let Some(prompt) = self.prompt {
            state["promptStart"] = json!(prompt.start);
            state["promptEnd"] = json!(prompt.end);
        }
        state
    }

    /// The purpose a call reports, which Core groups and filters usage by:
    /// `main` for the conversation, `subagent` for a subagent's, `compact` for
    /// a summary made of either (a compaction or the summary of a branch the
    /// user left).
    fn purpose(&self, compaction: bool) -> &'static str {
        match (compaction, &self.thread) {
            (true, _) => "compact",
            (false, Some(_)) => "subagent",
            (false, None) => "main",
        }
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

fn check(params: &Value) -> Result<Cli, FunctionError> {
    let Some(cli) = params["agentID"].as_str().and_then(Cli::of) else {
        return Err(PluginError::new(
            "pi.sessions.unknownAgent",
            "This plugin reads only the pi and omp agents' sessions.",
        )
        .into());
    };
    let sources = match cli {
        Cli::Pi => &SOURCES[..],
        Cli::Omp => &OMP_SOURCES[..],
    };
    if !sources.iter().any(|source| params["sourceID"] == *source) {
        return Err(PluginError::new(
            "pi.sessions.unknownSource",
            "The agent has no such session source.",
        )
        .into());
    }
    Ok(cli)
}

/// Whether the file that starts with `first` is the other CLI's. Oh My Pi
/// starts a file with its title; one without it is Pi's unless it is in Oh My
/// Pi's own directory, where older versions wrote no title line.
fn foreign(cli: Cli, path: &str, first: &Value) -> bool {
    let titled = first["type"] == "title";
    match cli {
        Cli::Pi => titled,
        Cli::Omp => !titled && !path.split(['/', '\\']).any(|part| part == ".omp"),
    }
}

/// The session a subagent's file belongs to: the one that names the outermost
/// directory `<time>_<session>` of `path`.
fn root_session(path: &str) -> Option<String> {
    let (directories, _) = path.rsplit_once(['/', '\\'])?;
    directories.split(['/', '\\']).find_map(|name| {
        let (time, id) = name.rsplit_once('_')?;
        let timed = time.len() >= 20 && time.starts_with(|c: char| c.is_ascii_digit());
        (timed && session_uuid(id)).then(|| id.to_string())
    })
}

/// Answers a scan request with the chunk's records.
pub fn scan(params: &Value) -> Result<Value, FunctionError> {
    let cli = check(params)?;
    let path = params["path"].as_str().unwrap_or_default();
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
        if range.start == 0 {
            state.foreign = foreign(cli, path, &value);
        }
        if state.foreign {
            break;
        }
        let at = string(&value, "timestamp").and_then(|time| timestamp_ms(&time));
        scan_line(&mut state, &mut chunk, &value, at, range);
        if cli == Cli::Omp && value["type"] == "session" && !state.session.is_empty() {
            if let Some(root) = root_session(path).filter(|root| *root != state.session) {
                state.thread = Some(std::mem::replace(&mut state.session, root));
            }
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
    for record in chunk.calls.values_mut() {
        if let Some(thread) = &state.thread {
            record["threadID"] = json!(thread);
        }
    }
    let mut sessions = Vec::new();
    let mut threads = Vec::new();
    if !state.session.is_empty() && token(&state.session) {
        let mut record = Map::new();
        record.insert("sessionID".into(), state.session.clone().into());
        if let Some(started) = state.started {
            record.insert("startedAtMs".into(), started.into());
        }
        if let Some(updated) = state.updated {
            record.insert("updatedAtMs".into(), updated.into());
        }
        if let Some(title) = chunk.title_range {
            record.insert("titleRange".into(), title.json());
        }
        if let Some(thread) = &state.thread {
            record.insert("threadID".into(), thread.as_str().into());
            if let Some(kind) = &state.kind {
                record.insert("kind".into(), kind.as_str().into());
            }
            threads.push(Value::Object(record));
        } else {
            if let Some(cwd) = state.cwd.as_deref().filter(|cwd| valid_cwd(cwd)) {
                record.insert("cwd".into(), cwd.into());
            }
            if let Some(parent) = state.parent.as_deref().filter(|parent| token(parent)) {
                record.insert("parentSessionID".into(), parent.into());
            }
            sessions.push(Value::Object(record));
        }
    }
    let mut answer = json!({
        "sessions": sessions,
        "calls": chunk.calls.into_values().collect::<Vec<_>>(),
        "spans": chunk.spans,
        "state": state.save(),
    });
    // Only a Core that asks takes the threads: an older one refuses the field.
    if cli == Cli::Omp && params["threads"] == true {
        answer["threads"] = threads.into();
    }
    Ok(answer)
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
            // Oh My Pi's title line comes before the header.
            let title = chunk.title_range.filter(|_| state.named);
            state.parent = value["parentSession"]
                .as_str()
                .filter(|_| value["continuationOf"].is_null())
                .and_then(|parent| {
                    if crate::launch::session_id(parent) {
                        Some(parent.to_string())
                    } else {
                        parent_id(parent)
                    }
                })
                .or_else(|| value["parentSessionID"].as_str().map(str::to_string))
                .filter(|parent| token(parent));
            chunk.title_range = title.or_else(|| has_title(value).then_some(range));
            state.named = chunk.title_range.is_some();
            state.titled = state.named;
            state.prompt = None;
        }
        "title" | "title_change" if has_title(value) => {
            state.named = true;
            state.titled = true;
            chunk.title_range = Some(range);
        }
        "session_init" => {
            state.kind = string(value, "agent").filter(|kind| token(kind));
        }
        "thinking_level_change" if value.get("configured").is_some() => {
            state.effort = string(value, "thinkingLevel").filter(|level| token(level));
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
        "usage" | "model_usage" => {
            let Some(usage) = value.get("usage") else {
                return;
            };
            let call = usage_call(state, value, usage, range, at, false);
            if let Some(mut call) = call {
                // What Oh My Pi asked the model for beside the conversation.
                if let Some(purpose) = string(value, "purpose").filter(|name| token(name)) {
                    call["purpose"] = json!(purpose);
                }
                timing(&mut call, value);
                ended(&mut call, value);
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

/// Whether an entry carries a title of the session.
fn has_title(value: &Value) -> bool {
    value["title"]
        .as_str()
        .is_some_and(|title| !title.trim().is_empty())
}

/// A whole number of milliseconds: Pi writes `durationMs`, Oh My Pi `duration`
/// and `ttft` with a fraction.
fn milliseconds(value: &Value) -> Option<u64> {
    let number = value.as_f64().filter(|number| *number > 0.0)?.round();
    (1.0..=1e12).contains(&number).then_some(number as u64)
}

fn duration(value: &Value) -> Option<u64> {
    milliseconds(&value["durationMs"]).or_else(|| milliseconds(&value["duration"]))
}

/// How long the call took: an entry is written when its call ends.
fn timing(call: &mut Value, value: &Value) {
    let Some(duration) = duration(value) else {
        return;
    };
    call["durationMs"] = json!(duration);
    let started = call["startedAtMs"]
        .as_i64()
        .zip(i64::try_from(duration).ok());
    if let Some((ended, duration)) = started {
        call["startedAtMs"] = json!(ended.saturating_sub(duration));
    }
    if let Some(first) = milliseconds(&value["ttft"]).filter(|first| *first <= duration) {
        call["firstTokenMs"] = json!(first);
    }
}

/// How the call ended, when not with a whole reply.
fn ended(call: &mut Value, value: &Value) {
    match value["stopReason"].as_str() {
        Some("error") => call["errorCategory"] = json!("provider"),
        // The user stopped the reply before it finished.
        Some("aborted") => call["cancelled"] = json!(true),
        _ => {}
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
    let at = at?;
    let mut call = json!({
        "sessionID": state.session,
        "key": call_key(value, range),
        "startedAtMs": at,
        "tokens": Value::Object(counts.tokens()),
        "compaction": compaction,
        "purpose": state.purpose(compaction),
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
        .or_else(|| state.effort.clone())
        .filter(|effort| token(effort))
    {
        call["effort"] = json!(effort);
    }
    timing(&mut call, message);
    if let Some(request) = string(message, "responseId").filter(|request| token(request)) {
        call["requestID"] = json!(request);
    }
    ended(&mut call, message);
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
        "purpose": state.purpose(compaction),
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
    session_uuid(id).then(|| id.to_string())
}

fn session_uuid(id: &str) -> bool {
    id.len() >= 16 && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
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
        let name = match value["type"].as_str() {
            Some("session_info") => &value["name"],
            Some("title" | "title_change" | "session") => &value["title"],
            _ => &Value::Null,
        };
        if !name.is_null() {
            if let Some(name) = name.as_str().filter(|name| !name.trim().is_empty()) {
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

    const DIRECTORY: &str =
        "/h/.omp/agent/sessions/-w/2026-12-16T10-00-00-000Z_01a22786-3119-737e-9fe8-5c7e35ab0732";

    /// Lines of an Oh My Pi file at `path`, whose header is `header`.
    fn omp(path: &str, header: Value, entries: &[Value]) -> Value {
        let mut lines = vec![
            json!({ "type": "title", "v": 1, "title": "Old title" }),
            header,
        ];
        lines.extend_from_slice(entries);
        let lines: Vec<Value> = lines
            .into_iter()
            .enumerate()
            .map(|(index, mut value)| {
                value["timestamp"] = json!("2026-12-16T10:00:10.000Z");
                line(index as u64 * 1000, value)
            })
            .collect();
        json!({ "agentID": "omp", "sourceID": "sessions", "path": path, "lines": lines,
            "threads": true })
    }

    fn reply() -> Value {
        json!({ "type": "message", "id": "a1", "message": { "role": "assistant",
            "content": [{ "type": "text", "text": "Done." }], "model": "m1", "provider": "p",
            "usage": { "input": 10, "output": 6, "cacheRead": 5, "cacheWrite": 0,
                "reasoningTokens": 4 },
            "stopReason": "stop", "duration": 2500.4, "ttft": 900.2 } })
    }

    #[test]
    fn an_oh_my_pi_session_keeps_its_title_effort_and_timing() {
        let answer = scan(&omp(
            &format!("{DIRECTORY}.jsonl"),
            json!({ "type": "session", "version": 3, "id": S, "cwd": "/w" }),
            &[
                json!({ "type": "thinking_level_change", "thinkingLevel": "high",
                    "configured": "auto" }),
                reply(),
                json!({ "type": "model_usage", "id": "u1", "purpose": "title", "model": "m2",
                    "provider": "p", "usage": { "input": 3, "output": 1 },
                    "stopReason": "aborted" }),
                json!({ "type": "title_change", "title": "New title" }),
            ],
        ))
        .expect("scan");
        let session = &answer["sessions"][0];
        assert_eq!(session["sessionID"], S);
        assert_eq!(session["titleRange"]["start"], 5000);
        assert_eq!(answer["threads"], json!([]));
        let calls = &answer["calls"];
        assert_eq!(calls[0]["effort"], "high");
        assert_eq!(calls[0]["durationMs"], 2500);
        assert_eq!(calls[0]["firstTokenMs"], 900);
        assert_eq!(calls[0]["tokens"]["reasoning"], 4);
        assert_eq!(calls[0]["purpose"], "main");
        assert_eq!(calls[1]["purpose"], "title");
        assert_eq!(calls[1]["cancelled"], true);
        assert_eq!(
            title(&[json!(r#"{"type":"title_change","title":"New title"}"#)]),
            Some("New title".into())
        );
    }

    #[test]
    fn an_oh_my_pi_subagent_is_a_thread_of_the_session_that_ran_it() {
        // One in the session's directory, and one that subagent started.
        for path in [
            format!("{DIRECTORY}/0-Review.jsonl"),
            format!("{DIRECTORY}/0-Review/1-Explore.jsonl"),
        ] {
            let answer = scan(&omp(
                &path,
                json!({ "type": "session", "version": 3, "cwd": "/w", "forkTrigger": "task",
                    "id": "01a27e76-e8b4-70d9-96c0-14218e364b7e",
                    "parentSession": format!("{DIRECTORY}.jsonl") }),
                &[
                    json!({ "type": "session_init", "agent": "reviewer" }),
                    reply(),
                ],
            ))
            .expect("scan");
            assert_eq!(answer["sessions"], json!([]));
            let thread = &answer["threads"][0];
            assert_eq!(thread["sessionID"], S);
            assert_eq!(thread["threadID"], "01a27e76-e8b4-70d9-96c0-14218e364b7e");
            assert_eq!(thread["kind"], "reviewer");
            assert_eq!(answer["calls"][0]["sessionID"], S);
            assert_eq!(answer["calls"][0]["threadID"], thread["threadID"]);
            assert_eq!(answer["calls"][0]["purpose"], "subagent");
        }
    }

    #[test]
    fn a_fork_names_its_parent_and_a_continued_session_does_not() {
        let forked = |continued: Option<&str>| {
            let mut header = json!({ "type": "session", "version": 3, "cwd": "/w",
                "id": "01a27e76-e8b4-70d9-96c0-14218e364b7e", "parentSession": S });
            if let Some(continued) = continued {
                header["continuationOf"] = json!(continued);
            }
            let path = "/h/.omp/agent/sessions/-w/2026-12-16T10-00-00-000Z_01a27e76-e8b4-70d9-96c0-14218e364b7e.jsonl";
            scan(&omp(path, header, &[reply()])).expect("scan")["sessions"][0].clone()
        };
        assert_eq!(forked(None)["parentSessionID"], S);
        assert!(forked(Some(S)).get("parentSessionID").is_none());
    }

    #[test]
    fn each_agent_leaves_out_the_files_of_the_other_in_a_shared_directory() {
        let mut params = omp(
            &format!("/shared/sessions/-w/2026-12-16T10-00-00-000Z_{S}.jsonl"),
            json!({ "type": "session", "version": 3, "id": S, "cwd": "/w" }),
            &[reply()],
        );
        assert_eq!(scan(&params).expect("scan")["calls"][0]["sessionID"], S);
        params["agentID"] = json!("pi");
        let left_out = scan(&params).expect("scan");
        assert_eq!(left_out["sessions"], json!([]));
        assert_eq!(left_out["calls"], json!([]));
        // The next chunk of the file is left out too.
        params["state"] = left_out["state"].clone();
        params["lines"] = json!([line(9000, reply())]);
        assert_eq!(scan(&params).expect("scan")["calls"], json!([]));

        let mut own = params_of_pi_in_a_shared_directory();
        own["agentID"] = json!("omp");
        assert_eq!(scan(&own).expect("scan")["sessions"], json!([]));
    }

    fn params_of_pi_in_a_shared_directory() -> Value {
        let mut params = params(session(), None);
        params["path"] = json!("/shared/sessions/p/s.jsonl");
        params
    }
}
