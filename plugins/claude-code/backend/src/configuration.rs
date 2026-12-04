//! What Claude Code is configured with, for Lithe's agent library.
//!
//! The manifest declares two files in Claude Code's own formats: the global
//! state file `.claude.json` (`state`), whose top-level `mcpServers` are the
//! user's MCP servers, and the user's `settings.json` (`settings`), whose
//! `hooks` are the user's hooks and whose `enabledPlugins` turns Claude Code
//! plugins on. `read` reports those servers and hooks and what the enabled
//! plugins add: their servers, hooks and skills, and the variables of
//! `settings.json`'s `env`, which Claude Code gives the processes it starts.
//! Core reads the user's own skills and `CLAUDE.md` from the manifest's
//! roots; the subagents, commands and rules of the declared directories are
//! read in [`crate::documents`]. `edit` applies one
//! change to a staged copy of one file and keeps everything else it holds,
//! in its order and layout; Core copies the file, checks that the change
//! shows and replaces the file, so the backend never learns a file's own
//! path from `edit` and writes only the copy.
//!
//! `.claude.json` is also where the CLI keeps its state: the signed-in
//! account and every project's history. The backend takes only
//! `mcpServers` from it, and an edit writes the rest back as it was without
//! looking at it.

use std::collections::BTreeSet;
use std::fs;
use std::io::Read as _;
use std::path::{Component, Path, PathBuf};

use lithe_plugin_sdk::{FunctionError, PluginError};
use serde::Serialize as _;
use serde_json::{json, Map, Value};

use crate::documents;
use crate::launch::AGENT;
use crate::text::one_line;

pub const READ: &str = "claude.configuration.read";
pub const EDIT: &str = "claude.configuration.edit";
/// The file ID of `.claude.json`.
pub const STATE: &str = "state";
/// The file ID of `settings.json`.
pub const SETTINGS: &str = "settings";

/// The events Claude Code 2.1.332 runs hooks for, as its settings name them.
pub const EVENTS: [&str; 34] = [
    "PreToolUse",
    "PostToolUse",
    "PostToolUseFailure",
    "PostToolBatch",
    "Notification",
    "UserPromptSubmit",
    "UserPromptExpansion",
    "SessionStart",
    "SessionEnd",
    "Stop",
    "StopFailure",
    "SubagentStart",
    "SubagentStop",
    "PreCompact",
    "PostCompact",
    "PreModelSwitch",
    "PostModelSwitch",
    "PermissionRequest",
    "PermissionDenied",
    "Setup",
    "TeammateIdle",
    "TaskCreated",
    "TaskCompleted",
    "Elicitation",
    "ElicitationResult",
    "ConfigChange",
    "WorktreeCreate",
    "WorktreeRemove",
    "InstructionsLoaded",
    "CwdChanged",
    "FileChanged",
    "DirectoryAdded",
    "MessageDisplay",
    "PreSkillShellCommand",
];

/// The largest `.claude.json` read: it holds every project's history.
pub(crate) const MAX_STATE: u64 = 64 * 1024 * 1024;
/// The largest settings file read, and the largest file Core copies for an
/// edit.
pub(crate) const MAX_FILE: u64 = 16 * 1024 * 1024;
const MAX_PLUGIN_FILE: u64 = 4 * 1024 * 1024;
/// A larger `SKILL.md` is a skill without a description, as Core reads it.
const MAX_SKILL_FILE: u64 = 64 * 1024;
const MAX_ENTRIES: usize = 512;
const MAX_PLUGINS: usize = 128;
// What Core accepts in a snapshot.
const MAX_SERVERS: usize = 256;
const MAX_HOOKS: usize = 256;
const MAX_SKILLS: usize = 512;
const MAX_VARIABLES: usize = 256;
const MAX_ARGS: usize = 64;
const MAX_NAMES: usize = 64;
/// The longest value of a variable or header Core keeps: 32 KiB.
const MAX_VALUE_BYTES: usize = 32 * 1024;
const MAX_NAME_CHARS: usize = 128;
const MAX_TEXT_BYTES: usize = 4096;
const MAX_DESCRIPTION_CHARS: usize = 1024;
const MAX_TIMEOUT_SECONDS: u64 = 86_400;

pub(crate) fn refusal(code: &'static str, message: &'static str) -> FunctionError {
    PluginError::new(code, message).into()
}

pub(crate) fn unknown_agent() -> FunctionError {
    refusal(
        "claude.configuration.unknownAgent",
        "This plugin configures only the claude agent.",
    )
}

pub(crate) fn invalid_params() -> FunctionError {
    refusal(
        "claude.configuration.invalidParams",
        "The request does not name the files or the change as Core sends them.",
    )
}

pub(crate) fn unknown_file() -> FunctionError {
    refusal(
        "claude.configuration.unknownFile",
        "The file is not one the plugin declares.",
    )
}

fn wrong_file() -> FunctionError {
    refusal(
        "claude.configuration.wrongFile",
        "MCP servers go to .claude.json and hooks to settings.json.",
    )
}

pub(crate) fn unreadable_file() -> FunctionError {
    refusal(
        "claude.configuration.unreadableFile",
        "A Claude Code configuration file could not be read.",
    )
}

pub(crate) fn invalid_file() -> FunctionError {
    refusal(
        "claude.configuration.invalidFile",
        "A Claude Code configuration file is not JSON of Claude Code's shape.",
    )
}

fn unsupported_event() -> FunctionError {
    refusal(
        "claude.configuration.unsupportedEvent",
        "Claude Code runs no hooks for this event.",
    )
}

fn not_found() -> FunctionError {
    refusal(
        "claude.configuration.notFound",
        "The file holds no such server or hook.",
    )
}

pub(crate) fn write_failed() -> FunctionError {
    refusal(
        "claude.configuration.writeFailed",
        "The staged copy could not be written.",
    )
}

/// Where Claude Code keeps what the declared files do not hold: its
/// plugins.
pub struct Places {
    /// `$CLAUDE_CONFIG_DIR`, or `~/.claude`.
    pub config: Option<PathBuf>,
}

impl Places {
    /// The places of the user running the backend, as the CLI finds them.
    pub fn of_this_user() -> Self {
        let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
            .map(PathBuf::from)
            .filter(|home| home.is_absolute());
        let config = std::env::var_os("CLAUDE_CONFIG_DIR")
            .filter(|dir| !dir.is_empty())
            .map(PathBuf::from)
            .filter(|dir| dir.is_absolute())
            .or_else(|| home.map(|home| home.join(".claude")));
        Self { config }
    }
}

/// Why a bounded read failed.
pub(crate) enum Failure {
    /// Larger than the bound.
    TooLarge,
    /// Not text.
    Invalid,
    /// Anything else, a directory included.
    Unreadable,
}

/// The text of the file at `path`, following links; `None` when nothing is
/// there.
pub(crate) fn read_text(path: &Path, max: u64) -> Result<Option<String>, Failure> {
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(Failure::Unreadable),
    };
    if !file.metadata().map_err(|_| Failure::Unreadable)?.is_file() {
        return Err(Failure::Unreadable);
    }
    let mut bytes = Vec::new();
    file.take(max + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Failure::Unreadable)?;
    if bytes.len() as u64 > max {
        return Err(Failure::TooLarge);
    }
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|_| Failure::Invalid)
}

/// The object a JSON file holds; an empty file is an empty object.
pub(crate) fn json_object(text: &str) -> Option<Map<String, Value>> {
    if text.trim().is_empty() {
        return Some(Map::new());
    }
    match serde_json::from_str(text) {
        Ok(Value::Object(root)) => Some(root),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// The limits Core applies to a snapshot.

/// A name: 1–128 characters without leading or trailing spaces or control
/// characters.
pub(crate) fn name_ok(name: &str) -> bool {
    let count = name.chars().count();
    (1..=MAX_NAME_CHARS).contains(&count)
        && name.trim() == name
        && !name.chars().any(char::is_control)
}

/// A command, URL, matcher or argument: at most 4 KiB without NUL.
fn text_ok(text: &str) -> bool {
    text.len() <= MAX_TEXT_BYTES && !text.contains('\0')
}

fn command_ok(command: &str) -> bool {
    text_ok(command) && !command.trim().is_empty()
}

fn web_url(url: &str) -> bool {
    text_ok(url) && (url.starts_with("http://") || url.starts_with("https://"))
}

/// The name of an environment variable or a header, never its value.
fn variable_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME_CHARS
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// The name of a library environment variable: 1–128 ASCII letters, digits
/// and `_`, not starting with a digit.
fn library_variable(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME_CHARS
        && !name.starts_with(|c: char| c.is_ascii_digit())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// `text` as a name to show: one line of at most 128 characters.
fn display_name(text: &str) -> Option<String> {
    let line: String = one_line(text).chars().take(MAX_NAME_CHARS).collect();
    let line = line.trim_end();
    (!line.is_empty()).then(|| line.to_string())
}

fn description(text: &str) -> Option<String> {
    let line: String = one_line(text).chars().take(MAX_DESCRIPTION_CHARS).collect();
    let line = line.trim_end();
    (!line.is_empty()).then(|| line.to_string())
}

/// A list of strings; an absent list is empty and anything else is `None`.
fn strings(value: &Value) -> Option<Vec<&str>> {
    match value {
        Value::Null => Some(Vec::new()),
        Value::Array(items) => items.iter().map(Value::as_str).collect(),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Reading.

/// The declared files Core passes: `path` may be a staged copy.
pub(crate) struct Given {
    pub(crate) path: PathBuf,
    pub(crate) exists: bool,
}

pub(crate) fn check_agent(params: &Value) -> Result<(), FunctionError> {
    if params["agentID"] == AGENT {
        Ok(())
    } else {
        Err(unknown_agent())
    }
}

/// `state` and `settings` of `{files: [{id, path, exists}]}`.
pub(crate) fn given_files(params: &Value) -> Result<(Option<Given>, Option<Given>), FunctionError> {
    let files = params["files"].as_array().ok_or_else(invalid_params)?;
    let (mut state, mut settings) = (None, None);
    for file in files {
        let (Some(id), Some(path), Some(exists)) = (
            file["id"].as_str(),
            file["path"].as_str(),
            file["exists"].as_bool(),
        ) else {
            return Err(invalid_params());
        };
        let path = PathBuf::from(path);
        if !path.is_absolute() {
            return Err(invalid_params());
        }
        let slot = match id {
            STATE => &mut state,
            SETTINGS => &mut settings,
            _ => return Err(unknown_file()),
        };
        if slot.replace(Given { path, exists }).is_some() {
            return Err(invalid_params());
        }
    }
    Ok((state, settings))
}

/// Who configured an item: the user, whose files `edit` changes, or a
/// Claude Code plugin, which Lithe only shows.
enum Origin {
    User,
    Plugin(String),
}

impl Origin {
    fn mark(&self, item: &mut Map<String, Value>) {
        match self {
            Self::User => {
                item.insert("origin".into(), "user".into());
            }
            Self::Plugin(provider) => {
                item.insert("origin".into(), "agent".into());
                item.insert("provider".into(), provider.clone().into());
            }
        }
    }
}

/// The variables or headers of a server with their values, distinct and at
/// most 64. A value that is not text Core keeps (not a string, longer than
/// 32 KiB, with a NUL, or a header's with a line break) is left out, and the
/// variable goes by its name alone. The values go to Core and nowhere else:
/// never into a log or an error.
#[derive(Default)]
struct Variables(Vec<Value>);

impl Variables {
    fn of(table: &Value, header: bool) -> Self {
        let mut variables = Self::default();
        for (name, value) in table.as_object().into_iter().flatten() {
            // Header names are the same ignoring ASCII case, as Core takes
            // them; the object's keys are distinct already.
            let known = |known: &Value| {
                header
                    && known["name"]
                        .as_str()
                        .is_some_and(|known| known.eq_ignore_ascii_case(name))
            };
            if !variable_name(name)
                || variables.0.len() >= MAX_NAMES
                || variables.0.iter().any(known)
            {
                continue;
            }
            let mut variable = Map::new();
            variable.insert("name".into(), name.clone().into());
            if let Some(value) = value.as_str().filter(|value| value_ok(value, header)) {
                variable.insert("value".into(), value.into());
            }
            variables.0.push(variable.into());
        }
        variables
    }
}

/// A value Core keeps: at most 32 KiB without NUL, a header's on one line.
fn value_ok(value: &str, header: bool) -> bool {
    value.len() <= MAX_VALUE_BYTES
        && !value.contains('\0')
        && !(header && (value.contains('\n') || value.contains('\r')))
}

/// A server of `mcpServers`, in `.claude.json` or a plugin's `.mcp.json`,
/// as the snapshot gives it; `None` when Core would refuse it or Lithe has
/// no such transport. `type` names the transport, and a server without one
/// is stdio. The values of variables and headers go to Core, which keeps
/// them from everyone else.
fn claude_server(name: &str, entry: &Value) -> Option<Map<String, Value>> {
    let transport = match entry["type"].as_str() {
        None | Some("stdio") => "stdio",
        Some("http") => "http",
        Some("sse") => "sse",
        // WebSocket, the IDE's and the SDK's servers.
        Some(_) => return None,
    };
    if !name_ok(name) {
        return None;
    }
    let mut server = Map::new();
    server.insert("name".into(), name.into());
    server.insert("transport".into(), transport.into());
    let (key, variables) = if transport == "stdio" {
        let command = entry["command"].as_str().filter(|c| command_ok(c))?;
        let args = strings(&entry["args"])?;
        if args.len() > MAX_ARGS || !args.iter().all(|arg| text_ok(arg)) {
            return None;
        }
        server.insert("command".into(), command.into());
        if !args.is_empty() {
            server.insert("args".into(), args.into());
        }
        ("environment", Variables::of(&entry["env"], false))
    } else {
        let url = entry["url"].as_str().filter(|url| web_url(url))?;
        server.insert("url".into(), url.into());
        ("headers", Variables::of(&entry["headers"], true))
    };
    if !variables.0.is_empty() {
        server.insert(key.into(), variables.0.into());
    }
    Some(server)
}

/// A group's matcher; an empty one matches everything, as none does.
fn group_matcher(group: &Value) -> Option<&str> {
    group["matcher"]
        .as_str()
        .filter(|matcher| !matcher.is_empty())
}

/// Whether `handler` is a command handler that runs `command`.
fn handler_runs(handler: &Value, command: &str) -> bool {
    handler["type"] == "command" && handler["command"] == command
}

/// What the files and plugins hold, and what could not be used.
#[derive(Default)]
struct Found {
    servers: Vec<Value>,
    hooks: Vec<Value>,
    skills: Vec<Value>,
    /// Plugin files that could not be read, and a broken `settings.json`.
    unreadable: u64,
    /// Items Core would refuse, or beyond its limits.
    skipped: u64,
}

impl Found {
    fn server(&mut self, server: Option<Map<String, Value>>, origin: &Origin) {
        match server {
            Some(mut server) if self.servers.len() < MAX_SERVERS => {
                origin.mark(&mut server);
                self.servers.push(server.into());
            }
            _ => self.skipped += 1,
        }
    }

    fn servers(&mut self, servers: &Value, origin: &Origin) {
        for (name, entry) in servers.as_object().into_iter().flatten() {
            self.server(claude_server(name, entry), origin);
        }
    }

    /// The command hooks of `{<Event>: [{matcher?, hooks: [handler]}]}`.
    fn hooks(&mut self, events: &Value, origin: &Origin) {
        for (event, groups) in events.as_object().into_iter().flatten() {
            if !EVENTS.contains(&event.as_str()) {
                continue;
            }
            for group in groups.as_array().into_iter().flatten() {
                let matcher = group_matcher(group);
                for handler in group["hooks"].as_array().into_iter().flatten() {
                    // Lithe shows only command handlers, not prompts,
                    // agents or requests.
                    let Some(command) = handler["command"].as_str() else {
                        continue;
                    };
                    if handler["type"] != "command" {
                        continue;
                    }
                    if self.hooks.len() >= MAX_HOOKS
                        || !command_ok(command)
                        || !matcher.is_none_or(text_ok)
                    {
                        self.skipped += 1;
                        continue;
                    }
                    let mut hook = Map::new();
                    hook.insert("event".into(), event.as_str().into());
                    if let Some(matcher) = matcher {
                        hook.insert("matcher".into(), matcher.into());
                    }
                    hook.insert("command".into(), command.into());
                    if let Some(timeout) = handler["timeout"]
                        .as_u64()
                        .filter(|seconds| (1..=MAX_TIMEOUT_SECONDS).contains(seconds))
                    {
                        hook.insert("timeoutSeconds".into(), timeout.into());
                    }
                    origin.mark(&mut hook);
                    self.hooks.push(hook.into());
                }
            }
        }
    }

    /// The variables of `settings.json`'s `env` with their values. A value
    /// that is not text Core keeps is left out, and the variable goes by its
    /// name alone; a name the library cannot hold is skipped. The values go
    /// to Core and nowhere else: never into a log or an error.
    fn environment(&mut self, env: &Value) -> Vec<Value> {
        let mut variables = Vec::new();
        for (name, value) in env.as_object().into_iter().flatten() {
            if !library_variable(name) || variables.len() >= MAX_VARIABLES {
                self.skipped += 1;
                continue;
            }
            let mut variable = Map::new();
            variable.insert("name".into(), name.clone().into());
            if let Some(value) = value.as_str().filter(|value| value_ok(value, false)) {
                variable.insert("value".into(), value.into());
            }
            variable.insert("origin".into(), "user".into());
            variables.push(variable.into());
        }
        variables
    }

    /// The skills in `dir`, one directory with a `SKILL.md` each.
    fn skills_in(&mut self, dir: &Path, provider: &str) {
        for (entry, path) in directories(dir) {
            let text = match read_text(&path.join("SKILL.md"), MAX_SKILL_FILE) {
                Ok(Some(text)) => Some(text),
                Ok(None) => continue,
                Err(Failure::TooLarge | Failure::Invalid) => None,
                Err(Failure::Unreadable) => {
                    self.unreadable += 1;
                    continue;
                }
            };
            let (name, about) = text.as_deref().map(front_matter).unwrap_or_default();
            let Some(name) = name
                .as_deref()
                .and_then(display_name)
                .or_else(|| display_name(&entry))
            else {
                continue;
            };
            if self.skills.len() >= MAX_SKILLS {
                self.skipped += 1;
                continue;
            }
            let mut skill = Map::new();
            skill.insert("name".into(), name.into());
            if let Some(about) = about.as_deref().and_then(description) {
                skill.insert("description".into(), about.into());
            }
            skill.insert("provider".into(), provider.into());
            self.skills.push(skill.into());
        }
    }
}

/// The `name` and `description` of a `SKILL.md`'s front matter, as plain,
/// quoted or block scalars.
fn front_matter(text: &str) -> (Option<String>, Option<String>) {
    let mut lines = text.lines();
    if lines.next().map(str::trim_end) != Some("---") {
        return (None, None);
    }
    let lines: Vec<&str> = lines.take_while(|line| line.trim_end() != "---").collect();
    let field = |key: &str| -> Option<String> {
        let index = lines.iter().position(|line| {
            line.strip_prefix(key)
                .is_some_and(|rest| rest.starts_with(':'))
        })?;
        let value = lines[index][key.len() + 1..].trim();
        if value.starts_with('|') || value.starts_with('>') {
            let block: Vec<&str> = lines[index + 1..]
                .iter()
                .take_while(|line| line.trim().is_empty() || line.starts_with([' ', '\t']))
                .map(|line| line.trim())
                .collect();
            let joint = if value.starts_with('>') { " " } else { "\n" };
            return Some(block.join(joint));
        }
        if let Some(inner) = value.strip_prefix('"').and_then(|v| v.strip_suffix('"')) {
            return Some(inner.replace("\\\"", "\"").replace("\\\\", "\\"));
        }
        if let Some(inner) = value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')) {
            return Some(inner.replace("''", "'"));
        }
        Some(value.to_string())
    };
    (field("name"), field("description"))
}

/// The directories in `dir`, sorted, without links or hidden ones.
fn directories(dir: &Path) -> Vec<(String, PathBuf)> {
    let Ok(read) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found: Vec<(String, PathBuf)> = read
        .filter_map(Result::ok)
        .take(MAX_ENTRIES)
        .filter_map(|entry| {
            let kind = entry.file_type().ok()?;
            let name = entry.file_name().to_str()?.to_string();
            (kind.is_dir() && !name.starts_with('.')).then(|| (name, entry.path()))
        })
        .collect();
    found.sort();
    found
}

/// `relative` inside the plugin's directory, links resolved; `None` when it
/// is missing or leads out of the plugin.
fn plugin_path(root: &Path, relative: &str) -> Option<PathBuf> {
    let relative = Path::new(relative);
    if relative
        .components()
        .any(|part| !matches!(part, Component::Normal(_) | Component::CurDir))
    {
        return None;
    }
    let path = fs::canonicalize(root.join(relative)).ok()?;
    let root = fs::canonicalize(root).ok()?;
    path.starts_with(&root).then_some(path)
}

/// An enabled Claude Code plugin.
struct Plugin {
    provider: String,
    root: PathBuf,
    /// `.claude-plugin/plugin.json`, which may be absent.
    manifest: Value,
}

impl Found {
    fn plugin_json(&mut self, path: &Path) -> Option<Value> {
        match read_text(path, MAX_PLUGIN_FILE) {
            Ok(Some(text)) => match serde_json::from_str::<Value>(&text) {
                Ok(value @ Value::Object(_)) => Some(value),
                _ => {
                    self.unreadable += 1;
                    None
                }
            },
            Ok(None) => None,
            Err(_) => {
                self.unreadable += 1;
                None
            }
        }
    }

    /// The plugins `enabledPlugins` turns on, as `installed_plugins.json`
    /// records them for the user: a plugin installed for one project runs
    /// only there.
    fn plugins(&mut self, settings: &Value, config: &Path) -> Vec<Plugin> {
        let enabled: Vec<&str> = settings["enabledPlugins"]
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(_, on)| **on == true)
            .map(|(id, _)| id.as_str())
            .collect();
        if enabled.is_empty() {
            return Vec::new();
        }
        let Some(installed) =
            self.plugin_json(&config.join("plugins").join("installed_plugins.json"))
        else {
            return Vec::new();
        };
        let mut plugins = Vec::new();
        for id in enabled {
            if plugins.len() >= MAX_PLUGINS {
                break;
            }
            let Some((name, _)) = id.rsplit_once('@') else {
                continue;
            };
            let Some(root) = installed["plugins"][id]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|install| {
                    install["scope"]
                        .as_str()
                        .is_none_or(|scope| scope == "user")
                })
                .find_map(|install| install["installPath"].as_str())
                .map(PathBuf::from)
                .filter(|root| root.is_absolute() && root.is_dir())
            else {
                continue;
            };
            let manifest = plugin_path(&root, ".claude-plugin/plugin.json")
                .and_then(|path| self.plugin_json(&path))
                .unwrap_or_else(|| Value::Object(Map::new()));
            let provider = [
                manifest["displayName"].as_str(),
                manifest["name"].as_str(),
                Some(name),
            ]
            .into_iter()
            .flatten()
            .find_map(display_name)
            .unwrap_or_else(|| name.to_string());
            plugins.push(Plugin {
                provider,
                root,
                manifest,
            });
        }
        plugins
    }

    /// What a plugin keeps in `default` and in what its manifest gives
    /// under `key`, which adds to the default: more files, or the content
    /// inline. A file named twice counts once.
    fn plugin_sources(&mut self, plugin: &Plugin, default: &str, key: &str) -> Vec<Value> {
        let mut paths = vec![default];
        let mut inline = Vec::new();
        let declared = &plugin.manifest[key];
        let items = match declared {
            Value::Array(items) => items.iter().collect(),
            Value::Null => Vec::new(),
            item => vec![item],
        };
        for item in items {
            match item {
                Value::String(path) => paths.push(path),
                Value::Object(_) => inline.push(item.clone()),
                _ => {}
            }
        }
        let mut seen = BTreeSet::new();
        let mut sources = Vec::new();
        for path in paths {
            let Some(path) = plugin_path(&plugin.root, path) else {
                continue;
            };
            if seen.insert(path.clone()) {
                sources.extend(self.plugin_json(&path));
            }
        }
        sources.extend(inline);
        sources
    }

    /// The servers, hooks and skills a plugin brings.
    fn plugin(&mut self, plugin: &Plugin) {
        let origin = Origin::Plugin(plugin.provider.clone());
        for source in self.plugin_sources(plugin, ".mcp.json", "mcpServers") {
            let servers = if source["mcpServers"].is_object() {
                &source["mcpServers"]
            } else {
                &source
            };
            self.servers(servers, &origin);
        }
        for source in self.plugin_sources(plugin, "hooks/hooks.json", "hooks") {
            let events = if source["hooks"].is_object() {
                &source["hooks"]
            } else {
                &source
            };
            self.hooks(events, &origin);
        }

        let mut dirs = vec!["skills"];
        match &plugin.manifest["skills"] {
            Value::String(path) => dirs.push(path),
            Value::Array(paths) => dirs.extend(paths.iter().filter_map(Value::as_str)),
            _ => {}
        }
        let mut seen = BTreeSet::new();
        for dir in dirs {
            if let Some(dir) = plugin_path(&plugin.root, dir) {
                if seen.insert(dir.clone()) {
                    self.skills_in(&dir, &plugin.provider);
                }
            }
        }
    }
}

/// What `read` answers, with the counts the backend logs.
pub struct Snapshot {
    pub answer: Value,
    pub unreadable: u64,
    pub skipped: u64,
}

/// Answers `{agentID, files: [{id, path, exists}]}` with what the files
/// configure, Claude Code's plugins add, and where a change of each
/// category goes.
pub fn read(params: &Value, places: &Places) -> Result<Snapshot, FunctionError> {
    check_agent(params)?;
    let (state_file, settings_file) = given_files(params)?;
    let mut found = Found::default();

    // The CLI does not start with a `.claude.json` it cannot parse.
    let state = match &state_file {
        Some(file) if file.exists => match read_text(&file.path, MAX_STATE) {
            Ok(text) => {
                json_object(text.as_deref().unwrap_or_default()).ok_or_else(invalid_file)?
            }
            Err(Failure::Invalid) => return Err(invalid_file()),
            Err(Failure::TooLarge | Failure::Unreadable) => return Err(unreadable_file()),
        },
        _ => Map::new(),
    };
    found.servers(
        state.get("mcpServers").unwrap_or(&Value::Null),
        &Origin::User,
    );

    // It skips a settings file it cannot parse and runs with the others.
    let mut settings_usable = settings_file.is_some();
    let settings = match settings_file.as_ref().filter(|file| file.exists) {
        None => Map::new(),
        Some(file) => {
            let parsed = match read_text(&file.path, MAX_FILE) {
                Ok(text) => json_object(text.as_deref().unwrap_or_default()),
                Err(Failure::Invalid) => None,
                Err(Failure::TooLarge | Failure::Unreadable) => return Err(unreadable_file()),
            };
            parsed.unwrap_or_else(|| {
                settings_usable = false;
                found.unreadable += 1;
                Map::new()
            })
        }
    };
    let settings = Value::Object(settings);
    found.hooks(&settings["hooks"], &Origin::User);
    let environment = found.environment(&settings["env"]);

    if let Some(config) = &places.config {
        for plugin in found.plugins(&settings, config) {
            found.plugin(&plugin);
        }
    }

    let mut targets = Map::new();
    if state_file.is_some() {
        targets.insert("mcpServers".into(), STATE.into());
    }
    // With every hook turned off, hooks are only shown.
    if settings_usable && settings["disableAllHooks"] != true {
        targets.insert("hooks".into(), SETTINGS.into());
    }
    if settings_usable {
        targets.insert("environment".into(), SETTINGS.into());
    }
    let documents = documents::read(params)?;

    Ok(Snapshot {
        answer: json!({
            "format": "litheAgentConfiguration",
            "version": 0,
            "mcpServers": found.servers,
            "hooks": found.hooks,
            "hookEvents": EVENTS.as_slice(),
            "skills": found.skills,
            "environment": environment,
            "subagents": documents.subagents,
            "commands": documents.commands,
            "rules": documents.rules,
            "targets": targets,
        }),
        unreadable: found.unreadable + documents.unreadable,
        skipped: found.skipped + documents.skipped,
    })
}

// ---------------------------------------------------------------------------
// Editing.

/// A server the library puts.
struct Server {
    name: String,
    transport: &'static str,
    command: Option<String>,
    args: Vec<String>,
    url: Option<String>,
    /// The environment of a stdio server, or the headers of an http or sse
    /// one, by name with their values.
    variables: Map<String, Value>,
}

/// The variables of a server Core puts: `[{name, value}]`, every one with
/// its value. The values are never logged and never put into an error.
fn put_variables(list: &Value, header: bool) -> Result<Map<String, Value>, FunctionError> {
    let mut variables = Map::new();
    let Some(list) = list.as_array() else {
        return if list.is_null() {
            Ok(variables)
        } else {
            Err(invalid_params())
        };
    };
    if list.len() > MAX_NAMES {
        return Err(invalid_params());
    }
    for variable in list {
        let (Some(name), Some(value)) = (variable["name"].as_str(), variable["value"].as_str())
        else {
            return Err(invalid_params());
        };
        let taken = variables.keys().any(|known| {
            if header {
                known.eq_ignore_ascii_case(name)
            } else {
                known == name
            }
        });
        if !variable_name(name) || !value_ok(value, header) || taken {
            return Err(invalid_params());
        }
        variables.insert(name.to_string(), value.into());
    }
    Ok(variables)
}

impl Server {
    fn of(server: &Value) -> Result<Self, FunctionError> {
        let name = server["name"]
            .as_str()
            .filter(|name| name_ok(name))
            .ok_or_else(invalid_params)?;
        let args = strings(&server["args"]).ok_or_else(invalid_params)?;
        let has = |key: &str| !server[key].is_null();
        let transport = match server["transport"].as_str() {
            Some("stdio") => "stdio",
            Some("http") => "http",
            Some("sse") => "sse",
            _ => return Err(invalid_params()),
        };
        if transport == "stdio" {
            let command = server["command"]
                .as_str()
                .filter(|command| command_ok(command))
                .ok_or_else(invalid_params)?;
            if has("url")
                || has("headers")
                || args.len() > MAX_ARGS
                || !args.iter().all(|arg| text_ok(arg))
            {
                return Err(invalid_params());
            }
            return Ok(Self {
                name: name.to_string(),
                transport,
                command: Some(command.to_string()),
                args: args.into_iter().map(str::to_string).collect(),
                url: None,
                variables: put_variables(&server["environment"], false)?,
            });
        }
        let url = server["url"]
            .as_str()
            .filter(|url| web_url(url))
            .ok_or_else(invalid_params)?;
        if has("command") || has("environment") || !args.is_empty() {
            return Err(invalid_params());
        }
        Ok(Self {
            name: name.to_string(),
            transport,
            command: None,
            args: Vec::new(),
            url: Some(url.to_string()),
            variables: put_variables(&server["headers"], true)?,
        })
    }

    /// The entry as `claude mcp add` writes it.
    fn entry(&self) -> Value {
        match &self.command {
            Some(command) => json!({ "type": "stdio", "command": command,
                "args": self.args, "env": self.variables }),
            None if self.variables.is_empty() => json!({ "type": self.transport, "url": self.url }),
            None => json!({ "type": self.transport, "url": self.url, "headers": self.variables }),
        }
    }

    /// Whether `entry` is exactly this server, with nothing else
    /// configured.
    fn is(&self, entry: &Value) -> bool {
        let Some(entry) = entry.as_object() else {
            return false;
        };
        let only = |keys: &[&str]| entry.keys().all(|key| keys.contains(&key.as_str()));
        // The variables are exactly the server's, values included; none is
        // the same as an empty table.
        let same = |key: &str| match entry.get(key) {
            None => self.variables.is_empty(),
            Some(value) => value.as_object() == Some(&self.variables),
        };
        match &self.command {
            Some(command) => {
                only(&["type", "command", "args", "env"])
                    && same("env")
                    && entry.get("type").is_none_or(|kind| kind == "stdio")
                    && entry.get("command").and_then(Value::as_str) == Some(command.as_str())
                    && strings(entry.get("args").unwrap_or(&Value::Null))
                        == Some(self.args.iter().map(String::as_str).collect())
            }
            None => {
                only(&["type", "url", "headers"])
                    && same("headers")
                    && entry.get("type").and_then(Value::as_str) == Some(self.transport)
                    && entry.get("url").and_then(Value::as_str) == self.url.as_deref()
            }
        }
    }
}

/// A hook the library puts or removes; a removal ignores the timeout.
struct Hook {
    event: String,
    matcher: Option<String>,
    command: String,
    timeout: Option<u64>,
}

impl Hook {
    fn of(hook: &Value) -> Result<Self, FunctionError> {
        let event = hook["event"].as_str().ok_or_else(invalid_params)?;
        if !EVENTS.contains(&event) {
            return Err(unsupported_event());
        }
        let matcher = match &hook["matcher"] {
            Value::Null => None,
            Value::String(matcher) if text_ok(matcher) => {
                (!matcher.is_empty()).then(|| matcher.clone())
            }
            _ => return Err(invalid_params()),
        };
        let command = hook["command"]
            .as_str()
            .filter(|command| command_ok(command))
            .ok_or_else(invalid_params)?;
        let timeout = match &hook["timeoutSeconds"] {
            Value::Null => None,
            seconds => Some(
                seconds
                    .as_u64()
                    .filter(|seconds| (1..=MAX_TIMEOUT_SECONDS).contains(seconds))
                    .ok_or_else(invalid_params)?,
            ),
        };
        Ok(Self {
            event: event.to_string(),
            matcher,
            command: command.to_string(),
            timeout,
        })
    }

    /// Whether `group` has this hook's matcher.
    fn matches(&self, group: &Value) -> bool {
        group_matcher(group) == self.matcher.as_deref()
    }
}

enum Change {
    PutServer(Server),
    RemoveServer(String),
    PutHook(Hook),
    RemoveHook(Hook),
    /// A variable of `env` and its value, which is never logged.
    PutVariable(String, String),
    RemoveVariable(String),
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
            (Some("hooks"), Some("put")) => Hook::of(&change["hook"]).map(Self::PutHook),
            (Some("hooks"), Some("remove")) => Hook::of(&change["hook"]).map(Self::RemoveHook),
            (Some("environment"), Some("put")) => {
                let variable = &change["variable"];
                match (variable["name"].as_str(), variable["value"].as_str()) {
                    (Some(name), Some(value))
                        if library_variable(name) && value_ok(value, false) =>
                    {
                        Ok(Self::PutVariable(name.to_string(), value.to_string()))
                    }
                    _ => Err(invalid_params()),
                }
            }
            (Some("environment"), Some("remove")) => change["name"]
                .as_str()
                .filter(|name| library_variable(name))
                .map(|name| Self::RemoveVariable(name.to_string()))
                .ok_or_else(invalid_params),
            _ => Err(invalid_params()),
        }
    }
}

/// Answers `{agentID, file: {id, staging, exists}, change}` after changing
/// the staged copy, or leaving it when it already holds what is asked.
pub fn edit(params: &Value) -> Result<Value, FunctionError> {
    check_agent(params)?;
    if !params["document"].is_null() {
        return documents::edit(params);
    }
    let file = &params["file"];
    let (Some(id), Some(staging), Some(exists)) = (
        file["id"].as_str(),
        file["staging"].as_str(),
        file["exists"].as_bool(),
    ) else {
        return Err(invalid_params());
    };
    if id != STATE && id != SETTINGS {
        return Err(unknown_file());
    }
    let staging = PathBuf::from(staging);
    if !staging.is_absolute() {
        return Err(invalid_params());
    }
    let change = Change::of(&params["change"])?;
    let text = if exists {
        match read_text(&staging, MAX_FILE) {
            Ok(text) => text.unwrap_or_default(),
            Err(Failure::Invalid) => return Err(invalid_file()),
            Err(Failure::TooLarge | Failure::Unreadable) => return Err(unreadable_file()),
        }
    } else {
        String::new()
    };
    let mut root = json_object(&text).ok_or_else(invalid_file)?;
    let changed = match (id, &change) {
        (STATE, Change::PutServer(server)) => put_server(&mut root, server)?,
        (STATE, Change::RemoveServer(name)) => remove_server(&mut root, name)?,
        (SETTINGS, Change::PutHook(hook)) => put_hook(&mut root, hook)?,
        (SETTINGS, Change::RemoveHook(hook)) => remove_hook(&mut root, hook)?,
        (SETTINGS, Change::PutVariable(name, value)) => put_variable(&mut root, name, value)?,
        (SETTINGS, Change::RemoveVariable(name)) => remove_variable(&mut root, name)?,
        _ => return Err(wrong_file()),
    };
    if changed {
        // The CLI writes `.claude.json` without a final line break.
        let line_break = if text.trim().is_empty() {
            id == SETTINGS
        } else {
            text.ends_with('\n')
        };
        let written = json_text(root, &indent_of(&text), line_break)?;
        fs::write(&staging, written).map_err(|_| write_failed())?;
    }
    Ok(json!({ "format": "litheAgentConfigurationEdit", "version": 0, "changed": changed }))
}

/// The indent of the file's first indented line; two spaces, as the CLI
/// writes, when it has none.
pub(crate) fn indent_of(text: &str) -> String {
    text.lines()
        .skip(1)
        .map(|line| {
            line.chars()
                .take_while(|c| *c == ' ' || *c == '\t')
                .collect::<String>()
        })
        .find(|indent| !indent.is_empty())
        .unwrap_or_else(|| "  ".to_string())
}

/// `root` as JSON over lines with its keys in their order.
pub(crate) fn json_text(
    root: Map<String, Value>,
    indent: &str,
    line_break: bool,
) -> Result<Vec<u8>, FunctionError> {
    let mut text = Vec::new();
    let formatter = serde_json::ser::PrettyFormatter::with_indent(indent.as_bytes());
    let mut serializer = serde_json::Serializer::with_formatter(&mut text, formatter);
    Value::Object(root)
        .serialize(&mut serializer)
        .map_err(|_| write_failed())?;
    if line_break {
        text.push(b'\n');
    }
    Ok(text)
}

/// Makes `mcpServers.<name>` exactly the server: a server of that name is
/// replaced where it stands, its variables and headers with it.
fn put_server(root: &mut Map<String, Value>, server: &Server) -> Result<bool, FunctionError> {
    let servers = root
        .entry("mcpServers")
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or_else(invalid_file)?;
    if servers
        .get(&server.name)
        .is_some_and(|entry| server.is(entry))
    {
        return Ok(false);
    }
    servers.insert(server.name.clone(), server.entry());
    Ok(true)
}

fn remove_server(root: &mut Map<String, Value>, name: &str) -> Result<bool, FunctionError> {
    root.get_mut("mcpServers")
        .and_then(Value::as_object_mut)
        .and_then(|servers| servers.shift_remove(name))
        .ok_or_else(not_found)?;
    Ok(true)
}

/// Makes `env.<name>` the value, where the variable stands when it is
/// there.
fn put_variable(
    root: &mut Map<String, Value>,
    name: &str,
    value: &str,
) -> Result<bool, FunctionError> {
    let env = root
        .entry("env")
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or_else(invalid_file)?;
    if env.get(name).and_then(Value::as_str) == Some(value) {
        return Ok(false);
    }
    env.insert(name.to_string(), value.into());
    Ok(true)
}

fn remove_variable(root: &mut Map<String, Value>, name: &str) -> Result<bool, FunctionError> {
    root.get_mut("env")
        .and_then(Value::as_object_mut)
        .and_then(|env| env.shift_remove(name))
        .ok_or_else(not_found)?;
    Ok(true)
}

/// Adds the hook as a new group after the event's others.
fn put_hook(root: &mut Map<String, Value>, hook: &Hook) -> Result<bool, FunctionError> {
    let events = root
        .entry("hooks")
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or_else(invalid_file)?;
    let groups = events
        .entry(hook.event.clone())
        .or_insert_with(|| Value::Array(Vec::new()))
        .as_array_mut()
        .ok_or_else(invalid_file)?;
    let present = groups.iter().any(|group| {
        hook.matches(group)
            && group["hooks"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|handler| handler_runs(handler, &hook.command))
    });
    if present {
        return Ok(false);
    }
    let mut handler = Map::new();
    handler.insert("type".into(), "command".into());
    handler.insert("command".into(), hook.command.clone().into());
    if let Some(timeout) = hook.timeout {
        handler.insert("timeout".into(), timeout.into());
    }
    let mut group = Map::new();
    if let Some(matcher) = &hook.matcher {
        group.insert("matcher".into(), matcher.clone().into());
    }
    group.insert("hooks".into(), Value::Array(vec![handler.into()]));
    groups.push(group.into());
    Ok(true)
}

/// Removes the handlers that run the hook's command in the groups of its
/// matcher, a group the removal empties, and an event left without groups.
fn remove_hook(root: &mut Map<String, Value>, hook: &Hook) -> Result<bool, FunctionError> {
    let events = root
        .get_mut("hooks")
        .and_then(Value::as_object_mut)
        .ok_or_else(not_found)?;
    let groups = events
        .get_mut(&hook.event)
        .and_then(Value::as_array_mut)
        .ok_or_else(not_found)?;
    let mut removed = 0;
    groups.retain_mut(|group| {
        if !hook.matches(group) {
            return true;
        }
        let Some(handlers) = group.get_mut("hooks").and_then(Value::as_array_mut) else {
            return true;
        };
        let before = handlers.len();
        handlers.retain(|handler| !handler_runs(handler, &hook.command));
        removed += before - handlers.len();
        before == handlers.len() || !handlers.is_empty()
    });
    if removed == 0 {
        return Err(not_found());
    }
    if groups.is_empty() {
        events.shift_remove(&hook.event);
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering as Atomic};

    /// A directory of its own for one test, removed after it.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let dir = std::env::temp_dir().join(format!(
                "lithe-claude-configuration-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Atomic::Relaxed)
            ));
            fs::create_dir_all(&dir).expect("scratch");
            Self(dir)
        }

        fn write(&self, path: &str, text: &str) {
            let path = self.0.join(path);
            fs::create_dir_all(path.parent().expect("parent")).expect("dir");
            fs::write(path, text).expect("write");
        }

        fn text(&self, path: &str) -> String {
            fs::read_to_string(self.0.join(path)).expect("read")
        }

        fn path(&self, path: &str) -> String {
            self.0.join(path).to_string_lossy().into_owned()
        }

        fn places(&self) -> Places {
            Places {
                config: Some(self.0.join("claude")),
            }
        }

        /// What Core sends `read` for `.claude.json` and
        /// `claude/settings.json`.
        fn files(&self) -> Value {
            json!([
                { "id": STATE, "path": self.path(".claude.json"),
                  "exists": self.0.join(".claude.json").exists() },
                { "id": SETTINGS, "path": self.path("claude/settings.json"),
                  "exists": self.0.join("claude/settings.json").exists() },
            ])
        }

        fn read(&self) -> Snapshot {
            read(
                &json!({ "agentID": AGENT, "files": self.files() }),
                &self.places(),
            )
            .unwrap_or_else(|error| panic!("{}", code(&error)))
        }

        /// `edit` of a declared file as Core sends it, the file standing in
        /// for its staged copy.
        fn edit(&self, id: &str, change: Value) -> Result<bool, String> {
            let file = if id == STATE {
                ".claude.json"
            } else {
                "claude/settings.json"
            };
            edit(&json!({ "agentID": AGENT,
                "file": { "id": id, "staging": self.path(file),
                          "exists": self.0.join(file).exists() },
                "change": change }))
            .map(|answer| answer["changed"] == true)
            .map_err(|error| code(&error))
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn code(error: &FunctionError) -> String {
        let text = format!("{error:?}");
        text.split('"')
            .find(|part| part.starts_with("claude.configuration."))
            .unwrap_or(&text)
            .to_string()
    }

    /// `answer` without the values of its servers' variables and headers.
    fn without_values(answer: &Value) -> Value {
        let mut answer = answer.clone();
        for server in answer["mcpServers"].as_array_mut().into_iter().flatten() {
            for key in ["environment", "headers"] {
                for variable in server[key].as_array_mut().into_iter().flatten() {
                    variable.as_object_mut().expect("variable").remove("value");
                }
            }
        }
        for variable in answer["environment"].as_array_mut().into_iter().flatten() {
            variable.as_object_mut().expect("variable").remove("value");
        }
        answer
    }

    fn named<'a>(items: &'a Value, name: &str) -> &'a Value {
        items
            .as_array()
            .expect("items")
            .iter()
            .find(|item| item["name"] == name)
            .unwrap_or_else(|| panic!("no {name}"))
    }

    fn hook_commands(snapshot: &Snapshot, event: &str) -> Vec<String> {
        snapshot.answer["hooks"]
            .as_array()
            .expect("hooks")
            .iter()
            .filter(|hook| hook["event"] == event)
            .map(|hook| hook["command"].as_str().expect("command").to_string())
            .collect()
    }

    /// `.claude.json` as the CLI writes it: two spaces, no final line
    /// break, the account and the projects beside the servers.
    const STATE_JSON: &str = r#"{
  "numStartups": 12,
  "oauthAccount": {
    "emailAddress": "secret-account@example.test"
  },
  "mcpServers": {
    "docs": {
      "type": "stdio",
      "command": "docs-server",
      "args": [
        "--port",
        "4000"
      ],
      "env": {
        "DOCS_KEY": "secret-docs-key"
      }
    },
    "search": {
      "type": "http",
      "url": "https://search.example.test/mcp",
      "headers": {
        "X-Team": "secret-team"
      }
    },
    "events": {
      "type": "sse",
      "url": "https://events.example.test/sse"
    },
    "socket": {
      "type": "ws",
      "url": "wss://socket.example.test"
    },
    "untyped": {
      "url": "https://untyped.example.test"
    }
  },
  "projects": {
    "/secret/project": {
      "mcpServers": {
        "private": {
          "command": "private-server"
        }
      }
    }
  },
  "tipsHistory": {
    "ratio": 0.25,
    "score": 3.8849979683103637,
    "drift": 3.6624767215229213
  }
}"#;

    /// The user's settings, an enabled plugin with its default and declared
    /// files, a disabled one and one installed for a project.
    fn claude_home(scratch: &Scratch) {
        scratch.write(".claude.json", STATE_JSON);
        scratch.write(
            "claude/settings.json",
            r#"{
  "env": { "API_KEY_NAME": "secret-env-value" },
  "hooks": {
    "PreToolUse": [ { "matcher": "Bash",
      "hooks": [ { "type": "command", "command": "check-bash", "timeout": 30 } ] } ],
    "Stop": [ { "hooks": [ { "type": "command", "command": "notify-done" },
                           { "type": "prompt", "prompt": "ignored" } ] } ],
    "NotAnEvent": [ { "hooks": [ { "type": "command", "command": "never" } ] } ]
  },
  "enabledPlugins": { "tools@market": true, "off@market": false, "local@market": true }
}
"#,
        );
        let tools = scratch.path("claude/plugins/cache/market/tools/1.2.0");
        let off = scratch.path("claude/plugins/cache/market/off/1.0.0");
        let local = scratch.path("claude/plugins/cache/market/local/1.0.0");
        scratch.write(
            "claude/plugins/installed_plugins.json",
            &json!({ "version": 2, "plugins": {
                "tools@market": [ { "scope": "user", "installPath": tools, "version": "1.2.0" } ],
                "off@market": [ { "scope": "user", "installPath": off, "version": "1.0.0" } ],
                "local@market": [ { "scope": "project", "installPath": local,
                                    "projectPath": "/secret/project", "version": "1.0.0" } ],
            } })
            .to_string(),
        );
        let tools = "claude/plugins/cache/market/tools/1.2.0";
        scratch.write(
            &format!("{tools}/.claude-plugin/plugin.json"),
            r#"{ "name": "tools", "displayName": "Tool Kit",
                 "mcpServers": "./.mcp.json", "hooks": "./config/more.json",
                 "skills": ["./extra"] }"#,
        );
        scratch.write(
            &format!("{tools}/.mcp.json"),
            r#"{ "mcpServers": {
                "lookup": { "type": "sse", "url": "https://lookup.example.test/sse",
                            "headers": { "Authorization": "secret-lookup" } },
                "local": { "command": "${CLAUDE_PLUGIN_ROOT}/bin/local",
                           "env": { "TOOL_KEY": "secret-tool" } } } }"#,
        );
        scratch.write(
            &format!("{tools}/hooks/hooks.json"),
            r#"{ "description": "tools", "hooks": { "SessionStart": [ { "matcher": "",
                 "hooks": [ { "type": "command", "command": "tool-start" } ] } ] } }"#,
        );
        scratch.write(
            &format!("{tools}/config/more.json"),
            r#"{ "hooks": { "PostToolUse": [ { "matcher": "Edit",
                 "hooks": [ { "type": "command", "command": "tool-format" } ] } ] } }"#,
        );
        scratch.write(
            &format!("{tools}/skills/review/SKILL.md"),
            "---\nname: 'review'\ndescription: >\n  Reviews\n  a change\n---\n",
        );
        scratch.write(
            &format!("{tools}/extra/explain/SKILL.md"),
            "---\ndescription: \"Explains code\"\n---\n",
        );
        scratch.write(
            "claude/plugins/cache/market/off/1.0.0/.mcp.json",
            r#"{ "mcpServers": { "gone": { "command": "gone" } } }"#,
        );
        scratch.write(
            "claude/plugins/cache/market/local/1.0.0/.mcp.json",
            r#"{ "mcpServers": { "elsewhere": { "command": "elsewhere" } } }"#,
        );
    }

    #[test]
    fn read_reports_what_claude_code_runs_and_no_value() {
        let scratch = Scratch::new();
        claude_home(&scratch);
        let snapshot = scratch.read();
        let answer = &snapshot.answer;
        assert_eq!(answer["format"], "litheAgentConfiguration");
        assert_eq!(
            answer["hookEvents"].as_array().map(Vec::len),
            Some(EVENTS.len())
        );

        let servers = &answer["mcpServers"];
        let names: Vec<&str> = servers
            .as_array()
            .expect("servers")
            .iter()
            .map(|server| server["name"].as_str().expect("name"))
            .collect();
        assert_eq!(names, ["docs", "search", "events", "lookup", "local"]);
        assert_eq!(
            named(servers, "docs"),
            &json!({ "name": "docs", "transport": "stdio", "command": "docs-server",
                "args": ["--port", "4000"],
                "environment": [{ "name": "DOCS_KEY", "value": "secret-docs-key" }],
                "origin": "user" })
        );
        assert_eq!(
            named(servers, "search"),
            &json!({ "name": "search", "transport": "http",
                "url": "https://search.example.test/mcp",
                "headers": [{ "name": "X-Team", "value": "secret-team" }],
                "origin": "user" })
        );
        assert_eq!(named(servers, "events")["transport"], "sse");
        let lookup = named(servers, "lookup");
        assert_eq!(lookup["origin"], "agent");
        assert_eq!(lookup["provider"], "Tool Kit");
        assert_eq!(
            lookup["headers"],
            json!([{ "name": "Authorization", "value": "secret-lookup" }])
        );
        assert_eq!(
            named(servers, "local")["command"],
            "${CLAUDE_PLUGIN_ROOT}/bin/local"
        );

        assert_eq!(hook_commands(&snapshot, "PreToolUse"), ["check-bash"]);
        assert_eq!(hook_commands(&snapshot, "Stop"), ["notify-done"]);
        assert_eq!(hook_commands(&snapshot, "SessionStart"), ["tool-start"]);
        assert_eq!(hook_commands(&snapshot, "PostToolUse"), ["tool-format"]);
        let hooks = answer["hooks"].as_array().expect("hooks");
        assert_eq!(hooks.len(), 4);
        let pre = hooks
            .iter()
            .find(|hook| hook["event"] == "PreToolUse")
            .expect("user hook");
        assert_eq!(
            pre,
            &json!({ "event": "PreToolUse", "matcher": "Bash", "command": "check-bash",
                "timeoutSeconds": 30, "origin": "user" })
        );
        let start = hooks
            .iter()
            .find(|hook| hook["event"] == "SessionStart")
            .expect("plugin hook");
        assert!(start.get("matcher").is_none());
        assert_eq!(start["provider"], "Tool Kit");

        assert_eq!(
            answer["skills"],
            json!([
                { "name": "review", "description": "Reviews a change", "provider": "Tool Kit" },
                { "name": "explain", "description": "Explains code", "provider": "Tool Kit" },
            ])
        );
        assert_eq!(
            answer["targets"],
            json!({ "mcpServers": STATE, "hooks": SETTINGS, "environment": SETTINGS })
        );
        // `env` gives the processes Claude Code starts their variables, with
        // the values Core compares with the library's.
        assert_eq!(
            answer["environment"],
            json!([{ "name": "API_KEY_NAME", "value": "secret-env-value", "origin": "user" }])
        );
        // The WebSocket server and the URL without a transport.
        assert_eq!(snapshot.skipped, 2);
        assert_eq!(snapshot.unreadable, 0);

        // The values of variables and headers go to Core as their `value`
        // and appear nowhere else.
        let text = without_values(answer).to_string();
        for secret in [
            "secret",
            "numStartups",
            "never",
            "ignored",
            "gone",
            "elsewhere",
            "private",
            "socket",
        ] {
            assert!(!text.contains(secret), "{secret} leaked");
        }
    }

    #[test]
    fn hooks_are_edited_only_where_claude_code_runs_them() {
        let scratch = Scratch::new();
        scratch.write("claude/settings.json", "{ \"disableAllHooks\": true }\n");
        let targets = scratch.read().answer["targets"].clone();
        assert_eq!(
            targets,
            json!({ "mcpServers": STATE, "environment": SETTINGS })
        );

        // A settings file the CLI cannot parse is shown as nothing, its
        // plugins included, and not edited.
        claude_home(&scratch);
        scratch.write("claude/settings.json", "{ \"hooks\": ");
        let snapshot = scratch.read();
        assert_eq!(snapshot.answer["targets"], json!({ "mcpServers": STATE }));
        assert_eq!(snapshot.answer["hooks"], json!([]));
        assert_eq!(snapshot.answer["skills"], json!([]));
        assert_eq!(snapshot.unreadable, 1);

        // A `.claude.json` that is not JSON fails the read.
        scratch.write(".claude.json", "{ \"mcpServers\": ");
        let refused = read(
            &json!({ "agentID": AGENT, "files": scratch.files() }),
            &scratch.places(),
        );
        assert_eq!(
            refused.map(|_| ()).map_err(|error| code(&error)),
            Err("claude.configuration.invalidFile".to_string())
        );
    }

    #[test]
    fn a_server_put_writes_its_variables_and_headers_with_their_values() {
        let scratch = Scratch::new();
        scratch.write(".claude.json", STATE_JSON);
        let docs = json!({ "category": "mcpServers", "op": "put",
            "server": { "name": "docs", "transport": "stdio", "command": "docs-server",
                        "args": ["--port", "4000"],
                        "environment": [{ "name": "DOCS_KEY", "value": "secret-docs-key" }] } });
        // The library's server is what the file holds already.
        assert_eq!(scratch.edit(STATE, docs.clone()), Ok(false));
        let search = |value: &str| {
            json!({ "category": "mcpServers", "op": "put",
                "server": { "name": "search", "transport": "http",
                            "url": "https://search.example.test/mcp",
                            "headers": [{ "name": "X-Team", "value": value },
                                        { "name": "Authorization", "value": "Bearer secret-new" }] } })
        };
        assert_eq!(scratch.edit(STATE, search("secret-team")), Ok(true));
        assert_eq!(scratch.edit(STATE, search("secret-team")), Ok(false));
        let servers = &scratch.read().answer["mcpServers"];
        assert_eq!(
            named(servers, "search")["headers"],
            json!([{ "name": "X-Team", "value": "secret-team" },
                   { "name": "Authorization", "value": "Bearer secret-new" }])
        );
        // A changed value is a changed server.
        assert_eq!(scratch.edit(STATE, search("secret-other")), Ok(true));
        let state: Value = serde_json::from_str(&scratch.text(".claude.json")).expect("JSON");
        assert_eq!(
            state["mcpServers"]["search"],
            json!({ "type": "http", "url": "https://search.example.test/mcp",
                    "headers": { "X-Team": "secret-other", "Authorization": "Bearer secret-new" } })
        );
        assert_eq!(
            state["mcpServers"]["docs"]["env"],
            json!({ "DOCS_KEY": "secret-docs-key" })
        );
    }

    #[test]
    fn a_server_put_with_variables_core_would_not_send_is_refused_without_its_values() {
        let scratch = Scratch::new();
        scratch.write(".claude.json", STATE_JSON);
        let before = scratch.text(".claude.json");
        for server in [
            // Headers of a stdio server, variables of an http one.
            json!({ "name": "a", "transport": "stdio", "command": "a",
                    "headers": [{ "name": "X", "value": "secret-1" }] }),
            json!({ "name": "a", "transport": "http", "url": "https://a.example.test",
                    "environment": [{ "name": "X", "value": "secret-2" }] }),
            // A variable without its value, a name Core does not take, and
            // the same header twice ignoring case.
            json!({ "name": "a", "transport": "stdio", "command": "a",
                    "environment": [{ "name": "X" }] }),
            json!({ "name": "a", "transport": "stdio", "command": "a",
                    "environment": [{ "name": "X Y", "value": "secret-3" }] }),
            json!({ "name": "a", "transport": "http", "url": "https://a.example.test",
                    "headers": [{ "name": "X-Team", "value": "secret-4" },
                                { "name": "x-team", "value": "secret-5" }] }),
            // A header's value on two lines.
            json!({ "name": "a", "transport": "sse", "url": "https://a.example.test",
                    "headers": [{ "name": "X", "value": "secret-6\nInjected: 1" }] }),
        ] {
            let error = edit(&json!({ "agentID": AGENT,
                "file": { "id": STATE, "staging": scratch.path(".claude.json"), "exists": true },
                "change": { "category": "mcpServers", "op": "put", "server": server } }))
            .expect_err("refused");
            let text = format!("{error:?}");
            assert_eq!(
                code(&error),
                "claude.configuration.invalidParams",
                "{server}"
            );
            assert!(!text.contains("secret"), "a value went into the error");
        }
        assert_eq!(scratch.text(".claude.json"), before);
        // The same names as environment variables are two variables.
        assert_eq!(
            scratch.edit(
                STATE,
                json!({ "category": "mcpServers", "op": "put",
                "server": { "name": "a", "transport": "stdio", "command": "a",
                            "environment": [{ "name": "KEY", "value": "1" },
                                            { "name": "key", "value": "2" }] } })
            ),
            Ok(true)
        );
    }

    #[test]
    fn a_value_claude_code_keeps_but_core_does_not_is_reported_by_name() {
        let scratch = Scratch::new();
        scratch.write(
            ".claude.json",
            r#"{ "mcpServers": {
                "odd": { "type": "stdio", "command": "odd",
                         "env": { "PORT": 4000, "KEY": "secret-key", "BAD NAME": "x",
                                  "key": "secret-lower" } },
                "web": { "type": "http", "url": "https://web.example.test",
                         "headers": { "X-A": "one\ntwo", "x-a": "again" } } } }"#,
        );
        let servers = &scratch.read().answer["mcpServers"];
        assert_eq!(
            named(servers, "odd")["environment"],
            json!([{ "name": "PORT" }, { "name": "KEY", "value": "secret-key" },
                   { "name": "key", "value": "secret-lower" }])
        );
        assert_eq!(named(servers, "web")["headers"], json!([{ "name": "X-A" }]));
    }

    fn stdio(name: &str, command: &str) -> Value {
        json!({ "category": "mcpServers", "op": "put",
            "server": { "name": name, "transport": "stdio", "command": command,
                        "args": ["-v"] } })
    }

    #[test]
    fn a_server_edit_keeps_the_rest_of_the_state_file() {
        let scratch = Scratch::new();
        scratch.write(".claude.json", STATE_JSON);
        assert_eq!(
            scratch.edit(STATE, stdio("files", "files-server")),
            Ok(true)
        );
        assert_eq!(
            scratch.edit(STATE, stdio("files", "files-server")),
            Ok(false)
        );
        // Replacing a server drops its variables and keeps its place.
        assert_eq!(scratch.edit(STATE, stdio("docs", "docs-v2")), Ok(true));
        assert_eq!(
            scratch.edit(
                STATE,
                json!({ "category": "mcpServers", "op": "put",
                    "server": { "name": "search", "transport": "sse",
                                "url": "https://search.example.test/sse" } })
            ),
            Ok(true)
        );
        let text = scratch.text(".claude.json");
        assert!(
            !text.ends_with('\n'),
            "no final line break, as the CLI writes"
        );
        assert!(!text.contains("secret-docs-key") && !text.contains("secret-team"));
        // Every number comes back digit for digit: without serde_json's
        // float_roundtrip both of these would lose their last digit.
        for number in ["3.8849979683103637", "3.6624767215229213"] {
            assert!(text.contains(number), "{number} was rewritten");
        }
        let root: Value = serde_json::from_str(&text).expect("JSON");
        let keys: Vec<&String> = root.as_object().expect("root").keys().collect();
        assert_eq!(
            keys,
            [
                "numStartups",
                "oauthAccount",
                "mcpServers",
                "projects",
                "tipsHistory"
            ]
        );
        assert_eq!(root["tipsHistory"]["ratio"], 0.25);
        assert_eq!(
            root["oauthAccount"]["emailAddress"],
            "secret-account@example.test"
        );
        let names: Vec<&String> = root["mcpServers"]
            .as_object()
            .expect("servers")
            .keys()
            .collect();
        assert_eq!(
            names,
            ["docs", "search", "events", "socket", "untyped", "files"]
        );
        assert_eq!(
            root["mcpServers"]["files"],
            json!({ "type": "stdio", "command": "files-server", "args": ["-v"], "env": {} })
        );
        assert!(text.contains("\n  \"mcpServers\": {\n    \"docs\": {\n      \"type\""));

        // Core's check after the edit: the servers read back as put.
        let snapshot = scratch.read();
        let servers = &snapshot.answer["mcpServers"];
        assert_eq!(
            named(servers, "docs"),
            &json!({ "name": "docs", "transport": "stdio", "command": "docs-v2",
                "args": ["-v"], "origin": "user" })
        );
        assert_eq!(
            named(servers, "search"),
            &json!({ "name": "search", "transport": "sse",
                "url": "https://search.example.test/sse", "origin": "user" })
        );

        let remove = |name: &str| json!({ "category": "mcpServers", "op": "remove", "name": name });
        assert_eq!(scratch.edit(STATE, remove("files")), Ok(true));
        assert_eq!(
            scratch.edit(STATE, remove("files")),
            Err("claude.configuration.notFound".to_string())
        );
        assert!(!scratch.text(".claude.json").contains("files-server"));
        assert_eq!(
            scratch.edit(SETTINGS, remove("docs")),
            Err("claude.configuration.wrongFile".to_string())
        );
        assert_eq!(
            scratch.edit(STATE, hook("put", "Stop", None, "done")),
            Err("claude.configuration.wrongFile".to_string())
        );
    }

    #[test]
    fn puts_create_the_files_as_the_cli_writes_them() {
        let scratch = Scratch::new();
        fs::create_dir_all(scratch.0.join("claude")).expect("dir");
        assert_eq!(
            scratch.edit(
                STATE,
                json!({ "category": "mcpServers", "op": "put",
                    "server": { "name": "files", "transport": "http",
                                "url": "https://files.example.test/mcp" } })
            ),
            Ok(true)
        );
        assert_eq!(
            scratch.text(".claude.json"),
            "{\n  \"mcpServers\": {\n    \"files\": {\n      \"type\": \"http\",\n      \"url\": \"https://files.example.test/mcp\"\n    }\n  }\n}"
        );
        let mut change = hook("put", "Stop", Some(""), "notify-done");
        change["hook"]["timeoutSeconds"] = 10.into();
        assert_eq!(scratch.edit(SETTINGS, change), Ok(true));
        let text = scratch.text("claude/settings.json");
        assert!(text.ends_with("}\n"));
        assert_eq!(
            serde_json::from_str::<Value>(&text).expect("JSON"),
            json!({ "hooks": { "Stop": [ { "hooks": [
                { "type": "command", "command": "notify-done", "timeout": 10 } ] } ] } })
        );
    }

    fn hook(op: &str, event: &str, matcher: Option<&str>, command: &str) -> Value {
        let mut hook = json!({ "event": event, "command": command });
        if let Some(matcher) = matcher {
            hook["matcher"] = matcher.into();
        }
        json!({ "category": "hooks", "op": op, "hook": hook })
    }

    #[test]
    fn hook_edits_keep_the_rest_of_the_settings_and_their_indent() {
        let scratch = Scratch::new();
        scratch.write(
            "claude/settings.json",
            "{\n    \"model\": \"opus\",\n    \"hooks\": {\n        \"PreToolUse\": [\n            { \"matcher\": \"Bash\", \"hooks\": [ { \"type\": \"command\", \"command\": \"first\" } ] },\n            { \"matcher\": \"Bash\", \"hooks\": [ { \"type\": \"command\", \"command\": \"second\", \"async\": true } ] }\n        ]\n    },\n    \"theme\": \"dark\"\n}\n",
        );
        let put = |matcher, command| hook("put", "PreToolUse", matcher, command);
        let remove = |matcher, command| hook("remove", "PreToolUse", matcher, command);
        assert_eq!(
            scratch.edit(SETTINGS, put(Some("Bash"), "first")),
            Ok(false)
        );
        assert_eq!(scratch.edit(SETTINGS, put(Some("Bash"), "third")), Ok(true));
        assert_eq!(
            scratch.edit(SETTINGS, remove(Some("Bash"), "first")),
            Ok(true)
        );
        let text = scratch.text("claude/settings.json");
        assert!(text
            .starts_with("{\n    \"model\": \"opus\",\n    \"hooks\": {\n        \"PreToolUse\""));
        assert!(text.ends_with("\n}\n"));
        let root: Value = serde_json::from_str(&text).expect("JSON");
        let keys: Vec<&String> = root.as_object().expect("root").keys().collect();
        assert_eq!(keys, ["model", "hooks", "theme"]);
        // The emptied group goes; the others keep what they hold.
        let groups = &root["hooks"]["PreToolUse"];
        assert_eq!(groups.as_array().map(Vec::len), Some(2));
        assert_eq!(groups[0]["hooks"][0]["async"], true);
        assert_eq!(
            groups[1],
            json!({ "matcher": "Bash", "hooks": [ { "type": "command", "command": "third" } ] })
        );
        assert_eq!(
            hook_commands(&scratch.read(), "PreToolUse"),
            ["second", "third"]
        );

        assert_eq!(
            scratch.edit(SETTINGS, remove(Some("Bash"), "second")),
            Ok(true)
        );
        assert_eq!(
            scratch.edit(SETTINGS, remove(Some("Bash"), "third")),
            Ok(true)
        );
        let root: Value =
            serde_json::from_str(&scratch.text("claude/settings.json")).expect("JSON");
        assert_eq!(
            root,
            json!({ "model": "opus", "hooks": {}, "theme": "dark" })
        );

        assert_eq!(
            scratch.edit(SETTINGS, remove(None, "first")),
            Err("claude.configuration.notFound".to_string())
        );
        assert_eq!(
            scratch.edit(SETTINGS, hook("put", "Interrupt", None, "beep")),
            Err("claude.configuration.unsupportedEvent".to_string())
        );
    }

    #[test]
    fn requests_core_would_not_send_are_refused() {
        let scratch = Scratch::new();
        let refused = |params: Value| edit(&params).map(|_| ()).map_err(|error| code(&error));
        let staging = scratch.path("staged");
        let change = hook("put", "Stop", None, "x");
        assert_eq!(
            refused(json!({ "agentID": "codex",
                "file": { "id": SETTINGS, "staging": staging, "exists": false },
                "change": change })),
            Err("claude.configuration.unknownAgent".to_string())
        );
        assert_eq!(
            refused(json!({ "agentID": AGENT,
                "file": { "id": "other", "staging": staging, "exists": false },
                "change": change })),
            Err("claude.configuration.unknownFile".to_string())
        );
        assert_eq!(
            refused(json!({ "agentID": AGENT,
                "file": { "id": SETTINGS, "staging": "relative", "exists": false },
                "change": change })),
            Err("claude.configuration.invalidParams".to_string())
        );
        assert_eq!(
            refused(json!({ "agentID": AGENT,
                "file": { "id": SETTINGS, "staging": staging, "exists": false },
                "change": hook("put", "Stop", None, "  ") })),
            Err("claude.configuration.invalidParams".to_string())
        );
        let twice = read(
            &json!({ "agentID": AGENT, "files": [
                { "id": STATE, "path": staging, "exists": false },
                { "id": STATE, "path": staging, "exists": false } ] }),
            &Places { config: None },
        );
        assert_eq!(
            twice.map(|_| ()).map_err(|error| code(&error)),
            Err("claude.configuration.invalidParams".to_string())
        );
        assert!(!scratch.0.join("staged").exists());
    }

    #[test]
    fn front_matter_reads_plain_quoted_and_block_scalars() {
        assert_eq!(
            front_matter("---\nname: \"say \\\"hi\\\"\"\ndescription: |\n  one\n  two\n---\n"),
            (Some("say \"hi\"".into()), Some("one\ntwo".into()))
        );
        assert_eq!(
            front_matter("---\nname: it''s\ndescription: 'it''s'\n---\n"),
            (Some("it''s".into()), Some("it's".into()))
        );
        assert_eq!(front_matter("no front matter\nname: x\n"), (None, None));
    }

    #[test]
    fn environment_variables_are_put_into_and_removed_from_settings_env() {
        let scratch = Scratch::new();
        scratch.write(
            "claude/settings.json",
            "{\n    \"env\": { \"KEEP\": \"1\", \"API_TOKEN\": \"old\" },\n    \"model\": \"opus\"\n}\n",
        );
        let put = |name: &str, value: &str| json!({ "category": "environment", "op": "put", "variable": { "name": name, "value": value } });
        assert_eq!(scratch.edit(SETTINGS, put("API_TOKEN", "new")), Ok(true));
        assert_eq!(scratch.edit(SETTINGS, put("API_TOKEN", "new")), Ok(false));
        assert_eq!(
            scratch.edit(SETTINGS, put("PROXY_URL", "http://proxy")),
            Ok(true)
        );
        assert_eq!(
            scratch.text("claude/settings.json"),
            "{\n    \"env\": {\n        \"KEEP\": \"1\",\n        \"API_TOKEN\": \"new\",\n        \"PROXY_URL\": \"http://proxy\"\n    },\n    \"model\": \"opus\"\n}\n"
        );
        let remove =
            |name: &str| json!({ "category": "environment", "op": "remove", "name": name });
        assert_eq!(scratch.edit(SETTINGS, remove("KEEP")), Ok(true));
        assert_eq!(
            scratch.edit(SETTINGS, remove("KEEP")),
            Err("claude.configuration.notFound".into())
        );
        let environment = scratch.read().answer["environment"].clone();
        assert_eq!(
            environment,
            json!([
                { "name": "API_TOKEN", "value": "new", "origin": "user" },
                { "name": "PROXY_URL", "value": "http://proxy", "origin": "user" },
            ])
        );
        // Variables live in settings.json alone; names and values Core would
        // not send are refused.
        assert_eq!(
            scratch.edit(STATE, put("API_TOKEN", "x")),
            Err("claude.configuration.wrongFile".into())
        );
        for bad in [put("1BAD", "x"), put("MY-VAR", "x"), put("NUL", "a\0b")] {
            assert_eq!(
                scratch.edit(SETTINGS, bad),
                Err("claude.configuration.invalidParams".into())
            );
        }
    }

    #[test]
    fn documents_are_read_from_the_files_core_lists_and_written_whole() {
        let scratch = Scratch::new();
        scratch.write(
            "claude/agents/reviewer.md",
            "---\nname: reviewer\ndescription: Reviews code\ncolor: red\ntools: Read, Grep\n---\n\nReview it.\n",
        );
        scratch.write("claude/agents/notes.md", "Just notes, no subagent.\n");
        scratch.write(
            "claude/commands/ship.md",
            "---\ndescription: Ship it\n---\nShip $ARGUMENTS\n",
        );
        scratch.write(
            "claude/rules/go.md",
            "---\npaths:\n  - \"**/*.go\"\n---\nUse gofmt.\n",
        );
        let listed = |category: &str, file: &str, dir: &str| json!({ "category": category, "file": file, "path": scratch.path(&format!("claude/{dir}/{file}")) });
        let documents = json!([
            listed("subagents", "reviewer.md", "agents"),
            listed("subagents", "notes.md", "agents"),
            listed("commands", "ship.md", "commands"),
            listed("rules", "go.md", "rules"),
        ]);
        let snapshot = read(
            &json!({ "agentID": AGENT, "files": scratch.files(), "documents": documents }),
            &scratch.places(),
        )
        .unwrap_or_else(|error| panic!("{}", code(&error)));
        let answer = &snapshot.answer;
        assert_eq!(
            answer["subagents"],
            json!([{ "file": "reviewer.md", "name": "reviewer", "description": "Reviews code", "origin": "user" }])
        );
        assert_eq!(
            answer["commands"],
            json!([{ "file": "ship.md", "name": "ship", "description": "Ship it", "origin": "user" }])
        );
        assert_eq!(
            answer["rules"],
            json!([{ "file": "go.md", "name": "go", "origin": "user" }])
        );
        assert_eq!(snapshot.skipped, 1);

        // With content, the one file Core asks about comes whole.
        let whole = read(
            &json!({ "agentID": AGENT, "files": scratch.files(), "content": true,
                     "documents": [listed("subagents", "reviewer.md", "agents")] }),
            &scratch.places(),
        )
        .unwrap_or_else(|error| panic!("{}", code(&error)));
        assert_eq!(whole.answer["subagents"][0]["body"], "\nReview it.\n");
        assert_eq!(
            whole.answer["subagents"][0]["fields"],
            json!({ "tools": ["Read", "Grep"] })
        );

        // A put replaces the document and keeps the CLI's other keys.
        let answer = edit(&json!({ "agentID": AGENT,
            "document": { "category": "subagents", "file": "reviewer.md",
                          "staging": scratch.path("claude/agents/reviewer.md"), "exists": true },
            "change": { "category": "subagents", "op": "put",
                        "subagent": { "name": "reviewer", "description": "Reviews code", "body": "Review it twice.",
                                      "fields": { "model": "opus" } } } }))
        .unwrap_or_else(|error| panic!("{}", code(&error)));
        assert_eq!(answer["changed"], true);
        assert_eq!(
            scratch.text("claude/agents/reviewer.md"),
            "---\nname: reviewer\ndescription: Reviews code\ncolor: red\nmodel: opus\n---\n\nReview it twice.\n"
        );
        // A new file holds the document alone.
        let answer = edit(&json!({ "agentID": AGENT,
            "document": { "category": "commands", "file": "review.md",
                          "staging": scratch.path("claude/commands/review.md"), "exists": false },
            "change": { "category": "commands", "op": "put",
                        "command": { "name": "review", "body": "Review $ARGUMENTS",
                                     "fields": { "argumentHint": "[file]" } } } }))
        .unwrap_or_else(|error| panic!("{}", code(&error)));
        assert_eq!(answer["changed"], true);
        assert_eq!(
            scratch.text("claude/commands/review.md"),
            "---\nargument-hint: \"[file]\"\n---\n\nReview $ARGUMENTS\n"
        );
    }

    /// The configuration of this computer leaks none of its values, and an
    /// edit would write its files back byte for byte. Prints nothing of
    /// them.
    ///
    /// `cargo test real_configuration -- --ignored --nocapture`
    #[test]
    #[ignore = "reads the Claude Code configuration of this computer"]
    fn real_configuration_leaks_no_value() {
        let places = Places::of_this_user();
        let config = places.config.clone().expect("a Claude Code directory");
        let state = match std::env::var_os("CLAUDE_CONFIG_DIR") {
            Some(_) => config.join(".claude.json"),
            None => config.parent().expect("home").join(".claude.json"),
        };
        let settings = config.join("settings.json");
        let files = json!([
            { "id": STATE, "path": state, "exists": state.exists() },
            { "id": SETTINGS, "path": settings, "exists": settings.exists() },
        ]);
        let snapshot = read(&json!({ "agentID": AGENT, "files": files }), &places)
            .unwrap_or_else(|error| panic!("{}", code(&error)));
        let parse = |path: &Path| {
            fs::read_to_string(path)
                .ok()
                .and_then(|text| serde_json::from_str::<Value>(&text).ok())
                .unwrap_or(Value::Null)
        };
        let state_value = parse(&state);
        let settings_value = parse(&settings);
        // Collects the strings below `value`.
        fn collect(value: &Value, into: &mut Vec<String>) {
            let mut stack = vec![value];
            while let Some(value) = stack.pop() {
                match value {
                    Value::String(text) if text.len() >= 4 => into.push(text.clone()),
                    Value::Array(items) => stack.extend(items),
                    Value::Object(items) => stack.extend(items.values()),
                    _ => {}
                }
            }
        }
        // The account, keys and variable and header values appear nowhere;
        // a short one may be a word of a server's name or URL.
        let mut tokens = Vec::new();
        for key in [
            "oauthAccount",
            "primaryApiKey",
            "customApiKeyResponses",
            "userID",
        ] {
            collect(&state_value[key], &mut tokens);
        }
        let mut values = Vec::new();
        for server in state_value["mcpServers"].as_object().into_iter().flatten() {
            collect(&server.1["env"], &mut values);
            collect(&server.1["headers"], &mut values);
        }
        collect(&settings_value["env"], &mut values);
        let text = without_values(&snapshot.answer).to_string();
        let (long, short): (Vec<String>, Vec<String>) = tokens
            .into_iter()
            .chain(values)
            .partition(|token| token.len() >= 12);
        for token in &long {
            assert!(!text.contains(token.as_str()), "a value leaked");
        }
        // A variable's value is never given as a name.
        for server in snapshot.answer["mcpServers"]
            .as_array()
            .into_iter()
            .flatten()
        {
            for key in ["environment", "headers"] {
                for variable in server[key].as_array().into_iter().flatten() {
                    assert!(
                        !short.iter().any(|value| variable["name"] == value.as_str()),
                        "a value was given as a name"
                    );
                }
            }
        }
        // A project's path may be part of what the user runs, as a
        // directory in a command is, but of nothing else the answer holds.
        let projects: Vec<&String> = state_value["projects"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(path, _)| path)
            .collect();
        for key in ["mcpServers", "hooks", "skills"] {
            for item in snapshot.answer[key].as_array().into_iter().flatten() {
                for (field, value) in item.as_object().into_iter().flatten() {
                    if ["command", "args", "url"].contains(&field.as_str()) {
                        continue;
                    }
                    let shown = value.to_string();
                    for path in &projects {
                        assert!(!shown.contains(path.as_str()), "a project path leaked");
                    }
                }
            }
        }
        // An edit writes everything it does not change back as it was.
        // A difference is told by where it is and what kind of character
        // differs, never by the text around it.
        let kind = |byte: Option<&u8>| match byte {
            None => "the end",
            Some(b'0'..=b'9') => "a digit",
            Some(b'.' | b'e' | b'E' | b'+' | b'-') => "a number's sign or exponent",
            Some(b'\\') => "an escape",
            Some(b' ' | b'\t' | b'\n' | b'\r') => "white space",
            Some(b'"' | b',' | b':' | b'{' | b'}' | b'[' | b']') => "punctuation",
            Some(128..) => "a non-ASCII character",
            Some(_) => "a letter or symbol",
        };
        for (id, path) in [(STATE, &state), (SETTINGS, &settings)] {
            let Ok(text) = fs::read_to_string(path) else {
                continue;
            };
            let root = json_object(&text).expect("a JSON object");
            let written = json_text(root, &indent_of(&text), text.ends_with('\n')).expect("JSON");
            let original = text.as_bytes();
            if let Some(at) = (0..written.len().max(original.len()))
                .find(|&at| written.get(at) != original.get(at))
            {
                panic!(
                    "{id} would not be written back as it was: at byte {at} of {}, \
                     the file has {} and the rewrite {}",
                    original.len(),
                    kind(original.get(at)),
                    kind(written.get(at))
                );
            }
        }
        println!(
            "servers {}, hooks {}, skills {}, unreadable {}, skipped {}",
            snapshot.answer["mcpServers"].as_array().map_or(0, Vec::len),
            snapshot.answer["hooks"].as_array().map_or(0, Vec::len),
            snapshot.answer["skills"].as_array().map_or(0, Vec::len),
            snapshot.unreadable,
            snapshot.skipped
        );
    }
}
