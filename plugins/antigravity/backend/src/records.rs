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

use crate::text::{head, one_line, timestamp_ms, token};
use crate::usage::Counts;

/// `sessionSources[].id` in plugin.json.
pub const SOURCES: [&str; 1] = ["brain"];
/// `sessionSources[].scan` in plugin.json.
pub const SCAN: &str = "antigravity.sessions.scan";
/// `sessionSources[].read` in plugin.json.
pub const READ: &str = "antigravity.sessions.read";

const MAX_TEXT: usize = 1024 * 1024;
const MAX_TITLE: usize = 512;
const MAX_MESSAGES: usize = 2048;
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

#[derive(Default)]
struct State {
    session: String,
    cwd: Option<String>,
    started: Option<i64>,
    updated: Option<i64>,
    parent: Option<String>,
    first_user: Option<Range>,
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
            cwd: value["cwd"].as_str().map(str::to_string),
            started: value["started"].as_i64(),
            updated: value["updated"].as_i64(),
            parent: value["parent"].as_str().map(str::to_string),
            first_user: range("firstStart", "firstEnd"),
            prompt: range("promptStart", "promptEnd").filter(|r| r.start < r.end),
            db_checked: value["dbChecked"].as_bool().unwrap_or(false),
        }
    }

    fn save(&self) -> Value {
        let mut state = json!({
            "v": 1,
            "session": self.session,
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
        if let Some(first) = self.first_user {
            state["firstStart"] = json!(first.start);
            state["firstEnd"] = json!(first.end);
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
    (!path.is_empty()).then_some(path)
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
        if let Some(first) = state.first_user {
            record.insert("titleRange".into(), first.json());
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
        state.started = Some(state.started.map_or(at, |s| s.min(at)));
        state.updated = Some(state.updated.map_or(at, |u| u.max(at)));
    }
    if state.session.is_empty() {
        return;
    }
    match value["type"].as_str().unwrap_or_default() {
        "USER_INPUT" => {
            let text = value["content"].as_str().unwrap_or_default();
            if text.trim().is_empty() {
                return;
            }
            if state.first_user.is_none() {
                state.first_user = Some(range);
            }
            state.prompt = Some(range);
            push_span(chunk, &state.session, range, at, text);
        }
        "PLANNER_RESPONSE" => {
            let counts = Counts::of_transcript(value);
            if !counts.is_empty() {
                let key = value["step_index"]
                    .as_u64()
                    .map(|idx| format!("step-{idx}"))
                    .unwrap_or_else(|| format!("line-{}", range.start));
                let mut call = json!({
                    "sessionID": state.session,
                    "key": key,
                    "tokens": Value::Object(counts.tokens()),
                    "compaction": false,
                    "purpose": if state.parent.is_some() { "subagent" } else { "main" },
                    "range": range.json(),
                });
                if let Some(model) = value["model"].as_str().filter(|m| !m.is_empty()) {
                    call["model"] = json!(model);
                }
                if let Some(at) = at {
                    call["startedAtMs"] = json!(at);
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
    let text = head(text, MAX_TEXT);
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
pub fn read(params: &Value) -> Result<Value, FunctionError> {
    check(params)?;
    let mode = params["mode"].as_str().unwrap_or_default();
    let lines = params["lines"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    match mode {
        "titles" => {
            let file_path = params["path"].as_str().unwrap_or_default();
            let (path_id, db_path) = session_and_db_from_path(file_path);
            let db_title = path_id
                .as_deref()
                .zip(db_path.as_deref())
                .and_then(|(id, db)| lookup_db_summary(db, id))
                .and_then(|s| s.title);
            let title = db_title.or_else(|| title_from_lines(lines));
            let mut answer = Map::new();
            if let Some(title) = title {
                answer.insert("title".into(), title.into());
            }
            Ok(Value::Object(answer))
        }
        "messages" => Ok(json!({ "messages": messages_from_lines(lines) })),
        _ => Err(PluginError::new(
            "antigravity.sessions.unknownMode",
            "Session read mode must be titles or messages.",
        )
        .into()),
    }
}

fn title_from_lines(lines: &[Value]) -> Option<String> {
    for line in lines {
        let Ok(value) = serde_json::from_str::<Value>(line["text"].as_str().unwrap_or_default())
        else {
            continue;
        };
        if value["type"] == "USER_INPUT" {
            if let Some(content) = value["content"].as_str() {
                let line = one_line(content);
                let line = head(&line, MAX_TITLE).trim_end();
                if !line.is_empty() {
                    return Some(line.to_string());
                }
            }
        }
    }
    None
}

fn messages_from_lines(lines: &[Value]) -> Vec<Value> {
    let mut messages = Vec::new();
    for line in lines {
        if messages.len() >= MAX_MESSAGES {
            break;
        }
        let Ok(value) = serde_json::from_str::<Value>(line["text"].as_str().unwrap_or_default())
        else {
            continue;
        };
        let at = value["created_at"].as_str().and_then(timestamp_ms);
        match value["type"].as_str().unwrap_or_default() {
            "USER_INPUT" => {
                if let Some(text) = value["content"].as_str() {
                    push_message(&mut messages, "user", None, text, at);
                }
            }
            "PLANNER_RESPONSE" => {
                if let Some(thinking) = value["thinking"].as_str() {
                    push_message(&mut messages, "thought", None, thinking, at);
                }
                if let Some(text) = value["content"].as_str() {
                    push_message(&mut messages, "assistant", None, text, at);
                }
                if let Some(tools) = value["tool_calls"].as_array() {
                    for tool in tools {
                        if messages.len() >= MAX_MESSAGES {
                            break;
                        }
                        let name = tool["name"].as_str().unwrap_or("tool");
                        let text = tool
                            .get("arguments")
                            .map(Value::to_string)
                            .unwrap_or_default();
                        push_message(&mut messages, "tool", Some(name), &text, at);
                    }
                }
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
    if text.trim().is_empty() || messages.len() >= MAX_MESSAGES {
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
            "path": transcript.to_string_lossy(),
            "lines": [{ "offset": 0, "length": l1.len() + 1, "text": l1 }]
        }))
        .expect("read title");
        assert_eq!(titled["title"], "Build Antigravity Plugin");

        let _ = fs::remove_dir_all(&root);
    }
}
