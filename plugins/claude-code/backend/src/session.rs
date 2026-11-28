//! One native session: the translator's effects sent through the host.
//!
//! Lines go to the CLI and events to Core in batches of 256, the most one
//! request takes. Core refuses a whole batch when one event is wrong; the
//! events are then sent one at a time, so the rest still reach the user, and
//! a refused permission request is denied to the CLI instead of left waiting.
//! Diagnostics carry only a category code, once per code and session.

use std::collections::HashSet;
use std::fs::File;
use std::io::Read;

use base64::Engine;
use lithe_plugin_sdk::{
    AgentImage, AgentSession, AgentSessionHandle, AgentSessionStart, Diagnostics, FunctionError,
    PluginError,
};

use crate::launch::AGENT;
use crate::translate::{Effects, Translator};

/// Lines or events one host request takes.
const BATCH: usize = 256;
/// Core's answer when the session already ended.
const SESSION_GONE: i64 = -32016;
/// Bytes of one image sent to the CLI. The Messages API takes an image of at
/// most 5 MB in base64, which is 3.75 MiB of bytes; Core already keeps the
/// images of one prompt under 10 MiB, so the line stays under Core's 16 MiB
/// write limit.
const MAX_IMAGE_BYTES: u64 = 3 * 1024 * 1024 + 768 * 1024;
/// What the user is told when an image is too large for Claude Code.
const IMAGE_TOO_LARGE: &str = "Claude Code takes images of at most 3.75 MB.";
/// What the user is told when an image could no longer be read.
const IMAGE_UNREADABLE: &str = "An image of this prompt could not be read.";

pub struct ClaudeSession {
    handle: AgentSessionHandle,
    diagnostics: Diagnostics,
    translator: Translator,
    noted: HashSet<&'static str>,
}

impl ClaudeSession {
    /// Starts translating `start`'s session; the CLI is asked to open its
    /// control channel at once, before the user's first prompt.
    pub fn start(
        start: AgentSessionStart,
        handle: AgentSessionHandle,
        diagnostics: Diagnostics,
    ) -> Result<Box<dyn AgentSession>, FunctionError> {
        if start.agent_id != AGENT {
            return Err(PluginError::new(
                "claude.session.unknownAgent",
                "This plugin translates only the claude agent.",
            )
            .into());
        }
        let mut session = Self {
            handle,
            diagnostics,
            translator: Translator::default(),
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

/// The bytes of the image at `path` in base64, read up to
/// [`MAX_IMAGE_BYTES`]. Core checked the file when the user sent it; it may
/// have changed or gone since.
fn read_image(path: &str) -> Result<String, &'static str> {
    let file = File::open(path).map_err(|_| IMAGE_UNREADABLE)?;
    let mut bytes = Vec::new();
    file.take(MAX_IMAGE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| IMAGE_UNREADABLE)?;
    if bytes.is_empty() {
        return Err(IMAGE_UNREADABLE);
    }
    if bytes.len() as u64 > MAX_IMAGE_BYTES {
        return Err(IMAGE_TOO_LARGE);
    }
    Ok(base64::engine::general_purpose::STANDARD.encode(bytes))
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

impl AgentSession for ClaudeSession {
    fn output(&mut self, lines: Vec<String>) -> Result<(), FunctionError> {
        let effects = self.translator.output(&lines);
        self.apply(effects)
    }

    fn prompt(&mut self, turn: u64, text: String) -> Result<(), FunctionError> {
        let effects = self.translator.prompt(turn, &text);
        self.send_prompt(effects)
    }

    fn prompt_images(
        &mut self,
        turn: u64,
        text: String,
        images: Vec<AgentImage>,
    ) -> Result<(), FunctionError> {
        let mut encoded = Vec::with_capacity(images.len());
        for image in images {
            match read_image(&image.path) {
                Ok(data) => encoded.push((image.mime_type, data)),
                Err(message) => {
                    // Neither the path nor the bytes are noted.
                    self.note("session.imageRefused");
                    let effects = self.translator.refuse_prompt(turn, message);
                    return self.apply(effects);
                }
            }
        }
        let effects = self.translator.prompt_images(turn, &text, &encoded);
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

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn images_are_read_in_base64_within_the_limit() {
        let dir = std::env::temp_dir().join(format!("lithe-claude-image-{}", std::process::id()));
        fs::create_dir_all(&dir).expect("scratch");
        let small = dir.join("small.png");
        fs::write(&small, b"\x89PNG\r\n\x1a\n").expect("small");
        let large = dir.join("large.png");
        fs::write(&large, vec![0u8; MAX_IMAGE_BYTES as usize + 1]).expect("large");
        let empty = dir.join("empty.png");
        fs::write(&empty, b"").expect("empty");

        assert_eq!(
            read_image(small.to_str().expect("path")),
            Ok("iVBORw0KGgo=".to_string())
        );
        assert_eq!(
            read_image(large.to_str().expect("path")),
            Err(IMAGE_TOO_LARGE)
        );
        assert_eq!(
            read_image(empty.to_str().expect("path")),
            Err(IMAGE_UNREADABLE)
        );
        let gone = dir.join("gone.png");
        assert_eq!(
            read_image(gone.to_str().expect("path")),
            Err(IMAGE_UNREADABLE)
        );
        fs::remove_dir_all(&dir).expect("cleanup");
    }
}
