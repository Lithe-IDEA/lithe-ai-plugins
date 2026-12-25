//! `antigravity.providers.probe`: on user request, lists models (`fetchModels`)
//! or tests connectivity (`testConnection`) for Gemini API or custom
//! Gemini-compatible endpoints.
//!
//! Default Google Account mode (`googleAccount`) is NEVER probed and returns
//! `unsupported` immediately without reading credentials or contacting Google.

use std::io::Read;
use std::time::{Duration, Instant};

use lithe_plugin_sdk::FunctionError;
use serde_json::{json, Value};

use crate::configuration::{check_agent, invalid_params, web_url};
use crate::names::{key_ok, name_ok};
use crate::probe_answer::{
    elapsed_ms, listed_models, status_category, Outcome, Probe, MAX_DURATION_MS,
};
use crate::providers::{stored_key, GEMINI_API, GEMINI_DEFAULT_BASE_URL, GOOGLE_ACCOUNT};
use crate::saved_providers::KeyStore;
use crate::server_code::server_code;

pub const FUNCTION: &str = "antigravity.providers.probe";
/// Where a server's own error code is, such as `PERMISSION_DENIED`: Gemini's
/// `error.status`, or a gateway's `error.code`.
const CODES: [&str; 2] = ["status", "code"];
/// The model a connection test asks when the request names none.
const TESTED_MODEL: &str = "gemini-2.5-pro";

/// Answers `{agentID, files, probe, provider: {id?, baseUrl, protocol?,
/// keyVariable?, model?}, existing, timeoutMilliseconds, maximumResponseBytes,
/// key?}` with a `litheAgentProvidersProbe` answer.
pub fn probe(params: &Value, keys: Option<&dyn KeyStore>) -> Result<Value, FunctionError> {
    check_agent(params)?;
    let probe = Probe::of(params)?;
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
        return Ok(Outcome::unsent("unsupported").answer(None));
    }

    let base_url = provider
        .get("baseUrl")
        .and_then(Value::as_str)
        .filter(|u| web_url(u))
        .or_else(|| (provider_id == GEMINI_API).then_some(GEMINI_DEFAULT_BASE_URL));
    let Some(base_url) = base_url else {
        return Ok(Outcome::unsent("unsupported").answer(None));
    };
    // The model a connection test asks for, as the answer reports it.
    let asked_model = (probe == Probe::TestConnection).then(|| {
        provider
            .get("model")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|m| name_ok(m) && !m.contains('/'))
            .unwrap_or(TESTED_MODEL)
            .to_string()
    });

    let key = resolve_key(params.get("key"), provider_id, keys)?;
    let Some(api_key) = key else {
        return Ok(Outcome::unsent("noKey").answer(asked_model.as_deref()));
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
            let model = asked_model.as_deref().unwrap_or(TESTED_MODEL);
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

    let duration_ms = elapsed_ms(started);
    let ended = |category, status, code, models| {
        let outcome = Outcome {
            category,
            status,
            code,
            duration_ms,
            models,
        };
        Ok(outcome.answer(asked_model.as_deref()))
    };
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
            return ended(category, None, None, None);
        }
    };

    let status = resp.status().as_u16();
    let mut body = Vec::new();
    let _ = resp
        .body_mut()
        .as_reader()
        .take((max_bytes + 1) as u64)
        .read_to_end(&mut body);
    let answered = Some(status).filter(|status| (100..600).contains(status));
    if body.len() > max_bytes {
        return ended("responseTooLarge", answered, None, None);
    }
    if answered.is_none() {
        return ended("connectFailed", None, None, None);
    }
    if !(200..300).contains(&status) {
        let category = status_category(status).unwrap_or("serverError");
        // Core takes a server code only with a status of 400 or more.
        let code = (status >= 400)
            .then(|| server_code(&body, &CODES))
            .flatten();
        return ended(category, answered, code, None);
    }

    let body = serde_json::from_slice::<Value>(&body).unwrap_or_default();
    let models = match probe {
        Probe::FetchModels => gemini_models(&body),
        Probe::TestConnection => None,
    };
    let understood = match probe {
        Probe::FetchModels => models.is_some(),
        Probe::TestConnection => body.is_object(),
    };
    let category = if understood { "ok" } else { "invalidResponse" };
    ended(category, answered, None, models)
}

fn resolve_key(
    given: Option<&Value>,
    provider_id: &str,
    keys: Option<&dyn KeyStore>,
) -> Result<Option<String>, FunctionError> {
    if let Some(s) = given.and_then(Value::as_str).filter(|s| !s.is_empty()) {
        if !key_ok(s) {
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

/// The models of a Gemini `models.list` answer: `{models: [{name, displayName?,
/// inputTokenLimit?}]}`. `None` when the answer has no `models` array.
fn gemini_models(body: &Value) -> Option<Vec<Value>> {
    Some(listed_models(
        body["models"].as_array()?,
        |item| {
            item["name"]
                .as_str()
                .map(|name| name.strip_prefix("models/").unwrap_or(name))
        },
        &["displayName"],
        &["inputTokenLimit"],
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::Keys;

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
            server_code(
                br#"{"error":{"code":403,"status":"PERMISSION_DENIED","message":"no"}}"#,
                &CODES
            )
            .as_deref(),
            Some("PERMISSION_DENIED")
        );
        assert_eq!(
            server_code(br#"{"error":{"code":429}}"#, &CODES).as_deref(),
            Some("429")
        );
        assert_eq!(
            server_code(br#"{"error":{"status":"has space"}}"#, &CODES),
            None
        );
    }

    #[test]
    fn parses_gemini_models_list() {
        let models = gemini_models(&json!({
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
        assert!(gemini_models(&json!({ "error": {} })).is_none());
    }
}
