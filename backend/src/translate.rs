//! Claude Code's stream-json protocol as Lithe session events.
//!
//! The translator holds no handle: every method takes the CLI's output lines
//! or a user action and answers [`Effects`], the lines to write to the CLI's
//! standard input and the session events to report. `session.rs` sends them.
//!
//! Only the main conversation is shown. Messages of a subagent (a Task tool
//! run) carry a `parent_tool_use_id` and are skipped; the Task call itself is
//! one tool call. Text and thinking arrive as stream events when the CLI runs
//! with `--include-partial-messages`; the whole assistant message that
//! follows each block repeats them, so a message that streamed is not shown
//! twice. A TodoWrite call is the plan, not a tool call.

use std::collections::{BTreeMap, HashSet};

use serde_json::{json, Map, Value};

use crate::text::{head, label, one_line, tail};
use crate::usage;

/// Longest text of a message, plan entry or tool diff (contract limit).
const MAX_TEXT: usize = 1024 * 1024;
/// Longest ID or label in an event (contract limit).
const MAX_LABEL: usize = 1024;
/// Longest tool call title the translator builds.
const MAX_TITLE: usize = 1000;
/// The tail of a tool's output that is shown.
const MAX_OUTPUT: usize = 64 * 1024;
/// Permission requests Core keeps open at once.
const MAX_PENDING: usize = 16;
/// Entries of one plan.
const MAX_PLAN: usize = 256;
/// Rate-limit windows of one report.
const MAX_WINDOWS: usize = 8;

/// What the model is told when the user denies a tool.
const DENIED: &str = "The user declined this tool use.";
/// What the CLI is told about a control request Lithe does not serve.
const UNSUPPORTED: &str = "Lithe does not handle this request.";

/// The lines to write and the events to report, in order.
#[derive(Debug, Default, PartialEq)]
pub struct Effects {
    pub writes: Vec<String>,
    pub events: Vec<Value>,
}

impl Effects {
    fn write(&mut self, line: Value) {
        // A serialized JSON value has no raw line break.
        self.writes.push(line.to_string());
    }

    fn event(&mut self, event: Value) {
        self.events.push(event);
    }

    /// Streamed text, joined to the previous event when it continues the
    /// same message, so a batch of deltas is one event.
    fn delta(&mut self, turn: u64, role: &str, id: &str, text: &str) {
        if text.is_empty() {
            return;
        }
        if let Some(last) = self.events.last_mut() {
            let continues = last["kind"] == "message"
                && last["delta"] == true
                && last["turn"] == turn
                && last["messageID"] == id;
            if let (true, Some(Value::String(joined))) = (continues, last.get_mut("text")) {
                if joined.len() + text.len() <= MAX_TEXT {
                    joined.push_str(text);
                    return;
                }
            }
        }
        self.event(json!({ "kind": "message", "turn": turn, "role": role,
            "messageID": id, "text": head(text, MAX_TEXT), "delta": true }));
    }
}

/// A permission request the CLI waits on.
struct Pending {
    request_id: Value,
    tool_use_id: Option<String>,
    input: Value,
    suggestions: Option<Value>,
}

/// One native session's translation state.
#[derive(Default)]
pub struct Translator {
    /// The turn the CLI is working on.
    turn: Option<u64>,
    /// The user cancelled the turn; its end is reported as cancelled.
    cancelling: bool,
    /// The last session event, to report only changes.
    reported: Option<Value>,
    /// The ID of the message being streamed.
    message: Option<String>,
    /// Messages whose text or thinking streamed this turn.
    streamed: HashSet<String>,
    /// The message whose whole blocks are being shown, and how many.
    blocks: Option<(String, u64)>,
    /// Tool calls shown this turn.
    tools: HashSet<String>,
    /// TodoWrite calls, which are the plan.
    plans: HashSet<String>,
    /// The model of the last main-conversation request.
    model: Option<String>,
    /// The context the last main-conversation request sent.
    context_used: Option<u64>,
    pending: BTreeMap<String, Pending>,
    permissions: u64,
    requests: u64,
    messages: u64,
    windows: BTreeMap<String, Value>,
}

fn valid_label(value: &str) -> bool {
    (1..=MAX_LABEL).contains(&value.len())
}

fn string<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn is_subagent(message: &Value) -> bool {
    !message["parent_tool_use_id"].is_null()
}

/// Lithe's tool kind of a Claude Code tool.
fn tool_kind(name: &str) -> &'static str {
    match name {
        "Read" | "NotebookRead" => "read",
        "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => "edit",
        "Bash" | "BashOutput" | "KillShell" | "PowerShell" => "execute",
        "Grep" | "Glob" | "LS" => "search",
        "WebFetch" | "WebSearch" => "fetch",
        _ => "other",
    }
}

/// `Name(detail)`: the tool and what it works on, on one line.
pub fn tool_title(name: &str, input: &Value) -> Option<String> {
    let detail = [
        "command",
        "file_path",
        "notebook_path",
        "pattern",
        "path",
        "url",
        "query",
        "description",
    ]
    .iter()
    .find_map(|key| string(input, key).map(one_line).filter(|d| !d.is_empty()));
    let title = match detail {
        Some(detail) => format!("{name}({detail})"),
        None => name.to_string(),
    };
    label(&title, MAX_TITLE)
}

fn locations(name: &str, input: &Value) -> Vec<Value> {
    let Some(path) = string(input, "file_path")
        .or_else(|| string(input, "notebook_path"))
        .filter(|path| !path.is_empty() && path.len() <= MAX_TEXT)
    else {
        return Vec::new();
    };
    let mut location = json!({ "path": path });
    if name == "Read" {
        if let Some(line) = input["offset"].as_u64() {
            location["line"] = line.into();
        }
    }
    vec![location]
}

fn diff(name: &str, input: &Value) -> Option<Value> {
    let path = string(input, "file_path").filter(|path| !path.is_empty())?;
    let (old, new) = match name {
        "Edit" => (
            Some(string(input, "old_string")?),
            string(input, "new_string")?,
        ),
        "Write" => (None, string(input, "content")?),
        _ => return None,
    };
    let fits = |text: &str| text.len() <= MAX_TEXT;
    if !fits(path) || !fits(new) || !old.is_none_or(fits) {
        return None;
    }
    let mut diff = json!({ "path": path, "newText": new });
    if let Some(old) = old {
        diff["oldText"] = old.into();
    }
    Some(diff)
}

/// TodoWrite's list as plan entries.
fn plan(turn: u64, input: &Value) -> Option<Value> {
    let entries: Vec<Value> = input["todos"]
        .as_array()?
        .iter()
        .filter_map(|todo| {
            let content = string(todo, "content").filter(|text| !text.is_empty())?;
            let status = match string(todo, "status") {
                Some("in_progress") => "inProgress",
                Some("completed") => "completed",
                _ => "pending",
            };
            Some(json!({ "content": head(content, MAX_TEXT), "status": status }))
        })
        .take(MAX_PLAN)
        .collect();
    Some(json!({ "kind": "plan", "turn": turn, "entries": entries }))
}

/// The text of a tool result: a string, or the text parts of a list.
fn tool_output(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter(|part| part["type"] == "text")
            .filter_map(|part| string(part, "text"))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn control_response(request_id: &Value, response: Value) -> Value {
    json!({ "type": "control_response", "response": {
        "subtype": "success", "request_id": request_id, "response": response } })
}

fn deny(request_id: &Value, tool_use_id: Option<&str>) -> Value {
    let mut answer = json!({ "behavior": "deny", "message": DENIED });
    if let Some(id) = tool_use_id {
        answer["toolUseID"] = id.into();
    }
    control_response(request_id, answer)
}

impl Translator {
    /// The control request that opens a stream-json session, written once
    /// before the first prompt. Its answer is ignored.
    pub fn initialize(&mut self) -> String {
        self.control("initialize").to_string()
    }

    fn control(&mut self, subtype: &str) -> Value {
        self.requests += 1;
        json!({ "type": "control_request", "request_id": format!("lithe-{}", self.requests),
            "request": { "subtype": subtype } })
    }

    /// The user's prompt starts `turn`.
    pub fn prompt(&mut self, turn: u64, text: &str) -> Effects {
        self.end_turn();
        self.turn = Some(turn);
        let mut effects = Effects::default();
        effects.write(json!({ "type": "user",
            "message": { "role": "user", "content": [{ "type": "text", "text": text }] },
            "parent_tool_use_id": null, "session_id": "" }));
        effects
    }

    /// The user cancelled `turn`; the CLI stops and ends it with a result.
    pub fn cancel(&mut self, turn: u64) -> Effects {
        let mut effects = Effects::default();
        if self.turn == Some(turn) && !self.cancelling {
            self.cancelling = true;
            let interrupt = self.control("interrupt");
            effects.write(interrupt);
        }
        effects
    }

    /// The user answered `permission` with `option`. An answer to a request
    /// the CLI withdrew, or that ended with its turn, changes nothing.
    pub fn decide(&mut self, permission: &str, option: &str) -> Effects {
        let mut effects = Effects::default();
        let Some(pending) = self.pending.remove(permission) else {
            return effects;
        };
        let tool = pending.tool_use_id.as_deref();
        if option != "allow" && option != "allowAlways" {
            effects.write(deny(&pending.request_id, tool));
            return effects;
        }
        let mut answer = json!({ "behavior": "allow", "updatedInput": pending.input });
        if option == "allowAlways" {
            if let Some(suggestions) = pending.suggestions {
                answer["updatedPermissions"] = suggestions;
            }
        }
        if let Some(id) = tool {
            answer["toolUseID"] = id.into();
        }
        effects.write(control_response(&pending.request_id, answer));
        if let (Some(turn), Some(id)) = (self.turn, tool) {
            if self.tools.contains(id) {
                effects.event(json!({ "kind": "toolCall", "turn": turn, "toolCallID": id,
                    "status": "inProgress" }));
            }
        }
        effects
    }

    /// Core refused a permission request's event, so the user never sees
    /// it: the CLI is told the tool was denied instead of waiting forever.
    pub fn refused(&mut self, event: &Value) -> Effects {
        let mut effects = Effects::default();
        if event["kind"] == "permissionRequested" {
            if let Some(pending) =
                string(event, "permission").and_then(|id| self.pending.remove(id))
            {
                effects.write(deny(&pending.request_id, pending.tool_use_id.as_deref()));
            }
        }
        effects
    }

    /// The CLI ended. A turn it was working on fails.
    pub fn exited(&mut self) -> Effects {
        let mut effects = Effects::default();
        if let Some(turn) = self.turn {
            effects.event(json!({ "kind": "turnEnded", "turn": turn, "reason": "failed" }));
        }
        self.end_turn();
        effects
    }

    /// Forgets the turn without reporting its end, for when the SDK already
    /// ended it.
    pub fn abandon(&mut self) {
        self.end_turn();
    }

    fn end_turn(&mut self) {
        self.turn = None;
        self.cancelling = false;
        self.message = None;
        self.streamed.clear();
        self.blocks = None;
        self.tools.clear();
        self.plans.clear();
        self.pending.clear();
    }

    /// Lines the CLI wrote to standard output. A line that is not a JSON
    /// object, such as a warning, is skipped.
    pub fn output(&mut self, lines: &[String]) -> Effects {
        let mut effects = Effects::default();
        for line in lines {
            if let Ok(message @ Value::Object(_)) = serde_json::from_str::<Value>(line) {
                self.message(&message, &mut effects);
            }
        }
        effects
    }

    fn message(&mut self, message: &Value, effects: &mut Effects) {
        match string(message, "type") {
            Some("system") if message["subtype"] == "init" => self.init(message, effects),
            Some("stream_event") if !is_subagent(message) => {
                self.stream(&message["event"], effects)
            }
            Some("assistant") if !is_subagent(message) => self.assistant(message, effects),
            Some("user") if !is_subagent(message) => self.tool_results(message, effects),
            Some("result") => self.result(message, effects),
            Some("rate_limit_event") => self.rate_limit(&message["rate_limit_info"], effects),
            Some("control_request") => self.control_request(message, effects),
            Some("control_cancel_request") => {
                let id = &message["request_id"];
                self.pending.retain(|_, pending| &pending.request_id != id);
            }
            _ => {}
        }
    }

    fn init(&mut self, message: &Value, effects: &mut Effects) {
        let Some(id) = string(message, "session_id").filter(|id| valid_label(id)) else {
            return;
        };
        let mut event = json!({ "kind": "session", "agentSessionID": id });
        if let Some(model) = string(message, "model").filter(|model| valid_label(model)) {
            event["model"] = model.into();
        }
        if let Some(version) =
            string(message, "claude_code_version").filter(|version| valid_label(version))
        {
            event["agentVersion"] = version.into();
        }
        if self.reported.as_ref() != Some(&event) {
            self.reported = Some(event.clone());
            effects.event(event);
        }
    }

    /// Notes the model and context of a main-conversation request.
    fn note_request(&mut self, message: &Value) {
        if let Some(model) =
            string(message, "model").filter(|model| valid_label(model) && !model.starts_with('<'))
        {
            self.model = Some(model.to_string());
        }
        if let Some(used) = usage::context_used(&message["usage"]) {
            self.context_used = Some(used);
        }
    }

    fn stream(&mut self, event: &Value, effects: &mut Effects) {
        match string(event, "type") {
            Some("message_start") => {
                let message = &event["message"];
                self.note_request(message);
                self.message = Some(match string(message, "id").filter(|id| valid_label(id)) {
                    Some(id) => id.to_string(),
                    None => {
                        self.messages += 1;
                        format!("lithe-{}", self.messages)
                    }
                });
            }
            Some("content_block_start") => {
                let Some(turn) = self.turn else { return };
                let block = &event["content_block"];
                if block["type"] == "tool_use" {
                    self.tool_started(turn, block, effects);
                }
            }
            Some("content_block_delta") => {
                let (Some(turn), Some(message), Some(index)) =
                    (self.turn, self.message.clone(), event["index"].as_u64())
                else {
                    return;
                };
                let delta = &event["delta"];
                let (role, text) = match string(delta, "type") {
                    Some("text_delta") => ("assistant", string(delta, "text")),
                    Some("thinking_delta") => ("thought", string(delta, "thinking")),
                    _ => return,
                };
                if let Some(text) = text.filter(|text| !text.is_empty()) {
                    let id = format!("{message}:{index}");
                    if valid_label(&id) {
                        effects.delta(turn, role, &id, text);
                        self.streamed.insert(message);
                    }
                }
            }
            _ => {}
        }
    }

    /// A tool call as soon as its block starts, before its input streams;
    /// the whole message fills in the title.
    fn tool_started(&mut self, turn: u64, block: &Value, effects: &mut Effects) {
        let (Some(id), Some(name)) = (
            string(block, "id").filter(|id| valid_label(id)),
            string(block, "name"),
        ) else {
            return;
        };
        if name == "TodoWrite" {
            self.plans.insert(id.to_string());
            return;
        }
        if self.plans.contains(id) || !self.tools.insert(id.to_string()) {
            return;
        }
        let mut event = json!({ "kind": "toolCall", "turn": turn, "toolCallID": id,
            "status": "pending", "toolKind": tool_kind(name) });
        if let Some(title) = label(name, MAX_TITLE) {
            event["title"] = title.into();
        }
        effects.event(event);
    }

    fn assistant(&mut self, line: &Value, effects: &mut Effects) {
        let message = &line["message"];
        self.note_request(message);
        let Some(turn) = self.turn else { return };
        let id = string(message, "id")
            .filter(|id| valid_label(id))
            .map(str::to_string);
        let blocks = message["content"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        for block in blocks {
            match string(block, "type") {
                Some(kind @ ("text" | "thinking")) => {
                    let (role, key) = if kind == "text" {
                        ("assistant", "text")
                    } else {
                        ("thought", "thinking")
                    };
                    let Some(text) = string(block, key).filter(|text| !text.is_empty()) else {
                        continue;
                    };
                    if id.as_ref().is_some_and(|id| self.streamed.contains(id)) {
                        continue;
                    }
                    let message_id = self.whole_block_id(id.as_deref());
                    effects.event(json!({ "kind": "message", "turn": turn, "role": role,
                        "messageID": message_id, "text": head(text, MAX_TEXT), "delta": false }));
                }
                Some("tool_use") => self.tool_use(turn, block, effects),
                _ => {}
            }
        }
    }

    /// The ID of the next whole text block of message `id`.
    fn whole_block_id(&mut self, id: Option<&str>) -> String {
        let id = match id {
            Some(id) => id.to_string(),
            None => {
                self.messages += 1;
                format!("lithe-{}", self.messages)
            }
        };
        let count = match &mut self.blocks {
            Some((current, count)) if *current == id => {
                *count += 1;
                *count
            }
            _ => {
                self.blocks = Some((id.clone(), 1));
                1
            }
        };
        format!("{}:a{count}", head(&id, MAX_LABEL - 24))
    }

    fn tool_use(&mut self, turn: u64, block: &Value, effects: &mut Effects) {
        let Some(id) = string(block, "id").filter(|id| valid_label(id)) else {
            return;
        };
        let name = string(block, "name").unwrap_or("tool");
        let input = &block["input"];
        if name == "TodoWrite" || self.plans.contains(id) {
            self.plans.insert(id.to_string());
            if let Some(plan) = plan(turn, input) {
                effects.event(plan);
            }
            return;
        }
        self.tools.insert(id.to_string());
        let mut event = json!({ "kind": "toolCall", "turn": turn, "toolCallID": id,
            "status": "pending", "toolKind": tool_kind(name) });
        if let Some(title) = tool_title(name, input) {
            event["title"] = title.into();
        }
        let locations = locations(name, input);
        if !locations.is_empty() {
            event["locations"] = locations.into();
        }
        if let Some(diff) = diff(name, input) {
            event["diff"] = diff;
        }
        effects.event(event);
    }

    fn tool_results(&mut self, line: &Value, effects: &mut Effects) {
        let Some(turn) = self.turn else { return };
        let Some(blocks) = line["message"]["content"].as_array() else {
            return;
        };
        for block in blocks.iter().filter(|block| block["type"] == "tool_result") {
            let Some(id) = string(block, "tool_use_id").filter(|id| self.tools.contains(*id))
            else {
                continue;
            };
            let status = if block["is_error"] == true {
                "failed"
            } else {
                "completed"
            };
            let mut event =
                json!({ "kind": "toolCall", "turn": turn, "toolCallID": id, "status": status });
            let output = tool_output(&block["content"]);
            if !output.is_empty() {
                event["output"] = tail(&output, MAX_OUTPUT).into();
            }
            effects.event(event);
        }
    }

    fn result(&mut self, result: &Value, effects: &mut Effects) {
        let Some(turn) = self.turn else { return };
        let mut usage = json!({ "kind": "usage", "turn": turn,
            "tokens": Value::Object(usage::tokens(&result["usage"])) });
        if let Some(model) = &self.model {
            usage["model"] = model.as_str().into();
            if let Some(window) = context_window(&result["modelUsage"], model) {
                usage["contextWindow"] = window.into();
            }
        }
        if let Some(used) = self.context_used {
            usage["contextUsed"] = used.into();
        }
        if let Some(cost) = result["total_cost_usd"]
            .as_f64()
            .filter(|cost| cost.is_finite() && *cost >= 0.0)
        {
            usage["costUsd"] = cost.into();
        }
        effects.event(usage);

        let subtype = string(result, "subtype").unwrap_or_default();
        let stop = string(result, "stop_reason");
        let failed = result["is_error"] == true;
        let reason = if self.cancelling {
            "cancelled"
        } else if subtype == "error_max_turns" {
            "maxTurns"
        } else if stop == Some("refusal") {
            "refused"
        } else if stop == Some("max_tokens") {
            "maxTokens"
        } else if subtype == "success" && !failed {
            "completed"
        } else {
            "failed"
        };
        let mut ended = json!({ "kind": "turnEnded", "turn": turn, "reason": reason });
        if reason == "failed" {
            let errors: Vec<&str> = result["errors"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default()
                .iter()
                .filter_map(Value::as_str)
                .collect();
            let message = if errors.is_empty() {
                string(result, "result").unwrap_or_default().to_string()
            } else {
                errors.join("\n")
            };
            let message = head(message.trim(), MAX_TEXT);
            if !message.is_empty() {
                ended["message"] = message.into();
            }
        }
        effects.event(ended);
        self.end_turn();
    }

    /// The account's limits. A current CLI sends every window in
    /// `unifiedWindows`; an older one sends one window at the top level.
    /// Every report repeats all windows seen.
    fn rate_limit(&mut self, info: &Value, effects: &mut Effects) {
        let changed = match info["unifiedWindows"].as_object() {
            Some(windows) => windows.iter().fold(false, |changed, (id, window)| {
                self.window(id, window) || changed
            }),
            None => string(info, "rateLimitType").is_some_and(|id| self.window(id, info)),
        };
        if changed {
            let windows: Vec<Value> = self.windows.values().cloned().collect();
            effects.event(json!({ "kind": "rateLimits", "windows": windows }));
        }
    }

    /// Notes one window, `{utilization?, resetsAt?, status?}`; false for a
    /// window Lithe does not know the length of, or without a usage.
    fn window(&mut self, id: &str, info: &Value) -> bool {
        let (id, label, minutes) = match id {
            "five_hour" => ("five_hour", None, 300),
            "seven_day" => ("seven_day", None, 10_080),
            "seven_day_opus" => ("seven_day_opus", Some("Opus"), 10_080),
            "seven_day_sonnet" => ("seven_day_sonnet", Some("Sonnet"), 10_080),
            _ => return false,
        };
        let used = match info["utilization"].as_f64() {
            // Hundredths of a percent, so 0.17 shows as 17 and not 17.000000000000004.
            Some(share) if share.is_finite() => {
                ((share * 10_000.0).round() / 100.0).clamp(0.0, 100.0)
            }
            _ if info["status"] == "rejected" => 100.0,
            _ => return false,
        };
        let mut window = json!({ "id": id, "usedPercent": used, "windowMinutes": minutes });
        if let Some(label) = label {
            window["label"] = label.into();
        }
        if let Some(resets) = info["resetsAt"]
            .as_f64()
            .filter(|at| at.is_finite() && *at > 0.0)
        {
            window["resetsAtMs"] = ((resets * 1000.0) as i64).into();
        }
        if self.windows.len() >= MAX_WINDOWS && !self.windows.contains_key(id) {
            return false;
        }
        self.windows.insert(id.to_string(), window);
        true
    }

    fn control_request(&mut self, message: &Value, effects: &mut Effects) {
        let request_id = &message["request_id"];
        if !request_id.is_string() {
            return;
        }
        let request = &message["request"];
        if request["subtype"] != "can_use_tool" {
            effects.write(json!({ "type": "control_response", "response": {
                "subtype": "error", "request_id": request_id, "error": UNSUPPORTED } }));
            return;
        }
        let tool_use_id = string(request, "tool_use_id").filter(|id| valid_label(id));
        let Some(turn) = self.turn.filter(|_| self.pending.len() < MAX_PENDING) else {
            effects.write(deny(request_id, tool_use_id));
            return;
        };
        let tool = string(request, "tool_name").unwrap_or("tool");
        let input = request.get("input").cloned().unwrap_or_else(|| json!({}));
        let title = string(request, "title")
            .map(|title| head(title.trim(), MAX_TEXT).to_string())
            .filter(|title| !title.is_empty())
            .or_else(|| tool_title(tool, &input))
            .unwrap_or_else(|| "tool".to_string());
        let suggestions = request
            .get("permission_suggestions")
            .filter(|value| value.as_array().is_some_and(|list| !list.is_empty()))
            .cloned();
        self.permissions += 1;
        let permission = format!("p{}", self.permissions);
        let mut options =
            vec![json!({ "id": "allow", "label": "Allow", "optionKind": "allowOnce" })];
        if suggestions.is_some() {
            options.push(
                json!({ "id": "allowAlways", "label": "Always allow", "optionKind": "allowAlways" }),
            );
        }
        options.push(json!({ "id": "deny", "label": "Deny", "optionKind": "rejectOnce" }));
        let mut event = json!({ "kind": "permissionRequested", "turn": turn,
            "permission": permission, "title": title, "options": options });
        let shown = tool_use_id.filter(|id| self.tools.contains(*id));
        if let Some(id) = shown {
            event["toolCallID"] = id.into();
        }
        self.pending.insert(
            permission,
            Pending {
                request_id: request_id.clone(),
                tool_use_id: tool_use_id.map(str::to_string),
                input,
                suggestions,
            },
        );
        effects.event(event);
    }
}

/// The context window `modelUsage` gives for `model`, matched exactly or by
/// a key that names the model with a suffix such as `[1m]`.
fn context_window(model_usage: &Value, model: &str) -> Option<u64> {
    let models: &Map<String, Value> = model_usage.as_object()?;
    let entry = models.get(model).or_else(|| {
        models
            .iter()
            .find(|(key, _)| key.starts_with(model))
            .map(|(_, entry)| entry)
    })?;
    entry["contextWindow"].as_u64().filter(|window| *window > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(values: &[Value]) -> Vec<String> {
        values.iter().map(Value::to_string).collect()
    }

    fn written(effects: &Effects) -> Vec<Value> {
        effects
            .writes
            .iter()
            .map(|line| serde_json::from_str(line).expect("JSON"))
            .collect()
    }

    fn stream(event: Value) -> Value {
        json!({ "type": "stream_event", "event": event, "parent_tool_use_id": null })
    }

    #[test]
    fn a_prompt_is_one_user_line_and_init_reports_the_session_once() {
        let mut translator = Translator::default();
        let init = translator.initialize();
        assert!(init.contains("\"initialize\""), "{init}");
        let effects = translator.prompt(1, "line one\nline two");
        let user = &written(&effects)[0];
        assert_eq!(user["type"], "user");
        assert_eq!(user["message"]["content"][0]["text"], "line one\nline two");
        assert!(!effects.writes[0].contains('\n'));

        let line = json!({ "type": "system", "subtype": "init", "session_id": "s-1",
            "model": "claude-opus-5-5", "claude_code_version": "2.9.0", "cwd": "/w" });
        let first = translator.output(&lines(std::slice::from_ref(&line)));
        assert_eq!(
            first.events,
            vec![json!({ "kind": "session", "agentSessionID": "s-1",
                "model": "claude-opus-5-5", "agentVersion": "2.9.0" })]
        );
        assert!(translator.output(&lines(&[line])).events.is_empty());
    }

    #[test]
    fn streamed_text_is_joined_and_not_repeated_by_the_whole_message() {
        let mut translator = Translator::default();
        translator.prompt(1, "hi");
        let effects = translator.output(&lines(&[
            stream(json!({ "type": "message_start", "message": { "id": "msg_1",
                "model": "claude-opus-5-5", "usage": { "input_tokens": 5, "cache_read_input_tokens": 100 } } })),
            stream(json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "thinking" } })),
            stream(json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "thinking_delta", "thinking": "Let me " } })),
            stream(json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "thinking_delta", "thinking": "think." } })),
            stream(json!({ "type": "content_block_delta", "index": 1, "delta": { "type": "text_delta", "text": "Hello" } })),
            stream(json!({ "type": "content_block_delta", "index": 1, "delta": { "type": "text_delta", "text": "" } })),
            json!({ "type": "assistant", "parent_tool_use_id": null, "message": { "id": "msg_1",
                "model": "claude-opus-5-5", "content": [{ "type": "text", "text": "Hello" }] } }),
        ]));
        assert_eq!(
            effects.events,
            vec![
                json!({ "kind": "message", "turn": 1, "role": "thought", "messageID": "msg_1:0",
                    "text": "Let me think.", "delta": true }),
                json!({ "kind": "message", "turn": 1, "role": "assistant", "messageID": "msg_1:1",
                    "text": "Hello", "delta": true }),
            ]
        );
    }

    #[test]
    fn whole_messages_show_when_nothing_streamed() {
        let mut translator = Translator::default();
        translator.prompt(2, "hi");
        let effects = translator.output(&lines(&[
            json!({ "type": "assistant", "parent_tool_use_id": null, "message": { "id": "msg_2",
                "content": [{ "type": "thinking", "thinking": "Hmm." }] } }),
            json!({ "type": "assistant", "parent_tool_use_id": null, "message": { "id": "msg_2",
                "content": [{ "type": "text", "text": "Done." }] } }),
            // A subagent's message is not part of the conversation.
            json!({ "type": "assistant", "parent_tool_use_id": "toolu_task", "message": { "id": "msg_3",
                "content": [{ "type": "text", "text": "inside" }] } }),
        ]));
        let ids: Vec<&Value> = effects.events.iter().map(|e| &e["messageID"]).collect();
        assert_eq!(ids, vec!["msg_2:a1", "msg_2:a2"]);
        assert_eq!(effects.events[0]["role"], "thought");
        assert_eq!(effects.events[1]["delta"], false);
    }

    #[test]
    fn tool_calls_carry_title_kind_location_diff_and_output() {
        let mut translator = Translator::default();
        translator.prompt(1, "edit");
        let started = translator.output(&lines(&[stream(json!({ "type": "content_block_start",
            "index": 2, "content_block": { "type": "tool_use", "id": "toolu_1", "name": "Edit", "input": {} } }))]));
        assert_eq!(
            started.events,
            vec![
                json!({ "kind": "toolCall", "turn": 1, "toolCallID": "toolu_1",
                "status": "pending", "toolKind": "edit", "title": "Edit" })
            ]
        );
        let effects = translator.output(&lines(&[
            json!({ "type": "assistant", "parent_tool_use_id": null, "message": { "id": "msg_1",
                "content": [{ "type": "tool_use", "id": "toolu_1", "name": "Edit", "input": {
                    "file_path": "/w/a.rs", "old_string": "a", "new_string": "b" } }] } }),
            json!({ "type": "user", "parent_tool_use_id": null, "message": { "role": "user",
                "content": [{ "type": "tool_result", "tool_use_id": "toolu_1",
                    "content": [{ "type": "text", "text": "ok" }] }] } }),
        ]));
        assert_eq!(
            effects.events[0],
            json!({ "kind": "toolCall", "turn": 1, "toolCallID": "toolu_1", "status": "pending",
                "toolKind": "edit", "title": "Edit(/w/a.rs)",
                "locations": [{ "path": "/w/a.rs" }],
                "diff": { "path": "/w/a.rs", "oldText": "a", "newText": "b" } })
        );
        assert_eq!(
            effects.events[1],
            json!({ "kind": "toolCall", "turn": 1, "toolCallID": "toolu_1",
                "status": "completed", "output": "ok" })
        );
        assert_eq!(
            tool_title("Bash", &json!({ "command": "ls\n-la" })).as_deref(),
            Some("Bash(ls -la)")
        );
        assert_eq!(tool_kind("mcp__github__search"), "other");
    }

    #[test]
    fn todo_write_is_the_plan() {
        let mut translator = Translator::default();
        translator.prompt(1, "plan");
        let effects = translator.output(&lines(&[
            stream(json!({ "type": "content_block_start", "index": 0,
                "content_block": { "type": "tool_use", "id": "toolu_t", "name": "TodoWrite" } })),
            json!({ "type": "assistant", "parent_tool_use_id": null, "message": { "id": "m",
                "content": [{ "type": "tool_use", "id": "toolu_t", "name": "TodoWrite", "input": { "todos": [
                    { "content": "Read", "status": "completed", "activeForm": "Reading" },
                    { "content": "Write", "status": "in_progress", "activeForm": "Writing" },
                    { "content": "", "status": "pending" }
                ] } }] } }),
            json!({ "type": "user", "parent_tool_use_id": null, "message": { "content": [
                { "type": "tool_result", "tool_use_id": "toolu_t", "content": "saved" }] } }),
        ]));
        assert_eq!(
            effects.events,
            vec![json!({ "kind": "plan", "turn": 1, "entries": [
                { "content": "Read", "status": "completed" },
                { "content": "Write", "status": "inProgress" }
            ] })]
        );
    }

    #[test]
    fn permissions_are_asked_answered_and_denied_when_unseen() {
        let mut translator = Translator::default();
        translator.prompt(1, "run");
        translator.output(&lines(&[
            json!({ "type": "assistant", "parent_tool_use_id": null,
            "message": { "id": "m", "content": [{ "type": "tool_use", "id": "toolu_b",
                "name": "Bash", "input": { "command": "make" } }] } }),
        ]));
        let request = json!({ "type": "control_request", "request_id": "r-1", "request": {
            "subtype": "can_use_tool", "tool_name": "Bash", "input": { "command": "make" },
            "tool_use_id": "toolu_b", "permission_suggestions": [{ "type": "addRules" }] } });
        let asked = translator.output(&lines(std::slice::from_ref(&request)));
        assert_eq!(
            asked.events,
            vec![
                json!({ "kind": "permissionRequested", "turn": 1, "permission": "p1",
                "title": "Bash(make)", "toolCallID": "toolu_b", "options": [
                    { "id": "allow", "label": "Allow", "optionKind": "allowOnce" },
                    { "id": "allowAlways", "label": "Always allow", "optionKind": "allowAlways" },
                    { "id": "deny", "label": "Deny", "optionKind": "rejectOnce" }
                ] })
            ]
        );
        let allowed = translator.decide("p1", "allowAlways");
        let answer = &written(&allowed)[0]["response"];
        assert_eq!(answer["request_id"], "r-1");
        assert_eq!(answer["response"]["behavior"], "allow");
        assert_eq!(
            answer["response"]["updatedInput"],
            json!({ "command": "make" })
        );
        assert_eq!(
            answer["response"]["updatedPermissions"],
            json!([{ "type": "addRules" }])
        );
        assert_eq!(allowed.events[0]["status"], "inProgress");
        // A second answer to the same request changes nothing.
        assert_eq!(translator.decide("p1", "deny"), Effects::default());

        // A refused event is a denial.
        let again = translator.output(&lines(&[request]));
        let denied = translator.refused(&again.events[0]);
        assert_eq!(
            written(&denied)[0]["response"]["response"]["behavior"],
            "deny"
        );

        // Outside a turn the CLI is denied at once.
        let mut idle = Translator::default();
        let effects = idle.output(&lines(&[
            json!({ "type": "control_request", "request_id": "r-9",
            "request": { "subtype": "can_use_tool", "tool_name": "Bash", "input": {} } }),
        ]));
        assert!(effects.events.is_empty());
        assert_eq!(
            written(&effects)[0]["response"]["response"]["behavior"],
            "deny"
        );
        // Other control requests are answered with an error.
        let other = idle.output(&lines(&[
            json!({ "type": "control_request", "request_id": "r-10",
            "request": { "subtype": "hook_callback" } }),
        ]));
        assert_eq!(written(&other)[0]["response"]["subtype"], "error");
    }

    #[test]
    fn the_result_reports_usage_and_how_the_turn_ended() {
        let mut translator = Translator::default();
        translator.prompt(3, "go");
        translator.output(&lines(&[stream(json!({ "type": "message_start", "message": {
            "id": "msg_9", "model": "claude-opus-5-5", "usage": {
                "input_tokens": 10, "cache_read_input_tokens": 1000, "cache_creation_input_tokens": 90 } } }))]));
        let effects = translator.output(&lines(&[json!({ "type": "result", "subtype": "success",
            "is_error": false, "stop_reason": "end_turn", "total_cost_usd": 0.25,
            "usage": { "input_tokens": 20, "output_tokens": 7, "cache_read_input_tokens": 2000 },
            "modelUsage": { "claude-opus-5-5[1m]": { "contextWindow": 1_000_000 } } })]));
        assert_eq!(
            effects.events,
            vec![
                json!({ "kind": "usage", "turn": 3, "model": "claude-opus-5-5",
                    "tokens": { "input": 20, "output": 7, "cacheRead": 2000 },
                    "contextUsed": 1100, "contextWindow": 1_000_000, "costUsd": 0.25 }),
                json!({ "kind": "turnEnded", "turn": 3, "reason": "completed" }),
            ]
        );
        // The turn is over: a late line reports nothing.
        assert!(translator
            .output(&lines(&[json!({ "type": "result", "subtype": "success" })]))
            .events
            .is_empty());

        translator.prompt(4, "again");
        let failed = translator.output(&lines(&[json!({ "type": "result",
            "subtype": "error_during_execution", "is_error": true, "errors": ["boom"] })]));
        assert_eq!(
            failed.events[1],
            json!({ "kind": "turnEnded", "turn": 4, "reason": "failed", "message": "boom" })
        );

        translator.prompt(5, "stop");
        let interrupt = translator.cancel(5);
        assert_eq!(written(&interrupt)[0]["request"]["subtype"], "interrupt");
        assert!(translator.cancel(5).writes.is_empty());
        let cancelled = translator.output(&lines(&[json!({ "type": "result",
            "subtype": "error_during_execution", "is_error": true })]));
        assert_eq!(cancelled.events[1]["reason"], "cancelled");

        translator.prompt(6, "crash");
        assert_eq!(
            translator.exited().events,
            vec![json!({ "kind": "turnEnded", "turn": 6, "reason": "failed" })]
        );
    }

    #[test]
    fn rate_limits_report_every_window_seen() {
        let mut translator = Translator::default();
        translator.output(&lines(&[
            json!({ "type": "rate_limit_event", "rate_limit_info": {
            "status": "allowed_warning", "rateLimitType": "five_hour", "utilization": 0.8,
            "resetsAt": 1_795_824_000 } }),
        ]));
        let effects = translator.output(&lines(&[
            json!({ "type": "rate_limit_event", "rate_limit_info": { "status": "rejected",
                "rateLimitType": "seven_day_opus" } }),
            json!({ "type": "rate_limit_event", "rate_limit_info": { "status": "allowed",
                "rateLimitType": "overage", "utilization": 0.1 } }),
        ]));
        assert_eq!(
            effects.events,
            vec![json!({ "kind": "rateLimits", "windows": [
                { "id": "five_hour", "usedPercent": 80.0, "windowMinutes": 300,
                  "resetsAtMs": 1_795_824_000_000_i64 },
                { "id": "seven_day_opus", "label": "Opus", "usedPercent": 100.0, "windowMinutes": 10_080 }
            ] })]
        );
    }

    /// The shape Claude Code 2.1 sends: every window at once, the top-level
    /// type naming only the one closest to its limit.
    #[test]
    fn unified_windows_report_all_windows_in_one_event() {
        let mut translator = Translator::default();
        let effects = translator.output(&lines(&[json!({ "type": "rate_limit_event",
            "rate_limit_info": { "status": "allowed", "rateLimitType": "five_hour",
                "resetsAt": 1_795_837_200, "isUsingOverage": false,
                "unifiedWindows": {
                    "five_hour": { "utilization": 0.17, "resetsAt": 1_795_837_200, "status": "allowed" },
                    "seven_day": { "utilization": 0.14, "resetsAt": 1_796_385_600, "status": "allowed" },
                    "overage": { "utilization": 0.5 }
                } } })]));
        assert_eq!(
            effects.events,
            vec![json!({ "kind": "rateLimits", "windows": [
                { "id": "five_hour", "usedPercent": 17.0, "windowMinutes": 300,
                  "resetsAtMs": 1_795_837_200_000_i64 },
                { "id": "seven_day", "usedPercent": 14.0, "windowMinutes": 10_080,
                  "resetsAtMs": 1_796_385_600_000_i64 }
            ] })]
        );
        // Nothing Lithe shows changed: no event.
        let quiet = translator.output(&lines(&[json!({ "type": "rate_limit_event",
            "rate_limit_info": { "unifiedWindows": { "overage": { "utilization": 0.6 } } } })]));
        assert!(quiet.events.is_empty());
    }
}
