//! The environment variables and headers of an MCP server. Their values go to
//! Core or into the CLI's own file and nowhere else: never into a log or an
//! error.
//!
//! The plugin's `configuration::invalid_params` refuses a malformed request.

use lithe_plugin_sdk::FunctionError;
use serde_json::{Map, Value};

use crate::configuration::invalid_params;

/// The most variables or headers one server takes.
pub const MAX_NAMES: usize = 64;
/// The longest name, in bytes.
const MAX_NAME_BYTES: usize = 128;
/// The longest value Core keeps: 32 KiB.
const MAX_VALUE_BYTES: usize = 32 * 1024;

/// The name of an environment variable or a header.
pub fn variable_name(name: &str) -> bool {
    (1..=MAX_NAME_BYTES).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// A value Core keeps: at most 32 KiB without NUL, a header's on one line.
pub fn value_ok(value: &str, header: bool) -> bool {
    value.len() <= MAX_VALUE_BYTES
        && !value.contains('\0')
        && !(header && (value.contains('\n') || value.contains('\r')))
}

/// Whether `known` and `name` are the same variable, or the same header,
/// whose name ignores ASCII case.
pub fn same_name(known: &str, name: &str, header: bool) -> bool {
    known == name || (header && known.eq_ignore_ascii_case(name))
}

/// The variables Core puts: `[{name, value}]`, every one with its value.
pub fn put_variables(list: &Value, header: bool) -> Result<Vec<(String, String)>, FunctionError> {
    let list = match list {
        Value::Null => return Ok(Vec::new()),
        Value::Array(list) if list.len() <= MAX_NAMES => list,
        _ => return Err(invalid_params()),
    };
    let mut variables: Vec<(String, String)> = Vec::new();
    for variable in list {
        let (Some(name), Some(value)) = (variable["name"].as_str(), variable["value"].as_str())
        else {
            return Err(invalid_params());
        };
        let taken = variables
            .iter()
            .any(|(known, _)| same_name(known, name, header));
        if !variable_name(name) || !value_ok(value, header) || taken {
            return Err(invalid_params());
        }
        variables.push((name.to_string(), value.to_string()));
    }
    Ok(variables)
}

/// A variable as a snapshot gives it: a value that is not text Core keeps is
/// left out, and the variable goes by its name alone.
pub fn variable(name: &str, value: Option<&Value>, header: bool) -> Map<String, Value> {
    let mut variable = Map::new();
    variable.insert("name".into(), name.into());
    if let Some(value) = value
        .and_then(Value::as_str)
        .filter(|value| value_ok(value, header))
    {
        variable.insert("value".into(), value.into());
    }
    variable
}
