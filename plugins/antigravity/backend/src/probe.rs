//! `antigravity.providers.probe`: on user request, lists models (`fetchModels`)
//! or tests connectivity (`testConnection`) for Gemini API or custom
//! Gemini-compatible endpoints.
//!
//! Default Google Account mode (`googleAccount`) is NEVER probed and returns
//! `unsupported` immediately without reading credentials or contacting Google.

use std::io::Read;
use std::time::{Duration, Instant};

use lithe_plugin_sdk::FunctionError;
use serde_json::{json, Map, Value};

use crate::configuration::{check_agent, invalid_params, web_url};
use crate::providers::{
    model_ok, stored_key, KeyStore, GEMINI_API, GEMINI_DEFAULT_BASE_URL, GOOGLE_ACCOUNT,
    MAX_KEY_BYTES,
};

pub const FUNCTION: &str = "antigravity.providers.probe";

#[cfg(test)]
pub const PROBES: [&str; 2] = ["fetchModels", "testConnection"];

const FORMAT: &str = "litheAgentProvidersProbe";
const MAX_DURATION_MS: u64 = 30_000;
const MAX_MODELS: usize = 2048;
const MAX_CODE_BYTES: usize = 64;
const MAX_CONTEXT_WINDOW: u64 = 1_000_000_000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Probe {
    FetchModels,
    TestConnection,
}

/// Answers `{agentID, files, probe, provider: {id?, baseUrl, protocol?,
/// keyVariable?, model?}, existing, timeoutMilliseconds, maximumResponseBytes,
/// key?}` with a `litheAgentProvidersProbe` answer.
pub fn probe(params: &Value, keys: Option<&dyn KeyStore>) -> Result<Value, FunctionError> {
    check_agent(params)?;
    let probe = match params["probe"].as_str() {
        Some("fetchModels") => Probe::FetchModels,
        Some("testConnection") => Probe::TestConnection,
        _ => return Err(invalid_params()),
    };
    let timeout_ms = params["timeoutMilliseconds"]
        .as_u64()
        .filter(|&ms| (100..=MAX_DURATION_MS).contains(&ms))
        .unwrap_or(10_000);
    let max_bytes = params["maximumResponseBytes"]
        .as_u64()
        .filter(|&b| b >= 1024)
        .unwrap_or(1024 * 1024)
        // Core gives 8 MiB for a model list.
        .min(8 * 1024 * 1024) as usize;

    let provider = params
        .get("provider")
        .and_then(Value::as_object)
        .ok_or_else(invalid_params)?;
    let provider_id = provider
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or_default();

    // Never probe Google Account mode or touch Google OAuth credentials.
    if provider_id == GOOGLE_ACCOUNT {
        return Ok(answer("unsupported", None, None, 0, None, None));
    }

    let base_url = provider
        .get("baseUrl")
        .and_then(Value::as_str)
        .filter(|u| web_url(u))
        .or_else(|| (provider_id == GEMINI_API).then_some(GEMINI_DEFAULT_BASE_URL));
    let Some(base_url) = base_url else {
        return Ok(answer("unsupported", None, None, 0, None, None));
    };
    // The model a connection test asks for, as the answer reports it.
    let asked_model = (probe == Probe::TestConnection).then(|| {
        provider
            .get("model")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|m| model_ok(m) && !m.contains('/'))
            .unwrap_or("gemini-2.5-pro")
            .to_string()
    });

    let key = resolve_key(params.get("key"), provider_id, keys)?;
    let Some(api_key) = key else {
        return Ok(answer("noKey", None, None, 0, None, asked_model));
    };

    let base = base_url.trim_end_matches('/');
    let started = Instant::now();
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_millis(timeout_ms)))
        .max_redirects(0)
        .http_status_as_error(false)
        .build();
    let agent: ureq::Agent = config.into();

    let response = match probe {
        Probe::FetchModels => {
            let url = format!("{base}/models");
            agent.get(&url).header("x-goog-api-key", &api_key).call()
        }
        Probe::TestConnection => {
            let model = asked_model.as_deref().unwrap_or("gemini-2.5-pro");
            let url = format!("{base}/models/{model}:generateContent");
            let body = json!({
                "contents": [{ "parts": [{ "text": "ping" }] }],
                "generationConfig": { "maxOutputTokens": 1 }
            });
            agent
                .post(&url)
                .header("x-goog-api-key", &api_key)
                .header("content-type", "application/json")
                .send(body.to_string())
        }
    };

    let duration_ms = (started.elapsed().as_millis() as u64).min(MAX_DURATION_MS);
    let mut resp = match response {
        Ok(r) => r,
        Err(error) => {
            let category = match error {
                ureq::Error::Timeout(_) => "timeout",
                ureq::Error::HostNotFound => "dnsFailed",
                ureq::Error::Tls(_) | ureq::Error::NativeTls(_) | ureq::Error::TlsRequired => {
                    "tlsFailed"
                }
                _ => "connectFailed",
            };
            return Ok(answer(category, None, None, duration_ms, None, asked_model));
        }
    };

    let status = resp.status().as_u16();
    let mut body = Vec::new();
    let _ = resp
        .body_mut()
        .as_reader()
        .take((max_bytes + 1) as u64)
        .read_to_end(&mut body);
    let status = Some(status).filter(|status| (100..600).contains(status));
    if body.len() > max_bytes {
        return Ok(answer(
            "responseTooLarge",
            status,
            None,
            duration_ms,
            None,
            asked_model,
        ));
    }
    let Some(status) = status else {
        return Ok(answer(
            "connectFailed",
            None,
            None,
            duration_ms,
            None,
            asked_model,
        ));
    };

    if !(200..300).contains(&status) {
        let category = match status {
            300..=399 => "redirected",
            401 | 403 => "unauthorized",
            404 => "notFound",
            429 => "rateLimited",
            400..=499 => "requestRejected",
            _ => "serverError",
        };
        // Core takes a server code only with a status of 400 or more.
        let code = (status >= 400).then(|| extract_error_code(&body)).flatten();
        return Ok(answer(
            category,
            Some(status),
            code,
            duration_ms,
            None,
            asked_model,
        ));
    }

    match probe {
        Probe::FetchModels => {
            let parsed = serde_json::from_slice::<Value>(&body).ok();
            let Some(models) = parsed.as_ref().and_then(parse_gemini_models) else {
                return Ok(answer(
                    "invalidResponse",
                    Some(status),
                    None,
                    duration_ms,
                    None,
                    None,
                ));
            };
            Ok(answer(
                "ok",
                Some(status),
                None,
                duration_ms,
                Some(models),
                None,
            ))
        }
        Probe::TestConnection => {
            let category = if serde_json::from_slice::<Value>(&body).is_ok_and(|v| v.is_object()) {
                "ok"
            } else {
                "invalidResponse"
            };
            Ok(answer(
                category,
                Some(status),
                None,
                duration_ms,
                None,
                asked_model,
            ))
        }
    }
}

fn resolve_key(
    given: Option<&Value>,
    provider_id: &str,
    keys: Option<&dyn KeyStore>,
) -> Result<Option<String>, FunctionError> {
    if let Some(s) = given.and_then(Value::as_str).filter(|s| !s.is_empty()) {
        if s.len() > MAX_KEY_BYTES || s.chars().any(char::is_control) {
            return Err(invalid_params());
        }
        return Ok(Some(s.to_string()));
    }
    if let Some(stored) = keys.and_then(|keys| stored_key(keys, provider_id)) {
        return Ok(Some(stored));
    }
    if provider_id == GEMINI_API {
        if let Ok(env_key) = std::env::var("GEMINI_API_KEY") {
            if !env_key.is_empty() {
                return Ok(Some(env_key));
            }
        }
    }
    Ok(None)
}

/// The provider's own error code, such as `PERMISSION_DENIED`: Gemini's
/// `error.status`, or a gateway's `error.code`. Only a code that keeps to
/// Core's token rule (1 to 64 ASCII letters, digits and `-_.+`) is taken;
/// the message never is.
fn extract_error_code(body: &[u8]) -> Option<String> {
    let parsed: Value = serde_json::from_slice(body).ok()?;
    let token = |code: &&str| {
        !code.is_empty()
            && code.len() <= MAX_CODE_BYTES
            && code
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'+'))
    };
    ["status", "code"]
        .iter()
        .find_map(|key| parsed["error"][*key].as_str().filter(token))
        .map(str::to_string)
        .or_else(|| {
            parsed["error"]["code"]
                .as_i64()
                .map(|code| code.to_string())
        })
}

/// The models of a Gemini `models.list` answer: `{models: [{name, displayName?,
/// inputTokenLimit?}]}`. Names that break Core's rules are skipped, a repeated
/// ID keeps its first entry. `None` when the answer has no `models` array.
fn parse_gemini_models(parsed: &Value) -> Option<Vec<Value>> {
    let items = parsed["models"].as_array()?;
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    for item in items {
        if out.len() >= MAX_MODELS {
            break;
        }
        let Some(raw_name) = item["name"].as_str() else {
            continue;
        };
        let id = raw_name.strip_prefix("models/").unwrap_or(raw_name);
        if !model_ok(id) || !seen.insert(id.to_string()) {
            continue;
        }
        let mut model = json!({ "id": id });
        if let Some(display) = item["displayName"]
            .as_str()
            .filter(|name| model_ok(name) && *name != id)
        {
            model["name"] = json!(display);
        }
        if let Some(limit) = item["inputTokenLimit"]
            .as_u64()
            .filter(|n| (1..=MAX_CONTEXT_WINDOW).contains(n))
        {
            model["contextWindow"] = json!(limit);
        }
        out.push(model);
    }
    Some(out)
}

/// The `litheAgentProvidersProbe` answer. `models` only for a model list
/// that came back `ok`; `model` only for a connection test.
fn answer(
    category: &str,
    status: Option<u16>,
    code: Option<String>,
    duration_ms: u64,
    models: Option<Vec<Value>>,
    model: Option<String>,
) -> Value {
    let mut result = Map::new();
    result.insert("category".into(), category.into());
    if let Some(status) = status {
        result.insert("status".into(), status.into());
    }
    if let Some(code) = code {
        result.insert("code".into(), code.into());
    }
    result.insert("durationMs".into(), duration_ms.min(MAX_DURATION_MS).into());
    if let Some(model) = model {
        result.insert("model".into(), model.into());
    }
    let mut out = Map::new();
    out.insert("format".into(), FORMAT.into());
    out.insert("version".into(), 0.into());
    out.insert("result".into(), Value::Object(result));
    if let Some(models) = models {
        out.insert("models".into(), Value::Array(models));
    }
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::tests::Keys;

    fn params(probe: &str, provider: Value) -> Value {
        json!({
            "agentID": "antigravity",
            "files": [],
            "probe": probe,
            "provider": provider,
            "existing": true,
            "timeoutMilliseconds": 5000,
            "maximumResponseBytes": 65536,
        })
    }

    #[test]
    fn google_account_probe_is_unsupported_without_network() {
        let res = probe(
            &params("testConnection", json!({ "id": "googleAccount" })),
            None,
        )
        .expect("probe");
        assert_eq!(
            res,
            json!({
                "format": "litheAgentProvidersProbe",
                "version": 0,
                "result": { "category": "unsupported", "durationMs": 0 },
            })
        );
    }

    #[test]
    fn nothing_is_sent_without_a_key() {
        let keys = Keys::default();
        let res = probe(
            &params(
                "testConnection",
                json!({ "id": "relay", "baseUrl": "https://relay.example/v1beta", "model": "gemini-2.5-flash" }),
            ),
            Some(&keys),
        )
        .expect("probe");
        assert_eq!(
            res["result"],
            json!({ "category": "noKey", "durationMs": 0, "model": "gemini-2.5-flash" })
        );
        assert!(res.get("models").is_none());
    }

    #[test]
    fn the_configured_endpoint_uses_the_key_of_the_active_saved_provider() {
        let keys = Keys::default();
        keys.set("active:provider", "relay").expect("set");
        keys.set("provider:relay", "sk-relay").expect("set");
        assert_eq!(
            resolve_key(None, "custom", Some(&keys))
                .expect("key")
                .as_deref(),
            Some("sk-relay")
        );
        assert_eq!(
            resolve_key(None, "relay", Some(&keys))
                .expect("key")
                .as_deref(),
            Some("sk-relay")
        );
    }

    #[test]
    fn error_codes_keep_to_cores_token_rule() {
        assert_eq!(
            extract_error_code(
                br#"{"error":{"code":403,"status":"PERMISSION_DENIED","message":"no"}}"#
            )
            .as_deref(),
            Some("PERMISSION_DENIED")
        );
        assert_eq!(
            extract_error_code(br#"{"error":{"code":429}}"#).as_deref(),
            Some("429")
        );
        assert_eq!(
            extract_error_code(br#"{"error":{"status":"has space"}}"#),
            None
        );
    }

    #[test]
    fn parses_gemini_models_list() {
        let models = parse_gemini_models(&json!({
            "models": [
                {
                    "name": "models/gemini-2.5-pro",
                    "displayName": "Gemini 2.5 Pro",
                    "inputTokenLimit": 1048576
                },
                { "name": "models/gemini-2.5-pro" },
                { "name": "models/ padded" }
            ]
        }))
        .expect("models");
        assert_eq!(models.len(), 1);
        assert_eq!(models[0]["id"], "gemini-2.5-pro");
        assert_eq!(models[0]["name"], "Gemini 2.5 Pro");
        assert_eq!(models[0]["contextWindow"], 1_048_576);
        assert!(parse_gemini_models(&json!({ "error": {} })).is_none());
    }
}
