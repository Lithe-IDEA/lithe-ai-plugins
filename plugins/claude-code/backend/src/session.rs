//! One native session: what the user does goes to the translator, and what it
//! asks for goes to the CLI and to Core.

use std::fs;

use lithe_plugin_sdk::{
    text_with_links, AgentAttachment, AgentReference, AgentSession, AgentSessionStart,
    FunctionError, PluginError,
};
use serde_json::Value;

use crate::images::{self, Limits, Unusable};
use crate::launch::AGENT;
use crate::opening::Opening;
use crate::outbox::{Effects, Outbox};
use crate::references::prompt_text;
use crate::translate::Translator;

/// What the user is told when an image is gone or not one this plugin reads.
const IMAGE_UNREADABLE: &str = "An image of this prompt could not be read.";
/// What the user is told when an image has more pixels than can be scaled.
const IMAGE_TOO_LARGE: &str = "An image of this prompt is too large to scale down for Claude Code.";

pub struct ClaudeSession {
    outbox: Outbox,
    translator: Translator,
}

impl ClaudeSession {
    /// Starts translating `start`'s session; the CLI is asked to open its
    /// control channel at once, before the user's first prompt.
    pub fn start(
        start: AgentSessionStart,
        opening: &Value,
        outbox: Outbox,
    ) -> Result<Box<dyn AgentSession>, FunctionError> {
        if start.agent_id != AGENT {
            return Err(PluginError::new(
                "claude.session.unknownAgent",
                "This plugin translates only the claude agent.",
            )
            .into());
        }
        let mut session = Self {
            outbox,
            translator: Translator::new(start.tool_commands)
                .with_composer_items(start.composer_items),
        };
        let initialize = session.translator.initialize();
        session.outbox.write(&[initialize])?;
        let opened = session.translator.open(Opening::of(opening));
        session.apply(opened)?;
        Ok(Box::new(session))
    }

    /// Sends `effects`; the CLI is denied a permission request Core refused.
    fn apply(&mut self, effects: Effects) -> Result<(), FunctionError> {
        let translator = &mut self.translator;
        self.outbox.send(effects, |event| translator.refused(event))
    }
}

/// The prompt's images as the CLI takes them, `(media type, base64)` in the
/// user's order, each scaled down when the Messages API takes it smaller.
/// Core described each file when the user sent it; it may have changed or
/// gone since.
fn read_images(images: &[AgentAttachment]) -> Result<Vec<(String, String)>, Unusable> {
    let limits = Limits::of(images.len());
    images
        .iter()
        .map(|image| {
            let bytes = fs::read(&image.path).map_err(|_| Unusable::Unreadable)?;
            let media_type = image.mime_type.as_deref().unwrap_or_default();
            let prepared = images::prepare(&bytes, media_type, limits)?;
            Ok((prepared.media_type, prepared.data))
        })
        .collect()
}

impl ClaudeSession {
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

/// The prompt as Claude Code takes it: a skill is run like a command.
fn translated(text: &str, references: &[AgentReference]) -> String {
    prompt_text(text, references, |skill| format!("/{skill}"))
}

impl AgentSession for ClaudeSession {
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
        // Claude's stream-json session advertises steering: false. Preserve
        // the SDK's refusal/recovery path instead of starting another turn.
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

    /// Images go to the CLI as base64 image blocks before the text, the way
    /// the CLI sends a pasted image; file links are named in the text, so the
    /// CLI reads them with its own tools like a file the user mentions.
    fn prompt_attachments(
        &mut self,
        turn: u64,
        text: String,
        attachments: Vec<AgentAttachment>,
    ) -> Result<(), FunctionError> {
        let (images, files): (Vec<_>, Vec<_>) =
            attachments.into_iter().partition(AgentAttachment::is_image);
        let encoded = match read_images(&images) {
            Ok(encoded) => encoded,
            Err(unusable) => {
                // Neither the path nor the bytes are noted.
                let (code, message) = match unusable {
                    Unusable::Unreadable => ("session.imageUnreadable", IMAGE_UNREADABLE),
                    Unusable::TooLarge => ("session.imageTooLarge", IMAGE_TOO_LARGE),
                };
                self.outbox.note(code);
                let effects = self.translator.refuse_prompt(turn, message);
                return self.apply(effects);
            }
        };
        let text = text_with_links(&text, &files);
        let effects = self.translator.prompt_images(turn, &text, &encoded);
        self.send_prompt(effects)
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
        // The session is over; a refusal has no one left to tell.
        self.outbox.report(&self.translator.exited().events);
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use base64::Engine;
    use image::{DynamicImage, ImageFormat, Rgb, RgbImage};

    use super::*;
    use lithe_plugin_sdk::AgentComposerKind;

    fn selected(kind: AgentComposerKind, name: &str) -> AgentReference {
        AgentReference {
            kind,
            id: "opaque-selection".into(),
            name: name.into(),
        }
    }

    #[test]
    fn prompt_references_translate_only_selected_complete_tokens() {
        let references = vec![
            selected(AgentComposerKind::Command, "plan"),
            selected(AgentComposerKind::Skill, "review"),
            selected(AgentComposerKind::Mcp, "docs"),
        ];
        let text =
            "/plan  $review\t$docs\n$review, $reviewer x$review $unselected 中文\u{3000}$review";
        let native = translated(text, &references);
        assert_eq!(native, "/plan  /review\t[MCP server: docs]\n$review, $reviewer x$review $unselected 中文\u{3000}/review");
        assert_eq!(translated(text, &[]), text);
        let mut translator = crate::translate::Translator::new(false);
        let effects =
            translator.prompt_images(1, &native, &[("image/png".into(), "image-bytes".into())]);
        let request: Value = serde_json::from_str(&effects.writes[0]).unwrap();
        assert_eq!(request["message"]["content"][1]["text"], native);
        assert_eq!(request["message"]["content"][0]["type"], "image");
        assert!(request.get("references").is_none());
    }

    fn attachment(path: &std::path::Path, mime_type: Option<&str>) -> AgentAttachment {
        let path = path.to_str().expect("path").to_string();
        AgentAttachment {
            mime_type: mime_type.map(str::to_string),
            name: "image.png".to_string(),
            uri: format!("file://{path}"),
            path,
        }
    }

    #[test]
    fn images_are_read_whole_and_a_gone_or_broken_one_cannot_go() {
        let dir = std::env::temp_dir().join(format!("lithe-claude-image-{}", std::process::id()));
        fs::create_dir_all(&dir).expect("scratch");
        let mut bytes = Vec::new();
        DynamicImage::ImageRgb8(RgbImage::from_pixel(3, 2, Rgb([1, 2, 3])))
            .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
            .expect("encode");
        let small = dir.join("small.png");
        fs::write(&small, &bytes).expect("small");
        let broken = dir.join("broken.png");
        fs::write(&broken, b"\x89PNG\r\n\x1a\n").expect("broken");

        let read = read_images(&[attachment(&small, Some("image/png"))]).expect("read");
        assert_eq!(
            read,
            vec![(
                "image/png".to_string(),
                base64::engine::general_purpose::STANDARD.encode(&bytes)
            )]
        );
        assert_eq!(
            read_images(&[attachment(&broken, Some("image/png"))]),
            Err(Unusable::Unreadable)
        );
        assert_eq!(
            read_images(&[attachment(&dir.join("gone.png"), Some("image/png"))]),
            Err(Unusable::Unreadable)
        );
        fs::remove_dir_all(&dir).expect("cleanup");
    }
}
