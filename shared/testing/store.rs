//! Session files read through Core's own session cache, the way Core reads
//! them for the user: Core lists the files of each session directory, splits
//! each into chunks of whole lines, calls the plugin's `records::scan` with
//! the source the file is in, and checks and stores what it answers. A record
//! Core would refuse fails the sync of its file here as it would in Lithe.

use std::fs;
use std::path::{Path, PathBuf};

use lithe_agent_sessions::{
    discover, ScanChunk, ScanOutput, SessionParser, SessionSource, SessionStore, SyncReport,
};
use lithe_protocol::{CoreError, ErrorCode};
use serde_json::{json, Value};

use crate::{launch::AGENT, records};

/// A session directory as the manifest declares it.
pub struct Declared {
    pub source: &'static str,
    pub root: PathBuf,
    pub include: &'static str,
}

/// Core's call of the scan function, as `agent-runtime` makes it: it asks for
/// threads and prompt ranges.
struct Parser<'a>(&'static str, &'a [Declared]);

/// Core's `chunk_lines`: each line's file offset, its length with the line
/// break, and its text.
fn chunk_lines(offset: u64, bytes: &[u8]) -> Vec<Value> {
    let mut lines = Vec::new();
    let mut start = 0usize;
    while start < bytes.len() {
        let end = bytes[start..]
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(bytes.len(), |index| start + index + 1);
        let line = &bytes[start..end];
        let content = line.strip_suffix(b"\n").unwrap_or(line);
        let content = content.strip_suffix(b"\r").unwrap_or(content);
        lines.push(json!({
            "offset": offset + start as u64,
            "length": line.len(),
            "text": String::from_utf8_lossy(content),
        }));
        start = end;
    }
    lines
}

impl SessionParser for Parser<'_> {
    fn scan(&mut self, chunk: ScanChunk<'_>) -> Result<ScanOutput, CoreError> {
        let Some(declared) = self
            .1
            .iter()
            .find(|declared| chunk.path.starts_with(&declared.root))
        else {
            return Err(CoreError::new(ErrorCode::InvalidRequest, "no source"));
        };
        let mut params = json!({
            "agentID": self.0,
            "sourceID": declared.source,
            "path": chunk.path.to_string_lossy(),
            "lines": chunk_lines(chunk.offset, chunk.bytes),
            "threads": true,
            "promptRanges": true,
        });
        if let Some(state) = chunk.state {
            params["state"] = state.clone();
        }
        let mut answer = records::scan(&params)
            .map_err(|_| CoreError::new(ErrorCode::ProcessFailed, "scan failed"))?;
        // Core keeps the rate limits apart from the records.
        if let Some(object) = answer.as_object_mut() {
            object.remove("rateLimits");
        }
        serde_json::from_value(answer)
            .map_err(|_| CoreError::new(ErrorCode::ParseFailed, "invalid records"))
    }
}

/// Syncs the files of `declared` into `store`.
pub fn sync(store: &mut SessionStore, declared: &[Declared]) -> SyncReport {
    sync_agent(store, AGENT, declared)
}

/// Syncs the files of `declared` into `store` as those of `agent`, one of the
/// plugin's.
pub fn sync_agent(
    store: &mut SessionStore,
    agent: &'static str,
    declared: &[Declared],
) -> SyncReport {
    let mut files = Vec::new();
    for directory in declared {
        let source = SessionSource {
            root: directory.root.clone(),
            include: vec![directory.include.into()],
        };
        files.extend(discover(&source).expect("discover").files);
    }
    store
        .sync_agent(agent, &files, &mut Parser(agent, declared))
        .expect("sync")
}

/// Writes a session file of `lines`, with its directories.
pub fn write_lines(path: &Path, lines: &[Value]) {
    fs::create_dir_all(path.parent().expect("parent")).expect("dir");
    let text: String = lines.iter().map(|line| format!("{line}\n")).collect();
    fs::write(path, text).expect("write");
}
