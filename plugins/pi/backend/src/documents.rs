//! The user's slash commands, for Lithe's agent library.
//!
//! The manifest declares Pi's directory of prompt templates, `prompts` under
//! its agent directory: one Markdown file per command, named by the file, as
//! `/<file>` runs it, with optional YAML front matter holding `description`
//! and `argument-hint`. Core lists the directory and hands `read` the files;
//! `read` says what each holds, and `edit` writes one library command into a
//! staged copy of one file, keeping the front matter keys the library does
//! not manage where they were.
//!
//! Pi has no subagents and no rules, and no setting that gives the processes
//! it starts variables, so the manifest declares commands alone.

use std::collections::BTreeSet;
use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use lithe_plugin_sdk::{FunctionError, PluginError};
use serde_json::{json, Map, Value};
use serde_yaml_ng::Value as Yaml;

use crate::configuration::{check_agent, invalid_params};

/// The largest document file Core reads.
const MAX_FILE: u64 = 1024 * 1024;
/// The most commands a read reports.
const MAX_REPORTED: usize = 512;
/// The longest name of a library document, in bytes.
const MAX_NAME_BYTES: usize = 64;
/// The longest description listed, and the longest given whole.
const MAX_LISTED_DESCRIPTION: usize = 1024;
const MAX_DESCRIPTION: usize = 8192;
/// The longest body, in bytes.
const MAX_BODY_BYTES: usize = 128 * 1024;
/// The longest text of a field, in characters.
const MAX_FIELD_CHARS: usize = 512;

/// The category the manifest declares.
const COMMANDS: &str = "commands";

/// The library's field of a command and the front matter key Pi keeps it in.
const ARGUMENT_HINT: (&str, &str) = ("argumentHint", "argument-hint");

fn refusal(code: &'static str, message: &'static str) -> FunctionError {
    PluginError::new(code, message).into()
}

fn invalid_file() -> FunctionError {
    refusal(
        "pi.configuration.invalidFile",
        "The command file is not text Pi reads.",
    )
}

fn unreadable_file() -> FunctionError {
    refusal(
        "pi.configuration.unreadableFile",
        "The command file could not be read.",
    )
}

fn write_failed() -> FunctionError {
    refusal(
        "pi.configuration.writeFailed",
        "The staged copy could not be written.",
    )
}

/// Why a bounded read failed.
enum Failure {
    /// Larger than the bound, or not text.
    Unusable,
    /// Anything else, a directory included.
    Unreadable,
}

/// The text of the file at `path`, following links; `None` when nothing is
/// there.
fn read_text(path: &Path) -> Result<Option<String>, Failure> {
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(Failure::Unreadable),
    };
    if !file.metadata().map_err(|_| Failure::Unreadable)?.is_file() {
        return Err(Failure::Unreadable);
    }
    let mut bytes = Vec::new();
    file.take(MAX_FILE + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Failure::Unreadable)?;
    if bytes.len() as u64 > MAX_FILE {
        return Err(Failure::Unusable);
    }
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|_| Failure::Unusable)
}

/// A library name: 1 to 64 bytes of lowercase ASCII letters, digits, `-`
/// and `_`, starting and ending with a letter or digit, and no Windows
/// device name, so it names the same file everywhere.
fn document_name(name: &str) -> bool {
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
fn field_line(text: &str) -> bool {
    !text.is_empty()
        && text.trim() == text
        && text.chars().count() <= MAX_FIELD_CHARS
        && !text.chars().any(char::is_control)
}

// ---------------------------------------------------------------------------
// Front matter, as Pi reads it.

/// A file split as Pi splits it: line breaks made `\n`, the YAML from after
/// a leading `---` to the next `\n---`, and the body after that.
struct Split {
    front: Option<String>,
    body: String,
}

fn split(text: &str) -> Split {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    if !text.starts_with("---") {
        return Split {
            front: None,
            body: text,
        };
    }
    match text[3..].find("\n---").map(|at| at + 3) {
        Some(end) => Split {
            front: Some(text.get(4..end).unwrap_or_default().to_string()),
            body: text[end + 4..].trim().to_string(),
        },
        None => Split {
            front: None,
            body: text,
        },
    }
}

/// The front matter's keys and values; `None` when Pi cannot parse it,
/// and then loads no command from the file.
fn mapping(front: &str) -> Option<serde_yaml_ng::Mapping> {
    if front.trim().is_empty() {
        return Some(serde_yaml_ng::Mapping::new());
    }
    match serde_yaml_ng::from_str::<Yaml>(front).ok()? {
        Yaml::Mapping(mapping) => Some(mapping),
        Yaml::Null => Some(serde_yaml_ng::Mapping::new()),
        _ => None,
    }
}

/// The text of a YAML scalar as Pi reads it back: plain when YAML gives the
/// same string back, otherwise double-quoted.
fn yaml_scalar(text: &str) -> String {
    let plain = !text.is_empty()
        && !text.contains(['\n', '\r'])
        && matches!(
            serde_yaml_ng::from_str::<Yaml>(&format!("k: {text}")),
            Ok(Yaml::Mapping(mapping)) if mapping.get("k") == Some(&Yaml::String(text.into()))
        );
    if plain {
        text.to_string()
    } else {
        // JSON's escapes are YAML's double-quoted ones.
        serde_json::to_string(text).unwrap_or_default()
    }
}

/// The top-level entries of front matter text: each a key, or `None` for a
/// comment or blank line, with its lines, the value's own lines following a
/// key's.
fn blocks(front: &str) -> Vec<(Option<String>, Vec<&str>)> {
    let mut blocks: Vec<(Option<String>, Vec<&str>)> = Vec::new();
    for line in front.lines() {
        let top =
            !line.is_empty() && !line.starts_with([' ', '\t', '-', '#']) && line.contains(':');
        if top {
            let key = line.split(':').next().unwrap_or_default().trim();
            let key = key.trim_matches(['"', '\'']).to_string();
            blocks.push((Some(key), vec![line]));
        } else if line.starts_with([' ', '\t', '-']) && !blocks.is_empty() {
            blocks.last_mut().expect("a block").1.push(line);
        } else {
            blocks.push((None, vec![line]));
        }
    }
    blocks
}

// ---------------------------------------------------------------------------
// Reading.

/// The commands the listed files hold.
#[derive(Default)]
pub(crate) struct Documents {
    pub(crate) commands: Vec<Value>,
    /// Files that could not be read.
    pub(crate) unreadable: u64,
    /// Files that hold no command the library takes, or beyond its limits.
    pub(crate) skipped: u64,
}

/// The command a file holds as `read` reports it, whole with `content`;
/// `None` when Pi loads none from it or the library cannot hold it.
fn command(file: &str, text: &str, content: bool) -> Option<Value> {
    let parts = split(text);
    let front = match &parts.front {
        Some(front) => mapping(front)?,
        None => serde_yaml_ng::Mapping::new(),
    };
    let name = file.strip_suffix(".md")?;
    if !document_name(name) {
        return None;
    }
    let mut document = Map::new();
    document.insert("file".into(), file.into());
    document.insert("name".into(), name.into());
    // Pi shows the body's first line when there is no description; the
    // library keeps only the one the user wrote.
    if let Some(description) = front
        .get("description")
        .and_then(Yaml::as_str)
        .filter(|text| !text.trim().is_empty() && !text.contains('\0'))
    {
        let description = if content {
            if description.chars().count() > MAX_DESCRIPTION {
                return None;
            }
            description.to_string()
        } else {
            description.chars().take(MAX_LISTED_DESCRIPTION).collect()
        };
        document.insert("description".into(), description.into());
    }
    document.insert("origin".into(), "user".into());
    if content {
        if parts.body.len() > MAX_BODY_BYTES || parts.body.contains('\0') {
            return None;
        }
        document.insert("body".into(), parts.body.clone().into());
        let (field, key) = ARGUMENT_HINT;
        if let Some(hint) = front
            .get(key)
            .and_then(Yaml::as_str)
            .map(str::trim)
            .filter(|hint| field_line(hint))
        {
            document.insert("fields".into(), json!({ field: hint }));
        }
    }
    Some(document.into())
}

/// The commands of the files `{documents: [{category, file, path}],
/// content?}` lists.
pub(crate) fn read(params: &Value) -> Result<Documents, FunctionError> {
    let content = match &params["content"] {
        Value::Null => false,
        Value::Bool(content) => *content,
        _ => return Err(invalid_params()),
    };
    let listed = match &params["documents"] {
        Value::Null => return Ok(Documents::default()),
        Value::Array(listed) => listed,
        _ => return Err(invalid_params()),
    };
    let mut found = Documents::default();
    for document in listed {
        let (Some(COMMANDS), Some(file), Some(path)) = (
            document["category"].as_str(),
            document["file"].as_str(),
            document["path"].as_str(),
        ) else {
            return Err(invalid_params());
        };
        let path = PathBuf::from(path);
        if !path.is_absolute() || file.is_empty() {
            return Err(invalid_params());
        }
        let text = match read_text(&path) {
            Ok(Some(text)) => text,
            Ok(None) => continue,
            Err(Failure::Unusable) => {
                found.skipped += 1;
                continue;
            }
            Err(Failure::Unreadable) => {
                found.unreadable += 1;
                continue;
            }
        };
        match command(file, &text, content) {
            Some(command) if found.commands.len() < MAX_REPORTED => found.commands.push(command),
            _ => found.skipped += 1,
        }
    }
    Ok(found)
}

// ---------------------------------------------------------------------------
// Editing.

/// A library command an `edit` puts.
struct Put {
    description: Option<String>,
    body: String,
    argument_hint: Option<String>,
}

impl Put {
    fn of(change: &Value) -> Result<Self, FunctionError> {
        if change["category"] != COMMANDS || change["op"] != "put" {
            return Err(invalid_params());
        }
        let document = &change["command"];
        if !document["name"].as_str().is_some_and(document_name) {
            return Err(invalid_params());
        }
        let description = match &document["description"] {
            Value::Null => None,
            Value::String(text)
                if !text.trim().is_empty()
                    && text.chars().count() <= MAX_DESCRIPTION
                    && !text.contains('\0') =>
            {
                Some(text.clone())
            }
            _ => return Err(invalid_params()),
        };
        let body = document["body"]
            .as_str()
            .filter(|body| {
                !body.trim().is_empty() && body.len() <= MAX_BODY_BYTES && !body.contains('\0')
            })
            .ok_or_else(invalid_params)?;
        let argument_hint = match &document["fields"] {
            Value::Null => None,
            Value::Object(fields) => {
                if fields.keys().any(|key| key != ARGUMENT_HINT.0) {
                    return Err(invalid_params());
                }
                match fields.get(ARGUMENT_HINT.0) {
                    None => None,
                    Some(Value::String(hint)) if field_line(hint) => Some(hint.clone()),
                    Some(_) => return Err(invalid_params()),
                }
            }
            _ => return Err(invalid_params()),
        };
        Ok(Self {
            description,
            body: body.to_string(),
            argument_hint,
        })
    }

    fn value(&self, key: &str) -> Option<&str> {
        match key {
            "description" => self.description.as_deref(),
            _ => self.argument_hint.as_deref(),
        }
    }

    /// The file holding exactly this command, the keys of `old`'s front
    /// matter the library does not manage kept where they were.
    fn text(&self, old: &str) -> Result<String, FunctionError> {
        let parts = split(old);
        let kept = parts
            .front
            .filter(|front| mapping(front).is_some())
            .unwrap_or_default();
        let managed = ["description", ARGUMENT_HINT.1];
        let mut written = BTreeSet::new();
        let mut lines: Vec<String> = Vec::new();
        for (key, block) in blocks(&kept) {
            match key.as_deref().filter(|key| managed.contains(key)) {
                Some(key) => {
                    if written.insert(key.to_string()) {
                        if let Some(value) = self.value(key) {
                            lines.push(format!("{key}: {}", yaml_scalar(value)));
                        }
                    }
                }
                None => lines.extend(block.iter().map(|line| line.to_string())),
            }
        }
        // A new description leads; a new hint follows what the file has.
        for key in managed {
            if written.contains(key) {
                continue;
            }
            if let Some(value) = self.value(key) {
                let line = format!("{key}: {}", yaml_scalar(value));
                if key == "description" {
                    lines.insert(0, line);
                } else {
                    lines.push(line);
                }
            }
        }
        while lines.last().is_some_and(|line| line.trim().is_empty()) {
            lines.pop();
        }
        let front = lines.join("\n");
        if mapping(&front).is_none() {
            return Err(invalid_file());
        }
        let body = self.body.trim();
        Ok(if front.is_empty() {
            format!("{body}\n")
        } else {
            format!("---\n{front}\n---\n\n{body}\n")
        })
    }
}

/// Answers `{agentID, document: {category, file, staging, exists}, change}`
/// after writing the command into the staged copy, or leaving it when it
/// already holds exactly that.
pub(crate) fn edit(params: &Value) -> Result<Value, FunctionError> {
    check_agent(params)?;
    let document = &params["document"];
    let (Some(COMMANDS), Some(staging), Some(exists)) = (
        document["category"].as_str(),
        document["staging"].as_str(),
        document["exists"].as_bool(),
    ) else {
        return Err(invalid_params());
    };
    let staging = PathBuf::from(staging);
    if !staging.is_absolute() {
        return Err(invalid_params());
    }
    let put = Put::of(&params["change"])?;
    let old = if exists {
        match read_text(&staging) {
            Ok(text) => text.unwrap_or_default(),
            Err(Failure::Unusable) => return Err(invalid_file()),
            Err(Failure::Unreadable) => return Err(unreadable_file()),
        }
    } else {
        String::new()
    };
    let text = put.text(&old)?;
    let changed = text != old;
    if changed {
        fs::write(&staging, text).map_err(|_| write_failed())?;
    }
    Ok(json!({ "format": "litheAgentConfigurationEdit", "version": 0, "changed": changed }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_is_named_by_its_file_as_pi_reads_it() {
        let text = "---\r\ndescription: Review a change\r\nargument-hint: \"<file>\"\r\nauthor: me\r\n---\r\nReview $1 carefully.\r\n";
        assert_eq!(
            command("review.md", text, false),
            Some(
                json!({"file": "review.md", "name": "review", "description": "Review a change", "origin": "user"})
            )
        );
        let whole = command("review.md", text, true).expect("whole");
        assert_eq!(whole["body"], "Review $1 carefully.");
        assert_eq!(whole["fields"], json!({"argumentHint": "<file>"}));
        // No front matter: the body is the whole file and there is no
        // description of the user's own.
        let plain = command("go.md", "Just go\n", true).expect("plain");
        assert!(plain.get("description").is_none());
        // Pi loads nothing from front matter it cannot parse.
        assert!(command("bad.md", "---\ndescription: a: b\n---\nbody\n", false).is_none());
        assert!(command("Big.md", "x\n", false).is_none());
    }

    fn put(document: Value) -> Put {
        Put::of(&json!({"category": "commands", "op": "put", "command": document}))
            .unwrap_or_else(|_| panic!("put {document}"))
    }

    #[test]
    fn a_put_keeps_the_keys_the_library_does_not_manage() {
        let command_put = put(
            json!({"name": "review", "description": "Review: a change", "body": "Review $1.",
                                     "fields": {"argumentHint": "<file>"}}),
        );
        let text = command_put
            .text("---\nauthor: me\ndescription: Old\n---\nOld body\n")
            .expect("text");
        assert_eq!(
            text,
            "---\nauthor: me\ndescription: \"Review: a change\"\nargument-hint: <file>\n---\n\nReview $1.\n"
        );
        let back = command("review.md", &text, true).expect("back");
        assert_eq!(back["description"], "Review: a change");
        assert_eq!(back["body"], "Review $1.");
        assert_eq!(back["fields"], json!({"argumentHint": "<file>"}));
        assert_eq!(command_put.text(&text).expect("again"), text);
        assert_eq!(
            put(json!({"name": "go", "body": "Go"}))
                .text("")
                .expect("plain"),
            "Go\n"
        );
    }

    #[test]
    fn a_put_refuses_what_the_library_would_not_hold() {
        let refused = |document: Value| {
            Put::of(&json!({"category": "commands", "op": "put", "command": document})).is_err()
        };
        assert!(refused(json!({"name": "Go", "body": "b"})));
        assert!(refused(json!({"name": "go", "body": " "})));
        assert!(refused(
            json!({"name": "go", "body": "b", "fields": {"model": "x"}})
        ));
        assert!(Put::of(&json!({"category": "subagents", "op": "put", "subagent": {"name": "a", "description": "d", "body": "b"}})).is_err());
    }
}
