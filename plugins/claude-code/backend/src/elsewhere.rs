//! The sessions Claude keeps outside the config folder the CLI uses.
//!
//! Every Cowork session of Claude Desktop has a config folder of its own in
//! the app's data, at
//! `<app>/local-agent-mode-sessions/<account>/<organization>/<session>/.claude`,
//! and a Claude started with another `CLAUDE_CONFIG_DIR` writes to that, by
//! habit a `~/.claude-<name>`. Each build of Desktop names its data folder
//! differently, so any folder named after Claude is looked into, and no other.
//!
//! `claude --resume` finds none of these sessions: they can only be read.
//!
//! A Cowork transcript names neither its project nor its title. Its `cwd` is
//! an empty folder of the sandbox; the folders the user chose and the title
//! are in Desktop's record, a `local_<id>.json` beside the session's folder.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::files::read_text;

/// `agents[].sessionSources[].id` in plugin.json: what is below the home
/// directory, and the data of a Desktop installed as a Windows package.
pub const SOURCES: &[&str] = &["elsewhere", "packaged"];

/// The folder of an app's data that holds the Cowork sessions.
const COWORK: &str = "local-agent-mode-sessions";
/// Largest record of a session that is read.
const MAX_RECORD: u64 = 8 * 1024 * 1024;

/// What Desktop's record says about a Cowork session.
#[derive(Debug, Default, PartialEq)]
pub struct Record {
    /// The first folder the user chose, if any.
    pub cwd: Option<String>,
    pub title: Option<String>,
}

/// The record of the Cowork session `transcript` is of; empty when Desktop's
/// record cannot be read, and `None` when it is not a transcript of Cowork.
pub fn cowork(transcript: &Path) -> Option<Record> {
    // <session>/.claude/projects/<project>/<cli session>.jsonl
    let config = transcript.ancestors().nth(3)?;
    let session = config.parent()?;
    let organization = session.parent()?;
    if config.file_name()? != ".claude" || organization.ancestors().nth(2)?.file_name()? != COWORK {
        return None;
    }
    // The folder has the record's name, or the first part of its ID.
    let folder = session.file_name()?.to_str()?;
    let id = folder.strip_prefix("local_").unwrap_or(folder);
    let cli = transcript.file_name()?.to_str()?.split('.').next()?;
    let mut latest = Value::Null;
    for (name, path) in entries(organization) {
        let named = name
            .strip_prefix("local_")
            .and_then(|name| name.strip_suffix(".json"))
            .and_then(|name| name.strip_prefix(id))
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('-'));
        if !named {
            continue;
        }
        let Ok(Some(text)) = read_text(&path, MAX_RECORD) else {
            continue;
        };
        let Ok(record) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        let found = record["cliSessionId"] == cli;
        latest = record;
        if found {
            break;
        }
    }
    Some(Record {
        cwd: latest["userSelectedFolders"][0]
            .as_str()
            .filter(|folder| Path::new(folder).is_absolute())
            .map(str::to_string),
        title: latest["title"]
            .as_str()
            .filter(|title| !title.trim().is_empty())
            .map(str::to_string),
    })
}

/// Whether session `id` is only in a config folder the CLI does not look in:
/// not in `own`, the one it uses, but in another below `home`.
pub fn only_elsewhere(id: &str, own: Option<&Path>, home: &Path) -> bool {
    !own.is_some_and(|own| holds(own, id))
        && config_folders(home).iter().any(|folder| holds(folder, id))
}

/// Whether a project of config folder `config` has session `id`.
fn holds(config: &Path, id: &str) -> bool {
    let file = format!("{id}.jsonl");
    entries(&config.join("projects"))
        .iter()
        .any(|(_, project)| project.join(&file).is_file())
}

/// The config folders below `home`, as the sources in plugin.json select them.
fn config_folders(home: &Path) -> Vec<PathBuf> {
    let mut folders: Vec<PathBuf> = entries(home)
        .into_iter()
        .filter(|(name, _)| name.starts_with(".claude"))
        .map(|(_, path)| path)
        .collect();
    let local = home.join("AppData").join("Local");
    let mut data = vec![
        home.join("Library").join("Application Support"),
        home.join(".config"),
        home.join("AppData").join("Roaming"),
        local.clone(),
    ];
    for package in named_after_claude(&local.join("Packages")) {
        data.extend(
            entries(&package.join("LocalCache"))
                .into_iter()
                .map(|e| e.1),
        );
    }
    for app in data.iter().flat_map(|data| named_after_claude(data)) {
        for (_, account) in entries(&app.join(COWORK)) {
            for (_, organization) in entries(&account) {
                let sessions = entries(&organization).into_iter();
                folders.extend(sessions.map(|(_, session)| session.join(".claude")));
            }
        }
    }
    folders
}

fn named_after_claude(directory: &Path) -> Vec<PathBuf> {
    entries(directory)
        .into_iter()
        .filter(|(name, _)| name.contains("Claude") || name.contains("claude"))
        .map(|(_, path)| path)
        .collect()
}

/// The names and paths in `directory`; none when it cannot be read.
fn entries(directory: &Path) -> Vec<(String, PathBuf)> {
    fs::read_dir(directory)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| Some((entry.file_name().into_string().ok()?, entry.path())))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scratch::Scratch;
    use crate::store::write_lines;
    use lithe_agent_sessions::{discover, SessionSource};
    use serde_json::json;

    /// A Cowork session in the data folder `app`, with Desktop's record of it.
    fn cowork_session(app: &Path, cli: &str, record: Value) -> PathBuf {
        let organization = app.join(COWORK).join("account").join("organization");
        write_lines(&organization.join("local_1c32059d-6707.json"), &[record]);
        let transcript = organization
            .join("1c32059d/.claude/projects/session")
            .join(format!("{cli}.jsonl"));
        write_lines(&transcript, &[json!({})]);
        transcript
    }

    #[test]
    fn a_cowork_session_has_the_folder_and_title_of_desktops_record() {
        let home = Scratch::new("claude-elsewhere");
        let project = home.join("demo");
        let transcript = cowork_session(
            &home.join("Claude"),
            "s1",
            json!({ "cliSessionId": "s1", "title": "Tidy up",
                "userSelectedFolders": [project, "/other"] }),
        );
        let record = cowork(&transcript).expect("Cowork");
        assert_eq!(record.cwd.as_deref(), project.to_str());
        assert_eq!(record.title.as_deref(), Some("Tidy up"));
        // A file compressed since is the same session.
        assert_eq!(
            cowork(&transcript.with_extension("jsonl.zst")),
            Some(record)
        );

        let bare = cowork_session(
            &home.join("Claude-3p"),
            "s2",
            json!({ "cliSessionId": "s2", "title": " ", "userSelectedFolders": [] }),
        );
        assert_eq!(cowork(&bare), Some(Record::default()));
        assert_eq!(cowork(&home.join(".claude/projects/-w/s3.jsonl")), None);
    }

    #[test]
    fn only_sessions_the_cli_cannot_find_are_elsewhere() {
        let home = Scratch::new("claude-elsewhere");
        let own = home.join(".claude");
        for path in [
            ".claude/projects/-w/own.jsonl",
            ".claude-copy/projects/-w/own.jsonl",
            ".claude-work/projects/-w/work.jsonl",
        ] {
            write_lines(&home.join(path), &[json!({})]);
        }
        for (app, id) in [
            ("Library/Application Support/Any Claude Build", "mac"),
            (
                "AppData/Local/Packages/Claude_x/LocalCache/Roaming/Claude",
                "msix",
            ),
            ("Library/Application Support/Other", "other"),
        ] {
            cowork_session(&home.join(app), id, json!({}));
        }
        let elsewhere = |id: &str| only_elsewhere(id, Some(&own), &home);
        assert!(elsewhere("work") && elsewhere("mac") && elsewhere("msix"));
        assert!(!elsewhere("own") && !elsewhere("other") && !elsewhere("unknown"));
    }

    /// The patterns in plugin.json select the same folders, and nothing of
    /// the CLI's own or of another app.
    #[test]
    fn the_declared_sources_select_every_place() {
        let manifest: Value = serde_json::from_str(include_str!(
            "../../io.github.lithe-idea.claude-code/plugin.json"
        ))
        .expect("plugin.json");
        let sources =
            &manifest["pluginExtensions"]["extensions"][0]["data"]["agents"][0]["sessionSources"];
        let select = |id: &str, root: PathBuf| -> Vec<PathBuf> {
            let declared = sources
                .as_array()
                .expect("sources")
                .iter()
                .find(|source| source["id"] == id)
                .expect("declared");
            let include = serde_json::from_value(declared["include"].clone()).expect("include");
            discover(&SessionSource { root, include })
                .expect("discover")
                .files
        };

        let home = Scratch::new("claude-elsewhere");
        let packages = home.join("AppData/Local/Packages");
        let profile = home.join(".claude-work/projects/-w/work.jsonl");
        write_lines(&profile, &[json!({})]);
        write_lines(&home.join(".claude/projects/-w/own.jsonl"), &[json!({})]);
        cowork_session(
            &home.join("Library/Application Support/Other"),
            "s",
            json!({}),
        );
        let with_subagent = |app: PathBuf| {
            let session = cowork_session(&app, "s", json!({}));
            let subagent = session.with_extension("").join("subagents/agent-a.jsonl");
            write_lines(&subagent, &[json!({})]);
            [session, subagent]
        };
        let mut expected = vec![profile];
        for app in [
            "Library/Application Support/Claude",
            "Library/Application Support/Any Claude-3p",
            ".config/claude-desktop",
            "AppData/Roaming/Claude",
            "AppData/Local/Claude-3p",
        ] {
            expected.extend(with_subagent(home.join(app)));
        }
        expected.sort();
        let mut packaged = with_subagent(packages.join("Claude_x/LocalCache/Roaming/Claude"));
        packaged.sort();
        assert_eq!(select(SOURCES[0], home.to_path_buf()), expected);
        assert_eq!(select(SOURCES[1], packages), packaged);
    }
}
