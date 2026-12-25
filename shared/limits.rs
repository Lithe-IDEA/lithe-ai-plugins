//! Core's limits on the texts of MCP servers and hooks, in a snapshot and in
//! what it puts.

use serde_json::Value;

const MAX_ARGS: usize = 64;
const MAX_TEXT_BYTES: usize = 4096;
const MAX_TIMEOUT_SECONDS: u64 = 86_400;

/// A command, URL, matcher or argument: at most 4 KiB without NUL.
pub fn text_ok(text: &str) -> bool {
    text.len() <= MAX_TEXT_BYTES && !text.contains('\0')
}

pub fn command_ok(command: &str) -> bool {
    text_ok(command) && !command.trim().is_empty()
}

pub fn web_url(url: &str) -> bool {
    text_ok(url) && (url.starts_with("http://") || url.starts_with("https://"))
}

/// The arguments of a server: at most 64.
pub fn args_ok(args: &[&str]) -> bool {
    args.len() <= MAX_ARGS && args.iter().all(|arg| text_ok(arg))
}

/// A timeout in seconds: a whole number from 1 to 86400.
pub fn timeout_seconds(value: &Value) -> Option<u64> {
    value
        .as_u64()
        .filter(|seconds| (1..=MAX_TIMEOUT_SECONDS).contains(seconds))
}

/// A list of strings; an absent list is empty and anything else is `None`.
pub fn strings(value: &Value) -> Option<Vec<&str>> {
    match value {
        Value::Null => Some(Vec::new()),
        Value::Array(items) => items.iter().map(Value::as_str).collect(),
        _ => None,
    }
}
