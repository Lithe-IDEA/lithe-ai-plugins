//! The declared files Core passes to a `read`: `{files: [{id, path, exists}]}`.
//!
//! The plugin's `configuration` refuses a malformed request and a file it
//! does not declare.

use std::path::PathBuf;

use lithe_plugin_sdk::FunctionError;
use serde_json::Value;

use crate::configuration::{invalid_params, unknown_file};

/// A declared file; `path` may be a staged copy.
pub struct Given {
    pub path: PathBuf,
    pub exists: bool,
}

/// The declared files with `ids`, in the order of `ids`. An ID of `others`
/// belongs to another part of the plugin and is passed over.
pub fn given_files<const N: usize>(
    params: &Value,
    ids: [&str; N],
    others: &[&str],
) -> Result<[Option<Given>; N], FunctionError> {
    let files = params["files"].as_array().ok_or_else(invalid_params)?;
    let mut found = [const { None }; N];
    for file in files {
        let (Some(id), Some(path), Some(exists)) = (
            file["id"].as_str(),
            file["path"].as_str(),
            file["exists"].as_bool(),
        ) else {
            return Err(invalid_params());
        };
        let path = PathBuf::from(path);
        if !path.is_absolute() {
            return Err(invalid_params());
        }
        let Some(at) = ids.iter().position(|known| *known == id) else {
            if others.contains(&id) {
                continue;
            }
            return Err(unknown_file());
        };
        if found[at].replace(Given { path, exists }).is_some() {
            return Err(invalid_params());
        }
    }
    Ok(found)
}
