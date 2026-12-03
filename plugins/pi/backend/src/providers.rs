//! Pi's models, model providers, and the model and provider it uses, for
//! Lithe's AI management window.
//!
//! Pi keeps custom providers in `models.json` (`providers`, keyed by ID) and
//! the model and provider it uses in `settings.json` (`defaultModel`,
//! `defaultProvider`), both in the agent directory. A provider's key is
//! written in its `apiKey` field, which Pi reads three ways: the key itself,
//! `$NAME` or `${NAME}` for an environment variable, and `!command` for the
//! output of a command. Only the variable name is reported; a command is
//! never run and its output never read.
//!
//! Pi has no profiles and no on/off switch for a provider, so neither is
//! reported or changed. Built-in providers are not in `models.json`, so they
//! are not listed. Keys are write-only: a read reports only `keySet`, and
//! `auth.json`, where Pi keeps signed-in credentials, is never opened.

use std::fs;
use std::path::{Path, PathBuf};

use lithe_plugin_sdk::{FunctionError, PluginError};
use serde_json::{json, Map, Value};

use crate::configuration::{
    check_agent, declared_file, invalid_params, json_text, MAX_FILE, MODELS, SETTINGS,
};

pub const READ: &str = "pi.providers.read";
pub const EDIT: &str = "pi.providers.edit";

/// The changes the manifest declares; the tests check the manifest lists
/// exactly these.
#[cfg(test)]
pub const OPERATIONS: [&str; 5] = [
    "addProvider",
    "updateProvider",
    "removeProvider",
    "setModel",
    "setProvider",
];

/// Core's limits on the answer.
const MAX_PROVIDERS: usize = 64;
const MAX_NAMES: usize = 64;
/// Core's limits on a key and a model name.
const MAX_KEY: usize = 1024;
const MAX_MODEL: usize = 128;
/// Core's limit on an endpoint.
const MAX_URL: usize = 2048;

fn refusal(code: &str, message: &str) -> FunctionError {
    PluginError::new(code, message).into()
}

fn wrong_file() -> FunctionError {
    refusal(
        "pi.providers.wrongFile",
        "The change belongs to another file of Pi's configuration.",
    )
}

fn invalid_file() -> FunctionError {
    refusal(
        "pi.providers.invalidFile",
        "models.json or settings.json is not a JSON object Pi can read.",
    )
}

fn unreadable() -> FunctionError {
    refusal(
        "pi.providers.unreadableFile",
        "models.json or settings.json could not be read.",
    )
}

fn write_failed() -> FunctionError {
    refusal(
        "pi.providers.writeFailed",
        "The staged file could not be written.",
    )
}

fn invalid_change() -> FunctionError {
    refusal(
        "pi.providers.invalidChange",
        "The change does not name the fields its operation takes.",
    )
}

fn invalid_key() -> FunctionError {
    refusal(
        "pi.providers.invalidKey",
        "The key is empty, too long or holds a control character.",
    )
}

fn provider_exists() -> FunctionError {
    refusal(
        "pi.providers.providerExists",
        "models.json already configures a provider of this ID.",
    )
}

fn unknown_provider() -> FunctionError {
    refusal(
        "pi.providers.unknownProvider",
        "models.json configures no provider of this ID.",
    )
}

// ---------------------------------------------------------------------------
// Names and values, checked the way Core checks them.

/// A provider ID or header name: 1–128 bytes of ASCII letters, digits, `-`,
/// `_` and `.`.
fn identifier(name: &str) -> bool {
    (1..=128).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

/// A protocol name Pi takes as `api`: 1–64 bytes of ASCII letters, digits,
/// `-`, `_`, `.` and `+`.
fn api_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'+'))
}

/// An environment variable name: an ASCII letter or `_`, then ASCII letters,
/// digits and `_`, at most 128 bytes.
fn environment_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == b'_')
        && name.len() <= 128
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

/// A model name: 1–128 characters, no leading or trailing space, no control
/// character.
fn model_name(name: &str) -> bool {
    name.trim() == name
        && (1..=MAX_MODEL).contains(&name.chars().count())
        && !name.chars().any(char::is_control)
}

/// An endpoint Lithe may show and Pi may use: `http` or `https` with a host,
/// no credentials, query or fragment, no space or control character, at most
/// 2048 bytes. Anything else may carry a secret and is not reported.
fn endpoint(url: &str) -> bool {
    let Some(rest) = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
    else {
        return false;
    };
    let authority = rest.split('/').next().unwrap_or_default();
    url.len() <= MAX_URL
        && !authority.is_empty()
        && !authority.contains('@')
        && !url
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '?' || c == '#')
}

/// The variable a `$NAME` or `${NAME}` key names.
fn variable_reference(value: &str) -> Option<&str> {
    let name = value
        .strip_prefix("${")
        .and_then(|rest| rest.strip_suffix('}'))
        .or_else(|| value.strip_prefix('$'))?;
    environment_name(name).then_some(name)
}

/// What a stored `apiKey` says: the variable it names, and whether it holds a
/// key value. A command and an empty field hold no key value.
fn classify(value: &str) -> (Option<&str>, bool) {
    if value.is_empty() || value.starts_with('!') {
        return (None, false);
    }
    match variable_reference(value) {
        Some(name) => (Some(name), false),
        None => (None, true),
    }
}

// ---------------------------------------------------------------------------
// Files.

/// A declared file's contents as a JSON object: empty when it has no text,
/// refused when it is not an object.
fn object_text(text: &str) -> Result<Map<String, Value>, FunctionError> {
    if text.trim().is_empty() {
        return Ok(Map::new());
    }
    match serde_json::from_str::<Value>(text) {
        Ok(Value::Object(root)) => Ok(root),
        _ => Err(invalid_file()),
    }
}

/// A file's text, empty when it does not exist.
fn read_file(path: &Path) -> Result<String, FunctionError> {
    match fs::metadata(path) {
        Ok(metadata) if metadata.len() > MAX_FILE => return Err(unreadable()),
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(String::new()),
        Err(_) => return Err(unreadable()),
    }
    fs::read_to_string(path).map_err(|_| unreadable())
}

/// A declared file as a JSON object; `None` when Core did not pass the file.
fn object_of(params: &Value, id: &str) -> Result<Option<Map<String, Value>>, FunctionError> {
    let Some((path, exists)) = declared_file(params, id)? else {
        return Ok(None);
    };
    if !exists {
        return Ok(Some(Map::new()));
    }
    Ok(Some(object_text(&read_file(&path)?)?))
}

// ---------------------------------------------------------------------------
// Reading.

/// One provider in `models.json`. Its name is its ID: Pi shows the key.
fn provider_answer(id: &str, entry: &Map<String, Value>) -> Value {
    let mut provider = Map::new();
    provider.insert("id".into(), id.into());
    provider.insert("name".into(), id.into());
    if let Some(url) = entry
        .get("baseUrl")
        .and_then(Value::as_str)
        .filter(|url| endpoint(url))
    {
        provider.insert("baseUrl".into(), url.into());
    }
    if let Some(api) = entry
        .get("api")
        .and_then(Value::as_str)
        .filter(|api| api_name(api))
    {
        provider.insert("protocol".into(), api.into());
    }
    let stored = entry.get("apiKey").and_then(Value::as_str).unwrap_or("");
    let (variable, key_set) = classify(stored);
    if let Some(variable) = variable {
        provider.insert("keyVariable".into(), variable.into());
    }
    provider.insert("keySet".into(), key_set.into());
    let headers: Vec<Value> = entry
        .get("headers")
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(|headers| headers.keys())
        .filter(|name| identifier(name))
        .take(MAX_NAMES)
        .map(|name| Value::from(name.as_str()))
        .collect();
    if !headers.is_empty() {
        provider.insert("headerNames".into(), headers.into());
    }
    provider.insert("source".into(), json!({ "layer": "user", "file": MODELS }));
    Value::Object(provider)
}

/// Answers `{agentID, files}` with the providers in `models.json` and the
/// model and provider `settings.json` names.
pub fn read(params: &Value) -> Result<Value, FunctionError> {
    check_agent(params)?;
    let models = object_of(params, MODELS)?.unwrap_or_default();
    let settings = object_of(params, SETTINGS)?;

    let providers: Vec<Value> = models
        .get("providers")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter(|(id, entry)| identifier(id) && entry.is_object())
        .take(MAX_PROVIDERS)
        .filter_map(|(id, entry)| Some(provider_answer(id, entry.as_object()?)))
        .collect();

    let mut answer = Map::new();
    answer.insert("format".into(), "litheAgentProviders".into());
    answer.insert("version".into(), 0.into());
    answer.insert("providers".into(), providers.into());
    answer.insert("profiles".into(), json!([]));
    answer.insert("environmentNames".into(), json!([]));
    answer.insert(
        "targets".into(),
        json!({ "providers": MODELS, "model": SETTINGS, "provider": SETTINGS }),
    );
    if let Some(settings) = settings {
        if let Some(model) = settings
            .get("defaultModel")
            .and_then(Value::as_str)
            .filter(|model| model_name(model))
        {
            answer.insert(
                "model".into(),
                json!({ "id": model, "source": { "layer": "user", "file": SETTINGS } }),
            );
        }
        if let Some(id) = settings
            .get("defaultProvider")
            .and_then(Value::as_str)
            .filter(|id| identifier(id))
        {
            answer.insert(
                "provider".into(),
                json!({
                    "id": id,
                    "name": id,
                    "source": { "layer": "user", "file": SETTINGS },
                }),
            );
        }
    }
    Ok(Value::Object(answer))
}

// ---------------------------------------------------------------------------
// Changing.

/// Answers `{agentID, file, change}`: changes the staged copy of the file
/// the change belongs to, and reports whether it changed.
pub fn edit(params: &Value) -> Result<Value, FunctionError> {
    check_agent(params)?;
    let file = &params["file"];
    let (Some(id), Some(staging), Some(exists)) = (
        file["id"].as_str(),
        file["staging"].as_str(),
        file["exists"].as_bool(),
    ) else {
        return Err(invalid_params());
    };
    let staging = PathBuf::from(staging);
    if !staging.is_absolute() {
        return Err(invalid_params());
    }
    let change = &params["change"];
    let op = change["op"].as_str().ok_or_else(invalid_change)?;
    let target = match op {
        "addProvider" | "updateProvider" | "removeProvider" => MODELS,
        "setModel" | "setProvider" => SETTINGS,
        _ => return Err(invalid_change()),
    };
    if id != target {
        return Err(wrong_file());
    }
    let text = if exists {
        read_file(&staging)?
    } else {
        String::new()
    };
    let mut root = object_text(&text)?;
    let changed = match op {
        "addProvider" => add_provider(&mut root, change)?,
        "updateProvider" => update_provider(&mut root, change)?,
        "removeProvider" => remove_provider(&mut root, change)?,
        "setModel" => {
            let model = change["model"]
                .as_str()
                .filter(|model| model_name(model))
                .ok_or_else(invalid_change)?;
            set_text(&mut root, "defaultModel", model)
        }
        _ => {
            let provider = change["id"]
                .as_str()
                .filter(|id| identifier(id))
                .ok_or_else(invalid_change)?;
            set_text(&mut root, "defaultProvider", provider)
        }
    };
    if changed {
        fs::write(&staging, json_text(Value::Object(root), &text)).map_err(|_| write_failed())?;
    }
    Ok(json!({
        "format": "litheAgentProvidersEdit",
        "version": 0,
        "changed": changed,
    }))
}

/// Sets a top-level text value; `true` when it was different.
fn set_text(root: &mut Map<String, Value>, key: &str, value: &str) -> bool {
    if root.get(key).and_then(Value::as_str) == Some(value) {
        return false;
    }
    root.insert(key.to_string(), value.into());
    true
}

/// The `providers` object of `models.json`, created when the file has none.
fn providers_mut(root: &mut Map<String, Value>) -> Result<&mut Map<String, Value>, FunctionError> {
    root.entry("providers".to_string())
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(invalid_file)
}

/// The provider a change names: its ID and its fields.
fn provider_of(change: &Value) -> Result<(&str, &Map<String, Value>), FunctionError> {
    let provider = change["provider"].as_object().ok_or_else(invalid_change)?;
    let id = provider
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| identifier(id))
        .ok_or_else(invalid_change)?;
    Ok((id, provider))
}

/// The key a change gives, if any; it is 1–1024 bytes without control
/// characters.
fn key_of(change: &Value) -> Result<Option<&str>, FunctionError> {
    match change.get("key") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(key))
            if (1..=MAX_KEY).contains(&key.len()) && !key.chars().any(char::is_control) =>
        {
            Ok(Some(key.as_str()))
        }
        Some(_) => Err(invalid_key()),
    }
}

/// Sets `baseUrl` and `api` from the provider's fields; an absent field is
/// removed, as Core's change replaces the whole endpoint and protocol.
fn set_endpoint(
    entry: &mut Map<String, Value>,
    provider: &Map<String, Value>,
) -> Result<(), FunctionError> {
    match provider.get("baseUrl") {
        Some(Value::String(url)) if endpoint(url) => {
            entry.insert("baseUrl".into(), url.as_str().into());
        }
        Some(_) => return Err(invalid_change()),
        None => {
            entry.remove("baseUrl");
        }
    }
    match provider.get("protocol") {
        Some(Value::String(api)) if api_name(api) => {
            entry.insert("api".into(), api.as_str().into());
        }
        Some(_) => return Err(invalid_change()),
        None => {
            entry.remove("api");
        }
    }
    Ok(())
}

/// Sets the stored key. A key given is stored; `clearKey` removes it; else a
/// `keyVariable` is stored as `$NAME`; else a stored variable reference is
/// removed, and a stored key value is kept.
fn set_key(
    entry: &mut Map<String, Value>,
    change: &Value,
    provider: &Map<String, Value>,
) -> Result<(), FunctionError> {
    if let Some(key) = key_of(change)? {
        entry.insert("apiKey".into(), key.into());
        return Ok(());
    }
    if change["clearKey"] == Value::Bool(true) {
        entry.remove("apiKey");
        return Ok(());
    }
    match provider.get("keyVariable") {
        Some(Value::String(name)) if environment_name(name) => {
            entry.insert("apiKey".into(), format!("${name}").into());
        }
        Some(_) => return Err(invalid_change()),
        None => {
            let stored = entry.get("apiKey").and_then(Value::as_str).unwrap_or("");
            if variable_reference(stored).is_some() {
                entry.remove("apiKey");
            }
        }
    }
    Ok(())
}

/// Puts the provider's model first in its list, keeping the others; an
/// absent `model` leaves the list alone.
fn set_model(
    entry: &mut Map<String, Value>,
    provider: &Map<String, Value>,
) -> Result<(), FunctionError> {
    let Some(model) = provider.get("model") else {
        return Ok(());
    };
    let Some(model) = model.as_str().filter(|model| model_name(model)) else {
        return Err(invalid_change());
    };
    let models = entry
        .entry("models".to_string())
        .or_insert_with(|| json!([]));
    let list = models.as_array_mut().ok_or_else(invalid_file)?;
    if !list
        .iter()
        .any(|item| item.get("id").and_then(Value::as_str) == Some(model))
    {
        list.insert(0, json!({ "id": model }));
    }
    Ok(())
}

fn add_provider(root: &mut Map<String, Value>, change: &Value) -> Result<bool, FunctionError> {
    let (id, provider) = provider_of(change)?;
    let providers = providers_mut(root)?;
    if providers.contains_key(id) {
        return Err(provider_exists());
    }
    let mut entry = Map::new();
    set_endpoint(&mut entry, provider)?;
    set_key(&mut entry, change, provider)?;
    set_model(&mut entry, provider)?;
    providers.insert(id.to_string(), Value::Object(entry));
    Ok(true)
}

fn update_provider(root: &mut Map<String, Value>, change: &Value) -> Result<bool, FunctionError> {
    let (id, provider) = provider_of(change)?;
    let providers = providers_mut(root)?;
    let entry = providers
        .get_mut(id)
        .and_then(Value::as_object_mut)
        .ok_or_else(unknown_provider)?;
    let before = entry.clone();
    set_endpoint(entry, provider)?;
    set_key(entry, change, provider)?;
    set_model(entry, provider)?;
    Ok(*entry != before)
}

fn remove_provider(root: &mut Map<String, Value>, change: &Value) -> Result<bool, FunctionError> {
    let id = change["id"]
        .as_str()
        .filter(|id| identifier(id))
        .ok_or_else(invalid_change)?;
    Ok(providers_mut(root)?.remove(id).is_some())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::launch::AGENT;
    use std::sync::atomic::{AtomicU32, Ordering};

    /// A scratch agent directory with `models.json` and `settings.json`.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let dir = std::env::temp_dir().join(format!(
                "lithe-pi-providers-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&dir).expect("scratch");
            Self(dir)
        }

        fn models(&self) -> PathBuf {
            self.0.join("models.json")
        }

        fn settings(&self) -> PathBuf {
            self.0.join("settings.json")
        }

        fn params(&self) -> Value {
            json!({ "agentID": AGENT, "files": [
                { "id": MODELS, "path": self.models(), "exists": self.models().exists() },
                { "id": SETTINGS, "path": self.settings(), "exists": self.settings().exists() },
            ] })
        }

        fn edit(&self, id: &str, path: &Path, change: Value) -> Result<Value, FunctionError> {
            edit(&json!({ "agentID": AGENT, "file": {
                "id": id, "staging": path, "exists": path.exists(),
            }, "change": change }))
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn provider<'a>(answer: &'a Value, id: &str) -> &'a Value {
        answer["providers"]
            .as_array()
            .expect("providers")
            .iter()
            .find(|provider| provider["id"] == id)
            .expect("provider")
    }

    fn text(path: &Path) -> Value {
        serde_json::from_str(&fs::read_to_string(path).expect("file")).expect("JSON")
    }

    #[test]
    fn reads_providers_and_the_model_in_use_without_secrets() {
        let scratch = Scratch::new();
        fs::write(
            scratch.models(),
            r#"{"providers":{
                "lab":{"baseUrl":"https://lab.example.com/v1","api":"openai-completions",
                       "apiKey":"sk-secret-value","headers":{"X-Team":"secret-header"}},
                "env":{"baseUrl":"https://env.example.com/v1","apiKey":"$LAB_KEY"},
                "cmd":{"apiKey":"!op read secret-item"},
                "query":{"baseUrl":"https://q.example.com/v1?key=leaked"}
            }}"#,
        )
        .expect("models");
        fs::write(
            scratch.settings(),
            r#"{"defaultProvider":"lab","defaultModel":"model-a"}"#,
        )
        .expect("settings");
        let answer = read(&scratch.params()).expect("read");
        let shown = answer.to_string();
        assert!(!shown.contains("sk-secret-value"));
        assert!(!shown.contains("secret-header"));
        assert!(!shown.contains("op read"));
        assert!(!shown.contains("leaked"));

        let lab = provider(&answer, "lab");
        assert_eq!(lab["keySet"], true);
        assert_eq!(lab["protocol"], "openai-completions");
        assert_eq!(lab["headerNames"], json!(["X-Team"]));
        let env = provider(&answer, "env");
        assert_eq!(env["keySet"], false);
        assert_eq!(env["keyVariable"], "LAB_KEY");
        let cmd = provider(&answer, "cmd");
        assert_eq!(cmd["keySet"], false);
        assert!(cmd.get("keyVariable").is_none());
        let query = provider(&answer, "query");
        assert!(query.get("baseUrl").is_none());

        assert_eq!(answer["model"]["id"], "model-a");
        assert_eq!(answer["provider"]["id"], "lab");
        assert_eq!(answer["targets"]["providers"], MODELS);
    }

    #[test]
    fn adds_updates_and_removes_a_provider_keeping_what_it_does_not_change() {
        let scratch = Scratch::new();
        fs::write(
            scratch.models(),
            r#"{"other":"keep","providers":{"lab":{"headers":{"X-Team":"t"},"apiKey":"sk-old"}}}"#,
        )
        .expect("models");
        let added = scratch
            .edit(
                MODELS,
                &scratch.models(),
                json!({ "op": "addProvider",
                        "provider": { "id": "gw", "baseUrl": "https://gw.example.com/v1",
                                      "protocol": "openai-completions", "model": "g1" },
                        "key": "k-new" }),
            )
            .expect("add");
        assert_eq!(added["changed"], true);
        let file = text(&scratch.models());
        assert_eq!(file["other"], "keep");
        assert_eq!(file["providers"]["gw"]["apiKey"], "k-new");
        assert_eq!(file["providers"]["gw"]["models"], json!([{ "id": "g1" }]));

        let updated = scratch
            .edit(
                MODELS,
                &scratch.models(),
                json!({ "op": "updateProvider",
                        "provider": { "id": "lab", "baseUrl": "https://lab2.example.com/v1",
                                      "keyVariable": "LAB_KEY" } }),
            )
            .expect("update");
        assert_eq!(updated["changed"], true);
        let file = text(&scratch.models());
        assert_eq!(
            file["providers"]["lab"]["baseUrl"],
            "https://lab2.example.com/v1"
        );
        assert_eq!(file["providers"]["lab"]["apiKey"], "$LAB_KEY");
        assert_eq!(
            file["providers"]["lab"]["headers"],
            json!({ "X-Team": "t" })
        );

        let removed = scratch
            .edit(
                MODELS,
                &scratch.models(),
                json!({ "op": "removeProvider", "id": "gw" }),
            )
            .expect("remove");
        assert_eq!(removed["changed"], true);
        assert!(text(&scratch.models())["providers"].get("gw").is_none());
        let again = scratch
            .edit(
                MODELS,
                &scratch.models(),
                json!({ "op": "removeProvider", "id": "gw" }),
            )
            .expect("remove again");
        assert_eq!(again["changed"], false);
    }

    #[test]
    fn a_stored_key_is_kept_by_an_update_that_gives_none() {
        let scratch = Scratch::new();
        fs::write(
            scratch.models(),
            r#"{"providers":{"lab":{"apiKey":"sk-kept"}}}"#,
        )
        .expect("models");
        scratch
            .edit(
                MODELS,
                &scratch.models(),
                json!({ "op": "updateProvider",
                        "provider": { "id": "lab", "baseUrl": "https://lab.example.com/v1" } }),
            )
            .expect("update");
        assert_eq!(
            text(&scratch.models())["providers"]["lab"]["apiKey"],
            "sk-kept"
        );
        scratch
            .edit(
                MODELS,
                &scratch.models(),
                json!({ "op": "updateProvider",
                        "provider": { "id": "lab", "baseUrl": "https://lab.example.com/v1" },
                        "clearKey": true }),
            )
            .expect("clear");
        assert!(text(&scratch.models())["providers"]["lab"]
            .get("apiKey")
            .is_none());
    }

    #[test]
    fn sets_the_model_and_provider_in_use_keeping_other_settings() {
        let scratch = Scratch::new();
        fs::write(
            scratch.settings(),
            r#"{"theme":"dark","defaultModel":"old"}"#,
        )
        .expect("settings");
        let model = scratch
            .edit(
                SETTINGS,
                &scratch.settings(),
                json!({ "op": "setModel", "model": "new" }),
            )
            .expect("model");
        assert_eq!(model["changed"], true);
        let provider = scratch
            .edit(
                SETTINGS,
                &scratch.settings(),
                json!({ "op": "setProvider", "id": "lab" }),
            )
            .expect("provider");
        assert_eq!(provider["changed"], true);
        let file = text(&scratch.settings());
        assert_eq!(file["theme"], "dark");
        assert_eq!(file["defaultModel"], "new");
        assert_eq!(file["defaultProvider"], "lab");
        let again = scratch
            .edit(
                SETTINGS,
                &scratch.settings(),
                json!({ "op": "setModel", "model": "new" }),
            )
            .expect("again");
        assert_eq!(again["changed"], false);
    }

    #[test]
    fn a_change_goes_only_to_the_file_it_belongs_to() {
        let scratch = Scratch::new();
        assert!(scratch
            .edit(
                SETTINGS,
                &scratch.settings(),
                json!({ "op": "addProvider", "provider": { "id": "lab" } }),
            )
            .is_err());
        assert!(scratch
            .edit(
                MODELS,
                &scratch.models(),
                json!({ "op": "setModel", "model": "m" })
            )
            .is_err());
        assert!(scratch
            .edit(
                MODELS,
                &scratch.models(),
                json!({ "op": "setProfile", "name": "x" })
            )
            .is_err());
    }
}
