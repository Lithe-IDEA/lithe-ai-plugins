//! `antigravity.providers.probe`: on user request, lists models (`fetchModels`)
//! or tests connectivity (`testConnection`) for Gemini API or custom
//! Gemini-compatible endpoints.
//!
//! Default Google Account mode (`googleAccount`) is NEVER probed and returns
//! `unsupported` immediately without reading credentials or contacting Google.

use std::io::Read;
use std::time::{Duration, Instant};

use lithe_plugin_sdk::{Credentials, FunctionError};
use serde_json::{json, Map, Value};

use crate::configuration::{check_agent, invalid_params, web_url};
use crate::providers::{
    credential_key, GEMINI_API, GEMINI_DEFAULT_BASE_URL, GOOGLE_ACCOUNT, MAX_KEY_BYTES,
};

pub const FUNCTION: &str = "antigravity.providers.probe";

#[cfg(test)]
pub const PROBES: [&str; 2] = ["fetchModels", "testConnection"];

const FORMAT: &str = "litheAgentProvidersProbe";
const MAX_DURATION_MS: u64 = 30_000;
const MAX_MODELS: usize = 2048;
const MAX_CODE_BYTES: usize = 64;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Probe {
    FetchModels,
    TestConnection,
}

pub fn probe(params: &Value, credentials: Option<&Credentials>) -> Result<Value, FunctionError> {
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
        .min(4 * 1024 * 1024) as usize;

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
        return Ok(answer("unsupported", None, None, 0, None));
    }

    let base_url = provider
        .get("baseUrl")
        .and_then(Value::as_str)
        .filter(|u| web_url(u))
        .or_else(|| (provider_id == GEMINI_API).then_some(GEMINI_DEFAULT_BASE_URL));
    let Some(base_url) = base_url else {
        return Ok(answer("unsupported", None, None, 0, None));
    };

    let key = resolve_key(params.get("key"), provider_id, credentials)?;
    let Some(api_key) = key else {
        return Ok(answer("noKey", None, None, 0, None));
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
            let model = provider
                .get("model")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|m| !m.is_empty() && !m.contains('/') && !m.chars().any(char::is_control))
                .unwrap_or("gemini-2.5-pro");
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
        Err(ureq::Error::Timeout(_)) => {
            return Ok(answer("timedOut", None, None, duration_ms, None));
        }
        Err(_) => {
            return Ok(answer("unreachable", None, None, duration_ms, None));
        }
    };

    let status = resp.status().as_u16();
    let mut body = Vec::new();
    let _ = resp
        .body_mut()
        .as_reader()
        .take((max_bytes + 1) as u64)
        .read_to_end(&mut body);
    if body.len() > max_bytes {
        return Ok(answer(
            "invalidResponse",
            Some(status),
            None,
            duration_ms,
            None,
        ));
    }

    if (300..400).contains(&status) {
        return Ok(answer("redirected", Some(status), None, duration_ms, None));
    }
    if !(200..300).contains(&status) {
        let code = extract_error_code(&body);
        let category = match status {
            401 | 403 => "authFailed",
            404 => "notFound",
            429 => "rateLimited",
            500..=599 => "serverError",
            _ => "requestFailed",
        };
        return Ok(answer(category, Some(status), code, duration_ms, None));
    }

    match probe {
        Probe::FetchModels => {
            let Ok(parsed) = serde_json::from_slice::<Value>(&body) else {
                return Ok(answer(
                    "invalidResponse",
                    Some(status),
                    None,
                    duration_ms,
                    None,
                ));
            };
            let models = parse_gemini_models(&parsed);
            Ok(answer("ok", Some(status), None, duration_ms, Some(models)))
        }
        Probe::TestConnection => Ok(answer("ok", Some(status), None, duration_ms, None)),
    }
}

fn resolve_key(
    given: Option<&Value>,
    provider_id: &str,
    credentials: Option<&Credentials>,
) -> Result<Option<String>, FunctionError> {
    if let Some(s) = given.and_then(Value::as_str).filter(|s| !s.is_empty()) {
        if s.len() > MAX_KEY_BYTES || s.chars().any(char::is_control) {
            return Err(invalid_params());
        }
        return Ok(Some(s.to_string()));
    }
    if let Some(creds) = credentials {
        if let Ok(key_name) = credential_key(provider_id) {
            if let Ok(Some(stored)) = creds.get(&key_name) {
                if !stored.is_empty() {
                    return Ok(Some(stored));
                }
            }
        }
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

fn extract_error_code(body: &[u8]) -> Option<String> {
    let parsed: Value = serde_json::from_slice(body).ok()?;
    let code = parsed["error"]["status"]
        .as_str()
        .or_else(|| parsed["error"]["code"].as_str())?;
    let trimmed = code.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_CODE_BYTES {
        return None;
    }
    trimmed
        .bytes()
        .all(|b| b.is_ascii_graphic())
        .then(|| trimmed.to_string())
}

fn parse_gemini_models(parsed: &Value) -> Vec<Value> {
    let Some(items) = parsed["models"].as_array() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items.iter().take(MAX_MODELS) {
        let Some(raw_name) = item["name"].as_str() else {
            continue;
        };
        let id = raw_name.strip_prefix("models/").unwrap_or(raw_name).trim();
        if id.is_empty() {
            continue;
        }
        let mut model = json!({ "id": id });
        if let Some(display) = item["displayName"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            model["name"] = json!(display);
        }
        if let Some(limit) = item["inputTokenLimit"].as_u64().filter(|&n| n > 0) {
            model["contextWindow"] = json!(limit);
        }
        out.push(model);
    }
    out
}

fn answer(
    category: &str,
    status: Option<u16>,
    code: Option<String>,
    duration_ms: u64,
    models: Option<Vec<Value>>,
) -> Value {
    let mut out = Map::new();
    out.insert("format".into(), FORMAT.into());
    out.insert("version".into(), 0.into());
    out.insert("category".into(), category.into());
    out.insert("durationMilliseconds".into(), duration_ms.into());
    if let Some(s) = status {
        out.insert("httpStatus".into(), s.into());
    }
    if let Some(c) = code {
        out.insert("serverCode".into(), c.into());
    }
    if let Some(m) = models {
        out.insert("models".into(), Value::Array(m));
    }
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn google_account_probe_is_unsupported_without_network() {
        let res = probe(
            &json!({
                "agentID": "antigravity",
                "probe": "testConnection",
                "existing": true,
                "timeoutMilliseconds": 5000,
                "maximumResponseBytes": 65536,
                "provider": { "id": "googleAccount" }
            }),
            None,
        )
        .expect("probe");
        assert_eq!(res["category"], "unsupported");
        assert_eq!(res["durationMilliseconds"], 0);
    }

    #[test]
    fn parses_gemini_models_list() {
        let models = parse_gemini_models(&json!({
            "models": [
                {
                    "name": "models/gemini-2.5-pro",
                    "displayName": "Gemini 2.5 Pro",
                    "inputTokenLimit": 1048576
                }
            ]
        }));
        assert_eq!(models.len(), 1);
        assert_eq!(models[0]["id"], "gemini-2.5-pro");
        assert_eq!(models[0]["name"], "Gemini 2.5 Pro");
        assert_eq!(models[0]["contextWindow"], 1_048_576);
    }
}
