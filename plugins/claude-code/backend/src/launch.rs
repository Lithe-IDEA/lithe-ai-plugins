//! `claude.launch`: the command line of a native session.
//!
//! Core runs the tool the user installed; the plugin only names it and gives
//! the arguments. The session speaks the CLI's stream-json protocol: one JSON
//! message per line in both directions, with permission prompts sent to
//! standard output as control requests instead of to a terminal.

use lithe_plugin_sdk::{FunctionError, PluginError};
use serde_json::{json, Value};
use std::path::Path;

use crate::configuration::Places;
use crate::elsewhere;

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
/// For a session that must not ask for permission. The CLI takes the mode
/// `bypassPermissions` only when it was started with this.
const UNATTENDED: &str = "--dangerously-skip-permissions";

/// Answers `{agentID, cwd, resume?, unattended?}` with the tool and its arguments.
pub fn launch(params: &Value) -> Result<Value, FunctionError> {
    let home = std::env::home_dir().filter(|home| home.is_absolute());
    launch_from(
        params,
        Places::of_this_user().config.as_deref(),
        home.as_deref(),
    )
}

/// `launch` for a user whose CLI uses config folder `own`.
fn launch_from(
    params: &Value,
    own: Option<&Path>,
    home: Option<&Path>,
) -> Result<Value, FunctionError> {
    if params["agentID"] != AGENT {
        return Err(PluginError::new(
            "claude.launch.unknownAgent",
            "This plugin starts only the claude agent.",
        )
        .into());
    }
    let mut arguments: Vec<String> = ARGUMENTS.iter().map(|a| a.to_string()).collect();
    if params["unattended"] == true {
        arguments.push(UNATTENDED.into());
    }
    match params.get("resume") {
        None | Some(Value::Null) => {}
        Some(Value::String(id)) if session_id(id) => {
            if home.is_some_and(|home| elsewhere::only_elsewhere(id, own, home)) {
                return Err(PluginError::new(
                    "claude.launch.readOnlySession",
                    "This conversation is kept by Claude Desktop or in another Claude config \
                     folder. It can only be read here.",
                )
                .into());
            }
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
    use crate::scratch::Scratch;
    use crate::store::write_lines;

    #[test]
    fn skips_permissions_only_when_unattended() {
        let skips = |params: Value| {
            launch(&params).expect("launch")["arguments"]
                .as_array()
                .expect("arguments")
                .contains(&json!(UNATTENDED))
        };
        assert!(skips(
            json!({ "agentID": "claude", "cwd": "/w", "unattended": true })
        ));
        assert!(!skips(
            json!({ "agentID": "claude", "cwd": "/w", "unattended": false })
        ));
        assert!(!skips(json!({ "agentID": "claude", "cwd": "/w" })));
    }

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
    fn a_session_kept_elsewhere_is_not_resumed() {
        let home = Scratch::new("claude-launch");
        let own = home.join(".claude");
        for path in [
            ".claude/projects/-w/own.jsonl",
            ".claude-work/projects/-w/work.jsonl",
        ] {
            write_lines(&home.join(path), &[json!({})]);
        }
        let resume = |id: &str| {
            launch_from(
                &json!({ "agentID": "claude", "cwd": "/w", "resume": id }),
                Some(&own),
                Some(&home),
            )
        };
        assert!(resume("own").is_ok());
        // The CLI says itself that it does not know a session.
        assert!(resume("unknown").is_ok());
        assert!(resume("work").is_err());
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
