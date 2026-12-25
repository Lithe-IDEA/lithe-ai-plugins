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

use lithe_plugin_sdk::{FunctionError, PluginError};
use serde_json::{json, Value};
use serde_yaml_ng::{Mapping, Value as Yaml};

use crate::configuration::{check_agent, invalid_params};
use crate::files::Failure;
use crate::library_documents::{
    body_ok, document_name, entry, field_line, put_body, put_description, read_listed, rewrite,
    some_text, MAX_REPORTED,
};
use crate::markdown::{blocks, mapping, yaml_scalar};
use crate::staging::Staged;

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

pub(crate) fn write_failed() -> FunctionError {
    refusal(
        "pi.configuration.writeFailed",
        "The staged copy could not be written.",
    )
}

/// Why a command file that could not be read fails the change.
pub(crate) fn refused(failure: Failure) -> FunctionError {
    match failure {
        Failure::TooLarge | Failure::Invalid => invalid_file(),
        Failure::Unreadable => unreadable_file(),
    }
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

// ---------------------------------------------------------------------------
// Reading.

/// The commands the listed files hold.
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
        None => Mapping::new(),
    };
    let name = file.strip_suffix(".md")?;
    if !document_name(name) {
        return None;
    }
    // Pi shows the body's first line when there is no description; the
    // library keeps only the one the user wrote.
    let description = front
        .get("description")
        .and_then(Yaml::as_str)
        .filter(|text| some_text(text));
    let mut document = entry(file, name, description, content)?;
    if content {
        if !body_ok(&parts.body) {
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
    let mut commands = Vec::new();
    let left = read_listed(
        params,
        |category| (category == COMMANDS).then_some(()),
        |(), listed| match command(listed.file, &listed.text, listed.content) {
            Some(command) if commands.len() < MAX_REPORTED => {
                commands.push(command);
                true
            }
            _ => false,
        },
    )?;
    Ok(Documents {
        commands,
        unreadable: left.unreadable,
        skipped: left.skipped,
    })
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
            Value::String(text) if put_description(text) => Some(text.clone()),
            _ => return Err(invalid_params()),
        };
        let body = put_body(document)?;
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
    if document["category"] != COMMANDS {
        return Err(invalid_params());
    }
    let staged = Staged::of(document)?;
    let put = Put::of(&params["change"])?;
    rewrite(&staged, |old| put.text(old))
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
