//! One native Antigravity session: sends `translate.rs` effects through the host.

use std::fs;

use lithe_plugin_sdk::{
    text_with_links, AgentAttachment, AgentQuestionAnswer, AgentReference, AgentSession,
    AgentSessionStart, FunctionError, PluginError,
};
use serde_json::Value;

use crate::configuration;
use crate::images::{self, Limits};
use crate::launch::{self, AGENT};
use crate::opening::Opening;
use crate::outbox::{Effects, Outbox};
use crate::references::prompt_text;
use crate::translate::{ImageBlock, Translator};

pub struct AntigravitySession {
    outbox: Outbox,
    translator: Translator,
}

impl AntigravitySession {
    pub fn start(
        start: AgentSessionStart,
        opening: &Value,
        outbox: Outbox,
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
            outbox,
            translator: Translator::new(&start.cwd, start.resume.as_deref())
                .with_tool_commands(start.tool_commands)
                .with_composer_items(start.composer_items)
                .with_opening(Opening::of(opening))
                .with_mcp_servers(&if start.composer_items {
                    configuration::user_home()
                        .map(|home| configuration::mcp_server_names(&home))
                        .unwrap_or_default()
                } else {
                    Vec::new()
                }),
        };
        let init = session.translator.initialize();
        session.outbox.write(&[init])?;
        Ok(Box::new(session))
    }

    /// Sends `effects`; agy is told a request Core refused was cancelled.
    fn apply(&mut self, effects: Effects) -> Result<(), FunctionError> {
        let translator = &mut self.translator;
        self.outbox.send(effects, |event| translator.refused(event))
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
                None => self.outbox.note("session.imageSkipped"),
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

/// The prompt as agy takes it: ACP has no syntax for a skill, so its name
/// goes in brackets.
fn translated(text: &str, references: &[AgentReference]) -> String {
    prompt_text(text, references, |skill| format!("[Skill: {skill}]"))
}

impl AgentSession for AntigravitySession {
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
        self.outbox.report(&effects.events);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lithe_plugin_sdk::AgentComposerKind;
    use serde_json::json;

    #[test]
    fn references_stay_in_supported_acp_text_blocks_including_queued_prompts() {
        let references = vec![
            AgentReference {
                kind: AgentComposerKind::Command,
                id: "c".into(),
                name: "plan".into(),
            },
            AgentReference {
                kind: AgentComposerKind::Skill,
                id: "s".into(),
                name: "review".into(),
            },
            AgentReference {
                kind: AgentComposerKind::Mcp,
                id: "m".into(),
                name: "docs".into(),
            },
        ];
        let text = "/plan  $review\t$docs\n$review, $reviewer x$review 中文\u{3000}$review";
        let native = translated(text, &references);
        assert_eq!(native, "/plan  [Skill: review]\t[MCP server: docs]\n$review, $reviewer x$review 中文\u{3000}[Skill: review]");
        assert_eq!(translated(text, &[]), text);
        let mut translator = crate::translate::Translator::new("/w", None);
        translator.initialize();
        assert!(translator
            .prompt(
                1,
                &native,
                vec![crate::translate::ImageBlock {
                    media_type: "image/png".into(),
                    data: "image-bytes".into(),
                }]
            )
            .writes
            .is_empty());
        translator.output(&[json!({ "id": 1, "result": { "protocolVersion": 1 } }).to_string()]);
        let effects =
            translator.output(&[json!({ "id": 2, "result": { "sessionId": "s1" } }).to_string()]);
        let request: Value = serde_json::from_str(&effects.writes[0]).unwrap();
        assert_eq!(request["method"], "session/prompt");
        assert_eq!(request["params"]["prompt"][0]["type"], "image");
        assert_eq!(request["params"]["prompt"][1]["text"], native);
        assert!(request["params"].get("references").is_none());
    }
}
