//! The MCP servers Pi reads from `mcp.json`, for Lithe's agent library.
//!
//! Pi keeps user-level servers in its agent directory's `mcp.json` as
//! `{"mcpServers": {name: entry}}`; a `command` is stdio, a `url` is
//! streamable HTTP, and the legacy SSE transport is rejected. Lithe owns the
//! file only through this backend: `read` reports names, commands and the
//! names of environment variables and headers, never their values; `edit`
//! changes a staged copy and keeps every other key, secret included. Like
//! Pi, the file is read as strict JSON after a byte order mark (`jsonc.rs`).

use std::fs;
use std::path::{Path, PathBuf};

use lithe_plugin_sdk::{FunctionError, PluginError};
use serde_json::{json, Map, Value};

use crate::jsonc::{self, json_text, Syntax};
use crate::launch::AGENT;

pub const READ: &str = "pi.configuration.read";
pub const EDIT: &str = "pi.configuration.edit";
/// `configuration.files[].id` in plugin.json.
pub(crate) const MCP: &str = "mcp";
/// Pi's provider file in the agent directory (`providers.rs`).
pub(crate) const MODELS: &str = "models";
/// Pi's settings file, which names the model and provider in use.
pub(crate) const SETTINGS: &str = "settings";
/// Lithe refuses a file above this many bytes.
pub(crate) const MAX_FILE: u64 = 16 * 1024 * 1024;
/// The most arguments one server takes.
const MAX_ARGS: usize = 64;
/// The most names of variables or headers one server takes.
const MAX_NAMES: usize = 64;
/// The longest command, argument, URL or variable name.
const MAX_TEXT: usize = 4096;

pub(crate) fn invalid_params() -> FunctionError {
    PluginError::new(
        "pi.configuration.invalidParams",
        "The request does not name the files or the change as Core sends them.",
    )
    .into()
}

fn unknown_agent() -> FunctionError {
    PluginError::new(
        "pi.configuration.unknownAgent",
        "This plugin configures only the pi agent.",
    )
    .into()
}

fn unknown_file() -> FunctionError {
    PluginError::new(
        "pi.configuration.unknownFile",
        "This plugin configures only mcp.json.",
    )
    .into()
}

fn invalid_file() -> FunctionError {
    PluginError::new(
        "pi.configuration.invalidFile",
        "mcp.json is not a JSON object with an mcpServers object.",
    )
    .into()
}

fn unreadable_file() -> FunctionError {
    PluginError::new(
        "pi.configuration.unreadableFile",
        "mcp.json could not be read.",
    )
    .into()
}

fn write_failed() -> FunctionError {
    PluginError::new(
        "pi.configuration.writeFailed",
        "The staged mcp.json could not be written.",
    )
    .into()
}

fn unsupported_transport() -> FunctionError {
    PluginError::new(
        "pi.configuration.unsupportedTransport",
        "Pi does not support the legacy SSE transport; use the streamable HTTP URL instead.",
    )
    .into()
}

fn not_found() -> FunctionError {
    PluginError::new(
        "pi.configuration.notFound",
        "mcp.json has no server with that name.",
    )
    .into()
}

pub(crate) fn check_agent(params: &Value) -> Result<(), FunctionError> {
    if params["agentID"] == AGENT {
        Ok(())
    } else {
        Err(unknown_agent())
    }
}

/// A server's name as Pi accepts it.
fn name_ok(name: &str) -> bool {
    (1..=128).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

/// A command or argument: nonempty text with no control characters.
pub(crate) fn text_ok(text: &str) -> bool {
    (1..=MAX_TEXT).contains(&text.len()) && !text.chars().any(char::is_control)
}

/// A streamable HTTP URL.
pub(crate) fn web_url(url: &str) -> bool {
    (url.starts_with("http://") || url.starts_with("https://"))
        && (8..=MAX_TEXT).contains(&url.len())
        && !url.chars().any(char::is_control)
}

/// An environment variable name.
fn variable_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == b'_')
        && (1..=256).contains(&name.len())
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

/// A request header name.
fn header_name(name: &str) -> bool {
    (1..=256).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_graphic() && byte != b':')
}

/// A text file's contents, `None` when it does not exist.
fn read_text(path: &Path) -> Result<Option<String>, FunctionError> {
    match fs::metadata(path) {
        Ok(metadata) if metadata.len() > MAX_FILE => return Err(unreadable_file()),
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(unreadable_file()),
    }
    fs::read_to_string(path)
        .map(Some)
        .map_err(|_| unreadable_file())
}

/// The files Core declared for this read or edit, by ID, each with its path
/// (a staged copy for an edit) and whether anything is there. An ID this
/// plugin does not know is refused.
pub(crate) fn declared(params: &Value) -> Result<Vec<(String, PathBuf, bool)>, FunctionError> {
    let files = params["files"].as_array().ok_or_else(invalid_params)?;
    let mut found: Vec<(String, PathBuf, bool)> = Vec::new();
    for file in files {
        let (Some(id), Some(path), Some(exists)) = (
            file["id"].as_str(),
            file["path"].as_str(),
            file["exists"].as_bool(),
        ) else {
            return Err(invalid_params());
        };
        if ![MCP, MODELS, SETTINGS].contains(&id) {
            return Err(unknown_file());
        }
        let path = PathBuf::from(path);
        if !path.is_absolute() || found.iter().any(|(seen, ..)| seen == id) {
            return Err(invalid_params());
        }
        found.push((id.to_string(), path, exists));
    }
    Ok(found)
}

/// The declared file with `id`, or `None` when Core did not pass it.
pub(crate) fn declared_file(
    params: &Value,
    id: &str,
) -> Result<Option<(PathBuf, bool)>, FunctionError> {
    Ok(declared(params)?
        .into_iter()
        .find(|(seen, ..)| seen == id)
        .map(|(_, path, exists)| (path, exists)))
}

/// The MCP file Core passes for a read.
fn given_file(params: &Value) -> Result<(PathBuf, bool), FunctionError> {
    declared_file(params, MCP)?.ok_or_else(invalid_params)
}

/// Variable or header names, distinct and at most 64.
#[derive(Default)]
struct Names(Vec<String>);

impl Names {
    fn add(&mut self, name: Option<&str>, valid: fn(&str) -> bool) {
        if let Some(name) = name.filter(|name| valid(name)) {
            let name = name.to_string();
            if self.0.len() < MAX_NAMES && !self.0.contains(&name) {
                self.0.push(name);
            }
        }
    }

    fn keys(&mut self, table: &Value, valid: fn(&str) -> bool) {
        for name in table
            .as_object()
            .into_iter()
            .flatten()
            .map(|(name, _)| name)
        {
            self.add(Some(name), valid);
        }
    }
}

/// A server as the library shows it, or `None` when it cannot be used.
fn server(name: &str, entry: &Value) -> Option<Map<String, Value>> {
    if !name_ok(name) || entry["enabled"] == false {
        return None;
    }
    let transport = match entry["type"].as_str() {
        Some("stdio") => "stdio",
        Some("sse") => "sse",
        Some("http" | "streamable-http") => "http",
        Some(_) => return None,
        None if entry["command"].is_string() => "stdio",
        None if entry["url"].is_string() => "http",
        None => return None,
    };
    let mut environment = Names::default();
    environment.keys(&entry["env"], variable_name);
    let mut headers = Names::default();
    headers.keys(&entry["headers"], header_name);
    let mut server = Map::new();
    server.insert("name".into(), name.into());
    server.insert("transport".into(), transport.into());
    if transport == "stdio" {
        server.insert(
            "command".into(),
            entry["command"]
                .as_str()
                .filter(|command| text_ok(command))?
                .into(),
        );
        let args: Option<Vec<Value>> = match entry["args"].as_array() {
            Some(args) if args.len() <= MAX_ARGS => {
                let mut out = Vec::new();
                for arg in args {
                    let arg = arg.as_str().filter(|arg| text_ok(arg))?;
                    out.push(Value::String(arg.to_string()));
                }
                Some(out)
            }
            Some(_) => return None,
            None if entry.get("args").is_some_and(|args| !args.is_null()) => return None,
            None => None,
        };
        if let Some(args) = args.filter(|args| !args.is_empty()) {
            server.insert("args".into(), Value::Array(args));
        }
    } else if transport == "http" {
        server.insert(
            "url".into(),
            entry["url"].as_str().filter(|url| web_url(url))?.into(),
        );
    } else if entry["url"].is_string() {
        // The library can show an SSE server, though Pi refuses to run one.
        server.insert("url".into(), entry["url"].clone());
    } else {
        return None;
    }
    if !environment.0.is_empty() {
        server.insert("environmentNames".into(), json!(environment.0));
    }
    if !headers.0.is_empty() {
        server.insert("headerNames".into(), json!(headers.0));
    }
    server.insert("origin".into(), "user".into());
    Some(server)
}

/// What the files hold and what could not be used.
pub struct Snapshot {
    pub answer: Value,
    pub unreadable: u64,
    pub skipped: u64,
}

/// Answers a read request.
pub fn read(params: &Value) -> Result<Snapshot, FunctionError> {
    check_agent(params)?;
    let (path, exists) = given_file(params)?;
    let mut skipped = 0;
    let text = if exists { read_text(&path)? } else { None };
    let root = match text {
        Some(text) => jsonc::object(&text, Syntax::Json).ok_or_else(invalid_file)?,
        None => Map::new(),
    };
    let mut servers = Vec::new();
    match root.get("mcpServers") {
        Some(Value::Object(entries)) => {
            for (name, entry) in entries {
                match server(name, entry) {
                    Some(server) => servers.push(Value::Object(server)),
                    None => skipped += 1,
                }
            }
        }
        Some(_) => return Err(invalid_file()),
        None => {}
    }
    Ok(Snapshot {
        answer: json!({
            "format": "litheAgentConfiguration",
            "version": 0,
            "mcpServers": servers,
            "hooks": [],
            "hookEvents": [],
            "skills": [],
            "targets": { "mcpServers": MCP },
        }),
        unreadable: 0,
        skipped,
    })
}

/// A server the library puts.
struct Server {
    name: String,
    command: Option<String>,
    args: Vec<String>,
    url: Option<String>,
    environment: Option<Vec<String>>,
    headers: Option<Vec<String>>,
}

fn strings(value: &Value, valid: fn(&str) -> bool) -> Option<Vec<String>> {
    let items = value.as_array()?;
    if items.len() > MAX_NAMES {
        return None;
    }
    let mut out = Vec::new();
    for item in items {
        let item = item.as_str().filter(|item| valid(item))?;
        if !out.iter().any(|known| known == item) {
            out.push(item.to_string());
        }
    }
    Some(out)
}

impl Server {
    fn of(server: &Value) -> Result<Self, FunctionError> {
        let name = server["name"]
            .as_str()
            .filter(|name| name_ok(name))
            .ok_or_else(invalid_params)?;
        let args = server["args"]
            .as_array()
            .map(|args| {
                args.iter()
                    .map(|arg| arg.as_str().filter(|arg| text_ok(arg)))
                    .collect::<Option<Vec<_>>>()
            })
            .unwrap_or(Some(Vec::new()))
            .ok_or_else(invalid_params)?;
        if args.len() > MAX_ARGS {
            return Err(invalid_params());
        }
        let environment = match server.get("environmentNames") {
            Some(names) => Some(strings(names, variable_name).ok_or_else(invalid_params)?),
            None => None,
        };
        let headers = match server.get("headerNames") {
            Some(names) => Some(strings(names, header_name).ok_or_else(invalid_params)?),
            None => None,
        };
        match server["transport"].as_str() {
            Some("stdio") => {
                let command = server["command"]
                    .as_str()
                    .filter(|command| text_ok(command))
                    .ok_or_else(invalid_params)?;
                if !server["url"].is_null() {
                    return Err(invalid_params());
                }
                Ok(Self {
                    name: name.to_string(),
                    command: Some(command.to_string()),
                    args: args.into_iter().map(str::to_string).collect(),
                    url: None,
                    environment,
                    headers,
                })
            }
            Some("http") => {
                let url = server["url"]
                    .as_str()
                    .filter(|url| web_url(url))
                    .ok_or_else(invalid_params)?;
                if !server["command"].is_null() || !args.is_empty() {
                    return Err(invalid_params());
                }
                Ok(Self {
                    name: name.to_string(),
                    command: None,
                    args: Vec::new(),
                    url: Some(url.to_string()),
                    environment,
                    headers,
                })
            }
            Some("sse") => Err(unsupported_transport()),
            _ => Err(invalid_params()),
        }
    }
}

enum Change {
    Put(Server),
    Remove(String),
}

impl Change {
    fn of(change: &Value) -> Result<Self, FunctionError> {
        match (change["category"].as_str(), change["op"].as_str()) {
            (Some("mcpServers"), Some("put")) => Server::of(&change["server"]).map(Self::Put),
            (Some("mcpServers"), Some("remove")) => change["name"]
                .as_str()
                .filter(|name| name_ok(name))
                .map(|name| Self::Remove(name.to_string()))
                .ok_or_else(invalid_params),
            _ => Err(invalid_params()),
        }
    }
}

/// Answers a change to the staged `mcp.json`.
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
    if id != MCP {
        return Err(unknown_file());
    }
    let staging = PathBuf::from(staging);
    if !staging.is_absolute() {
        return Err(invalid_params());
    }
    let change = Change::of(&params["change"])?;
    let text = if exists {
        read_text(&staging)?.unwrap_or_default()
    } else {
        String::new()
    };
    let mut root = jsonc::object(&text, Syntax::Json).ok_or_else(invalid_file)?;
    let edited = match change {
        Change::Put(server) => put_server(&mut root, server)?,
        Change::Remove(name) => remove_server(&mut root, &name)?,
    };
    let changed = match edited {
        Some(root) => {
            fs::write(&staging, json_text(Value::Object(root), &text))
                .map_err(|_| write_failed())?;
            true
        }
        None => false,
    };
    Ok(json!({
        "format": "litheAgentConfigurationEdit",
        "version": 0,
        "changed": changed,
    }))
}

/// The `mcpServers` object, created when the file has none.
fn servers_mut(root: &mut Map<String, Value>) -> Result<&mut Map<String, Value>, FunctionError> {
    let entry = root
        .entry("mcpServers".to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    match entry {
        Value::Object(servers) => Ok(servers),
        _ => Err(invalid_file()),
    }
}

fn put_server(
    root: &mut Map<String, Value>,
    server: Server,
) -> Result<Option<Map<String, Value>>, FunctionError> {
    let servers = servers_mut(root)?;
    let existing = servers.get(&server.name).cloned();
    let mut entry = existing
        .as_ref()
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    // A key the entry keeps stays where the user put it.
    entry.shift_remove("type");
    if let Some(command) = server.command {
        entry.shift_remove("url");
        entry.insert("command".into(), command.into());
        if server.args.is_empty() {
            entry.shift_remove("args");
        } else {
            entry.insert("args".into(), json!(server.args));
        }
    } else if let Some(url) = server.url {
        entry.shift_remove("command");
        entry.shift_remove("args");
        entry.insert("url".into(), url.into());
    }
    // Names travel; values stay in the file when the user already set them.
    for (key, names, valid) in [
        ("env", server.environment, variable_name as fn(&str) -> bool),
        ("headers", server.headers, header_name as fn(&str) -> bool),
    ] {
        match names {
            Some(names) => {
                if names.is_empty() {
                    entry.shift_remove(key);
                    continue;
                }
                let old = entry.get(key).and_then(Value::as_object);
                let mut values = Map::new();
                for name in names {
                    let value = old
                        .and_then(|old| old.get(&name))
                        .cloned()
                        .unwrap_or_else(|| Value::String(String::new()));
                    if valid(&name) {
                        values.insert(name, value);
                    }
                }
                entry.insert(key.into(), Value::Object(values));
            }
            None => {
                if let Some(values) = entry.get_mut(key).and_then(Value::as_object_mut) {
                    values.retain(|name, _| {
                        if key == "env" {
                            variable_name(name)
                        } else {
                            header_name(name)
                        }
                    });
                }
            }
        }
    }
    let new = Value::Object(entry);
    if existing.as_ref() == Some(&new) {
        return Ok(None);
    }
    servers.insert(server.name, new);
    Ok(Some(root.clone()))
}

fn remove_server(
    root: &mut Map<String, Value>,
    name: &str,
) -> Result<Option<Map<String, Value>>, FunctionError> {
    let servers = servers_mut(root)?;
    if servers.shift_remove(name).is_none() {
        return Err(not_found());
    }
    Ok(Some(root.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let dir = std::env::temp_dir().join(format!(
                "lithe-pi-config-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&dir).expect("scratch");
            Self(dir)
        }

        fn file(&self) -> PathBuf {
            self.0.join("mcp.json")
        }

        fn read(&self) -> Snapshot {
            read(&json!({ "agentID": AGENT, "files": [{
                "id": "mcp", "path": self.file(), "exists": true,
            }] }))
            .expect("read")
        }

        fn edit(&self, change: Value) -> Value {
            edit(&json!({ "agentID": AGENT, "file": {
                "id": "mcp", "staging": self.file(), "exists": true,
            }, "change": change }))
            .expect("edit")
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn reads_servers_but_not_secrets() {
        let scratch = Scratch::new();
        fs::write(
            scratch.file(),
            r#"{
  "mcpServers": {
    "files": {
      "command": "npx",
      "args": ["-y", "server"],
      "env": { "TOKEN": "secret" }
    },
    "docs": {
      "type": "http",
      "url": "https://example.com/mcp",
      "headers": { "Authorization": "Bearer secret" }
    }
  }
}
"#,
        )
        .expect("write");
        let answer = scratch.read().answer;
        let servers = answer["mcpServers"].as_array().expect("servers");
        assert_eq!(servers.len(), 2);
        let docs = servers
            .iter()
            .find(|server| server["name"] == "docs")
            .expect("docs");
        assert_eq!(docs["headerNames"], json!(["Authorization"]));
        let files = servers
            .iter()
            .find(|server| server["name"] == "files")
            .expect("files");
        assert_eq!(files["command"], "npx");
        assert_eq!(files["environmentNames"], json!(["TOKEN"]));
        assert!(!answer.to_string().contains("secret"));
        assert_eq!(answer["targets"]["mcpServers"], "mcp");
    }

    #[test]
    fn puts_a_server_and_keeps_its_secrets() {
        let scratch = Scratch::new();
        fs::write(
            scratch.file(),
            r#"{"mcpServers":{"files":{"command":"npx","args":["-y","server"],"env":{"TOKEN":"secret"}}}}"#,
        )
        .expect("write");
        let answer = scratch.edit(json!({
            "category": "mcpServers", "op": "put",
            "server": { "name": "files", "transport": "stdio", "command": "npx",
                "args": ["-y", "server", "--verbose"], "environmentNames": ["TOKEN"] },
        }));
        assert_eq!(answer["changed"], true);
        let text = fs::read_to_string(scratch.file()).expect("read");
        assert!(text.contains("\"TOKEN\": \"secret\""));
        assert!(text.contains("--verbose"));
        // The same put is no change.
        let again = scratch.edit(json!({
            "category": "mcpServers", "op": "put",
            "server": { "name": "files", "transport": "stdio", "command": "npx",
                "args": ["-y", "server", "--verbose"], "environmentNames": ["TOKEN"] },
        }));
        assert_eq!(again["changed"], false);
    }

    #[test]
    fn removes_a_server_and_refuses_sse() {
        let scratch = Scratch::new();
        fs::write(
            scratch.file(),
            r#"{"mcpServers":{"old":{"command":"old"}}}"#,
        )
        .expect("write");
        let answer =
            scratch.edit(json!({ "category": "mcpServers", "op": "remove", "name": "old" }));
        assert_eq!(answer["changed"], true);
        assert_eq!(scratch.read().answer["mcpServers"], json!([]));
        let refused = edit(&json!({ "agentID": AGENT, "file": {
            "id": "mcp", "staging": scratch.file(), "exists": true,
        }, "change": { "category": "mcpServers", "op": "put",
            "server": { "name": "sse", "transport": "sse", "url": "https://example.com/sse" } } }));
        assert!(refused.is_err());
    }

    #[test]
    fn a_broken_file_is_refused() {
        let scratch = Scratch::new();
        fs::write(scratch.file(), "{").expect("write");
        assert!(read(&json!({ "agentID": AGENT, "files": [{
            "id": "mcp", "path": scratch.file(), "exists": true,
        }] }))
        .is_err());
    }

    #[test]
    fn mcp_json_is_strict_json_with_or_without_a_byte_order_mark() {
        let scratch = Scratch::new();
        let read_file = || {
            read(&json!({ "agentID": AGENT, "files": [{
                "id": "mcp", "path": scratch.file(), "exists": true,
            }] }))
        };
        // Pi refuses comments and trailing commas in mcp.json.
        for text in [
            "{\"mcpServers\": {\"a\": {\"command\": \"a\"}}, // mine\n}",
            "{\"mcpServers\": {\"a\": {\"command\": \"a\"},}}",
        ] {
            fs::write(scratch.file(), text).expect("write");
            match read_file() {
                Err(FunctionError::Plugin(error)) => {
                    assert_eq!(error.code(), "pi.configuration.invalidFile")
                }
                _ => panic!("not refused: {text:?}"),
            }
        }
        // A byte order mark is read past and kept; removing a server keeps
        // the others in their order.
        fs::write(
            scratch.file(),
            "\u{feff}{\n  \"mcpServers\": {\n    \"a\": { \"command\": \"a\" },\n    \"b\": { \"command\": \"b\" },\n    \"c\": { \"command\": \"c\" }\n  }\n}\n",
        )
        .expect("write");
        assert_eq!(
            scratch.read().answer["mcpServers"].as_array().map(Vec::len),
            Some(3)
        );
        scratch.edit(json!({ "category": "mcpServers", "op": "remove", "name": "a" }));
        assert_eq!(
            fs::read_to_string(scratch.file()).expect("read"),
            "\u{feff}{\n  \"mcpServers\": {\n    \"b\": {\n      \"command\": \"b\"\n    },\n    \"c\": {\n      \"command\": \"c\"\n    }\n  }\n}\n"
        );
    }

    #[test]
    fn an_edited_server_keeps_its_keys_where_they_were() {
        let scratch = Scratch::new();
        fs::write(
            scratch.file(),
            r#"{"mcpServers":{"files":{"description":"d","command":"npx","args":["a"],"env":{"T":"v"},"exposure":"x"}}}"#,
        )
        .expect("write");
        scratch.edit(json!({ "category": "mcpServers", "op": "put",
            "server": { "name": "files", "transport": "stdio", "command": "npx",
                "args": ["a", "b"], "environmentNames": ["T"] } }));
        let file: Value =
            serde_json::from_str(&fs::read_to_string(scratch.file()).expect("read")).expect("JSON");
        let keys: Vec<&String> = file["mcpServers"]["files"]
            .as_object()
            .expect("server")
            .keys()
            .collect();
        assert_eq!(keys, ["description", "command", "args", "env", "exposure"]);
        assert_eq!(file["mcpServers"]["files"]["args"], json!(["a", "b"]));
    }

    /// Reads this computer's `mcp.json` and prints only counts: the servers
    /// the library shows, and that a rewrite with no change would give the
    /// same bytes and reading changed none.
    ///
    /// `cargo test real_mcp -- --ignored --nocapture`, with
    /// `PI_CODING_AGENT_DIR` set when Pi's agent directory is not
    /// `~/.pi/agent`.
    #[test]
    #[ignore = "reads the Pi configuration of this computer"]
    fn real_mcp_configuration_reads_and_changes_nothing() {
        let directory = std::env::var_os("PI_CODING_AGENT_DIR")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".pi/agent")))
            .expect("an agent directory");
        let path = directory.join("mcp.json");
        let before = fs::read(&path).ok();
        let snapshot = read(&json!({ "agentID": AGENT, "files": [{
            "id": MCP, "path": path, "exists": path.exists(),
        }] }))
        .unwrap_or_else(|error| panic!("{error:?}"));
        let identical = before.as_deref().map(|bytes| {
            let text = std::str::from_utf8(bytes).expect("UTF-8");
            let root = jsonc::object(text, Syntax::Json).expect("a JSON object");
            json_text(Value::Object(root), text) == text
        });
        assert_ne!(
            identical,
            Some(false),
            "mcp.json would not be written back as it was"
        );
        assert_eq!(fs::read(&path).ok(), before, "mcp.json changed");
        println!(
            "mcp.json present {}, servers {}, skipped {}, rewritten identically {}",
            u8::from(before.is_some()),
            snapshot.answer["mcpServers"].as_array().map_or(0, Vec::len),
            snapshot.skipped,
            u8::from(identical == Some(true)),
        );
    }
}
