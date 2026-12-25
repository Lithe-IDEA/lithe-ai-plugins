//! The environment variables and request headers of a provider, as Core
//! takes them.
//!
//! The plugin's `configuration::invalid_params` refuses a malformed request.
//! A header's value is a secret: it stays in memory and never goes into an
//! answer, an error or a log.

use std::collections::BTreeSet;

use lithe_plugin_sdk::FunctionError;
use serde_json::Value;

use crate::configuration::invalid_params;
use crate::names::identifier;

/// The most headers one provider takes.
pub const MAX_HEADERS: usize = 64;
/// The longest name of an environment variable, in bytes.
const MAX_NAME_BYTES: usize = 128;
/// The longest value of a header, in bytes.
const MAX_VALUE_BYTES: usize = 8192;

/// Headers an HTTP client sets itself (lowercase): Core takes none of them.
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

/// An environment variable's name: an ASCII letter or `_`, then ASCII
/// letters, digits and `_`, at most 128 bytes.
pub fn environment_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && name.len() <= MAX_NAME_BYTES
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// A header's name: an identifier, and none an HTTP client sets itself.
pub fn header_name(name: &str) -> bool {
    identifier(name) && !CLIENT_HEADERS.contains(&name.to_ascii_lowercase().as_str())
}

/// A header's value: 1 to 8192 bytes without a control character, so on one
/// line.
pub fn header_value(value: &str) -> bool {
    (1..=MAX_VALUE_BYTES).contains(&value.len()) && !value.chars().any(char::is_control)
}

/// A header Core gives: its name, and its new value, or `None` for the one
/// the provider has.
pub struct HeaderInput {
    pub name: String,
    pub value: Option<String>,
}

impl HeaderInput {
    /// The headers of a request: names distinct ignoring ASCII case, at most
    /// 64. `None` when the request has none.
    pub fn list(headers: &Value) -> Result<Option<Vec<Self>>, FunctionError> {
        let items = match headers {
            Value::Null => return Ok(None),
            Value::Array(items) if items.len() <= MAX_HEADERS => items,
            _ => return Err(invalid_params()),
        };
        let mut seen = BTreeSet::new();
        let mut list = Vec::with_capacity(items.len());
        for item in items {
            let object = item.as_object().ok_or_else(invalid_params)?;
            // The `valueSet` Core read may come back; it says nothing here.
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
