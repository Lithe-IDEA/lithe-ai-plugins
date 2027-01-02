//! Codex's app-server protocol as Lithe session events.
//!
//! The translator holds no handle: every method takes the server's output
//! lines or a user action and answers [`Effects`], the lines to write to the
//! server's standard input and the session events to report. `session.rs`
//! sends them.
//!
//! The protocol is JSON-RPC without the `jsonrpc` field, one message per
//! line. A session opens with `initialize`, the `initialized` notification
//! and `thread/start` or `thread/resume`; a prompt that comes before the
//! thread is ready waits for it. Each prompt is one `turn/start`, and a
//! cancel is `turn/interrupt` once Codex has named the turn. The models come
//! from `model/list` and the permissions profiles from
//! `permissionProfile/list`; the model, reasoning effort, profile and
//! approvals reviewer the user picks go with the next `turn/start` (see
//! `settings.rs`). Picking a profile for a turn is part of Codex's
//! experimental API, which `initialize` opts into.
//!
//! Only the session's own thread is shown: subagents run in threads of their
//! own, whose notifications carry another thread ID and are skipped. Text and
//! reasoning summaries arrive as deltas; the completed item that follows
//! repeats them, so an item that streamed is not shown twice. Approval
//! prompts are server requests, answered when the user decides.

use std::collections::{BTreeMap, HashSet};

use lithe_plugin_sdk::{AgentComposerKind, AgentReference};
use serde_json::{json, Value};

use crate::composer::{self, Catalog};
use crate::opening::{Opening, Permissions};
use crate::outbox::Effects;
use crate::settings::{self, Access, Model, Profile};
use crate::text::{head, label, one_line, tail};
use crate::usage::{self, Counts};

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
/// Entries of one plan.
const MAX_PLAN: usize = 256;
/// Rate-limit windows of one report.
const MAX_WINDOWS: usize = 8;

/// JSON-RPC's code for a method the receiver does not serve.
const METHOD_NOT_FOUND: i64 = -32601;
/// What Codex is told about a request Lithe does not serve.
const UNSUPPORTED: &str = "Lithe does not handle this request.";

/// Notifications Lithe does not show, which Codex then does not send: live
/// command and patch output (the completed item has it), raw reasoning (the
/// summary is shown), the turn's whole diff and realtime audio.
const OPT_OUT: &[&str] = &[
    "item/commandExecution/outputDelta",
    "item/commandExecution/terminalInteraction",
    "item/fileChange/outputDelta",
    "item/fileChange/patchUpdated",
    "command/exec/outputDelta",
    "process/outputDelta",
    "turn/diff/updated",
    "item/reasoning/textDelta",
    "thread/realtime/outputAudio/delta",
];

impl Effects {
    fn notice(&mut self, level: &str, text: &str, code: &str) {
        let text = head(text.trim(), MAX_TEXT);
        if !text.is_empty() {
            self.event(json!({ "kind": "notice", "level": level, "text": text, "code": code }));
        }
    }
}

/// What a request Lithe sent was for.
enum Call {
    Initialize,
    Thread,
    Turn(u64),
    Steer(u64, String),
    Interrupt,
    /// A page of `model/list`; the number of pages read before it.
    Models(usize),
    /// A page of `permissionProfile/list`; the number of pages read before
    /// it.
    Profiles(usize),
    Skills,
    Mcp(usize),
}

/// How an approval is answered.
enum Approval {
    /// `{decision}`: a command or a file change.
    Decision,
    /// `{permissions, scope}`: the permissions asked for, granted or not.
    Permissions(Value),
}

/// An approval Codex waits on.
struct Pending {
    request_id: Value,
    approval: Approval,
}

/// One native session's translation state.
pub struct Translator {
    cwd: String,
    /// Core takes a shell call's command apart from its title.
    tool_commands: bool,
    catalog: Catalog,
    skill_inputs: BTreeMap<String, (String, String)>,
    mcp_listing: Vec<lithe_plugin_sdk::AgentComposerItem>,
    skills_pending: bool,
    mcp_pending: bool,
    skills_refresh: bool,
    mcp_refresh: bool,
    resume: Option<String>,
    /// The session's thread, once Codex started or resumed it.
    thread: Option<String>,
    /// Why the thread could not start; every prompt fails with it.
    broken: Option<String>,
    /// A prompt that came before the thread was ready, with the paths of its
    /// images.
    queued: Option<(u64, String, Vec<String>, Vec<AgentReference>)>,
    /// The turn Codex is working on.
    turn: Option<u64>,
    /// Codex's ID of that turn, once it named it.
    codex_turn: Option<String>,
    /// The user cancelled the turn.
    cancelling: bool,
    /// `turn/interrupt` was sent for it.
    interrupted: bool,
    /// The last error Codex reported for the turn.
    error: Option<String>,
    calls: BTreeMap<String, Call>,
    requests: u64,
    model: Option<String>,
    effort: Option<String>,
    version: Option<String>,
    /// The last session event, to report only changes.
    reported: Option<Value>,
    /// The models Codex listed, once every page was read.
    models: Option<Vec<Model>>,
    /// Pages read so far.
    listing: Vec<Model>,
    /// The model and effort the user picked, sent with each `turn/start`.
    chosen_model: Option<String>,
    chosen_effort: Option<String>,
    /// The profiles Codex listed and the thread's profile and reviewer, as
    /// Codex last reported them or the user picked them.
    access: Access,
    /// `permissionProfile/list` was asked for and has not answered every
    /// page yet.
    profiles_pending: bool,
    /// Profile pages read so far.
    profile_listing: Vec<Profile>,
    /// The profile and reviewer the user picked, sent with each
    /// `turn/start`.
    chosen_profile: Option<String>,
    chosen_reviewer: Option<String>,
    /// What the user wants new threads to do without asking, until the
    /// profiles are listed and it is chosen.
    opening: Option<Permissions>,
    /// Nobody is there to answer Codex's approval requests.
    unattended: bool,
    /// Codex does not allow the access of an unattended session, and no
    /// prompt failed for it yet.
    refused: bool,
    /// Lithe told Codex never to ask, which only full access does.
    never_asks: bool,
    /// The last settings reported, to report only changes.
    reported_settings: Option<Value>,
    /// Items whose text streamed this turn.
    streamed: HashSet<String>,
    /// Tool calls shown this turn, with their titles.
    tools: BTreeMap<String, Option<String>>,
    pending: BTreeMap<String, Pending>,
    permissions: u64,
    questions: BTreeMap<String, (Value, Value)>,
    windows: BTreeMap<String, Value>,
    plan_type: Option<String>,
    /// The thread's running token total.
    total: Option<Counts>,
    /// The total when the turn began.
    base: Option<Counts>,
    context_used: Option<u64>,
    context_window: Option<u64>,
}

fn valid_label(value: &str) -> bool {
    (1..=MAX_LABEL).contains(&value.len())
}

fn string<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn answer(id: &Value, result: Value) -> Value {
    json!({ "id": id, "result": result })
}

fn reject(id: &Value) -> Value {
    json!({ "id": id, "error": { "code": METHOD_NOT_FOUND, "message": UNSUPPORTED } })
}

/// The answer that denies an approval.
fn decline(pending: &Pending) -> Value {
    match pending.approval {
        Approval::Decision => answer(&pending.request_id, json!({ "decision": "decline" })),
        Approval::Permissions(_) => answer(&pending.request_id, json!({ "permissions": {} })),
    }
}

/// Why the prompt of a session nobody watches fails when Codex's requirements
/// forbid full access, or it lists no permissions.
const NOT_ALLOWED_UNATTENDED: &str =
    "Codex does not allow full access here, so it cannot work unattended.";

impl Translator {
    /// A session in `cwd`, resuming thread `resume` if given.
    pub fn new(cwd: &str, resume: Option<&str>) -> Self {
        Self {
            cwd: cwd.to_string(),
            tool_commands: false,
            catalog: Catalog::default(),
            skill_inputs: BTreeMap::new(),
            mcp_listing: Vec::new(),
            skills_pending: false,
            mcp_pending: false,
            skills_refresh: false,
            mcp_refresh: false,
            resume: resume.map(str::to_string),
            thread: None,
            broken: None,
            queued: None,
            turn: None,
            codex_turn: None,
            cancelling: false,
            interrupted: false,
            error: None,
            calls: BTreeMap::new(),
            requests: 0,
            model: None,
            effort: None,
            version: None,
            reported: None,
            models: None,
            listing: Vec::new(),
            chosen_model: None,
            chosen_effort: None,
            access: Access::default(),
            profiles_pending: false,
            profile_listing: Vec::new(),
            chosen_profile: None,
            chosen_reviewer: None,
            opening: None,
            unattended: false,
            refused: false,
            never_asks: false,
            reported_settings: None,
            streamed: HashSet::new(),
            tools: BTreeMap::new(),
            pending: BTreeMap::new(),
            permissions: 0,
            questions: BTreeMap::new(),
            windows: BTreeMap::new(),
            plan_type: None,
            total: None,
            base: None,
            context_used: None,
            context_window: None,
        }
    }

    /// Sends a shell call's `command` apart, as `didStart`'s `toolCommands`
    /// says Core takes it; older hosts reject the field.
    pub fn with_tool_commands(mut self, tool_commands: bool) -> Self {
        self.tool_commands = tool_commands;
        self
    }

    pub fn with_composer_items(mut self, enabled: bool) -> Self {
        self.catalog.enabled = enabled;
        self
    }

    pub fn with_opening(mut self, opening: Opening) -> Self {
        self.opening = opening.permissions;
        self.unattended = opening.unattended;
        self.access.named = opening.setting_access;
        self
    }

    fn request(&mut self, call: Call, method: &str, params: Value) -> Value {
        self.requests += 1;
        let id = format!("lithe-{}", self.requests);
        self.calls.insert(id.clone(), call);
        json!({ "id": id, "method": method, "params": params })
    }

    /// The `initialize` request, written once before anything else. Lithe
    /// names itself; Codex records the client of every session. The
    /// experimental API lets a turn name its permissions profile.
    pub fn initialize(&mut self) -> String {
        let params = json!({
            "clientInfo": { "name": "lithe", "title": "Lithe", "version": env!("CARGO_PKG_VERSION") },
            "capabilities": { "experimentalApi": true, "optOutNotificationMethods": OPT_OUT },
        });
        self.request(Call::Initialize, "initialize", params)
            .to_string()
    }

    /// The user's prompt starts `turn`.
    pub fn prompt(&mut self, turn: u64, text: &str) -> Effects {
        self.prompt_images(turn, text, Vec::new())
    }

    /// The user's prompt with the paths of its images starts `turn`. Codex
    /// reads each image itself (`localImage`), at any size; Core sends as
    /// images only files whose first bytes are of a type the manifest's
    /// `imageTypes` lists.
    pub fn prompt_images(&mut self, turn: u64, text: &str, images: Vec<String>) -> Effects {
        self.prompt_references(turn, text, images, Vec::new())
    }

    pub fn prompt_references(
        &mut self,
        turn: u64,
        text: &str,
        images: Vec<String>,
        references: Vec<AgentReference>,
    ) -> Effects {
        self.end_turn();
        self.turn = Some(turn);
        let mut effects = Effects::default();
        if let Some(message) = self.broken.clone() {
            self.fail(turn, Some(&message), &mut effects);
        } else if std::mem::take(&mut self.refused) {
            self.fail(turn, Some(NOT_ALLOWED_UNATTENDED), &mut effects);
        } else if self.thread.is_some() && !self.opens() {
            self.start_turn(turn, text, &images, &references, &mut effects);
        } else {
            self.queued = Some((turn, text.to_string(), images, references));
        }
        effects
    }

    fn start_turn(
        &mut self,
        turn: u64,
        text: &str,
        images: &[String],
        references: &[AgentReference],
        effects: &mut Effects,
    ) {
        let Some(thread) = self.thread.clone() else {
            return;
        };
        // A prompt of images alone has no text item.
        let mut input = Vec::with_capacity(images.len() + 1);
        if !text.is_empty() || images.is_empty() {
            input.push(json!({ "type": "text", "text": text, "text_elements": [] }));
        }
        input.extend(
            images
                .iter()
                .map(|path| json!({ "type": "localImage", "path": path })),
        );
        self.add_references(text, references, &mut input);
        let mut params = json!({ "threadId": thread, "input": input });
        if let Some(model) = &self.chosen_model {
            params["model"] = model.as_str().into();
        }
        if let Some(effort) = &self.chosen_effort {
            params["effort"] = effort.as_str().into();
        }
        if let Some(profile) = &self.chosen_profile {
            params["permissions"] = profile.as_str().into();
            let never = profile == settings::FULL_ACCESS;
            if never || self.never_asks {
                params["approvalPolicy"] = if never { "never" } else { "on-request" }.into();
            }
            self.never_asks = never;
        }
        if let Some(reviewer) = &self.chosen_reviewer {
            params["approvalsReviewer"] = reviewer.as_str().into();
        }
        let start = self.request(Call::Turn(turn), "turn/start", params);
        effects.write(start);
    }

    /// Supplements exactly the CLI turn the user saw, without resetting its state.
    pub fn steer(&mut self, turn: u64, input_id: &str, text: &str, images: Vec<String>) -> Effects {
        self.steer_references(turn, input_id, text, images, &[])
    }

    pub fn steer_references(
        &mut self,
        turn: u64,
        input_id: &str,
        text: &str,
        images: Vec<String>,
        references: &[AgentReference],
    ) -> Effects {
        let mut effects = Effects::default();
        let (Some(thread), Some(expected)) = (self.thread.clone(), self.codex_turn.clone()) else {
            effects.event(
                json!({"kind":"inputResolved", "turn":turn,"input":input_id,"accepted":false}),
            );
            return effects;
        };
        if self.turn != Some(turn) || self.cancelling {
            effects.event(
                json!({"kind":"inputResolved", "turn":turn,"input":input_id,"accepted":false}),
            );
            return effects;
        }
        let mut input = Vec::new();
        if !text.is_empty() {
            input.push(json!({"type":"text","text":text,"text_elements":[]}));
        }
        input.extend(
            images
                .iter()
                .map(|path| json!({"type":"localImage","path":path})),
        );
        self.add_references(text, references, &mut input);
        let call = self.request(
            Call::Steer(turn, input_id.into()),
            "turn/steer",
            json!({"threadId":thread,"expectedTurnId":expected,"input":input}),
        );
        effects.write(call);
        effects
    }

    /// Resolve opaque selections only against this CLI's live catalog. Plain
    /// command and MCP tokens retain Codex's native text semantics. No token is
    /// appended a second time, and a stale reference is never used as a path.
    fn add_references(&self, text: &str, references: &[AgentReference], input: &mut Vec<Value>) {
        let mut seen = HashSet::new();
        for reference in references {
            if reference.kind != AgentComposerKind::Skill || !seen.insert(&reference.id) {
                continue;
            }
            let Some((name, path)) = self.skill_inputs.get(&reference.id) else {
                continue;
            };
            if name == &reference.name && text.split_whitespace().any(|s| s == format!("${name}")) {
                input.push(json!({ "type": "skill", "name": name, "path": path }));
            }
        }
    }

    /// Answers request_user_input using its own question IDs and option labels.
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
        let Some((id, questions)) = self
            .questions
            .get(request)
            .cloned()
            .filter(|_| self.turn == Some(turn))
        else {
            return effects;
        };
        if cancelled {
            effects.write(reject(&id));
        } else {
            let mut values = serde_json::Map::new();
            for answer in answers {
                let mut selected = Vec::<String>::new();
                if let Some(question) = questions
                    .as_array()
                    .and_then(|qs| qs.iter().find(|q| q["id"] == answer.question))
                {
                    for option in &answer.options {
                        if let Some(label) = option
                            .strip_prefix("option-")
                            .and_then(|i| i.parse::<usize>().ok())
                            .and_then(|i| question["options"].get(i))
                            .and_then(|o| string(o, "label"))
                        {
                            selected.push(label.into());
                        }
                    }
                }
                if !answer.text.is_empty() {
                    selected.push(answer.text.clone());
                }
                values.insert(answer.question.clone(), json!({"answers":selected}));
            }
            effects.write(answer(&id, json!({"answers":values})));
        }
        effects
    }

    /// The user picked `value` for setting `option`. It goes with the next
    /// `turn/start`; a model that does not support the effort gets its
    /// default effort. A profile or reviewer Lithe does not offer, such as
    /// full access, cannot be picked.
    pub fn set_setting(&mut self, option: &str, value: &str) -> Effects {
        let mut effects = Effects::default();
        let models = self.models.clone().unwrap_or_default();
        match option {
            settings::MODEL => {
                self.model = Some(value.to_string());
                self.chosen_model = Some(value.to_string());
                // An effort the model does not list is not sent with it.
                let effort = settings::effort_for(&models, value, self.effort.as_deref());
                if effort != self.effort {
                    if effort.is_some() {
                        self.effort = effort.clone();
                    }
                    self.chosen_effort = effort;
                }
            }
            settings::EFFORT => {
                self.effort = Some(value.to_string());
                self.chosen_effort = Some(value.to_string());
            }
            settings::PERMISSIONS if self.access.offers(option, value) => {
                self.choose_access(value);
            }
            settings::REVIEWER if self.access.offers(option, value) => {
                self.access.reviewer = Some(value.to_string());
                self.chosen_reviewer = Some(value.to_string());
            }
            _ => return effects,
        }
        self.report_session(&mut effects);
        self.report_settings(&mut effects);
        effects
    }

    fn choose_access(&mut self, value: &str) {
        self.access.pick(value);
        self.chosen_profile = self.access.profile.clone();
        self.chosen_reviewer = self.access.reviewer.clone();
    }

    /// The thread still waits for the profiles to open as the user wants.
    fn opens(&self) -> bool {
        self.opening.is_some() && self.profiles_pending
    }

    /// Opens the thread as the user wants and sends the prompt that waited.
    fn opened(&mut self, effects: &mut Effects) {
        if self.thread.is_none() || self.opens() {
            return;
        }
        if let Some(permissions) = self.opening.take() {
            let value = match permissions {
                Permissions::Auto => settings::APPROVE_FOR_ME,
                Permissions::Full => settings::FULL_ACCESS,
            };
            if self.access.offers(settings::PERMISSIONS, value) {
                self.choose_access(value);
            } else if self.unattended {
                match self
                    .queued
                    .take()
                    .filter(|queued| self.turn == Some(queued.0))
                {
                    Some((turn, ..)) => self.fail(turn, Some(NOT_ALLOWED_UNATTENDED), effects),
                    None => self.refused = true,
                }
            } else if permissions == Permissions::Full {
                effects.event(json!({ "kind": "notice", "level": "warning",
                    "text": "Codex does not allow full access here, so it asks for approval as configured.",
                    "code": "codex.fullAccessNotAllowed" }));
            }
        }
        self.report_settings(effects);
        if let Some((turn, text, images, references)) = self.queued.take() {
            if self.turn == Some(turn) {
                self.start_turn(turn, &text, &images, &references, effects);
            }
        }
    }

    /// The settings of the thread, once it is open and the models and
    /// profiles are listed; reported only when they changed.
    fn report_settings(&mut self, effects: &mut Effects) {
        if self.thread.is_none() || self.models.is_none() || self.profiles_pending {
            return;
        }
        let Some(event) = settings::options(
            self.models.as_deref(),
            self.model.as_deref(),
            self.effort.as_deref(),
            &self.access,
        ) else {
            return;
        };
        if self.reported_settings.as_ref() != Some(&event) {
            self.reported_settings = Some(event.clone());
            effects.event(event);
        }
    }

    /// A page of models; the next is asked for while there is one, up to
    /// [`settings::MAX_PAGES`].
    fn listed(&mut self, pages: usize, result: &Value, effects: &mut Effects) {
        let (page, next) = settings::page(result);
        settings::extend(&mut self.listing, page);
        match next {
            Some(cursor) if pages + 1 < settings::MAX_PAGES => {
                let list = self.request(
                    Call::Models(pages + 1),
                    "model/list",
                    json!({ "cursor": cursor }),
                );
                effects.write(list);
            }
            _ => {
                self.models = Some(std::mem::take(&mut self.listing));
                self.report_settings(effects);
            }
        }
    }

    /// A page of permissions profiles; the next is asked for while there is
    /// one, up to [`settings::MAX_PAGES`].
    fn profiles_listed(&mut self, pages: usize, result: &Value, effects: &mut Effects) {
        let (page, next) = settings::profile_page(result);
        settings::extend_profiles(&mut self.profile_listing, page);
        match next {
            Some(cursor) if pages + 1 < settings::MAX_PAGES => {
                let list = self.request(
                    Call::Profiles(pages + 1),
                    "permissionProfile/list",
                    json!({ "cwd": self.cwd, "cursor": cursor }),
                );
                effects.write(list);
            }
            _ => {
                self.access.profiles = Some(std::mem::take(&mut self.profile_listing));
                self.profiles_pending = false;
                self.opened(effects);
            }
        }
    }

    /// The user cancelled `turn`. Codex is interrupted once it has named the
    /// turn, and ends it as interrupted.
    pub fn cancel(&mut self, turn: u64) -> Effects {
        let mut effects = Effects::default();
        if self.turn != Some(turn) || self.cancelling {
            return effects;
        }
        self.cancelling = true;
        if self.queued.is_some() {
            effects.event(json!({ "kind": "turnEnded", "turn": turn, "reason": "cancelled" }));
            self.end_turn();
        } else {
            self.interrupt(&mut effects);
        }
        effects
    }

    fn interrupt(&mut self, effects: &mut Effects) {
        if !self.cancelling || self.interrupted {
            return;
        }
        let (Some(thread), Some(codex_turn)) = (self.thread.clone(), self.codex_turn.clone())
        else {
            return;
        };
        self.interrupted = true;
        let interrupt = self.request(
            Call::Interrupt,
            "turn/interrupt",
            json!({ "threadId": thread, "turnId": codex_turn }),
        );
        effects.write(interrupt);
    }

    /// The user answered `permission` with `option`. An answer to a request
    /// Codex withdrew, or that ended with its turn, changes nothing.
    pub fn decide(&mut self, permission: &str, option: &str) -> Effects {
        let mut effects = Effects::default();
        let Some(pending) = self.pending.remove(permission) else {
            return effects;
        };
        let session = option == "allowSession";
        let allowed = session || option == "allow";
        let line = match (&pending.approval, allowed) {
            (_, false) => decline(&pending),
            (Approval::Decision, true) => answer(
                &pending.request_id,
                json!({ "decision": if session { "acceptForSession" } else { "accept" } }),
            ),
            (Approval::Permissions(asked), true) => answer(
                &pending.request_id,
                json!({ "permissions": asked, "scope": if session { "session" } else { "turn" } }),
            ),
        };
        effects.write(line);
        effects
    }

    /// Core refused a permission request's event, so the user never sees
    /// it: Codex is told no instead of waiting forever.
    pub fn refused(&mut self, event: &Value) -> Effects {
        let mut effects = Effects::default();
        if event["kind"] == "questionRequested" {
            if let Some((id, _)) = string(event, "request").and_then(|id| self.questions.remove(id))
            {
                effects.write(reject(&id));
            }
        }
        if event["kind"] == "permissionRequested" {
            if let Some(pending) =
                string(event, "permission").and_then(|id| self.pending.remove(id))
            {
                effects.write(decline(&pending));
            }
        }
        effects
    }

    /// The server ended. A turn it was working on fails.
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
        self.queued = None;
        self.codex_turn = None;
        self.cancelling = false;
        self.interrupted = false;
        self.error = None;
        self.streamed.clear();
        self.tools.clear();
        self.pending.clear();
        self.questions.clear();
        self.base = None;
        self.context_used = None;
    }

    fn fail(&mut self, turn: u64, message: Option<&str>, effects: &mut Effects) {
        let mut ended = json!({ "kind": "turnEnded", "turn": turn, "reason": "failed" });
        if let Some(message) = message
            .map(|m| head(m.trim(), MAX_TEXT))
            .filter(|m| !m.is_empty())
        {
            ended["message"] = message.into();
        }
        effects.event(ended);
        self.end_turn();
    }

    /// Lines the server wrote to standard output. A line that is not a JSON
    /// object is skipped.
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
        let params = message.get("params").unwrap_or(&Value::Null);
        match (message.get("id"), string(message, "method")) {
            (Some(id), Some(method)) => self.server_request(id, method, params, effects),
            (None, Some(method)) => self.notification(method, params, effects),
            (Some(id), None) => self.response(id, message, effects),
            (None, None) => {}
        }
    }

    fn response(&mut self, id: &Value, message: &Value, effects: &mut Effects) {
        let Some(call) = id.as_str().and_then(|id| self.calls.remove(id)) else {
            return;
        };
        let result = message.get("result");
        let error = string(&message["error"], "message");
        match (call, result) {
            (Call::Initialize, Some(_)) => {
                effects.write(json!({ "method": "initialized" }));
                let (method, params) = match &self.resume {
                    Some(thread) => (
                        "thread/resume",
                        json!({ "threadId": thread, "cwd": self.cwd, "excludeTurns": true }),
                    ),
                    None => ("thread/start", json!({ "cwd": self.cwd })),
                };
                let open = self.request(Call::Thread, method, params);
                effects.write(open);
                let list = self.request(Call::Models(0), "model/list", json!({}));
                effects.write(list);
                let profiles = self.request(
                    Call::Profiles(0),
                    "permissionProfile/list",
                    json!({ "cwd": self.cwd }),
                );
                self.profiles_pending = true;
                effects.write(profiles);
            }
            (Call::Thread, Some(result)) => self.thread_opened(result, effects),
            (Call::Initialize | Call::Thread, None) => {
                let message = error.unwrap_or(UNSUPPORTED).to_string();
                effects.notice("error", &message, "codex.sessionFailed");
                self.broken = Some(message.clone());
                if let Some((turn, _, _, _)) = self.queued.take() {
                    self.fail(turn, Some(&message), effects);
                }
            }
            (Call::Turn(turn), Some(result)) => {
                if self.turn == Some(turn) && self.codex_turn.is_none() {
                    self.adopt(string(&result["turn"], "id"), effects);
                }
            }
            (Call::Turn(turn), None) => {
                if self.turn == Some(turn) {
                    self.fail(turn, error, effects);
                }
            }
            (Call::Steer(turn, input), result) => {
                let mut event = json!({"kind":"inputResolved","turn":turn,"input":input,"accepted":result.is_some()});
                if let Some(error) = error {
                    event["message"] = head(error, MAX_TEXT).into();
                }
                effects.event(event);
            }
            (Call::Interrupt, _) => {}
            (Call::Models(pages), Some(result)) => self.listed(pages, result, effects),
            // Without the models there is no model to pick; the session runs
            // on Codex's configured model.
            (Call::Models(_), None) => {
                self.listing.clear();
                self.models = Some(Vec::new());
                self.report_settings(effects);
            }
            (Call::Profiles(pages), Some(result)) => self.profiles_listed(pages, result, effects),
            // Without the profiles there is no profile to pick; the session
            // keeps the permissions Codex's configuration sets.
            (Call::Profiles(_), None) => {
                self.profile_listing.clear();
                self.profiles_pending = false;
                self.opened(effects);
            }
            (Call::Skills, result) => {
                self.skills_pending = false;
                if let Some(result) = result {
                    self.skills_listed(result, effects);
                }
                if std::mem::take(&mut self.skills_refresh) {
                    self.list_skills(effects);
                }
            }
            (Call::Mcp(pages), Some(result)) => self.mcp_listed(pages, result, effects),
            (Call::Mcp(_), None) => {
                self.mcp_pending = false;
                self.mcp_listing.clear();
                if std::mem::take(&mut self.mcp_refresh) {
                    self.list_mcp(effects);
                }
            }
        }
    }

    fn thread_opened(&mut self, result: &Value, effects: &mut Effects) {
        let thread = &result["thread"];
        let Some(id) = string(thread, "id").filter(|id| valid_label(id)) else {
            return;
        };
        self.thread = Some(id.to_string());
        self.model = string(result, "model")
            .or_else(|| string(thread, "model"))
            .map(str::to_string);
        self.effort = string(result, "reasoningEffort")
            .or_else(|| string(thread, "reasoningEffort"))
            .map(str::to_string);
        self.version = string(thread, "cliVersion").map(str::to_string);
        self.access.report(result);
        effects.event(json!({"kind":"interactionCapabilities","steering":true,"questions":true}));
        self.report_session(effects);
        self.list_skills(effects);
        self.list_mcp(effects);
        self.opened(effects);
    }

    fn list_skills(&mut self, effects: &mut Effects) {
        if !self.catalog.enabled {
            return;
        }
        if self.skills_pending {
            self.skills_refresh = true;
        } else {
            self.skills_pending = true;
            let request = self.request(Call::Skills, "skills/list", json!({ "cwds": [self.cwd] }));
            effects.write(request);
        }
    }

    fn list_mcp(&mut self, effects: &mut Effects) {
        if !self.catalog.enabled || self.thread.is_none() {
            return;
        }
        if self.mcp_pending {
            self.mcp_refresh = true;
        } else {
            self.mcp_pending = true;
            self.mcp_listing.clear();
            let request = self.request(
                Call::Mcp(0),
                "mcpServerStatus/list",
                json!({
                    "threadId": self.thread, "limit": 100,
                }),
            );
            effects.write(request);
        }
    }

    fn report_catalog(&mut self, effects: &mut Effects) {
        if let Some(event) = self.catalog.event() {
            effects.event(event);
        }
    }

    fn skills_listed(&mut self, result: &Value, effects: &mut Effects) {
        let Some(data) = result["data"].as_array() else {
            return;
        };
        let mut items = Vec::new();
        self.skill_inputs.clear();
        for entry in data.iter().filter(|entry| entry["cwd"] == self.cwd) {
            for skill in entry["skills"].as_array().into_iter().flatten() {
                if skill["enabled"] != true {
                    continue;
                }
                let (Some(name), Some(path)) = (string(skill, "name"), string(skill, "path"))
                else {
                    continue;
                };
                let Some(item) = composer::item(
                    AgentComposerKind::Skill,
                    path,
                    name,
                    string(&skill["interface"], "shortDescription")
                        .or_else(|| string(skill, "shortDescription"))
                        .or_else(|| string(skill, "description")),
                    None,
                    string(skill, "scope"),
                ) else {
                    continue;
                };
                self.skill_inputs
                    .insert(item.id.clone(), (name.into(), path.into()));
                items.push(item);
                if items.len() == 512 {
                    break;
                }
            }
        }
        self.catalog.replace("skills", items);
        self.report_catalog(effects);
    }

    fn mcp_listed(&mut self, pages: usize, result: &Value, effects: &mut Effects) {
        let Some(data) = result["data"].as_array() else {
            self.mcp_pending = false;
            self.mcp_listing.clear();
            if std::mem::take(&mut self.mcp_refresh) {
                self.list_mcp(effects);
            }
            return;
        };
        for server in data {
            if server["runtimeStatus"] == "disabled" {
                continue;
            }
            let Some(name) = string(server, "name") else {
                continue;
            };
            if let Some(item) = composer::item(
                AgentComposerKind::Mcp,
                name,
                name,
                string(&server["serverInfo"], "description"),
                None,
                None,
            ) {
                if self.mcp_listing.len() < 512 {
                    self.mcp_listing.push(item);
                }
            }
        }
        if let Some(cursor) = string(result, "nextCursor").filter(|c| !c.is_empty()) {
            if pages < 31 && self.mcp_listing.len() < 512 {
                let request = self.request(
                    Call::Mcp(pages + 1),
                    "mcpServerStatus/list",
                    json!({
                        "threadId": self.thread, "limit": 100, "cursor": cursor,
                    }),
                );
                effects.write(request);
                return;
            }
        }
        self.mcp_pending = false;
        self.catalog
            .replace("mcp", std::mem::take(&mut self.mcp_listing));
        self.report_catalog(effects);
        if std::mem::take(&mut self.mcp_refresh) {
            self.list_mcp(effects);
        }
    }

    fn report_session(&mut self, effects: &mut Effects) {
        let Some(thread) = &self.thread else { return };
        let mut event = json!({ "kind": "session", "agentSessionID": thread });
        for (key, value) in [
            ("model", &self.model),
            ("effort", &self.effort),
            ("agentVersion", &self.version),
        ] {
            if let Some(value) = value.as_deref().filter(|value| valid_label(value)) {
                event[key] = value.into();
            }
        }
        if self.reported.as_ref() != Some(&event) {
            self.reported = Some(event.clone());
            effects.event(event);
        }
    }

    /// Codex named the turn Lithe is running.
    fn adopt(&mut self, id: Option<&str>, effects: &mut Effects) {
        if let Some(id) = id.filter(|id| valid_label(id)) {
            self.codex_turn = Some(id.to_string());
            self.interrupt(effects);
        }
    }

    /// Whether a notification is about the session's thread.
    fn ours(&self, params: &Value) -> bool {
        self.thread.is_some() && string(params, "threadId") == self.thread.as_deref()
    }

    /// The Lithe turn a notification of Codex turn `turn_id` belongs to.
    fn current(&self, params: &Value, turn_id: Option<&str>) -> Option<u64> {
        let turn = self.turn?;
        if !self.ours(params) {
            return None;
        }
        match (&self.codex_turn, turn_id) {
            (Some(current), Some(id)) if current != id => None,
            _ => Some(turn),
        }
    }

    fn notification(&mut self, method: &str, params: &Value, effects: &mut Effects) {
        let turn_id = string(params, "turnId");
        match method {
            "skills/changed" if self.catalog.enabled => self.list_skills(effects),
            "mcpServer/startupStatus/updated" if self.catalog.enabled => {
                if string(params, "threadId").is_none() || self.ours(params) {
                    self.list_mcp(effects);
                }
            }
            "turn/started" => {
                if self.turn.is_some() && self.ours(params) && self.codex_turn.is_none() {
                    self.adopt(string(&params["turn"], "id"), effects);
                }
            }
            "turn/completed" => {
                let codex = &params["turn"];
                if let Some(turn) = self.current(params, string(codex, "id")) {
                    self.completed(turn, codex, effects);
                }
            }
            "item/agentMessage/delta" | "item/plan/delta" => {
                if let (Some(turn), Some(id), Some(delta)) = (
                    self.current(params, turn_id),
                    string(params, "itemId").filter(|id| valid_label(id)),
                    string(params, "delta"),
                ) {
                    effects.delta(turn, "assistant", id, delta);
                    self.streamed.insert(id.to_string());
                }
            }
            "item/reasoning/summaryTextDelta" => {
                if let (Some(turn), Some(item), Some(delta)) = (
                    self.current(params, turn_id),
                    string(params, "itemId"),
                    string(params, "delta"),
                ) {
                    let index = params["summaryIndex"].as_u64().unwrap_or(0);
                    let id = format!("{item}:{index}");
                    if valid_label(&id) {
                        effects.delta(turn, "thought", &id, delta);
                        self.streamed.insert(item.to_string());
                    }
                }
            }
            "item/started" | "item/completed" => {
                if let Some(turn) = self.current(params, turn_id) {
                    self.item(turn, &params["item"], method == "item/completed", effects);
                }
            }
            "turn/plan/updated" => {
                if let Some(turn) = self.current(params, turn_id) {
                    effects.event(plan(turn, &params["plan"]));
                }
            }
            "thread/tokenUsage/updated" => {
                if self.ours(params) {
                    self.token_usage(&params["tokenUsage"]);
                }
            }
            "account/rateLimits/updated" => self.rate_limits(&params["rateLimits"], effects),
            "error" => {
                if self.current(params, turn_id).is_some() {
                    let message = string(&params["error"], "message").unwrap_or_default();
                    if params["willRetry"] == true {
                        effects.notice("warning", message, "codex.retrying");
                    } else if !message.trim().is_empty() {
                        self.error = Some(message.to_string());
                    }
                }
            }
            "warning" => {
                let thread = string(params, "threadId");
                if thread.is_none() || thread == self.thread.as_deref() {
                    let message = string(params, "message").unwrap_or_default();
                    effects.notice("warning", message, "codex.warning");
                }
            }
            "configWarning" => {
                let summary = string(params, "summary").unwrap_or_default();
                effects.notice("warning", summary, "codex.configWarning");
            }
            "serverRequest/resolved" => {
                let id = &params["requestId"];
                self.pending.retain(|_, pending| &pending.request_id != id);
                let withdrawn: Vec<_> = self
                    .questions
                    .iter()
                    .filter(|(_, (request, _))| request == id)
                    .map(|(key, _)| key.clone())
                    .collect();
                for request in withdrawn {
                    self.questions.remove(&request);
                    if let Some(turn) = self.turn {
                        effects
                            .event(json!({"kind":"questionClosed","turn":turn,"request":request}));
                    }
                }
            }
            "model/rerouted" => {
                if self.ours(params) {
                    if let Some(model) = string(params, "toModel") {
                        self.model = Some(model.to_string());
                        self.report_session(effects);
                    }
                }
            }
            "thread/settings/updated" if self.ours(params) => {
                let settings = &params["threadSettings"];
                if let Some(model) = string(settings, "model") {
                    self.model = Some(model.to_string());
                }
                self.effort = string(settings, "effort").map(str::to_string);
                self.access.report(settings);
                self.report_session(effects);
                self.report_settings(effects);
            }
            _ => {}
        }
    }

    fn item(&mut self, turn: u64, item: &Value, completed: bool, effects: &mut Effects) {
        let Some(id) = string(item, "id").filter(|id| valid_label(id)) else {
            return;
        };
        match string(item, "type") {
            Some("agentMessage" | "plan") => {
                let text = string(item, "text").unwrap_or_default();
                if completed && !text.is_empty() && !self.streamed.contains(id) {
                    effects.event(
                        json!({ "kind": "message", "turn": turn, "role": "assistant",
                        "messageID": id, "text": head(text, MAX_TEXT), "delta": false }),
                    );
                }
            }
            Some("reasoning") => {
                let summary: Vec<&str> = item["summary"]
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or_default()
                    .iter()
                    .filter_map(Value::as_str)
                    .filter(|part| !part.trim().is_empty())
                    .collect();
                if completed && !summary.is_empty() && !self.streamed.contains(id) {
                    effects.event(json!({ "kind": "message", "turn": turn, "role": "thought",
                        "messageID": id, "text": head(&summary.join("\n\n"), MAX_TEXT),
                        "delta": false }));
                }
            }
            Some(kind) => {
                if let Some(mut event) = tool_call(turn, id, kind, item, completed) {
                    if !self.tool_commands {
                        event.as_object_mut().expect("an object").remove("command");
                    }
                    self.tools
                        .insert(id.to_string(), string(&event, "title").map(str::to_string));
                    effects.event(event);
                }
            }
            None => {}
        }
    }

    fn token_usage(&mut self, usage: &Value) {
        let total = Counts::camel(&usage["total"]);
        if total.is_empty() {
            return;
        }
        let last = &usage["last"];
        if let Some(window) = usage["modelContextWindow"].as_u64().filter(|w| *w > 0) {
            self.context_window = Some(window);
        }
        if self.turn.is_some() {
            if self.base.is_none() {
                // The thread's total before this turn; for a resumed thread
                // whose earlier total Lithe never saw, the total before the
                // first request of the turn.
                self.base = Some(
                    self.total
                        .clone()
                        .unwrap_or_else(|| total.since(&Counts::camel(last))),
                );
            }
            if let Some(used) = last["totalTokens"].as_u64() {
                self.context_used = Some(used);
            }
        }
        self.total = Some(total);
    }

    fn completed(&mut self, turn: u64, codex: &Value, effects: &mut Effects) {
        if let (Some(base), Some(total)) = (&self.base, &self.total) {
            let mut usage = json!({ "kind": "usage", "turn": turn,
                "tokens": Value::Object(total.since(base).tokens()) });
            if let Some(model) = self.model.as_deref().filter(|m| valid_label(m)) {
                usage["model"] = model.into();
            }
            if let Some(used) = self.context_used {
                usage["contextUsed"] = used.into();
            }
            if let Some(window) = self.context_window {
                usage["contextWindow"] = window.into();
            }
            effects.event(usage);
        }
        let error = &codex["error"];
        let reason = match string(codex, "status") {
            Some("completed") => "completed",
            Some("interrupted") => "cancelled",
            _ => match error["codexErrorInfo"].as_str() {
                Some("contextWindowExceeded") => "maxTokens",
                Some("cyberPolicy" | "bioPolicy" | "misalignmentPolicyViolation") => "refused",
                _ if self.cancelling => "cancelled",
                _ => "failed",
            },
        };
        let mut ended = json!({ "kind": "turnEnded", "turn": turn, "reason": reason });
        if !matches!(reason, "completed" | "cancelled") {
            let message = string(error, "message")
                .map(str::to_string)
                .or_else(|| self.error.clone())
                .unwrap_or_default();
            let message = head(message.trim(), MAX_TEXT);
            if !message.is_empty() {
                ended["message"] = message.into();
            }
        }
        effects.event(ended);
        self.end_turn();
    }

    /// The account's limits: a primary and a secondary window per limit.
    /// An update names only what changed, so every report repeats all
    /// windows seen.
    fn rate_limits(&mut self, snapshot: &Value, effects: &mut Effects) {
        let limit = string(snapshot, "limitId");
        let name = string(snapshot, "limitName");
        let mut changed = false;
        for key in ["primary", "secondary"] {
            let window = &snapshot[key];
            let id = usage::window_id(limit, key);
            if self.windows.len() >= MAX_WINDOWS && !self.windows.contains_key(&id) {
                continue;
            }
            let Some(entry) = usage::window(
                &id,
                name,
                window["usedPercent"].as_f64(),
                window["windowDurationMins"].as_u64(),
                window["resetsAt"].as_i64(),
            ) else {
                continue;
            };
            if self.windows.get(&id) != Some(&entry) {
                self.windows.insert(id, entry);
                changed = true;
            }
        }
        if let Some(plan) = string(snapshot, "planType").filter(|plan| valid_label(plan)) {
            if self.plan_type.as_deref() != Some(plan) {
                self.plan_type = Some(plan.to_string());
                changed |= !self.windows.is_empty();
            }
        }
        if changed {
            let windows: Vec<Value> = self.windows.values().cloned().collect();
            let mut event = json!({ "kind": "rateLimits", "windows": windows });
            if let Some(plan) = &self.plan_type {
                event["plan"] = plan.as_str().into();
            }
            effects.event(event);
        }
    }

    fn server_request(&mut self, id: &Value, method: &str, params: &Value, effects: &mut Effects) {
        match method {
            "item/commandExecution/requestApproval" => {
                let title = string(params, "command")
                    .and_then(|command| label(command, MAX_TITLE))
                    .or_else(|| self.title_of(params))
                    .or_else(|| string(params, "reason").and_then(|r| label(r, MAX_TITLE)))
                    .unwrap_or_else(|| "command".to_string());
                self.ask(id, Approval::Decision, title, params, effects);
            }
            "item/fileChange/requestApproval" => {
                let title = self
                    .title_of(params)
                    .or_else(|| string(params, "reason").and_then(|r| label(r, MAX_TITLE)))
                    .unwrap_or_else(|| "apply_patch".to_string());
                self.ask(id, Approval::Decision, title, params, effects);
            }
            "item/permissions/requestApproval" => {
                let asked = params
                    .get("permissions")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let title = string(params, "reason")
                    .and_then(|r| label(r, MAX_TITLE))
                    .or_else(|| {
                        let kinds: Vec<&str> = asked
                            .as_object()
                            .map(|kinds| {
                                kinds
                                    .iter()
                                    .filter(|(_, v)| !v.is_null())
                                    .map(|(k, _)| k.as_str())
                                    .collect()
                            })
                            .unwrap_or_default();
                        label(&kinds.join(", "), MAX_TITLE)
                    })
                    .unwrap_or_else(|| "permissions".to_string());
                self.ask(id, Approval::Permissions(asked), title, params, effects);
            }
            "mcpServer/elicitation/request" => {
                effects.write(answer(id, json!({ "action": "decline" })));
                if self.turn.is_some() {
                    effects.notice(
                        "warning",
                        "An MCP server asked for input that Lithe cannot show yet; the request was declined.",
                        "codex.elicitationDeclined",
                    );
                }
            }
            "item/tool/requestUserInput" => self.ask_questions(id, params, effects),
            // Approvals of the older protocol, which a v2 thread does not send.
            "applyPatchApproval" | "execCommandApproval" => {
                effects.write(answer(id, json!({ "decision": "denied" })));
            }
            // Everything else, including ChatGPT token refreshes: Lithe never
            // handles the account's credentials.
            _ => effects.write(reject(id)),
        }
    }

    fn ask_questions(&mut self, id: &Value, params: &Value, effects: &mut Effects) {
        let Some(turn) = self.current(params, string(params, "turnId")) else {
            effects.write(reject(id));
            return;
        };
        let Some(questions) = params["questions"]
            .as_array()
            .filter(|qs| !qs.is_empty() && qs.len() <= 8)
        else {
            effects.write(reject(id));
            return;
        };
        if self.questions.len() >= 8 || questions.iter().any(|q| q["isSecret"] == true) {
            effects.write(reject(id));
            return;
        }
        let mut shown = Vec::new();
        for q in questions {
            let (Some(id), Some(title), Some(text)) =
                (string(q, "id"), string(q, "header"), string(q, "question"))
            else {
                effects.write(reject(id));
                return;
            };
            let options: Vec<_> = q["options"].as_array().into_iter().flatten().enumerate().map(|(i,o)| json!({"id":format!("option-{i}"),"label":o["label"],"description":string(o,"description").unwrap_or_default()})).collect();
            shown.push(json!({"id":id,"title":title,"text":text,"allowText":options.is_empty() || q["isOther"] == true,"options":options}));
        }
        self.permissions += 1;
        let request = format!("q{}", self.permissions);
        self.questions
            .insert(request.clone(), (id.clone(), params["questions"].clone()));
        effects.event(
            json!({"kind":"questionRequested","turn":turn,"request":request,"questions":shown}),
        );
    }

    /// The title of the tool call an approval is about, if it was shown.
    fn title_of(&self, params: &Value) -> Option<String> {
        string(params, "itemId")
            .and_then(|item| self.tools.get(item))
            .cloned()
            .flatten()
    }

    fn ask(
        &mut self,
        request_id: &Value,
        approval: Approval,
        title: String,
        params: &Value,
        effects: &mut Effects,
    ) {
        let pending = Pending {
            request_id: request_id.clone(),
            approval,
        };
        let Some(turn) = self.turn.filter(|_| self.pending.len() < MAX_PENDING) else {
            effects.write(decline(&pending));
            return;
        };
        self.permissions += 1;
        let permission = format!("p{}", self.permissions);
        let options = json!([
            { "id": "allow", "label": "Allow", "optionKind": "allowOnce" },
            { "id": "allowSession", "label": "Allow for this session", "optionKind": "allowAlways" },
            { "id": "deny", "label": "Deny", "optionKind": "rejectOnce" },
        ]);
        let mut event = json!({ "kind": "permissionRequested", "turn": turn,
            "permission": permission, "title": head(&title, MAX_TEXT), "options": options });
        if let Some(item) = string(params, "itemId").filter(|item| self.tools.contains_key(*item)) {
            event["toolCallID"] = item.into();
        }
        self.pending.insert(permission, pending);
        effects.event(event);
    }
}

/// A tool item as a tool call event; `None` for items that are not tools.
/// A shell call that runs carries its whole command line as `command`, which
/// the caller drops unless Core takes it; Codex gives no description, so the
/// title stays the command on one line.
pub(crate) fn tool_call(
    turn: u64,
    id: &str,
    kind: &str,
    item: &Value,
    completed: bool,
) -> Option<Value> {
    let (tool_kind, title) = match kind {
        "commandExecution" => (
            command_kind(&item["commandActions"]),
            string(item, "command").and_then(|command| label(command, MAX_TITLE)),
        ),
        "fileChange" => {
            let paths = change_paths(item);
            (
                change_kind(&item["changes"]),
                label(&paths.join(", "), MAX_TITLE),
            )
        }
        "mcpToolCall" => {
            let name = format!(
                "{}/{}",
                string(item, "server").unwrap_or_default(),
                string(item, "tool").unwrap_or_default()
            );
            ("other", label(&name, MAX_TITLE))
        }
        "dynamicToolCall" | "collabAgentToolCall" => (
            "other",
            string(item, "tool").and_then(|tool| label(tool, MAX_TITLE)),
        ),
        "webSearch" => (
            "fetch",
            string(item, "query").and_then(|query| label(query, MAX_TITLE)),
        ),
        "imageView" => (
            "read",
            string(item, "path").and_then(|path| label(path, MAX_TITLE)),
        ),
        _ => return None,
    };
    let status = match string(item, "status") {
        Some("failed" | "declined") => "failed",
        Some("completed") => "completed",
        _ if completed => "completed",
        _ => "inProgress",
    };
    let mut event = json!({ "kind": "toolCall", "turn": turn, "toolCallID": id,
        "status": status, "toolKind": tool_kind });
    if let Some(title) = title {
        event["title"] = title.into();
    }
    if let Some(command) = shell_command(kind, tool_kind, item) {
        event["command"] = command.into();
    }
    let locations = locations(kind, item);
    if !locations.is_empty() {
        event["locations"] = locations.into();
    }
    if kind == "fileChange" {
        if let [change] = item["changes"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
        {
            if let Some(diff) = file_diff(change) {
                event["diff"] = diff;
            }
        }
    }
    if completed {
        let output = tool_output(kind, item);
        if !output.is_empty() {
            event["output"] = tail(&output, MAX_OUTPUT).into();
        }
    }
    Some(event)
}

/// The command line of a command item that runs, within the event's bounds.
fn shell_command<'a>(kind: &str, tool_kind: &str, item: &'a Value) -> Option<&'a str> {
    (kind == "commandExecution" && tool_kind == "execute")
        .then(|| string(item, "command"))
        .flatten()
        .filter(|command| !command.trim().is_empty() && command.len() <= MAX_TEXT)
}

/// A command Codex parsed as only reads is a read; as only searches and
/// listings, a search; anything else runs.
fn command_kind(actions: &Value) -> &'static str {
    let kinds: Vec<&str> = actions
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .map(|action| string(action, "type").unwrap_or("unknown"))
        .collect();
    if kinds.is_empty() {
        "execute"
    } else if kinds.iter().all(|kind| *kind == "read") {
        "read"
    } else if kinds
        .iter()
        .all(|kind| matches!(*kind, "search" | "listFiles"))
    {
        "search"
    } else {
        "execute"
    }
}

fn change_kind(changes: &Value) -> &'static str {
    let changes = changes.as_array().map(Vec::as_slice).unwrap_or_default();
    let kind = |change: &Value| {
        string(&change["kind"], "type")
            .unwrap_or_default()
            .to_string()
    };
    if !changes.is_empty() && changes.iter().all(|change| kind(change) == "delete") {
        "delete"
    } else if changes
        .iter()
        .any(|change| change["kind"]["move_path"].as_str().is_some())
    {
        "move"
    } else {
        "edit"
    }
}

fn change_paths(item: &Value) -> Vec<&str> {
    item["changes"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(|change| string(change, "path"))
        .filter(|path| !path.is_empty())
        .collect()
}

fn locations(kind: &str, item: &Value) -> Vec<Value> {
    let paths: Vec<&str> = match kind {
        "commandExecution" => item["commandActions"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .filter(|action| action["type"] == "read")
            .filter_map(|action| string(action, "path"))
            .collect(),
        "fileChange" => change_paths(item),
        "imageView" => string(item, "path").into_iter().collect(),
        _ => Vec::new(),
    };
    let mut seen = HashSet::new();
    paths
        .into_iter()
        .filter(|path| !path.is_empty() && path.len() <= MAX_TEXT && seen.insert(*path))
        .take(MAX_LOCATIONS)
        .map(|path| json!({ "path": path }))
        .collect()
}

/// One file's change as old and new text. An update is a unified diff,
/// whose hunks give the lines around the change; an added or deleted file
/// is its content.
fn file_diff(change: &Value) -> Option<Value> {
    let path = string(change, "path").filter(|path| !path.is_empty())?;
    let diff = string(change, "diff")?;
    let kind = string(&change["kind"], "type").unwrap_or("update");
    let unified = diff.lines().any(|line| line.starts_with("@@"));
    let (old, new) = match (kind, unified) {
        (_, true) => {
            let (old, new) = hunks(diff);
            ((kind != "add").then_some(old), new)
        }
        ("add", false) => (None, diff.to_string()),
        ("delete", false) => (Some(diff.to_string()), String::new()),
        _ => return None,
    };
    let fits = |text: &str| text.len() <= MAX_TEXT;
    if !fits(path) || !fits(&new) || !old.as_deref().is_none_or(fits) {
        return None;
    }
    let mut diff = json!({ "path": path, "newText": new });
    if let Some(old) = old {
        diff["oldText"] = old.into();
    }
    Some(diff)
}

/// The old and new side of a unified diff's hunks.
fn hunks(diff: &str) -> (String, String) {
    let (mut old, mut new) = (String::new(), String::new());
    let mut in_hunk = false;
    for line in diff.split_inclusive('\n') {
        if line.starts_with("@@") {
            in_hunk = true;
            continue;
        }
        if !in_hunk || line.starts_with('\\') {
            continue;
        }
        match line.as_bytes().first() {
            Some(b'-') => old.push_str(&line[1..]),
            Some(b'+') => new.push_str(&line[1..]),
            Some(b' ') => {
                old.push_str(&line[1..]);
                new.push_str(&line[1..]);
            }
            _ => {
                old.push_str(line);
                new.push_str(line);
            }
        }
    }
    (old, new)
}

/// What a finished tool gave back.
fn tool_output(kind: &str, item: &Value) -> String {
    match kind {
        "commandExecution" => string(item, "aggregatedOutput")
            .unwrap_or_default()
            .to_string(),
        "mcpToolCall" => match string(&item["error"], "message") {
            Some(message) => message.to_string(),
            None => texts(&item["result"]["content"]),
        },
        "dynamicToolCall" => texts(&item["contentItems"]),
        _ => String::new(),
    }
}

/// The text parts of a content list.
fn texts(parts: &Value) -> String {
    parts
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(|part| string(part, "text"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Codex's plan as plan entries.
fn plan(turn: u64, steps: &Value) -> Value {
    let entries: Vec<Value> = steps
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(|step| {
            let content = string(step, "step")
                .map(one_line)
                .filter(|s| !s.is_empty())?;
            let status = match string(step, "status") {
                Some("inProgress") => "inProgress",
                Some("completed") => "completed",
                _ => "pending",
            };
            Some(json!({ "content": head(&content, MAX_TEXT), "status": status }))
        })
        .take(MAX_PLAN)
        .collect();
    json!({ "kind": "plan", "turn": turn, "entries": entries })
}

#[cfg(test)]
mod tests {
    use super::*;

    const THREAD: &str = "019ac8f2-0000-7000-8000-000000000001";

    fn composer_thread(enabled: bool) -> (Translator, Effects) {
        let mut translator = Translator::new("/w", None).with_composer_items(enabled);
        translator.initialize();
        translator.output(&lines(&[json!({ "id": "lithe-1", "result": {} })]));
        let opened = translator.output(&lines(&[json!({ "id": "lithe-2", "result": {
            "thread": { "id": THREAD }, "model": "gpt-5.5"
        } })]));
        (translator, opened)
    }

    fn catalog_reply(translator: &mut Translator, request: &Value, result: Value) -> Effects {
        translator.output(&lines(&[json!({ "id": request["id"], "result": result })]))
    }

    #[test]
    fn composer_catalog_uses_live_skills_and_paginated_mcp_and_refreshes() {
        let (mut translator, opened) = composer_thread(true);
        let requests = written(&opened);
        assert_eq!(requests[0]["method"], "skills/list");
        assert_eq!(requests[0]["params"]["cwds"], json!(["/w"]));
        assert_eq!(requests[1]["method"], "mcpServerStatus/list");
        assert_eq!(requests[1]["params"]["threadId"], THREAD);
        let skills = catalog_reply(
            &mut translator,
            &requests[0],
            json!({ "data": [{
            "cwd": "/w", "skills": [
                { "name": "review", "path": "/skills/review/SKILL.md", "enabled": true,
                  "scope": "user", "description": "Review code" },
                { "name": "off", "path": "/skills/off/SKILL.md", "enabled": false },
                { "name": "bad name", "path": "/bad", "enabled": true }
            ]
        }, { "cwd": "/other", "skills": [{ "name": "foreign", "path": "/other", "enabled": true }] }] }),
        );
        assert_eq!(skills.events[0]["items"].as_array().unwrap().len(), 1);
        let page = catalog_reply(
            &mut translator,
            &requests[1],
            json!({
                "data": [{ "name": "docs" }, { "name": "disabled", "runtimeStatus": "disabled" }],
                "nextCursor": "next"
            }),
        );
        assert!(page.events.is_empty());
        let next = &written(&page)[0];
        assert_eq!(next["params"]["cursor"], "next");
        let last = catalog_reply(
            &mut translator,
            next,
            json!({ "data": [{ "name": "search" }] }),
        );
        let items = last.events[0]["items"].as_array().unwrap();
        assert_eq!(items.len(), 3);
        assert!(items
            .iter()
            .any(|item| item["kind"] == "skill" && item["name"] == "review"));
        assert!(items
            .iter()
            .any(|item| item["kind"] == "mcp" && item["name"] == "docs"));
        let changed = translator.output(&lines(&[notify("skills/changed", json!({}))]));
        assert_eq!(written(&changed)[0]["method"], "skills/list");
        let empty = catalog_reply(
            &mut translator,
            &written(&changed)[0],
            json!({ "data": [] }),
        );
        assert!(empty.events[0]["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|item| item["kind"] == "mcp"));
        let refresh = translator.output(&lines(&[notify(
            "mcpServer/startupStatus/updated",
            json!({
                "threadId": THREAD, "name": "docs", "status": "ready"
            }),
        )]));
        assert_eq!(written(&refresh)[0]["method"], "mcpServerStatus/list");
    }

    #[test]
    fn composer_false_or_omitted_does_not_discover_or_report() {
        for enabled in [false, Translator::new("/w", None).catalog.enabled] {
            let (mut translator, opened) = composer_thread(enabled);
            assert!(opened.writes.is_empty());
            let effects = translator.output(&lines(&[
                notify("skills/changed", json!({})),
                notify(
                    "mcpServer/startupStatus/updated",
                    json!({ "name": "docs", "status": "ready" }),
                ),
            ]));
            assert!(effects.writes.is_empty());
            assert!(!effects
                .events
                .iter()
                .any(|event| event["kind"] == "composerItems"));
        }
    }

    #[test]
    fn composer_refresh_during_discovery_is_replayed_after_the_pending_response() {
        let (mut translator, opened) = composer_thread(true);
        let requests = written(&opened);
        let pending = translator.output(&lines(&[
            notify("skills/changed", json!({})),
            notify(
                "mcpServer/startupStatus/updated",
                json!({ "threadId": THREAD, "name": "docs", "status": "ready" }),
            ),
        ]));
        assert!(pending.writes.is_empty());
        let skills = catalog_reply(&mut translator, &requests[0], json!({ "data": [] }));
        assert_eq!(written(&skills)[0]["method"], "skills/list");
        let mcp = catalog_reply(&mut translator, &requests[1], json!({ "data": [] }));
        assert_eq!(written(&mcp)[0]["method"], "mcpServerStatus/list");
    }

    #[test]
    fn unsupported_composer_rpcs_do_not_break_prompts_or_invent_catalogs() {
        let (mut translator, opened) = composer_thread(true);
        let refused: Vec<_> = written(&opened)
            .iter()
            .map(|request| {
                json!({ "id": request["id"],
            "error": { "code": -32601, "message": "Method not found" } })
            })
            .collect();
        let effects = translator.output(&lines(&refused));
        assert!(effects.events.is_empty());
        assert!(effects.writes.is_empty());
        let prompt = translator.prompt_references(
            1,
            "$review /plan",
            Vec::new(),
            vec![AgentReference {
                kind: AgentComposerKind::Skill,
                id: "library-selection".into(),
                name: "review".into(),
            }],
        );
        assert_eq!(
            written(&prompt)[0]["params"]["input"],
            json!([
                { "type": "text", "text": "$review /plan", "text_elements": [] }
            ])
        );
    }

    #[test]
    fn prompt_and_steer_references_use_only_discovered_skill_paths_without_duplicating_text() {
        let (mut translator, opened) = composer_thread(true);
        catalog_reply(
            &mut translator,
            &written(&opened)[0],
            json!({ "data": [{ "cwd": "/w", "skills": [
            { "name": "review", "path": "/skills/review/SKILL.md", "enabled": true }
        ] }] }),
        );
        let selected = AgentReference {
            kind: AgentComposerKind::Skill,
            id: "/skills/review/SKILL.md".into(),
            name: "review".into(),
        };
        let refs = vec![
            selected.clone(),
            selected,
            AgentReference {
                kind: AgentComposerKind::Skill,
                id: "/untrusted/path".into(),
                name: "stale".into(),
            },
            AgentReference {
                kind: AgentComposerKind::Mcp,
                id: "docs".into(),
                name: "docs".into(),
            },
            AgentReference {
                kind: AgentComposerKind::Command,
                id: "plan".into(),
                name: "plan".into(),
            },
        ];
        let text = "/plan $review $docs $stale café";
        let prompt = translator.prompt_references(1, text, vec!["/image.png".into()], refs.clone());
        let request = &written(&prompt)[0];
        assert_eq!(
            request["params"]["input"],
            json!([
                { "type": "text", "text": text, "text_elements": [] },
                { "type": "localImage", "path": "/image.png" },
                { "type": "skill", "name": "review", "path": "/skills/review/SKILL.md" }
            ])
        );
        catalog_reply(&mut translator, request, json!({ "turn": { "id": "t1" } }));
        let steer = translator.steer_references(1, "input-1", text, Vec::new(), &refs);
        let request = &written(&steer)[0];
        assert_eq!(request["method"], "turn/steer");
        assert_eq!(request["params"]["input"].as_array().unwrap().len(), 2);
        assert_eq!(request["params"]["input"][0]["text"], text);
        let stale = translator.steer_references(1, "input-2", "$review,", Vec::new(), &refs);
        assert_eq!(
            written(&stale)[0]["params"]["input"]
                .as_array()
                .unwrap()
                .len(),
            1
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

    fn notify(method: &str, params: Value) -> Value {
        json!({ "method": method, "params": params })
    }

    fn item(method: &str, turn: &str, item: Value) -> Value {
        notify(
            method,
            json!({ "threadId": THREAD, "turnId": turn, "item": item }),
        )
    }

    /// A translator whose thread is open and whose turn 1 Codex runs as `t1`;
    /// Codex lists no permissions profile.
    fn running() -> Translator {
        let mut translator = Translator::new("/w", None);
        translator.initialize();
        translator.output(&lines(&[json!({ "id": "lithe-1", "result": {} })]));
        translator.output(&lines(&[
            json!({ "id": "lithe-2", "result": {
                "thread": { "id": THREAD, "cliVersion": "0.172.0" }, "model": "gpt-5.5" } }),
            json!({ "id": "lithe-4", "result": { "data": [] } }),
        ]));
        let started = translator.prompt(1, "go");
        let id = written(&started)[0]["id"].clone();
        translator.output(&lines(&[
            json!({ "id": id, "result": { "turn": { "id": "t1" } } }),
        ]));
        translator
    }

    #[test]
    fn steering_targets_the_active_cli_turn_and_keeps_its_acknowledgement() {
        let mut translator = running();
        let effects = translator.steer(
            1,
            "input-1",
            "also check refunds",
            vec!["/w/image.png".into()],
        );
        let request = &written(&effects)[0];
        assert_eq!(request["method"], "turn/steer");
        assert_eq!(request["params"]["expectedTurnId"], "t1");
        assert_eq!(request["params"]["threadId"], THREAD);
        assert_eq!(
            request["params"]["input"][1],
            json!({"type":"localImage","path":"/w/image.png"})
        );
        let refused = translator.output(&lines(&[
            json!({"id":request["id"],"error":{"code":-32602,"message":"turn changed"}}),
        ]));
        assert_eq!(refused.events[0]["kind"], "inputResolved");
        assert_eq!(refused.events[0]["input"], "input-1");
        assert_eq!(refused.events[0]["accepted"], false);
        assert!(translator
            .steer(2, "input-2", "stale", vec![])
            .writes
            .is_empty());
    }

    #[test]
    fn structured_answers_use_original_labels_and_remain_retryable_until_delivered() {
        let mut translator = running();
        let asked = translator.output(&lines(&[json!({"id":99,"method":"item/tool/requestUserInput","params":{
            "threadId":THREAD,"turnId":"t1","itemId":"tool-1","questions":[
                {"id":"scope","header":"Scope","question":"Which files?","isOther":true,"options":[{"label":"Workspace"}]}
            ]}})]));
        assert_eq!(asked.events[0]["kind"], "questionRequested");
        assert_eq!(
            asked.events[0]["questions"][0]["options"][0]["description"],
            ""
        );
        let request = asked.events[0]["request"].as_str().unwrap();
        let answers = [lithe_plugin_sdk::AgentQuestionAnswer {
            question: "scope".into(),
            options: vec!["option-0".into()],
            text: "include tests".into(),
        }];
        let effects = translator.answer_question(1, request, &answers, false);
        assert_eq!(written(&effects)[0]["id"], 99);
        assert_eq!(
            written(&effects)[0]["result"]["answers"]["scope"]["answers"],
            json!(["Workspace", "include tests"])
        );
        assert_eq!(
            written(&translator.answer_question(1, request, &answers, false)),
            written(&effects)
        );
        translator.question_delivered(request);
        assert!(translator
            .answer_question(1, request, &answers, false)
            .writes
            .is_empty());
    }

    #[test]
    fn the_handshake_opens_a_thread_and_a_waiting_prompt_follows() {
        let mut translator = Translator::new("/w", None);
        let init: Value = serde_json::from_str(&translator.initialize()).expect("JSON");
        assert_eq!(init["method"], "initialize");
        assert_eq!(init["params"]["clientInfo"]["name"], "lithe");
        assert!(init.get("jsonrpc").is_none());

        // A prompt before the thread is open waits for it.
        assert!(translator.prompt(1, "line one\nline two").writes.is_empty());
        let opened = translator.output(&lines(&[json!({ "id": init["id"], "result": {
            "userAgent": "codex", "codexHome": "/h/.codex" } })]));
        let opened = written(&opened);
        assert_eq!(opened[0], json!({ "method": "initialized" }));
        assert_eq!(opened[1]["method"], "thread/start");
        assert_eq!(opened[1]["params"], json!({ "cwd": "/w" }));

        let ready = translator.output(&lines(&[json!({ "id": opened[1]["id"], "result": {
            "thread": { "id": THREAD, "cliVersion": "0.172.0" },
            "model": "gpt-5.5", "reasoningEffort": "high" } })]));
        assert_eq!(
            ready.events,
            vec![
                json!({"kind":"interactionCapabilities","steering":true,"questions":true}),
                json!({ "kind": "session", "agentSessionID": THREAD, "model": "gpt-5.5",
                "effort": "high", "agentVersion": "0.172.0" })
            ]
        );
        let start = &written(&ready)[0];
        assert_eq!(start["method"], "turn/start");
        assert_eq!(start["params"]["threadId"], THREAD);
        assert_eq!(start["params"]["input"][0]["text"], "line one\nline two");
        assert!(!ready.writes[0].contains('\n'));
    }

    #[test]
    fn images_go_to_codex_by_path_after_the_text() {
        let mut translator = running();
        let start = written(&translator.prompt_images(
            2,
            "what is this",
            vec!["/p/one.png".into(), "/p/two.jpg".into()],
        ));
        assert_eq!(
            start[0]["params"]["input"],
            json!([
                { "type": "text", "text": "what is this", "text_elements": [] },
                { "type": "localImage", "path": "/p/one.png" },
                { "type": "localImage", "path": "/p/two.jpg" },
            ])
        );

        // Images alone send no empty text item, and wait for the thread too.
        let mut waiting = Translator::new("/w", None);
        let init: Value = serde_json::from_str(&waiting.initialize()).expect("JSON");
        assert!(waiting
            .prompt_images(1, "", vec!["/p/one.png".into()])
            .writes
            .is_empty());
        let opened = written(&waiting.output(&lines(&[json!({ "id": init["id"], "result": {} })])));
        let ready = waiting.output(&lines(&[json!({ "id": opened[1]["id"], "result": {
            "thread": { "id": THREAD, "cliVersion": "0.172.0" }, "model": "gpt-5.5" } })]));
        let start = written(&ready)
            .into_iter()
            .find(|write| write["method"] == "turn/start")
            .expect("turn/start");
        assert_eq!(
            start["params"]["input"],
            json!([{ "type": "localImage", "path": "/p/one.png" }])
        );
    }

    #[test]
    fn resuming_asks_for_the_thread_and_a_failed_open_fails_prompts() {
        let mut translator = Translator::new("/w", Some(THREAD));
        translator.initialize();
        let opened =
            written(&translator.output(&lines(&[json!({ "id": "lithe-1", "result": {} })])));
        assert_eq!(opened[1]["method"], "thread/resume");
        assert_eq!(
            opened[1]["params"],
            json!({ "threadId": THREAD, "cwd": "/w", "excludeTurns": true })
        );
        translator.prompt(1, "hi");
        let failed = translator.output(&lines(&[json!({ "id": opened[1]["id"],
            "error": { "code": -32600, "message": "no rollout found" } })]));
        assert_eq!(failed.events[0]["kind"], "notice");
        assert_eq!(
            failed.events[1],
            json!({ "kind": "turnEnded", "turn": 1, "reason": "failed", "message": "no rollout found" })
        );
        assert_eq!(translator.prompt(2, "again").events[0]["reason"], "failed");
    }

    #[test]
    fn deltas_are_joined_and_not_repeated_by_the_completed_item() {
        let mut translator = running();
        let effects = translator.output(&lines(&[
            notify(
                "item/reasoning/summaryTextDelta",
                json!({ "threadId": THREAD, "turnId": "t1",
                "itemId": "rs_1", "summaryIndex": 0, "delta": "Let me " }),
            ),
            notify(
                "item/reasoning/summaryTextDelta",
                json!({ "threadId": THREAD, "turnId": "t1",
                "itemId": "rs_1", "summaryIndex": 0, "delta": "think." }),
            ),
            notify(
                "item/agentMessage/delta",
                json!({ "threadId": THREAD, "turnId": "t1",
                "itemId": "msg_1", "delta": "Hel" }),
            ),
            notify(
                "item/agentMessage/delta",
                json!({ "threadId": THREAD, "turnId": "t1",
                "itemId": "msg_1", "delta": "lo" }),
            ),
            item(
                "item/completed",
                "t1",
                json!({ "type": "agentMessage", "id": "msg_1", "text": "Hello" }),
            ),
            item(
                "item/completed",
                "t1",
                json!({ "type": "reasoning", "id": "rs_1",
                "summary": ["Let me think."], "content": [] }),
            ),
            // A subagent's thread is not this conversation.
            notify(
                "item/agentMessage/delta",
                json!({ "threadId": "other", "turnId": "t9",
                "itemId": "msg_9", "delta": "inside" }),
            ),
            // Nor is an older turn of this thread.
            notify(
                "item/agentMessage/delta",
                json!({ "threadId": THREAD, "turnId": "t0",
                "itemId": "msg_0", "delta": "late" }),
            ),
        ]));
        assert_eq!(
            effects.events,
            vec![
                json!({ "kind": "message", "turn": 1, "role": "thought", "messageID": "rs_1:0",
                    "text": "Let me think.", "delta": true }),
                json!({ "kind": "message", "turn": 1, "role": "assistant", "messageID": "msg_1",
                    "text": "Hello", "delta": true }),
            ]
        );
        let whole = translator.output(&lines(&[item(
            "item/completed",
            "t1",
            json!({ "type": "agentMessage", "id": "msg_2", "text": "Done." }),
        )]));
        assert_eq!(
            whole.events,
            vec![
                json!({ "kind": "message", "turn": 1, "role": "assistant", "messageID": "msg_2",
                "text": "Done.", "delta": false })
            ]
        );
    }

    #[test]
    fn a_running_command_carries_its_command_line_only_when_core_takes_it() {
        let run = json!({ "type": "commandExecution", "id": "call_1", "command": "make\n  test",
            "cwd": "/w", "status": "inProgress", "commandActions": [{ "type": "unknown" }] });
        let read = json!({ "type": "commandExecution", "id": "call_2", "command": "cat a.rs",
            "cwd": "/w", "status": "inProgress", "commandActions": [{ "type": "read" }] });
        let mut translator = running().with_tool_commands(true);
        let events = translator
            .output(&lines(&[
                item("item/started", "t1", run.clone()),
                item("item/started", "t1", read.clone()),
            ]))
            .events;
        assert_eq!(events[0]["toolKind"], "execute");
        assert_eq!(events[0]["title"], "make   test");
        assert_eq!(events[0]["command"], "make\n  test");
        assert_eq!(events[1]["toolKind"], "read");
        assert!(events[1].get("command").is_none());
        let events = running()
            .output(&lines(&[item("item/started", "t1", run)]))
            .events;
        assert!(events[0].get("command").is_none());
    }

    #[test]
    fn tool_items_carry_title_kind_location_diff_and_output() {
        let mut translator = running();
        let read = json!({ "type": "commandExecution", "id": "call_1", "command": "cat src/a.rs",
            "cwd": "/w", "status": "inProgress",
            "commandActions": [{ "type": "read", "command": "cat src/a.rs", "name": "a.rs", "path": "src/a.rs" }] });
        let started = translator.output(&lines(&[item("item/started", "t1", read.clone())]));
        assert_eq!(
            started.events,
            vec![
                json!({ "kind": "toolCall", "turn": 1, "toolCallID": "call_1",
                "status": "inProgress", "toolKind": "read", "title": "cat src/a.rs",
                "locations": [{ "path": "src/a.rs" }] })
            ]
        );
        let mut done = read;
        done["status"] = "completed".into();
        done["aggregatedOutput"] = "fn main() {}\n".into();
        let completed = translator.output(&lines(&[item("item/completed", "t1", done)]));
        assert_eq!(completed.events[0]["status"], "completed");
        assert_eq!(completed.events[0]["output"], "fn main() {}\n");

        let patch = json!({ "type": "fileChange", "id": "call_2", "status": "completed",
            "changes": [{ "path": "/w/a.rs", "kind": { "type": "update", "move_path": null },
                "diff": "--- a/a.rs\n+++ b/a.rs\n@@ -1,2 +1,2 @@\n keep\n-old\n+new\n" }] });
        let effects = translator.output(&lines(&[item("item/completed", "t1", patch)]));
        assert_eq!(
            effects.events[0],
            json!({ "kind": "toolCall", "turn": 1, "toolCallID": "call_2", "status": "completed",
                "toolKind": "edit", "title": "/w/a.rs", "locations": [{ "path": "/w/a.rs" }],
                "diff": { "path": "/w/a.rs", "oldText": "keep\nold\n", "newText": "keep\nnew\n" } })
        );
        let added = file_diff(&json!({ "path": "/w/b.rs", "kind": { "type": "add" },
            "diff": "fn b() {}\n" }))
        .expect("diff");
        assert_eq!(
            added,
            json!({ "path": "/w/b.rs", "newText": "fn b() {}\n" })
        );

        let mcp = translator.output(&lines(&[item(
            "item/completed",
            "t1",
            json!({
            "type": "mcpToolCall", "id": "call_3", "server": "github", "tool": "search",
            "status": "failed", "arguments": {}, "error": { "message": "denied" } }),
        )]));
        assert_eq!(mcp.events[0]["title"], "github/search");
        assert_eq!(mcp.events[0]["status"], "failed");
        assert_eq!(mcp.events[0]["output"], "denied");
        assert_eq!(
            command_kind(&json!([{ "type": "search" }, { "type": "listFiles" }])),
            "search"
        );
        assert_eq!(
            command_kind(&json!([{ "type": "read" }, { "type": "unknown" }])),
            "execute"
        );
        // A user message is the user's own prompt, not something to show.
        assert!(translator
            .output(&lines(&[item(
                "item/completed",
                "t1",
                json!({ "type": "userMessage", "id": "u1", "content": [] })
            )]))
            .events
            .is_empty());
    }

    #[test]
    fn the_plan_update_is_the_plan() {
        let mut translator = running();
        let effects = translator.output(&lines(&[notify(
            "turn/plan/updated",
            json!({
            "threadId": THREAD, "turnId": "t1", "explanation": null, "plan": [
                { "step": "Read", "status": "completed" },
                { "step": "Write", "status": "inProgress" },
                { "step": "", "status": "pending" } ] }),
        )]));
        assert_eq!(
            effects.events,
            vec![json!({ "kind": "plan", "turn": 1, "entries": [
                { "content": "Read", "status": "completed" },
                { "content": "Write", "status": "inProgress" }
            ] })]
        );
    }

    #[test]
    fn approvals_are_asked_answered_and_declined_when_unseen() {
        let mut translator = running();
        translator.output(&lines(&[item("item/started", "t1", json!({ "type": "commandExecution",
            "id": "call_1", "command": "make", "cwd": "/w", "status": "inProgress", "commandActions": [] }))]));
        let request = json!({ "id": 7, "method": "item/commandExecution/requestApproval",
            "params": { "threadId": THREAD, "turnId": "t1", "itemId": "call_1",
                "startedAtMs": 1, "command": "make" } });
        let asked = translator.output(&lines(std::slice::from_ref(&request)));
        assert_eq!(
            asked.events,
            vec![
                json!({ "kind": "permissionRequested", "turn": 1, "permission": "p1",
                "title": "make", "toolCallID": "call_1", "options": [
                    { "id": "allow", "label": "Allow", "optionKind": "allowOnce" },
                    { "id": "allowSession", "label": "Allow for this session", "optionKind": "allowAlways" },
                    { "id": "deny", "label": "Deny", "optionKind": "rejectOnce" }
                ] })
            ]
        );
        let allowed = written(&translator.decide("p1", "allowSession"));
        assert_eq!(
            allowed,
            vec![json!({ "id": 7, "result": { "decision": "acceptForSession" } })]
        );
        assert_eq!(translator.decide("p1", "deny"), Effects::default());

        // Codex withdrew the request: a late answer changes nothing.
        translator.output(&lines(std::slice::from_ref(&request)));
        translator.output(&lines(&[notify(
            "serverRequest/resolved",
            json!({ "threadId": THREAD, "requestId": 7 }),
        )]));
        assert_eq!(translator.decide("p2", "allow"), Effects::default());

        // A refused event is a denial.
        let again = translator.output(&lines(&[json!({ "id": "r-8",
            "method": "item/fileChange/requestApproval",
            "params": { "threadId": THREAD, "turnId": "t1", "itemId": "call_2", "startedAtMs": 1 } })]));
        assert_eq!(again.events[0]["title"], "apply_patch");
        assert_eq!(
            written(&translator.refused(&again.events[0])),
            vec![json!({ "id": "r-8", "result": { "decision": "decline" } })]
        );

        // Permissions are granted as asked, or not at all.
        let asked = json!({ "network": { "enabled": true }, "fileSystem": null });
        translator.output(&lines(&[
            json!({ "id": 9, "method": "item/permissions/requestApproval",
            "params": { "threadId": THREAD, "turnId": "t1", "itemId": "x", "cwd": "/w",
                "startedAtMs": 1, "permissions": asked } }),
        ]));
        assert_eq!(
            written(&translator.decide("p4", "allow")),
            vec![json!({ "id": 9, "result": { "permissions": asked, "scope": "turn" } })]
        );

        // Requests Lithe does not serve, the account's tokens among them.
        let other = translator.output(&lines(&[
            json!({ "id": 10, "method": "account/chatgptAuthTokens/refresh", "params": {} }),
            json!({ "id": 11, "method": "item/tool/requestUserInput", "params": {} }),
            json!({ "id": 12, "method": "mcpServer/elicitation/request", "params": {} }),
        ]));
        let other_writes = written(&other);
        assert_eq!(other_writes[0]["error"]["code"], METHOD_NOT_FOUND);
        assert_eq!(other_writes[1]["error"]["code"], METHOD_NOT_FOUND);
        assert_eq!(other_writes[2]["result"], json!({ "action": "decline" }));
        assert_eq!(other.events.len(), 1);

        // Outside a turn Codex is told no at once.
        let mut idle = Translator::new("/w", None);
        let effects = idle.output(&lines(&[request]));
        assert!(effects.events.is_empty());
        assert_eq!(written(&effects)[0]["result"]["decision"], "decline");
    }

    #[test]
    fn the_completed_turn_reports_its_usage_and_how_it_ended() {
        let mut translator = running();
        let usage = |input: u64, output: u64, last_total: u64| {
            notify(
                "thread/tokenUsage/updated",
                json!({ "threadId": THREAD, "turnId": "t1",
                "tokenUsage": {
                    "total": { "inputTokens": input, "cachedInputTokens": 100, "outputTokens": output,
                        "reasoningOutputTokens": 2, "totalTokens": input + output },
                    "last": { "inputTokens": 300, "cachedInputTokens": 100, "outputTokens": 20,
                        "reasoningOutputTokens": 2, "totalTokens": last_total },
                    "modelContextWindow": 272_000 } }),
            )
        };
        let effects = translator.output(&lines(&[
            usage(500, 30, 320),
            usage(500, 30, 320),
            notify(
                "turn/completed",
                json!({ "threadId": THREAD,
                "turn": { "id": "t1", "status": "completed", "items": [] } }),
            ),
        ]));
        assert_eq!(
            effects.events,
            vec![
                json!({ "kind": "usage", "turn": 1, "model": "gpt-5.5",
                    "tokens": { "input": 200, "output": 20, "cacheRead": 100, "reasoning": 2 },
                    "contextUsed": 320, "contextWindow": 272_000 }),
                json!({ "kind": "turnEnded", "turn": 1, "reason": "completed" }),
            ]
        );

        // The next turn counts only what it added to the thread's total.
        let id = written(&translator.prompt(2, "more"))[0]["id"].clone();
        translator.output(&lines(&[
            json!({ "id": id, "result": { "turn": { "id": "t2" } } }),
        ]));
        let next = translator.output(&lines(&[
            usage(900, 50, 400),
            notify("error", json!({ "threadId": THREAD, "turnId": "t2", "willRetry": true,
                "error": { "message": "Reconnecting 1/5" } })),
            notify("turn/completed", json!({ "threadId": THREAD, "turn": { "id": "t2",
                "status": "failed", "items": [],
                "error": { "message": "context full", "codexErrorInfo": "contextWindowExceeded" } } })),
        ]));
        assert_eq!(next.events[1]["tokens"]["input"], 400);
        assert_eq!(next.events[1]["tokens"]["output"], 20);
        assert_eq!(next.events[0]["level"], "warning");
        assert_eq!(
            next.events[2],
            json!({ "kind": "turnEnded", "turn": 2, "reason": "maxTokens", "message": "context full" })
        );
    }

    #[test]
    fn a_cancel_interrupts_once_codex_named_the_turn() {
        let mut translator = running();
        let id = written(&translator.prompt(2, "stop"))[0]["id"].clone();
        // Codex has not named turn 2 yet: the interrupt waits.
        assert!(translator.cancel(2).writes.is_empty());
        let named = translator.output(&lines(&[
            json!({ "id": id, "result": { "turn": { "id": "t2" } } }),
        ]));
        let interrupt = &written(&named)[0];
        assert_eq!(interrupt["method"], "turn/interrupt");
        assert_eq!(
            interrupt["params"],
            json!({ "threadId": THREAD, "turnId": "t2" })
        );
        assert!(translator.cancel(2).writes.is_empty());
        let ended = translator.output(&lines(&[notify(
            "turn/completed",
            json!({ "threadId": THREAD,
            "turn": { "id": "t2", "status": "interrupted", "items": [] } }),
        )]));
        assert_eq!(
            ended.events,
            vec![json!({ "kind": "turnEnded", "turn": 2, "reason": "cancelled" })]
        );

        // A prompt still waiting for the thread is cancelled at once.
        let mut waiting = Translator::new("/w", None);
        waiting.prompt(1, "hi");
        assert_eq!(
            waiting.cancel(1).events,
            vec![json!({ "kind": "turnEnded", "turn": 1, "reason": "cancelled" })]
        );

        translator.prompt(3, "crash");
        assert_eq!(
            translator.exited().events,
            vec![json!({ "kind": "turnEnded", "turn": 3, "reason": "failed" })]
        );
    }

    #[test]
    fn rate_limits_merge_sparse_updates() {
        let mut translator = Translator::new("/w", None);
        let first = translator.output(&lines(&[notify("account/rateLimits/updated", json!({
            "rateLimits": { "limitId": "codex", "planType": "plus",
                "primary": { "usedPercent": 12, "windowDurationMins": 300, "resetsAt": 1_795_824_000 },
                "secondary": null } }))]));
        assert_eq!(
            first.events,
            vec![json!({ "kind": "rateLimits", "plan": "plus", "windows": [
                { "id": "primary", "usedPercent": 12.0, "windowMinutes": 300,
                  "resetsAtMs": 1_795_824_000_000_i64 }
            ] })]
        );
        let second = translator.output(&lines(&[notify(
            "account/rateLimits/updated",
            json!({
            "rateLimits": { "secondary": { "usedPercent": 40, "windowDurationMins": 10_080 } } }),
        )]));
        assert_eq!(
            second.events[0]["windows"].as_array().map(Vec::len),
            Some(2)
        );
        // Nothing changed: no event.
        let quiet = translator.output(&lines(&[notify(
            "account/rateLimits/updated",
            json!({
            "rateLimits": { "secondary": { "usedPercent": 40, "windowDurationMins": 10_080 } } }),
        )]));
        assert!(quiet.events.is_empty());
    }

    #[test]
    fn models_are_listed_page_by_page_and_a_pick_goes_with_the_next_turn() {
        let mut translator = running();
        // running() wrote initialize, thread/start, model/list,
        // permissionProfile/list and turn/start.
        let first = translator.output(&lines(&[json!({ "id": "lithe-3", "result": {
            "data": [{ "id": "gpt-5.5", "model": "gpt-5.5", "displayName": "GPT-5.5",
                "isDefault": true, "defaultReasoningEffort": "medium",
                "supportedReasoningEfforts": [
                    { "reasoningEffort": "low" }, { "reasoningEffort": "medium" },
                    { "reasoningEffort": "high" }] }],
            "nextCursor": "more" } })]));
        assert!(
            first.events.is_empty(),
            "nothing is offered before the last page"
        );
        let next = &written(&first)[0];
        assert_eq!(next["method"], "model/list");
        assert_eq!(next["params"], json!({ "cursor": "more" }));

        let last = translator.output(&lines(&[json!({ "id": next["id"], "result": {
            "data": [{ "id": "mini", "model": "gpt-5.5-mini", "displayName": "GPT-5.5 mini",
                "defaultReasoningEffort": "low",
                "supportedReasoningEfforts": [{ "reasoningEffort": "low" }] }] } })]));
        let offered = &last.events[0];
        assert_eq!(offered["kind"], "configOptions");
        assert_eq!(
            offered["configOptions"][0]["options"]
                .as_array()
                .map(Vec::len),
            Some(2)
        );
        assert_eq!(offered["configOptions"][1]["currentValue"], "medium");

        // A model picked while turn 1 runs: its default effort replaces the
        // one it lacks, and both are reported now and sent with turn 2.
        let picked = translator.set_setting(settings::MODEL, "gpt-5.5-mini");
        assert!(picked.writes.is_empty());
        assert_eq!(picked.events[0]["kind"], "session");
        assert_eq!(picked.events[0]["model"], "gpt-5.5-mini");
        assert_eq!(picked.events[0]["effort"], "low");
        assert_eq!(
            picked.events[1]["configOptions"][0]["currentValue"],
            "gpt-5.5-mini"
        );
        assert_eq!(picked.events[1]["configOptions"][1]["currentValue"], "low");
        // The same pick again reports nothing new.
        assert!(translator
            .set_setting(settings::MODEL, "gpt-5.5-mini")
            .events
            .is_empty());

        let started = written(&translator.prompt(2, "next"));
        assert_eq!(started[0]["method"], "turn/start");
        assert_eq!(started[0]["params"]["model"], "gpt-5.5-mini");
        assert_eq!(started[0]["params"]["effort"], "low");

        // An unknown setting changes nothing.
        assert_eq!(translator.set_setting("mode", "plan"), Effects::default());
    }

    /// A translator whose thread has profile `:workspace` and reviewer
    /// `user`, with one model listed; the profiles are not listed yet.
    fn opened() -> (Translator, Value) {
        let mut translator = Translator::new("/w", None);
        let init: Value = serde_json::from_str(&translator.initialize()).expect("JSON");
        assert_eq!(init["params"]["capabilities"]["experimentalApi"], true);
        let handshake = translator.output(&lines(&[json!({ "id": "lithe-1", "result": {} })]));
        let list = written(&handshake)
            .into_iter()
            .find(|line| line["method"] == "permissionProfile/list")
            .expect("profiles asked for");
        assert_eq!(list["params"], json!({ "cwd": "/w" }));
        let shown = translator.output(&lines(&[
            json!({ "id": "lithe-2", "result": {
                "thread": { "id": THREAD, "cliVersion": "0.172.0" }, "model": "gpt-5.5",
                "activePermissionProfile": { "id": ":workspace" },
                "approvalsReviewer": "user" } }),
            json!({ "id": "lithe-3", "result": { "data": [
                { "id": "gpt-5.5", "model": "gpt-5.5", "displayName": "GPT-5.5" }] } }),
        ]));
        assert!(
            shown
                .events
                .iter()
                .all(|event| event["kind"] != "configOptions"),
            "nothing is offered before the profiles are listed"
        );
        (translator, list["id"].clone())
    }

    #[test]
    fn a_picked_profile_and_reviewer_go_with_the_next_turn() {
        let (mut translator, list) = opened();
        let first = translator.output(&lines(&[json!({ "id": list, "result": {
            "data": [{ "id": ":read-only", "allowed": true },
                { "id": ":workspace", "allowed": true }],
            "nextCursor": "more" } })]));
        assert!(first.events.is_empty(), "nothing before the last page");
        let next = &written(&first)[0];
        assert_eq!(next["method"], "permissionProfile/list");
        assert_eq!(next["params"], json!({ "cwd": "/w", "cursor": "more" }));
        let last = translator.output(&lines(&[json!({ "id": next["id"], "result": {
            "data": [{ "id": ":danger-full-access", "allowed": true }] } })]));
        let offered = &last.events[0];
        let profile = &offered["configOptions"][1];
        assert_eq!(profile["id"], settings::PERMISSIONS);
        assert_eq!(profile["currentValue"], ":workspace");
        assert_eq!(profile["options"][1]["name"], "Ask for approval");
        assert_eq!(offered["configOptions"].as_array().map(Vec::len), Some(2));

        // A reviewer Lithe does not offer cannot be picked.
        assert_eq!(
            translator.set_setting(settings::REVIEWER, "guardian_subagent"),
            Effects::default()
        );
        let picked = translator.set_setting(settings::PERMISSIONS, ":read-only");
        assert!(picked.writes.is_empty());
        assert_eq!(
            picked.events[0]["configOptions"][1]["currentValue"],
            ":read-only"
        );
        assert_eq!(
            picked.events[0]["configOptions"][2]["id"],
            settings::REVIEWER
        );
        translator.set_setting(settings::REVIEWER, "auto_review");
        let started = written(&translator.prompt(1, "look"));
        assert_eq!(started[0]["method"], "turn/start");
        assert_eq!(started[0]["params"]["permissions"], ":read-only");
        assert_eq!(started[0]["params"]["approvalsReviewer"], "auto_review");
        assert!(started[0]["params"].get("sandboxPolicy").is_none());
        assert!(started[0]["params"].get("approvalPolicy").is_none());

        // Codex confirms the pick.
        let confirmed = translator.output(&lines(&[notify(
            "thread/settings/updated",
            json!({ "threadId": THREAD, "threadSettings": {
                "model": "gpt-5.5", "activePermissionProfile": { "id": ":read-only" },
                "approvalsReviewer": "auto_review" } }),
        )]));
        assert!(
            confirmed
                .events
                .iter()
                .all(|event| event["kind"] != "configOptions"),
            "nothing new to report"
        );
        // Permissions no profile names are shown as custom.
        let custom = translator.output(&lines(&[notify(
            "thread/settings/updated",
            json!({ "threadId": THREAD, "threadSettings": {
                "model": "gpt-5.5", "activePermissionProfile": null,
                "approvalsReviewer": "auto_review" } }),
        )]));
        let custom = custom
            .events
            .iter()
            .rfind(|event| event["kind"] == "configOptions")
            .expect("settings");
        assert_eq!(custom["configOptions"][1]["currentValue"], "(custom)");
    }

    /// The first `turn/start` of a thread that opens with `permissions`, its
    /// prompt sent before the profiles are listed.
    fn first_turn(permissions: &str, allowed: bool) -> (Translator, Value, Vec<Value>) {
        let (translator, list) = opened();
        let mut translator =
            translator.with_opening(Opening::of(&json!({ "permissions": permissions })));
        assert!(
            translator.prompt(1, "look").writes.is_empty(),
            "the prompt waits for the permissions"
        );
        let listed = translator.output(&lines(&[json!({ "id": list, "result": { "data": [
            { "id": ":workspace", "allowed": true },
            { "id": ":danger-full-access", "allowed": allowed }] } })]));
        let params = written(&listed)
            .into_iter()
            .find(|line| line["method"] == "turn/start")
            .expect("the prompt")["params"]
            .clone();
        (translator, params, listed.events)
    }

    #[test]
    fn a_thread_opens_with_the_permissions_the_user_wants() {
        let (_, auto, _) = first_turn("auto", true);
        assert_eq!(auto["permissions"], ":workspace");
        assert_eq!(auto["approvalsReviewer"], "auto_review");
        assert!(auto.get("approvalPolicy").is_none());

        let (mut translator, full, _) = first_turn("full", true);
        assert_eq!(full["permissions"], ":danger-full-access");
        assert_eq!(full["approvalPolicy"], "never");
        // Leaving full access has Codex ask again.
        translator.set_setting(settings::PERMISSIONS, ":workspace");
        let next = &written(&translator.prompt(2, "on"))[0]["params"];
        assert_eq!(next["permissions"], ":workspace");
        assert_eq!(next["approvalPolicy"], "on-request");

        let (_, refused, events) = first_turn("full", false);
        assert!(refused.get("permissions").is_none());
        assert!(events
            .iter()
            .any(|event| event["code"] == "codex.fullAccessNotAllowed"));
    }

    #[test]
    fn an_unattended_thread_fails_its_prompt_rather_than_ask() {
        let refusal = |list: &Value| {
            lines(&[json!({ "id": list, "result": { "data": [
                { "id": ":workspace", "allowed": true },
                { "id": ":danger-full-access", "allowed": false }] } })])
        };
        let failed = json!({ "kind": "turnEnded", "turn": 1, "reason": "failed",
            "message": NOT_ALLOWED_UNATTENDED });
        for prompted_first in [true, false] {
            let (translator, list) = opened();
            let mut translator =
                translator.with_opening(Opening::of(&json!({ "unattended": true })));
            let mut effects = Effects::default();
            if prompted_first {
                translator.prompt(1, "look");
                effects = translator.output(&refusal(&list));
            } else {
                translator.output(&refusal(&list));
                let prompt = translator.prompt(1, "look");
                effects.events.extend(prompt.events);
                effects.writes.extend(prompt.writes);
            }
            assert!(effects.events.contains(&failed));
            assert!(!effects
                .writes
                .iter()
                .any(|line| line.contains("turn/start")));
            // The user may go on in the conversation.
            assert!(translator.prompt(2, "on").writes[0].contains("turn/start"));
        }
    }

    #[test]
    fn a_failed_profile_list_offers_the_other_settings() {
        let (mut translator, list) = opened();
        let failed = translator.output(&lines(&[json!({ "id": list,
            "error": { "code": -32600, "message": "experimental" } })]));
        let ids: Vec<&str> = failed.events[0]["configOptions"]
            .as_array()
            .expect("settings")
            .iter()
            .filter_map(|setting| setting["id"].as_str())
            .collect();
        assert_eq!(ids, [settings::MODEL, settings::REVIEWER]);
        assert_eq!(
            translator.set_setting(settings::PERMISSIONS, ":read-only"),
            Effects::default()
        );
    }

    #[test]
    fn a_failed_model_list_offers_nothing() {
        let mut translator = running();
        let failed = translator.output(&lines(&[json!({ "id": "lithe-3",
            "error": { "code": -32603, "message": "offline" } })]));
        assert_eq!(failed, Effects::default());
    }
}
