//! What Antigravity CLI is configured with, for Lithe's agent library.
//!
//! The manifest declares three files. Two are in the CLI's own formats and
//! belong here: `~/.gemini/config/mcp_config.json` (`mcp`), whose
//! `mcpServers` maps each server's name to its entry, and
//! `~/.gemini/config/hooks.json` (`hooks`), whose top-level keys name hook
//! groups. The third, the CLI's `settings.json` (`settings`), belongs to
//! [`crate::providers`]. Core reads the skills directory and the
//! instruction files from the manifest's roots.
//!
//! The formats, as `agy mcp add` writes them and the CLI's built-in
//! customization guide documents them (agy 1.5.29):
//! - A stdio server is `{command, args?, env?}` and a Streamable HTTP one
//!   `{url, headers?}`; the CLI writes the HTTP URL under its older key
//!   `serverUrl` and reads both. `disabled: true` switches a server off.
//!   The CLI has no SSE transport.
//! - A hook group is `{enabled?, <Event>: [...]}`, and `enabled: false`
//!   switches the whole group off. `PreToolUse` and `PostToolUse` hold
//!   `{matcher, hooks: [handler]}` entries whose regex `matcher` names the
//!   tools, `*` or empty for every tool; the other events hold handlers
//!   directly and run for everything. A handler is
//!   `{type?: "command", command, timeout?}`.
//!
//! `read` reports the servers and the hooks of the groups that are on, as
//! Core's agent library takes them. `edit` applies one change to Core's
//! staged copy of one file and keeps everything else the file holds, in its
//! order and layout. No credential or account file is ever read here.

use std::fs;
use std::path::{Path, PathBuf};

use lithe_plugin_sdk::{FunctionError, PluginError};
use serde_json::{json, Map, Value};

use crate::hooks::{hook, Hook, MAX_HOOKS};
use crate::json_file::{indent_of, json_object, json_text, remove_entry};
use crate::launch::AGENT;
use crate::limits;
use crate::names::name_ok;
use crate::servers::{self, PutServer, MAX_SERVERS};
use crate::snapshot::Snapshot;
use crate::staging::{configuration_edited, Staged};
use crate::variable_tables::{by_name, variables};

pub const READ: &str = "antigravity.configuration.read";
pub const EDIT: &str = "antigravity.configuration.edit";

/// The file ID of `mcp_config.json`.
pub(crate) const MCP: &str = "mcp";
/// The file ID of `hooks.json`.
pub(crate) const HOOKS: &str = "hooks";
/// The file ID of the CLI's `settings.json`, which [`crate::providers`]
/// reads and edits.
pub(crate) const SETTINGS: &str = "settings";

/// The hook events Antigravity CLI runs.
pub const EVENTS: [&str; 6] = [
    "SessionStart",
    "PreToolUse",
    "PostToolUse",
    "PreInvocation",
    "PostInvocation",
    "Stop",
];

/// The events whose handlers sit in `{matcher, hooks}` entries.
const TOOL_EVENTS: [&str; 2] = ["PreToolUse", "PostToolUse"];

/// The hook group `edit` adds hooks to, and how many numbered alternatives
/// it tries when the user switched that group off.
const LITHE_GROUP: &str = "lithe";
const MAX_GROUP_TRIES: usize = 16;

/// The largest configuration file read, and the largest staged copy edited.
pub(crate) const MAX_FILE: u64 = 16 * 1024 * 1024;

// ---------------------------------------------------------------------------
// Refusals.

fn refusal(code: &'static str, message: &'static str) -> FunctionError {
    PluginError::new(code, message).into()
}

pub(crate) fn check_agent(params: &Value) -> Result<(), FunctionError> {
    if params["agentID"] == AGENT {
        Ok(())
    } else {
        Err(refusal(
            "antigravity.configuration.unknownAgent",
            "This plugin configures only the antigravity agent.",
        ))
    }
}

pub(crate) fn invalid_params() -> FunctionError {
    refusal(
        "antigravity.configuration.invalidParams",
        "The request does not name the files or the change as Core sends them.",
    )
}

pub(crate) fn unknown_file() -> FunctionError {
    refusal(
        "antigravity.configuration.unknownFile",
        "Unknown Antigravity configuration file ID.",
    )
}

fn wrong_file() -> FunctionError {
    refusal(
        "antigravity.configuration.wrongFile",
        "MCP servers go to mcp_config.json and hooks to hooks.json.",
    )
}

pub(crate) fn unreadable_file() -> FunctionError {
    refusal(
        "antigravity.configuration.unreadableFile",
        "The Antigravity configuration file could not be read.",
    )
}

pub(crate) fn invalid_file() -> FunctionError {
    refusal(
        "antigravity.configuration.invalidFile",
        "The Antigravity configuration file is not JSON of the CLI's shape.",
    )
}

pub(crate) fn unsupported_event() -> FunctionError {
    refusal(
        "antigravity.configuration.unsupportedEvent",
        "Antigravity does not run that hook event.",
    )
}

fn unsupported_transport() -> FunctionError {
    refusal(
        "antigravity.configuration.unsupportedTransport",
        "Antigravity connects to MCP servers over stdio and Streamable HTTP only.",
    )
}

pub(crate) fn not_found() -> FunctionError {
    refusal(
        "antigravity.configuration.notFound",
        "The file holds no such server or hook.",
    )
}

pub(crate) fn write_failed() -> FunctionError {
    refusal(
        "antigravity.configuration.writeFailed",
        "The staged Antigravity configuration file could not be written.",
    )
}

// ---------------------------------------------------------------------------
// Files.

/// The `{id, path}` of each file Core passes to a `read`.
pub(crate) fn given_files(params: &Value) -> Result<Vec<(String, Option<PathBuf>)>, FunctionError> {
    let files = params["files"].as_array().ok_or_else(invalid_params)?;
    let mut out = Vec::with_capacity(files.len());
    for file in files {
        let id = file["id"].as_str().ok_or_else(invalid_params)?;
        let path = match file.get("path") {
            None | Some(Value::Null) => None,
            Some(Value::String(p)) if !p.is_empty() => Some(PathBuf::from(p)),
            _ => return Err(invalid_params()),
        };
        out.push((id.to_string(), path));
    }
    Ok(out)
}

/// The text of the file at `path`, without a byte order mark.
fn read_text(path: &Path) -> Result<String, FunctionError> {
    let meta = fs::metadata(path).map_err(|_| unreadable_file())?;
    if !meta.is_file() || meta.len() > MAX_FILE {
        return Err(unreadable_file());
    }
    let text = fs::read_to_string(path).map_err(|_| unreadable_file())?;
    Ok(match text.strip_prefix('\u{feff}') {
        Some(rest) => rest.to_string(),
        None => text,
    })
}

pub(crate) fn read_json_object(path: &Path) -> Result<Map<String, Value>, FunctionError> {
    json_object(&read_text(path)?).ok_or_else(invalid_file)
}

pub(crate) fn write_json_object(
    path: &Path,
    map: &Map<String, Value>,
) -> Result<(), FunctionError> {
    let mut serialized =
        serde_json::to_string_pretty(&Value::Object(map.clone())).map_err(|_| write_failed())?;
    serialized.push('\n');
    fs::write(path, serialized).map_err(|_| write_failed())
}

/// A URL Core takes, with something after `http://` and no control character.
pub(crate) fn web_url(url: &str) -> bool {
    limits::web_url(url) && url.len() >= 8 && !url.chars().any(char::is_control)
}

// ---------------------------------------------------------------------------
// Reading.

/// The URL of a Streamable HTTP server: `url`, or the older `serverUrl`.
fn remote_url(entry: &Value) -> Option<&Value> {
    entry.get("url").or_else(|| entry.get("serverUrl"))
}

/// A server of `mcpServers` as the snapshot gives it, without its origin;
/// `None` when Core would refuse it. An entry with a `command` is stdio and
/// one with a URL Streamable HTTP.
fn server(name: &str, entry: &Value) -> Option<Map<String, Value>> {
    let mut server = if let Some(command) = entry.get("command") {
        servers::server(
            name,
            "stdio",
            command.as_str(),
            &entry["args"],
            None,
            variables(&entry["env"], false),
        )?
    } else {
        let url = remote_url(entry)?.as_str().filter(|url| web_url(url));
        let headers = variables(&entry["headers"], true);
        servers::server(name, "http", None, &Value::Null, url, headers)?
    };
    if entry["disabled"] == true {
        server.insert("enabled".into(), false.into());
    }
    Some(server)
}

/// The matcher of a `{matcher, hooks}` entry: `Some(None)` for one that
/// matches every tool (`*`, empty or absent), `None` for one the CLI cannot
/// use.
fn entry_matcher(entry: &Value) -> Option<Option<&str>> {
    match entry.get("matcher") {
        None | Some(Value::Null) => Some(None),
        Some(Value::String(matcher)) => Some(every_tool(matcher)),
        Some(_) => None,
    }
}

/// `matcher`, or `None` when it matches every tool.
fn every_tool(matcher: &str) -> Option<&str> {
    (!matcher.is_empty() && matcher != "*").then_some(matcher)
}

/// Whether a hook group is switched on.
fn group_on(group: &Map<String, Value>) -> bool {
    group.get("enabled") != Some(&Value::Bool(false))
}

/// Whether `handler` is a command handler that runs `command`.
fn handler_runs(handler: &Value, command: &str) -> bool {
    handler.get("type").is_none_or(|kind| kind == "command") && handler["command"] == command
}

/// What the files hold, and what could not be used.
#[derive(Default)]
struct Found {
    servers: Vec<Value>,
    hooks: Vec<Value>,
    unreadable: u64,
    skipped: u64,
}

impl Found {
    fn servers(&mut self, root: &Map<String, Value>) {
        let Some(servers) = root.get("mcpServers").and_then(Value::as_object) else {
            return;
        };
        for (name, entry) in servers {
            match server(name, entry) {
                Some(mut server) if self.servers.len() < MAX_SERVERS => {
                    server.insert("origin".into(), "user".into());
                    self.servers.push(server.into());
                }
                _ => self.skipped += 1,
            }
        }
    }

    /// The command hooks of the groups that are on. A top-level key whose
    /// value is not a group (such as an event list outside any group) is
    /// not a hook the CLI runs.
    fn hooks(&mut self, root: &Map<String, Value>) {
        for group in root.values().filter_map(Value::as_object) {
            if !group_on(group) {
                continue;
            }
            for (event, entries) in group {
                let event = event.as_str();
                if !EVENTS.contains(&event) {
                    continue;
                }
                for entry in entries.as_array().into_iter().flatten() {
                    if !TOOL_EVENTS.contains(&event) {
                        self.hook(event, None, entry);
                        continue;
                    }
                    let Some(matcher) = entry_matcher(entry) else {
                        self.skipped += 1;
                        continue;
                    };
                    for handler in entry["hooks"].as_array().into_iter().flatten() {
                        self.hook(event, matcher, handler);
                    }
                }
            }
        }
    }

    fn hook(&mut self, event: &str, matcher: Option<&str>, handler: &Value) {
        // The CLI runs only command handlers.
        if !handler.get("type").is_none_or(|kind| kind == "command") {
            return;
        }
        let Some(command) = handler["command"].as_str() else {
            self.skipped += 1;
            return;
        };
        match hook(event, matcher, command, &handler["timeout"]) {
            Some(mut hook) if self.hooks.len() < MAX_HOOKS => {
                hook.insert("origin".into(), "user".into());
                self.hooks.push(hook.into());
            }
            _ => self.skipped += 1,
        }
    }
}

/// The user's home directory, where the CLI keeps its configuration.
pub(crate) fn user_home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
}

/// The names of the servers `mcp_config.json` under `home` keeps switched
/// on, in the file's order; empty when the file is missing or unreadable.
/// A session offers them for `$` references, since the CLI's ACP reports
/// no MCP servers. Only names leave this function.
pub(crate) fn mcp_server_names(home: &Path) -> Vec<String> {
    let path = home.join(".gemini").join("config").join("mcp_config.json");
    let Ok(root) = read_json_object(&path) else {
        return Vec::new();
    };
    let Some(servers) = root.get("mcpServers").and_then(Value::as_object) else {
        return Vec::new();
    };
    servers
        .iter()
        .filter(|(name, entry)| entry["disabled"] != true && server(name, entry).is_some())
        .map(|(name, _)| name.clone())
        .take(MAX_SERVERS)
        .collect()
}

/// Answers `{agentID, files: [{id, path, exists}]}` with the servers and
/// hooks the files configure and the file each category's changes go to. A
/// file that cannot be read is left out, and so is its target: an edit
/// would have to replace what the CLI keeps there.
pub fn read(params: &Value) -> Result<Snapshot, FunctionError> {
    check_agent(params)?;
    let mut found = Found::default();
    let mut targets = Map::new();
    for (id, path) in given_files(params)? {
        let (category, id) = match id.as_str() {
            MCP => ("mcpServers", MCP),
            HOOKS => ("hooks", HOOKS),
            SETTINGS => continue,
            _ => return Err(unknown_file()),
        };
        let Some(path) = path else {
            continue;
        };
        let root = if path.exists() {
            match read_json_object(&path) {
                Ok(root) => root,
                Err(_) => {
                    found.unreadable += 1;
                    continue;
                }
            }
        } else {
            Map::new()
        };
        if id == MCP {
            found.servers(&root);
        } else {
            found.hooks(&root);
        }
        targets.insert(category.into(), id.into());
    }

    Ok(Snapshot {
        answer: json!({
            "format": "litheAgentConfiguration",
            "version": 0,
            "mcpServers": found.servers,
            "hooks": found.hooks,
            "hookEvents": EVENTS.as_slice(),
            "skills": [],
            "targets": targets,
        }),
        unreadable: found.unreadable,
        skipped: found.skipped,
    })
}

// ---------------------------------------------------------------------------
// Editing.

/// A server the library puts.
struct Server {
    name: String,
    command: Option<String>,
    args: Vec<String>,
    url: Option<String>,
    /// The environment of a stdio server, or the headers of an HTTP one, by
    /// name with their values.
    variables: Map<String, Value>,
    enabled: bool,
}

impl Server {
    fn of(server: &Value) -> Result<Self, FunctionError> {
        let enabled = match &server["enabled"] {
            Value::Null => true,
            Value::Bool(enabled) => *enabled,
            _ => return Err(invalid_params()),
        };
        let put = PutServer::of(server, web_url, || Err(unsupported_transport()))?;
        Ok(Self {
            name: put.name,
            command: put.command,
            args: put.args,
            url: put.url,
            variables: by_name(put.variables),
            enabled,
        })
    }

    /// The entry as the CLI keeps it. An HTTP server keeps the URL key the
    /// entry it replaces used, and `serverUrl`, which `agy mcp add` writes,
    /// otherwise; `disabled` is written when the server is off or the entry
    /// it replaces had it.
    fn entry(&self, existing: Option<&Value>) -> Value {
        let mut entry = Map::new();
        let (key, value) = match (&self.command, &self.url) {
            (Some(command), _) => {
                entry.insert("command".into(), command.clone().into());
                if !self.args.is_empty() {
                    entry.insert("args".into(), self.args.clone().into());
                }
                ("env", &self.variables)
            }
            (None, url) => {
                let key = if existing.is_some_and(|entry| entry.get("url").is_some()) {
                    "url"
                } else {
                    "serverUrl"
                };
                entry.insert(key.into(), url.clone().unwrap_or_default().into());
                ("headers", &self.variables)
            }
        };
        if !value.is_empty() {
            entry.insert(key.into(), Value::Object(value.clone()));
        }
        if !self.enabled || existing.is_some_and(|entry| entry.get("disabled").is_some()) {
            entry.insert("disabled".into(), (!self.enabled).into());
        }
        entry.into()
    }

    /// Whether `existing` is already this server, as `read` reports both.
    fn is(&self, existing: &Value) -> bool {
        let view = |entry: &Value| {
            server(&self.name, entry).map(|mut server| {
                for key in ["environment", "headers"] {
                    if let Some(list) = server.get_mut(key).and_then(Value::as_array_mut) {
                        list.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
                    }
                }
                server
            })
        };
        let wanted = view(&self.entry(Some(existing)));
        wanted.is_some() && view(existing) == wanted
    }
}

/// The hook of a change. Only the tool events take a matcher.
fn put_or_removed(change: &Value) -> Result<Hook, FunctionError> {
    let mut hook = Hook::of(&change["hook"])?;
    hook.matcher = hook.matcher.filter(|matcher| every_tool(matcher).is_some());
    if hook.matcher.is_some() && !hook.grouped() {
        return Err(invalid_params());
    }
    Ok(hook)
}

/// Where the CLI keeps a hook.
impl Hook {
    fn grouped(&self) -> bool {
        TOOL_EVENTS.contains(&self.event.as_str())
    }

    /// Whether `entry` of the hook's event has the hook's matcher.
    fn matches(&self, entry: &Value) -> bool {
        entry_matcher(entry) == Some(self.matcher.as_deref())
    }

    /// Whether a group that is on already runs the hook.
    fn held_by(&self, group: &Map<String, Value>) -> bool {
        let entries = group.get(&self.event).and_then(Value::as_array);
        entries.into_iter().flatten().any(|entry| {
            if self.grouped() {
                self.matches(entry)
                    && entry["hooks"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .any(|handler| handler_runs(handler, &self.command))
            } else {
                handler_runs(entry, &self.command)
            }
        })
    }
}

enum Change {
    PutServer(Server),
    RemoveServer(String),
    PutHook(Hook),
    RemoveHook(Hook),
}

impl Change {
    fn of(change: &Value) -> Result<Self, FunctionError> {
        match (change["category"].as_str(), change["op"].as_str()) {
            (Some("mcpServers"), Some("put")) => Server::of(&change["server"]).map(Self::PutServer),
            (Some("mcpServers"), Some("remove")) => change["name"]
                .as_str()
                .filter(|name| name_ok(name))
                .map(|name| Self::RemoveServer(name.to_string()))
                .ok_or_else(invalid_params),
            (Some("hooks"), Some("put")) => put_or_removed(change).map(Self::PutHook),
            (Some("hooks"), Some("remove")) => put_or_removed(change).map(Self::RemoveHook),
            _ => Err(invalid_params()),
        }
    }
}

/// Answers `{agentID, file: {id, staging, exists}, change}` after changing
/// the staged copy, or leaving it when it already holds what is asked.
pub fn edit(params: &Value) -> Result<Value, FunctionError> {
    check_agent(params)?;
    let id = params["file"]["id"].as_str().ok_or_else(invalid_params)?;
    match id {
        MCP | HOOKS => {}
        SETTINGS => return Err(wrong_file()),
        _ => return Err(unknown_file()),
    }
    let staged = Staged::of(&params["file"])?;
    let change = Change::of(&params["change"])?;
    let text = if staged.exists {
        read_text(&staged.path)?
    } else {
        String::new()
    };
    let mut root = json_object(&text).ok_or_else(invalid_file)?;
    let changed = match (id, &change) {
        (MCP, Change::PutServer(server)) => put_server(&mut root, server)?,
        (MCP, Change::RemoveServer(name)) => {
            remove_entry(&mut root, "mcpServers", name)?;
            true
        }
        (HOOKS, Change::PutHook(hook)) => put_hook(&mut root, hook)?,
        (HOOKS, Change::RemoveHook(hook)) => remove_hook(&mut root, hook)?,
        _ => return Err(wrong_file()),
    };
    if changed {
        let line_break = text.trim().is_empty() || text.ends_with('\n');
        let written = json_text(root, &indent_of(&text), line_break)?;
        fs::write(&staged.path, written).map_err(|_| write_failed())?;
    }
    Ok(configuration_edited(changed))
}

/// Makes `mcpServers.<name>` exactly the server, replacing a server of that
/// name where it stands.
fn put_server(root: &mut Map<String, Value>, server: &Server) -> Result<bool, FunctionError> {
    let servers = root
        .entry("mcpServers")
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or_else(invalid_file)?;
    let existing = servers.get(&server.name);
    if existing.is_some_and(|entry| server.is(entry)) {
        return Ok(false);
    }
    let entry = server.entry(existing);
    servers.insert(server.name.clone(), entry);
    Ok(true)
}

/// Adds the hook to Lithe's own group, `lithe`, unless a group that is on
/// already runs it. When the user switched `lithe` off, the hook goes to
/// the first of `lithe-2`, `lithe-3`, … that is absent or on, so it runs.
fn put_hook(root: &mut Map<String, Value>, hook: &Hook) -> Result<bool, FunctionError> {
    let held = root
        .values()
        .filter_map(Value::as_object)
        .filter(|group| group_on(group))
        .any(|group| hook.held_by(group));
    if held {
        return Ok(false);
    }
    let name = (1..=MAX_GROUP_TRIES)
        .map(|n| match n {
            1 => LITHE_GROUP.to_string(),
            n => format!("{LITHE_GROUP}-{n}"),
        })
        .find(|name| match root.get(name) {
            None => true,
            Some(Value::Object(group)) => group_on(group),
            Some(_) => false,
        })
        .ok_or_else(invalid_file)?;
    let group = root
        .entry(name)
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or_else(invalid_file)?;
    let entries = group
        .entry(hook.event.clone())
        .or_insert_with(|| Value::Array(Vec::new()))
        .as_array_mut()
        .ok_or_else(invalid_file)?;
    if !hook.grouped() {
        entries.push(hook.handler());
        return Ok(true);
    }
    let same_matcher = entries
        .iter_mut()
        .filter(|entry| hook.matches(entry))
        .find_map(|entry| entry.get_mut("hooks").and_then(Value::as_array_mut));
    match same_matcher {
        Some(handlers) => handlers.push(hook.handler()),
        None => entries.push(json!({
            "matcher": hook.matcher.as_deref().unwrap_or("*"),
            "hooks": [hook.handler()],
        })),
    }
    Ok(true)
}

/// Removes the handlers that run the hook's command for its event and
/// matcher from every group that is on, then an entry, an event list and a
/// group the removal empties.
fn remove_hook(root: &mut Map<String, Value>, hook: &Hook) -> Result<bool, FunctionError> {
    let mut removed = 0;
    let mut emptied = Vec::new();
    for (name, group) in root.iter_mut() {
        let Some(group) = group.as_object_mut() else {
            continue;
        };
        if !group_on(group) {
            continue;
        }
        let Some(entries) = group.get_mut(&hook.event).and_then(Value::as_array_mut) else {
            continue;
        };
        let before = removed;
        if hook.grouped() {
            entries.retain_mut(|entry| {
                if !hook.matches(entry) {
                    return true;
                }
                let Some(handlers) = entry.get_mut("hooks").and_then(Value::as_array_mut) else {
                    return true;
                };
                let count = handlers.len();
                handlers.retain(|handler| !handler_runs(handler, &hook.command));
                removed += count - handlers.len();
                count == handlers.len() || !handlers.is_empty()
            });
        } else {
            let count = entries.len();
            entries.retain(|handler| !handler_runs(handler, &hook.command));
            removed += count - entries.len();
        }
        if removed == before {
            continue;
        }
        if entries.is_empty() {
            group.shift_remove(&hook.event);
        }
        if group.keys().all(|key| key == "enabled") {
            emptied.push(name.clone());
        }
    }
    if removed == 0 {
        return Err(not_found());
    }
    for name in emptied {
        root.shift_remove(&name);
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::limits::{command_ok, timeout_seconds};
    use crate::variables::{variable_name, MAX_NAMES};
    use std::collections::BTreeSet;

    /// A directory of its own for one test, removed after it.
    struct Scratch(crate::scratch::Scratch);

    impl Scratch {
        fn new() -> Self {
            Self(crate::scratch::Scratch::new("agy-configuration"))
        }

        fn path(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }

        fn write(&self, name: &str, text: &str) {
            fs::write(self.path(name), text).expect("write");
        }

        fn text(&self, name: &str) -> String {
            fs::read_to_string(self.path(name)).expect("read")
        }

        fn read(&self) -> Snapshot {
            let file = |id: &str, name: &str| {
                json!({ "id": id, "path": self.path(name).to_string_lossy(),
                        "exists": self.path(name).exists() })
            };
            let snapshot = read(&json!({ "agentID": AGENT, "files": [
                file(MCP, "mcp_config.json"),
                file(HOOKS, "hooks.json"),
                file(SETTINGS, "settings.json"),
            ] }))
            .unwrap_or_else(|error| panic!("{}", code(&error)));
            conforms(&snapshot.answer);
            snapshot
        }

        /// `edit` as Core sends it, the file standing in for its staged copy.
        fn edit(&self, id: &str, change: Value) -> Result<bool, String> {
            let name = if id == MCP {
                "mcp_config.json"
            } else {
                "hooks.json"
            };
            let answer = edit(&json!({ "agentID": AGENT,
                "file": { "id": id, "staging": self.path(name).to_string_lossy(),
                          "exists": self.path(name).exists() },
                "change": change }))
            .map_err(|error| code(&error))?;
            assert_eq!(answer["format"], "litheAgentConfigurationEdit");
            assert_eq!(answer["version"], 0);
            Ok(answer["changed"] == true)
        }
    }

    fn code(error: &FunctionError) -> String {
        let text = format!("{error:?}");
        text.split('"')
            .find(|part| part.starts_with("antigravity.configuration."))
            .unwrap_or(&text)
            .to_string()
    }

    fn known(value: &Value, keys: &[&str]) {
        for key in value.as_object().expect("object").keys() {
            assert!(keys.contains(&key.as_str()), "unexpected {key} in {value}");
        }
    }

    /// The rules Core's agent library applies to a `read` answer that this
    /// plugin can break: closed field sets, `args` and `[{name, value?}]`
    /// variables, never both values and names, an origin on every item,
    /// timeouts Core keeps and targets naming declared files.
    fn conforms(answer: &Value) {
        known(
            answer,
            &[
                "format",
                "version",
                "mcpServers",
                "hooks",
                "hookEvents",
                "skills",
                "targets",
            ],
        );
        assert_eq!(answer["format"], "litheAgentConfiguration");
        assert_eq!(answer["version"], 0);
        for server in answer["mcpServers"].as_array().expect("servers") {
            known(
                server,
                &[
                    "name",
                    "transport",
                    "command",
                    "args",
                    "url",
                    "environment",
                    "headers",
                    "enabled",
                    "origin",
                ],
            );
            assert!(name_ok(server["name"].as_str().expect("name")));
            assert_eq!(server["origin"], "user");
            match server["transport"].as_str().expect("transport") {
                "stdio" => {
                    assert!(command_ok(server["command"].as_str().expect("command")));
                    assert!(server.get("url").is_none() && server.get("headers").is_none());
                }
                "http" => {
                    assert!(web_url(server["url"].as_str().expect("url")));
                    assert!(server.get("command").is_none() && server.get("args").is_none());
                }
                other => panic!("transport {other}"),
            }
            for key in ["environment", "headers"] {
                let Some(list) = server.get(key) else {
                    continue;
                };
                let list = list.as_array().expect("variables");
                assert!(!list.is_empty() && list.len() <= MAX_NAMES);
                for variable in list {
                    known(variable, &["name", "value"]);
                    assert!(variable_name(variable["name"].as_str().expect("name")));
                }
            }
            if let Some(enabled) = server.get("enabled") {
                assert_eq!(enabled, false);
            }
        }
        for hook in answer["hooks"].as_array().expect("hooks") {
            known(
                hook,
                &["event", "matcher", "command", "timeoutSeconds", "origin"],
            );
            assert!(EVENTS.contains(&hook["event"].as_str().expect("event")));
            assert!(command_ok(hook["command"].as_str().expect("command")));
            assert_eq!(hook["origin"], "user");
            if let Some(matcher) = hook.get("matcher") {
                let matcher = matcher.as_str().expect("matcher");
                assert!(every_tool(matcher).is_some(), "{matcher}");
                assert!(TOOL_EVENTS.contains(&hook["event"].as_str().expect("event")));
            }
            if let Some(timeout) = hook.get("timeoutSeconds") {
                assert!(timeout_seconds(timeout).is_some());
            }
        }
        known(&answer["targets"], &["mcpServers", "hooks"]);
        if let Some(file) = answer["targets"].get("mcpServers") {
            assert_eq!(file, MCP);
        }
        if let Some(file) = answer["targets"].get("hooks") {
            assert_eq!(file, HOOKS);
        }
    }

    fn named<'a>(answer: &'a Value, name: &str) -> &'a Value {
        answer["mcpServers"]
            .as_array()
            .expect("servers")
            .iter()
            .find(|server| server["name"] == name)
            .unwrap_or_else(|| panic!("no {name}"))
    }

    /// `(event, matcher, command)` of each hook.
    fn hooks(snapshot: &Snapshot) -> Vec<(String, Option<String>, String)> {
        snapshot.answer["hooks"]
            .as_array()
            .expect("hooks")
            .iter()
            .map(|hook| {
                (
                    hook["event"].as_str().expect("event").to_string(),
                    hook["matcher"].as_str().map(str::to_string),
                    hook["command"].as_str().expect("command").to_string(),
                )
            })
            .collect()
    }

    /// `mcp_config.json` as `agy mcp add` and `agy mcp disable` leave it.
    const MCP_FILE: &str = r#"{
  "mcpServers": {
    "notion": {
      "serverUrl": "https://mcp.notion.com/mcp"
    },
    "memory": {
      "args": ["--stdio", "--root", "/Users/someone/memory"],
      "command": "node",
      "disabled": false,
      "env": { "TOKEN": "secret", "BAD NAME": "x", "COUNT": 3 }
    },
    "off": {
      "disabled": true,
      "headers": { "Authorization": "Bearer t", "authorization": "dup", "X-Line": "a\nb" },
      "url": "https://off.example/mcp"
    },
    "sse-only": { "type": "sse" },
    "blank": { "command": "  " }
  }
}
"#;

    /// `hooks.json` as Orca's status hooks and a switched-off group leave it.
    const HOOKS_FILE: &str = r#"{
    "orca-status": {
        "PreInvocation": [
            { "type": "command", "command": "if [ -n \"$ORCA_PANE_KEY\" ]; then\n  /bin/sh ~/.orca/agent-hooks/antigravity-hook.sh pre-invocation\nfi", "timeout": 10 }
        ],
        "Stop": [
            { "type": "command", "command": "/bin/sh ~/.orca/agent-hooks/antigravity-hook.sh stop", "timeout": 0 }
        ],
        "PreToolUse": [
            { "matcher": "*", "hooks": [ { "type": "command", "command": "orca pre-tool", "timeout": 10 } ] },
            { "matcher": "run_command", "hooks": [ { "command": "lint" }, { "type": "prompt", "command": "nope" } ] }
        ],
        "PostToolUse": [
            { "matcher": "", "hooks": [ { "type": "command", "command": "orca post-tool" } ] }
        ]
    },
    "safety-gate": {
        "enabled": false,
        "SessionStart": [ { "command": "never runs" } ]
    },
    "Stop": [ { "command": "an event outside any group" } ]
}
"#;

    #[test]
    fn reads_servers_and_hooks_in_core_terms() {
        let scratch = Scratch::new();
        scratch.write("mcp_config.json", MCP_FILE);
        scratch.write("hooks.json", HOOKS_FILE);
        let snapshot = scratch.read();
        let answer = &snapshot.answer;

        assert_eq!(answer["hookEvents"].as_array().map(Vec::len), Some(6));
        assert_eq!(
            answer["targets"],
            json!({ "mcpServers": MCP, "hooks": HOOKS })
        );
        assert_eq!(answer["skills"], json!([]));

        let names: Vec<&str> = answer["mcpServers"]
            .as_array()
            .expect("servers")
            .iter()
            .filter_map(|server| server["name"].as_str())
            .collect();
        assert_eq!(names, ["notion", "memory", "off"]);
        assert_eq!(
            named(answer, "notion"),
            &json!({ "name": "notion", "transport": "http",
                     "url": "https://mcp.notion.com/mcp", "origin": "user" })
        );
        assert_eq!(
            named(answer, "memory"),
            &json!({ "name": "memory", "transport": "stdio", "command": "node",
                     "args": ["--stdio", "--root", "/Users/someone/memory"],
                     "environment": [{ "name": "TOKEN", "value": "secret" }, { "name": "COUNT" }],
                     "origin": "user" })
        );
        assert_eq!(
            named(answer, "off"),
            &json!({ "name": "off", "transport": "http", "url": "https://off.example/mcp",
                     "headers": [{ "name": "Authorization", "value": "Bearer t" }, { "name": "X-Line" }],
                     "enabled": false, "origin": "user" })
        );
        // `sse-only` and `blank`.
        assert_eq!(snapshot.skipped, 2);
        assert_eq!(snapshot.unreadable, 0);

        let found = hooks(&snapshot);
        let some = |s: &str| Some(s.to_string());
        assert_eq!(
            found,
            [
                ("PreInvocation".into(), None,
                 "if [ -n \"$ORCA_PANE_KEY\" ]; then\n  /bin/sh ~/.orca/agent-hooks/antigravity-hook.sh pre-invocation\nfi".into()),
                ("Stop".into(), None, "/bin/sh ~/.orca/agent-hooks/antigravity-hook.sh stop".into()),
                ("PreToolUse".into(), None, "orca pre-tool".into()),
                ("PreToolUse".into(), some("run_command"), "lint".into()),
                ("PostToolUse".into(), None, "orca post-tool".into()),
            ]
        );
        // A timeout of 0 is not one Core keeps; the CLI's default applies.
        assert!(answer["hooks"][1].get("timeoutSeconds").is_none());
        assert_eq!(answer["hooks"][0]["timeoutSeconds"], 10);
    }

    #[test]
    fn sessions_offer_the_servers_that_are_on() {
        let home = Scratch::new();
        assert!(mcp_server_names(&home.0).is_empty(), "no file, no servers");
        fs::create_dir_all(home.path(".gemini/config")).expect("config dir");
        home.write(".gemini/config/mcp_config.json", MCP_FILE);
        assert_eq!(mcp_server_names(&home.0), ["notion", "memory"]);
        home.write(".gemini/config/mcp_config.json", "{ not json");
        assert!(mcp_server_names(&home.0).is_empty());
    }

    #[test]
    fn a_broken_file_is_unreadable_and_loses_its_target() {
        let scratch = Scratch::new();
        scratch.write("mcp_config.json", "{ not json");
        scratch.write("hooks.json", "[]");
        let snapshot = scratch.read();
        assert_eq!(snapshot.unreadable, 2);
        assert_eq!(snapshot.answer["targets"], json!({}));

        // Missing files are empty and can be created.
        let scratch = Scratch::new();
        let snapshot = scratch.read();
        assert_eq!(snapshot.unreadable, 0);
        assert_eq!(
            snapshot.answer["targets"],
            json!({ "mcpServers": MCP, "hooks": HOOKS })
        );
    }

    #[test]
    fn puts_and_removes_servers_as_the_cli_writes_them() {
        let scratch = Scratch::new();
        let stdio = json!({ "category": "mcpServers", "op": "put", "server": {
            "name": "files", "transport": "stdio", "command": "npx",
            "args": ["-y", "server-files"],
            "environment": [{ "name": "ROOT", "value": "/tmp" }] } });
        assert_eq!(scratch.edit(MCP, stdio.clone()), Ok(true));
        assert_eq!(
            serde_json::from_str::<Value>(&scratch.text("mcp_config.json")).expect("json"),
            json!({ "mcpServers": { "files": {
                "command": "npx", "args": ["-y", "server-files"], "env": { "ROOT": "/tmp" } } } })
        );
        assert!(scratch.text("mcp_config.json").ends_with("}\n"));
        assert_eq!(scratch.edit(MCP, stdio), Ok(false));

        // The library's view of the server shows what was put.
        let snapshot = scratch.read();
        assert_eq!(
            named(&snapshot.answer, "files")["environment"],
            json!([{ "name": "ROOT", "value": "/tmp" }])
        );

        // An existing `url` entry keeps its key; switching it off writes
        // `disabled`, and switching it on again keeps the key at false.
        scratch.write(
            "mcp_config.json",
            "{\n    \"mcpServers\": {\n        \"web\": { \"url\": \"https://a.example/mcp\" }\n    }\n}",
        );
        let web = |enabled: bool| {
            json!({ "category": "mcpServers", "op": "put", "server": {
            "name": "web", "transport": "http", "url": "https://b.example/mcp",
            "headers": [{ "name": "X-Key", "value": "k" }], "enabled": enabled } })
        };
        assert_eq!(scratch.edit(MCP, web(false)), Ok(true));
        let text = scratch.text("mcp_config.json");
        assert!(text.contains("\n        \"web\""), "{text}");
        assert!(!text.ends_with('\n'));
        assert_eq!(
            serde_json::from_str::<Value>(&text).expect("json")["mcpServers"]["web"],
            json!({ "url": "https://b.example/mcp", "headers": { "X-Key": "k" }, "disabled": true })
        );
        assert_eq!(named(&scratch.read().answer, "web")["enabled"], false);
        assert_eq!(scratch.edit(MCP, web(true)), Ok(true));
        assert_eq!(
            serde_json::from_str::<Value>(&scratch.text("mcp_config.json")).expect("json")
                ["mcpServers"]["web"]["disabled"],
            false
        );
        assert!(named(&scratch.read().answer, "web")
            .get("enabled")
            .is_none());

        // A new HTTP server is written with `serverUrl`, as `agy mcp add` does.
        let put = json!({ "category": "mcpServers", "op": "put", "server": {
            "name": "new", "transport": "http", "url": "https://c.example/mcp" } });
        assert_eq!(scratch.edit(MCP, put), Ok(true));
        assert_eq!(
            serde_json::from_str::<Value>(&scratch.text("mcp_config.json")).expect("json")
                ["mcpServers"]["new"],
            json!({ "serverUrl": "https://c.example/mcp" })
        );

        let remove = json!({ "category": "mcpServers", "op": "remove", "name": "web" });
        assert_eq!(scratch.edit(MCP, remove.clone()), Ok(true));
        assert_eq!(
            scratch.edit(MCP, remove),
            Err("antigravity.configuration.notFound".into())
        );

        let sse = json!({ "category": "mcpServers", "op": "put", "server": {
            "name": "s", "transport": "sse", "url": "https://s.example/sse" } });
        assert_eq!(
            scratch.edit(MCP, sse),
            Err("antigravity.configuration.unsupportedTransport".into())
        );
    }

    #[test]
    fn puts_and_removes_hooks_in_named_groups() {
        let scratch = Scratch::new();
        scratch.write("hooks.json", HOOKS_FILE);
        let put = |event: &str, matcher: Option<&str>, command: &str| {
            let mut hook = json!({ "event": event, "command": command });
            if let Some(matcher) = matcher {
                hook["matcher"] = matcher.into();
            }
            json!({ "category": "hooks", "op": "put", "hook": hook })
        };
        let remove = |event: &str, matcher: Option<&str>, command: &str| {
            let mut change = put(event, matcher, command);
            change["op"] = "remove".into();
            change
        };

        // Orca's every-tool hook is already there.
        assert_eq!(
            scratch.edit(HOOKS, put("PreToolUse", None, "orca pre-tool")),
            Ok(false)
        );
        // A hook only the switched-off group holds is added to Lithe's group.
        assert_eq!(
            scratch.edit(HOOKS, put("SessionStart", None, "never runs")),
            Ok(true)
        );
        assert_eq!(
            scratch.edit(HOOKS, put("PostToolUse", Some("run_command"), "fmt")),
            Ok(true)
        );
        assert_eq!(
            scratch.edit(HOOKS, put("PostToolUse", None, "log")),
            Ok(true)
        );
        let root: Value = serde_json::from_str(&scratch.text("hooks.json")).expect("json");
        assert_eq!(
            root["lithe"],
            json!({
                "SessionStart": [{ "type": "command", "command": "never runs" }],
                "PostToolUse": [
                    { "matcher": "run_command", "hooks": [{ "type": "command", "command": "fmt" }] },
                    { "matcher": "*", "hooks": [{ "type": "command", "command": "log" }] }
                ]
            })
        );
        // The file keeps its four-space indent and other groups.
        assert!(scratch
            .text("hooks.json")
            .contains("\n    \"lithe\": {\n        \""));
        assert_eq!(root["safety-gate"]["enabled"], false);

        let found = hooks(&scratch.read());
        assert!(found.contains(&("SessionStart".into(), None, "never runs".into())));
        assert!(found.contains(&(
            "PostToolUse".into(),
            Some("run_command".into()),
            "fmt".into()
        )));
        assert!(found.contains(&("PostToolUse".into(), None, "log".into())));

        // Only tool events take a matcher; unknown events are refused.
        assert_eq!(
            scratch.edit(HOOKS, put("Stop", Some("x"), "y")),
            Err("antigravity.configuration.invalidParams".into())
        );
        assert_eq!(
            scratch.edit(HOOKS, put("UserPromptSubmit", None, "y")),
            Err("antigravity.configuration.unsupportedEvent".into())
        );

        // Removing Orca's every-tool hook leaves its other entries.
        assert_eq!(
            scratch.edit(HOOKS, remove("PreToolUse", None, "orca pre-tool")),
            Ok(true)
        );
        let root: Value = serde_json::from_str(&scratch.text("hooks.json")).expect("json");
        assert_eq!(
            root["orca-status"]["PreToolUse"].as_array().map(Vec::len),
            Some(1)
        );
        // Removing the last hooks of Lithe's group removes the group.
        for change in [
            remove("SessionStart", None, "never runs"),
            remove("PostToolUse", Some("run_command"), "fmt"),
            remove("PostToolUse", Some("*"), "log"),
        ] {
            assert_eq!(scratch.edit(HOOKS, change), Ok(true));
        }
        let root: Value = serde_json::from_str(&scratch.text("hooks.json")).expect("json");
        assert!(root.get("lithe").is_none());
        // The switched-off group is left alone.
        assert_eq!(
            root["safety-gate"]["SessionStart"][0]["command"],
            "never runs"
        );
        assert_eq!(
            scratch.edit(HOOKS, remove("Stop", None, "missing")),
            Err("antigravity.configuration.notFound".into())
        );
    }

    #[test]
    fn a_switched_off_lithe_group_sends_hooks_to_the_next() {
        let scratch = Scratch::new();
        scratch.write("hooks.json", r#"{"lithe":{"enabled":false}}"#);
        let change = json!({ "category": "hooks", "op": "put",
                             "hook": { "event": "Stop", "command": "done", "timeoutSeconds": 5 } });
        assert_eq!(scratch.edit(HOOKS, change), Ok(true));
        let root: Value = serde_json::from_str(&scratch.text("hooks.json")).expect("json");
        assert_eq!(
            root["lithe-2"]["Stop"],
            json!([{ "type": "command", "command": "done", "timeout": 5 }])
        );
    }

    #[test]
    fn refuses_requests_core_does_not_send() {
        let scratch = Scratch::new();
        // The shape this plugin once expected.
        let old = edit(&json!({ "agentID": AGENT, "fileID": MCP,
            "path": scratch.path("mcp_config.json").to_string_lossy(),
            "change": { "kind": "putMcpServer" } }));
        assert_eq!(
            old.map_err(|e| code(&e)).err().as_deref(),
            Some("antigravity.configuration.invalidParams")
        );
        let hook_in_mcp = json!({ "category": "hooks", "op": "put",
                                  "hook": { "event": "Stop", "command": "x" } });
        assert_eq!(
            scratch.edit(MCP, hook_in_mcp),
            Err("antigravity.configuration.wrongFile".into())
        );
        let settings = edit(&json!({ "agentID": AGENT,
            "file": { "id": SETTINGS, "staging": scratch.path("s.json").to_string_lossy(),
                      "exists": false },
            "change": { "category": "hooks", "op": "remove",
                        "hook": { "event": "Stop", "command": "x" } } }));
        assert_eq!(
            settings.map_err(|e| code(&e)).err().as_deref(),
            Some("antigravity.configuration.wrongFile")
        );
        let other_agent = read(&json!({ "agentID": "codex", "files": [] }));
        assert!(other_agent.is_err());
        let names: BTreeSet<&str> = EVENTS.into_iter().collect();
        assert_eq!(names.len(), EVENTS.len());
    }
}
