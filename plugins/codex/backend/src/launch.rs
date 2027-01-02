//! `codex.launch`: the command line of a native session.
//!
//! Core runs the tool the user installed; the plugin only names it and gives
//! the arguments. The session speaks the CLI's app-server protocol on
//! standard input and output: JSON-RPC messages, one per line, with approval
//! prompts sent to Lithe as requests instead of to a terminal. The thread to
//! resume is not on the command line: the session asks for it over the
//! protocol once the server is up.

use lithe_plugin_sdk::{FunctionError, PluginError};
use serde_json::{json, Value};

/// `agents[].id` in plugin.json.
pub const AGENT: &str = "codex";
/// `agents[].tool` in plugin.json.
pub const TOOL: &str = "io.github.lithe-idea.codex:codex";

const ARGUMENTS: &[&str] = &["app-server", "--listen", "stdio://"];
/// For a session that must not ask for permission: Codex's Full Access, over
/// what the user's configuration says.
const UNATTENDED: &[&str] = &[
    "-c",
    "default_permissions=\":danger-full-access\"",
    "-c",
    "approval_policy=\"never\"",
];

/// Answers `{agentID, cwd, resume?, unattended?}` with the tool and its arguments.
pub fn launch(params: &Value) -> Result<Value, FunctionError> {
    if params["agentID"] != AGENT {
        return Err(PluginError::new(
            "codex.launch.unknownAgent",
            "This plugin starts only the codex agent.",
        )
        .into());
    }
    match params.get("resume") {
        None | Some(Value::Null) => {}
        Some(Value::String(id)) if thread_id(id) => {}
        Some(_) => {
            return Err(PluginError::new(
                "codex.launch.invalidResume",
                "The session to resume is not a Codex thread ID.",
            )
            .into())
        }
    }
    let mut arguments = ARGUMENTS.to_vec();
    if params["unattended"] == true {
        arguments.extend(UNATTENDED);
    }
    Ok(json!({ "executable": { "kind": "tool", "tool": TOOL }, "arguments": arguments }))
}

/// A Codex thread ID: a UUID in practice; letters, digits, `-` and `_`,
/// never starting with `-`.
pub fn thread_id(id: &str) -> bool {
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
    fn launches_the_declared_tool_as_an_app_server() {
        let answer = launch(&json!({ "agentID": "codex", "cwd": "/work" })).expect("launch");
        assert_eq!(
            answer,
            json!({ "executable": { "kind": "tool", "tool": TOOL },
                "arguments": ["app-server", "--listen", "stdio://"] })
        );
    }

    #[test]
    fn has_full_access_only_when_unattended() {
        let arguments = |params: Value| launch(&params).expect("launch")["arguments"].clone();
        assert_eq!(
            arguments(json!({ "agentID": "codex", "cwd": "/w", "unattended": true })),
            json!([
                "app-server",
                "--listen",
                "stdio://",
                "-c",
                "default_permissions=\":danger-full-access\"",
                "-c",
                "approval_policy=\"never\""
            ])
        );
        assert_eq!(
            arguments(json!({ "agentID": "codex", "cwd": "/w", "unattended": false })),
            json!(ARGUMENTS)
        );
    }

    #[test]
    fn resumes_only_a_thread_id() {
        let id = "019ac8f2-6f4b-7a53-9d3c-6ad1c3a2f1aa";
        let answer =
            launch(&json!({ "agentID": "codex", "cwd": "/w", "resume": id })).expect("resume");
        // The thread is resumed over the protocol, not on the command line.
        assert_eq!(answer["arguments"].as_array().map(Vec::len), Some(3));
        for bad in [json!("--model"), json!("a b"), json!(""), json!(7)] {
            assert!(launch(&json!({ "agentID": "codex", "cwd": "/w", "resume": bad })).is_err());
        }
        assert!(launch(&json!({ "agentID": "claude", "cwd": "/w" })).is_err());
    }
}
