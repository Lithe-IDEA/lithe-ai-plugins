//! Codex's session files read through Core's own session cache.

use std::fs;
use std::path::{Path, PathBuf};

use lithe_agent_sessions::stats::SpeedRanker;
use lithe_agent_sessions::{
    discover, CallFilter, SessionFilter, SessionSource, SessionStore, SyncReport, MAX_SESSIONS_PAGE,
};
use serde_json::{json, Value};

use crate::scratch::Scratch;
use crate::store::{self, write_lines, Declared};
use crate::{launch::AGENT, records};

/// Syncs the session directories of the Codex home `home`, as the manifest
/// declares them.
fn sync(store: &mut SessionStore, home: &Path) -> SyncReport {
    let declared = |dir, source| Declared {
        source,
        root: home.join(dir),
        include: "**/*.jsonl",
    };
    store::sync(
        store,
        &[
            declared("sessions", records::SOURCES[0]),
            declared("archived_sessions", records::SOURCES[1]),
        ],
    )
}

const S: &str = "019ac8f2-0000-7000-8000-000000000001";
const SUB: &str = "019ac8f2-0000-7000-8000-000000000002";
const OLD: &str = "019ac8f2-0000-7000-8000-000000000003";

fn line(at: &str, kind: &str, payload: Value) -> Value {
    json!({ "timestamp": at, "type": kind, "payload": payload })
}

fn usage(at: &str, response: &str, thread: &str) -> Value {
    line(
        at,
        "token_usage_record",
        json!({ "response_id": response, "session_id": S, "thread_id": thread,
            "turn_id": "t1", "usage": { "input_tokens": 100, "cached_input_tokens": 60,
                "output_tokens": 30, "reasoning_output_tokens": 10, "total_tokens": 130 } }),
    )
}

#[test]
fn cores_cache_accepts_every_record() {
    let scratch = Scratch::new("codex-cache");
    let home = scratch.join("codex");
    let day = home.join("sessions/2026/11/28");
    // The subagent's file sorts first: its calls reach the cache before the
    // session they belong to.
    write_lines(
        &day.join(format!("rollout-2026-11-28T00-00-00-{SUB}.jsonl")),
        &[
            line(
                "2026-11-28T00:00:05.000Z",
                "session_meta",
                json!({ "id": SUB, "session_id": S, "parent_thread_id": S, "cwd": "/w/app",
                    "source": { "subagent": { "thread_spawn": { "parent_thread_id": S,
                        "depth": 1, "agent_role": "explorer" } } } }),
            ),
            line(
                "2026-11-28T00:00:05.000Z",
                "turn_context",
                json!({ "model": "gpt-5.5-mini" }),
            ),
            usage("2026-11-28T00:00:06.000Z", "resp_s", SUB),
        ],
    );
    write_lines(
        &day.join(format!("rollout-2026-11-28T00-00-01-{S}.jsonl")),
        &[
            line(
                "2026-11-28T00:00:01.000Z",
                "session_meta",
                json!({ "id": S, "session_id": S, "cwd": "/w/app", "cli_version": "0.172.0",
                    "model_provider": "openai" }),
            ),
            line(
                "2026-11-28T00:00:01.000Z",
                "turn_context",
                json!({ "model": "gpt-5.5", "effort": "high" }),
            ),
            line(
                "2026-11-28T00:00:02.000Z",
                "event_msg",
                json!({ "type": "item_completed", "thread_id": S, "item": {
                    "type": "UserMessage", "id": "u1",
                    "content": [{ "type": "text", "text": "Fix the build" }] } }),
            ),
            usage("2026-11-28T00:00:03.000Z", "resp_1", S),
        ],
    );
    write_lines(
        &home.join(format!(
            "archived_sessions/rollout-2026-11-01T00-00-00-{OLD}.jsonl"
        )),
        &[
            line(
                "2026-11-01T00:00:00.000Z",
                "session_meta",
                json!({ "id": OLD, "cwd": "/w/old", "cli_version": "0.120.0" }),
            ),
            line(
                "2026-11-01T00:00:01.000Z",
                "event_msg",
                json!({ "type": "user_message", "message": "Old question" }),
            ),
        ],
    );

    let mut store = SessionStore::open(&scratch.join("cache")).expect("cache");
    let report = sync(&mut store, &home);
    assert_eq!(report.files_failed, 0, "{:?}", report.failures);
    assert_eq!(report.files_read, 3);

    let sessions = store
        .sessions(&SessionFilter {
            limit: 10,
            ..SessionFilter::default()
        })
        .expect("sessions");
    assert_eq!(sessions.len(), 2);
    let session = sessions
        .iter()
        .find(|session| session.session_id == S)
        .expect("the session");
    assert_eq!(session.cwd.as_deref(), Some("/w/app"));
    assert_eq!(session.agent_version.as_deref(), Some("0.172.0"));
    assert!(session.title_range.is_some());
    let old = sessions
        .iter()
        .find(|session| session.session_id == OLD)
        .expect("the archived session");
    assert!(old.title_range.is_some());

    let mut calls = Vec::new();
    store
        .for_each_call(&CallFilter::default(), |entry| {
            calls.push(entry.call);
            Ok(())
        })
        .expect("calls");
    assert_eq!(calls.len(), 2);
    let sub = calls
        .iter()
        .find(|call| call.thread_id.is_some())
        .expect("the subagent's call");
    assert_eq!(sub.thread_id.as_deref(), Some(SUB));
    assert_eq!(sub.model.as_deref(), Some("gpt-5.5-mini"));
    assert!(calls
        .iter()
        .all(|call| call.tokens.input == Some(40) && call.tokens.cache_read == Some(60)));
    // The session's call names the prompt of its turn; the subagent's turn
    // began without one.
    let main = calls
        .iter()
        .find(|call| call.thread_id.is_none())
        .expect("the session's call");
    let prompt = main.prompt_range.expect("the prompt");
    assert!(prompt.start < prompt.end && prompt.end <= main.range.start);
    assert!(sub.prompt_range.is_none());

    // The subagent's file describes its thread: started by the main thread,
    // as an explorer.
    let threads = store.threads(AGENT, S).expect("threads");
    assert_eq!(threads.len(), 1);
    assert_eq!(threads[0].thread_id, SUB);
    assert_eq!(threads[0].parent_thread_id, None);
    assert_eq!(threads[0].kind.as_deref(), Some("explorer"));
    assert_eq!(threads[0].started_at_ms, Some(1_795_824_005_000));
    assert_eq!(threads[0].updated_at_ms, Some(1_795_824_006_000));

    // Unchanged files are not read again.
    assert_eq!(sync(&mut store, &home).files_unchanged, 3);
}

#[test]
fn a_turn_completed_after_a_sync_times_its_call_in_cores_cache() {
    let scratch = Scratch::new("codex-cache");
    let home = scratch.join("codex");
    let file = home.join(format!(
        "sessions/2026/11/28/rollout-2026-11-28T00-00-01-{S}.jsonl"
    ));
    let mut lines = vec![
        line(
            "2026-11-28T00:00:01.000Z",
            "session_meta",
            json!({ "id": S, "session_id": S, "cwd": "/w/app", "model_provider": "openai" }),
        ),
        line(
            "2026-11-28T00:00:01.000Z",
            "turn_context",
            json!({ "model": "gpt-5.5", "effort": "high" }),
        ),
        line(
            "2026-11-28T00:00:05.000Z",
            "token_usage_record",
            json!({ "response_id": "resp_1", "session_id": S, "thread_id": S, "turn_id": "t1",
                "usage": { "input_tokens": 100, "cached_input_tokens": 60,
                    "output_tokens": 600, "reasoning_output_tokens": 0, "total_tokens": 700 } }),
        ),
    ];
    write_lines(&file, &lines);
    let mut store = SessionStore::open(&scratch.join("cache")).expect("cache");
    let report = sync(&mut store, &home);
    assert_eq!(report.files_failed, 0, "{:?}", report.failures);

    // Codex appends the turn's end; the next sync reads only that line.
    lines.push(line(
        "2026-11-28T00:00:05.100Z",
        "event_msg",
        json!({ "type": "task_complete", "turn_id": "t1", "duration_ms": 4000,
            "time_to_first_token_ms": 1500, "last_agent_message": "Done." }),
    ));
    write_lines(&file, &lines);
    let report = sync(&mut store, &home);
    assert_eq!(report.files_failed, 0, "{:?}", report.failures);
    assert_eq!(report.files_read, 1);

    let mut calls = Vec::new();
    store
        .for_each_call(&CallFilter::default(), |entry| {
            calls.push(entry.call);
            Ok(())
        })
        .expect("calls");
    assert_eq!(calls.len(), 1, "the later report replaces the call");
    assert_eq!(calls[0].duration_ms, Some(4000));
    assert_eq!(calls[0].first_token_ms, Some(1500));
    assert_eq!(calls[0].tokens.output, Some(600));
    let mut ranker = SpeedRanker::default();
    for call in &calls {
        ranker.add(call);
    }
    let ranks = ranker.finish();
    assert_eq!(ranks.len(), 1);
    assert_eq!(ranks[0].model, "gpt-5.5");
    assert!((ranks[0].median_tokens_per_second - 240.0).abs() < 1e-9);
    assert!(!ranks[0].lower_bound);
}

/// Reads this computer's real Codex sessions into a scratch cache and prints
/// only counts and error codes, never paths or text. Run it after a Codex
/// release changes its files:
/// `CODEX_DIR=~/.codex cargo test real_sessions -- --ignored --nocapture`
#[test]
#[ignore = "reads the session files of this computer"]
fn real_sessions_pass_cores_checks() {
    let Some(home) = std::env::var_os("CODEX_DIR").map(PathBuf::from) else {
        panic!("set CODEX_DIR to a Codex home directory");
    };
    let scratch = Scratch::new("codex-cache");
    let mut store = SessionStore::open(&scratch.join("cache")).expect("cache");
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

    // How many subagent files start with history inherited from the thread
    // they forked from, and how many records that history holds; the scan
    // skips those records.
    let (mut fork_files, mut inherited) = (0, 0);
    for dir in ["sessions", "archived_sessions"] {
        let found = discover(&SessionSource {
            root: home.join(dir),
            include: vec!["**/*.jsonl".into()],
        })
        .expect("discover");
        for file in found.files {
            let text = fs::read_to_string(&file).expect("session file");
            let mut lines = text
                .lines()
                .filter_map(|line| serde_json::from_str::<Value>(line).ok());
            let Some(start) = lines
                .next()
                .and_then(|first| first["payload"]["subagent_history_start_ordinal"].as_u64())
            else {
                continue;
            };
            fork_files += 1;
            inherited += lines
                .filter(|line| {
                    line["ordinal"].as_u64().is_some_and(|at| at < start)
                        || line["metadata"]["inherited_user_message"] == true
                })
                .count();
        }
    }
    println!("fork files {fork_files}: inherited records {inherited}");

    // How many sessions and calls carry each field, so a field the CLI
    // renamed shows as a count that dropped.
    let (mut sessions, mut cwd, mut title, mut version, mut forked, mut offset) =
        (0, 0, 0, 0, 0, 0);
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
            title += u32::from(session.title_range.is_some());
            version += u32::from(session.agent_version.is_some());
            forked += u32::from(session.parent_session_id.is_some());
        }
        if page.len() < MAX_SESSIONS_PAGE {
            break;
        }
        offset += page.len() as u64;
    }
    let (mut calls, mut model, mut output, mut threads, mut provider) = (0, 0, 0, 0, 0);
    let (mut timed, mut first_token, mut prompted) = (0, 0, 0);
    let mut ranker = SpeedRanker::default();
    let (mut cancelled, mut tool_calls) = (0, 0);
    store
        .for_each_call(&CallFilter::default(), |entry| {
            calls += 1;
            model += u32::from(entry.call.model.is_some());
            output += u32::from(entry.call.tokens.output.is_some_and(|tokens| tokens > 0));
            threads += u32::from(entry.call.thread_id.is_some());
            provider += u32::from(entry.call.provider.is_some());
            timed += u32::from(entry.call.duration_ms.is_some());
            first_token += u32::from(entry.call.first_token_ms.is_some());
            prompted += u32::from(entry.call.prompt_range.is_some());
            cancelled += u32::from(entry.call.cancelled);
            tool_calls += entry.call.tool_uses.map_or(0, |uses| u32::from(uses > 0));
            ranker.add(&entry.call);
            Ok(())
        })
        .expect("calls");
    let ranked: u64 = ranker.finish().iter().map(|rank| rank.calls).sum();
    // How many sessions' subagent files describe their threads, and with
    // which fields.
    let (mut described, mut parent, mut kind) = (0, 0, 0);
    let mut offset = 0;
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
            }
        }
        if page.len() < MAX_SESSIONS_PAGE {
            break;
        }
        offset += page.len() as u64;
    }
    println!(
        "sessions {sessions}: cwd {cwd} title {title} version {version} forked {forked}; \
         calls {calls}: model {model} provider {provider} output tokens {output} sub-agent {threads} \
         timed {timed} first token {first_token} ranked {ranked} prompt {prompted} cancelled {cancelled} with tool calls {tool_calls}; \
         threads {described}: parent {parent} kind {kind}"
    );
    assert!(sessions > 0);
}
