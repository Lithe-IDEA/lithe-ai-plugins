//! `antigravity.launch`: the command line of a native session.
//!
//! Core runs the user's installed `agy` CLI with `acp` (the official Agent
//! Client Protocol stdio JSON-RPC server). The session to resume is sent over
//! ACP (`session/load`) after `initialize`, not on the command line.
//!
//! When the user has explicitly selected a Gemini API or Lithe-saved custom
//! Gemini provider (`modelProvider: "gemini"` in `settings.json`) and stored a
//! key in this plugin's own credential namespace, `launch` passes
//! `GEMINI_API_KEY` in the subprocess environment. In default Google Account
//! mode, no credentials are read or injected.

use lithe_plugin_sdk::{Credentials, FunctionError, PluginError};
use serde_json::{json, Value};

use crate::providers;

/// `agents[].id` in plugin.json.
pub const AGENT: &str = "antigravity";
/// `agents[].tool` in plugin.json.
pub const TOOL: &str = "io.github.lithe-idea.antigravity:agy";

const ARGUMENTS: &[&str] = &["acp"];
/// For a session that must not ask for permission.
const UNATTENDED: &str = "--dangerously-skip-permissions";

/// Answers `{agentID, cwd, resume?, unattended?}` with the tool, arguments, and optional
/// `GEMINI_API_KEY` environment variable for Gemini API mode.
pub fn launch(params: &Value, credentials: Option<&Credentials>) -> Result<Value, FunctionError> {
    if params["agentID"] != AGENT {
        return Err(PluginError::new(
            "antigravity.launch.unknownAgent",
            "This plugin starts only the antigravity agent.",
        )
        .into());
    }
    match params.get("resume") {
        None | Some(Value::Null) => {}
        Some(Value::String(id)) if session_id(id) => {}
        Some(_) => {
            return Err(PluginError::new(
                "antigravity.launch.invalidResume",
                "The session to resume is not an Antigravity conversation ID.",
            )
            .into());
        }
    }
    let mut arguments = ARGUMENTS.to_vec();
    if params["unattended"] == true {
        arguments.push(UNATTENDED);
    }
    let mut answer = json!({
        "executable": { "kind": "tool", "tool": TOOL },
        "arguments": arguments,
    });
    if let Some(key) = credentials.and_then(providers::active_gemini_api_key) {
        answer["environment"] = json!({ "GEMINI_API_KEY": key });
    }
    Ok(answer)
}

/// An Antigravity conversation ID: UUID in practice; visible ASCII letters,
/// digits, `-` and `_`, never starting with `-`.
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
    fn launches_agy_acp() {
        let answer =
            launch(&json!({ "agentID": "antigravity", "cwd": "/work" }), None).expect("launch");
        assert_eq!(
            answer,
            json!({
                "executable": { "kind": "tool", "tool": TOOL },
                "arguments": ["acp"]
            })
        );
    }

    #[test]
    fn skips_permissions_only_when_unattended() {
        let arguments = |params: Value| launch(&params, None).expect("launch")["arguments"].clone();
        assert_eq!(
            arguments(json!({ "agentID": "antigravity", "cwd": "/w", "unattended": true })),
            json!(["acp", UNATTENDED])
        );
        assert_eq!(
            arguments(json!({ "agentID": "antigravity", "cwd": "/w", "unattended": false })),
            json!(["acp"])
        );
    }

    #[test]
    fn validates_agent_and_resume_id() {
        let id = "bd211e43-ab95-4951-bbfd-17414dcf6c6a";
        assert!(launch(
            &json!({ "agentID": "antigravity", "cwd": "/w", "resume": id }),
            None
        )
        .is_ok());
        for bad in [json!("--model"), json!("a b"), json!(""), json!(7)] {
            assert!(launch(
                &json!({ "agentID": "antigravity", "cwd": "/w", "resume": bad }),
                None
            )
            .is_err());
        }
        assert!(launch(&json!({ "agentID": "claude", "cwd": "/w" }), None).is_err());
    }
}
