//! Antigravity's model and provider configuration (`~/.gemini/antigravity-cli/settings.json`).
//!
//! Antigravity CLI supports:
//! - Default Google Account sign-in (`modelProvider` unset) — this plugin
//!   never reads or modifies Google account/OAuth credentials.
//! - Direct Gemini API (`modelProvider: "gemini"` + `GEMINI_API_KEY`).
//! - Custom Gemini-compatible endpoints via `customModelsConfig.customModels`
//!   entries of the form `gemini-api://<base_url>/models/<model>`.
//!
//! Because Antigravity has no built-in list of saved custom providers, the
//! manifest declares `listKeptBy: "lithe"`. Custom provider API keys are
//! stored write-only in this plugin's own host credential namespace
//! (`provider:<id>`), completely isolated from Google account credentials.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use lithe_plugin_sdk::{Credentials, FunctionError, PluginError};
use serde_json::{json, Map, Value};

use crate::configuration::{
    check_agent, given_files, invalid_file, invalid_params, read_json_object, unknown_file,
    user_home, web_url, write_json_object, SETTINGS,
};

pub const READ: &str = "antigravity.providers.read";
pub const EDIT: &str = "antigravity.providers.edit";

#[cfg(test)]
pub const OPERATIONS: [&str; 6] = [
    "addProvider",
    "updateProvider",
    "removeProvider",
    "setProvider",
    "setModel",
    "setProviderModels",
];

pub(crate) const GOOGLE_ACCOUNT: &str = "googleAccount";
pub(crate) const GEMINI_API: &str = "gemini";
pub(crate) const CUSTOM: &str = "custom";
pub(crate) const GEMINI_DEFAULT_BASE_URL: &str = "https://generativelanguage.googleapis.com/v1beta";

const CREDENTIAL_PREFIX: &str = "provider:";
const ACTIVE_PROVIDER_KEY: &str = "active:provider";
/// Keys of the custom models Lithe writes; user entries keep their names.
const LITHE_MODEL_PREFIX: &str = "lithe/";
const GOOGLE_GEMINI_PROVIDER: &str = "API_PROVIDER_GOOGLE_GEMINI";
const MAX_CREDENTIAL_KEY: usize = 128;
pub(crate) const MAX_KEY_BYTES: usize = 1024;
const MAX_URL_BYTES: usize = 2048;
const MAX_MODELS: usize = 512;

fn credentials_failed() -> FunctionError {
    PluginError::new(
        "antigravity.providers.credentialsFailed",
        "Could not read or write the plugin credential store.",
    )
    .into()
}

fn id_too_long() -> FunctionError {
    PluginError::new(
        "antigravity.providers.idTooLong",
        "Provider ID is too long for the credential store.",
    )
    .into()
}

pub(crate) fn credential_key(provider_id: &str) -> Result<String, FunctionError> {
    let key = format!("{CREDENTIAL_PREFIX}{provider_id}");
    if key.len() > MAX_CREDENTIAL_KEY || !provider_id_ok(provider_id) {
        return Err(id_too_long());
    }
    Ok(key)
}

/// Returns the stored `GEMINI_API_KEY` for native ACP launch, ONLY when the
/// user's `~/.gemini/antigravity-cli/settings.json` has `modelProvider == "gemini"`.
/// In default Google Account mode this always returns `None` and touches nothing.
pub fn active_gemini_api_key(credentials: &Credentials) -> Option<String> {
    let settings_path = default_settings_path()?;
    let root = read_json_object(&settings_path).ok()?;
    if root.get("modelProvider").and_then(Value::as_str) != Some(GEMINI_API) {
        return None;
    }
    active_key(credentials)
}

/// The key stored for the provider `setProvider` last made active, if any.
fn active_key(keys: &dyn KeyStore) -> Option<String> {
    let active_id = keys.get(ACTIVE_PROVIDER_KEY).ok()??;
    let key_name = credential_key(&active_id).ok()?;
    keys.get(&key_name).ok()?.filter(|key| !key.is_empty())
}

fn default_settings_path() -> Option<PathBuf> {
    Some(
        user_home()?
            .join(".gemini")
            .join("antigravity-cli")
            .join("settings.json"),
    )
}

/// Parses `gemini-api://<base_url>/models/<model>` into `(base_url, model)`.
pub(crate) fn parse_custom_model_name(name: &str) -> Option<(String, String)> {
    let rest = name.strip_prefix("gemini-api://")?;
    let (base, model) = rest.rsplit_once("/models/")?;
    if base.is_empty() || model.is_empty() {
        return None;
    }
    custom_base_url(base).map(|url| (url, model.to_string()))
}

fn custom_base_url(base: &str) -> Option<String> {
    let base_url = if base.starts_with("http://") || base.starts_with("https://") {
        base.to_string()
    } else {
        format!("https://{base}")
    };
    web_url(&base_url).then_some(base_url)
}

/// Formats `(base_url, model)` as `gemini-api://<base_url>/models/<model>`.
pub(crate) fn format_custom_model_name(base_url: &str, model: &str) -> String {
    let trimmed = base_url.trim_end_matches('/');
    format!("gemini-api://{trimmed}/models/{model}")
}

/// Where this plugin keeps provider keys: the host's credential store in
/// production, an in-memory map in tests.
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

/// Core's provider ID rule: ASCII letters, digits, `-`, `_` and `.`, 1 to
/// 128 bytes.
pub(crate) fn provider_id_ok(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// Core's rule for a model or display name: 1 to 128 characters, no
/// surrounding whitespace, no control character. Antigravity names models by
/// their labels, such as `Gemini 4 Neon (High)`.
pub(crate) fn model_ok(name: &str) -> bool {
    let count = name.chars().count();
    (1..=128).contains(&count) && name.trim() == name && !name.chars().any(char::is_control)
}

fn unknown_provider() -> FunctionError {
    PluginError::new(
        "antigravity.providers.unknownProvider",
        "Antigravity has no provider with this ID.",
    )
    .into()
}

fn unsupported_change() -> FunctionError {
    PluginError::new(
        "antigravity.providers.unsupportedChange",
        "Antigravity settings.json does not support that provider change.",
    )
    .into()
}

/// The value is read from the user's `settings.json`.
fn from_settings() -> Value {
    json!({ "layer": "user", "file": SETTINGS })
}

/// A user-defined label is a CLI menu entry, not a Lithe activation. Only
/// count a managed key when its Gemini URL actually points at that ID.
fn managed_model<'a>(key: &'a str, entry: &Value) -> Option<(&'a str, String)> {
    let id = key
        .strip_prefix(LITHE_MODEL_PREFIX)
        .filter(|id| model_ok(id))?;
    if entry
        .get("apiProvider")
        .is_some_and(|api| api != GOOGLE_GEMINI_PROVIDER)
    {
        return None;
    }
    let name = entry.get("modelName")?.as_str()?;
    let base = name
        .strip_suffix(id)?
        .strip_suffix("/models/")?
        .strip_prefix("gemini-api://")?;
    if base.is_empty() {
        return None;
    }
    custom_base_url(base).map(|url| (id, url))
}

/// Prefer the selected entry, then a managed entry over unrelated user
/// entries. The top-level catalog includes user labels on this URL;
/// the provider row reports only Lithe's actual menu IDs.
#[derive(Default)]
struct CustomEndpoint {
    base_url: String,
    models: Vec<String>,
    managed: Vec<String>,
}

fn custom_endpoint(root: &Map<String, Value>) -> Option<CustomEndpoint> {
    let entries = root
        .get("customModelsConfig")
        .and_then(|config| config.get("customModels"))?;
    let mut endpoint = entries.as_object().and_then(|entries| {
        let selected = root.get("model").and_then(Value::as_str);
        let base_url = selected
            .and_then(|key| {
                let entry = entries.get(key)?;
                managed_model(key, entry).map(|(_, url)| url).or_else(|| {
                    parse_custom_model_name(entry.get("modelName")?.as_str()?).map(|(url, _)| url)
                })
            })
            .or_else(|| {
                entries
                    .iter()
                    .find_map(|(key, entry)| managed_model(key, entry))
                    .map(|(_, url)| url)
            })?;
        Some(CustomEndpoint {
            base_url,
            ..Default::default()
        })
    });
    let mut add = |base_url: String, model: String, label: &str, managed: bool| {
        let label = label.trim();
        let label = if label.is_empty() {
            model.as_str()
        } else {
            label
        };
        let endpoint = endpoint.get_or_insert_with(|| CustomEndpoint {
            base_url: base_url.clone(),
            ..Default::default()
        });
        if endpoint.base_url != base_url || !model_ok(label) {
            return;
        }
        if managed && endpoint.managed.len() < MAX_MODELS {
            endpoint.managed.push(label.to_string());
        }
        if endpoint.models.len() < MAX_MODELS && !endpoint.models.iter().any(|id| id == label) {
            endpoint.models.push(label.to_string());
        }
    };
    match entries {
        Value::Array(entries) => {
            for entry in entries {
                let Some((base_url, model)) = entry
                    .get("modelName")
                    .and_then(Value::as_str)
                    .and_then(parse_custom_model_name)
                else {
                    continue;
                };
                let label = entry
                    .get("label")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                add(base_url, model, label, false);
            }
        }
        Value::Object(entries) => {
            for (key, entry) in entries {
                if let Some((id, base_url)) = managed_model(key, entry) {
                    add(base_url, id.to_string(), id, true);
                } else if let Some((base_url, model)) = entry
                    .get("modelName")
                    .and_then(Value::as_str)
                    .and_then(parse_custom_model_name)
                {
                    add(base_url, model, key, false);
                }
            }
        }
        _ => return None,
    }
    endpoint
}

/// Answers `{agentID, files: [{id, path, exists}]}` with the
/// `litheAgentProviders` snapshot of `settings.json`: the model, the provider
/// in use, Google Account and the Gemini API built into the CLI, and the
/// custom endpoint `customModelsConfig` names.
pub fn read(params: &Value, keys: Option<&dyn KeyStore>) -> Result<Value, FunctionError> {
    check_agent(params)?;
    let mut settings_path = None;
    for (id, path) in given_files(params)? {
        if id == SETTINGS {
            settings_path = path;
        }
    }
    let root = match settings_path {
        Some(path) if path.exists() => read_json_object(&path)?,
        _ => Map::new(),
    };
    Ok(snapshot(&root, keys))
}

fn snapshot(root: &Map<String, Value>, keys: Option<&dyn KeyStore>) -> Value {
    let model = root
        .get("model")
        .and_then(Value::as_str)
        .map(str::trim)
        .map(|model| model.strip_prefix(LITHE_MODEL_PREFIX).unwrap_or(model))
        .filter(|model| model_ok(model));
    let model_provider = root.get("modelProvider").and_then(Value::as_str);
    let custom = custom_endpoint(root);
    let key_set = keys.and_then(active_key).is_some();

    let mut providers = vec![
        json!({ "id": GOOGLE_ACCOUNT, "name": "Google Account", "builtIn": true }),
        json!({
            "id": GEMINI_API,
            "name": "Gemini API",
            "builtIn": true,
            "baseUrl": GEMINI_DEFAULT_BASE_URL,
            "keyVariable": "GEMINI_API_KEY",
        }),
    ];
    if let Some(custom) = &custom {
        providers.push(json!({
            "id": CUSTOM,
            "name": "customModelsConfig",
            "baseUrl": custom.base_url,
            "keySet": key_set,
            "source": from_settings(),
        }));
    }
    // An unset `modelProvider` is Google Account sign-in, the CLI's default;
    // `gemini` uses the custom endpoint when one is configured. Any other
    // value is not one this plugin knows, so no provider is reported in use.
    let current = match model_provider {
        None => Some(json!({ "id": GOOGLE_ACCOUNT, "source": { "layer": "default" } })),
        Some(GEMINI_API) => {
            let id = if custom.is_some() { CUSTOM } else { GEMINI_API };
            Some(json!({ "id": id, "source": from_settings() }))
        }
        Some(_) => None,
    };

    let mut answer = Map::new();
    answer.insert("format".into(), "litheAgentProviders".into());
    answer.insert("version".into(), 0.into());
    if let Some(model) = model {
        answer.insert(
            "model".into(),
            json!({ "id": model, "source": from_settings() }),
        );
    }
    if let Some(current) = current {
        if let Some(row) = providers.iter_mut().find(|row| row["id"] == current["id"]) {
            row["models"] = match &custom {
                Some(endpoint) if current["id"] == CUSTOM => json!(endpoint.managed),
                _ => json!([]),
            };
        }
        answer.insert("provider".into(), current);
    }
    answer.insert("providers".into(), Value::Array(providers));
    answer.insert(
        "presets".into(),
        // `wire` is Lithe's base protocol name: a provider in Lithe's global
        // provider library that speaks Gemini shows in this agent's model
        // picker by it.
        json!([{
            "id": "google-generative-ai",
            "name": "Gemini API",
            "wire": "geminiGenerateContent",
        }]),
    );
    answer.insert("profiles".into(), json!([]));
    if let Some(custom) = &custom {
        let models: Vec<Value> = custom
            .models
            .iter()
            .map(|label| json!({ "id": label, "provider": CUSTOM }))
            .collect();
        answer.insert("models".into(), Value::Array(models));
    }
    answer.insert(
        "targets".into(),
        json!({ "providers": SETTINGS, "model": SETTINGS, "provider": SETTINGS }),
    );
    Value::Object(answer)
}

/// A provider Lithe keeps, as a change gives it: `{id, name, baseUrl,
/// protocol?, model?}`. Antigravity speaks one protocol, so `protocol` is not
/// written.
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
        let id = provider["id"]
            .as_str()
            .filter(|id| provider_id_ok(id))
            .ok_or_else(invalid_params)?;
        provider["name"]
            .as_str()
            .filter(|name| model_ok(name))
            .ok_or_else(invalid_params)?;
        let base_url = provider["baseUrl"]
            .as_str()
            .filter(|url| url.len() <= MAX_URL_BYTES && web_url(url))
            .ok_or_else(invalid_params)?;
        if !matches!(provider["protocol"], Value::Null | Value::String(_)) {
            return Err(invalid_params());
        }
        let model = match &provider["model"] {
            Value::Null => None,
            Value::String(model) if model_ok(model) => Some(model.clone()),
            _ => return Err(invalid_params()),
        };
        let models = match &provider["models"] {
            Value::Null => None,
            Value::Array(items) => {
                if items.len() > MAX_MODELS {
                    return Err(invalid_params());
                }
                let mut seen = BTreeSet::new();
                let mut models = Vec::new();
                for item in items {
                    let model = item
                        .as_str()
                        .filter(|model| model_ok(model))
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
            id: id.to_string(),
            base_url: base_url.to_string(),
            model,
            models,
        })
    }
}

/// How a change treats a provider's key. A `Set` value lives only in memory.
enum Key {
    Keep,
    Set(String),
    Clear,
}

/// One change Core sends, by its `op`.
enum Change {
    Add {
        id: String,
        key: Option<String>,
    },
    Update {
        provider: Saved,
        key: Key,
        active: bool,
    },
    Remove(String),
    /// Switch to a built-in provider or the configured custom endpoint, or,
    /// with a definition, to a provider Lithe keeps.
    SetProvider {
        id: String,
        saved: Option<Saved>,
    },
    SetModel(String),
    /// The models the active custom endpoint lists, for `setProviderModels`.
    Models(Vec<String>),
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
                .filter(|id| provider_id_ok(id))
                .map(str::to_string)
                .ok_or_else(invalid_params)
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
            Some("setProviderModels") => {
                only(&["op", "id", "models"])?;
                model_ok(change["id"].as_str().ok_or_else(invalid_params)?)
                    .then_some(())
                    .ok_or_else(invalid_params)?;
                let items = change["models"].as_array().ok_or_else(invalid_params)?;
                if items.len() > MAX_MODELS {
                    return Err(invalid_params());
                }
                let mut seen = BTreeSet::new();
                let mut models = Vec::new();
                for item in items {
                    let id = item
                        .get("id")
                        .and_then(Value::as_str)
                        .filter(|id| model_ok(id))
                        .ok_or_else(invalid_params)?;
                    if !seen.insert(id) {
                        return Err(invalid_params());
                    }
                    models.push(id.to_string());
                }
                Ok(Self::Models(models))
            }
            Some("setProvider") => {
                only(&["id", "provider"])?;
                let id = id()?;
                let saved = match &change["provider"] {
                    Value::Null => None,
                    provider => {
                        let saved = Saved::of(provider)?;
                        if saved.id != id {
                            return Err(invalid_params());
                        }
                        Some(saved)
                    }
                };
                Ok(Self::SetProvider { id, saved })
            }
            Some("setModel") => {
                only(&["model"])?;
                change["model"]
                    .as_str()
                    .filter(|model| model_ok(model))
                    .map(|model| Self::SetModel(model.to_string()))
                    .ok_or_else(invalid_params)
            }
            Some(_) => Err(unsupported_change()),
            None => Err(invalid_params()),
        }
    }
}

/// Answers `{agentID, file: {id, staging, exists}, change}`: changes Core's
/// staged copy of `settings.json` and the keys this plugin keeps, and leaves
/// the copy alone when it already is as asked.
pub fn edit(params: &Value, keys: Option<&dyn KeyStore>) -> Result<Value, FunctionError> {
    check_agent(params)?;
    let file = &params["file"];
    let (Some(id), Some(staging), Some(exists)) = (
        file["id"].as_str(),
        file["staging"].as_str(),
        file["exists"].as_bool(),
    ) else {
        return Err(invalid_params());
    };
    if id != SETTINGS {
        return Err(unknown_file());
    }
    let staging = Path::new(staging);
    if !staging.is_absolute() {
        return Err(invalid_params());
    }
    let change = Change::of(&params["change"])?;
    let before = if exists && staging.exists() {
        read_json_object(staging)?
    } else {
        Map::new()
    };
    let mut root = before.clone();
    match change {
        Change::Add { id, key } => {
            if let Some(key) = key {
                set_key(keys, &id, &key)?;
            }
        }
        Change::Update {
            provider,
            key,
            active,
        } => {
            if active {
                // A saved model can be stale. Only initialize a new settings
                // file from an explicit selection, never reset the CLI choice.
                if let Some(models) = &provider.models {
                    set_provider_menu(&mut root, &provider.base_url, models)?;
                    if !exists {
                        if let Some(model) = &provider.model {
                            select_managed_model(&mut root, model);
                        }
                    }
                } else {
                    retarget_menu(&mut root, &provider.base_url);
                }
                root.insert("modelProvider".into(), json!(GEMINI_API));
            }
            match key {
                Key::Keep => {}
                Key::Set(key) => set_key(keys, &provider.id, &key)?,
                Key::Clear => delete_key(keys, &credential_key(&provider.id)?)?,
            }
        }
        Change::Remove(id) => {
            delete_key(keys, &credential_key(&id)?)?;
            let store = keys.ok_or_else(credentials_failed)?;
            if store.get(ACTIVE_PROVIDER_KEY).ok().flatten().as_deref() == Some(id.as_str()) {
                delete_key(keys, ACTIVE_PROVIDER_KEY)?;
            }
        }
        Change::SetProvider { id, saved } => match (id.as_str(), saved) {
            (_, Some(saved)) => {
                // Older saved providers have a single model, not a menu.
                let listed = saved.models.as_deref().unwrap_or(saved.model.as_slice());
                set_provider_menu(&mut root, &saved.base_url, listed)?;
                root.insert("modelProvider".into(), json!(GEMINI_API));
                if let Some(model) = &saved.model {
                    select_managed_model(&mut root, model);
                }
                keys.ok_or_else(credentials_failed)?
                    .set(ACTIVE_PROVIDER_KEY, &saved.id)
                    .map_err(|_| credentials_failed())?;
            }
            (GOOGLE_ACCOUNT, None) => {
                root.shift_remove("modelProvider");
                delete_key(keys, ACTIVE_PROVIDER_KEY)?;
            }
            (GEMINI_API, None) => {
                // Never drop the user's custom entries or sibling settings.
                set_provider_menu(&mut root, GEMINI_DEFAULT_BASE_URL, &[])?;
                root.insert("modelProvider".into(), json!(GEMINI_API));
                delete_key(keys, ACTIVE_PROVIDER_KEY)?;
            }
            (CUSTOM, None) if custom_endpoint(&root).is_some() => {
                root.insert("modelProvider".into(), json!(GEMINI_API));
            }
            _ => return Err(unknown_provider()),
        },
        Change::SetModel(model) => {
            if root.get("modelProvider").and_then(Value::as_str) != Some(GEMINI_API)
                || !select_managed_model(&mut root, &model)
            {
                root.insert("model".into(), json!(model));
            }
        }
        Change::Models(models) => {
            if let Some(endpoint) = custom_endpoint(&root) {
                set_provider_menu(&mut root, &endpoint.base_url, &models)?;
            }
        }
    }
    // JSON object equality ignores key order, but the CLI menu does not.
    let changed = root != before || menu_keys(&root).ne(menu_keys(&before));
    if changed {
        write_json_object(staging, &root)?;
    }
    Ok(json!({ "format": "litheAgentProvidersEdit", "version": 0, "changed": changed }))
}

fn set_key(keys: Option<&dyn KeyStore>, provider_id: &str, key: &str) -> Result<(), FunctionError> {
    let name = credential_key(provider_id)?;
    keys.ok_or_else(credentials_failed)?
        .set(&name, key)
        .map_err(|_| credentials_failed())
}

fn delete_key(keys: Option<&dyn KeyStore>, name: &str) -> Result<(), FunctionError> {
    keys.ok_or_else(credentials_failed)?
        .delete(name)
        .map_err(|_| credentials_failed())
}

fn menu_keys(root: &Map<String, Value>) -> impl Iterator<Item = &String> {
    root.get("customModelsConfig")
        .and_then(|config| config.get("customModels"))
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(|entries| entries.keys())
        .filter(|key| key.starts_with(LITHE_MODEL_PREFIX))
}

/// Never manufacture a selection from the first menu entry or a default.
fn select_managed_model(root: &mut Map<String, Value>, model: &str) -> bool {
    let key = format!("{LITHE_MODEL_PREFIX}{model}");
    let entry = root
        .get("customModelsConfig")
        .and_then(|config| config.get("customModels"))
        .and_then(|entries| entries.get(&key));
    if entry.and_then(|entry| managed_model(&key, entry)).is_none() {
        return false;
    }
    root.insert("model".into(), key.into());
    true
}

/// Without `models`, only move existing managed URLs. Keep row order, extra
/// properties, legacy arrays and an empty menu exactly as they were.
fn retarget_menu(root: &mut Map<String, Value>, base_url: &str) {
    let Some(entries) = root
        .get_mut("customModelsConfig")
        .and_then(|config| config.get_mut("customModels"))
        .and_then(Value::as_object_mut)
    else {
        return;
    };
    for (key, entry) in entries {
        if let Some((id, old)) = managed_model(key, entry) {
            if old != base_url.trim_end_matches('/') {
                entry["modelName"] = format_custom_model_name(base_url, id).into();
            }
        }
    }
}

/// Replace only the projection. A legacy array cannot safely be overwritten
/// by a map, nor may a malformed or user-owned key be silently repurposed.
fn set_provider_menu(
    root: &mut Map<String, Value>,
    base_url: &str,
    models: &[String],
) -> Result<(), FunctionError> {
    if models.is_empty() {
        let Some(entries) = root
            .get_mut("customModelsConfig")
            .and_then(|config| config.get_mut("customModels"))
            .and_then(Value::as_object_mut)
        else {
            return Ok(());
        };
        entries.retain(|key, entry| managed_model(key, entry).is_none());
        return Ok(());
    }
    let config = root
        .entry("customModelsConfig")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(invalid_file)?;
    let entries = config
        .entry("customModels")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(invalid_file)?;
    entries.retain(|key, entry| managed_model(key, entry).is_none());
    for model in models {
        let key = format!("{LITHE_MODEL_PREFIX}{model}");
        if entries.contains_key(&key) {
            return Err(invalid_file());
        }
        entries.insert(
            key,
            json!({
                "apiProvider": GOOGLE_GEMINI_PROVIDER,
                "modelName": format_custom_model_name(base_url, model),
            }),
        );
    }
    Ok(())
}

/// The key a probe uses for a provider when the request gives none: the one
/// stored for that provider, or, for the configured custom endpoint, the one
/// stored for the provider Lithe made active.
pub(crate) fn stored_key(keys: &dyn KeyStore, provider_id: &str) -> Option<String> {
    if provider_id == CUSTOM {
        return active_key(keys);
    }
    let name = credential_key(provider_id).ok()?;
    keys.get(&name).ok()?.filter(|key| !key.is_empty())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::{BTreeSet, HashMap};
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};

    /// The plugin's credentials, in memory.
    #[derive(Default)]
    pub(crate) struct Keys(pub(crate) RefCell<HashMap<String, String>>);

    impl KeyStore for Keys {
        fn get(&self, key: &str) -> Result<Option<String>, ()> {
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

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            static N: AtomicU32 = AtomicU32::new(0);
            let dir = std::env::temp_dir().join(format!(
                "lithe-agy-prov-{}-{}",
                std::process::id(),
                N.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&dir).expect("dir");
            Self(dir)
        }

        fn settings(&self) -> PathBuf {
            self.0.join("settings.json")
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// What Core sends a providers `read`: every declared file.
    fn read_params(settings: &Path) -> Value {
        let files: Vec<Value> = ["mcp", "hooks", SETTINGS]
            .iter()
            .map(|id| {
                let path = if *id == SETTINGS {
                    settings.to_path_buf()
                } else {
                    settings.with_file_name(format!("{id}.json"))
                };
                json!({ "id": id, "path": path, "exists": path.exists() })
            })
            .collect();
        json!({ "agentID": "antigravity", "files": files })
    }

    /// What Core sends a providers `edit` for `settings.json`.
    fn edit_params(settings: &Path, change: Value) -> Value {
        json!({
            "agentID": "antigravity",
            "file": { "id": SETTINGS, "staging": settings, "exists": settings.exists() },
            "change": change,
        })
    }

    fn known(value: &Value, fields: &[&str]) {
        for key in value.as_object().expect("object").keys() {
            assert!(
                fields.contains(&key.as_str()),
                "unknown field {key} in {value}"
            );
        }
    }

    fn source(value: &Value) {
        if value.is_null() {
            return;
        }
        known(value, &["layer", "file", "path", "variable", "profile"]);
        let layer = value["layer"].as_str().expect("layer");
        assert!(["user", "profile", "default", "environment"].contains(&layer));
        if let Some(file) = value["file"].as_str() {
            assert!(["mcp", "hooks", SETTINGS].contains(&file), "{file}");
        }
    }

    /// The rules Core's `ProvidersSnapshot` applies to a read answer that this
    /// plugin can break: closed field sets everywhere, sources by layer and
    /// declared file, unique provider IDs, models naming listed providers and
    /// targets naming declared files.
    pub(crate) fn conforms(answer: &Value) {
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
                "presets",
                "targets",
            ],
        );
        assert_eq!(answer["format"], "litheAgentProviders");
        assert_eq!(answer["version"], 0);
        if !answer["model"].is_null() {
            known(&answer["model"], &["id", "source"]);
            assert!(model_ok(answer["model"]["id"].as_str().expect("model.id")));
            source(&answer["model"]["source"]);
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
                    "headers",
                    "queryParameterNames",
                    "enabled",
                    "builtIn",
                    "source",
                ],
            );
            let id = provider["id"].as_str().expect("id");
            assert!(provider_id_ok(id) && ids.insert(id.to_string()), "{id}");
            assert!(model_ok(provider["name"].as_str().expect("name")));
            if answer["provider"]["id"] == id {
                let models = provider["models"].as_array().expect("provider models");
                let mut seen = BTreeSet::new();
                assert!(models.len() <= MAX_MODELS);
                for model in models {
                    let model = model.as_str().expect("model ID");
                    assert!(model_ok(model) && seen.insert(model));
                }
            }
            source(&provider["source"]);
        }
        if !answer["provider"].is_null() {
            known(&answer["provider"], &["id", "name", "source"]);
            let id = answer["provider"]["id"].as_str().expect("provider.id");
            assert!(ids.contains(id), "current provider {id} is not listed");
            source(&answer["provider"]["source"]);
        }
        let mut models = BTreeSet::new();
        for model in answer["models"].as_array().map_or(&[][..], Vec::as_slice) {
            known(
                model,
                &[
                    "id",
                    "name",
                    "provider",
                    "efforts",
                    "defaultEffort",
                    "speeds",
                    "defaultSpeed",
                    "contextWindow",
                    "description",
                ],
            );
            let id = model["id"].as_str().expect("id");
            assert!(model_ok(id) && models.insert(id.to_string()), "{id}");
            if let Some(provider) = model["provider"].as_str() {
                assert!(ids.contains(provider), "model provider {provider}");
            }
        }
        for preset in answer["presets"].as_array().map_or(&[][..], Vec::as_slice) {
            known(
                preset,
                &[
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
                ],
            );
            assert_eq!(preset["wire"], "geminiGenerateContent");
            // Lithe keeps the list, so a preset names no key variable.
            assert!(preset["keyVariable"].is_null());
        }
        known(
            &answer["targets"],
            &["providers", "model", "provider", "profile", "modelMenu"],
        );
        for (_, file) in answer["targets"].as_object().expect("targets") {
            assert!(["mcp", "hooks", SETTINGS].contains(&file.as_str().expect("file")));
        }
    }

    fn read_now(settings: &Path, keys: &Keys) -> Value {
        let answer = read(&read_params(settings), Some(keys)).expect("read");
        conforms(&answer);
        answer
    }

    fn edit_now(settings: &Path, keys: &Keys, change: Value) -> Value {
        let answer = edit(&edit_params(settings, change), Some(keys)).expect("edit");
        known(&answer, &["format", "version", "changed"]);
        assert_eq!(answer["format"], "litheAgentProvidersEdit");
        assert_eq!(answer["version"], 0);
        answer
    }

    #[test]
    fn google_account_sign_in_reads_as_cores_snapshot() {
        let dir = Scratch::new();
        fs::write(
            dir.settings(),
            r#"{"colorScheme":"light","model":"Gemini 4 Neon (XHigh)","trustedWorkspaces":["/tmp"]}"#,
        )
        .expect("write");
        let answer = read_now(&dir.settings(), &Keys::default());
        assert_eq!(
            answer["model"],
            json!({ "id": "Gemini 4 Neon (XHigh)", "source": { "layer": "user", "file": "settings" } })
        );
        assert_eq!(
            answer["provider"],
            json!({ "id": "googleAccount", "source": { "layer": "default" } })
        );
        assert_eq!(answer["providers"].as_array().expect("providers").len(), 2);
        assert!(answer.get("models").is_none());
        assert_eq!(
            answer["targets"],
            json!({ "providers": "settings", "model": "settings", "provider": "settings" })
        );
    }

    #[test]
    fn a_missing_settings_file_reads_as_the_cli_defaults() {
        let dir = Scratch::new();
        let answer = read_now(&dir.settings(), &Keys::default());
        assert!(answer.get("model").is_none());
        assert_eq!(answer["provider"]["id"], GOOGLE_ACCOUNT);
    }

    #[test]
    fn an_unreadable_settings_file_is_an_error_not_an_empty_configuration() {
        let dir = Scratch::new();
        fs::write(dir.settings(), "{ not json").expect("write");
        assert!(read(&read_params(&dir.settings()), None).is_err());
    }

    #[test]
    fn custom_models_list_only_with_the_endpoint_they_name() {
        let dir = Scratch::new();
        // customModelsConfig without modelProvider: the endpoint is listed so
        // the user can switch to it, but Google Account stays in use.
        fs::write(
            dir.settings(),
            r#"{"customModelsConfig":{"customModels":[
                {"modelName":"gemini-api://https://proxy.example/v1beta/models/gemini-2.5-pro","label":"Pro"},
                {"modelName":"gemini-api://https://proxy.example/v1beta/models/gemini-2.5-flash"},
                {"modelName":"not a custom model"}
            ]}}"#,
        )
        .expect("write");
        let answer = read_now(&dir.settings(), &Keys::default());
        assert_eq!(answer["provider"]["id"], GOOGLE_ACCOUNT);
        assert_eq!(
            answer["models"],
            json!([
                { "id": "Pro", "provider": "custom" },
                { "id": "gemini-2.5-flash", "provider": "custom" }
            ])
        );
    }

    #[test]
    fn activated_global_models_use_the_map_format_and_read_back_by_id() {
        let dir = Scratch::new();
        let settings = dir.settings();
        let keys = Keys::default();
        let saved = json!({ "id": "relay", "name": "Relay",
            "baseUrl": "https://relay.example/v1beta", "model": "vendor/model-a",
            "models": ["vendor/model-a", "vendor/model-b"] });
        edit_now(
            &settings,
            &keys,
            json!({ "op": "updateProvider", "provider": saved, "key": "sk-1", "active": true }),
        );
        let text = fs::read_to_string(&settings).expect("settings");
        let root: Value = serde_json::from_str(&text).expect("json");
        assert_eq!(root["model"], "lithe/vendor/model-a");
        assert_eq!(
            root["customModelsConfig"]["customModels"]["lithe/vendor/model-b"],
            json!({
                "apiProvider": "API_PROVIDER_GOOGLE_GEMINI",
                "modelName": "gemini-api://https://relay.example/v1beta/models/vendor/model-b"
            })
        );
        let answer = read_now(&settings, &keys);
        assert_eq!(answer["model"]["id"], "vendor/model-a");
        assert_eq!(
            answer["models"],
            json!([
                { "id": "vendor/model-a", "provider": "custom" },
                { "id": "vendor/model-b", "provider": "custom" }
            ])
        );
    }

    #[test]
    fn menu_updates_preserve_user_settings_and_read_back_only_managed_ids() {
        let dir = Scratch::new();
        let settings = dir.settings();
        let keys = Keys::default();
        let mut root = json!({"modelProvider":"gemini", "model":"lithe/second",
            "customModelsConfig":{"extra":42, "customModels":{
                "other":{"modelName":"gemini-api://https://other.example/models/user"},
                "mine":{"modelName":"gemini-api://https://relay.example/models/user"}
            }}, "colorScheme":"light"});
        fs::write(&settings, root.to_string()).unwrap();
        let mut update = json!({"op":"updateProvider", "active":true,
            "provider":{"id":"relay", "name":"Relay", "baseUrl":"https://relay.example",
                "model":"first", "models":["first", "second"]}});
        assert_eq!(edit_now(&settings, &keys, update.clone())["changed"], true);
        update["provider"]["models"] = json!(["second", "first"]);
        assert_eq!(edit_now(&settings, &keys, update.clone())["changed"], true);
        let answer = read_now(&settings, &keys);
        assert_eq!(answer["providers"][2]["baseUrl"], "https://relay.example");
        assert_eq!(answer["providers"][2]["models"], json!(["second", "first"]));
        assert_eq!(answer["models"][0]["id"], "mine");
        assert_eq!(answer["model"]["id"], "second");
        update["provider"]
            .as_object_mut()
            .unwrap()
            .shift_remove("models");
        let before = fs::read(&settings).unwrap();
        assert_eq!(edit_now(&settings, &keys, update.clone())["changed"], false);
        assert_eq!(fs::read(&settings).unwrap(), before);

        // A change outside the plugin must be visible immediately, not echoed.
        let mut disk: Value = serde_json::from_slice(&before).unwrap();
        disk["customModelsConfig"]["customModels"]
            .as_object_mut()
            .unwrap()
            .shift_remove("lithe/first");
        fs::write(&settings, disk.to_string()).unwrap();
        assert_eq!(
            read_now(&settings, &keys)["providers"][2]["models"],
            json!(["second"])
        );
        let replace =
            json!({"op":"setProviderModels", "id":"custom", "models":[{"id":"vendor/new"}]});
        edit_now(&settings, &keys, replace);
        let answer = read_now(&settings, &keys);
        assert_eq!(answer["providers"][2]["models"], json!(["vendor/new"]));
        assert_eq!(answer["model"]["id"], "second");
        edit_now(
            &settings,
            &keys,
            json!({"op":"setModel", "model":"vendor/new"}),
        );
        root["model"] = json!("lithe/vendor/new");
        update["provider"]["models"] = json!([]);
        assert_eq!(edit_now(&settings, &keys, update.clone())["changed"], true);
        assert_eq!(edit_now(&settings, &keys, update)["changed"], false);
        assert_eq!(
            read_now(&settings, &keys)["providers"][2]["models"],
            json!([])
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&fs::read(&settings).unwrap()).unwrap(),
            root
        );
    }

    #[test]
    fn an_empty_menu_cannot_supply_an_endpoint_or_a_default_model() {
        let dir = Scratch::new();
        let settings = dir.settings();
        let keys = Keys::default();
        let mut update = json!({"op":"updateProvider", "active":true,
            "provider":{"id":"relay", "name":"Relay", "baseUrl":"https://relay.example",
                "models":["only"]}});
        edit_now(&settings, &keys, update.clone());
        assert!(read_now(&settings, &keys).get("model").is_none());
        update["provider"]["models"] = json!([]);
        edit_now(&settings, &keys, update.clone());
        update["provider"]
            .as_object_mut()
            .unwrap()
            .shift_remove("models");
        update["provider"]["model"] = json!("stale");
        assert_eq!(edit_now(&settings, &keys, update)["changed"], false);
        let answer = read_now(&settings, &keys);
        assert_eq!(answer["provider"]["id"], GEMINI_API);
        assert_eq!(answer["providers"][1]["models"], json!([]));
        assert!(answer.get("model").is_none());
    }

    #[test]
    fn selected_user_endpoint_does_not_claim_another_endpoints_menu() {
        let dir = Scratch::new();
        let settings = dir.settings();
        let root = json!({"modelProvider":"gemini", "model":"Mine",
        "customModelsConfig":{"customModels":{
            "lithe/different":{"modelName":"gemini-api://https://other.example/models/different"},
            "Mine":{"modelName":"gemini-api://https://mine.example/models/m"}
        }}});
        fs::write(&settings, root.to_string()).unwrap();
        let answer = read_now(&settings, &Keys::default());
        assert_eq!(answer["providers"][2]["baseUrl"], "https://mine.example");
        assert_eq!(answer["providers"][2]["models"], json!([]));
    }

    #[test]
    fn legacy_arrays_are_not_replaced_by_maps_or_counted_as_managed() {
        let dir = Scratch::new();
        let settings = dir.settings();
        let keys = Keys::default();
        let original = r#"{"modelProvider":"gemini","customModelsConfig":{"customModels":[{"label":"Mine","modelName":"gemini-api://https://relay.example/models/m"}]}}"#;
        fs::write(&settings, original).unwrap();
        assert_eq!(
            read_now(&settings, &keys)["providers"][2]["models"],
            json!([])
        );
        let change = json!({"op":"updateProvider", "key":"synthetic", "active":true,
            "provider":{"id":"relay", "name":"Relay", "baseUrl":"https://relay.example",
                "models":["new"]}});
        assert!(edit(&edit_params(&settings, change), Some(&keys)).is_err());
        assert!(keys.0.borrow().is_empty());
        edit_now(
            &settings,
            &keys,
            json!({"op":"setProviderModels", "id":"custom", "models":[]}),
        );
        assert_eq!(fs::read_to_string(&settings).unwrap(), original);
    }

    #[test]
    fn switching_providers_changes_settings_and_shows_in_a_reread() {
        let dir = Scratch::new();
        let settings = dir.settings();
        fs::write(
            &settings,
            r#"{"model":"Gemini 4 Neon (High)","colorScheme":"light"}"#,
        )
        .expect("write");
        let keys = Keys::default();

        // Lithe saves a provider with its key, then makes it active.
        let saved = json!({ "id": "my-proxy", "name": "My proxy",
            "baseUrl": "https://proxy.example/v1beta", "model": "gemini-2.5-pro" });
        let added = edit_now(
            &settings,
            &keys,
            json!({ "op": "addProvider", "provider": saved, "key": "sk-1" }),
        );
        assert_eq!(added["changed"], false);
        let set = edit_now(
            &settings,
            &keys,
            json!({ "op": "setProvider", "id": "my-proxy", "provider": saved }),
        );
        assert_eq!(set["changed"], true);
        let answer = read_now(&settings, &keys);
        assert_eq!(answer["provider"]["id"], CUSTOM);
        let custom = &answer["providers"][2];
        // Core finds the active saved provider by its base URL.
        assert_eq!(custom["baseUrl"], "https://proxy.example/v1beta");
        assert_eq!(custom["keySet"], true);
        assert_eq!(answer["model"]["id"], "gemini-2.5-pro");
        let text = fs::read_to_string(&settings).expect("settings");
        assert!(text.contains("\"colorScheme\": \"light\""), "{text}");
        assert!(!text.contains("sk-1"), "keys never reach settings.json");

        // The built-in Gemini API drops the custom endpoint and the stored key.
        edit_now(
            &settings,
            &keys,
            json!({ "op": "setProvider", "id": "gemini" }),
        );
        let answer = read_now(&settings, &keys);
        assert_eq!(answer["provider"]["id"], GEMINI_API);
        assert_eq!(answer["providers"].as_array().expect("providers").len(), 2);

        // Back to Google Account sign-in.
        edit_now(
            &settings,
            &keys,
            json!({ "op": "setProvider", "id": "googleAccount" }),
        );
        let answer = read_now(&settings, &keys);
        assert_eq!(answer["provider"]["id"], GOOGLE_ACCOUNT);
        assert!(!fs::read_to_string(&settings)
            .expect("settings")
            .contains("modelProvider"));
    }

    #[test]
    fn setting_the_model_writes_it_and_an_unchanged_model_writes_nothing() {
        let dir = Scratch::new();
        let settings = dir.settings();
        fs::write(&settings, r#"{"model":"Gemini 4 Neon (High)"}"#).expect("write");
        let keys = Keys::default();
        let changed = edit_now(
            &settings,
            &keys,
            json!({ "op": "setModel", "model": "Gemini 4 Neon (XHigh)" }),
        );
        assert_eq!(changed["changed"], true);
        assert_eq!(
            read_now(&settings, &keys)["model"]["id"],
            "Gemini 4 Neon (XHigh)"
        );
        let same = edit_now(
            &settings,
            &keys,
            json!({ "op": "setModel", "model": "Gemini 4 Neon (XHigh)" }),
        );
        assert_eq!(same["changed"], false);
    }

    #[test]
    fn a_staged_copy_that_does_not_exist_yet_starts_empty() {
        let dir = Scratch::new();
        let settings = dir.settings();
        let keys = Keys::default();
        edit_now(
            &settings,
            &keys,
            json!({ "op": "setModel", "model": "Gemini 4 Neon (High)" }),
        );
        assert_eq!(
            read_now(&settings, &keys)["model"]["id"],
            "Gemini 4 Neon (High)"
        );
    }

    #[test]
    fn updating_the_active_provider_rewrites_its_endpoint_and_key() {
        let dir = Scratch::new();
        let settings = dir.settings();
        let keys = Keys::default();
        let saved = json!({ "id": "relay", "name": "Relay",
            "baseUrl": "https://relay.example/v1beta", "model": "second",
            "models": ["first", "second"] });
        edit_now(
            &settings,
            &keys,
            json!({ "op": "setProvider", "id": "relay", "provider": saved }),
        );
        let moved = json!({ "id": "relay", "name": "Relay",
            "baseUrl": "https://relay2.example/v1beta", "model": "gemini-2.5-flash" });
        edit_now(
            &settings,
            &keys,
            json!({ "op": "updateProvider", "provider": moved, "key": "sk-2", "active": true }),
        );
        let answer = read_now(&settings, &keys);
        assert_eq!(
            answer["providers"][2]["baseUrl"],
            "https://relay2.example/v1beta"
        );
        assert_eq!(answer["providers"][2]["keySet"], true);
        assert_eq!(answer["providers"][2]["models"], json!(["first", "second"]));
        assert_eq!(answer["model"]["id"], "second");
        edit_now(
            &settings,
            &keys,
            json!({ "op": "updateProvider", "provider": moved, "clearKey": true, "active": true }),
        );
        assert_eq!(read_now(&settings, &keys)["providers"][2]["keySet"], false);

        // Removing a saved provider drops its key and its active mark.
        edit_now(
            &settings,
            &keys,
            json!({ "op": "removeProvider", "id": "relay" }),
        );
        assert!(keys.0.borrow().is_empty());
    }

    #[test]
    fn changes_breaking_the_contract_are_refused() {
        let dir = Scratch::new();
        let settings = dir.settings();
        let keys = Keys::default();
        for change in [
            json!({ "op": "setEffort", "effort": "high" }),
            json!({ "op": "setProvider", "id": "nobody" }),
            json!({ "op": "setModel", "model": " padded " }),
            json!({ "op": "setModel", "model": "m", "extra": 1 }),
            json!({ "kind": "setModel", "model": "m" }),
            json!({ "op": "addProvider", "provider": { "id": "x", "name": "X" } }),
        ] {
            assert!(
                edit(&edit_params(&settings, change.clone()), Some(&keys)).is_err(),
                "{change}"
            );
        }
        let wrong_file = json!({
            "agentID": "antigravity",
            "file": { "id": "mcp", "staging": settings, "exists": false },
            "change": { "op": "setModel", "model": "m" },
        });
        assert!(edit(&wrong_file, Some(&keys)).is_err());
        assert!(!settings.exists());
    }
}
