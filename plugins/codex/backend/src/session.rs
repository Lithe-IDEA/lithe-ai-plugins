//! One native session: the translator's effects sent through the host.
//!
//! Lines go to the app server and events to Core in batches of 256, the most
//! one request takes. Core refuses a whole batch when one event is wrong; the
//! events are then sent one at a time, so the rest still reach the user, and
//! a refused permission request is denied to Codex instead of left waiting.
//! Diagnostics carry only a category code, once per code and session.

use std::collections::HashSet;

use lithe_plugin_sdk::{
    text_with_links, AgentAttachment, AgentReference, AgentSession, AgentSessionHandle,
    AgentSessionStart, Diagnostics, FunctionError, PluginError,
};

use crate::launch::{self, AGENT};
use crate::translate::{Effects, Translator};

/// Lines or events one host request takes.
const BATCH: usize = 256;
/// Core's answer when the session already ended.
const SESSION_GONE: i64 = -32016;

pub struct CodexSession {
    handle: AgentSessionHandle,
    diagnostics: Diagnostics,
    translator: Translator,
    noted: HashSet<&'static str>,
}

impl CodexSession {
    /// Starts translating `start`'s session; the app server is initialized
    /// at once, so the thread is ready by the user's first prompt.
    pub fn start(
        start: AgentSessionStart,
        handle: AgentSessionHandle,
        diagnostics: Diagnostics,
    ) -> Result<Box<dyn AgentSession>, FunctionError> {
        if start.agent_id != AGENT {
            return Err(PluginError::new(
                "codex.session.unknownAgent",
                "This plugin translates only the codex agent.",
            )
            .into());
        }
        if start
            .resume
            .as_deref()
            .is_some_and(|id| !launch::thread_id(id))
        {
            return Err(PluginError::new(
                "codex.session.invalidResume",
                "The session to resume is not a Codex thread ID.",
            )
            .into());
        }
        let mut session = Self {
            handle,
            diagnostics,
            translator: Translator::new(&start.cwd, start.resume.as_deref())
                .with_tool_commands(start.tool_commands)
                .with_composer_items(start.composer_items),
            noted: HashSet::new(),
        };
        let initialize = session.translator.initialize();
        session.write(&[initialize])?;
        Ok(Box::new(session))
    }

    fn note(&mut self, code: &'static str) {
        if self.noted.insert(code) {
            // A diagnostic that cannot be sent has nowhere else to go.
            let _ = self.diagnostics.degraded("notification", code, None);
        }
    }

    fn write(&mut self, lines: &[String]) -> Result<(), FunctionError> {
        for batch in lines.chunks(BATCH) {
            if let Err(error) = self.handle.write(batch) {
                if error.rpc_code() == Some(SESSION_GONE) {
                    return Ok(());
                }
                self.note("session.writeFailed");
                return Err(error.into());
            }
        }
        Ok(())
    }

    fn apply(&mut self, effects: Effects) -> Result<(), FunctionError> {
        self.write(&effects.writes)?;
        if effects.cli_update_required {
            self.note("session.cliUpdateRequired");
        }
        let mut denials = Vec::new();
        for batch in effects.events.chunks(BATCH) {
            let Err(error) = self.handle.report(batch) else {
                continue;
            };
            if error.rpc_code() == Some(SESSION_GONE) {
                return Ok(());
            }
            self.note("session.eventRefused");
            for event in batch {
                if self.handle.report(std::slice::from_ref(event)).is_err() {
                    denials.extend(self.translator.refused(event).writes);
                }
            }
        }
        self.write(&denials)
    }
}

impl CodexSession {
    /// Sends the effects of a prompt; when they cannot be sent the SDK ends
    /// the turn as failed, so the translator forgets it.
    fn send_prompt(&mut self, effects: Effects) -> Result<(), FunctionError> {
        let sent = self.apply(effects);
        if sent.is_err() {
            self.translator.abandon();
        }
        sent
    }
}

impl AgentSession for CodexSession {
    fn prompt_references(
        &mut self,
        turn: u64,
        text: String,
        attachments: Vec<AgentAttachment>,
        references: Vec<AgentReference>,
    ) -> Result<(), FunctionError> {
        let (images, files): (Vec<_>, Vec<_>) =
            attachments.into_iter().partition(AgentAttachment::is_image);
        let effects = self.translator.prompt_references(
            turn,
            &text_with_links(&text, &files),
            images.into_iter().map(|image| image.path).collect(),
            references,
        );
        self.send_prompt(effects)
    }

    fn steer_references(
        &mut self,
        turn: u64,
        input: String,
        text: String,
        attachments: Vec<AgentAttachment>,
        references: Vec<AgentReference>,
    ) -> Result<(), FunctionError> {
        let (images, files): (Vec<_>, Vec<_>) =
            attachments.into_iter().partition(AgentAttachment::is_image);
        let effects = self.translator.steer_references(
            turn,
            &input,
            &text_with_links(&text, &files),
            images.into_iter().map(|image| image.path).collect(),
            &references,
        );
        self.apply(effects)
    }

    fn output(&mut self, lines: Vec<String>) -> Result<(), FunctionError> {
        let effects = self.translator.output(&lines);
        self.apply(effects)
    }

    fn prompt(&mut self, turn: u64, text: String) -> Result<(), FunctionError> {
        let effects = self.translator.prompt(turn, &text);
        self.send_prompt(effects)
    }

    /// Images go to Codex by path, which it reads itself as it reads an
    /// image the user attaches in its own client; file links are named in the
    /// text, so Codex reads them with its own tools like a file the user
    /// mentions.
    fn prompt_attachments(
        &mut self,
        turn: u64,
        text: String,
        attachments: Vec<AgentAttachment>,
    ) -> Result<(), FunctionError> {
        let (images, files): (Vec<_>, Vec<_>) =
            attachments.into_iter().partition(AgentAttachment::is_image);
        let text = text_with_links(&text, &files);
        let paths = images.into_iter().map(|image| image.path).collect();
        let effects = self.translator.prompt_images(turn, &text, paths);
        self.send_prompt(effects)
    }

    fn steer(
        &mut self,
        turn: u64,
        input: String,
        text: String,
        attachments: Vec<AgentAttachment>,
    ) -> Result<(), FunctionError> {
        let (images, files): (Vec<_>, Vec<_>) =
            attachments.into_iter().partition(AgentAttachment::is_image);
        let effects = self.translator.steer(
            turn,
            &input,
            &text_with_links(&text, &files),
            images.into_iter().map(|i| i.path).collect(),
        );
        self.apply(effects)
    }

    fn answer_question(
        &mut self,
        turn: u64,
        request: String,
        answers: Vec<lithe_plugin_sdk::AgentQuestionAnswer>,
        cancelled: bool,
    ) -> Result<(), FunctionError> {
        let effects = self
            .translator
            .answer_question(turn, &request, &answers, cancelled);
        self.apply(effects)?;
        self.translator.question_delivered(&request);
        Ok(())
    }

    fn cancel(&mut self, turn: u64) -> Result<(), FunctionError> {
        let effects = self.translator.cancel(turn);
        self.apply(effects)
    }

    fn decide_permission(
        &mut self,
        _turn: u64,
        permission: String,
        option: String,
    ) -> Result<(), FunctionError> {
        let effects = self.translator.decide(&permission, &option);
        self.apply(effects)
    }

    fn set_config_option(&mut self, option: String, value: String) -> Result<(), FunctionError> {
        let effects = self.translator.set_setting(&option, &value);
        self.apply(effects)
    }

    fn exited(&mut self, _exit_code: Option<i64>) {
        let effects = self.translator.exited();
        if !effects.events.is_empty() {
            // The session is over; a refusal has no one left to tell.
            let _ = self.handle.report(&effects.events);
        }
    }
}
