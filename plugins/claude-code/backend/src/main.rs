//! Claude Code backend: native sessions over the CLI's stream-json
//! protocol, Claude Code's session files as Lithe usage records, and the
//! MCP servers, hooks and skills Claude Code is configured with, for Lithe's
//! agent library.
//!
//! Core starts and stops the CLI; this backend gives its command line,
//! translates each line it writes into session events, and turns the
//! user's prompts and permission answers back into lines for it. The
//! backend keeps nothing on disk: the scan state of the session files is
//! Core's to store.

// The SDK's handler and host-request signatures return its `FunctionError`
// and `SdkError` by value; their size is the SDK's to choose.
#![allow(clippy::result_large_err)]

mod composer;
mod configuration;
#[cfg(test)]
mod core_cache;
mod documents;
mod images;
mod latest_version;
mod launch;
mod models;
mod network;
mod probe;
mod providers;
mod records;
mod session;
mod settings;
mod text;
mod translate;
mod usage;

use std::sync::Arc;

use lithe_plugin_sdk::{Backend, Context, SdkError};

use crate::session::ClaudeSession;

const SCAN: &str = "claude.sessions.scan";
const READ: &str = "claude.sessions.read";

/// Logs how many files or items a read could not use, never which.
fn note(context: &Context, code: &str, count: u64) {
    if count > 0 {
        // A diagnostic that cannot be sent has nowhere else to go.
        let _ = context
            .diagnostics()
            .degraded(configuration::READ, code, Some(count));
    }
}

fn backend() -> Result<Backend, SdkError> {
    let mut backend = Backend::new("claude-code").version(env!("CARGO_PKG_VERSION"));
    let diagnostics = backend.handle().diagnostics();
    // `setModelMenu` needs the extra models the latest read found.
    let editor = Arc::new(providers::Providers::default());
    let reader = editor.clone();
    backend
        .function("claude.launch", |params, _| launch::launch(&params))?
        .function(SCAN, |params, _| records::scan(&params))?
        .function(READ, |params, _| records::read(&params))?
        // Core scans every changed session file and reads titles for every
        // list it shows; failures and degradations are still logged.
        .suppress_success_diagnostics(SCAN)?
        .suppress_success_diagnostics(READ)?
        .function(configuration::READ, |params, context| {
            let snapshot = configuration::read(&params, &configuration::Places::of_this_user())?;
            note(
                context,
                "configuration.unreadableFiles",
                snapshot.unreadable,
            );
            note(context, "configuration.skippedItems", snapshot.skipped);
            Ok(snapshot.answer)
        })?
        .function(configuration::EDIT, |params, _| {
            configuration::edit(&params)
        })?
        .function(providers::READ, move |params, _| reader.read(&params))?
        .function(providers::EDIT, move |params, context| {
            editor.edit(&params, &context.credentials())
        })?
        // Only when the user asks to list models or test a provider.
        .function(probe::FUNCTION, |params, context| {
            context.check_cancelled()?;
            probe::probe(
                &params,
                &|name| std::env::var(name).ok(),
                &context.credentials(),
            )
        })?
        // Core asks at most every six hours, or when the user checks.
        .function(latest_version::FUNCTION, |params, context| {
            context.check_cancelled()?;
            let found = latest_version::latest_version(
                &params,
                &|name| std::env::var(name).ok(),
                || latest_version::read_settings(latest_version::settings_path().as_deref()),
                &latest_version::Places::published(),
            )?;
            for code in found.degraded {
                // A diagnostic that cannot be sent has nowhere else to go.
                let _ = context
                    .diagnostics()
                    .degraded(latest_version::FUNCTION, code, None);
            }
            Ok(found.answer)
        })?
        .on_agent_sessions(move |start, handle| {
            ClaudeSession::start(start, handle, diagnostics.clone())
        });
    Ok(backend)
}

fn main() {
    match backend() {
        Ok(backend) => std::process::exit(backend.listen()),
        Err(_) => std::process::exit(1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};
    use std::io::{self, BufRead, BufReader, Write};
    use std::sync::mpsc;
    use std::thread;
    use std::time::Duration;

    /// plugin.json passes the validation Core runs when the plugin is installed.
    #[test]
    fn the_manifest_passes_cores_validation() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../io.github.lithe-idea.claude-code/plugin.json"
        );
        let manifest: Value =
            serde_json::from_str(&std::fs::read_to_string(path).expect("plugin.json"))
                .expect("JSON");
        let mut unknown = manifest.clone();
        unknown["permissions"]
            .as_array_mut()
            .expect("permissions")
            .push("agents.unknown".into());
        assert!(lithe_plugin_manifest::validate_manifest_value(unknown).is_err());
        // 这个 Core 版本认得模型与供应商的声明：不认识的修改会被拒。
        let mut unknown = manifest.clone();
        unknown["agents"][0]["configuration"]["providers"]["operations"]
            .as_array_mut()
            .expect("operations")
            .push("renameProvider".into());
        assert!(lithe_plugin_manifest::validate_manifest_value(unknown).is_err());
        assert_eq!(manifest["agents"][0]["id"], launch::AGENT);
        assert_eq!(manifest["agents"][0]["tool"], launch::TOOL);
        // `claude --resume <session-id>` continues a recorded session in the
        // terminal; Core refuses resume arguments that do not name the session.
        assert_eq!(
            manifest["agents"][0]["terminal"]["resumeArguments"],
            json!(["--resume", "${sessionID}"])
        );
        let mut unnamed = manifest.clone();
        unnamed["agents"][0]["terminal"]["resumeArguments"] = json!(["--resume"]);
        assert!(lithe_plugin_manifest::validate_manifest_value(unnamed).is_err());
        assert_eq!(
            manifest["agents"][0]["sessionSources"][0]["id"],
            records::SOURCE
        );
        assert_eq!(manifest["agents"][0]["sessionSources"][0]["scan"], SCAN);
        assert_eq!(manifest["agents"][0]["sessionSources"][0]["read"], READ);
        // The library reads and edits the two files the backend names, and
        // shows the agent's icon from the package.
        let library = &manifest["agents"][0]["configuration"];
        let files: Vec<&str> = library["files"]
            .as_array()
            .expect("files")
            .iter()
            .map(|file| file["id"].as_str().expect("file ID"))
            .collect();
        assert_eq!(files, [configuration::STATE, configuration::SETTINGS]);
        assert_eq!(library["read"], configuration::READ);
        assert_eq!(library["edit"], configuration::EDIT);
        assert_eq!(library["providers"]["read"], providers::READ);
        assert_eq!(library["providers"]["edit"], providers::EDIT);
        assert_eq!(
            library["providers"]["operations"],
            json!(providers::OPERATIONS)
        );
        assert_eq!(library["providers"]["probe"], probe::FUNCTION);
        assert_eq!(library["providers"]["probes"], json!(probe::PROBES));
        // 资源库的通用 Hook 事件都写成 Claude Code 运行的事件（read 的 hookEvents），
        // 不然 Core 写入时以 unsupportedEvent 拒绝；Core 不认识的通用事件过不了校验。
        let events = library["hooks"]["events"].as_object().expect("hook events");
        assert_eq!(events.len(), 5);
        for (portable, declared) in events {
            let event = declared["event"].as_str().expect("event");
            assert!(
                configuration::EVENTS.contains(&event),
                "{portable} is written as {event}"
            );
        }
        let mut unknown = manifest.clone();
        unknown["agents"][0]["configuration"]["hooks"]["events"]["turn-ends"] =
            json!({"event": "Stop"});
        assert!(lithe_plugin_manifest::validate_manifest_value(unknown).is_err());
        // 资源库的 MCP 服务器：Claude Code 连 stdio、http、sse，保存环境变量和请求头的值
        // （read 报告值、edit 写入值），没有开关、禁用工具和超时，Core 不写这些给它。
        assert_eq!(
            library["mcpServers"],
            json!({"transports": ["stdio", "http", "sse"], "fields": ["environment", "headers"]})
        );
        let mut unknown = manifest.clone();
        unknown["agents"][0]["configuration"]["mcpServers"]["fields"]
            .as_array_mut()
            .expect("server fields")
            .push("secrets".into());
        assert!(lithe_plugin_manifest::validate_manifest_value(unknown).is_err());
        // 资源库的子代理、命令和规则：目录在 Claude Code 的配置目录下，每个文档一个 .md，
        // 声明的字段就是 documents.rs 读写的 front matter 字段；规则不能带 Core 不认识的字段。
        for (category, dir, fields) in [
            (
                "subagents",
                "agents",
                json!(["model", "effort", "tools", "skills", "mcpServers"]),
            ),
            ("commands", "commands", json!(["argumentHint", "model"])),
            ("rules", "rules", json!(["paths"])),
        ] {
            assert_eq!(
                library[category],
                json!({
                    "roots": [format!("${{env:CLAUDE_CONFIG_DIR}}/{dir}"), format!("${{userHome}}/.claude/{dir}")],
                    "extension": "md",
                    "fields": fields,
                }),
                "{category}"
            );
            assert!(documents::Kind::of(category).is_some());
        }
        let mut unknown = manifest.clone();
        unknown["agents"][0]["configuration"]["rules"]["fields"] = json!(["tools"]);
        assert!(lithe_plugin_manifest::validate_manifest_value(unknown).is_err());
        let icon = manifest["agents"][0]["icon"]["path"]
            .as_str()
            .expect("icon");
        let package = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../io.github.lithe-idea.claude-code"
        );
        assert!(std::path::Path::new(package).join(icon).is_file(), "{icon}");
        // The installer provides the command of the agent's tool, and the
        // npm package's entry, where an installed `claude` links, is a
        // layout of that tool: a CLI installed below a prefix resolves to it.
        let tool = manifest["toolDefinitions"]
            .as_array()
            .expect("tool definitions")
            .iter()
            .find(|definition| definition["id"] == launch::TOOL)
            .expect("the agent's tool");
        let installer = &manifest["commandInstallers"][0];
        assert_eq!(installer["commands"], tool["commands"]);
        assert_eq!(installer["targets"]["managed"]["commandDirectory"], "bin");
        assert!(tool["executableLayouts"]
            .as_array()
            .expect("layouts")
            .iter()
            .any(|layout| layout["path"]
                == "lib/node_modules/@anthropic-ai/claude-code/bin/claude.exe"));
        // The newest version is looked up by the function the backend
        // serves, and the install page is one Core takes.
        let agent = &manifest["agents"][0];
        assert_eq!(agent["latestVersion"]["function"], latest_version::FUNCTION);
        assert!(lithe_plugin_agents::is_page_url(
            agent["install"]["url"].as_str().expect("install page")
        ));
        // This Core knows the function and the install page: a page that is
        // not HTTPS and a function ID that is not one are refused.
        let mut insecure = manifest.clone();
        insecure["agents"][0]["install"]["url"] = json!("http://code.claude.com/docs/en/setup");
        assert!(lithe_plugin_manifest::validate_manifest_value(insecure).is_err());
        let mut unnamed = manifest.clone();
        unnamed["agents"][0]["latestVersion"]["function"] = json!("Latest Version");
        assert!(lithe_plugin_manifest::validate_manifest_value(unnamed).is_err());
        // The usage features Lithe offers for the agent: the user may price the agent's models and set alerts on the rate-limit windows
        // its sessions report. This Core knows the
        // declaration: one that names no feature is refused.
        assert_eq!(
            manifest["agents"][0]["usage"],
            json!({ "customPrices": true, "rateLimitAlerts": true })
        );
        let mut empty = manifest.clone();
        empty["agents"][0]["usage"] = json!({});
        assert!(lithe_plugin_manifest::validate_manifest_value(empty).is_err());
        if let Err(rejection) = lithe_plugin_manifest::validate_manifest_value(manifest) {
            panic!("{rejection:?}");
        }
    }

    const WAIT: Duration = Duration::from_secs(10);

    /// Core's side of one backend session over in-process pipes. Every wait
    /// is bounded, so a broken session fails instead of hanging.
    struct Core {
        input: io::PipeWriter,
        frames: mpsc::Receiver<Value>,
        /// Lines written to the CLI, in order.
        written: Vec<String>,
        /// Events reported to Core, in order.
        events: Vec<Value>,
        next_id: i64,
    }

    fn read_frame(reader: &mut impl BufRead) -> Option<Value> {
        let mut length = None;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).ok()? == 0 {
                return None;
            }
            let line = line.trim_end();
            if line.is_empty() {
                break;
            }
            if let Some(value) = line.strip_prefix("Content-Length: ") {
                length = value.parse().ok();
            }
        }
        let mut body = vec![0; length?];
        reader.read_exact(&mut body).ok()?;
        serde_json::from_slice(&body).ok()
    }

    impl Core {
        fn start() -> Self {
            let backend = backend().expect("registered");
            let (backend_input, input) = io::pipe().expect("input pipe");
            let (output, backend_output) = io::pipe().expect("output pipe");
            thread::spawn(move || backend.serve(backend_input, backend_output));
            let (sender, frames) = mpsc::channel();
            thread::spawn(move || {
                let mut reader = BufReader::new(output);
                while let Some(frame) = read_frame(&mut reader) {
                    if sender.send(frame).is_err() {
                        return;
                    }
                }
            });
            let mut core = Self {
                input,
                frames,
                written: Vec::new(),
                events: Vec::new(),
                next_id: 1,
            };
            let capabilities = json!({ "experimental": {
                "litheFunctions": { "versions": [0] },
                "litheLogging": { "versions": [0] }
            }});
            core.send(json!({ "jsonrpc": "2.0", "id": 0, "method": "initialize",
                "params": { "rootUri": "file:///tmp/state/", "capabilities": capabilities } }));
            core.until(|frame, _| frame["id"] == 0 && frame.get("method").is_none());
            core
        }

        fn send(&mut self, message: Value) {
            let body = message.to_string();
            write!(self.input, "Content-Length: {}\r\n\r\n{body}", body.len())
                .expect("write to the backend");
        }

        fn notify(&mut self, method: &str, params: Value) {
            self.send(json!({ "jsonrpc": "2.0", "method": method, "params": params }));
        }

        /// What Core answers each host request.
        fn host_answer(&mut self, method: &str, params: &Value) -> Value {
            match method {
                "lithe/host/agents/write" => {
                    assert_eq!(params["session"], "agent-1");
                    for line in params["lines"].as_array().expect("lines") {
                        self.written
                            .push(line.as_str().expect("a line").to_string());
                    }
                    json!({})
                }
                "lithe/host/agents/report" => {
                    assert_eq!(params["session"], "agent-1");
                    self.events
                        .extend(params["events"].as_array().expect("events").iter().cloned());
                    json!({})
                }
                other => panic!("unexpected host request {other}"),
            }
        }

        /// Answers host requests until `done` accepts a frame, which it returns.
        fn until(&mut self, mut done: impl FnMut(&Value, &Self) -> bool) -> Value {
            loop {
                let frame = self
                    .frames
                    .recv_timeout(WAIT)
                    .expect("a frame from the backend in time");
                if let (Some(method), Some(id)) = (frame["method"].as_str(), frame.get("id")) {
                    let id = id.clone();
                    let method = method.to_string();
                    let result = self.host_answer(&method, &frame["params"]);
                    self.send(json!({ "jsonrpc": "2.0", "id": id, "result": result }));
                }
                if done(&frame, self) {
                    return frame;
                }
            }
        }

        fn call(&mut self, function: &str, params: Value) -> Value {
            let id = self.next_id;
            self.next_id += 1;
            self.send(
                json!({ "jsonrpc": "2.0", "id": id, "method": "lithe/function/invoke",
                "params": { "functionID": function, "operationID": format!("op-{id}"),
                    "params": params, "context": { "contextID": "w1", "generation": 1 } } }),
            );
            self.until(|frame, _| frame["id"] == id && frame.get("method").is_none())
        }

        fn event(&self, kind: &str) -> Option<&Value> {
            self.events.iter().find(|event| event["kind"] == kind)
        }

        fn last_event(&self, kind: &str) -> Option<&Value> {
            self.events.iter().rev().find(|event| event["kind"] == kind)
        }

        /// The CLI writes `lines`.
        fn output(&mut self, lines: &[Value]) {
            self.notify(
                "lithe/host/agents/didOutput",
                json!({ "session": "agent-1",
                    "lines": lines.iter().map(Value::to_string).collect::<Vec<_>>() }),
            );
        }

        /// The `index`th line written to the CLI.
        fn line(&self, index: usize) -> Value {
            serde_json::from_str(&self.written[index]).expect("JSON")
        }
    }

    #[test]
    fn launch_answers_the_tool_and_refuses_other_agents() {
        let mut core = Core::start();
        let answer = core.call(
            "claude.launch",
            json!({ "agentID": "claude", "cwd": "/w", "resume": "0b5a-41" }),
        );
        let arguments = answer["result"]["arguments"].as_array().expect("arguments");
        assert_eq!(answer["result"]["executable"]["tool"], launch::TOOL);
        assert!(arguments.ends_with(&[json!("--resume"), json!("0b5a-41")]));
        let refused = core.call("claude.launch", json!({ "agentID": "codex", "cwd": "/w" }));
        assert_eq!(
            refused["error"]["data"]["code"],
            "claude.launch.unknownAgent"
        );

        let refused = core.call(
            configuration::READ,
            json!({ "agentID": "codex", "files": [] }),
        );
        assert_eq!(
            refused["error"]["data"]["code"],
            "claude.configuration.unknownAgent"
        );

        // So does the latest-version function, before it reaches the network.
        let refused = core.call(
            latest_version::FUNCTION,
            json!({ "agentID": "codex", "timeoutMilliseconds": 20000,
                "maximumResponseBytes": 1048576 }),
        );
        assert_eq!(
            refused["error"]["data"]["code"],
            "claude.latestVersion.unknownAgent"
        );
    }

    /// One native session end to end: Core starts it, the backend opens the
    /// CLI's control channel, a prompt becomes a user line, the CLI's
    /// answer becomes events, a permission round-trips, and the effort the
    /// user picks is sent and read back.
    #[test]
    fn native_composer_selection_reaches_claude_with_file_attachments() {
        let mut core = Core::start();
        core.notify(
            "lithe/host/agents/didStart",
            json!({ "session": "agent-1", "agentID": "claude",
            "cwd": "/w", "composerItems": true }),
        );
        core.until(|_, core| !core.written.is_empty());
        core.notify(
            "lithe/host/agents/didOutput",
            json!({ "session": "agent-1", "lines": [
            json!({ "type": "system", "subtype": "init", "session_id": "s1",
                "slash_commands": ["review"], "skills": ["review"], "mcp_servers": [
                    { "name": "docs", "status": "connected" }
                ] }).to_string()
        ] }),
        );
        core.until(|_, core| core.event("composerItems").is_some());
        core.notify("lithe/host/agents/didPrompt", json!({ "session": "agent-1", "turn": 1,
            "text": "$review inspect $docs", "references": [
                { "kind": "skill", "id": "review", "name": "review" },
                { "kind": "mcp", "id": "docs", "name": "docs" }
            ], "attachments": [
                { "type": "file", "path": "/w/notes.md", "name": "notes.md", "uri": "file:///w/notes.md" }
            ] }));
        core.until(|_, core| core.written.len() >= 2);
        let prompt: Value = serde_json::from_str(&core.written[1]).unwrap();
        assert_eq!(
            prompt["message"]["content"][0]["text"],
            "/review inspect [MCP server: docs]\n\n[@notes.md](file:///w/notes.md)"
        );
        core.notify(
            "lithe/host/agents/didExit",
            json!({ "session": "agent-1", "exitCode": 0 }),
        );
    }

    #[test]
    fn a_native_session_translates_both_ways() {
        let mut core = Core::start();
        core.notify(
            "lithe/host/agents/didStart",
            json!({ "session": "agent-1", "agentID": "claude", "cwd": "/w" }),
        );
        core.until(|_, core| !core.written.is_empty());
        let initialize: Value = serde_json::from_str(&core.written[0]).expect("JSON");
        assert_eq!(initialize["type"], "control_request");
        assert_eq!(initialize["request"]["subtype"], "initialize");

        core.notify(
            "lithe/host/agents/didPrompt",
            json!({ "session": "agent-1", "turn": 1, "text": "list files" }),
        );
        core.until(|_, core| core.written.len() >= 2);
        let prompt: Value = serde_json::from_str(&core.written[1]).expect("JSON");
        assert_eq!(prompt["type"], "user");
        assert_eq!(prompt["message"]["content"][0]["text"], "list files");

        let lines = [
            json!({ "type": "system", "subtype": "init", "session_id": "0b5a-41",
                "model": "claude-opus-5-5", "claude_code_version": "2.1.0" }),
            json!({ "type": "control_request", "request_id": "r1", "request": {
                "subtype": "can_use_tool", "tool_name": "Bash",
                "input": { "command": "ls" }, "tool_use_id": "t1" } }),
        ];
        core.notify(
            "lithe/host/agents/didOutput",
            json!({ "session": "agent-1",
                "lines": lines.iter().map(Value::to_string).collect::<Vec<_>>() }),
        );
        core.until(|_, core| core.event("permissionRequested").is_some());
        assert_eq!(
            core.event("session").expect("session")["agentSessionID"],
            "0b5a-41"
        );
        let asked = core.event("permissionRequested").expect("asked").clone();
        assert_eq!(asked["turn"], 1);

        core.notify(
            "lithe/host/agents/didDecidePermission",
            json!({ "session": "agent-1", "turn": 1,
                "permission": asked["permission"], "option": "allow" }),
        );
        core.until(|_, core| core.written.len() >= 3);
        let answer: Value = serde_json::from_str(&core.written[2]).expect("JSON");
        assert_eq!(answer["type"], "control_response");
        assert_eq!(answer["response"]["request_id"], "r1");
        assert_eq!(answer["response"]["response"]["behavior"], "allow");

        let result = json!({ "type": "result", "subtype": "success", "is_error": false,
            "session_id": "0b5a-41", "total_cost_usd": 0.01,
            "usage": { "input_tokens": 3, "output_tokens": 4 } });
        core.notify(
            "lithe/host/agents/didOutput",
            json!({ "session": "agent-1", "lines": [result.to_string()] }),
        );
        core.until(|_, core| core.event("turnEnded").is_some());
        assert_eq!(
            core.event("turnEnded").expect("ended")["reason"],
            "completed"
        );
        assert_eq!(core.event("usage").expect("usage")["tokens"]["output"], 4);

        // initialize's answer lists the models; get_settings the ones in force.
        core.output(&[json!({ "type": "control_response", "response": {
            "subtype": "success", "request_id": "lithe-1", "response": {
                "current_permission_mode": "default",
                "models": [{ "value": "default", "displayName": "Default",
                    "resolvedModel": "claude-opus-5-5", "supportsEffort": true,
                    "supportedEffortLevels": ["low", "medium", "high"] }] } } })]);
        core.until(|_, core| core.written.len() >= 4);
        let read = core.line(3);
        assert_eq!(read["request"]["subtype"], "get_settings");
        core.output(&[json!({ "type": "control_response", "response": {
            "subtype": "success", "request_id": read["request_id"], "response": {
                "applied": { "model": "claude-opus-5-5", "effort": "medium" } } } })]);
        core.until(|_, core| {
            core.last_event("configOptions")
                .is_some_and(|event| event["configOptions"][1]["currentValue"] == "medium")
        });

        core.notify(
            "lithe/host/agents/didSetConfigOption",
            json!({ "session": "agent-1", "option": "effort", "value": "high" }),
        );
        core.until(|_, core| core.written.len() >= 5);
        let set = core.line(4);
        assert_eq!(set["request"]["settings"]["effortLevel"], "high");
        core.output(&[json!({ "type": "control_response", "response": {
            "subtype": "success", "request_id": set["request_id"], "response": {} } })]);
        core.until(|_, core| core.written.len() >= 6);
        let read = core.line(5);
        assert_eq!(read["request"]["subtype"], "get_settings");
        core.output(&[json!({ "type": "control_response", "response": {
            "subtype": "success", "request_id": read["request_id"], "response": {
                "applied": { "model": "claude-opus-5-5", "effort": "high" } } } })]);
        core.until(|_, core| {
            core.last_event("configOptions")
                .is_some_and(|event| event["configOptions"][1]["currentValue"] == "high")
        });

        core.notify(
            "lithe/host/agents/didExit",
            json!({ "session": "agent-1", "exitCode": 0 }),
        );
    }

    /// A prompt's images become image blocks before the text and its file
    /// links are named in the text; an image that is gone fails its turn.
    #[test]
    fn a_prompt_sends_images_as_blocks_and_names_file_links() {
        let dir = std::env::temp_dir().join(format!("lithe-claude-prompt-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("scratch");
        let image = dir.join("shot.png");
        let mut png = Vec::new();
        ::image::DynamicImage::ImageRgb8(::image::RgbImage::new(2, 2))
            .write_to(&mut io::Cursor::new(&mut png), ::image::ImageFormat::Png)
            .expect("encode");
        std::fs::write(&image, &png).expect("image");
        let image = image.to_str().expect("path");

        let mut core = Core::start();
        core.notify(
            "lithe/host/agents/didStart",
            json!({ "session": "agent-1", "agentID": "claude", "cwd": "/w" }),
        );
        core.until(|_, core| !core.written.is_empty());
        core.notify(
            "lithe/host/agents/didPrompt",
            json!({ "session": "agent-1", "turn": 1, "text": "compare these",
                "attachments": [
                    { "type": "image", "path": image, "name": "shot.png",
                        "uri": format!("file://{image}"), "mimeType": "image/png" },
                    { "type": "file", "path": "/w/src", "name": "src",
                        "uri": "file:///w/src/" },
                ] }),
        );
        core.until(|_, core| core.written.len() >= 2);
        let content = &core.line(1)["message"]["content"];
        assert_eq!(content[0]["type"], "image");
        assert_eq!(content[0]["source"]["media_type"], "image/png");
        assert_eq!(
            content[0]["source"]["data"],
            base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &png)
        );
        assert_eq!(
            content[1]["text"],
            "compare these\n\n[@src](file:///w/src/)"
        );

        core.output(&[
            json!({ "type": "result", "subtype": "success", "is_error": false,
            "session_id": "0b5a-41", "usage": { "input_tokens": 1, "output_tokens": 1 } }),
        ]);
        core.until(|_, core| core.event("turnEnded").is_some());
        std::fs::remove_dir_all(&dir).expect("cleanup");
        core.notify(
            "lithe/host/agents/didPrompt",
            json!({ "session": "agent-1", "turn": 2, "text": "",
                "attachments": [{ "type": "image", "path": image, "name": "shot.png",
                    "uri": format!("file://{image}"), "mimeType": "image/png" }] }),
        );
        core.until(|_, core| {
            core.last_event("turnEnded")
                .is_some_and(|event| event["turn"] == 2)
        });
        let ended = core.last_event("turnEnded").expect("ended");
        assert_eq!(ended["reason"], "failed");
        assert_eq!(core.written.len(), 2);

        core.notify(
            "lithe/host/agents/didExit",
            json!({ "session": "agent-1", "exitCode": 0 }),
        );
    }
}
