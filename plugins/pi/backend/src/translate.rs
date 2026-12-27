//! Pi's RPC protocol as Lithe session events.
//!
//! The translator holds no handle: every method takes the CLI's output lines
//! or a user action and answers [`Effects`], the lines to write to the CLI's
//! standard input and the session events to report. `session.rs` sends them.
//!
//! Pi's RPC mode is one JSON record per line in both directions. It has no
//! handshake: a session opens by asking `get_state`, `get_available_models`
//! and `get_available_thinking_levels`. A prompt is `prompt`; its response
//! says the prompt was accepted, and the answer arrives as events until
//! `agent_settled`. Tool calls arrive as `tool_execution_start` and
//! `tool_execution_end`. Extension dialogs arrive as `extension_ui_request`;
//! the confirm and select dialogs become Lithe permission requests, and the
//! input and editor dialogs become one text question each. A steer is a
//! `steer` command whose response confirms it.
//!
//! Oh My Pi speaks the same protocol with four differences, as its 19.8.14
//! writes it: it sends the commands it has (`available_commands_update`)
//! instead of answering `get_commands`; a prompt ends with `prompt_result`,
//! whose `sessionSettled` is false while background work of the turn still
//! runs, until `session_settled`; the response to a `steer` has no
//! disposition; and a tool that needs approval asks with a `select` marked
//! `approval`, whose last option denies it.

use std::collections::{HashMap, HashSet};

use lithe_plugin_sdk::AgentComposerKind;
use serde_json::{json, Value};

use crate::composer::{self, Catalog};
use crate::launch::Cli;
use crate::outbox::Effects;
use crate::settings::{self, Choice};
use crate::text::{head, label, one_line, tail};
use crate::usage::Counts;

/// Longest text of a message, plan entry or tool diff (contract limit).
const MAX_TEXT: usize = 1024 * 1024;
/// Longest ID or label in an event (contract limit).
const MAX_LABEL: usize = 1024;
/// Longest tool call title the translator builds.
const MAX_TITLE: usize = 1000;
/// The tail of a tool's output that is shown.
const MAX_OUTPUT: usize = 64 * 1024;
/// Locations of one tool call (contract limit).
const MAX_LOCATIONS: usize = 64;
/// Permission requests Core keeps open at once.
const MAX_PENDING: usize = 16;
/// Questions Core keeps open at once.
const MAX_QUESTIONS: usize = 8;
/// Longest command line an execute call carries (contract limit).
const MAX_COMMAND: usize = 1024 * 1024;

/// A tool call between its start and its end.
#[derive(Debug, Default)]
struct ToolCall {
    title: String,
    kind: Option<&'static str>,
    command: Option<String>,
    locations: Vec<Value>,
    diff: Option<Value>,
    output: String,
}

/// A dialog waiting for the user's answer.
#[derive(Debug)]
struct Pending {
    method: String,
    answers: Vec<(String, Answer)>,
}

/// What an option of a dialog answers.
#[derive(Debug)]
enum Answer {
    Confirm(bool),
    Select(String),
    Cancel,
}

pub struct Translator {
    cli: Cli,
    cwd: String,
    state: Option<Value>,
    models: Value,
    levels: Value,
    choices: Vec<Choice>,
    session_reported: bool,
    turn: Option<u64>,
    aborted: bool,
    /// The prompt was answered, but background work of its turn still runs.
    unsettled: bool,
    pending_thinking: Option<String>,
    error: Option<String>,
    last_stop: Option<String>,
    last_model: Option<String>,
    message_seq: u64,
    streamed: HashSet<String>,
    tools: HashMap<String, ToolCall>,
    usage: Counts,
    pending: HashMap<String, Pending>,
    noted: HashSet<&'static str>,
    tool_commands: bool,
    catalog: Catalog,
    /// Steers sent to Pi and not yet answered, by the request ID they carry.
    steers: HashMap<String, (u64, String)>,
    steer_seq: u64,
    /// Questions Pi asked and the user has not answered yet.
    questions: HashSet<String>,
}

impl Translator {
    /// Starts translating a session in `cwd`.
    pub fn new(cli: Cli, cwd: &str) -> Self {
        Self {
            cli,
            cwd: cwd.to_string(),
            state: None,
            models: json!([]),
            levels: json!([]),
            choices: Vec::new(),
            session_reported: false,
            turn: None,
            aborted: false,
            unsettled: false,
            pending_thinking: None,
            error: None,
            last_stop: None,
            last_model: None,
            message_seq: 0,
            streamed: HashSet::new(),
            tools: HashMap::new(),
            usage: Counts::default(),
            pending: HashMap::new(),
            noted: HashSet::new(),
            tool_commands: false,
            catalog: Catalog::default(),
            steers: HashMap::new(),
            steer_seq: 0,
            questions: HashSet::new(),
        }
    }

    pub fn cli(&self) -> Cli {
        self.cli
    }

    /// `text` with the CLI's name for its `{}`.
    fn named(&self, text: &str) -> String {
        text.replace("{}", self.cli.name())
    }

    /// Sends the `command` of an execute call, when Core takes it.
    pub fn with_tool_commands(mut self, tool_commands: bool) -> Self {
        self.tool_commands = tool_commands;
        self
    }

    pub fn with_composer_items(mut self, enabled: bool) -> Self {
        self.catalog.enabled = enabled;
        self
    }

    /// The commands that open the session.
    pub fn start(&mut self) -> Effects {
        let mut effects = Effects::default();
        effects.event(json!({
            "kind": "interactionCapabilities", "steering": true, "questions": true,
        }));
        effects.write(json!({ "id": "state", "type": "get_state" }));
        effects.write(json!({ "id": "models", "type": "get_available_models" }));
        effects.write(json!({
            "id": "levels", "type": "get_available_thinking_levels"
        }));
        if self.catalog.enabled && self.cli == Cli::Pi {
            effects.write(json!({ "id": "commands", "type": "get_commands" }));
        }
        effects
    }

    /// The user's prompt for `turn`.
    pub fn prompt(&mut self, turn: u64, text: &str) -> Effects {
        self.begin(turn);
        let mut effects = Effects::default();
        effects.write(json!({ "id": "prompt", "type": "prompt", "message": text }));
        effects
    }

    /// The user's prompt for `turn`, with images as `(media type, base64)`.
    pub fn prompt_images(&mut self, turn: u64, text: &str, images: &[(String, String)]) -> Effects {
        self.begin(turn);
        let mut effects = Effects::default();
        effects.write(json!({
            "id": "prompt",
            "type": "prompt",
            "message": text,
            "images": images_of(images),
        }));
        effects
    }

    /// The user steered `turn` with `text` and `images` (`(media type,
    /// base64)`). Pi takes it at once, as a `steer` command, and its response
    /// confirms it; a turn that is not running cannot take it.
    pub fn steer(
        &mut self,
        turn: u64,
        input: &str,
        text: &str,
        images: &[(String, String)],
    ) -> Effects {
        let mut effects = Effects::default();
        if self.turn != Some(turn) || self.aborted {
            effects.event(json!({
                "kind": "inputResolved", "turn": turn, "input": input, "accepted": false,
            }));
            return effects;
        }
        self.steer_seq = self.steer_seq.saturating_add(1);
        let id = format!("steer-{}", self.steer_seq);
        let mut line = json!({ "id": id, "type": "steer", "message": text });
        if !images.is_empty() {
            line["images"] = images_of(images);
        }
        self.steers.insert(id, (turn, input.to_string()));
        effects.write(line);
        effects
    }

    /// Answers the question `request` with `text`; `None` cancels it.
    pub fn answer_question(&mut self, turn: u64, request: &str, text: Option<&str>) -> Effects {
        let mut effects = Effects::default();
        if self.turn != Some(turn) || !self.questions.contains(request) {
            return effects;
        }
        match text {
            Some(value) => effects.write(json!({
                "type": "extension_ui_response", "id": request, "value": value,
            })),
            None => effects.write(cancel_dialog(request)),
        }
        effects
    }

    /// Core delivered the answer to `request`; the question is no longer open.
    pub fn question_delivered(&mut self, request: &str) {
        self.questions.remove(request);
    }

    /// The user cancelled `turn`.
    pub fn cancel(&mut self, turn: u64) -> Effects {
        let mut effects = Effects::default();
        if self.turn == Some(turn) {
            self.aborted = true;
            effects.write(json!({ "id": "abort", "type": "abort" }));
        }
        effects
    }

    /// The user answered permission request `permission` with `option`.
    pub fn decide(&mut self, permission: &str, option: &str) -> Effects {
        let mut effects = Effects::default();
        let Some(pending) = self.pending.remove(permission) else {
            return effects;
        };
        let answer = pending
            .answers
            .iter()
            .find(|(id, _)| id == option)
            .map(|(_, answer)| answer);
        let line = match (pending.method.as_str(), answer) {
            (_, Some(Answer::Confirm(confirmed))) => json!({
                "type": "extension_ui_response",
                "id": permission,
                "confirmed": confirmed,
            }),
            (_, Some(Answer::Select(value))) => json!({
                "type": "extension_ui_response",
                "id": permission,
                "value": value,
            }),
            _ => json!({
                "type": "extension_ui_response",
                "id": permission,
                "cancelled": true,
            }),
        };
        effects.write(line);
        effects
    }

    /// The user picked a setting.
    pub fn set_setting(&mut self, option: &str, value: &str) -> Effects {
        let mut effects = Effects::default();
        match option {
            "model" => {
                let Some((provider, id)) = self.model_of(value) else {
                    self.notice(
                        &mut effects,
                        "warning",
                        &self.named("{} did not offer this model."),
                        "pi.unknownModel",
                    );
                    return effects;
                };
                effects.write(json!({
                    "id": "set-model", "type": "set_model",
                    "provider": provider, "modelId": id,
                }));
            }
            "thinking" => {
                if !settings::known_level(value) {
                    self.notice(
                        &mut effects,
                        "warning",
                        &self.named("{} does not have this thinking level."),
                        "pi.unknownThinkingLevel",
                    );
                    return effects;
                }
                self.pending_thinking = Some(value.to_string());
                effects.write(json!({
                    "id": "set-thinking", "type": "set_thinking_level", "level": value,
                }));
            }
            _ => {
                self.notice(
                    &mut effects,
                    "warning",
                    &self.named("{} does not have this setting."),
                    "pi.unknownSetting",
                );
            }
        }
        effects
    }

    /// The CLI's standard output lines.
    pub fn output(&mut self, lines: &[String]) -> Effects {
        let mut effects = Effects::default();
        for line in lines {
            if line.trim().is_empty() {
                continue;
            }
            let record: Value = match serde_json::from_str(line) {
                Ok(record) => record,
                Err(_) => {
                    self.once(
                        &mut effects,
                        "pi.invalidLine",
                        &self.named("{} wrote a line that is not JSON."),
                    );
                    continue;
                }
            };
            if record["type"] == "response" {
                self.response(&record, &mut effects);
            } else {
                self.event(&record, &mut effects);
            }
        }
        effects
    }

    /// The CLI ended before the session did.
    pub fn exited(&mut self) -> Effects {
        let mut effects = Effects::default();
        if self.turn.is_some() {
            self.notice(
                &mut effects,
                "error",
                &self.named("{} exited before the turn finished."),
                "pi.exited",
            );
            self.end(&mut effects, "failed", None);
        }
        effects
    }

    /// A refused event: cancel the dialog it carried, so Pi does not wait.
    pub fn refused(&mut self, event: &Value) -> Effects {
        let mut effects = Effects::default();
        if event["kind"] == "questionRequested" {
            if let Some(request) = event["request"].as_str() {
                if self.questions.remove(request) {
                    effects.write(cancel_dialog(request));
                }
            }
        }
        if event["kind"] == "permissionRequested" {
            if let Some(permission) = event["permission"].as_str() {
                if self.pending.remove(permission).is_some() {
                    effects.write(json!({
                        "type": "extension_ui_response",
                        "id": permission,
                        "cancelled": true,
                    }));
                }
            }
        }
        effects
    }

    /// Forgets an active turn whose prompt could not be sent.
    pub fn abandon(&mut self) {
        self.turn = None;
        self.pending.clear();
        self.questions.clear();
        self.streamed.clear();
        self.tools.clear();
    }

    fn begin(&mut self, turn: u64) {
        self.turn = Some(turn);
        self.aborted = false;
        self.unsettled = false;
        self.pending_thinking = None;
        self.error = None;
        self.last_stop = None;
        self.usage = Counts::default();
        self.streamed.clear();
        self.tools.clear();
        self.pending.clear();
        self.questions.clear();
        self.message_seq = 0;
    }

    fn response(&mut self, record: &Value, effects: &mut Effects) {
        let command = record["command"].as_str().unwrap_or_default();
        let success = record["success"] == true;
        let data = &record["data"];
        match command {
            "get_commands" if success => self.commands(&data["commands"], effects),
            "get_state" if success => {
                self.state = Some(data.clone());
                if !self.session_reported {
                    self.session_reported = true;
                    if let Some(event) = self.session_event() {
                        effects.event(event);
                    }
                }
                self.report_settings(effects);
            }
            "get_available_models" if success => {
                self.models = data["models"].clone();
                self.report_settings(effects);
            }
            "get_available_thinking_levels" if success => {
                self.levels = data["levels"].clone();
                self.report_settings(effects);
            }
            "prompt" => {
                if !success {
                    let message = record["error"]
                        .as_str()
                        .map(str::to_string)
                        .unwrap_or_else(|| self.named("{} refused the prompt."));
                    self.notice(effects, "error", &message, "pi.promptRefused");
                    self.end(effects, "failed", Some(message));
                    return;
                }
                let disposition = data["disposition"].as_str().unwrap_or("started");
                if disposition == "handled" {
                    self.end(effects, "completed", None);
                }
            }
            "set_model" => {
                if success {
                    if let Some(model) = self.state.as_mut().map(|state| &mut state["model"]) {
                        *model = data.clone();
                    }
                    self.report_settings(effects);
                } else {
                    let refused = self.named("{} refused the model.");
                    let message = record["error"].as_str().unwrap_or(&refused);
                    self.notice(effects, "warning", message, "pi.modelRefused");
                    self.report_settings(effects);
                }
            }
            "set_thinking_level" => {
                if success {
                    let level = data["level"]
                        .as_str()
                        .filter(|level| !level.is_empty())
                        .map(str::to_string)
                        .or_else(|| self.pending_thinking.take());
                    if let Some(level) = level {
                        if let Some(state) = self.state.as_mut() {
                            state["thinkingLevel"] = json!(level);
                        }
                    }
                    self.report_settings(effects);
                } else {
                    self.pending_thinking = None;
                    let refused = self.named("{} refused the thinking level.");
                    let message = record["error"].as_str().unwrap_or(&refused);
                    self.notice(effects, "warning", message, "pi.thinkingRefused");
                    self.report_settings(effects);
                }
            }
            "steer" => {
                let Some((turn, input)) =
                    record["id"].as_str().and_then(|id| self.steers.remove(id))
                else {
                    return;
                };
                let handled = success
                    && match data["disposition"].as_str() {
                        Some(disposition) => matches!(disposition, "handled" | "queued"),
                        None => self.cli == Cli::Omp,
                    };
                let mut event = json!({
                    "kind": "inputResolved", "turn": turn, "input": input, "accepted": handled,
                });
                if !handled {
                    let refused = self.named("{} did not take the input.");
                    let message = record["error"].as_str().unwrap_or(&refused);
                    event["message"] = json!(head(message, MAX_TEXT));
                }
                effects.event(event);
            }
            "abort" | "get_session_stats" => {}
            _ => {}
        }
    }

    fn event(&mut self, record: &Value, effects: &mut Effects) {
        match record["type"].as_str().unwrap_or_default() {
            "message_start" => {
                if record["message"]["role"] == "assistant" {
                    self.message_seq = self.message_seq.saturating_add(1);
                }
            }
            "message_update" => {
                let update = &record["assistantMessageEvent"];
                let kind = update["type"].as_str().unwrap_or_default();
                let index = update["contentIndex"].as_u64().unwrap_or(0);
                match kind {
                    "text_delta" => {
                        if let Some(text) = update["delta"].as_str().filter(|text| !text.is_empty())
                        {
                            self.delta(effects, "assistant", "text", index, text);
                        }
                    }
                    "text_end" => {
                        if let Some(text) =
                            update["content"].as_str().filter(|text| !text.is_empty())
                        {
                            self.final_text(effects, "assistant", "text", index, text);
                        }
                    }
                    "thinking_delta" => {
                        if let Some(text) = update["delta"].as_str().filter(|text| !text.is_empty())
                        {
                            self.delta(effects, "thought", "thought", index, text);
                        }
                    }
                    "thinking_end" => {
                        if let Some(text) =
                            update["content"].as_str().filter(|text| !text.is_empty())
                        {
                            self.final_text(effects, "thought", "thought", index, text);
                        }
                    }
                    "error" => {
                        let message = update["error"]
                            .as_str()
                            .unwrap_or("The model request failed.");
                        self.notice(effects, "error", message, "pi.modelError");
                    }
                    _ => {}
                }
            }
            "message_end" => {
                if record["message"]["role"] != "assistant" {
                    return;
                }
                let message = &record["message"];
                self.end_message(effects, message);
            }
            "tool_execution_start" => self.tool_start(record, effects),
            "tool_execution_update" => self.tool_update(record),
            "tool_execution_end" => self.tool_end(record, effects),
            "agent_settled" => {
                if record["aborted"] == true {
                    self.aborted = true;
                }
                self.settle(effects);
                // Extensions and skills can change during a turn. Pi has no
                // catalog push; ask its real RPC again after it settles.
                if self.catalog.enabled {
                    effects.write(json!({ "id": "commands", "type": "get_commands" }));
                }
            }
            "prompt_result" if record["id"] == "prompt" => {
                match record["status"].as_str() {
                    Some("aborted") => self.aborted = true,
                    Some("error") => {
                        self.last_stop = Some("error".into());
                        if let Some(message) = record["error"]["message"].as_str() {
                            self.error = Some(message.to_string());
                        }
                    }
                    _ => {}
                }
                self.unsettled = record["sessionSettled"] == false;
                if !self.unsettled {
                    self.settle(effects);
                }
            }
            // It also follows every prompt that settled by itself; by then the
            // next turn may run.
            "session_settled" if self.unsettled => self.settle(effects),
            "available_commands_update" => self.commands(&record["commands"], effects),
            "error" => {
                let message = record["message"]
                    .as_str()
                    .map_or_else(|| self.named("{} reported an error."), str::to_string);
                self.notice(effects, "error", &message, "pi.error");
                self.error = Some(message);
            }
            "extension_ui_request" => self.extension_ui(record, effects),
            "extension_error" => {
                let failed = self.named("An extension of {} failed.");
                let message = record["error"].as_str().unwrap_or(&failed);
                self.notice(effects, "warning", message, "pi.extensionError");
            }
            "thinking_level_changed" => {
                self.pending_thinking = None;
                if let Some(level) = record["level"].as_str().filter(|level| !level.is_empty()) {
                    if let Some(state) = self.state.as_mut() {
                        state["thinkingLevel"] = json!(level);
                    }
                    self.report_settings(effects);
                }
            }
            "compaction_start" => {
                self.notice(
                    effects,
                    "info",
                    &self.named("{} is compacting the conversation."),
                    "pi.compaction",
                );
            }
            "auto_retry_start" => {
                self.notice(
                    effects,
                    "warning",
                    &self.named("{} is retrying the model request."),
                    "pi.retrying",
                );
            }
            "agent_end" if record["willRetry"] == true => {
                self.notice(
                    effects,
                    "warning",
                    &self.named("{} is retrying the model request."),
                    "pi.retrying",
                );
            }
            _ => {}
        }
    }

    /// The CLI finished everything the turn started.
    fn settle(&mut self, effects: &mut Effects) {
        let reason = if self.aborted {
            "cancelled"
        } else if self.last_stop.as_deref() == Some("length") {
            "maxTokens"
        } else if self.last_stop.as_deref() == Some("error")
            || (self.error.is_some() && self.last_stop.is_none())
        {
            "failed"
        } else {
            "completed"
        };
        let message = self.error.clone().filter(|_| reason == "failed");
        self.end(effects, reason, message);
    }

    /// The commands and skills the user can name in a prompt.
    fn commands(&mut self, commands: &Value, effects: &mut Effects) {
        let (true, Some(commands)) = (self.catalog.enabled, commands.as_array()) else {
            return;
        };
        let items = commands
            .iter()
            .filter_map(|command| {
                let native_name = command["name"].as_str()?;
                let (kind, name) = if command["source"] == "skill" {
                    (
                        AgentComposerKind::Skill,
                        native_name.strip_prefix("skill:")?,
                    )
                } else {
                    (AgentComposerKind::Command, native_name)
                };
                composer::item(
                    kind,
                    native_name,
                    name,
                    command["description"].as_str(),
                    None,
                    command["source"].as_str(),
                )
            })
            .collect();
        self.catalog.replace("commands", items);
        if let Some(event) = self.catalog.event() {
            effects.event(event);
        }
    }

    fn end_message(&mut self, effects: &mut Effects, message: &Value) {
        if let Some(usage) = message.get("usage") {
            self.usage.add(&Counts::of(usage));
        }
        if let Some(model) = message["responseModel"]
            .as_str()
            .or_else(|| message["model"].as_str())
        {
            self.last_model = Some(model.to_string());
        }
        if let Some(stop) = message["stopReason"].as_str() {
            self.last_stop = Some(stop.to_string());
        }
        if message["stopReason"] == "error" {
            if let Some(error) = message["errorMessage"].as_str() {
                self.error = Some(error.to_string());
            }
        }
        let content = message["content"].as_array().cloned().unwrap_or_default();
        for (index, block) in content.iter().enumerate() {
            match block["type"].as_str().unwrap_or_default() {
                "text" => {
                    if let Some(text) = block["text"].as_str().filter(|text| !text.is_empty()) {
                        self.final_text(effects, "assistant", "text", index as u64, text);
                    }
                }
                "thinking" => {
                    if block["redacted"] == true {
                        continue;
                    }
                    if let Some(text) = block["thinking"].as_str().filter(|text| !text.is_empty()) {
                        self.final_text(effects, "thought", "thought", index as u64, text);
                    }
                }
                _ => {}
            }
        }
    }

    fn tool_start(&mut self, record: &Value, effects: &mut Effects) {
        let Some(turn) = self.turn else { return };
        let id = tool_id(record["toolCallId"].as_str().unwrap_or_default());
        let name = record["toolName"].as_str().unwrap_or("tool").to_string();
        let args = &record["args"];
        let call = ToolCall {
            title: tool_title(&name, args),
            kind: tool_kind(&name),
            command: self.command_of(&name, args),
            locations: tool_locations(args, &self.cwd),
            diff: tool_diff(&name, args),
            output: String::new(),
        };
        let event = tool_event(turn, &id, "inProgress", &call);
        self.tools.insert(id.clone(), call);
        effects.event(event);
    }

    fn tool_update(&mut self, record: &Value) {
        let id = tool_id(record["toolCallId"].as_str().unwrap_or_default());
        let Some(call) = self.tools.get_mut(&id) else {
            return;
        };
        let text = result_text(&record["partialResult"]);
        if !text.is_empty() {
            call.output = tail(&text, MAX_OUTPUT).to_string();
        }
    }

    fn tool_end(&mut self, record: &Value, effects: &mut Effects) {
        let Some(turn) = self.turn else { return };
        let id = tool_id(record["toolCallId"].as_str().unwrap_or_default());
        let failed = record["isError"] == true || record["result"]["isError"] == true;
        let mut call = self.tools.remove(&id).unwrap_or_else(|| {
            let name = record["toolName"].as_str().unwrap_or("tool").to_string();
            ToolCall {
                title: tool_title(&name, &record["args"]),
                kind: tool_kind(&name),
                command: self.command_of(&name, &record["args"]),
                locations: tool_locations(&record["args"], &self.cwd),
                diff: tool_diff(&name, &record["args"]),
                output: String::new(),
            }
        });
        let text = result_text(&record["result"]);
        if !text.is_empty() {
            call.output = tail(&text, MAX_OUTPUT).to_string();
        }
        let status = if failed { "failed" } else { "completed" };
        effects.event(tool_event(turn, &id, status, &call));
    }

    fn extension_ui(&mut self, record: &Value, effects: &mut Effects) {
        let method = record["method"].as_str().unwrap_or_default();
        let id = record["id"].as_str().unwrap_or_default().to_string();
        if id.is_empty() {
            return;
        }
        match method {
            "confirm" | "select" => {}
            "input" | "editor" => {
                self.ask_text(id, record, effects);
                return;
            }
            // Fire-and-forget presentation methods need no answer.
            _ => return,
        }
        let Some(turn) = self.turn else {
            effects.write(json!({
                "type": "extension_ui_response", "id": id, "cancelled": true,
            }));
            return;
        };
        if self.pending.len() >= MAX_PENDING {
            effects.write(json!({
                "type": "extension_ui_response", "id": id, "cancelled": true,
            }));
            self.once(
                effects,
                "pi.uiTooMany",
                &self.named("{} asked too many questions at once; Lithe cancelled one."),
            );
            return;
        }
        let (title, answers) = ui_answers(record, method, self.cli);
        if answers.is_empty() {
            effects.write(json!({
                "type": "extension_ui_response", "id": id, "cancelled": true,
            }));
            return;
        }
        let approval = record["approval"] == true;
        let options: Vec<Value> = answers
            .iter()
            .map(|(option, answer)| {
                let kind = match answer {
                    Answer::Select(value) if approval => approval_kind(value),
                    Answer::Confirm(true) | Answer::Select(_) => "allowOnce",
                    Answer::Confirm(false) | Answer::Cancel => "rejectOnce",
                };
                json!({
                    "id": option,
                    "label": ui_label(option, answer, &title),
                    "optionKind": kind,
                })
            })
            .collect();
        self.pending.insert(
            id.clone(),
            Pending {
                method: method.to_string(),
                answers,
            },
        );
        effects.event(json!({
            "kind": "permissionRequested",
            "turn": turn,
            "permission": id,
            "title": head(one_line(&title).as_str(), MAX_TITLE),
            "options": options,
        }));
    }

    /// Shows Pi's input or editor dialog as one text question, when a turn
    /// runs and Lithe has room; otherwise the dialog is cancelled.
    fn ask_text(&mut self, id: String, record: &Value, effects: &mut Effects) {
        let Some(turn) = self.turn else {
            effects.write(cancel_dialog(&id));
            return;
        };
        if self.questions.len() >= MAX_QUESTIONS {
            effects.write(cancel_dialog(&id));
            self.once(
                effects,
                "pi.uiTooMany",
                &self.named("{} asked too many questions at once; Lithe cancelled one."),
            );
            return;
        }
        let title = one_line(record["title"].as_str().unwrap_or_default());
        let text = record["placeholder"]
            .as_str()
            .or_else(|| record["prefill"].as_str())
            .unwrap_or_default();
        self.questions.insert(id.clone());
        effects.event(json!({
            "kind": "questionRequested",
            "turn": turn,
            "request": id,
            "questions": [{
                "id": "answer",
                "title": head(&title, MAX_TITLE),
                "text": head(text, MAX_TEXT),
                "allowText": true,
            }],
        }));
    }

    /// The command an execute call runs, when Core takes commands.
    fn command_of(&self, name: &str, args: &Value) -> Option<String> {
        if !self.tool_commands {
            return None;
        }
        tool_command(name, args)
    }

    fn delta(&mut self, effects: &mut Effects, role: &str, prefix: &str, index: u64, text: &str) {
        let Some(turn) = self.turn else { return };
        let id = self.message_id(prefix, index);
        self.streamed.insert(id.clone());
        effects.event(json!({
            "kind": "message",
            "turn": turn,
            "role": role,
            "messageID": id,
            "text": head(text, MAX_TEXT),
            "delta": true,
        }));
    }

    fn final_text(
        &mut self,
        effects: &mut Effects,
        role: &str,
        prefix: &str,
        index: u64,
        text: &str,
    ) {
        let Some(turn) = self.turn else { return };
        let id = self.message_id(prefix, index);
        if !self.streamed.insert(id.clone()) {
            return;
        }
        effects.event(json!({
            "kind": "message",
            "turn": turn,
            "role": role,
            "messageID": id,
            "text": head(text, MAX_TEXT),
            "delta": false,
        }));
    }

    fn message_id(&self, prefix: &str, index: u64) -> String {
        format!(
            "pi-{}-{}-{}-{}",
            self.turn.unwrap_or(0),
            self.message_seq,
            prefix,
            index
        )
    }

    fn report_settings(&mut self, effects: &mut Effects) {
        let Some(state) = self.state.as_ref() else {
            return;
        };
        let Some(event) = settings::config_options(Some(state), &self.models, &self.levels) else {
            return;
        };
        self.choices = settings::choices(&self.models, state);
        effects.event(event);
    }

    fn session_event(&self) -> Option<Value> {
        let state = self.state.as_ref()?;
        let id = state["sessionId"].as_str().filter(|id| !id.is_empty())?;
        let mut event = json!({ "kind": "session", "agentSessionID": id });
        if let Some(model) = state["model"]["id"]
            .as_str()
            .filter(|model| !model.is_empty())
        {
            event["model"] = json!(model);
        }
        if let Some(effort) = state["thinkingLevel"]
            .as_str()
            .filter(|level| !level.is_empty())
        {
            event["effort"] = json!(effort);
        }
        Some(event)
    }

    fn end(&mut self, effects: &mut Effects, reason: &str, message: Option<String>) {
        let Some(turn) = self.turn.take() else { return };
        for request in std::mem::take(&mut self.questions) {
            effects.write(cancel_dialog(&request));
            effects.event(json!({ "kind": "questionClosed", "turn": turn, "request": request }));
        }
        let refused = self.named("The turn ended before {} took the input.");
        for (_, (steer_turn, input)) in self.steers.drain() {
            effects.event(json!({
                "kind": "inputResolved", "turn": steer_turn, "input": input,
                "accepted": false, "code": "cancelled",
                "message": refused,
            }));
        }
        if !self.usage.is_empty() {
            let mut usage = json!({
                "kind": "usage",
                "turn": turn,
                "tokens": Value::Object(self.usage.tokens()),
            });
            if let Some(model) = self.last_model.take() {
                usage["model"] = json!(model);
            }
            if let Some(cost) = self.usage.cost() {
                usage["costUsd"] = json!(cost);
            }
            effects.event(usage);
        }
        let mut ended = json!({ "kind": "turnEnded", "turn": turn, "reason": reason });
        if let Some(message) = message.filter(|message| !message.trim().is_empty()) {
            ended["message"] = json!(head(&message, MAX_TEXT));
        }
        effects.event(ended);
        self.pending.clear();
        self.streamed.clear();
        self.tools.clear();
        self.aborted = false;
        self.error = None;
        self.last_stop = None;
    }

    fn notice(&mut self, effects: &mut Effects, level: &str, text: &str, code: &str) {
        if !self.noted.insert(notice_key(code)) {
            return;
        }
        effects.event(json!({
            "kind": "notice",
            "level": level,
            "text": head(one_line(text).as_str(), MAX_TEXT),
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

    fn model_of(&self, value: &str) -> Option<(String, String)> {
        if let Some(choice) = settings::find(&self.choices, value) {
            return Some((choice.provider.clone(), choice.id.clone()));
        }
        let (provider, id) = value.split_once("::")?;
        (!provider.is_empty() && !id.is_empty()).then(|| (provider.to_string(), id.to_string()))
    }
}

/// A tool call's event with the fields it has so far.
fn tool_event(turn: u64, id: &str, status: &str, call: &ToolCall) -> Value {
    let mut event = json!({
        "kind": "toolCall",
        "turn": turn,
        "toolCallID": id,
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

/// The command line of an execute call, at most the contract's limit.
fn tool_command(name: &str, args: &Value) -> Option<String> {
    if tool_kind(name) != Some("execute") {
        return None;
    }
    args["command"]
        .as_str()
        .filter(|command| !command.trim().is_empty())
        .map(|command| head(command, MAX_COMMAND).to_string())
}

/// The answer that cancels a dialog Pi is waiting for.
fn cancel_dialog(id: &str) -> Value {
    json!({ "type": "extension_ui_response", "id": id, "cancelled": true })
}

/// Images in Pi's prompt and steer format.
fn images_of(images: &[(String, String)]) -> Value {
    Value::Array(
        images
            .iter()
            .map(|(media_type, data)| {
                json!({ "type": "image", "data": data, "mimeType": media_type })
            })
            .collect(),
    )
}

/// A tool call ID Core accepts: 1 to 1 KiB of visible ASCII, or a generated
/// one when the CLI sent something else.
fn tool_id(id: &str) -> String {
    if (1..=MAX_LABEL).contains(&id.len()) && id.bytes().all(|byte| byte.is_ascii_graphic()) {
        return id.to_string();
    }
    format!(
        "pi-tool-{}",
        id.bytes().fold(0u64, |hash, byte| {
            hash.wrapping_mul(31).wrapping_add(u64::from(byte))
        })
    )
}

/// What kind of work a tool does, as Lithe groups it.
fn tool_kind(name: &str) -> Option<&'static str> {
    let name = name.to_ascii_lowercase();
    if name == "read" || name == "read_file" {
        Some("read")
    } else if name == "edit" || name == "write" || name == "patch" {
        Some("edit")
    } else if name == "bash" || name == "powershell" || name == "shell" {
        Some("execute")
    } else if name == "grep" || name == "find" || name == "ls" || name == "glob" {
        Some("search")
    } else if name.contains("fetch") || name.contains("web") || name.contains("http") {
        Some("fetch")
    } else if name.contains("think") {
        Some("think")
    } else {
        Some("other")
    }
}

/// One line naming what a tool call is doing.
fn tool_title(name: &str, args: &Value) -> String {
    let detail = match name {
        "bash" | "powershell" => args["command"].as_str(),
        "read" | "edit" | "write" => args["path"].as_str(),
        "grep" => args["pattern"].as_str(),
        "find" | "ls" | "glob" => args["path"].as_str().or_else(|| args["pattern"].as_str()),
        "codemode" => args["code"].as_str(),
        _ => args["command"]
            .as_str()
            .or_else(|| args["path"].as_str())
            .or_else(|| args["query"].as_str())
            .or_else(|| args["url"].as_str()),
    };
    let title = match detail.and_then(|detail| label(detail, MAX_TITLE)) {
        Some(detail) => detail,
        None => name.to_string(),
    };
    head(&title, MAX_TITLE).to_string()
}

/// The files a tool call names, at most 64.
fn tool_locations(args: &Value, cwd: &str) -> Vec<Value> {
    let mut locations = Vec::new();
    let mut add = |path: &str| {
        if locations.len() >= MAX_LOCATIONS {
            return;
        }
        let path = if path.starts_with('/')
            || path.starts_with("\\")
            || path.chars().nth(1) == Some(':')
        {
            path.to_string()
        } else {
            std::path::Path::new(cwd)
                .join(path)
                .to_string_lossy()
                .into_owned()
        };
        locations.push(json!({ "path": head(&path, MAX_LABEL) }));
    };
    for key in ["path", "file_path", "filePath"] {
        if let Some(path) = args[key].as_str().filter(|path| !path.is_empty()) {
            add(path);
        }
    }
    if let Some(files) = args["files"].as_array() {
        for file in files {
            if let Some(path) = file.as_str().filter(|path| !path.is_empty()) {
                add(path);
            }
        }
    }
    locations
}

/// The old and new text of an edit or write, when the arguments name them.
fn tool_diff(name: &str, args: &Value) -> Option<Value> {
    let path = args["path"].as_str().filter(|path| !path.is_empty())?;
    match name {
        "edit" => {
            let edit = args["edits"].as_array()?.first()?;
            let old = edit["oldText"].as_str()?;
            let new = edit["newText"].as_str()?;
            Some(json!({
                "path": path,
                "oldText": head(old, MAX_TEXT),
                "newText": head(new, MAX_TEXT),
            }))
        }
        "write" => {
            let content = args["content"].as_str()?;
            Some(json!({ "path": path, "newText": head(content, MAX_TEXT) }))
        }
        _ => None,
    }
}

/// The text of a tool result's content blocks.
fn result_text(result: &Value) -> String {
    result["content"]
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
        .unwrap_or_default()
}

/// The title and options of a confirm or select dialog.
fn ui_answers(record: &Value, method: &str, cli: Cli) -> (String, Vec<(String, Answer)>) {
    let title = record["title"]
        .as_str()
        .or_else(|| record["message"].as_str())
        .map(str::to_string)
        .unwrap_or_else(|| {
            let name = cli.name();
            if method == "confirm" {
                format!("{name} asks for confirmation.")
            } else {
                format!("{name} asks a question.")
            }
        });
    if method == "confirm" {
        return (
            title,
            vec![
                ("allow".into(), Answer::Confirm(true)),
                ("reject".into(), Answer::Confirm(false)),
            ],
        );
    }
    let mut answers = Vec::new();
    if let Some(options) = record["options"].as_array() {
        for (index, option) in options.iter().take(8).enumerate() {
            if let Some(option) = option.as_str() {
                answers.push((format!("o{index}"), Answer::Select(option.to_string())));
            }
        }
    }
    if !answers
        .iter()
        .any(|(_, answer)| matches!(answer, Answer::Select(value) if looks_rejected(value)))
    {
        answers.push(("reject".into(), Answer::Cancel));
    }
    (title, answers)
}

/// Whether an option's text reads as a refusal.
fn looks_rejected(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    ["reject", "deny", "cancel", "block", "decline", "no"]
        .iter()
        .any(|word| text.contains(word))
}

/// What an option of Oh My Pi's tool approval does: `Approve`,
/// `Approve <tool> for this session` or `Deny`.
fn approval_kind(option: &str) -> &'static str {
    if option.starts_with("Deny") {
        "rejectOnce"
    } else if option.ends_with("for this session") {
        "allowAlways"
    } else {
        "allowOnce"
    }
}

/// The label Lithe shows for a dialog option.
fn ui_label(option: &str, answer: &Answer, title: &str) -> String {
    match answer {
        Answer::Confirm(true) => "Allow".into(),
        Answer::Confirm(false) => "Reject".into(),
        Answer::Cancel => "Reject".into(),
        Answer::Select(value) => label(value, MAX_LABEL).unwrap_or_else(|| title.to_string()),
    }
    .or_option(option)
}

/// A small helper so a label is never empty.
trait OrOption {
    fn or_option(self, option: &str) -> String;
}

impl OrOption for String {
    fn or_option(self, option: &str) -> String {
        if self.trim().is_empty() {
            option.to_string()
        } else {
            self
        }
    }
}

fn notice_key(code: &str) -> &'static str {
    // The codes this module uses are literals; a runtime code falls back to
    // one shared key so it is still shown once.
    match code {
        "pi.promptRefused" => "pi.promptRefused",
        "pi.modelRefused" => "pi.modelRefused",
        "pi.thinkingRefused" => "pi.thinkingRefused",
        "pi.modelError" => "pi.modelError",
        "pi.error" => "pi.error",
        "pi.extensionError" => "pi.extensionError",
        "pi.compaction" => "pi.compaction",
        "pi.retrying" => "pi.retrying",
        "pi.exited" => "pi.exited",
        "pi.unknownModel" => "pi.unknownModel",
        "pi.unknownThinkingLevel" => "pi.unknownThinkingLevel",
        "pi.unknownSetting" => "pi.unknownSetting",
        _ => "pi.notice",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn composer_get_commands_reports_only_rpc_commands_and_skills_and_refreshes() {
        let mut translator = Translator::new(Cli::Pi, "/w").with_composer_items(true);
        let startup = translator.start();
        let request: Value = serde_json::from_str(&startup.writes[3]).unwrap();
        assert_eq!(request["type"], "get_commands");
        let response = json!({ "type": "response", "command": "get_commands", "success": true,
            "data": { "commands": [
                { "name": "review", "source": "prompt", "description": "Review" },
                { "name": "deploy", "source": "extension" },
                { "name": "skill:docs", "source": "skill", "description": "Documentation" },
                { "name": "bad name", "source": "prompt" }
            ] } });
        let effects = translator.output(&[response.to_string()]);
        let items = effects.events[0]["items"].as_array().unwrap();
        assert_eq!(items.len(), 3);
        assert!(items.iter().any(|item| item["kind"] == "skill"
            && item["name"] == "docs"
            && item["id"] == "skill:docs"));
        assert!(items.iter().all(|item| item["kind"] != "mcp"));
        assert!(translator.output(&[response.to_string()]).events.is_empty());
        translator.prompt(1, "go");
        let settled = translator.output(&[json!({ "type": "agent_settled" }).to_string()]);
        let request: Value = serde_json::from_str(&settled.writes[0]).unwrap();
        assert_eq!(request["type"], "get_commands");
        let cleared = translator.output(&[json!({ "type": "response", "command": "get_commands",
            "success": true, "data": { "commands": [] } })
        .to_string()]);
        assert_eq!(
            cleared.events[0],
            json!({ "kind": "composerItems", "items": [] })
        );
    }

    #[test]
    fn composer_false_or_omitted_sends_no_catalog_to_older_hosts() {
        for mut translator in [
            Translator::new(Cli::Pi, "/w"),
            Translator::new(Cli::Pi, "/w").with_composer_items(false),
        ] {
            assert_eq!(translator.start().writes.len(), 3);
            let effects = translator.output(&[json!({ "type": "response", "command": "get_commands",
                "success": true, "data": { "commands": [{ "name": "review", "source": "prompt" }] } }).to_string()]);
            assert!(effects.events.is_empty());
            assert!(effects.writes.is_empty());
        }
    }

    fn state() -> Value {
        json!({ "sessionId": "01a22786-3119-737e-9fe8-5c7e35ab0732",
            "model": { "id": "m1", "provider": "p", "name": "M1" },
            "thinkingLevel": "medium" })
    }

    fn opened() -> (Translator, Effects) {
        let mut translator = Translator::new(Cli::Pi, "/w");
        let start = translator.start();
        (translator, start)
    }

    #[test]
    fn the_start_asks_for_the_state_models_and_levels() {
        let (_, start) = opened();
        assert_eq!(start.writes.len(), 3);
        assert!(start.writes[0].contains("get_state"));
        assert!(start.writes[1].contains("get_available_models"));
        assert!(start.writes[2].contains("get_available_thinking_levels"));
    }

    #[test]
    fn a_session_and_its_settings_are_reported() {
        let (mut translator, _) = opened();
        let mut effects = Effects::default();
        translator.response(
            &json!({ "id": "state", "type": "response", "command": "get_state",
                "success": true, "data": state() }),
            &mut effects,
        );
        translator.response(
            &json!({ "id": "models", "type": "response", "command": "get_available_models",
                "success": true, "data": { "models": [
                    { "id": "m1", "provider": "p", "name": "M1" },
                    { "id": "m2", "provider": "p", "name": "M2" } ] } }),
            &mut effects,
        );
        translator.response(
            &json!({ "id": "levels", "type": "response",
                "command": "get_available_thinking_levels", "success": true,
                "data": { "levels": ["off", "medium", "high"] } }),
            &mut effects,
        );
        assert_eq!(effects.events[0]["kind"], "session");
        assert_eq!(
            effects.events[0]["agentSessionID"],
            "01a22786-3119-737e-9fe8-5c7e35ab0732"
        );
        let options = effects.events.last().expect("options");
        assert_eq!(options["kind"], "configOptions");
        assert_eq!(options["configOptions"][0]["currentValue"], "p::m1");
        assert_eq!(options["configOptions"][1]["currentValue"], "medium");
    }

    #[test]
    fn text_streams_and_the_completed_message_is_not_shown_twice() {
        let (mut translator, _) = opened();
        translator.prompt(1, "hi");
        let mut effects = Effects::default();
        translator.event(
            &json!({ "type": "message_update",
                "assistantMessageEvent": { "type": "text_start", "contentIndex": 0 } }),
            &mut effects,
        );
        translator.event(
            &json!({ "type": "message_update",
                "assistantMessageEvent": { "type": "text_delta", "contentIndex": 0,
                    "delta": "Hello" } }),
            &mut effects,
        );
        translator.event(
            &json!({ "type": "message_end", "message": { "role": "assistant",
                "content": [{ "type": "text", "text": "Hello" }],
                "usage": { "input": 3, "output": 2, "cacheRead": 0, "cacheWrite": 0 },
                "stopReason": "stop" } }),
            &mut effects,
        );
        let messages: Vec<&Value> = effects
            .events
            .iter()
            .filter(|e| e["kind"] == "message")
            .collect();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0]["text"], "Hello");
        assert_eq!(messages[0]["delta"], true);
    }

    #[test]
    fn a_tool_call_carries_its_kind_location_and_output() {
        let (mut translator, _) = opened();
        translator.prompt(1, "run it");
        let mut effects = Effects::default();
        translator.event(
            &json!({ "type": "tool_execution_start", "toolCallId": "call-1",
                "toolName": "bash", "args": { "command": "echo hi" } }),
            &mut effects,
        );
        translator.event(
            &json!({ "type": "tool_execution_end", "toolCallId": "call-1",
                "toolName": "bash", "args": { "command": "echo hi" },
                "result": { "content": [{ "type": "text", "text": "hi\n" }] },
                "isError": false, "durationMs": 3 }),
            &mut effects,
        );
        assert_eq!(effects.events[0]["status"], "inProgress");
        assert_eq!(effects.events[0]["toolKind"], "execute");
        assert_eq!(effects.events[1]["status"], "completed");
        assert_eq!(effects.events[1]["output"], "hi\n");
    }

    #[test]
    fn settle_ends_the_turn_with_usage_and_its_reason() {
        let (mut translator, _) = opened();
        translator.prompt(1, "hi");
        let mut effects = Effects::default();
        translator.event(
            &json!({ "type": "message_end", "message": { "role": "assistant",
                "content": [{ "type": "text", "text": "hi" }],
                "model": "m1", "usage": { "input": 10, "output": 2, "cacheRead": 4 },
                "stopReason": "stop" } }),
            &mut effects,
        );
        translator.event(
            &json!({ "type": "agent_settled", "aborted": false }),
            &mut effects,
        );
        let usage = effects
            .events
            .iter()
            .find(|event| event["kind"] == "usage")
            .expect("usage");
        assert_eq!(usage["tokens"]["input"], 10);
        assert_eq!(usage["tokens"]["cacheRead"], 4);
        let ended = effects.events.last().expect("ended");
        assert_eq!(ended["reason"], "completed");
    }

    #[test]
    fn a_confirm_dialog_becomes_a_permission_and_its_answer() {
        let (mut translator, _) = opened();
        translator.prompt(1, "do it");
        let mut effects = Effects::default();
        translator.event(
            &json!({ "type": "extension_ui_request", "id": "ui-1", "method": "confirm",
                "title": "Allow the command?", "message": "rm -rf build" }),
            &mut effects,
        );
        let asked = effects.events.last().expect("asked");
        assert_eq!(asked["kind"], "permissionRequested");
        assert_eq!(asked["options"][0]["optionKind"], "allowOnce");
        let answer = translator.decide("ui-1", "allow");
        assert!(answer.writes[0].contains("\"confirmed\":true"));
        let cancel = translator.decide("ui-1", "allow");
        assert!(cancel.writes.is_empty());
    }

    #[test]
    fn a_thinking_pick_is_kept_when_the_response_has_no_level() {
        let (mut translator, _) = opened();
        let mut effects = Effects::default();
        translator.response(
            &json!({ "id": "state", "type": "response", "command": "get_state",
                "success": true, "data": state() }),
            &mut effects,
        );
        translator.response(
            &json!({ "id": "levels", "type": "response",
                "command": "get_available_thinking_levels", "success": true,
                "data": { "levels": ["off", "medium", "high"] } }),
            &mut effects,
        );
        let effects = translator.set_setting("thinking", "high");
        assert!(effects.writes[0].contains("\"level\":\"high\""));
        let mut effects = Effects::default();
        translator.response(
            &json!({ "id": "set-thinking", "type": "response",
                "command": "set_thinking_level", "success": true }),
            &mut effects,
        );
        let options = effects.events.last().expect("options");
        assert_eq!(options["configOptions"][1]["currentValue"], "high");
    }

    #[test]
    fn an_unknown_setting_is_refused() {
        let (mut translator, _) = opened();
        let effects = translator.set_setting("temperature", "1");
        assert_eq!(effects.events[0]["kind"], "notice");
        assert!(effects.writes.is_empty());
    }
    fn steer_response(id: &str, success: bool, data: Value, error: Option<&str>) -> Value {
        let mut record = json!({ "id": id, "type": "response", "command": "steer",
            "success": success, "data": data });
        if let Some(error) = error {
            record["error"] = json!(error);
        }
        record
    }

    #[test]
    fn the_start_announces_steering_and_questions() {
        let (_, start) = opened();
        let capabilities = start.events.first().expect("capabilities");
        assert_eq!(capabilities["kind"], "interactionCapabilities");
        assert_eq!(capabilities["steering"], true);
        assert_eq!(capabilities["questions"], true);
    }

    #[test]
    fn a_steer_is_confirmed_only_when_pi_takes_it() {
        let (mut translator, _) = opened();
        translator.prompt(1, "do it");
        let steer = translator.steer(1, "in-1", "also this", &[]);
        assert!(steer.writes[0].contains("\"type\":\"steer\""));
        assert!(steer.writes[0].contains("\"message\":\"also this\""));
        assert!(steer.events.is_empty());
        let id = json!(steer.writes[0]);
        let line: Value = serde_json::from_str(id.as_str().expect("line")).expect("JSON");
        let mut effects = Effects::default();
        translator.response(
            &steer_response(
                line["id"].as_str().expect("id"),
                true,
                json!({ "disposition": "queued" }),
                None,
            ),
            &mut effects,
        );
        assert_eq!(effects.events[0]["kind"], "inputResolved");
        assert_eq!(effects.events[0]["input"], "in-1");
        assert_eq!(effects.events[0]["accepted"], true);
    }

    #[test]
    fn a_refused_steer_says_so_with_pis_message() {
        let (mut translator, _) = opened();
        translator.prompt(1, "do it");
        let steer = translator.steer(1, "in-2", "more", &[]);
        let line: Value = serde_json::from_str(&steer.writes[0]).expect("JSON");
        let mut effects = Effects::default();
        translator.response(
            &steer_response(
                line["id"].as_str().expect("id"),
                false,
                json!({}),
                Some("no turn is running"),
            ),
            &mut effects,
        );
        assert_eq!(effects.events[0]["accepted"], false);
        assert_eq!(effects.events[0]["message"], "no turn is running");
    }

    #[test]
    fn a_steer_to_a_turn_that_is_not_running_is_refused_at_once() {
        let (mut translator, _) = opened();
        let steer = translator.steer(7, "in-3", "late", &[]);
        assert!(steer.writes.is_empty());
        assert_eq!(steer.events[0]["kind"], "inputResolved");
        assert_eq!(steer.events[0]["accepted"], false);
    }

    #[test]
    fn an_open_steer_is_resolved_when_the_turn_ends() {
        let (mut translator, _) = opened();
        translator.prompt(1, "do it");
        translator.steer(1, "in-4", "too late", &[]);
        let mut effects = Effects::default();
        translator.end(&mut effects, "completed", None);
        let resolved = effects
            .events
            .iter()
            .find(|event| event["kind"] == "inputResolved")
            .expect("resolved");
        assert_eq!(resolved["accepted"], false);
        assert_eq!(resolved["input"], "in-4");
    }

    #[test]
    fn an_input_dialog_becomes_a_question_and_its_text_is_the_answer() {
        let (mut translator, _) = opened();
        translator.prompt(1, "ask me");
        let mut effects = Effects::default();
        translator.event(
            &json!({ "type": "extension_ui_request", "id": "q-1", "method": "input",
                "title": "Branch name?", "placeholder": "main" }),
            &mut effects,
        );
        let asked = effects.events.last().expect("asked");
        assert_eq!(asked["kind"], "questionRequested");
        assert_eq!(asked["request"], "q-1");
        assert_eq!(asked["questions"][0]["title"], "Branch name?");
        assert_eq!(asked["questions"][0]["text"], "main");
        assert_eq!(asked["questions"][0]["allowText"], true);
        let answer = translator.answer_question(1, "q-1", Some("feat/x"));
        assert_eq!(answer.writes.len(), 1);
        let line: Value = serde_json::from_str(&answer.writes[0]).expect("JSON");
        assert_eq!(line["id"], "q-1");
        assert_eq!(line["value"], "feat/x");
        translator.question_delivered("q-1");
        let again = translator.answer_question(1, "q-1", Some("again"));
        assert!(again.writes.is_empty());
    }

    #[test]
    fn an_open_question_is_cancelled_and_closed_when_the_turn_ends() {
        let (mut translator, _) = opened();
        translator.prompt(1, "ask me");
        let mut effects = Effects::default();
        translator.event(
            &json!({ "type": "extension_ui_request", "id": "q-2", "method": "editor",
                "title": "Notes" }),
            &mut effects,
        );
        let mut ended = Effects::default();
        translator.end(&mut ended, "completed", None);
        assert!(ended.writes[0].contains("\"cancelled\":true"));
        let closed = ended
            .events
            .iter()
            .find(|event| event["kind"] == "questionClosed")
            .expect("closed");
        assert_eq!(closed["request"], "q-2");
    }

    #[test]
    fn a_refused_question_is_cancelled_so_pi_does_not_wait() {
        let (mut translator, _) = opened();
        translator.prompt(1, "ask me");
        let mut effects = Effects::default();
        translator.event(
            &json!({ "type": "extension_ui_request", "id": "q-3", "method": "input",
                "title": "Why?" }),
            &mut effects,
        );
        let asked = effects.events.last().expect("asked").clone();
        let refused = translator.refused(&asked);
        assert!(refused.writes[0].contains("\"cancelled\":true"));
        assert!(translator
            .answer_question(1, "q-3", Some("late"))
            .writes
            .is_empty());
    }

    #[test]
    fn a_question_with_no_turn_is_cancelled_at_once() {
        let (mut translator, _) = opened();
        let mut effects = Effects::default();
        translator.event(
            &json!({ "type": "extension_ui_request", "id": "q-4", "method": "input",
                "title": "Idle?" }),
            &mut effects,
        );
        assert!(effects.events.is_empty());
        assert_eq!(effects.writes.len(), 1);
        assert!(effects.writes[0].contains("\"cancelled\":true"));
    }

    #[test]
    fn an_execute_call_carries_its_command_only_when_core_takes_commands() {
        let mut with = Translator::new(Cli::Pi, "/w").with_tool_commands(true);
        with.start();
        with.prompt(1, "run it");
        let mut effects = Effects::default();
        with.event(
            &json!({ "type": "tool_execution_start", "toolCallId": "t-1",
                "toolName": "bash", "args": { "command": "cargo test" } }),
            &mut effects,
        );
        assert_eq!(effects.events[0]["command"], "cargo test");

        let (mut without, _) = opened();
        without.prompt(1, "run it");
        let mut plain = Effects::default();
        without.event(
            &json!({ "type": "tool_execution_start", "toolCallId": "t-2",
                "toolName": "bash", "args": { "command": "cargo test" } }),
            &mut plain,
        );
        assert!(plain.events[0].get("command").is_none());
    }

    /// Lines Oh My Pi 19.8.14 wrote in RPC mode, cut to what is read.
    fn omp(translator: &mut Translator, lines: &[Value]) -> Effects {
        let lines: Vec<String> = lines.iter().map(Value::to_string).collect();
        translator.output(&lines)
    }

    fn kinds(effects: &Effects) -> Vec<&str> {
        effects
            .events
            .iter()
            .filter_map(|event| event["kind"].as_str())
            .collect()
    }

    #[test]
    fn oh_my_pi_sends_its_commands_without_being_asked() {
        let mut translator = Translator::new(Cli::Omp, "/w").with_composer_items(true);
        assert_eq!(translator.start().writes.len(), 3);
        let effects = omp(
            &mut translator,
            &[json!({ "type": "available_commands_update", "commands": [
                { "name": "skill:docs", "source": "skill", "description": "Documentation" } ] })],
        );
        assert_eq!(effects.events[0]["items"][0]["name"], "docs");
    }

    #[test]
    fn an_oh_my_pi_turn_ends_when_its_background_work_has() {
        let mut translator = Translator::new(Cli::Omp, "/w");
        translator.start();
        translator.prompt(1, "go");
        let waiting = omp(
            &mut translator,
            &[
                json!({ "id": "prompt", "type": "response", "command": "prompt", "success": true }),
                json!({ "type": "prompt_result", "id": "prompt", "agentInvoked": true,
                    "status": "completed", "sessionSettled": false }),
            ],
        );
        assert!(
            !kinds(&waiting).contains(&"turnEnded"),
            "{:?}",
            waiting.events
        );
        let settled = omp(&mut translator, &[json!({ "type": "session_settled" })]);
        let ended = settled.events.last().expect("the end");
        assert_eq!(ended["kind"], "turnEnded");
        assert_eq!(ended["reason"], "completed");

        // The `session_settled` after a result that settled by itself does not
        // end the turn that started meanwhile.
        translator.prompt(2, "again");
        omp(
            &mut translator,
            &[
                json!({ "type": "prompt_result", "id": "prompt", "status": "aborted",
                "sessionSettled": true }),
            ],
        );
        translator.prompt(3, "more");
        let late = omp(&mut translator, &[json!({ "type": "session_settled" })]);
        assert!(late.events.is_empty(), "{:?}", late.events);
    }

    #[test]
    fn a_failed_oh_my_pi_turn_says_why() {
        let mut translator = Translator::new(Cli::Omp, "/w");
        translator.start();
        translator.prompt(1, "go");
        let effects = omp(
            &mut translator,
            &[
                json!({ "type": "prompt_result", "id": "prompt", "status": "error",
                "sessionSettled": true, "error": { "message": "No API key" } }),
            ],
        );
        let ended = effects.events.last().expect("the end");
        assert_eq!(ended["reason"], "failed");
        assert_eq!(ended["message"], "No API key");
    }

    #[test]
    fn an_oh_my_pi_approval_offers_the_session_and_a_steer_needs_no_disposition() {
        let mut translator = Translator::new(Cli::Omp, "/w");
        translator.start();
        translator.prompt(1, "go");
        let asked = omp(
            &mut translator,
            &[
                json!({ "type": "extension_ui_request", "id": "q1", "method": "select",
                "title": "Allow tool: bash\nCommand: ls", "approval": true, "toolCallId": "call_1",
                "options": ["Approve", "Approve bash for this session", "Deny"] }),
            ],
        );
        let options = asked.events.last().expect("the request")["options"]
            .as_array()
            .expect("options")
            .iter()
            .map(|option| option["optionKind"].as_str().expect("kind"))
            .collect::<Vec<_>>();
        assert_eq!(options, ["allowOnce", "allowAlways", "rejectOnce"]);

        let steer = translator.steer(1, "s7", "also this", &[]);
        let request: Value = serde_json::from_str(&steer.writes[0]).expect("JSON");
        let taken = omp(
            &mut translator,
            &[
                json!({ "id": request["id"], "type": "response", "command": "steer", "success": true }),
            ],
        );
        assert_eq!(taken.events[0]["kind"], "inputResolved");
        assert_eq!(taken.events[0]["accepted"], true);
    }
}
