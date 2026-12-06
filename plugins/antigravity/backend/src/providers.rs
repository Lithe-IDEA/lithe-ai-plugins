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

use std::path::{Path, PathBuf};

use lithe_plugin_sdk::{Credentials, FunctionError, PluginError};
use serde_json::{json, Map, Value};

use crate::configuration::{
    check_agent, given_files, invalid_params, name_ok, read_json_object, unknown_file, web_url,
    write_json_object, SETTINGS,
};

pub const READ: &str = "antigravity.providers.read";
pub const EDIT: &str = "antigravity.providers.edit";

#[cfg(test)]
pub const OPERATIONS: [&str; 5] = [
    "addProvider",
    "updateProvider",
    "removeProvider",
    "setProvider",
    "setModel",
];

pub(crate) const GOOGLE_ACCOUNT: &str = "googleAccount";
pub(crate) const GEMINI_API: &str = "gemini";
pub(crate) const CUSTOM: &str = "custom";
pub(crate) const GEMINI_DEFAULT_BASE_URL: &str = "https://generativelanguage.googleapis.com/v1beta";

const CREDENTIAL_PREFIX: &str = "provider:";
const ACTIVE_PROVIDER_KEY: &str = "active:provider";
const MAX_CREDENTIAL_KEY: usize = 128;
pub(crate) const MAX_KEY_BYTES: usize = 1024;
const MAX_URL_BYTES: usize = 2048;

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
    if key.len() > MAX_CREDENTIAL_KEY || !name_ok(provider_id) {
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
    let active_id = credentials.get(ACTIVE_PROVIDER_KEY).ok()??;
    let key_name = credential_key(&active_id).ok()?;
    credentials.get(&key_name).ok()?
}

fn default_settings_path() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)?;
    Some(
        home.join(".gemini")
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
    let base_url = if base.starts_with("http://") || base.starts_with("https://") {
        base.to_string()
    } else {
        format!("https://{base}")
    };
    web_url(&base_url).then_some((base_url, model.to_string()))
}

/// Formats `(base_url, model)` as `gemini-api://<base_url>/models/<model>`.
pub(crate) fn format_custom_model_name(base_url: &str, model: &str) -> String {
    let trimmed = base_url.trim_end_matches('/');
    format!("gemini-api://{trimmed}/models/{model}")
}

/// Reads the current model and provider state from `settings.json`.
pub fn read(params: &Value, credentials: Option<&Credentials>) -> Result<Value, FunctionError> {
    check_agent(params)?;
    let files = given_files(params)?;
    let mut settings_path = None;
    for (id, path) in files {
        if id == SETTINGS {
            settings_path = path;
        }
    }
    let root = match settings_path {
        Some(path) if path.exists() => read_json_object(&path).unwrap_or_default(),
        _ => Map::new(),
    };

    let model_str = root
        .get("model")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let model_provider = root
        .get("modelProvider")
        .and_then(Value::as_str)
        .unwrap_or_default();

    let mut custom_base_url: Option<String> = None;
    let mut custom_models: Vec<Value> = Vec::new();
    if let Some(entries) = root
        .get("customModelsConfig")
        .and_then(|c| c.get("customModels"))
        .and_then(Value::as_array)
    {
        for entry in entries {
            if let Some(model_name) = entry.get("modelName").and_then(Value::as_str) {
                if let Some((base, model_id)) = parse_custom_model_name(model_name) {
                    if custom_base_url.is_none() {
                        custom_base_url = Some(base);
                    }
                    let label = entry
                        .get("label")
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or(&model_id);
                    custom_models.push(json!({
                        "id": label,
                        "name": label,
                        "provider": CUSTOM,
                    }));
                }
            }
        }
    }

    let has_stored_key = credentials
        .and_then(|c| c.get(ACTIVE_PROVIDER_KEY).ok().flatten())
        .and_then(|id| credential_key(&id).ok())
        .and_then(|k| credentials.and_then(|c| c.get(&k).ok().flatten()))
        .is_some();

    let mut providers = vec![
        json!({
            "id": GOOGLE_ACCOUNT,
            "name": "Google Account",
            "builtIn": true,
            "editable": false,
        }),
        json!({
            "id": GEMINI_API,
            "name": "Gemini API",
            "builtIn": true,
            "baseUrl": GEMINI_DEFAULT_BASE_URL,
            "keyVariable": "GEMINI_API_KEY",
            "editable": false,
        }),
    ];

    let current = if model_provider == GEMINI_API {
        if let Some(base_url) = custom_base_url {
            let custom = json!({
                "id": CUSTOM,
                "name": "customModelsConfig",
                "builtIn": false,
                "baseUrl": base_url,
                "keySet": has_stored_key,
                "editable": true,
            });
            providers.push(custom.clone());
            custom
        } else {
            json!({
                "id": GEMINI_API,
                "name": "Gemini API",
                "builtIn": true,
                "baseUrl": GEMINI_DEFAULT_BASE_URL,
                "keyVariable": "GEMINI_API_KEY",
                "keySet": has_stored_key,
                "editable": false,
            })
        }
    } else {
        providers[0].clone()
    };

    let mut answer = Map::new();
    answer.insert("format".into(), "litheAgentProviders".into());
    answer.insert("version".into(), 0.into());
    if let Some(m) = model_str {
        answer.insert(
            "model".into(),
            json!({ "id": m, "source": { "kind": "user", "fileID": SETTINGS } }),
        );
    }
    answer.insert("provider".into(), current);
    answer.insert("providers".into(), Value::Array(providers));
    answer.insert(
        "presets".into(),
        json!([{ "id": "google-generative-ai", "name": "Gemini API" }]),
    );
    answer.insert("profiles".into(), json!([]));
    if !custom_models.is_empty() {
        answer.insert("models".into(), Value::Array(custom_models));
    }
    answer.insert("targets".into(), json!({ "settings": SETTINGS }));
    Ok(Value::Object(answer))
}

/// Applies one provider or model edit to Core's staged `settings.json` copy
/// and/or this plugin's isolated credential namespace.
pub fn edit(params: &Value, credentials: Option<&Credentials>) -> Result<Value, FunctionError> {
    check_agent(params)?;
    let file_id = params["fileID"].as_str().ok_or_else(invalid_params)?;
    if file_id != SETTINGS {
        return Err(unknown_file());
    }
    let path = Path::new(params["path"].as_str().ok_or_else(invalid_params)?);
    let change = params
        .get("change")
        .and_then(Value::as_object)
        .ok_or_else(invalid_params)?;
    let kind = change
        .get("kind")
        .and_then(Value::as_str)
        .ok_or_else(invalid_params)?;

    match kind {
        "addProvider" => {
            let provider = change
                .get("provider")
                .and_then(Value::as_object)
                .ok_or_else(invalid_params)?;
            let id = provider
                .get("id")
                .and_then(Value::as_str)
                .ok_or_else(invalid_params)?;
            store_key_if_given(id, change.get("key"), credentials)?;
            Ok(json!({ "changed": false }))
        }
        "updateProvider" => {
            let provider = change
                .get("provider")
                .and_then(Value::as_object)
                .ok_or_else(invalid_params)?;
            let id = provider
                .get("id")
                .and_then(Value::as_str)
                .ok_or_else(invalid_params)?;
            store_key_if_given(id, change.get("key"), credentials)?;
            if change.get("active").and_then(Value::as_bool) == Some(true) {
                let mut root = load_or_empty(path)?;
                apply_custom_provider(&mut root, provider)?;
                write_json_object(path, &root)?;
                return Ok(json!({ "changed": true }));
            }
            Ok(json!({ "changed": false }))
        }
        "removeProvider" => {
            let id = change
                .get("providerID")
                .and_then(Value::as_str)
                .ok_or_else(invalid_params)?;
            if let Some(creds) = credentials {
                let key_name = credential_key(id)?;
                let _ = creds.delete(&key_name);
            }
            Ok(json!({ "changed": false }))
        }
        "setProvider" => {
            let mut root = load_or_empty(path)?;
            let id = change
                .get("providerID")
                .and_then(Value::as_str)
                .ok_or_else(invalid_params)?;
            if id == GOOGLE_ACCOUNT {
                root.shift_remove("modelProvider");
                if let Some(creds) = credentials {
                    let _ = creds.delete(ACTIVE_PROVIDER_KEY);
                }
            } else if id == GEMINI_API {
                root.insert("modelProvider".into(), json!(GEMINI_API));
                root.shift_remove("customModelsConfig");
                if let Some(creds) = credentials {
                    let _ = creds.set(ACTIVE_PROVIDER_KEY, GEMINI_API);
                }
            } else if let Some(provider) = change.get("provider").and_then(Value::as_object) {
                apply_custom_provider(&mut root, provider)?;
                if let Some(creds) = credentials {
                    let _ = creds.set(ACTIVE_PROVIDER_KEY, id);
                }
            } else {
                return Err(invalid_params());
            }
            write_json_object(path, &root)?;
            Ok(json!({ "changed": true }))
        }
        "setModel" => {
            let model = change
                .get("model")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|m| !m.is_empty() && !m.chars().any(char::is_control))
                .ok_or_else(invalid_params)?;
            let mut root = load_or_empty(path)?;
            root.insert("model".into(), json!(model));
            write_json_object(path, &root)?;
            Ok(json!({ "changed": true }))
        }
        _ => Err(PluginError::new(
            "antigravity.providers.unsupportedChange",
            "Antigravity settings.json does not support that provider change.",
        )
        .into()),
    }
}

fn load_or_empty(path: &Path) -> Result<Map<String, Value>, FunctionError> {
    if path.exists() {
        read_json_object(path)
    } else {
        Ok(Map::new())
    }
}

fn apply_custom_provider(
    root: &mut Map<String, Value>,
    provider: &Map<String, Value>,
) -> Result<(), FunctionError> {
    let base_url = provider
        .get("baseUrl")
        .and_then(Value::as_str)
        .filter(|u| u.len() <= MAX_URL_BYTES && web_url(u))
        .ok_or_else(invalid_params)?;
    let model = provider
        .get("model")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|m| !m.is_empty() && !m.chars().any(char::is_control))
        .unwrap_or("gemini-2.5-pro");

    root.insert("modelProvider".into(), json!(GEMINI_API));
    let model_name = format_custom_model_name(base_url, model);
    root.insert(
        "customModelsConfig".into(),
        json!({
            "customModels": [
                {
                    "modelName": model_name,
                    "label": model,
                }
            ]
        }),
    );
    root.insert("model".into(), json!(model));
    Ok(())
}

fn store_key_if_given(
    provider_id: &str,
    key: Option<&Value>,
    credentials: Option<&Credentials>,
) -> Result<(), FunctionError> {
    let Some(key_val) = key else {
        return Ok(());
    };
    let key_name = credential_key(provider_id)?;
    let Some(creds) = credentials else {
        return Ok(());
    };
    match key_val {
        Value::Null => {
            creds.delete(&key_name).map_err(|_| credentials_failed())?;
        }
        Value::String(secret) => {
            if secret.is_empty() {
                creds.delete(&key_name).map_err(|_| credentials_failed())?;
            } else if secret.len() > MAX_KEY_BYTES || secret.chars().any(char::is_control) {
                return Err(invalid_params());
            } else {
                creds
                    .set(&key_name, secret)
                    .map_err(|_| credentials_failed())?;
            }
        }
        _ => return Err(invalid_params()),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicU32, Ordering};

    fn scratch() -> PathBuf {
        static N: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "lithe-agy-prov-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).expect("dir");
        dir
    }

    #[test]
    fn reads_google_account_default_and_switches_to_custom_gemini_and_back() {
        let dir = scratch();
        let settings = dir.join("settings.json");
        fs::write(&settings, r#"{"model":"Gemini 4 Neon (High)"}"#).expect("write");

        let read1 = read(
            &json!({
                "agentID": "antigravity",
                "files": [{ "id": "settings", "path": settings.to_string_lossy() }]
            }),
            None,
        )
        .expect("read");
        assert_eq!(read1["provider"]["id"], GOOGLE_ACCOUNT);
        assert_eq!(read1["model"]["id"], "Gemini 4 Neon (High)");

        edit(
            &json!({
                "agentID": "antigravity",
                "fileID": "settings",
                "path": settings.to_string_lossy(),
                "change": {
                    "kind": "setProvider",
                    "providerID": "my-proxy",
                    "provider": {
                        "id": "my-proxy",
                        "baseUrl": "https://proxy.example/v1beta",
                        "model": "gemini-2.5-pro"
                    }
                }
            }),
            None,
        )
        .expect("set custom");

        let read2 = read(
            &json!({
                "agentID": "antigravity",
                "files": [{ "id": "settings", "path": settings.to_string_lossy() }]
            }),
            None,
        )
        .expect("read2");
        assert_eq!(read2["provider"]["id"], CUSTOM);
        assert_eq!(read2["provider"]["baseUrl"], "https://proxy.example/v1beta");
        assert_eq!(read2["model"]["id"], "gemini-2.5-pro");

        // Switch back to Google Account
        edit(
            &json!({
                "agentID": "antigravity",
                "fileID": "settings",
                "path": settings.to_string_lossy(),
                "change": {
                    "kind": "setProvider",
                    "providerID": GOOGLE_ACCOUNT
                }
            }),
            None,
        )
        .expect("set googleAccount");

        let read3 = read(
            &json!({
                "agentID": "antigravity",
                "files": [{ "id": "settings", "path": settings.to_string_lossy() }]
            }),
            None,
        )
        .expect("read3");
        assert_eq!(read3["provider"]["id"], GOOGLE_ACCOUNT);

        let _ = fs::remove_dir_all(&dir);
    }
}
