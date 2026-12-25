//! Session files synced through Core's real `SessionStore` to verify every
//! emitted record passes Core's validation.

use std::fs;
use std::path::{Path, PathBuf};

use lithe_agent_sessions::{
    discover, CallFilter, SessionFilter, SessionSource, SessionStore, SyncReport,
};
use serde_json::{json, Value};

use crate::scratch::Scratch;
use crate::store::{self, write_lines, Declared};
use crate::{launch::AGENT, records};

const TRANSCRIPTS: &str = "*/.system_generated/logs/transcript.jsonl";

fn sync(store: &mut SessionStore, app_data_dir: &Path) -> SyncReport {
    let declared = Declared {
        source: records::SOURCES[0],
        root: app_data_dir.join("brain"),
        include: TRANSCRIPTS,
    };
    store::sync(store, &[declared])
}

#[test]
fn core_session_store_accepts_antigravity_transcripts() {
    let scratch = Scratch::new("agy-cache");
    let app_dir = scratch.join("antigravity-cli");
    let sid = "bd211e43-ab95-4951-bbfd-17414dcf6c6a";
    let transcript = app_dir
        .join("brain")
        .join(sid)
        .join(".system_generated")
        .join("logs")
        .join("transcript.jsonl");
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
    write_lines(&transcript, &lines);

    let mut store = SessionStore::open(&scratch.join("cache")).expect("store");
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
    let [first, second] = lines;
    let appended = [
        first,
        second,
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
    write_lines(&transcript, &appended);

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
    let scratch = Scratch::new("agy-cache");
    let mut store = SessionStore::open(&scratch.join("cache")).expect("cache");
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
        include: vec![TRANSCRIPTS.into()],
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
