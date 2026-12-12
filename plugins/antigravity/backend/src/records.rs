//! Antigravity's local transcripts as Lithe usage records.
//!
//! Reads `~/.gemini/antigravity-cli/brain/<id>/.system_generated/logs/transcript.jsonl`
//! chunks supplied by Core, and optionally enriches each session's `cwd`,
//! `parentSessionID`, and `title` from the sibling `conversation_summaries.db`
//! opened strictly read-only (`SQLITE_OPEN_READ_ONLY` + `PRAGMA query_only = ON`).
//! If the database is absent, locked, or unreadable, scanning degrades cleanly
//! to pure `transcript.jsonl` data.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use lithe_plugin_sdk::{FunctionError, PluginError};
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Map, Value};

use crate::text::{head, label, one_line, timestamp_ms, token};
use crate::usage::Counts;

/// `sessionSources[].id` in plugin.json.
pub const SOURCES: [&str; 1] = ["brain"];
/// `sessionSources[].scan` in plugin.json.
pub const SCAN: &str = "antigravity.sessions.scan";
/// `sessionSources[].read` in plugin.json.
pub const READ: &str = "antigravity.sessions.read";

const MAX_SPAN: usize = 256 * 1024;
const MAX_TEXT: usize = 256 * 1024;
const MAX_MESSAGES_BYTES: usize = 896 * 1024;
const MAX_TITLE: usize = 512;
const MAX_MESSAGES: usize = 2048;
const MAX_TOOL_NAME: usize = 256;
const MAX_CALL_LABEL: usize = 1000;
const MAX_CWD: usize = 4096;
const MAX_TOOL_USES: usize = 1024;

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

fn valid_cwd(cwd: &str) -> bool {
    !cwd.is_empty() && cwd.len() <= MAX_CWD && !cwd.chars().any(char::is_control)
}

#[derive(Default)]
struct State {
    session: String,
    cwd: Option<String>,
    started: Option<i64>,
    updated: Option<i64>,
    parent: Option<String>,
    titled: bool,
    prompt: Option<Range>,
    db_checked: bool,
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
            // Upgrade state written by 0.1.0 (`firstStart`/`firstEnd`) so the
            // next incremental chunk does not re-emit an out-of-chunk titleRange.
            titled: value["titled"].as_bool().unwrap_or(false)
                || range("firstStart", "firstEnd").is_some(),
            prompt: range("promptStart", "promptEnd").filter(|r| r.start < r.end),
            db_checked: value["dbChecked"].as_bool().unwrap_or(false),
        }
    }

    fn save(&self) -> Value {
        let mut state = json!({
            "v": 1,
            "session": self.session,
            "titled": self.titled,
            "dbChecked": self.db_checked,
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
}

#[derive(Default)]
struct Chunk {
    calls: BTreeMap<String, Value>,
    spans: Vec<Value>,
    title_range: Option<Range>,
}

#[derive(Default, Debug, PartialEq, Eq)]
struct DbSummary {
    title: Option<String>,
    cwd: Option<String>,
    parent: Option<String>,
}

fn check(params: &Value) -> Result<(), FunctionError> {
    if params["agentID"] != crate::launch::AGENT {
        return Err(PluginError::new(
            "antigravity.sessions.unknownAgent",
            "This plugin reads only the antigravity agent's sessions.",
        )
        .into());
    }
    if params["sourceID"] != SOURCES[0] {
        return Err(PluginError::new(
            "antigravity.sessions.unknownSource",
            "This plugin has one session source, brain.",
        )
        .into());
    }
    Ok(())
}

/// Extracts `(conversation_id, conversation_summaries.db path)` from a path
/// like `<app_data_dir>/brain/<id>/.system_generated/logs/transcript.jsonl`.
fn session_and_db_from_path(path: &str) -> (Option<String>, Option<PathBuf>) {
    let p = Path::new(path);
    // logs -> .system_generated -> <id> -> brain -> <app_data_dir>
    let Some(logs) = p.parent() else {
        return (None, None);
    };
    let Some(sys) = logs.parent() else {
        return (None, None);
    };
    let Some(conv_dir) = sys.parent() else {
        return (None, None);
    };
    let id = conv_dir
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|s| token(s))
        .map(str::to_string);
    let db = conv_dir
        .parent()
        .and_then(Path::parent)
        .map(|app_dir| app_dir.join("conversation_summaries.db"));
    (id, db)
}

/// Strictly read-only lookup of a conversation's summary metadata.
fn lookup_db_summary(db_path: &Path, session_id: &str) -> Option<DbSummary> {
    if !db_path.is_file() {
        return None;
    }
    let conn = Connection::open_with_flags(
        db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    let _ = conn.busy_timeout(Duration::from_millis(200));
    let _ = conn.execute_batch("PRAGMA query_only = ON;");

    let mut summary = DbSummary::default();
    if let Ok(mut stmt) = conn.prepare(
        "SELECT title, workspace_uris, parent_conversation_id \
         FROM conversation_summaries WHERE conversation_id = ?1 LIMIT 1",
    ) {
        if let Ok((title, workspace_uris, parent)) = stmt.query_row([session_id], |row| {
            Ok((
                row.get::<_, String>(0).unwrap_or_default(),
                row.get::<_, String>(1).unwrap_or_default(),
                row.get::<_, String>(2).unwrap_or_default(),
            ))
        }) {
            let clean_title = one_line(&title);
            if !clean_title.is_empty() {
                summary.title = Some(head(&clean_title, MAX_TITLE).to_string());
            }
            summary.cwd = parse_workspace_uri(&workspace_uris);
            if token(&parent) {
                summary.parent = Some(parent);
            }
        }
    }
    if summary.parent.is_none() {
        if let Ok(mut stmt) = conn.prepare(
            "SELECT parent_id FROM conversation_parents WHERE conversation_id = ?1 LIMIT 1",
        ) {
            if let Ok(parent) = stmt.query_row([session_id], |row| row.get::<_, String>(0)) {
                if token(&parent) {
                    summary.parent = Some(parent);
                }
            }
        }
    }
    Some(summary)
}

/// Extracts a local filesystem path from `workspace_uris` (JSON array or string).
fn parse_workspace_uri(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let candidate = if trimmed.starts_with('[') {
        serde_json::from_str::<Vec<String>>(trimmed)
            .ok()
            .and_then(|mut list| (!list.is_empty()).then(|| list.remove(0)))?
    } else {
        trimmed
            .split([',', '\n'])
            .map(str::trim)
            .find(|s| !s.is_empty())?
            .to_string()
    };
    let path = if let Some(rest) = candidate.strip_prefix("file://") {
        percent_decode(rest)
    } else {
        candidate
    };
    valid_cwd(&path).then_some(path)
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Scans new lines of one `transcript.jsonl` file.
pub fn scan(params: &Value) -> Result<Value, FunctionError> {
    check(params)?;
    let mut state = params.get("state").map(State::load).unwrap_or_default();
    let file_path = params["path"].as_str().unwrap_or_default();
    let (path_id, db_path) = session_and_db_from_path(file_path);

    if state.session.is_empty() {
        if let Some(id) = path_id {
            state.session = id;
        }
    }
    if !state.db_checked && !state.session.is_empty() {
        state.db_checked = true;
        if let Some(db) = db_path.as_deref() {
            if let Some(summary) = lookup_db_summary(db, &state.session) {
                if state.cwd.is_none() {
                    state.cwd = summary.cwd;
                }
                if state.parent.is_none() {
                    state.parent = summary.parent;
                }
            }
        }
    }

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
        let at = value["created_at"].as_str().and_then(timestamp_ms);
        scan_line(&mut state, &mut chunk, &value, at, range);
    }

    if params["promptRanges"] != true {
        for call in chunk.calls.values_mut() {
            if let Some(obj) = call.as_object_mut() {
                obj.remove("promptRange");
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
        if let Some(title_range) = chunk.title_range {
            record.insert("titleRange".into(), title_range.json());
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

/// Extracts the user's text from a `USER_INPUT` content field, unwrapping
/// `<USER_REQUEST>...</USER_REQUEST>` when Antigravity wraps the prompt with
/// metadata tags.
fn user_request_text(content: &str) -> &str {
    let trimmed = content.trim();
    if let Some(after) = trimmed.strip_prefix("<USER_REQUEST>") {
        if let Some(end) = after.find("</USER_REQUEST>") {
            return after[..end].trim();
        }
    }
    trimmed
}

fn scan_line(state: &mut State, chunk: &mut Chunk, value: &Value, at: Option<i64>, range: Range) {
    if let Some(at) = at {
        state.started = Some(state.started.map_or(at, |s| s.min(at)));
        state.updated = Some(state.updated.map_or(at, |u| u.max(at)));
    }
    if state.session.is_empty() {
        return;
    }
    match value["type"].as_str().unwrap_or_default() {
        "USER_INPUT" => {
            let text = user_request_text(value["content"].as_str().unwrap_or_default());
            if text.is_empty() {
                return;
            }
            if !state.titled {
                state.titled = true;
                chunk.title_range = Some(range);
            }
            state.prompt = Some(range);
            push_span(chunk, &state.session, range, at, text);
        }
        "PLANNER_RESPONSE" => {
            let counts = Counts::of_transcript(value);
            if let Some(at) = at.filter(|_| !counts.is_empty()) {
                let key = value["step_index"]
                    .as_u64()
                    .map(|idx| format!("step-{idx}"))
                    .unwrap_or_else(|| format!("line-{}", range.start));
                let mut call = json!({
                    "sessionID": state.session,
                    "key": key,
                    "startedAtMs": at,
                    "tokens": Value::Object(counts.tokens()),
                    "compaction": false,
                    "purpose": if state.parent.is_some() { "subagent" } else { "main" },
                    "range": range.json(),
                });
                if let Some(model) = value["model"].as_str().filter(|m| token(m)) {
                    call["model"] = json!(model);
                }
                if let Some(tools) = value["tool_calls"].as_array() {
                    if !tools.is_empty() {
                        call["toolUses"] = json!(tools.len().min(MAX_TOOL_USES));
                    }
                }
                if value["status"].as_str() == Some("CANCELLED") {
                    call["cancelled"] = json!(true);
                }
                if let Some(prompt) = state.prompt.filter(|p| p.end <= range.end) {
                    call["promptRange"] = prompt.json();
                }
                chunk.calls.insert(key, call);
            }
            if let Some(text) = value["content"].as_str().filter(|s| !s.trim().is_empty()) {
                push_span(chunk, &state.session, range, at, text);
            }
            if let Some(thinking) = value["thinking"].as_str().filter(|s| !s.trim().is_empty()) {
                push_span(chunk, &state.session, range, at, thinking);
            }
        }
        _ => {}
    }
}

fn push_span(chunk: &mut Chunk, session: &str, range: Range, at: Option<i64>, text: &str) {
    let text = head(text, MAX_SPAN);
    if text.trim().is_empty() {
        return;
    }
    let mut span = json!({
        "sessionID": session,
        "range": range.json(),
        "text": text,
    });
    if let Some(at) = at {
        span["atMs"] = json!(at);
    }
    chunk.spans.push(span);
}

/// Answers a `titles` or `messages` read request from Core.
///
/// Core sends `{agentID, sourceID, mode, messageIDs?, toolCalls?, toolCommands?,
/// items: [{path, lines: [string, ...]}]}` and expects `{items: [...]}` with one
/// entry per request item.
pub fn read(params: &Value) -> Result<Value, FunctionError> {
    check(params)?;
    let titles = match params["mode"].as_str() {
        Some("titles") => true,
        Some("messages") => false,
        _ => {
            return Err(PluginError::new(
                "antigravity.sessions.unknownMode",
                "Session read mode must be titles or messages.",
            )
            .into())
        }
    };
    let message_ids = params["messageIDs"] == true;
    let details = params["toolCalls"] == true;
    let commands = details && params["toolCommands"] == true;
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
                .filter_map(|line| serde_json::from_str::<Value>(line).ok())
                .filter(Value::is_object)
                .collect();
            if titles {
                let file_path = item["path"].as_str().unwrap_or_default();
                let (path_id, db_path) = session_and_db_from_path(file_path);
                let db_title = path_id
                    .as_deref()
                    .zip(db_path.as_deref())
                    .and_then(|(id, db)| lookup_db_summary(db, id))
                    .and_then(|s| s.title);
                match db_title.or_else(|| title_from_lines(&lines)) {
                    Some(title) => json!({ "title": title }),
                    None => json!({}),
                }
            } else {
                json!({
                    "messages": messages_from_lines(&lines, message_ids, details, commands)
                })
            }
        })
        .collect();
    Ok(json!({ "items": items }))
}

fn title_from_lines(lines: &[Value]) -> Option<String> {
    for value in lines {
        if value["type"] == "USER_INPUT" {
            if let Some(content) = value["content"].as_str() {
                let text = user_request_text(content);
                let line = one_line(text);
                let line = head(&line, MAX_TITLE).trim_end();
                if !line.is_empty() {
                    return Some(line.to_string());
                }
            }
        }
    }
    None
}

/// Decodes a string field from Antigravity's `tool_calls[].args`, where values
/// are often stored as JSON-encoded strings (e.g. `"\"/path/to/file\""`).
fn arg_str(args: &Value, keys: &[&str]) -> Option<String> {
    let raw = keys.iter().find_map(|key| args.get(*key)?.as_str())?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let decoded = if trimmed.starts_with('"') && trimmed.ends_with('"') && trimmed.len() >= 2 {
        serde_json::from_str::<String>(trimmed).unwrap_or_else(|_| trimmed.to_string())
    } else {
        trimmed.to_string()
    };
    let decoded = decoded.trim().to_string();
    (!decoded.is_empty()).then_some(decoded)
}

fn arg_u64(args: &Value, keys: &[&str]) -> Option<u64> {
    keys.iter().find_map(|key| {
        let value = args.get(*key)?;
        value
            .as_u64()
            .or_else(|| value.as_str()?.trim().parse::<u64>().ok())
    })
}

fn recorded_tool_kind(name: &str) -> &'static str {
    match name {
        "read_file" | "view_file" | "list_dir" | "find_by_name" => "read",
        "edit_file" | "write_file" | "replace_file_content" | "multi_replace_file_content" => {
            "edit"
        }
        "delete_file" => "delete",
        "move_file" => "move",
        "grep_search" | "search_web" | "find_files" => "search",
        "run_command" | "command_status" | "send_command_input" => "execute",
        "read_url_content" | "fetch_url" => "fetch",
        _ => "other",
    }
}

fn recorded_tool_details(
    call_id: String,
    name: &str,
    args: Option<&Value>,
    status: &str,
    commands: bool,
) -> Map<String, Value> {
    let mut call = Map::new();
    call.insert("toolCallID".into(), head(&call_id, MAX_CALL_LABEL).into());
    call.insert("status".into(), status.into());
    let kind = recorded_tool_kind(name);
    call.insert("toolKind".into(), kind.into());

    let summary = args.and_then(|a| arg_str(a, &["toolSummary", "Description"]));
    let command = if kind == "execute" {
        args.and_then(|a| arg_str(a, &["CommandLine", "command", "cmd"]))
    } else {
        None
    };
    let path = args.and_then(|a| arg_str(a, &["Path", "path", "TargetFile", "AbsolutePath"]));
    let query = args.and_then(|a| arg_str(a, &["query", "Query"]));

    let title_source = summary
        .as_deref()
        .or(path.as_deref())
        .or(query.as_deref())
        .or(command.as_deref())
        .unwrap_or(name);
    if let Some(title) = label(title_source, MAX_CALL_LABEL) {
        call.insert("title".into(), title.into());
    }
    if commands {
        if let Some(command) = command {
            let command = head(&command, MAX_TEXT);
            if !command.is_empty() {
                call.insert("command".into(), command.into());
            }
        }
    }
    if let Some(path) = path.and_then(|p| label(&p, MAX_CALL_LABEL)) {
        let mut loc = json!({ "path": path });
        if let Some(line) = args
            .and_then(|a| arg_u64(a, &["StartLine", "startLine", "line"]))
            .filter(|line| *line > 0)
        {
            loc["line"] = json!(line);
        }
        call.insert("locations".into(), json!([loc]));
    }
    call
}

fn messages_from_lines(
    lines: &[Value],
    message_ids: bool,
    details: bool,
    commands: bool,
) -> Vec<Value> {
    let mut messages = Vec::new();
    let mut size = 0usize;
    for (line_idx, value) in lines.iter().enumerate() {
        if messages.len() >= MAX_MESSAGES || size >= MAX_MESSAGES_BYTES {
            break;
        }
        let at = value["created_at"].as_str().and_then(timestamp_ms);
        let step = value["step_index"].as_u64();
        let make_id = |kind: &str| -> Option<String> {
            if !message_ids {
                return None;
            }
            let step = step?;
            let id = format!("step-{step}:{kind}");
            token(&id).then_some(id)
        };
        match value["type"].as_str().unwrap_or_default() {
            "USER_INPUT" => {
                if let Some(content) = value["content"].as_str() {
                    let text = user_request_text(content);
                    push_message(
                        &mut messages,
                        &mut size,
                        "user",
                        None,
                        text,
                        at,
                        make_id("user").as_deref(),
                        None,
                    );
                }
            }
            "PLANNER_RESPONSE" => {
                if let Some(thinking) = value["thinking"].as_str() {
                    push_message(
                        &mut messages,
                        &mut size,
                        "thought",
                        None,
                        thinking,
                        at,
                        make_id("thought").as_deref(),
                        None,
                    );
                }
                if let Some(text) = value["content"].as_str() {
                    push_message(
                        &mut messages,
                        &mut size,
                        "assistant",
                        None,
                        text,
                        at,
                        make_id("assistant").as_deref(),
                        None,
                    );
                }
                if let Some(tools) = value["tool_calls"].as_array() {
                    let status = if value["status"].as_str() == Some("ERROR") {
                        "failed"
                    } else {
                        "completed"
                    };
                    for (tool_idx, tool) in tools.iter().enumerate() {
                        if messages.len() >= MAX_MESSAGES || size >= MAX_MESSAGES_BYTES {
                            break;
                        }
                        let name = tool["name"]
                            .as_str()
                            .map(str::trim)
                            .filter(|name| !name.is_empty())
                            .unwrap_or("tool");
                        let args = tool.get("args").or_else(|| tool.get("arguments"));
                        let text = args.map(Value::to_string).unwrap_or_default();
                        let id = make_id(&format!("tool:{tool_idx}"));
                        let call = details.then(|| {
                            let call_id = step
                                .map(|s| format!("step-{s}-tool-{tool_idx}"))
                                .unwrap_or_else(|| format!("line-{line_idx}-tool-{tool_idx}"));
                            recorded_tool_details(call_id, name, args, status, commands)
                        });
                        push_message(
                            &mut messages,
                            &mut size,
                            "tool",
                            Some(name),
                            &text,
                            at,
                            id.as_deref(),
                            call,
                        );
                    }
                }
            }
            _ => {}
        }
    }
    messages
}

#[allow(clippy::too_many_arguments)]
fn push_message(
    messages: &mut Vec<Value>,
    size: &mut usize,
    role: &str,
    tool: Option<&str>,
    text: &str,
    at: Option<i64>,
    id: Option<&str>,
    call: Option<Map<String, Value>>,
) {
    if (text.trim().is_empty() && call.is_none())
        || messages.len() >= MAX_MESSAGES
        || *size >= MAX_MESSAGES_BYTES
    {
        return;
    }
    let mut message = json!({ "role": role, "text": head(text.trim(), MAX_TEXT) });
    if let Some(tool) = tool.map(str::trim).filter(|name| !name.is_empty()) {
        message["toolName"] = json!(head(tool, MAX_TOOL_NAME));
    }
    if let Some(at) = at {
        message["atMs"] = json!(at);
    }
    if let Some(id) = id.filter(|id| token(id)) {
        message["id"] = json!(id);
    }
    if let Some(call) = call {
        message.as_object_mut().expect("object").extend(call);
    }
    *size += message.to_string().len() + 1;
    if *size <= MAX_MESSAGES_BYTES {
        messages.push(message);
    } else {
        *size = MAX_MESSAGES_BYTES;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicU32, Ordering};

    fn scratch_dir() -> PathBuf {
        static N: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "lithe-agy-records-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).expect("dir");
        dir
    }

    #[test]
    fn enriches_session_from_readonly_sqlite_and_degrades_without_it() {
        let root = scratch_dir();
        let session_id = "bd211e43-ab95-4951-bbfd-17414dcf6c6a";
        let parent_id = "11111111-2222-3333-4444-555555555555";
        let db_path = root.join("conversation_summaries.db");
        {
            let conn = Connection::open(&db_path).expect("create db");
            conn.execute_batch(
                "CREATE TABLE conversation_summaries (
                    conversation_id TEXT PRIMARY KEY,
                    title TEXT NOT NULL DEFAULT '',
                    workspace_uris TEXT NOT NULL DEFAULT '',
                    parent_conversation_id TEXT NOT NULL DEFAULT ''
                 );
                 CREATE TABLE conversation_parents (
                    conversation_id TEXT PRIMARY KEY,
                    parent_id TEXT NOT NULL
                 );",
            )
            .expect("schema");
            conn.execute(
                "INSERT INTO conversation_summaries VALUES (?1, ?2, ?3, ?4)",
                [
                    session_id,
                    "Build Antigravity Plugin",
                    "[\"file:///Users/dev/my%20repo\"]",
                    parent_id,
                ],
            )
            .expect("insert");
        }

        let transcript = root
            .join("brain")
            .join(session_id)
            .join(".system_generated")
            .join("logs")
            .join("transcript.jsonl");
        let l1 = json!({
            "step_index": 0,
            "type": "USER_INPUT",
            "created_at": "2026-12-06T12:17:21Z",
            "content": "hello world"
        })
        .to_string();
        let l2 = json!({
            "step_index": 1,
            "type": "PLANNER_RESPONSE",
            "created_at": "2026-12-06T12:17:22Z",
            "model": "gemini-4-neon-medium",
            "input_tokens": 1000,
            "cache_read_tokens": 200,
            "output_tokens": 50,
            "content": "Hi!",
            "tool_calls": [{"name": "read_file"}]
        })
        .to_string();

        let answer = scan(&json!({
            "agentID": "antigravity",
            "sourceID": "brain",
            "path": transcript.to_string_lossy(),
            "promptRanges": true,
            "lines": [
                { "offset": 0, "length": l1.len() + 1, "text": l1 },
                { "offset": l1.len() + 1, "length": l2.len() + 1, "text": l2 }
            ]
        }))
        .expect("scan");

        assert_eq!(answer["sessions"][0]["sessionID"], session_id);
        assert_eq!(answer["sessions"][0]["cwd"], "/Users/dev/my repo");
        assert_eq!(answer["sessions"][0]["parentSessionID"], parent_id);
        assert_eq!(answer["calls"][0]["model"], "gemini-4-neon-medium");
        assert_eq!(answer["calls"][0]["tokens"]["input"], 1000);
        assert_eq!(answer["calls"][0]["toolUses"], 1);
        assert_eq!(answer["calls"][0]["purpose"], "subagent");

        let titled = read(&json!({
            "agentID": "antigravity",
            "sourceID": "brain",
            "mode": "titles",
            "items": [{
                "path": transcript.to_string_lossy(),
                "lines": [l1]
            }]
        }))
        .expect("read title");
        assert_eq!(titled.as_object().expect("object").len(), 1);
        assert_eq!(titled["items"][0]["title"], "Build Antigravity Plugin");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn read_answers_core_items_envelope_with_string_lines_and_bounds() {
        let user_line = json!({
            "step_index": 0,
            "type": "USER_INPUT",
            "created_at": "2026-12-11T18:16:26Z",
            "content": "<USER_REQUEST>\nFix the session reader\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\nnow\n</ADDITIONAL_METADATA>"
        })
        .to_string();
        let long_tool_name = "x".repeat(400);
        let planner_line = json!({
            "step_index": 1,
            "type": "PLANNER_RESPONSE",
            "created_at": "2026-12-11T18:16:28Z",
            "thinking": "Checking records",
            "content": "Found the bug.",
            "tool_calls": [
                {
                    "name": "run_command",
                    "args": {
                        "CommandLine": "\"cargo test\"",
                        "toolSummary": "\"Run tests\""
                    }
                },
                {
                    "name": long_tool_name,
                    "args": { "k": "v" }
                }
            ]
        })
        .to_string();

        // Titles mode falls back to unwrapped USER_INPUT when no DB exists.
        let titles = read(&json!({
            "agentID": "antigravity",
            "sourceID": "brain",
            "mode": "titles",
            "items": [
                { "path": "/nonexistent/brain/abc/.system_generated/logs/transcript.jsonl", "lines": [user_line.clone()] },
                { "path": "/nonexistent/brain/def/.system_generated/logs/transcript.jsonl", "lines": [] }
            ]
        }))
        .expect("titles");
        assert_eq!(titles.as_object().expect("object").len(), 1);
        let title_items = titles["items"].as_array().expect("items");
        assert_eq!(title_items.len(), 2);
        assert_eq!(title_items[0]["title"], "Fix the session reader");
        assert!(title_items[1].get("title").is_none());

        // Legacy messages mode (without toolCalls / messageIDs / toolCommands)
        // must omit tool detail fields and IDs, and cap toolName at 256 bytes.
        let legacy = read(&json!({
            "agentID": "antigravity",
            "sourceID": "brain",
            "mode": "messages",
            "items": [{
                "path": "/nonexistent/brain/abc/.system_generated/logs/transcript.jsonl",
                "lines": [user_line.clone(), planner_line.clone()]
            }]
        }))
        .expect("legacy messages");
        assert_eq!(legacy.as_object().expect("object").len(), 1);
        let msgs = legacy["items"][0]["messages"].as_array().expect("messages");
        assert_eq!(msgs.len(), 5);
        assert_eq!(msgs[0]["role"], "user");
        assert_eq!(msgs[0]["text"], "Fix the session reader");
        assert_eq!(msgs[1]["role"], "thought");
        assert_eq!(msgs[2]["role"], "assistant");
        assert_eq!(msgs[3]["role"], "tool");
        assert_eq!(msgs[3]["toolName"], "run_command");
        assert!(msgs[3]["text"].as_str().unwrap().contains("cargo test"));
        assert!(msgs[3].get("toolCallID").is_none());
        assert!(msgs[3].get("command").is_none());
        assert!(msgs[0].get("id").is_none());
        assert_eq!(msgs[4]["toolName"].as_str().unwrap().len(), 256);

        // Paged messages mode (with messageIDs, toolCalls, toolCommands) emits
        // IDs and live tool-call details within Core's bounds.
        let paged = read(&json!({
            "agentID": "antigravity",
            "sourceID": "brain",
            "mode": "messages",
            "messageIDs": true,
            "toolCalls": true,
            "toolCommands": true,
            "items": [{
                "path": "/nonexistent/brain/abc/.system_generated/logs/transcript.jsonl",
                "lines": [user_line, planner_line]
            }]
        }))
        .expect("paged messages");
        let pmsgs = paged["items"][0]["messages"].as_array().expect("messages");
        assert_eq!(pmsgs.len(), 5);
        assert!(pmsgs[0]["id"].as_str().is_some_and(|s| !s.is_empty()));
        assert_eq!(pmsgs[3]["toolCallID"], "step-1-tool-0");
        assert_eq!(pmsgs[3]["toolKind"], "execute");
        assert_eq!(pmsgs[3]["title"], "Run tests");
        assert_eq!(pmsgs[3]["command"], "cargo test");
        assert_eq!(pmsgs[3]["status"], "completed");
    }

    #[test]
    fn incremental_scan_omits_prior_title_range_including_v010_state() {
        let sid = "bd211e43-ab95-4951-bbfd-17414dcf6c6a";
        let path = format!(
            "/h/.gemini/antigravity-cli/brain/{sid}/.system_generated/logs/transcript.jsonl"
        );
        let l2 = json!({
            "step_index": 2,
            "type": "USER_INPUT",
            "created_at": "2026-12-06T12:18:00Z",
            "content": "second prompt"
        })
        .to_string();
        // Legacy 0.1.0 state carried firstStart/firstEnd instead of titled.
        let legacy_state = json!({
            "v": 1,
            "session": sid,
            "dbChecked": true,
            "firstStart": 0,
            "firstEnd": 100
        });
        let answer = scan(&json!({
            "agentID": "antigravity",
            "sourceID": "brain",
            "path": path,
            "state": legacy_state,
            "lines": [{ "offset": 500, "length": l2.len() + 1, "text": l2 }]
        }))
        .expect("scan");
        assert!(answer["sessions"][0].get("titleRange").is_none());
        assert_eq!(answer["state"]["titled"], true);
    }
}
