//! A lookup of the CLI's newest version: the request Core sends, the one
//! bounded GET, and the answer.
//!
//! The plugin's `latest_version` has the `NAME` people know its CLI by and
//! the `USER_AGENT` its requests carry. Every refusal is
//! `<agent>.latestVersion.<reason>`.

use std::path::{Path, PathBuf};

use lithe_plugin_sdk::{FunctionError, PluginError};
use serde_json::{Map, Value};

use crate::latest_version::{NAME, USER_AGENT};
use crate::launch::AGENT;
use crate::network::{self, Budget, Failure, Network};

/// The `format` of a latest-version answer.
const FORMAT: &str = "litheAgentLatestVersion";

pub fn refusal(reason: &str, message: impl Into<String>) -> FunctionError {
    PluginError::new(format!("{AGENT}.latestVersion.{reason}"), message).into()
}

fn invalid_params() -> FunctionError {
    refusal(
        "invalidParams",
        "The request does not carry the agent, tool path and budget as Core sends them.",
    )
}

fn failed(failure: Failure) -> FunctionError {
    match failure {
        Failure::InvalidProxy => refusal(
            "invalidProxy",
            format!("The proxy {NAME} is set to use is not a proxy URL."),
        ),
        Failure::Unreachable => refusal(
            "unreachable",
            format!("The place {NAME} is published could not be reached."),
        ),
        Failure::Timeout => refusal(
            "timeout",
            format!("The place {NAME} is published did not answer in time."),
        ),
        Failure::RateLimited => refusal(
            "rateLimited",
            format!("The place {NAME} is published refused the request for its rate limit."),
        ),
        Failure::HttpStatus => refusal(
            "httpStatus",
            format!("The place {NAME} is published answered with an error status."),
        ),
        Failure::TooLarge => refusal("tooLarge", "The answer was larger than Lithe allows."),
    }
}

/// The budget and tool path of `{agentID, installedVersion?, toolPath?,
/// timeoutMilliseconds, maximumResponseBytes}`.
pub fn asked(params: &Value) -> Result<(Budget, Option<PathBuf>), FunctionError> {
    if params["agentID"] != AGENT {
        return Err(refusal(
            "unknownAgent",
            format!("This plugin looks up only the {AGENT} agent's version."),
        ));
    }
    let budget = Budget::of(params).ok_or_else(invalid_params)?;
    let tool_path = match params.get("toolPath") {
        None | Some(Value::Null) => None,
        Some(Value::String(path)) if Path::new(path).is_absolute() => Some(PathBuf::from(path)),
        Some(_) => return Err(invalid_params()),
    };
    if !matches!(
        params.get("installedVersion"),
        None | Some(Value::Null | Value::String(_))
    ) {
        return Err(invalid_params());
    }
    Ok((budget, tool_path))
}

/// What `read` finds in the answer of `url`; it answers `None` when there is
/// no version Core takes.
pub fn fetch<T>(
    url: &str,
    headers: &[(&str, &str)],
    network: &Network,
    budget: Budget,
    read: impl FnOnce(&[u8]) -> Option<T>,
) -> Result<T, FunctionError> {
    let body = network::get(url, headers, network, budget, USER_AGENT).map_err(failed)?;
    read(&body).ok_or_else(|| {
        refusal(
            "invalidResponse",
            format!("The place {NAME} is published did not answer with a version."),
        )
    })
}

/// The answer with the newest version and where its changes are written.
pub fn answer(version: &str, release_notes: &str) -> Map<String, Value> {
    let mut answer = Map::new();
    answer.insert("format".into(), FORMAT.into());
    answer.insert("version".into(), 0.into());
    answer.insert("latest".into(), version.into());
    answer.insert("releaseNotesUrl".into(), release_notes.into());
    answer
}
