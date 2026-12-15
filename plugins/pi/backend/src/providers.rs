//! Pi's models, model providers, and the model and provider it uses, for
//! Lithe's AI management window.
//!
//! Pi keeps custom providers in `models.json` (`providers`, keyed by ID) and
//! the model and provider it uses in `settings.json` (`defaultModel`,
//! `defaultProvider`), both in the agent directory. A provider's key is
//! written in its `apiKey` field, which Pi reads three ways: the key itself,
//! `$NAME` or `${NAME}` for an environment variable, and `!command` for the
//! output of a command. Only the variable name is reported; a command is
//! never run and its output never read.
//!
//! Pi has no profiles and no on/off switch for a provider, so neither is
//! reported or changed. Built-in providers are not in `models.json`, so they
//! are not listed. Keys are write-only: a read reports only `keySet`, and
//! `auth.json`, where Pi keeps signed-in credentials, is never opened.
//!
//! Each provider reports the IDs its `models` lists, and `setProviderModels`
//! makes that list exactly the models Core gives: the global models the user
//! activated for Pi, which Pi's own model switch then offers.
//!
//! The models of a custom provider in use, the thinking levels Pi offers and
//! the one it starts with are reported, and the level set in
//! `settings.json`, as `models.rs` describes.
//!
//! Each file is read the way Pi reads it, `//` comments and trailing commas
//! of `models.json` included, and a change keeps the comments, as `jsonc.rs`
//! describes; a change that cannot keep them is refused and writes nothing.

use std::fs;
use std::path::{Path, PathBuf};

use lithe_plugin_sdk::{FunctionError, PluginError};
use serde_json::{json, Map, Value};

use crate::configuration::{
    check_agent, declared_file, invalid_params, MAX_FILE, MODELS, SETTINGS,
};
use crate::jsonc::{self, json_text, Syntax};
use crate::models;
use crate::settings::known_level;

pub const READ: &str = "pi.providers.read";
pub const EDIT: &str = "pi.providers.edit";

/// The changes the manifest declares; the tests check the manifest lists
/// exactly these.
#[cfg(test)]
pub const OPERATIONS: [&str; 7] = [
    "addProvider",
    "updateProvider",
    "removeProvider",
    "setProviderModels",
    "setModel",
    "setEffort",
    "setProvider",
];

/// Core's limits on the answer.
const MAX_PROVIDERS: usize = 64;
const MAX_NAMES: usize = 64;
/// Core's limits on the models listed under a provider and on a context
/// window.
const MAX_LISTED: usize = 512;
const MAX_CONTEXT_WINDOW: u64 = 1_000_000_000;
/// Core's limits on a key and a model name.
const MAX_KEY: usize = 1024;
const MAX_MODEL: usize = 128;
/// Core's limit on an endpoint.
const MAX_URL: usize = 2048;

fn refusal(code: &str, message: &str) -> FunctionError {
    PluginError::new(code, message).into()
}

fn wrong_file() -> FunctionError {
    refusal(
        "pi.providers.wrongFile",
        "The change belongs to another file of Pi's configuration.",
    )
}

fn invalid_file() -> FunctionError {
    refusal(
        "pi.providers.invalidFile",
        "models.json or settings.json is not a JSON object Pi can read.",
    )
}

fn unreadable() -> FunctionError {
    refusal(
        "pi.providers.unreadableFile",
        "models.json or settings.json could not be read.",
    )
}

fn write_failed() -> FunctionError {
    refusal(
        "pi.providers.writeFailed",
        "The staged file could not be written.",
    )
}

fn comments_not_kept() -> FunctionError {
    refusal(
        "pi.providers.commentsNotKept",
        "models.json has comments or trailing commas that this change cannot keep; \
         make the change in the file itself.",
    )
}

fn invalid_change() -> FunctionError {
    refusal(
        "pi.providers.invalidChange",
        "The change does not name the fields its operation takes.",
    )
}

fn invalid_key() -> FunctionError {
    refusal(
        "pi.providers.invalidKey",
        "The key is empty, too long or holds a control character.",
    )
}

fn provider_exists() -> FunctionError {
    refusal(
        "pi.providers.providerExists",
        "models.json already configures a provider of this ID.",
    )
}

fn unknown_provider() -> FunctionError {
    refusal(
        "pi.providers.unknownProvider",
        "models.json configures no provider of this ID.",
    )
}

// ---------------------------------------------------------------------------
// Names and values, checked the way Core checks them.

/// A provider ID or header name: 1–128 bytes of ASCII letters, digits, `-`,
/// `_` and `.`.
pub(crate) fn identifier(name: &str) -> bool {
    (1..=128).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

/// The presets Lithe offers when the user adds a provider: one for each basic
/// protocol Pi speaks, by pi-ai 1.8.0's `KnownApi` names, without an address
/// or a key, which the user gives. No vendor or relay is listed. `wire` is
/// Lithe's base protocol name: a provider in Lithe's global provider library
/// that speaks one of them shows in this agent's model picker by it.
fn presets() -> Vec<Value> {
    [
        (
            "openai-completions",
            "OpenAI Chat Completions",
            "chatCompletions",
        ),
        ("openai-responses", "OpenAI Responses", "responses"),
        (
            "anthropic-messages",
            "Anthropic Messages",
            "anthropicMessages",
        ),
        (
            "google-generative-ai",
            "Google Gemini",
            "geminiGenerateContent",
        ),
    ]
    .into_iter()
    .map(|(api, name, wire)| json!({ "id": api, "name": name, "protocol": api, "wire": wire }))
    .collect()
}

/// A protocol name Pi takes as `api`: 1–64 bytes of ASCII letters, digits,
/// `-`, `_`, `.` and `+`.
pub(crate) fn api_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'+'))
}

/// An environment variable name: an ASCII letter or `_`, then ASCII letters,
/// digits and `_`, at most 128 bytes.
pub(crate) fn environment_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == b'_')
        && name.len() <= 128
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

/// A model name: 1–128 characters, no leading or trailing space, no control
/// character.
pub(crate) fn model_name(name: &str) -> bool {
    name.trim() == name
        && (1..=MAX_MODEL).contains(&name.chars().count())
        && !name.chars().any(char::is_control)
}

/// An endpoint Lithe may show and Pi may use: `http` or `https` with a host,
/// no credentials, query or fragment, no space or control character, at most
/// 2048 bytes. Anything else may carry a secret and is not reported.
pub(crate) fn endpoint(url: &str) -> bool {
    let Some(rest) = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
    else {
        return false;
    };
    let authority = rest.split('/').next().unwrap_or_default();
    url.len() <= MAX_URL
        && !authority.is_empty()
        && !authority.contains('@')
        && !url
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '?' || c == '#')
}

/// The variable a `$NAME` or `${NAME}` key names.
pub(crate) fn variable_reference(value: &str) -> Option<&str> {
    let name = value
        .strip_prefix("${")
        .and_then(|rest| rest.strip_suffix('}'))
        .or_else(|| value.strip_prefix('$'))?;
    environment_name(name).then_some(name)
}

/// What a stored `apiKey` says: the variable it names, and whether it holds a
/// key value. A command and an empty field hold no key value.
fn classify(value: &str) -> (Option<&str>, bool) {
    if value.is_empty() || value.starts_with('!') {
        return (None, false);
    }
    match variable_reference(value) {
        Some(name) => (Some(name), false),
        None => (None, true),
    }
}

// ---------------------------------------------------------------------------
// Files.

/// How Pi reads the file with this ID: `models.json` takes `//` comments
/// and trailing commas, `settings.json` is strict JSON.
fn syntax_of(id: &str) -> Syntax {
    if id == MODELS {
        Syntax::Models
    } else {
        Syntax::Json
    }
}

/// A declared file's contents as a JSON object, read the way Pi reads the
/// file: empty when it has no text, refused when Pi refuses it or it is not
/// an object.
fn object_text(text: &str, syntax: Syntax) -> Result<Map<String, Value>, FunctionError> {
    jsonc::object(text, syntax).ok_or_else(invalid_file)
}

/// A file's text, empty when it does not exist.
fn read_file(path: &Path) -> Result<String, FunctionError> {
    match fs::metadata(path) {
        Ok(metadata) if metadata.len() > MAX_FILE => return Err(unreadable()),
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(String::new()),
        Err(_) => return Err(unreadable()),
    }
    fs::read_to_string(path).map_err(|_| unreadable())
}

/// A declared file as a JSON object; `None` when Core did not pass the file.
pub(crate) fn object_of(
    params: &Value,
    id: &str,
) -> Result<Option<Map<String, Value>>, FunctionError> {
    let Some((path, exists)) = declared_file(params, id)? else {
        return Ok(None);
    };
    if !exists {
        return Ok(Some(Map::new()));
    }
    Ok(Some(object_text(&read_file(&path)?, syntax_of(id))?))
}

// ---------------------------------------------------------------------------
// Reading.

/// One provider in `models.json`. Its name is its ID: Pi shows the key.
fn provider_answer(id: &str, entry: &Map<String, Value>) -> Value {
    let mut provider = Map::new();
    provider.insert("id".into(), id.into());
    provider.insert("name".into(), id.into());
    if let Some(url) = entry
        .get("baseUrl")
        .and_then(Value::as_str)
        .filter(|url| endpoint(url))
    {
        provider.insert("baseUrl".into(), url.into());
    }
    if let Some(api) = entry
        .get("api")
        .and_then(Value::as_str)
        .filter(|api| api_name(api))
    {
        provider.insert("protocol".into(), api.into());
    }
    let stored = entry.get("apiKey").and_then(Value::as_str).unwrap_or("");
    let (variable, key_set) = classify(stored);
    if let Some(variable) = variable {
        provider.insert("keyVariable".into(), variable.into());
    }
    provider.insert("keySet".into(), key_set.into());
    let headers: Vec<Value> = entry
        .get("headers")
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(|headers| headers.keys())
        .filter(|name| identifier(name))
        .take(MAX_NAMES)
        .map(|name| Value::from(name.as_str()))
        .collect();
    if !headers.is_empty() {
        provider.insert("headerNames".into(), headers.into());
    }
    // The IDs `models` lists, each once in the order first listed, so Core
    // can tell which of its models the entry offers.
    if let Some(definitions) = entry.get("models").and_then(Value::as_array) {
        let mut ids: Vec<Value> = Vec::new();
        for id in definitions
            .iter()
            .filter_map(|definition| definition.get("id").and_then(Value::as_str))
            .filter(|id| model_name(id))
        {
            if ids.len() == MAX_LISTED {
                break;
            }
            if !ids.iter().any(|known| known == id) {
                ids.push(id.into());
            }
        }
        provider.insert("models".into(), ids.into());
    }
    provider.insert("source".into(), json!({ "layer": "user", "file": MODELS }));
    Value::Object(provider)
}

/// Answers `{agentID, files}` with the providers in `models.json`, the
/// model, provider and thinking level `settings.json` names, the levels Pi
/// offers, and the models of the provider in use when Pi's list of them is
/// in `models.json`.
pub fn read(params: &Value) -> Result<Value, FunctionError> {
    check_agent(params)?;
    let models_file = object_of(params, MODELS)?.unwrap_or_default();
    let settings = object_of(params, SETTINGS)?;

    let providers: Vec<Value> = models_file
        .get("providers")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter(|(id, entry)| identifier(id) && entry.is_object())
        .take(MAX_PROVIDERS)
        .filter_map(|(id, entry)| Some(provider_answer(id, entry.as_object()?)))
        .collect();

    let mut answer = Map::new();
    answer.insert("format".into(), "litheAgentProviders".into());
    answer.insert("version".into(), 0.into());
    answer.insert("profiles".into(), json!([]));
    answer.insert("environmentNames".into(), json!([]));
    answer.insert(
        "targets".into(),
        json!({ "providers": MODELS, "model": SETTINGS, "provider": SETTINGS }),
    );
    let mut listed = Vec::new();
    if let Some(settings) = settings {
        let model = settings
            .get("defaultModel")
            .and_then(Value::as_str)
            .filter(|model| model_name(model));
        if let Some(model) = model {
            answer.insert(
                "model".into(),
                json!({ "id": model, "source": { "layer": "user", "file": SETTINGS } }),
            );
        }
        if let Some(id) = settings
            .get("defaultProvider")
            .and_then(Value::as_str)
            .filter(|id| identifier(id))
        {
            answer.insert(
                "provider".into(),
                json!({
                    "id": id,
                    "name": id,
                    "source": { "layer": "user", "file": SETTINGS },
                }),
            );
            // A listed model names its provider, which must be one listed.
            if providers.iter().any(|provider| provider["id"] == id) {
                listed = models::listed(&models_file, id);
            }
        }
        let in_use = model.and_then(|model| listed.iter().find(|listed| listed["id"] == model));
        if let Some(effort) = models::effort(&settings, in_use) {
            answer.insert("effort".into(), effort);
        }
    }
    answer.insert("providers".into(), providers.into());
    answer.insert("presets".into(), presets().into());
    answer.insert("models".into(), listed.into());
    answer.insert("efforts".into(), models::efforts().into());
    Ok(Value::Object(answer))
}

// ---------------------------------------------------------------------------
// Changing.

/// Answers `{agentID, file, change}`: changes the staged copy of the file
/// the change belongs to, and reports whether it changed.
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
    let staging = PathBuf::from(staging);
    if !staging.is_absolute() {
        return Err(invalid_params());
    }
    let change = &params["change"];
    let op = change["op"].as_str().ok_or_else(invalid_change)?;
    let target = match op {
        "addProvider" | "updateProvider" | "removeProvider" | "setProviderModels" => MODELS,
        "setModel" | "setEffort" | "setProvider" => SETTINGS,
        _ => return Err(invalid_change()),
    };
    if id != target {
        return Err(wrong_file());
    }
    let text = if exists {
        read_file(&staging)?
    } else {
        String::new()
    };
    let mut root = object_text(&text, syntax_of(target))?;
    // What Pi read, for a models.json that is changed in place.
    let before = (target == MODELS).then(|| root.clone());
    let changed = match op {
        "addProvider" => add_provider(&mut root, change)?,
        "updateProvider" => update_provider(&mut root, change)?,
        "removeProvider" => remove_provider(&mut root, change)?,
        "setProviderModels" => set_provider_models(&mut root, change)?,
        "setModel" => {
            let model = change["model"]
                .as_str()
                .filter(|model| model_name(model))
                .ok_or_else(invalid_change)?;
            let effort = level_of(change)?;
            let mut changed = set_text(&mut root, "defaultModel", model);
            if let Some(effort) = effort {
                changed |= models::set_effort(&mut root, Some(model), effort);
            }
            changed
        }
        "setEffort" => {
            let effort = level_of(change)?.ok_or_else(invalid_change)?;
            models::set_effort(&mut root, None, effort)
        }
        _ => {
            let provider = change["id"]
                .as_str()
                .filter(|id| identifier(id))
                .ok_or_else(invalid_change)?;
            set_text(&mut root, "defaultProvider", provider)
        }
    };
    if changed {
        let new = match before {
            Some(before) => {
                jsonc::models_text(&text, &before, root).ok_or_else(comments_not_kept)?
            }
            None => json_text(Value::Object(root), &text),
        };
        fs::write(&staging, new).map_err(|_| write_failed())?;
    }
    Ok(json!({
        "format": "litheAgentProvidersEdit",
        "version": 0,
        "changed": changed,
    }))
}

/// The thinking level a change gives in `effort`, if any: one Pi offers.
fn level_of(change: &Value) -> Result<Option<&str>, FunctionError> {
    match &change["effort"] {
        Value::Null => Ok(None),
        Value::String(level) if known_level(level) => Ok(Some(level)),
        _ => Err(invalid_change()),
    }
}

/// Sets a top-level text value; `true` when it was different.
fn set_text(root: &mut Map<String, Value>, key: &str, value: &str) -> bool {
    if root.get(key).and_then(Value::as_str) == Some(value) {
        return false;
    }
    root.insert(key.to_string(), value.into());
    true
}

/// The `providers` object of `models.json`, created when the file has none.
fn providers_mut(root: &mut Map<String, Value>) -> Result<&mut Map<String, Value>, FunctionError> {
    root.entry("providers".to_string())
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(invalid_file)
}

/// The provider a change names: its ID and its fields.
fn provider_of(change: &Value) -> Result<(&str, &Map<String, Value>), FunctionError> {
    let provider = change["provider"].as_object().ok_or_else(invalid_change)?;
    let id = provider
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| identifier(id))
        .ok_or_else(invalid_change)?;
    Ok((id, provider))
}

/// The key a change gives, if any; it is 1–1024 bytes without control
/// characters.
fn key_of(change: &Value) -> Result<Option<&str>, FunctionError> {
    match change.get("key") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(key))
            if (1..=MAX_KEY).contains(&key.len()) && !key.chars().any(char::is_control) =>
        {
            Ok(Some(key.as_str()))
        }
        Some(_) => Err(invalid_key()),
    }
}

/// Sets `baseUrl` and `api` from the provider's fields; an absent field is
/// removed, as Core's change replaces the whole endpoint and protocol.
fn set_endpoint(
    entry: &mut Map<String, Value>,
    provider: &Map<String, Value>,
) -> Result<(), FunctionError> {
    match provider.get("baseUrl") {
        Some(Value::String(url)) if endpoint(url) => {
            entry.insert("baseUrl".into(), url.as_str().into());
        }
        Some(_) => return Err(invalid_change()),
        None => {
            entry.shift_remove("baseUrl");
        }
    }
    match provider.get("protocol") {
        Some(Value::String(api)) if api_name(api) => {
            entry.insert("api".into(), api.as_str().into());
        }
        Some(_) => return Err(invalid_change()),
        None => {
            entry.shift_remove("api");
        }
    }
    Ok(())
}

/// Sets the stored key. A key given is stored; `clearKey` removes it; else a
/// `keyVariable` is stored as `$NAME`; else a stored variable reference is
/// removed, and a stored key value is kept.
fn set_key(
    entry: &mut Map<String, Value>,
    change: &Value,
    provider: &Map<String, Value>,
) -> Result<(), FunctionError> {
    if let Some(key) = key_of(change)? {
        entry.insert("apiKey".into(), key.into());
        return Ok(());
    }
    if change["clearKey"] == Value::Bool(true) {
        entry.shift_remove("apiKey");
        return Ok(());
    }
    match provider.get("keyVariable") {
        Some(Value::String(name)) if environment_name(name) => {
            entry.insert("apiKey".into(), format!("${name}").into());
        }
        Some(_) => return Err(invalid_change()),
        None => {
            let stored = entry.get("apiKey").and_then(Value::as_str).unwrap_or("");
            if variable_reference(stored).is_some() {
                entry.shift_remove("apiKey");
            }
        }
    }
    Ok(())
}

/// Puts the provider's model first in its list, keeping the others; an
/// absent `model` leaves the list alone.
fn set_model(
    entry: &mut Map<String, Value>,
    provider: &Map<String, Value>,
) -> Result<(), FunctionError> {
    let Some(model) = provider.get("model") else {
        return Ok(());
    };
    let Some(model) = model.as_str().filter(|model| model_name(model)) else {
        return Err(invalid_change());
    };
    let models = entry
        .entry("models".to_string())
        .or_insert_with(|| json!([]));
    let list = models.as_array_mut().ok_or_else(invalid_file)?;
    if !list
        .iter()
        .any(|item| item.get("id").and_then(Value::as_str) == Some(model))
    {
        list.insert(0, json!({ "id": model }));
    }
    Ok(())
}

fn add_provider(root: &mut Map<String, Value>, change: &Value) -> Result<bool, FunctionError> {
    let (id, provider) = provider_of(change)?;
    let providers = providers_mut(root)?;
    if providers.contains_key(id) {
        return Err(provider_exists());
    }
    let mut entry = Map::new();
    set_endpoint(&mut entry, provider)?;
    set_key(&mut entry, change, provider)?;
    set_model(&mut entry, provider)?;
    providers.insert(id.to_string(), Value::Object(entry));
    Ok(true)
}

fn update_provider(root: &mut Map<String, Value>, change: &Value) -> Result<bool, FunctionError> {
    let (id, provider) = provider_of(change)?;
    let providers = providers_mut(root)?;
    let entry = providers
        .get_mut(id)
        .and_then(Value::as_object_mut)
        .ok_or_else(unknown_provider)?;
    let before = entry.clone();
    set_endpoint(entry, provider)?;
    set_key(entry, change, provider)?;
    set_model(entry, provider)?;
    Ok(*entry != before)
}

/// One model a `setProviderModels` lists: its ID, and the name and context
/// window to give it when the change has them.
fn listed_model(model: &Value) -> Result<(&str, Option<&str>, Option<u64>), FunctionError> {
    let model = model.as_object().ok_or_else(invalid_change)?;
    if model
        .keys()
        .any(|key| !matches!(key.as_str(), "id" | "name" | "contextWindow"))
    {
        return Err(invalid_change());
    }
    let id = model
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| model_name(id))
        .ok_or_else(invalid_change)?;
    let name = match model.get("name") {
        None => None,
        Some(Value::String(name)) if model_name(name) => Some(name.as_str()),
        Some(_) => return Err(invalid_change()),
    };
    let window = match model.get("contextWindow") {
        None => None,
        Some(tokens) => Some(
            tokens
                .as_u64()
                .filter(|tokens| (1..=MAX_CONTEXT_WINDOW).contains(tokens))
                .ok_or_else(invalid_change)?,
        ),
    };
    Ok((id, name, window))
}

/// Makes a provider's `models` exactly the models the change lists, in its
/// order. A model already listed keeps its other fields, the definition Pi
/// uses where the ID is listed twice; one no longer listed is removed.
fn set_provider_models(
    root: &mut Map<String, Value>,
    change: &Value,
) -> Result<bool, FunctionError> {
    let id = change["id"]
        .as_str()
        .filter(|id| identifier(id))
        .ok_or_else(invalid_change)?;
    let wanted = change["models"].as_array().ok_or_else(invalid_change)?;
    if wanted.len() > MAX_LISTED {
        return Err(invalid_change());
    }
    let mut models = Vec::with_capacity(wanted.len());
    for model in wanted {
        let model = listed_model(model)?;
        if models.iter().any(|(known, _, _)| *known == model.0) {
            return Err(invalid_change());
        }
        models.push(model);
    }
    let entry = providers_mut(root)?
        .get_mut(id)
        .and_then(Value::as_object_mut)
        .ok_or_else(unknown_provider)?;
    let before = entry.get("models").cloned();
    let kept = match &before {
        None => Vec::new(),
        Some(Value::Array(kept)) => kept.clone(),
        Some(_) => return Err(invalid_file()),
    };
    let list: Vec<Value> = models
        .into_iter()
        .map(|(id, name, window)| {
            let mut definition = kept
                .iter()
                .rev()
                .filter_map(Value::as_object)
                .find(|definition| definition.get("id").and_then(Value::as_str) == Some(id))
                .cloned()
                .unwrap_or_else(|| {
                    let mut definition = Map::new();
                    definition.insert("id".into(), id.into());
                    definition
                });
            if let Some(name) = name {
                definition.insert("name".into(), name.into());
            }
            if let Some(window) = window {
                definition.insert("contextWindow".into(), window.into());
            }
            Value::Object(definition)
        })
        .collect();
    let list = Value::Array(list);
    if before.as_ref() == Some(&list) {
        return Ok(false);
    }
    entry.insert("models".into(), list);
    Ok(true)
}

fn remove_provider(root: &mut Map<String, Value>, change: &Value) -> Result<bool, FunctionError> {
    let id = change["id"]
        .as_str()
        .filter(|id| identifier(id))
        .ok_or_else(invalid_change)?;
    Ok(providers_mut(root)?.shift_remove(id).is_some())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::launch::AGENT;
    use std::sync::atomic::{AtomicU32, Ordering};

    /// A scratch agent directory with `models.json` and `settings.json`.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let dir = std::env::temp_dir().join(format!(
                "lithe-pi-providers-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&dir).expect("scratch");
            Self(dir)
        }

        fn models(&self) -> PathBuf {
            self.0.join("models.json")
        }

        fn settings(&self) -> PathBuf {
            self.0.join("settings.json")
        }

        fn params(&self) -> Value {
            json!({ "agentID": AGENT, "files": [
                { "id": MODELS, "path": self.models(), "exists": self.models().exists() },
                { "id": SETTINGS, "path": self.settings(), "exists": self.settings().exists() },
            ] })
        }

        fn edit(&self, id: &str, path: &Path, change: Value) -> Result<Value, FunctionError> {
            edit(&json!({ "agentID": AGENT, "file": {
                "id": id, "staging": path, "exists": path.exists(),
            }, "change": change }))
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn provider<'a>(answer: &'a Value, id: &str) -> &'a Value {
        answer["providers"]
            .as_array()
            .expect("providers")
            .iter()
            .find(|provider| provider["id"] == id)
            .expect("provider")
    }

    fn text(path: &Path) -> Value {
        serde_json::from_str(&fs::read_to_string(path).expect("file")).expect("JSON")
    }

    #[test]
    fn reads_providers_and_the_model_in_use_without_secrets() {
        let scratch = Scratch::new();
        fs::write(
            scratch.models(),
            r#"{"providers":{
                "lab":{"baseUrl":"https://lab.example.com/v1","api":"openai-completions",
                       "apiKey":"sk-secret-value","headers":{"X-Team":"secret-header"}},
                "env":{"baseUrl":"https://env.example.com/v1","apiKey":"$LAB_KEY"},
                "cmd":{"apiKey":"!op read secret-item"},
                "query":{"baseUrl":"https://q.example.com/v1?key=leaked"}
            }}"#,
        )
        .expect("models");
        fs::write(
            scratch.settings(),
            r#"{"defaultProvider":"lab","defaultModel":"model-a"}"#,
        )
        .expect("settings");
        let answer = read(&scratch.params()).expect("read");
        let shown = answer.to_string();
        assert!(!shown.contains("sk-secret-value"));
        assert!(!shown.contains("secret-header"));
        assert!(!shown.contains("op read"));
        assert!(!shown.contains("leaked"));

        let lab = provider(&answer, "lab");
        assert_eq!(lab["keySet"], true);
        assert_eq!(lab["protocol"], "openai-completions");
        assert_eq!(lab["headerNames"], json!(["X-Team"]));
        let env = provider(&answer, "env");
        assert_eq!(env["keySet"], false);
        assert_eq!(env["keyVariable"], "LAB_KEY");
        let cmd = provider(&answer, "cmd");
        assert_eq!(cmd["keySet"], false);
        assert!(cmd.get("keyVariable").is_none());
        let query = provider(&answer, "query");
        assert!(query.get("baseUrl").is_none());

        assert_eq!(answer["model"]["id"], "model-a");
        assert_eq!(answer["provider"]["id"], "lab");
        assert_eq!(answer["targets"]["providers"], MODELS);
        // Only the four basic protocols, no vendor.
        let protocols: Vec<&str> = answer["presets"]
            .as_array()
            .expect("presets")
            .iter()
            .map(|preset| preset["protocol"].as_str().expect("protocol"))
            .collect();
        assert_eq!(
            protocols,
            [
                "openai-completions",
                "openai-responses",
                "anthropic-messages",
                "google-generative-ai"
            ]
        );
    }

    #[test]
    fn adds_updates_and_removes_a_provider_keeping_what_it_does_not_change() {
        let scratch = Scratch::new();
        fs::write(
            scratch.models(),
            r#"{"other":"keep","providers":{"lab":{"headers":{"X-Team":"t"},"apiKey":"sk-old"}}}"#,
        )
        .expect("models");
        let added = scratch
            .edit(
                MODELS,
                &scratch.models(),
                json!({ "op": "addProvider",
                        "provider": { "id": "gw", "baseUrl": "https://gw.example.com/v1",
                                      "protocol": "openai-completions", "model": "g1" },
                        "key": "k-new" }),
            )
            .expect("add");
        assert_eq!(added["changed"], true);
        let file = text(&scratch.models());
        assert_eq!(file["other"], "keep");
        assert_eq!(file["providers"]["gw"]["apiKey"], "k-new");
        assert_eq!(file["providers"]["gw"]["models"], json!([{ "id": "g1" }]));

        let updated = scratch
            .edit(
                MODELS,
                &scratch.models(),
                json!({ "op": "updateProvider",
                        "provider": { "id": "lab", "baseUrl": "https://lab2.example.com/v1",
                                      "keyVariable": "LAB_KEY" } }),
            )
            .expect("update");
        assert_eq!(updated["changed"], true);
        let file = text(&scratch.models());
        assert_eq!(
            file["providers"]["lab"]["baseUrl"],
            "https://lab2.example.com/v1"
        );
        assert_eq!(file["providers"]["lab"]["apiKey"], "$LAB_KEY");
        assert_eq!(
            file["providers"]["lab"]["headers"],
            json!({ "X-Team": "t" })
        );

        let removed = scratch
            .edit(
                MODELS,
                &scratch.models(),
                json!({ "op": "removeProvider", "id": "gw" }),
            )
            .expect("remove");
        assert_eq!(removed["changed"], true);
        assert!(text(&scratch.models())["providers"].get("gw").is_none());
        let again = scratch
            .edit(
                MODELS,
                &scratch.models(),
                json!({ "op": "removeProvider", "id": "gw" }),
            )
            .expect("remove again");
        assert_eq!(again["changed"], false);
    }

    #[test]
    fn a_stored_key_is_kept_by_an_update_that_gives_none() {
        let scratch = Scratch::new();
        fs::write(
            scratch.models(),
            r#"{"providers":{"lab":{"apiKey":"sk-kept"}}}"#,
        )
        .expect("models");
        scratch
            .edit(
                MODELS,
                &scratch.models(),
                json!({ "op": "updateProvider",
                        "provider": { "id": "lab", "baseUrl": "https://lab.example.com/v1" } }),
            )
            .expect("update");
        assert_eq!(
            text(&scratch.models())["providers"]["lab"]["apiKey"],
            "sk-kept"
        );
        scratch
            .edit(
                MODELS,
                &scratch.models(),
                json!({ "op": "updateProvider",
                        "provider": { "id": "lab", "baseUrl": "https://lab.example.com/v1" },
                        "clearKey": true }),
            )
            .expect("clear");
        assert!(text(&scratch.models())["providers"]["lab"]
            .get("apiKey")
            .is_none());
    }

    #[test]
    fn sets_the_model_and_provider_in_use_keeping_other_settings() {
        let scratch = Scratch::new();
        fs::write(
            scratch.settings(),
            r#"{"theme":"dark","defaultModel":"old"}"#,
        )
        .expect("settings");
        let model = scratch
            .edit(
                SETTINGS,
                &scratch.settings(),
                json!({ "op": "setModel", "model": "new" }),
            )
            .expect("model");
        assert_eq!(model["changed"], true);
        let provider = scratch
            .edit(
                SETTINGS,
                &scratch.settings(),
                json!({ "op": "setProvider", "id": "lab" }),
            )
            .expect("provider");
        assert_eq!(provider["changed"], true);
        let file = text(&scratch.settings());
        assert_eq!(file["theme"], "dark");
        assert_eq!(file["defaultModel"], "new");
        assert_eq!(file["defaultProvider"], "lab");
        let again = scratch
            .edit(
                SETTINGS,
                &scratch.settings(),
                json!({ "op": "setModel", "model": "new" }),
            )
            .expect("again");
        assert_eq!(again["changed"], false);
    }

    #[test]
    fn a_change_goes_only_to_the_file_it_belongs_to() {
        let scratch = Scratch::new();
        assert!(scratch
            .edit(
                SETTINGS,
                &scratch.settings(),
                json!({ "op": "addProvider", "provider": { "id": "lab" } }),
            )
            .is_err());
        assert!(scratch
            .edit(
                MODELS,
                &scratch.models(),
                json!({ "op": "setModel", "model": "m" })
            )
            .is_err());
        assert!(scratch
            .edit(
                MODELS,
                &scratch.models(),
                json!({ "op": "setProfile", "name": "x" })
            )
            .is_err());
        assert!(scratch
            .edit(
                MODELS,
                &scratch.models(),
                json!({ "op": "setEffort", "effort": "high" })
            )
            .is_err());
    }

    /// Core's checks of a providers snapshot (`ProvidersSnapshot::check` at
    /// Core 53649830) that this plugin's answers can break: no unknown
    /// field; providers of unique IDs; listed models of unique, well-formed
    /// IDs whose provider is listed, taking only levels the agent offers,
    /// with defaults among them and a context window in bounds; levels of
    /// unique, well-formed IDs; targets that name declared files.
    fn check_snapshot(answer: &Value) {
        let known = |value: &Value, keys: &[&str]| {
            for key in value.as_object().expect("object").keys() {
                assert!(keys.contains(&key.as_str()), "unknown field {key}");
            }
        };
        known(
            answer,
            &[
                "format",
                "version",
                "model",
                "provider",
                "providers",
                "profiles",
                "environmentNames",
                "models",
                "efforts",
                "effort",
                "targets",
                "presets",
            ],
        );
        assert_eq!(answer["format"], "litheAgentProviders");
        // Core's preset rules for what this plugin answers: an ID by the
        // provider ID rule, unique, a name, and a protocol Pi takes.
        let mut preset_ids = std::collections::BTreeSet::new();
        for preset in answer["presets"].as_array().map_or(&[][..], Vec::as_slice) {
            known(preset, &["id", "name", "protocol", "wire"]);
            assert!([
                "chatCompletions",
                "responses",
                "anthropicMessages",
                "geminiGenerateContent"
            ]
            .contains(&preset["wire"].as_str().expect("wire")));
            let id = preset["id"].as_str().expect("id");
            assert!(identifier(id) && preset_ids.insert(id.to_string()), "{id}");
            assert!(!preset["name"].as_str().expect("name").is_empty());
            assert!(api_name(preset["protocol"].as_str().expect("protocol")));
        }
        let level = |id: &str| {
            !id.is_empty()
                && id.len() <= 64
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'+'))
        };
        let mut providers = Vec::new();
        for provider in answer["providers"].as_array().expect("providers") {
            let id = provider["id"].as_str().expect("provider ID");
            assert!(identifier(id) && !providers.contains(&id), "{id}");
            providers.push(id);
            if let Some(listed) = provider.get("models") {
                let listed: Vec<&str> = listed
                    .as_array()
                    .expect("provider models")
                    .iter()
                    .map(|model| model.as_str().expect("provider model"))
                    .collect();
                assert!(listed.len() <= 512);
                for (index, model) in listed.iter().enumerate() {
                    assert!(model_name(model) && !listed[..index].contains(model));
                }
            }
        }
        let efforts: Vec<&str> = answer["efforts"]
            .as_array()
            .expect("efforts")
            .iter()
            .map(|effort| {
                known(effort, &["id", "name"]);
                effort["id"].as_str().expect("effort ID")
            })
            .collect();
        assert!(efforts.len() <= 16);
        for (index, id) in efforts.iter().enumerate() {
            assert!(level(id) && !efforts[..index].contains(id), "{id}");
        }
        if !answer["effort"].is_null() {
            known(&answer["effort"], &["id", "source"]);
            assert!(level(answer["effort"]["id"].as_str().expect("effort")));
        }
        let models = answer["models"].as_array().expect("models");
        assert!(models.len() <= 512);
        let mut ids = Vec::new();
        for model in models {
            known(
                model,
                &[
                    "id",
                    "name",
                    "provider",
                    "efforts",
                    "defaultEffort",
                    "contextWindow",
                ],
            );
            let id = model["id"].as_str().expect("model ID");
            assert!(model_name(id) && !ids.contains(&id), "{id}");
            ids.push(id);
            if let Some(name) = model["name"].as_str() {
                assert!(model_name(name));
            }
            if let Some(provider) = model["provider"].as_str() {
                assert!(providers.contains(&provider), "{provider}");
            }
            let takes: Vec<&str> = model["efforts"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|effort| effort.as_str().expect("effort"))
                .collect();
            for (index, effort) in takes.iter().enumerate() {
                assert!(efforts.contains(effort) && !takes[..index].contains(effort));
            }
            if let Some(default) = model["defaultEffort"].as_str() {
                assert!(takes.contains(&default), "{default}");
            }
            if let Some(tokens) = model["contextWindow"].as_u64() {
                assert!((1..=1_000_000_000).contains(&tokens));
            }
        }
        for (_, file) in answer["targets"].as_object().expect("targets") {
            assert!([MODELS, SETTINGS].contains(&file.as_str().expect("file")));
        }
    }

    /// A custom provider with three synthetic models, the way Pi documents
    /// `models.json`.
    const LAB: &str = r#"{
  "providers": {
    "lab": {
      "baseUrl": "https://lab.example.test/v1",
      "api": "openai-completions",
      "apiKey": "sk-synthetic-secret",
      "models": [
        { "id": "plain", "name": "Plain" },
        { "id": "thinker", "name": "Thinker", "reasoning": true, "contextWindow": 200000 },
        { "id": "deep", "reasoning": true, "thinkingLevelMap": { "xhigh": "xhigh" } }
      ]
    },
    "anthropic": {
      "baseUrl": "https://proxy.example.test/v1",
      "models": [{ "id": "extra", "api": "anthropic-messages" }]
    }
  }
}
"#;

    #[test]
    fn lists_the_models_of_the_custom_provider_in_use_and_the_level_in_use() {
        let scratch = Scratch::new();
        fs::write(scratch.models(), LAB).expect("models");
        fs::write(
            scratch.settings(),
            r#"{"defaultProvider":"lab","defaultModel":"thinker","defaultThinkingLevel":"high"}"#,
        )
        .expect("settings");
        let answer = read(&scratch.params()).expect("read");
        check_snapshot(&answer);
        assert!(!answer.to_string().contains("sk-synthetic-secret"));
        assert_eq!(
            answer["models"],
            json!([
                { "id": "plain", "name": "Plain", "provider": "lab", "contextWindow": 128000 },
                { "id": "thinker", "name": "Thinker", "provider": "lab",
                  "efforts": ["off", "minimal", "low", "medium", "high"],
                  "defaultEffort": "medium", "contextWindow": 200000 },
                { "id": "deep", "provider": "lab",
                  "efforts": ["off", "minimal", "low", "medium", "high", "xhigh"],
                  "defaultEffort": "medium", "contextWindow": 128000 }
            ])
        );
        assert_eq!(
            answer["efforts"],
            json!([{ "id": "off", "name": "Off" }, { "id": "minimal", "name": "Minimal" },
                { "id": "low", "name": "Low" }, { "id": "medium", "name": "Medium" },
                { "id": "high", "name": "High" }, { "id": "xhigh", "name": "Extra High" },
                { "id": "max", "name": "Max" }])
        );
        assert_eq!(
            answer["effort"],
            json!({ "id": "high", "source": { "layer": "user", "file": SETTINGS } })
        );
        assert!(answer.get("speeds").is_none() && answer.get("modelMenu").is_none());

        // The model's own level comes first.
        fs::write(
            scratch.settings(),
            r#"{"defaultProvider":"lab","defaultModel":"deep","defaultThinkingLevel":"high",
                "modelThinkingLevels":{"lab/deep":"xhigh"}}"#,
        )
        .expect("settings");
        assert_eq!(
            read(&scratch.params()).expect("read")["effort"]["id"],
            "xhigh"
        );

        // Nothing set: the default of the model in use.
        fs::write(
            scratch.settings(),
            r#"{"defaultProvider":"lab","defaultModel":"thinker"}"#,
        )
        .expect("settings");
        assert_eq!(
            read(&scratch.params()).expect("read")["effort"],
            json!({ "id": "medium", "source": { "layer": "default" } })
        );
    }

    #[test]
    fn a_built_in_or_unknown_provider_in_use_lists_no_models() {
        let scratch = Scratch::new();
        fs::write(scratch.models(), LAB).expect("models");
        for settings in [
            // A built-in provider keeps its catalog beside what models.json adds.
            r#"{"defaultProvider":"anthropic","defaultModel":"extra"}"#,
            // A provider models.json does not configure, or none at all.
            r#"{"defaultProvider":"openai","defaultModel":"gpt-6.2-sol"}"#,
            r#"{"defaultModel":"thinker","defaultThinkingLevel":"low"}"#,
        ] {
            fs::write(scratch.settings(), settings).expect("settings");
            let answer = read(&scratch.params()).expect("read");
            check_snapshot(&answer);
            assert_eq!(answer["models"], json!([]), "{settings}");
            assert_eq!(answer["efforts"].as_array().map(Vec::len), Some(7));
        }
        // Without models.json or settings.json, the levels are still offered
        // and Pi's default is in use.
        let empty = Scratch::new();
        let answer = read(&empty.params()).expect("read");
        check_snapshot(&answer);
        assert_eq!(answer["models"], json!([]));
        assert_eq!(
            answer["effort"],
            json!({ "id": "medium", "source": { "layer": "default" } })
        );
    }

    #[test]
    fn level_edits_keep_the_rest_of_settings_json_as_it_was() {
        let scratch = Scratch::new();
        // As Pi writes it: two spaces, no line break at the end.
        let text = |level: &str, model: &str| {
            format!(
                "{{\n  \"theme\": \"dark\",\n  \"defaultProvider\": \"lab\",\n  \"defaultModel\": \"{model}\",\n  \"defaultThinkingLevel\": \"{level}\",\n  \"enabledModels\": [\n    \"lab/*\"\n  ]\n}}"
            )
        };
        fs::write(scratch.settings(), text("high", "thinker")).expect("settings");
        let set = |change: Value| {
            scratch
                .edit(SETTINGS, &scratch.settings(), change)
                .map(|answer| answer["changed"] == true)
        };
        assert_eq!(
            set(json!({ "op": "setEffort", "effort": "low" })).ok(),
            Some(true)
        );
        assert_eq!(
            fs::read_to_string(scratch.settings()).expect("settings"),
            text("low", "thinker")
        );
        assert_eq!(
            set(json!({ "op": "setEffort", "effort": "low" })).ok(),
            Some(false)
        );
        // A model and its level together.
        assert_eq!(
            set(json!({ "op": "setModel", "model": "deep", "effort": "xhigh" })).ok(),
            Some(true)
        );
        assert_eq!(
            fs::read_to_string(scratch.settings()).expect("settings"),
            text("xhigh", "deep")
        );
        // A model alone keeps the level.
        assert_eq!(
            set(json!({ "op": "setModel", "model": "thinker" })).ok(),
            Some(true)
        );
        assert_eq!(
            fs::read_to_string(scratch.settings()).expect("settings"),
            text("xhigh", "thinker")
        );

        // A model with a level of its own: that entry changes, the global
        // level stays.
        fs::write(
            scratch.settings(),
            "{\n  \"defaultProvider\": \"lab\",\n  \"defaultModel\": \"thinker\",\n  \"defaultThinkingLevel\": \"low\",\n  \"modelThinkingLevels\": {\n    \"lab/thinker\": \"high\"\n  }\n}\n",
        )
        .expect("settings");
        assert_eq!(
            set(json!({ "op": "setEffort", "effort": "minimal" })).ok(),
            Some(true)
        );
        assert_eq!(
            fs::read_to_string(scratch.settings()).expect("settings"),
            "{\n  \"defaultProvider\": \"lab\",\n  \"defaultModel\": \"thinker\",\n  \"defaultThinkingLevel\": \"low\",\n  \"modelThinkingLevels\": {\n    \"lab/thinker\": \"minimal\"\n  }\n}\n"
        );
        let answer = read(&scratch.params()).expect("read");
        assert_eq!(answer["effort"]["id"], "minimal");

        // Levels Pi does not have are refused, and nothing is written.
        let before = fs::read_to_string(scratch.settings()).expect("settings");
        for change in [
            json!({ "op": "setEffort", "effort": "ultra" }),
            json!({ "op": "setEffort" }),
            json!({ "op": "setEffort", "effort": 3 }),
            json!({ "op": "setModel", "model": "deep", "effort": "" }),
        ] {
            assert!(set(change.clone()).is_err(), "{change}");
        }
        assert_eq!(
            fs::read_to_string(scratch.settings()).expect("settings"),
            before
        );
    }

    /// A `models.json` written by hand, with comments and trailing commas,
    /// which Pi reads.
    const COMMENTED: &str = r#"{
  // Providers I run myself.
  "providers": {
    "lab": {
      "baseUrl": "https://lab.example.test/v1", // the lab proxy
      "api": "openai-completions",
      "apiKey": "$LAB_KEY",
      "models": [
        // fast first
        { "id": "plain" },
        { "id": "thinker", "reasoning": true }, // slow
      ],
    },
    "old": { "baseUrl": "https://old.example.test/v1", "api": "openai-completions" }, // retired soon
  },
}
"#;

    fn error_code(result: Result<Value, FunctionError>) -> String {
        match result {
            Err(FunctionError::Plugin(error)) => error.code().to_string(),
            other => panic!("not refused: {other:?}"),
        }
    }

    #[test]
    fn a_commented_models_json_lists_its_providers_and_models() {
        let scratch = Scratch::new();
        fs::write(scratch.models(), COMMENTED).expect("models");
        fs::write(
            scratch.settings(),
            r#"{"defaultProvider":"lab","defaultModel":"thinker"}"#,
        )
        .expect("settings");
        let answer = read(&scratch.params()).expect("read");
        check_snapshot(&answer);
        let ids = |key: &str| -> Vec<Value> {
            answer[key]
                .as_array()
                .expect("list")
                .iter()
                .map(|item| item["id"].clone())
                .collect()
        };
        assert_eq!(ids("providers"), vec![json!("lab"), json!("old")]);
        assert_eq!(ids("models"), vec![json!("plain"), json!("thinker")]);
        assert_eq!(provider(&answer, "lab")["keyVariable"], "LAB_KEY");
    }

    #[test]
    fn changes_to_a_commented_models_json_keep_its_comments() {
        let scratch = Scratch::new();
        fs::write(scratch.models(), COMMENTED).expect("models");
        let change = |change: Value| {
            scratch
                .edit(MODELS, &scratch.models(), change)
                .expect("change")["changed"]
                == true
        };
        assert!(change(json!({ "op": "addProvider",
            "provider": { "id": "gw", "baseUrl": "https://gw.example.test/v1",
                          "protocol": "openai-completions", "model": "g1" },
            "key": "k-new" })));
        assert!(change(json!({ "op": "updateProvider",
            "provider": { "id": "lab", "baseUrl": "https://lab2.example.test/v1",
                          "protocol": "openai-completions", "keyVariable": "LAB_KEY",
                          "model": "deep" } })));
        // The comment beside the removed provider goes with it.
        assert!(change(json!({ "op": "removeProvider", "id": "old" })));
        assert_eq!(
            fs::read_to_string(scratch.models()).expect("models"),
            r#"{
  // Providers I run myself.
  "providers": {
    "lab": {
      "baseUrl": "https://lab2.example.test/v1", // the lab proxy
      "api": "openai-completions",
      "apiKey": "$LAB_KEY",
      "models": [
        {
          "id": "deep",
        },
        // fast first
        { "id": "plain" },
        { "id": "thinker", "reasoning": true }, // slow
      ],
    },
    "gw": {
      "baseUrl": "https://gw.example.test/v1",
      "api": "openai-completions",
      "apiKey": "k-new",
      "models": [
        {
          "id": "g1",
        },
      ],
    },
  },
}
"#
        );
    }

    #[test]
    fn a_change_a_commented_models_json_cannot_take_is_refused_and_nothing_is_written() {
        let scratch = Scratch::new();
        // Pi reads the last of two equal keys, so the copy above is dead text
        // the change cannot be written into.
        let text = r#"{
  "providers": { "lab": { "baseUrl": "https://a.example.test/v1" } },
  // pasted again
  "providers": { "lab": { "baseUrl": "https://b.example.test/v1" } },
}
"#;
        fs::write(scratch.models(), text).expect("models");
        let refused = scratch.edit(
            MODELS,
            &scratch.models(),
            json!({ "op": "updateProvider",
                    "provider": { "id": "lab", "baseUrl": "https://c.example.test/v1" } }),
        );
        assert_eq!(error_code(refused), "pi.providers.commentsNotKept");
        assert_eq!(fs::read_to_string(scratch.models()).expect("models"), text);
    }

    #[test]
    fn settings_json_is_strict_json_with_or_without_a_byte_order_mark() {
        let scratch = Scratch::new();
        // Pi refuses a comment in settings.json, so the plugin does too.
        fs::write(
            scratch.settings(),
            "{\n  // mine\n  \"defaultModel\": \"m\"\n}\n",
        )
        .expect("settings");
        assert_eq!(
            error_code(read(&scratch.params())),
            "pi.providers.invalidFile"
        );
        // A byte order mark is read past and kept.
        fs::write(
            scratch.settings(),
            "\u{feff}{\n  \"defaultModel\": \"m\"\n}",
        )
        .expect("settings");
        assert_eq!(read(&scratch.params()).expect("read")["model"]["id"], "m");
        scratch
            .edit(
                SETTINGS,
                &scratch.settings(),
                json!({ "op": "setModel", "model": "n" }),
            )
            .expect("model");
        assert_eq!(
            fs::read_to_string(scratch.settings()).expect("settings"),
            "\u{feff}{\n  \"defaultModel\": \"n\"\n}"
        );
    }

    #[test]
    fn removing_a_provider_keeps_the_others_in_their_order() {
        let scratch = Scratch::new();
        fs::write(
            scratch.models(),
            "{\n  \"providers\": {\n    \"a\": {},\n    \"b\": {},\n    \"c\": {}\n  }\n}\n",
        )
        .expect("models");
        scratch
            .edit(
                MODELS,
                &scratch.models(),
                json!({ "op": "removeProvider", "id": "a" }),
            )
            .expect("remove");
        assert_eq!(
            fs::read_to_string(scratch.models()).expect("models"),
            "{\n  \"providers\": {\n    \"b\": {},\n    \"c\": {}\n  }\n}\n"
        );
    }

    #[test]
    fn a_provider_lists_exactly_the_models_a_change_gives_in_its_order() {
        let scratch = Scratch::new();
        fs::write(
            scratch.models(),
            r#"{"providers":{
                "lab":{"baseUrl":"https://lab.example.test/v1","api":"openai-completions",
                       "models":[{"id":"old"},{"id":"keep","reasoning":true,"name":"Mine"},
                                 {"id":"keep","reasoning":true,"name":"Used","maxTokens":8}]},
                "other":{"models":[{"id":"x"}]}
            }}"#,
        )
        .expect("models");
        let set = |models: Value| {
            scratch
                .edit(
                    MODELS,
                    &scratch.models(),
                    json!({ "op": "setProviderModels", "id": "lab", "models": models }),
                )
                .expect("models")["changed"]
                == true
        };
        assert!(set(json!([
            { "id": "new", "name": "New", "contextWindow": 200000 },
            { "id": "keep", "contextWindow": 64000 },
        ])));
        let file = text(&scratch.models());
        // The definition Pi uses for a twice-listed ID keeps its fields; the
        // name the change gives replaces the old one only where given.
        assert_eq!(
            file["providers"]["lab"]["models"],
            json!([
                { "id": "new", "name": "New", "contextWindow": 200000 },
                { "id": "keep", "reasoning": true, "name": "Used", "maxTokens": 8,
                  "contextWindow": 64000 },
            ])
        );
        assert_eq!(file["providers"]["other"]["models"], json!([{ "id": "x" }]));
        let answer = read(&scratch.params()).expect("read");
        check_snapshot(&answer);
        assert_eq!(provider(&answer, "lab")["models"], json!(["new", "keep"]));
        assert_eq!(provider(&answer, "other")["models"], json!(["x"]));

        // The same list again changes nothing.
        assert!(!set(json!([
            { "id": "new", "name": "New", "contextWindow": 200000 },
            { "id": "keep", "contextWindow": 64000 },
        ])));
        // An empty list keeps the provider, which Pi accepts with no models.
        assert!(set(json!([])));
        let file = text(&scratch.models());
        assert_eq!(file["providers"]["lab"]["models"], json!([]));
        assert_eq!(file["providers"]["lab"]["api"], "openai-completions");
        let answer = read(&scratch.params()).expect("read");
        assert_eq!(provider(&answer, "lab")["models"], json!([]));
    }

    #[test]
    fn a_provider_without_models_reports_none_and_twice_listed_ids_once() {
        let scratch = Scratch::new();
        fs::write(
            scratch.models(),
            r#"{"providers":{
                "bare":{"baseUrl":"https://bare.example.test/v1"},
                "twice":{"models":[{"id":"a"},{"id":"b"},{"id":"a"},{"id":" bad"},{"name":"x"}]}
            }}"#,
        )
        .expect("models");
        let answer = read(&scratch.params()).expect("read");
        check_snapshot(&answer);
        assert!(provider(&answer, "bare").get("models").is_none());
        assert_eq!(provider(&answer, "twice")["models"], json!(["a", "b"]));
    }

    #[test]
    fn a_wrong_list_of_provider_models_is_refused_and_nothing_is_written() {
        let scratch = Scratch::new();
        let original = r#"{"providers":{"lab":{"models":[{"id":"a"}]},"odd":{"models":{}}}}"#;
        fs::write(scratch.models(), original).expect("models");
        let refused = |change: Value| error_code(scratch.edit(MODELS, &scratch.models(), change));
        let models =
            |models: Value| json!({ "op": "setProviderModels", "id": "lab", "models": models });
        for wrong in [
            json!([{ "id": "a" }, { "id": "a" }]),
            json!([{ "id": "" }]),
            json!([{ "id": "a", "contextWindow": 0 }]),
            json!([{ "id": "a", "contextWindow": 1_000_000_001u64 }]),
            json!([{ "id": "a", "name": " padded" }]),
            json!([{ "id": "a", "reasoning": true }]),
            json!(["a"]),
            json!({}),
        ] {
            assert_eq!(
                refused(models(wrong.clone())),
                "pi.providers.invalidChange",
                "{wrong}"
            );
        }
        assert_eq!(
            refused(json!({ "op": "setProviderModels", "id": "none", "models": [] })),
            "pi.providers.unknownProvider"
        );
        assert_eq!(
            refused(json!({ "op": "setProviderModels", "id": "odd", "models": [] })),
            "pi.providers.invalidFile"
        );
        assert_eq!(
            error_code(scratch.edit(SETTINGS, &scratch.settings(), models(json!([])))),
            "pi.providers.wrongFile"
        );
        assert_eq!(
            fs::read_to_string(scratch.models()).expect("models"),
            original
        );
    }

    #[test]
    fn provider_models_set_in_a_commented_models_json_keep_its_comments() {
        let scratch = Scratch::new();
        fs::write(scratch.models(), COMMENTED).expect("models");
        scratch
            .edit(
                MODELS,
                &scratch.models(),
                json!({ "op": "setProviderModels", "id": "lab",
                        "models": [{ "id": "thinker" }, { "id": "g1", "name": "G1" }] }),
            )
            .expect("models");
        let written = fs::read_to_string(scratch.models()).expect("models");
        assert!(written.contains("// Providers I run myself."), "{written}");
        assert!(written.contains("// the lab proxy"), "{written}");
        assert!(written.contains("// retired soon"), "{written}");
        let answer = read(&scratch.params()).expect("read");
        assert_eq!(provider(&answer, "lab")["models"], json!(["thinker", "g1"]));
    }

    /// Reads this computer's Pi configuration and prints only counts: the
    /// answer passes Core's checks and leaks no key or header value, an edit
    /// would write each file back byte for byte, comments and trailing
    /// commas included, and reading changed no byte.
    ///
    /// `cargo test real_configuration -- --ignored --nocapture`, with
    /// `PI_CODING_AGENT_DIR` set when Pi's agent directory is not
    /// `~/.pi/agent`.
    #[test]
    #[ignore = "reads the Pi configuration of this computer"]
    fn real_configuration_lists_models_and_levels_and_changes_nothing() {
        let directory = std::env::var_os("PI_CODING_AGENT_DIR")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".pi/agent")))
            .expect("an agent directory");
        let models = directory.join("models.json");
        let settings = directory.join("settings.json");
        let bytes = |path: &Path| fs::read(path).ok();
        let before = (bytes(&models), bytes(&settings));
        let params = json!({ "agentID": AGENT, "files": [
            { "id": MODELS, "path": models, "exists": models.exists() },
            { "id": SETTINGS, "path": settings, "exists": settings.exists() },
        ] });
        let answer = read(&params).unwrap_or_else(|error| panic!("{error:?}"));
        check_snapshot(&answer);

        // No key or header value of models.json appears in the answer.
        let shown = answer.to_string();
        let file: Value = before
            .0
            .as_deref()
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
            .and_then(|text| jsonc::parse(text, Syntax::Models))
            .unwrap_or(Value::Null);
        let mut secrets = 0;
        for (_, provider) in file["providers"].as_object().into_iter().flatten() {
            let headers = provider["headers"].as_object().into_iter().flatten();
            for value in std::iter::once(&provider["apiKey"]).chain(headers.map(|(_, v)| v)) {
                if let Some(value) = value.as_str().filter(|value| value.len() >= 8) {
                    secrets += 1;
                    assert!(!shown.contains(value), "a value leaked");
                }
            }
        }

        // An edit writes everything it does not change back as it was.
        let mut identical = 0;
        let mut present = 0;
        let (mut comments, mut commas) = (0, 0);
        for (id, bytes) in [(MODELS, &before.0), (SETTINGS, &before.1)] {
            let Some(bytes) = bytes else {
                continue;
            };
            present += 1;
            let text = String::from_utf8(bytes.clone()).expect("UTF-8");
            let root = object_text(&text, syntax_of(id)).expect("a JSON object");
            let written = if id == MODELS {
                let (file_comments, file_commas) = jsonc::extras(&text);
                comments += file_comments;
                commas += file_commas;
                jsonc::models_text(&text, &root, root.clone())
            } else {
                Some(json_text(Value::Object(root), &text))
            };
            if written.as_deref() == Some(text.as_str()) {
                identical += 1;
            }
        }
        assert_eq!(
            identical, present,
            "a file would not be written back as it was"
        );
        assert_eq!((bytes(&models), bytes(&settings)), before, "a file changed");

        let count = |key: &str| answer[key].as_array().map_or(0, Vec::len);
        let listed_levels: usize = answer["models"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|model| model.get("efforts").is_some())
            .count();
        println!(
            "providers {}, models {} ({listed_levels} take levels), efforts {}, effort in use {}, \
             model set {}, provider set {}, values checked {secrets}, files rewritten identically {identical}/{present}, \
             models.json comments {comments}, trailing commas {commas}",
            count("providers"),
            count("models"),
            count("efforts"),
            u8::from(answer.get("effort").is_some()),
            u8::from(answer.get("model").is_some()),
            u8::from(answer.get("provider").is_some()),
        );
    }
}
