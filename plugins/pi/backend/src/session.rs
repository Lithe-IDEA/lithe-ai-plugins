//! One native session: what the user does goes to the translator, and what it
//! asks for goes to Pi and to Core.

use lithe_plugin_sdk::{
    text_with_links, AgentAttachment, AgentQuestionAnswer, AgentReference, AgentSession,
    AgentSessionStart, FunctionError, PluginError,
};
use serde_json::{json, Value};

use crate::images::{self, Limits};
use crate::launch::{self, Cli};
use crate::outbox::{Effects, Outbox};
use crate::references::prompt_text;
use crate::translate::Translator;

pub struct PiSession {
    outbox: Outbox,
    translator: Translator,
}

impl PiSession {
    /// Starts translating `start`'s session; the state, models and thinking
    /// levels are asked for at once, so the thread is ready by the user's
    /// first prompt.
    pub fn start(
        start: AgentSessionStart,
        _opening: &Value,
        outbox: Outbox,
    ) -> Result<Box<dyn AgentSession>, FunctionError> {
        let Some(cli) = Cli::of(&start.agent_id) else {
            return Err(PluginError::new(
                "pi.session.unknownAgent",
                "This plugin translates only the pi and omp agents.",
            )
            .into());
        };
        if start
            .resume
            .as_deref()
            .is_some_and(|id| !launch::session_id(id))
        {
            return Err(PluginError::new(
                "pi.session.invalidResume",
                format!("The session to resume is not a {} session ID.", cli.name()),
            )
            .into());
        }
        let mut session = Self {
            outbox,
            translator: Translator::new(cli, &start.cwd)
                .with_tool_commands(start.tool_commands)
                .with_composer_items(start.composer_items),
        };
        let start = session.translator.start();
        session.outbox.write(&start.writes)?;
        Ok(Box::new(session))
    }

    /// Sends `effects`; Pi is told a dialog Core refused was cancelled.
    fn apply(&mut self, effects: Effects) -> Result<(), FunctionError> {
        let translator = &mut self.translator;
        self.outbox.send(effects, |event| translator.refused(event))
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

    /// Reads the prompt's images into the base64 blocks Pi takes.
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

    /// Tells the user which image could not go. The caller decides what the
    /// refusal ends: a prompt's turn, or nothing when a steer is refused.
    fn refuse_image(&mut self, name: &str, reason: &str) -> FunctionError {
        let text = format!(
            "The image {name} cannot go to {}: {reason}.",
            self.translator.cli().name()
        );
        self.outbox.report(&[json!({
            "kind": "notice", "level": "error", "text": text,
            "code": "pi.prompt.imageUnreadable",
        })]);
        FunctionError::internal("pi.prompt.imageUnreadable")
    }
}

/// The prompt as Pi takes it: a skill is run by its command.
fn translated(text: &str, references: &[AgentReference]) -> String {
    prompt_text(text, references, |skill| format!("/skill:{skill}"))
}

impl AgentSession for PiSession {
    fn prompt_references(
        &mut self,
        turn: u64,
        text: String,
        attachments: Vec<AgentAttachment>,
        references: Vec<AgentReference>,
    ) -> Result<(), FunctionError> {
        let text = translated(&text, &references);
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
        let text = translated(&text, &references);
        self.steer(turn, input, text, attachments)
    }

    fn output(&mut self, lines: Vec<String>) -> Result<(), FunctionError> {
        let effects = self.translator.output(&lines);
        self.apply(effects)
    }

    fn prompt(&mut self, turn: u64, text: String) -> Result<(), FunctionError> {
        let effects = self.translator.prompt(turn, &text);
        self.send_prompt(effects)
    }

    /// Images go to Pi as base64 blocks; file links are named in the text,
    /// so Pi reads them with its own tools like a file the user mentions.
    fn prompt_attachments(
        &mut self,
        turn: u64,
        text: String,
        attachments: Vec<AgentAttachment>,
    ) -> Result<(), FunctionError> {
        let (images, files): (Vec<_>, Vec<_>) =
            attachments.into_iter().partition(AgentAttachment::is_image);
        let text = text_with_links(&text, &files);
        let images = match self.read_images(&images) {
            Ok(images) => images,
            Err(error) => {
                self.translator.abandon();
                return Err(error);
            }
        };
        let effects = if images.is_empty() {
            self.translator.prompt(turn, &text)
        } else {
            self.translator.prompt_images(turn, &text, &images)
        };
        self.send_prompt(effects)
    }

    /// A steer goes to the running turn; Pi's answer comes later as
    /// `inputResolved`.
    fn steer(
        &mut self,
        turn: u64,
        input: String,
        text: String,
        attachments: Vec<AgentAttachment>,
    ) -> Result<(), FunctionError> {
        let (images, files): (Vec<_>, Vec<_>) =
            attachments.into_iter().partition(AgentAttachment::is_image);
        let text = text_with_links(&text, &files);
        let images = self.read_images(&images)?;
        let effects = self.translator.steer(turn, &input, &text, &images);
        self.apply(effects)
    }

    /// Answers a question with the user's text; Core's answers carry the text
    /// of the one question Pi asks. The question is closed once it is sent.
    fn answer_question(
        &mut self,
        turn: u64,
        request: String,
        answers: Vec<AgentQuestionAnswer>,
        cancelled: bool,
    ) -> Result<(), FunctionError> {
        let text = (!cancelled).then(|| {
            answers
                .iter()
                .map(|answer| answer.text.as_str())
                .filter(|text| !text.is_empty())
                .collect::<Vec<_>>()
                .join("\n")
        });
        let effects = self
            .translator
            .answer_question(turn, &request, text.as_deref());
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
        // The session is over; a refusal has no one left to tell.
        self.outbox.report(&self.translator.exited().events);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lithe_plugin_sdk::AgentComposerKind;

    #[test]
    fn prompt_and_steer_references_use_pi_skill_syntax_without_extra_fields() {
        let references = vec![
            AgentReference {
                kind: AgentComposerKind::Command,
                id: "c".into(),
                name: "plan".into(),
            },
            AgentReference {
                kind: AgentComposerKind::Skill,
                id: "skill:review".into(),
                name: "review".into(),
            },
            AgentReference {
                kind: AgentComposerKind::Mcp,
                id: "m".into(),
                name: "docs".into(),
            },
        ];
        let text = "$review\t/plan  $docs\n$review, $reviewer x$review 中文\u{3000}$review";
        let native = translated(text, &references);
        assert_eq!(native, "/skill:review\t/plan  [MCP server: docs]\n$review, $reviewer x$review 中文\u{3000}/skill:review");
        assert_eq!(translated(text, &[]), text);
        let mut translator = crate::translate::Translator::new(Cli::Pi, "/w");
        let effects =
            translator.prompt_images(1, &native, &[("image/png".into(), "image-bytes".into())]);
        let request: Value = serde_json::from_str(&effects.writes[0]).unwrap();
        assert_eq!(request["message"], native);
        assert_eq!(request["images"][0]["type"], "image");
        assert!(request.get("references").is_none());
        let effects = translator.steer(1, "input-1", &native, &[]);
        let request: Value = serde_json::from_str(&effects.writes[0]).unwrap();
        assert_eq!(request["type"], "steer");
        assert_eq!(request["message"], native);
    }
}
