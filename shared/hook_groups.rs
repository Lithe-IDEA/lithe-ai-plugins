//! Hooks kept as `{<Event>: [{matcher?, hooks: [handler]}]}`.

use lithe_plugin_sdk::FunctionError;
use serde_json::{Map, Value};

use crate::configuration::invalid_file;
use crate::hooks::Hook;

/// A group's matcher; an empty one matches everything, as none does.
pub fn matcher(group: &Value) -> Option<&str> {
    group["matcher"]
        .as_str()
        .filter(|matcher| !matcher.is_empty())
}

/// Adds the hook to the events of `root` as a new group after the event's
/// others, unless a group with its matcher has a handler that `runs` its
/// command. Answers whether `root` changed.
pub fn put_hook(
    root: &mut Map<String, Value>,
    hook: &Hook,
    runs: impl Fn(&Value, &str) -> bool,
) -> Result<bool, FunctionError> {
    let events = root
        .entry("hooks")
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or_else(invalid_file)?;
    let groups = events
        .entry(hook.event.clone())
        .or_insert_with(|| Value::Array(Vec::new()))
        .as_array_mut()
        .ok_or_else(invalid_file)?;
    let present = groups.iter().any(|group| {
        matcher(group) == hook.matcher.as_deref()
            && group["hooks"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|handler| runs(handler, &hook.command))
    });
    if present {
        return Ok(false);
    }
    let mut group = Map::new();
    if let Some(matcher) = &hook.matcher {
        group.insert("matcher".into(), matcher.clone().into());
    }
    group.insert("hooks".into(), Value::Array(vec![hook.handler()]));
    groups.push(group.into());
    Ok(true)
}
