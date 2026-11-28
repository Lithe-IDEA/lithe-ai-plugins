//! The session settings the user may change: the model and the reasoning
//! effort, as Lithe's `configOptions`.
//!
//! Codex lists its models with `model/list`, page by page; a hidden model is
//! skipped. Each model names the reasoning efforts it supports and its
//! default one. A choice goes with the next `turn/start`, whose `model` and
//! `effort` hold for that turn and the ones after it, so a model picked
//! while a turn runs takes effect with the next prompt.

use serde_json::{json, Value};

use crate::text::label;

/// The model setting's ID.
pub const MODEL: &str = "model";
/// The reasoning effort setting's ID.
pub const EFFORT: &str = "effort";
/// Values of one setting (contract limit).
const MAX_VALUES: usize = 128;
/// Longest ID, name or description (contract limit).
const MAX_LABEL: usize = 1024;
/// Pages of `model/list` read; the models listed by then are offered.
pub const MAX_PAGES: usize = 8;
/// Codex's efforts from least to most; an effort it adds later is listed
/// after them, in Codex's order.
const EFFORT_ORDER: &[&str] = &["none", "minimal", "low", "medium", "high", "xhigh", "max"];

/// A reasoning effort a model supports.
#[derive(Debug, Clone, PartialEq)]
pub struct Effort {
    pub value: String,
    pub description: Option<String>,
}

/// A model Codex offers.
#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    /// What `turn/start` takes as `model`.
    pub value: String,
    pub name: String,
    pub description: Option<String>,
    /// Codex picks it when the user configured no model.
    pub default: bool,
    pub default_effort: Option<String>,
    /// From least to most.
    pub efforts: Vec<Effort>,
}

/// An ID or value Core accepts: 1 to 1 KiB on one line, kept as Codex wrote
/// it, since Codex is sent it back.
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

/// The name shown for an effort.
fn effort_name(effort: &str) -> String {
    match effort {
        "none" => "None",
        "minimal" => "Minimal",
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
    if item["hidden"] == true {
        return None;
    }
    let slug = value(item["model"].as_str()).or_else(|| value(item["id"].as_str()))?;
    let mut efforts: Vec<Effort> = Vec::new();
    for effort in item["supportedReasoningEfforts"]
        .as_array()
        .into_iter()
        .flatten()
    {
        let Some(name) = value(effort["reasoningEffort"].as_str()) else {
            continue;
        };
        if efforts.iter().any(|known| known.value == name) {
            continue;
        }
        efforts.push(Effort {
            value: name,
            description: effort["description"]
                .as_str()
                .and_then(|text| label(text, MAX_LABEL)),
        });
    }
    efforts.sort_by_key(|effort| rank(&effort.value));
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
        default: item["isDefault"] == true,
        default_effort: value(item["defaultReasoningEffort"].as_str()),
        efforts,
    })
}

/// The models of one `model/list` answer and the cursor of the next page.
pub fn page(result: &Value) -> (Vec<Model>, Option<String>) {
    let models = result["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(model)
        .collect();
    (models, value(result["nextCursor"].as_str()))
}

/// Adds a page's models to `models`, skipping ones already listed; at most
/// [`MAX_VALUES`] are kept.
pub fn extend(models: &mut Vec<Model>, page: Vec<Model>) {
    for model in page {
        if models.len() >= MAX_VALUES {
            return;
        }
        if !models.iter().any(|known| known.value == model.value) {
            models.push(model);
        }
    }
}

/// The model the thread uses: the one Codex named, else its default.
pub fn current_model<'a>(models: &'a [Model], model: Option<&'a str>) -> Option<&'a str> {
    model.or_else(|| {
        models
            .iter()
            .find(|model| model.default)
            .or(models.first())
            .map(|model| model.value.as_str())
    })
}

/// The effort to use with `model`: `effort` when the model supports it,
/// else the model's default, else its first. `None` when the model lists
/// no efforts.
pub fn effort_for(models: &[Model], model: &str, effort: Option<&str>) -> Option<String> {
    let model = models.iter().find(|known| known.value == model)?;
    let supported = |value: &str| model.efforts.iter().any(|known| known.value == value);
    effort
        .filter(|effort| supported(effort))
        .or(model
            .default_effort
            .as_deref()
            .filter(|effort| supported(effort)))
        .or(model.efforts.first().map(|effort| effort.value.as_str()))
        .map(str::to_string)
}

fn described(mut entry: Value, description: &Option<String>) -> Value {
    if let Some(description) = description {
        entry["description"] = description.as_str().into();
    }
    entry
}

/// The `configOptions` event for the thread's `model` and `effort`, or
/// `None` while no model is known. A model Codex uses but does not list,
/// such as a hidden one, is offered first so the current value is one of
/// the values; its efforts are unknown, so no effort is offered with it.
pub fn options(models: &[Model], model: Option<&str>, effort: Option<&str>) -> Option<Value> {
    let current = current_model(models, model).filter(|current| value(Some(current)).is_some())?;
    let mut values: Vec<Value> = Vec::new();
    if !models.iter().any(|known| known.value == current) {
        values.push(json!({ "value": current, "name": current }));
    }
    for known in models.iter().take(MAX_VALUES - values.len()) {
        values.push(described(
            json!({ "value": known.value, "name": known.name }),
            &known.description,
        ));
    }
    let mut settings = vec![json!({
        "id": MODEL,
        "name": "Model",
        "category": "model",
        "currentValue": current,
        "options": values,
    })];
    if let (Some(listed), Some(chosen)) = (
        models.iter().find(|known| known.value == current),
        effort_for(models, current, effort),
    ) {
        let efforts: Vec<Value> = listed
            .efforts
            .iter()
            .map(|known| {
                described(
                    json!({ "value": known.value, "name": effort_name(&known.value) }),
                    &known.description,
                )
            })
            .collect();
        settings.push(json!({
            "id": EFFORT,
            "name": "Reasoning effort",
            "category": "thoughtLevel",
            "currentValue": chosen,
            "options": efforts,
        }));
    }
    Some(json!({ "kind": "configOptions", "configOptions": settings }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listed() -> Vec<Model> {
        let (models, next) = page(&json!({
            "data": [
                { "id": "gpt-5.5", "model": "gpt-5.5", "displayName": "GPT-5.5",
                  "description": "Frontier model", "isDefault": true, "hidden": false,
                  "defaultReasoningEffort": "medium",
                  "supportedReasoningEfforts": [
                      { "reasoningEffort": "xhigh", "description": "Hardest problems" },
                      { "reasoningEffort": "low", "description": "Fast" },
                      { "reasoningEffort": "medium", "description": "Balanced" },
                      { "reasoningEffort": "high", "description": "Thorough" },
                      { "reasoningEffort": "low", "description": "Again" }
                  ] },
                { "id": "mini", "model": "gpt-5.5-mini", "displayName": "GPT-5.5 mini",
                  "isDefault": false, "hidden": false, "defaultReasoningEffort": "low",
                  "supportedReasoningEfforts": [{ "reasoningEffort": "low", "description": "Fast" }] },
                { "id": "secret", "model": "secret", "displayName": "Secret", "hidden": true },
                { "id": "bad\nline", "displayName": "Bad" }
            ],
            "nextCursor": "page-2"
        }));
        assert_eq!(next.as_deref(), Some("page-2"));
        models
    }

    #[test]
    fn a_page_keeps_visible_models_with_efforts_from_least_to_most() {
        let models = listed();
        let slugs: Vec<&str> = models.iter().map(|model| model.value.as_str()).collect();
        assert_eq!(slugs, ["gpt-5.5", "gpt-5.5-mini"]);
        let efforts: Vec<&str> = models[0]
            .efforts
            .iter()
            .map(|effort| effort.value.as_str())
            .collect();
        assert_eq!(efforts, ["low", "medium", "high", "xhigh"]);

        let mut all = models.clone();
        extend(&mut all, models);
        assert_eq!(all.len(), 2, "a model listed twice is kept once");
    }

    #[test]
    fn the_options_name_the_model_and_its_efforts() {
        let models = listed();
        let event = options(&models, Some("gpt-5.5"), Some("high")).expect("options");
        assert_eq!(event["kind"], "configOptions");
        let settings = event["configOptions"].as_array().expect("settings");
        assert_eq!(settings[0]["id"], MODEL);
        assert_eq!(settings[0]["category"], "model");
        assert_eq!(settings[0]["currentValue"], "gpt-5.5");
        assert_eq!(
            settings[0]["options"][0],
            json!({ "value": "gpt-5.5", "name": "GPT-5.5", "description": "Frontier model" })
        );
        assert_eq!(settings[1]["id"], EFFORT);
        assert_eq!(settings[1]["category"], "thoughtLevel");
        assert_eq!(settings[1]["currentValue"], "high");
        assert_eq!(
            settings[1]["options"][3],
            json!({ "value": "xhigh", "name": "Extra high", "description": "Hardest problems" })
        );
    }

    #[test]
    fn an_unknown_effort_falls_back_and_an_unlisted_model_has_no_efforts() {
        let models = listed();
        // No model named: Codex's default; no effort named: the default effort.
        let event = options(&models, None, None).expect("options");
        assert_eq!(event["configOptions"][0]["currentValue"], "gpt-5.5");
        assert_eq!(event["configOptions"][1]["currentValue"], "medium");
        // The mini model does not support high: its default instead.
        assert_eq!(
            effort_for(&models, "gpt-5.5-mini", Some("high")).as_deref(),
            Some("low")
        );

        let event = options(&models, Some("secret"), Some("high")).expect("options");
        let settings = event["configOptions"].as_array().expect("settings");
        assert_eq!(settings.len(), 1);
        assert_eq!(
            settings[0]["options"][0],
            json!({ "value": "secret", "name": "secret" })
        );
        assert_eq!(settings[0]["options"].as_array().map(Vec::len), Some(3));

        assert_eq!(options(&[], None, None), None);
    }
}
