//! Agent Hub backend: one tool window that shows every agent plugin's usage,
//! quotas, resources and model providers.
//!
//! Usage and quotas come from Core's `agents/usage`, which sums the session
//! records the user enabled. Resources and providers come from agent plugins
//! that export the `agentHub.*` functions; the hub calls each plugin through
//! Core and draws what they answer. The hub keeps nothing on disk.

// The SDK's handler and host-request signatures return its `FunctionError`
// and `SdkError` by value; their size is the SDK's to choose.
#![allow(clippy::result_large_err)]

mod format;
mod hub;
mod peers;
mod render;
mod usage;
mod words;

use std::sync::Arc;

use lithe_plugin_sdk::{Backend, SdkError};

use crate::hub::{Hub, VIEW};

fn backend() -> Result<Backend, SdkError> {
    let hub = Arc::new(Hub::default());
    let mut backend = Backend::new("agent-hub").version(env!("CARGO_PKG_VERSION"));
    backend
        .view(VIEW, move |event, context| hub.handle(event, context))?
        // The view answers every switch of a tab or range; its failures and
        // degradations are still logged.
        .suppress_success_diagnostics(VIEW)?;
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
            "/../io.github.lithe-idea.agent-hub/plugin.json"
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
        if let Err(rejection) = lithe_plugin_manifest::validate_manifest_value(manifest) {
            panic!("{rejection:?}");
        }
    }

    const WAIT: Duration = Duration::from_secs(10);
    const PEER: &str = "io.github.example.agent";

    /// Core's side of one backend session over in-process pipes. Every wait
    /// is bounded, so a broken session fails instead of hanging.
    struct Core {
        input: io::PipeWriter,
        frames: mpsc::Receiver<Value>,
        /// Host requests the backend sent, by method, in order.
        requests: Vec<Value>,
        refreshes: usize,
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
                requests: Vec::new(),
                refreshes: 0,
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

        /// What Core answers each host request.
        fn host_answer(&mut self, method: &str, params: &Value) -> Result<Value, Value> {
            match method {
                "lithe/host/agents/usage" => Ok(json!({
                    "sinceMs": params["sinceMs"], "untilMs": params["untilMs"],
                    "summaries": [{"key": {"kind": "day", "date": "2026-11-28"}, "calls": 7,
                        "failedCalls": 0, "tokens": {"input": 1200, "output": 300}}],
                    "rateLimits": []
                })),
                // A plugin exporting another version is never called.
                "lithe/host/functions/providers" => Ok(json!({ "providers": [
                    { "pluginID": PEER, "version": 1 },
                    { "pluginID": "io.github.example.newer", "version": 2 }
                ]})),
                "lithe/host/workspace/getFolders" => Ok(json!({ "folders": [
                    { "rootID": "root-a", "name": "app", "path": "/work/app" }
                ]})),
                "lithe/host/functions/invoke" => {
                    assert_eq!(params["pluginID"], PEER);
                    assert_eq!(params["params"], json!({}));
                    match params["functionID"].as_str() {
                        Some("agentHub.describe") => Ok(json!({ "value": { "agents": [
                            { "agentID": "example", "displayName": "Example Agent" }
                        ]}})),
                        Some("agentHub.resources") => Ok(json!({ "value": { "agents": [{
                            "agentID": "example",
                            "resources": [{ "category": "instructions", "name": "AGENTS.md",
                                "scope": "project", "location": { "kind": "workspace",
                                "rootIndex": 0, "rootName": "app", "path": "AGENTS.md" } }]
                        }]}})),
                        // One function failing marks the plugin as not answering.
                        _ => Err(json!({ "code": -32015, "message": "timed out",
                            "data": { "code": "plugin.host.timeout" } })),
                    }
                }
                "lithe/host/views/refresh" => {
                    self.refreshes += 1;
                    Ok(json!({}))
                }
                "lithe/host/editor/open" => Ok(json!({})),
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
                    self.requests.push(frame.clone());
                    let reply = match self.host_answer(&method, &frame["params"]) {
                        Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
                        Err(error) => json!({ "jsonrpc": "2.0", "id": id, "error": error }),
                    };
                    self.send(reply);
                }
                if done(&frame, self) {
                    return frame;
                }
            }
        }

        /// Sends a view event and returns the view result.
        fn event(&mut self, event: &str, extra: Value) -> Value {
            let id = self.next_id;
            self.next_id += 1;
            let mut params = json!({
                "event": event,
                "instance": "i1",
                "surface": { "toolWindowID": "io.github.lithe-idea.agent-hub.hub" },
                "language": "en",
                "settings": { "effective": {}, "draft": {} },
            });
            for (key, value) in extra.as_object().expect("extra fields") {
                params[key] = value.clone();
            }
            self.send(
                json!({ "jsonrpc": "2.0", "id": id, "method": "lithe/function/invoke",
                "params": { "functionID": VIEW, "operationID": format!("op-{id}"),
                    "params": params, "context": { "contextID": "w1", "generation": 1 } } }),
            );
            let answer = self.until(|frame, _| frame["id"] == id && frame.get("method").is_none());
            assert!(answer.get("error").is_none(), "{answer}");
            answer["result"].clone()
        }

        fn methods(&self) -> Vec<&str> {
            self.requests
                .iter()
                .filter_map(|request| request["method"].as_str())
                .collect()
        }
    }

    fn texts(nodes: &Value) -> String {
        nodes.to_string()
    }

    /// Opening the view answers at once with loading states; usage and the
    /// agent plugins are read in the background, after which the host is
    /// asked to refresh and the next draw shows them.
    #[test]
    fn the_view_loads_in_the_background_and_asks_for_a_refresh() {
        let mut core = Core::start();
        let first = core.event("open", json!({}));
        assert!(texts(&first["view"]).contains("Reading"), "{first}");

        core.until(|_, core| core.refreshes >= 2);
        let methods = core.methods();
        assert!(methods.contains(&"lithe/host/agents/usage"));
        assert_eq!(
            methods
                .iter()
                .filter(|method| **method == "lithe/host/functions/providers")
                .count(),
            3
        );
        // The refresh names the instance, in the context of the view.
        let refresh = core
            .requests
            .iter()
            .find(|request| request["method"] == "lithe/host/views/refresh")
            .expect("a refresh");
        assert_eq!(refresh["params"]["instance"], "i1");
        assert_eq!(refresh["params"]["context"]["contextID"], "w1");

        let usage = core.event("refresh", json!({}));
        assert!(texts(&usage["view"]).contains("2026-11-28"), "{usage}");

        let resources = core.event("change", json!({ "node": "tab", "value": "resources" }));
        let shown = texts(&resources["view"]);
        assert!(shown.contains("AGENTS.md"), "{shown}");
        // With one agent the tree does not repeat its name on every row.
        assert!(!shown.contains("Example Agent"), "{shown}");
        // The providers function timed out, so the plugin is named as not answering.
        assert!(shown.contains(PEER), "{shown}");
        assert!(!shown.contains("io.github.example.newer"), "{shown}");

        let opened = core.event("activate", json!({ "node": "resources", "item": "r-0" }));
        assert_eq!(opened, json!({}));
        let open = core
            .requests
            .iter()
            .find(|request| request["method"] == "lithe/host/editor/open")
            .expect("an open request");
        assert_eq!(
            open["params"]["resource"],
            json!({ "rootID": "root-a", "path": "AGENTS.md" })
        );

        // A category row opens nothing.
        let category = core.event(
            "activate",
            json!({ "node": "resources", "item": "c-instructions" }),
        );
        assert_eq!(category, json!({}));
        assert_eq!(core.event("close", json!({})), json!({}));
    }
}
