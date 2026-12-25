//! The user's subagents, for Lithe's agent library.
//!
//! The manifest declares Codex's directory of agent roles, `agents` under
//! its home, one TOML file per role: `name`, `description` and
//! `developer_instructions`, the role's prompt, beside any setting of
//! `config.toml` the role overrides. The library keeps two of those: `model`
//! and `model_reasoning_effort` (its `effort`). Core lists the directory and
//! hands `read` the files; `read` says what each holds, and `edit` writes
//! one library subagent into a staged copy of one file, keeping the rest of
//! it, comments included.
//!
//! Codex has no slash commands of the user's own any more (skills replaced
//! its custom prompts), and its rules are command policies, not
//! instructions, so the manifest declares neither.

use lithe_plugin_sdk::FunctionError;
use serde_json::{Map, Value};
use toml_edit::{DocumentMut, Item};

use crate::configuration::{check_agent, invalid_params, toml_doc};
pub(crate) use crate::configuration::{refused, write_failed};
use crate::library_documents::{
    body_ok, document_name, entry, field_line, put_body, put_description, read_listed, rewrite,
    some_text, MAX_REPORTED,
};
use crate::staging::Staged;

/// The category the manifest declares.
const SUBAGENTS: &str = "subagents";

/// The library's fields of a subagent and the keys Codex keeps them in.
const FIELDS: [(&str, &str); 2] = [("model", "model"), ("effort", "model_reasoning_effort")];

// ---------------------------------------------------------------------------
// Reading.

/// The subagents the listed files hold.
pub(crate) struct Documents {
    pub(crate) subagents: Vec<Value>,
    /// Files that could not be read.
    pub(crate) unreadable: u64,
    /// Files that hold no role the library takes, or beyond its limits.
    pub(crate) skipped: u64,
}

/// The role a file holds as `read` reports it, whole with `content`; `None`
/// when Codex would not load it as a role or the library cannot hold it.
fn subagent(file: &str, text: &str, content: bool) -> Option<Value> {
    let role = toml::from_str::<toml::Table>(text).ok()?;
    let text_of = |key: &str| role.get(key).and_then(toml::Value::as_str);
    let name = text_of("name")?.trim();
    let description = text_of("description").filter(|text| some_text(text))?;
    let body = text_of("developer_instructions").filter(|text| some_text(text))?;
    if !document_name(name) {
        return None;
    }
    let mut document = entry(file, name, Some(description), content)?;
    if content {
        if !body_ok(body) {
            return None;
        }
        document.insert("body".into(), body.into());
        let mut fields = Map::new();
        for (field, key) in FIELDS {
            if let Some(value) = text_of(key).map(str::trim).filter(|text| field_line(text)) {
                fields.insert(field.into(), value.into());
            }
        }
        if !fields.is_empty() {
            document.insert("fields".into(), fields.into());
        }
    }
    Some(document.into())
}

/// The subagents of the files `{documents: [{category, file, path}],
/// content?}` lists.
pub(crate) fn read(params: &Value) -> Result<Documents, FunctionError> {
    let mut subagents = Vec::new();
    let left = read_listed(
        params,
        |category| (category == SUBAGENTS).then_some(()),
        |(), listed| match subagent(listed.file, &listed.text, listed.content) {
            Some(role) if subagents.len() < MAX_REPORTED => {
                subagents.push(role);
                true
            }
            _ => false,
        },
    )?;
    Ok(Documents {
        subagents,
        unreadable: left.unreadable,
        skipped: left.skipped,
    })
}

// ---------------------------------------------------------------------------
// Editing.

/// A library subagent an `edit` puts.
struct Put {
    name: String,
    description: String,
    body: String,
    /// The fields by Codex's key.
    fields: Vec<(&'static str, String)>,
}

impl Put {
    fn of(change: &Value) -> Result<Self, FunctionError> {
        if change["category"] != SUBAGENTS || change["op"] != "put" {
            return Err(invalid_params());
        }
        let document = &change["subagent"];
        let name = document["name"]
            .as_str()
            .filter(|name| document_name(name))
            .ok_or_else(invalid_params)?;
        let description = document["description"]
            .as_str()
            .filter(|text| put_description(text))
            .ok_or_else(invalid_params)?;
        let body = put_body(document)?;
        let given = match &document["fields"] {
            Value::Null => Map::new(),
            Value::Object(fields) => fields.clone(),
            _ => return Err(invalid_params()),
        };
        if given
            .keys()
            .any(|key| !FIELDS.iter().any(|(field, _)| field == key))
        {
            return Err(invalid_params());
        }
        let mut fields = Vec::new();
        for (field, key) in FIELDS {
            match given.get(field) {
                None => {}
                Some(Value::String(text)) if field_line(text) => fields.push((key, text.clone())),
                Some(_) => return Err(invalid_params()),
            }
        }
        Ok(Self {
            name: name.to_string(),
            description: description.to_string(),
            body: body.to_string(),
            fields,
        })
    }

    /// The role file holding exactly this subagent, what else `old` holds
    /// kept as it was.
    fn text(&self, old: &str) -> Result<String, FunctionError> {
        let mut doc = toml_doc(old)?;
        set(&mut doc, "name", &self.name, false);
        set(&mut doc, "description", &self.description, false);
        set(&mut doc, "developer_instructions", &self.body, true);
        for (_, key) in FIELDS {
            match self.fields.iter().find(|(field, _)| *field == key) {
                Some((_, value)) => set(&mut doc, key, value, false),
                None => {
                    doc.remove(key);
                }
            }
        }
        Ok(doc.to_string())
    }
}

/// Sets `key` to `text`, where the key stands when it is there. The prompt
/// is a multi-line literal string when it can be one, as people write it.
fn set(doc: &mut DocumentMut, key: &str, text: &str, prompt: bool) {
    if doc.get(key).and_then(Item::as_str) == Some(text) {
        return;
    }
    let literal = prompt
        && text.contains('\n')
        && !text.contains("'''")
        && !text.ends_with('\'')
        && !text
            .chars()
            .any(|c| c.is_control() && c != '\n' && c != '\t');
    let value = literal
        .then(|| format!("'''\n{text}'''").parse::<toml_edit::Value>().ok())
        .flatten()
        .filter(|value| value.as_str() == Some(text))
        .unwrap_or_else(|| text.into());
    match doc.get_mut(key) {
        Some(item) if item.is_value() => {
            let decor = item.as_value().map(|old| old.decor().clone());
            *item = Item::Value(value);
            if let (Some(decor), Some(value)) = (decor, item.as_value_mut()) {
                *value.decor_mut() = decor;
            }
        }
        _ => {
            doc.insert(key, Item::Value(value));
        }
    }
}

/// Answers `{agentID, document: {category, file, staging, exists}, change}`
/// after writing the subagent into the staged copy, or leaving it when it
/// already holds exactly that.
pub(crate) fn edit(params: &Value) -> Result<Value, FunctionError> {
    check_agent(params)?;
    let document = &params["document"];
    if document["category"] != SUBAGENTS {
        return Err(invalid_params());
    }
    let staged = Staged::of(document)?;
    let put = Put::of(&params["change"])?;
    rewrite(&staged, |old| put.text(old))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ROLE: &str = "# My reviewer\nname = \"reviewer\"\ndescription = \"Reviews code\"\nmodel = \"gpt-5.5\"\nsandbox_mode = \"read-only\"\ndeveloper_instructions = \"\"\"\nReview the diff.\n\"\"\"\n";

    #[test]
    fn a_role_is_read_by_its_name_with_its_prompt_and_fields() {
        assert_eq!(
            subagent("reviewer.toml", ROLE, false),
            Some(
                json!({"file": "reviewer.toml", "name": "reviewer", "description": "Reviews code", "origin": "user"})
            )
        );
        let whole = subagent("reviewer.toml", ROLE, true).expect("whole");
        assert_eq!(whole["body"], "Review the diff.\n");
        assert_eq!(whole["fields"], json!({"model": "gpt-5.5"}));
        // Codex loads no role without a name, a description or a prompt.
        assert!(subagent("x.toml", "name = \"x\"\ndescription = \"d\"\n", false).is_none());
        assert!(subagent(
            "x.toml",
            "name = \"x\"\ndeveloper_instructions = \"p\"\n",
            false
        )
        .is_none());
        assert!(subagent(
            "x.toml",
            "name = \"Big Name\"\ndescription = \"d\"\ndeveloper_instructions = \"p\"\n",
            false
        )
        .is_none());
        assert!(subagent("x.toml", "not toml", false).is_none());
    }

    fn put(document: Value) -> Put {
        Put::of(&json!({"category": "subagents", "op": "put", "subagent": document}))
            .unwrap_or_else(|_| panic!("put {document}"))
    }

    #[test]
    fn a_put_keeps_the_rest_of_the_role() {
        let role = put(
            json!({"name": "reviewer", "description": "Reviews code", "body": "Review it.\nTwice.",
                              "fields": {"effort": "high"}}),
        );
        let text = role.text(ROLE).expect("text");
        assert_eq!(
            text,
            "# My reviewer\nname = \"reviewer\"\ndescription = \"Reviews code\"\nsandbox_mode = \"read-only\"\ndeveloper_instructions = '''\nReview it.\nTwice.'''\nmodel_reasoning_effort = \"high\"\n"
        );
        let back = subagent("reviewer.toml", &text, true).expect("read back");
        assert_eq!(back["body"], "Review it.\nTwice.");
        assert_eq!(back["fields"], json!({"effort": "high"}));
        assert_eq!(role.text(&text).expect("again"), text);
    }

    #[test]
    fn a_new_role_holds_the_subagent_alone() {
        let role =
            put(json!({"name": "fixer", "description": "Fixes \"bugs\"", "body": "One line"}));
        let text = role.text("").expect("text");
        assert_eq!(
            text,
            "name = \"fixer\"\ndescription = 'Fixes \"bugs\"'\ndeveloper_instructions = \"One line\"\n"
        );
        assert_eq!(
            subagent("fixer.toml", &text, true).expect("back")["body"],
            "One line"
        );
    }

    #[test]
    fn a_put_refuses_what_the_library_would_not_hold() {
        let refused = |document: Value| {
            Put::of(&json!({"category": "subagents", "op": "put", "subagent": document})).is_err()
        };
        assert!(refused(json!({"name": "a", "body": "b"})));
        assert!(refused(
            json!({"name": "a", "description": "d", "body": " "})
        ));
        assert!(refused(
            json!({"name": "a", "description": "d", "body": "b", "fields": {"tools": ["x"]}})
        ));
        assert!(Put::of(
            &json!({"category": "commands", "op": "put", "command": {"name": "a", "body": "b"}})
        )
        .is_err());
    }
}
