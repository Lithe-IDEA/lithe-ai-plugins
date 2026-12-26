//! Contract, ledger projection and snapshot regression tests.

use super::*;
use serde_json::json;
use sha2::{Digest, Sha256};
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
    assert_eq!(source["convert"], CONVERT);
    assert_eq!(source["scan"], SCAN);
    assert_eq!(source["read"], READ);
    assert_eq!(source["paged"], true);
    assert_eq!(source["include"], json!(["usage.jsonl"]));
    let icon = &manifest["pluginExtensions"]["extensions"][0]["data"]["agents"][0]["icon"];
    for (key, file) in [("svg", "magpie.svg"), ("darkSvg", "magpie-dark.svg")] {
        let svg = fs::read_to_string(package.join("icons").join(file)).unwrap();
        assert_eq!(svg.trim(), icon[key]);
        assert!(svg.starts_with("<svg") && svg.contains("<path "));
    }
    backend().unwrap();
}

fn project(record: Value) -> Option<(String, String)> {
    ledger::project(record.to_string().as_bytes()).unwrap()
}

fn scan(content: &str) -> Value {
    let mut offset = 0;
    let mut lines = Vec::new();
    for text in content.lines() {
        lines.push(json!({"offset":offset,"length":text.len()+1,"text":text}));
        offset += text.len() + 1;
    }
    ledger::scan(&json!({"agentID":"magpie","sourceID":"usage","lines":lines})).unwrap()
}

#[test]
fn only_named_final_requests_and_exact_native_identities() {
    assert!(ledger::project(b"{}").is_err());
    assert_eq!(
        project(json!({"t":"2026-01-01T00:00:00Z","agent":"codex","rid":"not-a-session"})),
        None
    );
    assert_eq!(
        project(json!({"t":"2026-01-01T00:00:00Z","agent":"pi","session":"s","handed_on":true})),
        None
    );
    let mut r = json!({"agent":"claude-cli/2.1","session":"override","native_session":"a:b",
        "t":"2026-01-01T08:00:00.123456+08:00"});
    assert_eq!(project(r.clone()).unwrap().0, "gateway:claude:a:b");
    r["agent"] = "codex".into();
    r["native_session"] = "".into();
    assert_eq!(project(r.clone()).unwrap().0, "gateway:codex:override");
    r["session"] = "x".repeat(242).into();
    assert_eq!(project(r.clone()).unwrap().0.len(), 256);
    for bad in ["x".repeat(243), "a b".into(), "非ASCII".into()] {
        r["session"] = bad.into();
        assert!(ledger::project(r.to_string().as_bytes()).is_err());
    }
}

#[test]
fn usage_is_not_a_transcript_and_errors_are_not_exported() {
    let mut record = json!({"t":"2026-01-01T08:00:00.123456+08:00","agent":"codex","session":"abc",
        "model":"alias","served":"actual","req":"auto/m","provider":"p","rid":"r1","kind":"compact",
        "in":20,"out":13,"reasoning":4,"cache_read":18,"cache_write":9,"cache_write_1h":2,
        "ms":105,"ttft_ms":8,"err":"private-error","status":499,"err_type":"agent_canceled",
        "providerAccount":"private-account","callerKeyName":"private-key","body":"private-text"});
    let (id, row) = project(record.clone()).unwrap();
    record["rid"] = "r2".into();
    record["err_type"] = "timeout".into();
    record["cache_unknown"] = true.into();
    let (_, second) = project(record).unwrap();
    let header = json!(id).to_string();
    let content = format!("{header}\n{row}\n{second}\n");
    assert!(!content.contains("private"));
    let result = scan(&content);
    let session = &result["sessions"][0];
    assert_eq!(session["sessionID"], "gateway:codex:abc");
    assert_eq!(session["startedAtMs"], 1767225600123_i64);
    assert_eq!(session["updatedAtMs"], 1767225600228_i64);
    assert_eq!(
        session["titleRange"],
        json!({"start":0,"end":header.len()+1})
    );
    let call = &result["calls"][0];
    assert_eq!(
        call["range"],
        json!({"start":header.len()+1,"end":header.len()+row.len()+2})
    );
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
        json!({"agentID":"magpie","sourceID":"usage","mode":"titles","items":[{"lines":[header]}]});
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

struct Fixture(std::path::PathBuf);
impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn paging_freezes_bytes_reuses_exact_digests_and_rejects_stale_cursors() {
    let dir = std::env::temp_dir().join(format!("magpie-test-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let fixture = Fixture(dir);
    let path = fixture.0.join("usage.jsonl");
    let mut data = String::from("invalid\n");
    for index in 1..=5000 {
        data.push_str(
            &json!({"t":"2026-01-01T00:00:00Z","agent":"pi","session":"s","route_id":index,
            "model":"m".repeat(200)})
            .to_string(),
        );
        data.push('\n');
    }
    fs::write(&path, &data).unwrap();
    let pages = snapshot::Pages::default();
    let first = json!({"agentID":"magpie","sourceID":"usage","known":{},"paths":[path]});
    let (mut page, skipped) = pages.convert(first.clone(), || Ok(())).unwrap();
    assert_eq!(skipped, 1);
    assert!(page["nextCursor"].is_string());
    fs::write(&path, "").unwrap();
    let mut known = json!({});
    let mut keys = std::collections::HashSet::new();
    loop {
        assert!(page.to_string().len() <= 1 << 20);
        for file in page["files"].as_array().unwrap() {
            let name = file["name"].as_str().unwrap();
            let content = file["content"].as_str().unwrap();
            assert!(content.ends_with('\n'));
            known[name] = format!("{:x}", Sha256::digest(content)).into();
            let result = scan(content);
            assert!(result.to_string().len() <= 1 << 20);
            for call in result["calls"].as_array().unwrap() {
                assert!(keys.insert(call["key"].clone()));
            }
        }
        let Some(cursor) = page["nextCursor"].as_str() else {
            break;
        };
        let next = json!({"agentID":"magpie","sourceID":"usage","paths":[path],"cursor":cursor});
        page = pages.convert(next.clone(), || Ok(())).unwrap().0;
        assert!(pages.convert(next, || Ok(())).is_err());
    }
    assert_eq!(keys.len(), 5000);
    assert_eq!(
        pages.convert(first.clone(), || Ok(())).unwrap().0,
        json!({"files":[]})
    );
    fs::write(&path, "broken\n").unwrap();
    assert!(pages.convert(first.clone(), || Ok(())).is_err());
    fs::write(&path, &data).unwrap();
    let mut repeat = first;
    repeat["known"] = known.clone();
    let reused = pages.convert(repeat.clone(), || Ok(())).unwrap().0;
    let files = reused["files"].as_array().unwrap();
    assert_eq!(files.len(), known.as_object().unwrap().len());
    assert!(files
        .iter()
        .all(|f| f["unchanged"] == true && f.get("content").is_none()));
    assert_eq!(fs::read_to_string(path).unwrap(), data);
    assert!(matches!(
        pages.convert(repeat, || Err(lithe_plugin_sdk::FunctionError::Cancelled)),
        Err(lithe_plugin_sdk::FunctionError::Cancelled)
    ));
}
