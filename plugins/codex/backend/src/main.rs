//! Codex backend: native sessions over the CLI's app-server protocol,
//! Codex's session files as Lithe usage records, and what Codex is
//! configured with, for Lithe's agent library.
//!
//! Core starts and stops `codex app-server`; this backend gives its command
//! line, translates each line it writes into session events, and turns the
//! user's prompts and approval answers back into lines for it. The backend
//! keeps nothing on disk: the scan state of the session files is Core's to
//! store.

// The SDK's handler and host-request signatures return its `FunctionError`
// and `SdkError` by value; their size is the SDK's to choose.
#![allow(clippy::result_large_err)]

#[path = "../../../../shared/agent_adapter.rs"]
mod agent_adapter;
mod composer;
mod configuration;
#[cfg(test)]
mod core_cache;
mod documents;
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

use crate::session::CodexSession;

const SCAN: &str = "codex.sessions.scan";
const READ: &str = "codex.sessions.read";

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
    let mut backend = Backend::new("codex").version(env!("CARGO_PKG_VERSION"));
    let diagnostics = backend.handle().diagnostics();
    backend
        .function("codex.launch", |params, _| launch::launch(&params))?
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
        .function(providers::READ, |params, _| {
            providers::read(&params, &configuration::Places::of_this_user())
        })?
        .function(providers::EDIT, |params, _| {
            providers::edit(&params, &configuration::Places::of_this_user())
        })?
        // Core calls it only when the user asks to list models or test a
        // provider; nothing of the request or the answer is logged.
        .function(probe::FUNCTION, |params, context| {
            context.check_cancelled()?;
            probe::probe(&params, &|name| std::env::var(name).ok())
        })?
        // Core asks at most every six hours, or when the user checks.
        .function(latest_version::FUNCTION, |params, context| {
            context.check_cancelled()?;
            latest_version::latest_version(
                &params,
                &|name| std::env::var(name).ok(),
                &latest_version::Places::published(),
            )
        })?
        .on_agent_sessions(move |start, handle| {
            CodexSession::start(start, handle, diagnostics.clone())
        });
    Ok(backend)
}

fn main() {
    std::process::exit(agent_adapter::over_channels("codex", backend).listen())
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
            "/../io.github.lithe-idea.codex/plugin.json"
        );
        let package: Value =
            serde_json::from_str(&std::fs::read_to_string(path).expect("plugin.json"))
                .expect("JSON");
        if let Err(rejection) = lithe_plugin_manifest::validate_manifest_value(package.clone()) {
            panic!("{rejection:?}");
        }
        let manifest = agent_adapter::agents_manifest(&package);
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
        let agent = &manifest["agents"][0];
        assert_eq!(agent["id"], launch::AGENT);
        assert_eq!(agent["tool"], launch::TOOL);
        assert_eq!(agent["native"]["function"], "codex.launch");
        // `codex resume <SESSION_ID>` continues a recorded session in the
        // terminal; Core refuses resume arguments that do not name the session.
        assert_eq!(
            agent["terminal"]["resumeArguments"],
            json!(["resume", "${sessionID}"])
        );
        let mut unnamed = manifest.clone();
        unnamed["agents"][0]["terminal"]["resumeArguments"] = json!(["resume"]);
        assert!(lithe_plugin_manifest::validate_manifest_value(unnamed).is_err());
        let sources = agent["sessionSources"].as_array().expect("sources");
        assert_eq!(sources.len(), records::SOURCES.len());
        for (source, id) in sources.iter().zip(records::SOURCES) {
            assert_eq!(source["id"], *id);
            assert_eq!(source["scan"], SCAN);
            assert_eq!(source["read"], READ);
        }
        // The library's files are the ones the backend parses, under the IDs
        // it answers for, and its functions are the ones it serves.
        let library = &agent["configuration"];
        let files: Vec<&str> = library["files"]
            .as_array()
            .expect("files")
            .iter()
            .map(|file| file["id"].as_str().expect("file ID"))
            .collect();
        assert_eq!(
            files,
            [
                configuration::CONFIG,
                configuration::HOOKS,
                configuration::CATALOG
            ]
        );
        assert_eq!(library["read"], configuration::READ);
        assert_eq!(library["edit"], configuration::EDIT);
        // 模型与供应商的函数和修改也是后端处理的那些。
        let providers = &library["providers"];
        assert_eq!(providers["read"], providers::READ);
        assert_eq!(providers["edit"], providers::EDIT);
        assert_eq!(
            providers["operations"],
            serde_json::json!(providers::OPERATIONS)
        );
        assert_eq!(providers["editsHeaders"], true);
        assert_eq!(providers["probe"], probe::FUNCTION);
        assert_eq!(providers["probes"], serde_json::json!(probe::PROBES));
        // 资源库的通用 Hook 事件都写成 Codex 运行的事件（read 的 hookEvents），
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
        // 资源库的 MCP 服务器：Codex 连 stdio 和 streamable HTTP（不连 SSE），保存变量和请求头的值、
        // 开关、禁用的工具和两种超时，read 都报告、edit 都写入。
        assert_eq!(
            library["mcpServers"],
            json!({"transports": ["stdio", "http"],
                   "fields": ["environment", "headers", "enabled", "disabledTools",
                              "startupTimeout", "callTimeout"]})
        );
        let mut unknown = manifest.clone();
        unknown["agents"][0]["configuration"]["mcpServers"]["transports"]
            .as_array_mut()
            .expect("server transports")
            .push("ws".into());
        assert!(lithe_plugin_manifest::validate_manifest_value(unknown).is_err());
        // 资源库的子代理是 Codex 的 agents/*.toml 角色文件，只保存模型和推理强度；
        // Codex 没有用户自己的斜杠命令，它的 rules 是命令策略，所以不声明这两类。
        assert_eq!(
            library["subagents"],
            json!({"roots": ["${env:CODEX_HOME}/agents", "${userHome}/.codex/agents"],
                   "extension": "toml", "fields": ["model", "effort"]})
        );
        assert!(library.get("commands").is_none() && library.get("rules").is_none());
        // The newest version is looked up by the function the backend
        // serves, and the install page is one Core takes.
        assert_eq!(agent["latestVersion"]["function"], latest_version::FUNCTION);
        assert!(lithe_plugin_agents::is_page_url(
            agent["install"]["url"].as_str().expect("install page")
        ));
        // This Core knows the function and the install page: a page that is
        // not HTTPS and a function ID that is not one are refused.
        let mut insecure = manifest.clone();
        insecure["agents"][0]["install"]["url"] = json!("http://github.com/openai/codex");
        assert!(lithe_plugin_manifest::validate_manifest_value(insecure).is_err());
        let mut unnamed = manifest.clone();
        unnamed["agents"][0]["latestVersion"]["function"] = json!("Latest Version");
        assert!(lithe_plugin_manifest::validate_manifest_value(unnamed).is_err());
        // The declaration carries the icons, since the module cannot read
        // the files of the package.
        let icon = &package["pluginExtensions"]["extensions"][0]["data"]["agents"][0]["icon"];
        let light = include_str!("../../io.github.lithe-idea.codex/icons/codex.svg");
        let dark = include_str!("../../io.github.lithe-idea.codex/icons/codex-dark.svg");
        assert_eq!(icon["svg"], light.trim());
        assert_eq!(icon["darkSvg"], dark.trim());
        // The npm package's entry, where an installed `codex` links, is a
        // layout of the agent's tool: a CLI installed below a prefix
        // resolves to it.
        let tool = manifest["toolDefinitions"]
            .as_array()
            .expect("tool definitions")
            .iter()
            .find(|definition| definition["id"] == launch::TOOL)
            .expect("the agent's tool");
        assert!(tool["executableLayouts"]
            .as_array()
            .expect("layouts")
            .iter()
            .any(|layout| layout["path"] == "lib/node_modules/@openai/codex/bin/codex.js"));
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
    const THREAD: &str = "019ac8f2-0000-7000-8000-000000000001";

    /// Core's side of one backend session over in-process pipes. Every wait
    /// is bounded, so a broken session fails instead of hanging.
    struct Core {
        input: io::PipeWriter,
        frames: mpsc::Receiver<Value>,
        /// Lines written to the app server, in order.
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

        /// The app server writes `lines`.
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

    #[test]
    fn launch_answers_the_tool_and_refuses_other_agents() {
        let mut core = Core::start();
        let answer = core.call(
            "codex.launch",
            json!({ "agentID": "codex", "cwd": "/w", "resume": THREAD }),
        );
        assert_eq!(answer["result"]["executable"]["tool"], launch::TOOL);
        assert_eq!(
            answer["result"]["arguments"],
            json!(["app-server", "--listen", "stdio://"])
        );
        let refused = core.call("codex.launch", json!({ "agentID": "claude", "cwd": "/w" }));
        assert_eq!(
            refused["error"]["data"]["code"],
            "codex.launch.unknownAgent"
        );

        // The configuration functions refuse another agent as well.
        let refused = core.call(
            configuration::READ,
            json!({ "agentID": "claude", "files": [] }),
        );
        assert_eq!(
            refused["error"]["data"]["code"],
            "codex.configuration.unknownAgent"
        );

        // So does the latest-version function, before it reaches the network.
        let refused = core.call(
            latest_version::FUNCTION,
            json!({ "agentID": "claude", "timeoutMilliseconds": 20000,
                "maximumResponseBytes": 1048576 }),
        );
        assert_eq!(
            refused["error"]["data"]["code"],
            "codex.latestVersion.unknownAgent"
        );
    }

    /// One native session end to end: Core starts it, the backend
    /// initializes the app server, opens a thread and lists the models and
    /// permissions profiles, a prompt becomes a turn, an approval
    /// round-trips, the completed turn ends it, and the effort and profile
    /// the user picks go with the next turn.
    #[test]
    fn native_composer_selection_reaches_codex_prompt_and_steer() {
        let mut core = Core::start();
        core.notify(
            "lithe/host/agents/didStart",
            json!({ "session": "agent-1",
            "agentID": "codex", "cwd": "/w", "composerItems": true }),
        );
        core.written_count(1);
        let initialize = core.written[0]["id"].clone();
        core.output(&[json!({ "id": initialize, "result": {} })]);
        core.written_count(5);
        let thread = core.written[2]["id"].clone();
        core.output(&[json!({ "id": thread, "result": { "thread": { "id": THREAD } } })]);
        core.written_count(7);
        assert_eq!(core.written[5]["method"], "skills/list");
        assert_eq!(core.written[6]["method"], "mcpServerStatus/list");
        let skills = core.written[5]["id"].clone();
        core.output(&[
            json!({ "id": skills, "result": { "data": [{ "cwd": "/w", "skills": [
            { "name": "review", "enabled": true, "path": "/skills/review/SKILL.md" }
        ] }] } }),
        ]);
        core.until(|_, core| core.event("composerItems").is_some());
        let reference =
            json!({ "kind": "skill", "id": "/skills/review/SKILL.md", "name": "review" });
        core.notify("lithe/host/agents/didPrompt", json!({ "session": "agent-1", "turn": 1,
            "text": "$review inspect", "references": [reference.clone()], "attachments": [
                { "type": "file", "path": "/w/notes.md", "name": "notes.md", "uri": "file:///w/notes.md" }
            ] }));
        core.written_count(8);
        let input = &core.written[7]["params"]["input"];
        assert_eq!(
            input[0]["text"],
            "$review inspect\n\n[@notes.md](file:///w/notes.md)"
        );
        assert_eq!(input[1]["type"], "skill");
        let prompt = core.written[7]["id"].clone();
        core.output(&[json!({ "id": prompt, "result": { "turn": { "id": "t1" } } })]);
        core.notify("lithe/host/agents/didPrompt", json!({ "session": "agent-1", "turn": 1,
            "mode": "steer", "input": "input-1", "text": "$review again", "references": [reference] }));
        core.written_count(9);
        assert_eq!(core.written[8]["method"], "turn/steer");
        assert_eq!(core.written[8]["params"]["input"][1]["type"], "skill");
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
            json!({ "session": "agent-1", "agentID": "codex", "cwd": "/w" }),
        );
        core.written_count(1);
        assert_eq!(core.written[0]["method"], "initialize");
        assert_eq!(core.written[0]["params"]["clientInfo"]["name"], "lithe");
        let id = core.written[0]["id"].clone();
        core.output(&[json!({ "id": id, "result": { "userAgent": "codex" } })]);
        core.written_count(5);
        assert_eq!(core.written[1], json!({ "method": "initialized" }));
        assert_eq!(core.written[2]["method"], "thread/start");
        assert_eq!(core.written[2]["params"]["cwd"], "/w");
        assert_eq!(core.written[3]["method"], "model/list");
        assert_eq!(core.written[4]["method"], "permissionProfile/list");
        assert_eq!(core.written[4]["params"]["cwd"], "/w");

        // A prompt before the thread is open waits for it.
        core.notify(
            "lithe/host/agents/didPrompt",
            json!({ "session": "agent-1", "turn": 1, "text": "build it" }),
        );
        let id = core.written[2]["id"].clone();
        core.output(&[json!({ "id": id, "result": {
            "thread": { "id": THREAD, "cliVersion": "0.172.0" }, "model": "gpt-5.5",
            "activePermissionProfile": { "id": ":workspace" }, "approvalsReviewer": "user" } })]);
        // The turn is written before the session is reported.
        core.until(|_, core| core.written.len() >= 6 && core.event("session").is_some());
        assert_eq!(core.written[5]["method"], "turn/start");
        assert_eq!(core.written[5]["params"]["input"][0]["text"], "build it");
        assert!(core.written[5]["params"].get("model").is_none());
        assert!(core.written[5]["params"].get("permissions").is_none());
        let session = core.event("session").expect("session").clone();
        assert_eq!(session["agentSessionID"], THREAD);
        assert_eq!(session["agentVersion"], "0.172.0");

        // The models and profiles arrive and are offered with the model's
        // efforts, the profiles named as Codex names them.
        let list = core.written[3]["id"].clone();
        core.output(&[json!({ "id": list, "result": { "data": [
            { "id": "gpt-5.5", "model": "gpt-5.5", "displayName": "GPT-5.5", "isDefault": true,
              "hidden": false, "defaultReasoningEffort": "medium",
              "supportedReasoningEfforts": [
                  { "reasoningEffort": "low", "description": "Fast" },
                  { "reasoningEffort": "medium", "description": "Balanced" },
                  { "reasoningEffort": "high", "description": "Thorough" }] }
        ], "nextCursor": null } })]);
        let profiles = core.written[4]["id"].clone();
        core.output(&[json!({ "id": profiles, "result": { "data": [
            { "id": ":read-only", "allowed": true },
            { "id": ":workspace", "allowed": true },
            { "id": ":danger-full-access", "allowed": true }
        ] } })]);
        core.until(|_, core| core.event("configOptions").is_some());
        let offered = core.event("configOptions").expect("settings").clone();
        assert_eq!(offered["configOptions"][0]["currentValue"], "gpt-5.5");
        assert_eq!(offered["configOptions"][1]["id"], "effort");
        assert_eq!(offered["configOptions"][1]["currentValue"], "medium");
        let mode = &offered["configOptions"][2];
        assert_eq!(mode["category"], "mode");
        assert_eq!(mode["currentValue"], ":workspace");
        assert_eq!(mode["options"][0]["name"], "Read Only");
        assert_eq!(mode["options"].as_array().map(Vec::len), Some(2));

        let id = core.written[5]["id"].clone();
        core.output(&[
            json!({ "id": id, "result": { "turn": { "id": "t1" } } }),
            json!({ "id": 7, "method": "item/commandExecution/requestApproval",
                "params": { "threadId": THREAD, "turnId": "t1", "itemId": "call_1",
                    "command": "make" } }),
        ]);
        core.until(|_, core| core.event("permissionRequested").is_some());
        let asked = core.event("permissionRequested").expect("asked").clone();
        assert_eq!(asked["turn"], 1);
        assert_eq!(asked["title"], "make");

        core.notify(
            "lithe/host/agents/didDecidePermission",
            json!({ "session": "agent-1", "turn": 1,
                "permission": asked["permission"], "option": "allow" }),
        );
        core.written_count(7);
        assert_eq!(
            core.written[6],
            json!({ "id": 7, "result": { "decision": "accept" } })
        );

        core.output(&[
            json!({ "method": "turn/completed", "params": { "threadId": THREAD,
            "turn": { "id": "t1", "status": "completed", "items": [] } } }),
        ]);
        core.until(|_, core| core.event("turnEnded").is_some());
        assert_eq!(
            core.event("turnEnded").expect("ended")["reason"],
            "completed"
        );

        // The user picks a higher effort and the read-only profile; they are
        // reported and sent with the next turn.
        core.notify(
            "lithe/host/agents/didSetConfigOption",
            json!({ "session": "agent-1", "option": "effort", "value": "high" }),
        );
        core.notify(
            "lithe/host/agents/didSetConfigOption",
            json!({ "session": "agent-1", "option": "permissions", "value": ":read-only" }),
        );
        core.until(|_, core| {
            core.last_event("configOptions").is_some_and(|event| {
                event["configOptions"][1]["currentValue"] == "high"
                    && event["configOptions"][2]["currentValue"] == ":read-only"
            })
        });
        // Attachments: an image goes by path, a file link is named in the text.
        core.notify(
            "lithe/host/agents/didPrompt",
            json!({ "session": "agent-1", "turn": 2, "text": "again",
                "attachments": [
                    { "type": "image", "path": "/w/shot.png", "name": "shot.png",
                        "uri": "file:///w/shot.png", "mimeType": "image/png" },
                    { "type": "file", "path": "/w/notes.md", "name": "notes.md",
                        "uri": "file:///w/notes.md" },
                ] }),
        );
        core.written_count(8);
        assert_eq!(core.written[7]["method"], "turn/start");
        assert_eq!(core.written[7]["params"]["effort"], "high");
        assert_eq!(core.written[7]["params"]["permissions"], ":read-only");
        assert_eq!(
            core.written[7]["params"]["input"],
            json!([
                { "type": "text", "text": "again\n\n[@notes.md](file:///w/notes.md)",
                    "text_elements": [] },
                { "type": "localImage", "path": "/w/shot.png" },
            ])
        );

        core.notify(
            "lithe/host/agents/didExit",
            json!({ "session": "agent-1", "exitCode": 0 }),
        );
    }
}
