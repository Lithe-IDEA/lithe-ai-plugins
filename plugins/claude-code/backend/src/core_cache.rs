//! Session files read through Core's own session cache, the way Core reads
//! them for the user: Core splits each file into chunks of whole lines,
//! calls `claude.sessions.scan`, and checks and stores what it answers. A
//! record Core would refuse fails the sync of its file here as it would in
//! Lithe.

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

/// Core's call of the scan function, as `agent-runtime` makes it: it asks for
/// threads and prompt ranges.
struct Parser;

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
        let mut params = json!({
            "agentID": AGENT,
            "sourceID": records::SOURCE,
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
        if let Some(object) = answer.as_object_mut() {
            object.remove("rateLimits");
        }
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
            "lithe-claude-cache-{}-{}",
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

fn sync(store: &mut SessionStore, root: &Path) -> SyncReport {
    let source = SessionSource {
        root: root.to_path_buf(),
        include: vec!["**/*.jsonl".into()],
    };
    let files = discover(&source).expect("discover").files;
    store.sync_agent(AGENT, &files, &mut Parser).expect("sync")
}

fn write_lines(path: &Path, lines: &[Value]) {
    fs::create_dir_all(path.parent().expect("parent")).expect("dir");
    let text: String = lines.iter().map(|line| format!("{line}\n")).collect();
    fs::write(path, text).expect("write");
}

const S: &str = "0b5a7c1e-41d2-4c43-9b1a-7f2c3d4e5f60";

#[test]
fn cores_cache_accepts_every_record() {
    let scratch = Scratch::new();
    let projects = scratch.0.join("projects");
    let session = projects.join("-w-app").join(format!("{S}.jsonl"));
    write_lines(
        &session,
        &[
            json!({ "type": "user", "sessionId": S, "cwd": "/w/app", "version": "2.1.332",
                "timestamp": "2026-11-28T00:00:01.000Z",
                "message": { "role": "user", "content": "Fix the build" } }),
            json!({ "type": "assistant", "sessionId": S, "timestamp": "2026-11-28T00:00:02.000Z",
                "requestId": "req_1", "cwd": "/w/app",
                "message": { "id": "msg_1", "model": "claude-opus-5-5",
                    "content": [{ "type": "text", "text": "Done." }],
                    "usage": { "input_tokens": 3, "output_tokens": 40,
                        "cache_read_input_tokens": 9, "cache_creation_input_tokens": 5,
                        "cache_creation": { "ephemeral_5m_input_tokens": 0,
                            "ephemeral_1h_input_tokens": 5 } } } }),
            json!({ "type": "ai-title", "sessionId": S, "aiTitle": "Build fix" }),
            json!({ "type": "assistant", "sessionId": S, "timestamp": "2026-11-28T00:00:02.500Z",
                "message": { "id": "msg_3", "model": "claude-opus-5-5",
                    "content": [{ "type": "tool_use", "id": "toolu_1", "name": "Agent",
                        "input": { "description": "Check", "prompt": "Check the build",
                            "subagent_type": "code-reviewer" } }],
                    "usage": { "input_tokens": 1, "output_tokens": 1 } } }),
            json!({ "type": "user", "sessionId": S, "timestamp": "2026-11-28T00:00:04.000Z",
                "toolUseResult": { "agentId": "a1", "status": "completed" },
                "message": { "role": "user", "content": [{ "type": "tool_result",
                    "tool_use_id": "toolu_1", "content": "Looks fine." }] } }),
        ],
    );
    write_lines(
        &projects
            .join("-w-app")
            .join(S)
            .join("subagents")
            .join("agent-a1.jsonl"),
        &[
            json!({ "type": "user", "sessionId": S, "agentId": "a1", "isSidechain": true,
                "timestamp": "2026-11-28T00:00:02.600Z",
                "message": { "role": "user", "content": "Check the build" } }),
            json!({ "type": "assistant", "sessionId": S, "agentId": "a1", "isSidechain": true,
                "timestamp": "2026-11-28T00:00:03.000Z",
                "message": { "id": "msg_2", "model": "claude-haiku-5-5", "content": [],
                    "usage": { "input_tokens": 1, "output_tokens": 2 } } }),
        ],
    );

    let mut store = SessionStore::open(&scratch.0.join("cache")).expect("cache");
    let report = sync(&mut store, &projects);
    assert_eq!(report.files_failed, 0, "{:?}", report.failures);
    assert_eq!(report.files_read, 2);

    let sessions = store
        .sessions(&SessionFilter {
            limit: 10,
            ..SessionFilter::default()
        })
        .expect("sessions");
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].session_id, S);
    assert_eq!(sessions[0].cwd.as_deref(), Some("/w/app"));
    assert!(sessions[0].title_range.is_some());

    let mut calls = Vec::new();
    store
        .for_each_call(&CallFilter::default(), |entry| {
            calls.push(entry.call);
            Ok(())
        })
        .expect("calls");
    assert_eq!(calls.len(), 3);
    let first = calls
        .iter()
        .find(|call| call.key == "msg_1")
        .expect("msg_1");
    assert_eq!(first.tokens.cache_write_1h, Some(5));
    assert!(calls
        .iter()
        .any(|call| call.thread_id.as_deref() == Some("a1")));
    // Every call names the prompt before it in its own file: the session's
    // the user's words, the subagent's the task it was given.
    for call in &calls {
        let prompt = call.prompt_range.expect("the prompt");
        assert!(prompt.start < prompt.end && prompt.end <= call.range.start);
    }

    // The session's file names the subagent's kind, its own file its times
    // and what it was asked to do, which reads back as its title.
    let threads = store.threads(AGENT, S).expect("threads");
    assert_eq!(threads.len(), 1);
    let thread = &threads[0];
    assert_eq!(thread.thread_id, "a1");
    assert_eq!(thread.parent_thread_id, None);
    assert_eq!(thread.kind.as_deref(), Some("code-reviewer"));
    assert_eq!(thread.started_at_ms, Some(1_795_824_002_600));
    assert_eq!(thread.updated_at_ms, Some(1_795_824_003_000));
    let (path, range) = thread.title.clone().expect("title");
    let bytes = fs::read(&path).expect("subagent file");
    let lines = String::from_utf8_lossy(&bytes[range.start as usize..range.end as usize])
        .lines()
        .map(str::to_string)
        .collect::<Vec<_>>();
    let titles = records::read(&json!({ "agentID": AGENT, "sourceID": records::SOURCE,
        "mode": "titles", "items": [{ "path": path, "lines": lines }] }))
    .expect("read");
    assert_eq!(titles["items"][0]["title"], "Check the build");

    // Unchanged files are not read again.
    assert_eq!(sync(&mut store, &projects).files_unchanged, 2);
}

/// Reads this computer's real Claude Code sessions into a scratch cache and
/// prints only counts and error codes, never paths or text. Run it after a
/// Claude Code release changes its files:
/// `CLAUDE_SESSIONS_DIR=~/.claude/projects cargo test real_sessions -- --ignored --nocapture`
#[test]
#[ignore = "reads the session files of this computer"]
fn real_sessions_pass_cores_checks() {
    let Some(root) = std::env::var_os("CLAUDE_SESSIONS_DIR").map(PathBuf::from) else {
        panic!("set CLAUDE_SESSIONS_DIR to a Claude Code projects directory");
    };
    let scratch = Scratch::new();
    let mut store = SessionStore::open(&scratch.0.join("cache")).expect("cache");
    let report = sync(&mut store, &root);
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

    // How many sessions and calls carry each field, so a field the CLI
    // renamed shows as a count that dropped.
    let (mut sessions, mut cwd, mut title, mut version, mut offset) = (0, 0, 0, 0, 0);
    let mut home = 0;
    loop {
        let page = store
            .sessions(&SessionFilter {
                offset,
                limit: MAX_SESSIONS_PAGE,
                ..SessionFilter::default()
            })
            .expect("sessions");
        for session in &page {
            sessions += 1;
            cwd += u32::from(session.cwd.is_some());
            // The directory is the project the file is kept under.
            let project = Path::new(&session.path)
                .parent()
                .and_then(Path::file_name)
                .and_then(|name| name.to_str());
            home += u32::from(
                session
                    .cwd
                    .as_deref()
                    .is_some_and(|cwd| project == Some(crate::text::project_key(cwd).as_str())),
            );
            title += u32::from(session.title_range.is_some());
            version += u32::from(session.agent_version.is_some());
        }
        if page.len() < MAX_SESSIONS_PAGE {
            break;
        }
        offset += page.len() as u64;
    }
    let (mut calls, mut model, mut output, mut threads, mut prompted) = (0, 0, 0, 0, 0);
    let (mut cancelled, mut tool_calls) = (0, 0);
    store
        .for_each_call(&CallFilter::default(), |entry| {
            calls += 1;
            prompted += u32::from(entry.call.prompt_range.is_some());
            cancelled += u32::from(entry.call.cancelled);
            tool_calls += entry.call.tool_uses.map_or(0, |uses| u32::from(uses > 0));
            model += u32::from(entry.call.model.is_some());
            output += u32::from(entry.call.tokens.output.is_some_and(|tokens| tokens > 0));
            threads += u32::from(entry.call.thread_id.is_some());
            Ok(())
        })
        .expect("calls");
    // How many subagents the files describe, and with which fields.
    let (mut described, mut parent, mut kind, mut titled, mut offset) = (0, 0, 0, 0, 0);
    loop {
        let page = store
            .sessions(&SessionFilter {
                offset,
                limit: MAX_SESSIONS_PAGE,
                ..SessionFilter::default()
            })
            .expect("sessions");
        for session in &page {
            for thread in store.threads(AGENT, &session.session_id).expect("threads") {
                described += 1;
                parent += u32::from(thread.parent_thread_id.is_some());
                kind += u32::from(thread.kind.is_some());
                titled += u32::from(thread.title.is_some());
            }
        }
        if page.len() < MAX_SESSIONS_PAGE {
            break;
        }
        offset += page.len() as u64;
    }
    println!(
        "sessions {sessions}: cwd {cwd} (the project's {home}) title {title} version {version}; \
         calls {calls}: model {model} output tokens {output} sub-agent {threads} prompt {prompted} cancelled {cancelled} with tool calls {tool_calls}; \
         threads {described}: parent {parent} kind {kind} title {titled}"
    );
    assert!(sessions > 0 && calls > 0);
}
