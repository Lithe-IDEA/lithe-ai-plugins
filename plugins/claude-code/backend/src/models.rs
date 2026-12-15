//! Claude Code 的模型、推理强度、速度和 `/model` 菜单，供
//! `claude.providers.read` 列出、`claude.providers.edit` 修改。
//!
//! 依据本机 Claude Code 2.1.335 程序里的设置说明和内置模型目录：
//!
//! - 模型清单：Claude Code 没有能读的模型清单文件，内置阵容随订阅、供应商
//!   和版本变化，只在程序里。所以清单由插件维护：CLI 的四个系列别名
//!   `opus`、`sonnet`、`haiku`、`fable`（`--model` 和 `model` 都接受），
//!   接着是订阅带来的额外模型，最后是用户在 `settings.json` 的
//!   `modelPicker.options` 里自己写的行，和 CLI 菜单的先后一样。
//!   别名的推理强度、速度和上下文窗口照 2.1.335 内置目录里它们在
//!   Anthropic 自己的接口上指向的模型（`claude-opus-5-5`、
//!   `claude-sonnet-5-5`、`claude-haiku-5-5`、`claude-fable-5-2`）；在别的
//!   供应商上别名指向别的版本，所以只在用 Anthropic 自己的接口时列出，用
//!   别的供应商时不列，Core 就不限制设哪个模型。行的 `model` 或 `behavesAs`
//!   是这四个模型之一时照它，否则只给名字和说明。
//! - 额外模型：`.claude.json` 的 `additionalModelOptionsCache`，CLI 用
//!   Anthropic 账号登录后从服务器取来存下的 `{value, label, description,
//!   disabled?}`。`/model` 菜单把其中 `value` 是模型 ID、没停用的行排在内置
//!   阵容后面，和内置阵容是同一个模型的（别名本身、它指向的模型、带
//!   `[1m]` 或日期后缀的写法）不另列；`modelPicker` 替换内置阵容时也不列。
//!   这些都按 2.1.335 用合成的 `.claude.json` 跑 `initialize` 核对过。插件
//!   只读这个文件，从不写它。
//! - 推理强度：`modelSettings.<模型>.effortLevel`，取值 `low`、`medium`、
//!   `high`、`xhigh`（设置说明：“Persisted effort level for this model”；
//!   `max` 不能保存）。键是模型的规范名（别名换成它指向的模型，去掉
//!   `[1m]` 和日期后缀），CLI 的 `/effort` 也写这里。用户设置顶层的
//!   `effortLevel`（“Persisted effort level for supported models”）CLI 还在
//!   读，但只给旧模型（`LEGACY_EFFORT_MODELS`）和不是 Claude 模型名的模型
//!   用，而且排在它们自己的 `modelSettings` 后面。`env` 块里的
//!   `CLAUDE_CODE_EFFORT_LEVEL` 盖过它们。规范名不确定时（没设模型、别的
//!   供应商上的别名、不是 `claude-` 开头的 ID）拒绝修改；不是 Claude 模型名的
//!   模型照 CLI 回答顶层的值。修改和 CLI 的 `/effort` 一样只写
//!   `modelSettings`，不动顶层的值：它对这个模型不再生效，对别的旧模型照旧。
//! - 速度：顶层的 `fastMode`（“When true, fast mode is enabled. When absent
//!   or false, fast mode is off.”），CLI 把平常的速度叫 standard。`env` 块里
//!   的 `CLAUDE_CODE_DISABLE_FAST_MODE` 关掉快速模式。
//! - 菜单：`modelPicker`，`options` 是菜单里的行 `{model, label?,
//!   description?, behavesAs?}`；`replaceBuiltInOptions: true` 时菜单只有
//!   Default 和这些行，否则这些行排在内置阵容后面。所以没有 `modelPicker`
//!   或不替换内置阵容时，菜单里是列出的全部模型。
//!
//! 只写 `settings.json`；`.claude.json` 只读。

use lithe_plugin_sdk::FunctionError;
use serde_json::{json, Map, Value};

use crate::configuration::{invalid_file, invalid_params, name_ok, refusal, SETTINGS};

/// CLI 的系列别名：ID、菜单里的名字、它在 Anthropic 自己的接口上指向的模型、
/// 那个模型有没有快速模式。
pub struct Alias {
    pub id: &'static str,
    pub name: &'static str,
    pub canonical: &'static str,
    pub fast: bool,
}

/// Claude Code 2.1.335 的别名，按它菜单里的先后。
pub const ALIASES: [Alias; 4] = [
    Alias {
        id: "opus",
        name: "Opus",
        canonical: "claude-opus-5-5",
        fast: true,
    },
    Alias {
        id: "sonnet",
        name: "Sonnet",
        canonical: "claude-sonnet-5-5",
        fast: false,
    },
    Alias {
        id: "haiku",
        name: "Haiku",
        canonical: "claude-haiku-5-5",
        fast: false,
    },
    Alias {
        id: "fable",
        name: "Fable",
        canonical: "claude-fable-5-2",
        fast: true,
    },
];

/// 能保存的推理强度，由低到高，名字照 CLI 的叫法。
const EFFORTS: [(&str, &str); 4] = [
    ("low", "Low"),
    ("medium", "Medium"),
    ("high", "High"),
    ("xhigh", "Extra high"),
];
/// 四个模型没设推理强度时用的。
const DEFAULT_EFFORT: &str = "medium";
pub const STANDARD: &str = "standard";
pub const FAST: &str = "fast";
const SPEEDS: [(&str, &str); 2] = [(STANDARD, "Standard"), (FAST, "Fast")];
/// 四个模型的上下文窗口。
const CONTEXT_WINDOW: u64 = 1_000_000;
/// 列出的模型由哪个供应商提供：别名的细节是 Anthropic 自己的接口上的。
const FIRST_PARTY: &str = "firstParty";

const EFFORT_VARIABLE: &str = "CLAUDE_CODE_EFFORT_LEVEL";
const NO_FAST_VARIABLE: &str = "CLAUDE_CODE_DISABLE_FAST_MODE";
const MODEL_SETTINGS: &str = "modelSettings";
const EFFORT_LEVEL: &str = "effortLevel";
const FAST_MODE: &str = "fastMode";
const PICKER: &str = "modelPicker";
/// Description Lithe gives every `/model` row it writes.
const VIA_LITHE: &str = "via Lithe";
const OPTIONS: &str = "options";
const REPLACE: &str = "replaceBuiltInOptions";
/// `.claude.json` 里订阅带来的额外模型。
const EXTRA_OPTIONS: &str = "additionalModelOptionsCache";

/// 用户设置顶层的 `effortLevel` 还管的旧模型（规范名），照 2.1.335 程序里的
/// 名单。不是 Claude 模型名的模型 CLI 也用顶层的值，见 `legacy_effort`。
const LEGACY_EFFORT_MODELS: [&str; 19] = [
    "claude-3-5-haiku",
    "claude-3-5-sonnet",
    "claude-3-7-sonnet",
    "claude-haiku-4-5",
    "claude-sonnet-4-0",
    "claude-sonnet-4-5",
    "claude-sonnet-4-6",
    "claude-sonnet-5",
    "claude-opus-4-0",
    "claude-opus-4-1",
    "claude-opus-4-5",
    "claude-opus-4-6",
    "claude-opus-4-7",
    "claude-opus-4-8",
    "claude-opus-5",
    "claude-fable-5",
    "claude-fable-5-1",
    "claude-mythos-5",
    "claude-mythos-5-1",
];
/// 较早装的 Claude Code（`.claude.json` 没有 `firstStartVersion`）里，这几个
/// 模型固定用自己的默认推理强度，顶层的值不管它们，除非 `.claude.json` 里
/// 对应的键解除了固定。
const PINNED_EFFORT_MODELS: [(&str, &str); 3] = [
    ("claude-opus-4-7", "unpinOpus47LaunchEffort"),
    ("claude-opus-4-8", "unpinOpus48LaunchEffort"),
    ("claude-fable-5", "unpinFable5LaunchEffort"),
];
/// 顶层 `effortLevel` 能取的值；别的值 CLI 当它没写。
const LEGACY_EFFORTS: [&str; 4] = ["low", "medium", "high", "xhigh"];
// Core 对回答的限制。
const MAX_MODELS: usize = 512;
const MAX_DESCRIPTION_CHARS: usize = 1024;
const MAX_LEVEL_BYTES: usize = 64;

fn effort_needs_model() -> FunctionError {
    refusal(
        "claude.providers.effortNeedsModel",
        "Claude Code keeps the reasoning effort per model; choose a model Lithe lists first.",
    )
}

fn menu_row_kept() -> FunctionError {
    refusal(
        "claude.providers.menuRowKept",
        "A row of modelPicker.options in settings.json was written by hand; remove it there to hide its model.",
    )
}

/// 推理强度或速度的 ID：1–64 字节的 ASCII 字母、数字、`-`、`_`、`.`、`+`。
pub fn level_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_LEVEL_BYTES
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'+'))
}

/// CLI 的开关变量算不算开着。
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

/// 去掉 `[1m]` 和 `-YYYYMMDD` 日期后缀的小写模型名。
fn bare(model: &str) -> String {
    let model = model.trim().to_ascii_lowercase();
    let model = model.strip_suffix("[1m]").unwrap_or(&model);
    match model.rsplit_once('-') {
        Some((name, date)) if date.len() == 8 && date.bytes().all(|b| b.is_ascii_digit()) => {
            name.to_string()
        }
        _ => model.to_string(),
    }
}

/// `model` 是哪个别名，或它指向的模型。
fn known(model: &str) -> Option<&'static Alias> {
    let model = bare(model);
    ALIASES
        .iter()
        .find(|alias| model == alias.id || model == alias.canonical)
}

/// `modelSettings` 里 `model` 的键：它的规范名。别名只在 Anthropic 自己的
/// 接口上知道指向哪个模型；不是 `claude-` 开头的 ID 不知道规范名。
pub fn effort_key(model: &str, first_party: bool) -> Option<String> {
    let model = bare(model);
    if let Some(alias) = ALIASES.iter().find(|alias| model == alias.id) {
        return first_party.then(|| alias.canonical.to_string());
    }
    let named = model.strip_prefix("claude-").is_some_and(|rest| {
        !rest.is_empty()
            && rest
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    });
    named.then_some(model)
}

/// 订阅带来的一个额外模型：`/model` 菜单里的模型 ID、名字和说明。
#[derive(Clone, Debug, PartialEq)]
pub struct Extra {
    pub id: String,
    pub name: Option<String>,
    pub description: Option<String>,
}

/// 能回答的说明：非空、不超过 Core 的上限、没有 NUL。
fn description_ok(text: &str) -> bool {
    !text.is_empty() && text.chars().count() <= MAX_DESCRIPTION_CHARS && !text.contains('\0')
}

/// `.claude.json`（`state`）里 CLI 会放进 `/model` 菜单的额外模型，按先后。
/// 只认 CLI 认的行（`value` 是字符串或 `null`，`label`、`description` 是
/// 字符串），去掉 `value` 是 `null`（Default）、停用的、和内置阵容是同一个
/// 模型的和重复的行。
pub fn extras(state: &Map<String, Value>) -> Vec<Extra> {
    let mut extras: Vec<Extra> = Vec::new();
    for row in state
        .get(EXTRA_OPTIONS)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(row) = row.as_object() else {
            continue;
        };
        let (Some(label), Some(description)) = (
            row.get("label").and_then(Value::as_str),
            row.get("description").and_then(Value::as_str),
        ) else {
            continue;
        };
        let Some(id) = row
            .get("value")
            .and_then(Value::as_str)
            .filter(|id| name_ok(id))
        else {
            continue;
        };
        if row.get("disabled") == Some(&Value::Bool(true))
            || known(id).is_some()
            || extras.iter().any(|extra| extra.id == id)
        {
            continue;
        }
        if extras.len() >= MAX_MODELS {
            break;
        }
        extras.push(Extra {
            id: id.to_string(),
            name: Some(label.trim())
                .filter(|label| name_ok(label))
                .map(str::to_string),
            description: Some(description)
                .filter(|text| description_ok(text))
                .map(str::to_string),
        });
    }
    extras
}

/// 一个列出的模型；`like` 是它照着的别名。
fn listed_model(
    id: &str,
    name: Option<&str>,
    description: Option<&str>,
    like: Option<&Alias>,
) -> Value {
    let mut model = Map::new();
    model.insert("id".into(), id.into());
    if let Some(name) = name {
        model.insert("name".into(), name.into());
    }
    if let Some(alias) = like {
        let mut speeds = vec![STANDARD];
        if alias.fast {
            speeds.push(FAST);
        }
        model.insert("provider".into(), FIRST_PARTY.into());
        model.insert(
            "efforts".into(),
            json!(EFFORTS.iter().map(|(id, _)| *id).collect::<Vec<_>>()),
        );
        model.insert("defaultEffort".into(), DEFAULT_EFFORT.into());
        model.insert("speeds".into(), json!(speeds));
        model.insert("defaultSpeed".into(), STANDARD.into());
        model.insert("contextWindow".into(), CONTEXT_WINDOW.into());
    }
    if let Some(description) = description {
        model.insert("description".into(), description.into());
    }
    Value::Object(model)
}

/// `modelPicker`：没有时是 `None`；不是 CLI 认的样子时 CLI 不用它，这里也
/// 当它没有。
fn picker(settings: &Map<String, Value>) -> Option<&Map<String, Value>> {
    settings
        .get(PICKER)?
        .as_object()
        .filter(|picker| picker.get(OPTIONS).is_some_and(Value::is_array))
}

/// 行的模型 ID；不是对象或没有像样的 `model` 时是 `None`。
fn row_model(row: &Value) -> Option<&str> {
    row.get("model")?.as_str().filter(|model| name_ok(model))
}

/// 用户写的菜单行，按先后。
fn rows(settings: &Map<String, Value>) -> impl Iterator<Item = &Value> {
    picker(settings)
        .and_then(|picker| picker[OPTIONS].as_array())
        .into_iter()
        .flatten()
        .filter(|row| row_model(row).is_some())
}

/// 列出的模型：只在用 Anthropic 自己的接口时列出别名、额外模型和菜单行。
/// 额外模型由 Anthropic 自己的接口提供，`provider` 是 `firstParty`；它们和
/// 内置阵容不是同一个模型，插件不知道它们的推理强度和速度，只给名字和
/// 说明。
pub fn listed(settings: &Map<String, Value>, extras: &[Extra], first_party: bool) -> Vec<Value> {
    if !first_party {
        return Vec::new();
    }
    let mut models: Vec<Value> = ALIASES
        .iter()
        .map(|alias| listed_model(alias.id, Some(alias.name), None, Some(alias)))
        .collect();
    for extra in extras {
        if models.len() >= MAX_MODELS || models.iter().any(|model| model["id"] == extra.id) {
            continue;
        }
        let mut model = listed_model(
            &extra.id,
            extra.name.as_deref(),
            extra.description.as_deref(),
            None,
        );
        model["provider"] = FIRST_PARTY.into();
        models.push(model);
    }
    for row in rows(settings) {
        let id = row_model(row).unwrap_or_default();
        if models.len() >= MAX_MODELS || models.iter().any(|model| model["id"] == id) {
            continue;
        }
        let text = |key: &str| row.get(key).and_then(Value::as_str);
        let name = text("label").filter(|label| name_ok(label));
        let description = text("description").filter(|text| description_ok(text));
        let like = text("behavesAs").and_then(known).or_else(|| known(id));
        models.push(listed_model(id, name, description, like));
    }
    models
}

/// CLI 菜单里列出的模型：替换内置阵容时是有行的那些，否则是全部。
pub fn menu(settings: &Map<String, Value>, listed: &[Value]) -> Vec<Value> {
    let replaced =
        picker(settings).is_some_and(|picker| picker.get(REPLACE) == Some(&Value::Bool(true)));
    listed
        .iter()
        .filter(|model| {
            !replaced || rows(settings).any(|row| row_model(row) == model["id"].as_str())
        })
        .map(|model| model["id"].clone())
        .collect()
}

pub fn efforts() -> Vec<Value> {
    EFFORTS
        .iter()
        .map(|(id, name)| json!({ "id": id, "name": name }))
        .collect()
}

pub fn speeds() -> Vec<Value> {
    SPEEDS
        .iter()
        .map(|(id, name)| json!({ "id": id, "name": name }))
        .collect()
}

fn from_env(variable: &str) -> Value {
    json!({ "layer": "environment", "variable": variable, "file": SETTINGS })
}

fn from_settings() -> Value {
    json!({ "layer": "user", "file": SETTINGS })
}

/// `modelSettings` 里键 `key` 的推理强度，CLI 的先后：规范名本身的键优先，
/// 其次是第一个指向它的别的写法。
fn saved_effort<'a>(
    settings: &'a Map<String, Value>,
    key: &str,
    first_party: bool,
) -> Option<&'a str> {
    let saved = settings.get(MODEL_SETTINGS)?.as_object()?;
    let effort = |entry: &'a Value| {
        entry
            .get(EFFORT_LEVEL)
            .and_then(Value::as_str)
            .filter(|effort| level_id(effort))
    };
    if let Some(entry) = saved.get(key) {
        if let Some(effort) = effort(entry) {
            return Some(effort);
        }
    }
    saved
        .iter()
        .filter(|(spelling, _)| effort_key(spelling, first_party).as_deref() == Some(key))
        .find_map(|(_, entry)| effort(entry))
}

/// 不是 Claude 模型名的模型 `model` 在 `modelSettings` 里的推理强度：键去掉
/// `[1m]` 和日期后缀后和它一样的那一项。
fn saved_other_effort<'a>(settings: &'a Map<String, Value>, model: &str) -> Option<&'a str> {
    let model = bare(model);
    settings
        .get(MODEL_SETTINGS)?
        .as_object()?
        .iter()
        .filter(|(spelling, _)| bare(spelling) == model)
        .find_map(|(_, entry)| {
            entry
                .get(EFFORT_LEVEL)
                .and_then(Value::as_str)
                .filter(|effort| level_id(effort))
        })
}

/// 用户设置顶层的 `effortLevel`：只认 CLI 认的四个值。
fn top_level_effort(settings: &Map<String, Value>) -> Option<&str> {
    settings
        .get(EFFORT_LEVEL)
        .and_then(Value::as_str)
        .filter(|effort| LEGACY_EFFORTS.contains(effort))
}

/// 顶层 `effortLevel` 管不管规范名为 `key` 的 Claude 模型：在旧模型名单里，
/// 而且没有被较早安装的固定挡住。`.claude.json` 读不到时当它没有
/// `firstStartVersion`，和 CLI 读不到它时一样。
fn legacy_effort_applies(key: &str, state: Option<&Map<String, Value>>) -> bool {
    if !LEGACY_EFFORT_MODELS.contains(&key) {
        return false;
    }
    let early_install = state.is_none_or(|state| !state.contains_key("firstStartVersion"));
    !(early_install
        && PINNED_EFFORT_MODELS.iter().any(|(model, unpinned)| {
            *model == key
                && state.is_none_or(|state| state.get(*unpinned) != Some(&Value::Bool(true)))
        }))
}

/// 模型 `model` 在用的推理强度，按 CLI 的先后：`env` 块的变量；模型自己在
/// `modelSettings` 里的；旧模型和不是 Claude 模型名的模型用顶层的
/// `effortLevel`；最后是四个模型的默认值。`state` 是 `.claude.json`。
pub fn effort(
    settings: &Map<String, Value>,
    env: &Map<String, Value>,
    model: Option<&str>,
    first_party: bool,
    state: Option<&Map<String, Value>>,
) -> Option<Value> {
    if let Some(effort) = env
        .get(EFFORT_VARIABLE)
        .and_then(Value::as_str)
        .map(|effort| effort.trim().to_ascii_lowercase())
        .filter(|effort| level_id(effort))
    {
        return Some(json!({ "id": effort, "source": from_env(EFFORT_VARIABLE) }));
    }
    let model = model?;
    let user = |effort: &str| json!({ "id": effort, "source": from_settings() });
    match effort_key(model, first_party) {
        Some(key) => {
            if let Some(effort) = saved_effort(settings, &key, first_party) {
                return Some(user(effort));
            }
            if legacy_effort_applies(&key, state) {
                if let Some(effort) = top_level_effort(settings) {
                    return Some(user(effort));
                }
            }
        }
        // 别的供应商上的别名指向哪个模型不确定。
        None if ALIASES.iter().any(|alias| alias.id == bare(model)) => return None,
        // 不是 Claude 模型名：CLI 先看它自己的 `modelSettings`，再用顶层的。
        None if !bare(model).starts_with("claude-") => {
            return saved_other_effort(settings, model)
                .or_else(|| top_level_effort(settings))
                .map(user);
        }
        None => return None,
    }
    (first_party && known(model).is_some())
        .then(|| json!({ "id": DEFAULT_EFFORT, "source": { "layer": "default" } }))
}

/// 在用的速度。
pub fn speed(settings: &Map<String, Value>, env: &Map<String, Value>) -> Value {
    if env.get(NO_FAST_VARIABLE).is_some_and(truthy) {
        return json!({ "id": STANDARD, "source": from_env(NO_FAST_VARIABLE) });
    }
    match settings.get(FAST_MODE) {
        Some(Value::Bool(true)) => json!({ "id": FAST, "source": from_settings() }),
        Some(Value::Bool(false)) => json!({ "id": STANDARD, "source": from_settings() }),
        _ => json!({ "id": STANDARD, "source": { "layer": "default" } }),
    }
}

// ---------------------------------------------------------------------------
// 修改。

/// 把模型 `model` 的推理强度写成 `effort`。
pub fn set_effort(
    root: &mut Map<String, Value>,
    model: Option<&str>,
    first_party: bool,
    effort: &str,
) -> Result<(), FunctionError> {
    let key = model
        .and_then(|model| effort_key(model, first_party))
        .ok_or_else(effort_needs_model)?;
    let saved = root
        .entry(MODEL_SETTINGS)
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(invalid_file)?;
    let entry = saved
        .entry(key)
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(invalid_file)?;
    if entry.get(EFFORT_LEVEL).and_then(Value::as_str) != Some(effort) {
        entry.insert(EFFORT_LEVEL.into(), effort.into());
    }
    Ok(())
}

/// 把速度写成 `speed`：快速模式写 `fastMode: true`；标准速度在开着快速
/// 模式时写 `false`，本来就没开时不动文件。
pub fn set_speed(root: &mut Map<String, Value>, speed: &str) -> Result<(), FunctionError> {
    match speed {
        FAST => {
            if root.get(FAST_MODE) != Some(&Value::Bool(true)) {
                root.insert(FAST_MODE.into(), true.into());
            }
        }
        STANDARD => {
            if root
                .get(FAST_MODE)
                .is_some_and(|on| *on != Value::Bool(false))
            {
                root.insert(FAST_MODE.into(), false.into());
            }
        }
        _ => return Err(invalid_params()),
    }
    Ok(())
}

/// Lithe 给模型 `model` 写的菜单行里的名字：别名的名字，或额外模型在
/// `.claude.json` 里的名字。外层的 `None` 表示 Lithe 不给这个模型写行。
fn plain_row_name<'a>(model: &str, extras: &'a [Extra]) -> Option<Option<&'a str>> {
    if let Some(alias) = ALIASES.iter().find(|alias| alias.id == model) {
        return Some(Some(alias.name));
    }
    extras
        .iter()
        .find(|extra| extra.id == model)
        .map(|extra| extra.name.as_deref())
}

/// 行是不是 Lithe 写的那种：模型是别名或知道的额外模型，只有 `model`，
/// 或再加上它的名字。
fn plain_row(row: &Value, extras: &[Extra]) -> bool {
    if lithe_row(row) {
        return true;
    }
    let Some(row) = row.as_object() else {
        return false;
    };
    let Some(name) = row
        .get("model")
        .and_then(Value::as_str)
        .and_then(|model| plain_row_name(model, extras))
    else {
        return false;
    };
    row.iter().all(|(key, value)| match key.as_str() {
        "model" => true,
        "label" => name.is_some_and(|name| value == name),
        _ => false,
    })
}

fn lithe_row(row: &Value) -> bool {
    row_model(row).is_some()
        && row.as_object().is_some_and(|row| {
            row.get("description").and_then(Value::as_str) == Some(VIA_LITHE)
                && row
                    .iter()
                    .all(|(key, _)| ["model", "label", "description"].contains(&key.as_str()))
        })
}

/// 供应商的菜单只认带标记的行，不能用顶层模型目录或当前模型推断。
pub fn provider_menu(settings: &Map<String, Value>) -> Vec<&str> {
    let mut seen = std::collections::BTreeSet::new();
    rows(settings)
        .filter(|row| lithe_row(row))
        .filter_map(row_model)
        .filter(|id| seen.insert(*id))
        .take(MAX_MODELS)
        .collect()
}

/// 用户自己的菜单不接管；混合菜单只更新带标记的行，不改其他行和设置。
pub fn set_provider_menu(
    root: &mut Map<String, Value>,
    models: &[String],
) -> Result<(), FunctionError> {
    let options = models
        .iter()
        .map(|model| json!({ "model": model, "label": model, "description": VIA_LITHE }));
    let Some(picker) = root.get_mut(PICKER) else {
        if !models.is_empty() {
            root.insert(
                PICKER.into(),
                json!({ OPTIONS: options.collect::<Vec<_>>(), REPLACE: true }),
            );
        }
        return Ok(());
    };
    let picker = picker.as_object_mut().ok_or_else(invalid_file)?;
    let Some(options_value) = picker.get_mut(OPTIONS) else {
        return Ok(());
    };
    let rows = options_value.as_array_mut().ok_or_else(invalid_file)?;
    if !rows.iter().any(lithe_row) {
        return Ok(());
    }
    rows.retain(|row| !lithe_row(row));
    rows.extend(options);
    if rows.is_empty() {
        picker.shift_remove(OPTIONS);
        if picker.get(REPLACE) == Some(&Value::Bool(true)) {
            picker.shift_remove(REPLACE);
        }
        if picker.is_empty() {
            root.shift_remove(PICKER);
        }
    }
    Ok(())
}

/// 让 CLI 的菜单只显示 `shown`（Core 按列出的先后给）。内置阵容和额外模型
/// 都显示时不替换内置阵容，去掉 Lithe 写的行，`modelPicker` 空了就删掉；
/// 否则替换内置阵容，为每个显示的模型留下原来的行，没有就加一行。用户自己
/// 写的行不删：要藏它的模型时拒绝。
///
/// `extras` 是最近一次读取时 `.claude.json` 里的额外模型；`edit` 只拿到
/// `settings.json`，所以由调用方记着。还不知道时（`None`）不能断定没有藏着的
/// 额外模型：Core 核对过、这里没列出的 ID 当作额外模型照样加行，也不撤掉
/// 替换，菜单照样只显示 `shown`。
pub fn set_menu(
    root: &mut Map<String, Value>,
    extras: Option<&[Extra]>,
    first_party: bool,
    shown: &[String],
) -> Result<(), FunctionError> {
    if root.contains_key(PICKER) && picker(root).is_none() {
        return Err(invalid_file());
    }
    let known_extras = extras.unwrap_or_default();
    let listed = listed(root, known_extras, first_party);
    let listed_ids: Vec<&str> = listed
        .iter()
        .filter_map(|model| model["id"].as_str())
        .collect();
    if shown
        .iter()
        .any(|id| !listed_ids.contains(&id.as_str()) && (extras.is_some() || !first_party))
    {
        return Err(invalid_params());
    }
    let is_shown = |id: &str| shown.iter().any(|shown| shown == id);
    let old: Vec<Value> = picker(root)
        .and_then(|picker| picker[OPTIONS].as_array())
        .cloned()
        .unwrap_or_default();
    // 要藏的模型的行：Lithe 写的行可以删，别的行不删。
    if old.iter().any(|row| {
        row_model(row).is_some_and(|model| !is_shown(model)) && !plain_row(row, known_extras)
    }) {
        return Err(menu_row_kept());
    }
    let every_offered = extras.is_some()
        && ALIASES.iter().all(|alias| is_shown(alias.id))
        && known_extras.iter().all(|extra| is_shown(&extra.id));
    let options: Vec<Value> = if every_offered {
        old.into_iter()
            .filter(|row| !plain_row(row, known_extras))
            .collect()
    } else {
        let mut options = Vec::new();
        for id in shown {
            let kept: Vec<&Value> = old
                .iter()
                .filter(|row| row_model(row) == Some(id.as_str()))
                .collect();
            if kept.is_empty() {
                let mut row = json!({ "model": id });
                if let Some(Some(name)) = plain_row_name(id, known_extras) {
                    row["label"] = name.into();
                }
                options.push(row);
            } else {
                options.extend(kept.into_iter().cloned());
            }
        }
        // CLI 不认的行原样留在后面。
        options.extend(old.iter().filter(|row| row_model(row).is_none()).cloned());
        options
    };

    let picker = root
        .entry(PICKER)
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(invalid_file)?;
    if every_offered {
        picker.shift_remove(REPLACE);
    } else if picker.get(REPLACE) != Some(&Value::Bool(true)) {
        picker.insert(REPLACE.into(), true.into());
    }
    if picker.get(OPTIONS).and_then(Value::as_array) != Some(&options) {
        picker.insert(OPTIONS.into(), options.into());
    }
    let empty = picker.len() == 1 && picker[OPTIONS].as_array().is_some_and(Vec::is_empty);
    if empty {
        root.shift_remove(PICKER);
    }
    Ok(())
}
