//! 供应商探测：用户点了之后，替他列出供应商提供的模型（`fetchModels`），或
//! 发一个最小的 Anthropic Messages 请求试连接（`testConnection`）。规则见
//! Core 契约“Models and providers”一节的 Probes 和 Provider functions。
//!
//! 请求按 Claude Code 的做法发：它用 Anthropic 的 SDK，把地址
//! （`ANTHROPIC_BASE_URL`）当作根，列模型是 `GET <地址>/v1/models`，对话是
//! `POST <地址>/v1/messages`，都带 `anthropic-version: 2023-06-01`。试连接问
//! `{model, max_tokens: 1, messages: [{role: "user", content: "ping"}]}`。
//!
//! 密钥依次取：
//!
//! 1. 用户这次填的；
//! 2. Lithe 保存的供应商在本插件凭据里的密钥（`provider:<ID>`）；
//! 3. 供应商就是 `settings.json` 的 `env.ANTHROPIC_BASE_URL` 时（ID 为
//!    `custom`，或地址相同），块里的 `ANTHROPIC_AUTH_TOKEN`，再否则
//!    `ANTHROPIC_API_KEY`。
//!
//! 前两种和 `ANTHROPIC_AUTH_TOKEN` 作为 `Authorization: Bearer` 发送（Lithe
//! 切换供应商时就把密钥写进 `ANTHROPIC_AUTH_TOKEN`），`ANTHROPIC_API_KEY` 作为
//! `x-api-key`，和 Claude Code 一样。都没有就是 `noKey`，什么都不发。请求头是
//! 这个接口的 `ANTHROPIC_CUSTOM_HEADERS`（每行 `名字: 值`）；用户这次给了
//! 请求头就只发这些，没给值的取原来的值。
//!
//! Anthropic 自己的接口（`firstParty`）用账号登录，登录信息在 Claude Code 的
//! 钥匙串条目里，本插件从不读取，所以用户没填密钥时不探测（`unsupported`）；
//! Bedrock、Vertex AI 等云服务商用各家的签名，也不探测。试连接问的是这次给的
//! 模型；没给时，只有正在用的这个接口才用 `env.ANTHROPIC_MODEL`。
//!
//! 不跟随重定向，只连地址的协议、主机和端口；代理和证书与 latest-version 相同
//! （`latest_version::network_of`：进程环境，其次 `settings.json` 的 `env`）。
//! 密钥、请求头的值和服务器的消息不进回答、错误和日志：回答里只有分类、
//! 状态码、服务器的错误代码和耗时。

use std::collections::BTreeSet;
use std::time::Instant;

use lithe_plugin_sdk::FunctionError;
use serde_json::{json, Map, Value};

use crate::configuration::{check_agent, given_files, invalid_params, name_ok, refusal};
use crate::latest_version::{network_of, USER_AGENT};
use crate::network::{self, Answer, Budget, ProbeFailure, Request};
use crate::providers::{
    credential_key, endpoint, environment_name, provider_id, settings, variable, KeyStore, API_KEY,
    BASE_URL, BUILT_IN, CUSTOM, CUSTOM_HEADERS, FIRST_PARTY, MAX_KEY_BYTES, MODEL, TOKEN,
};

pub const FUNCTION: &str = "claude.providers.probe";

/// 清单里声明的探测，也是 `probe` 接受的全部探测；测试用它核对清单。
#[cfg(test)]
pub const PROBES: [&str; 2] = ["fetchModels", "testConnection"];

const FORMAT: &str = "litheAgentProvidersProbe";
/// Core 对回答的限制。
const MAX_DURATION_MS: u64 = 30_000;
const MAX_MODELS: usize = 2048;
const MAX_CONTEXT_WINDOW: u64 = 1_000_000_000;
const MAX_CODE_BYTES: usize = 64;
/// Core 对这次请求头的限制。
const MAX_HEADERS: usize = 64;
const MAX_HEADER_VALUE_BYTES: usize = 8192;
/// HTTP 客户端自己设置的请求头（小写）：Core 不会发。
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
/// Anthropic 的 SDK 发的 `anthropic-version`。
const ANTHROPIC_VERSION: &str = "2023-06-01";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Probe {
    FetchModels,
    TestConnection,
}

/// 探测的结果：分类、状态码和服务器的错误代码，以及列出的模型。
struct Outcome {
    category: &'static str,
    status: Option<u16>,
    code: Option<String>,
    duration_ms: u64,
    models: Option<Vec<Value>>,
}

impl Outcome {
    /// 什么都没发就结束的结果。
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

/// 密钥和发送它的方式。
enum Key {
    Bearer(String),
    ApiKey(String),
}

/// 回答 `{agentID, files, probe, provider, existing, timeoutMilliseconds,
/// maximumResponseBytes, key?, headers?}`。`process_env` 是后端的进程环境，
/// 只用来找代理和证书；`keys` 是本插件的凭据。
pub fn probe(
    params: &Value,
    process_env: &dyn Fn(&str) -> Option<String>,
    keys: &dyn KeyStore,
) -> Result<Value, FunctionError> {
    check_agent(params)?;
    let (_, settings_file) = given_files(params)?;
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
    let id = optional(provider, "id", provider_id)?;
    let base_url = provider["baseUrl"]
        .as_str()
        .filter(|url| endpoint(url))
        .ok_or_else(invalid_params)?;
    optional(provider, "protocol", name_ok)?;
    optional(provider, "keyVariable", environment_name)?;
    let model = optional(provider, "model", name_ok)?;
    let typed_key = optional(params, "key", key_ok)?;
    let typed_headers = typed_headers(&params["headers"])?;

    let (settings, _) = settings(settings_file.as_ref())?;
    let env = settings
        .get("env")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    // 这个供应商是不是 `env.ANTHROPIC_BASE_URL` 那个接口。
    let configured = variable(&env, BASE_URL)
        .is_some_and(|url| url.trim_end_matches('/') == base_url.trim_end_matches('/'));
    let this_endpoint = id == Some(CUSTOM) || configured;
    let asked_model = match probe {
        Probe::FetchModels => None,
        Probe::TestConnection => model.map(str::to_string).or_else(|| {
            variable(&env, MODEL)
                .filter(|model| this_endpoint && name_ok(model))
                .map(str::to_string)
        }),
    };
    let cloud = id.is_some_and(|id| {
        id != FIRST_PARTY && BUILT_IN.iter().any(|(built_in, ..)| *built_in == id)
    });

    let outcome = if cloud
        || (id == Some(FIRST_PARTY) && typed_key.is_none())
        || (probe == Probe::TestConnection && asked_model.is_none())
    {
        Outcome::unsent("unsupported")
    } else {
        let key = match typed_key {
            Some(key) => Some(Key::Bearer(key.to_string())),
            None => saved_key(id, existing, keys)?.map(Key::Bearer).or_else(|| {
                this_endpoint
                    .then(|| {
                        variable(&env, TOKEN)
                            .filter(|key| key_ok(key))
                            .map(|key| Key::Bearer(key.to_string()))
                            .or_else(|| {
                                variable(&env, API_KEY)
                                    .filter(|key| key_ok(key))
                                    .map(|key| Key::ApiKey(key.to_string()))
                            })
                    })
                    .flatten()
            }),
        };
        match key {
            None => Outcome::unsent("noKey"),
            Some(key) => {
                let own = if this_endpoint {
                    custom_headers(variable(&env, CUSTOM_HEADERS).unwrap_or_default())
                } else {
                    Vec::new()
                };
                let headers = match &typed_headers {
                    Some(typed) => given_headers(typed, &own)?,
                    None => own,
                };
                // 进程环境优先，其次 `settings.json` 的 `env`，和 Claude Code 一样。
                let lookup = |name: &str| {
                    process_env(name)
                        .or_else(|| env.get(name).and_then(Value::as_str).map(str::to_string))
                        .filter(|value| !value.trim().is_empty())
                };
                // 读不了的证书文件 Claude Code 跳过，这里也跳过。
                let network = network_of(&lookup, &mut Vec::new());
                send(
                    probe,
                    base_url,
                    &key,
                    &headers,
                    asked_model.as_deref(),
                    &network,
                    budget,
                )
            }
        }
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

/// `value[field]`：没有是 `None`，有就要是符合 `valid` 的字符串。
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

/// Core 对密钥的限制：1–1024 字节，没有控制字符。
fn key_ok(key: &str) -> bool {
    !key.is_empty() && key.len() <= MAX_KEY_BYTES && !key.chars().any(char::is_control)
}

/// Core 对请求头名的规则：供应商 ID 的规则，且不是 HTTP 客户端自己设置的。
fn header_name(name: &str) -> bool {
    provider_id(name) && !CLIENT_HEADERS.contains(&name.to_ascii_lowercase().as_str())
}

/// Core 对请求头值的规则：1–8192 字节，没有控制字符。
fn header_value(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_HEADER_VALUE_BYTES
        && !value.chars().any(char::is_control)
}

/// 一个请求头的名字和这次给的值；没给值是 `None`。
type TypedHeader = (String, Option<String>);

/// 这次给的请求头：名字不分大小写不重复，最多 64 个。没给是 `None`。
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
    refusal(
        "claude.providers.unknownHeader",
        "A header without a value is not one the provider has.",
    )
}

/// Lithe 保存的供应商在本插件凭据里的密钥。凭据服务失败时拒绝，不带它的
/// 消息。
fn saved_key(
    id: Option<&str>,
    existing: bool,
    keys: &dyn KeyStore,
) -> Result<Option<String>, FunctionError> {
    let Some(id) = id.filter(|id| {
        existing && *id != CUSTOM && !BUILT_IN.iter().any(|(built_in, ..)| built_in == id)
    }) else {
        return Ok(None);
    };
    let name = credential_key(id)?;
    keys.get(&name)
        .map(|key| key.filter(|key| key_ok(key)))
        .map_err(|()| {
            refusal(
                "claude.providers.credentialsFailed",
                "The provider's key could not be read from the system's credential store.",
            )
        })
}

/// `ANTHROPIC_CUSTOM_HEADERS` 里的请求头：每行 `名字: 值`，名字合规则、值
/// 合规则的才发，同名只发第一个。
fn custom_headers(text: &str) -> Vec<(String, String)> {
    let mut headers: Vec<(String, String)> = Vec::new();
    for line in text.lines() {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let (name, value) = (name.trim(), value.trim());
        if headers.len() < MAX_HEADERS
            && header_name(name)
            && header_value(value)
            && !headers
                .iter()
                .any(|(known, _)| known.eq_ignore_ascii_case(name))
        {
            headers.push((name.to_string(), value.to_string()));
        }
    }
    headers
}

/// 这次给的请求头：没给值的取这个接口原来的值。
fn given_headers(
    typed: &[TypedHeader],
    own: &[(String, String)],
) -> Result<Vec<(String, String)>, FunctionError> {
    typed
        .iter()
        .map(|(name, value)| match value {
            Some(value) => Ok((name.clone(), value.clone())),
            None => own
                .iter()
                .find(|(known, _)| known.eq_ignore_ascii_case(name))
                .map(|(_, value)| (name.clone(), value.clone()))
                .ok_or_else(unknown_header),
        })
        .collect()
}

/// 发出探测请求，把回答归到一类。
fn send(
    probe: Probe,
    base_url: &str,
    key: &Key,
    user_headers: &[(String, String)],
    model: Option<&str>,
    network: &network::Network,
    budget: Budget,
) -> Outcome {
    let base = base_url.trim_end_matches('/');
    let (url, body) = match (probe, model) {
        (Probe::FetchModels, _) => (format!("{base}/v1/models?limit=1000"), None),
        (Probe::TestConnection, Some(model)) => (
            format!("{base}/v1/messages"),
            Some(
                json!({ "model": model, "max_tokens": 1,
                    "messages": [{ "role": "user", "content": "ping" }] })
                .to_string()
                .into_bytes(),
            ),
        ),
        (Probe::TestConnection, None) => return Outcome::unsent("unsupported"),
    };
    let mut headers = vec![
        ("Accept".to_string(), "application/json".to_string()),
        (
            "anthropic-version".to_string(),
            ANTHROPIC_VERSION.to_string(),
        ),
    ];
    match key {
        Key::Bearer(key) => headers.push(("Authorization".into(), format!("Bearer {key}"))),
        Key::ApiKey(key) => headers.push(("x-api-key".into(), key.clone())),
    }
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
        Ok(answer) => classify(probe, &answer),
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

/// 回答的分类：状态码决定，2xx 再看回答是不是 Messages 协议的样子。
fn classify(probe: Probe, answer: &Answer) -> Outcome {
    let status = answer.status;
    let category = match status {
        200..=299 => {
            let body: Option<Value> = serde_json::from_slice(&answer.body).ok();
            let read = match probe {
                Probe::FetchModels => body.as_ref().and_then(models).map(Some),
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
        // 别的状态码不是 HTTP 的回答。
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

/// 列模型的回答里的模型：`{data: [{id, display_name?, ...}]}`。ID 和名字不合
/// Core 规则的跳过，同一个 ID 只留第一个，最多 2048 个。`data` 不是数组就是
/// `None`。
fn models(body: &Value) -> Option<Vec<Value>> {
    let items = body["data"].as_array()?;
    let mut seen = BTreeSet::new();
    let mut models = Vec::new();
    for item in items {
        if models.len() >= MAX_MODELS {
            break;
        }
        let Some(id) = item["id"].as_str().filter(|id| name_ok(id)) else {
            continue;
        };
        if !seen.insert(id) {
            continue;
        }
        let mut model = Map::new();
        model.insert("id".into(), id.into());
        if let Some(name) = item["display_name"]
            .as_str()
            .filter(|name| name_ok(name) && *name != id)
        {
            model.insert("name".into(), name.into());
        }
        if let Some(tokens) = ["max_input_tokens", "context_window", "context_length"]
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

/// 出错回答里服务器的错误代码：Anthropic 的 `error.type`，网关常用的
/// `error.code`。只取合 Core 规则的代码（1–64 字节的字母、数字和 `-_.+`），
/// 不取消息。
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
    ["type", "code"]
        .iter()
        .find_map(|key| error[*key].as_str().filter(|code| token(code)))
        .map(str::to_string)
        .or_else(|| error["code"].as_i64().map(|code| code.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::network::tests::{response, Scratch, Server};
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::fs;
    use std::path::Path;

    const KEY: &str = "test-key-not-real";

    /// 内存里的凭据。
    #[derive(Default)]
    struct Keys(RefCell<HashMap<String, String>>, bool);

    impl KeyStore for Keys {
        fn get(&self, key: &str) -> Result<Option<String>, ()> {
            if self.1 {
                return Err(());
            }
            Ok(self.0.borrow().get(key).cloned())
        }
        fn set(&self, key: &str, secret: &str) -> Result<(), ()> {
            self.0.borrow_mut().insert(key.into(), secret.into());
            Ok(())
        }
        fn delete(&self, key: &str) -> Result<(), ()> {
            self.0.borrow_mut().remove(key);
            Ok(())
        }
    }

    fn params(dir: &Path, probe: &str, provider: Value) -> Value {
        let settings = dir.join("settings.json");
        json!({
            "agentID": "claude",
            "files": [{ "id": "settings", "path": settings, "exists": settings.exists() }],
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
            .find(|part| part.starts_with("claude."))
            .unwrap_or(&text)
            .to_string()
    }

    #[test]
    fn the_configured_endpoint_lists_models_with_its_token_and_headers() {
        let scratch = Scratch::new("probe-models");
        let server = Server::answer(response(
            "200 OK",
            &[],
            br#"{"data":[{"id":"model-a","display_name":"Model A","type":"model"},{"id":"model-a"},{"id":"model-b"}],"has_more":false}"#,
        ));
        fs::write(
            scratch.0.join("settings.json"),
            format!(
                r#"{{"env":{{"ANTHROPIC_BASE_URL":"{}/","ANTHROPIC_AUTH_TOKEN":"{KEY}",
                    "ANTHROPIC_CUSTOM_HEADERS":"X-Team: team-not-real\nX-Trace: trace-not-real"}}}}"#,
                server.url
            ),
        )
        .expect("settings");
        let mut params = params(
            &scratch.0,
            "fetchModels",
            json!({ "id": "custom", "baseUrl": server.url }),
        );
        params["existing"] = true.into();
        let answer = probe(&params, &no_env, &Keys::default()).expect("answer");
        assert_eq!(answer["result"]["category"], "ok");
        assert_eq!(
            answer["models"],
            json!([{ "id": "model-a", "name": "Model A" }, { "id": "model-b" }])
        );
        let seen = server.seen();
        assert_eq!(seen[0].line, "GET /v1/models?limit=1000 HTTP/1.1");
        assert_eq!(
            seen[0].header("authorization"),
            Some(format!("Bearer {KEY}").as_str())
        );
        assert_eq!(seen[0].header("anthropic-version"), Some(ANTHROPIC_VERSION));
        assert_eq!(seen[0].header("x-team"), Some("team-not-real"));
        assert_eq!(seen[0].header("x-trace"), Some("trace-not-real"));
    }

    #[test]
    fn a_saved_provider_tests_its_model_with_the_key_lithe_keeps() {
        let scratch = Scratch::new("probe-saved");
        let server = Server::answer(response(
            "200 OK",
            &[],
            br#"{"id":"msg_1","type":"message"}"#,
        ));
        let keys = Keys::default();
        keys.set("provider:gateway", KEY).expect("key");
        let mut params = params(
            &scratch.0,
            "testConnection",
            json!({ "id": "gateway", "baseUrl": server.url, "model": "glm-5" }),
        );
        params["existing"] = true.into();
        params["headers"] = json!([{ "name": "X-New", "value": "new-not-real" }]);
        let answer = probe(&params, &no_env, &keys).expect("answer");
        assert_eq!(answer["result"]["category"], "ok");
        assert_eq!(answer["result"]["model"], "glm-5");
        let seen = server.seen();
        assert_eq!(seen[0].line, "POST /v1/messages HTTP/1.1");
        assert_eq!(
            seen[0].header("authorization"),
            Some(format!("Bearer {KEY}").as_str())
        );
        assert_eq!(seen[0].header("x-new"), Some("new-not-real"));
        let body: Value = serde_json::from_slice(&seen[0].body).expect("json");
        assert_eq!(
            body,
            json!({ "model": "glm-5", "max_tokens": 1,
                "messages": [{ "role": "user", "content": "ping" }] })
        );
    }

    #[test]
    fn an_api_key_goes_as_x_api_key_and_errors_carry_only_the_code() {
        let scratch = Scratch::new("probe-errors");
        let server = Server::answer(response(
            "401 Unauthorized",
            &[],
            br#"{"type":"error","error":{"type":"authentication_error","message":"invalid x-api-key test-key-not-real"}}"#,
        ));
        fs::write(
            scratch.0.join("settings.json"),
            format!(
                r#"{{"env":{{"ANTHROPIC_BASE_URL":"{}","ANTHROPIC_API_KEY":"{KEY}","ANTHROPIC_MODEL":"glm-5"}}}}"#,
                server.url
            ),
        )
        .expect("settings");
        let mut params = params(
            &scratch.0,
            "testConnection",
            json!({ "id": "custom", "baseUrl": server.url }),
        );
        params["existing"] = true.into();
        let answer = probe(&params, &no_env, &Keys::default()).expect("answer");
        assert_eq!(answer["result"]["category"], "unauthorized");
        assert_eq!(answer["result"]["status"], 401);
        assert_eq!(answer["result"]["code"], "authentication_error");
        assert_eq!(answer["result"]["model"], "glm-5");
        let text = answer.to_string();
        assert!(
            !text.contains(KEY) && !text.contains("invalid x-api-key"),
            "{text}"
        );
        let seen = server.seen();
        assert_eq!(seen[0].header("x-api-key"), Some(KEY));
        assert_eq!(seen[0].header("authorization"), None);
    }

    #[test]
    fn nothing_is_sent_without_a_key_or_a_request_claude_code_can_make() {
        let scratch = Scratch::new("probe-unsent");
        let base = "https://gateway.example.com";
        for (provider, category) in [
            // Anthropic 自己的接口用账号登录，没填密钥不探测。
            (
                json!({ "id": "firstParty", "baseUrl": base }),
                "unsupported",
            ),
            (json!({ "id": "bedrock", "baseUrl": base }), "unsupported"),
            (json!({ "id": "vertex", "baseUrl": base }), "unsupported"),
            // 新的供应商，没填密钥。
            (json!({ "id": "fresh", "baseUrl": base }), "noKey"),
        ] {
            let params = params(&scratch.0, "fetchModels", provider.clone());
            let answer = probe(&params, &no_env, &Keys::default()).expect("answer");
            assert_eq!(
                answer["result"],
                json!({ "category": category, "durationMs": 0 }),
                "{provider}"
            );
        }
        let params = params(
            &scratch.0,
            "testConnection",
            json!({ "id": "fresh", "baseUrl": base }),
        );
        let mut with_key = params.clone();
        with_key["key"] = KEY.into();
        let answer = probe(&with_key, &no_env, &Keys::default()).expect("answer");
        assert_eq!(
            answer["result"]["category"], "unsupported",
            "no model to ask for"
        );
        // 凭据服务失败时拒绝，不带它的消息。
        let mut saved = params;
        saved["existing"] = true.into();
        saved["provider"]["model"] = "glm-5".into();
        let failing = Keys(RefCell::default(), true);
        let error = probe(&saved, &no_env, &failing).expect_err("refused");
        assert_eq!(code(&error), "claude.providers.credentialsFailed");
    }

    #[test]
    fn requests_breaking_cores_rules_are_refused() {
        let scratch = Scratch::new("probe-refused");
        let base = json!({ "id": "custom", "baseUrl": "https://gateway.example.com" });
        for (field, value) in [
            ("probe", json!("listEverything")),
            (
                "provider",
                json!({ "baseUrl": "https://user:secret@gateway.example.com" }),
            ),
            (
                "provider",
                json!({ "baseUrl": "https://gateway.example.com", "extra": 1 }),
            ),
            ("key", json!("line\nbreak")),
            ("headers", json!([{ "name": "Host", "value": "x" }])),
            ("existing", json!("yes")),
        ] {
            let mut params = params(&scratch.0, "fetchModels", base.clone());
            params[field] = value;
            let error = probe(&params, &no_env, &Keys::default()).expect_err("refused");
            assert_eq!(
                code(&error),
                "claude.configuration.invalidParams",
                "{field}"
            );
        }
        let mut unknown = params(&scratch.0, "fetchModels", base);
        unknown["key"] = KEY.into();
        unknown["headers"] = json!([{ "name": "X-Missing" }]);
        let error = probe(&unknown, &no_env, &Keys::default()).expect_err("refused");
        assert_eq!(code(&error), "claude.providers.unknownHeader");
    }
}
