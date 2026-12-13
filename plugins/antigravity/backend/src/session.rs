//! One native Antigravity session: sends `translate.rs` effects through the host.

use std::collections::HashSet;
use std::fs;

use lithe_plugin_sdk::{
    text_with_links, AgentAttachment, AgentQuestionAnswer, AgentReference, AgentSession,
    AgentSessionHandle, AgentSessionStart, Diagnostics, FunctionError, PluginError,
};

use crate::configuration;
use crate::images::{self, Limits};
use crate::launch::{self, AGENT};
use crate::translate::{Effects, ImageBlock, Translator};

/// Lines or events one host request takes.
const BATCH: usize = 256;
/// Core's answer when the session already ended.
const SESSION_GONE: i64 = -32016;

pub struct AntigravitySession {
    handle: AgentSessionHandle,
    diagnostics: Diagnostics,
    translator: Translator,
    noted: HashSet<&'static str>,
}

impl AntigravitySession {
    pub fn start(
        start: AgentSessionStart,
        handle: AgentSessionHandle,
        diagnostics: Diagnostics,
    ) -> Result<Box<dyn AgentSession>, FunctionError> {
        if start.agent_id != AGENT {
            return Err(PluginError::new(
                "antigravity.session.unknownAgent",
                "This plugin translates only the antigravity agent.",
            )
            .into());
        }
        if start
            .resume
            .as_deref()
            .is_some_and(|id| !launch::session_id(id))
        {
            return Err(PluginError::new(
                "antigravity.session.invalidResume",
                "The session to resume is not an Antigravity conversation ID.",
            )
            .into());
        }
        let mut session = Self {
            handle,
            diagnostics,
            translator: Translator::new(&start.cwd, start.resume.as_deref())
                .with_tool_commands(start.tool_commands)
                .with_composer_items(start.composer_items)
                .with_mcp_servers(&if start.composer_items {
                    configuration::user_home()
                        .map(|home| configuration::mcp_server_names(&home))
                        .unwrap_or_default()
                } else {
                    Vec::new()
                }),
            noted: HashSet::new(),
        };
        let init = session.translator.initialize();
        session.write(&[init])?;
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
        let mut cancellations = Vec::new();
        let mut notices = Vec::new();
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
                    let refused = self.translator.refused(event);
                    cancellations.extend(refused.writes);
                    notices.extend(refused.events);
                }
            }
        }
        if !notices.is_empty() {
            // The notice only explains the cancellation; it must not stop it.
            let _ = self.handle.report(&notices);
        }
        self.write(&cancellations)
    }

    /// The prompt text with file links, and each attached image as ACP takes it.
    fn content(
        &mut self,
        text: String,
        attachments: Vec<AgentAttachment>,
    ) -> (String, Vec<ImageBlock>) {
        let (image_attachments, files): (Vec<_>, Vec<_>) =
            attachments.into_iter().partition(AgentAttachment::is_image);
        let text = text_with_links(&text, &files);
        let limits = Limits::of(image_attachments.len());
        let mut blocks = Vec::new();
        for attachment in image_attachments {
            let media_type = attachment.mime_type.as_deref().unwrap_or("image/png");
            match fs::read(&attachment.path)
                .ok()
                .and_then(|bytes| images::prepare(&bytes, media_type, limits).ok())
            {
                Some(prepared) => blocks.push(ImageBlock {
                    media_type: prepared.media_type,
                    data: prepared.data,
                }),
                None => self.note("session.imageSkipped"),
            }
        }
        (text, blocks)
    }

    fn send_prompt(&mut self, effects: Effects) -> Result<(), FunctionError> {
        let sent = self.apply(effects);
        if sent.is_err() {
            self.translator.abandon();
        }
        sent
    }
}

impl AgentSession for AntigravitySession {
    fn prompt_references(
        &mut self,
        turn: u64,
        text: String,
        attachments: Vec<AgentAttachment>,
        references: Vec<AgentReference>,
    ) -> Result<(), FunctionError> {
        let text = crate::composer::prompt_text(&text, &references);
        self.prompt_attachments(turn, text, attachments)
    }

    fn steer_references(
        &mut self,
        turn: u64,
        input: String,
        text: String,
        attachments: Vec<AgentAttachment>,
        references: Vec<AgentReference>,
    ) -> Result<(), FunctionError> {
        let text = crate::composer::prompt_text(&text, &references);
        self.steer(turn, input, text, attachments)
    }

    fn steer(
        &mut self,
        turn: u64,
        input: String,
        text: String,
        attachments: Vec<AgentAttachment>,
    ) -> Result<(), FunctionError> {
        let (text, blocks) = self.content(text, attachments);
        // The SDK restores the input when this fails; a turn that already
        // ended is no fault, so it reads as cancelled.
        let effects = self
            .translator
            .steer(turn, &input, &text, blocks)
            .map_err(|_| FunctionError::Cancelled)?;
        let sent = self.apply(effects);
        if sent.is_err() {
            self.translator.abandon_steer();
        }
        sent
    }

    fn answer_question(
        &mut self,
        _turn: u64,
        request: String,
        answers: Vec<AgentQuestionAnswer>,
        cancelled: bool,
    ) -> Result<(), FunctionError> {
        let effects = self
            .translator
            .answer_question(&request, &answers, cancelled)
            .map_err(|message| PluginError::new("antigravity.question.invalidAnswer", message))?;
        self.apply(effects)
    }

    fn output(&mut self, lines: Vec<String>) -> Result<(), FunctionError> {
        let effects = self.translator.output(&lines);
        self.apply(effects)
    }

    fn prompt(&mut self, turn: u64, text: String) -> Result<(), FunctionError> {
        let effects = self.translator.prompt(turn, &text, Vec::new());
        self.send_prompt(effects)
    }

    fn prompt_attachments(
        &mut self,
        turn: u64,
        text: String,
        attachments: Vec<AgentAttachment>,
    ) -> Result<(), FunctionError> {
        let (text, blocks) = self.content(text, attachments);
        let effects = self.translator.prompt(turn, &text, blocks);
        self.send_prompt(effects)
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
            let _ = self.handle.report(&effects.events);
        }
    }
}
