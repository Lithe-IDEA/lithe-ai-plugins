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

const ROOT: &str = "11111111-0000-4000-8000-000000000001";
const CHILD: &str = "11111111-0000-4000-8000-000000000002";
const GRANDCHILD: &str = "11111111-0000-4000-8000-000000000003";
const ORPHAN: &str = "11111111-0000-4000-8000-000000000004";
const BRANCH: &str = "11111111-0000-4000-8000-000000000005";

/// One prompt and one reply of 100 input tokens for each step.
fn write_conversation(app: &Path, id: &str, replies: u64) {
    let mut lines = vec![json!({
        "step_index": 0, "type": "USER_INPUT", "created_at": "2026-12-06T12:00:00Z",
        "content": format!("Prompt of {id}"),
    })];
    for step in 1..=replies {
        lines.push(json!({
            "step_index": step, "type": "PLANNER_RESPONSE",
            "created_at": format!("2026-12-06T12:00:{step:02}Z"),
            "model": "gemini-4-neon-medium", "input_tokens": 100, "output_tokens": 10,
            "content": "Reply",
        }));
    }
    write_lines(&app.join("brain").join(id).join(TRANSCRIPT), &lines);
}

const TRANSCRIPT: &str = ".system_generated/logs/transcript.jsonl";

/// `(conversation, parent, agent name)` rows of an app's database.
fn write_summaries(app: &Path, rows: &[(&str, &str, &str)]) {
    let db = rusqlite::Connection::open(app.join("conversation_summaries.db")).expect("db");
    db.execute_batch(
        "CREATE TABLE conversation_summaries (conversation_id TEXT PRIMARY KEY, title TEXT,
            workspace_uris TEXT, parent_conversation_id TEXT, agent_name TEXT);",
    )
    .expect("schema");
    for (id, parent, agent) in rows {
        db.execute(
            "INSERT INTO conversation_summaries VALUES (?1, '', '', ?2, ?3)",
            [id, parent, agent],
        )
        .expect("row");
    }
}

fn listed(store: &SessionStore) -> Vec<String> {
    let filter = SessionFilter {
        limit: 100,
        ..SessionFilter::default()
    };
    let mut ids: Vec<String> = store
        .sessions(&filter)
        .expect("sessions")
        .into_iter()
        .map(|session| session.session_id)
        .collect();
    ids.sort();
    ids
}

fn calls(store: &SessionStore) -> Vec<(String, Option<String>, Option<String>)> {
    let mut calls = Vec::new();
    store
        .for_each_call(&CallFilter::default(), |entry| {
            let call = entry.call;
            calls.push((call.session_id, call.thread_id, call.purpose));
            Ok(())
        })
        .expect("calls");
    calls
}

#[test]
fn subagents_belong_to_the_conversation_the_user_started() {
    let scratch = Scratch::new("agy-threads");
    let app = scratch.join("antigravity");
    for id in [ROOT, CHILD, GRANDCHILD, ORPHAN] {
        write_conversation(&app, id, 2);
    }
    write_summaries(
        &app,
        &[
            (ROOT, "", ""),
            (CHILD, ROOT, "research"),
            (GRANDCHILD, CHILD, "two words"),
            (ORPHAN, "11111111-0000-4000-8000-00000000dead", "research"),
        ],
    );
    write_conversation(&app, BRANCH, 2);
    rusqlite::Connection::open(app.join("conversation_summaries.db"))
        .and_then(|db| {
            db.execute_batch(&format!(
                "CREATE TABLE conversation_parents (conversation_id TEXT, parent_id TEXT);
                 INSERT INTO conversation_parents VALUES ('{BRANCH}', '{ROOT}');"
            ))
        })
        .expect("branch");
    let mut store = SessionStore::open(&scratch.join("cache")).expect("store");
    let report = sync(&mut store, &app);
    assert_eq!(report.files_failed, 0, "{:?}", report.failures);

    // Three sessions, one the user branched off, and every call counted although their steps share numbers.
    assert_eq!(listed(&store), [ROOT, ORPHAN, BRANCH]);
    let calls = calls(&store);
    assert_eq!(calls.len(), 10);
    for (thread, session, purpose) in [
        (None, ROOT, "main"),
        (Some(CHILD), ROOT, "subagent"),
        (Some(GRANDCHILD), ROOT, "subagent"),
        (None, ORPHAN, "main"),
        (None, BRANCH, "main"),
    ] {
        let of = calls
            .iter()
            .filter(|call| {
                call.0 == session
                    && call.1.as_deref() == thread
                    && call.2.as_deref() == Some(purpose)
            })
            .count();
        assert_eq!(of, 2, "{thread:?} of {session}");
    }

    let scanned = |id: &str| {
        let transcript = app.join("brain").join(id).join(TRANSCRIPT);
        let line = json!({ "step_index": 0, "type": "USER_INPUT",
            "created_at": "2026-12-06T12:00:00Z", "content": "Go" })
        .to_string();
        records::scan(&json!({
            "agentID": AGENT, "sourceID": "app", "path": transcript.to_string_lossy(),
            "threads": true,
            "lines": [{ "offset": 0, "length": line.len() + 1, "text": line }],
        }))
        .expect("scan")
    };
    let branch = scanned(BRANCH);
    assert_eq!(branch["sessions"][0]["parentSessionID"], ROOT);
    assert_eq!(branch["threads"], json!([]));
    let describe = |id: &str| {
        let answer = scanned(id);
        assert_eq!(answer["sessions"], json!([]));
        answer["threads"][0].clone()
    };
    let child = describe(CHILD);
    assert_eq!(child["sessionID"], ROOT);
    assert_eq!(child["kind"], "research");
    assert!(child.get("parentThreadID").is_none());
    assert!(child["titleRange"].is_object());
    let grandchild = describe(GRANDCHILD);
    assert_eq!(grandchild["parentThreadID"], CHILD);
    // A name Core would refuse as a label is left out.
    assert!(grandchild.get("kind").is_none());
}

#[test]
fn a_conversation_copied_between_the_apps_counts_once() {
    let scratch = Scratch::new("agy-copies");
    let (app, ide) = (scratch.join("antigravity"), scratch.join("antigravity-ide"));
    write_conversation(&app, ROOT, 3);
    write_conversation(&ide, ROOT, 2);
    write_conversation(&ide, CHILD, 1);
    let declared = [("app", &app), ("ide", &ide)].map(|(source, app)| Declared {
        source,
        root: app.join("brain"),
        include: TRANSCRIPTS,
    });
    let mut store = SessionStore::open(&scratch.join("cache")).expect("store");
    let report = store::sync(&mut store, &declared);
    assert_eq!(report.files_failed, 0, "{:?}", report.failures);
    assert_eq!(listed(&store), [ROOT, CHILD]);
    assert_eq!(calls(&store).len(), 4);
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
    let mut input = 0;
    let mut counted = 0;
    store
        .for_each_call(&CallFilter::default(), |entry| {
            input += entry.call.tokens.input.unwrap_or(0);
            counted += 1;
            Ok(())
        })
        .expect("calls");
    println!(
        "listed {} counted calls {counted} input {input}",
        store
            .sessions(&SessionFilter {
                limit: 1000,
                ..SessionFilter::default()
            })
            .expect("sessions")
            .len()
    );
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
