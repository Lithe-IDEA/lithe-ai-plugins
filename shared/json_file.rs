//! A CLI's own JSON file, changed with its keys in their order and its
//! layout kept.
//!
//! The plugin's `configuration` refuses what the file does not hold and a
//! copy it cannot write.

use lithe_plugin_sdk::FunctionError;
use serde::Serialize as _;
use serde_json::{Map, Value};

use crate::configuration::{not_found, write_failed};

/// The object a JSON text holds; blank text is an empty object.
pub fn json_object(text: &str) -> Option<Map<String, Value>> {
    if text.trim().is_empty() {
        return Some(Map::new());
    }
    match serde_json::from_str(text) {
        Ok(Value::Object(root)) => Some(root),
        _ => None,
    }
}

/// The indent of the file's first indented line; two spaces, as the CLIs
/// write, when it has none.
pub fn indent_of(text: &str) -> String {
    text.lines()
        .skip(1)
        .map(|line| {
            line.chars()
                .take_while(|c| *c == ' ' || *c == '\t')
                .collect::<String>()
        })
        .find(|indent| !indent.is_empty())
        .unwrap_or_else(|| "  ".to_string())
}

/// `root` as JSON over lines with its keys in their order.
pub fn json_text(
    root: Map<String, Value>,
    indent: &str,
    line_break: bool,
) -> Result<Vec<u8>, FunctionError> {
    let mut text = Vec::new();
    let formatter = serde_json::ser::PrettyFormatter::with_indent(indent.as_bytes());
    let mut serializer = serde_json::Serializer::with_formatter(&mut text, formatter);
    Value::Object(root)
        .serialize(&mut serializer)
        .map_err(|_| write_failed())?;
    if line_break {
        text.push(b'\n');
    }
    Ok(text)
}

/// Removes `<table>.<name>`, which has to be there.
pub fn remove_entry(
    root: &mut Map<String, Value>,
    table: &str,
    name: &str,
) -> Result<(), FunctionError> {
    root.get_mut(table)
        .and_then(Value::as_object_mut)
        .and_then(|entries| entries.shift_remove(name))
        .map(|_| ())
        .ok_or_else(not_found)
}
