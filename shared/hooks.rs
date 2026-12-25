//! Command hooks as a snapshot gives them and as Core puts them.
//!
//! The plugin's `configuration` has the `EVENTS` its CLI runs hooks for and
//! refuses the others.

use lithe_plugin_sdk::FunctionError;
use serde_json::{Map, Value};

use crate::configuration::{invalid_params, unsupported_event, EVENTS};
use crate::limits::{command_ok, text_ok, timeout_seconds};

/// The most hooks a snapshot holds.
pub const MAX_HOOKS: usize = 256;

/// A hook as a snapshot gives it, without its origin; `None` when Core would
/// refuse it. A timeout Core does not keep is left out.
pub fn hook(
    event: &str,
    matcher: Option<&str>,
    command: &str,
    timeout: &Value,
) -> Option<Map<String, Value>> {
    if !command_ok(command) || !matcher.is_none_or(text_ok) {
        return None;
    }
    let mut hook = Map::new();
    hook.insert("event".into(), event.into());
    if let Some(matcher) = matcher {
        hook.insert("matcher".into(), matcher.into());
    }
    hook.insert("command".into(), command.into());
    if let Some(timeout) = timeout_seconds(timeout) {
        hook.insert("timeoutSeconds".into(), timeout.into());
    }
    Some(hook)
}

/// A hook the library puts or removes; a removal ignores the timeout.
pub struct Hook {
    pub event: String,
    /// `None` matches everything, as an empty matcher does.
    pub matcher: Option<String>,
    pub command: String,
    pub timeout: Option<u64>,
}

impl Hook {
    pub fn of(hook: &Value) -> Result<Self, FunctionError> {
        let event = hook["event"].as_str().ok_or_else(invalid_params)?;
        if !EVENTS.contains(&event) {
            return Err(unsupported_event());
        }
        let matcher = match &hook["matcher"] {
            Value::Null => None,
            Value::String(matcher) if text_ok(matcher) => {
                (!matcher.is_empty()).then(|| matcher.clone())
            }
            _ => return Err(invalid_params()),
        };
        let command = hook["command"]
            .as_str()
            .filter(|command| command_ok(command))
            .ok_or_else(invalid_params)?;
        let timeout = match &hook["timeoutSeconds"] {
            Value::Null => None,
            seconds => Some(timeout_seconds(seconds).ok_or_else(invalid_params)?),
        };
        Ok(Self {
            event: event.to_string(),
            matcher,
            command: command.to_string(),
            timeout,
        })
    }

    /// The hook as a handler of the CLI's file.
    pub fn handler(&self) -> Value {
        let mut handler = Map::new();
        handler.insert("type".into(), "command".into());
        handler.insert("command".into(), self.command.clone().into());
        if let Some(timeout) = self.timeout {
            handler.insert("timeout".into(), timeout.into());
        }
        handler.into()
    }
}
