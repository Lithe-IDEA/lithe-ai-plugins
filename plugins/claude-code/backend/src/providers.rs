//! Claude Code 的模型与供应商，供 Lithe 的 AI 管理窗口显示和修改。
//!
//! 依据 Claude Code 2.1.333 本机安装的程序（官方文档里的设置说明与之相同）：
//!
//! - 模型：`ANTHROPIC_MODEL` 环境变量优先于 `settings.json` 的 `model`。
//!   `settings.json` 的 `env` 块会在启动时写进进程环境，所以块里的
//!   `ANTHROPIC_MODEL` 就是盖过 `model` 的那个变量。
//! - 供应商：按 `CLAUDE_CODE_USE_BEDROCK`、`CLAUDE_CODE_USE_FOUNDRY`、
//!   `CLAUDE_CODE_USE_ANTHROPIC_AWS`、`CLAUDE_CODE_USE_ANTHROPIC_GOOGLE_CLOUD`、
//!   `CLAUDE_CODE_USE_MANTLE`、`CLAUDE_CODE_USE_VERTEX` 的顺序，第一个取值为
//!   `1`、`true`、`yes`、`on` 的变量决定供应商；都没有时是 Anthropic 自己的
//!   接口（CLI 里叫 `firstParty`），`ANTHROPIC_BASE_URL` 能把它换成别的地址。
//!   各供应商的 ID 和显示名照 CLI 自己的叫法。
//! - 自定义接口：`env.ANTHROPIC_BASE_URL` 作为 ID 为 `custom` 的供应商回答，
//!   密钥变量是块里有的 `ANTHROPIC_AUTH_TOKEN` 或 `ANTHROPIC_API_KEY`，请求头名
//!   取自 `ANTHROPIC_CUSTOM_HEADERS` 每行冒号前的部分。
//! - 没有配置档，供应商没有开关。
//!
//! `env` 块里只有接口地址变量的值会回答（作为供应商的 `baseUrl`，且必须是
//! 不带凭据的地址），其余变量只给名字，放进 `environmentNames`。账号标签取自
//! `.claude.json` 的 `oauthAccount.emailAddress`（CLI 的状态文件，不是凭据），
//! 只在用 Anthropic 自己的接口、`env` 块里也没有密钥变量或 `apiKeyHelper`
//! 时给出。后端从不打开 `.credentials.json` 或钥匙串，也不读自己的进程环境：
//! 那不是 CLI 运行时的环境。

use std::path::PathBuf;

use lithe_plugin_sdk::FunctionError;
use serde_json::{json, Map, Value};

use crate::configuration::{
    check_agent, given_files, indent_of, invalid_file, invalid_params, json_object, json_text,
    name_ok, read_text, refusal, unknown_file, unreadable_file, write_failed, Failure, MAX_FILE,
    MAX_STATE, SETTINGS, STATE,
};

pub const READ: &str = "claude.providers.read";
pub const EDIT: &str = "claude.providers.edit";

/// 清单里声明的修改，也是 `edit` 接受的全部修改；测试用它核对清单。
#[cfg(test)]
pub const OPERATIONS: [&str; 2] = ["updateProvider", "setModel"];

/// `env.ANTHROPIC_BASE_URL` 这个供应商的 ID 和显示名。CLI 不给它起名字，
/// 这里直接用变量名，不需要翻译。
const CUSTOM: &str = "custom";
const CUSTOM_NAME: &str = "ANTHROPIC_BASE_URL";
const BASE_URL: &str = "ANTHROPIC_BASE_URL";
const MODEL: &str = "ANTHROPIC_MODEL";
const CUSTOM_HEADERS: &str = "ANTHROPIC_CUSTOM_HEADERS";
/// 自定义接口读密钥的变量，前一个优先。
const KEY_VARIABLES: [&str; 2] = ["ANTHROPIC_AUTH_TOKEN", "ANTHROPIC_API_KEY"];

/// 内置供应商：CLI 里的 ID、显示名、选中它的变量，以及它的接口地址变量
/// （按 CLI 查找的先后）。
const BUILT_IN: [(&str, &str, Option<&str>, &[&str]); 7] = [
    ("firstParty", "Anthropic", None, &[]),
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

fn not_found() -> FunctionError {
    refusal(
        "claude.providers.notFound",
        "settings.json sets no ANTHROPIC_BASE_URL in its env block.",
    )
}

// ---------------------------------------------------------------------------
// Core 对回答的检查，照抄过来：回答里的每一项都要先过这些检查。

/// 供应商 ID 或请求头名：1–128 字节的 ASCII 字母、数字、`-`、`_`、`.`。
fn provider_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ID_BYTES
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// 环境变量名：ASCII 字母或 `_` 开头，后面是 ASCII 字母、数字、`_`，最多
/// 128 字节。
fn environment_name(name: &str) -> bool {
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
fn endpoint(url: &str) -> bool {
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
fn truthy(value: &Value) -> bool {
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
fn settings(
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

/// `.claude.json` 里登录账号的邮箱；文件读不了或没有时不给，不让整个读取
/// 失败。
fn account_label(file: Option<&crate::configuration::Given>) -> Option<String> {
    let file = file.filter(|file| file.exists)?;
    let text = read_text(&file.path, MAX_STATE).ok()??;
    let state = json_object(&text)?;
    state
        .get("oauthAccount")?
        .get("emailAddress")?
        .as_str()
        .filter(|label| name_ok(label))
        .map(str::to_string)
}

/// `env` 块里的字符串变量。
fn variable<'a>(env: &'a Map<String, Value>, name: &str) -> Option<&'a str> {
    env.get(name)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
}

/// 回答 `{agentID, files: [{id, path, exists}]}`：`settings.json` 里的模型和
/// 供应商。
pub fn read(params: &Value) -> Result<Value, FunctionError> {
    check_agent(params)?;
    let (state_file, settings_file) = given_files(params)?;
    let (settings, editable) = settings(settings_file.as_ref())?;
    let env = settings
        .get("env")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let from_env =
        |name: &str| json!({ "layer": "environment", "variable": name, "file": SETTINGS });
    // 作为地址回答了值的变量，不再放进 `environmentNames`。
    let mut shown = Vec::new();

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
        let mut provider = json!({ "id": CUSTOM, "name": CUSTOM_NAME, "builtIn": false,
            "source": from_env(BASE_URL) });
        if endpoint(url) {
            provider["baseUrl"] = url.into();
            shown.push(BASE_URL);
        }
        if let Some(key) = KEY_VARIABLES.iter().find(|key| env.contains_key(**key)) {
            provider["keyVariable"] = (*key).into();
        }
        let headers = header_names(variable(&env, CUSTOM_HEADERS).unwrap_or_default());
        if !headers.is_empty() {
            provider["headerNames"] = headers.into();
        }
        providers.push(provider);
        if current.is_none() {
            current = Some(json!({ "id": CUSTOM, "source": from_env(BASE_URL) }));
        }
    }
    let current =
        current.unwrap_or_else(|| json!({ "id": "firstParty", "source": { "layer": "default" } }));

    let mut answer = Map::new();
    answer.insert("format".into(), "litheAgentProviders".into());
    answer.insert("version".into(), 0.into());
    let model = match variable(&env, MODEL) {
        Some(model) => name_ok(model).then(|| json!({ "id": model, "source": from_env(MODEL) })),
        None => settings
            .get("model")
            .and_then(Value::as_str)
            .filter(|model| name_ok(model))
            .map(|model| json!({ "id": model, "source": { "layer": "user", "file": SETTINGS } })),
    };
    if let Some(model) = model {
        answer.insert("model".into(), model);
    }
    // 只有用自己的接口、也没在设置里配别的密钥时，登录的账号才是在用的那个。
    let signed_in = current["id"] == "firstParty"
        && !KEY_VARIABLES.iter().any(|key| env.contains_key(*key))
        && !settings.contains_key("apiKeyHelper");
    answer.insert("provider".into(), current);
    answer.insert("providers".into(), providers.into());
    answer.insert("profiles".into(), json!([]));
    if signed_in {
        if let Some(label) = account_label(state_file.as_ref()) {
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
    let mut targets = Map::new();
    if editable {
        targets.insert("providers".into(), SETTINGS.into());
        targets.insert("model".into(), SETTINGS.into());
    }
    answer.insert("targets".into(), Value::Object(targets));
    Ok(Value::Object(answer))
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

enum Change {
    /// 自定义接口的新地址；`None` 表示不改。
    Endpoint(Option<String>, Option<String>),
    Model(String),
}

impl Change {
    fn of(change: &Value) -> Result<Self, FunctionError> {
        let object = change.as_object().ok_or_else(invalid_params)?;
        let only = |key: &str| {
            if object.keys().all(|k| k == "op" || k == key) {
                Ok(())
            } else {
                Err(invalid_params())
            }
        };
        match change["op"].as_str() {
            Some("setModel") => {
                only("model")?;
                change["model"]
                    .as_str()
                    .filter(|model| name_ok(model))
                    .map(|model| Self::Model(model.to_string()))
                    .ok_or_else(invalid_params)
            }
            Some("updateProvider") => {
                only("provider")?;
                let provider = change["provider"].as_object().ok_or_else(invalid_params)?;
                if provider.keys().any(|key| {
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
                if provider.get("id").and_then(Value::as_str).is_none()
                    || provider.get("name").and_then(Value::as_str).is_none()
                {
                    return Err(invalid_params());
                }
                // 只有自定义接口能改，且只能改地址：名字是固定的，协议和开关
                // 不存在，密钥变量要用户在 CLI 的配置里自己换。
                if provider["id"] != CUSTOM
                    || provider["name"] != CUSTOM_NAME
                    || provider.contains_key("protocol")
                    || provider.contains_key("enabled")
                {
                    return Err(unsupported_change());
                }
                let url = match provider.get("baseUrl") {
                    None => None,
                    Some(Value::String(url)) if endpoint(url) => Some(url.clone()),
                    Some(_) => return Err(invalid_params()),
                };
                let key = match provider.get("keyVariable") {
                    None => None,
                    Some(Value::String(key)) if environment_name(key) => Some(key.clone()),
                    Some(_) => return Err(invalid_params()),
                };
                Ok(Self::Endpoint(url, key))
            }
            Some(
                "addProvider" | "removeProvider" | "setProviderEnabled" | "setProvider"
                | "setProfile",
            ) => Err(unsupported_change()),
            _ => Err(invalid_params()),
        }
    }
}

/// 回答 `{agentID, file: {id, staging, exists}, change}`：改暂存副本，
/// 已经是要的样子时不动它。
pub fn edit(params: &Value) -> Result<Value, FunctionError> {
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
    let changed = match change {
        Change::Model(model) => {
            if root.get("model").and_then(Value::as_str) == Some(model.as_str()) {
                false
            } else {
                root.insert("model".into(), model.into());
                true
            }
        }
        Change::Endpoint(url, key) => {
            let env = root
                .get_mut("env")
                .and_then(Value::as_object_mut)
                .ok_or_else(not_found)?;
            let old = env
                .get(BASE_URL)
                .and_then(Value::as_str)
                .filter(|url| !url.is_empty())
                .ok_or_else(not_found)?;
            // 密钥变量回答的是块里已有的那个，改不了。
            let current_key = KEY_VARIABLES
                .iter()
                .find(|name| env.contains_key(**name))
                .map(|name| name.to_string());
            if key != current_key {
                return Err(unsupported_change());
            }
            match url {
                Some(url) if url == old => false,
                Some(url) => {
                    env.insert(BASE_URL.into(), url.into());
                    true
                }
                // 不给地址：只有原地址本来就不回答（带凭据）时才说得通，
                // 那就留着它；否则就是要删掉这个接口，不支持。
                None if !endpoint(old) => false,
                None => return Err(unsupported_change()),
            }
        }
    };
    if changed {
        let line_break = text.trim().is_empty() || text.ends_with('\n');
        let written = json_text(root, &indent_of(&text), line_break)?;
        std::fs::write(&staging, written).map_err(|_| write_failed())?;
    }
    Ok(json!({ "format": "litheAgentProvidersEdit", "version": 0, "changed": changed }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::fs;
    use std::path::Path;
    use std::sync::atomic::{AtomicU32, Ordering};

    /// 一个测试独用的目录，测试结束就删掉。
    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let dir = std::env::temp_dir().join(format!(
                "lithe-claude-providers-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(dir.join(".claude")).expect("scratch");
            Self(dir)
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

        fn read(&self) -> Value {
            let answer = read(&json!({ "agentID": "claude", "files": [
                { "id": STATE, "path": self.state(), "exists": self.state().exists() },
                { "id": SETTINGS, "path": self.settings(), "exists": self.settings().exists() },
            ] }))
            .unwrap_or_else(|error| panic!("{}", code(&error)));
            check_snapshot(&answer);
            answer
        }

        /// 像 Core 那样改：先改暂存副本（这里就是文件本身），再读回来看
        /// 修改是否显示出来。
        fn edit(&self, change: Value) -> Result<bool, String> {
            let changed = edit(&json!({ "agentID": "claude",
                "file": { "id": SETTINGS, "staging": self.settings(),
                          "exists": self.settings().exists() },
                "change": change.clone() }))
            .map(|answer| {
                assert_eq!(answer["format"], "litheAgentProvidersEdit");
                answer["changed"] == true
            })
            .map_err(|error| code(&error))?;
            let answer = self.read();
            let shows = match change["op"].as_str() {
                Some("setModel") => answer["model"]["id"] == change["model"],
                Some("updateProvider") => answer["providers"]
                    .as_array()
                    .expect("providers")
                    .iter()
                    .find(|provider| provider["id"] == change["provider"]["id"])
                    .is_some_and(|found| {
                        ["name", "baseUrl", "protocol", "keyVariable"]
                            .iter()
                            .all(|key| found[key] == change["provider"][key])
                    }),
                op => panic!("{op:?}"),
            };
            assert!(shows, "{change} does not show");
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
            .find(|part| part.starts_with("claude."))
            .unwrap_or(&text)
            .to_string()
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
                "targets",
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
        known(
            &answer["targets"],
            &["providers", "model", "provider", "profile"],
        );
        for (_, file) in answer["targets"].as_object().expect("targets") {
            assert!(files.contains(&file.as_str().expect("file")));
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

    const STATE_JSON: &str = r#"{"oauthAccount":{"emailAddress":"someone@example.test","accountUuid":"synthetic-uuid"},"projects":{}}"#;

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
                "baseUrl": "https://gateway.example.test/anthropic",
                "keyVariable": "ANTHROPIC_AUTH_TOKEN", "headerNames": ["X-Team", "X-Trace"],
                "builtIn": false, "source":
                { "layer": "environment", "variable": "ANTHROPIC_BASE_URL", "file": "settings" } })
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
        // 用的不是自己登录的账号，就不给账号。
        assert!(answer.get("account").is_none());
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
        // 改地址，键序和缩进不变。
        assert_eq!(
            scratch.edit(
                json!({ "op": "updateProvider", "provider": { "id": "custom",
                "name": "ANTHROPIC_BASE_URL", "baseUrl": "https://other.example.test/v1",
                "keyVariable": "ANTHROPIC_AUTH_TOKEN" } })
            ),
            Ok(true)
        );
        assert_eq!(
            scratch.text(),
            r#"{
    "model": "opus",
    "env": {
        "ANTHROPIC_BASE_URL": "https://other.example.test/v1",
        "ANTHROPIC_AUTH_TOKEN": "synthetic-token-value",
        "ANTHROPIC_CUSTOM_HEADERS": "X-Team: synthetic-header-value\nX-Trace: synthetic-trace",
        "ANTHROPIC_MODEL": "glm-5",
        "API_TIMEOUT_MS": "600000"
    }
}
"#
        );
        let refused = |provider: Value| {
            scratch
                .edit(json!({ "op": "updateProvider", "provider": provider }))
                .map(|_| ())
        };
        assert_eq!(
            refused(json!({ "id": "custom", "name": "ANTHROPIC_BASE_URL",
                "baseUrl": "https://other.example.test/v1", "keyVariable": "ANTHROPIC_API_KEY" })),
            Err("claude.providers.unsupportedChange".into())
        );
        assert_eq!(
            refused(json!({ "id": "custom", "name": "ANTHROPIC_BASE_URL",
                "keyVariable": "ANTHROPIC_AUTH_TOKEN" })),
            Err("claude.providers.unsupportedChange".into())
        );
        assert_eq!(
            refused(json!({ "id": "custom", "name": "Gateway",
                "baseUrl": "https://other.example.test/v1" })),
            Err("claude.providers.unsupportedChange".into())
        );
    }

    #[test]
    fn a_credentialed_address_is_not_reported_and_stays() {
        let scratch = Scratch::new();
        fs::write(
            scratch.settings(),
            "{\n  \"env\": {\n    \"ANTHROPIC_BASE_URL\": \"https://u:synthetic-password@gw.example.test/?k=synthetic-key\"\n  }\n}\n",
        )
        .expect("settings");
        let answer = scratch.read();
        let custom = find(&answer, "custom");
        assert!(custom.get("baseUrl").is_none());
        assert_eq!(answer["environmentNames"], json!(["ANTHROPIC_BASE_URL"]));
        assert!(!answer.to_string().contains("synthetic"));
        assert_eq!(
            scratch.edit(json!({ "op": "updateProvider",
                "provider": { "id": "custom", "name": "ANTHROPIC_BASE_URL" } })),
            Ok(false)
        );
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
        assert_eq!(
            answer["targets"],
            json!({ "providers": "settings", "model": "settings" })
        );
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
        // 没有自定义接口时，更新它找不到。
        assert_eq!(
            scratch.edit(json!({ "op": "updateProvider", "provider":
                { "id": "custom", "name": "ANTHROPIC_BASE_URL", "baseUrl": "https://x.test" } })),
            Err("claude.providers.notFound".into())
        );
    }

    #[test]
    fn an_unparsable_settings_file_is_shown_but_not_changed() {
        let scratch = Scratch::new();
        fs::write(scratch.settings(), "{ not json").expect("settings");
        let answer = scratch.read();
        assert_eq!(answer["targets"], json!({}));
        let wrong = edit(&json!({ "agentID": "claude",
            "file": { "id": STATE, "staging": scratch.state(), "exists": false },
            "change": { "op": "setModel", "model": "m" } }));
        assert_eq!(
            wrong.map(|_| ()).map_err(|error| code(&error)),
            Err("claude.providers.wrongFile".into())
        );
        let unsupported = edit(&json!({ "agentID": "claude",
            "file": { "id": SETTINGS, "staging": scratch.settings(), "exists": true },
            "change": { "op": "setProvider", "id": "bedrock" } }));
        assert_eq!(
            unsupported.map(|_| ()).map_err(|error| code(&error)),
            Err("claude.providers.unsupportedChange".into())
        );
        assert_eq!(scratch.text(), "{ not json");
    }

    #[test]
    fn every_declared_operation_is_handled() {
        for op in OPERATIONS {
            let change = match op {
                "updateProvider" => json!({ "op": op, "provider":
                    { "id": "custom", "name": "ANTHROPIC_BASE_URL", "baseUrl": "https://x.test" } }),
                "setModel" => json!({ "op": op, "model": "m" }),
                _ => panic!("{op}"),
            };
            assert!(Change::of(&change).is_ok(), "{op}");
        }
    }
}
