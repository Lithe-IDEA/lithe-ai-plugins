//! A change of MCP servers, hooks or environment variables Core asks an
//! `edit` for.
//!
//! The plugin's `configuration` has the `Server` its CLI keeps, and refuses
//! a malformed request.

use lithe_plugin_sdk::FunctionError;
use serde_json::Value;

use crate::configuration::{invalid_params, Server};
use crate::hooks::Hook;
use crate::library::library_variable;
use crate::names::name_ok;
use crate::variables::value_ok;

pub enum Change {
    PutServer(Server),
    RemoveServer(String),
    PutHook(Hook),
    RemoveHook(Hook),
    /// A variable of the CLI's environment and its value, which is never
    /// logged.
    PutVariable(String, String),
    RemoveVariable(String),
}

impl Change {
    pub fn of(change: &Value) -> Result<Self, FunctionError> {
        let named = |known: fn(&str) -> bool| {
            change["name"]
                .as_str()
                .filter(|name| known(name))
                .map(str::to_string)
                .ok_or_else(invalid_params)
        };
        match (change["category"].as_str(), change["op"].as_str()) {
            (Some("mcpServers"), Some("put")) => Server::of(&change["server"]).map(Self::PutServer),
            (Some("mcpServers"), Some("remove")) => named(name_ok).map(Self::RemoveServer),
            (Some("hooks"), Some("put")) => Hook::of(&change["hook"]).map(Self::PutHook),
            (Some("hooks"), Some("remove")) => Hook::of(&change["hook"]).map(Self::RemoveHook),
            (Some("environment"), Some("put")) => {
                let variable = &change["variable"];
                match (variable["name"].as_str(), variable["value"].as_str()) {
                    (Some(name), Some(value))
                        if library_variable(name) && value_ok(value, false) =>
                    {
                        Ok(Self::PutVariable(name.to_string(), value.to_string()))
                    }
                    _ => Err(invalid_params()),
                }
            }
            (Some("environment"), Some("remove")) => {
                named(library_variable).map(Self::RemoveVariable)
            }
            _ => Err(invalid_params()),
        }
    }
}
