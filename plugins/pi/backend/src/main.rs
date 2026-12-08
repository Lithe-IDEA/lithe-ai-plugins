//! Pi backend: native sessions over the CLI's RPC mode, Pi's session files
//! as Lithe usage records, and the MCP servers Pi is configured with, for
//! Lithe's agent library.
//!
//! Core starts and stops `pi --mode rpc`; this backend gives its command
//! line, translates each line it writes into session events, and turns the
//! user's prompts, dialogs and setting picks back into lines for it. The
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
mod jsonc;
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

use lithe_plugin_sdk::{Backend, Context, SdkError};

use crate::session::PiSession;

/// Logs how many items the library cannot show, never which.
fn note(context: &Context, code: &str, count: u64) {
    if count > 0 {
        // A diagnostic that cannot be sent has nowhere else to go.
        let _ = context
            .diagnostics()
            .degraded(configuration::READ, code, Some(count));
    }
}

fn backend() -> Result<Backend, SdkError> {
    let mut backend = Backend::new("pi").version(env!("CARGO_PKG_VERSION"));
    let diagnostics = backend.handle().diagnostics();
    backend
        .function("pi.launch", |params, _| launch::launch(&params))?
        .function(records::SCAN, |params, _| records::scan(&params))?
        .function(records::READ, |params, _| records::read(&params))?
        // Core scans every changed session file and reads titles for every
        // list it shows; failures and degradations are still logged.
        .suppress_success_diagnostics(records::SCAN)?
        .suppress_success_diagnostics(records::READ)?
        .function(configuration::READ, |params, context| {
            let snapshot = configuration::read(&params)?;
            note(
                context,
                "configuration.unreadableFiles",
                snapshot.unreadable,
            );
            note(context, "configuration.skippedServers", snapshot.skipped);
            Ok(snapshot.answer)
        })?
        .function(configuration::EDIT, |params, _| {
            configuration::edit(&params)
        })?
        .function(providers::READ, |params, _| providers::read(&params))?
        .function(providers::EDIT, |params, _| providers::edit(&params))?
        // Core calls it only when the user asks to list models or test a
        // provider; nothing of the request or the answer is logged.
        .function(probe::FUNCTION, |params, context| {
            context.check_cancelled()?;
            probe::probe(&params, &|name| std::env::var(name).ok())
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
            PiSession::start(start, handle, diagnostics.clone())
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
            "/../io.github.lithe-idea.pi/plugin.json"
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
        let agent = &manifest["agents"][0];
        assert_eq!(agent["id"], launch::AGENT);
        assert_eq!(agent["tool"], launch::TOOL);
        assert_eq!(agent["native"]["function"], "pi.launch");
        assert_eq!(
            agent["native"]["imageTypes"].as_array().map(Vec::len),
            Some(4)
        );
        // `pi --session <id>` opens a recorded session in the terminal (Pi
        // 1.8.0 `--help`: "Open a session by file path or full/partial ID");
        // Core refuses resume arguments that do not name the session.
        assert_eq!(
            agent["terminal"]["resumeArguments"],
            json!(["--session", "${sessionID}"])
        );
        let mut unnamed = manifest.clone();
        unnamed["agents"][0]["terminal"]["resumeArguments"] = json!(["--session"]);
        assert!(lithe_plugin_manifest::validate_manifest_value(unnamed).is_err());
        // The newest version is looked up by the function the backend
        // serves, and the install page is one Core takes.
        assert_eq!(agent["latestVersion"]["function"], latest_version::FUNCTION);
        assert!(lithe_plugin_agents::is_page_url(
            agent["install"]["url"].as_str().expect("install page")
        ));
        // This Core knows the function and the install page: a page that is
        // not HTTPS and a function ID that is not one are refused.
        let mut insecure = manifest.clone();
        insecure["agents"][0]["install"]["url"] = json!("http://pi.dev");
        assert!(lithe_plugin_manifest::validate_manifest_value(insecure).is_err());
        let mut unnamed = manifest.clone();
        unnamed["agents"][0]["latestVersion"]["function"] = json!("Latest Version");
        assert!(lithe_plugin_manifest::validate_manifest_value(unnamed).is_err());
        let sources = agent["sessionSources"].as_array().expect("sources");
        assert_eq!(sources.len(), records::SOURCES.len());
        for (source, id) in sources.iter().zip(records::SOURCES) {
            assert_eq!(source["id"], *id);
            assert_eq!(source["scan"], records::SCAN);
            assert_eq!(source["read"], records::READ);
        }
        let library = &agent["configuration"];
        let files: Vec<&str> = library["files"]
            .as_array()
            .expect("files")
            .iter()
            .map(|file| file["id"].as_str().expect("file ID"))
            .collect();
        assert_eq!(files, ["mcp", "models", "settings"]);
        assert_eq!(library["read"], configuration::READ);
        assert_eq!(library["edit"], configuration::EDIT);
        // 资源库的 MCP 服务器：Pi 连 stdio 和 streamable HTTP（拒绝 SSE），保存环境变量和请求头的值。
        assert_eq!(
            library["mcpServers"],
            json!({"transports": ["stdio", "http"], "fields": ["environment", "headers"]})
        );
        // 资源库的斜杠命令是 Pi 的提示模板（agent 目录下的 prompts/*.md），只保存 argument-hint；
        // Pi 没有子代理和规则，也没有给它启动的进程设变量的设置，所以不声明这几类。
        assert_eq!(
            library["commands"],
            json!({"roots": ["${env:PI_CODING_AGENT_DIR}/prompts", "${userHome}/.pi/agent/prompts"],
                   "extension": "md", "fields": ["argumentHint"]})
        );
        assert!(library.get("subagents").is_none() && library.get("rules").is_none());
        let providers = &agent["configuration"]["providers"];
        assert_eq!(providers["read"], providers::READ);
        assert_eq!(providers["edit"], providers::EDIT);
        let operations: Vec<&str> = providers["operations"]
            .as_array()
            .expect("operations")
            .iter()
            .map(|operation| operation.as_str().expect("operation"))
            .collect();
        assert_eq!(operations, providers::OPERATIONS);
        assert_eq!(providers["probe"], probe::FUNCTION);
        assert_eq!(providers["probes"], json!(probe::PROBES));
        let package = concat!(env!("CARGO_MANIFEST_DIR"), "/../io.github.lithe-idea.pi");
        for key in ["path", "darkPath"] {
            let file = agent["icon"][key].as_str().expect("icon file");
            assert!(std::path::Path::new(package).join(file).is_file(), "{file}");
        }
        let tool = manifest["toolDefinitions"]
            .as_array()
            .expect("tool definitions")
            .iter()
            .find(|definition| definition["id"] == launch::TOOL)
            .expect("the agent's tool");
        let installer = &manifest["commandInstallers"][0];
        assert_eq!(installer["commands"], tool["commands"]);
        assert!(installer["arguments"]
            .as_array()
            .is_some_and(|arguments| arguments
                .iter()
                .any(|argument| argument == "@earendil-works/pi-coding-agent")));
        // The usage features Lithe offers for the agent: the user may price the agent's models; Pi reports no rate limits. This Core knows the
        // declaration: one that names no feature is refused.
        assert_eq!(
            manifest["agents"][0]["usage"],
            json!({ "customPrices": true })
        );
        let mut empty = manifest.clone();
        empty["agents"][0]["usage"] = json!({});
        assert!(lithe_plugin_manifest::validate_manifest_value(empty).is_err());
        if let Err(rejection) = lithe_plugin_manifest::validate_manifest_value(manifest) {
            panic!("{rejection:?}");
        }
    }

    const WAIT: Duration = Duration::from_secs(10);
    const SESSION: &str = "01a22786-3119-737e-9fe8-5c7e35ab0732";

    /// Core's side of one backend session over in-process pipes. Every wait
    /// is bounded, so a broken session fails instead of hanging.
    struct Core {
        input: io::PipeWriter,
        frames: mpsc::Receiver<Value>,
        /// Lines written to Pi, in order.
        written: Vec<Value>,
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

        /// Pi writes `lines`.
        fn output(&mut self, lines: &[Value]) {
            let lines: Vec<String> = lines.iter().map(Value::to_string).collect();
            self.notify(
                "lithe/host/agents/didOutput",
                json!({ "session": "agent-1", "lines": lines }),
            );
        }

        /// What Core answers each host request.
        fn host_answer(&mut self, method: &str, params: &Value) -> Value {
            match method {
                "lithe/host/agents/write" => {
                    assert_eq!(params["session"], "agent-1");
                    for line in params["lines"].as_array().expect("lines") {
                        let line = line.as_str().expect("a line");
                        self.written
                            .push(serde_json::from_str(line).expect("a JSON line"));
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

        fn written_count(&mut self, count: usize) {
            self.until(|_, core| core.written.len() >= count);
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
    }

    fn options(core: &Core) -> Value {
        core.last_event("configOptions")
            .expect("config options")
            .clone()
    }

    #[test]
    fn launch_answers_the_tool_and_refuses_other_agents() {
        let mut core = Core::start();
        let answer = core.call(
            "pi.launch",
            json!({ "agentID": "pi", "cwd": "/w", "resume": SESSION }),
        );
        assert_eq!(answer["result"]["executable"]["tool"], launch::TOOL);
        assert_eq!(
            answer["result"]["arguments"],
            json!(["--mode", "rpc", "--session", SESSION])
        );
        let refused = core.call("pi.launch", json!({ "agentID": "codex", "cwd": "/w" }));
        assert_eq!(refused["error"]["data"]["code"], "pi.launch.unknownAgent");
        let refused = core.call(
            configuration::READ,
            json!({ "agentID": "codex", "files": [] }),
        );
        assert_eq!(
            refused["error"]["data"]["code"],
            "pi.configuration.unknownAgent"
        );

        // So does the latest-version function, before it reaches the network.
        let refused = core.call(
            latest_version::FUNCTION,
            json!({ "agentID": "codex", "timeoutMilliseconds": 20000,
                "maximumResponseBytes": 1048576 }),
        );
        assert_eq!(
            refused["error"]["data"]["code"],
            "pi.latestVersion.unknownAgent"
        );
    }

    /// One native session end to end: Core starts it, the backend asks for
    /// the state, models and thinking levels, a prompt streams text and a
    /// tool call, a confirm dialog round-trips as a permission, the turn
    /// settles, and a model pick is sent back.
    #[test]
    fn native_composer_selection_reaches_pi_prompt_and_steer() {
        let mut core = Core::start();
        core.notify(
            "lithe/host/agents/didStart",
            json!({ "session": "agent-1", "agentID": "pi",
            "cwd": "/w", "composerItems": true }),
        );
        core.written_count(4);
        assert_eq!(core.written[3]["type"], "get_commands");
        core.notify(
            "lithe/host/agents/didOutput",
            json!({ "session": "agent-1", "lines": [
            json!({ "type": "response", "command": "get_commands", "success": true, "data": {
                "commands": [{ "name": "skill:review", "source": "skill" }]
            } }).to_string()
        ] }),
        );
        core.until(|_, core| core.event("composerItems").is_some());
        let reference = json!({ "kind": "skill", "id": "skill:review", "name": "review" });
        core.notify("lithe/host/agents/didPrompt", json!({ "session": "agent-1", "turn": 1,
            "text": "$review inspect", "references": [reference.clone()], "attachments": [
                { "type": "file", "path": "/w/notes.md", "name": "notes.md", "uri": "file:///w/notes.md" }
            ] }));
        core.written_count(5);
        assert_eq!(
            core.written[4]["message"],
            "/skill:review inspect\n\n[@notes.md](file:///w/notes.md)"
        );
        core.notify("lithe/host/agents/didPrompt", json!({ "session": "agent-1", "turn": 1,
            "mode": "steer", "input": "input-1", "text": "$review again", "references": [reference] }));
        core.written_count(6);
        assert_eq!(core.written[5]["type"], "steer");
        assert_eq!(core.written[5]["message"], "/skill:review again");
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
            json!({ "session": "agent-1", "agentID": "pi", "cwd": "/w" }),
        );
        core.written_count(3);
        assert_eq!(
            core.written[0],
            json!({ "id": "state", "type": "get_state" })
        );
        assert_eq!(
            core.written[1],
            json!({ "id": "models", "type": "get_available_models" })
        );
        assert_eq!(
            core.written[2],
            json!({ "id": "levels", "type": "get_available_thinking_levels" })
        );

        core.output(&[json!({ "id": "state", "type": "response",
            "command": "get_state", "success": true,
            "data": { "sessionId": SESSION,
                "model": { "id": "m1", "provider": "p", "name": "Model One" },
                "thinkingLevel": "medium" } })]);
        core.until(|_, core| core.event("session").is_some());
        let session = core.event("session").expect("session");
        assert_eq!(session["agentSessionID"], SESSION);
        assert_eq!(session["model"], "m1");
        assert_eq!(session["effort"], "medium");

        core.output(&[json!({ "id": "models", "type": "response",
            "command": "get_available_models", "success": true,
            "data": { "models": [
                { "id": "m1", "provider": "p", "name": "Model One" },
                { "id": "m2", "provider": "p", "name": "Model Two" } ] } })]);
        core.until(|_, core| core.event("configOptions").is_some());
        core.output(&[json!({ "id": "levels", "type": "response",
            "command": "get_available_thinking_levels", "success": true,
            "data": { "levels": ["off", "medium", "high"] } })]);
        core.until(|_, core| {
            core.last_event("configOptions")
                .is_some_and(|event| event["configOptions"].as_array().map(Vec::len) == Some(2))
        });
        let offered = options(&core);
        assert_eq!(offered["configOptions"][0]["currentValue"], "p::m1");
        assert_eq!(offered["configOptions"][1]["currentValue"], "medium");

        core.notify(
            "lithe/host/agents/didPrompt",
            json!({ "session": "agent-1", "turn": 1, "text": "build it" }),
        );
        core.written_count(4);
        assert_eq!(
            core.written[3],
            json!({ "id": "prompt", "type": "prompt", "message": "build it" })
        );
        core.output(&[
            json!({ "id": "prompt", "type": "response", "command": "prompt",
                "success": true, "data": { "disposition": "started" } }),
            json!({ "type": "message_update", "assistantMessageEvent": {
                "type": "text_delta", "contentIndex": 0, "delta": "Working" } }),
            json!({ "type": "message_end", "message": { "role": "assistant",
                "content": [{ "type": "text", "text": "Working" }],
                "model": "m1", "provider": "p",
                "usage": { "input": 10, "output": 2, "cacheRead": 4, "cacheWrite": 0 },
                "stopReason": "stop" } }),
        ]);
        core.until(|_, core| {
            core.last_event("message")
                .is_some_and(|event| event["text"] == "Working")
        });
        core.output(&[
            json!({ "type": "tool_execution_start", "toolCallId": "call-1",
                "toolName": "bash", "args": { "command": "echo hi" } }),
            json!({ "type": "tool_execution_end", "toolCallId": "call-1",
                "toolName": "bash", "args": { "command": "echo hi" },
                "result": { "content": [{ "type": "text", "text": "hi\n" }] },
                "isError": false }),
            json!({ "type": "extension_ui_request", "id": "ui-1", "method": "confirm",
                "title": "Allow the command?", "message": "echo hi" }),
        ]);
        core.until(|_, core| core.event("permissionRequested").is_some());
        let asked = core
            .event("permissionRequested")
            .expect("permission")
            .clone();
        assert_eq!(asked["turn"], 1);
        assert_eq!(asked["title"], "Allow the command?");
        core.notify(
            "lithe/host/agents/didDecidePermission",
            json!({ "session": "agent-1", "turn": 1,
                "permission": asked["permission"], "option": "allow" }),
        );
        core.written_count(5);
        assert_eq!(
            core.written[4],
            json!({ "type": "extension_ui_response", "id": "ui-1", "confirmed": true })
        );
        let tool = core.last_event("toolCall").expect("tool call").clone();
        assert_eq!(tool["toolKind"], "execute");
        assert_eq!(tool["status"], "completed");
        assert_eq!(tool["output"], "hi\n");

        core.output(&[json!({ "type": "agent_settled", "aborted": false })]);
        core.until(|_, core| core.event("turnEnded").is_some());
        assert_eq!(
            core.event("turnEnded").expect("ended")["reason"],
            "completed"
        );
        let usage = core.event("usage").expect("usage");
        assert_eq!(usage["tokens"]["input"], 10);
        assert_eq!(usage["tokens"]["cacheRead"], 4);

        // A model pick is a set_model request; its answer reports the pick.
        core.notify(
            "lithe/host/agents/didSetConfigOption",
            json!({ "session": "agent-1", "option": "model", "value": "p::m2" }),
        );
        core.written_count(6);
        assert_eq!(
            core.written[5],
            json!({ "id": "set-model", "type": "set_model", "provider": "p", "modelId": "m2" })
        );
        core.output(&[
            json!({ "id": "set-model", "type": "response", "command": "set_model",
            "success": true, "data": { "id": "m2", "provider": "p", "name": "Model Two" } }),
        ]);
        core.until(|_, core| {
            core.last_event("configOptions")
                .is_some_and(|event| event["configOptions"][0]["currentValue"] == "p::m2")
        });

        core.notify(
            "lithe/host/agents/didExit",
            json!({ "session": "agent-1", "exitCode": 0 }),
        );
    }
}
