//! Antigravity's MCP servers (`~/.gemini/config/mcp_config.json`) and hooks
//! (`~/.gemini/config/hooks.json`) for Lithe's agent library.
//!
//! Remote MCP servers use `serverUrl` (not `url`). Hooks may live either at
//! the top level (`{ "PreToolUse": [...] }`) or inside named group objects
//! (`{ "orca-status": { "PreToolUse": [...] } }`). Edits operate only on
//! Core's staged copy and preserve unrelated groups, keys, and formatting.
//! No credential or account files are ever read.

use std::fs;
use std::path::{Path, PathBuf};

use lithe_plugin_sdk::{FunctionError, PluginError};
use serde_json::{json, Map, Value};

use crate::launch::AGENT;

pub const READ: &str = "antigravity.configuration.read";
pub const EDIT: &str = "antigravity.configuration.edit";

pub(crate) const MCP: &str = "mcp";
pub(crate) const HOOKS: &str = "hooks";
pub(crate) const SETTINGS: &str = "settings";

/// Hook events Antigravity CLI runs.
pub const EVENTS: [&str; 5] = [
    "PreToolUse",
    "PostToolUse",
    "Stop",
    "PreInvocation",
    "PostInvocation",
];

pub(crate) const MAX_FILE: u64 = 16 * 1024 * 1024;
const MAX_ARGS: usize = 64;
const MAX_NAMES: usize = 64;
const MAX_NAME: usize = 128;
const MAX_VALUE_BYTES: usize = 32 * 1024;
const MAX_TEXT: usize = 4096;

/// Result of reading configuration, with degraded counts for diagnostics.
pub struct Snapshot {
    pub answer: Value,
    pub unreadable: u64,
    pub skipped: u64,
}

pub(crate) fn check_agent(params: &Value) -> Result<(), FunctionError> {
    if params["agentID"] == AGENT {
        Ok(())
    } else {
        Err(PluginError::new(
            "antigravity.configuration.unknownAgent",
            "This plugin configures only the antigravity agent.",
        )
        .into())
    }
}

pub(crate) fn invalid_params() -> FunctionError {
    PluginError::new(
        "antigravity.configuration.invalidParams",
        "The request does not name the files or the change as Core sends them.",
    )
    .into()
}

pub(crate) fn unknown_file() -> FunctionError {
    PluginError::new(
        "antigravity.configuration.unknownFile",
        "Unknown Antigravity configuration file ID.",
    )
    .into()
}

pub(crate) fn unreadable_file() -> FunctionError {
    PluginError::new(
        "antigravity.configuration.unreadableFile",
        "The Antigravity configuration file could not be read.",
    )
    .into()
}

pub(crate) fn invalid_file() -> FunctionError {
    PluginError::new(
        "antigravity.configuration.invalidFile",
        "The Antigravity configuration file is not valid JSON.",
    )
    .into()
}

pub(crate) fn write_failed() -> FunctionError {
    PluginError::new(
        "antigravity.configuration.writeFailed",
        "The staged Antigravity configuration file could not be written.",
    )
    .into()
}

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

pub(crate) fn read_json_object(path: &Path) -> Result<Map<String, Value>, FunctionError> {
    let meta = fs::metadata(path).map_err(|_| unreadable_file())?;
    if meta.len() > MAX_FILE {
        return Err(unreadable_file());
    }
    let text = fs::read_to_string(path).map_err(|_| unreadable_file())?;
    let trimmed = text.strip_prefix('\u{feff}').unwrap_or(&text);
    if trimmed.trim().is_empty() {
        return Ok(Map::new());
    }
    match serde_json::from_str::<Value>(trimmed) {
        Ok(Value::Object(map)) => Ok(map),
        _ => Err(invalid_file()),
    }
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

pub(crate) fn name_ok(name: &str) -> bool {
    (1..=MAX_NAME).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

pub(crate) fn text_ok(text: &str) -> bool {
    (1..=MAX_TEXT).contains(&text.len()) && !text.chars().any(char::is_control)
}

pub(crate) fn web_url(url: &str) -> bool {
    (url.starts_with("http://") || url.starts_with("https://"))
        && (8..=MAX_TEXT).contains(&url.len())
        && !url.chars().any(char::is_control)
}

fn value_ok(v: &str, allow_newlines: bool) -> bool {
    v.len() <= MAX_VALUE_BYTES
        && !v.contains('\0')
        && (allow_newlines || (!v.contains('\r') && !v.contains('\n')))
}

/// Reads MCP servers and hooks from Core-supplied file paths.
pub fn read(params: &Value) -> Result<Snapshot, FunctionError> {
    check_agent(params)?;
    let files = given_files(params)?;
    let mut servers = Vec::new();
    let mut hooks = Vec::new();
    let mut unreadable = 0u64;
    let mut skipped = 0u64;

    for (id, path) in files {
        let Some(path) = path else {
            continue;
        };
        if !path.exists() {
            continue;
        }
        match id.as_str() {
            MCP => match read_json_object(&path) {
                Ok(root) => collect_mcp_servers(&root, &mut servers, &mut skipped),
                Err(_) => unreadable += 1,
            },
            HOOKS => match read_json_object(&path) {
                Ok(root) => collect_hooks(&root, &mut hooks, &mut skipped),
                Err(_) => unreadable += 1,
            },
            SETTINGS => {}
            _ => return Err(unknown_file()),
        }
    }

    Ok(Snapshot {
        answer: json!({
            "format": "litheAgentConfiguration",
            "version": 0,
            "mcpServers": servers,
            "hooks": hooks,
            "hookEvents": EVENTS,
            "skills": [],
            "targets": {
                "mcpServers": MCP,
                "hooks": HOOKS,
            }
        }),
        unreadable,
        skipped,
    })
}

fn collect_mcp_servers(root: &Map<String, Value>, out: &mut Vec<Value>, skipped: &mut u64) {
    let Some(map) = root.get("mcpServers").and_then(Value::as_object) else {
        return;
    };
    for (name, entry) in map {
        let Some(obj) = entry.as_object() else {
            *skipped += 1;
            continue;
        };
        if !name_ok(name) {
            *skipped += 1;
            continue;
        }
        if let Some(cmd) = obj
            .get("command")
            .and_then(Value::as_str)
            .filter(|s| text_ok(s))
        {
            let args: Vec<Value> = obj
                .get("args")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().filter(|s| text_ok(s)).map(|s| json!(s)))
                        .take(MAX_ARGS)
                        .collect()
                })
                .unwrap_or_default();
            let (env_names, env_values) = collect_kv(obj.get("env"), true, skipped);
            let mut server = json!({
                "name": name,
                "transport": "stdio",
                "command": cmd,
                "arguments": args,
            });
            if !env_names.is_empty() {
                server["environmentNames"] = Value::Array(env_names);
            }
            if !env_values.is_empty() {
                server["environment"] = Value::Object(env_values);
            }
            out.push(server);
        } else if let Some(url) = obj
            .get("serverUrl")
            .and_then(Value::as_str)
            .filter(|u| web_url(u))
        {
            let (hdr_names, hdr_values) = collect_kv(obj.get("headers"), false, skipped);
            let mut server = json!({
                "name": name,
                "transport": "http",
                "url": url,
            });
            if !hdr_names.is_empty() {
                server["headerNames"] = Value::Array(hdr_names);
            }
            if !hdr_values.is_empty() {
                server["headers"] = Value::Object(hdr_values);
            }
            out.push(server);
        } else {
            *skipped += 1;
        }
    }
}

fn collect_kv(
    value: Option<&Value>,
    allow_newlines: bool,
    skipped: &mut u64,
) -> (Vec<Value>, Map<String, Value>) {
    let mut names = Vec::new();
    let mut values = Map::new();
    let Some(map) = value.and_then(Value::as_object) else {
        return (names, values);
    };
    for (k, v) in map {
        if names.len() >= MAX_NAMES {
            *skipped += 1;
            break;
        }
        if !name_ok(k) {
            *skipped += 1;
            continue;
        }
        names.push(json!(k));
        if let Some(s) = v.as_str().filter(|s| value_ok(s, allow_newlines)) {
            values.insert(k.clone(), json!(s));
        }
    }
    (names, values)
}

fn collect_hooks(root: &Map<String, Value>, out: &mut Vec<Value>, skipped: &mut u64) {
    for (key, value) in root {
        if EVENTS.contains(&key.as_str()) {
            collect_event_entries(key, value, out, skipped);
        } else if let Some(group) = value.as_object() {
            // Named hook group, e.g. { "orca-status": { "PreToolUse": [...] } }.
            for (event, entries) in group {
                if EVENTS.contains(&event.as_str()) {
                    collect_event_entries(event, entries, out, skipped);
                }
            }
        }
    }
}

fn collect_event_entries(event: &str, entries: &Value, out: &mut Vec<Value>, skipped: &mut u64) {
    let Some(arr) = entries.as_array() else {
        return;
    };
    for item in arr {
        let Some(obj) = item.as_object() else {
            *skipped += 1;
            continue;
        };
        if let Some(nested) = obj.get("hooks").and_then(Value::as_array) {
            let matcher = obj.get("matcher").and_then(Value::as_str);
            for handler in nested {
                push_hook(event, matcher, handler, out, skipped);
            }
        } else {
            let matcher = obj.get("matcher").and_then(Value::as_str);
            push_hook(event, matcher, item, out, skipped);
        }
    }
}

fn push_hook(
    event: &str,
    matcher: Option<&str>,
    handler: &Value,
    out: &mut Vec<Value>,
    skipped: &mut u64,
) {
    if handler
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("command")
        != "command"
    {
        return;
    }
    let Some(cmd) = handler
        .get("command")
        .and_then(Value::as_str)
        .filter(|s| text_ok(s))
    else {
        *skipped += 1;
        return;
    };
    let mut entry = json!({
        "event": event,
        "command": cmd,
    });
    if let Some(m) = matcher.filter(|m| !m.is_empty() && text_ok(m)) {
        entry["matcher"] = json!(m);
    }
    if let Some(timeout) = handler.get("timeout").and_then(Value::as_u64) {
        entry["timeoutSeconds"] = json!(timeout);
    }
    out.push(entry);
}

/// Applies one MCP server or hook edit to Core's staged file copy.
pub fn edit(params: &Value) -> Result<Value, FunctionError> {
    check_agent(params)?;
    let file_id = params["fileID"].as_str().ok_or_else(invalid_params)?;
    let path = Path::new(params["path"].as_str().ok_or_else(invalid_params)?);
    let change = params
        .get("change")
        .and_then(Value::as_object)
        .ok_or_else(invalid_params)?;
    let kind = change
        .get("kind")
        .and_then(Value::as_str)
        .ok_or_else(invalid_params)?;

    let mut root = if path.exists() {
        read_json_object(path)?
    } else {
        Map::new()
    };

    match (file_id, kind) {
        (MCP, "putMcpServer") => edit_put_mcp(&mut root, change)?,
        (MCP, "removeMcpServer") => edit_remove_mcp(&mut root, change)?,
        (HOOKS, "addHook") => edit_add_hook(&mut root, change)?,
        (HOOKS, "removeHook") => edit_remove_hook(&mut root, change)?,
        (MCP | HOOKS, _) => {
            return Err(PluginError::new(
                "antigravity.configuration.wrongFile",
                "That change does not belong in this configuration file.",
            )
            .into());
        }
        _ => return Err(unknown_file()),
    }

    write_json_object(path, &root)?;
    Ok(json!({ "changed": true }))
}

fn edit_put_mcp(
    root: &mut Map<String, Value>,
    change: &Map<String, Value>,
) -> Result<(), FunctionError> {
    let server = change
        .get("server")
        .and_then(Value::as_object)
        .ok_or_else(invalid_params)?;
    let name = server
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(invalid_params)?;
    if !name_ok(name) {
        return Err(invalid_params());
    }
    let transport = server
        .get("transport")
        .and_then(Value::as_str)
        .ok_or_else(invalid_params)?;

    let mut entry = Map::new();
    match transport {
        "stdio" => {
            let cmd = server
                .get("command")
                .and_then(Value::as_str)
                .filter(|s| text_ok(s))
                .ok_or_else(invalid_params)?;
            entry.insert("command".into(), json!(cmd));
            if let Some(args) = server.get("arguments").and_then(Value::as_array) {
                if args.len() > MAX_ARGS {
                    return Err(invalid_params());
                }
                let mut out_args = Vec::with_capacity(args.len());
                for a in args {
                    let s = a
                        .as_str()
                        .filter(|s| text_ok(s))
                        .ok_or_else(invalid_params)?;
                    out_args.push(json!(s));
                }
                if !out_args.is_empty() {
                    entry.insert("args".into(), Value::Array(out_args));
                }
            }
            if let Some(env) = server.get("environment").and_then(Value::as_object) {
                let mut out_env = Map::new();
                for (k, v) in env {
                    let s = v
                        .as_str()
                        .filter(|s| value_ok(s, true))
                        .ok_or_else(invalid_params)?;
                    if !name_ok(k) {
                        return Err(invalid_params());
                    }
                    out_env.insert(k.clone(), json!(s));
                }
                if !out_env.is_empty() {
                    entry.insert("env".into(), Value::Object(out_env));
                }
            }
        }
        "http" => {
            let url = server
                .get("url")
                .and_then(Value::as_str)
                .filter(|u| web_url(u))
                .ok_or_else(invalid_params)?;
            entry.insert("serverUrl".into(), json!(url));
            if let Some(headers) = server.get("headers").and_then(Value::as_object) {
                let mut out_hdrs = Map::new();
                for (k, v) in headers {
                    let s = v
                        .as_str()
                        .filter(|s| value_ok(s, false))
                        .ok_or_else(invalid_params)?;
                    if !name_ok(k) {
                        return Err(invalid_params());
                    }
                    out_hdrs.insert(k.clone(), json!(s));
                }
                if !out_hdrs.is_empty() {
                    entry.insert("headers".into(), Value::Object(out_hdrs));
                }
            }
        }
        _ => {
            return Err(PluginError::new(
                "antigravity.configuration.unsupportedTransport",
                "Antigravity supports stdio and http MCP transports.",
            )
            .into());
        }
    }

    let servers = root
        .entry("mcpServers".to_string())
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or_else(invalid_file)?;
    servers.insert(name.to_string(), Value::Object(entry));
    Ok(())
}

fn edit_remove_mcp(
    root: &mut Map<String, Value>,
    change: &Map<String, Value>,
) -> Result<(), FunctionError> {
    let name = change
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(invalid_params)?;
    let servers = root
        .get_mut("mcpServers")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| {
            PluginError::new(
                "antigravity.configuration.notFound",
                "mcp_config.json has no server with that name.",
            )
        })?;
    if servers.shift_remove(name).is_none() {
        return Err(PluginError::new(
            "antigravity.configuration.notFound",
            "mcp_config.json has no server with that name.",
        )
        .into());
    }
    Ok(())
}

fn edit_add_hook(
    root: &mut Map<String, Value>,
    change: &Map<String, Value>,
) -> Result<(), FunctionError> {
    let hook = change
        .get("hook")
        .and_then(Value::as_object)
        .ok_or_else(invalid_params)?;
    let event = hook
        .get("event")
        .and_then(Value::as_str)
        .ok_or_else(invalid_params)?;
    if !EVENTS.contains(&event) {
        return Err(PluginError::new(
            "antigravity.configuration.unsupportedEvent",
            "Antigravity does not run that hook event.",
        )
        .into());
    }
    let command = hook
        .get("command")
        .and_then(Value::as_str)
        .filter(|s| text_ok(s))
        .ok_or_else(invalid_params)?;
    let matcher = hook
        .get("matcher")
        .and_then(Value::as_str)
        .filter(|m| !m.is_empty());

    let mut handler = json!({
        "type": "command",
        "command": command,
    });
    if let Some(timeout) = hook.get("timeoutSeconds").and_then(Value::as_u64) {
        handler["timeout"] = json!(timeout);
    }

    let entry = if let Some(m) = matcher {
        json!({ "matcher": m, "hooks": [handler] })
    } else {
        handler
    };

    let arr = root
        .entry(event.to_string())
        .or_insert_with(|| Value::Array(Vec::new()))
        .as_array_mut()
        .ok_or_else(invalid_file)?;
    arr.push(entry);
    Ok(())
}

fn edit_remove_hook(
    root: &mut Map<String, Value>,
    change: &Map<String, Value>,
) -> Result<(), FunctionError> {
    let hook = change
        .get("hook")
        .and_then(Value::as_object)
        .ok_or_else(invalid_params)?;
    let event = hook
        .get("event")
        .and_then(Value::as_str)
        .ok_or_else(invalid_params)?;
    let command = hook
        .get("command")
        .and_then(Value::as_str)
        .ok_or_else(invalid_params)?;
    let matcher = hook
        .get("matcher")
        .and_then(Value::as_str)
        .filter(|m| !m.is_empty());

    let mut removed = false;
    if let Some(arr) = root.get_mut(event).and_then(Value::as_array_mut) {
        removed = remove_matching_hook(arr, matcher, command);
        if arr.is_empty() {
            root.shift_remove(event);
        }
    }
    if !removed {
        // Also check named groups without disturbing unrelated entries.
        let mut empty_groups = Vec::new();
        for (group_name, group_val) in root.iter_mut() {
            if let Some(group) = group_val.as_object_mut() {
                if let Some(arr) = group.get_mut(event).and_then(Value::as_array_mut) {
                    if remove_matching_hook(arr, matcher, command) {
                        removed = true;
                        if arr.is_empty() {
                            group.shift_remove(event);
                        }
                        if group.is_empty() {
                            empty_groups.push(group_name.clone());
                        }
                        break;
                    }
                }
            }
        }
        for g in empty_groups {
            root.shift_remove(&g);
        }
    }
    if !removed {
        return Err(PluginError::new(
            "antigravity.configuration.notFound",
            "hooks.json has no matching hook.",
        )
        .into());
    }
    Ok(())
}

fn remove_matching_hook(arr: &mut Vec<Value>, matcher: Option<&str>, command: &str) -> bool {
    let mut removed = false;
    arr.retain_mut(|item| {
        if removed {
            return true;
        }
        let item_matcher = item
            .get("matcher")
            .and_then(Value::as_str)
            .filter(|m| !m.is_empty());
        if item_matcher != matcher {
            return true;
        }
        if let Some(nested) = item.get_mut("hooks").and_then(Value::as_array_mut) {
            let before = nested.len();
            nested.retain(|h| h.get("command").and_then(Value::as_str) != Some(command));
            if nested.len() < before {
                removed = true;
            }
            !nested.is_empty()
        } else if item.get("command").and_then(Value::as_str) == Some(command) {
            removed = true;
            false
        } else {
            true
        }
    });
    removed
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    fn scratch(name: &str) -> PathBuf {
        static N: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "lithe-agy-cfg-{}-{}-{}",
            name,
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).expect("dir");
        dir
    }

    #[test]
    fn reads_and_edits_mcp_and_grouped_hooks() {
        let dir = scratch("rw");
        let mcp = dir.join("mcp_config.json");
        let hooks = dir.join("hooks.json");
        fs::write(
            &mcp,
            r#"{"mcpServers":{"local":{"command":"node","args":["s.js"]},"remote":{"serverUrl":"https://mcp.example/sse"}}}"#,
        )
        .expect("write mcp");
        fs::write(
            &hooks,
            r#"{"orca-status":{"Stop":[{"type":"command","command":"echo stop","timeout":5}]}}"#,
        )
        .expect("write hooks");

        let snap = read(&json!({
            "agentID": "antigravity",
            "files": [
                { "id": "mcp", "path": mcp.to_string_lossy() },
                { "id": "hooks", "path": hooks.to_string_lossy() }
            ]
        }))
        .expect("read");
        assert_eq!(snap.answer["mcpServers"].as_array().map(Vec::len), Some(2));
        assert_eq!(
            snap.answer["mcpServers"][1]["url"],
            "https://mcp.example/sse"
        );
        assert_eq!(snap.answer["hooks"][0]["event"], "Stop");

        edit(&json!({
            "agentID": "antigravity",
            "fileID": "mcp",
            "path": mcp.to_string_lossy(),
            "change": {
                "kind": "putMcpServer",
                "server": {
                    "name": "added",
                    "transport": "http",
                    "url": "https://api.example/mcp"
                }
            }
        }))
        .expect("put mcp");

        let updated = read_json_object(&mcp).expect("read updated");
        assert_eq!(
            updated["mcpServers"]["added"]["serverUrl"],
            "https://api.example/mcp"
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
