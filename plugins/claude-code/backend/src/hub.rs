//! `agentHub.describe`, `agentHub.resources` and `agentHub.providers`
//! (version 1): what Claude Code is configured with, for Agent Hub.
//!
//! The answers name things and say where they are; they never carry a
//! value. Settings files are parsed whole, but of `env`, MCP servers and
//! hooks only names, transports and events leave this module. Only Claude
//! Code's own files are read: its configuration directory, its global state
//! file (for MCP servers only), the managed-settings directory, and the
//! workspace folders of the calling context. Credential files are never
//! opened, and the request's parameters do not change what is read.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::launch::AGENT;
use crate::text::{head, one_line};

/// Longest settings, instruction-free JSON file read.
const MAX_SETTINGS: u64 = 4 * 1024 * 1024;
/// `.claude.json` also holds the CLI's history of every project.
const MAX_GLOBAL: u64 = 64 * 1024 * 1024;
/// Bytes of a Markdown file read for its front matter.
const MAX_FRONT_MATTER: u64 = 16 * 1024;
/// Entries of one directory listed.
const MAX_ENTRIES: usize = 512;
/// Directory levels below a commands or rules directory.
const MAX_DEPTH: usize = 4;
/// Resources of one answer (Agent Hub's limit).
const MAX_RESOURCES: usize = 2000;
/// Bytes of the resources of one answer, under Core's 256 KiB result limit.
const MAX_ANSWER: usize = 200 * 1024;
/// Agent Hub's limit on names, details and displays.
const MAX_TEXT: usize = 240;
/// Agent Hub's limit on provider texts.
const MAX_PROVIDER_TEXT: usize = 120;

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

/// Where Claude Code keeps its configuration on this computer.
pub struct Places {
    pub home: Option<PathBuf>,
    /// `$CLAUDE_CONFIG_DIR`, or `~/.claude`.
    pub config: Option<PathBuf>,
    /// The global state file: `.claude.json` in `$CLAUDE_CONFIG_DIR`, or
    /// `~/.claude.json`.
    pub global: Option<PathBuf>,
    /// The administrator's managed-settings directory.
    pub managed: Option<PathBuf>,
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
        let custom = std::env::var_os("CLAUDE_CONFIG_DIR")
            .map(PathBuf::from)
            .filter(|dir| dir.is_absolute());
        let (config, global) = match custom {
            Some(dir) => (Some(dir.clone()), Some(dir.join(".claude.json"))),
            None => (
                home.as_ref().map(|home| home.join(".claude")),
                home.as_ref().map(|home| home.join(".claude.json")),
            ),
        };
        let managed = if cfg!(target_os = "macos") {
            Some(PathBuf::from("/Library/Application Support/ClaudeCode"))
        } else if cfg!(windows) {
            Some(PathBuf::from(r"C:\Program Files\ClaudeCode"))
        } else {
            Some(PathBuf::from("/etc/claude-code"))
        };
        Self {
            home,
            config,
            global,
            managed,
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

fn read_json(path: &Path, max: u64, unreadable: &mut u64) -> Option<Value> {
    let text = read_file(path, max, unreadable)?;
    match serde_json::from_str::<Value>(&text) {
        Ok(value @ Value::Object(_)) => Some(value),
        _ => {
            *unreadable += 1;
            None
        }
    }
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

/// The entries of `dir`, sorted, without symbolic links.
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

/// Markdown files under `dir`, with their path below it, `/` between parts.
fn markdown(dir: &Path, depth: usize, prefix: &str, found: &mut Vec<(String, PathBuf)>) {
    for (name, path, is_dir) in entries(dir) {
        let below = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        if is_dir {
            if depth < MAX_DEPTH {
                markdown(&path, depth + 1, &below, found);
            }
        } else if name.ends_with(".md") {
            found.push((below, path));
        }
    }
}

/// One settings file, in the CLI's precedence order.
struct Settings {
    value: Value,
    scope: &'static str,
    place: Place,
    /// The project folder whose settings these are; `None` for the user's
    /// and the administrator's, which apply in every folder.
    folder: Option<usize>,
}

impl Settings {
    /// Whether these settings apply to a CLI started in `folder`.
    fn apply_to(&self, folder: usize) -> bool {
        self.folder.is_none_or(|own| own == folder)
    }
}

/// What is read for one answer.
struct Gathered {
    /// managed, each folder's local and project, user: the CLI's
    /// precedence within one folder.
    settings: Vec<Settings>,
    unreadable: u64,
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

fn gather(places: &Places, folders: &[Folder]) -> Gathered {
    let mut unreadable = 0;
    let mut files = Vec::new();
    if let Some(managed) = &places.managed {
        files.push((
            user_file(places, managed.join("managed-settings.json"), "managed"),
            None,
        ));
    }
    for (position, folder) in folders.iter().enumerate() {
        let claude = folder.path.join(".claude");
        for (name, scope) in [
            ("settings.local.json", "local"),
            ("settings.json", "project"),
        ] {
            if let Some(file) = workspace_file(folder, claude.join(name), scope) {
                files.push((file, Some(position)));
            }
        }
    }
    if let Some(config) = &places.config {
        files.push((
            user_file(places, config.join("settings.json"), "user"),
            None,
        ));
    }
    let settings = files
        .into_iter()
        .filter_map(|(file, folder)| {
            let value = read_json(&file.path, MAX_SETTINGS, &mut unreadable)?;
            Some(Settings {
                value,
                scope: file.scope,
                place: file.place,
                folder,
            })
        })
        .collect();
    Gathered {
        settings,
        unreadable,
    }
}

/// The `agentHub.describe` answer.
pub fn describe() -> Value {
    json!({ "agents": [{ "agentID": AGENT, "displayName": "Claude Code" }] })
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

    /// The servers of an `mcpServers` object, with their transport.
    fn servers(&mut self, servers: &Value, file: &File, enabled: impl Fn(&str) -> Option<bool>) {
        let Some(servers) = servers.as_object() else {
            return;
        };
        for (name, server) in servers {
            let transport = match server["type"].as_str() {
                Some(kind @ ("stdio" | "sse" | "http" | "ws")) => Some(kind),
                _ if server["command"].is_string() => Some("stdio"),
                _ => None,
            };
            self.add(
                "mcpServers",
                name,
                file.scope,
                &file.place,
                transport,
                enabled(name),
            );
        }
    }
}

/// Instructions, subagents, commands, skills and rule files of a
/// configuration directory (`~/.claude` or a project's `.claude`).
fn directory_resources(
    resources: &mut Resources,
    dir: &Path,
    place_of: &dyn Fn(PathBuf) -> Option<File>,
) {
    let mut found = Vec::new();
    markdown(&dir.join("agents"), MAX_DEPTH, "", &mut found);
    for (name, path) in found.drain(..) {
        if let Some(file) = place_of(path) {
            let detail = description(&file.path);
            resources.file(
                "subagents",
                name.trim_end_matches(".md"),
                &file,
                detail.as_deref(),
            );
        }
    }
    markdown(&dir.join("commands"), 1, "", &mut found);
    for (name, path) in found.drain(..) {
        if let Some(file) = place_of(path) {
            let command = format!("/{}", name.trim_end_matches(".md").replace('/', ":"));
            let detail = description(&file.path);
            resources.file("commands", &command, &file, detail.as_deref());
        }
    }
    for (name, path, is_dir) in entries(&dir.join("skills")) {
        let skill = path.join("SKILL.md");
        if let (true, Some(file)) = (is_dir, place_of(skill)) {
            let detail = description(&file.path);
            resources.file("skills", &name, &file, detail.as_deref());
        }
    }
    markdown(&dir.join("rules"), 1, "", &mut found);
    for (name, path) in found.drain(..) {
        if let Some(file) = place_of(path) {
            resources.file("rules", &name, &file, None);
        }
    }
}

/// Claude Code's name for a project's directory under `projects/`.
fn project_key(path: &Path) -> String {
    crate::text::project_key(&path.to_string_lossy())
}

/// The `agentHub.resources` answer and how many files could not be read.
pub fn resources(places: &Places, folders: &[Folder]) -> (Value, u64) {
    let gathered = gather(places, folders);
    let mut unreadable = gathered.unreadable;
    let mut resources = Resources {
        list: Vec::new(),
        bytes: 0,
        truncated: false,
    };

    // Instructions, from the administrator's down to the project's.
    if let Some(managed) = &places.managed {
        resources.file(
            "instructions",
            "CLAUDE.md",
            &user_file(places, managed.join("CLAUDE.md"), "managed"),
            None,
        );
    }
    if let Some(config) = &places.config {
        resources.file(
            "instructions",
            "CLAUDE.md",
            &user_file(places, config.join("CLAUDE.md"), "user"),
            None,
        );
    }
    for folder in folders {
        for (name, scope) in [
            ("CLAUDE.md", "project"),
            (".claude/CLAUDE.md", "project"),
            ("CLAUDE.local.md", "local"),
        ] {
            if let Some(file) = workspace_file(folder, folder.path.join(name), scope) {
                resources.file("instructions", name, &file, None);
            }
        }
    }

    // What Claude Code remembered about each project.
    if let Some(config) = &places.config {
        for folder in folders {
            let dir = config
                .join("projects")
                .join(project_key(&folder.path))
                .join("memory");
            let shown = format!("{}/projects/…/memory", places.display(config));
            for (name, path, is_dir) in entries(&dir) {
                if !is_dir && name.ends_with(".md") {
                    let place = Place::User(head(&format!("{shown}/{name}"), MAX_TEXT).to_string());
                    let file = File {
                        path,
                        place,
                        scope: "local",
                    };
                    resources.file("memory", &name, &file, None);
                }
            }
        }
    }

    // MCP servers: the user's and each project's private ones in the global
    // state file, each project's shared `.mcp.json`, the administrator's.
    if let Some(global) = &places.global {
        if let Some(state) = read_json(global, MAX_GLOBAL, &mut unreadable) {
            let file = user_file(places, global.clone(), "user");
            resources.servers(&state["mcpServers"], &file, |_| None);
            for folder in folders {
                let key = folder.path.to_string_lossy();
                let local = File {
                    scope: "local",
                    ..user_file(places, global.clone(), "local")
                };
                resources.servers(
                    &state["projects"][key.as_ref()]["mcpServers"],
                    &local,
                    |_| None,
                );
            }
        }
    }
    for (position, folder) in folders.iter().enumerate() {
        let Some(file) = workspace_file(folder, folder.path.join(".mcp.json"), "project") else {
            continue;
        };
        let Some(config) = read_json(&file.path, MAX_SETTINGS, &mut unreadable) else {
            continue;
        };
        // Whether the user approved a shared server is in the settings that
        // apply in its folder.
        let applying: Vec<&Value> = gathered
            .settings
            .iter()
            .filter(|settings| settings.apply_to(position))
            .map(|settings| &settings.value)
            .collect();
        let listed = |key: &str, name: &str| {
            applying.iter().any(|settings| {
                settings[key]
                    .as_array()
                    .is_some_and(|names| names.iter().any(|listed| listed == name))
            })
        };
        let all_enabled = applying
            .iter()
            .any(|settings| settings["enableAllProjectMcpServers"] == true);
        resources.servers(&config["mcpServers"], &file, |name| {
            if listed("disabledMcpjsonServers", name) {
                Some(false)
            } else if all_enabled || listed("enabledMcpjsonServers", name) {
                Some(true)
            } else {
                None
            }
        });
    }
    if let Some(managed) = &places.managed {
        let file = user_file(places, managed.join("managed-mcp.json"), "managed");
        if let Some(config) = read_json(&file.path, MAX_SETTINGS, &mut unreadable) {
            resources.servers(&config["mcpServers"], &file, |_| None);
        }
    }

    // Skills, subagents, commands and rule files.
    if let Some(config) = &places.config {
        directory_resources(&mut resources, config, &|path| {
            Some(user_file(places, path, "user"))
        });
    }
    for folder in folders {
        let claude = folder.path.join(".claude");
        directory_resources(&mut resources, &claude, &|path| {
            workspace_file(folder, path, "project")
        });
    }

    // Hooks, environment variable names and permission rules of each
    // settings file.
    for settings in &gathered.settings {
        let value = &settings.value;
        if let Some(events) = value["hooks"].as_object() {
            for (event, groups) in events {
                for group in groups.as_array().map(Vec::as_slice).unwrap_or_default() {
                    let matcher = group["matcher"].as_str().filter(|m| !m.trim().is_empty());
                    resources.add(
                        "hooks",
                        matcher.unwrap_or(event),
                        settings.scope,
                        &settings.place,
                        Some(event),
                        None,
                    );
                }
            }
        }
        if let Some(env) = value["env"].as_object() {
            for name in env.keys() {
                resources.add(
                    "environment",
                    name,
                    settings.scope,
                    &settings.place,
                    None,
                    None,
                );
            }
        }
        for kind in ["allow", "ask", "deny"] {
            for rule in value["permissions"][kind]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default()
            {
                if let Some(rule) = rule.as_str() {
                    resources.add(
                        "rules",
                        rule,
                        settings.scope,
                        &settings.place,
                        Some(kind),
                        None,
                    );
                }
            }
        }
    }

    let mut agent = json!({ "agentID": AGENT, "resources": resources.list });
    if resources.truncated {
        agent["truncated"] = true.into();
    }
    (json!({ "agents": [agent] }), unreadable)
}

/// Where a variable's value comes from: the highest settings file that
/// sets it in `env`, then the environment.
fn variable(places: &Places, settings: &[&Settings], name: &str) -> Option<(String, String)> {
    settings
        .iter()
        .find_map(|file| {
            let value = file.value["env"][name]
                .as_str()
                .filter(|value| !value.is_empty())?;
            Some((value.to_string(), file.place.display()))
        })
        .or_else(|| (places.env)(name).map(|value| (value, format!("${name}"))))
}

/// Whether a secret variable is set anywhere the CLI reads it.
fn variable_set(places: &Places, settings: &[&Settings], name: &str) -> bool {
    settings.iter().any(|file| {
        file.value["env"][name]
            .as_str()
            .is_some_and(|value| !value.is_empty())
    }) || (places.env_set)(name)
}

fn truthy(value: &str) -> bool {
    !matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "" | "0" | "false" | "no" | "off"
    )
}

fn provider_text(value: &str) -> Option<String> {
    let line = one_line(value);
    let line = head(&line, MAX_PROVIDER_TEXT).trim_end();
    (!line.is_empty()).then(|| line.to_string())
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
    // The CLI started for the workspace runs in its first folder.
    let settings: Vec<&Settings> = gathered
        .settings
        .iter()
        .filter(|settings| settings.apply_to(0))
        .collect();
    let settings = settings.as_slice();
    let mut agent = json!({ "agentID": AGENT, "providers": [], "profiles": [] });

    // ANTHROPIC_MODEL wins over the `model` setting; settings' `env` is
    // applied over the environment the CLI starts with.
    let model = variable(places, settings, "ANTHROPIC_MODEL").or_else(|| {
        settings.iter().find_map(|file| {
            let model = file.value["model"]
                .as_str()
                .filter(|model| !model.trim().is_empty())?;
            Some((model.to_string(), file.place.display()))
        })
    });
    if let Some((model, source)) = model {
        if let Some(model) = provider_text(&model) {
            agent["model"] = model.into();
            agent["modelSource"] = provider_text(&source).into();
        }
    }

    // The cloud a flag selects wins over the Anthropic API, in the CLI's order.
    let clouds = [
        (
            "bedrock",
            "Amazon Bedrock",
            "CLAUDE_CODE_USE_BEDROCK",
            "ANTHROPIC_BEDROCK_BASE_URL",
            Some("AWS_BEARER_TOKEN_BEDROCK"),
        ),
        (
            "vertex",
            "Google Vertex AI",
            "CLAUDE_CODE_USE_VERTEX",
            "ANTHROPIC_VERTEX_BASE_URL",
            None,
        ),
        (
            "foundry",
            "Microsoft Foundry",
            "CLAUDE_CODE_USE_FOUNDRY",
            "ANTHROPIC_FOUNDRY_BASE_URL",
            Some("ANTHROPIC_FOUNDRY_API_KEY"),
        ),
    ];
    let mut list = Vec::new();
    let mut active: Option<&str> = None;
    for (id, name, flag, base, key) in clouds {
        let Some((value, source)) = variable(places, settings, flag) else {
            continue;
        };
        if !truthy(&value) {
            continue;
        }
        let selected = active.is_none();
        if selected {
            active = Some(name);
        }
        let mut provider = json!({ "id": id, "name": name, "active": selected });
        if let Some(source) = provider_text(&source) {
            provider["source"] = source.into();
        }
        if let Some(url) = variable(places, settings, base).and_then(|(url, _)| clean_url(&url)) {
            provider["baseURL"] = url.into();
        }
        if let Some(key) = key.filter(|key| variable_set(places, settings, key)) {
            provider["keyVariable"] = key.into();
        }
        list.push(provider);
    }
    let mut anthropic =
        json!({ "id": "anthropic", "name": "Anthropic", "active": active.is_none() });
    if let Some((url, source)) = variable(places, settings, "ANTHROPIC_BASE_URL") {
        if let Some(url) = clean_url(&url) {
            anthropic["baseURL"] = url.into();
            if let Some(source) = provider_text(&source) {
                anthropic["source"] = source.into();
            }
        }
    }
    if let Some(key) = ["ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN"]
        .into_iter()
        .find(|key| variable_set(places, settings, key))
    {
        anthropic["keyVariable"] = key.into();
    }
    list.push(anthropic);
    agent["provider"] = active.unwrap_or("Anthropic").into();
    agent["providers"] = list.into();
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
                "lithe-claude-hub-{}-{}",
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
            config: Some(root.join("home/.claude")),
            global: Some(root.join("home/.claude.json")),
            managed: Some(root.join("managed")),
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

    fn fixture() -> Scratch {
        let scratch = Scratch::new();
        scratch.write("home/.claude/CLAUDE.md", "be brief");
        scratch.write(
            "home/.claude/settings.json",
            r#"{ "model": "opus", "env": { "ANTHROPIC_API_KEY": "sk-secret-value", "DEBUG": "1" },
                "permissions": { "allow": ["Bash(npm test:*)"], "deny": ["Read(./.env)"] },
                "hooks": { "PostToolUse": [{ "matcher": "Edit|Write",
                    "hooks": [{ "type": "command", "command": "fmt --token=hunter2" }] }] } }"#,
        );
        scratch.write(
            "home/.claude/agents/reviewer.md",
            "---\nname: reviewer\ndescription: \"Reviews diffs\"\n---\nBody",
        );
        scratch.write("home/.claude/commands/git/ship.md", "Ship it");
        scratch.write(
            "home/.claude/skills/pdf/SKILL.md",
            "---\ndescription: Reads PDFs\n---\n",
        );
        scratch.write("home/.claude/.credentials.json", r#"{"token":"never"}"#);
        scratch.write(
            "home/.claude.json",
            &format!(
                r#"{{ "oauthAccount": {{ "emailAddress": "me@example.com" }},
                   "mcpServers": {{ "github": {{ "type": "http", "url": "https://x", "headers": {{ "Authorization": "Bearer secret" }} }} }},
                   "projects": {{ {:?}: {{ "mcpServers": {{ "db": {{ "command": "db-mcp", "env": {{ "PASSWORD": "pw" }} }} }} }} }} }}"#,
                scratch.0.join("work/app").to_string_lossy()
            ),
        );
        let key = project_key(&scratch.0.join("work/app"));
        scratch.write(
            &format!("home/.claude/projects/{key}/memory/MEMORY.md"),
            "notes",
        );
        scratch.write("work/app/CLAUDE.md", "project rules");
        scratch.write(
            "work/app/.mcp.json",
            r#"{ "mcpServers": { "docs": { "command": "d" }, "off": { "type": "sse" } } }"#,
        );
        scratch.write(
            "work/app/.claude/settings.local.json",
            r#"{ "disabledMcpjsonServers": ["off"], "enabledMcpjsonServers": ["docs"] }"#,
        );
        scratch
    }

    #[test]
    fn lists_names_and_places_but_no_values() {
        let scratch = fixture();
        let (answer, unreadable) = resources(&places(&scratch.0), &folder(&scratch.0));
        assert_eq!(unreadable, 0);
        let text = answer.to_string();
        for secret in [
            "sk-secret-value",
            "hunter2",
            "Bearer",
            "pw",
            "me@example.com",
            "never",
            "notes",
            "be brief",
        ] {
            assert!(!text.contains(secret), "{secret} leaked");
        }
        let list = answer["agents"][0]["resources"]
            .as_array()
            .expect("resources");
        let find = |category: &str, name: &str| {
            list.iter()
                .find(|r| r["category"] == category && r["name"] == name)
                .unwrap_or_else(|| panic!("{category} {name}"))
        };
        assert_eq!(
            find("instructions", "CLAUDE.md")["location"]["display"],
            "~/.claude/CLAUDE.md"
        );
        let project = list
            .iter()
            .find(|r| r["category"] == "instructions" && r["scope"] == "project")
            .expect("project instructions");
        assert_eq!(
            project["location"],
            json!({ "kind": "workspace", "rootIndex": 0, "rootName": "app", "path": "CLAUDE.md" })
        );
        assert_eq!(find("mcpServers", "github")["detail"], "http");
        assert_eq!(find("mcpServers", "db")["scope"], "local");
        assert_eq!(find("mcpServers", "docs")["enabled"], true);
        assert_eq!(find("mcpServers", "off")["enabled"], false);
        assert_eq!(find("subagents", "reviewer")["detail"], "Reviews diffs");
        assert_eq!(find("commands", "/git:ship")["scope"], "user");
        assert_eq!(find("skills", "pdf")["detail"], "Reads PDFs");
        assert_eq!(find("hooks", "Edit|Write")["detail"], "PostToolUse");
        assert_eq!(find("environment", "ANTHROPIC_API_KEY")["scope"], "user");
        assert_eq!(find("rules", "Read(./.env)")["detail"], "deny");
        assert_eq!(
            find("memory", "MEMORY.md")["location"]["display"],
            "~/.claude/projects/…/memory/MEMORY.md"
        );
        assert!(answer["agents"][0].get("truncated").is_none());
    }

    #[test]
    fn names_the_model_and_the_provider_in_the_clis_order() {
        let scratch = fixture();
        let (answer, _) = providers(&places(&scratch.0), &folder(&scratch.0));
        let agent = &answer["agents"][0];
        assert_eq!(agent["model"], "opus");
        assert_eq!(agent["modelSource"], "~/.claude/settings.json");
        assert_eq!(agent["provider"], "Anthropic");
        assert_eq!(
            agent["providers"],
            json!([{ "id": "anthropic", "name": "Anthropic", "active": true, "keyVariable": "ANTHROPIC_API_KEY" }])
        );
        assert!(!answer.to_string().contains("sk-secret-value"));

        // A project's env turns on Bedrock and names the model.
        scratch.write(
            "work/app/.claude/settings.json",
            r#"{ "env": { "CLAUDE_CODE_USE_BEDROCK": "1", "ANTHROPIC_MODEL": "us.anthropic.claude-opus-5-5" } }"#,
        );
        let (answer, _) = providers(&places(&scratch.0), &folder(&scratch.0));
        let agent = &answer["agents"][0];
        assert_eq!(agent["model"], "us.anthropic.claude-opus-5-5");
        assert_eq!(agent["modelSource"], "app/.claude/settings.json");
        assert_eq!(agent["provider"], "Amazon Bedrock");
        assert_eq!(agent["providers"][0]["active"], true);
        assert_eq!(agent["providers"][1]["active"], false);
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
        scratch.write("home/.claude/settings.json", "{ not json");
        let (_, unreadable) = resources(&places(&scratch.0), &[]);
        assert_eq!(unreadable, 1);
    }
}
