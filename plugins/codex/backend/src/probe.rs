//! 供应商探测：用户点了之后，替他列出供应商提供的模型（`fetchModels`），或
//! 发一个最小的 Responses 请求试连接（`testConnection`）。规则见 Core 契约
//! “Models and providers”一节的 Probes 和 Provider functions。
//!
//! 请求按 Codex 的做法发（Codex CLI 0.173 `codex-rs/model-provider-info`）：
//!
//! - 地址是供应商的 `base_url` 加 `/models` 或 `/responses`，查询参数取自
//!   供应商表的 `query_params`。
//! - 密钥：用户这次填的优先；否则供应商写了 `env_key` 就取那个环境变量
//!   （变量没设或是空的，Codex 会报错，这里是 `noKey`，什么都不发），再否则是
//!   表里的 `experimental_bearer_token`。有密钥就作为 `Authorization: Bearer`
//!   发送，没有就不带，和 Codex 一样。
//! - 请求头：`http_headers` 的值和 `env_http_headers` 指向的环境变量（变量
//!   没设的不发）。用户这次给了 `headers` 就只发这些：给了值的用新值，没给值的
//!   取供应商原来的值。
//! - 内置的 `openai` 用 ChatGPT 登录或 `auth.json` 里的密钥，后端从不打开
//!   `auth.json`，所以用户没填密钥时不探测（`unsupported`）；Amazon Bedrock 和
//!   Vertex AI 用云厂商自己的签名，不探测。Codex 只说 Responses 协议，别的协议
//!   也是 `unsupported`。
//! - 试连接问的是这次给的模型；没给时，只有正在用的供应商才用 `config.toml`
//!   顶层的 `model`，别的供应商没有自己的模型，不试（`unsupported`）。请求是
//!   `{model, input: "ping", max_output_tokens: 16, store: false}`：16 是
//!   Responses 接受的最小输出上限，`store: false` 和 Codex 一样不让供应商保存。
//!
//! 不跟随重定向，只连 `base_url` 的协议、主机和端口；代理和证书与
//! latest-version 相同（`latest_version::network_of`）。密钥、请求头的值和
//! 服务器的消息不进回答、错误和日志：回答里只有分类、状态码和服务器的
//! 错误代码。

use std::collections::BTreeSet;
use std::time::Instant;

use lithe_plugin_sdk::FunctionError;
use serde_json::{json, Map, Value};

use crate::configuration::{check_agent, given_files, invalid_params, name_ok, user_config};
use crate::latest_version::{network_of, USER_AGENT};
use crate::network::{self, Answer, Budget, ProbeFailure, Request};
use crate::providers::{
    endpoint, environment_name, header_name, header_value, provider_id, unknown_header,
    BEARER_TOKEN, BUILT_IN, DEFAULT_PROVIDER, MAX_KEY_BYTES, RESPONSES,
};

pub const FUNCTION: &str = "codex.providers.probe";

/// 清单里声明的探测，也是 `probe` 接受的全部探测；测试用它核对清单。
#[cfg(test)]
pub const PROBES: [&str; 2] = ["fetchModels", "testConnection"];

const FORMAT: &str = "litheAgentProvidersProbe";
/// Core 对回答的限制。
const MAX_DURATION_MS: u64 = 30_000;
const MAX_MODELS: usize = 2048;
const MAX_CONTEXT_WINDOW: u64 = 1_000_000_000;
const MAX_CODE_BYTES: usize = 64;
/// 修改里最多这么多个请求头，和 Core 一样。
const MAX_HEADERS: usize = 64;
/// 用云厂商自己的签名的内置供应商：后端发不出它们的请求。
const SIGNED: [&str; 3] = ["amazon-bedrock", "amazon-bedrock-runtime", "gcp"];
/// 试连接时最多让模型写这么多个词元：Responses 接受的最小值。
const TEST_OUTPUT_TOKENS: u32 = 16;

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
}

/// 回答 `{agentID, files, probe, provider, existing, timeoutMilliseconds,
/// maximumResponseBytes, key?, headers?}`。
pub fn probe(params: &Value, env: &dyn Fn(&str) -> Option<String>) -> Result<Value, FunctionError> {
    check_agent(params)?;
    let (config_file, _) = given_files(params)?;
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
    let protocol = optional(provider, "protocol", name_ok)?;
    let key_variable = optional(provider, "keyVariable", environment_name)?;
    let model = optional(provider, "model", name_ok)?;
    let typed_key = optional(params, "key", key_ok)?;
    let typed_headers = typed_headers(&params["headers"])?;

    let config = match &config_file {
        Some(file) if file.exists => user_config(&file.path)?,
        _ => Value::Object(Map::new()),
    };
    // 供应商表：只有 `config.toml` 里自定义的供应商才有；内置 ID 下的表只给
    // Bedrock 和 Vertex AI 补地址，那两家不探测。
    let built_in = id.is_some_and(|id| BUILT_IN.iter().any(|(known, ..)| *known == id));
    let no_entry = Value::Null;
    let entry = match id {
        Some(id) if existing && !built_in => &config["model_providers"][id],
        _ => &no_entry,
    };
    let asked_model = match probe {
        Probe::FetchModels => None,
        Probe::TestConnection => model.or_else(|| {
            let in_use = config["model_provider"]
                .as_str()
                .unwrap_or(DEFAULT_PROVIDER);
            config["model"]
                .as_str()
                .filter(|model| id == Some(in_use) && name_ok(model))
        }),
    };

    let outcome = if id.is_some_and(|id| SIGNED.contains(&id))
        || protocol.is_some_and(|protocol| protocol != RESPONSES)
        || (id == Some(DEFAULT_PROVIDER) && typed_key.is_none())
        || (probe == Probe::TestConnection && asked_model.is_none())
    {
        Outcome::unsent("unsupported")
    } else {
        match find_key(typed_key, key_variable, entry, env) {
            None => Outcome::unsent("noKey"),
            Some(key) => {
                let headers = match &typed_headers {
                    Some(typed) => given_headers(typed, entry, env)?,
                    None => own_headers(entry, env),
                };
                match network_of(env) {
                    // 读不了要信任的证书，就做不了证书校验。
                    Err(_) => Outcome::unsent("tlsFailed"),
                    Ok(network) => send(
                        probe,
                        base_url,
                        entry,
                        key.as_deref(),
                        &headers,
                        asked_model,
                        &network,
                        budget,
                    ),
                }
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

/// 一个请求头的名字和这次给的值；没给值是 `None`。
type TypedHeader = (String, Option<String>);

/// 这次给的请求头：名字和新值（没有就取供应商原来的值），名字不分大小写
/// 不重复，最多 64 个。没给是 `None`。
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

/// 这次请求带的密钥，和 Codex 找密钥的次序一样。外层 `None` 是要密钥却
/// 没有（`noKey`），`Some(None)` 是不带密钥发送。
fn find_key(
    typed: Option<&str>,
    key_variable: Option<&str>,
    entry: &Value,
    env: &dyn Fn(&str) -> Option<String>,
) -> Option<Option<String>> {
    if let Some(key) = typed {
        return Some(Some(key.to_string()));
    }
    if let Some(variable) = key_variable {
        return env(variable)
            .filter(|key| !key.trim().is_empty() && key_ok(key))
            .map(Some);
    }
    Some(
        entry[BEARER_TOKEN]
            .as_str()
            .filter(|key| key_ok(key))
            .map(str::to_string),
    )
}

/// 供应商自己的一个请求头的值：`http_headers` 里写的，或 `env_http_headers`
/// 指向的环境变量；名字不分大小写。
fn own_value(entry: &Value, name: &str, env: &dyn Fn(&str) -> Option<String>) -> Option<String> {
    let find = |table: &str| {
        entry[table]
            .as_object()
            .into_iter()
            .flatten()
            .find(|(known, _)| known.eq_ignore_ascii_case(name))
            .and_then(|(_, value)| value.as_str())
    };
    find("http_headers")
        .map(str::to_string)
        .or_else(|| find("env_http_headers").and_then(env))
        .filter(|value| header_value(value))
}

/// 供应商自己的请求头：两张表里名字合法、取得到值的，同名只发一个。
fn own_headers(entry: &Value, env: &dyn Fn(&str) -> Option<String>) -> Vec<(String, String)> {
    let mut headers: Vec<(String, String)> = Vec::new();
    for table in ["http_headers", "env_http_headers"] {
        for (name, _) in entry[table].as_object().into_iter().flatten() {
            if !header_name(name)
                || headers
                    .iter()
                    .any(|(known, _)| known.eq_ignore_ascii_case(name))
            {
                continue;
            }
            if let Some(value) = own_value(entry, name, env) {
                headers.push((name.clone(), value));
            }
        }
    }
    headers
}

/// 这次给的请求头：没给值的取供应商原来的值，环境变量没设的不发。
fn given_headers(
    typed: &[TypedHeader],
    entry: &Value,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<Vec<(String, String)>, FunctionError> {
    let has = |name: &str| {
        ["http_headers", "env_http_headers"].iter().any(|table| {
            entry[*table]
                .as_object()
                .is_some_and(|table| table.keys().any(|known| known.eq_ignore_ascii_case(name)))
        })
    };
    let mut headers = Vec::with_capacity(typed.len());
    for (name, value) in typed {
        match value {
            Some(value) => headers.push((name.clone(), value.clone())),
            None if !has(name) => return Err(unknown_header()),
            None => {
                if let Some(value) = own_value(entry, name, env) {
                    headers.push((name.clone(), value));
                }
            }
        }
    }
    Ok(headers)
}

/// 发出探测请求，把供应商的回答归到一类。
#[allow(clippy::too_many_arguments)]
fn send(
    probe: Probe,
    base_url: &str,
    entry: &Value,
    key: Option<&str>,
    user_headers: &[(String, String)],
    model: Option<&str>,
    network: &network::Network,
    budget: Budget,
) -> Outcome {
    let path = match probe {
        Probe::FetchModels => "models",
        Probe::TestConnection => "responses",
    };
    let url = format!(
        "{}/{path}{}",
        base_url.trim_end_matches('/'),
        query(&entry["query_params"])
    );
    let mut headers = vec![("Accept".to_string(), "application/json".to_string())];
    if let Some(key) = key {
        headers.push(("Authorization".into(), format!("Bearer {key}")));
    }
    let body = model.map(|model| {
        json!({
            "model": model,
            "input": "ping",
            "max_output_tokens": TEST_OUTPUT_TOKENS,
            "store": false,
        })
        .to_string()
        .into_bytes()
    });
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

impl Outcome {
    fn with_status(mut self, status: Option<u16>) -> Self {
        self.status = status;
        self
    }
}

/// 供应商回答的分类：状态码决定，2xx 再看回答是不是 Responses 协议的样子。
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

/// 列模型的回答里的模型：OpenAI 的 `{data: [{id, ...}]}`。`id` 和名字不合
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
        if let Some(name) = ["display_name", "name"].iter().find_map(|key| {
            item[*key]
                .as_str()
                .filter(|name| name_ok(name) && *name != id)
        }) {
            model.insert("name".into(), name.into());
        }
        if let Some(tokens) = ["context_window", "context_length", "max_context_length"]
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

/// 出错回答里服务器的错误代码：OpenAI 的 `error.code`，没有就是
/// `error.type`。只取合 Core 规则的代码（1–64 字节的字母、数字和 `-_.+`），
/// 不取消息。
fn error_code(body: &[u8]) -> Option<String> {
    let body: Value = serde_json::from_slice(body).ok()?;
    let error = &body["error"];
    ["code", "type"].iter().find_map(|key| {
        let code = match &error[*key] {
            Value::String(code) => code.clone(),
            Value::Number(code) => code.to_string(),
            _ => return None,
        };
        let token = !code.is_empty()
            && code.len() <= MAX_CODE_BYTES
            && code
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '+'));
        token.then_some(code)
    })
}

/// 供应商表的 `query_params` 拼成的查询串，带开头的 `?`；没有就是空的。
fn query(params: &Value) -> String {
    let pairs: Vec<String> = params
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(name, value)| {
            value
                .as_str()
                .map(|value| format!("{}={}", encode(name), encode(value)))
        })
        .collect();
    if pairs.is_empty() {
        String::new()
    } else {
        format!("?{}", pairs.join("&"))
    }
}

/// 查询串里的一段：保留字母、数字和 `-._~`，其余按字节百分号编码。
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

    fn params(config: &Path, probe: &str, provider: Value) -> Value {
        json!({
            "agentID": "codex",
            "files": [{ "id": "config", "path": config, "exists": config.exists() }],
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
            .find(|part| part.starts_with("codex."))
            .unwrap_or(&text)
            .to_string()
    }

    fn result(answer: &Value) -> &Value {
        &answer["result"]
    }

    #[test]
    fn fetch_models_lists_the_providers_models_with_its_key_and_headers() {
        let scratch = Scratch::new("probe-models");
        let server = Server::answer(response(
            "200 OK",
            &[("Content-Type", "application/json")],
            br#"{"object":"list","data":[
                {"id":"model-a","display_name":"Model A","context_window":400000},
                {"id":"model-b","name":"model-b"},
                {"id":"model-a"},
                {"id":""},
                {"name":"no id"}
            ]}"#,
        ));
        let config = scratch.0.join("config.toml");
        fs::write(
            &config,
            format!(
                r#"
[model_providers.gateway]
name = "Gateway"
base_url = "{}/v1/"
experimental_bearer_token = "{KEY}"
http_headers = {{ "X-Team" = "team-not-real" }}
env_http_headers = {{ "X-Region" = "GATEWAY_REGION", "X-Unset" = "UNSET_VARIABLE" }}
query_params = {{ "api-version" = "2025-01 preview" }}
"#,
                server.url
            ),
        )
        .expect("config");
        let mut params = params(
            &config,
            "fetchModels",
            json!({ "id": "gateway", "baseUrl": format!("{}/v1/", server.url), "protocol": "responses" }),
        );
        params["existing"] = true.into();
        params["maximumResponseBytes"] = (8u64 << 20).into();
        let env = |name: &str| (name == "GATEWAY_REGION").then(|| "region-not-real".to_string());
        let answer = probe(&params, &env).expect("answer");
        assert_eq!(answer["format"], FORMAT);
        assert_eq!(result(&answer)["category"], "ok");
        assert_eq!(result(&answer)["status"], 200);
        assert!(result(&answer).get("model").is_none());
        assert_eq!(
            answer["models"],
            json!([
                { "id": "model-a", "name": "Model A", "contextWindow": 400000 },
                { "id": "model-b" },
            ])
        );
        let seen = server.seen();
        assert_eq!(seen.len(), 1);
        assert_eq!(
            seen[0].line,
            "GET /v1/models?api-version=2025-01%20preview HTTP/1.1"
        );
        assert_eq!(
            seen[0].header("authorization"),
            Some(format!("Bearer {KEY}").as_str())
        );
        assert_eq!(seen[0].header("x-team"), Some("team-not-real"));
        assert_eq!(seen[0].header("x-region"), Some("region-not-real"));
        assert_eq!(seen[0].header("x-unset"), None);
    }

    #[test]
    fn a_connection_test_sends_the_smallest_responses_request_to_the_model() {
        let scratch = Scratch::new("probe-test");
        let server = Server::answer(response(
            "200 OK",
            &[],
            br#"{"id":"resp_1","object":"response","output":[]}"#,
        ));
        let config = scratch.0.join("config.toml");
        fs::write(
            &config,
            r#"
model = "model-b"
model_provider = "relay"

[model_providers.relay]
name = "Relay"
env_key = "RELAY_API_KEY"
http_headers = { "X-Team" = "old-not-real", "X-Gone" = "gone-not-real" }
"#,
        )
        .expect("config");
        let mut params = params(
            &config,
            "testConnection",
            json!({ "id": "relay", "baseUrl": server.url, "keyVariable": "RELAY_API_KEY" }),
        );
        params["existing"] = true.into();
        params["headers"] =
            json!([{ "name": "x-team" }, { "name": "X-New", "value": "new-not-real" }]);
        let env = |name: &str| (name == "RELAY_API_KEY").then(|| KEY.to_string());
        let answer = probe(&params, &env).expect("answer");
        assert_eq!(
            answer["result"],
            json!({ "category": "ok", "status": 200, "durationMs": answer["result"]["durationMs"], "model": "model-b" })
        );
        assert!(answer.get("models").is_none());
        let seen = server.seen();
        assert_eq!(seen[0].line, "POST /responses HTTP/1.1");
        assert_eq!(
            seen[0].header("authorization"),
            Some(format!("Bearer {KEY}").as_str())
        );
        assert_eq!(seen[0].header("content-type"), Some("application/json"));
        // 没给值的请求头取原来的值，没列出的不发。
        assert_eq!(seen[0].header("x-team"), Some("old-not-real"));
        assert_eq!(seen[0].header("x-new"), Some("new-not-real"));
        assert_eq!(seen[0].header("x-gone"), None);
        let body: Value = serde_json::from_slice(&seen[0].body).expect("json");
        assert_eq!(
            body,
            json!({ "model": "model-b", "input": "ping", "max_output_tokens": 16, "store": false })
        );
    }

    #[test]
    fn error_answers_carry_their_status_and_the_servers_code_but_no_message() {
        let scratch = Scratch::new("probe-errors");
        let config = scratch.0.join("config.toml");
        for (status, body, category, code) in [
            (
                "401 Unauthorized",
                &br#"{"error":{"message":"Incorrect API key provided: test-key-not-real","type":"invalid_request_error","code":"invalid_api_key"}}"#[..],
                "unauthorized",
                Some("invalid_api_key"),
            ),
            ("403 Forbidden", &b"no access"[..], "unauthorized", None),
            ("404 Not Found", &br#"{"error":{"type":"not_found"}}"#[..], "notFound", Some("not_found")),
            ("429 Too Many Requests", &br#"{"error":{"code":1302}}"#[..], "rateLimited", Some("1302")),
            ("400 Bad Request", &br#"{"error":{"code":"two words"}}"#[..], "requestRejected", None),
            ("500 Internal Server Error", &b""[..], "serverError", None),
            ("302 Found", &b""[..], "redirected", None),
            ("200 OK", &b"not json"[..], "invalidResponse", None),
        ] {
            let server = Server::answer(response(status, &[("Location", "https://elsewhere.example.com/")], body));
            let answer = probe(
                &json!({
                    "agentID": "codex",
                    "files": [{ "id": "config", "path": config, "exists": false }],
                    "probe": "testConnection",
                    "provider": { "baseUrl": server.url, "model": "model-a" },
                    "existing": false,
                    "key": KEY,
                    "timeoutMilliseconds": 10000,
                    "maximumResponseBytes": 65536,
                }),
                &no_env,
            )
            .expect("answer");
            let numeric: u16 = status[..3].parse().expect("status");
            assert_eq!(result(&answer)["category"], category, "{status}");
            assert_eq!(result(&answer)["status"], numeric, "{status}");
            assert_eq!(result(&answer)["code"].as_str(), code, "{status}");
            assert!(!answer.to_string().contains(KEY), "{status}");
            assert!(!answer.to_string().contains("Incorrect"), "{status}");
            assert_eq!(server.seen().len(), 1, "{status}: a redirect is not followed");
        }
    }

    #[test]
    fn a_listing_that_is_not_openais_shape_is_an_invalid_response() {
        let server = Server::answer(response("200 OK", &[], br#"{"models":[]}"#));
        let scratch = Scratch::new("probe-invalid");
        let answer = probe(
            &params(
                &scratch.0.join("config.toml"),
                "fetchModels",
                json!({ "baseUrl": server.url }),
            ),
            &no_env,
        )
        .expect("answer");
        assert_eq!(result(&answer)["category"], "invalidResponse");
        assert_eq!(result(&answer)["status"], 200);
        assert!(answer.get("models").is_none());
        // 没有密钥也不要变量的供应商：不带密钥发送。
        assert_eq!(server.seen()[0].header("authorization"), None);
    }

    #[test]
    fn an_answer_larger_than_the_budget_is_too_large() {
        let server = Server::answer(response("200 OK", &[], &vec![b' '; 4096]));
        let scratch = Scratch::new("probe-large");
        let mut params = params(
            &scratch.0.join("config.toml"),
            "fetchModels",
            json!({ "baseUrl": server.url }),
        );
        params["maximumResponseBytes"] = 1024.into();
        let answer = probe(&params, &no_env).expect("answer");
        assert_eq!(result(&answer)["category"], "responseTooLarge");
        assert_eq!(result(&answer)["status"], 200);
        server.seen();
    }

    #[test]
    fn a_closed_port_is_a_failed_connection() {
        let port = {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("port");
            listener.local_addr().expect("address").port()
        };
        let scratch = Scratch::new("probe-closed");
        let answer = probe(
            &params(
                &scratch.0.join("config.toml"),
                "fetchModels",
                json!({ "baseUrl": format!("http://127.0.0.1:{port}/v1") }),
            ),
            &no_env,
        )
        .expect("answer");
        assert_eq!(result(&answer)["category"], "connectFailed");
        assert!(result(&answer).get("status").is_none());
    }

    #[test]
    fn nothing_is_sent_without_a_key_or_a_request_codex_can_make() {
        let scratch = Scratch::new("probe-unsent");
        let config = scratch.0.join("config.toml");
        let base = "https://gateway.example.com/v1";
        for (probe_name, provider, category) in [
            // 要变量里的密钥，变量没设。
            (
                "fetchModels",
                json!({ "baseUrl": base, "keyVariable": "MISSING_KEY" }),
                "noKey",
            ),
            // OpenAI 的密钥在 auth.json，后端不读。
            (
                "fetchModels",
                json!({ "id": "openai", "baseUrl": base }),
                "unsupported",
            ),
            (
                "fetchModels",
                json!({ "id": "amazon-bedrock", "baseUrl": base }),
                "unsupported",
            ),
            (
                "fetchModels",
                json!({ "id": "gcp", "baseUrl": base }),
                "unsupported",
            ),
            (
                "fetchModels",
                json!({ "baseUrl": base, "protocol": "chat" }),
                "unsupported",
            ),
            // 不在用的供应商没有模型可试。
            (
                "testConnection",
                json!({ "id": "gateway", "baseUrl": base }),
                "unsupported",
            ),
        ] {
            let answer =
                probe(&params(&config, probe_name, provider.clone()), &no_env).expect("answer");
            assert_eq!(
                answer["result"],
                json!({ "category": category, "durationMs": 0 }),
                "{provider}"
            );
        }
    }

    #[test]
    fn requests_breaking_cores_rules_are_refused() {
        let scratch = Scratch::new("probe-refused");
        let config = scratch.0.join("config.toml");
        let base = json!({ "baseUrl": "https://gateway.example.com/v1" });
        let mut cases = Vec::new();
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
            (
                "provider",
                json!({ "id": "two words", "baseUrl": "https://gateway.example.com/v1" }),
            ),
            ("key", json!("line\nbreak")),
            ("headers", json!([{ "name": "Host", "value": "x" }])),
            (
                "headers",
                json!([{ "name": "X-A", "value": "1" }, { "name": "x-a", "value": "2" }]),
            ),
            ("existing", json!("yes")),
            ("maximumResponseBytes", json!(0)),
        ] {
            let mut params = params(&config, "fetchModels", base.clone());
            params[field] = value;
            cases.push(params);
        }
        let mut unknown = params(&config, "fetchModels", base.clone());
        unknown["headers"] = json!([{ "name": "X-Missing" }]);
        for params in &cases {
            let error = probe(params, &no_env).expect_err("refused");
            assert_eq!(
                code(&error),
                "codex.configuration.invalidParams",
                "{params}"
            );
        }
        let error = probe(&unknown, &no_env).expect_err("refused");
        assert_eq!(code(&error), "codex.providers.unknownHeader");
    }

    #[test]
    fn query_values_are_percent_encoded() {
        assert_eq!(query(&json!({})), "");
        assert_eq!(query(&json!({ "a b": "c&d=é" })), "?a%20b=c%26d%3D%C3%A9");
    }
}
