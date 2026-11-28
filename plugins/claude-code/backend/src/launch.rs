//! `claude.launch`: the command line of a native session.
//!
//! Core runs the tool the user installed; the plugin only names it and gives
//! the arguments. The session speaks the CLI's stream-json protocol: one JSON
//! message per line in both directions, with permission prompts sent to
//! standard output as control requests instead of to a terminal.

use lithe_plugin_sdk::{FunctionError, PluginError};
use serde_json::{json, Value};

/// `agents[].id` in plugin.json.
pub const AGENT: &str = "claude";
/// `agents[].tool` in plugin.json.
pub const TOOL: &str = "io.github.lithe-idea.claude-code:claude";

const ARGUMENTS: &[&str] = &[
    "--print",
    "--input-format",
    "stream-json",
    "--output-format",
    "stream-json",
    // stream-json output needs --verbose in print mode.
    "--verbose",
    // Text and thinking arrive as they are written, not once per block.
    "--include-partial-messages",
    // Tool permissions come to Lithe as can_use_tool control requests.
    "--permission-prompt-tool",
    "stdio",
];

/// Answers `{agentID, cwd, resume?}` with the tool and its arguments.
pub fn launch(params: &Value) -> Result<Value, FunctionError> {
    if params["agentID"] != AGENT {
        return Err(PluginError::new(
            "claude.launch.unknownAgent",
            "This plugin starts only the claude agent.",
        )
        .into());
    }
    let mut arguments: Vec<String> = ARGUMENTS.iter().map(|a| a.to_string()).collect();
    match params.get("resume") {
        None | Some(Value::Null) => {}
        Some(Value::String(id)) if session_id(id) => {
            arguments.push("--resume".into());
            arguments.push(id.clone());
        }
        Some(_) => {
            return Err(PluginError::new(
                "claude.launch.invalidResume",
                "The session to resume is not a Claude Code session ID.",
            )
            .into())
        }
    }
    Ok(json!({ "executable": { "kind": "tool", "tool": TOOL }, "arguments": arguments }))
}

/// A Claude Code session ID: a UUID in practice; letters, digits, `-` and
/// `_`, never starting with `-`, so it cannot be read as an option.
pub fn session_id(id: &str) -> bool {
    (1..=256).contains(&id.len())
        && !id.starts_with('-')
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launches_the_declared_tool_in_stream_json() {
        let answer = launch(&json!({ "agentID": "claude", "cwd": "/work" })).expect("launch");
        assert_eq!(
            answer["executable"],
            json!({ "kind": "tool", "tool": TOOL })
        );
        let arguments = answer["arguments"].as_array().expect("arguments");
        assert_eq!(arguments[0], "--print");
        assert!(arguments.contains(&json!("--permission-prompt-tool")));
        assert!(!arguments.contains(&json!("--resume")));
        assert!(answer.get("environment").is_none());
    }

    #[test]
    fn resumes_only_a_session_id() {
        let id = "0b9e6e0c-6f4b-4a53-9d3c-6ad1c3a2f1aa";
        let answer =
            launch(&json!({ "agentID": "claude", "cwd": "/w", "resume": id })).expect("resume");
        let arguments = answer["arguments"].as_array().expect("arguments");
        assert_eq!(arguments[arguments.len() - 2], "--resume");
        assert_eq!(arguments[arguments.len() - 1], id);
        for bad in [json!("--model"), json!("a b"), json!(""), json!(7)] {
            assert!(launch(&json!({ "agentID": "claude", "cwd": "/w", "resume": bad })).is_err());
        }
        assert!(launch(&json!({ "agentID": "codex", "cwd": "/w" })).is_err());
    }
}
