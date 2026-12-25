//! Core's side of the plugin's backend, in process: the test sends what Core
//! sends and answers what the backend asks its host.

use std::io::{self, BufRead, BufReader, Write};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use serde_json::{json, Value};

/// The longest wait for a frame of the backend.
const WAIT: Duration = Duration::from_secs(10);

/// Core's side of one backend session over in-process pipes. Every wait
/// is bounded, so a broken session fails instead of hanging.
pub struct Core {
    input: io::PipeWriter,
    frames: mpsc::Receiver<Value>,
    /// Lines written to the CLI, in order.
    pub written: Vec<Value>,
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
    pub fn start() -> Self {
        let backend = crate::backend().expect("registered");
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

    pub fn notify(&mut self, method: &str, params: Value) {
        self.send(json!({ "jsonrpc": "2.0", "method": method, "params": params }));
    }

    /// The CLI writes `lines`.
    pub fn output(&mut self, lines: &[Value]) {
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
    pub fn until(&mut self, mut done: impl FnMut(&Value, &Self) -> bool) -> Value {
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

    /// Waits until `count` lines were written.
    pub fn written_count(&mut self, count: usize) {
        self.until(|_, core| core.written.len() >= count);
    }

    /// The answer to a call of `function`.
    pub fn call(&mut self, function: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        self.send(
            json!({ "jsonrpc": "2.0", "id": id, "method": "lithe/function/invoke",
            "params": { "functionID": function, "operationID": format!("op-{id}"),
                "params": params, "context": { "contextID": "w1", "generation": 1 } } }),
        );
        self.until(|frame, _| frame["id"] == id && frame.get("method").is_none())
    }

    /// The first event of `kind`.
    pub fn event(&self, kind: &str) -> Option<&Value> {
        self.events.iter().find(|event| event["kind"] == kind)
    }

    /// The last event of `kind`.
    pub fn last_event(&self, kind: &str) -> Option<&Value> {
        self.events.iter().rev().find(|event| event["kind"] == kind)
    }
}
