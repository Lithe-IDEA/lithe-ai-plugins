//! How an agent plugin serves Lithe Agent Manager: on each channel it opens,
//! the plugin runs its whole backend once more, and every message of the
//! backend is one text of the channel. The protocol is described in
//! `module/agent-manager/protocol/README.md` of Lithe-IDEA.
//!
//! The plugins share this file by path, since each pins a plugin SDK of its own.

use lithe_plugin_sdk::{Backend, FunctionError, PluginChannel, PluginError, SdkError};
use std::io::{self, Cursor, Read, Write};

/// The extension point the plugin's manifest extends.
pub const POINT: &str = "lithe.agentAdapter";

/// Where the CLI of an agent is. Lithe tells only the plugin whose manifest
/// lists the tool, so Lithe Agent Manager asks for it here.
const RESOLVE_TOOL: &str = "agentAdapter.resolveTool";

/// A backend whose only work is to run `backend` on every channel.
pub fn over_channels(name: &'static str, backend: fn() -> Result<Backend, SdkError>) -> Backend {
    let mut plugin = Backend::new(name).version(env!("CARGO_PKG_VERSION"));
    let lithe = plugin.handle().host();
    plugin.on_channel(move |channel| {
        if channel.point() == POINT {
            let messages = Messages {
                channel: channel.clone(),
                current: Cursor::default(),
            };
            let frames = Frames {
                channel,
                bytes: Vec::new(),
            };
            let mut backend = backend()?;
            let lithe = lithe.clone();
            backend.function(RESOLVE_TOOL, move |params, _| {
                lithe
                    .request("lithe/host/tools/resolve", params)
                    .map_err(unresolved)
            })?;
            backend.serve(messages, frames);
        }
        Ok(())
    });
    plugin
}

/// Why Lithe names no program for a tool, as the protocol says it. The code
/// `tool.notFound` has the user install the CLI.
fn unresolved(refused: SdkError) -> FunctionError {
    let reason = refused
        .details()
        .and_then(|details| details.get("reason")?.as_str());
    let code = match reason {
        Some("notFound") => "tool.notFound",
        _ => refused.code(),
    };
    PluginError::new(code, refused.message()).into()
}

/// The manifest with its agents declared as Lithe Agent Manager reads them from
/// the extension's `data`, for tests that check them with Core's own rules.
#[cfg(test)]
pub fn agents_manifest(manifest: &serde_json::Value) -> serde_json::Value {
    let extension = &manifest["pluginExtensions"]["extensions"][0];
    assert_eq!(extension["point"], POINT);
    assert_eq!(extension["version"], 1);
    let declared = &extension["data"];
    assert_eq!(declared["version"], manifest["version"]);
    let mut agents = declared["agents"].clone();
    let mut events = Vec::new();
    for agent in agents.as_array_mut().expect("agents") {
        agent.as_object_mut().expect("an agent").remove("icon");
        events.push(format!(
            "onAgent:{}",
            agent["id"].as_str().expect("agent ID")
        ));
    }
    let mut full = manifest.clone();
    full.as_object_mut()
        .expect("a manifest")
        .remove("pluginExtensions");
    full["requires"]["agents"] = 0.into();
    full["requires"]
        .as_object_mut()
        .expect("requires")
        .remove("pluginExtensions");
    full["permissions"] = declared["permissions"].clone();
    full["activationEvents"] = events.into();
    full["agents"] = agents;
    full
}

/// The channel's texts as the framed messages the SDK reads.
struct Messages {
    channel: PluginChannel,
    current: Cursor<Vec<u8>>,
}

impl Read for Messages {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        loop {
            let count = self.current.read(buffer)?;
            if count > 0 || buffer.is_empty() {
                return Ok(count);
            }
            let Some(text) = self.channel.recv() else {
                return Ok(0);
            };
            let mut frame = format!("Content-Length: {}\r\n\r\n", text.len()).into_bytes();
            frame.extend(text.into_bytes());
            self.current = Cursor::new(frame);
        }
    }
}

/// Sends the framed messages the SDK writes as texts of the channel.
struct Frames {
    channel: PluginChannel,
    bytes: Vec<u8>,
}

const HEADER_END: &[u8] = b"\r\n\r\n";

impl Frames {
    /// The first whole message among the bytes, if there is one.
    fn next(&mut self) -> Option<String> {
        let end = self
            .bytes
            .windows(HEADER_END.len())
            .position(|bytes| bytes == HEADER_END)?;
        let header = std::str::from_utf8(&self.bytes[..end]).ok()?;
        let length: usize = header.strip_prefix("Content-Length: ")?.parse().ok()?;
        let start = end + HEADER_END.len();
        let text = self.bytes.get(start..start + length)?.to_vec();
        self.bytes.drain(..start + length);
        String::from_utf8(text).ok()
    }
}

impl Write for Frames {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.bytes.extend_from_slice(buffer);
        while let Some(text) = self.next() {
            let sent = self.channel.send(&text);
            sent.map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))?;
        }
        Ok(buffer.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
