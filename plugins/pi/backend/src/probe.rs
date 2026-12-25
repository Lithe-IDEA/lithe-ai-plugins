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

use lithe_plugin_sdk::{FunctionError, PluginError};
use serde_json::{json, Map, Value};

use crate::configuration::{check_agent, given};
use crate::jsonc::Syntax;
use crate::latest_version::{network_of, Settings};
use crate::names::{code_word, key_ok, name_ok};
use crate::network::{Budget, Network, Request};
use crate::percent::encode;
use crate::probe_answer::{listed_models, Outcome, Probe};
use crate::probe_request::{optional, send, Asked};
use crate::provider_headers::{environment_name, header_name, header_value, HeaderInput};
use crate::providers::{endpoint, object_of, variable_reference};
use crate::server_code::server_code;

pub const FUNCTION: &str = "pi.providers.probe";

/// What Anthropic's SDK sends as `anthropic-version`.
const ANTHROPIC_VERSION: &str = "2023-06-01";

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
    let Asked {
        probe,
        budget,
        existing,
        id,
        base_url,
        model,
        key: typed_key,
        headers: typed_headers,
    } = Asked::of(params, endpoint)?;
    let protocol = optional(&params["provider"], "protocol", code_word)?;
    let key_variable = optional(&params["provider"], "keyVariable", environment_name)?;

    let [_, models_file, settings_file] = given(params)?;
    let models_file = object_of(models_file, Syntax::Models)?.unwrap_or_default();
    let settings = object_of(settings_file, Syntax::Json)?.unwrap_or_default();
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
                ask(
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

    Ok(outcome.answer(asked_model.as_deref()))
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
        .filter(|model| in_use && name_ok(model));
    let listed = || {
        entry
            .get("models")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .find_map(|model| model["id"].as_str().filter(|id| name_ok(id)))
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
    typed: Option<&[HeaderInput]>,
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
            for HeaderInput { name, value } in typed {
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
fn ask(
    wire: Wire,
    probe: Probe,
    base_url: &str,
    entry: &Map<String, Value>,
    key: Option<&str>,
    user_headers: &[(String, String)],
    model: Option<&str>,
    network: &Network,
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
    send(
        probe,
        &request,
        network,
        budget,
        |body| models(wire, body),
        // Gemini names its codes `status`, Anthropic and OpenAI `type`.
        |body| server_code(body, &["code", "status", "type"]),
    )
}

/// The models of a listing: OpenAI's and Anthropic's `{data: [{id, ...}]}`,
/// Gemini's `{models: [{name: "models/<id>", ...}]}`. `None` when the list is
/// not there.
fn models(wire: Wire, body: &Value) -> Option<Vec<Value>> {
    const WINDOWS: [&str; 5] = [
        "context_window",
        "context_length",
        "max_context_length",
        "inputTokenLimit",
        "max_input_tokens",
    ];
    Some(match wire {
        Wire::Gemini => listed_models(
            body["models"].as_array()?,
            |item| {
                item["name"]
                    .as_str()
                    .map(|name| name.strip_prefix("models/").unwrap_or(name))
            },
            &["display_name", "displayName"],
            &WINDOWS,
        ),
        _ => listed_models(
            body["data"].as_array()?,
            |item| item["id"].as_str(),
            &["display_name", "displayName", "name"],
            &WINDOWS,
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::configuration::{MODELS, SETTINGS};
    use crate::network::tests::{response, Server};
    use crate::scratch::Scratch;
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
            let scratch = Scratch::new("pi-probe-models");
            let server = Server::answer(response("200 OK", &[], body));
            fs::write(
                scratch.join("models.json"),
                format!(
                    r#"{{"providers":{{"lab":{{"baseUrl":"{}/v1","api":"{api}","apiKey":"$LAB_KEY",
                        "headers":{{"X-Team":"team-not-real","X-Org":"$LAB_ORG"}}}}}}}}"#,
                    server.url
                ),
            )
            .expect("models");
            let mut params = params(
                &scratch,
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
            let scratch = Scratch::new("pi-probe-test");
            let server = Server::answer(response("200 OK", &[], br#"{"id":"x"}"#));
            // The model in use comes from settings.json.
            fs::write(
                scratch.join("settings.json"),
                r#"{"defaultProvider":"lab","defaultModel":"model-a"}"#,
            )
            .expect("settings");
            fs::write(
                scratch.join("models.json"),
                format!(
                    r#"{{"providers":{{"lab":{{"baseUrl":"{}","api":"{api}"}}}}}}"#,
                    server.url
                ),
            )
            .expect("models");
            let mut params = params(
                &scratch,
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
            let scratch = Scratch::new("pi-probe-errors");
            let server = Server::answer(response(
                status,
                &[("Location", "https://elsewhere.example.com/")],
                body,
            ));
            let mut params = params(
                &scratch,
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
        let scratch = Scratch::new("pi-probe-unsent");
        fs::write(
            scratch.join("models.json"),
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
            let mut params = params(&scratch, "fetchModels", provider);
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
            &scratch,
            "testConnection",
            json!({ "baseUrl": base, "protocol": "openai-responses" }),
        );
        let answer = probe(&params, &no_env).expect("answer");
        assert_eq!(answer["result"]["category"], "unsupported");
    }

    #[test]
    fn requests_breaking_cores_rules_are_refused() {
        let scratch = Scratch::new("pi-probe-refused");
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
            let mut params = params(&scratch, "fetchModels", base.clone());
            params[field] = value;
            let error = probe(&params, &no_env).expect_err("refused");
            assert_eq!(code(&error), "pi.configuration.invalidParams", "{field}");
        }
        let mut unknown = params(&scratch, "fetchModels", base);
        unknown["headers"] = json!([{ "name": "X-Missing" }]);
        let error = probe(&unknown, &no_env).expect_err("refused");
        assert_eq!(code(&error), "pi.providers.unknownHeader");
    }
}
