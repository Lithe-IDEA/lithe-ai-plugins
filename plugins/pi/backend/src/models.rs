//! The models and thinking levels Pi offers, for `pi.providers.read` to list
//! and `pi.providers.edit` to set.
//!
//! As Pi 1.8.0 (`@earendil-works/pi-coding-agent`) documents and runs them:
//! its `docs/models.md`, `docs/models-configuration.md` and
//! `docs/settings.md`, and `core/provider-composer.js`,
//! `core/model-resolver.js`, `core/agent-session.js` and pi-ai's
//! `models.js` (`getSupportedThinkingLevels`, `clampThinkingLevel`).
//!
//! **Models.** Pi's `/model` offers the models of every provider whose
//! credentials resolve: the built-in catalog shipped inside Pi (refreshed
//! from pi.dev into `models-store.json`), the providers of `models.json`, and
//! providers that extensions register. Whether a provider's credentials
//! resolve is in `auth.json`, environment variables and logins, which a
//! plugin never reads, and the built-in catalog is in Pi's installation,
//! which the backend is not given. So the models of a built-in provider
//! cannot be listed completely, and a partial list would keep the user from
//! setting the others (Core refuses a model the plugin does not list).
//!
//! The list is given only where it is Pi's whole list: when the provider in
//! use, `defaultProvider` of `settings.json`, is a custom provider of
//! `models.json`, Pi has exactly its `models` for it. Otherwise the list is
//! empty and Core does not restrict the model set. A custom provider is one
//! whose ID is none of Pi's built-in providers ([`BUILT_IN`]) and that has
//! no `oauth` login, whose models come from the login's gateway. Like Pi, a
//! later `models` entry of an ID replaces the earlier one where it stands,
//! `modelOverrides` of the provider apply on top, and a provider one of
//! whose models has no `api` or `baseUrl` (at model or provider level), or a
//! size that is not positive, is refused whole, so nothing is listed for it.
//! Models are listed by the ID `defaultModel` takes, with their name, the
//! levels they take and their context window (Pi's 128000 when not given);
//! their provider is the one in use. Pi keeps no model description.
//!
//! **Thinking levels.** Pi offers `off`, `minimal`, `low`, `medium`, `high`,
//! `xhigh` and `max`. A model without `reasoning` takes none: Pi runs it
//! with thinking off. A reasoning model takes `off` to `high`, except a
//! level its `thinkingLevelMap` maps to `null`, and `xhigh` and `max` only
//! when the map gives them a value. With no level set Pi uses `medium`,
//! moved to the nearest level the model takes, higher ones first.
//!
//! The level Pi starts the model in use with is
//! `modelThinkingLevels["<provider>/<model>"]` of `settings.json`, else
//! `defaultThinkingLevel`, else `medium`; each is the stored value, which
//! Pi fits to each model it runs. A change writes the setting that decides
//! for the model: its own `modelThinkingLevels` entry when it has one, else
//! `defaultThinkingLevel`, the setting Pi's `/thinking` saves. Pi has no
//! speed setting, so no speed is offered.
//!
//! **Model menu.** Pi's nearest thing to a menu is `enabledModels`, the
//! patterns (globs, fuzzy names, `:<level>` suffixes) of `/scoped-models`
//! that pick the startup model and the Ctrl+P cycle and fill the "scoped"
//! view of `/model`, for every provider. It is not a list of the models
//! Lithe lists, and writing one would replace the user's patterns for models
//! Lithe does not list, so `setModelMenu` is not declared.

use serde_json::{json, Map, Value};

use crate::configuration::SETTINGS;
use crate::providers::model_name;
use crate::settings::{known_level, level_name, LEVELS};

/// Pi 1.8.0's built-in providers: `builtinProviders()` of pi-ai's
/// `providers/all.js`, and `llama.cpp`, which its built-in llama extension
/// registers. The README says how to list them for a newer Pi.
pub const BUILT_IN: [&str; 44] = [
    "amazon-bedrock",
    "ant-ling",
    "anthropic",
    "azure",
    "baseten",
    "cerebras",
    "cloudflare-ai-gateway",
    "cloudflare-workers-ai",
    "deepseek",
    "fireworks",
    "github-copilot",
    "google",
    "google-vertex",
    "groq",
    "huggingface",
    "kimi-coding",
    "llama.cpp",
    "meta",
    "minimax",
    "minimax-cn",
    "mistral",
    "moonshotai",
    "moonshotai-cn",
    "nvidia",
    "openai",
    "openai-codex",
    "opencode",
    "opencode-go",
    "openrouter",
    "qwen-token-plan",
    "qwen-token-plan-cn",
    "qwen-token-plan-individual",
    "qwen-token-plan-individual-cn",
    "radius",
    "together",
    "typesafe",
    "vercel-ai-gateway",
    "xai",
    "xiaomi",
    "xiaomi-token-plan-ams",
    "xiaomi-token-plan-cn",
    "xiaomi-token-plan-sgp",
    "zai",
    "zai-coding-cn",
];

/// The level Pi uses when none is set (`DEFAULT_THINKING_LEVEL`).
const DEFAULT_LEVEL: &str = "medium";
/// A model's context window when `models.json` gives none.
const DEFAULT_CONTEXT_WINDOW: u64 = 128_000;
/// The settings that hold the level: the global one and the one per model.
const GLOBAL_LEVEL: &str = "defaultThinkingLevel";
const MODEL_LEVELS: &str = "modelThinkingLevels";
// Core's limits on the answer.
const MAX_MODELS: usize = 512;
const MAX_CONTEXT_WINDOW: u64 = 1_000_000_000;

/// The thinking levels Pi offers, lowest first, as the answer's `efforts`.
pub fn efforts() -> Vec<Value> {
    LEVELS
        .iter()
        .map(|id| json!({ "id": id, "name": level_name(id) }))
        .collect()
}

/// The levels a model takes, lowest first: none without `reasoning`.
fn takes(reasoning: bool, map: &Map<String, Value>) -> Vec<&'static str> {
    if !reasoning {
        return Vec::new();
    }
    LEVELS
        .iter()
        .copied()
        .filter(|level| match map.get(*level) {
            Some(Value::Null) => false,
            mapped if matches!(*level, "xhigh" | "max") => mapped.is_some(),
            _ => true,
        })
        .collect()
}

/// `level` fitted to the levels a model takes, as Pi's
/// `clampThinkingLevel`: the level itself, else the nearest higher one,
/// else the nearest lower one.
fn clamp(takes: &[&'static str], level: &str) -> Option<&'static str> {
    let Some(index) = LEVELS.iter().position(|known| *known == level) else {
        return takes.first().copied();
    };
    LEVELS[index..]
        .iter()
        .chain(LEVELS[..index].iter().rev())
        .find(|level| takes.contains(level))
        .copied()
}

/// A positive whole number of tokens within Core's bound.
fn tokens(value: Option<&Value>) -> Option<u64> {
    let value = value?;
    value
        .as_u64()
        .or_else(|| {
            value
                .as_f64()
                .filter(|tokens| tokens.fract() == 0.0 && *tokens >= 1.0)
                .map(|tokens| tokens as u64)
        })
        .filter(|tokens| (1..=MAX_CONTEXT_WINDOW).contains(tokens))
}

/// Whether the entry's `contextWindow` and `maxTokens`, where given, are
/// positive numbers; Pi refuses `models.json` otherwise.
fn sizes_ok(entry: &Map<String, Value>) -> bool {
    ["contextWindow", "maxTokens"].iter().all(|key| {
        entry
            .get(*key)
            .is_none_or(|size| size.as_f64().is_some_and(|size| size > 0.0))
    })
}

/// A text field of an entry, or `None` when it is absent, `null` or empty.
fn text<'a>(entry: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    entry
        .get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
}

/// One listed model: a `models` entry of the provider with its
/// `modelOverrides` entry applied.
fn listed_model(
    provider: &str,
    id: &str,
    definition: &Map<String, Value>,
    over: Option<&Map<String, Value>>,
) -> Value {
    let field = |key: &str| {
        over.and_then(|over| over.get(key))
            .filter(|value| !value.is_null())
            .or_else(|| definition.get(key).filter(|value| !value.is_null()))
    };
    let mut model = Map::new();
    model.insert("id".into(), id.into());
    if let Some(name) = field("name")
        .and_then(Value::as_str)
        .filter(|name| model_name(name))
    {
        model.insert("name".into(), name.into());
    }
    model.insert("provider".into(), provider.into());
    let reasoning = field("reasoning").and_then(Value::as_bool) == Some(true);
    let mut map = definition
        .get("thinkingLevelMap")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    if let Some(over) = over
        .and_then(|over| over.get("thinkingLevelMap"))
        .and_then(Value::as_object)
    {
        map.extend(over.clone());
    }
    let takes = takes(reasoning, &map);
    if !takes.is_empty() {
        model.insert("efforts".into(), json!(takes));
        if let Some(default) = clamp(&takes, DEFAULT_LEVEL) {
            model.insert("defaultEffort".into(), default.into());
        }
    }
    let window = match field("contextWindow") {
        Some(value) => tokens(Some(value)),
        None => Some(DEFAULT_CONTEXT_WINDOW),
    };
    if let Some(window) = window {
        model.insert("contextWindow".into(), window.into());
    }
    Value::Object(model)
}

/// The models Pi has for `provider` when it is a custom provider of
/// `models.json` (`file`, the whole file); empty otherwise.
pub fn listed(file: &Map<String, Value>, provider: &str) -> Vec<Value> {
    if BUILT_IN.contains(&provider) {
        return Vec::new();
    }
    let Some(entry) = file
        .get("providers")
        .and_then(Value::as_object)
        .and_then(|providers| providers.get(provider))
        .and_then(Value::as_object)
    else {
        return Vec::new();
    };
    if entry.get("oauth").is_some_and(|oauth| !oauth.is_null()) {
        return Vec::new();
    }
    let Some(definitions) = entry.get("models").and_then(Value::as_array) else {
        return Vec::new();
    };
    let overrides = entry.get("modelOverrides").and_then(Value::as_object);
    // In the order Pi keeps them: a later entry of an ID replaces the earlier
    // one where it stands. A model Pi would refuse refuses the provider.
    let mut models: Vec<(&str, &Map<String, Value>)> = Vec::new();
    for definition in definitions {
        let Some(definition) = definition.as_object() else {
            return Vec::new();
        };
        let Some(id) = text(definition, "id") else {
            return Vec::new();
        };
        if text(definition, "api")
            .or_else(|| text(entry, "api"))
            .is_none()
            || text(definition, "baseUrl")
                .or_else(|| text(entry, "baseUrl"))
                .is_none()
            || !sizes_ok(definition)
        {
            return Vec::new();
        }
        match models.iter_mut().find(|(known, _)| *known == id) {
            Some(slot) => slot.1 = definition,
            None => models.push((id, definition)),
        }
    }
    if overrides.is_some_and(|overrides| {
        overrides
            .values()
            .any(|over| over.as_object().is_some_and(|over| !sizes_ok(over)))
    }) {
        return Vec::new();
    }
    models
        .into_iter()
        .filter(|(id, _)| model_name(id))
        .take(MAX_MODELS)
        .map(|(id, definition)| {
            let over = overrides
                .and_then(|overrides| overrides.get(id))
                .and_then(Value::as_object);
            listed_model(provider, id, definition, over)
        })
        .collect()
}

/// `<provider>/<model>`, the key of `modelThinkingLevels`, for the provider
/// in use and `model`, or the model in use when `model` is `None`.
fn model_key(settings: &Map<String, Value>, model: Option<&str>) -> Option<String> {
    let provider = text(settings, "defaultProvider")?;
    let model = model.or_else(|| text(settings, "defaultModel"))?;
    Some(format!("{provider}/{model}"))
}

/// The setting that decides the level of `model` (the model in use when
/// `None`): its `modelThinkingLevels` entry when it has one, else
/// `defaultThinkingLevel`; `None` when neither is set.
fn deciding<'a>(settings: &'a Map<String, Value>, model: Option<&str>) -> Option<&'a Value> {
    model_key(settings, model)
        .and_then(|key| {
            settings
                .get(MODEL_LEVELS)
                .and_then(Value::as_object)?
                .get(&key)
                .filter(|level| !level.is_null())
        })
        .or_else(|| settings.get(GLOBAL_LEVEL).filter(|level| !level.is_null()))
}

/// The level Pi starts the model in use with, as the answer's `effort`.
/// `listed` is the model in use when the plugin lists it. A stored value Pi
/// does not know is not reported; with none set, the default is the listed
/// model's, or Pi's `medium` for a model not listed, and nothing for a
/// listed model that takes no level.
pub fn effort(settings: &Map<String, Value>, listed: Option<&Value>) -> Option<Value> {
    match deciding(settings, None) {
        Some(level) => {
            let level = level.as_str().filter(|level| known_level(level))?;
            Some(json!({ "id": level, "source": { "layer": "user", "file": SETTINGS } }))
        }
        None => {
            let default = match listed {
                Some(model) => model["defaultEffort"].as_str()?,
                None => DEFAULT_LEVEL,
            };
            Some(json!({ "id": default, "source": { "layer": "default" } }))
        }
    }
}

/// Sets the level of `model` of the provider in use (the model in use when
/// `None`) in the setting that decides it; `true` when the file changed.
pub fn set_effort(settings: &mut Map<String, Value>, model: Option<&str>, level: &str) -> bool {
    let own = model_key(settings, model).filter(|key| {
        settings
            .get(MODEL_LEVELS)
            .and_then(Value::as_object)
            .and_then(|levels| levels.get(key))
            .is_some_and(|level| !level.is_null())
    });
    let slot = match own {
        Some(key) => settings
            .get_mut(MODEL_LEVELS)
            .and_then(Value::as_object_mut)
            .and_then(|levels| levels.get_mut(&key)),
        None => settings.get_mut(GLOBAL_LEVEL),
    };
    match slot {
        Some(slot) if slot.as_str() == Some(level) => false,
        Some(slot) => {
            *slot = level.into();
            true
        }
        None => {
            settings.insert(GLOBAL_LEVEL.into(), level.into());
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn object(value: Value) -> Map<String, Value> {
        value.as_object().expect("object").clone()
    }

    /// A `models.json` with synthetic providers.
    fn file() -> Map<String, Value> {
        object(json!({ "providers": {
            "lab": {
                "baseUrl": "https://lab.example.test/v1", "api": "openai-completions",
                "models": [
                    { "id": "plain" },
                    { "id": "thinker", "name": "Thinker", "reasoning": true,
                      "contextWindow": 200000 },
                    { "id": "mapped", "reasoning": true,
                      "thinkingLevelMap": { "minimal": null, "medium": null, "xhigh": "xhigh" } },
                    { "id": "plain", "name": "Plain again", "contextWindow": 32768 },
                    { "id": " padded" }
                ],
                "modelOverrides": {
                    "thinker": { "name": "Thinker Pro", "thinkingLevelMap": { "max": "max" } },
                    "plain": { "reasoning": true, "thinkingLevelMap": { "off": null } }
                }
            },
            "anthropic": { "baseUrl": "https://proxy.example.test/v1",
                "models": [{ "id": "extra", "api": "anthropic-messages" }] },
            "gateway": { "baseUrl": "https://gw.example.test", "oauth": "radius",
                "models": [{ "id": "g", "api": "openai-responses" }] },
            "broken": { "baseUrl": "https://b.example.test/v1",
                "models": [{ "id": "has-api", "api": "openai-completions" }, { "id": "no-api" }] },
            "endpointless": { "api": "openai-completions", "models": [{ "id": "e" }] },
            "permodel": { "models": [{ "id": "m", "api": "openai-completions",
                "baseUrl": "https://m.example.test/v1" }] }
        } }))
    }

    #[test]
    fn a_custom_provider_lists_its_models_as_pi_composes_them() {
        let models = listed(&file(), "lab");
        assert_eq!(
            models,
            vec![
                // The later entry of `plain` replaced the first where it
                // stood, and the override made it a reasoning model without
                // `off`.
                json!({ "id": "plain", "name": "Plain again", "provider": "lab",
                    "efforts": ["minimal", "low", "medium", "high"], "defaultEffort": "medium",
                    "contextWindow": 32768 }),
                json!({ "id": "thinker", "name": "Thinker Pro", "provider": "lab",
                    "efforts": ["off", "minimal", "low", "medium", "high", "max"],
                    "defaultEffort": "medium", "contextWindow": 200000 }),
                // `medium` is hidden: the default moves up to `high`.
                json!({ "id": "mapped", "provider": "lab",
                    "efforts": ["off", "low", "high", "xhigh"], "defaultEffort": "high",
                    "contextWindow": 128000 }),
            ]
        );
        // Endpoint and API may be given per model.
        assert_eq!(listed(&file(), "permodel").len(), 1);
    }

    #[test]
    fn nothing_is_listed_where_the_list_would_not_be_pis_whole_list() {
        // A built-in provider keeps its catalog beside the added model; a
        // login's gateway brings its own; Pi refuses a provider with a model
        // it cannot reach; an unknown or missing provider has none.
        for provider in ["anthropic", "gateway", "broken", "endpointless", "missing"] {
            assert_eq!(listed(&file(), provider), Vec::<Value>::new(), "{provider}");
        }
        let plain_provider =
            object(json!({ "providers": { "lab": { "baseUrl": "https://x.test" } } }));
        assert!(listed(&plain_provider, "lab").is_empty());
        assert!(listed(&Map::new(), "lab").is_empty());
    }

    #[test]
    fn a_model_without_reasoning_takes_no_level() {
        let file = |window: Value| {
            object(json!({ "providers": { "lab": {
                "baseUrl": "https://lab.example.test/v1", "api": "openai-completions",
                "models": [{ "id": "flat", "reasoning": false, "contextWindow": window }]
            } } }))
        };
        // No efforts, and no context window above Core's bound.
        assert_eq!(
            listed(&file(json!(2_000_000_000u64)), "lab"),
            vec![json!({ "id": "flat", "provider": "lab" })]
        );
        // Pi refuses a size that is not positive, here or in an override.
        assert!(listed(&file(json!(0)), "lab").is_empty());
        let mut refused = file(json!(8192));
        refused["providers"]["lab"]["modelOverrides"] = json!({ "flat": { "maxTokens": -1 } });
        assert!(listed(&refused, "lab").is_empty());
    }

    #[test]
    fn levels_fit_as_pi_clamps_them() {
        let all: Vec<&str> = LEVELS.to_vec();
        assert_eq!(clamp(&all, "xhigh"), Some("xhigh"));
        assert_eq!(clamp(&["off", "low", "high"], "medium"), Some("high"));
        assert_eq!(clamp(&["off", "low"], "medium"), Some("low"));
        assert_eq!(clamp(&["low", "high"], "unknown"), Some("low"));
        assert_eq!(clamp(&[], "medium"), None);
        assert_eq!(efforts().len(), 7);
        assert_eq!(efforts()[5], json!({ "id": "xhigh", "name": "Extra High" }));
    }

    #[test]
    fn the_level_in_use_is_the_models_own_then_the_global_then_the_default() {
        let user = |id: &str| json!({ "id": id, "source": { "layer": "user", "file": SETTINGS } });
        let settings = object(json!({ "defaultProvider": "lab", "defaultModel": "thinker",
            "defaultThinkingLevel": "low",
            "modelThinkingLevels": { "lab/thinker": "xhigh", "lab/other": "off" } }));
        assert_eq!(effort(&settings, None), Some(user("xhigh")));
        let settings = object(json!({ "defaultProvider": "lab", "defaultModel": "plain",
            "defaultThinkingLevel": "low", "modelThinkingLevels": { "lab/thinker": "xhigh" } }));
        assert_eq!(effort(&settings, None), Some(user("low")));
        // The stored value is reported as it is; Pi fits it to the model.
        let listed = listed(&file(), "lab");
        assert_eq!(effort(&settings, Some(&listed[2])), Some(user("low")));
        // Nothing set: the listed model's default, Pi's `medium` for one not
        // listed, nothing for a listed model that takes no level.
        let none = object(json!({ "defaultProvider": "lab", "defaultModel": "mapped" }));
        let default = |id: &str| json!({ "id": id, "source": { "layer": "default" } });
        assert_eq!(effort(&none, Some(&listed[2])), Some(default("high")));
        assert_eq!(effort(&none, None), Some(default("medium")));
        let flat = json!({ "id": "flat", "provider": "lab" });
        assert_eq!(effort(&none, Some(&flat)), None);
        // A value Pi does not know decides but is not reported.
        let unknown = object(json!({ "defaultThinkingLevel": "turbo" }));
        assert_eq!(effort(&unknown, None), None);
    }

    #[test]
    fn a_change_writes_the_setting_that_decides() {
        let mut settings = object(json!({ "defaultProvider": "lab", "defaultModel": "thinker",
            "modelThinkingLevels": { "lab/thinker": "high" }, "defaultThinkingLevel": "low" }));
        assert!(set_effort(&mut settings, None, "xhigh"));
        assert_eq!(settings["modelThinkingLevels"]["lab/thinker"], "xhigh");
        assert_eq!(settings["defaultThinkingLevel"], "low");
        assert!(!set_effort(&mut settings, None, "xhigh"));
        // Another model without an entry of its own: the global level.
        assert!(set_effort(&mut settings, Some("plain"), "minimal"));
        assert_eq!(settings["defaultThinkingLevel"], "minimal");
        assert_eq!(settings["modelThinkingLevels"]["lab/thinker"], "xhigh");
        // No provider in use: no model has an entry.
        let mut bare = object(json!({ "defaultModel": "thinker",
            "modelThinkingLevels": { "lab/thinker": "high" } }));
        assert!(set_effort(&mut bare, None, "max"));
        assert_eq!(bare["defaultThinkingLevel"], "max");
        assert!(!set_effort(&mut bare, None, "max"));
    }
}
