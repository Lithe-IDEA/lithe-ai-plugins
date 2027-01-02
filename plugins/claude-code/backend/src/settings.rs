//! The session settings the user may change: the model, the reasoning
//! effort and the permission mode, as Lithe's `configOptions`.
//!
//! The models come from the `initialize` answer: each names what `set_model`
//! takes (`value`, an alias such as `opus` or a model ID), the model it
//! resolves to and the effort levels it supports. Only `models` and
//! `current_permission_mode` are read from that answer; it also describes the
//! account, which is never read. `get_settings` answers the model and effort
//! in force; only its `applied` model and effort are read, never `effective`,
//! which holds the user's environment. The permission mode follows the CLI's
//! `status` messages.

use serde_json::{json, Value};

use crate::opening::set_access;
use crate::text::label;

/// The model setting's ID.
pub const MODEL: &str = "model";
/// The reasoning effort setting's ID.
pub const EFFORT: &str = "effort";
/// The permission mode setting's ID.
pub const MODE: &str = "mode";
/// Values of one setting (contract limit).
const MAX_VALUES: usize = 128;
/// Longest ID, name or description (contract limit).
const MAX_LABEL: usize = 1024;
/// Claude Code's effort levels from least to most; a level it adds later is
/// listed after them, in its order.
const EFFORT_ORDER: &[&str] = &["low", "medium", "high", "xhigh", "max"];
pub const AUTO: &str = "auto";
pub const BYPASS: &str = "bypassPermissions";
/// The permission modes Lithe offers: the values `--permission-mode` and
/// `set_permission_mode` take, named as Claude Code's own mode picker names
/// them, in the order Shift+Tab cycles through them. Claude Code lists no
/// modes over its protocol, so the plugin keeps this list with the CLI it
/// supports, each with what it lets the agent do. The CLI takes
/// `bypassPermissions` because it is launched with
/// `--allow-dangerously-skip-permissions`.
const MODES: &[(&str, &str, &str, &str)] = &[
    ("default", "Manual", "Ask before edits and commands", "ask"),
    (
        "acceptEdits",
        "Accept edits",
        "Edit files without asking",
        "edit",
    ),
    (
        "plan",
        "Plan",
        "Plan without editing files or running commands",
        "plan",
    ),
    (
        AUTO,
        "Auto",
        "A safety check approves routine actions and asks about risky ones",
        "auto",
    ),
    (
        "dontAsk",
        "Don't Ask",
        "Never ask; do only what your permission rules allow",
        "deny",
    ),
    (
        BYPASS,
        "Bypass Permissions",
        "Never ask; run every command and edit",
        "full",
    ),
];

/// A model Claude Code offers.
#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    /// What `set_model` takes.
    pub value: String,
    pub name: String,
    pub description: Option<String>,
    /// The model ID the value stands for.
    pub resolved: Option<String>,
    /// From least to most; empty when the model takes no effort.
    pub efforts: Vec<String>,
}

/// What the user may pick and what is in force.
#[derive(Debug, Default)]
pub struct Settings {
    /// From `initialize`; `None` until it answered.
    models: Option<Vec<Model>>,
    /// The model ID in force, from `get_settings` or the session's `init`.
    model: Option<String>,
    effort: Option<String>,
    /// The model value the user last picked, which names the model in force
    /// when several values resolve to it.
    chosen: Option<String>,
    mode: Option<String>,
    /// Lithe takes `access` with a value.
    pub named: bool,
}

/// An ID or value Core accepts: 1 to 1 KiB on one line, kept as the CLI
/// wrote it, since the CLI is sent it back.
fn value(text: Option<&str>) -> Option<String> {
    text.filter(|text| (1..=MAX_LABEL).contains(&text.len()) && !text.chars().any(char::is_control))
        .map(str::to_string)
}

fn rank(effort: &str) -> usize {
    EFFORT_ORDER
        .iter()
        .position(|known| *known == effort)
        .unwrap_or(EFFORT_ORDER.len())
}

/// The name shown for an effort level.
fn effort_name(effort: &str) -> String {
    match effort {
        "low" => "Low",
        "medium" => "Medium",
        "high" => "High",
        "xhigh" => "Extra high",
        "max" => "Max",
        other => other,
    }
    .to_string()
}

fn model(item: &Value) -> Option<Model> {
    let slug = value(item["value"].as_str())?;
    let mut efforts: Vec<String> = Vec::new();
    if item["supportsEffort"] != false {
        for effort in item["supportedEffortLevels"]
            .as_array()
            .into_iter()
            .flatten()
        {
            if let Some(effort) = value(effort.as_str()) {
                if !efforts.contains(&effort) {
                    efforts.push(effort);
                }
            }
        }
    }
    efforts.sort_by_key(|effort| rank(effort));
    efforts.truncate(MAX_VALUES);
    Some(Model {
        name: item["displayName"]
            .as_str()
            .and_then(|text| label(text, MAX_LABEL))
            .unwrap_or_else(|| slug.clone()),
        value: slug,
        description: item["description"]
            .as_str()
            .and_then(|text| label(text, MAX_LABEL)),
        resolved: value(item["resolvedModel"].as_str()),
        efforts,
    })
}

fn described(mut entry: Value, description: Option<&str>) -> Value {
    if let Some(description) = description {
        entry["description"] = description.into();
    }
    entry
}

impl Settings {
    /// Notes the `initialize` answer's models and permission mode.
    pub fn initialized(&mut self, answer: &Value) {
        let mut models: Vec<Model> = Vec::new();
        for item in answer["models"].as_array().into_iter().flatten() {
            if models.len() >= MAX_VALUES {
                break;
            }
            if let Some(model) = model(item) {
                if !models.iter().any(|known| known.value == model.value) {
                    models.push(model);
                }
            }
        }
        self.models = Some(models);
        if let Some(mode) = value(answer["current_permission_mode"].as_str()) {
            self.mode = Some(mode);
        }
    }

    /// Notes the model and effort `get_settings` answered in force.
    pub fn applied(&mut self, answer: &Value) {
        let applied = &answer["applied"];
        if let Some(model) = value(applied["model"].as_str()) {
            self.model = Some(model);
        }
        self.effort = value(applied["effort"].as_str());
    }

    /// The model a session's `init` names, until `get_settings` answered.
    pub fn started_with(&mut self, model: &str) {
        if self.model.is_none() {
            self.model = value(Some(model));
        }
    }

    /// The CLI switched to `mode`.
    pub fn moved_to(&mut self, mode: &str) {
        if let Some(mode) = value(Some(mode)) {
            self.mode = Some(mode);
        }
    }

    /// The user's pick of `value` for the model went through.
    pub fn chose_model(&mut self, value: &str) {
        self.chosen = Some(value.to_string());
    }

    fn listed(&self) -> &[Model] {
        self.models.as_deref().unwrap_or_default()
    }

    /// The listed model in force: the one the user picked when it resolves
    /// to the model in force, else the first that is it or resolves to it.
    fn current(&self) -> Option<&Model> {
        let model = self.model.as_deref()?;
        let is = |known: &&Model| known.value == model || known.resolved.as_deref() == Some(model);
        let listed = self.listed();
        listed
            .iter()
            .find(|known| Some(known.value.as_str()) == self.chosen.as_deref() && is(known))
            .or_else(|| listed.iter().find(is))
    }

    /// Whether `value` may be sent for `option`: one of the values offered.
    pub fn offers(&self, option: &str, value: &str) -> bool {
        match option {
            MODEL => self.listed().iter().any(|known| known.value == value),
            EFFORT => self
                .current()
                .is_some_and(|model| model.efforts.iter().any(|effort| effort == value)),
            MODE => {
                MODES.iter().any(|(mode, ..)| *mode == value) || self.mode.as_deref() == Some(value)
            }
            _ => false,
        }
    }

    fn model_option(&self) -> Option<Value> {
        let models = self.models.as_ref()?;
        let mut values: Vec<Value> = Vec::new();
        let current = match self.current() {
            Some(current) => current.value.clone(),
            None => {
                // A model in force that is not listed is offered first, so
                // the current value is one of the values.
                let model = self.model.clone()?;
                values.push(json!({ "value": model, "name": model }));
                model
            }
        };
        for known in models.iter().take(MAX_VALUES - values.len()) {
            values.push(described(
                json!({ "value": known.value, "name": known.name }),
                known.description.as_deref(),
            ));
        }
        Some(json!({ "id": MODEL, "name": "Model", "category": "model",
            "currentValue": current, "options": values }))
    }

    fn effort_option(&self) -> Option<Value> {
        let model = self.current()?;
        let effort = self.effort.as_deref()?;
        if !model.efforts.iter().any(|known| known == effort) {
            return None;
        }
        let values: Vec<Value> = model
            .efforts
            .iter()
            .map(|known| json!({ "value": known, "name": effort_name(known) }))
            .collect();
        Some(
            json!({ "id": EFFORT, "name": "Reasoning effort", "category": "thoughtLevel",
            "currentValue": effort, "options": values }),
        )
    }

    fn mode_option(&self) -> Option<Value> {
        let mode = self.mode.as_deref()?;
        let mut values: Vec<Value> = Vec::new();
        if !MODES.iter().any(|(known, ..)| *known == mode) {
            values.push(json!({ "value": mode, "name": mode }));
        }
        for (known, name, description, access) in MODES {
            let mut value = json!({ "value": known, "name": name, "description": description });
            if self.named {
                set_access(&mut value, Some(access));
            }
            values.push(value);
        }
        Some(
            json!({ "id": MODE, "name": "Permission mode", "category": "mode",
            "currentValue": mode, "options": values }),
        )
    }

    /// The `configOptions` event, or `None` while nothing is known.
    pub fn event(&self) -> Option<Value> {
        let settings: Vec<Value> = [
            self.model_option(),
            self.effort_option(),
            self.mode_option(),
        ]
        .into_iter()
        .flatten()
        .collect();
        (!settings.is_empty())
            .then(|| json!({ "kind": "configOptions", "configOptions": settings }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn initialized() -> Settings {
        let mut settings = Settings::default();
        settings.initialized(&json!({
            "account": { "email": "someone@example.com" },
            "current_permission_mode": "default",
            "models": [
                { "value": "default", "displayName": "Default (recommended)",
                  "description": "Opus for everyday work", "resolvedModel": "claude-opus-5-5",
                  "supportsEffort": true,
                  "supportedEffortLevels": ["max", "low", "medium", "high", "xhigh", "low"] },
                { "value": "opus", "displayName": "Opus", "resolvedModel": "claude-opus-5-5",
                  "supportsEffort": true, "supportedEffortLevels": ["low", "high"] },
                { "value": "haiku", "displayName": "Haiku", "resolvedModel": "claude-haiku-5-5",
                  "supportsEffort": false, "supportedEffortLevels": ["low"] },
                { "value": "bad\nline" },
                { "value": "opus", "displayName": "Opus again" }
            ]
        }));
        settings
    }

    #[test]
    fn the_models_keep_their_efforts_from_least_to_most() {
        let settings = initialized();
        let values: Vec<&str> = settings
            .listed()
            .iter()
            .map(|model| model.value.as_str())
            .collect();
        assert_eq!(values, ["default", "opus", "haiku"]);
        assert_eq!(
            settings.listed()[0].efforts,
            ["low", "medium", "high", "xhigh", "max"]
        );
        assert!(
            settings.listed()[2].efforts.is_empty(),
            "no effort when unsupported"
        );
    }

    #[test]
    fn the_event_names_the_model_effort_and_mode_in_force() {
        let mut settings = initialized();
        // Only the mode is known before get_settings answers.
        let event = settings.event().expect("event");
        assert_eq!(event["configOptions"].as_array().map(Vec::len), Some(1));
        assert_eq!(event["configOptions"][0]["id"], MODE);

        settings.applied(
            &json!({ "applied": { "model": "claude-opus-5-5", "effort": "xhigh" },
            "effective": { "env": { "TOKEN": "secret" } } }),
        );
        let event = settings.event().expect("event");
        let text = event.to_string();
        assert!(
            !text.contains("secret") && !text.contains("example.com"),
            "{text}"
        );
        let options = event["configOptions"].as_array().expect("settings");
        assert_eq!(options[0]["category"], "model");
        // Two values resolve to Opus; the first listed is in force.
        assert_eq!(options[0]["currentValue"], "default");
        assert_eq!(
            options[0]["options"][0],
            json!({ "value": "default", "name": "Default (recommended)",
                "description": "Opus for everyday work" })
        );
        assert_eq!(options[1]["category"], "thoughtLevel");
        assert_eq!(options[1]["currentValue"], "xhigh");
        assert_eq!(
            options[1]["options"][3],
            json!({ "value": "xhigh", "name": "Extra high" })
        );
        assert_eq!(options[2]["currentValue"], "default");
        assert_eq!(options[2]["options"].as_array().map(Vec::len), Some(6));
        assert_eq!(
            options[2]["options"][3],
            json!({ "value": "auto", "name": "Auto",
                "description": "A safety check approves routine actions and asks about risky ones" })
        );

        // The user's pick names the model when several resolve to it.
        settings.chose_model("opus");
        let event = settings.event().expect("event");
        assert_eq!(event["configOptions"][0]["currentValue"], "opus");
        // Opus does not list xhigh, so no effort is offered with it.
        assert_eq!(event["configOptions"][1]["id"], MODE);
        assert!(settings.offers(EFFORT, "high"));
        assert!(!settings.offers(EFFORT, "xhigh"));
    }

    #[test]
    fn values_in_force_but_not_offered_are_shown_and_can_be_left() {
        let mut settings = initialized();
        settings.applied(&json!({ "applied": { "model": "claude-custom-1", "effort": "low" } }));
        settings.moved_to("later");
        settings.named = true;
        let event = settings.event().expect("event");
        let options = event["configOptions"].as_array().expect("settings");
        assert_eq!(options.len(), 2, "no effort for an unlisted model");
        assert_eq!(options[0]["currentValue"], "claude-custom-1");
        assert_eq!(
            options[0]["options"][0],
            json!({ "value": "claude-custom-1", "name": "claude-custom-1" })
        );
        assert_eq!(options[1]["currentValue"], "later");
        assert_eq!(
            options[1]["options"][0],
            json!({ "value": "later", "name": "later" })
        );
        assert_eq!(options[1]["options"].as_array().map(Vec::len), Some(7));
        assert_eq!(options[1]["options"][6]["access"], "full");
        assert!(settings.offers(MODE, "plan"));
        assert!(settings.offers(MODE, "auto"));
        assert!(settings.offers(MODE, "dontAsk"));
        assert!(!settings.offers(MODEL, "claude-custom-1"));
        assert!(!settings.offers("other", "x"));

        // Once left, a mode Lithe does not offer is gone.
        settings.moved_to("default");
        assert!(!settings.offers(MODE, "later"));
        assert!(settings.offers(MODE, BYPASS));
        assert_eq!(Settings::default().event(), None);
    }
}
