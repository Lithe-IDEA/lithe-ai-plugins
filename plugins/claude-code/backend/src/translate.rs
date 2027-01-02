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
//!
//! The settings the user may change (see `settings.rs`) are read once the
//! `initialize` control request is answered. A pick is a control request:
//! `set_model`, `apply_flag_settings` with `effortLevel` (Claude Code's
//! in-memory flag settings, not the user's files) or `set_permission_mode`.
//! The CLI answers control requests out of order, so `get_settings` is asked
//! only after a change was answered, and then reported.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use serde_json::{json, Map, Value};

use crate::composer::{self, Catalog};
use crate::opening::{Opening, Permissions};
use crate::outbox::Effects;
use crate::settings::{self, Settings};
use crate::text::{head, label, one_line, tail};
use crate::usage;
use lithe_plugin_sdk::AgentComposerKind;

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
/// Control requests waiting for an answer; past it the oldest is forgotten
/// and its answer ignored.
const MAX_CALLS: usize = 64;

/// What the model is told when the user denies a tool.
const DENIED: &str = "The user declined this tool use.";
/// What the CLI is told about a control request Lithe does not serve.
const UNSUPPORTED: &str = "Lithe does not handle this request.";
/// The CLI refuses to skip permissions as root and where a policy forbids it.
const NO_BYPASS: &str =
    "Claude Code does not allow bypassing permissions here, so it asks as configured.";
/// Why the prompt of a session nobody watches fails then.
const NO_BYPASS_UNATTENDED: &str =
    "Claude Code does not allow bypassing permissions here, so it cannot work unattended.";
/// What the user is told when a setting was not changed.
const NOT_CHANGED: &str = "Claude Code did not change this setting.";

impl Effects {
    fn notice(&mut self, level: &str, text: &str, code: &str) {
        self.event(json!({ "kind": "notice", "level": level, "text": text, "code": code }));
    }
}

/// A control request Lithe sent, by what its answer means.
#[derive(Debug, Clone, PartialEq)]
enum Call {
    Initialize,
    Interrupt,
    /// `get_settings`, asked after `initialize` or a change.
    Settings,
    /// The user's pick of `value` for `option`.
    Change {
        option: &'static str,
        value: String,
    },
    /// The mode the user wants new sessions to open in.
    Open(&'static str),
}

/// A permission request the CLI waits on.
#[derive(Clone)]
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
    questions: BTreeMap<String, Pending>,
    requests: u64,
    messages: u64,
    windows: BTreeMap<String, Value>,
    /// Control requests waiting for an answer, by request number.
    calls: BTreeMap<u64, Call>,
    settings: Settings,
    /// The last settings reported, to report only changes.
    reported_settings: Option<Value>,
    /// Core takes a shell call's command apart from its title.
    tool_commands: bool,
    catalog: Catalog,
    skill_names: BTreeSet<String>,
    /// Nobody is there to answer the CLI's permission requests.
    unattended: bool,
    /// The prompt of an unattended session, until the CLI takes its mode.
    waiting: Option<Value>,
    /// The CLI refused the mode of an unattended session, and no prompt
    /// failed for it yet.
    refused: bool,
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

/// The command line of a shell call, when Core takes it apart from the
/// title: Claude Code's `description` of the command, or the command itself,
/// becomes the title.
fn tool_command(name: &str, input: &Value) -> Option<(String, String)> {
    if tool_kind(name) != "execute" {
        return None;
    }
    let command =
        string(input, "command").filter(|c| !c.trim().is_empty() && c.len() <= MAX_TEXT)?;
    let title = string(input, "description")
        .map(one_line)
        .filter(|d| !d.is_empty())
        .unwrap_or_else(|| one_line(command));
    Some((label(&title, MAX_TITLE)?, command.to_string()))
}

/// What a `tool_use` block shows of its call, in the `toolCall` event's
/// fields: its kind, title and the files it works on. With `commands` (Core
/// said `toolCommands`), a shell call carries its command line apart and its
/// title says what the command is for. A live session and a recorded one show
/// a call alike.
pub fn tool_use_details(name: &str, input: &Value, commands: bool) -> Map<String, Value> {
    let mut details = Map::new();
    details.insert("toolKind".into(), tool_kind(name).into());
    if let Some((title, command)) = tool_command(name, input).filter(|_| commands) {
        details.insert("title".into(), title.into());
        details.insert("command".into(), command.into());
    } else if let Some(title) = tool_title(name, input) {
        details.insert("title".into(), title.into());
    }
    let locations = locations(name, input);
    if !locations.is_empty() {
        details.insert("locations".into(), locations.into());
    }
    details
}

/// A `tool_result` block's status and the tail of its output.
pub fn tool_result_details(block: &Value) -> (&'static str, String) {
    let status = if block["is_error"] == true {
        "failed"
    } else {
        "completed"
    };
    (
        status,
        tail(&tool_output(&block["content"]), MAX_OUTPUT).to_string(),
    )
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
    /// A translator for a session whose `didStart` said whether Core takes
    /// `command` on shell calls.
    pub fn new(tool_commands: bool) -> Self {
        Self {
            tool_commands,
            ..Self::default()
        }
    }

    pub fn with_composer_items(mut self, enabled: bool) -> Self {
        self.catalog.enabled = enabled;
        self
    }

    /// The control request that opens a stream-json session, written once
    /// before the first prompt. Its answer lists the models.
    pub fn initialize(&mut self) -> String {
        self.control(Call::Initialize, json!({ "subtype": "initialize" }))
            .to_string()
    }

    /// Opens the session in the mode the user wants new ones in. The CLI takes
    /// its input in order, so this goes before the first prompt.
    pub fn open(&mut self, opening: Opening) -> Effects {
        let mut effects = Effects::default();
        self.settings.named = opening.setting_access;
        self.unattended = opening.unattended;
        let mode = match opening.permissions {
            Some(Permissions::Auto) => settings::AUTO,
            Some(Permissions::Full) => settings::BYPASS,
            None => return effects,
        };
        let request = self.control(
            Call::Open(mode),
            json!({ "subtype": "set_permission_mode", "mode": mode }),
        );
        effects.write(request);
        effects
    }

    fn control(&mut self, call: Call, request: Value) -> Value {
        self.requests += 1;
        if self.calls.len() >= MAX_CALLS {
            self.calls.pop_first();
        }
        self.calls.insert(self.requests, call);
        json!({ "type": "control_request", "request_id": format!("lithe-{}", self.requests),
            "request": request })
    }

    /// The user picked `value` for setting `option`. A value Lithe did not
    /// offer is not sent; the user is told and shown the settings in force.
    pub fn set_setting(&mut self, option: &str, value: &str) -> Effects {
        let mut effects = Effects::default();
        let (option, request) = match option {
            settings::MODEL => (
                settings::MODEL,
                json!({ "subtype": "set_model", "model": value }),
            ),
            settings::EFFORT => (
                settings::EFFORT,
                json!({ "subtype": "apply_flag_settings", "settings": { "effortLevel": value } }),
            ),
            settings::MODE => (
                settings::MODE,
                json!({ "subtype": "set_permission_mode", "mode": value }),
            ),
            _ => return effects,
        };
        if !self.settings.offers(option, value) {
            effects.notice("warning", NOT_CHANGED, "claude.settingNotOffered");
            self.report_settings(&mut effects, true);
            return effects;
        }
        let change = self.control(
            Call::Change {
                option,
                value: value.to_string(),
            },
            request,
        );
        effects.write(change);
        effects
    }

    /// Reports the settings when they changed, or always when `force`, so a
    /// pick that did not go through shows the value still in force.
    fn report_settings(&mut self, effects: &mut Effects, force: bool) {
        let Some(event) = self.settings.event() else {
            return;
        };
        if force || self.reported_settings.as_ref() != Some(&event) {
            self.reported_settings = Some(event.clone());
            effects.event(event);
        }
    }

    fn read_settings(&mut self, effects: &mut Effects) {
        let read = self.control(Call::Settings, json!({ "subtype": "get_settings" }));
        effects.write(read);
    }

    /// The CLI answered a control request Lithe sent.
    fn control_answer(&mut self, response: &Value, effects: &mut Effects) {
        let Some(call) = string(response, "request_id")
            .and_then(|id| id.strip_prefix("lithe-"))
            .and_then(|number| number.parse::<u64>().ok())
            .and_then(|number| self.calls.remove(&number))
        else {
            return;
        };
        let answer = (response["subtype"] == "success").then(|| &response["response"]);
        match (call, answer) {
            (Call::Initialize, Some(answer)) => {
                self.commands(&answer["commands"], false, effects);
                self.settings.initialized(answer);
                self.report_settings(effects, false);
                self.read_settings(effects);
            }
            (Call::Settings, Some(answer)) => {
                self.settings.applied(answer);
                self.report_settings(effects, false);
            }
            (Call::Change { option, value }, Some(answer)) => {
                if option == settings::MODE {
                    let mode = string(answer, "mode").unwrap_or(&value);
                    self.settings.moved_to(mode);
                    self.report_settings(effects, false);
                } else {
                    if option == settings::MODEL {
                        self.settings.chose_model(&value);
                    }
                    self.read_settings(effects);
                }
            }
            (Call::Open(mode), Some(answer)) => {
                self.settings
                    .moved_to(string(answer, "mode").unwrap_or(mode));
                self.report_settings(effects, false);
                if let Some(prompt) = self.waiting.take() {
                    effects.write(prompt);
                }
            }
            (Call::Open(_), None) if self.unattended => match self.turn {
                Some(turn) => {
                    let failed = self.refuse_prompt(turn, NO_BYPASS_UNATTENDED);
                    effects.events.extend(failed.events);
                }
                None => self.refused = true,
            },
            // Not every account and model has the auto mode; the session then
            // asks as configured, which the mode it shows says.
            (Call::Open(mode), None) => {
                if mode == settings::BYPASS {
                    effects.notice("warning", NO_BYPASS, "claude.bypassRefused");
                }
            }
            (Call::Change { .. }, None) => {
                effects.notice("warning", NOT_CHANGED, "claude.settingRefused");
                self.report_settings(effects, true);
            }
            // Without the models or the settings in force there is less to
            // pick from; the session runs on as configured.
            (Call::Initialize | Call::Settings | Call::Interrupt, _) => {}
        }
    }

    /// The user's prompt starts `turn`.
    pub fn prompt(&mut self, turn: u64, text: &str) -> Effects {
        self.prompt_images(turn, text, &[])
    }

    /// The user's prompt with images starts `turn`. Each image is its media
    /// type and its bytes in base64; the images come before the text, as
    /// the Messages API advises.
    pub fn prompt_images(&mut self, turn: u64, text: &str, images: &[(String, String)]) -> Effects {
        if std::mem::take(&mut self.refused) {
            return self.refuse_prompt(turn, NO_BYPASS_UNATTENDED);
        }
        self.end_turn();
        self.turn = Some(turn);
        let mut content: Vec<Value> = images
            .iter()
            .map(|(media_type, data)| {
                json!({ "type": "image",
                    "source": { "type": "base64", "media_type": media_type, "data": data } })
            })
            .collect();
        // A prompt of images alone has no text block.
        if !text.is_empty() || images.is_empty() {
            content.push(json!({ "type": "text", "text": text }));
        }
        let mut effects = Effects::default();
        let prompt = json!({ "type": "user",
            "message": { "role": "user", "content": content },
            "parent_tool_use_id": null, "session_id": "" });
        let opens = |call: &Call| matches!(call, Call::Open(_));
        if self.unattended && self.calls.values().any(opens) {
            self.waiting = Some(prompt);
        } else {
            effects.write(prompt);
        }
        effects
    }

    /// `turn` cannot be sent to the CLI; it ends as failed with `message`.
    pub fn refuse_prompt(&mut self, turn: u64, message: &str) -> Effects {
        self.end_turn();
        let mut effects = Effects::default();
        effects.event(
            json!({ "kind": "turnEnded", "turn": turn, "reason": "failed",
            "message": message }),
        );
        effects
    }

    /// The user cancelled `turn`; the CLI stops and ends it with a result.
    pub fn cancel(&mut self, turn: u64) -> Effects {
        let mut effects = Effects::default();
        if self.turn == Some(turn) && self.waiting.is_some() {
            // The CLI does not know of the prompt yet.
            self.end_turn();
            effects.event(json!({ "kind": "turnEnded", "turn": turn, "reason": "cancelled" }));
        } else if self.turn == Some(turn) && !self.cancelling {
            self.cancelling = true;
            let interrupt = self.control(Call::Interrupt, json!({ "subtype": "interrupt" }));
            effects.write(interrupt);
        }
        effects
    }

    /// AskUserQuestion is answered through updatedInput, never as a new user turn.
    pub fn question_delivered(&mut self, request: &str) {
        self.questions.remove(request);
    }

    pub fn answer_question(
        &mut self,
        turn: u64,
        request: &str,
        answers: &[lithe_plugin_sdk::AgentQuestionAnswer],
        cancelled: bool,
    ) -> Effects {
        let mut effects = Effects::default();
        let Some(mut pending) = self
            .questions
            .get(request)
            .cloned()
            .filter(|_| self.turn == Some(turn))
        else {
            return effects;
        };
        if cancelled {
            effects.write(deny(&pending.request_id, pending.tool_use_id.as_deref()));
        } else {
            let mut values = Map::new();
            for answer in answers {
                let Some(q) = answer
                    .question
                    .strip_prefix("question-")
                    .and_then(|i| i.parse::<usize>().ok())
                    .and_then(|i| pending.input["questions"].get(i))
                else {
                    continue;
                };
                let mut selected = Vec::<String>::new();
                for id in &answer.options {
                    if let Some(label) = id
                        .strip_prefix("option-")
                        .and_then(|i| i.parse::<usize>().ok())
                        .and_then(|i| q["options"].get(i))
                        .and_then(|o| string(o, "label"))
                    {
                        selected.push(label.into());
                    }
                }
                if !answer.text.is_empty() {
                    selected.push(answer.text.clone());
                }
                if let Some(question) = string(q, "question") {
                    values.insert(question.into(), json!(selected.join(", ")));
                }
            }
            pending.input["answers"] = json!(values);
            let mut response = json!({"behavior":"allow","updatedInput":pending.input});
            if let Some(id) = &pending.tool_use_id {
                response["toolUseID"] = id.as_str().into();
            }
            effects.write(control_response(&pending.request_id, response));
        }
        effects
    }

    fn ask_questions(
        &mut self,
        turn: u64,
        request_id: &Value,
        tool: Option<&str>,
        input: Value,
        effects: &mut Effects,
    ) {
        let Some(questions) = input["questions"]
            .as_array()
            .filter(|qs| !qs.is_empty() && qs.len() <= 8)
        else {
            effects.write(deny(request_id, tool));
            return;
        };
        if self.questions.len() >= 8 {
            effects.write(deny(request_id, tool));
            return;
        }
        let shown: Vec<_> = questions.iter().enumerate().map(|(i,q)| {
            let options: Vec<_> = q["options"].as_array().into_iter().flatten().enumerate().map(|(i,o)|json!({"id":format!("option-{i}"),"label":o["label"],"description":string(o,"description").unwrap_or_default()})).collect();
            json!({"id":format!("question-{i}"),"title":q["header"],"text":q["question"],"options":options,"multiple":q["multiSelect"] == true,"allowText":true})
        }).collect();
        self.permissions += 1;
        let request = format!("q{}", self.permissions);
        self.questions.insert(
            request.clone(),
            Pending {
                request_id: request_id.clone(),
                tool_use_id: tool.map(str::to_string),
                input,
                suggestions: None,
            },
        );
        effects.event(
            json!({"kind":"questionRequested","turn":turn,"request":request,"questions":shown}),
        );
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
        if event["kind"] == "questionRequested" {
            if let Some(pending) = string(event, "request").and_then(|id| self.questions.remove(id))
            {
                effects.write(deny(&pending.request_id, pending.tool_use_id.as_deref()));
            }
        }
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
        self.waiting = None;
        self.cancelling = false;
        self.message = None;
        self.streamed.clear();
        self.blocks = None;
        self.tools.clear();
        self.plans.clear();
        self.pending.clear();
        self.questions.clear();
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
            Some("system") if message["subtype"] == "commands_changed" && !is_subagent(message) => {
                if message["session_id"].as_str()
                    == self
                        .reported
                        .as_ref()
                        .and_then(|event| event["agentSessionID"].as_str())
                {
                    self.commands(&message["commands"], true, effects);
                }
            }
            Some("system") if message["subtype"] == "status" => {
                if let Some(mode) = string(message, "permissionMode") {
                    self.settings.moved_to(mode);
                    self.report_settings(effects, false);
                }
            }
            Some("control_response") => self.control_answer(&message["response"], effects),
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
                let withdrawn: Vec<_> = self
                    .questions
                    .iter()
                    .filter(|(_, p)| &p.request_id == id)
                    .map(|(id, _)| id.clone())
                    .collect();
                for request in withdrawn {
                    self.questions.remove(&request);
                    if let Some(turn) = self.turn {
                        effects
                            .event(json!({"kind":"questionClosed","turn":turn,"request":request}));
                    }
                }
            }
            _ => {}
        }
    }

    fn init(&mut self, message: &Value, effects: &mut Effects) {
        if is_subagent(message) {
            return;
        }
        let Some(id) = string(message, "session_id").filter(|id| valid_label(id)) else {
            return;
        };
        let mut event = json!({ "kind": "session", "agentSessionID": id });
        if let Some(model) = string(message, "model").filter(|model| valid_label(model)) {
            event["model"] = model.into();
            self.settings.started_with(model);
        }
        if let Some(mode) = string(message, "permissionMode") {
            self.settings.moved_to(mode);
        }
        if let Some(version) =
            string(message, "claude_code_version").filter(|version| valid_label(version))
        {
            event["agentVersion"] = version.into();
        }
        if self.reported.as_ref() != Some(&event) {
            if self.reported.is_none() {
                effects.event(
                    json!({"kind":"interactionCapabilities","steering":false,"questions":true}),
                );
            }
            self.reported = Some(event.clone());
            effects.event(event);
        }
        self.report_settings(effects, false);
        if self.catalog.enabled {
            if let Some(skills) = message["skills"].as_array() {
                self.skill_names = skills
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect();
                self.catalog.replace(
                    "skills",
                    self.skill_names
                        .iter()
                        .filter_map(|name| {
                            composer::item(AgentComposerKind::Skill, name, name, None, None, None)
                        })
                        .collect(),
                );
            }
            self.mcp_servers(&message["mcp_servers"]);
            self.commands(&message["slash_commands"], false, effects);
            self.report_catalog(effects);
        }
    }

    fn report_catalog(&mut self, effects: &mut Effects) {
        if let Some(event) = self.catalog.event() {
            effects.event(event);
        }
    }

    /// The initialize response and commands_changed use SlashCommand rows;
    /// system/init uses plain slash_commands names. Neither implies a skill.
    fn commands(&mut self, commands: &Value, refresh: bool, effects: &mut Effects) {
        if !self.catalog.enabled {
            return;
        }
        let Some(commands) = commands.as_array() else {
            return;
        };
        let items: Vec<_> = commands
            .iter()
            .filter_map(|command| {
                let name = command.as_str().or_else(|| string(command, "name"))?;
                composer::item(
                    AgentComposerKind::Command,
                    name,
                    name,
                    string(command, "description"),
                    string(command, "argumentHint"),
                    (command["builtin"] == true).then_some("builtin"),
                )
            })
            .collect();
        if refresh {
            self.skill_names
                .retain(|name| items.iter().any(|item| &item.name == name));
            self.catalog.replace(
                "skills",
                self.skill_names
                    .iter()
                    .filter_map(|name| {
                        composer::item(AgentComposerKind::Skill, name, name, None, None, None)
                    })
                    .collect(),
            );
        }
        self.catalog.replace("commands", items);
        self.report_catalog(effects);
    }

    fn mcp_servers(&mut self, servers: &Value) {
        if !self.catalog.enabled {
            return;
        }
        let Some(servers) = servers.as_array() else {
            return;
        };
        self.catalog.replace(
            "mcp",
            servers
                .iter()
                .filter_map(|server| {
                    if server["status"] == "disabled" {
                        return None;
                    }
                    let name = string(server, "name")?;
                    composer::item(
                        AgentComposerKind::Mcp,
                        name,
                        name,
                        None,
                        None,
                        string(server, "source"),
                    )
                })
                .collect(),
        );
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
            "status": "pending" });
        event
            .as_object_mut()
            .expect("an object")
            .extend(tool_use_details(name, input, self.tool_commands));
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
            let (status, output) = tool_result_details(block);
            let mut event =
                json!({ "kind": "toolCall", "turn": turn, "toolCallID": id, "status": status });
            if !output.is_empty() {
                event["output"] = output.into();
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
        if tool == "AskUserQuestion" {
            self.ask_questions(turn, request_id, tool_use_id, input, effects);
            return;
        }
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

    #[test]
    fn composer_init_and_runtime_commands_come_from_stream_json() {
        let mut translator = Translator::new(false).with_composer_items(true);
        let init = json!({ "type": "system", "subtype": "init", "session_id": "s1",
            "slash_commands": ["compact", "review", "bad name"], "skills": ["review"],
            "mcp_servers": [{ "name": "docs", "status": "connected", "source": "project" },
                { "name": "off", "status": "disabled" }] });
        let effects = translator.output(&[init.to_string()]);
        let catalog = effects
            .events
            .iter()
            .find(|event| event["kind"] == "composerItems")
            .unwrap();
        let items = catalog["items"].as_array().unwrap();
        assert_eq!(items.len(), 4);
        assert!(items
            .iter()
            .any(|item| item["kind"] == "skill" && item["name"] == "review"));
        assert!(items
            .iter()
            .any(|item| item["kind"] == "command" && item["name"] == "compact"));
        assert!(items
            .iter()
            .any(|item| item["kind"] == "mcp" && item["name"] == "docs"));
        assert!(effects.writes.is_empty());
        let changed = json!({ "type": "system", "subtype": "commands_changed", "session_id": "s1",
            "commands": [{ "name": "fresh", "description": "Fresh command", "argumentHint": "<path>" }] });
        let effects = translator.output(&[changed.to_string()]);
        let items = effects.events[0]["items"].as_array().unwrap();
        assert_eq!(items.len(), 2);
        assert!(items
            .iter()
            .any(|item| item["name"] == "fresh" && item["argumentHint"] == "<path>"));
        assert!(!items.iter().any(|item| item["kind"] == "skill"));
        let duplicate = translator.output(&[changed.to_string()]);
        assert!(duplicate.events.is_empty());
        let mut changed = changed;
        changed["session_id"] = "other".into();
        let foreign = translator.output(&[changed.to_string()]);
        assert!(foreign.events.is_empty());
    }

    #[test]
    fn composer_false_or_omitted_keeps_older_hosts_compatible() {
        for mut translator in [
            Translator::new(false),
            Translator::new(false).with_composer_items(false),
        ] {
            let effects = translator.output(&[json!({ "type": "system", "subtype": "init",
                "session_id": "s1", "slash_commands": ["compact"], "skills": ["review"],
                "mcp_servers": [{ "name": "docs", "status": "connected" }] })
            .to_string()]);
            assert!(!effects
                .events
                .iter()
                .any(|event| event["kind"] == "composerItems"));
            assert!(effects.writes.is_empty());
        }
    }

    #[test]
    fn structured_questions_return_labels_in_updated_input_and_can_be_cancelled() {
        let mut translator = Translator::default();
        translator.prompt(1, "go");
        let asked = translator.output(&lines(&[json!({"type":"control_request","request_id":"r-question","request":{
            "subtype":"can_use_tool","tool_name":"AskUserQuestion","tool_use_id":"toolu_q","input":{"questions":[
                {"header":"Scope","question":"Which files?","multiSelect":true,"options":[{"label":"Source"},{"label":"Tests"}]}
            ]}}})]));
        assert_eq!(asked.events[0]["kind"], "questionRequested");
        assert_eq!(asked.events[0]["questions"][0]["multiple"], true);
        assert_eq!(
            asked.events[0]["questions"][0]["options"][0]["description"],
            ""
        );
        let request = asked.events[0]["request"].as_str().unwrap();
        let answers = [lithe_plugin_sdk::AgentQuestionAnswer {
            question: "question-0".into(),
            options: vec!["option-0".into(), "option-1".into()],
            text: "include fixtures".into(),
        }];
        let effects = translator.answer_question(1, request, &answers, false);
        let frames = written(&effects);
        let response = &frames[0]["response"];
        assert_eq!(response["request_id"], "r-question");
        assert_eq!(
            response["response"]["updatedInput"]["answers"]["Which files?"],
            "Source, Tests, include fixtures"
        );
        assert_eq!(response["response"]["toolUseID"], "toolu_q");
        assert!(!translator
            .answer_question(1, request, &answers, false)
            .writes
            .is_empty());
        let denied = translator.answer_question(1, request, &[], true);
        assert_eq!(
            written(&denied)[0]["response"]["response"]["behavior"],
            "deny"
        );
        translator.question_delivered(request);
        assert!(translator
            .answer_question(1, request, &answers, false)
            .writes
            .is_empty());
    }

    #[test]
    fn images_go_before_the_text_and_a_refused_prompt_fails_its_turn() {
        let mut translator = Translator::default();
        let images = [
            ("image/png".to_string(), "iVBORw0K".to_string()),
            ("image/jpeg".to_string(), "/9j/4AAQ".to_string()),
        ];
        let sent = written(&translator.prompt_images(1, "what is this", &images));
        assert_eq!(
            sent[0]["message"]["content"],
            json!([
                { "type": "image", "source": { "type": "base64", "media_type": "image/png",
                    "data": "iVBORw0K" } },
                { "type": "image", "source": { "type": "base64", "media_type": "image/jpeg",
                    "data": "/9j/4AAQ" } },
                { "type": "text", "text": "what is this" },
            ])
        );

        // Images alone send no empty text block.
        let sent = written(&translator.prompt_images(2, "", &images[..1]));
        assert_eq!(
            sent[0]["message"]["content"].as_array().map(Vec::len),
            Some(1)
        );

        let refused = translator.refuse_prompt(3, "too big");
        assert!(refused.writes.is_empty());
        assert_eq!(
            refused.events,
            vec![
                json!({ "kind": "turnEnded", "turn": 3, "reason": "failed", "message": "too big" })
            ]
        );
    }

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

    fn answer(id: &str, response: Value) -> Value {
        json!({ "type": "control_response", "response": {
            "subtype": "success", "request_id": id, "response": response } })
    }

    /// `initialize`'s answer, with the account it also carries.
    fn initialized() -> Value {
        json!({ "account": { "email": "someone@example.com" },
            "current_permission_mode": "default",
            "models": [
                { "value": "default", "displayName": "Default (recommended)",
                  "resolvedModel": "claude-opus-5-5", "supportsEffort": true,
                  "supportedEffortLevels": ["low", "medium", "high", "xhigh", "max"] },
                { "value": "sonnet", "displayName": "Sonnet", "resolvedModel": "claude-sonnet-5-5",
                  "supportsEffort": true, "supportedEffortLevels": ["low", "medium", "high"] }
            ] })
    }

    /// A translator whose `initialize` and `get_settings` were answered:
    /// Opus by default at high effort, in the default mode.
    fn with_settings() -> Translator {
        let mut translator = Translator::default();
        translator.initialize();
        translator.output(&lines(&[answer("lithe-1", initialized())]));
        translator.output(&lines(&[answer(
            "lithe-2",
            json!({ "applied": { "model": "claude-opus-5-5", "effort": "high" } }),
        )]));
        translator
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
            vec![
                json!({"kind":"interactionCapabilities","steering":false,"questions":true}),
                json!({ "kind": "session", "agentSessionID": "s-1",
                "model": "claude-opus-5-5", "agentVersion": "2.9.0" })
            ]
        );
        assert!(translator.output(&lines(&[line])).events.is_empty());
    }

    #[test]
    fn settings_are_read_after_initialize_and_a_pick_is_read_back() {
        let mut translator = Translator::default();
        translator.initialize();
        let effects = translator.output(&lines(&[answer("lithe-1", initialized())]));
        // The mode is known at once, the model and effort once get_settings
        // answers.
        assert_eq!(effects.events.len(), 1);
        assert_eq!(effects.events[0]["configOptions"][0]["id"], "mode");
        let read = &written(&effects)[0];
        assert_eq!(read["request_id"], "lithe-2");
        assert_eq!(read["request"], json!({ "subtype": "get_settings" }));

        let effects = translator.output(&lines(&[answer(
            "lithe-2",
            json!({ "applied": { "model": "claude-opus-5-5", "effort": "xhigh" },
                "effective": { "env": { "TOKEN": "secret" } } }),
        )]));
        let event = &effects.events[0];
        assert_eq!(event["configOptions"][0]["currentValue"], "default");
        assert_eq!(event["configOptions"][1]["currentValue"], "xhigh");
        let text = event.to_string();
        assert!(
            !text.contains("secret") && !text.contains("example.com"),
            "{text}"
        );

        // The user picks Sonnet: set_model, then get_settings once answered.
        let effects = translator.set_setting("model", "sonnet");
        assert_eq!(
            written(&effects)[0]["request"],
            json!({ "subtype": "set_model", "model": "sonnet" })
        );
        assert!(effects.events.is_empty());
        let effects = translator.output(&lines(&[answer(
            "lithe-3",
            json!({ "model": "claude-sonnet-5-5" }),
        )]));
        assert_eq!(written(&effects)[0]["request"]["subtype"], "get_settings");
        let effects = translator.output(&lines(&[answer(
            "lithe-4",
            json!({ "applied": { "model": "claude-sonnet-5-5", "effort": "high" } }),
        )]));
        let settings = &effects.events[0]["configOptions"];
        assert_eq!(settings[0]["currentValue"], "sonnet");
        assert_eq!(settings[1]["options"].as_array().map(Vec::len), Some(3));

        // An effort goes as flag settings, a mode as its own request.
        let effects = translator.set_setting("effort", "low");
        assert_eq!(
            written(&effects)[0]["request"],
            json!({ "subtype": "apply_flag_settings", "settings": { "effortLevel": "low" } })
        );
        let effects = translator.set_setting("mode", "plan");
        assert_eq!(
            written(&effects)[0]["request"],
            json!({ "subtype": "set_permission_mode", "mode": "plan" })
        );
        // Answered out of order: the mode first, reported at once.
        let effects = translator.output(&lines(&[answer("lithe-6", json!({ "mode": "plan" }))]));
        assert_eq!(
            effects.events[0]["configOptions"][2]["currentValue"],
            "plan"
        );
        assert!(effects.writes.is_empty());
        let effects = translator.output(&lines(&[answer("lithe-5", json!({}))]));
        assert_eq!(written(&effects)[0]["request"]["subtype"], "get_settings");
    }

    #[test]
    fn a_session_opens_in_the_mode_the_user_wants() {
        let open = |permissions: &str| {
            let mut translator = Translator::default();
            translator.initialize();
            let effects = translator.open(Opening::of(&json!({ "permissions": permissions })));
            (translator, written(&effects))
        };
        assert!(open("").1.is_empty(), "as the CLI is configured");
        let (mut translator, sent) = open("auto");
        assert_eq!(
            sent[0]["request"],
            json!({ "subtype": "set_permission_mode", "mode": "auto" })
        );
        translator.output(&lines(&[answer("lithe-1", initialized())]));
        let effects = translator.output(&lines(&[answer("lithe-2", json!({ "mode": "auto" }))]));
        assert_eq!(
            effects.events[0]["configOptions"][0]["currentValue"],
            "auto"
        );

        for (permissions, code) in [("auto", None), ("full", Some("claude.bypassRefused"))] {
            let (mut translator, _) = open(permissions);
            let effects = translator.output(&lines(&[json!({ "type": "control_response",
                "response": { "subtype": "error", "request_id": "lithe-2", "error": "no" } })]));
            let told = effects
                .events
                .first()
                .and_then(|event| event["code"].as_str());
            assert_eq!(told, code, "{permissions}");
        }
    }

    #[test]
    fn an_unattended_session_fails_its_prompt_rather_than_ask() {
        let open = || {
            let mut translator = Translator::default();
            translator.initialize();
            translator.open(Opening::of(&json!({ "unattended": true })));
            translator
        };
        let refusal = || {
            lines(&[json!({ "type": "control_response",
                "response": { "subtype": "error", "request_id": "lithe-2", "error": "no" } })])
        };
        let failed = json!({ "kind": "turnEnded", "turn": 1, "reason": "failed",
            "message": NO_BYPASS_UNATTENDED });

        // The prompt waits for the mode.
        let mut translator = open();
        assert_eq!(translator.prompt(1, "go"), Effects::default());
        let effects = translator.output(&refusal());
        assert_eq!(effects.events, std::slice::from_ref(&failed));
        assert!(effects.writes.is_empty(), "the CLI never sees the prompt");

        // Refused before the prompt comes; the user may go on after that.
        let mut translator = open();
        assert!(translator.output(&refusal()).events.is_empty());
        assert_eq!(translator.prompt(1, "go").events, [failed]);
        assert_eq!(translator.prompt(2, "go").writes.len(), 1);

        let mut translator = open();
        translator.prompt(1, "go");
        let taken = lines(&[answer("lithe-2", json!({ "mode": "bypassPermissions" }))]);
        assert_eq!(written(&translator.output(&taken))[0]["type"], "user");

        let mut translator = open();
        translator.prompt(1, "go");
        assert_eq!(translator.cancel(1).events[0]["reason"], "cancelled");
        assert!(translator.output(&taken).writes.is_empty());
    }

    #[test]
    fn a_pick_not_offered_or_refused_shows_the_settings_in_force() {
        let mut translator = with_settings();

        // A value Lithe did not offer is not sent.
        let effects = translator.set_setting("effort", "bogus");
        assert!(effects.writes.is_empty());
        assert_eq!(effects.events[0]["kind"], "notice");
        assert_eq!(effects.events[0]["code"], "claude.settingNotOffered");
        assert_eq!(
            effects.events[1]["configOptions"][1]["currentValue"],
            "high"
        );
        assert_eq!(translator.set_setting("other", "x"), Effects::default());

        // The CLI refuses a pick: the same, with the settings unchanged.
        let effects = translator.set_setting("model", "sonnet");
        let id = written(&effects)[0]["request_id"].clone();
        let effects = translator.output(&lines(&[json!({ "type": "control_response",
            "response": { "subtype": "error", "request_id": id, "error": "Model not found" } })]));
        assert!(effects.writes.is_empty());
        assert_eq!(effects.events[0]["code"], "claude.settingRefused");
        assert_eq!(
            effects.events[1]["configOptions"][0]["currentValue"],
            "default"
        );

        // The CLI leaving plan mode by itself is reported.
        let effects = translator.output(&lines(&[json!({ "type": "system",
            "subtype": "status", "permissionMode": "acceptEdits", "session_id": "s-1" })]));
        assert_eq!(
            effects.events[0]["configOptions"][2]["currentValue"],
            "acceptEdits"
        );
        // An answer to no request of Lithe's changes nothing.
        for stray in [answer("lithe-99", json!({})), answer("other-1", json!({}))] {
            assert_eq!(translator.output(&lines(&[stray])), Effects::default());
        }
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
        // Only when Core takes it does a shell call carry its command apart,
        // titled by Claude Code's description or else by the command.
        let input = json!({ "command": "ls\n-la", "description": "List the files" });
        assert_eq!(
            Value::Object(tool_use_details("Bash", &input, true)),
            json!({ "toolKind": "execute", "title": "List the files", "command": "ls\n-la" })
        );
        assert_eq!(
            Value::Object(tool_use_details("Bash", &input, false)),
            json!({ "toolKind": "execute", "title": "Bash(ls -la)" })
        );
        assert_eq!(
            Value::Object(tool_use_details(
                "Bash",
                &json!({ "command": "make" }),
                true
            )),
            json!({ "toolKind": "execute", "title": "make", "command": "make" })
        );
        assert_eq!(
            Value::Object(tool_use_details("Bash", &json!({ "command": " " }), true)),
            json!({ "toolKind": "execute", "title": "Bash" })
        );
        assert_eq!(
            Value::Object(tool_use_details(
                "Read",
                &json!({ "file_path": "/w/a" }),
                true
            )),
            json!({ "toolKind": "read", "title": "Read(/w/a)", "locations": [{ "path": "/w/a" }] })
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
