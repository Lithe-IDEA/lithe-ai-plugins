//! `omp.launch`: the command line of a native session.
//!
//! Core runs the tool the user installed; the plugin only names it and gives
//! the arguments. The session speaks Omp's RPC protocol: JSON records, one per
//! line, on standard input and output. The session to resume is named on the
//! command line, because Omp opens it before it reads the first command.

use lithe_plugin_sdk::{FunctionError, PluginError};
use serde_json::{json, Value};

/// `agents[].id` in plugin.json.
pub const AGENT: &str = "omp";
/// `agents[].tool` in plugin.json.
pub const TOOL: &str = "io.github.lithe-idea.omp:omp";

const ARGUMENTS: &[&str] = &["--mode", "rpc-ui"];

/// Answers `{agentID, cwd, resume?}` with the tool and its arguments.
pub fn launch(params: &Value) -> Result<Value, FunctionError> {
    if params["agentID"] != AGENT {
        return Err(PluginError::new(
            "omp.launch.unknownAgent",
            "This plugin starts only the omp agent.",
        )
        .into());
    }
    let mut arguments: Vec<String> = ARGUMENTS.iter().map(|a| a.to_string()).collect();
    match params.get("resume") {
        None | Some(Value::Null) => {}
        Some(Value::String(id)) if session_id(id) => {
            arguments.push(format!("--resume={id}"));
        }
        Some(_) => {
            return Err(PluginError::new(
                "omp.launch.invalidResume",
                "The session to resume is not an OMP session ID.",
            )
            .into())
        }
    }
    Ok(json!({ "executable": { "kind": "tool", "tool": TOOL }, "arguments": arguments }))
}

/// An OMP session ID: letters, digits, `.`, `-` and `_`, starting and
/// ending with a letter or digit, so it cannot be read as an option.
pub fn session_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    (1..=256).contains(&id.len())
        && bytes.first().is_some_and(u8::is_ascii_alphanumeric)
        && bytes.last().is_some_and(u8::is_ascii_alphanumeric)
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launches_the_declared_tool_in_rpc_ui_mode() {
        let answer = launch(&json!({ "agentID": "omp", "cwd": "/work" })).expect("launch");
        assert_eq!(
            answer,
            json!({ "executable": { "kind": "tool", "tool": TOOL },
                "arguments": ["--mode", "rpc-ui"] })
        );
    }

    #[test]
    fn resumes_only_a_session_id() {
        let id = "01a22786-3119-737e-9fe8-5c7e35ab0732";
        let answer =
            launch(&json!({ "agentID": "omp", "cwd": "/w", "resume": id })).expect("resume");
        assert_eq!(
            answer["arguments"],
            json!(["--mode", "rpc-ui", format!("--resume={id}")])
        );
        for bad in [
            json!("--model"),
            json!("a b"),
            json!(""),
            json!("."),
            json!("a."),
            json!(7),
        ] {
            assert!(launch(&json!({ "agentID": "omp", "cwd": "/w", "resume": bad })).is_err());
        }
        let dotted = "my.session_1";
        assert!(launch(&json!({ "agentID": "omp", "cwd": "/w", "resume": dotted })).is_ok());
        assert!(launch(&json!({ "agentID": "codex", "cwd": "/w" })).is_err());
    }
}
