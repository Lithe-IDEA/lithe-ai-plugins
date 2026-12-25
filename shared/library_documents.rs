//! What the library's documents (subagents, slash commands and rules) have in
//! common whatever format a CLI keeps them in: Core's limits, the files Core
//! lists for a `read`, and the staged copy an `edit` rewrites.
//!
//! The plugin's `configuration` refuses a malformed request, and its
//! `documents` a file it cannot read (`refused`) or write.

use std::fs;
use std::path::PathBuf;

use lithe_plugin_sdk::FunctionError;
use serde_json::{Map, Value};

use crate::configuration::invalid_params;
use crate::documents::{refused, write_failed};
use crate::files::{read_text, staged_text, Failure};
use crate::staging::{configuration_edited, Staged};

/// The largest document file Core reads.
const MAX_FILE: u64 = 1024 * 1024;
/// The most documents of a category a read reports.
pub const MAX_REPORTED: usize = 512;
/// The longest name of a library document, in bytes.
const MAX_NAME_BYTES: usize = 64;
/// The longest description listed, and the longest given whole.
const MAX_LISTED_DESCRIPTION: usize = 1024;
const MAX_DESCRIPTION: usize = 8192;
/// The longest body, in bytes.
const MAX_BODY_BYTES: usize = 128 * 1024;
/// The longest text of a field, in characters.
const MAX_FIELD_CHARS: usize = 512;

/// A library name: 1 to 64 bytes of lowercase ASCII letters, digits, `-`
/// and `_`, starting and ending with a letter or digit, and no Windows
/// device name, so it names the same file everywhere.
pub fn document_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    let edge = |byte: &u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
    let device = matches!(name, "con" | "prn" | "aux" | "nul")
        || (name.len() == 4
            && (name.starts_with("com") || name.starts_with("lpt"))
            && matches!(bytes[3], b'1'..=b'9'));
    !name.is_empty()
        && name.len() <= MAX_NAME_BYTES
        && bytes.first().is_some_and(edge)
        && bytes.last().is_some_and(edge)
        && bytes
            .iter()
            .all(|byte| edge(byte) || *byte == b'-' || *byte == b'_')
        && !device
}

/// One line of a field: 1 to 512 characters without surrounding spaces or
/// control characters.
pub fn field_line(text: &str) -> bool {
    !text.is_empty()
        && text.trim() == text
        && text.chars().count() <= MAX_FIELD_CHARS
        && !text.chars().any(char::is_control)
}

/// Text the library keeps in a description or a body: something, no NUL.
pub fn some_text(text: &str) -> bool {
    !text.trim().is_empty() && !text.contains('\0')
}

/// A description Core puts.
pub fn put_description(text: &str) -> bool {
    some_text(text) && text.chars().count() <= MAX_DESCRIPTION
}

/// The body of the document Core puts.
pub fn put_body(document: &Value) -> Result<&str, FunctionError> {
    document["body"]
        .as_str()
        .filter(|body| some_text(body) && body.len() <= MAX_BODY_BYTES)
        .ok_or_else(invalid_params)
}

/// A body `read` gives whole.
pub fn body_ok(body: &str) -> bool {
    body.len() <= MAX_BODY_BYTES && !body.contains('\0')
}

/// The user's document `name` in `file` as `read` reports it, its
/// description cut in a list; `None` when it is too long to give whole.
pub fn entry(
    file: &str,
    name: &str,
    description: Option<&str>,
    content: bool,
) -> Option<Map<String, Value>> {
    let mut document = Map::new();
    document.insert("file".into(), file.into());
    document.insert("name".into(), name.into());
    if let Some(description) = description {
        let shown = if content {
            if description.chars().count() > MAX_DESCRIPTION {
                return None;
            }
            description.to_string()
        } else {
            description.chars().take(MAX_LISTED_DESCRIPTION).collect()
        };
        document.insert("description".into(), shown.into());
    }
    document.insert("origin".into(), "user".into());
    Some(document)
}

/// A document file Core lists.
pub struct Listed<'a> {
    /// Its name in the directory.
    pub file: &'a str,
    pub text: String,
    /// Whether Core asks for the whole document.
    pub content: bool,
}

/// How many listed files gave no document.
#[derive(Default)]
pub struct Left {
    /// Files that could not be read.
    pub unreadable: u64,
    /// Files that hold no document the library takes, or beyond its limits.
    pub skipped: u64,
}

/// Reads the files `{documents: [{category, file, path}], content?}` lists,
/// all of a category `kind` knows, and gives each to `take`, which answers
/// whether it holds a document the library keeps.
pub fn read_listed<K>(
    params: &Value,
    kind: impl Fn(&str) -> Option<K>,
    mut take: impl FnMut(K, Listed) -> bool,
) -> Result<Left, FunctionError> {
    let content = match &params["content"] {
        Value::Null => false,
        Value::Bool(content) => *content,
        _ => return Err(invalid_params()),
    };
    let listed = match &params["documents"] {
        Value::Null => return Ok(Left::default()),
        Value::Array(listed) => listed,
        _ => return Err(invalid_params()),
    };
    let mut left = Left::default();
    for document in listed {
        let (Some(kind), Some(file), Some(path)) = (
            document["category"].as_str().and_then(&kind),
            document["file"].as_str(),
            document["path"].as_str(),
        ) else {
            return Err(invalid_params());
        };
        let path = PathBuf::from(path);
        if !path.is_absolute() || file.is_empty() {
            return Err(invalid_params());
        }
        let text = match read_text(&path, MAX_FILE) {
            Ok(Some(text)) => text,
            Ok(None) => continue,
            Err(Failure::TooLarge | Failure::Invalid) => {
                left.skipped += 1;
                continue;
            }
            Err(Failure::Unreadable) => {
                left.unreadable += 1;
                continue;
            }
        };
        let listed = Listed {
            file,
            text,
            content,
        };
        if !take(kind, listed) {
            left.skipped += 1;
        }
    }
    Ok(left)
}

/// Rewrites the staged copy `{staging, exists}` as `text` makes it from what
/// it holds, or leaves it when it already holds exactly that.
pub fn rewrite(
    staged: &Staged,
    text: impl FnOnce(&str) -> Result<String, FunctionError>,
) -> Result<Value, FunctionError> {
    let old = staged_text(staged, MAX_FILE).map_err(refused)?;
    let text = text(&old)?;
    let changed = text != old;
    if changed {
        fs::write(&staged.path, text).map_err(|_| write_failed())?;
    }
    Ok(configuration_edited(changed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_the_librarys() {
        for name in ["reviewer", "code-review", "a", "x_1", "com0", "lpt10"] {
            assert!(document_name(name), "{name}");
        }
        for name in [
            "",
            "Reviewer",
            "-a",
            "a-",
            "a.b",
            "con",
            "com1",
            "lpt9",
            &"a".repeat(65),
        ] {
            assert!(!document_name(name), "{name}");
        }
    }
}
