//! `pi.providers.probe`: when the user asks, lists the models a provider
//! serves (`fetchModels`) or sends it the smallest request of its protocol
//! (`testConnection`), as Core's contract describes under "Probes" and
//! "Provider functions" of "Models and providers".
//!
//! The request is the one Pi 1.8.0 (pi-ai's `api/*.js`) would send to the
//! provider's `baseUrl` with its `api`:
//!
//! | `api` | Models | Connection test | Key |
//! | --- | --- | --- | --- |
//! | `openai-completions` | `GET <base>/models` | `POST <base>/chat/completions` | `Authorization: Bearer` |
//! | `openai-responses` | `GET <base>/models` | `POST <base>/responses` | `Authorization: Bearer` |
//! | `anthropic-messages` | `GET <base>/v1/models` | `POST <base>/v1/messages` | `x-api-key` (a `sk-ant-oat` token as `Authorization: Bearer`) |
//! | `google-generative-ai` | `GET <base>/models` | `POST <base>/models/<model>:generateContent` | `x-goog-api-key` |
//!
//! Each test asks for the fewest output tokens the protocol takes: 16 for
//! OpenAI's two (the smallest the Responses API accepts; Chat Completions
//! takes `max_completion_tokens`, or `max_tokens` when the provider's
//! `compat.maxTokensField` says so, as Pi sends), 1 for Anthropic and Gemini.
//! A provider with `authHeader: true` also gets the key as `Authorization:
//! Bearer`, as Pi sends it.
//!
//! The key is the one the user typed, else the variable the provider's
//! `apiKey` names (`noKey` when it is unset, and nothing is sent), else the
//! key written in `apiKey`. A key or a header Pi takes from a command
//! (`!command`) is never run: the probe is `unsupported` and sends nothing.
//! Without a key the request goes without one, as Pi sends it to a local
//! server. Headers are the provider's `headers`, resolved like `apiKey`; the
//! headers the user gave replace them, a header without a value taking the
//! provider's.
//!
//! The connection test asks for the model the user gave; without one, the
//! `defaultModel` when the provider is the `defaultProvider`, else the first
//! model the provider lists in `models.json`.
//!
//! No redirect is followed, so the request reaches only the scheme, host and
//! port of `baseUrl`; the proxy and certificates are the ones Pi would use
//! (`latest_version::network_of`, with `httpProxy` of the `settings.json`
//! Core passes). No key, header value or server message reaches the answer,
//! an error or a log: the answer holds the category, the status, the
//! server's error code and the time taken.

use std::collections::BTreeSet;
use std::time::Instant;

use lithe_plugin_sdk::{FunctionError, PluginError};
use serde_json::{json, Map, Value};

use crate::configuration::{check_agent, invalid_params, MODELS, SETTINGS};
use crate::latest_version::{network_of, Settings, USER_AGENT};
use crate::network::{self, Answer, Budget, ProbeFailure, Request};
use crate::providers::{
    api_name, endpoint, environment_name, identifier, model_name, object_of, variable_reference,
};

pub const FUNCTION: &str = "pi.providers.probe";

/// The probes the manifest declares; the tests check the manifest lists
/// exactly these.
#[cfg(test)]
pub const PROBES: [&str; 2] = ["fetchModels", "testConnection"];

const FORMAT: &str = "litheAgentProvidersProbe";
/// Core's limits on an answer.
const MAX_DURATION_MS: u64 = 30_000;
const MAX_MODELS: usize = 2048;
const MAX_CONTEXT_WINDOW: u64 = 1_000_000_000;
const MAX_CODE_BYTES: usize = 64;
/// Core's limits on a request's key and headers.
const MAX_KEY_BYTES: usize = 1024;
const MAX_HEADERS: usize = 64;
const MAX_HEADER_VALUE_BYTES: usize = 8192;
/// Headers an HTTP client sets itself (lowercase); Core never sends them.
const CLIENT_HEADERS: [&str; 9] = [
    "host",
    "connection",
    "content-length",
    "transfer-encoding",
    "proxy-authorization",
    "proxy-connection",
    "upgrade",
    "trailer",
    "te",
];
/// What Anthropic's SDK sends as `anthropic-version`.
const ANTHROPIC_VERSION: &str = "2023-06-01";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Probe {
    FetchModels,
    TestConnection,
}

/// The wire protocols Pi speaks and this probe knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Wire {
    Completions,
    Responses,
    Anthropic,
    Gemini,
}

impl Wire {
    fn of(api: &str) -> Option<Self> {
        match api {
            "openai-completions" => Some(Self::Completions),
            "openai-responses" => Some(Self::Responses),
            "anthropic-messages" => Some(Self::Anthropic),
            "google-generative-ai" => Some(Self::Gemini),
            _ => None,
        }
    }
}

/// A probe's result: its category, status and server code, and the models
/// listed.
struct Outcome {
    category: &'static str,
    status: Option<u16>,
    code: Option<String>,
    duration_ms: u64,
    models: Option<Vec<Value>>,
}

impl Outcome {
    /// A result with nothing sent.
    fn unsent(category: &'static str) -> Self {
        Self {
            category,
            status: None,
            code: None,
            duration_ms: 0,
            models: None,
        }
    }

    fn with_status(mut self, status: Option<u16>) -> Self {
        self.status = status;
        self
    }
}

/// A value Pi resolves like `apiKey`: the text itself, a variable, or a
/// command this plugin never runs.
enum Resolved {
    Value(String),
    Unset,
    Command,
}

/// Resolves `value` the way Pi resolves `apiKey` and header values.
fn resolve(value: &str, env: &dyn Fn(&str) -> Option<String>) -> Resolved {
    if value.starts_with('!') {
        return Resolved::Command;
    }
    match variable_reference(value) {
        Some(name) => env(name)
            .filter(|value| !value.is_empty())
            .map_or(Resolved::Unset, Resolved::Value),
        None if value.is_empty() => Resolved::Unset,
        None => Resolved::Value(value.to_string()),
    }
}

/// Answers `{agentID, files, probe, provider, existing, timeoutMilliseconds,
/// maximumResponseBytes, key?, headers?}`.
pub fn probe(params: &Value, env: &dyn Fn(&str) -> Option<String>) -> Result<Value, FunctionError> {
    check_agent(params)?;
    let probe = match params["probe"].as_str() {
        Some("fetchModels") => Probe::FetchModels,
        Some("testConnection") => Probe::TestConnection,
        _ => return Err(invalid_params()),
    };
    let budget = Budget::of_probe(params).ok_or_else(invalid_params)?;
    let existing = params["existing"].as_bool().ok_or_else(invalid_params)?;
    let provider = &params["provider"];
    let fields = provider.as_object().ok_or_else(invalid_params)?;
    if fields
        .keys()
        .any(|key| !["id", "baseUrl", "protocol", "keyVariable", "model"].contains(&key.as_str()))
    {
        return Err(invalid_params());
    }
    let id = optional(provider, "id", identifier)?;
    let base_url = provider["baseUrl"]
        .as_str()
        .filter(|url| endpoint(url))
        .ok_or_else(invalid_params)?;
    let protocol = optional(provider, "protocol", api_name)?;
    let key_variable = optional(provider, "keyVariable", environment_name)?;
    let model = optional(provider, "model", model_name)?;
    let typed_key = optional(params, "key", key_ok)?;
    let typed_headers = typed_headers(&params["headers"])?;

    let models_file = object_of(params, MODELS)?.unwrap_or_default();
    let settings = object_of(params, SETTINGS)?.unwrap_or_default();
    let no_entry = Map::new();
    let entry = match id {
        Some(id) if existing => models_file
            .get("providers")
            .and_then(|providers| providers.get(id))
            .and_then(Value::as_object)
            .unwrap_or(&no_entry),
        _ => &no_entry,
    };
    let asked_model = match probe {
        Probe::FetchModels => None,
        Probe::TestConnection => model
            .map(str::to_string)
            .or_else(|| provider_model(id, entry, &settings)),
    };

    let wire = protocol.and_then(Wire::of);
    let outcome = match wire {
        Some(_) if probe == Probe::TestConnection && asked_model.is_none() => {
            Outcome::unsent("unsupported")
        }
        None => Outcome::unsent("unsupported"),
        Some(wire) => match prepare(
            typed_key,
            key_variable,
            entry,
            typed_headers.as_deref(),
            env,
        )? {
            Prepared::Unsupported => Outcome::unsent("unsupported"),
            Prepared::NoKey => Outcome::unsent("noKey"),
            Prepared::Ready(key, headers) => {
                let set = |name: &str| env(name).filter(|value| !value.trim().is_empty());
                let http_proxy = settings
                    .get("httpProxy")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|proxy| !proxy.is_empty())
                    .map(str::to_string);
                // A certificate file Pi cannot read Pi skips; so does this.
                let network = network_of(&set, Settings { http_proxy }, &mut Vec::new());
                send(
                    wire,
                    probe,
                    base_url,
                    entry,
                    key.as_deref(),
                    &headers,
                    asked_model.as_deref(),
                    &network,
                    budget,
                )
            }
        },
    };

    let mut result = Map::new();
    result.insert("category".into(), outcome.category.into());
    if let Some(status) = outcome.status {
        result.insert("status".into(), status.into());
    }
    if let Some(code) = outcome.code {
        result.insert("code".into(), code.into());
    }
    result.insert("durationMs".into(), outcome.duration_ms.into());
    if let Some(model) = asked_model {
        result.insert("model".into(), model.into());
    }
    let mut answer = Map::new();
    answer.insert("format".into(), FORMAT.into());
    answer.insert("version".into(), 0.into());
    answer.insert("result".into(), Value::Object(result));
    if let Some(models) = outcome.models {
        answer.insert("models".into(), models.into());
    }
    Ok(Value::Object(answer))
}

/// `value[field]`: `None` when absent, else a string `valid` takes.
fn optional<'a>(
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

/// Core's rule for a key: 1–1024 bytes without a control character.
fn key_ok(key: &str) -> bool {
    !key.is_empty() && key.len() <= MAX_KEY_BYTES && !key.chars().any(char::is_control)
}

/// Core's rule for a header name: the provider ID rule, and none an HTTP
/// client sets itself.
fn header_name(name: &str) -> bool {
    identifier(name) && !CLIENT_HEADERS.contains(&name.to_ascii_lowercase().as_str())
}

/// Core's rule for a header value: 1–8192 bytes without a control character.
fn header_value(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_HEADER_VALUE_BYTES
        && !value.chars().any(char::is_control)
}

/// A header's name and the value the user gave, `None` for none.
type TypedHeader = (String, Option<String>);

/// The headers the user gave: names unique ignoring ASCII case, at most 64.
/// `None` when the request has none.
fn typed_headers(headers: &Value) -> Result<Option<Vec<TypedHeader>>, FunctionError> {
    let items = match headers {
        Value::Null => return Ok(None),
        Value::Array(items) if items.len() <= MAX_HEADERS => items,
        _ => return Err(invalid_params()),
    };
    let mut seen = BTreeSet::new();
    let mut list = Vec::with_capacity(items.len());
    for item in items {
        let object = item.as_object().ok_or_else(invalid_params)?;
        if object
            .keys()
            .any(|key| !["name", "value", "valueSet"].contains(&key.as_str()))
        {
            return Err(invalid_params());
        }
        let name = item["name"]
            .as_str()
            .filter(|name| header_name(name))
            .ok_or_else(invalid_params)?;
        if !seen.insert(name.to_ascii_lowercase()) {
            return Err(invalid_params());
        }
        let value = match &item["value"] {
            Value::Null => None,
            Value::String(value) if header_value(value) => Some(value.clone()),
            _ => return Err(invalid_params()),
        };
        list.push((name.to_string(), value));
    }
    Ok(Some(list))
}

fn unknown_header() -> FunctionError {
    PluginError::new(
        "pi.providers.unknownHeader",
        "A header without a value is not one the provider has.",
    )
    .into()
}

/// The model a connection test asks for when the user gave none.
fn provider_model(
    id: Option<&str>,
    entry: &Map<String, Value>,
    settings: &Map<String, Value>,
) -> Option<String> {
    let in_use = id.is_some() && settings.get("defaultProvider").and_then(Value::as_str) == id;
    let default = settings
        .get("defaultModel")
        .and_then(Value::as_str)
        .filter(|model| in_use && model_name(model));
    let listed = || {
        entry
            .get("models")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .find_map(|model| model["id"].as_str().filter(|id| model_name(id)))
    };
    default.or_else(listed).map(str::to_string)
}

/// What the request carries, or why it is not sent.
enum Prepared {
    Ready(Option<String>, Vec<(String, String)>),
    NoKey,
    Unsupported,
}

/// The key and headers of the request, found the way Pi finds them.
fn prepare(
    typed_key: Option<&str>,
    key_variable: Option<&str>,
    entry: &Map<String, Value>,
    typed: Option<&[TypedHeader]>,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<Prepared, FunctionError> {
    let key = match typed_key {
        Some(key) => Some(key.to_string()),
        None => match key_variable {
            // The variable Core filled in, or the user named.
            Some(variable) => match env(variable).filter(|key| key_ok(key)) {
                Some(key) => Some(key),
                None => return Ok(Prepared::NoKey),
            },
            None => match entry.get("apiKey").and_then(Value::as_str) {
                None => None,
                Some(stored) => match resolve(stored, env) {
                    Resolved::Value(key) if key_ok(&key) => Some(key),
                    Resolved::Value(_) | Resolved::Unset => return Ok(Prepared::NoKey),
                    Resolved::Command => return Ok(Prepared::Unsupported),
                },
            },
        },
    };
    let own = entry.get("headers").and_then(Value::as_object);
    let own_value = |name: &str| {
        own.into_iter()
            .flatten()
            .find(|(known, _)| known.eq_ignore_ascii_case(name))
            .map(|(_, value)| {
                value
                    .as_str()
                    .map_or(Resolved::Unset, |value| resolve(value, env))
            })
    };
    let mut headers = Vec::new();
    match typed {
        Some(typed) => {
            for (name, value) in typed {
                match (value, own_value(name)) {
                    (Some(value), _) => headers.push((name.clone(), value.clone())),
                    (None, None) => return Err(unknown_header()),
                    (None, Some(Resolved::Value(value))) if header_value(&value) => {
                        headers.push((name.clone(), value));
                    }
                    (None, Some(Resolved::Command)) => return Ok(Prepared::Unsupported),
                    (None, Some(_)) => {}
                }
            }
        }
        None => {
            for (name, _) in own.into_iter().flatten() {
                if !header_name(name) {
                    continue;
                }
                match own_value(name) {
                    Some(Resolved::Value(value)) if header_value(&value) => {
                        headers.push((name.clone(), value));
                    }
                    Some(Resolved::Command) => return Ok(Prepared::Unsupported),
                    _ => {}
                }
            }
        }
    }
    Ok(Prepared::Ready(key, headers))
}

/// Sends the probe's request and sorts the provider's answer.
#[allow(clippy::too_many_arguments)]
fn send(
    wire: Wire,
    probe: Probe,
    base_url: &str,
    entry: &Map<String, Value>,
    key: Option<&str>,
    user_headers: &[(String, String)],
    model: Option<&str>,
    network: &network::Network,
    budget: Budget,
) -> Outcome {
    let base = base_url.trim_end_matches('/');
    let (url, body) = match (wire, probe, model) {
        (Wire::Completions | Wire::Responses, Probe::FetchModels, _) => {
            (format!("{base}/models"), None)
        }
        (Wire::Anthropic, Probe::FetchModels, _) => (format!("{base}/v1/models?limit=1000"), None),
        (Wire::Gemini, Probe::FetchModels, _) => (format!("{base}/models?pageSize=1000"), None),
        (Wire::Completions, Probe::TestConnection, Some(model)) => {
            let field = if entry
                .get("compat")
                .and_then(|compat| compat.get("maxTokensField"))
                .and_then(Value::as_str)
                == Some("max_tokens")
            {
                "max_tokens"
            } else {
                "max_completion_tokens"
            };
            let mut body = json!({ "model": model,
                "messages": [{ "role": "user", "content": "ping" }] });
            body[field] = 16.into();
            (format!("{base}/chat/completions"), Some(body))
        }
        (Wire::Responses, Probe::TestConnection, Some(model)) => (
            format!("{base}/responses"),
            Some(
                json!({ "model": model, "input": "ping", "max_output_tokens": 16,
                "store": false }),
            ),
        ),
        (Wire::Anthropic, Probe::TestConnection, Some(model)) => (
            format!("{base}/v1/messages"),
            Some(json!({ "model": model, "max_tokens": 1,
                "messages": [{ "role": "user", "content": "ping" }] })),
        ),
        (Wire::Gemini, Probe::TestConnection, Some(model)) => (
            format!("{base}/models/{}:generateContent", encode(model)),
            Some(
                json!({ "contents": [{ "role": "user", "parts": [{ "text": "ping" }] }],
                "generationConfig": { "maxOutputTokens": 1 } }),
            ),
        ),
        (_, Probe::TestConnection, None) => return Outcome::unsent("unsupported"),
    };
    let mut headers = vec![("Accept".to_string(), "application/json".to_string())];
    if let Some(key) = key {
        let bearer = || ("Authorization".to_string(), format!("Bearer {key}"));
        match wire {
            Wire::Completions | Wire::Responses => headers.push(bearer()),
            Wire::Anthropic if key.contains("sk-ant-oat") => headers.push(bearer()),
            Wire::Anthropic => headers.push(("x-api-key".into(), key.into())),
            Wire::Gemini => headers.push(("x-goog-api-key".into(), key.into())),
        }
        if entry.get("authHeader") == Some(&Value::Bool(true))
            && matches!(wire, Wire::Anthropic | Wire::Gemini)
            && !key.contains("sk-ant-oat")
        {
            headers.push(bearer());
        }
    }
    if wire == Wire::Anthropic {
        headers.push(("anthropic-version".into(), ANTHROPIC_VERSION.into()));
    }
    let body = body.map(|body| body.to_string().into_bytes());
    if body.is_some() {
        headers.push(("Content-Type".into(), "application/json".into()));
    }
    headers.extend(user_headers.iter().cloned());
    let request = Request {
        post: probe == Probe::TestConnection,
        url: &url,
        headers: &headers,
        body: body.as_deref(),
    };
    let started = Instant::now();
    let exchanged = network::exchange(&request, network, budget, USER_AGENT);
    let duration_ms = u64::try_from(started.elapsed().as_millis())
        .unwrap_or(u64::MAX)
        .min(MAX_DURATION_MS);
    let mut outcome = match exchanged {
        Ok(answer) => classify(wire, probe, &answer),
        Err(failure) => {
            let (category, status) = match failure {
                ProbeFailure::Timeout => ("timeout", None),
                ProbeFailure::DnsFailed => ("dnsFailed", None),
                ProbeFailure::ConnectFailed => ("connectFailed", None),
                ProbeFailure::TlsFailed => ("tlsFailed", None),
                ProbeFailure::TooLarge(status) => ("responseTooLarge", status),
            };
            Outcome::unsent(category).with_status(status)
        }
    };
    outcome.duration_ms = duration_ms;
    outcome
}

/// The category of the provider's answer: its status, and for a 2xx whether
/// the answer is what the protocol answers.
fn classify(wire: Wire, probe: Probe, answer: &Answer) -> Outcome {
    let status = answer.status;
    let category = match status {
        200..=299 => {
            let body: Option<Value> = serde_json::from_slice(&answer.body).ok();
            let read = match probe {
                Probe::FetchModels => body.as_ref().and_then(|body| models(wire, body)).map(Some),
                Probe::TestConnection => body.filter(Value::is_object).map(|_| None),
            };
            return match read {
                Some(models) => Outcome {
                    category: "ok",
                    status: Some(status),
                    code: None,
                    duration_ms: 0,
                    models,
                },
                None => Outcome::unsent("invalidResponse").with_status(Some(status)),
            };
        }
        300..=399 => "redirected",
        401 | 403 => "unauthorized",
        404 => "notFound",
        429 => "rateLimited",
        400..=499 => "requestRejected",
        500..=599 => "serverError",
        // Any other status is no HTTP answer.
        _ => return Outcome::unsent("connectFailed"),
    };
    let code = (status >= 400).then(|| error_code(&answer.body)).flatten();
    Outcome {
        category,
        status: Some(status),
        code,
        duration_ms: 0,
        models: None,
    }
}

/// The models of a listing: OpenAI's and Anthropic's `{data: [{id, ...}]}`,
/// Gemini's `{models: [{name: "models/<id>", ...}]}`. An ID or name Core
/// does not take is skipped, an ID listed again is skipped, at most 2048.
/// `None` when the list is not there.
fn models(wire: Wire, body: &Value) -> Option<Vec<Value>> {
    let items = match wire {
        Wire::Gemini => body["models"].as_array()?,
        _ => body["data"].as_array()?,
    };
    let mut seen = BTreeSet::new();
    let mut models = Vec::new();
    for item in items {
        if models.len() >= MAX_MODELS {
            break;
        }
        let id = match wire {
            Wire::Gemini => item["name"]
                .as_str()
                .map(|name| name.strip_prefix("models/").unwrap_or(name)),
            _ => item["id"].as_str(),
        };
        let Some(id) = id.filter(|id| model_name(id)) else {
            continue;
        };
        if !seen.insert(id.to_string()) {
            continue;
        }
        let mut model = Map::new();
        model.insert("id".into(), id.into());
        if let Some(name) = ["display_name", "displayName", "name"]
            .iter()
            .filter(|key| !(wire == Wire::Gemini && **key == "name"))
            .find_map(|key| {
                item[*key]
                    .as_str()
                    .filter(|name| model_name(name) && *name != id)
            })
        {
            model.insert("name".into(), name.into());
        }
        if let Some(tokens) = [
            "context_window",
            "context_length",
            "max_context_length",
            "inputTokenLimit",
            "max_input_tokens",
        ]
        .iter()
        .find_map(|key| item[*key].as_u64())
        .filter(|tokens| (1..=MAX_CONTEXT_WINDOW).contains(tokens))
        {
            model.insert("contextWindow".into(), tokens.into());
        }
        models.push(Value::Object(model));
    }
    Some(models)
}

/// The server's error code in an error answer: `error.code`, `error.status`
/// (Gemini) or `error.type` (Anthropic, OpenAI), only one Core's code rule
/// takes (1–64 bytes of letters, digits and `-_.+`); never its message.
fn error_code(body: &[u8]) -> Option<String> {
    let body: Value = serde_json::from_slice(body).ok()?;
    let error = &body["error"];
    let token = |code: &str| {
        !code.is_empty()
            && code.len() <= MAX_CODE_BYTES
            && code
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '+'))
    };
    ["code", "status", "type"]
        .iter()
        .find_map(|key| error[*key].as_str().filter(|code| token(code)))
        .map(str::to_string)
        .or_else(|| error["code"].as_i64().map(|code| code.to_string()))
}

/// A path segment: ASCII letters, digits and `-._~` as they are, every other
/// byte percent-encoded.
fn encode(text: &str) -> String {
    let mut encoded = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::network::tests::{response, Scratch, Server};
    use std::fs;
    use std::path::Path;

    const KEY: &str = "test-key-not-real";

    fn params(dir: &Path, probe: &str, provider: Value) -> Value {
        let models = dir.join("models.json");
        let settings = dir.join("settings.json");
        json!({
            "agentID": "pi",
            "files": [
                { "id": MODELS, "path": models, "exists": models.exists() },
                { "id": SETTINGS, "path": settings, "exists": settings.exists() },
            ],
            "probe": probe,
            "provider": provider,
            "existing": false,
            "timeoutMilliseconds": 10000,
            "maximumResponseBytes": 65536,
        })
    }

    fn no_env(_: &str) -> Option<String> {
        None
    }

    fn code(error: &FunctionError) -> String {
        let text = format!("{error:?}");
        text.split('"')
            .find(|part| part.starts_with("pi."))
            .unwrap_or(&text)
            .to_string()
    }

    #[test]
    fn each_protocol_lists_models_where_pi_would_ask_with_its_key() {
        for (api, line, key_header, body) in [
            (
                "openai-completions",
                "GET /v1/models HTTP/1.1",
                ("authorization", format!("Bearer {KEY}")),
                &br#"{"data":[{"id":"model-a","context_length":128000},{"id":"model-a"},{"id":"model-b"}]}"#[..],
            ),
            (
                "anthropic-messages",
                "GET /v1/v1/models?limit=1000 HTTP/1.1",
                ("x-api-key", KEY.to_string()),
                &br#"{"data":[{"id":"model-a","display_name":"Model A"},{"id":"model-b"}]}"#[..],
            ),
            (
                "google-generative-ai",
                "GET /v1/models?pageSize=1000 HTTP/1.1",
                ("x-goog-api-key", KEY.to_string()),
                &br#"{"models":[{"name":"models/model-a","displayName":"Model A","inputTokenLimit":1048576},{"name":"models/model-b"}]}"#[..],
            ),
        ] {
            let scratch = Scratch::new("probe-models");
            let server = Server::answer(response("200 OK", &[], body));
            fs::write(
                scratch.0.join("models.json"),
                format!(
                    r#"{{"providers":{{"lab":{{"baseUrl":"{}/v1","api":"{api}","apiKey":"$LAB_KEY",
                        "headers":{{"X-Team":"team-not-real","X-Org":"$LAB_ORG"}}}}}}}}"#,
                    server.url
                ),
            )
            .expect("models");
            let mut params = params(
                &scratch.0,
                "fetchModels",
                json!({ "id": "lab", "baseUrl": format!("{}/v1", server.url), "protocol": api,
                    "keyVariable": "LAB_KEY" }),
            );
            params["existing"] = true.into();
            let env = |name: &str| match name {
                "LAB_KEY" => Some(KEY.to_string()),
                "LAB_ORG" => Some("org-not-real".to_string()),
                _ => None,
            };
            let answer = probe(&params, &env).expect("answer");
            assert_eq!(answer["result"]["category"], "ok", "{api}");
            let ids: Vec<&str> = answer["models"]
                .as_array()
                .expect("models")
                .iter()
                .map(|model| model["id"].as_str().expect("id"))
                .collect();
            assert_eq!(ids, ["model-a", "model-b"], "{api}");
            let seen = server.seen();
            assert_eq!(seen[0].line, line, "{api}");
            assert_eq!(seen[0].header(key_header.0), Some(key_header.1.as_str()), "{api}");
            assert_eq!(seen[0].header("x-team"), Some("team-not-real"), "{api}");
            assert_eq!(seen[0].header("x-org"), Some("org-not-real"), "{api}");
        }
    }

    #[test]
    fn each_protocol_tests_the_model_with_its_smallest_request() {
        for (api, line, expected) in [
            (
                "openai-completions",
                "POST /chat/completions HTTP/1.1",
                json!({ "model": "model-a", "messages": [{ "role": "user", "content": "ping" }],
                    "max_completion_tokens": 16 }),
            ),
            (
                "openai-responses",
                "POST /responses HTTP/1.1",
                json!({ "model": "model-a", "input": "ping", "max_output_tokens": 16, "store": false }),
            ),
            (
                "anthropic-messages",
                "POST /v1/messages HTTP/1.1",
                json!({ "model": "model-a", "max_tokens": 1,
                    "messages": [{ "role": "user", "content": "ping" }] }),
            ),
            (
                "google-generative-ai",
                "POST /models/model-a:generateContent HTTP/1.1",
                json!({ "contents": [{ "role": "user", "parts": [{ "text": "ping" }] }],
                    "generationConfig": { "maxOutputTokens": 1 } }),
            ),
        ] {
            let scratch = Scratch::new("probe-test");
            let server = Server::answer(response("200 OK", &[], br#"{"id":"x"}"#));
            // The model in use comes from settings.json.
            fs::write(
                scratch.0.join("settings.json"),
                r#"{"defaultProvider":"lab","defaultModel":"model-a"}"#,
            )
            .expect("settings");
            fs::write(
                scratch.0.join("models.json"),
                format!(
                    r#"{{"providers":{{"lab":{{"baseUrl":"{}","api":"{api}"}}}}}}"#,
                    server.url
                ),
            )
            .expect("models");
            let mut params = params(
                &scratch.0,
                "testConnection",
                json!({ "id": "lab", "baseUrl": server.url, "protocol": api }),
            );
            params["existing"] = true.into();
            params["key"] = KEY.into();
            let answer = probe(&params, &no_env).expect("answer");
            assert_eq!(answer["result"]["category"], "ok", "{api}");
            assert_eq!(answer["result"]["model"], "model-a", "{api}");
            let seen = server.seen();
            assert_eq!(seen[0].line, line, "{api}");
            let body: Value = serde_json::from_slice(&seen[0].body).expect("json");
            assert_eq!(body, expected, "{api}");
            if api == "anthropic-messages" {
                assert_eq!(seen[0].header("anthropic-version"), Some(ANTHROPIC_VERSION));
            }
        }
    }

    #[test]
    fn error_answers_carry_the_status_and_the_servers_code_only() {
        for (api, status, body, category, code) in [
            (
                "anthropic-messages",
                "401 Unauthorized",
                &br#"{"type":"error","error":{"type":"authentication_error","message":"invalid x-api-key test-key-not-real"}}"#[..],
                "unauthorized",
                Some("authentication_error"),
            ),
            (
                "google-generative-ai",
                "400 Bad Request",
                &br#"{"error":{"code":400,"message":"API key not valid","status":"INVALID_ARGUMENT"}}"#[..],
                "requestRejected",
                Some("INVALID_ARGUMENT"),
            ),
            (
                "openai-completions",
                "429 Too Many Requests",
                &br#"{"error":{"message":"slow down","type":"requests","code":"rate_limit_exceeded"}}"#[..],
                "rateLimited",
                Some("rate_limit_exceeded"),
            ),
            ("openai-responses", "302 Found", &b""[..], "redirected", None),
            ("openai-responses", "503 Service Unavailable", &b"busy"[..], "serverError", None),
        ] {
            let scratch = Scratch::new("probe-errors");
            let server = Server::answer(response(
                status,
                &[("Location", "https://elsewhere.example.com/")],
                body,
            ));
            let mut params = params(
                &scratch.0,
                "testConnection",
                json!({ "baseUrl": server.url, "protocol": api, "model": "model-a" }),
            );
            params["key"] = KEY.into();
            let answer = probe(&params, &no_env).expect("answer");
            assert_eq!(answer["result"]["category"], category, "{api} {status}");
            assert_eq!(answer["result"]["code"].as_str(), code, "{api} {status}");
            let text = answer.to_string();
            assert!(!text.contains(KEY) && !text.contains("invalid x-api-key"), "{text}");
            assert_eq!(server.seen().len(), 1, "a redirect is not followed");
        }
    }

    #[test]
    fn nothing_is_sent_without_a_key_or_a_request_pi_would_make() {
        let scratch = Scratch::new("probe-unsent");
        fs::write(
            scratch.0.join("models.json"),
            r#"{"providers":{
                "cmd":{"apiKey":"!op read secret-item","api":"openai-completions"},
                "header-cmd":{"api":"openai-completions","headers":{"X-Team":"!op read team"}},
                "unset":{"apiKey":"$UNSET_KEY","api":"openai-completions"}
            }}"#,
        )
        .expect("models");
        let base = "https://gateway.example.com/v1";
        for (id, provider, category) in [
            (
                "cmd",
                json!({ "id": "cmd", "baseUrl": base, "protocol": "openai-completions" }),
                "unsupported",
            ),
            (
                "header-cmd",
                json!({ "id": "header-cmd", "baseUrl": base, "protocol": "openai-completions" }),
                "unsupported",
            ),
            (
                "unset",
                json!({ "id": "unset", "baseUrl": base, "protocol": "openai-completions",
                "keyVariable": "UNSET_KEY" }),
                "noKey",
            ),
            (
                "bedrock",
                json!({ "baseUrl": base, "protocol": "bedrock-converse-stream" }),
                "unsupported",
            ),
            ("none", json!({ "baseUrl": base }), "unsupported"),
        ] {
            let mut params = params(&scratch.0, "fetchModels", provider);
            params["existing"] = true.into();
            let answer = probe(&params, &no_env).expect("answer");
            assert_eq!(
                answer["result"],
                json!({ "category": category, "durationMs": 0 }),
                "{id}"
            );
        }
        // A test without a model to ask for.
        let params = params(
            &scratch.0,
            "testConnection",
            json!({ "baseUrl": base, "protocol": "openai-responses" }),
        );
        let answer = probe(&params, &no_env).expect("answer");
        assert_eq!(answer["result"]["category"], "unsupported");
    }

    #[test]
    fn requests_breaking_cores_rules_are_refused() {
        let scratch = Scratch::new("probe-refused");
        let base = json!({ "baseUrl": "https://gateway.example.com/v1", "protocol": "openai-completions" });
        for (field, value) in [
            ("probe", json!("listEverything")),
            (
                "provider",
                json!({ "baseUrl": "https://user:secret@gateway.example.com/v1" }),
            ),
            (
                "provider",
                json!({ "baseUrl": "https://gateway.example.com/v1", "extra": 1 }),
            ),
            ("key", json!("line\nbreak")),
            ("headers", json!([{ "name": "Host", "value": "x" }])),
            ("existing", json!("yes")),
        ] {
            let mut params = params(&scratch.0, "fetchModels", base.clone());
            params[field] = value;
            let error = probe(&params, &no_env).expect_err("refused");
            assert_eq!(code(&error), "pi.configuration.invalidParams", "{field}");
        }
        let mut unknown = params(&scratch.0, "fetchModels", base);
        unknown["headers"] = json!([{ "name": "X-Missing" }]);
        let error = probe(&unknown, &no_env).expect_err("refused");
        assert_eq!(code(&error), "pi.providers.unknownHeader");
    }
}
