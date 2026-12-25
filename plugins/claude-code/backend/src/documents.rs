//! The user's subagents, slash commands and rules, for Lithe's agent library.
//!
//! The manifest declares the directory of each: `agents`, `commands` and
//! `rules` under Claude Code's configuration directory, one Markdown file
//! per document with YAML front matter. Core lists the directories and hands
//! `read` the files; `read` says what each holds, and `edit` writes one
//! library document into a staged copy of one file, keeping the front matter
//! keys the library does not manage where they were.
//!
//! A subagent is named by its front matter's `name`, as Claude Code picks it,
//! and needs a `description`, without which the CLI does not load it. A
//! command and a rule are named by their file, as `/<file>` runs a command;
//! a rule has no description, only the `paths` it applies to.

use std::collections::BTreeSet;

use lithe_plugin_sdk::FunctionError;
use serde_json::{Map, Value};
use serde_yaml_ng::{Mapping, Value as Yaml};

use crate::configuration::{check_agent, invalid_file, invalid_params};
pub(crate) use crate::configuration::{refused, write_failed};
use crate::library_documents::{
    body_ok, document_name, entry, field_line, put_body, put_description, read_listed, rewrite,
    some_text, MAX_REPORTED,
};
use crate::markdown::{self, blocks, yaml_scalar};
use crate::staging::Staged;

/// The most entries of a field's list.
const MAX_FIELD_ENTRIES: usize = 64;

/// A category of documents.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Kind {
    Subagent,
    Command,
    Rule,
}

/// How Claude Code keeps one field of the library: the front matter key and
/// whether it is a list.
struct Field {
    library: &'static str,
    key: &'static str,
    list: bool,
}

const SUBAGENT_FIELDS: [Field; 5] = [
    Field {
        library: "model",
        key: "model",
        list: false,
    },
    Field {
        library: "effort",
        key: "effort",
        list: false,
    },
    Field {
        library: "tools",
        key: "tools",
        list: true,
    },
    Field {
        library: "skills",
        key: "skills",
        list: true,
    },
    Field {
        library: "mcpServers",
        key: "mcpServers",
        list: true,
    },
];
const COMMAND_FIELDS: [Field; 2] = [
    Field {
        library: "argumentHint",
        key: "argument-hint",
        list: false,
    },
    Field {
        library: "model",
        key: "model",
        list: false,
    },
];
const RULE_FIELDS: [Field; 1] = [Field {
    library: "paths",
    key: "paths",
    list: true,
}];

impl Kind {
    pub(crate) fn of(category: &str) -> Option<Self> {
        match category {
            "subagents" => Some(Self::Subagent),
            "commands" => Some(Self::Command),
            "rules" => Some(Self::Rule),
            _ => None,
        }
    }

    pub(crate) fn category(self) -> &'static str {
        match self {
            Self::Subagent => "subagents",
            Self::Command => "commands",
            Self::Rule => "rules",
        }
    }

    /// The key of the document in an `edit`'s change.
    fn singular(self) -> &'static str {
        match self {
            Self::Subagent => "subagent",
            Self::Command => "command",
            Self::Rule => "rule",
        }
    }

    fn fields(self) -> &'static [Field] {
        match self {
            Self::Subagent => &SUBAGENT_FIELDS,
            Self::Command => &COMMAND_FIELDS,
            Self::Rule => &RULE_FIELDS,
        }
    }

    /// Whether the front matter names the document; otherwise its file does.
    fn named_inside(self) -> bool {
        self == Self::Subagent
    }

    /// Whether a document has a description: a subagent must, a rule never.
    fn description(self) -> Option<bool> {
        match self {
            Self::Subagent => Some(true),
            Self::Command => Some(false),
            Self::Rule => None,
        }
    }

    /// Whether a list Claude Code also takes as one comma-separated string,
    /// such as `tools: Read, Grep`. A rule's path may hold a comma itself.
    fn splits(field: &Field) -> bool {
        field.list && field.key != "paths"
    }
}

// ---------------------------------------------------------------------------
// Front matter.

/// A file split into its front matter, the YAML between a first line `---`
/// and the next, and its body.
struct Split<'a> {
    front: Option<&'a str>,
    body: &'a str,
}

fn split(text: &str) -> Split<'_> {
    let opening = text
        .strip_prefix("---\r\n")
        .or_else(|| text.strip_prefix("---\n"));
    let Some(rest) = opening else {
        return Split {
            front: None,
            body: text,
        };
    };
    let mut at = 0;
    for line in rest.split_inclusive('\n') {
        if line.trim_end() == "---" {
            return Split {
                front: Some(&rest[..at]),
                body: &rest[at + line.len()..],
            };
        }
        at += line.len();
    }
    Split {
        front: None,
        body: text,
    }
}

/// The front matter's keys and values; `None` when it is not a YAML mapping.
/// Like Claude Code, it takes a value such as `description: Use it: often`,
/// which YAML refuses for its second colon, as the text after the key.
fn mapping(front: &str) -> Option<Mapping> {
    markdown::mapping(front).or_else(|| markdown::mapping(&quoted(front)))
}

/// The front matter with each top-level plain value quoted.
fn quoted(front: &str) -> String {
    let lines: Vec<String> = front
        .lines()
        .map(|line| {
            if line.starts_with([' ', '\t', '-', '#']) {
                return line.to_string();
            }
            let Some((key, value)) = line.split_once(':') else {
                return line.to_string();
            };
            let value = value.trim();
            if value.is_empty() || value.starts_with(['"', '\'', '[', '{', '|', '>', '&', '*', '!'])
            {
                return line.to_string();
            }
            format!(
                "{key}: {}",
                serde_json::to_string(value).unwrap_or_default()
            )
        })
        .collect();
    lines.join("\n")
}

/// A scalar as text: a string, or a number such as an integer effort.
fn scalar_text(value: &Yaml) -> Option<String> {
    match value {
        Yaml::String(text) => Some(text.trim().to_string()),
        Yaml::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

/// A field's value as the library keeps it; `None` when the front matter
/// holds none or something the library cannot keep.
fn field_value(field: &Field, value: &Yaml) -> Option<Value> {
    if !field.list {
        return scalar_text(value)
            .filter(|text| field_line(text))
            .map(Value::from);
    }
    let entries: Vec<String> = match value {
        Yaml::Sequence(items) => items.iter().map(scalar_text).collect::<Option<_>>()?,
        Yaml::String(text) if Kind::splits(field) => text
            .split(',')
            .map(|entry| entry.trim().to_string())
            .filter(|entry| !entry.is_empty())
            .collect(),
        Yaml::String(text) => vec![text.trim().to_string()],
        _ => return None,
    };
    let mut seen = BTreeSet::new();
    let entries: Vec<String> = entries
        .into_iter()
        .filter(|entry| seen.insert(entry.clone()))
        .collect();
    (!entries.is_empty()
        && entries.len() <= MAX_FIELD_ENTRIES
        && entries.iter().all(|entry| field_line(entry)))
    .then(|| entries.into())
}

/// The lines of `key: value` in the front matter.
fn yaml_lines(key: &str, value: &Value) -> Vec<String> {
    match value {
        Value::Array(entries) => {
            let mut lines = vec![format!("{key}:")];
            lines.extend(
                entries
                    .iter()
                    .filter_map(Value::as_str)
                    .map(|entry| format!("  - {}", yaml_scalar(entry))),
            );
            lines
        }
        Value::String(text) => vec![format!("{key}: {}", yaml_scalar(text))],
        _ => Vec::new(),
    }
}

// ---------------------------------------------------------------------------
// Reading.

/// The documents of each category the listed files hold.
#[derive(Default)]
pub(crate) struct Documents {
    pub(crate) subagents: Vec<Value>,
    pub(crate) commands: Vec<Value>,
    pub(crate) rules: Vec<Value>,
    /// Files that could not be read.
    pub(crate) unreadable: u64,
    /// Files that hold no document the library takes, or beyond its limits.
    pub(crate) skipped: u64,
}

impl Documents {
    fn of_kind(&mut self, kind: Kind) -> &mut Vec<Value> {
        match kind {
            Kind::Subagent => &mut self.subagents,
            Kind::Command => &mut self.commands,
            Kind::Rule => &mut self.rules,
        }
    }
}

/// The document a file holds as `read` reports it, whole with `content`;
/// `None` when the file holds no document of the category the library
/// takes.
fn document(kind: Kind, file: &str, text: &str, content: bool) -> Option<Value> {
    let parts = split(text);
    let front = match parts.front {
        Some(front) => mapping(front)?,
        None => Mapping::new(),
    };
    let get = |key: &str| front.get(key);
    let name = if kind.named_inside() {
        get("name").and_then(scalar_text)?
    } else {
        file.strip_suffix(".md")?.to_string()
    };
    if !document_name(&name) {
        return None;
    }
    let description = match kind.description() {
        None => None,
        Some(_) => get("description")
            .and_then(scalar_text)
            .filter(|text| some_text(text)),
    };
    if kind.description() == Some(true) && description.is_none() {
        return None;
    }
    let mut document = entry(file, &name, description.as_deref(), content)?;
    if content {
        let body = parts.body;
        if !body_ok(body) {
            return None;
        }
        document.insert("body".into(), body.into());
        let mut fields = Map::new();
        for field in kind.fields() {
            if let Some(value) = get(field.key).and_then(|value| field_value(field, value)) {
                fields.insert(field.library.into(), value);
            }
        }
        if !fields.is_empty() {
            document.insert("fields".into(), fields.into());
        }
    }
    Some(document.into())
}

/// The documents of the files `{documents: [{category, file, path}],
/// content?}` lists.
pub(crate) fn read(params: &Value) -> Result<Documents, FunctionError> {
    let mut found = Documents::default();
    let left = read_listed(params, Kind::of, |kind, listed| {
        let documents = found.of_kind(kind);
        match document(kind, listed.file, &listed.text, listed.content) {
            Some(document) if documents.len() < MAX_REPORTED => {
                documents.push(document);
                true
            }
            _ => false,
        }
    })?;
    found.unreadable = left.unreadable;
    found.skipped = left.skipped;
    Ok(found)
}

// ---------------------------------------------------------------------------
// Editing.

/// A library document an `edit` puts.
struct Put {
    kind: Kind,
    name: String,
    description: Option<String>,
    body: String,
    /// The fields by front matter key, in the category's order.
    fields: Vec<(&'static str, Value)>,
}

impl Put {
    fn of(kind: Kind, change: &Value) -> Result<Self, FunctionError> {
        if change["category"] != kind.category() || change["op"] != "put" {
            return Err(invalid_params());
        }
        let document = &change[kind.singular()];
        let name = document["name"]
            .as_str()
            .filter(|name| document_name(name))
            .ok_or_else(invalid_params)?;
        let description = match (&document["description"], kind.description()) {
            (Value::Null, Some(true)) => return Err(invalid_params()),
            (Value::Null, _) => None,
            (Value::String(text), Some(_)) if put_description(text) => Some(text.clone()),
            _ => return Err(invalid_params()),
        };
        let body = put_body(document)?;
        let given = match &document["fields"] {
            Value::Null => Map::new(),
            Value::Object(fields) => fields.clone(),
            _ => return Err(invalid_params()),
        };
        if given
            .keys()
            .any(|key| !kind.fields().iter().any(|field| field.library == key))
        {
            return Err(invalid_params());
        }
        let mut fields = Vec::new();
        for field in kind.fields() {
            let Some(value) = given.get(field.library) else {
                continue;
            };
            let valid = match value {
                Value::String(text) => !field.list && field_line(text),
                Value::Array(entries) => {
                    field.list
                        && !entries.is_empty()
                        && entries.len() <= MAX_FIELD_ENTRIES
                        && entries
                            .iter()
                            .all(|entry| entry.as_str().is_some_and(field_line))
                }
                _ => false,
            };
            if !valid {
                return Err(invalid_params());
            }
            fields.push((field.key, value.clone()));
        }
        Ok(Self {
            kind,
            name: name.to_string(),
            description,
            body: body.to_string(),
            fields,
        })
    }

    /// The front matter keys this document manages, in the order a new file
    /// gets them.
    fn managed(&self) -> Vec<&'static str> {
        let mut keys = Vec::new();
        if self.kind.named_inside() {
            keys.push("name");
        }
        if self.kind.description().is_some() {
            keys.push("description");
        }
        keys.extend(self.kind.fields().iter().map(|field| field.key));
        keys
    }

    /// The value of a managed key, `None` when the document leaves it out.
    fn value(&self, key: &str) -> Option<Value> {
        match key {
            "name" if self.kind.named_inside() => Some(self.name.clone().into()),
            "description" => self.description.clone().map(Value::from),
            _ => self
                .fields
                .iter()
                .find(|(field, _)| *field == key)
                .map(|(_, value)| value.clone()),
        }
    }

    /// The file holding exactly this document, the keys of `old`'s front
    /// matter the library does not manage kept where they were.
    fn text(&self, old: &str) -> Result<String, FunctionError> {
        let kept = split(old)
            .front
            .filter(|front| mapping(front).is_some())
            .unwrap_or_default();
        let managed = self.managed();
        let mut written = BTreeSet::new();
        let mut lines: Vec<String> = Vec::new();
        // Where a new description goes: after the name, else first.
        let mut after_name = 0;
        for (key, block) in blocks(kept) {
            match key.as_deref().filter(|key| managed.contains(key)) {
                Some(key) => {
                    if written.insert(key.to_string()) {
                        if let Some(value) = self.value(key) {
                            lines.extend(yaml_lines(key, &value));
                        }
                        if key == "name" {
                            after_name = lines.len();
                        }
                    }
                }
                None => lines.extend(block.iter().map(|line| line.to_string())),
            }
        }
        // A new name and description lead, as Claude Code writes them; new
        // fields follow what the file has.
        let mut head = Vec::new();
        for key in managed {
            if written.contains(key) {
                continue;
            }
            let Some(value) = self.value(key) else {
                continue;
            };
            let entry = yaml_lines(key, &value);
            match key {
                "name" => head.extend(entry),
                "description" if written.contains("name") => {
                    lines.splice(after_name..after_name, entry);
                }
                "description" => head.extend(entry),
                _ => lines.extend(entry),
            }
        }
        head.extend(lines);
        while head.last().is_some_and(|line| line.trim().is_empty()) {
            head.pop();
        }
        let front = head.join("\n");
        if mapping(&front).is_none() {
            return Err(invalid_file());
        }
        let body = self.body.trim_end();
        Ok(if front.is_empty() {
            format!("{body}\n")
        } else {
            format!("---\n{front}\n---\n\n{body}\n")
        })
    }
}

/// Answers `{agentID, document: {category, file, staging, exists}, change}`
/// after writing the document into the staged copy, or leaving it when it
/// already holds exactly that.
pub(crate) fn edit(params: &Value) -> Result<Value, FunctionError> {
    check_agent(params)?;
    let document = &params["document"];
    let kind = document["category"]
        .as_str()
        .and_then(Kind::of)
        .ok_or_else(invalid_params)?;
    let staged = Staged::of(document)?;
    let put = Put::of(kind, &params["change"])?;
    rewrite(&staged, |old| put.text(old))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_subagent_is_named_by_its_front_matter_and_needs_a_description() {
        let text = "---\nname: reviewer\ndescription: Reviews code: carefully\ntools: Read, Grep, Read\nmodel: sonnet\ncolor: blue\n---\n\nYou review code.\n";
        let listed = document(Kind::Subagent, "review.md", text, false).expect("listed");
        assert_eq!(
            listed,
            json!({"file": "review.md", "name": "reviewer", "description": "Reviews code: carefully", "origin": "user"})
        );
        let whole = document(Kind::Subagent, "review.md", text, true).expect("whole");
        assert_eq!(whole["body"], "\nYou review code.\n");
        assert_eq!(
            whole["fields"],
            json!({"model": "sonnet", "tools": ["Read", "Grep"]})
        );
        assert!(document(Kind::Subagent, "x.md", "---\nname: x\n---\nbody\n", false).is_none());
        assert!(document(Kind::Subagent, "x.md", "no front matter\n", false).is_none());
        assert!(document(
            Kind::Subagent,
            "x.md",
            "---\nname: Big Name\ndescription: d\n---\nb\n",
            false
        )
        .is_none());
    }

    #[test]
    fn a_command_and_a_rule_are_named_by_their_file() {
        let command = document(
            Kind::Command,
            "fix-issue.md",
            "---\ndescription: Fix an issue\nargument-hint: \"[number]\"\n---\nFix $ARGUMENTS\n",
            true,
        )
        .expect("command");
        assert_eq!(command["name"], "fix-issue");
        assert_eq!(command["fields"], json!({"argumentHint": "[number]"}));
        let plain = document(Kind::Command, "go.md", "Just text\n", true).expect("plain");
        assert_eq!(plain["body"], "Just text\n");
        assert!(plain.get("description").is_none());
        let rule = document(
            Kind::Rule,
            "api.md",
            "---\ndescription: ignored\npaths:\n  - \"src/**/*.{ts,tsx}\"\n---\nUse zod.\n",
            true,
        )
        .expect("rule");
        assert!(rule.get("description").is_none());
        assert_eq!(rule["fields"], json!({"paths": ["src/**/*.{ts,tsx}"]}));
        assert!(document(Kind::Rule, "API.md", "x\n", false).is_none());
    }

    fn put(kind: Kind, document: Value) -> Put {
        Put::of(
            kind,
            &json!({"category": kind.category(), "op": "put", kind.singular(): document}),
        )
        .unwrap_or_else(|_| panic!("put {document}"))
    }

    #[test]
    fn a_put_keeps_the_keys_the_library_does_not_manage() {
        let old = "---\nname: reviewer\ncolor: blue # mine\ntools:\n  - Read\n  - Bash\npermissionMode: plan\n---\n\nOld body\n";
        let subagent = put(
            Kind::Subagent,
            json!({"name": "reviewer", "description": "Reviews: code\nwith care", "body": "New body",
                   "fields": {"model": "opus", "tools": ["Read"]}}),
        );
        let text = subagent.text(old).expect("text");
        assert_eq!(
            text,
            "---\nname: reviewer\ndescription: \"Reviews: code\\nwith care\"\ncolor: blue # mine\ntools:\n  - Read\npermissionMode: plan\nmodel: opus\n---\n\nNew body\n"
        );
        let back = document(Kind::Subagent, "reviewer.md", &text, true).expect("read back");
        assert_eq!(back["description"], "Reviews: code\nwith care");
        assert_eq!(back["fields"], json!({"model": "opus", "tools": ["Read"]}));
        assert_eq!(back["body"].as_str().map(str::trim), Some("New body"));
        // Putting the same document again changes nothing.
        assert_eq!(subagent.text(&text).expect("again"), text);
    }

    #[test]
    fn a_rule_without_paths_is_plain_markdown() {
        let rule = put(Kind::Rule, json!({"name": "style", "body": "Use tabs.\n"}));
        assert_eq!(rule.text("").expect("text"), "Use tabs.\n");
        let scoped = put(
            Kind::Rule,
            json!({"name": "style", "body": "Use tabs.", "fields": {"paths": ["*.go", "- odd: path"]}}),
        );
        let text = scoped.text("Use spaces.\n").expect("text");
        assert_eq!(
            text,
            "---\npaths:\n  - \"*.go\"\n  - \"- odd: path\"\n---\n\nUse tabs.\n"
        );
        assert_eq!(
            document(Kind::Rule, "style.md", &text, true).expect("back")["fields"],
            json!({"paths": ["*.go", "- odd: path"]})
        );
    }

    #[test]
    fn a_put_refuses_what_the_library_would_not_hold() {
        let change = |document: Value| {
            Put::of(
                Kind::Subagent,
                &json!({"category": "subagents", "op": "put", "subagent": document}),
            )
            .is_err()
        };
        assert!(change(json!({"name": "a", "body": "b"})));
        assert!(change(
            json!({"name": "a", "description": "d", "body": " "})
        ));
        assert!(change(
            json!({"name": "a", "description": "d", "body": "b", "fields": {"paths": ["x"]}})
        ));
        assert!(change(
            json!({"name": "a", "description": "d", "body": "b", "fields": {"tools": "Read"}})
        ));
        assert!(Put::of(
            Kind::Rule,
            &json!({"category": "rules", "op": "put", "rule": {"name": "a", "description": "d", "body": "b"}})
        )
        .is_err());
    }
}
