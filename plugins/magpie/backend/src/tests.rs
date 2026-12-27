//! Contract, ledger projection and incremental scan tests.

use super::*;
use serde_json::json;
use std::fs;

#[test]
fn manifest_and_icons_match_the_backend() {
    let package =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../io.github.lithe-idea.magpie");
    let manifest: Value =
        serde_json::from_slice(&fs::read(package.join("plugin.json")).unwrap()).unwrap();
    let projected = agent_adapter::agents_manifest(&manifest);
    let agent = &projected["agents"][0];
    assert_eq!(agent["terminal"]["arguments"], json!(["tui"]));
    let source = &agent["sessionSources"][0];
    assert_eq!(source["scan"], SCAN);
    assert_eq!(source["read"], READ);
    assert_eq!(source["parserVersion"], 2);
    // Converted snapshots are limited to 16 MiB, so the ledger is read directly.
    assert!(source.get("convert").is_none() && source.get("paged").is_none());
    assert_eq!(source["include"], json!(["usage.jsonl", "usage-archive/*.jsonl"]));
    let icon = &manifest["pluginExtensions"]["extensions"][0]["data"]["agents"][0]["icon"];
    for (key, file) in [("svg", "magpie.svg"), ("darkSvg", "magpie-dark.svg")] {
        let svg = fs::read_to_string(package.join("icons").join(file)).unwrap();
        assert_eq!(svg.trim(), icon[key]);
        assert!(svg.starts_with("<svg") && svg.contains("<path "));
    }
    backend().unwrap();
}

fn lines(content: &str) -> Value {
    let mut offset = 0;
    content
        .split_inclusive('\n')
        .map(|line| {
            let value = json!({"offset":offset,"length":line.len(),"text":line.trim_end()});
            offset += line.len();
            value
        })
        .collect()
}

fn scan(content: &str) -> (Value, u64) {
    ledger::scan(&json!({"agentID":"magpie","sourceID":"usage","lines":lines(content)})).unwrap()
}

/// The session a record belongs to, if any.
fn session(record: &Value) -> Option<String> {
    let (result, skipped) = scan(&format!("{record}\n"));
    assert_eq!(skipped, 0);
    Some(result["sessions"][0]["sessionID"].as_str()?.to_owned())
}

#[test]
fn only_named_final_requests_and_exact_native_identities() {
    let t = "2026-01-01T00:00:00Z";
    assert_eq!(
        session(&json!({"t":t,"agent":"codex","rid":"not-a-session"})),
        None
    );
    assert_eq!(
        session(&json!({"t":t,"agent":"pi","session":"s","handed_on":true})),
        None
    );
    let mut r = json!({"agent":"claude-cli/2.1","session":"override","native_session":"a:b",
        "t":"2026-01-01T08:00:00.123456+08:00"});
    assert_eq!(session(&r).unwrap(), "gateway:claude:a:b");
    r["agent"] = "codex".into();
    r["native_session"] = "".into();
    assert_eq!(session(&r).unwrap(), "gateway:codex:override");
    r["session"] = "x".repeat(242).into();
    assert_eq!(session(&r).unwrap().len(), 256);
    for bad in ["x".repeat(243), "a b".into(), "非ASCII".into()] {
        r["session"] = bad.into();
        assert_eq!(scan(&r.to_string()).1, 1);
    }
}

#[test]
fn usage_is_not_a_transcript_and_errors_are_not_exported() {
    let mut record = json!({"t":"2026-01-01T08:00:00.123456+08:00","agent":"codex","session":"abc",
        "model":"alias","served":"actual","req":"auto/m","provider":"p","rid":"r1","kind":"compact",
        "in":20,"out":13,"reasoning":4,"cache_read":18,"cache_write":9,"cache_write_1h":2,
        "ms":105,"ttft_ms":8,"err":"private-error","status":499,"err_type":"agent_canceled",
        "providerAccount":"private-account","callerKeyName":"private-key","body":"private-text"});
    let first = record.to_string();
    record["rid"] = "r2".into();
    record["err_type"] = "timeout".into();
    record["cache_unknown"] = true.into();
    let (result, skipped) = scan(&format!("{first}\n{record}\n"));
    assert_eq!(skipped, 0);
    assert!(!result.to_string().contains("private"));
    assert_eq!(
        result["sessions"],
        json!([{"sessionID":"gateway:codex:abc","startedAtMs":1767225600123_i64,
            "updatedAtMs":1767225600228_i64,"titleRange":{"start":0,"end":first.len()+1}}])
    );
    let call = &result["calls"][0];
    assert_eq!(call["range"], json!({"start":0,"end":first.len()+1}));
    assert_eq!(
        call["tokens"],
        json!({"input":20,"output":13,"reasoning":4,"cacheRead":18,"cacheWrite5m":7,"cacheWrite1h":2})
    );
    assert_eq!(call["model"], "actual");
    assert_eq!(call["requestedModel"], "auto/m");
    assert_eq!(call["firstTokenMs"], 8);
    assert_eq!(call["cancelled"], true);
    assert_eq!(call["compaction"], true);
    assert!(call.get("errorCategory").is_none());
    let failure = &result["calls"][1];
    assert_ne!(call["key"], failure["key"]);
    assert_eq!(failure["errorCategory"], "gatewayError");
    assert!(failure["tokens"].get("cacheRead").is_none());
    let mut input =
        json!({"agentID":"magpie","sourceID":"usage","mode":"titles","items":[{"lines":[first]}]});
    assert_eq!(
        ledger::read(&input).unwrap(),
        json!({"items":[{"title":"Magpie · codex:abc"}]})
    );
    input["mode"] = "messages".into();
    assert_eq!(
        ledger::read(&input).unwrap(),
        json!({"items":[{"messages":[]}]})
    );
}

#[test]
fn interleaved_sessions_are_separated_and_bad_lines_are_only_counted() {
    let row = |session: &str, second: u8| {
        json!({"t":format!("2026-01-01T00:00:{second:02}Z"),"agent":"pi","session":session,"ms":10})
            .to_string()
    };
    let content = [
        row("a", 3),
        "broken".into(),
        row("b", 1),
        String::new(),
        row("a", 2),
    ]
    .join("\n")
        + "\n";
    let (result, skipped) = scan(&content);
    assert_eq!(skipped, 1);
    let start = 1767225600000_i64;
    let sessions = result["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 2);
    assert_eq!(sessions[0]["sessionID"], "gateway:pi:a");
    assert_eq!(sessions[0]["startedAtMs"], start + 2000);
    assert_eq!(sessions[0]["updatedAtMs"], start + 3010);
    assert_eq!(sessions[1]["sessionID"], "gateway:pi:b");
    // Rows without a request or route ID are told apart by where they are.
    let calls = result["calls"].as_array().unwrap();
    assert_eq!(calls.len(), 3);
    assert_ne!(calls[0]["key"], calls[2]["key"]);
    assert_eq!(scan("broken\n").0["sessions"], json!([]));
}

/// Core would take the start in a later chunk for the session's own.
#[test]
fn a_session_reports_its_start_only_in_its_first_chunk() {
    let chunk = |session: &str, minute: u32, state: &Value| {
        let row =
            json!({"t":format!("2026-01-01T00:{minute:02}:00Z"),"agent":"pi","session":session});
        let mut request =
            json!({"agentID":"magpie","sourceID":"usage","lines":lines(&row.to_string())});
        if !state.is_null() {
            request["state"] = state.clone();
        }
        ledger::scan(&request).unwrap().0
    };
    let first = chunk("a", 1, &Value::Null);
    assert!(first["sessions"][0]["startedAtMs"].is_i64());
    let other = chunk("b", 2, &first["state"]);
    assert!(other["sessions"][0]["startedAtMs"].is_i64());
    let again = chunk("a", 3, &other["state"]);
    assert!(again["sessions"][0].get("startedAtMs").is_none());
    assert!(again["sessions"][0]["updatedAtMs"].is_i64());
    let full = Value::from("0123456789ab".repeat(9000));
    let state = &chunk("a", 4, &full)["state"];
    assert!(state.to_string().len() <= 64 << 10);
    assert!(chunk("a", 5, state)["sessions"][0]
        .get("startedAtMs")
        .is_none());
}

/// Core hands over at most 512 KiB of the ledger at a time and takes at most
/// 1 MiB back, also for rows with little besides what is reported.
#[test]
fn a_full_chunk_of_dense_rows_fits_the_result_limit() {
    let mut content = String::new();
    for index in 0.. {
        let row = json!({"t":"2026-01-01T00:00:00Z","agent":"codex","provider":"openai",
            "model":"gpt-6.3","in":12345,"out":678,"cache_read":9999,"cache_write":0,"ms":4321,
            "status":200,"ep":"/v1/responses","route_id":index,
            "session":"019b0000-0000-7000-8000-000000000000"});
        let row = format!("{row}\n");
        if content.len() + row.len() > 512 << 10 {
            break;
        }
        content.push_str(&row);
    }
    let (result, skipped) = scan(&content);
    assert_eq!(skipped, 0);
    let size = result.to_string().len();
    assert!(size < 1 << 20, "{size} bytes");
}
