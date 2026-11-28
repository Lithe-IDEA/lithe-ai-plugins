//! `agentHub.describe`, `agentHub.resources` and `agentHub.providers`
//! (version 1): what Codex is configured with, for Agent Hub.
//!
//! The answers name things and say where they are; they never carry a
//! value. Configuration files are parsed whole, but of model providers only
//! the name, the address and the name of the key's variable leave this
//! module, and of MCP servers, hooks and the shell environment only names,
//! transports and events. Only Codex's own files are read: its home
//! directory, the administrator's `/etc/codex`, the user's `~/.agents/skills`
//! and the workspace folders of the calling context. `auth.json` is never
//! opened, the trusted-project list never leaves this module, and the
//! request's parameters do not change what is read.

use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::launch::AGENT;
use crate::text::{head, one_line};

/// Longest configuration file read.
const MAX_CONFIG: u64 = 4 * 1024 * 1024;
/// Bytes of a Markdown file read for its front matter.
const MAX_FRONT_MATTER: u64 = 16 * 1024;
/// Entries of one directory listed.
const MAX_ENTRIES: usize = 512;
/// Resources of one answer (Agent Hub's limit).
const MAX_RESOURCES: usize = 2000;
/// Bytes of the resources of one answer, under Core's 256 KiB result limit.
const MAX_ANSWER: usize = 200 * 1024;
/// Agent Hub's limit on names, details and displays.
const MAX_TEXT: usize = 240;
/// Agent Hub's limit on provider texts.
const MAX_PROVIDER_TEXT: usize = 120;
/// Agent Hub's limit on providers and profiles.
const MAX_LIST: usize = 64;

/// The files Codex reads instructions from in one directory, in order: it
/// uses the first that exists.
const INSTRUCTIONS: [&str; 2] = ["AGENTS.override.md", "AGENTS.md"];

/// Providers Codex has without configuration, with their names. A
/// `model_providers` entry cannot replace them.
const BUILT_IN: [(&str, &str); 3] = [
    ("openai", "OpenAI"),
    ("ollama", "Ollama"),
    ("lmstudio", "LM Studio"),
];

/// An open, local project folder of the calling context.
pub struct Folder {
    /// Its place in `getFolders`.
    pub index: usize,
    pub name: String,
    pub path: PathBuf,
}

/// The folders of a `getFolders` answer that are on this computer.
pub fn folders(answer: &Value) -> Vec<Folder> {
    answer["folders"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .enumerate()
        .filter_map(|(index, folder)| {
            let path = Path::new(folder["path"].as_str()?);
            Some(Folder {
                index,
                name: folder["name"].as_str()?.to_string(),
                path: path.is_absolute().then(|| path.to_path_buf())?,
            })
        })
        .collect()
}

/// Where Codex keeps its configuration on this computer.
pub struct Places {
    pub home: Option<PathBuf>,
    /// `$CODEX_HOME`, or `~/.codex`.
    pub codex: Option<PathBuf>,
    /// The administrator's directory, `/etc/codex`; none on Windows.
    pub system: Option<PathBuf>,
    /// The value of an environment variable the CLI reads; called only with
    /// names whose values are not secret.
    pub env: fn(&str) -> Option<String>,
    /// Whether a variable is set, for names whose values are secret.
    pub env_set: fn(&str) -> bool,
}

fn process_env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

fn process_env_set(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|value| !value.is_empty())
}

impl Places {
    /// The places of the user running the backend, as the CLI finds them.
    pub fn of_this_user() -> Self {
        let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
            .map(PathBuf::from)
            .filter(|home| home.is_absolute());
        let codex = std::env::var_os("CODEX_HOME")
            .map(PathBuf::from)
            .filter(|dir| dir.is_absolute())
            .or_else(|| home.as_ref().map(|home| home.join(".codex")));
        Self {
            home,
            codex,
            system: (!cfg!(windows)).then(|| PathBuf::from("/etc/codex")),
            env: process_env,
            env_set: process_env_set,
        }
    }

    /// `path` for display: the home directory as `~`, `/` between parts.
    fn display(&self, path: &Path) -> String {
        let shown = match self
            .home
            .as_ref()
            .and_then(|home| path.strip_prefix(home).ok())
        {
            Some(rest) => Path::new("~").join(rest),
            None => path.to_path_buf(),
        };
        let shown = shown.to_string_lossy().replace('\\', "/");
        head(&one_line(&shown), MAX_TEXT).to_string()
    }
}

/// Where a resource is, as Agent Hub takes it.
#[derive(Clone)]
enum Place {
    Workspace {
        index: usize,
        name: String,
        path: String,
    },
    User(String),
}

impl Place {
    fn json(&self) -> Value {
        match self {
            Self::Workspace { index, name, path } => json!({ "kind": "workspace",
                "rootIndex": index, "rootName": name, "path": path }),
            Self::User(display) => json!({ "kind": "user", "display": display }),
        }
    }

    fn display(&self) -> String {
        match self {
            Self::Workspace { name, path, .. } => {
                head(&format!("{name}/{path}"), MAX_PROVIDER_TEXT).to_string()
            }
            Self::User(display) => head(display, MAX_PROVIDER_TEXT).to_string(),
        }
    }
}

/// A file of a project folder or of the user, with how to name its place.
struct File {
    path: PathBuf,
    place: Place,
    scope: &'static str,
}

/// A folder-relative path Agent Hub can open: `/` between plain parts.
fn relative(folder: &Folder, path: &Path) -> Option<String> {
    let rest = path.strip_prefix(&folder.path).ok()?;
    let mut parts = Vec::new();
    for part in rest.components() {
        let std::path::Component::Normal(part) = part else {
            return None;
        };
        let part = part.to_str()?;
        if part.is_empty() || part.contains('\\') || part.chars().any(char::is_control) {
            return None;
        }
        parts.push(part);
    }
    let path = parts.join("/");
    (!path.is_empty() && path.len() <= 4096).then_some(path)
}

fn workspace_file(folder: &Folder, path: PathBuf, scope: &'static str) -> Option<File> {
    let shown = relative(folder, &path)?;
    Some(File {
        path,
        place: Place::Workspace {
            index: folder.index,
            name: folder.name.clone(),
            path: shown,
        },
        scope,
    })
}

fn user_file(places: &Places, path: PathBuf, scope: &'static str) -> File {
    let place = Place::User(places.display(&path));
    File { path, place, scope }
}

/// Reads a whole file of at most `max` bytes; a missing file is `None`
/// and so is a larger or unreadable one, counted in `unreadable`.
fn read_file(path: &Path, max: u64, unreadable: &mut u64) -> Option<String> {
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
        Err(_) => {
            *unreadable += 1;
            return None;
        }
    };
    let mut text = String::new();
    match file.take(max + 1).read_to_string(&mut text) {
        Ok(read) if read as u64 <= max => Some(text),
        _ => {
            *unreadable += 1;
            None
        }
    }
}

fn read_json(path: &Path, unreadable: &mut u64) -> Option<Value> {
    let text = read_file(path, MAX_CONFIG, unreadable)?;
    match serde_json::from_str::<Value>(&text) {
        Ok(value @ Value::Object(_)) => Some(value),
        _ => {
            *unreadable += 1;
            None
        }
    }
}

/// A TOML file as JSON, so the rest of the module reads both alike.
fn read_toml(path: &Path, unreadable: &mut u64) -> Option<Value> {
    let text = read_file(path, MAX_CONFIG, unreadable)?;
    let parsed = toml::from_str::<toml::Table>(&text)
        .ok()
        .and_then(|table| serde_json::to_value(table).ok());
    if parsed.is_none() {
        *unreadable += 1;
    }
    parsed
}

/// The `description` of a Markdown file's front matter.
fn description(path: &Path) -> Option<String> {
    let mut text = String::new();
    fs::File::open(path)
        .ok()?
        .take(MAX_FRONT_MATTER)
        .read_to_string(&mut text)
        .ok()?;
    let mut lines = text.lines();
    if lines.next()?.trim() != "---" {
        return None;
    }
    lines
        .take_while(|line| line.trim() != "---")
        .find_map(|line| line.strip_prefix("description:"))
        .map(|value| value.trim().trim_matches(['"', '\'']).to_string())
        .and_then(|value| text_field(&value))
}

fn text_field(value: &str) -> Option<String> {
    let line = one_line(value);
    let line = head(&line, MAX_TEXT).trim_end();
    (!line.is_empty()).then(|| line.to_string())
}

fn provider_text(value: &str) -> Option<String> {
    let line = one_line(value);
    let line = head(&line, MAX_PROVIDER_TEXT).trim_end();
    (!line.is_empty()).then(|| line.to_string())
}

/// The entries of `dir`, sorted, without symbolic links or hidden ones.
fn entries(dir: &Path) -> Vec<(String, PathBuf, bool)> {
    let Ok(read) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut entries: Vec<(String, PathBuf, bool)> = read
        .filter_map(Result::ok)
        .take(MAX_ENTRIES)
        .filter_map(|entry| {
            let kind = entry.file_type().ok()?;
            let name = entry.file_name().to_str()?.to_string();
            (!kind.is_symlink() && !name.starts_with('.'))
                .then(|| (name, entry.path(), kind.is_dir()))
        })
        .collect();
    entries.sort();
    entries
}

/// The files of `dir` whose name ends with `extension`.
fn files_ending(dir: &Path, extension: &str) -> Vec<(String, PathBuf)> {
    entries(dir)
        .into_iter()
        .filter(|(name, _, is_dir)| !is_dir && name.ends_with(extension))
        .map(|(name, path, _)| (name, path))
        .collect()
}

/// A plain file name, as `project_doc_fallback_filenames` may give one.
fn plain_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && name != "."
        && name != ".."
        && !name.contains(['/', '\\'])
        && !name.chars().any(char::is_control)
}

/// An environment variable's name, as Agent Hub takes it.
fn variable_name(name: &str) -> bool {
    (1..=128).contains(&name.len())
        && name.starts_with(|first: char| first.is_ascii_alphabetic() || first == '_')
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

/// One `config.toml`.
struct Config {
    value: Value,
    scope: &'static str,
    place: Place,
    /// The administrator's `managed_config.toml`, which wins over everything,
    /// profiles included.
    managed: bool,
    /// The project folder whose configuration this is.
    folder: Option<usize>,
}

/// What is read for one answer.
struct Gathered {
    /// The administrator's, each folder's, the user's and the system's:
    /// Codex's precedence, profiles aside.
    configs: Vec<Config>,
    /// Whether the user trusts each folder: Codex reads a project's
    /// configuration only then.
    trusted: Vec<bool>,
    unreadable: u64,
}

impl Gathered {
    fn user(&self) -> Option<&Value> {
        self.configs
            .iter()
            .find(|config| config.scope == "user")
            .map(|config| &config.value)
    }
}

fn gather(places: &Places, folders: &[Folder]) -> Gathered {
    let mut unreadable = 0;
    let mut files = Vec::new();
    if let Some(system) = &places.system {
        let file = user_file(places, system.join("managed_config.toml"), "managed");
        files.push((file, true, None));
    }
    for (position, folder) in folders.iter().enumerate() {
        let path = folder.path.join(".codex").join("config.toml");
        if let Some(file) = workspace_file(folder, path, "project") {
            files.push((file, false, Some(position)));
        }
    }
    if let Some(codex) = &places.codex {
        files.push((
            user_file(places, codex.join("config.toml"), "user"),
            false,
            None,
        ));
    }
    if let Some(system) = &places.system {
        let file = user_file(places, system.join("config.toml"), "managed");
        files.push((file, false, None));
    }
    let configs: Vec<Config> = files
        .into_iter()
        .filter_map(|(file, managed, folder)| {
            let value = read_toml(&file.path, &mut unreadable)?;
            Some(Config {
                value,
                scope: file.scope,
                place: file.place,
                managed,
                folder,
            })
        })
        .collect();
    let projects = configs
        .iter()
        .find(|config| config.scope == "user")
        .map(|config| &config.value["projects"]);
    let trusted = folders
        .iter()
        .map(|folder| {
            projects.is_some_and(|projects| {
                folder
                    .path
                    .ancestors()
                    .any(|dir| projects[dir.to_string_lossy().as_ref()]["trust_level"] == "trusted")
            })
        })
        .collect();
    Gathered {
        configs,
        trusted,
        unreadable,
    }
}

/// The `agentHub.describe` answer.
pub fn describe() -> Value {
    json!({ "agents": [{ "agentID": AGENT, "displayName": "Codex" }] })
}

/// Resources collected within the answer's limits.
struct Resources {
    list: Vec<Value>,
    bytes: usize,
    truncated: bool,
}

impl Resources {
    fn add(
        &mut self,
        category: &str,
        name: &str,
        scope: &str,
        place: &Place,
        detail: Option<&str>,
        enabled: Option<bool>,
    ) {
        let Some(name) = text_field(name) else { return };
        let mut resource = json!({ "category": category, "name": name, "scope": scope,
            "location": place.json() });
        if let Some(detail) = detail.and_then(text_field) {
            resource["detail"] = detail.into();
        }
        if let Some(enabled) = enabled {
            resource["enabled"] = enabled.into();
        }
        let size = resource.to_string().len();
        if self.list.len() >= MAX_RESOURCES || self.bytes + size > MAX_ANSWER {
            self.truncated = true;
            return;
        }
        self.bytes += size;
        self.list.push(resource);
    }

    fn file(&mut self, category: &str, name: &str, file: &File, detail: Option<&str>) {
        if file.path.is_file() {
            self.add(category, name, file.scope, &file.place, detail, None);
        }
    }

    /// The instruction files of one directory: the first that exists is the
    /// one Codex reads, the others are listed as not in use.
    fn instructions(&mut self, files: &[(String, File)]) {
        let mut used = false;
        for (name, file) in files.iter().filter(|(_, file)| file.path.is_file()) {
            let enabled = used.then_some(false);
            self.add("instructions", name, file.scope, &file.place, None, enabled);
            used = true;
        }
    }

    /// The skills of a skills directory: `<name>/SKILL.md`.
    fn skills(
        &mut self,
        dir: &Path,
        place_of: &dyn Fn(PathBuf) -> Option<File>,
        enabled: &dyn Fn(&Path) -> Option<bool>,
    ) {
        for (name, path, is_dir) in entries(dir) {
            let skill = path.join("SKILL.md");
            let (true, Some(file)) = (is_dir, place_of(skill)) else {
                continue;
            };
            if file.path.is_file() {
                let detail = description(&file.path);
                let on = enabled(&path).or_else(|| enabled(&file.path));
                self.add(
                    "skills",
                    &name,
                    file.scope,
                    &file.place,
                    detail.as_deref(),
                    on,
                );
            }
        }
    }

    /// The custom agents of an agents directory: one TOML file each.
    fn agents(
        &mut self,
        dir: &Path,
        place_of: &dyn Fn(PathBuf) -> Option<File>,
        unreadable: &mut u64,
    ) {
        for (name, path) in files_ending(dir, ".toml") {
            let Some(file) = place_of(path) else { continue };
            let Some(agent) = read_toml(&file.path, unreadable) else {
                continue;
            };
            let stem = name.trim_end_matches(".toml");
            let name = agent["name"].as_str().unwrap_or(stem);
            let detail = agent["description"].as_str();
            self.add("subagents", name, file.scope, &file.place, detail, None);
        }
    }

    /// The hooks of a `hooks.json`, one per matcher group.
    fn hooks(&mut self, file: &File, state: &Value, off: bool, unreadable: &mut u64) {
        let Some(config) = read_json(&file.path, unreadable) else {
            return;
        };
        let Some(events) = config["hooks"].as_object() else {
            return;
        };
        for (event, groups) in events {
            let key = snake(event);
            for (index, group) in groups
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default()
                .iter()
                .enumerate()
            {
                let hooks = group["hooks"]
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or_default();
                let all_off = !hooks.is_empty()
                    && (0..hooks.len()).all(|hook| hook_off(state, &file.path, &key, index, hook));
                let matcher = group["matcher"].as_str().filter(|m| !m.trim().is_empty());
                let enabled = (off || all_off).then_some(false);
                self.add(
                    "hooks",
                    matcher.unwrap_or(event),
                    file.scope,
                    &file.place,
                    Some(event),
                    enabled,
                );
            }
        }
    }
}

/// Whether the user turned off the hook `hook` of group `group` of `event` in
/// the file `path`. Codex keeps it in `hooks.state` under
/// `<path>:<event>:<group>:<hook>`. The path is compared as a path, not as
/// text, the way skills are turned off: on Windows a key may name the file
/// with `/` where the backend joined it with `\`, and a drive letter puts a
/// `:` in the path, so the key is split from the right.
fn hook_off(state: &Value, path: &Path, event: &str, group: usize, hook: usize) -> bool {
    let Some(entries) = state.as_object() else {
        return false;
    };
    entries.iter().any(|(key, value)| {
        let mut parts = key.rsplitn(4, ':');
        let (Some(h), Some(g), Some(e), Some(p)) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return false;
        };
        h.parse() == Ok(hook)
            && g.parse() == Ok(group)
            && e == event
            && Path::new(p) == path
            && value["enabled"] == false
    })
}

/// `PreToolUse` as `pre_tool_use`, Codex's name for an event in its state.
fn snake(event: &str) -> String {
    let mut name = String::new();
    for (index, c) in event.char_indices() {
        if c.is_ascii_uppercase() {
            if index > 0 {
                name.push('_');
            }
            name.push(c.to_ascii_lowercase());
        } else {
            name.push(c);
        }
    }
    name
}

/// The `agentHub.resources` answer and how many files could not be read.
pub fn resources(places: &Places, folders: &[Folder]) -> (Value, u64) {
    let gathered = gather(places, folders);
    let mut unreadable = gathered.unreadable;
    let user = gathered.user().unwrap_or(&Value::Null);
    let mut resources = Resources {
        list: Vec::new(),
        bytes: 0,
        truncated: false,
    };

    // Instructions: the user's, then each folder's, with the other names
    // the user lets Codex read.
    if let Some(codex) = &places.codex {
        let files: Vec<(String, File)> = INSTRUCTIONS
            .iter()
            .map(|name| {
                (
                    name.to_string(),
                    user_file(places, codex.join(name), "user"),
                )
            })
            .collect();
        resources.instructions(&files);
    }
    let fallbacks: Vec<&str> = user["project_doc_fallback_filenames"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(Value::as_str)
        .filter(|name| plain_name(name))
        .take(16)
        .collect();
    for folder in folders {
        let files: Vec<(String, File)> = INSTRUCTIONS
            .iter()
            .copied()
            .chain(fallbacks.iter().copied())
            .filter_map(|name| {
                let file = workspace_file(folder, folder.path.join(name), "project")?;
                Some((name.to_string(), file))
            })
            .collect();
        resources.instructions(&files);
    }

    // What each configuration file sets up.
    for config in &gathered.configs {
        let value = &config.value;
        let (scope, place) = (config.scope, &config.place);
        if let Some(servers) = value["mcp_servers"].as_object() {
            for (name, server) in servers {
                let transport = if server["url"].is_string() {
                    Some("http")
                } else if server["command"].is_string() {
                    Some("stdio")
                } else {
                    None
                };
                let enabled = server["enabled"].as_bool();
                resources.add("mcpServers", name, scope, place, transport, enabled);
            }
        }
        if let Some(agents) = value["agents"].as_object() {
            for (name, agent) in agents.iter().filter(|(_, agent)| agent.is_object()) {
                let detail = agent["description"].as_str();
                resources.add("subagents", name, scope, place, detail, None);
            }
        }
        if value["notify"]
            .as_array()
            .is_some_and(|notify| !notify.is_empty())
        {
            resources.add(
                "hooks",
                "notify",
                scope,
                place,
                Some("agent-turn-complete"),
                None,
            );
        }
        if let Some(set) = value["shell_environment_policy"]["set"].as_object() {
            for name in set.keys() {
                resources.add("environment", name, scope, place, None, None);
            }
        }
        for key in ["approval_policy", "sandbox_mode"] {
            if let Some(mode) = value[key].as_str() {
                resources.add("rules", mode, scope, place, Some(key), None);
            }
        }
    }

    // Skills: the user's, the administrator's and each folder's. The user
    // turns skills off by path in `config.toml`.
    let toggles: Vec<(PathBuf, bool)> = user["skills"]["config"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(|entry| {
            Some((
                PathBuf::from(entry["path"].as_str()?),
                entry["enabled"].as_bool()?,
            ))
        })
        .collect();
    let toggled = |path: &Path| {
        toggles
            .iter()
            .find(|(toggled, _)| toggled == path)
            .map(|(_, enabled)| *enabled)
    };
    let user_dirs = [
        places
            .codex
            .as_ref()
            .map(|codex| (codex.join("skills"), "user")),
        places
            .home
            .as_ref()
            .map(|home| (home.join(".agents").join("skills"), "user")),
        places
            .system
            .as_ref()
            .map(|system| (system.join("skills"), "managed")),
    ];
    for (dir, scope) in user_dirs.into_iter().flatten() {
        resources.skills(&dir, &|path| Some(user_file(places, path, scope)), &toggled);
    }
    for folder in folders {
        for dir in [folder.path.join(".agents"), folder.path.join(".codex")] {
            resources.skills(
                &dir.join("skills"),
                &|path| workspace_file(folder, path, "project"),
                &toggled,
            );
        }
    }

    // Custom agents, prompts, hooks and command rules of the user's home
    // and each folder's `.codex`.
    let hooks_off = gathered
        .configs
        .iter()
        .find_map(|config| config.value["features"]["hooks"].as_bool())
        == Some(false);
    let state = &user["hooks"]["state"];
    if let Some(codex) = &places.codex {
        let place_of = |path| Some(user_file(places, path, "user"));
        resources.agents(&codex.join("agents"), &place_of, &mut unreadable);
        for (name, path) in files_ending(&codex.join("prompts"), ".md") {
            let file = user_file(places, path, "user");
            let command = format!("/prompts:{}", name.trim_end_matches(".md"));
            let detail = description(&file.path);
            resources.file("commands", &command, &file, detail.as_deref());
        }
        let hooks = user_file(places, codex.join("hooks.json"), "user");
        resources.hooks(&hooks, state, hooks_off, &mut unreadable);
        for (name, path) in files_ending(&codex.join("rules"), ".rules") {
            resources.file("rules", &name, &user_file(places, path, "user"), None);
        }
    }
    for folder in folders {
        let dir = folder.path.join(".codex");
        let place_of = |path| workspace_file(folder, path, "project");
        resources.agents(&dir.join("agents"), &place_of, &mut unreadable);
        if let Some(hooks) = workspace_file(folder, dir.join("hooks.json"), "project") {
            resources.hooks(&hooks, state, hooks_off, &mut unreadable);
        }
        for (name, path) in files_ending(&dir.join("rules"), ".rules") {
            if let Some(file) = workspace_file(folder, path, "project") {
                resources.file("rules", &name, &file, None);
            }
        }
    }

    let mut agent = json!({ "agentID": AGENT, "resources": resources.list });
    if resources.truncated {
        agent["truncated"] = true.into();
    }
    (json!({ "agents": [agent] }), unreadable)
}

/// `url` without a user name, password, query or fragment, which can hold
/// a key; `None` for anything but an `http` or `https` URL.
fn clean_url(url: &str) -> Option<String> {
    let url = url.trim();
    let (scheme, rest) = url.split_once("://")?;
    if !matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https") {
        return None;
    }
    let rest = rest.split(['?', '#']).next().unwrap_or_default();
    let (authority, path) = match rest.find('/') {
        Some(slash) => rest.split_at(slash),
        None => (rest, ""),
    };
    let host = authority.rsplit('@').next().unwrap_or_default();
    if host.is_empty() || host.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return None;
    }
    let cleaned = format!("{scheme}://{host}{path}");
    (cleaned.len() <= 2048 && !cleaned.chars().any(char::is_control)).then_some(cleaned)
}

/// The `agentHub.providers` answer and how many files could not be read.
pub fn providers(places: &Places, folders: &[Folder]) -> (Value, u64) {
    let gathered = gather(places, folders);
    // The CLI started for the workspace runs in its first folder, and reads
    // that folder's configuration only when the user trusts it.
    let layers: Vec<&Config> = gathered
        .configs
        .iter()
        .filter(|config| match config.folder {
            None => true,
            Some(position) => position == 0 && gathered.trusted.first() == Some(&true),
        })
        .collect();
    let named = |key: &str| {
        layers.iter().find_map(|layer| {
            layer.value[key]
                .as_str()
                .filter(|value| !value.trim().is_empty())
        })
    };

    // The active profile's settings win over every file but the
    // administrator's.
    let profile = named("profile");
    let profile_table = profile.and_then(|name| {
        layers.iter().find_map(|layer| {
            let table = &layer.value["profiles"][name];
            table.is_object().then(|| (table, layer.place.display()))
        })
    });
    let mut sources: Vec<(&Value, String)> = Vec::new();
    for layer in layers.iter().filter(|layer| layer.managed) {
        sources.push((&layer.value, layer.place.display()));
    }
    if let Some(table) = profile_table {
        sources.push(table);
    }
    for layer in layers.iter().filter(|layer| !layer.managed) {
        sources.push((&layer.value, layer.place.display()));
    }
    let setting = |key: &str| {
        sources.iter().find_map(|(value, source)| {
            let value = value[key]
                .as_str()
                .filter(|value| !value.trim().is_empty())?;
            Some((value, source.as_str()))
        })
    };

    let mut agent = json!({ "agentID": AGENT, "providers": [], "profiles": [] });
    if let Some((model, source)) = setting("model") {
        if let Some(model) = provider_text(model) {
            agent["model"] = model.into();
            agent["modelSource"] = provider_text(source).into();
        }
    }
    let active = setting("model_provider").map_or("openai", |(id, _)| id);

    let mut list = Vec::new();
    let mut active_name = None;
    let mut openai = json!({ "id": "openai", "name": "OpenAI", "active": active == "openai" });
    let base = setting("openai_base_url")
        .map(|(url, source)| (url.to_string(), Some(source.to_string())))
        .or_else(|| (places.env)("OPENAI_BASE_URL").map(|url| (url, None)));
    if let Some((url, source)) = base {
        if let Some(url) = clean_url(&url) {
            openai["baseURL"] = url.into();
            let source = source.unwrap_or_else(|| "$OPENAI_BASE_URL".to_string());
            openai["source"] = provider_text(&source).into();
        }
    }
    if (places.env_set)("OPENAI_API_KEY") {
        openai["keyVariable"] = "OPENAI_API_KEY".into();
    }
    list.push(openai);
    for (id, name) in BUILT_IN {
        if id == active {
            active_name = Some(name.to_string());
            if id != "openai" {
                list.push(json!({ "id": id, "name": name, "active": true }));
            }
        }
    }

    // The user's providers; a file higher in Codex's order wins for an ID.
    let mut custom: BTreeMap<&str, (&Value, String)> = BTreeMap::new();
    for layer in &layers {
        for (id, provider) in layer.value["model_providers"]
            .as_object()
            .into_iter()
            .flatten()
        {
            if provider.is_object() && !BUILT_IN.iter().any(|(built_in, _)| built_in == id) {
                custom
                    .entry(id.as_str())
                    .or_insert_with(|| (provider, layer.place.display()));
            }
        }
    }
    for (id, (provider, source)) in custom {
        if list.len() >= MAX_LIST {
            break;
        }
        let name = provider["name"]
            .as_str()
            .and_then(provider_text)
            .unwrap_or_else(|| head(id, MAX_PROVIDER_TEXT).to_string());
        if id == active {
            active_name = Some(name.clone());
        }
        let mut entry = json!({ "id": head(id, MAX_PROVIDER_TEXT), "name": name,
            "active": id == active });
        if let Some(source) = provider_text(&source) {
            entry["source"] = source.into();
        }
        if let Some(url) = provider["base_url"].as_str().and_then(clean_url) {
            entry["baseURL"] = url.into();
        }
        if let Some(key) = provider["env_key"]
            .as_str()
            .filter(|key| variable_name(key))
        {
            entry["keyVariable"] = key.into();
        }
        list.push(entry);
    }
    agent["provider"] = active_name.or_else(|| provider_text(active)).into();
    agent["providers"] = list.into();

    // Profiles, as the files define them.
    let mut profiles: BTreeMap<&str, &Value> = BTreeMap::new();
    for layer in &layers {
        for (name, table) in layer.value["profiles"].as_object().into_iter().flatten() {
            if table.is_object() {
                profiles.entry(name.as_str()).or_insert(table);
            }
        }
    }
    let profiles: Vec<Value> = profiles
        .into_iter()
        .filter_map(|(name, table)| {
            let mut entry =
                json!({ "name": provider_text(name)?, "active": Some(name) == profile });
            if let Some(model) = table["model"].as_str().and_then(provider_text) {
                entry["model"] = model.into();
            }
            if let Some(provider) = table["model_provider"].as_str().and_then(provider_text) {
                entry["provider"] = provider.into();
            }
            Some(entry)
        })
        .take(MAX_LIST)
        .collect();
    agent["profiles"] = profiles.into();
    (json!({ "agents": [agent] }), gathered.unreadable)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    /// A directory removed when the test ends.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let dir = std::env::temp_dir().join(format!(
                "lithe-codex-hub-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&dir).expect("scratch");
            Self(dir)
        }

        fn write(&self, path: &str, text: &str) {
            let path = self.0.join(path);
            fs::create_dir_all(path.parent().expect("parent")).expect("dir");
            fs::write(path, text).expect("write");
        }

        fn path(&self, path: &str) -> String {
            self.0.join(path).to_string_lossy().into_owned()
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn no_env(_: &str) -> Option<String> {
        None
    }

    fn unset(_: &str) -> bool {
        false
    }

    fn places(root: &Path) -> Places {
        Places {
            home: Some(root.join("home")),
            codex: Some(root.join("home/.codex")),
            system: Some(root.join("etc/codex")),
            env: no_env,
            env_set: unset,
        }
    }

    fn folder(root: &Path) -> Vec<Folder> {
        vec![Folder {
            index: 0,
            name: "app".into(),
            path: root.join("work/app"),
        }]
    }

    fn user_config(scratch: &Scratch, extra: &str) -> String {
        format!(
            r#"{extra}
model = "gpt-5.5"
model_provider = "proxy"
approval_policy = "on-request"
notify = ["notifier", "--token=hunter2"]
project_doc_fallback_filenames = ["CLAUDE.md", "../escape.md"]

[model_providers.proxy]
name = "Team proxy"
base_url = "https://user:pass@proxy.example.com/v1?token=qs-secret"
env_key = "PROXY_API_KEY"
experimental_bearer_token = "tok-secret"
http_headers = {{ Authorization = "Bearer header-secret" }}

[profiles.fast]
model = "gpt-5.5-mini"
model_provider = "openai"

[mcp_servers.github]
url = "https://mcp.example.com"
bearer_token_env_var = "GITHUB_PAT"
http_headers = {{ "X-Key" = "hdr-secret" }}

[mcp_servers.db]
command = "db-mcp"
env = {{ PASSWORD = "pw-secret" }}
enabled = false

[shell_environment_policy.set]
GH_TOKEN = "ghp-secret"

[projects.'{project}']
trust_level = "trusted"

[skills]
config = [{{ path = '{off}', enabled = false }}]

[hooks.state.'{hooks}:pre_tool_use:0:0']
enabled = false
trusted_hash = "hash-secret"
"#,
            project = scratch.path("work/app"),
            off = scratch.path("home/.codex/skills/off/SKILL.md"),
            hooks = scratch.path("home/.codex/hooks.json"),
        )
    }

    fn fixture() -> Scratch {
        let scratch = Scratch::new();
        scratch.write("home/.codex/config.toml", &user_config(&scratch, ""));
        scratch.write("home/.codex/AGENTS.md", "be brief");
        scratch.write("home/.codex/auth.json", r#"{"tokens":"never-read"}"#);
        scratch.write(
            "home/.codex/prompts/ship.md",
            "---\ndescription: \"Ships it\"\n---\nBody",
        );
        scratch.write(
            "home/.codex/skills/pdf/SKILL.md",
            "---\ndescription: Reads PDFs\n---\n",
        );
        scratch.write("home/.codex/skills/off/SKILL.md", "---\n---\n");
        scratch.write("home/.codex/skills/.system/imagegen/SKILL.md", "built in");
        scratch.write(
            "home/.codex/hooks.json",
            r#"{ "hooks": { "PreToolUse": [{ "matcher": "shell",
                "hooks": [{ "type": "command", "command": "guard --key=s3cr3t" }] }],
                "Stop": [{ "hooks": [{ "type": "command", "command": "done" }] }] } }"#,
        );
        scratch.write("home/.codex/rules/default.rules", "prefix_rule()");
        scratch.write(
            "home/.codex/agents/reviewer.toml",
            "name = \"reviewer\"\ndescription = \"Reviews diffs\"\ndeveloper_instructions = \"instr-secret\"\n",
        );
        scratch.write("home/.agents/skills/lint/SKILL.md", "lint");
        scratch.write("work/app/AGENTS.md", "project rules");
        scratch.write("work/app/AGENTS.override.md", "override rules");
        scratch.write("work/app/CLAUDE.md", "fallback rules");
        scratch.write(
            "work/app/.codex/config.toml",
            "model = \"gpt-project\"\n[mcp_servers.docs]\ncommand = \"d\"\n",
        );
        scratch.write("work/app/.agents/skills/build/SKILL.md", "build");
        scratch
    }

    #[test]
    fn lists_names_and_places_but_no_values() {
        let scratch = fixture();
        let (answer, unreadable) = resources(&places(&scratch.0), &folder(&scratch.0));
        assert_eq!(unreadable, 0);
        let text = answer.to_string();
        for secret in [
            "hunter2",
            "qs-secret",
            "tok-secret",
            "header-secret",
            "hdr-secret",
            "pw-secret",
            "ghp-secret",
            "hash-secret",
            "s3cr3t",
            "never-read",
            "instr-secret",
            "be brief",
            "trust_level",
            "work/app\"",
        ] {
            assert!(!text.contains(secret), "{secret} leaked");
        }
        let list = answer["agents"][0]["resources"]
            .as_array()
            .expect("resources");
        let find = |category: &str, name: &str, scope: &str| {
            list.iter()
                .find(|r| r["category"] == category && r["name"] == name && r["scope"] == scope)
                .unwrap_or_else(|| panic!("{category} {name} {scope}"))
        };
        let user = find("instructions", "AGENTS.md", "user");
        assert_eq!(user["location"]["display"], "~/.codex/AGENTS.md");
        assert!(user.get("enabled").is_none());
        let used = find("instructions", "AGENTS.override.md", "project");
        assert_eq!(
            used["location"],
            json!({ "kind": "workspace", "rootIndex": 0, "rootName": "app",
                "path": "AGENTS.override.md" })
        );
        assert!(used.get("enabled").is_none());
        assert_eq!(
            find("instructions", "AGENTS.md", "project")["enabled"],
            false
        );
        assert_eq!(
            find("instructions", "CLAUDE.md", "project")["enabled"],
            false
        );
        assert_eq!(find("mcpServers", "github", "user")["detail"], "http");
        assert_eq!(find("mcpServers", "db", "user")["enabled"], false);
        assert_eq!(find("mcpServers", "docs", "project")["detail"], "stdio");
        assert_eq!(find("skills", "pdf", "user")["detail"], "Reads PDFs");
        assert_eq!(find("skills", "off", "user")["enabled"], false);
        assert_eq!(
            find("skills", "lint", "user")["location"]["display"],
            "~/.agents/skills/lint/SKILL.md"
        );
        assert_eq!(
            find("skills", "build", "project")["location"]["path"],
            ".agents/skills/build/SKILL.md"
        );
        assert!(!list.iter().any(|r| r["name"] == "imagegen"));
        assert_eq!(
            find("commands", "/prompts:ship", "user")["detail"],
            "Ships it"
        );
        let guard = find("hooks", "shell", "user");
        assert_eq!(guard["detail"], "PreToolUse");
        assert_eq!(guard["enabled"], false);
        assert!(find("hooks", "Stop", "user").get("enabled").is_none());
        assert_eq!(
            find("hooks", "notify", "user")["detail"],
            "agent-turn-complete"
        );
        assert_eq!(
            find("environment", "GH_TOKEN", "user")["location"]["display"],
            "~/.codex/config.toml"
        );
        assert_eq!(find("rules", "default.rules", "user")["scope"], "user");
        assert_eq!(
            find("rules", "on-request", "user")["detail"],
            "approval_policy"
        );
        assert_eq!(
            find("subagents", "reviewer", "user")["detail"],
            "Reviews diffs"
        );
        assert!(answer["agents"][0].get("truncated").is_none());
    }

    #[test]
    fn names_the_model_and_the_provider_in_the_clis_order() {
        let scratch = fixture();
        let (answer, _) = providers(&places(&scratch.0), &folder(&scratch.0));
        let agent = &answer["agents"][0];
        // The trusted project's configuration wins over the user's.
        assert_eq!(agent["model"], "gpt-project");
        assert_eq!(agent["modelSource"], "app/.codex/config.toml");
        assert_eq!(agent["provider"], "Team proxy");
        assert_eq!(
            agent["providers"],
            json!([
                { "id": "openai", "name": "OpenAI", "active": false },
                { "id": "proxy", "name": "Team proxy", "active": true,
                  "source": "~/.codex/config.toml", "baseURL": "https://proxy.example.com/v1",
                  "keyVariable": "PROXY_API_KEY" }
            ])
        );
        assert_eq!(
            agent["profiles"],
            json!([{ "name": "fast", "active": false, "model": "gpt-5.5-mini", "provider": "openai" }])
        );
        for secret in ["tok-secret", "header-secret", "qs-secret", "pass@"] {
            assert!(!answer.to_string().contains(secret), "{secret} leaked");
        }

        // The selected profile wins over the project; an untrusted folder's
        // configuration is not read.
        scratch.write(
            "home/.codex/config.toml",
            &user_config(&scratch, "profile = \"fast\"")
                .replace("trust_level = \"trusted\"", "trust_level = \"untrusted\""),
        );
        let (answer, _) = providers(&places(&scratch.0), &folder(&scratch.0));
        let agent = &answer["agents"][0];
        assert_eq!(agent["model"], "gpt-5.5-mini");
        assert_eq!(agent["provider"], "OpenAI");
        assert_eq!(agent["providers"][0]["active"], true);
        assert_eq!(agent["profiles"][0]["active"], true);
        scratch.write("home/.codex/config.toml", "model = \"gpt-5.5\"\n");
        let (answer, _) = providers(&places(&scratch.0), &folder(&scratch.0));
        assert_eq!(answer["agents"][0]["model"], "gpt-5.5");
        assert_eq!(
            answer["agents"][0]["providers"].as_array().map(Vec::len),
            Some(1)
        );
    }

    #[test]
    fn reads_only_local_folders_and_counts_broken_files() {
        // Absolute on the platform the test runs on: `/w/app` has no drive
        // letter and is not absolute on Windows.
        let app = std::env::temp_dir().join("w").join("app");
        let answer = json!({ "folders": [
            { "rootID": "a", "name": "app", "path": app.to_str().expect("UTF-8 temp dir") },
            { "rootID": "b", "name": "remote" },
            { "rootID": "c", "name": "rel", "path": "w/rel" }
        ] });
        let found = folders(&answer);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].index, 0);
        assert_eq!(found[0].path, app);

        let scratch = Scratch::new();
        scratch.write("home/.codex/config.toml", "model = [unclosed");
        let (_, unreadable) = resources(&places(&scratch.0), &[]);
        assert_eq!(unreadable, 1);
        assert_eq!(snake("PermissionRequest"), "permission_request");
    }

    #[test]
    fn hook_state_names_the_file_as_a_path() {
        // On Windows the temp dir starts with a drive letter, whose `:` the
        // key must not be split at, and the key here names the file with `/`
        // where the backend joined it with `\`.
        let file = std::env::temp_dir().join(".codex").join("hooks.json");
        let written = file.to_str().expect("UTF-8 temp dir").replace('\\', "/");
        let state = |enabled: bool| {
            let mut state = serde_json::Map::new();
            state.insert(
                format!("{written}:pre_tool_use:0:1"),
                json!({ "enabled": enabled }),
            );
            Value::Object(state)
        };
        assert!(hook_off(&state(false), &file, "pre_tool_use", 0, 1));
        assert!(!hook_off(&state(false), &file, "pre_tool_use", 0, 0));
        assert!(!hook_off(&state(false), &file, "pre_tool_use", 1, 1));
        assert!(!hook_off(&state(false), &file, "stop", 0, 1));
        assert!(!hook_off(
            &state(false),
            &file.with_file_name("other.json"),
            "pre_tool_use",
            0,
            1
        ));
        assert!(!hook_off(&state(true), &file, "pre_tool_use", 0, 1));
        assert!(!hook_off(&Value::Null, &file, "pre_tool_use", 0, 1));
    }

    /// Every string under `value`.
    fn strings<'a>(value: &'a Value, found: &mut Vec<&'a str>) {
        match value {
            Value::String(text) => found.push(text),
            Value::Array(items) => items.iter().for_each(|item| strings(item, found)),
            Value::Object(fields) => fields.values().for_each(|item| strings(item, found)),
            _ => {}
        }
    }

    /// Answers for this computer's real Codex configuration, checked for
    /// every value that must not leave the backend; prints only counts. Run
    /// it after a Codex release changes its configuration:
    /// `cargo test real_configuration -- --ignored --nocapture`
    #[test]
    #[ignore = "reads the Codex configuration of this computer"]
    fn real_configuration_leaks_no_value() {
        let places = Places::of_this_user();
        let mut unreadable = 0;
        let config = places
            .codex
            .as_ref()
            .and_then(|codex| read_toml(&codex.join("config.toml"), &mut unreadable))
            .unwrap_or(Value::Null);
        let mut secrets = Vec::new();
        for provider in config["model_providers"].as_object().into_iter().flatten() {
            for key in [
                "experimental_bearer_token",
                "http_headers",
                "env_http_headers",
                "query_params",
            ] {
                strings(&provider.1[key], &mut secrets);
            }
        }
        for server in config["mcp_servers"].as_object().into_iter().flatten() {
            for key in [
                "env",
                "http_headers",
                "env_http_headers",
                "args",
                "bearer_token",
            ] {
                strings(&server.1[key], &mut secrets);
            }
        }
        strings(&config["shell_environment_policy"]["set"], &mut secrets);
        strings(&config["notify"], &mut secrets);
        let trusted: Vec<&String> = config["projects"]
            .as_object()
            .map(|projects| projects.keys().collect())
            .unwrap_or_default();
        let home = places
            .home
            .as_ref()
            .map(|home| home.to_string_lossy().into_owned());

        let (resources, unreadable) = resources(&places, &[]);
        let (providers, _) = providers(&places, &[]);
        for answer in [&resources, &providers] {
            let text = answer.to_string();
            // Short values such as `-y` also appear in names; only values
            // long enough to be a secret are checked.
            let leaked = secrets
                .iter()
                .filter(|secret| secret.len() >= 8 && text.contains(*secret))
                .count();
            assert_eq!(leaked, 0, "{leaked} values leaked");
            assert!(!trusted.iter().any(|path| text.contains(path.as_str())));
            assert!(!home.as_deref().is_some_and(|home| text.contains(home)));
        }
        let mut categories = BTreeMap::new();
        for resource in resources["agents"][0]["resources"]
            .as_array()
            .into_iter()
            .flatten()
        {
            *categories
                .entry(
                    resource["category"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string(),
                )
                .or_insert(0) += 1;
        }
        let agent = &providers["agents"][0];
        println!(
            "unreadable {unreadable} checked {} values; resources {categories:?}; \
             model {} provider {} providers {} profiles {}",
            secrets.len(),
            agent.get("model").is_some(),
            agent.get("provider").is_some(),
            agent["providers"].as_array().map_or(0, Vec::len),
            agent["profiles"].as_array().map_or(0, Vec::len),
        );
    }
}
