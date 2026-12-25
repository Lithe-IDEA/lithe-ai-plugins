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

use lithe_plugin_sdk::FunctionError;
use serde_json::{json, Map, Value};

use crate::configuration::{check_agent, given, user_config};
use crate::endpoint::endpoint;
use crate::latest_version::network_of;
use crate::names::{code_word, key_ok, name_ok};
use crate::network::{Budget, Network, Request};
use crate::percent::encode;
use crate::probe_answer::{listed_models, Outcome, Probe};
use crate::probe_request::{optional, send, Asked};
use crate::provider_headers::{environment_name, header_name, header_value, HeaderInput};
use crate::providers::{unknown_header, BEARER_TOKEN, BUILT_IN, DEFAULT_PROVIDER, RESPONSES};

pub const FUNCTION: &str = "codex.providers.probe";

/// 用云厂商自己的签名的内置供应商：后端发不出它们的请求。
const SIGNED: [&str; 3] = ["amazon-bedrock", "amazon-bedrock-runtime", "gcp"];
/// 试连接时最多让模型写这么多个词元：Responses 接受的最小值。
const TEST_OUTPUT_TOKENS: u32 = 16;

/// 回答 `{agentID, files, probe, provider, existing, timeoutMilliseconds,
/// maximumResponseBytes, key?, headers?}`。
pub fn probe(params: &Value, env: &dyn Fn(&str) -> Option<String>) -> Result<Value, FunctionError> {
    check_agent(params)?;
    let [config_file, _] = given(params)?;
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
    let protocol = optional(&params["provider"], "protocol", name_ok)?;
    let key_variable = optional(&params["provider"], "keyVariable", environment_name)?;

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
                    Ok(network) => ask(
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

    Ok(outcome.answer(asked_model))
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
    typed: &[HeaderInput],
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
    for HeaderInput { name, value } in typed {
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
fn ask(
    probe: Probe,
    base_url: &str,
    entry: &Value,
    key: Option<&str>,
    user_headers: &[(String, String)],
    model: Option<&str>,
    network: &Network,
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
    send(probe, &request, network, budget, models, error_code)
}

/// 列模型的回答里的模型：OpenAI 的 `{data: [{id, ...}]}`。`data` 不是数组就是
/// `None`。
fn models(body: &Value) -> Option<Vec<Value>> {
    Some(listed_models(
        body["data"].as_array()?,
        |item| item["id"].as_str(),
        &["display_name", "name"],
        &["context_window", "context_length", "max_context_length"],
    ))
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
        code_word(&code).then_some(code)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::network::tests::{response, Server};
    use crate::scratch::Scratch;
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
        let scratch = Scratch::new("codex-probe-models");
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
        let config = scratch.join("config.toml");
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
        assert_eq!(answer["format"], "litheAgentProvidersProbe");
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
        let scratch = Scratch::new("codex-probe-test");
        let server = Server::answer(response(
            "200 OK",
            &[],
            br#"{"id":"resp_1","object":"response","output":[]}"#,
        ));
        let config = scratch.join("config.toml");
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
        let scratch = Scratch::new("codex-probe-errors");
        let config = scratch.join("config.toml");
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
        let scratch = Scratch::new("codex-probe-invalid");
        let answer = probe(
            &params(
                &scratch.join("config.toml"),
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
        let scratch = Scratch::new("codex-probe-large");
        let mut params = params(
            &scratch.join("config.toml"),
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
        let scratch = Scratch::new("codex-probe-closed");
        let answer = probe(
            &params(
                &scratch.join("config.toml"),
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
        let scratch = Scratch::new("codex-probe-unsent");
        let config = scratch.join("config.toml");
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
        let scratch = Scratch::new("codex-probe-refused");
        let config = scratch.join("config.toml");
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
