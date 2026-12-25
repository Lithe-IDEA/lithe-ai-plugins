//! The fields a change of models and providers has whatever its `op`.
//!
//! The plugin's `configuration::invalid_params` refuses a malformed request.

use lithe_plugin_sdk::FunctionError;
use serde_json::Value;

use crate::configuration::invalid_params;
use crate::names::{identifier, key_ok};

/// How a change treats a provider's key. The value in `Set` lives only in
/// memory and never goes into an answer, an error or a log.
pub enum Key {
    Keep,
    Set(String),
    Clear,
}

impl Key {
    /// `key` and `clearKey` of a change, not both.
    pub fn of(change: &Value) -> Result<Self, FunctionError> {
        match (&change["key"], &change["clearKey"]) {
            (Value::Null, Value::Null | Value::Bool(false)) => Ok(Self::Keep),
            (Value::Null, Value::Bool(true)) => Ok(Self::Clear),
            (Value::String(key), Value::Null | Value::Bool(false)) if key_ok(key) => {
                Ok(Self::Set(key.clone()))
            }
            _ => Err(invalid_params()),
        }
    }
}

/// Refuses a change with a field beside `op` and `keys`.
pub fn only(change: &Value, keys: &[&str]) -> Result<(), FunctionError> {
    let object = change.as_object().ok_or_else(invalid_params)?;
    if object
        .keys()
        .all(|key| key == "op" || keys.contains(&key.as_str()))
    {
        Ok(())
    } else {
        Err(invalid_params())
    }
}

/// The provider a change names by its `id`.
pub fn provider_id(change: &Value) -> Result<String, FunctionError> {
    change["id"]
        .as_str()
        .filter(|id| identifier(id))
        .map(str::to_string)
        .ok_or_else(invalid_params)
}
