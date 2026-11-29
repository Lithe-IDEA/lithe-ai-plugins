//! `pig.launch`: the command line of a native session.
//!
//! Core runs the tool the user installed; the plugin only names it and gives
//! the arguments. The session speaks PiG's RPC protocol: JSON records, one per
//! line, on standard input and output. The session to resume is named on the
//! command line, because PiG opens it before it reads the first command.

use lithe_plugin_sdk::{FunctionError, PluginError};
use serde_json::{json, Value};

/// `agents[].id` in plugin.json.
pub const AGENT: &str = "pig";
/// `agents[].tool` in plugin.json.
pub const TOOL: &str = "io.github.lithe-idea.pig:pig";

const ARGUMENTS: &[&str] = &["--mode", "rpc"];

/// Answers `{agentID, cwd, resume?}` with the tool and its arguments.
pub fn launch(params: &Value) -> Result<Value, FunctionError> {
    if params["agentID"] != AGENT {
        return Err(PluginError::new(
            "pig.launch.unknownAgent",
            "This plugin starts only the pig agent.",
        )
        .into());
    }
    let mut arguments: Vec<String> = ARGUMENTS.iter().map(|a| a.to_string()).collect();
    match params.get("resume") {
        None | Some(Value::Null) => {}
        Some(Value::String(id)) if session_id(id) => {
            arguments.push("--session".into());
            arguments.push(id.clone());
        }
        Some(_) => {
            return Err(PluginError::new(
                "pig.launch.invalidResume",
                "The session to resume is not a PiG session ID.",
            )
            .into())
        }
    }
    Ok(json!({ "executable": { "kind": "tool", "tool": TOOL }, "arguments": arguments }))
}

/// A PiG session ID: a UUID in practice; letters, digits, `-` and `_`,
/// never starting with `-`, so it cannot be read as an option.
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
    fn launches_the_declared_tool_in_rpc_mode() {
        let answer = launch(&json!({ "agentID": "pig", "cwd": "/work" })).expect("launch");
        assert_eq!(
            answer,
            json!({ "executable": { "kind": "tool", "tool": TOOL },
                "arguments": ["--mode", "rpc"] })
        );
    }

    #[test]
    fn resumes_only_a_session_id() {
        let id = "01a22786-3119-737e-9fe8-5c7e35ab0732";
        let answer =
            launch(&json!({ "agentID": "pig", "cwd": "/w", "resume": id })).expect("resume");
        assert_eq!(
            answer["arguments"],
            json!(["--mode", "rpc", "--session", id])
        );
        for bad in [json!("--model"), json!("a b"), json!(""), json!(7)] {
            assert!(launch(&json!({ "agentID": "pig", "cwd": "/w", "resume": bad })).is_err());
        }
        assert!(launch(&json!({ "agentID": "codex", "cwd": "/w" })).is_err());
    }
}
