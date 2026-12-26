//! What a session's translator asks for, sent through the host.
//!
//! Lines go to the CLI and events to Core in batches of 256, the most one
//! request takes. Core refuses a whole batch when one event is wrong; the
//! events are then sent one at a time, so the rest still reach the user, and
//! the translator answers the CLI for a refused one, such as a permission
//! request, instead of leaving it waiting. Diagnostics carry only a category
//! code, once per code and session.

use std::{collections::HashSet, io::Write, process::ChildStdin};

use lithe_plugin_sdk::{AgentSessionHandle, Diagnostics, FunctionError};
use serde_json::Value;

/// Lines or events one host request takes.
const BATCH: usize = 256;
/// Core's answer when the session already ended.
const SESSION_GONE: i64 = -32016;

/// The lines to write and the events to report, in order.
#[derive(Debug, Default, PartialEq)]
pub struct Effects {
    pub writes: Vec<String>,
    pub events: Vec<Value>,
}

impl Effects {
    pub fn write(&mut self, line: Value) {
        // A serialized JSON value has no raw line break.
        self.writes.push(line.to_string());
    }

    pub fn event(&mut self, event: Value) {
        self.events.push(event);
    }
}

/// One session's way to the CLI and to Core.
pub struct Outbox {
    input: Option<ChildStdin>,
    handle: AgentSessionHandle,
    diagnostics: Diagnostics,
    noted: HashSet<&'static str>,
}

impl Outbox {
    pub fn new(
        handle: AgentSessionHandle,
        diagnostics: Diagnostics,
        input: Option<ChildStdin>,
    ) -> Self {
        Self {
            input,
            handle,
            diagnostics,
            noted: HashSet::new(),
        }
    }

    /// Logs a degradation, once per code.
    pub fn note(&mut self, code: &'static str) {
        if self.noted.insert(code) {
            // A diagnostic that cannot be sent has nowhere else to go.
            let _ = self.diagnostics.degraded("notification", code, None);
        }
    }

    /// Writes `lines` to the CLI. A session that already ended takes none,
    /// which is no fault.
    pub fn write(&mut self, lines: &[String]) -> Result<(), FunctionError> {
        if let Some(input) = &mut self.input {
            for line in lines {
                input.write_all(line.as_bytes())?;
                input.write_all(b"\n")?;
            }
            return Ok(());
        }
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

    /// Writes and reports `effects`. `refused` gives what follows an event
    /// Core did not take.
    pub fn send(
        &mut self,
        effects: Effects,
        mut refused: impl FnMut(&Value) -> Effects,
    ) -> Result<(), FunctionError> {
        self.write(&effects.writes)?;
        let mut answers = Effects::default();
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
                    let answer = refused(event);
                    answers.writes.extend(answer.writes);
                    answers.events.extend(answer.events);
                }
            }
        }
        // An event only explains the answer; it must not stop it.
        self.report(&answers.events);
        self.write(&answers.writes)
    }

    /// Reports `events` with no one left to tell when Core takes none.
    pub fn report(&self, events: &[Value]) {
        if !events.is_empty() {
            let _ = self.handle.report(events);
        }
    }
}
