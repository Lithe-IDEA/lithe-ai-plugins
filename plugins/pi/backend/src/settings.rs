//! The session settings Pi lets the user change: the model and the
//! thinking level. Both are read from the RPC answers and reported as Lithe
//! `configOptions`; a pick becomes `set_model` or `set_thinking_level`.

use std::collections::HashSet;

use serde_json::{json, Value};

/// Longest list of models one setting offers (the contract's limit).
const MAX_MODELS: usize = 128;
/// Thinking levels, from least to most, as Pi names them.
pub(crate) const LEVELS: [&str; 7] = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];

/// One model the picker offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    /// The value the host reports back: provider and ID, made unique.
    pub value: String,
    pub provider: String,
    pub id: String,
    pub name: String,
}

/// The value of a model in a `configOptions` setting. It is opaque to the
/// host; an ID may itself contain slashes, so a `::` separates the two.
pub fn model_value(provider: &str, id: &str) -> String {
    format!("{provider}::{id}")
}

/// The models of a `get_available_models` answer, with the session's current
/// model added when Pi does not list it (a hidden model, for example).
pub fn choices(models: &Value, state: &Value) -> Vec<Choice> {
    let mut choices: Vec<Choice> = Vec::new();
    let mut values: HashSet<String> = HashSet::new();
    let mut names: HashSet<String> = HashSet::new();
    let listed = models.as_array().map(Vec::as_slice).unwrap_or(&[]);
    for model in listed {
        let Some(id) = model["id"].as_str().filter(|id| !id.is_empty()) else {
            continue;
        };
        let provider = model["provider"].as_str().unwrap_or("unknown");
        let value = model_value(provider, id);
        if !values.insert(value.clone()) {
            continue;
        }
        let mut name = model["name"]
            .as_str()
            .filter(|name| !name.trim().is_empty())
            .unwrap_or(id)
            .to_string();
        if !names.insert(name.clone()) {
            name = format!("{name} · {provider}");
        }
        if !names.insert(name.clone()) {
            name = format!("{name} ({provider}/{id})");
        }
        choices.push(Choice {
            value,
            provider: provider.to_string(),
            id: id.to_string(),
            name,
        });
        if choices.len() >= MAX_MODELS {
            break;
        }
    }
    // The model the session runs may be hidden from the list; it stays
    // selectable so the picker shows what is in effect.
    if let Some(current) = current_model(state) {
        let value = model_value(&current.0, &current.1);
        if !values.contains(&value) && choices.len() < MAX_MODELS {
            let name = state["model"]["name"]
                .as_str()
                .filter(|name| !name.trim().is_empty())
                .unwrap_or(&current.1)
                .to_string();
            choices.insert(
                0,
                Choice {
                    value,
                    provider: current.0,
                    id: current.1,
                    name,
                },
            );
        }
    }
    choices
}

/// `(provider, id)` of the session's current model.
pub fn current_model(state: &Value) -> Option<(String, String)> {
    let id = state["model"]["id"].as_str().filter(|id| !id.is_empty())?;
    let provider = state["model"]["provider"]
        .as_str()
        .filter(|provider| !provider.is_empty())
        .unwrap_or("unknown");
    Some((provider.to_string(), id.to_string()))
}

/// The model choice a setting value names.
pub fn find<'a>(choices: &'a [Choice], value: &str) -> Option<&'a Choice> {
    choices.iter().find(|choice| choice.value == value)
}

/// The thinking levels Pi offers, in its order, without duplicates; the
/// current level is kept when the list omits it.
pub fn levels(answer: &Value, state: &Value) -> Vec<String> {
    let mut levels: Vec<String> = Vec::new();
    for level in answer.as_array().map(Vec::as_slice).unwrap_or(&[]) {
        let Some(level) = level.as_str().filter(|level| !level.is_empty()) else {
            continue;
        };
        if !levels.iter().any(|known| known == level) {
            levels.push(level.to_string());
        }
    }
    if levels.is_empty() {
        if let Some(current) = state["thinkingLevel"]
            .as_str()
            .filter(|level| !level.is_empty())
        {
            levels.push(current.to_string());
        }
    } else if let Some(current) = state["thinkingLevel"].as_str() {
        if !levels.iter().any(|level| level == current) {
            levels.insert(0, current.to_string());
        }
    }
    levels
}

/// The name of a thinking level in the picker.
pub fn level_name(level: &str) -> String {
    match level {
        "off" => "Off".into(),
        "minimal" => "Minimal".into(),
        "low" => "Low".into(),
        "medium" => "Medium".into(),
        "high" => "High".into(),
        "xhigh" => "Extra High".into(),
        "max" => "Max".into(),
        other => other.to_string(),
    }
}

/// The `configOptions` event for `state`, `models` and `levels`, or
/// `None` before `get_state` answered.
pub fn config_options(
    state: Option<&Value>,
    models: &Value,
    levels_answer: &Value,
) -> Option<Value> {
    let state = state?;
    let choices = choices(models, state);
    let mut options = Vec::new();
    if !choices.is_empty() {
        let current = current_model(state)
            .map(|(provider, id)| model_value(&provider, &id))
            .filter(|value| choices.iter().any(|choice| &choice.value == value))
            .unwrap_or_else(|| choices[0].value.clone());
        options.push(json!({
            "id": "model",
            "name": "Model",
            "category": "model",
            "currentValue": current,
            "options": choices.iter().map(|choice| json!({
                "value": choice.value,
                "name": choice.name,
                "description": choice.provider,
            })).collect::<Vec<_>>(),
        }));
    }
    let levels = levels(levels_answer, state);
    if !levels.is_empty() {
        let current = state["thinkingLevel"]
            .as_str()
            .filter(|level| levels.iter().any(|known| known == level))
            .unwrap_or(&levels[0])
            .to_string();
        options.push(json!({
            "id": "thinking",
            "name": "Thinking",
            "category": "thoughtLevel",
            "currentValue": current,
            "options": levels.iter().map(|level| json!({
                "value": level,
                "name": level_name(level),
            })).collect::<Vec<_>>(),
        }));
    }
    (!options.is_empty()).then(|| json!({ "kind": "configOptions", "configOptions": options }))
}

/// Whether `level` is one Pi accepts.
pub fn known_level(level: &str) -> bool {
    LEVELS.contains(&level)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(model: &str, provider: &str, thinking: &str) -> Value {
        json!({ "model": { "id": model, "provider": provider }, "thinkingLevel": thinking })
    }

    #[test]
    fn the_current_model_is_first_and_hidden_ones_stay() {
        let answer = json!({ "models": [
            { "id": "a", "provider": "p", "name": "A" },
            { "id": "b", "provider": "p", "name": "B" },
            { "id": "a", "provider": "p", "name": "A again" }
        ]});
        let listed = choices(&answer["models"], &state("b", "p", "off"));
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].value, "p::a");
        let hidden = choices(&answer["models"], &state("z", "q", "off"));
        assert_eq!(hidden[0].value, "q::z");
        assert_eq!(hidden[0].name, "z");
        let value = model_value("q", "z");
        assert_eq!(
            find(&hidden, &value).map(|choice| choice.id.as_str()),
            Some("z")
        );
    }

    #[test]
    fn options_name_the_model_and_its_levels() {
        let state = state("b", "p", "medium");
        let models = json!({ "models": [
            { "id": "a", "provider": "p", "name": "A" },
            { "id": "b", "provider": "p", "name": "B" }
        ]});
        let levels = json!(["off", "low", "medium", "high"]);
        let event = config_options(Some(&state), &models["models"], &levels).expect("options");
        assert_eq!(event["configOptions"][0]["currentValue"], "p::b");
        assert_eq!(event["configOptions"][1]["category"], "thoughtLevel");
        assert_eq!(event["configOptions"][1]["currentValue"], "medium");
        assert_eq!(event["configOptions"][1]["options"][3]["name"], "High");
        assert!(config_options(None, &models, &levels).is_none());
    }

    #[test]
    fn an_unlisted_current_level_is_kept() {
        let state = state("a", "p", "xhigh");
        let levels = levels(&json!(["off", "high"]), &state);
        assert_eq!(levels, ["xhigh", "off", "high"]);
        assert!(known_level("xhigh"));
        assert!(!known_level("ultra"));
    }
}
