//! `agy acp` (Agent Client Protocol v1) stdio JSON-RPC as Lithe session events.
//!
//! Pure state machine: takes lines from `agy acp` or user actions and returns
//! [`Effects`] (lines to write to `agy acp` stdin and events to report to
//! Lithe Core). `session.rs` performs the I/O.
//!
//! Lifecycle:
//! 1. `initialize()` sends ACP `initialize` (`protocolVersion: 1`).
//! 2. On `initialize` result, sends `session/load` (if resuming) or `session/new`.
//! 3. On session open result, emits `session` and `configOptions` events, and
//!    flushes any prompt queued while the session was opening.
//! 4. During a turn, `session/update` notifications stream assistant text,
//!    thinking text, tool calls (with locations/diffs/output), plans, config
//!    option updates, and usage. `session/request_permission` requests become
//!    Lithe `permissionRequested` events and are answered with JSON-RPC results.

use std::collections::{HashMap, HashSet};

use lithe_plugin_sdk::AgentComposerKind;
use serde_json::{json, Value};

use crate::composer::{self, Catalog};

use crate::text::{head, label, one_line, tail};
use crate::usage::Counts;

/// Contract bounds.
const MAX_TEXT: usize = 1024 * 1024;
const MAX_LABEL: usize = 1024;
const MAX_TITLE: usize = 1000;
const MAX_OUTPUT: usize = 64 * 1024;
const MAX_LOCATIONS: usize = 64;
const MAX_PENDING: usize = 16;
const MAX_PERMISSION_OPTIONS: usize = 8;
const MAX_COMMAND: usize = 1024 * 1024;
const MAX_PLAN_ENTRIES: usize = 256;
/// Most settings, and most values of one, Core takes in a settings report.
const MAX_CONFIG_OPTIONS: usize = 16;
const MAX_CONFIG_VALUES: usize = 128;

/// The commands Antigravity CLI builds in (agy 1.5.29). ACP reports them in
/// one list with the skills it found, which the CLI's users add, and gives
/// no flag telling them apart; every other name there is a skill.
const BUILT_IN_COMMANDS: [&str; 9] = [
    "goal", "compact", "schedule", "browser", "plan", "grill-me", "teamwork", "learn", "boost",
];

/// Lines to write to `agy acp` and events to report to Lithe Core.
#[derive(Debug, Default, PartialEq)]
pub struct Effects {
    pub writes: Vec<String>,
    pub events: Vec<Value>,
}

impl Effects {
    fn write(&mut self, line: Value) {
        self.writes.push(line.to_string());
    }

    fn event(&mut self, event: Value) {
        self.events.push(event);
    }
}

/// An inline image ready for an ACP `image` content block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageBlock {
    pub media_type: String,
    pub data: String,
}

#[derive(Debug, Default)]
struct ToolCall {
    title: String,
    kind: Option<&'static str>,
    command: Option<String>,
    locations: Vec<Value>,
    diff: Option<Value>,
    output: String,
}

#[derive(Debug)]
struct PendingPermission {
    rpc_id: Value,
    options: HashSet<String>,
}

#[derive(Debug)]
enum RequestKind {
    Initialize,
    OpenSession,
    Prompt(u64),
    SetConfig,
}

#[derive(Debug)]
struct QueuedPrompt {
    turn: u64,
    text: String,
    images: Vec<ImageBlock>,
}

pub struct Translator {
    cwd: String,
    resume: Option<String>,
    session_id: Option<String>,
    next_id: u64,
    in_flight: HashMap<u64, RequestKind>,
    queued_prompt: Option<QueuedPrompt>,
    turn: Option<u64>,
    turn_cancelled: bool,
    message_seq: u64,
    active_text_id: Option<String>,
    active_thought_id: Option<String>,
    tools: HashMap<String, ToolCall>,
    pending_permissions: HashMap<String, PendingPermission>,
    usage: Counts,
    current_model: Option<String>,
    current_effort: Option<String>,
    config_options: Vec<Value>,
    noted: HashSet<&'static str>,
    tool_commands: bool,
    catalog: Catalog,
    opening_commands: Option<(String, Value)>,
}

impl Translator {
    pub fn new(cwd: &str, resume: Option<&str>) -> Self {
        Self {
            cwd: cwd.to_string(),
            resume: resume.map(str::to_string),
            session_id: None,
            next_id: 1,
            in_flight: HashMap::new(),
            queued_prompt: None,
            turn: None,
            turn_cancelled: false,
            message_seq: 0,
            active_text_id: None,
            active_thought_id: None,
            tools: HashMap::new(),
            pending_permissions: HashMap::new(),
            usage: Counts::default(),
            current_model: None,
            current_effort: None,
            config_options: Vec::new(),
            noted: HashSet::new(),
            tool_commands: false,
            catalog: Catalog::default(),
            opening_commands: None,
        }
    }

    pub fn with_tool_commands(mut self, tool_commands: bool) -> Self {
        self.tool_commands = tool_commands;
        self
    }

    pub fn with_composer_items(mut self, enabled: bool) -> Self {
        self.catalog.enabled = enabled;
        self
    }

    /// Offers the MCP servers the CLI loads for `$` references; ACP reports
    /// none. With no servers the group stays out, so a session that reports
    /// nothing else leaves Core on the library's list.
    pub fn with_mcp_servers(mut self, names: &[String]) -> Self {
        let items: Vec<_> = names
            .iter()
            .filter_map(|name| composer::item(AgentComposerKind::Mcp, name, name, None, None, None))
            .collect();
        if !items.is_empty() {
            self.catalog.replace("mcp", items);
        }
        self
    }

    /// Sends the ACP `initialize` handshake.
    pub fn initialize(&mut self) -> String {
        let id = self.alloc_id(RequestKind::Initialize);
        json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "initialize",
            "params": {
                "protocolVersion": 1,
                "clientCapabilities": {},
                "clientInfo": {
                    "name": "lithe",
                    "version": env!("CARGO_PKG_VERSION"),
                }
            }
        })
        .to_string()
    }

    /// Sends a user prompt (or queues it until `session/new` / `session/load` finishes).
    pub fn prompt(&mut self, turn: u64, text: &str, images: Vec<ImageBlock>) -> Effects {
        let mut effects = Effects::default();
        self.turn = Some(turn);
        self.turn_cancelled = false;
        self.message_seq = self.message_seq.saturating_add(1);
        self.active_text_id = None;
        self.active_thought_id = None;
        self.tools.clear();
        self.usage = Counts::default();

        if let Some(session_id) = self.session_id.clone() {
            self.write_prompt(&session_id, turn, text, &images, &mut effects);
        } else {
            self.queued_prompt = Some(QueuedPrompt {
                turn,
                text: text.to_string(),
                images,
            });
        }
        effects
    }

    /// Forgets the current turn when writing to the CLI fails.
    pub fn abandon(&mut self) {
        self.turn = None;
        self.queued_prompt = None;
        self.active_text_id = None;
        self.active_thought_id = None;
    }

    /// Cancels the active turn via ACP `session/cancel`.
    pub fn cancel(&mut self, turn: u64) -> Effects {
        let mut effects = Effects::default();
        if self.turn != Some(turn) {
            return effects;
        }
        self.turn_cancelled = true;
        if let Some(session_id) = &self.session_id {
            effects.write(json!({
                "jsonrpc": "2.0",
                "method": "session/cancel",
                "params": { "sessionId": session_id }
            }));
        }
        effects
    }

    /// Answers a pending `session/request_permission` request from `agy acp`.
    pub fn decide(&mut self, permission: &str, option: &str) -> Effects {
        let mut effects = Effects::default();
        let Some(pending) = self.pending_permissions.remove(permission) else {
            return effects;
        };
        let outcome = if pending.options.contains(option) {
            json!({ "outcome": "selected", "optionId": option })
        } else {
            json!({ "outcome": "cancelled" })
        };
        effects.write(json!({
            "jsonrpc": "2.0",
            "id": pending.rpc_id,
            "result": { "outcome": outcome }
        }));
        effects
    }

    /// If Core refused a `permissionRequested` event, cancel it so `agy acp`
    /// never hangs, and tell the user: the CLI reads the cancellation as a
    /// denial, so without the notice the turn would stop with no reason shown.
    pub fn refused(&mut self, event: &Value) -> Effects {
        let mut effects = Effects::default();
        if event["kind"] == "permissionRequested" {
            if let Some(permission) = event["permission"].as_str() {
                if let Some(pending) = self.pending_permissions.remove(permission) {
                    effects.write(cancel_permission(pending.rpc_id));
                    let title = event["title"].as_str().unwrap_or("Permission requested");
                    self.notice(
                        &mut effects,
                        "warning",
                        &format!(
                            "Lithe could not show Antigravity's permission request \"{title}\", so it was declined."
                        ),
                        "antigravity.permissionRefused",
                    );
                }
            }
        }
        effects
    }

    /// Updates a session config option (`model`, `thought_level`, `mode`).
    pub fn set_setting(&mut self, option: &str, value: &str) -> Effects {
        let mut effects = Effects::default();
        let Some(session_id) = self.session_id.clone() else {
            return effects;
        };
        if !self.is_valid_option(option, value) {
            self.emit_config_options(&mut effects);
            return effects;
        }
        let id = self.alloc_id(RequestKind::SetConfig);
        effects.write(json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "session/set_config_option",
            "params": {
                "sessionId": session_id,
                "configId": option,
                "value": value,
            }
        }));
        effects
    }

    /// Processes stdout lines from `agy acp`.
    pub fn output(&mut self, lines: &[String]) -> Effects {
        let mut effects = Effects::default();
        for line in lines {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(message) = serde_json::from_str::<Value>(trimmed) else {
                continue;
            };
            self.handle_message(&message, &mut effects);
        }
        effects
    }

    /// Ends any active turn when the `agy acp` process exits.
    pub fn exited(&mut self) -> Effects {
        let mut effects = Effects::default();
        let reason = if self.turn_cancelled {
            "cancelled"
        } else {
            "failed"
        };
        let msg = if self.turn_cancelled {
            None
        } else {
            Some("Antigravity CLI exited unexpectedly.".to_string())
        };
        self.end_turn(&mut effects, reason, msg);
        effects
    }

    fn alloc_id(&mut self, kind: RequestKind) -> u64 {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        self.in_flight.insert(id, kind);
        id
    }

    fn write_prompt(
        &mut self,
        session_id: &str,
        turn: u64,
        text: &str,
        images: &[ImageBlock],
        effects: &mut Effects,
    ) {
        let mut blocks = Vec::with_capacity(images.len() + 1);
        for img in images {
            blocks.push(json!({
                "type": "image",
                "data": img.data,
                "mimeType": img.media_type,
            }));
        }
        blocks.push(json!({
            "type": "text",
            "text": text,
        }));
        let id = self.alloc_id(RequestKind::Prompt(turn));
        effects.write(json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "session/prompt",
            "params": {
                "sessionId": session_id,
                "prompt": blocks,
            }
        }));
    }

    fn handle_message(&mut self, message: &Value, effects: &mut Effects) {
        let has_method = message["method"].is_string();
        let has_id = !message["id"].is_null();

        if has_method && has_id {
            // Server -> client JSON-RPC request (e.g., session/request_permission).
            self.handle_request(message, effects);
        } else if has_method {
            // Server -> client JSON-RPC notification (e.g., session/update).
            self.handle_notification(message, effects);
        } else if has_id {
            // Response to a client -> server JSON-RPC request.
            self.handle_response(message, effects);
        }
    }

    fn handle_response(&mut self, message: &Value, effects: &mut Effects) {
        let Some(id) = message["id"].as_u64() else {
            return;
        };
        let Some(kind) = self.in_flight.remove(&id) else {
            return;
        };
        if let Some(error) = message.get("error").filter(|v| !v.is_null()) {
            let err_msg = error["message"]
                .as_str()
                .map(one_line)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "Antigravity CLI returned an error.".to_string());
            let code = error["code"].as_i64();
            match kind {
                RequestKind::Initialize | RequestKind::OpenSession => {
                    let notice_text = if code == Some(-32000) {
                        "Antigravity CLI requires authentication. Sign in via `agy` in the terminal first."
                            .to_string()
                    } else {
                        err_msg.clone()
                    };
                    self.notice(effects, "error", &notice_text, "antigravity.sessionFailed");
                    self.end_turn(effects, "failed", Some(notice_text));
                }
                RequestKind::Prompt(turn) if self.turn == Some(turn) => {
                    let reason = if self.turn_cancelled {
                        "cancelled"
                    } else {
                        "failed"
                    };
                    self.end_turn(effects, reason, Some(err_msg));
                }
                RequestKind::SetConfig => {
                    self.notice(effects, "warning", &err_msg, "antigravity.settingRefused");
                    self.emit_config_options(effects);
                }
                RequestKind::Prompt(_) => {}
            }
            return;
        }

        let result = &message["result"];
        match kind {
            RequestKind::Initialize => {
                let open_id = self.alloc_id(RequestKind::OpenSession);
                if let Some(resume_id) = &self.resume {
                    effects.write(json!({
                        "jsonrpc": "2.0",
                        "id": open_id,
                        "method": "session/load",
                        "params": {
                            "sessionId": resume_id,
                            "cwd": self.cwd,
                            "mcpServers": [],
                        }
                    }));
                } else {
                    effects.write(json!({
                        "jsonrpc": "2.0",
                        "id": open_id,
                        "method": "session/new",
                        "params": {
                            "cwd": self.cwd,
                            "mcpServers": [],
                        }
                    }));
                }
            }
            RequestKind::OpenSession => {
                let session_id = result["sessionId"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .or_else(|| self.resume.clone());
                if let Some(sid) = session_id {
                    self.session_id = Some(sid.clone());
                    if let Some((announced_session, commands)) = self.opening_commands.take() {
                        if announced_session == sid {
                            self.available_commands(&commands, effects);
                        }
                    }
                    self.report_catalog(effects);
                    self.update_config_options_from_value(result);
                    let mut session_event = json!({
                        "kind": "session",
                        "agentSessionID": sid,
                    });
                    if let Some(model) = &self.current_model {
                        session_event["model"] = json!(model);
                    }
                    if let Some(effort) = &self.current_effort {
                        session_event["effort"] = json!(effort);
                    }
                    effects.event(session_event);
                    self.emit_config_options(effects);

                    if let Some(queued) = self.queued_prompt.take() {
                        self.write_prompt(&sid, queued.turn, &queued.text, &queued.images, effects);
                    }
                }
            }
            RequestKind::Prompt(turn) => {
                if self.turn != Some(turn) {
                    return;
                }
                if let Some(usage) = result.get("usage").filter(|v| v.is_object()) {
                    let counts = Counts::of_acp(usage);
                    if !counts.is_empty() {
                        self.usage.add(&counts);
                    }
                }
                let stop_reason = result["stopReason"].as_str().unwrap_or("end_turn");
                let reason = if self.turn_cancelled {
                    "cancelled"
                } else {
                    map_stop_reason(stop_reason)
                };
                self.end_turn(effects, reason, None);
            }
            RequestKind::SetConfig => {
                if result.get("configOptions").is_some() {
                    self.update_config_options_from_value(result);
                }
                self.emit_config_options(effects);
            }
        }
    }

    fn handle_notification(&mut self, message: &Value, effects: &mut Effects) {
        if message["method"] != "session/update" {
            return;
        }
        let update = &message["params"]["update"];
        let Some(kind) = update["sessionUpdate"].as_str() else {
            return;
        };
        if message["params"]["sessionId"].as_str() != self.session_id.as_deref() {
            if self.session_id.is_none()
                && self.catalog.enabled
                && kind == "available_commands_update"
            {
                if let Some(session) = message["params"]["sessionId"].as_str() {
                    self.opening_commands =
                        Some((session.into(), update["availableCommands"].clone()));
                }
            }
            return;
        }
        match kind {
            "available_commands_update" if self.catalog.enabled => {
                self.available_commands(&update["availableCommands"], effects);
            }
            "agent_message_chunk" => {
                if let Some(text) = extract_content_text(&update["content"]) {
                    self.emit_stream_delta(effects, false, text);
                }
            }
            "agent_thought_chunk" => {
                if let Some(text) = extract_content_text(&update["content"]) {
                    self.emit_stream_delta(effects, true, text);
                }
            }
            "tool_call" => {
                self.handle_tool_call(update, effects);
            }
            "tool_call_update" => {
                self.handle_tool_call_update(update, effects);
            }
            "plan" => {
                self.handle_plan(update, effects);
            }
            "config_option_update" => {
                self.update_config_options_from_value(update);
                self.emit_config_options(effects);
            }
            "current_mode_update" => {
                if let Some(mode_id) = update["currentModeId"].as_str() {
                    // A mode the setting does not list would make Core refuse
                    // the report; the CLI's next option update brings it.
                    for opt in &mut self.config_options {
                        let listed = opt["options"]
                            .as_array()
                            .is_some_and(|values| values.iter().any(|v| v["value"] == mode_id));
                        if (opt["id"] == "mode" || opt["category"] == "mode") && listed {
                            opt["currentValue"] = json!(mode_id);
                        }
                    }
                    self.emit_config_options(effects);
                }
            }
            "usage_update" => {
                let counts = Counts::of_acp(update);
                if !counts.is_empty() {
                    self.usage.add(&counts);
                }
            }
            _ => {}
        }
    }

    /// ACP's command list holds the CLI's built-in commands and, after
    /// them, every skill the CLI found, with nothing telling the two apart.
    /// Each stays a `/` command, as the CLI runs it, and each that is not
    /// built in is also a skill for `$` references.
    fn available_commands(&mut self, commands: &Value, effects: &mut Effects) {
        let Some(commands) = commands.as_array() else {
            return;
        };
        let item = |kind, command: &Value| {
            let name = command["name"].as_str()?;
            composer::item(
                kind,
                name,
                name,
                command["description"].as_str(),
                command["input"]["hint"].as_str(),
                None,
            )
        };
        let items = commands
            .iter()
            .filter_map(|command| item(AgentComposerKind::Command, command))
            .take(512)
            .collect();
        let skills = commands
            .iter()
            .filter(|command| {
                command["name"]
                    .as_str()
                    .is_some_and(|name| !BUILT_IN_COMMANDS.contains(&name))
            })
            .filter_map(|command| item(AgentComposerKind::Skill, command))
            .take(512)
            .collect();
        self.catalog.replace("commands", items);
        self.catalog.replace("skills", skills);
        self.report_catalog(effects);
    }

    fn report_catalog(&mut self, effects: &mut Effects) {
        if let Some(event) = self.catalog.event() {
            effects.event(event);
        }
    }

    fn handle_request(&mut self, message: &Value, effects: &mut Effects) {
        let method = message["method"].as_str().unwrap_or_default();
        let rpc_id = message["id"].clone();
        if method != "session/request_permission" {
            effects.write(json!({
                "jsonrpc": "2.0",
                "id": rpc_id,
                "error": { "code": -32601, "message": "Method not supported by Lithe client." }
            }));
            return;
        }
        let Some(turn) = self.turn else {
            effects.write(cancel_permission(rpc_id));
            return;
        };
        if self.pending_permissions.len() >= MAX_PENDING {
            effects.write(cancel_permission(rpc_id));
            self.once(
                effects,
                "antigravity.tooManyPermissions",
                "Antigravity asked for too many permissions at once; Lithe cancelled one.",
            );
            return;
        }

        let params = &message["params"];
        let tool_call = &params["toolCall"];
        let title = tool_call["title"]
            .as_str()
            .and_then(|t| label(t, MAX_TITLE))
            .unwrap_or_else(|| "Permission requested".to_string());
        let request_key = rpc_id
            .as_str()
            .map(str::to_string)
            .unwrap_or_else(|| rpc_id.to_string());
        let permission_id = format!("perm-{}", head(&request_key, MAX_LABEL - 5));
        if self.pending_permissions.contains_key(&permission_id) {
            effects.write(cancel_permission(rpc_id));
            return;
        }

        // Core takes 1 to 8 options with unique IDs of 1 to 1024 bytes and
        // refuses the whole event otherwise. IDs go back to the CLI as they
        // came, so an ID that does not fit is dropped, never shortened.
        let mut options_json = Vec::new();
        let mut valid_option_ids = HashSet::new();
        if let Some(opts) = params["options"].as_array() {
            for opt in opts {
                if options_json.len() == MAX_PERMISSION_OPTIONS {
                    break;
                }
                let Some(option_id) = opt["optionId"]
                    .as_str()
                    .filter(|s| !s.is_empty() && s.len() <= MAX_LABEL)
                else {
                    continue;
                };
                if valid_option_ids.contains(option_id) {
                    continue;
                }
                let Some(name) = opt["name"]
                    .as_str()
                    .and_then(|n| label(n, MAX_LABEL))
                    .or_else(|| label(option_id, MAX_LABEL))
                else {
                    continue;
                };
                let kind = map_permission_option_kind(opt["kind"].as_str().unwrap_or_default());
                valid_option_ids.insert(option_id.to_string());
                options_json.push(json!({
                    "id": option_id,
                    "label": name,
                    "optionKind": kind,
                }));
            }
        }
        if options_json.is_empty() {
            effects.write(cancel_permission(rpc_id));
            return;
        }

        self.pending_permissions.insert(
            permission_id.clone(),
            PendingPermission {
                rpc_id,
                options: valid_option_ids,
            },
        );
        let mut event = json!({
            "kind": "permissionRequested",
            "turn": turn,
            "permission": permission_id,
            "title": title,
            "options": options_json,
        });
        if let Some(tc_id) = tool_call["toolCallId"].as_str().filter(|s| !s.is_empty()) {
            event["toolCallID"] = json!(head(tc_id, MAX_LABEL));
        }
        effects.event(event);
    }

    fn emit_stream_delta(&mut self, effects: &mut Effects, thinking: bool, text: &str) {
        let Some(turn) = self.turn else {
            return;
        };
        if text.is_empty() {
            return;
        }
        let (role, id) = if thinking {
            self.active_text_id = None;
            let id = self.active_thought_id.get_or_insert_with(|| {
                self.message_seq = self.message_seq.saturating_add(1);
                format!("agy-{}-thought-{}", turn, self.message_seq)
            });
            ("thought", id.clone())
        } else {
            self.active_thought_id = None;
            let id = self.active_text_id.get_or_insert_with(|| {
                self.message_seq = self.message_seq.saturating_add(1);
                format!("agy-{}-text-{}", turn, self.message_seq)
            });
            ("assistant", id.clone())
        };
        effects.event(json!({
            "kind": "message",
            "turn": turn,
            "role": role,
            "messageID": id,
            "text": head(text, MAX_TEXT),
            "delta": true,
        }));
    }

    fn handle_tool_call(&mut self, update: &Value, effects: &mut Effects) {
        let Some(turn) = self.turn else {
            return;
        };
        let Some(id) = update["toolCallId"].as_str().filter(|s| !s.is_empty()) else {
            return;
        };
        // A tool call breaks the current assistant text/thought message block.
        self.active_text_id = None;
        self.active_thought_id = None;

        let mut call = ToolCall {
            title: update["title"]
                .as_str()
                .and_then(|t| label(t, MAX_TITLE))
                .unwrap_or_else(|| head(id, MAX_TITLE).to_string()),
            kind: map_tool_kind(update["kind"].as_str()),
            command: self.extract_command(update),
            locations: extract_locations(&update["locations"]),
            diff: extract_diff(&update["content"]),
            output: extract_tool_output(&update["content"], &update["rawOutput"]),
        };
        if call.output.len() > MAX_OUTPUT {
            call.output = tail(&call.output, MAX_OUTPUT).to_string();
        }
        let status = map_tool_status(update["status"].as_str().unwrap_or("pending"));
        effects.event(tool_event(turn, id, status, &call));
        self.tools.insert(id.to_string(), call);
    }

    fn handle_tool_call_update(&mut self, update: &Value, effects: &mut Effects) {
        let Some(turn) = self.turn else {
            return;
        };
        let Some(id) = update["toolCallId"].as_str().filter(|s| !s.is_empty()) else {
            return;
        };
        let new_command = self.extract_command(update);
        let call = self
            .tools
            .entry(id.to_string())
            .or_insert_with(|| ToolCall {
                title: head(id, MAX_TITLE).to_string(),
                ..ToolCall::default()
            });
        if let Some(title) = update["title"].as_str().and_then(|t| label(t, MAX_TITLE)) {
            call.title = title;
        }
        if let Some(kind) = map_tool_kind(update["kind"].as_str()) {
            call.kind = Some(kind);
        }
        if let Some(cmd) = new_command {
            call.command = Some(cmd);
        }
        let locs = extract_locations(&update["locations"]);
        if !locs.is_empty() {
            call.locations = locs;
        }
        if let Some(diff) = extract_diff(&update["content"]) {
            call.diff = Some(diff);
        }
        let out = extract_tool_output(&update["content"], &update["rawOutput"]);
        if !out.is_empty() {
            call.output = tail(&out, MAX_OUTPUT).to_string();
        }
        let status = map_tool_status(update["status"].as_str().unwrap_or("in_progress"));
        effects.event(tool_event(turn, id, status, call));
    }

    fn handle_plan(&mut self, update: &Value, effects: &mut Effects) {
        let Some(turn) = self.turn else {
            return;
        };
        let Some(raw_entries) = update["entries"].as_array() else {
            return;
        };
        let mut entries = Vec::new();
        for entry in raw_entries.iter().take(MAX_PLAN_ENTRIES) {
            let Some(content) = entry["content"].as_str().and_then(|c| label(c, MAX_TITLE)) else {
                continue;
            };
            let status = match entry["status"].as_str().unwrap_or("pending") {
                "completed" => "completed",
                "in_progress" | "inProgress" => "inProgress",
                _ => "pending",
            };
            entries.push(json!({
                "content": content,
                "status": status,
            }));
        }
        effects.event(json!({
            "kind": "plan",
            "turn": turn,
            "entries": entries,
        }));
    }

    fn extract_command(&self, update: &Value) -> Option<String> {
        if !self.tool_commands {
            return None;
        }
        let raw = &update["rawInput"];
        raw["command"]
            .as_str()
            .or_else(|| raw["CommandLine"].as_str())
            .or_else(|| raw["cmd"].as_str())
            .filter(|s| !s.trim().is_empty())
            .map(|s| head(s, MAX_COMMAND).to_string())
    }

    /// Takes ACP's `configOptions` as Core's settings report checks them: at
    /// most 16 distinct settings, each with 1 to 128 distinct values that
    /// hold its current one. A setting Core would refuse is left out, so the
    /// others are still shown. IDs and values go back to the CLI unchanged,
    /// so one too long is left out, not cut.
    fn update_config_options_from_value(&mut self, value: &Value) {
        let Some(raw) = value["configOptions"].as_array() else {
            return;
        };
        let fits = |text: &str| !text.is_empty() && text.len() <= MAX_LABEL;
        let mut mapped: Vec<Value> = Vec::new();
        for opt in raw {
            if mapped.len() == MAX_CONFIG_OPTIONS {
                break;
            }
            let Some(id) = opt["id"].as_str().filter(|id| fits(id)) else {
                continue;
            };
            let Some(current) = opt["currentValue"].as_str().filter(|value| fits(value)) else {
                continue;
            };
            if mapped.iter().any(|known| known["id"] == id) {
                continue;
            }
            let category = match opt["category"].as_str().unwrap_or(id) {
                "model" => "model",
                "thought_level" | "thoughtLevel" => "thoughtLevel",
                "mode" => "mode",
                _ => continue,
            };
            let name = opt["name"]
                .as_str()
                .and_then(|n| label(n, MAX_LABEL))
                .unwrap_or_else(|| id.to_string());
            let mut choices: Vec<Value> = Vec::new();
            for choice in opt["options"].as_array().into_iter().flatten() {
                let Some(val) = choice["value"].as_str().filter(|value| fits(value)) else {
                    continue;
                };
                if choices.iter().any(|known| known["value"] == val) {
                    continue;
                }
                if choices.len() == MAX_CONFIG_VALUES {
                    break;
                }
                let cname = choice["name"]
                    .as_str()
                    .and_then(|n| label(n, MAX_LABEL))
                    .unwrap_or_else(|| val.to_string());
                let mut obj = json!({ "value": val, "name": cname });
                if let Some(desc) = choice["description"]
                    .as_str()
                    .and_then(|d| label(d, MAX_LABEL))
                {
                    obj["description"] = json!(desc);
                }
                choices.push(obj);
            }
            if !choices.iter().any(|choice| choice["value"] == current) {
                continue;
            }
            if category == "model" {
                self.current_model = Some(current.to_string());
            } else if category == "thoughtLevel" {
                self.current_effort = Some(current.to_string());
            }
            mapped.push(json!({
                "id": id,
                "name": name,
                "category": category,
                "currentValue": current,
                "options": choices,
            }));
        }
        if !mapped.is_empty() {
            self.config_options = mapped;
        }
    }

    fn is_valid_option(&self, id: &str, value: &str) -> bool {
        self.config_options.iter().any(|opt| {
            opt["id"] == id
                && opt["options"]
                    .as_array()
                    .is_some_and(|list| list.iter().any(|item| item["value"] == value))
        })
    }

    fn emit_config_options(&self, effects: &mut Effects) {
        if !self.config_options.is_empty() {
            effects.event(json!({
                "kind": "configOptions",
                "configOptions": self.config_options,
            }));
        }
    }

    fn end_turn(&mut self, effects: &mut Effects, reason: &str, message: Option<String>) {
        let Some(turn) = self.turn.take() else {
            return;
        };
        for (_, pending) in self.pending_permissions.drain() {
            effects.write(cancel_permission(pending.rpc_id));
        }
        if !self.usage.is_empty() {
            let mut usage = json!({
                "kind": "usage",
                "turn": turn,
                "tokens": Value::Object(self.usage.tokens()),
            });
            if let Some(model) = &self.current_model {
                usage["model"] = json!(model);
            }
            effects.event(usage);
        }
        let mut ended = json!({
            "kind": "turnEnded",
            "turn": turn,
            "reason": reason,
        });
        if let Some(msg) = message.filter(|m| !m.trim().is_empty()) {
            ended["message"] = json!(head(&msg, MAX_TEXT));
        }
        effects.event(ended);
        self.active_text_id = None;
        self.active_thought_id = None;
        self.tools.clear();
        self.turn_cancelled = false;
    }

    fn notice(&mut self, effects: &mut Effects, level: &str, text: &str, code: &str) {
        effects.event(json!({
            "kind": "notice",
            "level": level,
            "text": head(&one_line(text), MAX_TEXT),
            "code": code,
        }));
    }

    fn once(&mut self, effects: &mut Effects, code: &'static str, text: &str) {
        if self.noted.insert(code) {
            effects.event(json!({
                "kind": "notice",
                "level": "warning",
                "text": head(text, MAX_TEXT),
                "code": code,
            }));
        }
    }
}

fn cancel_permission(rpc_id: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": rpc_id,
        "result": { "outcome": { "outcome": "cancelled" } }
    })
}

fn extract_content_text(content: &Value) -> Option<&str> {
    if content["type"] == "text" {
        return content["text"].as_str();
    }
    content.as_str()
}

fn map_tool_kind(kind: Option<&str>) -> Option<&'static str> {
    match kind? {
        "read" => Some("read"),
        "edit" => Some("edit"),
        "delete" => Some("delete"),
        "move" => Some("move"),
        "search" => Some("search"),
        "execute" => Some("execute"),
        "think" => Some("think"),
        "fetch" => Some("fetch"),
        _ => Some("other"),
    }
}

fn map_tool_status(status: &str) -> &'static str {
    match status {
        "pending" => "pending",
        "in_progress" | "inProgress" => "inProgress",
        "completed" => "completed",
        "failed" => "failed",
        _ => "inProgress",
    }
}

/// An ACP v1 `stopReason` as a Lithe `turnEnded` reason.
fn map_stop_reason(reason: &str) -> &'static str {
    match reason {
        "cancelled" => "cancelled",
        "max_tokens" => "maxTokens",
        "max_turn_requests" => "maxTurns",
        "refusal" => "refused",
        _ => "completed",
    }
}

fn map_permission_option_kind(kind: &str) -> &'static str {
    match kind {
        "allow_once" | "allowOnce" => "allowOnce",
        "allow_always" | "allowAlways" => "allowAlways",
        "reject_always" | "rejectAlways" => "rejectAlways",
        _ => "rejectOnce",
    }
}

fn extract_locations(value: &Value) -> Vec<Value> {
    let Some(items) = value.as_array() else {
        return Vec::new();
    };
    let mut locations = Vec::new();
    for item in items.iter().take(MAX_LOCATIONS) {
        let Some(path) = item["path"].as_str().filter(|p| !p.is_empty()) else {
            continue;
        };
        let mut loc = json!({ "path": head(path, MAX_LABEL) });
        if let Some(line) = item["line"].as_u64().filter(|l| *l > 0) {
            loc["line"] = json!(line);
        }
        locations.push(loc);
    }
    locations
}

fn extract_diff(content: &Value) -> Option<Value> {
    let items = content.as_array()?;
    for item in items {
        if item["type"] == "diff" {
            let path = item["path"].as_str()?;
            let new_text = item["newText"].as_str()?;
            let mut diff = json!({
                "path": head(path, MAX_LABEL),
                "newText": head(new_text, MAX_TEXT),
            });
            if let Some(old_text) = item["oldText"].as_str() {
                diff["oldText"] = json!(head(old_text, MAX_TEXT));
            }
            return Some(diff);
        }
    }
    None
}

fn extract_tool_output(content: &Value, raw_output: &Value) -> String {
    if let Some(items) = content.as_array() {
        let mut parts = Vec::new();
        for item in items {
            if item["type"] == "content" {
                if let Some(text) = extract_content_text(&item["content"]) {
                    parts.push(text.to_string());
                }
            } else if item["type"] == "text" {
                if let Some(text) = item["text"].as_str() {
                    parts.push(text.to_string());
                }
            }
        }
        if !parts.is_empty() {
            return parts.join("\n");
        }
    }
    if let Some(text) = raw_output.as_str() {
        return text.to_string();
    }
    if let Some(text) = raw_output["output"].as_str() {
        return text.to_string();
    }
    String::new()
}

fn tool_event(turn: u64, id: &str, status: &str, call: &ToolCall) -> Value {
    let mut event = json!({
        "kind": "toolCall",
        "turn": turn,
        "toolCallID": head(id, MAX_LABEL),
        "status": status,
        "title": head(&call.title, MAX_TITLE),
    });
    if let Some(kind) = call.kind {
        event["toolKind"] = json!(kind);
    }
    if let Some(command) = &call.command {
        event["command"] = json!(command);
    }
    if !call.locations.is_empty() {
        event["locations"] = Value::Array(call.locations.clone());
    }
    if let Some(diff) = &call.diff {
        event["diff"] = diff.clone();
    }
    if !call.output.is_empty() {
        event["output"] = json!(call.output);
    }
    event
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn composer_available_commands_handles_opening_updates_and_replacement() {
        let mut translator = Translator::new("/w", None).with_composer_items(true);
        translator.initialize();
        translator.output(&[line(json!({ "id": 1, "result": { "protocolVersion": 1 } }))]);
        let update = json!({ "method": "session/update", "params": { "sessionId": "s1", "update": {
            "sessionUpdate": "available_commands_update", "availableCommands": [
                { "name": "plan", "description": "Plan carefully" },
                { "name": "review", "description": "Review code", "input": { "hint": "<files>" } },
                { "name": "bad name", "description": "Invalid" }
            ]
        } } });
        assert!(translator.output(&[line(update.clone())]).events.is_empty());
        let opened =
            translator.output(&[line(json!({ "id": 2, "result": { "sessionId": "s1" } }))]);
        let catalogs: Vec<_> = opened
            .events
            .iter()
            .filter(|event| event["kind"] == "composerItems")
            .collect();
        assert_eq!(catalogs.len(), 1, "one report per change");
        assert_eq!(
            catalogs[0]["items"],
            json!([
                { "kind": "command", "id": "plan", "name": "plan", "description": "Plan carefully" },
                { "kind": "command", "id": "review", "name": "review",
                  "description": "Review code", "argumentHint": "<files>" },
                // Only what is not built into the CLI is a skill.
                { "kind": "skill", "id": "review", "name": "review",
                  "description": "Review code", "argumentHint": "<files>" }
            ])
        );
        assert!(translator.output(&[line(update)]).events.is_empty());
        let foreign = translator.output(&[line(json!({ "method": "session/update", "params": {
            "sessionId": "other", "update": { "sessionUpdate": "available_commands_update", "availableCommands": [] }
        } }))]);
        assert!(foreign.events.is_empty());
        let cleared = translator.output(&[line(json!({ "method": "session/update", "params": {
            "sessionId": "s1", "update": { "sessionUpdate": "available_commands_update", "availableCommands": [] }
        } }))]);
        assert_eq!(
            cleared.events,
            vec![json!({ "kind": "composerItems", "items": [] })]
        );
    }

    #[test]
    fn composer_offers_the_cli_mcp_servers_from_the_session_start() {
        let open = |translator: &mut Translator| {
            translator.initialize();
            translator.output(&[line(json!({ "id": 1, "result": { "protocolVersion": 1 } }))]);
            translator.output(&[line(json!({ "id": 2, "result": { "sessionId": "s1" } }))])
        };
        let mut translator = Translator::new("/w", None)
            .with_composer_items(true)
            .with_mcp_servers(&["notion".into(), "bad name".into()]);
        let opened = open(&mut translator);
        assert_eq!(
            opened
                .events
                .iter()
                .filter(|event| event["kind"] == "composerItems")
                .collect::<Vec<_>>(),
            vec![&json!({ "kind": "composerItems", "items": [
                { "kind": "mcp", "id": "notion", "name": "notion" }
            ] })],
            "reported when the session opens, before any command list"
        );
        let commands = translator.output(&[line(json!({ "method": "session/update", "params": {
            "sessionId": "s1", "update": { "sessionUpdate": "available_commands_update",
            "availableCommands": [{ "name": "goal", "description": "Run until done" }] }
        } }))]);
        assert_eq!(
            commands.events[0]["items"],
            json!([
                { "kind": "command", "id": "goal", "name": "goal", "description": "Run until done" },
                { "kind": "mcp", "id": "notion", "name": "notion" }
            ]),
            "a command list keeps the servers"
        );

        // Without servers nothing is reported, so Core keeps the library's list.
        let mut translator = Translator::new("/w", None)
            .with_composer_items(true)
            .with_mcp_servers(&[]);
        assert!(open(&mut translator)
            .events
            .iter()
            .all(|event| event["kind"] != "composerItems"));
    }

    #[test]
    fn composer_false_or_omitted_never_reports_to_older_hosts() {
        for mut translator in [
            Translator::new("/w", None),
            Translator::new("/w", None).with_composer_items(false),
        ] {
            translator.session_id = Some("s1".into());
            let effects =
                translator.output(&[line(json!({ "method": "session/update", "params": {
                "sessionId": "s1", "update": { "sessionUpdate": "available_commands_update",
                "availableCommands": [{ "name": "review", "description": "Review" }] }
            } }))]);
            assert!(effects.events.is_empty());
        }
    }

    fn line(v: Value) -> String {
        v.to_string()
    }

    #[test]
    fn handshake_streams_text_thought_tools_permissions_and_ends_turn() {
        let mut t = Translator::new("/work", None).with_tool_commands(true);
        let init: Value = serde_json::from_str(&t.initialize()).expect("init json");
        assert_eq!(init["method"], "initialize");
        assert_eq!(init["id"], 1);

        // Initialize response -> session/new
        let eff = t.output(&[line(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": { "protocolVersion": 1 }
        }))]);
        assert_eq!(eff.writes.len(), 1);
        let new_req: Value = serde_json::from_str(&eff.writes[0]).expect("new req");
        assert_eq!(new_req["method"], "session/new");
        assert_eq!(new_req["params"]["cwd"], "/work");

        // session/new response -> session + configOptions (thought_level -> thoughtLevel)
        let eff = t.output(&[line(json!({
            "jsonrpc": "2.0",
            "id": 2,
            "result": {
                "sessionId": "sess-1",
                "configOptions": [
                    {
                        "id": "model",
                        "name": "Model",
                        "category": "model",
                        "currentValue": "gemini-4-neon",
                        "options": [{ "value": "gemini-4-neon", "name": "Gemini 4 Neon" }]
                    },
                    {
                        "id": "thought_level",
                        "name": "Thinking Level",
                        "category": "thought_level",
                        "currentValue": "high",
                        "options": [{ "value": "high", "name": "High" }]
                    }
                ]
            }
        }))]);
        assert_eq!(eff.events[0]["kind"], "session");
        assert_eq!(eff.events[0]["agentSessionID"], "sess-1");
        assert_eq!(eff.events[1]["kind"], "configOptions");
        assert_eq!(
            eff.events[1]["configOptions"][1]["category"],
            "thoughtLevel"
        );

        // Send prompt
        let eff = t.prompt(1, "hello", Vec::new());
        let prompt_req: Value = serde_json::from_str(&eff.writes[0]).expect("prompt req");
        assert_eq!(prompt_req["method"], "session/prompt");
        assert_eq!(prompt_req["params"]["sessionId"], "sess-1");

        // Stream thought + assistant chunks + tool call + permission
        let eff = t.output(&[
            line(json!({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": "sess-1",
                    "update": {
                        "sessionUpdate": "agent_thought_chunk",
                        "content": { "type": "text", "text": "thinking..." }
                    }
                }
            })),
            line(json!({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": "sess-1",
                    "update": {
                        "sessionUpdate": "agent_message_chunk",
                        "content": { "type": "text", "text": "Hi " }
                    }
                }
            })),
            line(json!({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": "sess-1",
                    "update": {
                        "sessionUpdate": "agent_message_chunk",
                        "content": { "type": "text", "text": "there!" }
                    }
                }
            })),
            line(json!({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": "sess-1",
                    "update": {
                        "sessionUpdate": "tool_call",
                        "toolCallId": "tc-1",
                        "title": "Run tests",
                        "kind": "execute",
                        "status": "in_progress",
                        "rawInput": { "command": "cargo test" }
                    }
                }
            })),
            line(json!({
                "jsonrpc": "2.0",
                "id": 99,
                "method": "session/request_permission",
                "params": {
                    "sessionId": "sess-1",
                    "toolCall": { "toolCallId": "tc-1", "title": "Run cargo test" },
                    "options": [
                        { "optionId": "allow", "name": "Allow", "kind": "allow_once" },
                        { "optionId": "deny", "name": "Deny", "kind": "reject_once" }
                    ]
                }
            })),
        ]);
        assert_eq!(eff.events[0]["role"], "thought");
        assert_eq!(eff.events[0]["delta"], true);
        assert_eq!(eff.events[1]["role"], "assistant");
        assert_eq!(eff.events[2]["role"], "assistant");
        assert_eq!(eff.events[1]["messageID"], eff.events[2]["messageID"]);
        assert_eq!(eff.events[3]["kind"], "toolCall");
        assert_eq!(eff.events[3]["command"], "cargo test");
        assert_eq!(eff.events[4]["kind"], "permissionRequested");
        assert_eq!(eff.events[4]["permission"], "perm-99");

        // Decide permission
        let eff = t.decide("perm-99", "allow");
        let resp: Value = serde_json::from_str(&eff.writes[0]).expect("perm resp");
        assert_eq!(resp["id"], 99);
        assert_eq!(resp["result"]["outcome"]["optionId"], "allow");

        // End prompt
        let eff = t.output(&[line(json!({
            "jsonrpc": "2.0",
            "id": 3,
            "result": {
                "stopReason": "end_turn",
                "usage": { "inputTokens": 100, "outputTokens": 25 }
            }
        }))]);
        assert_eq!(eff.events[0]["kind"], "usage");
        assert_eq!(eff.events[1]["kind"], "turnEnded");
        assert_eq!(eff.events[1]["reason"], "completed");
    }

    #[test]
    fn resume_uses_session_load() {
        let mut t = Translator::new("/work", Some("prev-id"));
        let _ = t.initialize();
        let eff = t.output(&[line(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": { "protocolVersion": 1 }
        }))]);
        let req: Value = serde_json::from_str(&eff.writes[0]).expect("load req");
        assert_eq!(req["method"], "session/load");
        assert_eq!(req["params"]["sessionId"], "prev-id");
    }

    /// A translator with session `s1` open and `turn` running; the prompt is RPC 3.
    fn running(turn: u64) -> Translator {
        let mut t = Translator::new("/w", None);
        t.initialize();
        t.output(&[line(json!({ "id": 1, "result": { "protocolVersion": 1 } }))]);
        t.output(&[line(json!({ "id": 2, "result": { "sessionId": "s1" } }))]);
        t.prompt(turn, "hi", Vec::new());
        t
    }

    fn permission_request(id: Value, options: Value) -> String {
        line(json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "session/request_permission",
            "params": {
                "sessionId": "s1",
                "toolCall": { "toolCallId": "tc-1", "title": "git status" },
                "options": options,
            }
        }))
    }

    fn ended(effects: &Effects) -> &Value {
        effects
            .events
            .iter()
            .find(|event| event["kind"] == "turnEnded")
            .expect("turnEnded")
    }

    fn written(effects: &Effects) -> Vec<Value> {
        effects
            .writes
            .iter()
            .map(|w| serde_json::from_str(w).expect("json line"))
            .collect()
    }

    #[test]
    fn permission_request_reports_contract_options_and_waits_for_the_user() {
        let mut t = running(1);
        let eff = t.output(&[permission_request(
            json!(7),
            json!([
                { "optionId": "allow_once", "name": "Allow once", "kind": "allow_once" },
                { "optionId": "allow_always", "name": "Always allow", "kind": "allow_always" },
                { "optionId": "reject_once", "name": "Reject", "kind": "reject_once" }
            ]),
        )]);
        assert!(eff.writes.is_empty(), "the CLI waits for the user's answer");
        assert_eq!(
            eff.events,
            vec![json!({
                "kind": "permissionRequested",
                "turn": 1,
                "permission": "perm-7",
                "title": "git status",
                "toolCallID": "tc-1",
                "options": [
                    { "id": "allow_once", "label": "Allow once", "optionKind": "allowOnce" },
                    { "id": "allow_always", "label": "Always allow", "optionKind": "allowAlways" },
                    { "id": "reject_once", "label": "Reject", "optionKind": "rejectOnce" }
                ]
            })]
        );
        assert_eq!(
            written(&t.decide("perm-7", "allow_always")),
            vec![json!({
                "jsonrpc": "2.0",
                "id": 7,
                "result": { "outcome": { "outcome": "selected", "optionId": "allow_always" } }
            })]
        );
    }

    /// The request `agy` 1.5.29 sent before running a shell command, as
    /// captured from `agy acp`: a string RPC ID and the CLI's own option IDs.
    #[test]
    fn captured_agy_permission_request_round_trips() {
        let mut t = running(1);
        let captured = r#"{"jsonrpc":"2.0","method":"session/request_permission","params":{"sessionId":"s1","toolCall":{"sessionUpdate":"tool_call","toolCallId":"call_2840721634119117717","name":"run_command","args":{"CommandLine":"echo lithe-probe","WaitMsBeforeAsync":5000,"toolSummary":"Run echo probe command"},"status":"pending","kind":"execute","title":"echo lithe-probe","rawInput":{"CommandLine":"echo lithe-probe","WaitMsBeforeAsync":5000,"toolSummary":"Run echo probe command"}},"options":[{"optionId":"allow","name":"Allow","kind":"allow_once"},{"optionId":"deny","name":"Deny","kind":"reject_once"}]},"id":"1"}"#;
        let eff = t.output(&[captured.to_string()]);
        assert!(eff.writes.is_empty());
        assert_eq!(
            eff.events,
            vec![json!({
                "kind": "permissionRequested",
                "turn": 1,
                "permission": "perm-1",
                "title": "echo lithe-probe",
                "toolCallID": "call_2840721634119117717",
                "options": [
                    { "id": "allow", "label": "Allow", "optionKind": "allowOnce" },
                    { "id": "deny", "label": "Deny", "optionKind": "rejectOnce" }
                ]
            })]
        );
        assert_eq!(
            written(&t.decide("perm-1", "allow")),
            vec![json!({
                "jsonrpc": "2.0",
                "id": "1",
                "result": { "outcome": { "outcome": "selected", "optionId": "allow" } }
            })]
        );
    }

    #[test]
    fn permission_options_stay_within_core_bounds() {
        let mut t = running(1);
        let mut options = vec![
            json!({ "optionId": "", "name": "No ID", "kind": "allow_once" }),
            json!({ "optionId": "x".repeat(MAX_LABEL + 1), "name": "Long ID" }),
            json!({ "optionId": "a0", "name": "\n", "kind": "allow_once" }),
            json!({ "optionId": "a0", "name": "Repeated", "kind": "reject_once" }),
        ];
        options
            .extend((1..12).map(|i| json!({ "optionId": format!("a{i}"), "kind": "allow_once" })));
        let eff = t.output(&[permission_request(json!("req-1"), json!(options))]);
        let event = &eff.events[0];
        assert_eq!(event["permission"], "perm-req-1");
        let ids: Vec<&str> = event["options"]
            .as_array()
            .unwrap()
            .iter()
            .map(|option| {
                assert!(!option["label"].as_str().unwrap().trim().is_empty());
                option["id"].as_str().unwrap()
            })
            .collect();
        assert_eq!(ids, ["a0", "a1", "a2", "a3", "a4", "a5", "a6", "a7"]);
        assert_eq!(event["options"][0]["label"], "a0");

        // An option Lithe did not show cancels rather than picks.
        assert_eq!(
            written(&t.decide("perm-req-1", "a9")),
            vec![json!({
                "jsonrpc": "2.0",
                "id": "req-1",
                "result": { "outcome": { "outcome": "cancelled" } }
            })]
        );
    }

    #[test]
    fn refused_permission_is_cancelled_and_explained() {
        let mut t = running(1);
        let eff = t.output(&[permission_request(
            json!(7),
            json!([{ "optionId": "allow", "name": "Allow", "kind": "allow_once" }]),
        )]);
        let refused = t.refused(&eff.events[0]);
        assert_eq!(
            written(&refused),
            vec![json!({
                "jsonrpc": "2.0",
                "id": 7,
                "result": { "outcome": { "outcome": "cancelled" } }
            })]
        );
        assert_eq!(refused.events.len(), 1);
        assert_eq!(refused.events[0]["kind"], "notice");
        assert_eq!(refused.events[0]["code"], "antigravity.permissionRefused");
        assert!(t.refused(&eff.events[0]).writes.is_empty());
    }

    #[test]
    fn settings_reports_keep_to_cores_rules() {
        let mut translator = Translator::new("/w", None);
        translator.initialize();
        translator.output(&[line(json!({ "id": 1, "result": { "protocolVersion": 1 } }))]);
        let long = "x".repeat(MAX_LABEL + 1);
        let mut options = vec![
            json!({ "id": "model", "category": "model", "name": "Model", "currentValue": "b",
                    "options": [{ "value": "a", "name": "A" }, { "value": "a", "name": "A again" },
                                { "value": long, "name": "Too long" }, { "value": "b" }] }),
            // Its current value is not one of its values.
            json!({ "id": "thought_level", "category": "thought_level", "currentValue": "max",
                    "options": [{ "value": "low", "name": "Low" }] }),
            json!({ "id": "mode", "category": "mode", "name": "Mode", "currentValue": "default",
                    "options": [{ "value": "default", "name": "Default" }, { "value": "plan", "name": "Plan" }] }),
            json!({ "id": "mode", "category": "mode", "currentValue": "plan",
                    "options": [{ "value": "plan", "name": "Plan" }] }),
        ];
        options.extend((0..20).map(|n| {
            json!({ "id": format!("model-{n}"), "category": "model", "currentValue": "a",
                    "options": [{ "value": "a", "name": "A" }] })
        }));
        let opened = translator.output(&[line(json!({ "id": 2, "result": {
            "sessionId": "s1", "configOptions": options } }))]);
        let report = opened
            .events
            .iter()
            .find(|event| event["kind"] == "configOptions")
            .expect("settings");
        let settings = report["configOptions"].as_array().unwrap();
        assert_eq!(settings.len(), MAX_CONFIG_OPTIONS);
        assert_eq!(
            settings[0],
            json!({ "id": "model", "name": "Model", "category": "model", "currentValue": "b",
                    "options": [{ "value": "a", "name": "A" }, { "value": "b", "name": "b" }] })
        );
        assert_eq!(
            settings[1]["id"], "mode",
            "the unlisted current value and the repeated ID go"
        );
        assert_eq!(settings[1]["currentValue"], "default");

        let unknown = translator.output(&[line(json!({ "method": "session/update", "params": {
            "sessionId": "s1", "update": { "sessionUpdate": "current_mode_update", "currentModeId": "yolo" } } }))]);
        assert_eq!(
            unknown.events[0]["configOptions"][1]["currentValue"],
            "default"
        );
        let known = translator.output(&[line(json!({ "method": "session/update", "params": {
            "sessionId": "s1", "update": { "sessionUpdate": "current_mode_update", "currentModeId": "plan" } } }))]);
        assert_eq!(known.events[0]["configOptions"][1]["currentValue"], "plan");
    }

    #[test]
    fn turns_end_with_core_stop_reasons() {
        for (stop, reason) in [
            ("end_turn", "completed"),
            ("max_tokens", "maxTokens"),
            ("max_turn_requests", "maxTurns"),
            ("refusal", "refused"),
            ("cancelled", "cancelled"),
        ] {
            let mut t = running(1);
            let eff = t.output(&[line(json!({ "id": 3, "result": { "stopReason": stop } }))]);
            assert_eq!(
                ended(&eff),
                &json!({ "kind": "turnEnded", "turn": 1, "reason": reason }),
                "{stop}"
            );
        }

        let mut t = running(1);
        let eff = t.output(&[line(json!({
            "id": 3, "error": { "code": -32603, "message": "model overloaded" }
        }))]);
        assert_eq!(
            ended(&eff),
            &json!({ "kind": "turnEnded", "turn": 1, "reason": "failed", "message": "model overloaded" })
        );

        let mut t = running(1);
        assert_eq!(ended(&t.exited())["reason"], "failed");

        let mut t = running(1);
        t.cancel(1);
        assert_eq!(ended(&t.exited())["reason"], "cancelled");

        let mut t = Translator::new("/w", None);
        t.initialize();
        t.prompt(1, "hi", Vec::new());
        let eff = t.output(&[line(json!({
            "id": 1, "error": { "code": -32000, "message": "Authentication required" }
        }))]);
        assert_eq!(ended(&eff)["reason"], "failed");
    }
}
