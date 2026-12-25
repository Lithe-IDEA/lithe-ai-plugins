//! The staged copy an `edit` changes. Core copies the CLI's file, checks that
//! the change shows and replaces the file, so a plugin never learns a file's
//! own path from `edit` and writes only the copy.
//!
//! The plugin's `configuration::invalid_params` refuses a malformed request.

use std::path::PathBuf;

use lithe_plugin_sdk::FunctionError;
use serde_json::{json, Value};

use crate::configuration::invalid_params;

/// `{staging, exists}` of the file or document an `edit` changes.
pub struct Staged {
    pub path: PathBuf,
    /// Whether the CLI has the file; the copy is empty otherwise.
    pub exists: bool,
}

impl Staged {
    pub fn of(file: &Value) -> Result<Self, FunctionError> {
        let (Some(path), Some(exists)) = (file["staging"].as_str(), file["exists"].as_bool())
        else {
            return Err(invalid_params());
        };
        let path = PathBuf::from(path);
        if !path.is_absolute() {
            return Err(invalid_params());
        }
        Ok(Self { path, exists })
    }
}

/// The answer to a change of the agent's configuration.
pub fn configuration_edited(changed: bool) -> Value {
    json!({ "format": "litheAgentConfigurationEdit", "version": 0, "changed": changed })
}

/// The answer to a change of the agent's models and providers.
pub fn providers_edited(changed: bool) -> Value {
    json!({ "format": "litheAgentProvidersEdit", "version": 0, "changed": changed })
}
