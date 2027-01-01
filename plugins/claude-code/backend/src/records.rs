//! `claude.sessions.scan` and `claude.sessions.read`: Claude Code's session
//! files as Lithe session records.
//!
//! Claude Code writes one JSON object per line to
//! `projects/<directory>/<session>.jsonl`, and a subagent's conversation to
//! `projects/<directory>/<session>/subagents/agent-<id>.jsonl`. Each content
//! block of an API response is its own `assistant` line, all with the
//! message's ID and its usage so far, so the last line of a message is its
//! call. A subagent's calls belong to the session that ran it, as a thread.
//!
//! When Core asks for `threads`, the files describe the subagents too
//! (Claude Code 2.1.335):
//!
//! - Every line of a subagent's file carries its `agentId`. The file's times
//!   are the thread's, and its first prompt, before any reply, is what the
//!   thread was asked to do: the `prompt` of the `Agent` call that started
//!   it. A forked agent starts from a `fork-context-ref` line instead and has
//!   no prompt of its own, so no title.
//! - The tool result of the call that started a subagent is a `user` line
//!   whose `toolUseResult.agentId` names it. In a subagent's file that line
//!   also carries the running agent's `agentId`, which is then the new
//!   thread's parent. The kind is `toolUseResult.agentType` when the CLI
//!   wrote it, else the `subagent_type` the `Agent` (formerly `Task`) call
//!   asked for. Without either the kind is left out: the CLI's default type
//!   depends on its version.
//!
//! A session forked off another (`--fork-session`, `/branch`) starts with a
//! copy of the other's lines under its own `sessionId`. A copied `assistant`
//! line keeps the session that asked for it in `requestSessionId`: that is
//! the parent the fork reports (Claude Code 2.1.355).
//!
//! When Core asks for `promptRanges`, each call also names the line of the
//! user's latest prompt in its session before it: a `user` line of the user's
//! own words, never a tool result, a line the CLI wrote for itself or a
//! compaction summary. Claude Code does not mark where a turn ends, so the
//! prompt holds until the next one, or until a slash command the user runs,
//! whose calls name none.
//!
//! Scanning never reads anything but the lines Core hands over, and the
//! state it keeps between chunks holds only session, thread and tool call
//! IDs, subagent types and the offsets of the latest prompt.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use lithe_plugin_sdk::{FunctionError, PluginError};
use serde_json::{json, Map, Value};

use crate::elsewhere;
use crate::launch::AGENT;
use crate::line_range::Range;
use crate::text::{head, timestamp_ms, token};
use crate::translate::{tool_result_details, tool_title, tool_use_details};
use crate::usage;

/// `agents[].sessionSources[].id` in plugin.json of the config folder the CLI
/// uses; `elsewhere::SOURCES` are the others.
pub const SOURCE: &str = "projects";

/// Session IDs a file's state remembers per list.
const MAX_STATE_SESSIONS: usize = 128;
/// Longest session ID the state remembers. Claude Code's are 36-byte UUIDs;
/// four full lists of the longest stay well under Core's 64 KiB of state.
const MAX_STATE_ID: usize = 64;
/// `Agent` calls whose result the state still waits for, to learn the
/// subagent type of the agent it names. With the four lists above, a full
/// list of the longest IDs and types stays under Core's 64 KiB of state.
const MAX_PENDING_KINDS: usize = 64;

/// Most tool calls Core takes for one model call.
const MAX_TOOL_USES: u64 = 1_000_000;

/// The line Claude Code writes when the user stops a reply.
const INTERRUPTED: &str = "[Request interrupted by user]";
/// The tools that start a subagent: `Agent`, called `Task` before.
const AGENT_TOOLS: &[&str] = &["Agent", "Task"];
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

/// User text the CLI writes for itself: command echoes, their output,
/// reminders and the note that the user stopped a reply, which are neither
/// titles nor the user's words.
const GENERATED: &[&str] = &[
    "<command-",
    "<local-command-",
    "<system-reminder>",
    "[Request interrupted by user",
];

fn check_source(params: &Value) -> Result<(), FunctionError> {
    let source = string(params, "sourceID").unwrap_or_default();
    if params["agentID"] == AGENT && (source == SOURCE || elsewhere::SOURCES.contains(&source)) {
        return Ok(());
    }
    Err(PluginError::new(
        "claude.sessions.unknownSource",
        "This plugin reads only Claude Code's session files.",
    )
    .into())
}

/// A subagent's file: `…/subagents/agent-<id>.jsonl`.
fn is_subagent_file(path: &str) -> bool {
    let path = Path::new(path);
    let named = path
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with("agent-"));
    let parent = path
        .parent()
        .and_then(Path::file_name)
        .is_some_and(|name| name == "subagents");
    named && parent
}

/// The directory Claude Code keeps a project's sessions and memory in, under
/// `projects/`: the project's path with every character but an ASCII letter
/// or digit replaced by `-`.
pub(crate) fn project_key(path: &str) -> String {
    path.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

fn string<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn token_of<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    string(value, key).filter(|value| token(value))
}

/// The user's own words in a `user` line, or `None` for a tool result, a
/// line the CLI wrote for itself or one without text.
fn prompt_text(line: &Value) -> Option<String> {
    user_text(line).filter(|text| !GENERATED.iter().any(|prefix| text.starts_with(prefix)))
}

/// Whether a `user` line echoes a slash command the user ran: the command
/// begins a turn whose prompt the CLI writes for itself.
fn command_echo(line: &Value) -> bool {
    user_text(line).is_some_and(|text| text.starts_with("<command-"))
}

/// The text of a `user` line, or `None` for a tool result, a line the CLI
/// marks as its own or one without text.
fn user_text(line: &Value) -> Option<String> {
    if line["isMeta"] == true || line["isCompactSummary"] == true {
        return None;
    }
    let text = match &line["message"]["content"] {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => {
            if blocks.iter().any(|block| block["type"] == "tool_result") {
                return None;
            }
            blocks
                .iter()
                .filter(|block| block["type"] == "text")
                .filter_map(|block| string(block, "text"))
                .collect::<Vec<_>>()
                .join("\n")
        }
        _ => return None,
    };
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

/// The tool calls an assistant line asks for.
fn tool_uses(line: &Value) -> u64 {
    line["message"]["content"].as_array().map_or(0, |blocks| {
        blocks
            .iter()
            .filter(|block| block["type"] == "tool_use")
            .count() as u64
    })
}

/// The text blocks of an assistant line, joined.
fn assistant_text(line: &Value) -> String {
    line["message"]["content"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter(|block| block["type"] == "text")
        .filter_map(|block| string(block, "text"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// What a file's scans remember, so a later chunk does not overwrite it: the
/// sessions whose start and title were already reported, those the user
/// named, whose name no generated title replaces, and those whose working
/// directory is the project Claude Code keeps the file in.
///
/// In a subagent's file, `started` and `titled` hold the file's thread: its
/// start was reported, and its title was reported or can no longer come.
/// `kinds` holds the `Agent` calls of either kind of file whose result has
/// not come yet, with the subagent type each asked for, `prompt` the
/// session and line of the file's latest prompt, and `tools` the file's
/// latest message with the tool calls its lines asked for so far: Claude
/// Code writes each block of a message on a line of its own, and the lines
/// of a message still being written can fall in the next chunk.
#[derive(Default)]
struct State {
    started: BTreeSet<String>,
    titled: BTreeSet<String>,
    named: BTreeSet<String>,
    homed: BTreeSet<String>,
    kinds: Vec<(String, String)>,
    prompt: Option<(String, Range)>,
    tools: Option<(String, u64)>,
}

impl State {
    fn load(value: &Value) -> Self {
        let list = |key: &str| -> BTreeSet<String> {
            value[key]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default()
                .iter()
                .filter_map(Value::as_str)
                .filter(|id| Self::fits(id))
                .take(MAX_STATE_SESSIONS)
                .map(str::to_string)
                .collect()
        };
        if value["v"] != 1 {
            return Self::default();
        }
        let kinds = value["kinds"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .filter_map(|pair| match pair.as_array().map(Vec::as_slice) {
                Some([Value::String(call), Value::String(kind)])
                    if Self::fits(call) && Self::fits(kind) =>
                {
                    Some((call.clone(), kind.clone()))
                }
                _ => None,
            })
            .take(MAX_PENDING_KINDS)
            .collect();
        let prompt = &value["prompt"];
        let prompt = string(prompt, "session")
            .filter(|session| Self::fits(session))
            .zip(Range::load(prompt))
            .map(|(session, range)| (session.to_string(), range));
        let tools = &value["tools"];
        let tools = string(tools, "call")
            .filter(|call| Self::fits(call))
            .zip(
                tools["count"]
                    .as_u64()
                    .filter(|count| *count <= MAX_TOOL_USES),
            )
            .map(|(call, count)| (call.to_string(), count));
        Self {
            started: list("started"),
            titled: list("titled"),
            named: list("named"),
            homed: list("homed"),
            kinds,
            prompt,
            tools,
        }
    }

    fn save(&self) -> Value {
        let mut state = json!({ "v": 1, "started": self.started, "titled": self.titled,
            "named": self.named, "homed": self.homed });
        if !self.kinds.is_empty() {
            state["kinds"] = json!(self.kinds);
        }
        if let Some((session, range)) = &self.prompt {
            state["prompt"] = json!({ "session": session, "start": range.start, "end": range.end });
        }
        if let Some((call, count)) = &self.tools {
            state["tools"] = json!({ "call": call, "count": count });
        }
        state
    }

    /// The tool calls message `call` asked for up to and with a line that
    /// asks for `more`: the lines before it were counted when they came,
    /// in this chunk or an earlier one.
    fn count_tools(&mut self, call: &str, more: u64) -> u64 {
        let before = match &self.tools {
            Some((latest, count)) if latest == call => *count,
            _ => 0,
        };
        let count = before.saturating_add(more).min(MAX_TOOL_USES);
        self.tools = Self::fits(call).then(|| (call.to_string(), count));
        count
    }

    /// The latest prompt of `session` before `range`, the line of a call.
    fn prompt_of(&self, session: &str, range: Range) -> Option<Range> {
        self.prompt
            .as_ref()
            .filter(|(of, prompt)| of == session && prompt.end <= range.end)
            .map(|(_, prompt)| *prompt)
    }

    /// Waits for the result of `Agent` call `call`, which asked for subagent
    /// type `kind`; the oldest call waited for gives way when the list is full.
    fn expect_kind(&mut self, call: &str, kind: &str) {
        if !Self::fits(call) || !Self::fits(kind) || self.kinds.iter().any(|(id, _)| id == call) {
            return;
        }
        if self.kinds.len() >= MAX_PENDING_KINDS {
            self.kinds.remove(0);
        }
        self.kinds.push((call.to_string(), kind.to_string()));
    }

    /// The subagent type `Agent` call `call` asked for, no longer waited for.
    fn take_kind(&mut self, call: &str) -> Option<String> {
        let index = self.kinds.iter().position(|(id, _)| id == call)?;
        Some(self.kinds.remove(index).1)
    }

    /// Whether the state keeps `id`; longer IDs could take the state past
    /// Core's limit.
    fn fits(id: &str) -> bool {
        id.len() <= MAX_STATE_ID && token(id)
    }

    fn remember(set: &mut BTreeSet<String>, id: &str) -> bool {
        if set.contains(id) || set.len() >= MAX_STATE_SESSIONS || !Self::fits(id) {
            return false;
        }
        set.insert(id.to_string());
        true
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

/// Answers a scan request with the chunk's records.
pub fn scan(params: &Value) -> Result<Value, FunctionError> {
    check_source(params)?;
    let path = string(params, "path").unwrap_or_default();
    let subagent = is_subagent_file(path);
    // `projects/<project>/<session>.jsonl`
    let project = Path::new(path)
        .parent()
        .and_then(Path::file_name)
        .and_then(|name| name.to_str());
    let mut state = params.get("state").map(State::load).unwrap_or_default();
    // Only a Core that asks takes threads or prompts: an older one refuses
    // the fields.
    let asked = params["threads"] == true;
    let prompts = params["promptRanges"] == true;
    let mut sessions: BTreeMap<String, Map<String, Value>> = BTreeMap::new();
    let mut threads: BTreeMap<(String, String), Map<String, Value>> = BTreeMap::new();
    let mut calls: BTreeMap<String, Value> = BTreeMap::new();
    // The message of each session still being written when its last line
    // came: the user stopping the reply next makes it a cancelled call.
    let mut open: BTreeMap<String, String> = BTreeMap::new();
    let mut spans = Vec::new();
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
        let Some(session) = token_of(&line, "sessionId") else {
            continue;
        };
        let at = string(&line, "timestamp").and_then(timestamp_ms);
        let kind = string(&line, "type").unwrap_or_default();
        let place = Place { project, at, range };
        if !subagent {
            describe(&mut sessions, &mut state, session, &line, kind, place);
        } else if let (true, Some(thread)) = (asked, token_of(&line, "agentId")) {
            describe_thread(
                &mut threads,
                &mut state,
                session,
                thread,
                &line,
                kind,
                place,
            );
        }
        if asked {
            started_threads(&mut threads, &mut state, session, &line, kind);
        }
        match kind {
            "assistant" => {
                if let Some((key, mut call)) = call(&line, session, at, range) {
                    if let Some(prompt) = state.prompt_of(session, range).filter(|_| prompts) {
                        call["promptRange"] = prompt.json();
                    }
                    if call.get("errorCategory").is_none() {
                        let asked = tool_uses(&line);
                        call["toolUses"] = state.count_tools(&key, asked).into();
                        if line["message"]["stop_reason"].is_null() {
                            open.insert(session.to_string(), key.clone());
                        } else {
                            open.remove(session);
                        }
                    }
                    // Later lines of a message carry its usage so far.
                    calls.insert(key, call);
                }
                let text = assistant_text(&line);
                if !text.trim().is_empty() {
                    spans.push(span(session, at, range, &text));
                }
            }
            "user" => {
                let stopped = open.remove(session);
                if user_text(&line).as_deref() == Some(INTERRUPTED) {
                    // A reply cut off while it was written; a stop while the
                    // request waited, or while a tool ran, left no call open.
                    if let Some(call) = stopped.and_then(|key| calls.get_mut(&key)) {
                        call["cancelled"] = true.into();
                    }
                }
                if let Some(text) = prompt_text(&line) {
                    spans.push(span(session, at, range, &text));
                    if State::fits(session) {
                        state.prompt = Some((session.to_string(), range));
                    }
                } else if command_echo(&line) {
                    // The calls of a slash command's turn have no prompt of the
                    // user's words.
                    state.prompt = None;
                }
            }
            _ => {}
        }
    }
    // A Cowork session ran in an empty folder of its sandbox: its project is
    // the folder the user gave it, or none.
    let cowork = (!subagent && !sessions.is_empty())
        .then(|| elsewhere::cowork(Path::new(path)))
        .flatten();
    if let Some(record) = cowork {
        let cwd = record.cwd.filter(|cwd| valid_cwd(cwd));
        for session in sessions.values_mut() {
            session.remove("cwd");
            if let Some(cwd) = &cwd {
                session.insert("cwd".into(), cwd.as_str().into());
            }
        }
    }
    let sessions: Vec<Value> = sessions.into_values().map(Value::Object).collect();
    let mut answer = json!({
        "sessions": sessions,
        "calls": calls.into_values().collect::<Vec<_>>(),
        "spans": spans,
        "state": state.save(),
    });
    if asked {
        answer["threads"] = threads.into_values().map(Value::Object).collect();
    }
    Ok(answer)
}

/// The description of thread `thread` of `session` that this chunk builds.
fn thread_entry<'a>(
    threads: &'a mut BTreeMap<(String, String), Map<String, Value>>,
    session: &str,
    thread: &str,
) -> &'a mut Map<String, Value> {
    threads
        .entry((session.to_string(), thread.to_string()))
        .or_insert_with(|| {
            let mut entry = Map::new();
            entry.insert("sessionID".into(), session.into());
            entry.insert("threadID".into(), thread.into());
            entry
        })
}

/// Adds what a line of a subagent's file says about its thread: its times,
/// and the first prompt before any reply as what it was asked to do.
fn describe_thread(
    threads: &mut BTreeMap<(String, String), Map<String, Value>>,
    state: &mut State,
    session: &str,
    thread: &str,
    line: &Value,
    kind: &str,
    place: Place<'_>,
) {
    let entry = thread_entry(threads, session, thread);
    if let Some(at) = place.at {
        if State::remember(&mut state.started, thread) {
            entry.insert("startedAtMs".into(), at.into());
        }
        entry.insert("updatedAtMs".into(), at.into());
    }
    match kind {
        "user" if prompt_text(line).is_some() => {
            if State::remember(&mut state.titled, thread) {
                entry.insert("titleRange".into(), place.range.json());
            }
        }
        // A prompt after the first reply is a later message, not the task.
        "assistant" => {
            State::remember(&mut state.titled, thread);
        }
        _ => {}
    }
}

/// Notes the subagent types `Agent` calls ask for, and describes the
/// subagent a tool result names: its kind, and the agent that started it
/// when that was a subagent too.
fn started_threads(
    threads: &mut BTreeMap<(String, String), Map<String, Value>>,
    state: &mut State,
    session: &str,
    line: &Value,
    kind: &str,
) {
    let blocks = line["message"]["content"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    match kind {
        "assistant" => {
            for block in blocks {
                if block["type"] == "tool_use"
                    && string(block, "name").is_some_and(|name| AGENT_TOOLS.contains(&name))
                {
                    if let (Some(call), Some(kind)) = (
                        token_of(block, "id"),
                        token_of(&block["input"], "subagent_type"),
                    ) {
                        state.expect_kind(call, kind);
                    }
                }
            }
        }
        "user" => {
            let Some(started) = token_of(&line["toolUseResult"], "agentId") else {
                return;
            };
            let call = blocks
                .iter()
                .find(|block| block["type"] == "tool_result")
                .and_then(|block| token_of(block, "tool_use_id"));
            let asked_for = call.and_then(|call| state.take_kind(call));
            let entry = thread_entry(threads, session, started);
            if let Some(kind) = token_of(&line["toolUseResult"], "agentType")
                .map(str::to_string)
                .or(asked_for)
            {
                entry.insert("kind".into(), kind.into());
            }
            if let Some(parent) = token_of(line, "agentId").filter(|parent| *parent != started) {
                entry.insert("parentThreadID".into(), parent.into());
            }
        }
        _ => {}
    }
}

/// Where a line is: the project directory of its file, when known, and the
/// line's time and bytes.
struct Place<'a> {
    project: Option<&'a str>,
    at: Option<i64>,
    range: Range,
}

/// Whether `line` holds a non-blank string at `key`.
fn has_text(line: &Value, key: &str) -> bool {
    string(line, key).is_some_and(|text| !text.trim().is_empty())
}

/// Whether Core takes `cwd` as a session's working directory.
fn valid_cwd(cwd: &str) -> bool {
    !cwd.is_empty() && cwd.len() <= MAX_CWD && !cwd.chars().any(char::is_control)
}

/// Adds what `line` says about its session to the session's record.
fn describe(
    sessions: &mut BTreeMap<String, Map<String, Value>>,
    state: &mut State,
    session: &str,
    line: &Value,
    kind: &str,
    place: Place<'_>,
) {
    let record = sessions.entry(session.to_string()).or_insert_with(|| {
        let mut record = Map::new();
        record.insert("sessionID".into(), session.into());
        record
    });
    // A session that changes directory, for example into a worktree, may be
    // moved to that directory's project. Its working directory is the one
    // of the project the file is in, as `claude --resume` lists it there;
    // the latest one when none matches.
    if let Some(cwd) = string(line, "cwd").filter(|cwd| valid_cwd(cwd)) {
        if place.project == Some(project_key(cwd).as_str()) {
            State::remember(&mut state.homed, session);
            record.insert("cwd".into(), cwd.into());
        } else if !state.homed.contains(session) {
            record.insert("cwd".into(), cwd.into());
        }
    }
    if let Some(at) = place.at {
        if State::remember(&mut state.started, session) {
            record.insert("startedAtMs".into(), at.into());
        }
        record.insert("updatedAtMs".into(), at.into());
    }
    if let Some(version) = token_of(line, "version") {
        record.insert("agentVersion".into(), version.into());
    }
    if let Some(origin) = token_of(line, "requestSessionId")
        .filter(|origin| kind == "assistant" && *origin != session)
    {
        record.insert("parentSessionID".into(), origin.into());
    }
    // Claude Code's order: the name the user gave (`/rename`), then the
    // title it generated, then the first prompt. The latest of each kind
    // wins.
    let titled = match kind {
        "custom-title" if has_text(line, "customTitle") => {
            State::remember(&mut state.named, session);
            State::remember(&mut state.titled, session);
            true
        }
        "ai-title" if has_text(line, "aiTitle") && !state.named.contains(session) => {
            State::remember(&mut state.titled, session);
            true
        }
        "user" => prompt_text(line).is_some() && State::remember(&mut state.titled, session),
        _ => false,
    };
    if titled {
        record.insert("titleRange".into(), place.range.json());
    }
}

/// The model call an assistant line records, keyed by its message.
fn call(line: &Value, session: &str, at: Option<i64>, range: Range) -> Option<(String, Value)> {
    let at = at?;
    let message = &line["message"];
    let synthetic = string(message, "model") == Some("<synthetic>");
    let mut call = Map::new();
    let key = if line["isApiErrorMessage"] == true {
        let key = token_of(line, "uuid")?;
        let category = token_of(line, "error").unwrap_or("unknown");
        call.insert("errorCategory".into(), category.into());
        call.insert("tokens".into(), json!({}));
        key
    } else if synthetic {
        // The CLI's own placeholder, such as an interrupted reply.
        return None;
    } else {
        let key = token_of(message, "id")?;
        call.insert(
            "tokens".into(),
            Value::Object(usage::tokens(&message["usage"])),
        );
        if let Some(model) = token_of(message, "model") {
            call.insert("model".into(), model.into());
        }
        if let Some(requested) = token_of(line, "requestedModel") {
            call.insert("requestedModel".into(), requested.into());
        }
        if let Some(request) = token_of(line, "requestId") {
            call.insert("requestID".into(), request.into());
        }
        if let Some(effort) = token_of(line, "effort").or_else(|| token_of(line, "perTurnEffort")) {
            call.insert("effort".into(), effort.into());
        }
        key
    };
    call.insert("key".into(), key.into());
    call.insert("sessionID".into(), session.into());
    call.insert("startedAtMs".into(), at.into());
    call.insert("compaction".into(), false.into());
    call.insert("range".into(), range.json());
    // The purpose Core groups usage by: the conversation, or a subagent's
    // thread. The session file names no other kind of call.
    let thread = token_of(line, "agentId");
    let purpose = if thread.is_some() { "subagent" } else { "main" };
    call.insert("purpose".into(), purpose.into());
    if let Some(thread) = thread {
        call.insert("threadID".into(), thread.into());
    }
    Some((key.to_string(), Value::Object(call)))
}

fn span(session: &str, at: Option<i64>, range: Range, text: &str) -> Value {
    let mut span = json!({ "sessionID": session, "range": range.json(),
        "text": head(text.trim(), MAX_SPAN) });
    if let Some(at) = at {
        span["atMs"] = at.into();
    }
    span
}

/// Answers a read request: each item's title or messages.
pub fn read(params: &Value) -> Result<Value, FunctionError> {
    check_source(params)?;
    let titles = match string(params, "mode") {
        Some("titles") => true,
        Some("messages") => false,
        _ => {
            return Err(PluginError::new(
                "claude.sessions.unknownMode",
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
                let path = string(item, "path").unwrap_or_default();
                // Desktop's title of a Cowork session, as its own list shows it.
                let given = (!is_subagent_file(path))
                    .then(|| elsewhere::cowork(Path::new(path))?.title)
                    .flatten()
                    .and_then(|title| shown_title(&title));
                match given.or_else(|| title(&lines)) {
                    Some(title) => json!({ "title": title }),
                    None => json!({}),
                }
            } else {
                json!({ "messages": messages(
                    &lines,
                    params["toolCalls"] == true,
                    params["toolCommands"] == true,
                ) })
            }
        })
        .collect();
    Ok(json!({ "items": items }))
}

/// The title a title range holds: the user's name for the session, Claude
/// Code's title or the first prompt.
fn title(lines: &[Value]) -> Option<String> {
    lines.iter().find_map(|line| {
        let text = match string(line, "type") {
            Some("custom-title") => string(line, "customTitle").map(str::to_string),
            Some("ai-title") => string(line, "aiTitle").map(str::to_string),
            Some("user") => prompt_text(line),
            _ => None,
        }?;
        shown_title(&text)
    })
}

/// `text` as Core keeps a title: one line, not too long and not empty.
fn shown_title(text: &str) -> Option<String> {
    let text = crate::text::one_line(text);
    let text = head(&text, MAX_TITLE).trim_end();
    (!text.is_empty()).then(|| text.to_string())
}

/// The conversation of the lines: prompts, replies, thinking and tool calls.
/// With `details`, a tool call and its result carry the live `toolCall`
/// fields under the call's ID, so the host shows the turn as it showed live.
fn messages(lines: &[Value], details: bool, commands: bool) -> Vec<Value> {
    let mut messages = Vec::new();
    let mut size = 0;
    let mut push = |role: &str,
                    text: &str,
                    at: Option<i64>,
                    tool: Option<&str>,
                    call: Option<Map<String, Value>>| {
        let call = call.filter(|_| details);
        if messages.len() >= MAX_MESSAGES
            || size >= MAX_MESSAGES_BYTES
            || (text.trim().is_empty() && call.is_none())
        {
            return;
        }
        let mut message = json!({ "role": role, "text": head(text.trim(), MAX_MESSAGE) });
        if let Some(at) = at {
            message["atMs"] = at.into();
        }
        if let Some(tool) = tool {
            message["toolName"] = head(tool, 256).into();
        }
        if let Some(call) = call {
            message.as_object_mut().expect("an object").extend(call);
        }
        // The first message that does not fit ends the answer, so what it
        // holds stays in order.
        size += message.to_string().len() + 1;
        if size <= MAX_MESSAGES_BYTES {
            messages.push(message);
        } else {
            size = MAX_MESSAGES_BYTES;
        }
    };
    let call_id = |block: &Value, key: &str| {
        string(block, key)
            .filter(|id| !id.is_empty() && id.len() <= MAX_CALL_LABEL)
            .map(str::to_string)
    };
    for line in lines {
        let at = string(line, "timestamp").and_then(timestamp_ms);
        match string(line, "type") {
            Some("user") => {
                if let Some(text) = prompt_text(line) {
                    push("user", &text, at, None, None);
                }
                for block in line["message"]["content"].as_array().into_iter().flatten() {
                    if block["type"] != "tool_result" {
                        continue;
                    }
                    let (status, output) = tool_result_details(block);
                    let call = call_id(block, "tool_use_id").map(|id| {
                        let mut call = Map::new();
                        call.insert("toolCallID".into(), id.into());
                        call.insert("status".into(), status.into());
                        call
                    });
                    push("tool", &output, at, None, call);
                }
            }
            Some("assistant") if line["isApiErrorMessage"] != true => {
                let blocks = line["message"]["content"]
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or_default();
                for block in blocks {
                    match string(block, "type") {
                        Some("text") => push(
                            "assistant",
                            string(block, "text").unwrap_or_default(),
                            at,
                            None,
                            None,
                        ),
                        Some("thinking") => push(
                            "thought",
                            string(block, "thinking").unwrap_or_default(),
                            at,
                            None,
                            None,
                        ),
                        Some("tool_use") => {
                            let name = string(block, "name").filter(|name| !name.is_empty());
                            let name = name.unwrap_or("tool");
                            // A to-do list shows as the session's plan, not as a call.
                            if details && name == "TodoWrite" {
                                continue;
                            }
                            let input = &block["input"];
                            match call_id(block, "id").filter(|_| details) {
                                Some(id) => {
                                    let mut call = tool_use_details(name, input, commands);
                                    call.insert("toolCallID".into(), id.into());
                                    call.insert("status".into(), "inProgress".into());
                                    bound_call(&mut call);
                                    push("tool", "", at, Some(name), Some(call));
                                }
                                // Without details the call shows as its title.
                                None => {
                                    let title = tool_title(name, input);
                                    push(
                                        "tool",
                                        title.as_deref().unwrap_or(name),
                                        at,
                                        Some(name),
                                        None,
                                    );
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    messages
}

/// Longest tool-call ID, title and path a record message may carry.
const MAX_CALL_LABEL: usize = 1024;

/// Keeps a call's title and locations within the record message bounds.
fn bound_call(call: &mut Map<String, Value>) {
    if let Some(Value::String(title)) = call.get_mut("title") {
        *title = head(title, MAX_CALL_LABEL).to_string();
    }
    if let Some(Value::Array(locations)) = call.get_mut("locations") {
        locations.retain(|location| {
            string(location, "path").is_some_and(|path| path.len() <= MAX_CALL_LABEL)
        });
        if locations.is_empty() {
            call.remove("locations");
        }
    }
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

    fn params(path: &str, lines: Vec<Value>, state: Option<Value>) -> Value {
        let mut params = json!({ "agentID": "claude", "sourceID": "projects",
            "path": path, "lines": lines });
        if let Some(state) = state {
            params["state"] = state;
        }
        params
    }

    const S: &str = "0b9e6e0c-6f4b-4a53-9d3c-6ad1c3a2f1aa";

    fn session_lines() -> Vec<Value> {
        vec![
            json!({ "type": "user", "sessionId": S, "cwd": "/w/app", "version": "2.9.0",
                "timestamp": "2026-11-28T00:00:00.000Z", "isMeta": true,
                "message": { "role": "user", "content": "<local-command-caveat>x" } }),
            json!({ "type": "user", "sessionId": S, "cwd": "/w/app", "version": "2.9.0",
                "timestamp": "2026-11-28T00:00:01.000Z",
                "message": { "role": "user", "content": "Fix the build\nplease" } }),
            json!({ "type": "assistant", "sessionId": S, "timestamp": "2026-11-28T00:00:02.000Z",
                "requestId": "req_1", "requestedModel": "claude-opus-5-5", "effort": "xhigh",
                "message": { "id": "msg_1", "model": "claude-opus-5-5",
                    "content": [{ "type": "thinking", "thinking": "hm" }],
                    "usage": { "input_tokens": 3, "output_tokens": 1 } } }),
            json!({ "type": "assistant", "sessionId": S, "timestamp": "2026-11-28T00:00:03.000Z",
                "requestId": "req_1", "requestedModel": "claude-opus-5-5", "effort": "xhigh",
                "message": { "id": "msg_1", "model": "claude-opus-5-5",
                    "content": [{ "type": "text", "text": "Done." }],
                    "usage": { "input_tokens": 3, "output_tokens": 40, "cache_read_input_tokens": 9 } } }),
            json!({ "type": "assistant", "sessionId": S, "timestamp": "2026-11-28T00:00:04.000Z",
                "uuid": "u-err", "isApiErrorMessage": true, "error": "rate_limit",
                "message": { "id": "x", "model": "<synthetic>", "content": [] } }),
            json!({ "type": "session-owner", "sessionId": S, "accountUuid": "never-read" }),
        ]
    }

    /// The session's title range and working directory after each chunk,
    /// kept as Core keeps them: the latest present value.
    fn scan_chunks(path: &str, chunks: &[Vec<Value>]) -> (Option<Value>, Option<Value>) {
        let (mut state, mut offset) = (None, 0);
        let (mut title, mut cwd) = (None, None);
        for values in chunks {
            let lines = chunk(offset, values);
            offset = lines.last().map_or(offset, |line| {
                line["offset"].as_u64().unwrap() + line["length"].as_u64().unwrap()
            });
            let answer = scan(&params(path, lines, state.take())).expect("scan");
            for session in answer["sessions"].as_array().unwrap() {
                title = session.get("titleRange").cloned().or(title);
                cwd = session.get("cwd").cloned().or(cwd);
            }
            state = Some(answer["state"].clone());
        }
        (title, cwd)
    }

    #[test]
    fn the_users_name_outranks_the_generated_title_across_chunks() {
        let line =
            |kind: &str, key: &str, text: &str| json!({ "type": kind, "sessionId": S, key: text });
        let prompt = json!({ "type": "user", "sessionId": S,
            "message": { "role": "user", "content": "Fix it" } });
        let named = line("custom-title", "customTitle", "Release");
        let generated = line("ai-title", "aiTitle", "Build fix");
        let at = |values: &[Value], index: usize| {
            let lines = chunk(0, values);
            json!({ "start": lines[index]["offset"],
                "end": lines[index]["offset"].as_u64().unwrap() + lines[index]["length"].as_u64().unwrap() })
        };
        let path = "/h/.claude/projects/-w-app/s.jsonl";

        // The generated title replaces the first prompt and a newer one replaces it.
        let values = [prompt.clone(), generated.clone(), generated.clone()];
        let (title, _) = scan_chunks(path, &[values.to_vec()]);
        assert_eq!(title, Some(at(&values, 2)));

        // A name, then generated titles in this and later chunks: the name stays.
        let values = [prompt.clone(), named.clone(), generated.clone()];
        let (title, _) = scan_chunks(path, &[values[..2].to_vec(), values[2..].to_vec()]);
        assert_eq!(title, Some(at(&values, 1)));
        let (title, _) = scan_chunks(path, &[values.to_vec()]);
        assert_eq!(title, Some(at(&values, 1)));

        // A blank name is no name.
        let values = [generated.clone(), line("custom-title", "customTitle", " ")];
        let (title, _) = scan_chunks(path, &[values.to_vec()]);
        assert_eq!(title, Some(at(&values, 0)));
    }

    #[test]
    fn the_working_directory_is_the_files_project() {
        let at = |cwd: &str| json!({ "type": "user", "sessionId": S, "cwd": cwd });
        let path = "/h/.claude/projects/-w-app/s.jsonl";

        // Into a worktree and back out, across chunks: the project's directory.
        let (_, cwd) = scan_chunks(
            path,
            &[
                vec![at("/w/app"), at("/w/app/.claude/worktrees/x")],
                vec![at("/w/app/.claude/worktrees/y")],
            ],
        );
        assert_eq!(cwd, Some(json!("/w/app")));

        // Moved to the worktree's project: the worktree, though it came later.
        let (_, cwd) = scan_chunks(
            "/h/.claude/projects/-w-app--claude-worktrees-x/s.jsonl",
            &[vec![
                at("/w/app"),
                at("/w/app/.claude/worktrees/x"),
                at("/w/app"),
            ]],
        );
        assert_eq!(cwd, Some(json!("/w/app/.claude/worktrees/x")));

        // No directory matches: the latest.
        let (_, cwd) = scan_chunks(path, &[vec![at("/w/one")], vec![at("/w/two")]]);
        assert_eq!(cwd, Some(json!("/w/two")));
    }

    #[test]
    fn the_state_stays_within_cores_limit() {
        let long = "x".repeat(200);
        let mut values = Vec::new();
        for index in 0..200 {
            let session = format!("{index:03}-{}", &long[..60]);
            values.push(
                json!({ "type": "custom-title", "sessionId": session, "customTitle": "n",
                "cwd": "/w/app", "timestamp": "2026-11-28T00:00:00.000Z" }),
            );
            values.push(
                json!({ "type": "user", "sessionId": format!("{index}{long}"),
                "cwd": "/w/app", "timestamp": "2026-11-28T00:00:00.000Z",
                "message": { "content": "hi" } }),
            );
        }
        let answer = scan(&params(
            "/h/.claude/projects/-w-app/s.jsonl",
            chunk(0, &values),
            None,
        ))
        .expect("scan");
        let state = answer["state"].to_string();
        assert!(state.len() < 64 * 1024, "{} bytes", state.len());
        assert_eq!(
            answer["state"]["named"].as_array().unwrap().len(),
            MAX_STATE_SESSIONS
        );
        // The long IDs are not remembered at all.
        assert!(!state.contains(&long));
    }

    /// The range `line` of a chunk holds.
    fn place_of(line: &Value) -> Value {
        let start = line["offset"].as_u64().unwrap();
        json!({ "start": start, "end": start + line["length"].as_u64().unwrap() })
    }

    #[test]
    fn names_the_prompt_of_each_call_only_when_asked() {
        let path = "/h/.claude/projects/-w-app/s.jsonl";
        let lines = chunk(0, &session_lines());
        let mut asked = params(path, lines.clone(), None);
        asked["promptRanges"] = true.into();
        let answer = scan(&asked).expect("scan");
        let calls = answer["calls"].as_array().unwrap();
        // The CLI's own caveat line is no prompt; the user's words are.
        assert!(calls
            .iter()
            .all(|call| call["promptRange"] == place_of(&lines[1])));
        assert!(!answer["state"].to_string().contains("Fix the build"));
        // An older Core does not ask, and refuses the field.
        let plain = scan(&params(path, lines.clone(), None)).expect("plain");
        assert!(plain["calls"]
            .as_array()
            .unwrap()
            .iter()
            .all(|call| call.get("promptRange").is_none()));

        // A tool result is no prompt: the call after it still names the
        // prompt an earlier chunk held. A slash command begins a turn without
        // one.
        let assistant = |id: &str, at: &str| {
            json!({ "type": "assistant", "sessionId": S, "timestamp": at,
                "message": { "id": id, "model": "claude-opus-5-5", "content": [],
                    "usage": { "input_tokens": 3, "output_tokens": 1 } } })
        };
        let later = chunk(
            5000,
            &[
                json!({ "type": "user", "sessionId": S, "timestamp": "2026-11-28T00:01:00.000Z",
                    "message": { "role": "user", "content": [
                        { "type": "tool_result", "tool_use_id": "t1", "content": "ok" }] } }),
                assistant("msg_2", "2026-11-28T00:01:01.000Z"),
                json!({ "type": "user", "sessionId": S, "timestamp": "2026-11-28T00:02:00.000Z",
                    "message": { "role": "user",
                        "content": "<command-name>/review</command-name>" } }),
                assistant("msg_3", "2026-11-28T00:02:01.000Z"),
            ],
        );
        let mut next = params(path, later, Some(answer["state"].clone()));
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
        assert_eq!(call("msg_2")["promptRange"], place_of(&lines[1]));
        assert!(call("msg_3").get("promptRange").is_none());
        assert!(next["state"].get("prompt").is_none());
    }

    /// An assistant line of message `id` with one block of `kind`, and the
    /// stop reason its lines carry once the reply is done.
    fn reply_line(id: &str, kind: &str, stop: Option<&str>) -> Value {
        let block = match kind {
            "tool_use" => {
                json!({ "type": "tool_use", "id": format!("tu-{id}"), "name": "Read", "input": {} })
            }
            _ => json!({ "type": kind, "text": "Working" }),
        };
        json!({ "type": "assistant", "sessionId": S, "timestamp": "2026-11-28T00:00:02.000Z",
            "message": { "id": id, "model": "claude-opus-5-5", "stop_reason": stop,
                "content": [block], "usage": { "input_tokens": 3, "output_tokens": 40 } } })
    }

    fn user_line(text: &str) -> Value {
        json!({ "type": "user", "sessionId": S, "timestamp": "2026-11-28T00:00:03.000Z",
            "message": { "role": "user", "content": [{ "type": "text", "text": text }] } })
    }

    fn tool_result() -> Value {
        json!({ "type": "user", "sessionId": S, "timestamp": "2026-11-28T00:00:03.000Z",
            "message": { "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "t", "content": "ok" }] } })
    }

    fn calls_of(answer: &Value) -> BTreeMap<String, Value> {
        answer["calls"]
            .as_array()
            .unwrap()
            .iter()
            .map(|call| (call["key"].as_str().unwrap().to_string(), call.clone()))
            .collect()
    }

    #[test]
    fn counts_the_tool_calls_each_reply_asks_for_across_its_lines_and_chunks() {
        let path = "/h/.claude/projects/-w-app/s.jsonl";
        let first = chunk(
            0,
            &[
                reply_line("msg_a", "thinking", Some("tool_use")),
                reply_line("msg_a", "tool_use", Some("tool_use")),
                reply_line("msg_a", "tool_use", Some("tool_use")),
                tool_result(),
                reply_line("msg_b", "text", Some("end_turn")),
                reply_line("msg_c", "tool_use", None),
            ],
        );
        let end = first
            .last()
            .map(|line| line["offset"].as_u64().unwrap() + line["length"].as_u64().unwrap())
            .unwrap();
        let answer = scan(&params(path, first, None)).expect("scan");
        let calls = calls_of(&answer);
        assert_eq!(calls["msg_a"]["toolUses"], 2);
        // The main conversation's calls are its own purpose.
        assert!(calls.values().all(|call| call["purpose"] == "main"));
        assert_eq!(calls["msg_b"]["toolUses"], 0);
        assert_eq!(calls["msg_c"]["toolUses"], 1);
        assert!(calls.values().all(|call| call.get("cancelled").is_none()));

        // The rest of a message still being written comes in the next chunk:
        // its tool calls add to those counted before.
        let second = chunk(end, &[reply_line("msg_c", "tool_use", Some("tool_use"))]);
        let answer = scan(&params(path, second, Some(answer["state"].clone()))).expect("scan");
        assert_eq!(calls_of(&answer)["msg_c"]["toolUses"], 2);

        // Without the state, as on a scan from the start of the file, only
        // the chunk's own lines count.
        let again = chunk(end, &[reply_line("msg_c", "tool_use", Some("tool_use"))]);
        let answer = scan(&params(path, again, None)).expect("scan");
        assert_eq!(calls_of(&answer)["msg_c"]["toolUses"], 1);
    }

    #[test]
    fn a_reply_the_user_stopped_while_it_was_written_is_cancelled() {
        let path = "/h/.claude/projects/-w-app/s.jsonl";
        let answer = scan(&params(
            path,
            chunk(
                0,
                &[
                    user_line("Refactor the parser"),
                    // A reply cut off: its lines never got a stop reason.
                    reply_line("msg_cut", "thinking", None),
                    reply_line("msg_cut", "text", None),
                    user_line(INTERRUPTED),
                    // A stop while a tool ran, after a finished reply.
                    reply_line("msg_done", "tool_use", Some("tool_use")),
                    user_line("[Request interrupted by user for tool use]"),
                    // A stop while the next request waited: the last reply was done.
                    reply_line("msg_waited", "tool_use", Some("tool_use")),
                    tool_result(),
                    user_line(INTERRUPTED),
                    // A reply still being written when the user wrote something else.
                    reply_line("msg_open", "text", None),
                    user_line("Keep going"),
                ],
            ),
            None,
        ))
        .expect("scan");
        let calls = calls_of(&answer);
        assert_eq!(calls["msg_cut"]["cancelled"], true);
        assert!(calls["msg_cut"].get("errorCategory").is_none());
        for key in ["msg_done", "msg_waited", "msg_open"] {
            assert!(
                calls[key].get("cancelled").is_none(),
                "{key} is not cancelled"
            );
        }
        // The CLI's interruption line is not a prompt: no span holds it.
        assert!(!answer["spans"].to_string().contains("interrupted"));
    }

    #[test]
    fn a_fork_names_the_session_it_was_copied_from() {
        const FORK: &str = "95031dc6-3033-40cb-a46c-1edfa3ea8ce8";
        let reply = |id: &str, asked_by: Option<&str>| {
            let mut line = json!({ "type": "assistant", "sessionId": FORK,
                "timestamp": "2026-12-27T00:00:02.000Z", "requestId": id,
                "message": { "id": id, "role": "assistant", "model": "m",
                    "content": [{ "type": "text", "text": "ok" }], "stop_reason": "end_turn",
                    "usage": { "input_tokens": 3, "output_tokens": 1 } } });
            if let Some(session) = asked_by {
                line["requestSessionId"] = json!(session);
            }
            line
        };
        let session = |lines: &[Value]| {
            let answer = scan(&params(
                "/h/.claude/projects/-w/s.jsonl",
                chunk(0, lines),
                None,
            ))
            .expect("scan");
            answer["sessions"][0].clone()
        };
        let fork = session(&[reply("m1", Some(S)), reply("m2", None)]);
        assert_eq!(fork["sessionID"], FORK);
        assert_eq!(fork["parentSessionID"], S);
        let own = session(&[reply("m1", Some(FORK)), reply("m2", None)]);
        assert!(own.get("parentSessionID").is_none());
    }

    #[test]
    fn scans_sessions_calls_and_spans() {
        let answer = scan(&params(
            "/h/.claude/projects/-w-app/s.jsonl",
            chunk(100, &session_lines()),
            None,
        ))
        .expect("scan");
        let sessions = answer["sessions"].as_array().expect("sessions");
        assert_eq!(sessions.len(), 1);
        let session = &sessions[0];
        assert_eq!(session["sessionID"], S);
        assert_eq!(session["cwd"], "/w/app");
        assert_eq!(session["startedAtMs"], 1_795_824_000_000_i64);
        assert_eq!(session["updatedAtMs"], 1_795_824_004_000_i64);
        assert_eq!(session["agentVersion"], "2.9.0");
        // The first real prompt is the title, not the CLI's caveat.
        let lines = chunk(100, &session_lines());
        assert_eq!(session["titleRange"]["start"], lines[1]["offset"]);
        assert!(!answer.to_string().contains("never-read"));

        let calls = answer["calls"].as_array().expect("calls");
        assert_eq!(calls.len(), 2);
        let call = calls
            .iter()
            .find(|call| call["key"] == "msg_1")
            .expect("msg_1");
        assert_eq!(
            call["tokens"],
            json!({ "input": 3, "output": 40, "cacheRead": 9 })
        );
        assert_eq!(call["model"], "claude-opus-5-5");
        assert_eq!(call["requestID"], "req_1");
        assert_eq!(call["effort"], "xhigh");
        assert_eq!(call["range"]["start"], lines[3]["offset"]);
        let failed = calls
            .iter()
            .find(|call| call["key"] == "u-err")
            .expect("error");
        assert_eq!(failed["errorCategory"], "rate_limit");
        assert!(failed.get("model").is_none());

        let spans: Vec<&Value> = answer["spans"].as_array().expect("spans").iter().collect();
        let texts: Vec<&Value> = spans.iter().map(|span| &span["text"]).collect();
        assert_eq!(texts, vec!["Fix the build\nplease", "Done."]);

        // The next chunk keeps the start and the first title.
        let next = scan(&params(
            "/h/.claude/projects/-w-app/s.jsonl",
            chunk(
                5000,
                &[json!({ "type": "user", "sessionId": S,
                "timestamp": "2026-11-28T01:00:00.000Z", "message": { "content": "more" } })],
            ),
            Some(answer["state"].clone()),
        ))
        .expect("next");
        let session = &next["sessions"][0];
        assert!(session.get("startedAtMs").is_none());
        assert!(session.get("titleRange").is_none());
        assert_eq!(session["updatedAtMs"], 1_795_827_600_000_i64);
        // Claude Code's own title still wins later.
        let titled = scan(&params(
            "/h/.claude/projects/-w-app/s.jsonl",
            chunk(
                6000,
                &[json!({ "type": "ai-title", "sessionId": S, "aiTitle": "Build fix" })],
            ),
            Some(next["state"].clone()),
        ))
        .expect("titled");
        assert_eq!(titled["sessions"][0]["titleRange"]["start"], 6000);
    }

    #[test]
    fn a_subagent_file_adds_calls_to_its_session_as_a_thread() {
        let line = json!({ "type": "assistant", "sessionId": S, "agentId": "a1b2",
            "isSidechain": true, "timestamp": "2026-11-28T00:00:02.000Z",
            "message": { "id": "msg_s", "model": "claude-haiku-5-5", "content": [],
                "usage": { "input_tokens": 1, "output_tokens": 2 } } });
        let answer = scan(&params(
            "/h/.claude/projects/-w-app/s/subagents/agent-a1b2.jsonl",
            chunk(0, &[line]),
            None,
        ))
        .expect("scan");
        assert_eq!(answer["sessions"], json!([]));
        assert_eq!(answer["calls"][0]["threadID"], "a1b2");
        assert_eq!(answer["calls"][0]["sessionID"], S);
        assert_eq!(answer["calls"][0]["purpose"], "subagent");
        // Core did not ask for threads: an older Core refuses the field.
        assert!(answer.get("threads").is_none());
    }

    fn threads_of(path: &str, lines: Vec<Value>, state: Option<Value>) -> Value {
        let mut params = params(path, lines, state);
        params["threads"] = true.into();
        scan(&params).expect("scan")
    }

    /// An `Agent` call the way Claude Code 2.1.335 writes it, with synthetic
    /// text.
    fn agent_call(call: &str, kind: Option<&str>, agent: Option<&str>) -> Value {
        let mut input = json!({ "description": "Check", "prompt": "Check the diff" });
        if let Some(kind) = kind {
            input["subagent_type"] = kind.into();
        }
        let mut line = json!({ "type": "assistant", "sessionId": S,
            "timestamp": "2026-11-28T00:00:01.000Z",
            "message": { "id": format!("msg_{call}"), "model": "claude-opus-5-5",
                "content": [{ "type": "tool_use", "id": call, "name": "Agent", "input": input }],
                "usage": { "input_tokens": 1, "output_tokens": 1 } } });
        if let Some(agent) = agent {
            line["agentId"] = agent.into();
        }
        line
    }

    /// The result of `Agent` call `call`, which started agent `started`.
    fn agent_result(call: &str, started: &str, kind: Option<&str>, agent: Option<&str>) -> Value {
        let mut result = json!({ "agentId": started, "status": "async_launched" });
        if let Some(kind) = kind {
            result["agentType"] = kind.into();
        }
        let mut line = json!({ "type": "user", "sessionId": S,
            "timestamp": "2026-11-28T00:00:02.000Z", "toolUseResult": result,
            "message": { "role": "user", "content": [{ "type": "tool_result",
                "tool_use_id": call, "content": "Started." }] } });
        if let Some(agent) = agent {
            line["agentId"] = agent.into();
        }
        line
    }

    #[test]
    fn the_session_file_names_the_kind_of_each_subagent() {
        let path = "/h/.claude/projects/-w-app/s.jsonl";
        let values = [
            json!({ "type": "user", "sessionId": S, "timestamp": "2026-11-28T00:00:00.000Z",
                "message": { "role": "user", "content": "Review it" } }),
            agent_call("toolu_1", Some("code-reviewer"), None),
            agent_call("toolu_2", None, None),
            agent_result("toolu_2", "a2", None, None),
        ];
        let first = threads_of(path, chunk(0, &values), None);
        // The CLI's default type depends on its version: no kind.
        assert_eq!(
            first["threads"],
            json!([{ "sessionID": S, "threadID": "a2" }])
        );
        assert_eq!(
            first["state"]["kinds"],
            json!([["toolu_1", "code-reviewer"]])
        );

        // The result comes in a later chunk: the state remembers the type.
        let next = threads_of(
            path,
            chunk(9000, &[agent_result("toolu_1", "a1", None, None)]),
            Some(first["state"].clone()),
        );
        assert_eq!(
            next["threads"],
            json!([{ "sessionID": S, "threadID": "a1", "kind": "code-reviewer" }])
        );
        assert!(next["state"].get("kinds").is_none());
        // The type the result names wins.
        let named = threads_of(
            path,
            chunk(
                0,
                &[
                    agent_call("toolu_3", Some("general-purpose"), None),
                    agent_result("toolu_3", "a3", Some("Explore"), None),
                ],
            ),
            None,
        );
        assert_eq!(named["threads"][0]["kind"], "Explore");
        assert!(!named.to_string().contains("Check the diff"));
    }

    #[test]
    fn a_subagent_file_describes_its_thread_and_the_agents_it_started() {
        let path = "/h/.claude/projects/-w-app/s/subagents/agent-a1.jsonl";
        let values = [
            json!({ "type": "user", "sessionId": S, "agentId": "a1", "isSidechain": true,
                "timestamp": "2026-11-28T00:00:03.000Z",
                "message": { "role": "user", "content": "Check the diff" } }),
            agent_call("toolu_4", Some("Explore"), Some("a1")),
            agent_result("toolu_4", "a4", None, Some("a1")),
            json!({ "type": "user", "sessionId": S, "agentId": "a1", "isSidechain": true,
                "timestamp": "2026-11-28T00:00:09.000Z",
                "message": { "role": "user", "content": "A later message" } }),
        ];
        let lines = chunk(0, &values);
        let answer = threads_of(path, lines.clone(), None);
        assert_eq!(answer["sessions"], json!([]));
        assert_eq!(
            answer["threads"],
            json!([
                { "sessionID": S, "threadID": "a1", "startedAtMs": 1_795_824_003_000_i64,
                  "updatedAtMs": 1_795_824_009_000_i64,
                  "titleRange": { "start": 0, "end": lines[0]["length"] } },
                { "sessionID": S, "threadID": "a4", "kind": "Explore", "parentThreadID": "a1" }
            ])
        );
        // A later chunk only moves the thread's change time.
        let next = threads_of(
            path,
            chunk(
                9000,
                &[json!({ "type": "user", "sessionId": S, "agentId": "a1",
                    "timestamp": "2026-11-28T00:01:00.000Z",
                    "message": { "role": "user", "content": "More" } })],
            ),
            Some(answer["state"].clone()),
        );
        assert_eq!(
            next["threads"],
            json!([{ "sessionID": S, "threadID": "a1", "updatedAtMs": 1_795_824_060_000_i64 }])
        );

        // A forked agent has no prompt of its own before its first reply.
        let forked = threads_of(
            path,
            chunk(
                0,
                &[
                    json!({ "type": "fork-context-ref", "sessionId": S, "agentId": "a1" }),
                    json!({ "type": "assistant", "sessionId": S, "agentId": "a1",
                        "timestamp": "2026-11-28T00:00:03.000Z",
                        "message": { "id": "m", "model": "claude-opus-5-5", "content": [],
                            "usage": { "input_tokens": 1, "output_tokens": 1 } } }),
                    json!({ "type": "user", "sessionId": S, "agentId": "a1",
                        "message": { "role": "user", "content": "Not the task" } }),
                ],
            ),
            None,
        );
        assert!(forked["threads"][0].get("titleRange").is_none());
    }

    #[test]
    fn the_state_waits_for_a_bounded_number_of_agent_calls() {
        let values: Vec<Value> = (0..200)
            .map(|index| agent_call(&format!("toolu_{index:058}"), Some("general-purpose"), None))
            .collect();
        let answer = threads_of(
            "/h/.claude/projects/-w-app/s.jsonl",
            chunk(0, &values),
            None,
        );
        let kinds = answer["state"]["kinds"].as_array().expect("kinds");
        assert_eq!(kinds.len(), MAX_PENDING_KINDS);
        // The oldest give way.
        assert_eq!(
            kinds[0][0],
            format!("toolu_{:058}", 200 - MAX_PENDING_KINDS)
        );
        assert!(answer["state"].to_string().len() < 64 * 1024);
        let reloaded = State::load(&answer["state"]);
        assert_eq!(reloaded.kinds.len(), MAX_PENDING_KINDS);
    }

    #[test]
    fn refuses_other_sources_and_skips_bad_lines() {
        let mut other = params("/p.jsonl", Vec::new(), None);
        other["sourceID"] = "unknown".into();
        assert!(scan(&other).is_err());
        let lines = vec![
            json!({ "offset": 0, "length": 4, "text": "{no" }),
            json!({ "offset": 4, "length": 0, "text": "{}" }),
        ];
        let answer = scan(&params("/p.jsonl", lines, Some(json!({ "v": 9 })))).expect("scan");
        assert_eq!(answer["sessions"], json!([]));
        assert_eq!(
            answer["state"],
            json!({ "v": 1, "started": [], "titled": [], "named": [], "homed": [] })
        );
    }

    #[test]
    fn tool_calls_carry_the_live_details_when_asked() {
        let text =
            |values: &[Value]| -> Vec<String> { values.iter().map(Value::to_string).collect() };
        let lines = text(&[
            json!({ "type": "assistant", "message": { "content": [
                { "type": "tool_use", "id": "toolu_1", "name": "Read", "input": { "file_path": "/w/main.go", "offset": 3 } },
                { "type": "tool_use", "id": "toolu_2", "name": "TodoWrite", "input": { "todos": [] } }] } }),
            json!({ "type": "user", "message": { "content": [
                { "type": "tool_result", "tool_use_id": "toolu_1", "content": "package main" },
                { "type": "tool_result", "tool_use_id": "toolu_3", "is_error": true, "content": "" }] } }),
        ]);
        let answer = read(
            &json!({ "agentID": "claude", "sourceID": "projects", "mode": "messages",
            "toolCalls": true, "items": [{ "path": "/p", "lines": lines }] }),
        )
        .expect("messages");
        assert_eq!(
            answer["items"][0]["messages"],
            json!([
                { "role": "tool", "text": "", "toolName": "Read", "toolCallID": "toolu_1", "status": "inProgress",
                  "toolKind": "read", "title": "Read(/w/main.go)", "locations": [{ "path": "/w/main.go", "line": 3 }] },
                { "role": "tool", "text": "package main", "toolCallID": "toolu_1", "status": "completed" },
                { "role": "tool", "text": "", "toolCallID": "toolu_3", "status": "failed" }
            ])
        );
    }

    #[test]
    fn shell_calls_carry_their_command_only_when_asked() {
        let lines = vec![json!({ "type": "assistant", "message": { "content": [
            { "type": "tool_use", "id": "toolu_1", "name": "Bash",
              "input": { "command": "ls -la", "description": "List the files" } }] } })
        .to_string()];
        let request = |commands: bool| {
            json!({ "agentID": "claude", "sourceID": "projects", "mode": "messages",
                "toolCalls": true, "toolCommands": commands, "items": [{ "path": "/p", "lines": lines }] })
        };
        let answer = read(&request(true)).expect("messages");
        assert_eq!(
            answer["items"][0]["messages"],
            json!([{ "role": "tool", "text": "", "toolName": "Bash", "toolCallID": "toolu_1",
                "status": "inProgress", "toolKind": "execute", "title": "List the files", "command": "ls -la" }])
        );
        let answer = read(&request(false)).expect("messages");
        assert_eq!(answer["items"][0]["messages"][0]["title"], "Bash(ls -la)");
        assert!(answer["items"][0]["messages"][0].get("command").is_none());
    }

    #[test]
    fn reads_titles_and_messages() {
        let text =
            |values: &[Value]| -> Vec<String> { values.iter().map(Value::to_string).collect() };
        let answer = read(&json!({ "agentID": "claude", "sourceID": "projects", "mode": "titles",
            "items": [
                { "path": "/p", "lines": text(&[json!({ "type": "ai-title", "aiTitle": "Build fix" })]) },
                { "path": "/p", "lines": text(&[json!({ "type": "custom-title", "customTitle": "Release" })]) },
                { "path": "/p", "lines": text(&[json!({ "type": "user", "message": { "content": "a\nb" } })]) },
                { "path": "/p", "lines": [] }
            ] }))
        .expect("titles");
        assert_eq!(
            answer,
            json!({ "items": [{ "title": "Build fix" }, { "title": "Release" }, { "title": "a b" }, {}] })
        );

        let lines = text(&session_lines());
        let answer = read(
            &json!({ "agentID": "claude", "sourceID": "projects", "mode": "messages",
            "items": [{ "path": "/p", "lines": lines }] }),
        )
        .expect("messages");
        let messages = answer["items"][0]["messages"].as_array().expect("messages");
        let roles: Vec<&Value> = messages.iter().map(|m| &m["role"]).collect();
        assert_eq!(roles, vec!["user", "thought", "assistant"]);
        assert_eq!(messages[0]["atMs"], 1_795_824_001_000_i64);

        let tool = read(&json!({ "agentID": "claude", "sourceID": "projects", "mode": "messages",
            "items": [{ "path": "/p", "lines": text(&[json!({ "type": "assistant", "message": {
                "content": [{ "type": "tool_use", "name": "Bash", "input": { "command": "ls" } }] } })]) }] }))
        .expect("tool");
        assert_eq!(
            tool["items"][0]["messages"][0],
            json!({ "role": "tool", "text": "Bash(ls)", "toolName": "Bash" })
        );
        assert!(read(
            &json!({ "agentID": "claude", "sourceID": "projects", "mode": "x", "items": [] })
        )
        .is_err());
    }

    #[test]
    fn reads_tool_results_as_history_without_treating_them_as_prompts() {
        let lines = vec![
            json!({"type": "user", "message": {"content": [{"type": "tool_result",
                "tool_use_id": "call-1", "content": "three files found"}]}}),
            json!({"type": "user", "message": {"content": [{"type": "tool_result",
                "tool_use_id": "call-2", "content": [{"type": "text", "text": "build passed"},
                    {"type": "image", "source": {"data": "not-text"}}]}]}}),
        ];
        assert!(lines.iter().all(|line| prompt_text(line).is_none()));
        assert_eq!(
            messages(&lines, false, false),
            vec![
                json!({"role": "tool", "text": "three files found"}),
                json!({"role": "tool", "text": "build passed"}),
            ]
        );
    }

    #[test]
    fn a_read_answer_fits_cores_result_bound() {
        // Eight prompts of 200 KiB each hold more than one answer may carry.
        let prompt = |n: usize| {
            json!({ "type": "user", "message": { "content": format!("{n}{}", "x".repeat(200 * 1024)) } })
                .to_string()
        };
        let lines: Vec<String> = (0..8).map(prompt).collect();
        let answer = read(
            &json!({ "agentID": "claude", "sourceID": "projects", "mode": "messages",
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
}
