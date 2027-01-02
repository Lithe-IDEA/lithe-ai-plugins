//! One native session: what the user does goes to the translator, and what it
//! asks for goes to the app server and to Core.

use lithe_plugin_sdk::{
    text_with_links, AgentAttachment, AgentReference, AgentSession, AgentSessionStart,
    FunctionError, PluginError,
};
use serde_json::Value;

use crate::launch::{self, AGENT};
use crate::opening::Opening;
use crate::outbox::{Effects, Outbox};
use crate::translate::Translator;

pub struct CodexSession {
    outbox: Outbox,
    translator: Translator,
}

impl CodexSession {
    /// Starts translating `start`'s session; the app server is initialized
    /// at once, so the thread is ready by the user's first prompt.
    pub fn start(
        start: AgentSessionStart,
        opening: &Value,
        outbox: Outbox,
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
            outbox,
            translator: Translator::new(&start.cwd, start.resume.as_deref())
                .with_tool_commands(start.tool_commands)
                .with_composer_items(start.composer_items)
                .with_opening(Opening::of(opening)),
        };
        let initialize = session.translator.initialize();
        session.outbox.write(&[initialize])?;
        Ok(Box::new(session))
    }

    /// Sends `effects`; Codex is denied a permission request Core refused.
    fn apply(&mut self, effects: Effects) -> Result<(), FunctionError> {
        let translator = &mut self.translator;
        self.outbox.send(effects, |event| translator.refused(event))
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
        // The session is over; a refusal has no one left to tell.
        self.outbox.report(&self.translator.exited().events);
    }
}
