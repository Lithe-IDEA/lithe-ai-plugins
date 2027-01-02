//! One SDK backend per lithe.agentAdapter v1 channel. Only the transport
//! changes: the plugin supplies its normal backend and its channel factory.
//! SDK diagnostics belong on the outer, negotiated host connection, not on
//! the module's channel (which understands only agent requests).

use lithe_plugin_sdk::{Backend, BackendHandle, FunctionError, PluginChannel};
use serde_json::Value;
use std::io::{self, Cursor, Read, Write};

const POINT: &str = "lithe.agentAdapter";

pub fn listen(
    mut plugin: Backend,
    serve: impl Fn(BackendHandle, PluginChannel) -> Result<(), FunctionError> + Send + Sync + 'static,
) -> i32 {
    let host = plugin.handle();
    plugin.on_channel(move |channel| {
        if channel.point() == POINT && channel.version() == 1 {
            serve(host.clone(), channel)?;
        }
        Ok(())
    });
    plugin.serve(io::stdin().lock(), Protocol)
}

// Both SDK writers emit a complete frame in one write. Lock the protocol
// stream for the whole frame, including when different channels log at once.
struct Protocol;
impl Write for Protocol {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let mut stream = io::stdout().lock();
        stream.write_all(bytes)?;
        stream.flush()?;
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Takes the parameters of each `didStart` as they were sent: the SDK keeps only
/// the fields it knows.
pub type Started = Box<dyn FnMut(&Value) + Send>;

/// Serves `backend` on `channel`. With `managed` the plugin runs the CLI itself.
pub fn serve(backend: Backend, channel: PluginChannel, managed: Option<Started>) {
    let input = Messages {
        channel: channel.clone(),
        current: Cursor::default(),
        managed,
    };
    backend.serve(
        input,
        Frames {
            channel,
            bytes: Vec::new(),
        },
    );
}

struct Messages {
    channel: PluginChannel,
    current: Cursor<Vec<u8>>,
    managed: Option<Started>,
}

impl Read for Messages {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        loop {
            let n = self.current.read(buffer)?;
            if n != 0 || buffer.is_empty() {
                return Ok(n);
            }
            let Some(mut text) = self.channel.recv() else {
                return Ok(0);
            };
            let Ok(mut message) = serde_json::from_str::<Value>(&text) else {
                continue;
            };
            match message["method"].as_str() {
                // Only the local stdout pipe is authoritative in managed mode.
                Some("lithe/host/agents/didOutput") if self.managed.is_some() => continue,
                Some("lithe/host/agents/didStart") => {
                    if let Some(started) = &mut self.managed {
                        started(&message["params"]);
                    }
                }
                Some("initialize") => {
                    // v1 requires only litheFunctions from the peer. Logging
                    // was already negotiated with the real host by the SDK.
                    if let Some(caps) = message
                        .pointer_mut("/params/capabilities/experimental")
                        .and_then(Value::as_object_mut)
                    {
                        caps.insert("litheLogging".into(), serde_json::json!({"versions":[0]}));
                        text = message.to_string();
                    }
                }
                _ => {}
            }
            let mut bytes = format!("Content-Length: {}\r\n\r\n", text.len()).into_bytes();
            bytes.extend(text.into_bytes());
            self.current = Cursor::new(bytes);
        }
    }
}

struct Frames {
    channel: PluginChannel,
    bytes: Vec<u8>,
}

impl Write for Frames {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.bytes.extend_from_slice(buffer);
        while let Some(end) = self.bytes.windows(4).position(|b| b == b"\r\n\r\n") {
            let length = std::str::from_utf8(&self.bytes[..end])
                .ok()
                .and_then(|s| s.strip_prefix("Content-Length: "))
                .and_then(|s| s.parse::<usize>().ok())
                .and_then(|n| n.checked_add(end + 4))
                .ok_or(io::ErrorKind::InvalidData)?;
            let Some(frame) = self.bytes.get(..length) else {
                break;
            };
            let text =
                std::str::from_utf8(&frame[end + 4..]).map_err(|_| io::ErrorKind::InvalidData)?;
            let message: Value = serde_json::from_str(text)?;
            if message["method"] == "lithe/log" {
                Protocol.write_all(frame)?;
            } else {
                self.channel
                    .send(text)
                    .map_err(|_| io::ErrorKind::BrokenPipe)?;
            }
            self.bytes.drain(..length);
        }
        Ok(buffer.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Check both what Core installs and the separate manifest readAdapter
/// constructs for agents.configure. Extension data is opaque to Core.
#[cfg(test)]
pub fn agents_manifest(m: &Value) -> Value {
    use serde_json::json;
    lithe_plugin_manifest::validate_manifest_value(m.clone()).expect("installable package");
    assert!(m.get("agents").is_none() && m.get("activationEvents").is_none());
    assert!(m["permissions"]
        .as_array()
        .unwrap()
        .iter()
        .all(|p| !p.as_str().unwrap().starts_with("agents.")));
    let extension = &m["pluginExtensions"]["extensions"][0];
    assert_eq!(extension["point"], POINT);
    assert_eq!(extension["version"], 1);
    assert_eq!(extension["provider"]["id"], "dev.lithe.agent-manager");
    let data = &extension["data"];
    assert!(data.to_string().len() <= 16 * 1024);
    assert_eq!(data["version"], m["version"]);
    let mut agents = data["agents"].clone();
    let mut tools: Vec<Value> = Vec::new();
    let mut events = Vec::new();
    for agent in agents.as_array_mut().unwrap() {
        let icon = agent.as_object_mut().unwrap().remove("icon").unwrap();
        assert!(icon["svg"].as_str().unwrap().starts_with("<svg"));
        assert!(m["requiresTools"]
            .as_array()
            .unwrap()
            .contains(&agent["tool"]));
        if agent.get("native").is_some() {
            assert_eq!(data["cli"], json!({"version":1,"update":false}));
            assert!(m["permissions"]
                .as_array()
                .unwrap()
                .contains(&json!("workspace.metadata")));
            for action in ["terminal", "update", "install", "latestVersion"] {
                assert!(agent.get(action).is_none());
            }
            agent["native"] = json!({"function":"agentAdapter.lease"});
        } else {
            assert!(data.get("cli").is_none());
        }
        assert!(!tools.contains(&agent["tool"]), "a tool of its own");
        tools.push(agent["tool"].clone());
        events.push(format!("onAgent:{}", agent["id"].as_str().unwrap()));
    }
    let projected = json!({
        "schemaVersion":0,"pluginAPIVersion":0,"version":data["version"],
        "id":m["id"],"displayName":m["id"],"vendor":m["vendor"],"backend":m["backend"],
        "requires":{"agents":0,"backend":0},"requiresTools":tools,
        "permissions":data["permissions"],"activationEvents":events,
        "agents":agents
    });
    lithe_plugin_manifest::validate_manifest_value(projected.clone())
        .expect("module's agent manifest");
    projected
}
