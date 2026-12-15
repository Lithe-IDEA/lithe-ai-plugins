//! Claude Code 的模型与供应商，供 Lithe 的 AI 管理窗口显示和修改。
//!
//! 依据 Claude Code 2.1.333 本机安装的程序和官方文档
//! （<https://code.claude.com/docs/en/env-vars>、`settings` 页）：
//!
//! - 模型：`ANTHROPIC_MODEL` 环境变量优先于 `settings.json` 的 `model`。
//!   `settings.json` 的 `env` 块会在启动时写进进程环境，盖过 shell 里的同名
//!   变量，所以块里的 `ANTHROPIC_MODEL` 就是盖过 `model` 的那个变量。
//! - 供应商：按 `CLAUDE_CODE_USE_BEDROCK`、`CLAUDE_CODE_USE_FOUNDRY`、
//!   `CLAUDE_CODE_USE_ANTHROPIC_AWS`、`CLAUDE_CODE_USE_ANTHROPIC_GOOGLE_CLOUD`、
//!   `CLAUDE_CODE_USE_MANTLE`、`CLAUDE_CODE_USE_VERTEX` 的顺序，第一个取值为
//!   `1`、`true`、`yes`、`on` 的变量决定供应商；都没有时是 Anthropic 自己的
//!   接口（CLI 里叫 `firstParty`），`ANTHROPIC_BASE_URL` 能把它换成别的地址。
//!   各供应商的 ID 和显示名照 CLI 自己的叫法。
//! - 自定义接口：CLI 只认一个 `env.ANTHROPIC_BASE_URL`，没有供应商列表，所以
//!   清单声明 `listKeptBy: "lithe"`：用户保存的供应商列表由 Lithe（Core）
//!   记，密钥由本后端存进宿主的凭据服务（`lithe/host/credentials`，
//!   键名是 `provider:<供应商 ID>`），切换时再写进 `env`。
//!   `env.ANTHROPIC_BASE_URL` 作为 ID 为 `custom` 的供应商回答，`keySet`
//!   是块里有没有非空的 `ANTHROPIC_AUTH_TOKEN` 或 `ANTHROPIC_API_KEY`；请求头名
//!   取自 `ANTHROPIC_CUSTOM_HEADERS` 每行冒号前的部分。
//! - 写入的密钥变量是 `ANTHROPIC_AUTH_TOKEN`（官方文档：值加上 `Bearer `
//!   前缀作为 `Authorization` 请求头）。换到 Lithe 保存的接口时，同时删掉
//!   `ANTHROPIC_API_KEY`（官方文档：作为 `X-Api-Key` 请求头发送），免得别的
//!   密钥发到新接口；原来的值在 Core 改文件前做的备份里。
//! - 没有配置档，供应商没有开关。
//! - 模型清单、推理强度、速度和 `/model` 菜单见 `models.rs`：都在
//!   `settings.json`，修改走 `setModel`、`setEffort`、`setSpeed` 和
//!   `setModelMenu`。
//!
//! `env` 块里只有接口地址变量的值会回答（作为供应商的 `baseUrl`，且必须是
//! 不带凭据的地址），其余变量只给名字，放进 `environmentNames`。账号标签取自
//! `.claude.json` 的 `oauthAccount.emailAddress`（CLI 的状态文件，不是凭据），
//! 只在用 Anthropic 自己的接口、`env` 块里也没有密钥变量或 `apiKeyHelper`
//! 时给出。后端从不打开 `.credentials.json` 或钥匙串里 CLI 的条目，也不读
//! 自己的进程环境：那不是 CLI 运行时的环境。密钥只写不读出：不进回答、错误
//! 和日志，凭据服务里存的只是本插件自己的。

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};

use lithe_plugin_sdk::{Credentials, FunctionError};
use serde_json::{json, Map, Value};

use crate::configuration::{
    check_agent, given_files, indent_of, invalid_file, invalid_params, json_object, json_text,
    name_ok, read_text, refusal, unknown_file, unreadable_file, write_failed, Failure, MAX_FILE,
    MAX_STATE, SETTINGS, STATE,
};
use crate::models::{self, level_id};

pub const READ: &str = "claude.providers.read";
pub const EDIT: &str = "claude.providers.edit";

/// 清单里声明的修改，也是 `edit` 接受的全部修改；测试用它核对清单。
#[cfg(test)]
pub const OPERATIONS: [&str; 9] = [
    "addProvider",
    "updateProvider",
    "removeProvider",
    "setProvider",
    "setModel",
    "setEffort",
    "setSpeed",
    "setModelMenu",
    "setProviderModels",
];

/// `env.ANTHROPIC_BASE_URL` 这个供应商的 ID 和显示名。CLI 不给它起名字，
/// 这里直接用变量名，不需要翻译。Lithe 保存的供应商在用时，Core 会换成
/// 保存的 ID 和名字。
pub(crate) const CUSTOM: &str = "custom";
const CUSTOM_NAME: &str = "ANTHROPIC_BASE_URL";
pub(crate) const FIRST_PARTY: &str = "firstParty";
pub(crate) const BASE_URL: &str = "ANTHROPIC_BASE_URL";
pub(crate) const MODEL: &str = "ANTHROPIC_MODEL";
pub(crate) const CUSTOM_HEADERS: &str = "ANTHROPIC_CUSTOM_HEADERS";
/// Lithe 写入密钥的变量：`Authorization: Bearer <值>`。
pub(crate) const TOKEN: &str = "ANTHROPIC_AUTH_TOKEN";
/// CLI 的另一个密钥变量：`X-Api-Key: <值>`。
pub(crate) const API_KEY: &str = "ANTHROPIC_API_KEY";
const KEY_VARIABLES: [&str; 2] = [TOKEN, API_KEY];
/// 凭据键名的前缀，后面接供应商 ID。
const CREDENTIAL_PREFIX: &str = "provider:";
/// 宿主凭据键名最长 128 字节。
const MAX_CREDENTIAL_KEY: usize = 128;
/// Core 对密钥的限制：1–1024 字节，没有控制字符。
pub(crate) const MAX_KEY_BYTES: usize = 1024;

/// 内置供应商：CLI 里的 ID、显示名、选中它的变量，以及它的接口地址变量
/// （按 CLI 查找的先后）。
pub(crate) const BUILT_IN: [(&str, &str, Option<&str>, &[&str]); 7] = [
    (FIRST_PARTY, "Anthropic", None, &[]),
    (
        "bedrock",
        "Amazon Bedrock",
        Some("CLAUDE_CODE_USE_BEDROCK"),
        &[
            "ANTHROPIC_BEDROCK_BASE_URL",
            "AWS_ENDPOINT_URL_BEDROCK_RUNTIME",
            "AWS_ENDPOINT_URL_BEDROCK",
            "AWS_ENDPOINT_URL",
        ],
    ),
    (
        "foundry",
        "Microsoft Foundry",
        Some("CLAUDE_CODE_USE_FOUNDRY"),
        &["ANTHROPIC_FOUNDRY_BASE_URL"],
    ),
    (
        "anthropicAws",
        "Claude Platform on AWS",
        Some("CLAUDE_CODE_USE_ANTHROPIC_AWS"),
        &["ANTHROPIC_AWS_BASE_URL"],
    ),
    (
        "anthropicGoogleCloud",
        "Claude Platform on Google Cloud",
        Some("CLAUDE_CODE_USE_ANTHROPIC_GOOGLE_CLOUD"),
        &["ANTHROPIC_GOOGLE_CLOUD_BASE_URL"],
    ),
    (
        "mantle",
        "Amazon Bedrock (Mantle)",
        Some("CLAUDE_CODE_USE_MANTLE"),
        &["ANTHROPIC_BEDROCK_MANTLE_BASE_URL"],
    ),
    (
        "vertex",
        "Google Vertex AI",
        Some("CLAUDE_CODE_USE_VERTEX"),
        &["ANTHROPIC_VERTEX_BASE_URL"],
    ),
];

const MAX_NAMES: usize = 64;
const MAX_ID_BYTES: usize = 128;
const MAX_URL_BYTES: usize = 2048;
/// Core 给的菜单最多这么多个模型。
const MAX_MENU: usize = 512;

fn wrong_file() -> FunctionError {
    refusal(
        "claude.providers.wrongFile",
        "Claude Code keeps its model and providers in settings.json, not .claude.json.",
    )
}

fn unsupported_change() -> FunctionError {
    refusal(
        "claude.providers.unsupportedChange",
        "Claude Code does not support this change of its model and providers.",
    )
}

fn cloud_provider_on() -> FunctionError {
    refusal(
        "claude.providers.cloudProviderOn",
        "settings.json turns on a cloud provider, which Claude Code uses before ANTHROPIC_BASE_URL; turn it off first.",
    )
}

fn id_too_long() -> FunctionError {
    refusal(
        "claude.providers.idTooLong",
        "Lithe keeps a key only for a provider ID of at most 119 bytes.",
    )
}

fn credentials_failed() -> FunctionError {
    refusal(
        "claude.providers.credentialsFailed",
        "The provider's key could not be kept in the system's credential store.",
    )
}

// ---------------------------------------------------------------------------
// 本插件自己的凭据。

/// 存密钥的地方：宿主的凭据服务，测试里换成内存。失败只说失败，不带
/// 宿主的消息，免得任何文字跟着密钥走。
pub trait KeyStore {
    fn get(&self, key: &str) -> Result<Option<String>, ()>;
    fn set(&self, key: &str, secret: &str) -> Result<(), ()>;
    fn delete(&self, key: &str) -> Result<(), ()>;
}

impl KeyStore for Credentials {
    fn get(&self, key: &str) -> Result<Option<String>, ()> {
        Credentials::get(self, key).map_err(drop)
    }

    fn set(&self, key: &str, secret: &str) -> Result<(), ()> {
        Credentials::set(self, key, secret).map_err(drop)
    }

    fn delete(&self, key: &str) -> Result<(), ()> {
        Credentials::delete(self, key).map_err(drop)
    }
}

/// 供应商密钥的凭据键名：`provider:<ID>`。ID 只有 ASCII 字母、数字、`-`、
/// `_`、`.`，都是凭据键名允许的字符；键名最长 128 字节，所以 ID 最长 119。
pub(crate) fn credential_key(id: &str) -> Result<String, FunctionError> {
    let key = format!("{CREDENTIAL_PREFIX}{id}");
    if key.len() > MAX_CREDENTIAL_KEY {
        return Err(id_too_long());
    }
    Ok(key)
}

// ---------------------------------------------------------------------------
// Core 对回答的检查，照抄过来：回答里的每一项都要先过这些检查。

/// 供应商 ID 或请求头名：1–128 字节的 ASCII 字母、数字、`-`、`_`、`.`。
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

/// CLI 判断开关变量的方式。
pub(crate) fn truthy(value: &Value) -> bool {
    match value {
        Value::Bool(on) => *on,
        Value::String(text) => {
            ["1", "true", "yes", "on"].contains(&text.trim().to_ascii_lowercase().as_str())
        }
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0),
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// 读取。

/// 读 `settings.json`；CLI 会跳过解析不了的设置文件，这里也当它是空的。
/// 第二项是它能否修改。
pub(crate) fn settings(
    file: Option<&crate::configuration::Given>,
) -> Result<(Map<String, Value>, bool), FunctionError> {
    let Some(file) = file else {
        return Ok((Map::new(), false));
    };
    if !file.exists {
        return Ok((Map::new(), true));
    }
    match read_text(&file.path, MAX_FILE) {
        Ok(text) => Ok(json_object(text.as_deref().unwrap_or_default())
            .map_or((Map::new(), false), |root| (root, true))),
        Err(Failure::Invalid) => Ok((Map::new(), false)),
        Err(Failure::TooLarge | Failure::Unreadable) => Err(unreadable_file()),
    }
}

/// `.claude.json` 的内容，只读：没有这个文件时是空的；读不了或不是 JSON
/// 对象时是 `None`，账号和额外模型就不给，不让整个读取失败。
fn state(file: Option<&crate::configuration::Given>) -> Option<Map<String, Value>> {
    let Some(file) = file.filter(|file| file.exists) else {
        return Some(Map::new());
    };
    json_object(&read_text(&file.path, MAX_STATE).ok()??)
}

/// `.claude.json` 里登录账号的邮箱。
fn account_label(state: &Map<String, Value>) -> Option<String> {
    state
        .get("oauthAccount")?
        .get("emailAddress")?
        .as_str()
        .filter(|label| name_ok(label))
        .map(str::to_string)
}

/// `env` 块里的非空字符串变量。
pub(crate) fn variable<'a>(env: &'a Map<String, Value>, name: &str) -> Option<&'a str> {
    env.get(name)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
}

/// 用的是不是 Anthropic 自己的接口：没有打开云服务商，也没有用
/// `ANTHROPIC_BASE_URL` 换地址。
fn first_party(env: &Map<String, Value>) -> bool {
    !BUILT_IN
        .iter()
        .filter_map(|(.., switch, _)| *switch)
        .any(|switch| env.get(switch).is_some_and(truthy))
        && variable(env, BASE_URL).is_none()
}

/// CLI 在用的模型：`env` 块里的 `ANTHROPIC_MODEL`，否则 `model`。
fn current_model(settings: &Map<String, Value>) -> Option<String> {
    let env = settings.get("env").and_then(Value::as_object);
    env.and_then(|env| variable(env, MODEL))
        .or_else(|| settings.get("model").and_then(Value::as_str))
        .map(str::to_string)
}

/// `env` 块里有没有密钥：任一密钥变量非空。只看有无，不取值。
fn key_set(env: &Map<String, Value>) -> bool {
    KEY_VARIABLES
        .iter()
        .any(|name| variable(env, name).is_some())
}

/// 回答 `{agentID, files: [{id, path, exists}]}`：`settings.json` 里的模型和
/// 供应商，另外答出这次从 `.claude.json` 读到的额外模型（读不到
/// `.claude.json` 时是 `None`）。
fn read_with_extras(params: &Value) -> Result<(Value, Option<Vec<models::Extra>>), FunctionError> {
    check_agent(params)?;
    let (state_file, settings_file) = given_files(params)?;
    let (settings, editable) = settings(settings_file.as_ref())?;
    let state = state(state_file.as_ref());
    let extras = state.as_ref().map(models::extras);
    let env = settings
        .get("env")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let from_env =
        |name: &str| json!({ "layer": "environment", "variable": name, "file": SETTINGS });
    // 作为地址回答了值的变量，不再放进 `environmentNames`。
    let mut shown = Vec::new();

    let model = match variable(&env, MODEL) {
        Some(model) => name_ok(model).then(|| json!({ "id": model, "source": from_env(MODEL) })),
        None => settings
            .get("model")
            .and_then(Value::as_str)
            .filter(|model| name_ok(model))
            .map(|model| json!({ "id": model, "source": { "layer": "user", "file": SETTINGS } })),
    };

    let mut providers = Vec::new();
    let mut current = None;
    for (id, name, switch, urls) in BUILT_IN {
        let mut provider = json!({ "id": id, "name": name, "builtIn": true,
            "source": { "layer": "default" } });
        if let Some((variable, url)) = urls
            .iter()
            .find_map(|variable| variable_value(&env, variable))
            .filter(|(_, url)| endpoint(url))
        {
            provider["baseUrl"] = url.into();
            shown.push(variable);
        }
        providers.push(provider);
        if let Some(switch) = switch {
            if current.is_none() && env.get(switch).is_some_and(truthy) {
                current = Some(json!({ "id": id, "source": from_env(switch) }));
            }
        }
    }
    if let Some(url) = variable(&env, BASE_URL) {
        // setProvider directly edits this settings.json field. Reporting an
        // environment override would prevent Core from switching away again.
        let source = json!({ "layer": "user", "file": SETTINGS });
        let mut provider = json!({ "id": CUSTOM, "name": CUSTOM_NAME, "builtIn": false,
            "keySet": key_set(&env), "source": source });
        if endpoint(url) {
            provider["baseUrl"] = url.into();
            shown.push(BASE_URL);
        }
        let headers = header_names(variable(&env, CUSTOM_HEADERS).unwrap_or_default());
        if !headers.is_empty() {
            provider["headerNames"] = headers.into();
        }
        if current.is_none() {
            current = Some(json!({ "id": CUSTOM, "source": source }));
            // 在用的自定义接口配的就是 CLI 当前的模型；Lithe 保存的供应商
            // 在用时据此显示它的模型。
            if let Some(model) = &model {
                provider["model"] = model["id"].clone();
            }
        }
        providers.push(provider);
    }
    let current =
        current.unwrap_or_else(|| json!({ "id": FIRST_PARTY, "source": { "layer": "default" } }));
    if let Some(provider) = providers.iter_mut().find(|row| row["id"] == current["id"]) {
        provider["models"] = models::provider_menu(&settings).into();
    }
    let first_party = first_party(&env);
    let model_id = model
        .as_ref()
        .and_then(|model| model["id"].as_str())
        .map(str::to_string);

    let mut answer = Map::new();
    answer.insert("format".into(), "litheAgentProviders".into());
    answer.insert("version".into(), 0.into());
    if let Some(model) = model {
        answer.insert("model".into(), model);
    }
    // 只有用自己的接口、也没在设置里配别的密钥时，登录的账号才是在用的那个。
    let signed_in = current["id"] == FIRST_PARTY
        && !KEY_VARIABLES.iter().any(|key| env.contains_key(*key))
        && !settings.contains_key("apiKeyHelper");
    answer.insert("provider".into(), current);
    answer.insert("providers".into(), providers.into());
    // 预设只有协议预设，不列厂商或中转站。Claude Code 只说 Anthropic Messages，
    // 也不给协议起名字，所以只有这一个，不带协议、地址：由用户填端点，密钥
    // 存进本插件的凭据（`listKeptBy: "lithe"` 的供应商不带密钥变量）。`wire`
    // 是 Lithe 的基础协议名，Lithe 全局供应商清单里说这个协议的供应商据此
    // 出现在本插件的模型选择里。
    answer.insert(
        "presets".into(),
        json!([{
            "id": "anthropic-messages",
            "name": "Anthropic Messages",
            "wire": "anthropicMessages",
        }]),
    );
    answer.insert("profiles".into(), json!([]));
    if signed_in {
        if let Some(label) = state.as_ref().and_then(account_label) {
            answer.insert("account".into(), json!({ "label": label }));
        }
    }
    let names: Vec<&str> = env
        .keys()
        .map(String::as_str)
        .filter(|name| environment_name(name) && !shown.contains(name))
        .take(MAX_NAMES)
        .collect();
    answer.insert("environmentNames".into(), names.into());
    let listed = models::listed(
        &settings,
        extras.as_deref().unwrap_or_default(),
        first_party,
    );
    answer.insert("modelMenu".into(), models::menu(&settings, &listed).into());
    answer.insert("models".into(), listed.into());
    answer.insert("efforts".into(), models::efforts().into());
    answer.insert("speeds".into(), models::speeds().into());
    if let Some(effort) = models::effort(
        &settings,
        &env,
        model_id.as_deref(),
        first_party,
        state.as_ref(),
    ) {
        answer.insert("effort".into(), effort);
    }
    answer.insert("speed".into(), models::speed(&settings, &env));
    let mut targets = Map::new();
    if editable {
        for kind in ["providers", "model", "provider", "modelMenu"] {
            targets.insert(kind.into(), SETTINGS.into());
        }
    }
    answer.insert("targets".into(), Value::Object(targets));
    Ok((Value::Object(answer), extras))
}

/// 模型与供应商的两个函数，带着最近一次读取时 `.claude.json` 里的额外模型。
///
/// `edit` 只拿到要改的 `settings.json`，`setModelMenu` 却要知道有没有藏着的
/// 额外模型，才能判断能不能撤掉 `replaceBuiltInOptions`。契约规定 Core 每次
/// 修改前先调 `read`（`apply` 的第 3 步，`setModelMenu` 前也先读 agent），
/// 所以记下最近一次读到的那份。只在内存里，不写磁盘；后端重启后还没读过时
/// 不知道，`set_menu` 就不撤掉替换。
#[derive(Default)]
pub struct Providers {
    extras: Mutex<Option<Vec<models::Extra>>>,
}

impl Providers {
    pub fn read(&self, params: &Value) -> Result<Value, FunctionError> {
        let (answer, extras) = read_with_extras(params)?;
        *self.extras.lock().unwrap_or_else(PoisonError::into_inner) = extras;
        Ok(answer)
    }

    pub fn edit(&self, params: &Value, keys: &dyn KeyStore) -> Result<Value, FunctionError> {
        let extras = self
            .extras
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        edit(params, keys, extras.as_deref())
    }
}

fn variable_value<'a>(
    env: &'a Map<String, Value>,
    name: &'static str,
) -> Option<(&'static str, &'a str)> {
    variable(env, name).map(|value| (name, value))
}

/// `ANTHROPIC_CUSTOM_HEADERS` 里的请求头名：每行 `名字: 值`，只取名字。
fn header_names(text: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for line in text.lines() {
        let Some((name, _)) = line.split_once(':') else {
            continue;
        };
        let name = name.trim();
        if names.len() < MAX_NAMES && provider_id(name) && !names.iter().any(|n| n == name) {
            names.push(name.to_string());
        }
    }
    names
}

// ---------------------------------------------------------------------------
// 修改。

/// Lithe 保存的供应商，修改里给出的样子：`{id, name, baseUrl, protocol?,
/// model?}`。Claude Code 只有一种协议，`protocol` 不写进配置。
struct Saved {
    id: String,
    base_url: String,
    model: Option<String>,
    models: Option<Vec<String>>,
}

impl Saved {
    fn of(provider: &Value) -> Result<Self, FunctionError> {
        let object = provider.as_object().ok_or_else(invalid_params)?;
        if object.keys().any(|key| {
            !["id", "name", "baseUrl", "protocol", "model", "models"].contains(&key.as_str())
        }) {
            return Err(invalid_params());
        }
        let text = |key: &str, valid: fn(&str) -> bool| {
            provider[key]
                .as_str()
                .filter(|text| valid(text))
                .map(str::to_string)
        };
        let id = text("id", provider_id).ok_or_else(invalid_params)?;
        text("name", name_ok).ok_or_else(invalid_params)?;
        let base_url = text("baseUrl", endpoint).ok_or_else(invalid_params)?;
        if !matches!(provider["protocol"], Value::Null | Value::String(_)) {
            return Err(invalid_params());
        }
        let model = match &provider["model"] {
            Value::Null => None,
            _ => Some(text("model", name_ok).ok_or_else(invalid_params)?),
        };
        let models = match &provider["models"] {
            Value::Null => None,
            Value::Array(items) => {
                if items.len() > 512 {
                    return Err(invalid_params());
                }
                let mut seen = BTreeSet::new();
                let mut models = Vec::new();
                for item in items {
                    let model = item
                        .as_str()
                        .filter(|model| name_ok(model))
                        .ok_or_else(invalid_params)?;
                    if !seen.insert(model) {
                        return Err(invalid_params());
                    }
                    models.push(model.to_string());
                }
                Some(models)
            }
            _ => return Err(invalid_params()),
        };
        Ok(Self {
            id,
            base_url,
            model,
            models,
        })
    }
}

/// 密钥怎么变。`Set` 里的值只在内存里，`Debug` 也不打印它。
enum Key {
    Keep,
    Set(String),
    Clear,
}

enum Change {
    Add {
        id: String,
        key: Option<String>,
    },
    Update {
        provider: Saved,
        key: Key,
        /// 这个供应商正在用：同时写进配置。
        active: bool,
    },
    Remove(String),
    /// 换到 Lithe 保存的供应商。
    UseSaved(Saved),
    /// 换到 CLI 内置的供应商，或配置里原有的自定义接口。
    UseOther(String),
    /// 换模型，可以同时换推理强度和速度。
    Model {
        model: String,
        effort: Option<String>,
        speed: Option<String>,
    },
    Effort(String),
    Speed(String),
    /// CLI 的 `/model` 菜单只显示这些模型。
    Menu(Vec<String>),
    /// 全局供应商的模型清单，写成 `/model` 菜单的 Lithe 行。
    ProviderModels(Vec<String>),
}

impl Change {
    fn of(change: &Value) -> Result<Self, FunctionError> {
        let object = change.as_object().ok_or_else(invalid_params)?;
        let only = |keys: &[&str]| {
            if object
                .keys()
                .all(|key| key == "op" || keys.contains(&key.as_str()))
            {
                Ok(())
            } else {
                Err(invalid_params())
            }
        };
        let key = || match &change["key"] {
            Value::Null => Ok(None),
            Value::String(key)
                if !key.is_empty()
                    && key.len() <= MAX_KEY_BYTES
                    && !key.chars().any(char::is_control) =>
            {
                Ok(Some(key.clone()))
            }
            _ => Err(invalid_params()),
        };
        let flag = |name: &str| match &change[name] {
            Value::Null => Ok(false),
            Value::Bool(on) => Ok(*on),
            _ => Err(invalid_params()),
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
        match change["op"].as_str() {
            Some("addProvider") => {
                only(&["provider", "key"])?;
                let provider = Saved::of(&change["provider"])?;
                Ok(Self::Add {
                    id: provider.id,
                    key: key()?,
                })
            }
            Some("updateProvider") => {
                only(&["provider", "key", "clearKey", "active"])?;
                let key = match (key()?, flag("clearKey")?) {
                    (Some(_), true) => return Err(invalid_params()),
                    (Some(key), false) => Key::Set(key),
                    (None, true) => Key::Clear,
                    (None, false) => Key::Keep,
                };
                Ok(Self::Update {
                    provider: Saved::of(&change["provider"])?,
                    key,
                    active: flag("active")?,
                })
            }
            Some("removeProvider") => {
                only(&["id"])?;
                id().map(Self::Remove)
            }
            Some("setProvider") => {
                only(&["id", "provider"])?;
                let id = id()?;
                if change["provider"].is_null() {
                    return Ok(Self::UseOther(id));
                }
                let provider = Saved::of(&change["provider"])?;
                if provider.id != id {
                    return Err(invalid_params());
                }
                Ok(Self::UseSaved(provider))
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
            Some("setProviderModels") => {
                only(&["id", "models"])?;
                let _ = id()?;
                let items = change["models"].as_array().ok_or_else(invalid_params)?;
                if items.len() > 512 {
                    return Err(invalid_params());
                }
                let mut seen = BTreeSet::new();
                let mut models = Vec::new();
                for item in items {
                    let id = item
                        .get("id")
                        .and_then(Value::as_str)
                        .filter(|id| name_ok(id))
                        .ok_or_else(invalid_params)?;
                    if !seen.insert(id) {
                        return Err(invalid_params());
                    }
                    models.push(id.to_string());
                }
                Ok(Self::ProviderModels(models))
            }
            Some("setModelMenu") => {
                only(&["models"])?;
                let ids = change["models"].as_array().ok_or_else(invalid_params)?;
                let mut models: Vec<String> = Vec::new();
                for id in ids {
                    let id = id
                        .as_str()
                        .filter(|id| name_ok(id))
                        .ok_or_else(invalid_params)?;
                    if models.iter().any(|known| known == id) || models.len() >= MAX_MENU {
                        return Err(invalid_params());
                    }
                    models.push(id.to_string());
                }
                Ok(Self::Menu(models))
            }
            Some("setProviderEnabled" | "setProfile") => Err(unsupported_change()),
            _ => Err(invalid_params()),
        }
    }
}

/// 回答 `{agentID, file: {id, staging, exists}, change}`：改暂存副本和本插件
/// 存的密钥，已经是要的样子时不动文件。`extras` 见 `Providers`。
fn edit(
    params: &Value,
    keys: &dyn KeyStore,
    extras: Option<&[models::Extra]>,
) -> Result<Value, FunctionError> {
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
        SETTINGS => {}
        STATE => return Err(wrong_file()),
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
    let mut root = json_object(&text).ok_or_else(invalid_file)?;
    let before = root.clone();

    // 先算出文件改成什么样，再动凭据，最后写文件；写文件失败时把凭据
    // 改回去，整个修改要么都成，要么都不成。
    let stored = match &change {
        Change::Add { id, key } => {
            if let Some(key) = key {
                put_key(keys, &credential_key(id)?, Some(key))?;
            }
            return answer(false);
        }
        Change::Remove(id) => {
            put_key(keys, &credential_key(id)?, None)?;
            return answer(false);
        }
        Change::Update {
            provider,
            key,
            active,
        } => {
            let name = credential_key(&provider.id)?;
            if *active {
                let env = env_mut(&mut root)?;
                set_text(env, BASE_URL, &provider.base_url);
                match key {
                    Key::Set(key) => write_key(env, Some(key)),
                    Key::Clear => write_key(env, None),
                    Key::Keep => {}
                }
                // 同步时 Core 可能带着保存时的模型。只在新建配置且显式
                // 指定了菜单中的模型时初始化，不覆盖用户当前的选择。
                if let Some(models) = &provider.models {
                    models::set_provider_menu(&mut root, models)?;
                    if !exists {
                        if let Some(model) =
                            provider.model.as_ref().filter(|id| models.contains(id))
                        {
                            write_model(&mut root, model)?;
                        }
                    }
                }
            }
            match key {
                Key::Keep => None,
                Key::Set(key) => Some(swap_key(keys, &name, Some(key))?),
                Key::Clear => Some(swap_key(keys, &name, None)?),
            }
            .map(|old| (name, old))
        }
        Change::UseSaved(provider) => {
            let env = env_mut(&mut root)?;
            if BUILT_IN
                .iter()
                .filter_map(|(.., switch, _)| *switch)
                .any(|switch| env.get(switch).is_some_and(truthy))
            {
                return Err(cloud_provider_on());
            }
            // 没存密钥也照样换过去，读回来 `keySet` 是 false，不算错。
            let key = keys
                .get(&credential_key(&provider.id)?)
                .map_err(|()| credentials_failed())?;
            set_text(env, BASE_URL, &provider.base_url);
            write_key(env, key.as_deref());
            if let Some(model) = &provider.model {
                write_model(&mut root, model)?;
            }
            models::set_provider_menu(&mut root, provider.models.as_deref().unwrap_or(&[]))?;
            None
        }
        Change::UseOther(id) => {
            match id.as_str() {
                // 回到 Anthropic 自己的接口：只删 Lithe 写的地址和密钥变量。
                FIRST_PARTY => {
                    if let Some(env) = root.get_mut("env").and_then(Value::as_object_mut) {
                        env.shift_remove(BASE_URL);
                        env.shift_remove(TOKEN);
                    }
                    models::set_provider_menu(&mut root, &[])?;
                }
                // 配置里原有的自定义接口本来就在用，没什么可写。
                CUSTOM => {}
                // 云服务商由它们自己的开关变量选中，这里不替用户打开。
                _ => return Err(unsupported_change()),
            }
            None
        }
        Change::Model {
            model,
            effort,
            speed,
        } => {
            // `env` 块里有 `ANTHROPIC_MODEL` 时模型来自环境，Core 不会叫这里改。
            set_text(&mut root, "model", model);
            let first_party = first_party(&env_of(&root));
            if let Some(effort) = effort {
                models::set_effort(&mut root, Some(model), first_party, effort)?;
            }
            if let Some(speed) = speed {
                models::set_speed(&mut root, speed)?;
            }
            None
        }
        Change::Effort(effort) => {
            let first_party = first_party(&env_of(&root));
            let model = current_model(&root);
            models::set_effort(&mut root, model.as_deref(), first_party, effort)?;
            None
        }
        Change::Speed(speed) => {
            models::set_speed(&mut root, speed)?;
            None
        }
        Change::Menu(shown) => {
            let first_party = first_party(&env_of(&root));
            models::set_menu(&mut root, extras, first_party, shown)?;
            None
        }
        Change::ProviderModels(models) => {
            models::set_provider_menu(&mut root, models)?;
            None
        }
    };

    let changed = root != before;
    if changed {
        let line_break = text.trim().is_empty() || text.ends_with('\n');
        let written = json_text(root, &indent_of(&text), line_break)
            .and_then(|written| std::fs::write(&staging, written).map_err(|_| write_failed()));
        if let Err(error) = written {
            if let Some((name, old)) = stored {
                // 改回去也失败时，报的仍是写文件失败：用户要看的是这一次
                // 没改成。
                let _ = put_key(keys, &name, old.as_deref());
            }
            return Err(error);
        }
    }
    answer(changed)
}

fn answer(changed: bool) -> Result<Value, FunctionError> {
    Ok(json!({ "format": "litheAgentProvidersEdit", "version": 0, "changed": changed }))
}

/// 存或删一个密钥。
fn put_key(keys: &dyn KeyStore, name: &str, key: Option<&str>) -> Result<(), FunctionError> {
    match key {
        Some(key) => keys.set(name, key),
        None => keys.delete(name),
    }
    .map_err(|()| credentials_failed())
}

/// 存或删一个密钥，答出原来的值，好在后面失败时改回去。
fn swap_key(
    keys: &dyn KeyStore,
    name: &str,
    key: Option<&str>,
) -> Result<Option<String>, FunctionError> {
    let old = keys.get(name).map_err(|()| credentials_failed())?;
    put_key(keys, name, key)?;
    Ok(old)
}

/// `env` 块的一份拷贝，没有时是空的。
fn env_of(root: &Map<String, Value>) -> Map<String, Value> {
    root.get("env")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default()
}

/// `env` 块，没有就加一个。
fn env_mut(root: &mut Map<String, Value>) -> Result<&mut Map<String, Value>, FunctionError> {
    root.entry("env")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(invalid_file)
}

/// 把 `key` 设成 `value`；已有的键留在原来的位置。
fn set_text(map: &mut Map<String, Value>, key: &str, value: &str) {
    if map.get(key).and_then(Value::as_str) != Some(value) {
        map.insert(key.into(), value.into());
    }
}

/// 写密钥：有就写进 `ANTHROPIC_AUTH_TOKEN`，没有就删掉它；两种情况都删掉
/// `ANTHROPIC_API_KEY`，不让别的密钥发到这个接口。
fn write_key(env: &mut Map<String, Value>, key: Option<&str>) {
    env.shift_remove(API_KEY);
    match key {
        Some(key) => set_text(env, TOKEN, key),
        None => {
            env.shift_remove(TOKEN);
        }
    }
}

/// 写模型，写在 CLI 实际读的地方：`env` 块里有 `ANTHROPIC_MODEL` 时写它，
/// 否则写 `model`。
fn write_model(root: &mut Map<String, Value>, model: &str) -> Result<(), FunctionError> {
    let in_env = root
        .get("env")
        .and_then(Value::as_object)
        .is_some_and(|env| variable(env, MODEL).is_some());
    if in_env {
        set_text(env_mut(root)?, MODEL, model);
    } else {
        set_text(root, "model", model);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::{BTreeMap, BTreeSet};
    use std::fs;
    use std::path::Path;
    use std::sync::atomic::{AtomicU32, Ordering};

    /// 合成的密钥，绝不是真的；它不能出现在任何回答、错误或文件之外的地方。
    const KEY: &str = "test-key-not-real";

    /// 内存里的凭据服务；`broken` 时每个请求都失败。
    #[derive(Default)]
    struct Memory {
        keys: RefCell<BTreeMap<String, String>>,
        broken: bool,
    }

    impl KeyStore for Memory {
        fn get(&self, key: &str) -> Result<Option<String>, ()> {
            if self.broken {
                return Err(());
            }
            Ok(self.keys.borrow().get(key).cloned())
        }

        fn set(&self, key: &str, secret: &str) -> Result<(), ()> {
            if self.broken {
                return Err(());
            }
            self.keys.borrow_mut().insert(key.into(), secret.into());
            Ok(())
        }

        fn delete(&self, key: &str) -> Result<(), ()> {
            if self.broken {
                return Err(());
            }
            self.keys.borrow_mut().remove(key);
            Ok(())
        }
    }

    /// 一个测试独用的目录，测试结束就删掉；带着它自己的两个函数，记的
    /// 额外模型不和别的测试共用。
    struct Scratch(PathBuf, Memory, Providers);

    impl Scratch {
        fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let dir = std::env::temp_dir().join(format!(
                "lithe-claude-providers-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(dir.join(".claude")).expect("scratch");
            Self(dir, Memory::default(), Providers::default())
        }

        fn settings(&self) -> PathBuf {
            self.0.join(".claude/settings.json")
        }

        fn state(&self) -> PathBuf {
            self.0.join(".claude.json")
        }

        fn text(&self) -> String {
            fs::read_to_string(self.settings()).expect("read")
        }

        fn files(&self) -> Value {
            json!({ "agentID": "claude", "files": [
                { "id": STATE, "path": self.state(), "exists": self.state().exists() },
                { "id": SETTINGS, "path": self.settings(), "exists": self.settings().exists() },
            ] })
        }

        fn read(&self) -> Value {
            let answer = self
                .2
                .read(&self.files())
                .unwrap_or_else(|error| panic!("{}", code(&error)));
            check_snapshot(&answer);
            assert!(!answer.to_string().contains(KEY), "the key leaked");
            answer
        }

        /// 像 Core 那样，先读一遍再改。
        fn call(&self, change: &Value, keys: &dyn KeyStore) -> Result<bool, String> {
            let _ = self.2.read(&self.files());
            self.2
                .edit(
                    &json!({ "agentID": "claude",
                "file": { "id": SETTINGS, "staging": self.settings(),
                          "exists": self.settings().exists() },
                "change": change }),
                    keys,
                )
                .map(|answer| {
                    assert_eq!(answer["format"], "litheAgentProvidersEdit");
                    assert!(!answer.to_string().contains(KEY));
                    answer["changed"] == true
                })
                .map_err(|error| {
                    assert!(!format!("{error:?}").contains(KEY), "the key leaked");
                    code(&error)
                })
        }

        /// 像 Core 那样改：先改暂存副本（这里就是文件本身），再读回来看
        /// 修改是否显示出来。
        fn edit(&self, change: Value) -> Result<bool, String> {
            let changed = self.call(&change, &self.1)?;
            let answer = self.read();
            assert!(shows(&change, &answer), "{} does not show", change["op"]);
            Ok(changed)
        }

        fn stored(&self, id: &str) -> Option<String> {
            self.1.keys.borrow().get(&format!("provider:{id}")).cloned()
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
            .find(|part| part.starts_with("claude."))
            .unwrap_or(&text)
            .to_string()
    }

    fn custom(answer: &Value) -> Option<&Value> {
        answer["providers"]
            .as_array()
            .expect("providers")
            .iter()
            .find(|provider| provider["id"] == CUSTOM)
    }

    /// Core `ProviderChange::shows_in` 在 Lithe 记列表时的规则：保存的供应商
    /// 在用，就是在用的自定义接口有它的地址；密钥看 `keySet`。
    fn shows(change: &Value, answer: &Value) -> bool {
        let in_use = |base_url: &Value| {
            answer["provider"]["id"] == CUSTOM
                && custom(answer).is_some_and(|found| found["baseUrl"] == *base_url)
        };
        match change["op"].as_str().expect("op") {
            "addProvider" | "removeProvider" => true,
            "updateProvider" => {
                in_use(&change["provider"]["baseUrl"])
                    && custom(answer).is_some_and(|found| {
                        (change["key"].is_null() || found["keySet"] == true)
                            && (change["clearKey"] != true || found["keySet"] == false)
                    })
            }
            "setProvider" if !change["provider"].is_null() => {
                in_use(&change["provider"]["baseUrl"])
            }
            "setProvider" => answer["provider"]["id"] == change["id"],
            "setModel" => {
                answer["model"]["id"] == change["model"]
                    && (change["effort"].is_null() || answer["effort"]["id"] == change["effort"])
                    && (change["speed"].is_null() || answer["speed"]["id"] == change["speed"])
            }
            "setEffort" => answer["effort"]["id"] == change["effort"],
            "setSpeed" => answer["speed"]["id"] == change["speed"],
            "setModelMenu" => {
                let set = |value: &Value| -> BTreeSet<String> {
                    value
                        .as_array()
                        .expect("models")
                        .iter()
                        .map(|id| id.as_str().expect("id").to_string())
                        .collect()
                };
                set(&answer["modelMenu"]) == set(&change["models"])
            }
            op => panic!("{op}"),
        }
    }

    /// Core `ProvidersSnapshot::check` 的主要规则。
    fn check_snapshot(answer: &Value) {
        let files = [STATE, SETTINGS];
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
            if let Some(variable) = source["variable"].as_str() {
                assert!(environment_name(variable));
            }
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
        // Core 对预设的规则里本插件会用到的：ID 合供应商 ID 规则且不重复、有
        // 名字；`listKeptBy: "lithe"` 的预设不带密钥变量。
        let mut preset_ids = std::collections::BTreeSet::new();
        for preset in answer["presets"].as_array().map_or(&[][..], Vec::as_slice) {
            known(
                preset,
                &["id", "name", "baseUrl", "model", "keysUrl", "kind", "wire"],
            );
            assert_eq!(preset["wire"], "anthropicMessages");
            let id = preset["id"].as_str().expect("id");
            assert!(provider_id(id) && preset_ids.insert(id.to_string()), "{id}");
            assert!(name_ok(preset["name"].as_str().expect("name")));
        }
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
        if !answer["account"].is_null() {
            known(&answer["account"], &["label"]);
            assert!(name_ok(answer["account"]["label"].as_str().expect("label")));
        }
        let mut ids = BTreeSet::new();
        for provider in answer["providers"].as_array().expect("providers") {
            known(
                provider,
                &[
                    "id",
                    "name",
                    "baseUrl",
                    "protocol",
                    "keyVariable",
                    "keySet",
                    "model",
                    "models",
                    "headerNames",
                    "queryParameterNames",
                    "enabled",
                    "builtIn",
                    "source",
                ],
            );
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
            if let Some(model) = provider["model"].as_str() {
                assert!(name_ok(model));
            }
            if answer["provider"]["id"] == id {
                let models = provider["models"].as_array().expect("provider models");
                let mut seen = BTreeSet::new();
                assert!(models.len() <= MAX_MENU);
                for model in models {
                    let model = model.as_str().expect("model ID");
                    assert!(name_ok(model) && seen.insert(model));
                }
            }
            for name in provider["headerNames"].as_array().into_iter().flatten() {
                assert!(provider_id(name.as_str().expect("name")));
            }
            source(&provider["source"]);
        }
        let names = answer["environmentNames"].as_array().expect("names");
        assert!(names.len() <= MAX_NAMES);
        let mut seen = BTreeSet::new();
        for name in names {
            let name = name.as_str().expect("name");
            assert!(environment_name(name) && seen.insert(name.to_string()));
        }
        check_models(answer, &ids);
        known(
            &answer["targets"],
            &["providers", "model", "provider", "profile", "modelMenu"],
        );
        for (_, file) in answer["targets"].as_object().expect("targets") {
            assert!(files.contains(&file.as_str().expect("file")));
        }
    }

    /// Core `ProvidersSnapshot::check_models`：推理强度和速度的 ID 合乎规则、
    /// 不重复，每个模型用的都是提供的，默认值在其中，上下文窗口和说明在
    /// 界限内，供应商是列出的，菜单里只有列出的模型。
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
            if let Some(name) = model["name"].as_str() {
                assert!(name_ok(name));
            }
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
        let mut shown = BTreeSet::new();
        for id in answer["modelMenu"].as_array().into_iter().flatten() {
            let id = id.as_str().expect("id");
            assert!(ids.contains(id) && shown.insert(id), "{id}");
        }
    }

    fn find<'a>(answer: &'a Value, id: &str) -> &'a Value {
        answer["providers"]
            .as_array()
            .expect("providers")
            .iter()
            .find(|provider| provider["id"] == id)
            .unwrap_or_else(|| panic!("no {id}"))
    }

    fn gateway() -> Value {
        json!({ "id": "gateway", "name": "Team gateway",
            "baseUrl": "https://gateway.example.test/anthropic", "model": "glm-5" })
    }

    const STATE_JSON: &str = r#"{"oauthAccount":{"emailAddress":"someone@example.test","accountUuid":"synthetic-uuid"},"projects":{}}"#;

    #[test]
    fn activated_global_models_are_written_into_the_model_picker() {
        let scratch = Scratch::new();
        fs::write(scratch.state(), STATE_JSON).expect("state");
        let provider = json!({ "id": "gateway", "name": "Team gateway",
            "baseUrl": "https://gateway.example.test/anthropic", "model": "glm-5",
            "models": ["glm-5", "glm-5-air"] });
        let active = json!({ "op": "updateProvider", "provider": provider,
            "key": "sk-global", "active": true });
        assert!(scratch.call(&active, &scratch.1).expect("activate"));
        let settings: Value = serde_json::from_str(&scratch.text()).expect("settings");
        assert_eq!(
            settings["modelPicker"]["replaceBuiltInOptions"],
            json!(true)
        );
        assert_eq!(
            settings["modelPicker"]["options"],
            json!([
                { "model": "glm-5", "label": "glm-5", "description": "via Lithe" },
                { "model": "glm-5-air", "label": "glm-5-air", "description": "via Lithe" }
            ])
        );
        // The user's own picker is not overwritten.
        fs::write(
            scratch.settings(),
            r#"{"modelPicker":{"options":[{"model":"mine","label":"Mine"}]}}"#,
        )
        .expect("settings");
        scratch.call(&active, &scratch.1).expect("activate again");
        let settings: Value = serde_json::from_str(&scratch.text()).expect("settings");
        assert_eq!(
            settings["modelPicker"]["options"],
            json!([{ "model": "mine", "label": "Mine" }])
        );
        assert_eq!(find(&scratch.read(), CUSTOM)["models"], json!([]));
        // Leaving for the first-party endpoint removes Lithe's picker rows.
        fs::write(
            scratch.settings(),
            r#"{"modelPicker":{"replaceBuiltInOptions":true,"options":[{"model":"glm-5","label":"glm-5","description":"via Lithe"}]}}"#,
        )
        .expect("settings");
        scratch
            .call(
                &json!({ "op": "setProvider", "id": "firstParty" }),
                &scratch.1,
            )
            .expect("use first party");
        let settings: Value = serde_json::from_str(&scratch.text()).expect("settings");
        assert!(settings.get("modelPicker").is_none());
    }

    #[test]
    fn active_updates_distinguish_missing_and_empty_models_without_selecting_one() {
        let scratch = Scratch::new();
        fs::write(
            scratch.settings(),
            r#"{"model":"opus","env":{"ANTHROPIC_MODEL":"current"}}"#,
        )
        .expect("settings");
        let mut update = json!({"op":"updateProvider", "provider":gateway(), "active":true});
        let mut activate = update.clone();
        activate["provider"]["models"] = json!(["z", "a"]);
        assert_eq!(scratch.edit(activate), Ok(true));
        assert_eq!(find(&scratch.read(), CUSTOM)["models"], json!(["z", "a"]));
        let before = scratch.text();
        assert_eq!(scratch.edit(update.clone()), Ok(false));
        assert_eq!(scratch.text(), before);
        update["provider"]["models"] = json!([]);
        assert_eq!(scratch.edit(update.clone()), Ok(true));
        assert_eq!(scratch.edit(update), Ok(false));
        assert_eq!(find(&scratch.read(), CUSTOM)["models"], json!([]));
        let root: Value = serde_json::from_str(&scratch.text()).expect("settings");
        assert!(root.get("modelPicker").is_none());
        assert_eq!(root["env"][MODEL], "current");
        assert_eq!(root["model"], "opus");
    }

    #[test]
    fn mixed_picker_reports_disk_ids_and_only_changes_managed_rows() {
        let scratch = Scratch::new();
        let user = json!({"model":"mine", "behavesAs":"opus"});
        let root = json!({"env":{BASE_URL:"https://relay.example"}, "model":"mine",
            "modelPicker":{"options":[user, {"model":"disk", "description":"via Lithe"},
                {"model":"disk", "description":"via Lithe"}], "replaceBuiltInOptions":false, "extra":42}});
        fs::write(scratch.settings(), root.to_string()).expect("settings");
        assert_eq!(find(&scratch.read(), CUSTOM)["models"], json!(["disk"]));
        let mut change = json!({"op":"setProviderModels", "id":"custom", "models":[{"id":"new"}]});
        assert_eq!(scratch.call(&change, &scratch.1), Ok(true));
        assert_eq!(find(&scratch.read(), CUSTOM)["models"], json!(["new"]));
        change["models"] = json!([]);
        assert_eq!(scratch.call(&change, &scratch.1), Ok(true));
        assert_eq!(find(&scratch.read(), CUSTOM)["models"], json!([]));
        let mut expected = root;
        expected["modelPicker"]["options"] = json!([user]);
        assert_eq!(
            serde_json::from_str::<Value>(&scratch.text()).unwrap(),
            expected
        );
    }

    #[test]
    fn a_custom_endpoint_reports_its_address_and_only_names() {
        let scratch = Scratch::new();
        fs::write(scratch.state(), STATE_JSON).expect("state");
        fs::write(
            scratch.settings(),
            r#"{
    "model": "opus",
    "env": {
        "ANTHROPIC_BASE_URL": "https://gateway.example.test/anthropic",
        "ANTHROPIC_AUTH_TOKEN": "synthetic-token-value",
        "ANTHROPIC_CUSTOM_HEADERS": "X-Team: synthetic-header-value\nX-Trace: synthetic-trace",
        "ANTHROPIC_MODEL": "glm-5",
        "API_TIMEOUT_MS": "600000"
    }
}
"#,
        )
        .expect("settings");
        let answer = scratch.read();
        assert_eq!(
            answer["model"],
            json!({ "id": "glm-5", "source":
                { "layer": "environment", "variable": "ANTHROPIC_MODEL", "file": "settings" } })
        );
        assert_eq!(answer["provider"]["id"], "custom");
        assert_eq!(
            find(&answer, "custom"),
            &json!({ "id": "custom", "name": "ANTHROPIC_BASE_URL",
                "baseUrl": "https://gateway.example.test/anthropic", "keySet": true,
                "model": "glm-5", "models": [], "headerNames": ["X-Team", "X-Trace"],
                "builtIn": false, "source": { "layer": "user", "file": "settings" } })
        );
        assert_eq!(
            answer["provider"]["source"],
            find(&answer, CUSTOM)["source"]
        );
        assert_eq!(
            answer["environmentNames"],
            json!([
                "ANTHROPIC_AUTH_TOKEN",
                "ANTHROPIC_CUSTOM_HEADERS",
                "ANTHROPIC_MODEL",
                "API_TIMEOUT_MS"
            ])
        );
        assert_eq!(
            answer["targets"],
            json!({ "providers": "settings", "model": "settings", "provider": "settings",
                "modelMenu": "settings" })
        );
        // 用的不是自己登录的账号，就不给账号。
        assert!(answer.get("account").is_none());
        // 只有 Anthropic Messages 这一个协议预设。
        assert_eq!(
            answer["presets"],
            json!([{
                "id": "anthropic-messages",
                "name": "Anthropic Messages",
                "wire": "anthropicMessages",
            }])
        );
        let text = answer.to_string();
        for secret in [
            "synthetic-token-value",
            "synthetic-header-value",
            "synthetic-trace",
            "600000",
            "synthetic-uuid",
        ] {
            assert!(!text.contains(secret), "{secret} leaked");
        }
    }

    #[test]
    fn a_credentialed_address_is_not_reported() {
        let scratch = Scratch::new();
        fs::write(
            scratch.settings(),
            "{\n  \"env\": {\n    \"ANTHROPIC_BASE_URL\": \"https://u:synthetic-password@gw.example.test/?k=synthetic-key\"\n  }\n}\n",
        )
        .expect("settings");
        let answer = scratch.read();
        let custom = find(&answer, "custom");
        assert!(custom.get("baseUrl").is_none());
        assert_eq!(custom["keySet"], false);
        assert_eq!(answer["environmentNames"], json!(["ANTHROPIC_BASE_URL"]));
        assert!(!answer.to_string().contains("synthetic"));
    }

    #[test]
    fn a_cloud_switch_picks_the_provider_in_the_clis_order() {
        let scratch = Scratch::new();
        fs::write(scratch.state(), STATE_JSON).expect("state");
        fs::write(
            scratch.settings(),
            r#"{"env":{"CLAUDE_CODE_USE_VERTEX":"1","CLAUDE_CODE_USE_BEDROCK":"true","CLAUDE_CODE_USE_FOUNDRY":"0","ANTHROPIC_BEDROCK_BASE_URL":"https://bedrock.example.test","AWS_REGION":"us-east-1"}}"#,
        )
        .expect("settings");
        let answer = scratch.read();
        assert_eq!(
            answer["provider"],
            json!({ "id": "bedrock", "source": { "layer": "environment",
                "variable": "CLAUDE_CODE_USE_BEDROCK", "file": "settings" } })
        );
        assert_eq!(
            find(&answer, "bedrock")["baseUrl"],
            "https://bedrock.example.test"
        );
        assert_eq!(find(&answer, "bedrock")["builtIn"], true);
        assert!(answer.get("account").is_none());
        assert_eq!(
            answer["environmentNames"],
            json!([
                "CLAUDE_CODE_USE_VERTEX",
                "CLAUDE_CODE_USE_BEDROCK",
                "CLAUDE_CODE_USE_FOUNDRY",
                "AWS_REGION"
            ])
        );
        // 云服务商开着时，自定义接口不会生效：换过去要先关掉它。
        scratch.1.set("provider:gateway", KEY).expect("set");
        assert_eq!(
            scratch.call(
                &json!({ "op": "setProvider", "id": "gateway", "provider": gateway() }),
                &scratch.1
            ),
            Err("claude.providers.cloudProviderOn".into())
        );
        assert!(!scratch.text().contains(KEY));
    }

    #[test]
    fn the_signed_in_account_and_the_model_of_settings() {
        let scratch = Scratch::new();
        fs::write(scratch.state(), STATE_JSON).expect("state");
        let answer = scratch.read();
        assert_eq!(
            answer["account"],
            json!({ "label": "someone@example.test" })
        );
        assert_eq!(
            answer["provider"],
            json!({ "id": "firstParty", "source": { "layer": "default" } })
        );
        assert!(answer.get("model").is_none());
        assert_eq!(answer["providers"].as_array().map(Vec::len), Some(7));
        // 第一次设模型就建出 settings.json，CLI 写的样子。
        assert_eq!(
            scratch.edit(json!({ "op": "setModel", "model": "sonnet" })),
            Ok(true)
        );
        assert_eq!(scratch.text(), "{\n  \"model\": \"sonnet\"\n}\n");
        assert_eq!(
            scratch.edit(json!({ "op": "setModel", "model": "sonnet" })),
            Ok(false)
        );
        let answer = scratch.read();
        assert_eq!(
            answer["model"],
            json!({ "id": "sonnet", "source": { "layer": "user", "file": "settings" } })
        );
    }

    #[test]
    fn saved_providers_keep_their_keys_in_the_plugins_credentials() {
        let scratch = Scratch::new();
        fs::write(
            scratch.settings(),
            "{\n    \"model\": \"opus\",\n    \"env\": {\n        \"ANTHROPIC_API_KEY\": \"synthetic-api-key\",\n        \"API_TIMEOUT_MS\": \"600000\"\n    }\n}\n",
        )
        .expect("settings");
        let original = scratch.text();
        // 加一个带密钥的供应商：只存密钥，不动文件。
        assert_eq!(
            scratch.edit(json!({ "op": "addProvider", "provider": gateway(), "key": KEY })),
            Ok(false)
        );
        assert_eq!(scratch.stored("gateway").as_deref(), Some(KEY));
        assert_eq!(scratch.text(), original);

        // 换过去：写地址、密钥和模型，删掉另一个密钥变量。
        assert_eq!(
            scratch.edit(json!({ "op": "setProvider", "id": "gateway", "provider": gateway() })),
            Ok(true)
        );
        assert_eq!(
            scratch.text(),
            format!("{{\n    \"model\": \"glm-5\",\n    \"env\": {{\n        \"API_TIMEOUT_MS\": \"600000\",\n        \"ANTHROPIC_BASE_URL\": \"https://gateway.example.test/anthropic\",\n        \"ANTHROPIC_AUTH_TOKEN\": \"{KEY}\"\n    }}\n}}\n")
        );
        let answer = scratch.read();
        assert_eq!(answer["provider"]["id"], "custom");
        assert_eq!(custom(&answer).expect("custom")["keySet"], true);
        assert_eq!(custom(&answer).expect("custom")["model"], "glm-5");

        // 在用时清掉密钥：凭据和配置里的都删掉。
        assert_eq!(
            scratch.edit(json!({ "op": "updateProvider", "provider": gateway(),
                "clearKey": true, "active": true })),
            Ok(true)
        );
        assert_eq!(scratch.stored("gateway"), None);
        assert!(!scratch.text().contains(TOKEN));

        // 在用时换新密钥和地址：都写进配置。
        let moved = json!({ "id": "gateway", "name": "Team gateway",
            "baseUrl": "https://gateway.example.test/v2" });
        assert_eq!(
            scratch.edit(json!({ "op": "updateProvider", "provider": moved,
                "key": KEY, "active": true })),
            Ok(true)
        );
        assert_eq!(scratch.stored("gateway").as_deref(), Some(KEY));
        assert!(scratch.text().contains(KEY));

        // 不在用时改：只动凭据。
        let other = json!({ "id": "other", "name": "Other",
            "baseUrl": "https://other.example.test/v1" });
        let before = scratch.text();
        assert_eq!(
            scratch.call(
                &json!({ "op": "updateProvider", "provider": other, "key": KEY, "active": false }),
                &scratch.1
            ),
            Ok(false)
        );
        assert_eq!(scratch.stored("other").as_deref(), Some(KEY));
        assert_eq!(scratch.text(), before);

        // 换到没存密钥的供应商：不带密钥写过去，不算错。
        assert_eq!(
            scratch.edit(json!({ "op": "removeProvider", "id": "other" })),
            Ok(false)
        );
        assert_eq!(scratch.stored("other"), None);
        assert_eq!(
            scratch.edit(json!({ "op": "setProvider", "id": "other", "provider": other })),
            Ok(true)
        );
        let answer = scratch.read();
        assert_eq!(custom(&answer).expect("custom")["keySet"], false);
        assert!(!scratch.text().contains(KEY));

        // 回到 Anthropic：只删地址和密钥变量，别的都留着。
        assert_eq!(
            scratch.edit(json!({ "op": "setProvider", "id": "gateway", "provider": gateway() })),
            Ok(true)
        );
        assert_eq!(
            scratch.edit(json!({ "op": "setProvider", "id": "firstParty" })),
            Ok(true)
        );
        assert_eq!(
            scratch.text(),
            "{\n    \"model\": \"glm-5\",\n    \"env\": {\n        \"API_TIMEOUT_MS\": \"600000\"\n    }\n}\n"
        );
        assert_eq!(
            scratch.edit(json!({ "op": "setProvider", "id": "firstParty" })),
            Ok(false)
        );
    }

    #[test]
    fn the_model_goes_where_the_cli_reads_it() {
        let scratch = Scratch::new();
        fs::write(
            scratch.settings(),
            r#"{"model":"opus","env":{"ANTHROPIC_MODEL":"sonnet"}}"#,
        )
        .expect("settings");
        assert_eq!(
            scratch.edit(json!({ "op": "setProvider", "id": "gateway", "provider": gateway() })),
            Ok(true)
        );
        let settings: Value = serde_json::from_str(&scratch.text()).expect("JSON");
        assert_eq!(settings["model"], "opus");
        assert_eq!(settings["env"]["ANTHROPIC_MODEL"], "glm-5");
    }

    #[test]
    fn a_failed_credential_store_changes_nothing() {
        let scratch = Scratch::new();
        fs::write(scratch.settings(), "{}\n").expect("settings");
        let broken = Memory {
            broken: true,
            ..Memory::default()
        };
        for change in [
            json!({ "op": "addProvider", "provider": gateway(), "key": KEY }),
            json!({ "op": "updateProvider", "provider": gateway(), "key": KEY, "active": true }),
            json!({ "op": "removeProvider", "id": "gateway" }),
            json!({ "op": "setProvider", "id": "gateway", "provider": gateway() }),
        ] {
            assert_eq!(
                scratch.call(&change, &broken),
                Err("claude.providers.credentialsFailed".into()),
                "{}",
                change["op"]
            );
        }
        assert_eq!(scratch.text(), "{}\n");
    }

    #[test]
    fn a_failed_write_puts_the_key_back() {
        let scratch = Scratch::new();
        scratch
            .1
            .set("provider:gateway", "old-test-key")
            .expect("set");
        // 暂存副本是个目录，写不进去。
        let staging = scratch.0.join("staging");
        fs::create_dir_all(&staging).expect("dir");
        let failed = edit(
            &json!({ "agentID": "claude",
                "file": { "id": SETTINGS, "staging": staging, "exists": false },
                "change": { "op": "updateProvider", "provider": gateway(),
                    "key": KEY, "active": true } }),
            &scratch.1,
            None,
        )
        .map_err(|error| code(&error));
        assert_eq!(
            failed.map(|_| ()),
            Err("claude.configuration.writeFailed".into())
        );
        assert_eq!(scratch.stored("gateway").as_deref(), Some("old-test-key"));
    }

    #[test]
    fn changes_claude_code_cannot_hold_are_refused() {
        let scratch = Scratch::new();
        fs::write(scratch.settings(), "{}\n").expect("settings");
        let refused = |change: Value| scratch.call(&change, &scratch.1);
        assert_eq!(
            refused(json!({ "op": "setProvider", "id": "bedrock" })),
            Err("claude.providers.unsupportedChange".into())
        );
        assert_eq!(
            refused(json!({ "op": "setProfile", "name": "work" })),
            Err("claude.providers.unsupportedChange".into())
        );
        let long = "a".repeat(120);
        assert_eq!(
            refused(json!({ "op": "addProvider", "key": KEY, "provider":
                { "id": long, "name": "Long", "baseUrl": "https://x.test" } })),
            Err("claude.providers.idTooLong".into())
        );
        assert_eq!(
            refused(json!({ "op": "updateProvider", "provider": gateway(),
                "key": KEY, "clearKey": true })),
            Err("claude.configuration.invalidParams".into())
        );
        assert_eq!(
            refused(json!({ "op": "addProvider", "provider":
                { "id": "x", "name": "X", "baseUrl": "https://x.test", "keyVariable": "K" } })),
            Err("claude.configuration.invalidParams".into())
        );
        assert_eq!(
            refused(json!({ "op": "addProvider", "provider": { "id": "x", "name": "X" } })),
            Err("claude.configuration.invalidParams".into())
        );
        assert_eq!(
            refused(json!({ "op": "addProvider", "provider": gateway(), "key": "bad\nkey" })),
            Err("claude.configuration.invalidParams".into())
        );
        assert_eq!(
            refused(json!({ "op": "setProvider", "id": "other", "provider": gateway() })),
            Err("claude.configuration.invalidParams".into())
        );
        let wrong = edit(
            &json!({ "agentID": "claude",
            "file": { "id": STATE, "staging": scratch.state(), "exists": false },
            "change": { "op": "setModel", "model": "m" } }),
            &scratch.1,
            None,
        );
        assert_eq!(
            wrong.map(|_| ()).map_err(|error| code(&error)),
            Err("claude.providers.wrongFile".into())
        );
        assert!(scratch.1.keys.borrow().is_empty());
        assert_eq!(scratch.text(), "{}\n");
    }

    #[test]
    fn an_unparsable_settings_file_is_shown_but_not_changed() {
        let scratch = Scratch::new();
        fs::write(scratch.settings(), "{ not json").expect("settings");
        let answer = scratch.read();
        assert_eq!(answer["targets"], json!({}));
        assert_eq!(scratch.text(), "{ not json");
    }

    #[test]
    fn every_declared_operation_is_handled() {
        for op in OPERATIONS {
            let change = match op {
                "addProvider" | "updateProvider" => json!({ "op": op, "provider": gateway() }),
                "removeProvider" | "setProvider" => json!({ "op": op, "id": "gateway" }),
                "setModel" => json!({ "op": op, "model": "m", "effort": "low", "speed": "fast" }),
                "setEffort" => json!({ "op": op, "effort": "high" }),
                "setSpeed" => json!({ "op": op, "speed": "standard" }),
                "setModelMenu" => json!({ "op": op, "models": ["opus"] }),
                "setProviderModels" => {
                    json!({ "op": op, "id": "gateway", "models": [{ "id": "m" }] })
                }
                _ => panic!("{op}"),
            };
            assert!(Change::of(&change).is_ok(), "{op}");
        }
    }

    fn ids(answer: &Value, field: &str) -> Vec<String> {
        answer[field]
            .as_array()
            .expect(field)
            .iter()
            .map(|model| {
                model
                    .as_str()
                    .or_else(|| model["id"].as_str())
                    .expect("id")
                    .to_string()
            })
            .collect()
    }

    #[test]
    fn anthropic_lists_the_aliases_and_the_users_menu_rows() {
        let scratch = Scratch::new();
        fs::write(
            scratch.settings(),
            r#"{
  "model": "opus",
  "fastMode": true,
  "modelSettings": {
    "opus": { "effortLevel": "low" },
    "claude-opus-5-5": { "effortLevel": "high" }
  },
  "modelPicker": {
    "options": [
      { "model": "claude-fable-5-2[1m]", "label": "Fable 1M", "description": "Synthetic row" },
      { "model": "glm-5", "label": "GLM" },
      { "model": "opus", "label": "My Opus" },
      { "label": "no model" }
    ]
  }
}
"#,
        )
        .expect("settings");
        let answer = scratch.read();
        assert_eq!(
            ids(&answer, "models"),
            [
                "opus",
                "sonnet",
                "haiku",
                "fable",
                "claude-fable-5-2[1m]",
                "glm-5"
            ]
        );
        let models = answer["models"].as_array().expect("models");
        assert_eq!(
            models[0],
            json!({ "id": "opus", "name": "Opus", "provider": "firstParty",
                "efforts": ["low", "medium", "high", "xhigh"], "defaultEffort": "medium",
                "speeds": ["standard", "fast"], "defaultSpeed": "standard",
                "contextWindow": 1_000_000 })
        );
        assert_eq!(models[1]["speeds"], json!(["standard"]));
        // A row of a model Lithe knows takes what that model takes.
        assert_eq!(models[4]["name"], "Fable 1M");
        assert_eq!(models[4]["description"], "Synthetic row");
        assert_eq!(models[4]["speeds"], json!(["standard", "fast"]));
        assert_eq!(models[5], json!({ "id": "glm-5", "name": "GLM" }));
        // No menu replaces the built-in lineup: it shows every listed model.
        assert_eq!(ids(&answer, "modelMenu"), ids(&answer, "models"));
        // The model's own name wins over another spelling of it.
        assert_eq!(
            answer["effort"],
            json!({ "id": "high", "source": { "layer": "user", "file": "settings" } })
        );
        assert_eq!(
            answer["speed"],
            json!({ "id": "fast", "source": { "layer": "user", "file": "settings" } })
        );
        assert_eq!(answer["targets"]["modelMenu"], "settings");

        // Another spelling of the model counts when its own name is absent;
        // with nothing saved the model's default is used.
        fs::write(
            scratch.settings(),
            r#"{"model":"opus[1m]","modelSettings":{"opus":{"effortLevel":"low"}}}"#,
        )
        .expect("settings");
        assert_eq!(scratch.read()["effort"]["id"], "low");
        fs::write(scratch.settings(), r#"{"model":"sonnet"}"#).expect("settings");
        let answer = scratch.read();
        assert_eq!(
            answer["effort"],
            json!({ "id": "medium", "source": { "layer": "default" } })
        );
        assert_eq!(
            answer["speed"],
            json!({ "id": "standard", "source": { "layer": "default" } })
        );

        // Variables of the env block override the file.
        fs::write(
            scratch.settings(),
            r#"{"model":"opus","fastMode":true,"env":{"CLAUDE_CODE_EFFORT_LEVEL":"max","CLAUDE_CODE_DISABLE_FAST_MODE":"1"}}"#,
        )
        .expect("settings");
        let answer = scratch.read();
        assert_eq!(
            answer["effort"],
            json!({ "id": "max", "source": { "layer": "environment",
                "variable": "CLAUDE_CODE_EFFORT_LEVEL", "file": "settings" } })
        );
        assert_eq!(answer["speed"]["id"], "standard");
        assert_eq!(answer["speed"]["source"]["layer"], "environment");

        // Another provider: no list, so Core takes any model; no model set: no
        // effort known.
        fs::write(
            scratch.settings(),
            r#"{"model":"glm-5","env":{"ANTHROPIC_BASE_URL":"https://gateway.example.test/anthropic"},"modelPicker":{"replaceBuiltInOptions":true,"options":[{"model":"glm-5"}]}}"#,
        )
        .expect("settings");
        let answer = scratch.read();
        assert_eq!(answer["models"], json!([]));
        assert_eq!(answer["modelMenu"], json!([]));
        assert!(answer.get("effort").is_none());
        fs::write(scratch.settings(), "{}").expect("settings");
        assert!(scratch.read().get("effort").is_none());
    }

    #[test]
    fn effort_speed_and_model_edits_keep_the_rest_of_settings() {
        let scratch = Scratch::new();
        fs::write(
            scratch.settings(),
            "{\n    \"model\": \"opus\",\n    \"permissions\": {\n        \"allow\": [\"Bash(ls:*)\"]\n    }\n}\n",
        )
        .expect("settings");
        assert_eq!(
            scratch.edit(json!({ "op": "setEffort", "effort": "xhigh" })),
            Ok(true)
        );
        assert_eq!(
            scratch.edit(json!({ "op": "setEffort", "effort": "xhigh" })),
            Ok(false)
        );
        assert_eq!(
            scratch.edit(json!({ "op": "setSpeed", "speed": "fast" })),
            Ok(true)
        );
        assert_eq!(
            scratch.text(),
            "{\n    \"model\": \"opus\",\n    \"permissions\": {\n        \"allow\": [\n            \"Bash(ls:*)\"\n        ]\n    },\n    \"modelSettings\": {\n        \"claude-opus-5-5\": {\n            \"effortLevel\": \"xhigh\"\n        }\n    },\n    \"fastMode\": true\n}\n"
        );
        // Standard speed turns fast mode off; it is already standard after.
        assert_eq!(
            scratch.edit(json!({ "op": "setSpeed", "speed": "standard" })),
            Ok(true)
        );
        assert_eq!(
            scratch.edit(json!({ "op": "setSpeed", "speed": "standard" })),
            Ok(false)
        );
        // A new model with its own effort and speed.
        assert_eq!(
            scratch.edit(json!({ "op": "setModel", "model": "sonnet",
                "effort": "low", "speed": "standard" })),
            Ok(true)
        );
        let settings: Value = serde_json::from_str(&scratch.text()).expect("JSON");
        assert_eq!(settings["model"], "sonnet");
        assert_eq!(
            settings["modelSettings"],
            json!({ "claude-opus-5-5": { "effortLevel": "xhigh" },
                "claude-sonnet-5-5": { "effortLevel": "low" } })
        );
        assert_eq!(settings["fastMode"], false);
        assert_eq!(settings["permissions"]["allow"], json!(["Bash(ls:*)"]));

        // Where the effort goes is not known: refused, nothing written.
        let refused = |text: &str, change: Value| {
            fs::write(scratch.settings(), text).expect("settings");
            let result = scratch.call(&change, &scratch.1);
            assert_eq!(scratch.text(), text);
            result
        };
        let effort = json!({ "op": "setEffort", "effort": "high" });
        assert_eq!(
            refused("{}\n", effort.clone()),
            Err("claude.providers.effortNeedsModel".into())
        );
        let gateway = r#"{"model":"opus","env":{"ANTHROPIC_BASE_URL":"https://gateway.example.test/anthropic"}}"#;
        assert_eq!(
            refused(gateway, effort.clone()),
            Err("claude.providers.effortNeedsModel".into())
        );
        assert_eq!(
            refused(
                "{}\n",
                json!({ "op": "setModel", "model": "glm-5", "effort": "low" })
            ),
            Err("claude.providers.effortNeedsModel".into())
        );
        for change in [
            json!({ "op": "setEffort", "effort": "two words" }),
            json!({ "op": "setSpeed", "speed": "turbo" }),
            json!({ "op": "setModelMenu", "models": ["opus", "opus"] }),
            json!({ "op": "setModelMenu", "models": "opus" }),
        ] {
            assert_eq!(
                refused("{}\n", change.clone()),
                Err("claude.configuration.invalidParams".into()),
                "{change}"
            );
        }
        // A full model ID names its own key, on any provider.
        fs::write(
            scratch.settings(),
            r#"{"model":"claude-opus-4-7-20251101","env":{"ANTHROPIC_BASE_URL":"https://gateway.example.test/anthropic"}}"#,
        )
        .expect("settings");
        assert_eq!(scratch.edit(effort), Ok(true));
        let settings: Value = serde_json::from_str(&scratch.text()).expect("JSON");
        assert_eq!(
            settings["modelSettings"],
            json!({ "claude-opus-4-7": { "effortLevel": "high" } })
        );
    }

    #[test]
    fn the_clis_menu_follows_the_models_lithe_shows() {
        let scratch = Scratch::new();
        let original = "{\n  \"model\": \"opus\"\n}\n";
        fs::write(scratch.settings(), original).expect("settings");
        // Hiding a model replaces the built-in lineup with the shown ones.
        assert_eq!(
            scratch.edit(json!({ "op": "setModelMenu", "models": ["opus", "sonnet"] })),
            Ok(true)
        );
        assert_eq!(
            scratch.text(),
            "{\n  \"model\": \"opus\",\n  \"modelPicker\": {\n    \"replaceBuiltInOptions\": true,\n    \"options\": [\n      {\n        \"model\": \"opus\",\n        \"label\": \"Opus\"\n      },\n      {\n        \"model\": \"sonnet\",\n        \"label\": \"Sonnet\"\n      }\n    ]\n  }\n}\n"
        );
        assert_eq!(ids(&scratch.read(), "modelMenu"), ["opus", "sonnet"]);
        // Showing every model again gives the file back as it was.
        assert_eq!(
            scratch.edit(json!({ "op": "setModelMenu",
                "models": ["opus", "sonnet", "haiku", "fable"] })),
            Ok(true)
        );
        assert_eq!(scratch.text(), original);

        // The user's own rows stay: a shown one keeps its place and label.
        let rows = r#"{"modelPicker":{"options":[{"model":"glm-5","label":"GLM"},{"model":"sonnet","label":"My Sonnet"},"not a row"]}}"#;
        fs::write(scratch.settings(), rows).expect("settings");
        assert_eq!(
            scratch.edit(json!({ "op": "setModelMenu", "models": ["sonnet", "glm-5"] })),
            Ok(true)
        );
        let settings: Value = serde_json::from_str(&scratch.text()).expect("JSON");
        assert_eq!(
            settings["modelPicker"],
            json!({ "options": [{ "model": "sonnet", "label": "My Sonnet" },
                { "model": "glm-5", "label": "GLM" }, "not a row"],
                "replaceBuiltInOptions": true })
        );
        // Hiding a model of a row the user wrote is refused.
        for hidden in [json!(["opus", "sonnet"]), json!(["glm-5"])] {
            let before = scratch.text();
            assert_eq!(
                scratch.call(
                    &json!({ "op": "setModelMenu", "models": hidden }),
                    &scratch.1
                ),
                Err("claude.providers.menuRowKept".into())
            );
            assert_eq!(scratch.text(), before);
        }
        // A menu Claude Code cannot read is not rewritten.
        fs::write(scratch.settings(), r#"{"modelPicker":"opus"}"#).expect("settings");
        assert_eq!(
            scratch.call(
                &json!({ "op": "setModelMenu", "models": ["opus"] }),
                &scratch.1
            ),
            Err("claude.configuration.invalidFile".into())
        );
    }

    /// 合成的 `.claude.json`：订阅带来的额外模型，照 Claude Code 2.1.335 存的样子，
    /// 混着 CLI 不放进菜单的行。
    const EXTRAS_JSON: &str = r#"{"firstStartVersion":"2.1.300","additionalModelOptionsAnsweredAt":1764800000000,"additionalModelOptionsCache":[
        {"value":"claude-test-model-9","label":"Test Nine","description":"Synthetic extra"},
        {"value":"claude-opus-5-5[1m]","label":"Opus 1M","description":"Same model as opus"},
        {"value":"sonnet","label":"Sonnet again","description":"The alias itself"},
        {"value":"claude-fable-5-2-20260101","label":"Fable dated","description":"A dated spelling"},
        {"value":"claude-haiku-4-5","label":"Haiku 4.5","description":"Turned off","disabled":true},
        {"value":null,"label":"Default","description":"No model"},
        {"value":"claude-test-model-9","label":"Twice","description":"Repeated"},
        {"value":"claude-sonnet-4-6","label":"No description"},
        {"value":"claude-test-model-10","label":" ","description":""}
    ]}"#;

    #[test]
    fn the_subscriptions_extra_models_follow_the_aliases() {
        let scratch = Scratch::new();
        fs::write(scratch.state(), EXTRAS_JSON).expect("state");
        fs::write(
            scratch.settings(),
            r#"{"model":"opus","modelPicker":{"options":[{"model":"claude-test-model-9","label":"Nine row"},{"model":"glm-5","label":"GLM"}]}}"#,
        )
        .expect("settings");
        let answer = scratch.read();
        // Claude Code 2.1.335 的菜单：内置阵容，额外模型里和它不是同一个模型、
        // 没停用的行，再是用户的行；同一个模型只列一次。
        assert_eq!(
            ids(&answer, "models"),
            [
                "opus",
                "sonnet",
                "haiku",
                "fable",
                "claude-test-model-9",
                "claude-test-model-10",
                "glm-5"
            ]
        );
        let models = answer["models"].as_array().expect("models");
        assert_eq!(
            models[4],
            json!({ "id": "claude-test-model-9", "name": "Test Nine",
                "description": "Synthetic extra", "provider": "firstParty" })
        );
        assert_eq!(
            models[5],
            json!({ "id": "claude-test-model-10", "provider": "firstParty" })
        );
        assert_eq!(ids(&answer, "modelMenu"), ids(&answer, "models"));
        // 只读：`.claude.json` 一个字节都不变。
        assert_eq!(
            fs::read_to_string(scratch.state()).expect("state"),
            EXTRAS_JSON
        );

        // 菜单替换了内置阵容时，额外模型不在 CLI 菜单里。
        fs::write(
            scratch.settings(),
            r#"{"modelPicker":{"replaceBuiltInOptions":true,"options":[{"model":"opus"}]}}"#,
        )
        .expect("settings");
        assert_eq!(ids(&scratch.read(), "modelMenu"), ["opus"]);

        // 别的供应商不列模型；`.claude.json` 读不了时没有额外模型，读取照常。
        fs::write(
            scratch.settings(),
            r#"{"env":{"ANTHROPIC_BASE_URL":"https://gateway.example.test/anthropic"}}"#,
        )
        .expect("settings");
        assert_eq!(scratch.read()["models"], json!([]));
        fs::write(scratch.settings(), "{}").expect("settings");
        fs::write(scratch.state(), "{ not json").expect("state");
        assert_eq!(
            ids(&scratch.read(), "models"),
            ["opus", "sonnet", "haiku", "fable"]
        );
    }

    #[test]
    fn hiding_an_extra_model_follows_in_the_clis_menu() {
        let scratch = Scratch::new();
        fs::write(scratch.state(), EXTRAS_JSON).expect("state");
        let original = "{\n  \"model\": \"opus\"\n}\n";
        fs::write(scratch.settings(), original).expect("settings");
        let aliases = json!(["opus", "sonnet", "haiku", "fable"]);
        let every = json!([
            "opus",
            "sonnet",
            "haiku",
            "fable",
            "claude-test-model-9",
            "claude-test-model-10"
        ]);
        // 藏起一个额外模型：替换内置阵容，四个别名各留一行。
        let hide = json!({ "op": "setModelMenu", "models": aliases });
        assert_eq!(scratch.edit(hide.clone()), Ok(true));
        let settings: Value = serde_json::from_str(&scratch.text()).expect("JSON");
        assert_eq!(settings["modelPicker"]["replaceBuiltInOptions"], true);
        assert_eq!(
            settings["modelPicker"]["options"].as_array().map(Vec::len),
            Some(4)
        );
        // 全部显示时文件回到原样。
        let show = json!({ "op": "setModelMenu", "models": every });
        assert_eq!(scratch.edit(show.clone()), Ok(true));
        assert_eq!(scratch.text(), original);

        // 显示的额外模型有一行，带着它在菜单里的名字；再藏起它时这行可以删。
        assert_eq!(
            scratch.edit(json!({ "op": "setModelMenu",
                "models": ["opus", "claude-test-model-9"] })),
            Ok(true)
        );
        let settings: Value = serde_json::from_str(&scratch.text()).expect("JSON");
        assert_eq!(
            settings["modelPicker"]["options"],
            json!([{ "model": "opus", "label": "Opus" },
                { "model": "claude-test-model-9", "label": "Test Nine" }])
        );
        assert_eq!(
            scratch.edit(json!({ "op": "setModelMenu", "models": ["opus"] })),
            Ok(true)
        );

        // 后端重启后还没读过：不知道有没有藏着的额外模型，就不撤掉替换，
        // CLI 的菜单照样只显示要显示的。
        let fresh = Providers::default();
        let change = |models: Value| {
            fresh
                .edit(
                    &json!({ "agentID": "claude",
                        "file": { "id": SETTINGS, "staging": scratch.settings(), "exists": true },
                        "change": { "op": "setModelMenu", "models": models } }),
                    &scratch.1,
                )
                .map(|answer| answer["changed"] == true)
                .map_err(|error| code(&error))
        };
        assert_eq!(change(aliases.clone()), Ok(true));
        assert_eq!(scratch.read()["modelMenu"], aliases);
        assert_eq!(change(every.clone()), Ok(true));
        let settings: Value = serde_json::from_str(&scratch.text()).expect("JSON");
        assert_eq!(settings["modelPicker"]["replaceBuiltInOptions"], true);
        assert_eq!(scratch.read()["modelMenu"], every);
        // 读过之后再全部显示，文件回到原样。
        assert_eq!(scratch.edit(show), Ok(true));
        assert_eq!(scratch.text(), original);

        // 用户自己给额外模型写的行不删。
        fs::write(
            scratch.settings(),
            r#"{"modelPicker":{"options":[{"model":"claude-test-model-9","label":"Mine"}]}}"#,
        )
        .expect("settings");
        let before = scratch.text();
        assert_eq!(
            scratch.call(&hide, &scratch.1),
            Err("claude.providers.menuRowKept".into())
        );
        assert_eq!(scratch.text(), before);
    }

    #[test]
    fn the_top_level_effort_counts_where_claude_code_reads_it() {
        let scratch = Scratch::new();
        let effort = |settings: &str| {
            fs::write(scratch.settings(), settings).expect("settings");
            scratch.read().get("effort").cloned()
        };
        let user =
            |id: &str| Some(json!({ "id": id, "source": { "layer": "user", "file": "settings" } }));
        fs::write(scratch.state(), r#"{"firstStartVersion":"2.1.300"}"#).expect("state");
        // 旧模型没有自己的推理强度时用顶层的；自己的优先。
        assert_eq!(
            effort(r#"{"model":"claude-sonnet-4-6","effortLevel":"low"}"#),
            user("low")
        );
        assert_eq!(
            effort(
                r#"{"model":"claude-sonnet-4-6-20260101","effortLevel":"low","modelSettings":{"claude-sonnet-4-6":{"effortLevel":"high"}}}"#
            ),
            user("high")
        );
        // 现在的四个模型不看顶层的。
        assert_eq!(
            effort(r#"{"model":"opus","effortLevel":"low"}"#),
            Some(json!({ "id": "medium", "source": { "layer": "default" } }))
        );
        // CLI 不认的顶层值等于没写；`env` 块的变量盖过一切。
        assert_eq!(
            effort(r#"{"model":"claude-sonnet-4-6","effortLevel":"max"}"#),
            None
        );
        assert_eq!(
            effort(r#"{"model":"claude-sonnet-4-6","effortLevel":"low","env":{"CLAUDE_CODE_EFFORT_LEVEL":"high"}}"#).map(|effort| effort["source"]["layer"].clone()),
            Some(json!("environment"))
        );
        // 不是 Claude 模型名的模型：先看它自己的，再用顶层的；别的供应商上的
        // 别名指向哪个模型不确定，不回答。
        let gateway = r#""env":{"ANTHROPIC_BASE_URL":"https://gateway.example.test/anthropic"}"#;
        assert_eq!(
            effort(&format!(
                r#"{{"model":"glm-5","effortLevel":"high",{gateway}}}"#
            )),
            user("high")
        );
        assert_eq!(
            effort(&format!(
                r#"{{"model":"glm-5","effortLevel":"high","modelSettings":{{"glm-5":{{"effortLevel":"low"}}}},{gateway}}}"#
            )),
            user("low")
        );
        assert_eq!(
            effort(&format!(
                r#"{{"model":"opus","effortLevel":"high",{gateway}}}"#
            )),
            None
        );

        // 较早的安装固定了几个模型的推理强度，除非解除了固定。
        let pinned = r#"{"model":"claude-opus-4-7","effortLevel":"low"}"#;
        assert_eq!(effort(pinned), user("low"));
        fs::write(scratch.state(), "{}").expect("state");
        assert_eq!(effort(pinned), None);
        fs::write(scratch.state(), r#"{"unpinOpus47LaunchEffort":true}"#).expect("state");
        assert_eq!(effort(pinned), user("low"));
        assert_eq!(
            effort(r#"{"model":"claude-opus-4-6","effortLevel":"low"}"#),
            user("low")
        );

        // 改推理强度和 CLI 的 `/effort` 一样只写模型自己的那一项：顶层的值
        // 对这个模型不再生效，对别的旧模型照旧。
        let text = "{\n  \"model\": \"claude-sonnet-4-6\",\n  \"effortLevel\": \"low\"\n}\n";
        fs::write(scratch.settings(), text).expect("settings");
        assert_eq!(
            scratch.edit(json!({ "op": "setEffort", "effort": "high" })),
            Ok(true)
        );
        let settings: Value = serde_json::from_str(&scratch.text()).expect("JSON");
        assert_eq!(settings["effortLevel"], "low");
        assert_eq!(
            settings["modelSettings"],
            json!({ "claude-sonnet-4-6": { "effortLevel": "high" } })
        );
        assert_eq!(scratch.read()["effort"], user("high").expect("effort"));
        assert_eq!(
            scratch.edit(json!({ "op": "setModel", "model": "claude-opus-4-6" })),
            Ok(true)
        );
        assert_eq!(scratch.read()["effort"], user("low").expect("effort"));
    }

    /// 用这台电脑的 Claude Code 配置读一遍模型与供应商：回答过一遍照抄 Core
    /// 的检查，`.claude.json` 一个字节都不变。只输出计数和来源的层级。
    ///
    /// `cargo test real_providers -- --ignored --nocapture`
    #[test]
    #[ignore = "reads the Claude Code configuration of this computer"]
    fn real_providers_list_the_subscriptions_extra_models() {
        let config = crate::configuration::Places::of_this_user()
            .config
            .expect("a Claude Code directory");
        let state = match std::env::var_os("CLAUDE_CONFIG_DIR") {
            Some(_) => config.join(".claude.json"),
            None => config.parent().expect("home").join(".claude.json"),
        };
        let settings = config.join("settings.json");
        let before = fs::read(&state).ok();
        let answer = Providers::default()
            .read(&json!({ "agentID": "claude", "files": [
                { "id": STATE, "path": state, "exists": state.exists() },
                { "id": SETTINGS, "path": settings, "exists": settings.exists() },
            ] }))
            .unwrap_or_else(|error| panic!("{}", code(&error)));
        check_snapshot(&answer);
        assert_eq!(fs::read(&state).ok(), before, ".claude.json changed");
        let cached = before
            .as_deref()
            .and_then(|bytes| serde_json::from_slice::<Value>(bytes).ok())
            .and_then(|root| root["additionalModelOptionsCache"].as_array().map(Vec::len))
            .unwrap_or_default();
        let listed = answer["models"].as_array().map_or(0, Vec::len);
        let extras = answer["models"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|model| model["provider"] == "firstParty" && model["efforts"].is_null())
            .count();
        println!(
            "cached extra rows {cached}, listed models {listed}, of them extra {extras}, \
             menu {}, effort source {}",
            answer["modelMenu"].as_array().map_or(0, Vec::len),
            answer["effort"]["source"]["layer"]
        );
    }
}
