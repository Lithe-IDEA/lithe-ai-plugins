//! The MCP servers Pi reads from `mcp.json`, for Lithe's agent library.
//!
//! Pi keeps user-level servers in its agent directory's `mcp.json` as
//! `{"mcpServers": {name: entry}}`; a `command` is stdio, a `url` is
//! streamable HTTP, and the legacy SSE transport is rejected. Lithe owns the
//! file only through this backend: `read` reports names, commands and the
//! environment variables and headers with their values, which go to Core and
//! nowhere else (never into a log or an error); `edit` changes a staged copy
//! and keeps every key of a server the library does not know. Like Pi, the
//! file is read as strict JSON after a byte order mark (`jsonc.rs`). The
//! slash commands of the declared `prompts` directory are read in
//! [`crate::documents`].

use std::fs;

use lithe_plugin_sdk::{FunctionError, PluginError};
use serde_json::{json, Map, Value};

use crate::documents;
use crate::files::{read_text, staged_text};
use crate::given::{given_files, Given};
use crate::jsonc::{self, json_text, Syntax};
use crate::launch::AGENT;
use crate::snapshot::Snapshot;
use crate::staging::{configuration_edited, Staged};
use crate::variable_tables::{by_name, variables};
use crate::variables::put_variables;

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

pub(crate) fn unknown_file() -> FunctionError {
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

/// `mcp`, `models` and `settings` of `{files: [{id, path, exists}]}`.
pub(crate) fn given(params: &Value) -> Result<[Option<Given>; 3], FunctionError> {
    given_files(params, [MCP, MODELS, SETTINGS], &[])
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
    // A stdio server's environment, an HTTP or SSE server's headers.
    let (key, list) = if transport == "stdio" {
        ("environment", variables(&entry["env"], false))
    } else {
        ("headers", variables(&entry["headers"], true))
    };
    if !list.is_empty() {
        server.insert(key.into(), list.into());
    }
    server.insert("origin".into(), "user".into());
    Some(server)
}

/// Answers a read request.
pub fn read(params: &Value) -> Result<Snapshot, FunctionError> {
    check_agent(params)?;
    let [file, ..] = given(params)?;
    let file = file.ok_or_else(invalid_params)?;
    let mut skipped = 0;
    let text = if file.exists {
        read_text(&file.path, MAX_FILE).map_err(|_| unreadable_file())?
    } else {
        None
    };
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
    let documents = documents::read(params)?;
    Ok(Snapshot {
        answer: json!({
            "format": "litheAgentConfiguration",
            "version": 0,
            "mcpServers": servers,
            "hooks": [],
            "hookEvents": [],
            "skills": [],
            "commands": documents.commands,
            "targets": { "mcpServers": MCP },
        }),
        unreadable: documents.unreadable,
        skipped: skipped + documents.skipped,
    })
}

/// A server the library puts, with the variables of a stdio server or the
/// headers of an HTTP one and their values.
struct Server {
    name: String,
    command: Option<String>,
    args: Vec<String>,
    url: Option<String>,
    variables: Map<String, Value>,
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
        match server["transport"].as_str() {
            Some("stdio") => {
                let command = server["command"]
                    .as_str()
                    .filter(|command| text_ok(command))
                    .ok_or_else(invalid_params)?;
                if !server["url"].is_null() || !server["headers"].is_null() {
                    return Err(invalid_params());
                }
                Ok(Self {
                    name: name.to_string(),
                    command: Some(command.to_string()),
                    args: args.into_iter().map(str::to_string).collect(),
                    url: None,
                    variables: by_name(put_variables(&server["environment"], false)?),
                })
            }
            Some("http") => {
                let url = server["url"]
                    .as_str()
                    .filter(|url| web_url(url))
                    .ok_or_else(invalid_params)?;
                if !server["command"].is_null()
                    || !args.is_empty()
                    || !server["environment"].is_null()
                {
                    return Err(invalid_params());
                }
                Ok(Self {
                    name: name.to_string(),
                    command: None,
                    args: Vec::new(),
                    url: Some(url.to_string()),
                    variables: by_name(put_variables(&server["headers"], true)?),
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
    if !params["document"].is_null() {
        return documents::edit(params);
    }
    let id = params["file"]["id"].as_str().ok_or_else(invalid_params)?;
    if id != MCP {
        return Err(unknown_file());
    }
    let staged = Staged::of(&params["file"])?;
    let change = Change::of(&params["change"])?;
    let text = staged_text(&staged, MAX_FILE).map_err(|_| unreadable_file())?;
    let mut root = jsonc::object(&text, Syntax::Json).ok_or_else(invalid_file)?;
    let edited = match change {
        Change::Put(server) => put_server(&mut root, server)?,
        Change::Remove(name) => remove_server(&mut root, &name)?,
    };
    let changed = match edited {
        Some(root) => {
            fs::write(&staged.path, json_text(Value::Object(root), &text))
                .map_err(|_| write_failed())?;
            true
        }
        None => false,
    };
    Ok(configuration_edited(changed))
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
    let stdio = server.command.is_some();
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
    // The server's variables are exactly the library's, values included; the
    // other kind goes with the transport it belonged to.
    let (key, other) = if stdio {
        ("env", "headers")
    } else {
        ("headers", "env")
    };
    entry.shift_remove(other);
    if server.variables.is_empty() {
        entry.shift_remove(key);
    } else {
        entry.insert(key.into(), Value::Object(server.variables));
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
    use std::path::PathBuf;

    struct Scratch(crate::scratch::Scratch);

    impl Scratch {
        fn new() -> Self {
            Self(crate::scratch::Scratch::new("pi-configuration"))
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

    #[test]
    fn reads_servers_with_their_values() {
        let scratch = Scratch::new();
        fs::write(
            scratch.file(),
            r#"{
  "mcpServers": {
    "files": {
      "command": "npx",
      "args": ["-y", "server"],
      "env": { "TOKEN": "secret", "PORT": 4000, "BAD.NAME": "x" }
    },
    "docs": {
      "type": "http",
      "url": "https://example.com/mcp",
      "headers": { "Authorization": "Bearer secret", "authorization": "again", "X-Two": "a\nb" }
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
        // A header twice ignoring case is reported once; a value Core would
        // not keep goes by name alone.
        assert_eq!(
            docs["headers"],
            json!([{ "name": "Authorization", "value": "Bearer secret" }, { "name": "X-Two" }])
        );
        let files = servers
            .iter()
            .find(|server| server["name"] == "files")
            .expect("files");
        assert_eq!(files["command"], "npx");
        // A name Core does not take is left out, so the snapshot still passes.
        assert_eq!(
            files["environment"],
            json!([{ "name": "TOKEN", "value": "secret" }, { "name": "PORT" }])
        );
        assert_eq!(answer["targets"]["mcpServers"], "mcp");
    }

    #[test]
    fn puts_a_server_with_its_values_and_keeps_what_the_library_does_not_know() {
        let scratch = Scratch::new();
        fs::write(
            scratch.file(),
            r#"{"mcpServers":{"files":{"command":"npx","args":["-y","server"],"env":{"TOKEN":"old"},"lifecycle":"lazy"}}}"#,
        )
        .expect("write");
        let files = |token: &str| {
            json!({
                "category": "mcpServers", "op": "put",
                "server": { "name": "files", "transport": "stdio", "command": "npx",
                    "args": ["-y", "server", "--verbose"],
                    "environment": [{ "name": "TOKEN", "value": token }] },
            })
        };
        assert_eq!(scratch.edit(files("secret"))["changed"], true);
        let root: Value =
            serde_json::from_str(&fs::read_to_string(scratch.file()).expect("read")).expect("JSON");
        assert_eq!(
            root["mcpServers"]["files"],
            json!({ "command": "npx", "args": ["-y", "server", "--verbose"],
                    "env": { "TOKEN": "secret" }, "lifecycle": "lazy" })
        );
        // The same put is no change; it reads back as put.
        assert_eq!(scratch.edit(files("secret"))["changed"], false);
        assert_eq!(
            scratch.read().answer["mcpServers"][0]["environment"],
            json!([{ "name": "TOKEN", "value": "secret" }])
        );
        // A server without variables has none; turned HTTP, it keeps headers.
        scratch.edit(json!({ "category": "mcpServers", "op": "put",
            "server": { "name": "files", "transport": "http", "url": "https://example.com/mcp",
                "headers": [{ "name": "X-Team", "value": "secret-team" }] } }));
        let root: Value =
            serde_json::from_str(&fs::read_to_string(scratch.file()).expect("read")).expect("JSON");
        assert_eq!(
            root["mcpServers"]["files"],
            json!({ "lifecycle": "lazy", "url": "https://example.com/mcp",
                    "headers": { "X-Team": "secret-team" } })
        );
    }

    #[test]
    fn a_put_core_would_not_send_is_refused_without_its_values() {
        let scratch = Scratch::new();
        fs::write(scratch.file(), r#"{"mcpServers":{}}"#).expect("write");
        for server in [
            json!({ "name": "a", "transport": "stdio", "command": "a",
                    "headers": [{ "name": "X", "value": "secret-1" }] }),
            json!({ "name": "a", "transport": "http", "url": "https://a.example.test",
                    "environment": [{ "name": "X", "value": "secret-2" }] }),
            json!({ "name": "a", "transport": "stdio", "command": "a",
                    "environment": [{ "name": "X" }] }),
            json!({ "name": "a", "transport": "stdio", "command": "a",
                    "environment": [{ "name": "X Y", "value": "secret-3" }] }),
            json!({ "name": "a", "transport": "http", "url": "https://a.example.test",
                    "headers": [{ "name": "X-Team", "value": "secret-4" },
                                { "name": "x-team", "value": "secret-5" }] }),
            json!({ "name": "a", "transport": "http", "url": "https://a.example.test",
                    "headers": [{ "name": "X", "value": "secret-6\nInjected: 1" }] }),
        ] {
            let refused = edit(&json!({ "agentID": AGENT, "file": {
                "id": "mcp", "staging": scratch.file(), "exists": true,
            }, "change": { "category": "mcpServers", "op": "put", "server": server } }));
            match refused {
                Err(FunctionError::Plugin(error)) => {
                    assert_eq!(error.code(), "pi.configuration.invalidParams", "{server}");
                    assert!(
                        !format!("{error:?}").contains("secret"),
                        "a value went into the error"
                    );
                }
                _ => panic!("not refused: {server}"),
            }
        }
        assert_eq!(
            fs::read_to_string(scratch.file()).expect("read"),
            r#"{"mcpServers":{}}"#
        );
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
                "args": ["a", "b"], "environment": [{ "name": "T", "value": "w" }] } }));
        let file: Value =
            serde_json::from_str(&fs::read_to_string(scratch.file()).expect("read")).expect("JSON");
        let keys: Vec<&String> = file["mcpServers"]["files"]
            .as_object()
            .expect("server")
            .keys()
            .collect();
        assert_eq!(keys, ["description", "command", "args", "env", "exposure"]);
        assert_eq!(file["mcpServers"]["files"]["args"], json!(["a", "b"]));
        assert_eq!(file["mcpServers"]["files"]["env"], json!({ "T": "w" }));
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
