//! An MCP server's `env` or `headers`, kept as a JSON object by name.

use serde_json::{Map, Value};

use crate::variables::{same_name, variable, variable_name, MAX_NAMES};

/// The variables or headers of a server as `[{name, value?}]`, distinct and
/// at most 64. A name Core does not take is left out.
pub fn variables(table: &Value, header: bool) -> Vec<Value> {
    let mut list: Vec<Value> = Vec::new();
    for (name, value) in table.as_object().into_iter().flatten() {
        let taken = list.iter().any(|known| {
            known["name"]
                .as_str()
                .is_some_and(|known| same_name(known, name, header))
        });
        if variable_name(name) && !taken && list.len() < MAX_NAMES {
            list.push(variable(name, Some(value), header).into());
        }
    }
    list
}

/// Variables by name, as the CLI's table holds them.
pub fn by_name(variables: Vec<(String, String)>) -> Map<String, Value> {
    variables
        .into_iter()
        .map(|(name, value)| (name, value.into()))
        .collect()
}
