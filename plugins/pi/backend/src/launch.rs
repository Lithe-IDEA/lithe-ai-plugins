//! `pi.launch`: the command line of a native session.
//!
//! The plugin serves two agents: Pi, and Oh My Pi (`omp`), a CLI grown out of
//! it with its own program, directories and sessions but nearly the same RPC
//! protocol and session files. [`Cli`] says which one a request is for.
//!
//! Core runs the tool the user installed; the plugin only names it and gives
//! the arguments. The session speaks Pi's RPC protocol: JSON records, one per
//! line, on standard input and output. The session to resume is named on the
//! command line, because Pi opens it before it reads the first command.

use lithe_plugin_sdk::{FunctionError, PluginError};
use serde_json::{json, Value};

/// `agents[].id` in plugin.json.
pub const AGENT: &str = "pi";
/// `agents[].tool` in plugin.json.
pub const TOOL: &str = "io.github.lithe-idea.pi:pi";
/// `agents[].id` of Oh My Pi.
pub const OMP_AGENT: &str = "omp";
/// `agents[].tool` of Oh My Pi.
pub const OMP_TOOL: &str = "io.github.lithe-idea.pi:omp";

/// The CLI an agent runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cli {
    Pi,
    Omp,
}

impl Cli {
    /// The CLI of agent `id`; none when this plugin has no such agent.
    pub fn of(id: &str) -> Option<Self> {
        match id {
            AGENT => Some(Self::Pi),
            OMP_AGENT => Some(Self::Omp),
            _ => None,
        }
    }

    /// Its name in text the user reads.
    pub fn name(self) -> &'static str {
        match self {
            Self::Pi => "Pi",
            Self::Omp => "Oh My Pi",
        }
    }

    fn tool(self) -> &'static str {
        match self {
            Self::Pi => TOOL,
            Self::Omp => OMP_TOOL,
        }
    }
}

const ARGUMENTS: &[&str] = &["--mode", "rpc"];
/// For an Oh My Pi session that must not ask for permission. Pi never asks.
const UNATTENDED: &str = "--auto-approve";

/// Answers `{agentID, cwd, resume?, permissions?, unattended?}` with the tool and its arguments.
pub fn launch(params: &Value) -> Result<Value, FunctionError> {
    let Some(cli) = params["agentID"].as_str().and_then(Cli::of) else {
        return Err(PluginError::new(
            "pi.launch.unknownAgent",
            "This plugin starts only the pi and omp agents.",
        )
        .into());
    };
    let mut arguments: Vec<String> = ARGUMENTS.iter().map(|a| a.to_string()).collect();
    let never_asks = params["unattended"] == true || params["permissions"] == "full";
    if never_asks && cli == Cli::Omp {
        arguments.push(UNATTENDED.into());
    }
    match params.get("resume") {
        None | Some(Value::Null) => {}
        Some(Value::String(id)) if session_id(id) => {
            arguments.push("--session".into());
            arguments.push(id.clone());
        }
        Some(_) => {
            return Err(PluginError::new(
                "pi.launch.invalidResume",
                "The session to resume is not a Pi session ID.",
            )
            .into())
        }
    }
    Ok(json!({ "executable": { "kind": "tool", "tool": cli.tool() }, "arguments": arguments }))
}

/// A Pi session ID: letters, digits, `.`, `-` and `_`, starting and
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
    fn approves_everything_only_when_it_must_not_ask() {
        let arguments = |params: Value| launch(&params).expect("launch")["arguments"].clone();
        assert_eq!(
            arguments(json!({ "agentID": "omp", "cwd": "/w", "unattended": true })),
            json!(["--mode", "rpc", UNATTENDED])
        );
        assert_eq!(
            arguments(json!({ "agentID": "omp", "cwd": "/w", "permissions": "full" })),
            json!(["--mode", "rpc", UNATTENDED])
        );
        for params in [
            json!({ "agentID": "omp", "cwd": "/w", "unattended": false }),
            json!({ "agentID": "omp", "cwd": "/w", "permissions": "auto" }),
            json!({ "agentID": "pi", "cwd": "/w", "unattended": true }),
        ] {
            assert_eq!(arguments(params), json!(ARGUMENTS));
        }
    }

    #[test]
    fn launches_the_declared_tool_in_rpc_mode() {
        let answer = launch(&json!({ "agentID": "pi", "cwd": "/work" })).expect("launch");
        assert_eq!(
            answer,
            json!({ "executable": { "kind": "tool", "tool": TOOL },
                "arguments": ["--mode", "rpc"] })
        );
    }

    #[test]
    fn each_agent_runs_its_own_tool() {
        let answer = launch(&json!({ "agentID": "omp", "cwd": "/w", "resume": "01a2-b" }));
        assert_eq!(
            answer.expect("launch"),
            json!({ "executable": { "kind": "tool", "tool": OMP_TOOL },
                "arguments": ["--mode", "rpc", "--session", "01a2-b"] })
        );
    }

    #[test]
    fn resumes_only_a_session_id() {
        let id = "01a22786-3119-737e-9fe8-5c7e35ab0732";
        let answer =
            launch(&json!({ "agentID": "pi", "cwd": "/w", "resume": id })).expect("resume");
        assert_eq!(
            answer["arguments"],
            json!(["--mode", "rpc", "--session", id])
        );
        for bad in [
            json!("--model"),
            json!("a b"),
            json!(""),
            json!("."),
            json!("a."),
            json!(7),
        ] {
            assert!(launch(&json!({ "agentID": "pi", "cwd": "/w", "resume": bad })).is_err());
        }
        let dotted = "my.session_1";
        assert!(launch(&json!({ "agentID": "pi", "cwd": "/w", "resume": dotted })).is_ok());
        assert!(launch(&json!({ "agentID": "codex", "cwd": "/w" })).is_err());
    }
}
