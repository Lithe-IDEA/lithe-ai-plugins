//! Providers a CLI has no place for, which Lithe keeps, with their keys in
//! the plugin's own credentials.
//!
//! The plugin's `configuration::invalid_params` refuses a malformed request,
//! and its `providers::id_too_long` an ID that names no credential.

use std::collections::BTreeSet;

use lithe_plugin_sdk::{Credentials, FunctionError};
use serde_json::Value;

use crate::configuration::invalid_params;
use crate::names::{identifier, name_ok};
use crate::providers::id_too_long;

/// What comes before the provider's ID in the key of a credential.
const CREDENTIAL_PREFIX: &str = "provider:";
/// The longest key of a credential the host takes, in bytes.
const MAX_CREDENTIAL_KEY: usize = 128;
/// The most models one provider lists.
const MAX_MODELS: usize = 512;

/// Where the plugin keeps the keys: the host's credential store, and memory
/// in tests. A failure says only that it failed, without the host's message,
/// so no text travels with a key.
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

/// The credential that holds a provider's key: `provider:<ID>`. An ID has
/// only characters a credential's key takes, and at most 119 bytes fit.
pub fn credential_key(id: &str) -> Result<String, FunctionError> {
    let key = format!("{CREDENTIAL_PREFIX}{id}");
    if key.len() > MAX_CREDENTIAL_KEY || !identifier(id) {
        return Err(id_too_long());
    }
    Ok(key)
}

/// The names `items` holds, each found by `name`: distinct and at most 512.
pub fn model_names(
    items: &Value,
    name: impl Fn(&Value) -> Option<&str>,
) -> Result<Vec<String>, FunctionError> {
    let items = items
        .as_array()
        .filter(|items| items.len() <= MAX_MODELS)
        .ok_or_else(invalid_params)?;
    let mut seen = BTreeSet::new();
    let mut models = Vec::new();
    for item in items {
        let model = name(item)
            .filter(|model| name_ok(model))
            .ok_or_else(invalid_params)?;
        if !seen.insert(model) {
            return Err(invalid_params());
        }
        models.push(model.to_string());
    }
    Ok(models)
}

/// A provider Lithe keeps, as a change gives it: `{id, name, baseUrl,
/// protocol?, model?, models?}`. The CLI speaks one protocol, so `protocol`
/// is not written.
pub struct Saved {
    pub id: String,
    pub base_url: String,
    pub model: Option<String>,
    pub models: Option<Vec<String>>,
}

impl Saved {
    /// The provider of a change; `url_ok` is what the CLI takes as an
    /// address.
    pub fn of(provider: &Value, url_ok: impl Fn(&str) -> bool) -> Result<Self, FunctionError> {
        let object = provider.as_object().ok_or_else(invalid_params)?;
        if object.keys().any(|key| {
            !["id", "name", "baseUrl", "protocol", "model", "models"].contains(&key.as_str())
        }) {
            return Err(invalid_params());
        }
        let id = provider["id"].as_str().filter(|id| identifier(id));
        let name = provider["name"].as_str().filter(|name| name_ok(name));
        let base_url = provider["baseUrl"].as_str().filter(|url| url_ok(url));
        let (Some(id), Some(_), Some(base_url)) = (id, name, base_url) else {
            return Err(invalid_params());
        };
        if !matches!(provider["protocol"], Value::Null | Value::String(_)) {
            return Err(invalid_params());
        }
        let model = match &provider["model"] {
            Value::Null => None,
            Value::String(model) if name_ok(model) => Some(model.clone()),
            _ => return Err(invalid_params()),
        };
        let models = match &provider["models"] {
            Value::Null => None,
            models => Some(model_names(models, Value::as_str)?),
        };
        Ok(Self {
            id: id.to_string(),
            base_url: base_url.to_string(),
            model,
            models,
        })
    }
}
