//! A probe Core asks for, sent as one request of the CLI's protocol.
//!
//! The plugin's `configuration::invalid_params` refuses a malformed request,
//! and its `latest_version::USER_AGENT` names the sender.

use std::time::Instant;

use lithe_plugin_sdk::FunctionError;
use serde_json::Value;

use crate::configuration::invalid_params;
use crate::latest_version::USER_AGENT;
use crate::names::{identifier, key_ok, name_ok};
use crate::network::{self, Budget, Network, ProbeFailure, Request};
use crate::probe_answer::{elapsed_ms, status_category, Outcome, Probe};
use crate::provider_headers::HeaderInput;

/// `{probe, provider: {id?, baseUrl, model?, …}, existing,
/// timeoutMilliseconds, maximumResponseBytes, key?, headers?}`.
pub struct Asked<'a> {
    pub probe: Probe,
    pub budget: Budget,
    /// Whether the provider is one the user has, not one still being added.
    pub existing: bool,
    pub id: Option<&'a str>,
    pub base_url: &'a str,
    pub model: Option<&'a str>,
    /// The key the user typed.
    pub key: Option<&'a str>,
    /// The headers the user typed.
    pub headers: Option<Vec<HeaderInput>>,
}

impl<'a> Asked<'a> {
    /// The probe of a request; `url_ok` is what the plugin takes as an
    /// address. `protocol` and `keyVariable` are left to the plugin.
    pub fn of(params: &'a Value, url_ok: impl Fn(&str) -> bool) -> Result<Self, FunctionError> {
        let provider = &params["provider"];
        let fields = provider.as_object().ok_or_else(invalid_params)?;
        if fields.keys().any(|key| {
            !["id", "baseUrl", "protocol", "keyVariable", "model"].contains(&key.as_str())
        }) {
            return Err(invalid_params());
        }
        Ok(Self {
            probe: Probe::of(params)?,
            budget: Budget::of_probe(params).ok_or_else(invalid_params)?,
            existing: params["existing"].as_bool().ok_or_else(invalid_params)?,
            id: optional(provider, "id", identifier)?,
            base_url: provider["baseUrl"]
                .as_str()
                .filter(|url| url_ok(url))
                .ok_or_else(invalid_params)?,
            model: optional(provider, "model", name_ok)?,
            key: optional(params, "key", key_ok)?,
            headers: HeaderInput::list(&params["headers"])?,
        })
    }
}

/// `value[field]`: `None` when absent, otherwise a string `valid` takes.
pub fn optional<'a>(
    value: &'a Value,
    field: &str,
    valid: fn(&str) -> bool,
) -> Result<Option<&'a str>, FunctionError> {
    match &value[field] {
        Value::Null => Ok(None),
        Value::String(text) if valid(text) => Ok(Some(text)),
        _ => Err(invalid_params()),
    }
}

/// Sends `request` and sorts the provider's answer. `models` reads a list of
/// models, `None` when the answer holds none; `code` reads the server's error
/// code.
pub fn send(
    probe: Probe,
    request: &Request,
    network: &Network,
    budget: Budget,
    models: impl Fn(&Value) -> Option<Vec<Value>>,
    code: impl Fn(&[u8]) -> Option<String>,
) -> Outcome {
    let started = Instant::now();
    let exchanged = network::exchange(request, network, budget, USER_AGENT);
    let duration_ms = elapsed_ms(started);
    let outcome = match exchanged {
        Ok(answer) => sorted(probe, answer.status, &answer.body, models, code),
        Err(failure) => {
            let (category, status) = match failure {
                ProbeFailure::Timeout => ("timeout", None),
                ProbeFailure::DnsFailed => ("dnsFailed", None),
                ProbeFailure::ConnectFailed => ("connectFailed", None),
                ProbeFailure::TlsFailed => ("tlsFailed", None),
                ProbeFailure::TooLarge(status) => ("responseTooLarge", status),
            };
            Outcome {
                status,
                ..Outcome::unsent(category)
            }
        }
    };
    Outcome {
        duration_ms,
        ..outcome
    }
}

/// The end an answer means: its status, and for a success whether the answer
/// is what the protocol answers.
fn sorted(
    probe: Probe,
    status: u16,
    body: &[u8],
    models: impl Fn(&Value) -> Option<Vec<Value>>,
    code: impl Fn(&[u8]) -> Option<String>,
) -> Outcome {
    if (200..=299).contains(&status) {
        let body: Option<Value> = serde_json::from_slice(body).ok();
        let read = match probe {
            Probe::FetchModels => body.as_ref().and_then(models).map(Some),
            Probe::TestConnection => body.filter(Value::is_object).map(|_| None),
        };
        let (category, models) = match read {
            Some(models) => ("ok", models),
            None => ("invalidResponse", None),
        };
        return Outcome {
            status: Some(status),
            models,
            ..Outcome::unsent(category)
        };
    }
    let Some(category) = status_category(status) else {
        // Any other status is no answer of HTTP.
        return Outcome::unsent("connectFailed");
    };
    Outcome {
        status: Some(status),
        code: (status >= 400).then(|| code(body)).flatten(),
        ..Outcome::unsent(category)
    }
}
