//! ACP `elicitation/create` form requests as Lithe structured questions.
//!
//! `agy acp` sends its `ask_question` tool as a form elicitation once the
//! client declares `elicitation.form`. Each property of the requested schema
//! is one question: a string with `oneOf`/`enum` picks one option, an array
//! whose items have `anyOf`/`oneOf`/`enum` picks several, a plain string,
//! number or integer takes text, and a boolean is yes or no. agy adds an
//! optional `<key>_other` string beside each choice for a free-form answer;
//! that becomes the question's text field rather than a question of its own.
//!
//! Option IDs shown to Lithe are opaque (`option-N`); the schema's own
//! `const` values go back to the CLI unchanged.

use lithe_plugin_sdk::AgentQuestionAnswer;
use serde_json::{json, Map, Value};

use crate::text::{head, label};

/// Core's bounds for one question batch.
const MAX_QUESTIONS: usize = 8;
const MAX_OPTIONS: usize = 16;
const MAX_LABEL: usize = 1024;
const MAX_QUESTION_TEXT: usize = 16 * 1024;
const MAX_DESCRIPTION: usize = 4 * 1024;

/// Words in a property's key, title or description that mark a secret.
/// Lithe questions must never collect secrets, so such a form is declined.
const SECRET_WORDS: [&str; 7] = [
    "password",
    "passphrase",
    "secret",
    "api key",
    "apikey",
    "access token",
    "private key",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Single,
    Multiple,
    Text,
    Number { integer: bool },
}

#[derive(Debug)]
struct Field {
    question: String,
    key: String,
    other: Option<String>,
    kind: Kind,
    /// The schema's `const` value behind each option, by position.
    values: Vec<Value>,
}

/// A mapped form waiting for the user's answers.
#[derive(Debug)]
pub struct Form {
    fields: Vec<Field>,
}

/// Why a form could not be shown as Lithe questions.
#[derive(Debug, PartialEq, Eq)]
pub enum Unmappable {
    /// The form asks for a secret.
    Secret,
    /// The form has no properties, more than Core shows at once, or a
    /// property of a type Lithe cannot ask.
    Shape,
}

impl Form {
    /// Maps `requestedSchema` to a form and the `questions` of a
    /// `questionRequested` event.
    pub fn map(schema: &Value) -> Result<(Self, Vec<Value>), Unmappable> {
        let properties = schema["properties"].as_object().ok_or(Unmappable::Shape)?;
        let mut fields = Vec::new();
        let mut questions = Vec::new();
        for (key, property) in properties {
            if is_secret(key, property) {
                return Err(Unmappable::Secret);
            }
            if other_of(key, properties).is_some() {
                continue;
            }
            if fields.len() == MAX_QUESTIONS {
                return Err(Unmappable::Shape);
            }
            let other = format!("{key}_other");
            let other = (is_choice(property) && properties.get(&other).is_some_and(is_free_text))
                .then_some(other);
            let (kind, options) = match property["type"].as_str() {
                Some("string") => match choices(property) {
                    Some(options) => (Kind::Single, options),
                    None => (Kind::Text, Vec::new()),
                },
                Some("array") => (
                    Kind::Multiple,
                    choices(&property["items"]).ok_or(Unmappable::Shape)?,
                ),
                Some("boolean") => (
                    Kind::Single,
                    vec![(json!(true), "Yes".into()), (json!(false), "No".into())],
                ),
                Some("number") => (Kind::Number { integer: false }, Vec::new()),
                Some("integer") => (Kind::Number { integer: true }, Vec::new()),
                _ => return Err(Unmappable::Shape),
            };
            if options.len() > MAX_OPTIONS {
                return Err(Unmappable::Shape);
            }
            let id = format!("question-{}", fields.len());
            let raw_title = property["title"].as_str().unwrap_or(key);
            let title = label(raw_title, MAX_LABEL)
                .or_else(|| label(key, MAX_LABEL))
                .ok_or(Unmappable::Shape)?;
            // The title is the question itself; text adds what it leaves out.
            let mut text = property["description"]
                .as_str()
                .map(str::trim)
                .unwrap_or_default()
                .to_string();
            if text.is_empty() && title != raw_title.trim() {
                text = raw_title.trim().to_string();
            }
            let shown: Vec<Value> = options
                .iter()
                .enumerate()
                .map(|(i, (_, name))| json!({ "id": format!("option-{i}"), "label": name }))
                .collect();
            let allow_text = options.is_empty() || other.is_some();
            questions.push(json!({
                "id": id,
                "title": title,
                "text": head(&text, MAX_QUESTION_TEXT),
                "options": shown,
                "multiple": kind == Kind::Multiple,
                "allowText": allow_text,
            }));
            fields.push(Field {
                question: id,
                key: key.clone(),
                other,
                kind,
                values: options.into_iter().map(|(value, _)| value).collect(),
            });
        }
        if fields.is_empty() {
            return Err(Unmappable::Shape);
        }
        Ok((Self { fields }, questions))
    }

    /// The `content` of an `accept` answer. A question left unanswered is
    /// left out; an option Lithe did not show, or a number that does not
    /// parse, fails so Core keeps the answer for the user to fix.
    pub fn content(&self, answers: &[AgentQuestionAnswer]) -> Result<Value, String> {
        let mut content = Map::new();
        for field in &self.fields {
            let Some(answer) = answers.iter().find(|a| a.question == field.question) else {
                continue;
            };
            let mut picked = Vec::new();
            for option in &answer.options {
                let value = option
                    .strip_prefix("option-")
                    .and_then(|n| n.parse::<usize>().ok())
                    .and_then(|n| field.values.get(n))
                    .ok_or_else(|| format!("Unknown option {option} for {}.", field.key))?;
                picked.push(value.clone());
            }
            let text = answer.text.trim();
            match field.kind {
                Kind::Single => {
                    if let Some(value) = picked.into_iter().next() {
                        content.insert(field.key.clone(), value);
                    }
                }
                Kind::Multiple => {
                    if !picked.is_empty() {
                        content.insert(field.key.clone(), Value::Array(picked));
                    }
                }
                Kind::Text => {
                    if !text.is_empty() {
                        content.insert(field.key.clone(), json!(text));
                    }
                    continue;
                }
                Kind::Number { integer } => {
                    if !text.is_empty() {
                        content.insert(field.key.clone(), number(text, integer)?);
                    }
                    continue;
                }
            }
            if let (Some(other), false) = (&field.other, text.is_empty()) {
                content.insert(other.clone(), json!(text));
            }
        }
        Ok(Value::Object(content))
    }
}

/// `key` is the `<choice>_other` text property of a choice in `properties`.
fn other_of<'a>(key: &'a str, properties: &Map<String, Value>) -> Option<&'a str> {
    let base = key.strip_suffix("_other")?;
    (properties.get(base).is_some_and(is_choice) && is_free_text(&properties[key])).then_some(base)
}

fn is_choice(property: &Value) -> bool {
    match property["type"].as_str() {
        Some("string") => choices(property).is_some(),
        Some("array") | Some("boolean") => true,
        _ => false,
    }
}

fn is_free_text(property: &Value) -> bool {
    property["type"] == "string" && choices(property).is_none()
}

/// The `(const, label)` pairs of a choice schema, from `oneOf`/`anyOf`
/// entries or a plain `enum`; `None` when the schema offers no choices.
fn choices(schema: &Value) -> Option<Vec<(Value, String)>> {
    if let Some(entries) = schema["oneOf"].as_array().or(schema["anyOf"].as_array()) {
        let options: Vec<_> = entries
            .iter()
            .filter_map(|entry| {
                let value = entry.get("const")?.clone();
                let name = entry["title"]
                    .as_str()
                    .and_then(|t| label(t, MAX_LABEL))
                    .or_else(|| label(&scalar(&value)?, MAX_LABEL))?;
                Some((value, name))
            })
            .collect();
        return (!options.is_empty()).then_some(options);
    }
    let values = schema["enum"].as_array()?;
    let names = schema["enumNames"].as_array();
    let options: Vec<_> = values
        .iter()
        .enumerate()
        .filter_map(|(i, value)| {
            let name = names
                .and_then(|n| n.get(i))
                .and_then(Value::as_str)
                .and_then(|t| label(t, MAX_LABEL))
                .or_else(|| label(&scalar(value)?, MAX_LABEL))?;
            Some((value.clone(), name))
        })
        .collect();
    (!options.is_empty()).then_some(options)
}

fn scalar(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn number(text: &str, integer: bool) -> Result<Value, String> {
    if integer {
        if let Ok(n) = text.parse::<i64>() {
            return Ok(json!(n));
        }
    } else if let Some(n) = text
        .parse::<f64>()
        .ok()
        .and_then(serde_json::Number::from_f64)
    {
        return Ok(Value::Number(n));
    }
    Err(format!("\"{}\" is not a number.", head(text, 64)))
}

fn is_secret(key: &str, property: &Value) -> bool {
    if property["format"] == "password" || property["writeOnly"] == true {
        return true;
    }
    let words = |text: &str| {
        let text = text.to_lowercase().replace(['_', '-'], " ");
        SECRET_WORDS.iter().any(|word| text.contains(word))
    };
    words(key)
        || property["title"].as_str().is_some_and(words)
        || property["description"]
            .as_str()
            .is_some_and(|d| words(head(d, MAX_DESCRIPTION)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(question: &str, options: &[&str], text: &str) -> AgentQuestionAnswer {
        AgentQuestionAnswer {
            question: question.into(),
            options: options.iter().map(|o| o.to_string()).collect(),
            text: text.into(),
        }
    }

    /// The schema `agy` 1.5.30 sent for a two-question `ask_question`.
    fn captured() -> Value {
        serde_json::from_str(r#"{"type":"object","properties":{"q1":{"type":"string","title":"What is your favourite colour?","oneOf":[{"const":"1","title":"red"},{"const":"2","title":"blue"},{"const":"3","title":"green"}]},"q1_other":{"type":"string","title":"Other","description":"Optional free-form answer to: What is your favourite colour?"},"q2":{"type":"array","title":"Which fruits do you like?","items":{"anyOf":[{"const":"1","title":"apple"},{"const":"2","title":"banana"},{"const":"3","title":"cherry"}]}},"q2_other":{"type":"string","title":"Other","description":"Optional free-form answer to: Which fruits do you like?"}}}"#).unwrap()
    }

    #[test]
    fn captured_ask_question_maps_to_two_questions_and_answers_back() {
        let (form, questions) = Form::map(&captured()).unwrap();
        assert_eq!(
            questions,
            vec![
                json!({ "id": "question-0", "title": "What is your favourite colour?", "text": "",
                    "options": [{ "id": "option-0", "label": "red" }, { "id": "option-1", "label": "blue" },
                                { "id": "option-2", "label": "green" }],
                    "multiple": false, "allowText": true }),
                json!({ "id": "question-1", "title": "Which fruits do you like?", "text": "",
                    "options": [{ "id": "option-0", "label": "apple" }, { "id": "option-1", "label": "banana" },
                                { "id": "option-2", "label": "cherry" }],
                    "multiple": true, "allowText": true }),
            ]
        );
        let content = form
            .content(&[
                answer("question-0", &["option-1"], ""),
                answer("question-1", &["option-0", "option-2"], " kiwi "),
            ])
            .unwrap();
        assert_eq!(
            content,
            json!({ "q1": "2", "q2": ["1", "3"], "q2_other": "kiwi" })
        );
        assert!(form
            .content(&[answer("question-0", &["option-9"], "")])
            .is_err());
    }

    #[test]
    fn text_number_boolean_and_enum_fields_map() {
        let schema = json!({ "type": "object", "properties": {
            "name": { "type": "string", "title": "Project name", "description": "Used for the folder." },
            "count": { "type": "integer", "title": "How many?" },
            "ratio": { "type": "number" },
            "confirm": { "type": "boolean", "title": "Proceed?" },
            "lang": { "type": "string", "enum": ["go", "rust"], "enumNames": ["Go", "Rust"] }
        } });
        let (form, questions) = Form::map(&schema).unwrap();
        assert_eq!(
            questions[0],
            json!({ "id": "question-0", "title": "Project name", "text": "Used for the folder.",
                "options": [], "multiple": false, "allowText": true })
        );
        assert_eq!(questions[2]["title"], "ratio");
        assert_eq!(questions[3]["options"][1]["label"], "No");
        assert_eq!(questions[3]["allowText"], false);
        assert_eq!(questions[4]["options"][1]["label"], "Rust");
        assert_eq!(
            form.content(&[
                answer("question-0", &[], "lithe"),
                answer("question-1", &[], "3"),
                answer("question-2", &[], "0.5"),
                answer("question-3", &["option-0"], ""),
                answer("question-4", &["option-1"], ""),
            ])
            .unwrap(),
            json!({ "name": "lithe", "count": 3, "ratio": 0.5, "confirm": true, "lang": "rust" })
        );
        assert!(form.content(&[answer("question-1", &[], "three")]).is_err());
    }

    #[test]
    fn secrets_and_unaskable_forms_are_refused() {
        for property in [
            json!({ "type": "string", "title": "Your API key" }),
            json!({ "type": "string", "format": "password" }),
            json!({ "type": "string", "writeOnly": true }),
        ] {
            let schema = json!({ "properties": { "x": property } });
            assert_eq!(Form::map(&schema).unwrap_err(), Unmappable::Secret);
        }
        let schema = json!({ "properties": { "db_password": { "type": "string" } } });
        assert_eq!(Form::map(&schema).unwrap_err(), Unmappable::Secret);

        let object = json!({ "properties": { "x": { "type": "object" } } });
        assert_eq!(Form::map(&object).unwrap_err(), Unmappable::Shape);
        assert_eq!(
            Form::map(&json!({ "properties": {} })).unwrap_err(),
            Unmappable::Shape
        );
        let many: Map<String, Value> = (0..9)
            .map(|i| (format!("q{i}"), json!({ "type": "string" })))
            .collect();
        assert_eq!(
            Form::map(&json!({ "properties": many })).unwrap_err(),
            Unmappable::Shape
        );
        let options: Vec<_> = (0..17).map(|i| json!({ "const": i })).collect();
        let wide = json!({ "properties": { "x": { "type": "string", "oneOf": options } } });
        assert_eq!(Form::map(&wide).unwrap_err(), Unmappable::Shape);
    }
}
