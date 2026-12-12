//! Session files read through Core's own session cache, the way Core reads
//! them for the user: Core lists the files of the session directory, splits
//! each into chunks of whole lines, calls `pi.sessions.scan` with the source
//! the file is in, and checks and stores what it answers. A record Core would
//! refuse fails the sync of its file here as it would in Lithe.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use lithe_agent_sessions::{
    discover, CallFilter, ScanChunk, ScanOutput, SessionFilter, SessionParser, SessionSource,
    SessionStore, SyncReport, MAX_SESSIONS_PAGE,
};
use lithe_protocol::{CoreError, ErrorCode};
use serde_json::{json, Value};

use crate::{launch::AGENT, records};

/// Core's call of the scan function, as `agent-runtime` makes it: the file's
/// source is the session directory it is in, and it asks for threads and
/// prompt ranges.
struct Parser {
    root: PathBuf,
}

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

impl SessionParser for Parser {
    fn scan(&mut self, chunk: ScanChunk<'_>) -> Result<ScanOutput, CoreError> {
        if !chunk.path.starts_with(&self.root) {
            return Err(CoreError::new(ErrorCode::InvalidRequest, "no source"));
        }
        let mut params = json!({
            "agentID": AGENT,
            "sourceID": records::SOURCES[0],
            "path": chunk.path.to_string_lossy(),
            "lines": chunk_lines(chunk.offset, chunk.bytes),
            "threads": true,
            "promptRanges": true,
        });
        if let Some(state) = chunk.state {
            params["state"] = state.clone();
        }
        let answer = records::scan(&params)
            .map_err(|_| CoreError::new(ErrorCode::ProcessFailed, "scan failed"))?;
        serde_json::from_value(answer)
            .map_err(|_| CoreError::new(ErrorCode::ParseFailed, "invalid records"))
    }
}

/// A directory removed when the test ends.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "lithe-pi-cache-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).expect("scratch");
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Syncs the session directory of the agent home `home`, as the manifest
/// declares it.
fn sync(store: &mut SessionStore, home: &Path) -> SyncReport {
    let root = home.join("sessions");
    let found = discover(&SessionSource {
        root: root.clone(),
        include: vec!["**/*.jsonl".into()],
    })
    .expect("discover");
    store
        .sync_agent(AGENT, &found.files, &mut Parser { root })
        .expect("sync")
}

fn write_lines(path: &Path, lines: &[Value]) {
    fs::create_dir_all(path.parent().expect("parent")).expect("dir");
    let text: String = lines.iter().map(|line| format!("{line}\n")).collect();
    fs::write(path, text).expect("write");
}

const S: &str = "01a22786-3119-737e-9fe8-5c7e35ab0732";

fn line(at: &str, value: Value) -> Value {
    let mut value = value;
    value["timestamp"] = json!(at);
    value
}

#[test]
fn cores_cache_accepts_every_record() {
    let scratch = Scratch::new();
    let home = scratch.0.join("pi");
    let file = home.join(format!("sessions/--w-app--/2026-11-28T00-00-00-{S}.jsonl"));
    write_lines(
        &file,
        &[
            line(
                "2026-11-28T00:00:00.000Z",
                json!({ "type": "session", "version": 3, "id": S, "cwd": "/w/app" }),
            ),
            line(
                "2026-11-28T00:00:01.000Z",
                json!({ "type": "message", "id": "u1",
                    "message": { "role": "user", "content": [
                        { "type": "text", "text": "Fix the build" } ] } }),
            ),
            line(
                "2026-11-28T00:00:02.000Z",
                json!({ "type": "message", "id": "a1",
                    "message": { "role": "assistant",
                        "content": [{ "type": "text", "text": "Done." }],
                        "model": "m1", "provider": "p", "responseId": "r1",
                        "usage": { "input": 100, "output": 30, "cacheRead": 60,
                            "cacheWrite": 0 },
                        "stopReason": "stop", "durationMs": 4000 } }),
            ),
            line(
                "2026-11-28T00:00:03.000Z",
                json!({ "type": "session_info", "id": "i1", "name": "Build fixes" }),
            ),
        ],
    );

    let mut store = SessionStore::open(&scratch.0.join("cache")).expect("cache");
    let report = sync(&mut store, &home);
    assert_eq!(report.files_failed, 0, "{:?}", report.failures);
    assert_eq!(report.files_read, 1);

    let sessions = store
        .sessions(&SessionFilter {
            limit: 10,
            ..SessionFilter::default()
        })
        .expect("sessions");
    assert_eq!(sessions.len(), 1);
    let session = &sessions[0];
    assert_eq!(session.session_id, S);
    assert_eq!(session.cwd.as_deref(), Some("/w/app"));
    assert!(session.title_range.is_some());

    let mut calls = Vec::new();
    store
        .for_each_call(&CallFilter::default(), |entry| {
            calls.push(entry.call);
            Ok(())
        })
        .expect("calls");
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].model.as_deref(), Some("m1"));
    assert_eq!(calls[0].tokens.input, Some(100));
    assert_eq!(calls[0].tokens.output, Some(30));
    assert_eq!(calls[0].tokens.cache_read, Some(60));
    assert_eq!(calls[0].duration_ms, Some(4000));
    let prompt = calls[0].prompt_range.expect("the prompt");
    assert!(prompt.start < prompt.end && prompt.end <= calls[0].range.start);

    // Pi records no subagent threads: asked for them, the session has none.
    assert!(store.threads(AGENT, S).expect("threads").is_empty());

    // Unchanged files are not read again.
    assert_eq!(sync(&mut store, &home).files_unchanged, 1);

    // Appending new lines must not fail Core's validation by re-emitting the
    // earlier chunk's titleRange.
    let mut existing = fs::read_to_string(&file).expect("read");
    existing.push_str(&format!(
        "{}\n",
        line(
            "2026-11-28T00:00:05.000Z",
            json!({ "type": "message", "id": "u2",
                "message": { "role": "user", "content": [
                    { "type": "text", "text": "Follow up" } ] } }),
        )
    ));
    fs::write(&file, existing).expect("append");
    let second = sync(&mut store, &home);
    assert_eq!(second.files_failed, 0, "{:?}", second.failures);
    assert_eq!(second.files_read, 1);
}

/// Reads this computer's real Pi sessions into a scratch cache and prints
/// only counts and error codes, never paths or text. Run it after a Pi
/// release changes its files:
/// `PI_CODING_AGENT_DIR=~/.pi/agent cargo test real_sessions -- --ignored --nocapture`
#[test]
#[ignore = "reads the session files of this computer"]
fn real_sessions_pass_cores_checks() {
    let Some(home) = std::env::var_os("PI_CODING_AGENT_DIR").map(PathBuf::from) else {
        panic!("set PI_CODING_AGENT_DIR to the agent directory, such as ~/.pi/agent");
    };
    let scratch = Scratch::new();
    let mut store = SessionStore::open(&scratch.0.join("cache")).expect("cache");
    let report = sync(&mut store, &home);
    let codes: Vec<String> = report
        .failures
        .iter()
        .map(|failure| format!("{:?}", failure.code))
        .collect();
    println!(
        "files {} read {} failed {} skipped lines {} sessions {} calls {} spans {} failures {codes:?}",
        report.files_listed,
        report.files_read,
        report.files_failed,
        report.skipped_lines,
        report.sessions,
        report.calls,
        report.spans,
    );
    assert_eq!(report.files_failed, 0);
    let sessions = store
        .sessions(&SessionFilter {
            limit: MAX_SESSIONS_PAGE,
            ..SessionFilter::default()
        })
        .expect("sessions");
    assert!(!sessions.is_empty());
    // Asked for threads, Pi's files describe none.
    let threads: usize = sessions
        .iter()
        .map(|session| {
            store
                .threads(AGENT, &session.session_id)
                .expect("threads")
                .len()
        })
        .sum();
    println!("threads {threads} in the first {} sessions", sessions.len());
    assert_eq!(threads, 0);
    let (mut calls, mut prompted) = (0, 0);
    let (mut cancelled, mut tool_calls) = (0, 0);
    store
        .for_each_call(&CallFilter::default(), |entry| {
            calls += 1;
            prompted += u32::from(entry.call.prompt_range.is_some());
            cancelled += u32::from(entry.call.cancelled);
            tool_calls += entry.call.tool_uses.map_or(0, |uses| u32::from(uses > 0));
            Ok(())
        })
        .expect("calls");
    println!("calls {calls}: prompt {prompted} cancelled {cancelled} with tool calls {tool_calls}");
}
