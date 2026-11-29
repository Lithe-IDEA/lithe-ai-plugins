//! One native session: the translator's effects sent through the host.
//!
//! Lines go to PiG's standard input and events to Core in batches of 256, the
//! most one request takes. Core refuses a whole batch when one event is wrong;
//! the events are then sent one at a time, so the rest still reach the user,
//! and a refused permission request is cancelled in PiG instead of left
//! waiting. Diagnostics carry only a category code, once per code and
//! session.

use std::collections::HashSet;

use lithe_plugin_sdk::{
    text_with_links, AgentAttachment, AgentSession, AgentSessionHandle, AgentSessionStart,
    Diagnostics, FunctionError, PluginError,
};
use serde_json::json;

use crate::images::{self, Limits};
use crate::launch::{self, AGENT};
use crate::translate::{Effects, Translator};

/// Lines or events one host request takes.
const BATCH: usize = 256;
/// Core's answer when the session already ended.
const SESSION_GONE: i64 = -32016;

pub struct PigSession {
    handle: AgentSessionHandle,
    diagnostics: Diagnostics,
    translator: Translator,
    noted: HashSet<&'static str>,
}

impl PigSession {
    /// Starts translating `start`'s session; the state, models and thinking
    /// levels are asked for at once, so the thread is ready by the user's
    /// first prompt.
    pub fn start(
        start: AgentSessionStart,
        handle: AgentSessionHandle,
        diagnostics: Diagnostics,
    ) -> Result<Box<dyn AgentSession>, FunctionError> {
        if start.agent_id != AGENT {
            return Err(PluginError::new(
                "pig.session.unknownAgent",
                "This plugin translates only the pig agent.",
            )
            .into());
        }
        if start
            .resume
            .as_deref()
            .is_some_and(|id| !launch::session_id(id))
        {
            return Err(PluginError::new(
                "pig.session.invalidResume",
                "The session to resume is not a PiG session ID.",
            )
            .into());
        }
        let mut session = Self {
            handle,
            diagnostics,
            translator: Translator::new(&start.cwd),
            noted: HashSet::new(),
        };
        let start = session.translator.start();
        session.write(&start.writes)?;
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

    /// Sends the effects of a prompt; when they cannot be sent the SDK ends
    /// the turn as failed, so the translator forgets it.
    fn send_prompt(&mut self, effects: Effects) -> Result<(), FunctionError> {
        let sent = self.apply(effects);
        if sent.is_err() {
            self.translator.abandon();
        }
        sent
    }

    /// Reads the prompt's images into the base64 blocks PiG takes.
    fn read_images(
        &mut self,
        attachments: &[AgentAttachment],
    ) -> Result<Vec<(String, String)>, FunctionError> {
        let limits = Limits::of(attachments.len());
        let mut images = Vec::new();
        for attachment in attachments {
            let media_type = attachment.mime_type.as_deref().unwrap_or("image/png");
            let bytes = std::fs::read(&attachment.path)
                .map_err(|_| self.refuse_image(&attachment.name, "that could not be read"))?;
            let prepared = images::prepare(&bytes, media_type, limits).map_err(|error| {
                let reason = match error {
                    images::Unusable::TooLarge => "that is too large",
                    images::Unusable::Unreadable => "that is not an image this plugin can read",
                };
                self.refuse_image(&attachment.name, reason)
            })?;
            images.push((prepared.media_type, prepared.data));
        }
        Ok(images)
    }

    /// Tells the user which image could not go, and ends the turn as failed.
    fn refuse_image(&mut self, name: &str, reason: &str) -> FunctionError {
        let text = format!("The image {name} cannot go to PiG: {reason}.");
        let _ = self.handle.report(&[json!({
            "kind": "notice", "level": "error", "text": text,
            "code": "pig.prompt.imageUnreadable",
        })]);
        self.translator.abandon();
        FunctionError::internal("pig.prompt.imageUnreadable")
    }
}

impl AgentSession for PigSession {
    fn output(&mut self, lines: Vec<String>) -> Result<(), FunctionError> {
        let effects = self.translator.output(&lines);
        self.apply(effects)
    }

    fn prompt(&mut self, turn: u64, text: String) -> Result<(), FunctionError> {
        let effects = self.translator.prompt(turn, &text);
        self.send_prompt(effects)
    }

    /// Images go to PiG as base64 blocks; file links are named in the text,
    /// so PiG reads them with its own tools like a file the user mentions.
    fn prompt_attachments(
        &mut self,
        turn: u64,
        text: String,
        attachments: Vec<AgentAttachment>,
    ) -> Result<(), FunctionError> {
        let (images, files): (Vec<_>, Vec<_>) =
            attachments.into_iter().partition(AgentAttachment::is_image);
        let text = text_with_links(&text, &files);
        let images = self.read_images(&images)?;
        let effects = if images.is_empty() {
            self.translator.prompt(turn, &text)
        } else {
            self.translator.prompt_images(turn, &text, &images)
        };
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
            // The session is over; a refusal has no one left to tell.
            let _ = self.handle.report(&effects.events);
        }
    }
}
