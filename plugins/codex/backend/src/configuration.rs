//! What Codex is configured with, for Lithe's agent library.
//!
//! The manifest declares two files in Codex's own formats: `config.toml`
//! (`config`), whose `[mcp_servers]` are the user's MCP servers and whose
//! `[hooks]` may hold hooks inline, and `hooks.json` (`hooks`). `read`
//! reports the servers and hooks they configure, what the enabled Codex
//! plugins add, and the skills Codex keeps outside the user's skills
//! directory, and the variables `[shell_environment_policy.set]` gives the
//! commands Codex runs; the subagents of the declared directory are read in
//! [`crate::documents`]. `edit` applies one change to a staged copy of one
//! file and
//! keeps everything else it holds; Core copies the file, checks that the
//! change shows and replaces the file, so the backend never learns a file's
//! own path from `edit` and writes only the copy.
//!
//! Codex keys each hook's trust and on/off state by the hook file's path,
//! the event, the group's index and the handler's index (`[hooks.state]` in
//! `config.toml`). The backend never writes that state: a hook added from
//! Lithe runs once the user trusts it in Codex. It keeps the indices of the
//! other hooks where they are instead: a new hook is a new group at the end,
//! and a group a removal empties stays in place unless nothing follows it.

use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::fs;
use std::io::Read as _;
use std::path::{Component, Path, PathBuf};

use lithe_plugin_sdk::{FunctionError, PluginError};
use serde_json::{json, Map, Value};
use toml_edit::{ArrayOfTables, DocumentMut, Item, Table, TableLike};

use crate::documents;
use crate::launch::AGENT;
use crate::text::one_line;

pub const READ: &str = "codex.configuration.read";
pub const EDIT: &str = "codex.configuration.edit";
/// The file ID of `config.toml`.
pub const CONFIG: &str = "config";
/// The file ID of `hooks.json`.
pub const HOOKS: &str = "hooks";
/// The file ID of the model catalog Lithe writes for Codex's
/// `model_catalog_json`.
pub const CATALOG: &str = "catalog";

/// The events Codex runs hooks for, as its hook files name them.
pub const EVENTS: [&str; 14] = [
    "SessionStart",
    "SessionEnd",
    "UserPromptSubmit",
    "PreToolUse",
    "PermissionRequest",
    "PostToolUse",
    "PreCompact",
    "PostCompact",
    "SubagentStart",
    "SubagentStop",
    "Stop",
    "Interrupt",
    "PreModelRequest",
    "PostModelRequest",
];

/// The largest configuration file Core copies.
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
/// The most tools a server leaves out that Core takes.
const MAX_TOOLS: usize = 256;
const MAX_NAME_CHARS: usize = 128;
const MAX_TEXT_BYTES: usize = 4096;
const MAX_DESCRIPTION_CHARS: usize = 1024;
const MAX_TIMEOUT_SECONDS: u64 = 86_400;

pub(crate) fn refusal(code: &'static str, message: &'static str) -> FunctionError {
    PluginError::new(code, message).into()
}

pub(crate) fn unknown_agent() -> FunctionError {
    refusal(
        "codex.configuration.unknownAgent",
        "This plugin configures only the codex agent.",
    )
}

pub(crate) fn invalid_params() -> FunctionError {
    refusal(
        "codex.configuration.invalidParams",
        "The request does not name the files or the change as Core sends them.",
    )
}

pub(crate) fn unknown_file() -> FunctionError {
    refusal(
        "codex.configuration.unknownFile",
        "The file is not one the plugin declares.",
    )
}

fn wrong_file() -> FunctionError {
    refusal(
        "codex.configuration.wrongFile",
        "hooks.json holds no MCP servers.",
    )
}

pub(crate) fn unreadable_file() -> FunctionError {
    refusal(
        "codex.configuration.unreadableFile",
        "A Codex configuration file could not be read.",
    )
}

pub(crate) fn invalid_file() -> FunctionError {
    refusal(
        "codex.configuration.invalidFile",
        "A Codex configuration file is not valid TOML or JSON of Codex's shape.",
    )
}

fn unsupported_transport() -> FunctionError {
    refusal(
        "codex.configuration.unsupportedTransport",
        "Codex connects to MCP servers over stdio or streamable HTTP, not SSE.",
    )
}

fn unsupported_event() -> FunctionError {
    refusal(
        "codex.configuration.unsupportedEvent",
        "Codex runs no hooks for this event.",
    )
}

fn not_found() -> FunctionError {
    refusal(
        "codex.configuration.notFound",
        "The file holds no such server or hook.",
    )
}

pub(crate) fn write_failed() -> FunctionError {
    refusal(
        "codex.configuration.writeFailed",
        "The staged copy could not be written.",
    )
}

/// Where Codex keeps what the declared files do not name: its plugins and
/// its own skills.
pub struct Places {
    /// `$CODEX_HOME`, or `~/.codex`.
    pub codex: Option<PathBuf>,
}

impl Places {
    /// The places of the user running the backend, as Codex finds them.
    pub fn of_this_user() -> Self {
        let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
            .map(PathBuf::from)
            .filter(|home| home.is_absolute());
        let codex = std::env::var_os("CODEX_HOME")
            .filter(|dir| !dir.is_empty())
            .map(PathBuf::from)
            .filter(|dir| dir.is_absolute())
            .or_else(|| home.map(|home| home.join(".codex")));
        Self { codex }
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
pub(crate) fn display_name(text: &str) -> Option<String> {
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

/// The declared file with `id` among `{files: [{id, path, exists}]}`.
pub(crate) fn given_named(params: &Value, wanted: &str) -> Result<Option<Given>, FunctionError> {
    let files = params["files"].as_array().ok_or_else(invalid_params)?;
    let mut found = None;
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
        if id == wanted && found.replace(Given { path, exists }).is_some() {
            return Err(invalid_params());
        }
    }
    Ok(found)
}

/// `config` and `hooks` of `{files: [{id, path, exists}]}`.
pub(crate) fn given_files(params: &Value) -> Result<(Option<Given>, Option<Given>), FunctionError> {
    let files = params["files"].as_array().ok_or_else(invalid_params)?;
    let (mut config, mut hooks) = (None, None);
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
            CONFIG => &mut config,
            HOOKS => &mut hooks,
            CATALOG => continue,
            _ => return Err(unknown_file()),
        };
        if slot.replace(Given { path, exists }).is_some() {
            return Err(invalid_params());
        }
    }
    Ok((config, hooks))
}

/// Who configured an item: the user, whose files `edit` changes, or a Codex
/// plugin, which Lithe only shows.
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

/// The variables or headers of a server, at most 64 with distinct names
/// (header names ignoring ASCII case), each with its value when the files
/// hold one Core keeps. The values go to Core and nowhere else: never into a
/// log or an error.
struct Variables {
    header: bool,
    list: Vec<Value>,
}

impl Variables {
    fn new(header: bool) -> Self {
        Self {
            header,
            list: Vec::new(),
        }
    }

    /// Adds `name`, with `value` when it is text Core keeps; the first of a
    /// name stays.
    fn add(&mut self, name: &str, value: Option<&Value>) {
        let header = self.header;
        let taken = self.list.iter().any(|known| {
            known["name"].as_str().is_some_and(|known| {
                if header {
                    known.eq_ignore_ascii_case(name)
                } else {
                    known == name
                }
            })
        });
        if !variable_name(name) || taken || self.list.len() >= MAX_NAMES {
            return;
        }
        let mut variable = Map::new();
        variable.insert("name".into(), name.into());
        if let Some(value) = value
            .and_then(Value::as_str)
            .filter(|value| value_ok(value, header))
        {
            variable.insert("value".into(), value.into());
        }
        self.list.push(variable.into());
    }

    /// Adds each entry of a table with its value.
    fn table(&mut self, table: &Value) {
        for (name, value) in table.as_object().into_iter().flatten() {
            self.add(name, Some(value));
        }
    }
}

/// A value Core keeps: at most 32 KiB without NUL, a header's on one line.
fn value_ok(value: &str, header: bool) -> bool {
    value.len() <= MAX_VALUE_BYTES
        && !value.contains('\0')
        && !(header && (value.contains('\n') || value.contains('\r')))
}

/// A server as the snapshot gives it, or `None` when Core would refuse it.
fn server(
    name: &str,
    transport: &str,
    command: Option<&str>,
    args: Vec<&str>,
    url: Option<&str>,
    variables: Variables,
) -> Option<Map<String, Value>> {
    if !name_ok(name) || args.len() > MAX_ARGS || !args.iter().all(|arg| text_ok(arg)) {
        return None;
    }
    let mut server = Map::new();
    server.insert("name".into(), name.into());
    server.insert("transport".into(), transport.into());
    if transport == "stdio" {
        server.insert("command".into(), command.filter(|c| command_ok(c))?.into());
        if !args.is_empty() {
            server.insert("args".into(), args.into());
        }
    } else {
        server.insert("url".into(), url.filter(|url| web_url(url))?.into());
    }
    if !variables.list.is_empty() {
        let key = if variables.header {
            "headers"
        } else {
            "environment"
        };
        server.insert(key.into(), variables.list.into());
    }
    Some(server)
}

/// Seconds as Core takes them: a whole number from 1 to 86400. Codex also
/// reads a number with a fraction, which is not reported.
fn whole_seconds(value: &Value) -> Option<u64> {
    let seconds = value.as_f64()?;
    (seconds.fract() == 0.0 && (1.0..=MAX_TIMEOUT_SECONDS as f64).contains(&seconds))
        .then_some(seconds as u64)
}

/// A `[mcp_servers.<name>]` of `config.toml`. Codex has no transport key: a
/// `command` is stdio, a `url` streamable HTTP. The values of variables and
/// headers go to Core, which keeps them from everyone else; what Codex takes
/// from its own environment (`env_vars`, `env_http_headers`, a bearer token)
/// has no value in the file and is reported by name.
fn codex_server(name: &str, entry: &Value) -> Option<Map<String, Value>> {
    let mut server = if let Some(command) = entry["command"].as_str() {
        if entry.get("url").is_some() {
            return None;
        }
        let mut environment = Variables::new(false);
        environment.table(&entry["env"]);
        for variable in entry["env_vars"].as_array().into_iter().flatten() {
            if let Some(name) = variable.as_str().or_else(|| variable["name"].as_str()) {
                environment.add(name, None);
            }
        }
        let args = strings(&entry["args"])?;
        server(name, "stdio", Some(command), args, None, environment)?
    } else {
        let url = entry["url"].as_str()?;
        let mut headers = Variables::new(true);
        headers.table(&entry["http_headers"]);
        for (header, _) in entry["env_http_headers"].as_object().into_iter().flatten() {
            headers.add(header, None);
        }
        if entry.get("bearer_token_env_var").is_some() || entry.get("bearer_token").is_some() {
            headers.add("Authorization", None);
        }
        server(name, "http", None, Vec::new(), Some(url), headers)?
    };
    if entry["enabled"] == false {
        server.insert("enabled".into(), false.into());
    }
    // Names Core takes, each once; Core shows at most 256.
    let mut tools: Vec<&str> = Vec::new();
    for tool in entry["disabled_tools"].as_array().into_iter().flatten() {
        if let Some(tool) = tool.as_str().filter(|tool| {
            !tool.is_empty()
                && tool.chars().count() <= MAX_NAME_CHARS
                && !tool.chars().any(char::is_control)
        }) {
            if !tools.contains(&tool) && tools.len() < MAX_TOOLS {
                tools.push(tool);
            }
        }
    }
    if !tools.is_empty() {
        server.insert("disabledTools".into(), tools.into());
    }
    // `startup_timeout_ms` is the older spelling Codex still reads.
    let startup = whole_seconds(&entry["startup_timeout_sec"]).or_else(|| {
        entry["startup_timeout_ms"]
            .as_u64()
            .filter(|ms| ms % 1000 == 0)
            .and_then(|ms| whole_seconds(&json!(ms / 1000)))
    });
    if let Some(seconds) = startup {
        server.insert("startupTimeoutSeconds".into(), seconds.into());
    }
    if let Some(seconds) = whole_seconds(&entry["tool_timeout_sec"]) {
        server.insert("callTimeoutSeconds".into(), seconds.into());
    }
    Some(server)
}

/// A server of a plugin's `.mcp.json`, which names its transport.
fn plugin_server(name: &str, entry: &Value) -> Option<Map<String, Value>> {
    let command = entry["command"].as_str();
    let transport = match entry["type"].as_str() {
        None if command.is_some() => "stdio",
        None => "http",
        Some("stdio") => "stdio",
        Some("http" | "streamable-http" | "streamable_http") => "http",
        Some("sse") => "sse",
        Some(_) => return None,
    };
    if transport == "stdio" {
        let mut environment = Variables::new(false);
        environment.table(&entry["env"]);
        let args = strings(&entry["args"])?;
        server(name, transport, command, args, None, environment)
    } else {
        let mut headers = Variables::new(true);
        headers.table(&entry["headers"]);
        let url = entry["url"].as_str();
        server(name, transport, None, Vec::new(), url, headers)
    }
}

/// The command a handler runs on this platform.
fn json_command(handler: &Value) -> Option<&str> {
    let windows = if cfg!(windows) {
        handler["commandWindows"]
            .as_str()
            .or_else(|| handler["command_windows"].as_str())
    } else {
        None
    };
    windows.or_else(|| handler["command"].as_str())
}

/// A group's matcher; an empty one matches everything, as none does.
fn json_matcher(group: &Value) -> Option<&str> {
    group["matcher"]
        .as_str()
        .filter(|matcher| !matcher.is_empty())
}

/// Whether `handler` is a command handler that runs `command`.
fn json_is(handler: &Value, command: &str) -> bool {
    handler["type"] == "command" && json_command(handler) == Some(command)
}

/// The skills `[[skills.config]]` turns off, by name or by path.
#[derive(Default)]
struct Disabled {
    names: BTreeSet<String>,
    paths: BTreeSet<PathBuf>,
}

impl Disabled {
    fn of(config: &Value) -> Self {
        let mut disabled = Self::default();
        for entry in config["skills"]["config"].as_array().into_iter().flatten() {
            if entry["enabled"] != false {
                continue;
            }
            if let Some(name) = entry["name"].as_str() {
                disabled.names.insert(name.to_string());
            }
            if let Some(path) = entry["path"].as_str() {
                disabled.paths.insert(PathBuf::from(path));
            }
        }
        disabled
    }

    fn off(&self, name: &str, dir: &Path) -> bool {
        self.names.contains(name)
            || self.paths.contains(dir)
            || self.paths.contains(&dir.join("SKILL.md"))
    }
}

/// What the files and plugins hold, and what could not be used.
#[derive(Default)]
struct Found {
    servers: Vec<Value>,
    hooks: Vec<Value>,
    skills: Vec<Value>,
    /// Plugin files that could not be read, and a broken `hooks.json`.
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

    /// The command hooks of `{<Event>: [{matcher?, hooks: [handler]}]}`;
    /// answers how many it took.
    fn hooks(&mut self, events: &Value, origin: &Origin) -> usize {
        let mut taken = 0;
        for (event, groups) in events.as_object().into_iter().flatten() {
            if !EVENTS.contains(&event.as_str()) {
                continue;
            }
            for group in groups.as_array().into_iter().flatten() {
                let matcher = json_matcher(group);
                for handler in group["hooks"].as_array().into_iter().flatten() {
                    // Codex skips a handler without a command, and Lithe
                    // shows only command handlers.
                    let Some(command) = json_command(handler).filter(|c| !c.trim().is_empty())
                    else {
                        continue;
                    };
                    if handler["type"] != "command" {
                        continue;
                    }
                    if self.hooks.len() >= MAX_HOOKS
                        || !text_ok(command)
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
                    taken += 1;
                }
            }
        }
        taken
    }

    /// The variables of `[shell_environment_policy.set]` with their values.
    /// A value that is not text Core keeps is left out, and the variable goes
    /// by its name alone; a name the library cannot hold is skipped. The
    /// values go to Core and nowhere else: never into a log or an error.
    fn environment(&mut self, set: &Value) -> Vec<Value> {
        let mut variables = Vec::new();
        for (name, value) in set.as_object().into_iter().flatten() {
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
    fn skills_in(&mut self, dir: &Path, provider: Option<&str>, disabled: &Disabled) {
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
            if disabled.off(&name, &path) {
                continue;
            }
            if self.skills.len() >= MAX_SKILLS {
                self.skipped += 1;
                continue;
            }
            let mut skill = Map::new();
            skill.insert("name".into(), name.into());
            if let Some(about) = about.as_deref().and_then(description) {
                skill.insert("description".into(), about.into());
            }
            if let Some(provider) = provider {
                skill.insert("provider".into(), provider.into());
            }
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

/// A name Codex uses as one directory: no separators, no `.` or `..`.
fn plain_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && name != "."
        && name != ".."
        && !name.contains(['/', '\\'])
        && !name.chars().any(char::is_control)
}

/// Orders plugin versions by their dot-separated parts, numbers as numbers.
fn compare_versions(left: &str, right: &str) -> Ordering {
    let mut left = left.split(['.', '-', '+']);
    let mut right = right.split(['.', '-', '+']);
    loop {
        let (a, b) = match (left.next(), right.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(a), Some(b)) => (a, b),
        };
        let order = match (a.parse::<u64>(), b.parse::<u64>()) {
            (Ok(a), Ok(b)) => a.cmp(&b),
            (Ok(_), Err(_)) => Ordering::Greater,
            (Err(_), Ok(_)) => Ordering::Less,
            (Err(_), Err(_)) => a.cmp(b),
        };
        if order != Ordering::Equal {
            return order;
        }
    }
}

/// The installed version Codex uses: `local` when there is one, otherwise
/// the highest.
fn active_version(dir: &Path) -> Option<PathBuf> {
    let local = dir.join("local");
    if fs::symlink_metadata(&local).is_ok_and(|meta| meta.is_dir()) {
        return Some(local);
    }
    directories(dir)
        .into_iter()
        .max_by(|(a, _), (b, _)| compare_versions(a, b))
        .map(|(_, path)| path)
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

/// An enabled Codex plugin.
struct Plugin {
    provider: String,
    root: PathBuf,
    manifest: Value,
    /// Servers the user turned off with `[plugins."<id>".mcp_servers.<name>]`.
    servers_off: BTreeSet<String>,
}

const MANIFESTS: [&str; 4] = [
    ".codex-plugin/plugin.json",
    ".claude-plugin/plugin.json",
    ".cursor-plugin/plugin.json",
    "plugin.json",
];

impl Found {
    fn plugin_json(&mut self, root: &Path, relative: &str) -> Option<Value> {
        let path = plugin_path(root, relative)?;
        match read_text(&path, MAX_PLUGIN_FILE) {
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

    /// The plugins `[plugins."<name>@<marketplace>"]` enables, as installed
    /// under `$CODEX_HOME/plugins/cache/<marketplace>/<name>/<version>`.
    fn plugins(&mut self, config: &Value, codex: &Path) -> Vec<Plugin> {
        let mut plugins = Vec::new();
        let cache = codex.join("plugins").join("cache");
        for (id, entry) in config["plugins"].as_object().into_iter().flatten() {
            if entry["enabled"] == false {
                continue;
            }
            let Some((name, marketplace)) = id.rsplit_once('@') else {
                continue;
            };
            if !plain_name(name) || !plain_name(marketplace) || plugins.len() >= MAX_PLUGINS {
                continue;
            }
            let Some(root) = active_version(&cache.join(marketplace).join(name)) else {
                continue;
            };
            let Some(manifest) = MANIFESTS
                .iter()
                .find_map(|manifest| self.plugin_json(&root, manifest))
            else {
                continue;
            };
            let provider = [
                manifest["interface"]["displayName"].as_str(),
                manifest["name"].as_str(),
                Some(name),
            ]
            .into_iter()
            .flatten()
            .find_map(display_name)
            .unwrap_or_else(|| name.to_string());
            let servers_off = entry["mcp_servers"]
                .as_object()
                .into_iter()
                .flatten()
                .filter(|(_, overlay)| overlay["enabled"] == false)
                .map(|(name, _)| name.clone())
                .collect();
            plugins.push(Plugin {
                provider,
                root,
                manifest,
                servers_off,
            });
        }
        plugins
    }

    /// The servers, hooks and skills a plugin brings.
    fn plugin(&mut self, plugin: &Plugin, disabled: &Disabled) {
        let origin = Origin::Plugin(plugin.provider.clone());
        let servers = match &plugin.manifest["mcpServers"] {
            Value::String(path) => self.plugin_json(&plugin.root, path),
            Value::Null => self.plugin_json(&plugin.root, ".mcp.json"),
            inline @ Value::Object(_) => Some(inline.clone()),
            _ => None,
        };
        if let Some(servers) = servers {
            let servers = if servers["mcpServers"].is_object() {
                &servers["mcpServers"]
            } else {
                &servers
            };
            for (name, entry) in servers.as_object().into_iter().flatten() {
                if !plugin.servers_off.contains(name) {
                    self.server(plugin_server(name, entry), &origin);
                }
            }
        }

        let hooks: Vec<Value> = match &plugin.manifest["hooks"] {
            Value::String(path) => self.plugin_json(&plugin.root, path).into_iter().collect(),
            Value::Array(paths) => paths
                .iter()
                .filter_map(Value::as_str)
                .filter_map(|path| self.plugin_json(&plugin.root, path))
                .collect(),
            Value::Null => self
                .plugin_json(&plugin.root, "hooks/hooks.json")
                .into_iter()
                .collect(),
            inline @ Value::Object(_) => vec![inline.clone()],
            _ => Vec::new(),
        };
        for source in &hooks {
            let events = if source["hooks"].is_object() {
                &source["hooks"]
            } else {
                source
            };
            self.hooks(events, &origin);
        }

        let skills: Vec<&str> = match &plugin.manifest["skills"] {
            Value::String(path) => vec![path.as_str()],
            Value::Array(paths) => paths.iter().filter_map(Value::as_str).collect(),
            Value::Null => vec!["skills"],
            _ => Vec::new(),
        };
        for dir in skills {
            if let Some(dir) = plugin_path(&plugin.root, dir) {
                self.skills_in(&dir, Some(&plugin.provider), disabled);
            }
        }
    }
}

/// `config.toml` as JSON; an absent file is empty.
pub(crate) fn user_config(path: &Path) -> Result<Value, FunctionError> {
    match read_text(path, MAX_FILE) {
        Ok(None) => Ok(Value::Object(Map::new())),
        Ok(Some(text)) => toml::from_str::<toml::Table>(&text)
            .ok()
            .and_then(|table| serde_json::to_value(table).ok())
            .ok_or_else(invalid_file),
        Err(Failure::Invalid) => Err(invalid_file()),
        Err(Failure::TooLarge | Failure::Unreadable) => Err(unreadable_file()),
    }
}

/// The events object of `hooks.json`, `{description?, hooks}`; Codex loads
/// no hook of a file with other keys.
fn hook_events(text: &str) -> Option<Value> {
    if text.trim().is_empty() {
        return Some(Value::Object(Map::new()));
    }
    let root: Value = serde_json::from_str(text).ok()?;
    let root = root.as_object()?;
    if root
        .keys()
        .any(|key| key != "description" && key != "hooks")
    {
        return None;
    }
    match root.get("hooks") {
        None => Some(Value::Object(Map::new())),
        Some(events @ Value::Object(_)) => Some(events.clone()),
        Some(_) => None,
    }
}

/// What `read` answers, with the counts the backend logs.
pub struct Snapshot {
    pub answer: Value,
    pub unreadable: u64,
    pub skipped: u64,
}

/// Answers `{agentID, files: [{id, path, exists}]}` with what the files
/// configure, Codex's plugins add, and where a change of each category goes.
pub fn read(params: &Value, places: &Places) -> Result<Snapshot, FunctionError> {
    check_agent(params)?;
    let (config_file, hooks_file) = given_files(params)?;
    let mut found = Found::default();

    let config = match &config_file {
        Some(file) if file.exists => user_config(&file.path)?,
        _ => Value::Object(Map::new()),
    };
    // A server the user turned off is reported with `enabled: false`.
    for (name, entry) in config["mcp_servers"].as_object().into_iter().flatten() {
        found.server(codex_server(name, entry), &Origin::User);
    }

    // Codex skips a `hooks.json` it cannot parse and runs the rest.
    let mut json_hooks = 0;
    let mut json_usable = hooks_file.is_some();
    if let Some(file) = hooks_file.as_ref().filter(|file| file.exists) {
        match read_text(&file.path, MAX_FILE) {
            Ok(text) => match hook_events(text.as_deref().unwrap_or_default()) {
                Some(events) => json_hooks = found.hooks(&events, &Origin::User),
                None => {
                    json_usable = false;
                    found.unreadable += 1;
                }
            },
            Err(Failure::Invalid) => {
                json_usable = false;
                found.unreadable += 1;
            }
            Err(Failure::TooLarge | Failure::Unreadable) => return Err(unreadable_file()),
        }
    }
    // `[hooks]` holds the events beside `state`, which is no event.
    let inline_hooks = found.hooks(&config["hooks"], &Origin::User);
    let environment = found.environment(&config["shell_environment_policy"]["set"]);

    let disabled = Disabled::of(&config);
    if let Some(codex) = &places.codex {
        // Codex's own skills, and those of the old user directory it still
        // loads; Lithe links its skills into `~/.agents/skills`.
        let skills = codex.join("skills");
        found.skills_in(&skills.join(".system"), None, &disabled);
        found.skills_in(&skills, None, &disabled);
        for plugin in found.plugins(&config, codex) {
            found.plugin(&plugin, &disabled);
        }
    }

    let mut targets = Map::new();
    if config_file.is_some() {
        targets.insert("mcpServers".into(), CONFIG.into());
        targets.insert("environment".into(), CONFIG.into());
    }
    // Hooks go where the user keeps them: `config.toml` when only it holds
    // hooks, otherwise `hooks.json`. With hooks turned off they are only
    // shown.
    if config["features"]["hooks"] != false {
        let target = if config_file.is_some() && inline_hooks > 0 && json_hooks == 0 {
            Some(CONFIG)
        } else if json_usable {
            Some(HOOKS)
        } else if config_file.is_some() && hooks_file.is_none() {
            Some(CONFIG)
        } else {
            None
        };
        if let Some(target) = target {
            targets.insert("hooks".into(), target.into());
        }
    }

    let documents = documents::read(params)?;

    Ok(Snapshot {
        answer: json!({
            "format": "litheAgentConfiguration",
            "version": 0,
            "mcpServers": found.servers,
            "hooks": found.hooks,
            "hookEvents": EVENTS,
            "skills": found.skills,
            "environment": environment,
            "subagents": documents.subagents,
            "targets": targets,
        }),
        unreadable: found.unreadable + documents.unreadable,
        skipped: found.skipped + documents.skipped,
    })
}

// ---------------------------------------------------------------------------
// Editing.

/// A server the library puts: stdio with `command`, streamable HTTP with
/// `url`, with every field the manifest declares.
struct Server {
    name: String,
    command: Option<String>,
    args: Vec<String>,
    url: Option<String>,
    /// The `env` of a stdio server or the `http_headers` of an http one,
    /// with their values.
    variables: Vec<(String, String)>,
    enabled: bool,
    disabled_tools: Vec<String>,
    startup_timeout: Option<u64>,
    call_timeout: Option<u64>,
}

impl Server {
    fn of(server: &Value) -> Result<Self, FunctionError> {
        let name = server["name"]
            .as_str()
            .filter(|name| name_ok(name))
            .ok_or_else(invalid_params)?;
        let args = strings(&server["args"]).ok_or_else(invalid_params)?;
        let has = |key: &str| !server[key].is_null();
        let (command, url, variables) = match server["transport"].as_str() {
            Some("stdio") => {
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
                let variables = put_variables(&server["environment"], false)?;
                (Some(command.to_string()), None, variables)
            }
            Some("http") => {
                let url = server["url"]
                    .as_str()
                    .filter(|url| web_url(url))
                    .ok_or_else(invalid_params)?;
                if has("command") || has("environment") || !args.is_empty() {
                    return Err(invalid_params());
                }
                let variables = put_variables(&server["headers"], true)?;
                (None, Some(url.to_string()), variables)
            }
            Some("sse") => return Err(unsupported_transport()),
            _ => return Err(invalid_params()),
        };
        let enabled = match &server["enabled"] {
            Value::Null => true,
            Value::Bool(enabled) => *enabled,
            _ => return Err(invalid_params()),
        };
        let tools = strings(&server["disabledTools"]).ok_or_else(invalid_params)?;
        let distinct = tools
            .iter()
            .enumerate()
            .all(|(at, tool)| !tools[..at].contains(tool));
        if tools.len() > MAX_TOOLS || !distinct || !tools.iter().all(|tool| name_ok(tool)) {
            return Err(invalid_params());
        }
        let seconds = |key: &str| match &server[key] {
            Value::Null => Ok(None),
            value => value
                .as_u64()
                .filter(|seconds| (1..=MAX_TIMEOUT_SECONDS).contains(seconds))
                .map(Some)
                .ok_or_else(invalid_params),
        };
        Ok(Self {
            name: name.to_string(),
            command,
            args: args.into_iter().map(str::to_string).collect(),
            url,
            variables,
            enabled,
            disabled_tools: tools.into_iter().map(str::to_string).collect(),
            startup_timeout: seconds("startupTimeoutSeconds")?,
            call_timeout: seconds("callTimeoutSeconds")?,
        })
    }
}

/// The variables of a server Core puts: `[{name, value}]`, every one with
/// its value. The values are never logged and never put into an error.
fn put_variables(list: &Value, header: bool) -> Result<Vec<(String, String)>, FunctionError> {
    let Some(list) = list.as_array() else {
        return if list.is_null() {
            Ok(Vec::new())
        } else {
            Err(invalid_params())
        };
    };
    if list.len() > MAX_NAMES {
        return Err(invalid_params());
    }
    let mut variables: Vec<(String, String)> = Vec::new();
    for variable in list {
        let (Some(name), Some(value)) = (variable["name"].as_str(), variable["value"].as_str())
        else {
            return Err(invalid_params());
        };
        let taken = variables.iter().any(|(known, _)| {
            if header {
                known.eq_ignore_ascii_case(name)
            } else {
                known == name
            }
        });
        if !variable_name(name) || !value_ok(value, header) || taken {
            return Err(invalid_params());
        }
        variables.push((name.to_string(), value.to_string()));
    }
    Ok(variables)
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
}

enum Change {
    PutServer(Server),
    RemoveServer(String),
    PutHook(Hook),
    RemoveHook(Hook),
    /// A variable of `[shell_environment_policy.set]` and its value, which
    /// is never logged.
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
    if id != CONFIG && id != HOOKS {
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
    let edited = match (id, &change) {
        (CONFIG, Change::PutServer(server)) => toml_put_server(&text, server)?,
        (CONFIG, Change::RemoveServer(name)) => toml_remove_server(&text, name)?,
        (CONFIG, Change::PutHook(hook)) => toml_put_hook(&text, hook)?,
        (CONFIG, Change::RemoveHook(hook)) => toml_remove_hook(&text, hook)?,
        (_, Change::PutHook(hook)) => json_put_hook(&text, hook)?,
        (_, Change::RemoveHook(hook)) => json_remove_hook(&text, hook)?,
        (CONFIG, Change::PutVariable(name, value)) => toml_put_variable(&text, name, value)?,
        (CONFIG, Change::RemoveVariable(name)) => toml_remove_variable(&text, name)?,
        (
            _,
            Change::PutServer(_)
            | Change::RemoveServer(_)
            | Change::PutVariable(..)
            | Change::RemoveVariable(_),
        ) => return Err(wrong_file()),
    };
    let changed = match edited {
        Some(text) => {
            fs::write(&staging, text).map_err(|_| write_failed())?;
            true
        }
        None => false,
    };
    Ok(json!({ "format": "litheAgentConfigurationEdit", "version": 0, "changed": changed }))
}

// `hooks.json`, rewritten with its keys in their order.

fn json_root(text: &str) -> Result<Map<String, Value>, FunctionError> {
    if text.trim().is_empty() {
        return Ok(Map::new());
    }
    match serde_json::from_str(text) {
        Ok(Value::Object(root)) => Ok(root),
        _ => Err(invalid_file()),
    }
}

fn json_text(root: Map<String, Value>) -> Result<String, FunctionError> {
    let mut text =
        serde_json::to_string_pretty(&Value::Object(root)).map_err(|_| write_failed())?;
    text.push('\n');
    Ok(text)
}

fn json_group_empty(group: &Value) -> bool {
    match group.get("hooks") {
        None => true,
        Some(handlers) => handlers.as_array().is_some_and(Vec::is_empty),
    }
}

fn json_put_hook(text: &str, hook: &Hook) -> Result<Option<String>, FunctionError> {
    let mut root = json_root(text)?;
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
        json_matcher(group) == hook.matcher.as_deref()
            && group["hooks"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|handler| json_is(handler, &hook.command))
    });
    if present {
        return Ok(None);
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
    json_text(root).map(Some)
}

fn json_remove_hook(text: &str, hook: &Hook) -> Result<Option<String>, FunctionError> {
    let mut root = json_root(text)?;
    let events = root
        .get_mut("hooks")
        .and_then(Value::as_object_mut)
        .ok_or_else(not_found)?;
    let groups = events
        .get_mut(&hook.event)
        .and_then(Value::as_array_mut)
        .ok_or_else(not_found)?;
    let mut removed = 0;
    for group in groups.iter_mut() {
        if json_matcher(group) != hook.matcher.as_deref() {
            continue;
        }
        if let Some(handlers) = group.get_mut("hooks").and_then(Value::as_array_mut) {
            let before = handlers.len();
            handlers.retain(|handler| !json_is(handler, &hook.command));
            removed += before - handlers.len();
        }
    }
    if removed == 0 {
        return Err(not_found());
    }
    while groups.last().is_some_and(json_group_empty) {
        groups.pop();
    }
    if groups.is_empty() {
        events.shift_remove(&hook.event);
    }
    json_text(root).map(Some)
}

// `config.toml`, edited in place so comments and layout stay.

pub(crate) fn toml_doc(text: &str) -> Result<DocumentMut, FunctionError> {
    text.parse::<DocumentMut>().map_err(|_| invalid_file())
}

/// A table that shows no header of its own, like `[mcp_servers]` above
/// `[mcp_servers.<name>]`.
pub(crate) fn implicit_table() -> Item {
    let mut table = Table::new();
    table.set_implicit(true);
    Item::Table(table)
}

/// Whether `entry` is exactly `server`, with nothing else configured,
/// however the file spells it.
fn toml_same_server(entry: &dyn TableLike, server: &Server) -> bool {
    let mut expected = Table::new();
    toml_fill_server(&mut expected, server);
    toml_plain(entry).is_some_and(|entry| Some(entry) == toml_plain(&expected))
}

/// The values of `entry`, without how the file lays them out.
fn toml_plain(entry: &dyn TableLike) -> Option<toml::Table> {
    let mut table = Table::new();
    for (key, item) in entry.iter() {
        table.insert(key, item.clone());
    }
    let mut doc = DocumentMut::new();
    doc.insert("server", Item::Table(table));
    match toml::from_str::<toml::Table>(&doc.to_string())
        .ok()?
        .remove("server")?
    {
        toml::Value::Table(table) => Some(table),
        _ => None,
    }
}

fn toml_fill_server(entry: &mut dyn TableLike, server: &Server) {
    let variables: toml_edit::InlineTable = server
        .variables
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    match &server.command {
        Some(command) => {
            entry.insert("command", toml_edit::value(command.as_str()));
            if !server.args.is_empty() {
                let args: toml_edit::Array = server.args.iter().map(String::as_str).collect();
                entry.insert("args", toml_edit::value(args));
            }
            if !variables.is_empty() {
                entry.insert("env", toml_edit::value(variables));
            }
        }
        None => {
            let url = server.url.as_deref().unwrap_or_default();
            entry.insert("url", toml_edit::value(url));
            if !variables.is_empty() {
                entry.insert("http_headers", toml_edit::value(variables));
            }
        }
    }
    if !server.enabled {
        entry.insert("enabled", toml_edit::value(false));
    }
    if !server.disabled_tools.is_empty() {
        let tools: toml_edit::Array = server.disabled_tools.iter().map(String::as_str).collect();
        entry.insert("disabled_tools", toml_edit::value(tools));
    }
    // Whole seconds: at most 86400, so always an i64.
    if let Some(seconds) = server.startup_timeout {
        entry.insert("startup_timeout_sec", toml_edit::value(seconds as i64));
    }
    if let Some(seconds) = server.call_timeout {
        entry.insert("tool_timeout_sec", toml_edit::value(seconds as i64));
    }
}

/// Makes `[mcp_servers.<name>]` exactly the server: a server of that name is
/// replaced where it stands, its variables and headers with it.
fn toml_put_server(text: &str, server: &Server) -> Result<Option<String>, FunctionError> {
    let mut doc = toml_doc(text)?;
    let servers = doc
        .entry("mcp_servers")
        .or_insert(implicit_table())
        .as_table_like_mut()
        .ok_or_else(invalid_file)?;
    if let Some(item) = servers.get_mut(&server.name) {
        let entry = item.as_table_like_mut().ok_or_else(invalid_file)?;
        if toml_same_server(entry, server) {
            return Ok(None);
        }
        let keys: Vec<String> = entry.iter().map(|(key, _)| key.to_string()).collect();
        for key in keys {
            entry.remove(&key);
        }
        toml_fill_server(entry, server);
    } else {
        let mut entry = Table::new();
        toml_fill_server(&mut entry, server);
        servers.insert(&server.name, Item::Table(entry));
    }
    Ok(Some(doc.to_string()))
}

fn toml_remove_server(text: &str, name: &str) -> Result<Option<String>, FunctionError> {
    let mut doc = toml_doc(text)?;
    doc.get_mut("mcp_servers")
        .and_then(Item::as_table_like_mut)
        .and_then(|servers| servers.remove(name))
        .ok_or_else(not_found)?;
    Ok(Some(doc.to_string()))
}

/// Makes `shell_environment_policy.set.<name>` the value, where the
/// variable stands when it is there; a new `set` is a table of its own, or
/// an inline one inside an inline policy.
fn toml_put_variable(text: &str, name: &str, value: &str) -> Result<Option<String>, FunctionError> {
    let mut doc = toml_doc(text)?;
    let policy = doc
        .entry("shell_environment_policy")
        .or_insert(implicit_table());
    let inline = policy.is_inline_table();
    let policy = policy.as_table_like_mut().ok_or_else(invalid_file)?;
    if policy.get("set").is_none() {
        let set = if inline {
            toml_edit::value(toml_edit::InlineTable::new())
        } else {
            Item::Table(Table::new())
        };
        policy.insert("set", set);
    }
    let set = policy
        .get_mut("set")
        .and_then(Item::as_table_like_mut)
        .ok_or_else(invalid_file)?;
    match set.get_mut(name) {
        Some(item) if item.as_str() == Some(value) => return Ok(None),
        Some(item) if item.is_value() => {
            let decor = item.as_value().map(|old| old.decor().clone());
            *item = toml_edit::value(value);
            if let (Some(decor), Some(new)) = (decor, item.as_value_mut()) {
                *new.decor_mut() = decor;
            }
        }
        _ => {
            set.insert(name, toml_edit::value(value));
        }
    }
    Ok(Some(doc.to_string()))
}

fn toml_remove_variable(text: &str, name: &str) -> Result<Option<String>, FunctionError> {
    let mut doc = toml_doc(text)?;
    doc.get_mut("shell_environment_policy")
        .and_then(Item::as_table_like_mut)
        .and_then(|policy| policy.get_mut("set"))
        .and_then(Item::as_table_like_mut)
        .and_then(|set| set.remove(name))
        .ok_or_else(not_found)?;
    Ok(Some(doc.to_string()))
}

/// The tables of an array of tables, or of an array of inline tables.
fn toml_tables(item: &Item) -> Option<Vec<&dyn TableLike>> {
    match item {
        Item::ArrayOfTables(tables) => {
            Some(tables.iter().map(|table| table as &dyn TableLike).collect())
        }
        Item::Value(toml_edit::Value::Array(values)) => values
            .iter()
            .map(|value| value.as_inline_table().map(|table| table as &dyn TableLike))
            .collect(),
        _ => None,
    }
}

fn toml_matcher(group: &dyn TableLike) -> Option<&str> {
    group
        .get("matcher")
        .and_then(Item::as_str)
        .filter(|matcher| !matcher.is_empty())
}

fn toml_is(handler: &dyn TableLike, command: &str) -> bool {
    let text = |key: &str| handler.get(key).and_then(Item::as_str);
    let windows = if cfg!(windows) {
        text("commandWindows").or_else(|| text("command_windows"))
    } else {
        None
    };
    text("type") == Some("command") && windows.or_else(|| text("command")) == Some(command)
}

fn toml_group_empty(group: &dyn TableLike) -> bool {
    match group.get("hooks") {
        None => true,
        Some(handlers) => toml_tables(handlers).is_some_and(|handlers| handlers.is_empty()),
    }
}

fn toml_group(hook: &Hook) -> Table {
    let mut handler = Table::new();
    handler.insert("type", toml_edit::value("command"));
    handler.insert("command", toml_edit::value(hook.command.as_str()));
    if let Some(timeout) = hook.timeout.and_then(|seconds| i64::try_from(seconds).ok()) {
        handler.insert("timeout", toml_edit::value(timeout));
    }
    let mut handlers = ArrayOfTables::new();
    handlers.push(handler);
    let mut group = Table::new();
    if let Some(matcher) = &hook.matcher {
        group.insert("matcher", toml_edit::value(matcher.as_str()));
    }
    group.insert("hooks", Item::ArrayOfTables(handlers));
    group
}

/// Adds the hook to `[hooks]` as a new group after the event's others.
fn toml_put_hook(text: &str, hook: &Hook) -> Result<Option<String>, FunctionError> {
    let mut doc = toml_doc(text)?;
    let events = doc
        .entry("hooks")
        .or_insert(implicit_table())
        .as_table_like_mut()
        .ok_or_else(invalid_file)?;
    if let Some(groups) = events.get_mut(&hook.event) {
        let present = toml_tables(groups)
            .ok_or_else(invalid_file)?
            .iter()
            .any(|group| {
                toml_matcher(*group) == hook.matcher.as_deref()
                    && group
                        .get("hooks")
                        .and_then(toml_tables)
                        .into_iter()
                        .flatten()
                        .any(|handler| toml_is(handler, &hook.command))
            });
        if present {
            return Ok(None);
        }
        match groups {
            Item::ArrayOfTables(groups) => groups.push(toml_group(hook)),
            Item::Value(toml_edit::Value::Array(groups)) => {
                groups.push(toml_group(hook).into_inline_table());
            }
            _ => return Err(invalid_file()),
        }
    } else {
        let mut groups = ArrayOfTables::new();
        groups.push(toml_group(hook));
        events.insert(&hook.event, Item::ArrayOfTables(groups));
    }
    Ok(Some(doc.to_string()))
}

/// Removes the handlers of `group` that run the hook's command.
fn toml_remove_in(group: &mut dyn TableLike, hook: &Hook) -> usize {
    if toml_matcher(group) != hook.matcher.as_deref() {
        return 0;
    }
    match group.get_mut("hooks") {
        Some(Item::ArrayOfTables(handlers)) => {
            let before = handlers.len();
            handlers.retain(|handler| !toml_is(handler, &hook.command));
            before - handlers.len()
        }
        Some(Item::Value(toml_edit::Value::Array(handlers))) => {
            let before = handlers.len();
            handlers.retain(|handler| {
                !handler
                    .as_inline_table()
                    .is_some_and(|handler| toml_is(handler, &hook.command))
            });
            before - handlers.len()
        }
        _ => 0,
    }
}

/// Drops the empty groups at the end; answers how many groups are left.
fn toml_trim(groups: &mut Item) -> usize {
    match groups {
        Item::ArrayOfTables(groups) => {
            while let Some(last) = groups.len().checked_sub(1) {
                if !groups
                    .get(last)
                    .is_some_and(|group| toml_group_empty(group))
                {
                    break;
                }
                groups.remove(last);
            }
            groups.len()
        }
        Item::Value(toml_edit::Value::Array(groups)) => {
            while let Some(last) = groups.len().checked_sub(1) {
                let empty = groups
                    .get(last)
                    .and_then(toml_edit::Value::as_inline_table)
                    .is_some_and(|group| toml_group_empty(group));
                if !empty {
                    break;
                }
                groups.remove(last);
            }
            groups.len()
        }
        _ => 1,
    }
}

fn toml_remove_hook(text: &str, hook: &Hook) -> Result<Option<String>, FunctionError> {
    let mut doc = toml_doc(text)?;
    let events = doc
        .get_mut("hooks")
        .and_then(Item::as_table_like_mut)
        .ok_or_else(not_found)?;
    let groups = events.get_mut(&hook.event).ok_or_else(not_found)?;
    let removed: usize = match groups {
        Item::ArrayOfTables(tables) => tables
            .iter_mut()
            .map(|group| toml_remove_in(group, hook))
            .sum(),
        Item::Value(toml_edit::Value::Array(values)) => values
            .iter_mut()
            .filter_map(toml_edit::Value::as_inline_table_mut)
            .map(|group| toml_remove_in(group, hook))
            .sum(),
        _ => return Err(invalid_file()),
    };
    if removed == 0 {
        return Err(not_found());
    }
    if toml_trim(groups) == 0 {
        events.remove(&hook.event);
    }
    Ok(Some(doc.to_string()))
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
                "lithe-codex-configuration-{}-{}",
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
                codex: Some(self.0.join("codex")),
            }
        }

        /// What Core sends `read` for the two files below `codex/`.
        fn files(&self) -> Value {
            json!([
                { "id": CONFIG, "path": self.path("codex/config.toml"),
                  "exists": self.0.join("codex/config.toml").exists() },
                { "id": HOOKS, "path": self.path("codex/hooks.json"),
                  "exists": self.0.join("codex/hooks.json").exists() },
            ])
        }

        fn read(&self) -> Snapshot {
            read(
                &json!({ "agentID": AGENT, "files": self.files() }),
                &self.places(),
            )
            .unwrap_or_else(|error| panic!("{}", code(&error)))
        }

        /// `edit` of `codex/<file>` as Core sends it, the file standing in
        /// for its staged copy.
        fn edit(&self, id: &str, change: Value) -> Result<bool, String> {
            let file = if id == CONFIG {
                "codex/config.toml"
            } else {
                "codex/hooks.json"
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
            .find(|part| part.starts_with("codex.configuration."))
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

    const CONFIG_TOML: &str = r#"# My Codex setup.
model = "gpt-5.5"

[mcp_servers.docs]
command = "docs-server"
args = ["--port", "4000"]
env = { DOCS_KEY = "secret-docs-key" }
env_vars = ["DOCS_HOME", { name = "DOCS_USER" }]
startup_timeout_sec = 20.0
tool_timeout_sec = 90
disabled_tools = ["delete_page", "delete_page"]

[mcp_servers.search]
url = "https://search.example.test/mcp"
bearer_token_env_var = "SEARCH_TOKEN"
http_headers = { X-Team = "secret-team" }
env_http_headers = { X-Key = "SEARCH_KEY" }

[mcp_servers.paused]
command = "paused-server"
enabled = false
startup_timeout_ms = 3000
tool_timeout_sec = 2.5

[mcp_servers.broken]
startup_timeout_sec = 5

[hooks]
[[hooks.PreToolUse]]
matcher = "Bash"
[[hooks.PreToolUse.hooks]]
type = "command"
command = "check-bash"
timeout = 30

[hooks.state."/somewhere/config.toml:pre_tool_use:0:0"]
trusted_hash = "abc"

[plugins."tools@market"]
[plugins."tools@market".mcp_servers.quiet]
enabled = false

[plugins."gone@market"]
enabled = false

[projects."/secret/project"]
trust_level = "trusted"

[[skills.config]]
name = "hidden"
enabled = false
"#;

    /// The user's files, an enabled plugin with two versions, a disabled
    /// one, and Codex's own skills.
    fn codex_home(scratch: &Scratch) {
        scratch.write("codex/config.toml", CONFIG_TOML);
        scratch.write(
            "codex/hooks.json",
            r#"{ "description": "mine", "hooks": {
                "Stop": [ { "hooks": [ { "type": "command", "command": "notify-done" },
                                       { "type": "prompt", "prompt": "ignored" } ] } ],
                "NotAnEvent": [ { "hooks": [ { "type": "command", "command": "never" } ] } ]
            } }"#,
        );
        scratch.write(
            "codex/skills/.system/plan/SKILL.md",
            "---\nname: plan\ndescription: >\n  Plans the work\n  before it starts.\n---\nBody\n",
        );
        scratch.write(
            "codex/skills/legacy/SKILL.md",
            "---\ndescription: \"An old skill\"\n---\n",
        );
        scratch.write("codex/skills/hidden/SKILL.md", "---\nname: hidden\n---\n");
        let old = "codex/plugins/cache/market/tools/1.2.0";
        scratch.write(
            &format!("{old}/.codex-plugin/plugin.json"),
            r#"{"name":"old"}"#,
        );
        let tools = "codex/plugins/cache/market/tools/1.10.0";
        scratch.write(
            &format!("{tools}/.codex-plugin/plugin.json"),
            r#"{ "name": "tools", "interface": { "displayName": "Tool Kit" },
                 "hooks": "./config/hooks.json" }"#,
        );
        scratch.write(
            &format!("{tools}/.mcp.json"),
            r#"{ "mcpServers": {
                "lookup": { "type": "sse", "url": "https://lookup.example.test/sse",
                            "headers": { "Authorization": "secret-lookup" } },
                "local": { "command": "tool-local", "env": { "TOOL_KEY": "secret-tool" } },
                "quiet": { "command": "tool-quiet" } } }"#,
        );
        scratch.write(
            &format!("{tools}/config/hooks.json"),
            r#"{ "hooks": { "SessionStart": [ { "matcher": "",
                 "hooks": [ { "type": "command", "command": "tool-start" } ] } ] } }"#,
        );
        scratch.write(
            &format!("{tools}/skills/review/SKILL.md"),
            "---\nname: 'review'\ndescription: Reviews a change\n---\n",
        );
        scratch.write(
            "codex/plugins/cache/market/gone/1.0.0/plugin.json",
            r#"{ "name": "gone", "mcpServers": { "gone": { "command": "gone" } } }"#,
        );
    }

    #[test]
    fn read_reports_what_codex_runs_and_no_value() {
        let scratch = Scratch::new();
        codex_home(&scratch);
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
        assert_eq!(names, ["docs", "search", "paused", "lookup", "local"]);
        // Values go to Core as the files hold them; what Codex takes from
        // its own environment has a name and no value.
        assert_eq!(
            named(servers, "docs"),
            &json!({ "name": "docs", "transport": "stdio", "command": "docs-server",
                "args": ["--port", "4000"],
                "environment": [{ "name": "DOCS_KEY", "value": "secret-docs-key" },
                                { "name": "DOCS_HOME" }, { "name": "DOCS_USER" }],
                "startupTimeoutSeconds": 20, "callTimeoutSeconds": 90,
                "disabledTools": ["delete_page"], "origin": "user" })
        );
        assert_eq!(
            named(servers, "search"),
            &json!({ "name": "search", "transport": "http",
                "url": "https://search.example.test/mcp",
                "headers": [{ "name": "X-Team", "value": "secret-team" },
                            { "name": "X-Key" }, { "name": "Authorization" }],
                "origin": "user" })
        );
        assert_eq!(
            named(servers, "paused"),
            &json!({ "name": "paused", "transport": "stdio", "command": "paused-server",
                "enabled": false, "startupTimeoutSeconds": 3, "origin": "user" })
        );
        let lookup = named(servers, "lookup");
        assert_eq!(lookup["transport"], "sse");
        assert_eq!(lookup["origin"], "agent");
        assert_eq!(lookup["provider"], "Tool Kit");
        assert_eq!(
            lookup["headers"],
            json!([{ "name": "Authorization", "value": "secret-lookup" }])
        );

        assert_eq!(hook_commands(&snapshot, "PreToolUse"), ["check-bash"]);
        assert_eq!(hook_commands(&snapshot, "Stop"), ["notify-done"]);
        assert_eq!(hook_commands(&snapshot, "SessionStart"), ["tool-start"]);
        let hooks = answer["hooks"].as_array().expect("hooks");
        assert_eq!(hooks.len(), 3);
        let pre = hooks
            .iter()
            .find(|hook| hook["event"] == "PreToolUse")
            .expect("inline hook");
        assert_eq!(pre["matcher"], "Bash");
        assert_eq!(pre["timeoutSeconds"], 30);
        assert_eq!(pre["origin"], "user");
        let start = hooks
            .iter()
            .find(|hook| hook["event"] == "SessionStart")
            .expect("plugin hook");
        assert!(start.get("matcher").is_none());
        assert_eq!(start["provider"], "Tool Kit");

        let skills: Vec<(&str, Option<&str>)> = answer["skills"]
            .as_array()
            .expect("skills")
            .iter()
            .map(|skill| {
                (
                    skill["name"].as_str().expect("name"),
                    skill["provider"].as_str(),
                )
            })
            .collect();
        assert_eq!(
            skills,
            [
                ("plan", None),
                ("legacy", None),
                ("review", Some("Tool Kit"))
            ]
        );
        assert_eq!(
            answer["skills"][0]["description"],
            "Plans the work before it starts."
        );
        assert_eq!(answer["skills"][1]["description"], "An old skill");

        // Both files hold hooks: new ones go to hooks.json.
        assert_eq!(
            answer["targets"],
            json!({ "mcpServers": CONFIG, "environment": CONFIG, "hooks": HOOKS })
        );
        assert_eq!(snapshot.skipped, 1);
        assert_eq!(snapshot.unreadable, 0);

        // The values go to Core as their `value` and appear nowhere else.
        let text = without_values(answer).to_string();
        for secret in [
            "secret",
            "/secret/project",
            "never",
            "ignored",
            "tool-quiet",
            "gone",
        ] {
            assert!(!text.contains(secret), "{secret} leaked");
        }
    }

    #[test]
    fn hooks_go_where_the_user_keeps_them() {
        let scratch = Scratch::new();
        scratch.write("codex/config.toml", CONFIG_TOML);
        assert_eq!(scratch.read().answer["targets"]["hooks"], CONFIG);

        scratch.write("codex/config.toml", "model = \"gpt-5.5\"\n");
        assert_eq!(scratch.read().answer["targets"]["hooks"], HOOKS);

        // A hooks.json Codex cannot load is shown as nothing and not edited.
        scratch.write("codex/hooks.json", r#"{ "hooks": {}, "extra": 1 }"#);
        let snapshot = scratch.read();
        assert!(snapshot.answer["targets"].get("hooks").is_none());
        assert_eq!(snapshot.unreadable, 1);

        scratch.write("codex/config.toml", "[features]\nhooks = false\n");
        scratch.write("codex/hooks.json", "{}");
        assert!(scratch.read().answer["targets"].get("hooks").is_none());

        // A config.toml that is not TOML fails the read.
        scratch.write("codex/config.toml", "model = ");
        let refused = read(
            &json!({ "agentID": AGENT, "files": scratch.files() }),
            &scratch.places(),
        );
        assert_eq!(
            refused.map(|_| ()).map_err(|error| code(&error)),
            Err("codex.configuration.invalidFile".to_string())
        );
    }

    #[test]
    fn a_server_edit_keeps_the_rest_of_config_toml() {
        let scratch = Scratch::new();
        scratch.write("codex/config.toml", CONFIG_TOML);
        let stdio = |name: &str, command: &str| {
            json!({ "category": "mcpServers", "op": "put",
                "server": { "name": name, "transport": "stdio", "command": command,
                            "args": ["-v"] } })
        };
        assert_eq!(
            scratch.edit(CONFIG, stdio("files", "files-server")),
            Ok(true)
        );
        assert_eq!(
            scratch.edit(CONFIG, stdio("files", "files-server")),
            Ok(false)
        );
        // Replacing a server drops its variables and keeps its place.
        assert_eq!(scratch.edit(CONFIG, stdio("docs", "docs-v2")), Ok(true));
        assert_eq!(
            scratch.edit(
                CONFIG,
                json!({ "category": "mcpServers", "op": "put",
                    "server": { "name": "search", "transport": "http",
                                "url": "https://search.example.test/v2" } })
            ),
            Ok(true)
        );
        let text = scratch.text("codex/config.toml");
        assert!(text.starts_with("# My Codex setup.\nmodel = \"gpt-5.5\"\n"));
        assert!(!text.contains("secret-docs-key") && !text.contains("SEARCH_TOKEN"));
        assert!(text.contains("trusted_hash = \"abc\""));
        let docs = text.find("[mcp_servers.docs]").expect("docs");
        let search = text.find("[mcp_servers.search]").expect("search");
        let files = text.find("[mcp_servers.files]").expect("files");
        assert!(docs < search && search < files);

        // Core's check after the edit: the servers read back as put.
        let snapshot = scratch.read();
        let servers = &snapshot.answer["mcpServers"];
        assert_eq!(
            named(servers, "docs"),
            &json!({ "name": "docs", "transport": "stdio", "command": "docs-v2",
                "args": ["-v"], "origin": "user" })
        );
        assert_eq!(
            named(servers, "search")["url"],
            "https://search.example.test/v2"
        );
        assert!(named(servers, "search").get("headers").is_none());

        let remove = |name: &str| json!({ "category": "mcpServers", "op": "remove", "name": name });
        assert_eq!(scratch.edit(CONFIG, remove("files")), Ok(true));
        assert_eq!(
            scratch.edit(CONFIG, remove("files")),
            Err("codex.configuration.notFound".to_string())
        );
        assert!(!scratch.text("codex/config.toml").contains("files-server"));
        assert_eq!(
            scratch.edit(
                CONFIG,
                json!({ "category": "mcpServers", "op": "put",
                    "server": { "name": "events", "transport": "sse",
                                "url": "https://events.example.test/sse" } })
            ),
            Err("codex.configuration.unsupportedTransport".to_string())
        );
        assert_eq!(
            scratch.edit(HOOKS, remove("docs")),
            Err("codex.configuration.wrongFile".to_string())
        );
    }

    #[test]
    fn a_server_put_writes_every_field_codex_keeps() {
        let scratch = Scratch::new();
        scratch.write("codex/config.toml", "model = \"gpt-5.5\"\n");
        let docs = |key: &str| {
            json!({ "category": "mcpServers", "op": "put",
                "server": { "name": "docs", "transport": "stdio", "command": "docs-server",
                            "environment": [{ "name": "DOCS_KEY", "value": key },
                                            { "name": "DOCS_MODE", "value": "fast" }],
                            "enabled": false, "disabledTools": ["delete_page", "move_page"],
                            "startupTimeoutSeconds": 20, "callTimeoutSeconds": 90 } })
        };
        assert_eq!(scratch.edit(CONFIG, docs("secret-docs-key")), Ok(true));
        assert_eq!(scratch.edit(CONFIG, docs("secret-docs-key")), Ok(false));
        let search = json!({ "category": "mcpServers", "op": "put",
            "server": { "name": "search", "transport": "http",
                        "url": "https://search.example.test/mcp",
                        "headers": [{ "name": "Authorization", "value": "Bearer secret-token" }],
                        "enabled": true } });
        assert_eq!(scratch.edit(CONFIG, search.clone()), Ok(true));
        let parsed: toml::Table = toml::from_str(&scratch.text("codex/config.toml")).expect("TOML");
        let servers = serde_json::to_value(&parsed["mcp_servers"]).expect("JSON");
        assert_eq!(
            servers["docs"],
            json!({ "command": "docs-server",
                    "env": { "DOCS_KEY": "secret-docs-key", "DOCS_MODE": "fast" },
                    "enabled": false, "disabled_tools": ["delete_page", "move_page"],
                    "startup_timeout_sec": 20, "tool_timeout_sec": 90 })
        );
        assert_eq!(
            servers["search"],
            json!({ "url": "https://search.example.test/mcp",
                    "http_headers": { "Authorization": "Bearer secret-token" } })
        );
        // What the put wrote reads back as the library's server.
        let read = scratch.read();
        let docs_read = named(&read.answer["mcpServers"], "docs");
        assert_eq!(docs_read["enabled"], false);
        assert_eq!(
            docs_read["environment"],
            json!([{ "name": "DOCS_KEY", "value": "secret-docs-key" },
                   { "name": "DOCS_MODE", "value": "fast" }])
        );
        assert_eq!(docs_read["startupTimeoutSeconds"], 20);
        assert_eq!(docs_read["callTimeoutSeconds"], 90);
        // A new value changes the server; the file's own layout of the same
        // server does not.
        assert_eq!(scratch.edit(CONFIG, docs("secret-new-key")), Ok(true));
        scratch.write(
            "codex/config.toml",
            "[mcp_servers.search]\nurl = \"https://search.example.test/mcp\"\n\n\
             [mcp_servers.search.http_headers]\nAuthorization = \"Bearer secret-token\"\n",
        );
        assert_eq!(scratch.edit(CONFIG, search), Ok(false));
    }

    #[test]
    fn a_server_put_core_would_not_send_is_refused_without_its_values() {
        let scratch = Scratch::new();
        scratch.write("codex/config.toml", "model = \"gpt-5.5\"\n");
        for server in [
            json!({ "name": "a", "transport": "stdio", "command": "a",
                    "headers": [{ "name": "X", "value": "secret-1" }] }),
            json!({ "name": "a", "transport": "http", "url": "https://a.example.test",
                    "environment": [{ "name": "X", "value": "secret-2" }] }),
            json!({ "name": "a", "transport": "stdio", "command": "a",
                    "environment": [{ "name": "X" }] }),
            json!({ "name": "a", "transport": "http", "url": "https://a.example.test",
                    "headers": [{ "name": "X-Team", "value": "secret-3" },
                                { "name": "x-team", "value": "secret-4" }] }),
            json!({ "name": "a", "transport": "http", "url": "https://a.example.test",
                    "headers": [{ "name": "X", "value": "secret-5\r\nInjected: 1" }] }),
            json!({ "name": "a", "transport": "stdio", "command": "a",
                    "environment": [{ "name": "X", "value": "secret-6" }], "enabled": "no" }),
            json!({ "name": "a", "transport": "stdio", "command": "a",
                    "environment": [{ "name": "X", "value": "secret-7" }],
                    "disabledTools": ["t", "t"] }),
            json!({ "name": "a", "transport": "stdio", "command": "a",
                    "environment": [{ "name": "X", "value": "secret-8" }],
                    "startupTimeoutSeconds": 0 }),
            json!({ "name": "a", "transport": "stdio", "command": "a",
                    "environment": [{ "name": "X", "value": "secret-9" }],
                    "callTimeoutSeconds": 86_401 }),
        ] {
            let error = edit(&json!({ "agentID": AGENT,
                "file": { "id": CONFIG, "staging": scratch.path("codex/config.toml"),
                          "exists": true },
                "change": { "category": "mcpServers", "op": "put", "server": server } }))
            .expect_err("refused");
            assert_eq!(
                code(&error),
                "codex.configuration.invalidParams",
                "{server}"
            );
            assert!(
                !format!("{error:?}").contains("secret"),
                "a value went into the error"
            );
        }
        assert_eq!(scratch.text("codex/config.toml"), "model = \"gpt-5.5\"\n");
    }

    #[test]
    fn a_server_put_creates_config_toml() {
        let scratch = Scratch::new();
        fs::create_dir_all(scratch.0.join("codex")).expect("dir");
        assert_eq!(
            scratch.edit(
                CONFIG,
                json!({ "category": "mcpServers", "op": "put",
                    "server": { "name": "files", "transport": "stdio", "command": "files" } })
            ),
            Ok(true)
        );
        assert_eq!(
            scratch.text("codex/config.toml"),
            "[mcp_servers.files]\ncommand = \"files\"\n"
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
    fn hooks_json_edits_keep_the_index_of_other_hooks() {
        let scratch = Scratch::new();
        scratch.write(
            "codex/hooks.json",
            r#"{ "description": "mine", "hooks": { "PreToolUse": [
                { "matcher": "Bash", "hooks": [ { "type": "command", "command": "first" } ] },
                { "matcher": "Bash", "hooks": [ { "type": "command", "command": "second",
                                                  "statusMessage": "kept" } ] } ] } }"#,
        );
        let put = |matcher, command| hook("put", "PreToolUse", matcher, command);
        let remove = |matcher, command| hook("remove", "PreToolUse", matcher, command);
        assert_eq!(scratch.edit(HOOKS, put(Some("Bash"), "first")), Ok(false));
        assert_eq!(scratch.edit(HOOKS, put(Some("Bash"), "third")), Ok(true));
        assert_eq!(scratch.edit(HOOKS, remove(Some("Bash"), "first")), Ok(true));
        let root: Value = serde_json::from_str(&scratch.text("codex/hooks.json")).expect("JSON");
        let keys: Vec<&String> = root.as_object().expect("root").keys().collect();
        assert_eq!(keys, ["description", "hooks"]);
        let groups = &root["hooks"]["PreToolUse"];
        // The emptied first group keeps the second hook at index 1.
        assert_eq!(groups[0]["hooks"], json!([]));
        assert_eq!(groups[1]["hooks"][0]["statusMessage"], "kept");
        assert_eq!(
            groups[2],
            json!({ "matcher": "Bash", "hooks": [ { "type": "command", "command": "third" } ] })
        );
        assert_eq!(
            hook_commands(&scratch.read(), "PreToolUse"),
            ["second", "third"]
        );

        // Empty groups at the end go, and an event without groups.
        assert_eq!(scratch.edit(HOOKS, remove(Some("Bash"), "third")), Ok(true));
        let root: Value = serde_json::from_str(&scratch.text("codex/hooks.json")).expect("JSON");
        assert_eq!(
            root["hooks"]["PreToolUse"].as_array().map(Vec::len),
            Some(2)
        );
        assert_eq!(
            scratch.edit(HOOKS, remove(Some("Bash"), "second")),
            Ok(true)
        );
        let root: Value = serde_json::from_str(&scratch.text("codex/hooks.json")).expect("JSON");
        assert_eq!(root, json!({ "description": "mine", "hooks": {} }));

        assert_eq!(
            scratch.edit(HOOKS, remove(None, "first")),
            Err("codex.configuration.notFound".to_string())
        );
        assert_eq!(
            scratch.edit(HOOKS, hook("put", "Notification", None, "beep")),
            Err("codex.configuration.unsupportedEvent".to_string())
        );
    }

    #[test]
    fn a_hook_put_creates_hooks_json() {
        let scratch = Scratch::new();
        fs::create_dir_all(scratch.0.join("codex")).expect("dir");
        let mut change = hook("put", "Stop", Some(""), "notify-done");
        change["hook"]["timeoutSeconds"] = 10.into();
        assert_eq!(scratch.edit(HOOKS, change), Ok(true));
        let root: Value = serde_json::from_str(&scratch.text("codex/hooks.json")).expect("JSON");
        assert_eq!(
            root,
            json!({ "hooks": { "Stop": [ { "hooks": [
                { "type": "command", "command": "notify-done", "timeout": 10 } ] } ] } })
        );
    }

    #[test]
    fn config_toml_hook_edits_keep_its_state_and_layout() {
        let scratch = Scratch::new();
        scratch.write("codex/config.toml", CONFIG_TOML);
        assert_eq!(
            scratch.edit(
                CONFIG,
                hook("put", "PreToolUse", Some("Bash"), "check-bash")
            ),
            Ok(false)
        );
        assert_eq!(
            scratch.edit(
                CONFIG,
                hook("put", "PreToolUse", Some("Edit"), "check-edit")
            ),
            Ok(true)
        );
        assert_eq!(
            scratch.edit(CONFIG, hook("put", "Stop", None, "done")),
            Ok(true)
        );
        assert_eq!(
            scratch.edit(
                CONFIG,
                hook("remove", "PreToolUse", Some("Bash"), "check-bash")
            ),
            Ok(true)
        );
        let text = scratch.text("codex/config.toml");
        assert!(text.starts_with("# My Codex setup.\n"));
        assert!(text.contains("trusted_hash = \"abc\""));
        let parsed: toml::Table = toml::from_str(&text).expect("TOML");
        let parsed = serde_json::to_value(parsed).expect("JSON");
        let groups = &parsed["hooks"]["PreToolUse"];
        // An emptied array of tables is no key at all, which Codex reads as
        // no handlers: the group stays where it was.
        assert_eq!(groups[0], json!({ "matcher": "Bash" }));
        assert_eq!(groups[1]["matcher"], "Edit");
        assert_eq!(
            groups[1]["hooks"][0],
            json!({ "type": "command", "command": "check-edit" })
        );
        assert_eq!(parsed["hooks"]["Stop"][0]["hooks"][0]["command"], "done");

        let snapshot = scratch.read();
        assert_eq!(hook_commands(&snapshot, "PreToolUse"), ["check-edit"]);
        assert_eq!(hook_commands(&snapshot, "Stop"), ["done"]);

        assert_eq!(
            scratch.edit(
                CONFIG,
                hook("remove", "PreToolUse", Some("Edit"), "check-edit")
            ),
            Ok(true)
        );
        let parsed: toml::Table = toml::from_str(&scratch.text("codex/config.toml")).expect("TOML");
        let hooks = parsed["hooks"].as_table().expect("hooks");
        assert!(!hooks.contains_key("PreToolUse"));
        assert!(hooks["state"].is_table());
    }

    #[test]
    fn inline_hook_arrays_are_edited_as_inline_tables() {
        let scratch = Scratch::new();
        scratch.write(
            "codex/config.toml",
            "hooks.Stop = [ { hooks = [ { type = \"command\", command = \"a\" } ] } ]\n",
        );
        assert_eq!(
            scratch.edit(CONFIG, hook("put", "Stop", None, "b")),
            Ok(true)
        );
        assert_eq!(
            scratch.edit(CONFIG, hook("remove", "Stop", None, "a")),
            Ok(true)
        );
        assert_eq!(hook_commands(&scratch.read(), "Stop"), ["b"]);
        let parsed: toml::Table = toml::from_str(&scratch.text("codex/config.toml")).expect("TOML");
        let parsed = serde_json::to_value(parsed).expect("JSON");
        assert_eq!(parsed["hooks"]["Stop"][0]["hooks"], json!([]));
        assert_eq!(parsed["hooks"]["Stop"][1]["hooks"][0]["command"], "b");
    }

    #[test]
    fn requests_core_would_not_send_are_refused() {
        let scratch = Scratch::new();
        let refused = |params: Value| edit(&params).map(|_| ()).map_err(|error| code(&error));
        let staging = scratch.path("staged");
        let change = hook("put", "Stop", None, "x");
        assert_eq!(
            refused(json!({ "agentID": "claude",
                "file": { "id": HOOKS, "staging": staging, "exists": false },
                "change": change })),
            Err("codex.configuration.unknownAgent".to_string())
        );
        assert_eq!(
            refused(json!({ "agentID": AGENT,
                "file": { "id": "other", "staging": staging, "exists": false },
                "change": change })),
            Err("codex.configuration.unknownFile".to_string())
        );
        assert_eq!(
            refused(json!({ "agentID": AGENT,
                "file": { "id": HOOKS, "staging": "relative", "exists": false },
                "change": change })),
            Err("codex.configuration.invalidParams".to_string())
        );
        assert_eq!(
            refused(json!({ "agentID": AGENT,
                "file": { "id": HOOKS, "staging": staging, "exists": false },
                "change": hook("put", "Stop", None, "  ") })),
            Err("codex.configuration.invalidParams".to_string())
        );
        let twice = read(
            &json!({ "agentID": AGENT, "files": [
                { "id": CONFIG, "path": staging, "exists": false },
                { "id": CONFIG, "path": staging, "exists": false } ] }),
            &Places { codex: None },
        );
        assert_eq!(
            twice.map(|_| ()).map_err(|error| code(&error)),
            Err("codex.configuration.invalidParams".to_string())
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
    fn versions_compare_by_number() {
        assert_eq!(compare_versions("1.10.0", "1.9.3"), Ordering::Greater);
        assert_eq!(compare_versions("1.0", "1.0.1"), Ordering::Less);
        assert_eq!(compare_versions("2.0.0", "2.0.0-beta"), Ordering::Less);
    }

    /// The configuration of this computer leaks none of its values: prints
    /// only how many items each category holds.
    ///
    /// `cargo test real_configuration -- --ignored --nocapture`
    #[test]
    fn environment_variables_are_put_into_and_removed_from_the_shell_policy() {
        let scratch = Scratch::new();
        scratch.write("codex/config.toml", "model = \"gpt-5.5\"\n");
        let put = |name: &str, value: &str| json!({ "category": "environment", "op": "put", "variable": { "name": name, "value": value } });
        assert_eq!(scratch.edit(CONFIG, put("API_TOKEN", "one")), Ok(true));
        assert_eq!(scratch.edit(CONFIG, put("API_TOKEN", "one")), Ok(false));
        assert_eq!(scratch.edit(CONFIG, put("API_TOKEN", "two")), Ok(true));
        assert_eq!(
            scratch.edit(CONFIG, put("PROXY_URL", "http://proxy")),
            Ok(true)
        );
        assert_eq!(
            scratch.text("codex/config.toml"),
            "model = \"gpt-5.5\"\n\n[shell_environment_policy.set]\nAPI_TOKEN = \"two\"\nPROXY_URL = \"http://proxy\"\n"
        );
        let snapshot = scratch.read();
        assert_eq!(snapshot.answer["targets"]["environment"], CONFIG);
        assert_eq!(
            snapshot.answer["environment"],
            json!([
                { "name": "API_TOKEN", "value": "two", "origin": "user" },
                { "name": "PROXY_URL", "value": "http://proxy", "origin": "user" },
            ])
        );
        let remove =
            |name: &str| json!({ "category": "environment", "op": "remove", "name": name });
        assert_eq!(scratch.edit(CONFIG, remove("API_TOKEN")), Ok(true));
        assert_eq!(
            scratch.edit(CONFIG, remove("API_TOKEN")),
            Err("codex.configuration.notFound".into())
        );

        // An inline policy keeps its variables inline, beside its other keys.
        scratch.write(
            "codex/config.toml",
            "shell_environment_policy = { inherit = \"core\" } # mine\n",
        );
        assert_eq!(scratch.edit(CONFIG, put("API_TOKEN", "x")), Ok(true));
        assert_eq!(
            scratch.text("codex/config.toml"),
            "shell_environment_policy = { inherit = \"core\" , set = { API_TOKEN = \"x\" } } # mine\n"
        );
        assert_eq!(
            scratch.edit(HOOKS, put("API_TOKEN", "x")),
            Err("codex.configuration.wrongFile".into())
        );
        for bad in [put("1BAD", "x"), put("MY-VAR", "x"), put("NUL", "a\0b")] {
            assert_eq!(
                scratch.edit(CONFIG, bad),
                Err("codex.configuration.invalidParams".into())
            );
        }
    }

    #[test]
    fn subagents_are_read_from_the_files_core_lists_and_written_whole() {
        let scratch = Scratch::new();
        scratch.write(
            "codex/agents/reviewer.toml",
            "name = \"reviewer\"\ndescription = \"Reviews code\"\nmodel = \"gpt-5.5\"\ndeveloper_instructions = \"Review it.\"\n",
        );
        scratch.write("codex/agents/broken.toml", "name = ");
        let listed = |file: &str| json!({ "category": "subagents", "file": file, "path": scratch.path(&format!("codex/agents/{file}")) });
        let snapshot = read(
            &json!({ "agentID": AGENT, "files": scratch.files(),
                     "documents": [listed("reviewer.toml"), listed("broken.toml")] }),
            &scratch.places(),
        )
        .unwrap_or_else(|error| panic!("{}", code(&error)));
        assert_eq!(
            snapshot.answer["subagents"],
            json!([{ "file": "reviewer.toml", "name": "reviewer", "description": "Reviews code", "origin": "user" }])
        );
        assert_eq!(snapshot.skipped, 1);
        let answer = edit(&json!({ "agentID": AGENT,
            "document": { "category": "subagents", "file": "reviewer.toml",
                          "staging": scratch.path("codex/agents/reviewer.toml"), "exists": true },
            "change": { "category": "subagents", "op": "put",
                        "subagent": { "name": "reviewer", "description": "Reviews code", "body": "Review it.",
                                      "fields": { "effort": "high" } } } }))
        .unwrap_or_else(|error| panic!("{}", code(&error)));
        assert_eq!(answer["changed"], true);
        assert_eq!(
            scratch.text("codex/agents/reviewer.toml"),
            "name = \"reviewer\"\ndescription = \"Reviews code\"\ndeveloper_instructions = \"Review it.\"\nmodel_reasoning_effort = \"high\"\n"
        );
    }

    #[test]
    #[ignore = "reads the Codex configuration of this computer"]
    fn real_configuration_leaks_no_value() {
        let places = Places::of_this_user();
        let codex = places.codex.clone().expect("a Codex home");
        let files = json!([
            { "id": CONFIG, "path": codex.join("config.toml"),
              "exists": codex.join("config.toml").exists() },
            { "id": HOOKS, "path": codex.join("hooks.json"),
              "exists": codex.join("hooks.json").exists() },
        ]);
        let snapshot = read(&json!({ "agentID": AGENT, "files": files }), &places)
            .unwrap_or_else(|error| panic!("{}", code(&error)));
        let config = user_config(&codex.join("config.toml")).unwrap_or(Value::Null);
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
        // Tokens and header values appear nowhere; a short one may be a
        // word of a server's name or URL.
        let mut tokens = Vec::new();
        for provider in config["model_providers"].as_object().into_iter().flatten() {
            for key in ["experimental_bearer_token", "http_headers", "query_params"] {
                collect(&provider.1[key], &mut tokens);
            }
        }
        for server in config["mcp_servers"].as_object().into_iter().flatten() {
            for key in ["http_headers", "bearer_token"] {
                collect(&server.1[key], &mut tokens);
            }
        }
        let text = without_values(&snapshot.answer).to_string();
        let (long, short): (Vec<String>, Vec<String>) =
            tokens.into_iter().partition(|token| token.len() >= 12);
        for token in &long {
            assert!(
                !text.contains(token.as_str()),
                "a token or header value leaked"
            );
        }
        // A variable's value is never given as a name.
        let mut values = short;
        for server in config["mcp_servers"].as_object().into_iter().flatten() {
            collect(&server.1["env"], &mut values);
        }
        collect(&config["shell_environment_policy"]["set"], &mut values);
        for server in snapshot.answer["mcpServers"]
            .as_array()
            .into_iter()
            .flatten()
        {
            for key in ["environment", "headers"] {
                for variable in server[key].as_array().into_iter().flatten() {
                    assert!(
                        !values
                            .iter()
                            .any(|value| variable["name"] == value.as_str()),
                        "a value was given as a name"
                    );
                }
            }
        }
        // A trusted path may be part of what the user runs, as a directory
        // in a command or in a variable's value is, but of nothing else the
        // answer holds.
        let trusted: Vec<&String> = config["projects"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(path, _)| path)
            .collect();
        let shown_answer = without_values(&snapshot.answer);
        for key in ["mcpServers", "hooks", "skills"] {
            for item in shown_answer[key].as_array().into_iter().flatten() {
                for (field, value) in item.as_object().into_iter().flatten() {
                    if ["command", "args", "url"].contains(&field.as_str()) {
                        continue;
                    }
                    let shown = value.to_string();
                    for path in &trusted {
                        assert!(!shown.contains(path.as_str()), "a trusted path leaked");
                    }
                }
            }
        }
        let count = |key: &str| snapshot.answer[key].as_array().map_or(0, Vec::len);
        println!(
            "servers {}, hooks {}, skills {}, targets {}, unreadable {}, skipped {}",
            count("mcpServers"),
            count("hooks"),
            count("skills"),
            snapshot.answer["targets"],
            snapshot.unreadable,
            snapshot.skipped
        );
    }
}
