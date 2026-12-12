//! Session files synced through Core's real `SessionStore` to verify every
//! emitted record passes Core's validation.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use lithe_agent_sessions::{
    discover, CallFilter, ScanChunk, ScanOutput, SessionFilter, SessionParser, SessionSource,
    SessionStore, SyncReport,
};
use lithe_protocol::{CoreError, ErrorCode};
use serde_json::{json, Value};

use crate::{launch::AGENT, records};

struct Parser {
    root: PathBuf,
}

fn chunk_lines(offset: u64, bytes: &[u8]) -> Vec<Value> {
    let mut lines = Vec::new();
    let mut start = 0usize;
    while start < bytes.len() {
        let end = bytes[start..]
            .iter()
            .position(|b| *b == b'\n')
            .map_or(bytes.len(), |i| start + i + 1);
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

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "lithe-agy-cache-{}-{}",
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

fn sync(store: &mut SessionStore, app_data_dir: &Path) -> SyncReport {
    let root = app_data_dir.join("brain");
    let found = discover(&SessionSource {
        root: root.clone(),
        include: vec!["*/.system_generated/logs/transcript.jsonl".into()],
    })
    .expect("discover");
    store
        .sync_agent(AGENT, &found.files, &mut Parser { root })
        .expect("sync")
}

#[test]
fn core_session_store_accepts_antigravity_transcripts() {
    let scratch = Scratch::new();
    let app_dir = scratch.0.join("antigravity-cli");
    let sid = "bd211e43-ab95-4951-bbfd-17414dcf6c6a";
    let transcript = app_dir
        .join("brain")
        .join(sid)
        .join(".system_generated")
        .join("logs")
        .join("transcript.jsonl");
    fs::create_dir_all(transcript.parent().expect("parent")).expect("mkdir");
    let lines = [
        json!({
            "step_index": 0,
            "type": "USER_INPUT",
            "created_at": "2026-12-06T12:17:21Z",
            "content": "Summarize this repo"
        }),
        json!({
            "step_index": 1,
            "type": "PLANNER_RESPONSE",
            "created_at": "2026-12-06T12:17:25Z",
            "model": "gemini-4-neon-medium",
            "input_tokens": 5000,
            "cache_read_tokens": 1000,
            "output_tokens": 250,
            "content": "Here is the summary."
        }),
    ];
    let body: String = lines.iter().map(|l| format!("{l}\n")).collect();
    fs::write(&transcript, &body).expect("write");

    let mut store = SessionStore::open(&scratch.0.join("cache")).expect("store");
    let report = sync(&mut store, &app_dir);
    assert_eq!(report.files_failed, 0);

    let sessions = store
        .sessions(&SessionFilter {
            limit: 10,
            ..SessionFilter::default()
        })
        .expect("sessions");
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].session_id, sid);

    let mut calls = Vec::new();
    store
        .for_each_call(&CallFilter::default(), |entry| {
            calls.push(entry.call);
            Ok(())
        })
        .expect("calls");
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].model.as_deref(), Some("gemini-4-neon-medium"));
    assert_eq!(calls[0].tokens.input, Some(5000));
    assert_eq!(calls[0].tokens.cache_read, Some(1000));
    assert_eq!(calls[0].tokens.output, Some(250));

    // Appending new turns to an already-synced transcript must not fail Core's
    // per-chunk validation by re-emitting the earlier chunk's titleRange.
    let appended = [
        json!({
            "step_index": 2,
            "type": "USER_INPUT",
            "created_at": "2026-12-06T12:18:00Z",
            "content": "<USER_REQUEST>\nFollow up question\n</USER_REQUEST>"
        }),
        json!({
            "step_index": 3,
            "type": "PLANNER_RESPONSE",
            "created_at": "2026-12-06T12:18:05Z",
            "model": "gemini-4-neon-high",
            "input_tokens": 6000,
            "cache_read_tokens": 2000,
            "output_tokens": 300,
            "content": "Follow up answer."
        }),
    ];
    let mut updated = body;
    for l in &appended {
        updated.push_str(&format!("{l}\n"));
    }
    fs::write(&transcript, updated).expect("append");

    let second = sync(&mut store, &app_dir);
    assert_eq!(second.files_failed, 0, "{:?}", second.failures);
    assert_eq!(second.files_read, 1);
    assert_eq!(second.calls, 1);
}

/// Reads this computer's real Antigravity sessions into a scratch cache and
/// exercises `antigravity.sessions.read` on every transcript, printing only
/// counts and error codes, never paths or text:
/// `ANTIGRAVITY_APP_DATA_DIR=~/.gemini/antigravity-cli cargo test real_sessions -- --ignored --nocapture`
#[test]
#[ignore = "reads the session files of this computer"]
fn real_sessions_pass_cores_checks() {
    let Some(app_dir) = std::env::var_os("ANTIGRAVITY_APP_DATA_DIR").map(PathBuf::from) else {
        panic!("set ANTIGRAVITY_APP_DATA_DIR, such as ~/.gemini/antigravity-cli");
    };
    let scratch = Scratch::new();
    let mut store = SessionStore::open(&scratch.0.join("cache")).expect("cache");
    let report = sync(&mut store, &app_dir);
    let codes: Vec<String> = report
        .failures
        .iter()
        .map(|failure| format!("{:?}", failure.code))
        .collect();
    println!(
        "files {} read {} failed {} sessions {} calls {} spans {} failures {codes:?}",
        report.files_listed,
        report.files_read,
        report.files_failed,
        report.sessions,
        report.calls,
        report.spans,
    );
    assert_eq!(report.files_failed, 0);

    let root = app_dir.join("brain");
    let found = discover(&SessionSource {
        root,
        include: vec!["*/.system_generated/logs/transcript.jsonl".into()],
    })
    .expect("discover");
    let mut total_messages = 0usize;
    for file in &found.files {
        let content = fs::read_to_string(file).unwrap_or_default();
        let lines: Vec<String> = content.lines().take(128).map(str::to_string).collect();
        for (flags, tool_details) in [(false, false), (true, true)] {
            let mut req = json!({
                "agentID": AGENT,
                "sourceID": records::SOURCES[0],
                "mode": "messages",
                "items": [{ "path": file.to_string_lossy(), "lines": lines }],
            });
            if flags {
                req["messageIDs"] = true.into();
                req["toolCalls"] = true.into();
                req["toolCommands"] = true.into();
            }
            let answer = records::read(&req).expect("read");
            assert_eq!(answer.as_object().expect("obj").len(), 1);
            let items = answer["items"].as_array().expect("items");
            assert_eq!(items.len(), 1);
            let msgs = items[0]["messages"].as_array().expect("messages");
            assert!(msgs.len() <= 2048);
            for msg in msgs {
                let role = msg["role"].as_str().expect("role");
                assert!(matches!(role, "user" | "assistant" | "thought" | "tool"));
                assert!(msg["text"].as_str().expect("text").len() <= 1024 * 1024);
                if let Some(name) = msg.get("toolName").and_then(Value::as_str) {
                    assert!(!name.is_empty() && name.len() <= 256);
                }
                if !tool_details {
                    for f in [
                        "toolCallID",
                        "status",
                        "toolKind",
                        "title",
                        "command",
                        "locations",
                    ] {
                        assert!(msg.get(f).is_none(), "unexpected {f}");
                    }
                } else if msg.get("toolCallID").is_some() {
                    assert_eq!(role, "tool");
                    let id = msg["toolCallID"].as_str().expect("toolCallID");
                    assert!(!id.is_empty() && id.len() <= 1024);
                }
            }
            if flags {
                total_messages += msgs.len();
            }
        }
    }
    println!(
        "read verified {} files ({} messages sampled)",
        found.files.len(),
        total_messages
    );
}
