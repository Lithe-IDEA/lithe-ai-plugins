//! Pi's session files read through Core's own session cache.

use std::fs;
use std::path::{Path, PathBuf};

use lithe_agent_sessions::{
    CallFilter, SessionFilter, SessionStore, SyncReport, MAX_SESSIONS_PAGE,
};
use serde_json::{json, Value};

use crate::launch::{AGENT, OMP_AGENT};
use crate::records;
use crate::scratch::Scratch;
use crate::store::{self, write_lines, Declared};

/// Syncs the session directory of the agent home `home`, as the manifest
/// declares it.
fn sync(store: &mut SessionStore, home: &Path) -> SyncReport {
    let declared = Declared {
        source: records::SOURCES[0],
        root: home.join("sessions"),
        include: "**/*.jsonl",
    };
    store::sync(store, &[declared])
}

/// Syncs the session directory of the Oh My Pi agent directory `home`.
fn sync_omp(store: &mut SessionStore, home: &Path) -> SyncReport {
    let declared = Declared {
        source: records::OMP_SOURCES[0],
        root: home.join("sessions"),
        include: "**/*.jsonl",
    };
    store::sync_agent(store, OMP_AGENT, &[declared])
}

const S: &str = "01a22786-3119-737e-9fe8-5c7e35ab0732";

fn line(at: &str, value: Value) -> Value {
    let mut value = value;
    value["timestamp"] = json!(at);
    value
}

#[test]
fn cores_cache_accepts_every_record() {
    let scratch = Scratch::new("pi-cache");
    let home = scratch.join("pi");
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

    let mut store = SessionStore::open(&scratch.join("cache")).expect("cache");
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

#[test]
fn cores_cache_folds_an_oh_my_pi_subagent_into_its_session() {
    const SUBAGENT: &str = "01a27e76-e8b4-70d9-96c0-14218e364b7e";
    let scratch = Scratch::new("omp-cache");
    let home = scratch.join(".omp/agent");
    let directory = home.join(format!("sessions/-w/2026-12-16T10-00-00-000Z_{S}"));
    let at = "2026-12-16T10:00:00.000Z";
    let file = |id: &str, extra: Value| {
        let mut lines = vec![
            json!({ "type": "title", "v": 1, "title": "Fix the build", "updatedAt": at }),
            line(
                at,
                json!({ "type": "session", "version": 3, "id": id, "cwd": "/w" }),
            ),
        ];
        lines.extend(extra.as_array().expect("lines").iter().cloned());
        lines.push(line(
            at,
            json!({ "type": "message", "id": "a1", "message": { "role": "assistant",
                "content": [{ "type": "text", "text": "Done." }], "model": "m1", "provider": "p",
                "responseId": format!("r-{id}"), "usage": { "input": 10, "output": 3 },
                "stopReason": "stop", "duration": 1200.5, "ttft": 300.1 } }),
        ));
        lines
    };
    write_lines(&directory.with_extension("jsonl"), &file(S, json!([])));
    write_lines(
        &directory.join("0-Review.jsonl"),
        &file(
            SUBAGENT,
            json!([line(
                at,
                json!({ "type": "session_init", "agent": "reviewer" })
            )]),
        ),
    );

    let mut store = SessionStore::open(&scratch.join("cache")).expect("cache");
    let report = sync_omp(&mut store, &home);
    assert_eq!(report.files_failed, 0, "{:?}", report.failures);
    assert_eq!((report.sessions, report.calls), (1, 2));
    let threads = store.threads(OMP_AGENT, S).expect("threads");
    assert_eq!(threads.len(), 1);
    assert_eq!(threads[0].thread_id, SUBAGENT);
}

/// Reads this computer's real Oh My Pi sessions as the test below does Pi's:
/// `OMP_AGENT_DIR=~/.omp/agent cargo test real_omp -- --ignored --nocapture`
#[test]
#[ignore = "reads the session files of this computer"]
fn real_omp_sessions_pass_cores_checks() {
    let home = std::env::var_os("OMP_AGENT_DIR").map(PathBuf::from);
    let home = home.expect("set OMP_AGENT_DIR to the agent directory, such as ~/.omp/agent");
    let scratch = Scratch::new("omp-cache");
    let mut store = SessionStore::open(&scratch.join("cache")).expect("cache");
    let report = sync_omp(&mut store, &home);
    let sessions = store
        .sessions(&SessionFilter {
            limit: MAX_SESSIONS_PAGE,
            ..SessionFilter::default()
        })
        .expect("sessions");
    let threads: usize = sessions
        .iter()
        .map(|session| {
            let threads = store.threads(OMP_AGENT, &session.session_id);
            threads.expect("threads").len()
        })
        .sum();
    println!(
        "files {} failed {} skipped lines {} sessions {} threads {threads} calls {}",
        report.files_listed,
        report.files_failed,
        report.skipped_lines,
        report.sessions,
        report.calls,
    );
    assert_eq!(report.files_failed, 0);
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
    let scratch = Scratch::new("pi-cache");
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
