//! Reads what agent plugins answer to the `agentHub.*` functions, version 1.
//! An answer comes from another plugin, so every field is checked and
//! cleaned before it reaches the view: unknown fields and malformed entries
//! are dropped, strings are cut to the lengths the view allows, addresses
//! lose their user name, password, query and fragment, and project paths
//! must be plain relative paths. See `docs/agent-hub-functions.md`.

use serde_json::Value;

use crate::format::line;

/// The `category` values, in the order the tree lists them.
pub const CATEGORIES: [&str; 9] = [
    "instructions",
    "memory",
    "mcpServers",
    "skills",
    "hooks",
    "environment",
    "subagents",
    "commands",
    "rules",
];

/// The `scope` values.
pub const SCOPES: [&str; 5] = ["user", "project", "local", "managed", "plugin"];

/// At most this many agents are read from one plugin.
const MAX_AGENTS: usize = 16;
/// At most this many resources are read for one agent.
pub const MAX_RESOURCES: usize = 2000;
/// At most this many providers or profiles are read for one agent.
const MAX_ENTRIES: usize = 64;
const MAX_PATH_BYTES: usize = 4096;
/// Long labels in a tree item.
const LONG: usize = 240;
/// Labels and table cells.
const SHORT: usize = 120;

/// One agent of one plugin, as `agentHub.describe` names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Agent {
    pub agent_id: String,
    pub display_name: String,
}

/// Where a resource is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Location {
    /// A file of an open project folder: the folder's position among the
    /// window's folders, its name, and the path relative to it. Root IDs are
    /// keyed per plugin, so the provider cannot send its own.
    Workspace {
        root_index: usize,
        root_name: String,
        path: String,
    },
    /// A file outside the project, shown and never opened, such as
    /// `~/.claude/settings.json`.
    User { display: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resource {
    /// An index into [`CATEGORIES`].
    pub category: usize,
    pub name: String,
    /// An index into [`SCOPES`].
    pub scope: Option<usize>,
    pub detail: Option<String>,
    pub location: Option<Location>,
    pub enabled: Option<bool>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AgentResources {
    pub agent_id: String,
    pub resources: Vec<Resource>,
    pub truncated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Provider {
    pub name: String,
    pub base_url: Option<String>,
    pub key_variable: Option<String>,
    pub active: bool,
    pub source: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Profile {
    pub name: String,
    pub model: Option<String>,
    pub provider: Option<String>,
    pub active: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AgentProviders {
    pub agent_id: String,
    pub model: Option<String>,
    pub model_source: Option<String>,
    pub provider: Option<String>,
    pub providers: Vec<Provider>,
    pub profiles: Vec<Profile>,
}

fn text(value: &Value, key: &str, limit: usize) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .and_then(|text| line(text, limit))
}

fn flag(value: &Value, key: &str) -> Option<bool> {
    value.get(key).and_then(Value::as_bool)
}

/// An agent ID as the manifest schema allows it: lowercase letters, digits
/// and inner hyphens, at most 64 characters.
fn agent_id(value: &Value) -> Option<String> {
    let id = value.get("agentID")?.as_str()?;
    let valid = !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        && !id.starts_with('-')
        && !id.ends_with('-');
    valid.then(|| id.to_string())
}

/// The agents of an answer, each once, at most [`MAX_AGENTS`].
fn agents(answer: &Value) -> impl Iterator<Item = (&Value, String)> {
    let mut seen = Vec::new();
    answer
        .get("agents")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(move |agent| {
            let id = agent_id(agent)?;
            if seen.contains(&id) || seen.len() == MAX_AGENTS {
                return None;
            }
            seen.push(id.clone());
            Some((agent, id))
        })
}

/// `agentHub.describe`: `{ agents: [{ agentID, displayName }] }`.
pub fn describe(answer: &Value) -> Vec<Agent> {
    agents(answer)
        .map(|(agent, agent_id)| Agent {
            display_name: text(agent, "displayName", 64).unwrap_or_else(|| agent_id.clone()),
            agent_id,
        })
        .collect()
}

/// A project path relative to its folder, as the workspace services take it.
fn relative_path(path: &str) -> Option<String> {
    let valid = !path.is_empty()
        && path.len() <= MAX_PATH_BYTES
        && !path.starts_with('/')
        && !path.contains('\\')
        && !path.chars().any(char::is_control)
        && path
            .split('/')
            .all(|component| !component.is_empty() && component != "." && component != "..");
    valid.then(|| path.to_string())
}

fn location(value: &Value) -> Option<Location> {
    match value.get("kind")?.as_str()? {
        "workspace" => Some(Location::Workspace {
            root_index: usize::try_from(value.get("rootIndex")?.as_u64()?).ok()?,
            root_name: text(value, "rootName", LONG)?,
            path: relative_path(value.get("path")?.as_str()?)?,
        }),
        "user" => Some(Location::User {
            display: text(value, "display", LONG)?,
        }),
        _ => None,
    }
}

fn index_of(list: &[&str], value: Option<&str>) -> Option<usize> {
    let value = value?;
    list.iter().position(|entry| *entry == value)
}

fn resource(value: &Value) -> Option<Resource> {
    Some(Resource {
        category: index_of(&CATEGORIES, value.get("category").and_then(Value::as_str))?,
        name: text(value, "name", LONG)?,
        scope: index_of(&SCOPES, value.get("scope").and_then(Value::as_str)),
        detail: text(value, "detail", LONG),
        location: value.get("location").and_then(location),
        enabled: flag(value, "enabled"),
    })
}

/// `agentHub.resources`: `{ agents: [{ agentID, resources, truncated? }] }`.
pub fn resources(answer: &Value) -> Vec<AgentResources> {
    agents(answer)
        .map(|(agent, agent_id)| {
            let listed = agent
                .get("resources")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or_default();
            let resources: Vec<Resource> = listed
                .iter()
                .filter_map(resource)
                .take(MAX_RESOURCES)
                .collect();
            let truncated =
                flag(agent, "truncated").unwrap_or(false) || listed.len() > MAX_RESOURCES;
            AgentResources {
                agent_id,
                resources,
                truncated,
            }
        })
        .collect()
}

/// An endpoint without what could identify or authenticate the user:
/// `https://user:secret@host:8443/v1?key=…#x` becomes `https://host:8443/v1`.
pub fn redact_url(url: &str) -> Option<String> {
    let (scheme, rest) = url.trim().split_once("://")?;
    let scheme_valid = scheme.starts_with(|first: char| first.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || "+-.".contains(character));
    if !scheme_valid {
        return None;
    }
    let rest = &rest[..rest.find(['?', '#']).unwrap_or(rest.len())];
    let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    if host.is_empty() {
        return None;
    }
    line(
        &format!("{}://{host}{path}", scheme.to_ascii_lowercase()),
        SHORT,
    )
}

/// The name of an environment variable, never its value.
fn variable_name(value: &Value) -> Option<String> {
    let name = value.get("keyVariable")?.as_str()?;
    let valid = (1..=128).contains(&name.len())
        && name.starts_with(|first: char| first.is_ascii_alphabetic() || first == '_')
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_');
    valid.then(|| name.to_string())
}

fn provider(value: &Value) -> Option<Provider> {
    Some(Provider {
        name: text(value, "name", SHORT).or_else(|| text(value, "id", SHORT))?,
        base_url: value
            .get("baseURL")
            .and_then(Value::as_str)
            .and_then(redact_url),
        key_variable: variable_name(value),
        active: flag(value, "active").unwrap_or(false),
        source: text(value, "source", SHORT),
    })
}

fn profile(value: &Value) -> Option<Profile> {
    Some(Profile {
        name: text(value, "name", SHORT)?,
        model: text(value, "model", SHORT),
        provider: text(value, "provider", SHORT),
        active: flag(value, "active").unwrap_or(false),
    })
}

fn entries<T>(value: &Value, key: &str, read: fn(&Value) -> Option<T>) -> Vec<T> {
    value
        .get(key)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(read)
        .take(MAX_ENTRIES)
        .collect()
}

/// `agentHub.providers`: `{ agents: [{ agentID, model?, modelSource?,
/// provider?, providers, profiles }] }`.
pub fn providers(answer: &Value) -> Vec<AgentProviders> {
    agents(answer)
        .map(|(agent, agent_id)| AgentProviders {
            agent_id,
            model: text(agent, "model", SHORT),
            model_source: text(agent, "modelSource", SHORT),
            provider: text(agent, "provider", SHORT),
            providers: entries(agent, "providers", provider),
            profiles: entries(agent, "profiles", profile),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn describe_keeps_valid_distinct_agents() {
        let agents = describe(&json!({"agents": [
            {"agentID": "claude", "displayName": "Claude Code"},
            {"agentID": "claude", "displayName": "Again"},
            {"agentID": "Bad_ID", "displayName": "Refused"},
            {"agentID": "codex"},
            "not an object"
        ]}));
        assert_eq!(
            agents,
            vec![
                Agent {
                    agent_id: "claude".into(),
                    display_name: "Claude Code".into()
                },
                Agent {
                    agent_id: "codex".into(),
                    display_name: "codex".into()
                },
            ]
        );
        assert!(describe(&json!(null)).is_empty());
    }

    #[test]
    fn resources_check_categories_scopes_and_paths() {
        let answer = json!({"agents": [{"agentID": "claude", "truncated": false, "resources": [
            {"category": "instructions", "name": "CLAUDE.md", "scope": "project",
             "location": {"kind": "workspace", "rootIndex": 0, "rootName": "app", "path": "CLAUDE.md"}},
            {"category": "mcpServers", "name": "github", "scope": "user", "detail": "stdio · npx",
             "location": {"kind": "user", "display": "~/.claude.json"}, "enabled": false},
            {"category": "skills", "name": "escape", "location": {"kind": "workspace", "rootIndex": 0, "rootName": "app", "path": "../secret"}},
            {"category": "secrets", "name": "refused"},
            {"category": "hooks", "name": "   "}
        ]}]});
        let read = resources(&answer);
        assert_eq!(read.len(), 1);
        let list = &read[0].resources;
        assert_eq!(list.len(), 3);
        assert_eq!(list[0].scope, Some(1));
        assert_eq!(
            list[0].location,
            Some(Location::Workspace {
                root_index: 0,
                root_name: "app".into(),
                path: "CLAUDE.md".into()
            })
        );
        assert_eq!(list[1].enabled, Some(false));
        assert_eq!(
            list[1].location,
            Some(Location::User {
                display: "~/.claude.json".into()
            })
        );
        // A path that leaves its folder keeps the entry but loses the location.
        assert_eq!(list[2].location, None);
        assert!(!read[0].truncated);
    }

    #[test]
    fn project_paths_are_plain_relative_paths() {
        assert_eq!(relative_path("a/b.md").as_deref(), Some("a/b.md"));
        for refused in [
            "",
            "/etc/passwd",
            "a//b",
            "./a",
            "a/../b",
            "a\\b",
            "a\u{0}b",
        ] {
            assert_eq!(relative_path(refused), None, "{refused:?}");
        }
    }

    #[test]
    fn addresses_lose_credentials_query_and_fragment() {
        assert_eq!(
            redact_url("https://user:secret@api.example.com:8443/v1?key=abc#x").as_deref(),
            Some("https://api.example.com:8443/v1")
        );
        assert_eq!(
            redact_url("HTTP://localhost:4000").as_deref(),
            Some("http://localhost:4000")
        );
        assert_eq!(redact_url("api.example.com"), None);
        assert_eq!(redact_url("https://@/v1"), None);
        assert_eq!(redact_url("1http://host"), None);
    }

    #[test]
    fn providers_keep_names_not_values() {
        let read = providers(&json!({"agents": [{
            "agentID": "codex", "model": "gpt-5.1-codex", "modelSource": "~/.codex/config.toml", "provider": "openai",
            "providers": [
                {"id": "openai", "name": "OpenAI", "active": true, "keyVariable": "OPENAI_API_KEY"},
                {"id": "proxy", "baseURL": "https://k:v@proxy.example.com/v1?token=1", "keyVariable": "sk-live-123 value"}
            ],
            "profiles": [{"name": "fast", "model": "gpt-5.1-codex-mini", "active": false}, {"model": "nameless"}]
        }]}));
        let codex = &read[0];
        assert_eq!(codex.model.as_deref(), Some("gpt-5.1-codex"));
        assert_eq!(
            codex.providers[0].key_variable.as_deref(),
            Some("OPENAI_API_KEY")
        );
        assert!(codex.providers[0].active);
        assert_eq!(codex.providers[1].name, "proxy");
        assert_eq!(
            codex.providers[1].base_url.as_deref(),
            Some("https://proxy.example.com/v1")
        );
        assert_eq!(codex.providers[1].key_variable, None);
        assert_eq!(codex.profiles.len(), 1);
    }
}
