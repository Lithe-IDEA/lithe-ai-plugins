//! Only project request metadata. Magpie's usage ledger is not a transcript.

use std::collections::{BTreeMap, HashSet};

use chrono::DateTime;
use lithe_plugin_sdk::FunctionError;
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::{check_source, invalid};

#[derive(Default, Deserialize)]
#[serde(default)]
struct Record {
    t: String,
    agent: String,
    session: String,
    native_session: String,
    handed_on: bool,
    route_id: i64,
    rid: String,
    req: String,
    model: String,
    served: String,
    provider: String,
    effort: String,
    kind: String,
    subagent: String,
    compaction: Option<bool>,
    #[serde(rename = "in")]
    input: u64,
    out: u64,
    cache_read: u64,
    cache_write: u64,
    cache_write_1h: u64,
    cache_unknown: bool,
    reasoning: u64,
    ms: u64,
    ttft_ms: u64,
    status: u16,
    err: String,
    err_type: String,
}

fn token(s: &str) -> bool {
    !s.is_empty() && s.len() <= 256 && s.bytes().all(|b| b.is_ascii_graphic())
}

fn label(s: &str) -> &str {
    if token(s) {
        s
    } else {
        ""
    }
}

fn agent_id(agent: &str) -> String {
    let name = agent
        .trim()
        .split(['/', ' '])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    match name.as_str() {
        "claude-code" | "claude-cli" | "claudecode" => "claude".into(),
        "codex_cli_rs" | "codex-cli" | "codex_tui" => "codex".into(),
        "pi-coding-agent" => "pi".into(),
        "agy" | "antigravity-cli" => "antigravity".into(),
        "" => "other".into(),
        _ => name,
    }
}

pub struct Request {
    session: String,
    started: i64,
    updated: i64,
    call: Value,
}

/// None means a non-session request or an intermediate attempt, not a failure.
pub fn project(line: &str) -> Result<Option<Request>, ()> {
    let r: Record = serde_json::from_str(line).map_err(|_| ())?;
    if r.t.is_empty() {
        return Err(());
    }
    let native = if r.native_session.is_empty() {
        &r.session
    } else {
        &r.native_session
    };
    if native.is_empty() || r.handed_on {
        return Ok(None);
    }
    let agent = agent_id(&r.agent);
    let id = format!("gateway:{agent}:{native}");
    if agent.contains(':') || !token(&id) {
        return Err(());
    }
    let at = DateTime::parse_from_rfc3339(&r.t)
        .map_err(|_| ())?
        .timestamp_millis();
    let model = if token(&r.served) {
        &r.served
    } else {
        label(&r.model)
    };
    if [
        r.input,
        r.out,
        r.cache_read,
        r.cache_write,
        r.reasoning,
        r.ms,
        r.ttft_ms,
    ]
    .iter()
    .any(|n| *n > i64::MAX as u64)
    {
        return Err(());
    }
    let mut tokens = json!({"input":r.input,"output":r.out,"reasoning":r.reasoning.min(r.out)});
    if !r.cache_unknown {
        let hourly = r.cache_write_1h.min(r.cache_write);
        tokens["cacheRead"] = r.cache_read.into();
        tokens["cacheWrite5m"] = (r.cache_write - hourly).into();
        tokens["cacheWrite1h"] = hourly.into();
    }
    // Route IDs are local to a ledger, request IDs to a provider. Scope them
    // to the conversation. scan() keys the rows that have neither by offset.
    let (rid, provider) = (label(&r.rid), label(&r.provider));
    let identity = if !rid.is_empty() {
        format!("rid:{provider}:{rid}")
    } else if r.route_id != 0 {
        format!("route:{}:{at}", r.route_id)
    } else {
        String::new()
    };
    let mut call = json!({"key":identity,"sessionID":id,"startedAtMs":at,"tokens":tokens,
        "durationMs":r.ms,"compaction":r.compaction.unwrap_or(r.kind == "compact")});
    for (field, value) in [
        ("requestID", rid),
        ("requestedModel", label(&r.req)),
        ("model", model),
        ("provider", provider),
        ("effort", label(&r.effort)),
        ("purpose", label(&r.kind)),
        ("threadID", label(&r.subagent)),
    ] {
        if !value.is_empty() {
            call[field] = value.into();
        }
    }
    if r.ttft_ms > 0 {
        call["firstTokenMs"] = r.ttft_ms.into();
    }
    if r.status == 499
        && (r.err_type == "agent_canceled" || r.err == "the agent canceled the request")
    {
        call["cancelled"] = true.into();
    } else if r.status >= 400 || !r.err.is_empty() {
        call["errorCategory"] = "gatewayError".into();
    }
    Ok(Some(Request {
        session: id,
        started: at,
        updated: at.saturating_add(r.ms as i64),
        call,
    }))
}

fn range(line: &Value) -> Result<(u64, Value), FunctionError> {
    let start = line["offset"].as_u64().ok_or_else(invalid)?;
    let length = line["length"]
        .as_u64()
        .filter(|n| *n > 0)
        .ok_or_else(invalid)?;
    let end = start.checked_add(length).ok_or_else(invalid)?;
    Ok((start, json!({"start": start, "end": end})))
}

/// Core replaces a session's start with each later one it is given, so the start
/// is reported once. The state is the short digests of the sessions already
/// reported, the most recent last; 5000 of them stay below Core's 64 KiB.
const SEEN_CHARS: usize = 12;
const MAX_SEEN: usize = 5000;

fn seen(state: &Value) -> Vec<String> {
    let text = state.as_str().filter(|s| s.is_ascii()).unwrap_or_default();
    text.as_bytes()
        .as_chunks::<SEEN_CHARS>()
        .0
        .iter()
        .map(|digest| String::from_utf8_lossy(digest).into_owned())
        .collect()
}

/// Core passes only the lines added since the last sync, in bounded chunks, so
/// neither the size of the ledger nor the number of sessions is limited here.
/// Also returns how many lines are not ledger records.
pub fn scan(params: &Value) -> Result<(Value, u64), FunctionError> {
    check_source(params)?;
    let lines = params["lines"].as_array().ok_or_else(invalid)?;
    let mut sessions: BTreeMap<String, (i64, i64, Value)> = BTreeMap::new();
    let mut calls = Vec::with_capacity(lines.len());
    let mut skipped = 0;
    for line in lines {
        let text = line["text"].as_str().ok_or_else(invalid)?;
        let (offset, range) = range(line)?;
        if text.trim().is_empty() {
            continue;
        }
        let request = match project(text) {
            Ok(Some(request)) => request,
            Ok(None) => continue,
            Err(()) => {
                skipped += 1;
                continue;
            }
        };
        let mut call = request.call;
        let identity = match call["key"].as_str() {
            Some(key) if !key.is_empty() => key.to_owned(),
            _ => format!("offset:{offset}"),
        };
        let key = Sha256::new()
            .chain_update(&request.session)
            .chain_update([0])
            .chain_update(identity)
            .finalize();
        call["key"] = format!("{key:x}").into();
        call["range"] = range.clone();
        calls.push(call);
        sessions
            .entry(request.session)
            .and_modify(|(started, updated, _)| {
                *started = request.started.min(*started);
                *updated = request.updated.max(*updated);
            })
            .or_insert((request.started, request.updated, range));
    }
    let mut known = seen(&params["state"]);
    let earlier: HashSet<String> = known.iter().cloned().collect();
    let mut current = Vec::with_capacity(sessions.len());
    let sessions: Vec<Value> = sessions
        .into_iter()
        .map(|(id, (started, updated, range))| {
            let mut digest = format!("{:x}", Sha256::digest(&id));
            digest.truncate(SEEN_CHARS);
            let mut session = json!({"sessionID":id,"updatedAtMs":updated,"titleRange":range});
            if !earlier.contains(&digest) {
                session["startedAtMs"] = started.into();
            }
            current.push(digest);
            session
        })
        .collect();
    let now: HashSet<&String> = current.iter().collect();
    known.retain(|digest| !now.contains(digest));
    known.extend(current);
    let state = known
        .split_off(known.len().saturating_sub(MAX_SEEN))
        .concat();
    Ok((
        json!({"sessions":sessions,"calls":calls,"spans":[],"state":state}),
        skipped,
    ))
}

pub fn read(params: &Value) -> Result<Value, FunctionError> {
    check_source(params)?;
    let titles = match params["mode"].as_str() {
        Some("titles") => true,
        Some("messages") => false,
        _ => return Err(invalid()),
    };
    let mut items = Vec::new();
    for item in params["items"].as_array().ok_or_else(invalid)? {
        if titles {
            let request = item["lines"][0]
                .as_str()
                .and_then(|text| project(text).ok().flatten());
            items.push(match request {
                Some(r) => json!({"title":format!("Magpie · {}", &r.session["gateway:".len()..])}),
                None => json!({}),
            });
        } else {
            items.push(json!({"messages":[]}));
        }
    }
    Ok(json!({"items":items}))
}
