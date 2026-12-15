//! Codex 的模型与供应商，供 Lithe 的 AI 管理窗口显示和修改。
//!
//! 依据 Codex CLI 0.173 的源码（`codex-rs/model-provider-info`、
//! `codex-rs/config`、`codex-rs/core/src/config`）：
//!
//! - `config.toml` 顶层的 `model` 是所用模型，`model_provider` 是所用供应商，
//!   不写时为 `openai`。没有环境变量能改这两项，只有命令行 `-c`、`--profile`
//!   和组织下发的要求能盖过它们，这些都不在声明的文件里。
//! - 供应商是内置的六个（`openai`、`amazon-bedrock`、`gcp`、
//!   `amazon-bedrock-runtime`、`ollama`、`lmstudio`）加上
//!   `[model_providers.<id>]`。内置 ID 下的表只是给内置供应商补地址或请求头，
//!   不是新的供应商；`openai` 的地址来自顶层 `openai_base_url`。
//! - 供应商没有开关，所以不回答 `enabled`，也不声明 `setProviderEnabled`。
//! - `wire_api` 只接受 `responses`（`chat` 已被移除，会让 Codex 无法读取配置）。
//! - 配置档是 `$CODEX_HOME/<名字>.config.toml`，只能用 `--profile` 选，没有
//!   写在文件里的当前配置档；旧的 `profile = "x"` 已被 Codex 当作错误，
//!   `[profiles.x]` 已被忽略。所以只列出配置档，不回答当前配置档，也不声明
//!   `setProfile`。
//!
//! - 推理强度是顶层的 `model_reasoning_effort`，速度是顶层的 `service_tier`
//!   （Codex 0.173 `codex app-server generate-json-schema` 里的 `Config`；
//!   标准速度写 `default`）。没写时用所选模型的默认值，那是模型清单里的
//!   `default_reasoning_level` 和 `default_service_tier`。
//! - 模型清单见 `models.rs`。清单是 OpenAI 的，只在用 `openai` 供应商、
//!   也没有用 `openai_base_url` 换地址时列出；用别的供应商时不列，Core 就
//!   不限制设哪个模型，也不按清单核对推理强度和速度。Codex 没有能配置的
//!   模型菜单，所以不回答 `modelMenu`，也不声明 `setModelMenu`。
//!
//! - 用户在 Lithe 里给的密钥写进供应商表的 `experimental_bearer_token`
//!   （`codex-rs/model-provider-info/src/lib.rs`：作为
//!   `Authorization: Bearer` 请求头发送；`env_key` 优先于它）。密钥只写不读：
//!   回答里只有 `keySet`，说明表里有没有非空的密钥。
//!
//! 密钥、请求头值和查询参数值一律不读出：`env_key` 只回答变量名，
//! `http_headers`、`env_http_headers` 只回答请求头名（`headers`：写了值的
//! 标 `valueSet`，取自环境变量的带上变量名），`query_params` 只回答参数名；
//! `env_http_headers` 指向的变量名放进 `environmentNames`。带用户名、密码、
//! 查询串或片段的地址不回答。后端从不打开 `auth.json`。
//!
//! - 请求头可以在 Lithe 里改（清单声明 `editsHeaders`）：加、改供应商时带上
//!   `headers`，就是改完之后的整组请求头。给了值的写进 `http_headers`（同名的
//!   `env_http_headers` 一并去掉），没给值的原样留着（不管原来在哪张表），
//!   没列出的从两张表里都删掉；不带 `headers` 的修改不碰请求头。
//! - 预设（`presets`）只有协议预设，不列厂商或中转站。Codex 只说 OpenAI
//!   Responses，所以只有一个 `openai-responses`：不带地址，由用户填端点；也不带
//!   密钥变量，在 Lithe 里填的密钥写进 `experimental_bearer_token`。

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use lithe_plugin_sdk::FunctionError;
use serde_json::{json, Map, Value};
use toml_edit::{DocumentMut, InlineTable, Item, Table, TableLike};

use crate::configuration::{
    check_agent, display_name, given_files, given_named, implicit_table, invalid_file,
    invalid_params, name_ok, read_text, refusal, toml_doc, unknown_file, unreadable_file,
    user_config, write_failed, Failure, Places, CATALOG, CONFIG, HOOKS, MAX_FILE,
};
use crate::models::{level_id, Catalog};

pub const READ: &str = "codex.providers.read";
pub const EDIT: &str = "codex.providers.edit";

/// 清单里声明的修改，也是 `edit` 接受的全部修改；测试用它核对清单。
#[cfg(test)]
pub const OPERATIONS: [&str; 8] = [
    "addProvider",
    "updateProvider",
    "removeProvider",
    "setModel",
    "setEffort",
    "setSpeed",
    "setProvider",
    "setProviderModels",
];

/// The catalog file named by `model_catalog_json` beside `config.toml`.
const CATALOG_FILE: &str = "lithe-models.json";

/// 推理强度和速度在 `config.toml` 里的键。
const EFFORT: &str = "model_reasoning_effort";
const SPEED: &str = "service_tier";

/// 供应商表里直接写密钥的键：Codex 把它的值作为 `Authorization: Bearer`
/// 请求头发送（`codex-rs/model-provider-info/src/lib.rs`）。`env_key` 优先于
/// 它，`auth`、`aws` 不能和它同时写。
pub(crate) const BEARER_TOKEN: &str = "experimental_bearer_token";
/// Core 对密钥的限制：1–1024 字节，没有控制字符。
pub(crate) const MAX_KEY_BYTES: usize = 1024;

/// Codex 不写 `model_provider` 时用的供应商。
pub(crate) const DEFAULT_PROVIDER: &str = "openai";
/// Codex 认得的唯一线路协议。
pub(crate) const RESPONSES: &str = "responses";
/// 配置档文件名的后缀。
const PROFILE_SUFFIX: &str = ".config.toml";
/// 一个配置档文件最多读这么多；更大的配置档只列名字。
const MAX_PROFILE_FILE: u64 = 1024 * 1024;
/// 最多看这么多个目录项找配置档，免得 `$CODEX_HOME` 很大时读取超时。
const MAX_ENTRIES: usize = 4096;
// Core 对回答的限制。
const MAX_PROVIDERS: usize = 64;
const MAX_PROFILES: usize = 64;
const MAX_NAMES: usize = 64;
const MAX_ID_BYTES: usize = 128;
const MAX_URL_BYTES: usize = 2048;
const MAX_HEADERS: usize = 64;
const MAX_HEADER_VALUE_BYTES: usize = 8192;

/// HTTP 客户端自己设置的请求头（小写）：Core 不收这些名字，回答里不出现，
/// 修改里也不接受。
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

/// 内置供应商：ID、名字，以及地址不靠配置时的默认地址。
///
/// `ollama` 和 `lmstudio` 在 Codex 里都叫 `gpt-oss`，两者同名分不出来，
/// 这里按它们连接的本地程序显示为 Ollama 和 LM Studio。它们的默认端口可以
/// 被 `CODEX_OSS_PORT`、`CODEX_OSS_BASE_URL` 改掉，那是 Codex 进程的环境，
/// 后端看不到，所以只回答默认地址。
pub(crate) const BUILT_IN: [(&str, &str, Option<&str>); 6] = [
    ("openai", "OpenAI", None),
    ("amazon-bedrock", "Amazon Bedrock", None),
    ("gcp", "Google Cloud Vertex AI", None),
    ("amazon-bedrock-runtime", "Amazon Bedrock Runtime", None),
    ("ollama", "Ollama", Some("http://localhost:11434/v1")),
    ("lmstudio", "LM Studio", Some("http://localhost:1234/v1")),
];

fn wrong_file() -> FunctionError {
    refusal(
        "codex.providers.wrongFile",
        "Codex keeps its models and providers in config.toml, not hooks.json.",
    )
}

fn unsupported_change() -> FunctionError {
    refusal(
        "codex.providers.unsupportedChange",
        "Codex does not support this change of its models and providers.",
    )
}

fn no_enabled_state() -> FunctionError {
    refusal(
        "codex.providers.noEnabledState",
        "Codex has no on/off switch for a provider.",
    )
}

fn unsupported_protocol() -> FunctionError {
    refusal(
        "codex.providers.unsupportedProtocol",
        "Codex speaks only the responses wire protocol.",
    )
}

fn provider_exists() -> FunctionError {
    refusal(
        "codex.providers.providerExists",
        "config.toml already configures a provider of this ID.",
    )
}

fn not_found() -> FunctionError {
    refusal(
        "codex.providers.notFound",
        "config.toml configures no provider of this ID.",
    )
}

fn key_with_variable() -> FunctionError {
    refusal(
        "codex.providers.keyWithVariable",
        "Codex uses env_key before a key written in config.toml; give the provider one of them.",
    )
}

fn key_not_allowed() -> FunctionError {
    refusal(
        "codex.providers.keyNotAllowed",
        "Codex does not take a key in config.toml for a provider that signs in with auth or aws.",
    )
}

pub(crate) fn unknown_header() -> FunctionError {
    refusal(
        "codex.providers.unknownHeader",
        "A header without a value is not one the provider has.",
    )
}

fn in_use() -> FunctionError {
    refusal(
        "codex.providers.inUse",
        "Codex uses this provider; choose another provider before removing it.",
    )
}

// ---------------------------------------------------------------------------
// Core 对回答的检查，照抄过来：回答里的每一项都要先过这些检查。

/// 供应商 ID、请求头名或查询参数名：1–128 字节的 ASCII 字母、数字、`-`、
/// `_`、`.`。
pub(crate) fn provider_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ID_BYTES
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// 环境变量名：ASCII 字母或 `_` 开头，后面是 ASCII 字母、数字、`_`，最多
/// 128 字节。
pub(crate) fn environment_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && name.len() <= MAX_ID_BYTES
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// 供应商的请求头名：供应商 ID 的规则，且不是 HTTP 客户端自己设置的。
pub(crate) fn header_name(name: &str) -> bool {
    provider_id(name) && !CLIENT_HEADERS.contains(&name.to_ascii_lowercase().as_str())
}

/// 请求头的值：1–8192 字节，没有控制字符和换行。
pub(crate) fn header_value(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_HEADER_VALUE_BYTES
        && !value.chars().any(char::is_control)
}

/// 可以回答的接口地址：`http` 或 `https`，有主机，没有用户名、密码、查询串
/// 和片段，没有空白或控制字符，最多 2048 字节。别的地址可能带着凭据，
/// 一律不回答。
pub(crate) fn endpoint(url: &str) -> bool {
    if url.len() > MAX_URL_BYTES
        || url
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '?' || c == '#')
    {
        return false;
    }
    let Some(rest) = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
    else {
        return false;
    };
    let authority = rest.split('/').next().unwrap_or_default();
    let host = authority.strip_prefix('[').map_or_else(
        || authority.split(':').next().unwrap_or_default(),
        |v6| v6.split(']').next().unwrap_or_default(),
    );
    !authority.contains('@') && !host.is_empty()
}

/// 一张表里合乎规则的键名，去重，最多 64 个；只取键，不碰值。
fn key_names(table: &Value, into: &mut Vec<String>) {
    for key in table.as_object().into_iter().flatten().map(|(key, _)| key) {
        if into.len() < MAX_NAMES && provider_id(key) && !into.contains(key) {
            into.push(key.clone());
        }
    }
}

// ---------------------------------------------------------------------------
// 读取。

/// 一个供应商的回答。
fn provider_answer(
    id: &str,
    name: &str,
    entry: &Value,
    built_in: bool,
    environment: &mut BTreeSet<String>,
) -> Value {
    let mut provider = Map::new();
    provider.insert("id".into(), id.into());
    provider.insert("name".into(), name.into());
    if let Some(url) = entry["base_url"].as_str().filter(|url| endpoint(url)) {
        provider.insert("baseUrl".into(), url.into());
    }
    if let Some(protocol) = entry["wire_api"].as_str().filter(|p| *p == RESPONSES) {
        provider.insert("protocol".into(), protocol.into());
    }
    if let Some(variable) = entry["env_key"].as_str().filter(|v| environment_name(v)) {
        provider.insert("keyVariable".into(), variable.into());
    }
    // 只回答有没有写在配置里的密钥，不取它的值。
    let key_set = entry[BEARER_TOKEN]
        .as_str()
        .is_some_and(|key| !key.is_empty());
    if key_set || !built_in {
        provider.insert("keySet".into(), key_set.into());
    }
    let headers = header_answers(entry);
    if !headers.is_empty() {
        provider.insert("headers".into(), headers.into());
    }
    // `env_http_headers` 的值是变量名，不是请求头的值。
    for variable in entry["env_http_headers"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(_, variable)| variable.as_str())
        .filter(|variable| environment_name(variable))
    {
        environment.insert(variable.to_string());
    }
    let mut parameters = Vec::new();
    key_names(&entry["query_params"], &mut parameters);
    if !parameters.is_empty() {
        provider.insert("queryParameterNames".into(), parameters.into());
    }
    provider.insert("builtIn".into(), built_in.into());
    provider.insert(
        "source".into(),
        if built_in {
            json!({ "layer": "default" })
        } else {
            json!({ "layer": "user", "file": CONFIG })
        },
    );
    Value::Object(provider)
}

/// 供应商的请求头：`http_headers` 里写了值的标 `valueSet`，
/// `env_http_headers` 取值的带上变量名；两张表里同名（不分大小写）的合成一个，
/// 最多 64 个。HTTP 客户端自己设置的请求头 Core 不收，不回答；值一律不读出。
fn header_answers(entry: &Value) -> Vec<Value> {
    let mut answers: Vec<Map<String, Value>> = Vec::new();
    for (table, from_environment) in [("http_headers", false), ("env_http_headers", true)] {
        for (name, value) in entry[table].as_object().into_iter().flatten() {
            if !header_name(name) {
                continue;
            }
            let index = match answers.iter().position(|header| {
                header["name"]
                    .as_str()
                    .is_some_and(|known| known.eq_ignore_ascii_case(name))
            }) {
                Some(index) => index,
                None if answers.len() < MAX_HEADERS => {
                    let mut header = Map::new();
                    header.insert("name".into(), name.as_str().into());
                    answers.push(header);
                    answers.len() - 1
                }
                None => continue,
            };
            let header = &mut answers[index];
            match value.as_str() {
                Some(variable) if from_environment => {
                    if environment_name(variable) {
                        header.insert("variable".into(), variable.into());
                    }
                }
                Some(value) if !value.is_empty() => {
                    header.insert("valueSet".into(), true.into());
                }
                _ => {}
            }
        }
    }
    answers.into_iter().map(Value::Object).collect()
}

/// 预设：Codex 只说 OpenAI Responses 协议，所以只有这一个协议预设，不带
/// 地址，由用户填自己的端点。不列厂商或中转站。`wire` 是 Lithe 的基础协议
/// 名，Lithe 全局供应商清单里说 Responses 的供应商据此出现在本插件的模型
/// 选择里。
pub(crate) fn presets() -> Vec<Value> {
    vec![json!({
        "id": "openai-responses",
        "name": "OpenAI Responses",
        "protocol": RESPONSES,
        "wire": "responses",
    })]
}

/// 用户配置的供应商显示的名字：`name`，没写或不合规则时用 ID。
fn user_provider_name(id: &str, entry: &Value) -> String {
    entry["name"]
        .as_str()
        .and_then(display_name)
        .unwrap_or_else(|| id.to_string())
}

/// `$CODEX_HOME` 下的配置档，按名字排序，最多 64 个。
fn profiles(codex: &Path) -> Vec<Value> {
    let Ok(entries) = fs::read_dir(codex) else {
        return Vec::new();
    };
    let mut found: Vec<(String, PathBuf)> = entries
        .take(MAX_ENTRIES)
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let file = entry.file_name().to_str()?.to_string();
            let name = file.strip_suffix(PROFILE_SUFFIX)?;
            // Codex 只接受这样的配置档名。
            let plain = !name.is_empty()
                && name.len() <= 128
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'));
            plain.then(|| (name.to_string(), entry.path()))
        })
        .collect();
    found.sort();
    found.truncate(MAX_PROFILES);
    found
        .into_iter()
        .map(|(name, path)| {
            let mut profile = Map::new();
            profile.insert("name".into(), name.clone().into());
            // 配置档读不了时只列名字。
            let config = match read_text(&path, MAX_PROFILE_FILE) {
                Ok(Some(text)) => toml::from_str::<toml::Table>(&text)
                    .ok()
                    .and_then(|table| serde_json::to_value(table).ok()),
                _ => None,
            }
            .unwrap_or(Value::Null);
            if let Some(model) = config["model"].as_str().filter(|m| name_ok(m)) {
                profile.insert("model".into(), model.into());
            }
            if let Some(id) = config["model_provider"]
                .as_str()
                .filter(|id| provider_id(id))
            {
                profile.insert("provider".into(), id.into());
            }
            let mut source = json!({ "layer": "profile", "profile": name });
            if let Some(path) = path.to_str().filter(|path| path.len() <= 4096) {
                source["path"] = path.into();
            }
            profile.insert("source".into(), source);
            Value::Object(profile)
        })
        .collect()
}

/// 回答 `{agentID, files: [{id, path, exists}]}`：`config.toml` 里的模型和
/// 供应商、内置供应商和 `$CODEX_HOME` 下的配置档。
pub fn read(params: &Value, places: &Places) -> Result<Value, FunctionError> {
    check_agent(params)?;
    let (config_file, _) = given_files(params)?;
    let catalog_file = given_named(params, CATALOG)?;
    let config = match &config_file {
        Some(file) if file.exists => user_config(&file.path)?,
        _ => Value::Object(Map::new()),
    };
    // Core may pass a staged catalog for read-back. Do not report a stale
    // nonempty projection as usable when another catalog takes precedence.
    let projection = catalog_file
        .as_ref()
        .filter(|file| file.exists)
        .and_then(|file| read_catalog(&file.path).ok().flatten())
        .unwrap_or_default();
    let foreign = config.get(CATALOG_KEY).is_some_and(|v| v != CATALOG_FILE);
    let configured = config["model_providers"].as_object();
    let user = json!({ "layer": "user", "file": CONFIG });
    let mut environment = BTreeSet::new();

    let mut providers = Vec::new();
    for (id, name, default_url) in BUILT_IN {
        // Bedrock 和 GCP 的同名表能补地址和请求头，协议和密钥变量不变；
        // `openai` 的地址在顶层；Ollama 和 LM Studio 的同名表被 Codex 忽略。
        let mut entry = Map::new();
        if id != "openai" && default_url.is_none() {
            if let Some(table) = configured
                .and_then(|providers| providers.get(id))
                .and_then(Value::as_object)
            {
                for key in ["base_url", "http_headers"] {
                    if let Some(value) = table.get(key) {
                        entry.insert(key.into(), value.clone());
                    }
                }
            }
        }
        let mut entry = Value::Object(entry);
        entry["wire_api"] = RESPONSES.into();
        if id == "openai" {
            if let Some(url) = config["openai_base_url"].as_str() {
                entry["base_url"] = url.into();
            }
        }
        if let Some(url) = default_url {
            entry["base_url"] = url.into();
        }
        providers.push(provider_answer(id, name, &entry, true, &mut environment));
    }
    for (id, entry) in configured.into_iter().flatten() {
        if providers.len() >= MAX_PROVIDERS {
            break;
        }
        if BUILT_IN.iter().any(|(built_in, ..)| built_in == id)
            || !provider_id(id)
            || !entry.is_object()
        {
            continue;
        }
        let name = user_provider_name(id, entry);
        let mut answer = provider_answer(id, &name, entry, false, &mut environment);
        if let Some(models) = projection["providers"][id].as_array() {
            if !foreign || models.is_empty() {
                answer["models"] = models.iter().map(|model| model["id"].clone()).collect();
            }
        }
        providers.push(answer);
    }

    let mut answer = Map::new();
    answer.insert("format".into(), "litheAgentProviders".into());
    answer.insert("version".into(), 0.into());
    let model = config["model"].as_str().filter(|model| name_ok(model));
    if let Some(model) = model {
        answer.insert("model".into(), json!({ "id": model, "source": user }));
    }
    match config.get("model_provider") {
        None => {
            answer.insert(
                "provider".into(),
                json!({ "id": DEFAULT_PROVIDER, "source": { "layer": "default" } }),
            );
        }
        Some(id) => {
            if let Some(id) = id.as_str().filter(|id| provider_id(id)) {
                answer.insert("provider".into(), json!({ "id": id, "source": user }));
            }
        }
    }
    answer.insert("providers".into(), providers.into());
    answer.insert(
        "profiles".into(),
        places
            .codex
            .as_deref()
            .map(profiles)
            .unwrap_or_default()
            .into(),
    );
    answer.insert(
        "environmentNames".into(),
        environment
            .into_iter()
            .take(MAX_NAMES)
            .collect::<Vec<_>>()
            .into(),
    );

    answer.insert("presets".into(), presets().into());

    // 清单是 OpenAI 的模型：只在用 OpenAI 自己的接口时列出。
    let catalog = Catalog::load(places.codex.as_deref());
    let official = config
        .get("model_provider")
        .map_or(Some(DEFAULT_PROVIDER), Value::as_str)
        == Some(DEFAULT_PROVIDER)
        && config.get("openai_base_url").is_none();
    let listed = model
        .filter(|_| official)
        .and_then(|model| catalog.find(model));
    let level = |key: &str, default: &str| match config[key].as_str().filter(|id| level_id(id)) {
        Some(id) => Some(json!({ "id": id, "source": user })),
        None => listed
            .and_then(|model| model[default].as_str())
            .map(|id| json!({ "id": id, "source": { "layer": "default" } })),
    };
    let effort = level(EFFORT, "defaultEffort");
    let speed = level(SPEED, "defaultSpeed");
    if let Some(effort) = effort {
        answer.insert("effort".into(), effort);
    }
    if let Some(speed) = speed {
        answer.insert("speed".into(), speed);
    }
    let models = if official { catalog.models } else { Vec::new() };
    answer.insert("models".into(), models.into());
    answer.insert("efforts".into(), catalog.efforts.into());
    answer.insert("speeds".into(), catalog.speeds.into());
    let mut targets = Map::new();
    if config_file.is_some() {
        for kind in ["providers", "model", "provider"] {
            targets.insert(kind.into(), CONFIG.into());
        }
    }
    if catalog_file.is_some() {
        targets.insert("modelCatalog".into(), CATALOG.into());
    }
    answer.insert("targets".into(), Value::Object(targets));
    Ok(Value::Object(answer))
}

// ---------------------------------------------------------------------------
// 修改。

/// 修改里给出的供应商。
struct Provider {
    id: String,
    name: String,
    base_url: Option<String>,
    key_variable: Option<String>,
    responses: bool,
}

impl Provider {
    fn of(provider: &Value) -> Result<Self, FunctionError> {
        let object = provider.as_object().ok_or_else(invalid_params)?;
        if object.keys().any(|key| {
            ![
                "id",
                "name",
                "baseUrl",
                "protocol",
                "keyVariable",
                "enabled",
            ]
            .contains(&key.as_str())
        }) {
            return Err(invalid_params());
        }
        let id = provider["id"]
            .as_str()
            .filter(|id| provider_id(id))
            .ok_or_else(invalid_params)?;
        let name = provider["name"]
            .as_str()
            .filter(|name| name_ok(name))
            .ok_or_else(invalid_params)?;
        let optional = |key: &str, valid: fn(&str) -> bool| match &provider[key] {
            Value::Null => Ok(None),
            Value::String(text) if valid(text) => Ok(Some(text.clone())),
            _ => Err(invalid_params()),
        };
        let base_url = optional("baseUrl", endpoint)?;
        let key_variable = optional("keyVariable", environment_name)?;
        let responses = match &provider["protocol"] {
            Value::Null => false,
            Value::String(protocol) if protocol == RESPONSES => true,
            Value::String(_) => return Err(unsupported_protocol()),
            _ => return Err(invalid_params()),
        };
        // Codex 没有供应商开关，回答里也没有 `enabled`；Core 会要求读回的
        // `enabled` 等于给的值，那永远做不到，所以直接拒绝。
        if !provider["enabled"].is_null() {
            return Err(no_enabled_state());
        }
        Ok(Self {
            id: id.to_string(),
            name: name.to_string(),
            base_url,
            key_variable,
            responses,
        })
    }
}

/// 密钥怎么变。`Set` 里的值只在内存里，不进回答、错误和日志。
enum Key {
    Keep,
    Set(String),
    Clear,
}

/// 修改里的一个请求头：名字，和新值（没有就留着原来的值）。值只在内存里，
/// 不进回答、错误和日志。
struct HeaderInput {
    name: String,
    value: Option<String>,
}

impl HeaderInput {
    /// 修改里的 `headers`：没有是 `None`（不碰请求头），有就是改完之后的
    /// 整组请求头，名字不分大小写不重复，最多 64 个。
    fn list(headers: &Value) -> Result<Option<Vec<Self>>, FunctionError> {
        let items = match headers {
            Value::Null => return Ok(None),
            Value::Array(items) if items.len() <= MAX_HEADERS => items,
            _ => return Err(invalid_params()),
        };
        let mut seen = BTreeSet::new();
        let mut list = Vec::with_capacity(items.len());
        for item in items {
            let object = item.as_object().ok_or_else(invalid_params)?;
            // Core 读回的 `valueSet` 可以原样带回来，不算数。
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
            list.push(Self {
                name: name.to_string(),
                value,
            });
        }
        Ok(Some(list))
    }
}

enum Change {
    Add(Provider, Key, Option<Vec<HeaderInput>>),
    Update(Provider, Key, Option<Vec<HeaderInput>>),
    Remove(String),
    /// 换模型，可以同时换推理强度和速度。
    Model {
        model: String,
        effort: Option<String>,
        speed: Option<String>,
    },
    Effort(String),
    Speed(String),
    Use(String),
    /// The whole list of models a provider lists in the catalog file.
    Models {
        id: String,
        models: Vec<Value>,
    },
}

impl Change {
    fn of(change: &Value) -> Result<Self, FunctionError> {
        let object = change.as_object().ok_or_else(invalid_params)?;
        let only = |keys: &[&str]| -> Result<(), FunctionError> {
            if object
                .keys()
                .all(|key| key == "op" || keys.contains(&key.as_str()))
            {
                Ok(())
            } else {
                Err(invalid_params())
            }
        };
        let id = || {
            change["id"]
                .as_str()
                .filter(|id| provider_id(id))
                .map(str::to_string)
                .ok_or_else(invalid_params)
        };
        let level = |key: &str| match &change[key] {
            Value::Null => Ok(None),
            Value::String(id) if level_id(id) => Ok(Some(id.clone())),
            _ => Err(invalid_params()),
        };
        let key = || match (&change["key"], &change["clearKey"]) {
            (Value::Null, Value::Null | Value::Bool(false)) => Ok(Key::Keep),
            (Value::Null, Value::Bool(true)) => Ok(Key::Clear),
            (Value::String(key), Value::Null | Value::Bool(false))
                if !key.is_empty()
                    && key.len() <= MAX_KEY_BYTES
                    && !key.chars().any(char::is_control) =>
            {
                Ok(Key::Set(key.clone()))
            }
            _ => Err(invalid_params()),
        };
        match change["op"].as_str() {
            Some("addProvider") => {
                only(&["provider", "key", "headers"])?;
                Ok(Self::Add(
                    Provider::of(&change["provider"])?,
                    key()?,
                    HeaderInput::list(&change["headers"])?,
                ))
            }
            Some("updateProvider") => {
                only(&["provider", "key", "clearKey", "headers"])?;
                Ok(Self::Update(
                    Provider::of(&change["provider"])?,
                    key()?,
                    HeaderInput::list(&change["headers"])?,
                ))
            }
            Some("removeProvider") => {
                only(&["id"])?;
                id().map(Self::Remove)
            }
            Some("setModel") => {
                only(&["model", "effort", "speed"])?;
                let model = change["model"]
                    .as_str()
                    .filter(|model| name_ok(model))
                    .ok_or_else(invalid_params)?;
                Ok(Self::Model {
                    model: model.to_string(),
                    effort: level("effort")?,
                    speed: level("speed")?,
                })
            }
            Some("setEffort") => {
                only(&["effort"])?;
                level("effort")?
                    .map(Self::Effort)
                    .ok_or_else(invalid_params)
            }
            Some("setSpeed") => {
                only(&["speed"])?;
                level("speed")?.map(Self::Speed).ok_or_else(invalid_params)
            }
            Some("setProvider") => {
                only(&["id"])?;
                id().map(Self::Use)
            }
            Some("setProviderModels") => {
                only(&["id", "models"])?;
                let id = id()?;
                let models = model_list(&change["models"]).ok_or_else(invalid_params)?;
                Ok(Self::Models {
                    id,
                    models: models.to_vec(),
                })
            }
            Some("setProviderEnabled" | "setProfile") => Err(unsupported_change()),
            _ => Err(invalid_params()),
        }
    }
}

/// 回答 `{agentID, file: {id, staging, exists}, change}`：改暂存副本，
/// 已经是要的样子时不动它。
pub fn edit(params: &Value, places: &Places) -> Result<Value, FunctionError> {
    check_agent(params)?;
    let file = &params["file"];
    let (Some(id), Some(staging), Some(exists)) = (
        file["id"].as_str(),
        file["staging"].as_str(),
        file["exists"].as_bool(),
    ) else {
        return Err(invalid_params());
    };
    match id {
        CONFIG | CATALOG => {}
        HOOKS => return Err(wrong_file()),
        _ => return Err(unknown_file()),
    }
    let staging = PathBuf::from(staging);
    if !staging.is_absolute() {
        return Err(invalid_params());
    }
    let change = Change::of(&params["change"])?;
    let text = if exists {
        match read_text(&staging, MAX_FILE) {
            Ok(text) => text.unwrap_or_default(),
            Err(Failure::Invalid) => return Err(invalid_file()),
            Err(Failure::TooLarge | Failure::Unreadable) => return Err(unreadable_file()),
        }
    } else {
        String::new()
    };
    let edited = match (id, &change) {
        (CATALOG, Change::Models { id, models }) => {
            let home = places.codex.as_deref().ok_or_else(unreadable_file)?;
            let config = user_config(&home.join("config.toml"))?;
            apply_catalog(exists.then_some(text.as_str()), &config, id, models)?
        }
        (CONFIG, _) => apply(&text, &change, places)?,
        _ => return Err(invalid_params()),
    };
    let changed = edited != text;
    if changed {
        fs::write(&staging, edited).map_err(|_| write_failed())?;
    }
    Ok(json!({ "format": "litheAgentProvidersEdit", "version": 0, "changed": changed }))
}

/// `text` 改过之后的样子。
fn apply(text: &str, change: &Change, places: &Places) -> Result<String, FunctionError> {
    let mut doc = toml_doc(text)?;
    match change {
        Change::Add(provider, key, headers) => {
            let providers = providers_mut(&mut doc)?;
            if providers.contains_key(&provider.id) {
                return Err(provider_exists());
            }
            let mut entry = Table::new();
            fill(&mut entry, provider, key)?;
            if let Some(headers) = headers {
                write_headers(&mut entry, headers)?;
            }
            providers.insert(&provider.id, Item::Table(entry));
        }
        Change::Update(provider, key, headers) => {
            let entry = providers_mut(&mut doc)?
                .get_mut(&provider.id)
                .and_then(Item::as_table_like_mut)
                .ok_or_else(not_found)?;
            fill(entry, provider, key)?;
            if let Some(headers) = headers {
                write_headers(entry, headers)?;
            }
        }
        Change::Remove(id) => {
            if doc.get("model_provider").and_then(Item::as_str) == Some(id.as_str()) {
                return Err(in_use());
            }
            doc.get_mut("model_providers")
                .and_then(Item::as_table_like_mut)
                .and_then(|providers| providers.remove(id))
                .ok_or_else(not_found)?;
        }
        Change::Model {
            model,
            effort,
            speed,
        } => {
            let root = doc.as_table_mut();
            set(root, "model", model);
            if let Some(effort) = effort {
                set(root, EFFORT, effort);
            }
            if let Some(speed) = speed {
                set(root, SPEED, speed);
            }
        }
        Change::Effort(effort) => set(doc.as_table_mut(), EFFORT, effort),
        Change::Speed(speed) => set(doc.as_table_mut(), SPEED, speed),
        Change::Use(id) => {
            // 不写 `model_provider` 时就是 `openai`，不必为此改文件。
            let current = doc.get("model_provider").map(|item| item.as_str());
            if !(current.is_none() && id == DEFAULT_PROVIDER) {
                set(doc.as_table_mut(), "model_provider", id);
            }
            // Only setProvider owns the pointer. Core commits the catalog
            // before the first activation, and refreshes it after a switch.
            let named = doc.get(CATALOG_KEY).and_then(Item::as_str) == Some(CATALOG_FILE);
            // A matching filename alone does not make a user's catalog ours.
            // Before detaching, check the file too (a dangling pointer can go).
            let catalog = if named || !is_builtin(id) {
                let home = places.codex.as_deref().ok_or_else(unreadable_file)?;
                read_catalog(&home.join(CATALOG_FILE))?
            } else {
                None
            };
            let attach = catalog.is_some_and(|root| {
                root["providers"][id]
                    .as_array()
                    .is_some_and(|list| !list.is_empty())
            });
            if attach {
                if doc.contains_key(CATALOG_KEY) && !named {
                    return Err(catalog_conflict());
                }
                set(doc.as_table_mut(), CATALOG_KEY, CATALOG_FILE);
            } else if named {
                doc.as_table_mut().remove(CATALOG_KEY);
            }
        }
        Change::Models { .. } => return Err(invalid_params()),
    }
    Ok(doc.to_string())
}

const CATALOG_KEY: &str = "model_catalog_json";

fn model_id_ok(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && !id.chars().any(char::is_whitespace)
        && !id.chars().any(char::is_control)
}

fn is_builtin(id: &str) -> bool {
    BUILT_IN.iter().any(|(built_in, ..)| *built_in == id)
}

fn catalog_conflict() -> FunctionError {
    refusal(
        "codex.providers.catalogConflict",
        "Codex already uses a custom model catalog. Lithe will not replace it.",
    )
}

/// Check cached lists as strictly as the complete replacement sent by Core.
fn model_list(value: &Value) -> Option<&[Value]> {
    let models = value.as_array()?;
    if models.len() > 512 {
        return None;
    }
    let mut seen = BTreeSet::new();
    for model in models {
        let id = model["id"].as_str()?;
        if !model_id_ok(id)
            || !seen.insert(id)
            || model
                .as_object()?
                .keys()
                .any(|key| !["id", "name", "contextWindow"].contains(&key.as_str()))
            || (!model["name"].is_null() && !name_ok(model["name"].as_str()?))
            || (!model["contextWindow"].is_null()
                && !(1..=1_000_000_000).contains(&model["contextWindow"].as_u64()?))
        {
            return None;
        }
    }
    Some(models)
}

/// A Codex catalog with only a models array is not ours, even if it happens
/// to be named lithe-models.json. Keep other root fields on a managed file.
fn parse_catalog(text: &str) -> Result<Value, FunctionError> {
    let root: Value = serde_json::from_str(text).map_err(|_| invalid_file())?;
    let providers = root["providers"].as_object().ok_or_else(catalog_conflict)?;
    if !root["models"].is_array()
        || providers
            .iter()
            .any(|(id, models)| !provider_id(id) || is_builtin(id) || model_list(models).is_none())
    {
        return Err(invalid_file());
    }
    Ok(root)
}

fn read_catalog(path: &Path) -> Result<Option<Value>, FunctionError> {
    match read_text(path, MAX_FILE) {
        Ok(text) => text.as_deref().map(parse_catalog).transpose(),
        Err(Failure::Invalid) => Err(invalid_file()),
        Err(Failure::TooLarge | Failure::Unreadable) => Err(unreadable_file()),
    }
}

/// Replace one projection, including an explicit empty list for read-back.
/// Never combine providers or infer the selection from the edit's target:
/// Core may resend an identical list after changing model_provider.
fn apply_catalog(
    text: Option<&str>,
    config: &Value,
    id: &str,
    models: &[Value],
) -> Result<String, FunctionError> {
    if !models.is_empty() && config.get(CATALOG_KEY).is_some_and(|v| v != CATALOG_FILE) {
        return Err(catalog_conflict());
    }
    if is_builtin(id) || !config["model_providers"][id].is_object() {
        return Err(not_found());
    }
    let current = match config.get("model_provider") {
        None => DEFAULT_PROVIDER,
        Some(value) => value
            .as_str()
            .filter(|id| provider_id(id))
            .ok_or_else(invalid_file)?,
    };
    let mut root = match text {
        Some(text) => parse_catalog(text)?,
        None => json!({ "providers": {} }),
    };
    root["providers"][id] = Value::Array(models.to_vec());
    let selected = root["providers"][current]
        .as_array()
        .map_or(&[][..], Vec::as_slice);
    root["models"] = Value::Array(codex_models(current, selected));
    serde_json::to_string(&root).map_err(|_| invalid_file())
}

fn codex_models(provider_id: &str, models: &[Value]) -> Vec<Value> {
    let mut entries = Vec::with_capacity(models.len());
    for model in models {
        let model_id = model["id"].as_str().expect("validated model ID");
        let name = model
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or(model_id);
        let mut entry = Map::new();
        entry.insert("slug".into(), model_id.into());
        entry.insert("display_name".into(), name.into());
        entry.insert(
            "description".into(),
            format!("{name} · {provider_id} via Lithe").into(),
        );
        entry.insert(
            "base_instructions".into(),
            "You are a coding agent running in the Codex CLI, a terminal-based coding assistant. Be precise, safe, and helpful.".into(),
        );
        entry.insert("default_reasoning_level".into(), "medium".into());
        entry.insert(
            "supported_reasoning_levels".into(),
            json!([
                { "effort": "low", "description": "" },
                { "effort": "medium", "description": "" },
                { "effort": "high", "description": "" },
            ]),
        );
        entry.insert("shell_type".into(), "unified_exec".into());
        entry.insert("visibility".into(), "list".into());
        entry.insert("supported_in_api".into(), true.into());
        entry.insert("priority".into(), (entries.len() + 1).into());
        entry.insert("support_verbosity".into(), false.into());
        entry.insert("apply_patch_tool_type".into(), "freeform".into());
        entry.insert(
            "truncation_policy".into(),
            json!({ "mode": "tokens", "limit": 10000 }),
        );
        entry.insert("experimental_supported_tools".into(), json!([]));
        entry.insert("input_modalities".into(), json!(["text"]));
        if let Some(window) = model.get("contextWindow").and_then(Value::as_u64) {
            entry.insert("context_window".into(), window.into());
            entry.insert(
                "auto_compact_token_limit".into(),
                (window * 95 / 100).into(),
            );
        }
        entry.insert("effective_context_window_percent".into(), 95.into());
        entry.insert("service_tiers".into(), json!([]));
        entry.insert("supports_search_tool".into(), true.into());
        entry.insert("supports_parallel_tool_calls".into(), true.into());
        entry.insert("supports_reasoning_summaries".into(), true.into());
        entries.push(Value::Object(entry));
    }
    entries
}

/// `[model_providers]`，没有就加一张不显示表头的表。
fn providers_mut(doc: &mut DocumentMut) -> Result<&mut dyn TableLike, FunctionError> {
    doc.entry("model_providers")
        .or_insert(implicit_table())
        .as_table_like_mut()
        .ok_or_else(invalid_file)
}

/// 把 `key` 设成 `value`，原来的值是同一个字符串时不动它；改值时留下它
/// 前后的注释和空白。
fn set(table: &mut dyn TableLike, key: &str, value: &str) {
    match table.get_mut(key) {
        Some(item) if item.as_str() == Some(value) => {}
        Some(Item::Value(old)) => {
            let decor = old.decor().clone();
            let mut new = toml_edit::Value::from(value);
            *new.decor_mut() = decor;
            *old = new;
        }
        _ => {
            table.insert(key, toml_edit::value(value));
        }
    }
}

/// 一个可选的字段：给了就设上；没给就删掉，除非原值是回答里不显示的
/// （比如带凭据的地址），那时 Core 读回的也是“没有”，留着原值不丢配置。
fn set_optional(
    entry: &mut dyn TableLike,
    key: &str,
    value: Option<&str>,
    shown: fn(&str) -> bool,
) {
    match value {
        Some(value) => set(entry, key, value),
        None => {
            let hidden = entry
                .get(key)
                .is_some_and(|item| item.as_str().is_some_and(|old| !shown(old)));
            if !hidden {
                entry.remove(key);
            }
        }
    }
}

/// 把供应商的名字、地址、密钥变量、密钥和协议写进 `entry`，别的键（请求头、
/// 查询参数、重试次数等）原样留着。
///
/// 密钥写进 `experimental_bearer_token`；Codex 对有 `env_key` 的供应商只用
/// 变量，对用 `auth`、`aws` 登录的供应商拒绝读配置，所以这两种情况不写，
/// 免得写进去的密钥不生效或让 Codex 打不开配置。
fn fill(entry: &mut dyn TableLike, provider: &Provider, key: &Key) -> Result<(), FunctionError> {
    match key {
        Key::Set(key) => {
            if entry.contains_key("auth") || entry.contains_key("aws") {
                return Err(key_not_allowed());
            }
            set(entry, BEARER_TOKEN, key);
        }
        Key::Clear => {
            entry.remove(BEARER_TOKEN);
        }
        Key::Keep => {}
    }
    fill_fields(entry, provider);
    // 只拒绝这次修改造成的两者并存；用户原本就写了两者时，改名字等
    // 不涉及密钥的修改照常做。
    let touches_key = matches!(key, Key::Set(_)) || provider.key_variable.is_some();
    if touches_key
        && entry.contains_key("env_key")
        && entry
            .get(BEARER_TOKEN)
            .and_then(Item::as_str)
            .is_some_and(|key| !key.is_empty())
    {
        return Err(key_with_variable());
    }
    Ok(())
}

/// 把供应商的请求头改成 `headers`：给了值的写进 `http_headers`，同名的
/// `env_http_headers` 去掉；没给值的留在原来的表里、名字照原样；没列出的从
/// 两张表里都删掉。名字都不分大小写。删空的表整个去掉，免得留下空表头。
fn write_headers(entry: &mut dyn TableLike, headers: &[HeaderInput]) -> Result<(), FunctionError> {
    const TABLES: [&str; 2] = ["http_headers", "env_http_headers"];
    let names = |entry: &dyn TableLike, table: &str| -> Result<Vec<String>, FunctionError> {
        match entry.get(table) {
            None => Ok(Vec::new()),
            Some(item) => item
                .as_table_like()
                .map(|table| table.iter().map(|(name, _)| name.to_string()).collect())
                .ok_or_else(invalid_file),
        }
    };
    let written = [names(entry, TABLES[0])?, names(entry, TABLES[1])?];
    let has = |name: &str| {
        written
            .iter()
            .flatten()
            .any(|known| known.eq_ignore_ascii_case(name))
    };
    if headers
        .iter()
        .any(|header| header.value.is_none() && !has(&header.name))
    {
        return Err(unknown_header());
    }
    for (table, known) in TABLES.iter().zip(&written) {
        for name in known {
            let stays = headers
                .iter()
                .find(|header| header.name.eq_ignore_ascii_case(name));
            let goes = match stays {
                None => true,
                // 给了值的只留 `http_headers` 里那个、按新给的名字写。
                Some(header) => {
                    header.value.is_some() && (*table != TABLES[0] || header.name != *name)
                }
            };
            if goes {
                if let Some(table) = entry.get_mut(table).and_then(Item::as_table_like_mut) {
                    table.remove(name);
                }
            }
        }
    }
    let values: Vec<(&str, &str)> = headers
        .iter()
        .filter_map(|header| {
            header
                .value
                .as_deref()
                .map(|value| (header.name.as_str(), value))
        })
        .collect();
    if !values.is_empty() {
        let table = entry
            .entry(TABLES[0])
            .or_insert(Item::Value(toml_edit::Value::InlineTable(
                InlineTable::new(),
            )))
            .as_table_like_mut()
            .ok_or_else(invalid_file)?;
        for (name, value) in values {
            set(table, name, value);
        }
    }
    for table in TABLES {
        if entry
            .get(table)
            .and_then(Item::as_table_like)
            .is_some_and(|table| table.is_empty())
        {
            entry.remove(table);
        }
    }
    Ok(())
}

fn fill_fields(entry: &mut dyn TableLike, provider: &Provider) {
    set(entry, "name", &provider.name);
    set_optional(entry, "base_url", provider.base_url.as_deref(), endpoint);
    set_optional(
        entry,
        "env_key",
        provider.key_variable.as_deref(),
        environment_name,
    );
    // `wire_api` 只有 `responses` 一种取值，读回时也只显示它。
    set_optional(
        entry,
        "wire_api",
        provider.responses.then_some(RESPONSES),
        |protocol| protocol == RESPONSES,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    /// 一个测试独用的目录，测试结束就删掉。
    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let dir = std::env::temp_dir().join(format!(
                "lithe-codex-providers-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(dir.join("codex")).expect("scratch");
            Self(dir)
        }

        fn config(&self) -> PathBuf {
            self.0.join("codex").join("config.toml")
        }

        fn write(&self, name: &str, text: &str) {
            fs::write(self.0.join("codex").join(name), text).expect("write");
        }

        fn text(&self) -> String {
            fs::read_to_string(self.config()).expect("read")
        }

        fn read(&self) -> Value {
            self.snapshot(&self.config(), &self.catalog())
        }

        fn snapshot(&self, config: &Path, catalog: &Path) -> Value {
            let answer = read(
                &json!({ "agentID": "codex", "files": [
                    { "id": CONFIG, "path": config, "exists": config.exists() },
                    { "id": HOOKS, "path": self.0.join("codex").join("hooks.json"), "exists": false },
                    { "id": CATALOG, "path": catalog, "exists": catalog.exists() },
                ] }),
                &Places {
                    codex: Some(self.0.join("codex")),
                },
            )
            .unwrap_or_else(|error| panic!("{}", code(&error)));
            check_snapshot(&answer);
            answer
        }

        fn catalog(&self) -> PathBuf {
            self.0.join("codex").join(CATALOG_FILE)
        }

        fn catalog_json(&self) -> Value {
            serde_json::from_str(&fs::read_to_string(self.catalog()).expect("catalog"))
                .expect("json")
        }

        /// 像 Core 那样只把目标文件的副本交给 edit，读回核对后才替换原件。
        fn edit(&self, change: Value) -> Result<bool, String> {
            let (file, path) = if change["op"] == "setProviderModels" {
                (CATALOG, self.catalog())
            } else {
                (CONFIG, self.config())
            };
            let original = |path| match fs::read(path) {
                Ok(bytes) => Some(bytes),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(error) => panic!("{error}"),
            };
            let config = original(self.config());
            let catalog = original(self.catalog());
            let staging = self.0.join("staging");
            let before = original(path.clone()).unwrap_or_default();
            fs::write(&staging, &before).expect("stage");
            let result = edit(
                &json!({ "agentID": "codex",
                    "file": { "id": file, "staging": staging, "exists": path.exists() },
                    "change": change }),
                &Places {
                    codex: Some(self.0.join("codex")),
                },
            );
            assert_eq!(original(self.config()), config);
            assert_eq!(original(self.catalog()), catalog);
            let edited = fs::read(&staging).expect("staged");
            let answer = result.map_err(|error| {
                assert_eq!(edited, before);
                code(&error)
            })?;
            assert_eq!(answer["format"], "litheAgentProvidersEdit");
            let changed = answer["changed"] == true;
            assert_eq!(changed, edited != before);
            let snapshot = if file == CATALOG {
                self.snapshot(&self.config(), &staging)
            } else {
                self.snapshot(&staging, &self.catalog())
            };
            assert!(shows(&change, &snapshot), "{change} does not show");
            if changed {
                fs::copy(staging, path).expect("commit staged copy");
            }
            Ok(changed)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn code(error: &FunctionError) -> String {
        let text = format!("{error:?}");
        text.split('"')
            .find(|part| part.starts_with("codex."))
            .unwrap_or(&text)
            .to_string()
    }

    const MAX_PRESETS: usize = 128;
    const MAX_PRESET_HEADERS: usize = 16;
    const MAX_DESCRIPTION_CHARS: usize = 1024;

    /// 一个预设是否合 Core 的规则。
    fn preset_ok(preset: &Value) -> bool {
        let Some(object) = preset.as_object() else {
            return false;
        };
        let known = [
            "id",
            "name",
            "description",
            "kind",
            "baseUrl",
            "protocol",
            "model",
            "keyVariable",
            "keyOptional",
            "headerNames",
            "keysUrl",
            "wire",
        ];
        let optional = |key: &str, valid: &dyn Fn(&str) -> bool| match &preset[key] {
            Value::Null => true,
            Value::String(text) => valid(text),
            _ => false,
        };
        let mut names = BTreeSet::new();
        object.keys().all(|key| known.contains(&key.as_str()))
            && preset["id"].as_str().is_some_and(provider_id)
            && preset["name"].as_str().is_some_and(name_ok)
            && optional("description", &|text| {
                !text.contains('\0') && text.chars().count() <= MAX_DESCRIPTION_CHARS
            })
            && optional("kind", &|kind| matches!(kind, "vendor" | "relay" | "local"))
            && optional("baseUrl", &endpoint)
            && optional("protocol", &|protocol| protocol == RESPONSES)
            && optional("model", &name_ok)
            && optional("keyVariable", &environment_name)
            && optional("keysUrl", &endpoint)
            && matches!(preset["keyOptional"], Value::Null | Value::Bool(_))
            && match &preset["headerNames"] {
                Value::Null => true,
                Value::Array(items) => {
                    items.len() <= MAX_PRESET_HEADERS
                        && items.iter().all(|item| {
                            item.as_str().is_some_and(|name| {
                                header_name(name) && names.insert(name.to_ascii_lowercase())
                            })
                        })
                }
                _ => false,
            }
    }

    /// Core `ProvidersSnapshot::check` 的主要规则：字段齐全、没有未知字段、
    /// 名字和地址合乎规则、来源的组合合法、目标是声明的文件。
    fn check_snapshot(answer: &Value) {
        let files = [CONFIG, HOOKS, CATALOG];
        let known = |value: &Value, keys: &[&str]| {
            for key in value.as_object().expect("object").keys() {
                assert!(keys.contains(&key.as_str()), "unknown field {key}");
            }
        };
        let source = |source: &Value| {
            if source.is_null() {
                return;
            }
            known(source, &["layer", "file", "path", "variable", "profile"]);
            assert!(source["file"].is_null() || source["path"].is_null());
            if let Some(file) = source["file"].as_str() {
                assert!(files.contains(&file));
            }
            if let Some(path) = source["path"].as_str() {
                assert!(Path::new(path).is_absolute());
            }
            let layer = source["layer"].as_str().expect("layer");
            assert!(["user", "profile", "default", "environment"].contains(&layer));
            assert_eq!(layer == "environment", !source["variable"].is_null());
            assert_eq!(layer == "profile", !source["profile"].is_null());
        };
        known(
            answer,
            &[
                "format",
                "version",
                "cliVersion",
                "model",
                "provider",
                "providers",
                "profiles",
                "profile",
                "account",
                "environmentNames",
                "models",
                "efforts",
                "speeds",
                "effort",
                "speed",
                "modelMenu",
                "targets",
                "presets",
            ],
        );
        assert_eq!(answer["format"], "litheAgentProviders");
        assert_eq!(answer["version"], 0);
        if !answer["model"].is_null() {
            known(&answer["model"], &["id", "source"]);
            assert!(name_ok(answer["model"]["id"].as_str().expect("model")));
            source(&answer["model"]["source"]);
        }
        if !answer["provider"].is_null() {
            known(&answer["provider"], &["id", "name", "source"]);
            assert!(provider_id(answer["provider"]["id"].as_str().expect("id")));
            source(&answer["provider"]["source"]);
        }
        let providers = answer["providers"].as_array().expect("providers");
        assert!(providers.len() <= MAX_PROVIDERS);
        let mut ids = BTreeSet::new();
        for provider in providers {
            known(
                provider,
                &[
                    "id",
                    "name",
                    "baseUrl",
                    "protocol",
                    "keyVariable",
                    "keySet",
                    "headerNames",
                    "headers",
                    "queryParameterNames",
                    "enabled",
                    "models",
                    "builtIn",
                    "source",
                ],
            );
            // `headers` 和 `headerNames` 只回答一个；请求头名不分大小写不重复。
            assert!(provider["headers"].is_null() || provider["headerNames"].is_null());
            let headers = provider["headers"]
                .as_array()
                .map_or(&[][..], Vec::as_slice);
            assert!(headers.len() <= MAX_HEADERS);
            let mut header_names = BTreeSet::new();
            for header in headers {
                known(header, &["name", "valueSet", "variable"]);
                let name = header["name"].as_str().expect("name");
                assert!(header_name(name) && header_names.insert(name.to_ascii_lowercase()));
                assert!(header["valueSet"].is_null() || header["valueSet"].is_boolean());
                if let Some(variable) = header["variable"].as_str() {
                    assert!(environment_name(variable));
                }
            }
            let id = provider["id"].as_str().expect("id");
            assert!(provider_id(id) && ids.insert(id.to_string()));
            assert!(name_ok(provider["name"].as_str().expect("name")));
            if let Some(url) = provider["baseUrl"].as_str() {
                assert!(endpoint(url), "{url}");
            }
            if let Some(variable) = provider["keyVariable"].as_str() {
                assert!(environment_name(variable));
            }
            assert!(provider["keySet"].is_null() || provider["keySet"].is_boolean());
            for key in ["headerNames", "queryParameterNames"] {
                for name in provider[key].as_array().into_iter().flatten() {
                    assert!(provider_id(name.as_str().expect("name")));
                }
            }
            source(&provider["source"]);
        }
        let mut names = BTreeSet::new();
        for profile in answer["profiles"].as_array().expect("profiles") {
            known(profile, &["name", "model", "provider", "source"]);
            assert!(names.insert(profile["name"].as_str().expect("name").to_string()));
            source(&profile["source"]);
        }
        for name in answer["environmentNames"].as_array().expect("names") {
            assert!(environment_name(name.as_str().expect("name")));
        }
        check_models(answer, &ids);
        let presets = answer["presets"].as_array().map_or(&[][..], Vec::as_slice);
        assert!(presets.len() <= MAX_PRESETS);
        let mut preset_ids = BTreeSet::new();
        for preset in presets {
            assert!(preset_ok(preset), "{preset}");
            assert_eq!(preset["wire"], "responses");
            assert!(preset_ids.insert(preset["id"].as_str().expect("id").to_string()));
        }
        known(
            &answer["targets"],
            &[
                "providers",
                "model",
                "provider",
                "profile",
                "modelMenu",
                "modelCatalog",
            ],
        );
        for (_, file) in answer["targets"].as_object().expect("targets") {
            assert!(files.contains(&file.as_str().expect("file")));
        }
    }

    /// Core `ProvidersSnapshot::check_models`：推理强度和速度的 ID 合乎规则、
    /// 不重复，每个模型用的都是提供的，默认值在其中，上下文窗口和说明在
    /// 界限内，供应商是列出的。
    fn check_models(answer: &Value, providers: &BTreeSet<String>) {
        let levels = |field: &str| -> BTreeSet<String> {
            let mut ids = BTreeSet::new();
            let levels = answer[field].as_array().expect(field);
            assert!(levels.len() <= 16);
            for level in levels {
                for key in level.as_object().expect("level").keys() {
                    assert!(["id", "name"].contains(&key.as_str()), "{key}");
                }
                let id = level["id"].as_str().expect("id");
                assert!(level_id(id) && ids.insert(id.to_string()), "{id}");
                if let Some(name) = level["name"].as_str() {
                    assert!(name_ok(name));
                }
            }
            ids
        };
        let efforts = levels("efforts");
        let speeds = levels("speeds");
        for current in ["effort", "speed"] {
            if !answer[current].is_null() {
                assert!(level_id(answer[current]["id"].as_str().expect("id")));
            }
        }
        let models = answer["models"].as_array().expect("models");
        assert!(models.len() <= 512);
        let mut ids = BTreeSet::new();
        for model in models {
            for key in model.as_object().expect("model").keys() {
                assert!(
                    [
                        "id",
                        "name",
                        "provider",
                        "efforts",
                        "defaultEffort",
                        "speeds",
                        "defaultSpeed",
                        "contextWindow",
                        "description"
                    ]
                    .contains(&key.as_str()),
                    "unknown field {key}"
                );
            }
            let id = model["id"].as_str().expect("id");
            assert!(name_ok(id) && ids.insert(id.to_string()), "{id}");
            if let Some(provider) = model["provider"].as_str() {
                assert!(providers.contains(provider));
            }
            for (takes, default, offered) in [
                ("efforts", "defaultEffort", &efforts),
                ("speeds", "defaultSpeed", &speeds),
            ] {
                let mut seen = BTreeSet::new();
                for id in model[takes].as_array().into_iter().flatten() {
                    let id = id.as_str().expect("id");
                    assert!(offered.contains(id) && seen.insert(id), "{id}");
                }
                if let Some(default) = model[default].as_str() {
                    assert!(seen.contains(default), "{default}");
                }
            }
            if let Some(tokens) = model["contextWindow"].as_u64() {
                assert!((1..=1_000_000_000).contains(&tokens));
            }
            if let Some(text) = model["description"].as_str() {
                assert!(text.chars().count() <= 1024 && !text.contains('\0'));
            }
        }
    }

    fn find<'a>(answer: &'a Value, id: &str) -> Option<&'a Value> {
        answer["providers"]
            .as_array()
            .expect("providers")
            .iter()
            .find(|provider| provider["id"] == id)
    }

    /// Core `ProviderChange::shows_in`：读回来的快照里能看到这次修改。
    fn shows(change: &Value, answer: &Value) -> bool {
        let given = &change["provider"];
        match change["op"].as_str().expect("op") {
            "addProvider" | "updateProvider" => find(answer, given["id"].as_str().expect("id"))
                .is_some_and(|found| {
                    ["name", "baseUrl", "protocol", "keyVariable"]
                        .iter()
                        .all(|key| found[key] == given[key])
                        && (change["key"].is_null() || found["keySet"] == true)
                        && (change["clearKey"] != true || found["keySet"] != true)
                        && change["headers"].as_array().is_none_or(|headers| {
                            let shown = found["headers"].as_array().map_or(&[][..], Vec::as_slice);
                            headers.len() == shown.len()
                                && headers.iter().all(|header| {
                                    let name = header["name"].as_str().expect("name");
                                    shown.iter().any(|seen| {
                                        seen["name"]
                                            .as_str()
                                            .is_some_and(|seen| seen.eq_ignore_ascii_case(name))
                                            && (header["value"].is_null()
                                                || seen["valueSet"] == true)
                                    })
                                })
                        })
                }),
            "removeProvider" => find(answer, change["id"].as_str().expect("id")).is_none(),
            "setModel" => {
                answer["model"]["id"] == change["model"]
                    && (change["effort"].is_null() || answer["effort"]["id"] == change["effort"])
                    && (change["speed"].is_null() || answer["speed"]["id"] == change["speed"])
            }
            "setEffort" => answer["effort"]["id"] == change["effort"],
            "setSpeed" => answer["speed"]["id"] == change["speed"],
            "setProvider" => answer["provider"]["id"] == change["id"],
            "setProviderModels" => {
                find(answer, change["id"].as_str().expect("id")).is_some_and(|found| {
                    let want: BTreeSet<&str> = change["models"]
                        .as_array()
                        .expect("models")
                        .iter()
                        .map(|model| model["id"].as_str().expect("id"))
                        .collect();
                    let got: BTreeSet<&str> = found["models"]
                        .as_array()
                        .expect("models")
                        .iter()
                        .map(|model| model.as_str().expect("id"))
                        .collect();
                    want == got
                })
            }
            op => panic!("{op}"),
        }
    }

    const CONFIG_TOML: &str = r#"# 我的 Codex 配置。
model = "gpt-5.5" # 平时用的模型
approval_policy = "on-request"

[model_providers.team] # 团队网关
name = "Team gateway"
base_url = "https://gateway.example.test/v1"
env_key = "TEAM_KEY"
wire_api = "responses"
http_headers = { "X-Team" = "synthetic-header-value" }
env_http_headers = { "X-Org" = "TEAM_ORG" }
query_params = { "api-version" = "synthetic-query-value" }
request_max_retries = 4

[model_providers.secret]
base_url = "https://user:synthetic-password@secret.example.test/v1?key=synthetic-key"

[model_providers.amazon-bedrock]
base_url = "https://bedrock.example.test/v1"
"#;

    #[test]
    fn read_reports_models_and_providers_and_no_value() {
        let scratch = Scratch::new();
        scratch.write("config.toml", CONFIG_TOML);
        scratch.write(
            "work.config.toml",
            "model = \"gpt-5.5-mini\"\nmodel_provider = \"team\"\n",
        );
        scratch.write("not a profile.config.toml", "model = \"x\"\n");
        scratch.write("managed_config.toml", "model = \"x\"\n");
        let answer = scratch.read();
        assert_eq!(
            answer["model"],
            json!({ "id": "gpt-5.5", "source": { "layer": "user", "file": "config" } })
        );
        assert_eq!(
            answer["provider"],
            json!({ "id": "openai", "source": { "layer": "default" } })
        );
        let ids: Vec<&str> = answer["providers"]
            .as_array()
            .expect("providers")
            .iter()
            .map(|provider| provider["id"].as_str().expect("id"))
            .collect();
        assert_eq!(
            ids,
            [
                "openai",
                "amazon-bedrock",
                "gcp",
                "amazon-bedrock-runtime",
                "ollama",
                "lmstudio",
                "team",
                "secret"
            ]
        );
        assert_eq!(
            find(&answer, "team"),
            Some(&json!({
                "id": "team", "name": "Team gateway",
                "baseUrl": "https://gateway.example.test/v1", "protocol": "responses",
                "keyVariable": "TEAM_KEY", "keySet": false,
                "headers": [{ "name": "X-Team", "valueSet": true },
                    { "name": "X-Org", "variable": "TEAM_ORG" }],
                "queryParameterNames": ["api-version"], "builtIn": false,
                "source": { "layer": "user", "file": "config" } }))
        );
        // 带凭据或查询串的地址不回答；没有名字时用 ID。
        assert_eq!(
            find(&answer, "secret"),
            Some(
                &json!({ "id": "secret", "name": "secret", "keySet": false, "builtIn": false,
                "source": { "layer": "user", "file": "config" } })
            )
        );
        let bedrock = find(&answer, "amazon-bedrock").expect("bedrock");
        assert_eq!(bedrock["baseUrl"], "https://bedrock.example.test/v1");
        assert_eq!(bedrock["builtIn"], true);
        assert_eq!(
            find(&answer, "ollama").expect("ollama")["baseUrl"],
            "http://localhost:11434/v1"
        );
        assert_eq!(answer["environmentNames"], json!(["TEAM_ORG"]));
        assert_eq!(
            answer["profiles"],
            json!([{ "name": "work", "model": "gpt-5.5-mini", "provider": "team",
                "source": { "layer": "profile", "profile": "work",
                    "path": scratch.0.join("codex").join("work.config.toml") } }])
        );
        assert!(answer.get("profile").is_none());
        assert_eq!(
            answer["targets"],
            json!({ "providers": "config", "model": "config", "provider": "config", "modelCatalog": "catalog" })
        );
        let text = answer.to_string();
        for secret in [
            "synthetic-header-value",
            "synthetic-query-value",
            "synthetic-password",
            "synthetic-key",
        ] {
            assert!(!text.contains(secret), "{secret} leaked");
        }
    }

    #[test]
    fn an_absent_config_reports_the_defaults() {
        let scratch = Scratch::new();
        let answer = scratch.read();
        assert!(answer.get("model").is_none());
        assert_eq!(answer["provider"]["id"], "openai");
        assert_eq!(answer["providers"].as_array().map(Vec::len), Some(6));
        assert_eq!(answer["profiles"], json!([]));
        // 第一次设模型就建出 config.toml。
        assert_eq!(
            scratch.edit(json!({ "op": "setModel", "model": "gpt-5.5" })),
            Ok(true)
        );
        assert_eq!(scratch.text(), "model = \"gpt-5.5\"\n");
        // 本来就是 openai：不必改文件。
        assert_eq!(
            scratch.edit(json!({ "op": "setProvider", "id": "openai" })),
            Ok(false)
        );
    }

    #[test]
    fn edits_keep_the_rest_of_config_toml() {
        let scratch = Scratch::new();
        scratch.write("config.toml", CONFIG_TOML);
        assert_eq!(
            scratch.edit(json!({ "op": "setModel", "model": "gpt-5.5-codex" })),
            Ok(true)
        );
        assert_eq!(
            scratch.edit(json!({ "op": "setModel", "model": "gpt-5.5-codex" })),
            Ok(false)
        );
        assert_eq!(
            scratch.edit(json!({ "op": "setProvider", "id": "team" })),
            Ok(true)
        );
        let added = json!({ "id": "local", "name": "Local proxy",
            "baseUrl": "http://127.0.0.1:8080/v1", "protocol": "responses",
            "keyVariable": "LOCAL_KEY" });
        assert_eq!(
            scratch.edit(json!({ "op": "addProvider", "provider": added })),
            Ok(true)
        );
        // 改名、换地址、去掉协议和密钥变量；请求头和重试次数留着。
        let updated = json!({ "id": "team", "name": "Team",
            "baseUrl": "https://gateway.example.test/v2" });
        assert_eq!(
            scratch.edit(json!({ "op": "updateProvider", "provider": updated })),
            Ok(true)
        );
        assert_eq!(
            scratch.edit(json!({ "op": "updateProvider", "provider": updated })),
            Ok(false)
        );
        // 更新时不给地址，读不出来的带凭据地址照旧留着。
        assert_eq!(
            scratch.edit(json!({ "op": "updateProvider",
                "provider": { "id": "secret", "name": "Secret" } })),
            Ok(true)
        );
        assert_eq!(
            scratch.edit(json!({ "op": "removeProvider", "id": "local" })),
            Ok(true)
        );
        assert_eq!(
            scratch.text(),
            r#"# 我的 Codex 配置。
model = "gpt-5.5-codex" # 平时用的模型
approval_policy = "on-request"
model_provider = "team"

[model_providers.team] # 团队网关
name = "Team"
base_url = "https://gateway.example.test/v2"
http_headers = { "X-Team" = "synthetic-header-value" }
env_http_headers = { "X-Org" = "TEAM_ORG" }
query_params = { "api-version" = "synthetic-query-value" }
request_max_retries = 4

[model_providers.secret]
base_url = "https://user:synthetic-password@secret.example.test/v1?key=synthetic-key"
name = "Secret"

[model_providers.amazon-bedrock]
base_url = "https://bedrock.example.test/v1"
"#
        );
    }

    #[test]
    fn changes_codex_cannot_hold_are_refused() {
        let scratch = Scratch::new();
        scratch.write(
            "config.toml",
            "model_provider = \"team\"\n[model_providers.team]\nname = \"Team\"\n",
        );
        let refused = |change: Value| {
            edit(
                &json!({ "agentID": "codex",
                    "file": { "id": CONFIG, "staging": scratch.config(), "exists": true },
                    "change": change }),
                &Places {
                    codex: Some(scratch.0.join("codex")),
                },
            )
            .map(|_| ())
            .map_err(|error| code(&error))
        };
        assert_eq!(
            refused(json!({ "op": "removeProvider", "id": "team" })),
            Err("codex.providers.inUse".into())
        );
        assert_eq!(
            refused(json!({ "op": "addProvider", "provider":
                { "id": "x", "name": "X", "enabled": true } })),
            Err("codex.providers.noEnabledState".into())
        );
        assert_eq!(
            refused(json!({ "op": "addProvider", "provider":
                { "id": "x", "name": "X", "protocol": "chat" } })),
            Err("codex.providers.unsupportedProtocol".into())
        );
        assert_eq!(
            refused(json!({ "op": "addProvider", "provider": { "id": "team", "name": "T" } })),
            Err("codex.providers.providerExists".into())
        );
        assert_eq!(
            refused(json!({ "op": "updateProvider", "provider": { "id": "none", "name": "N" } })),
            Err("codex.providers.notFound".into())
        );
        assert_eq!(
            refused(json!({ "op": "setProfile", "name": "work" })),
            Err("codex.providers.unsupportedChange".into())
        );
        assert_eq!(
            refused(json!({ "op": "setProviderEnabled", "id": "team", "enabled": false })),
            Err("codex.providers.unsupportedChange".into())
        );
        assert_eq!(
            refused(json!({ "op": "addProvider", "provider":
                { "id": "x", "name": "X", "baseUrl": "https://a@b.test" } })),
            Err("codex.configuration.invalidParams".into())
        );
        assert_eq!(
            refused(json!({ "op": "setModel", "model": "m", "extra": 1 })),
            Err("codex.configuration.invalidParams".into())
        );
        let wrong = edit(
            &json!({ "agentID": "codex",
                "file": { "id": HOOKS, "staging": scratch.config(), "exists": true },
                "change": { "op": "setModel", "model": "m" } }),
            &Places {
                codex: Some(scratch.0.join("codex")),
            },
        );
        assert_eq!(
            wrong.map(|_| ()).map_err(|error| code(&error)),
            Err("codex.providers.wrongFile".into())
        );
        assert_eq!(
            scratch.text(),
            "model_provider = \"team\"\n[model_providers.team]\nname = \"Team\"\n"
        );
    }

    /// 合成的密钥，绝不是真的；它只能出现在 config.toml 里。
    const KEY: &str = "test-key-not-real";

    #[test]
    fn request_headers_are_written_kept_and_removed_as_listed() {
        let scratch = Scratch::new();
        scratch.write(
            "config.toml",
            r#"[model_providers.gateway]
name = "Gateway"
base_url = "https://gateway.example.test/v1"
http_headers = { "X-Team" = "team-not-real", "X-Gone" = "gone-not-real" }
env_http_headers = { "X-Org" = "GATEWAY_ORG", "X-Moved" = "GATEWAY_MOVED" }
"#,
        );
        let gateway = json!({ "id": "gateway", "name": "Gateway",
            "baseUrl": "https://gateway.example.test/v1" });
        // 没给值的留着原来的值（名字大小写不同也认），给了值的写进
        // `http_headers` 并从 `env_http_headers` 去掉，没列出的删掉。
        assert_eq!(
            scratch.edit(
                json!({ "op": "updateProvider", "provider": gateway, "headers": [
                { "name": "x-team", "valueSet": true },
                { "name": "X-Org" },
                { "name": "X-Moved", "value": "moved-not-real" },
                { "name": "X-New", "value": "new-not-real" },
            ] })
            ),
            Ok(true)
        );
        let text = scratch.text();
        assert!(
            text.contains("team-not-real") && !text.contains("gone-not-real"),
            "{text}"
        );
        assert!(
            text.contains("GATEWAY_ORG") && !text.contains("GATEWAY_MOVED"),
            "{text}"
        );
        let answer = scratch.read();
        assert_eq!(
            find(&answer, "gateway").expect("gateway")["headers"],
            json!([
                { "name": "X-Team", "valueSet": true },
                { "name": "X-Moved", "valueSet": true },
                { "name": "X-New", "valueSet": true },
                { "name": "X-Org", "variable": "GATEWAY_ORG" },
            ])
        );
        // 不带 `headers` 的修改不碰请求头；`[]` 全部删掉，连空表一起。
        let renamed = json!({ "id": "gateway", "name": "Team gateway",
            "baseUrl": "https://gateway.example.test/v1" });
        assert_eq!(
            scratch.edit(json!({ "op": "updateProvider", "provider": renamed })),
            Ok(true)
        );
        assert!(scratch.text().contains("new-not-real"));
        assert_eq!(
            scratch.edit(json!({ "op": "updateProvider", "provider": renamed, "headers": [] })),
            Ok(true)
        );
        let text = scratch.text();
        assert!(!text.contains("http_headers"), "{text}");
        // 新的供应商只能带有值的请求头。
        let other = json!({ "id": "other", "name": "Other",
            "baseUrl": "https://other.example.test/v1" });
        assert_eq!(
            scratch.edit(json!({ "op": "addProvider", "provider": other,
                "headers": [{ "name": "X-Team" }] })),
            Err("codex.providers.unknownHeader".into())
        );
        assert_eq!(
            scratch.edit(json!({ "op": "addProvider", "provider": other,
                "headers": [{ "name": "X-Team", "value": "team-not-real" }] })),
            Ok(true)
        );
        for headers in [
            json!([{ "name": "Host", "value": "x" }]),
            json!([{ "name": "X-A", "value": "1" }, { "name": "x-a", "value": "2" }]),
            json!([{ "name": "X-A", "value": "line\nbreak" }]),
            json!([{ "name": "X-A", "value": "" }]),
            json!([{ "name": "X-A", "secret": "x" }]),
        ] {
            assert_eq!(
                scratch
                    .edit(json!({ "op": "updateProvider", "provider": other, "headers": headers })),
                Err("codex.configuration.invalidParams".into()),
                "{headers}"
            );
        }
        // 读回答带上 Codex 唯一的协议预设。
        assert_eq!(
            scratch.read()["presets"],
            json!([{
                "id": "openai-responses",
                "name": "OpenAI Responses",
                "protocol": "responses",
                "wire": "responses",
            }])
        );
    }

    #[test]
    fn a_key_is_written_into_config_toml_and_never_read_back() {
        let scratch = Scratch::new();
        scratch.write(
            "config.toml",
            "[model_providers.cloud]\nname = \"Cloud\"\nauth = { command = \"token-helper\" }\n",
        );
        let gateway = json!({ "id": "gateway", "name": "Gateway",
            "baseUrl": "https://gateway.example.test/v1", "protocol": "responses" });
        assert_eq!(
            scratch.edit(json!({ "op": "addProvider", "provider": gateway, "key": KEY })),
            Ok(true)
        );
        assert!(scratch
            .text()
            .contains(&format!("experimental_bearer_token = \"{KEY}\"")));
        let answer = scratch.read();
        assert_eq!(find(&answer, "gateway").expect("gateway")["keySet"], true);
        assert!(!answer.to_string().contains(KEY), "the key leaked");

        // 不给密钥的更新留着原来的密钥。
        let renamed = json!({ "id": "gateway", "name": "Team gateway",
            "baseUrl": "https://gateway.example.test/v1", "protocol": "responses" });
        assert_eq!(
            scratch.edit(json!({ "op": "updateProvider", "provider": renamed })),
            Ok(true)
        );
        assert!(scratch.text().contains(KEY));
        assert_eq!(
            scratch.edit(json!({ "op": "updateProvider", "provider": renamed, "clearKey": true })),
            Ok(true)
        );
        assert!(!scratch.text().contains(BEARER_TOKEN));
        assert_eq!(
            find(&scratch.read(), "gateway").expect("gateway")["keySet"],
            false
        );

        let before = scratch.text();
        let refused = |change: Value| {
            edit(
                &json!({ "agentID": "codex",
                    "file": { "id": CONFIG, "staging": scratch.config(), "exists": true },
                    "change": change }),
                &Places {
                    codex: Some(scratch.0.join("codex")),
                },
            )
            .map(|answer| assert!(!answer.to_string().contains(KEY)))
            .map_err(|error| {
                assert!(!format!("{error:?}").contains(KEY), "the key leaked");
                code(&error)
            })
        };
        let with_variable = json!({ "id": "gateway", "name": "Gateway",
            "keyVariable": "GATEWAY_KEY" });
        assert_eq!(
            refused(json!({ "op": "updateProvider", "provider": with_variable, "key": KEY })),
            Err("codex.providers.keyWithVariable".into())
        );
        assert_eq!(
            refused(json!({ "op": "updateProvider",
                "provider": { "id": "cloud", "name": "Cloud" }, "key": KEY })),
            Err("codex.providers.keyNotAllowed".into())
        );
        assert_eq!(
            refused(json!({ "op": "updateProvider", "provider": renamed,
                "key": KEY, "clearKey": true })),
            Err("codex.configuration.invalidParams".into())
        );
        assert_eq!(
            refused(json!({ "op": "addProvider", "provider":
                { "id": "x", "name": "X" }, "key": "bad\nkey" })),
            Err("codex.configuration.invalidParams".into())
        );
        assert_eq!(
            refused(json!({ "op": "addProvider", "provider":
                { "id": "x", "name": "X" }, "clearKey": true })),
            Err("codex.configuration.invalidParams".into())
        );
        assert_eq!(scratch.text(), before);
    }

    #[test]
    fn every_declared_operation_is_handled() {
        for op in OPERATIONS {
            let change = match op {
                "addProvider" | "updateProvider" => {
                    json!({ "op": op, "provider": { "id": "a", "name": "A" } })
                }
                "removeProvider" | "setProvider" => json!({ "op": op, "id": "a" }),
                "setModel" => {
                    json!({ "op": op, "model": "m", "effort": "low", "speed": "default" })
                }
                "setEffort" => json!({ "op": op, "effort": "low" }),
                "setSpeed" => json!({ "op": op, "speed": "priority" }),
                "setProviderModels" => json!({ "op": op, "id": "a", "models": [{ "id": "m" }] }),
                _ => panic!("{op}"),
            };
            assert!(Change::of(&change).is_ok(), "{op}");
        }
    }

    #[test]
    fn provider_models_write_the_codex_catalog_and_show_on_the_provider() {
        let scratch = Scratch::new();
        scratch
            .edit(json!({
                "op": "addProvider",
                "provider": { "id": "g", "name": "Global", "baseUrl": "https://g.test/v1", "protocol": "responses" }
            }))
            .expect("add");
        let change = json!({
            "op": "setProviderModels",
            "id": "g",
            "models": [{ "id": "m1", "name": "Model One", "contextWindow": 128000 }]
        });
        let before = scratch.text();
        assert_eq!(scratch.edit(change.clone()), Ok(true));
        assert_eq!(scratch.text(), before);
        assert_eq!(scratch.catalog_json()["models"], json!([]));
        let cached = scratch.catalog_json();
        scratch
            .edit(json!({ "op": "setProvider", "id": "g" }))
            .expect("switch");
        assert_eq!(scratch.catalog_json(), cached);
        assert_eq!(scratch.edit(change.clone()), Ok(true));
        assert_eq!(scratch.edit(change), Ok(false));
        assert!(scratch
            .text()
            .contains("model_catalog_json = \"lithe-models.json\""));
        let answer = scratch.read();
        assert_eq!(find(&answer, "g").expect("g")["models"], json!(["m1"]));
        let catalog = scratch.catalog_json();
        assert_eq!(catalog["models"][0]["slug"], "m1");
        assert_eq!(catalog["models"][0]["context_window"], 128000);
        assert_eq!(catalog["providers"]["g"][0]["id"], "m1");
        scratch
            .edit(json!({ "op": "setProviderModels", "id": "g", "models": [] }))
            .expect("empty");
        assert_eq!(find(&scratch.read(), "g").expect("g")["models"], json!([]));
        assert_eq!(scratch.catalog_json()["models"], json!([]));
        assert_eq!(scratch.catalog_json()["providers"]["g"], json!([]));
        assert!(scratch.text().contains(CATALOG_KEY));
        assert_eq!(
            scratch.edit(json!({ "op": "setProvider", "id": "g" })),
            Ok(true)
        );
        assert!(!scratch.text().contains(CATALOG_KEY));
    }

    const TWO_PROVIDERS: &str =
        "model_provider = 'a'\n[model_providers.a]\nname = 'A'\n[model_providers.b]\nname = 'B'\n";

    #[test]
    fn catalog_projects_only_the_current_provider_even_for_shared_ids() {
        let scratch = Scratch::new();
        scratch.write("config.toml", TWO_PROVIDERS);
        // A staging directory is not CODEX_HOME.
        fs::write(scratch.0.join("config.toml"), "model_provider = 'b'\n").unwrap();
        let a = json!({ "op": "setProviderModels", "id": "a", "models": [
            { "id": "shared", "name": "A model", "contextWindow": 1000 }, { "id": "only-a" }
        ] });
        let b = json!({ "op": "setProviderModels", "id": "b", "models": [
            { "id": "shared", "name": "B model", "contextWindow": 2000 }
        ] });
        let switch = |id: &str| scratch.edit(json!({ "op": "setProvider", "id": id }));
        let clear =
            |id: &str| scratch.edit(json!({ "op": "setProviderModels", "id": id, "models": [] }));
        // First activation while already on a: setProvider must attach even
        // when there is no change to model_provider.
        assert_eq!(scratch.edit(a.clone()), Ok(true));
        assert_eq!(scratch.text(), TWO_PROVIDERS);
        let first = scratch.catalog_json()["models"].clone();
        assert_eq!(first.as_array().unwrap().len(), 2);
        assert_eq!(first[0]["display_name"], "A model");
        assert_eq!(first[1]["slug"], "only-a");
        assert_eq!(switch("a"), Ok(true));
        assert!(scratch.text().contains(CATALOG_FILE));
        assert_eq!(switch("a"), Ok(false));
        assert_eq!(scratch.edit(b.clone()), Ok(true));
        assert_eq!(scratch.catalog_json()["models"], first);
        assert_eq!(clear("b"), Ok(true));
        assert_eq!(scratch.catalog_json()["models"], first);
        assert_eq!(scratch.edit(b.clone()), Ok(true));
        assert_eq!(switch("b"), Ok(true));
        assert_eq!(scratch.edit(b.clone()), Ok(true));
        let second = scratch.catalog_json()["models"].clone();
        assert_eq!(second.as_array().unwrap().len(), 1);
        assert_eq!(second[0]["display_name"], "B model");
        assert_eq!(second[0]["context_window"], 2000);
        assert_eq!(second[0]["priority"], 1);
        let snapshot = scratch.read();
        assert_eq!(
            find(&snapshot, "a").unwrap()["models"],
            json!(["shared", "only-a"])
        );
        assert_eq!(find(&snapshot, "b").unwrap()["models"], json!(["shared"]));
        assert_eq!(clear("b"), Ok(true));
        assert_eq!(clear("b"), Ok(false));
        assert_eq!(scratch.catalog_json()["models"], json!([]));
        assert_eq!(switch("b"), Ok(true));
        assert!(!scratch.text().contains(CATALOG_KEY));
        assert_eq!(switch("a"), Ok(true));
        assert_eq!(scratch.edit(a.clone()), Ok(true));
        assert_eq!(scratch.catalog_json()["models"], first);
        assert_eq!(switch("openai"), Ok(true));
        assert!(!scratch.text().contains(CATALOG_KEY));
        assert_eq!(scratch.edit(a), Ok(true));
        assert_eq!(scratch.catalog_json()["models"], json!([]));
    }

    #[test]
    fn adding_the_current_provider_does_not_claim_an_unrelated_catalog() {
        let scratch = Scratch::new();
        scratch.write("config.toml", "model_provider = 'a'\n");
        scratch.write(
            CATALOG_FILE,
            r#"{"providers":{"b":[{"id":"m"}]},"models":[]}"#,
        );
        assert_eq!(
            scratch.edit(json!({ "op": "addProvider", "provider": { "id": "a", "name": "A" } })),
            Ok(true)
        );
        assert!(!scratch.text().contains(CATALOG_KEY));
        assert_eq!(
            scratch.edit(json!({ "op": "setProvider", "id": "a" })),
            Ok(false)
        );
        let empty = json!({ "op": "setProviderModels", "id": "a", "models": [] });
        assert_eq!(scratch.edit(empty.clone()), Ok(true));
        assert_eq!(scratch.edit(empty), Ok(false));
        assert_eq!(scratch.catalog_json()["models"], json!([]));
        assert_eq!(
            scratch.catalog_json()["providers"]["b"],
            json!([{ "id": "m" }])
        );
    }

    #[test]
    fn legacy_mixed_catalog_is_rebuilt_on_replay_without_changing_other_lists() {
        let scratch = Scratch::new();
        scratch.write("config.toml", TWO_PROVIDERS);
        let legacy = json!({
            "providers": { "a": [{ "id": "one" }], "b": [{ "id": "two" }] },
            "models": [{ "slug": "one" }, { "slug": "two" }],
            "other": "keep"
        });
        scratch.write(CATALOG_FILE, &legacy.to_string());
        let replay = json!({ "op": "setProviderModels", "id": "b", "models": [{ "id": "two" }] });
        assert_eq!(scratch.edit(replay.clone()), Ok(true));
        let updated = scratch.catalog_json();
        assert_eq!(updated["providers"], legacy["providers"]);
        assert_eq!(updated["other"], "keep");
        assert_eq!(updated["models"].as_array().unwrap().len(), 1);
        assert_eq!(updated["models"][0]["slug"], "one");
        assert_eq!(scratch.edit(replay.clone()), Ok(false));
        scratch.write("config.toml", "model_provider = [");
        assert_eq!(
            scratch.edit(replay),
            Err("codex.configuration.invalidFile".into())
        );
    }

    #[test]
    fn foreign_catalog_is_not_overwritten_or_reported_as_synced() {
        let scratch = Scratch::new();
        scratch.write("config.toml", TWO_PROVIDERS);
        let activate = json!({ "op": "setProviderModels", "id": "a", "models": [{ "id": "m" }] });
        assert_eq!(scratch.edit(activate.clone()), Ok(true));
        let pointer = "model_catalog_json = 'custom.json' # keep\n";
        scratch.write("config.toml", &format!("{pointer}{TWO_PROVIDERS}"));
        scratch.write("custom.json", "user data");
        let conflict = Err("codex.providers.catalogConflict".into());
        assert!(find(&scratch.read(), "a").unwrap().get("models").is_none());
        assert_eq!(scratch.edit(activate), conflict);
        assert_eq!(
            scratch.edit(json!({ "op": "setProvider", "id": "a" })),
            conflict
        );
        assert_eq!(
            scratch
                .edit(json!({ "op": "updateProvider", "provider": { "id": "a", "name": "New" } })),
            Ok(true)
        );
        assert!(scratch.text().starts_with(pointer));
        assert_eq!(
            scratch.edit(json!({ "op": "setProvider", "id": "b" })),
            Ok(true)
        );
        assert!(scratch.text().starts_with(pointer));
        assert_eq!(
            scratch.edit(json!({ "op": "setProvider", "id": "openai" })),
            Ok(true)
        );
        assert!(scratch.text().starts_with(pointer));
        // Deactivation may still clear our cache; the user's file is unrelated.
        assert_eq!(
            scratch.edit(json!({ "op": "setProviderModels", "id": "a", "models": [] })),
            Ok(true)
        );
        assert!(scratch.text().starts_with(pointer));
        assert_eq!(
            fs::read_to_string(scratch.0.join("codex/custom.json")).unwrap(),
            "user data"
        );
    }

    #[test]
    fn unmanaged_or_invalid_catalog_is_not_adopted() {
        let scratch = Scratch::new();
        scratch.write(
            "config.toml",
            &format!("model_catalog_json = '{CATALOG_FILE}'\n{TWO_PROVIDERS}"),
        );
        for existing in [
            r#"{"models":[{"slug":"user"}]}"#,
            r#"{"providers":{"b":[{"id":"m","contextWindow":18446744073709551615}]},"models":[]}"#,
            r#"{"providers":{"b":[{"id":"m"},{"id":"m"}]},"models":[]}"#,
            "not json",
        ] {
            scratch.write(CATALOG_FILE, existing);
            assert!(scratch
                .edit(json!({ "op": "setProviderModels", "id": "a", "models": [{ "id": "m" }] }))
                .is_err());
            assert!(scratch
                .edit(json!({ "op": "setProvider", "id": "a" }))
                .is_err());
            assert!(scratch
                .edit(json!({ "op": "setProvider", "id": "openai" }))
                .is_err());
            assert!(find(&scratch.read(), "b").unwrap().get("models").is_none());
        }
    }

    #[test]
    fn openai_lists_its_models_with_the_effort_and_speed_in_use() {
        let scratch = Scratch::new();
        scratch.write(
            "config.toml",
            "model = \"gpt-5.5\"\nmodel_reasoning_effort = \"high\"\nservice_tier = \"default\"\n",
        );
        let answer = scratch.read();
        let models = answer["models"].as_array().expect("models");
        assert_eq!(models[0]["id"], "gpt-6.2-sol");
        assert!(models.iter().all(|model| model["provider"] == "openai"));
        assert_eq!(
            answer["effort"],
            json!({ "id": "high", "source": { "layer": "user", "file": "config" } })
        );
        assert_eq!(
            answer["speed"],
            json!({ "id": "default", "source": { "layer": "user", "file": "config" } })
        );
        assert_eq!(
            answer["speeds"][0],
            json!({ "id": "default", "name": "Standard" })
        );
        assert!(answer.get("modelMenu").is_none());

        // 没写推理强度和速度：用所选模型的默认值。
        scratch.write("config.toml", "model = \"gpt-6-sol\"\n");
        let answer = scratch.read();
        assert_eq!(
            answer["effort"],
            json!({ "id": "medium", "source": { "layer": "default" } })
        );
        assert_eq!(
            answer["speed"],
            json!({ "id": "priority", "source": { "layer": "default" } })
        );

        // 没写模型：不知道 Codex 选哪个，也就不知道默认值。
        scratch.write("config.toml", "service_tier = \"priority\"\n");
        let answer = scratch.read();
        assert!(answer.get("effort").is_none());
        assert_eq!(answer["speed"]["id"], "priority");

        // 别的供应商或换了地址的 OpenAI 接口：不列清单，Core 就不限制模型。
        for config in [
            "model = \"glm-5\"\nmodel_provider = \"team\"\nmodel_reasoning_effort = \"low\"\n\n[model_providers.team]\nname = \"Team\"\nbase_url = \"https://gateway.example.test/v1\"\n",
            "model = \"gpt-6-sol\"\nopenai_base_url = \"https://proxy.example.test/v1\"\n",
        ] {
            scratch.write("config.toml", config);
            let answer = scratch.read();
            assert_eq!(answer["models"], json!([]));
            assert!(!answer["efforts"].as_array().expect("efforts").is_empty());
            assert!(answer.get("speed").is_none());
        }
        assert_eq!(
            scratch.read()["model"]["id"],
            "gpt-6-sol",
            "the model in use is still reported"
        );
    }

    #[test]
    fn effort_and_speed_edits_keep_the_rest_of_config_toml() {
        let scratch = Scratch::new();
        scratch.write(
            "config.toml",
            "# 我的 Codex 配置。\nmodel = \"gpt-5.5\" # 平时用的模型\nmodel_reasoning_effort = \"high\" # 想得深一点\n\n[model_providers.team]\nname = \"Team\"\n",
        );
        assert_eq!(
            scratch.edit(json!({ "op": "setEffort", "effort": "xhigh" })),
            Ok(true)
        );
        assert_eq!(
            scratch.edit(json!({ "op": "setEffort", "effort": "xhigh" })),
            Ok(false)
        );
        // 第一次设速度就加上 `service_tier`，放在顶层的键后面。
        assert_eq!(
            scratch.edit(json!({ "op": "setSpeed", "speed": "priority" })),
            Ok(true)
        );
        assert_eq!(
            scratch.text(),
            "# 我的 Codex 配置。\nmodel = \"gpt-5.5\" # 平时用的模型\nmodel_reasoning_effort = \"xhigh\" # 想得深一点\nservice_tier = \"priority\"\n\n[model_providers.team]\nname = \"Team\"\n"
        );
        // 换模型时一起换推理强度和速度。
        assert_eq!(
            scratch.edit(json!({ "op": "setModel", "model": "gpt-6-luna",
                "effort": "max", "speed": "default" })),
            Ok(true)
        );
        assert_eq!(
            scratch.text(),
            "# 我的 Codex 配置。\nmodel = \"gpt-6-luna\" # 平时用的模型\nmodel_reasoning_effort = \"max\" # 想得深一点\nservice_tier = \"default\"\n\n[model_providers.team]\nname = \"Team\"\n"
        );
        // 只换模型：推理强度和速度不动。
        assert_eq!(
            scratch.edit(json!({ "op": "setModel", "model": "gpt-5.5" })),
            Ok(true)
        );
        let answer = scratch.read();
        assert_eq!(answer["effort"]["id"], "max");
        assert_eq!(answer["speed"]["id"], "default");

        let before = scratch.text();
        let refused = |change: Value| {
            edit(
                &json!({ "agentID": "codex",
                    "file": { "id": CONFIG, "staging": scratch.config(), "exists": true },
                    "change": change }),
                &Places {
                    codex: Some(scratch.0.join("codex")),
                },
            )
            .map(|_| ())
            .map_err(|error| code(&error))
        };
        for change in [
            json!({ "op": "setEffort", "effort": "two words" }),
            json!({ "op": "setEffort" }),
            json!({ "op": "setSpeed", "speed": 1 }),
            json!({ "op": "setSpeed", "speed": "fast", "effort": "low" }),
            json!({ "op": "setModel", "model": "gpt-5.5", "effort": "" }),
        ] {
            assert_eq!(
                refused(change.clone()),
                Err("codex.configuration.invalidParams".into()),
                "{change}"
            );
        }
        assert_eq!(scratch.text(), before);
    }
}
