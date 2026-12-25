//! What a snapshot tells of a CLI whose plugins bring MCP servers, hooks and
//! skills of their own, beside the user's.

use std::fs;
use std::path::{Component, Path, PathBuf};

use serde_json::{Map, Value};

use crate::files::{read_text, Failure};
use crate::hooks::{hook, MAX_HOOKS};
use crate::servers::MAX_SERVERS;
use crate::text::one_line;
use crate::variables::variable;

const MAX_PLUGIN_FILE: u64 = 4 * 1024 * 1024;
/// A larger `SKILL.md` is a skill without a description, as Core reads it.
const MAX_SKILL_FILE: u64 = 64 * 1024;
/// The most entries of a directory looked at.
const MAX_ENTRIES: usize = 512;
// What Core accepts in a snapshot.
const MAX_SKILLS: usize = 512;
const MAX_VARIABLES: usize = 256;
const MAX_NAME_CHARS: usize = 128;
const MAX_DESCRIPTION_CHARS: usize = 1024;

/// The CLI's own directory: what the environment variable `variable` names,
/// or `name` in the home of the user running the backend.
pub fn user_directory(variable: &str, name: &str) -> Option<PathBuf> {
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .map(PathBuf::from)
        .filter(|home| home.is_absolute());
    std::env::var_os(variable)
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .or_else(|| home.map(|home| home.join(name)))
}

/// The name of a library environment variable: 1–128 ASCII letters, digits
/// and `_`, not starting with a digit.
pub fn library_variable(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME_CHARS
        && !name.starts_with(|c: char| c.is_ascii_digit())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// `text` as a name to show: one line of at most 128 characters.
pub fn display_name(text: &str) -> Option<String> {
    shown(text, MAX_NAME_CHARS)
}

fn shown(text: &str, max: usize) -> Option<String> {
    let line: String = one_line(text).chars().take(max).collect();
    let line = line.trim_end();
    (!line.is_empty()).then(|| line.to_string())
}

/// Who configured an item: the user, whose files `edit` changes, or one of
/// the CLI's plugins, which Lithe only shows.
pub enum Origin {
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

/// What the files and plugins hold, and what could not be used. How a CLI
/// finds its plugins, and what one of them declares, is the plugin's own.
#[derive(Default)]
pub struct Found {
    pub servers: Vec<Value>,
    pub hooks: Vec<Value>,
    pub skills: Vec<Value>,
    /// Plugin files that could not be read, and the user's broken ones the
    /// CLI runs without.
    pub unreadable: u64,
    /// Items Core would refuse, or beyond its limits.
    pub skipped: u64,
}

impl Found {
    pub fn server(&mut self, server: Option<Map<String, Value>>, origin: &Origin) {
        match server {
            Some(mut server) if self.servers.len() < MAX_SERVERS => {
                origin.mark(&mut server);
                self.servers.push(server.into());
            }
            _ => self.skipped += 1,
        }
    }

    /// Takes the hook that runs `command`; answers whether it did.
    pub fn hook(
        &mut self,
        event: &str,
        matcher: Option<&str>,
        command: &str,
        timeout: &Value,
        origin: &Origin,
    ) -> bool {
        match hook(event, matcher, command, timeout) {
            Some(mut hook) if self.hooks.len() < MAX_HOOKS => {
                origin.mark(&mut hook);
                self.hooks.push(hook.into());
                true
            }
            _ => {
                self.skipped += 1;
                false
            }
        }
    }

    /// The variables of `table`, which the CLI gives the processes it
    /// starts, with their values. A value that is not text Core keeps is left
    /// out, and the variable goes by its name alone; a name the library
    /// cannot hold is skipped. The values go to Core and nowhere else: never
    /// into a log or an error.
    pub fn environment(&mut self, table: &Value) -> Vec<Value> {
        let mut variables = Vec::new();
        for (name, value) in table.as_object().into_iter().flatten() {
            if !library_variable(name) || variables.len() >= MAX_VARIABLES {
                self.skipped += 1;
                continue;
            }
            let mut variable = variable(name, Some(value), false);
            variable.insert("origin".into(), "user".into());
            variables.push(variable.into());
        }
        variables
    }

    /// The skills in `dir`, one directory with a `SKILL.md` each, without
    /// those `off` answers true for by name and directory.
    pub fn skills_in(
        &mut self,
        dir: &Path,
        provider: Option<&str>,
        off: impl Fn(&str, &Path) -> bool,
    ) {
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
            if off(&name, &path) {
                continue;
            }
            if self.skills.len() >= MAX_SKILLS {
                self.skipped += 1;
                continue;
            }
            let mut skill = Map::new();
            skill.insert("name".into(), name.into());
            if let Some(about) = about
                .as_deref()
                .and_then(|about| shown(about, MAX_DESCRIPTION_CHARS))
            {
                skill.insert("description".into(), about.into());
            }
            if let Some(provider) = provider {
                skill.insert("provider".into(), provider.into());
            }
            self.skills.push(skill.into());
        }
    }

    /// The JSON object of a plugin's file; `None` when there is none or it
    /// could not be used.
    pub fn plugin_json(&mut self, path: &Path) -> Option<Value> {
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
pub fn directories(dir: &Path) -> Vec<(String, PathBuf)> {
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
pub fn plugin_path(root: &Path, relative: &str) -> Option<PathBuf> {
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
