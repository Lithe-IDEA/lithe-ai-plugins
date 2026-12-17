//! Only project request metadata. Magpie's usage ledger is not a transcript.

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

// The paged contract limits the entire snapshot, not just each RPC. Store the
// session ID once in a header, and a fixed-order JSON array per request. Keep
// this layout in sync with project() and bump parserVersion when changing it.
type Row<S> = (
    i64,
    i64,
    S,
    S,
    S,
    S,
    S,
    S,
    S,
    [u64; 6],
    u64,
    u64,
    bool,
    bool,
    S,
);

/// None means a non-session request or an intermediate attempt, not a failure.
pub fn project(line: &[u8]) -> Result<Option<(String, String)>, ()> {
    let r: Record = serde_json::from_slice(line).map_err(|_| ())?;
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
    let outcome = if r.status == 499
        && (r.err_type == "agent_canceled" || r.err == "the agent canceled the request")
    {
        "cancelled"
    } else if r.status >= 400 || !r.err.is_empty() {
        "gatewayError"
    } else {
        ""
    };
    let model = if token(&r.served) {
        &r.served
    } else {
        label(&r.model)
    };
    let hourly = r.cache_write_1h.min(r.cache_write);
    let counts = [
        r.input,
        r.out,
        r.cache_read,
        r.cache_write - hourly,
        hourly,
        r.reasoning.min(r.out),
    ];
    if counts
        .iter()
        .chain([&r.ms, &r.ttft_ms])
        .any(|n| *n > i64::MAX as u64)
    {
        return Err(());
    }
    let row: Row<&str> = (
        at,
        r.route_id,
        label(&r.rid),
        label(&r.req),
        model,
        label(&r.provider),
        label(&r.effort),
        label(&r.kind),
        label(&r.subagent),
        counts,
        r.ms,
        r.ttft_ms,
        r.cache_unknown,
        r.compaction.unwrap_or(r.kind == "compact"),
        outcome,
    );
    Ok(Some((id, serde_json::to_string(&row).map_err(|_| ())?)))
}

fn range(line: &Value) -> Result<Value, FunctionError> {
    let start = line["offset"].as_u64().ok_or_else(invalid)?;
    let length = line["length"]
        .as_u64()
        .filter(|n| *n > 0)
        .ok_or_else(invalid)?;
    Ok(json!({"start": start, "end": start.checked_add(length).ok_or_else(invalid)?}))
}

fn header(text: &str) -> Result<String, FunctionError> {
    let id: String = serde_json::from_str(text).map_err(|_| invalid())?;
    if !token(&id) || !id.starts_with("gateway:") {
        return Err(invalid());
    }
    Ok(id)
}

pub fn scan(params: &Value) -> Result<Value, FunctionError> {
    check_source(params)?;
    let (first, records) = params["lines"]
        .as_array()
        .and_then(|lines| lines.split_first())
        .ok_or_else(invalid)?;
    let id = header(first["text"].as_str().ok_or_else(invalid)?)?;
    let mut session = json!({"sessionID":id, "titleRange":range(first)?});
    let mut calls = Vec::with_capacity(records.len());
    let mut started = i64::MAX;
    let mut updated = i64::MIN;
    for line in records {
        let text = line["text"].as_str().ok_or_else(invalid)?;
        let (
            at,
            route,
            rid,
            requested,
            model,
            provider,
            effort,
            kind,
            thread,
            counts,
            ms,
            ttft,
            unknown,
            compact,
            outcome,
        ): Row<String> = serde_json::from_str(text).map_err(|_| invalid())?;
        started = started.min(at);
        updated = updated.max(at.saturating_add(ms as i64));
        // Route IDs are local to a ledger, request IDs to a provider. Scope
        // them to the conversation and retain separate legacy rows by offset.
        let identity = if !rid.is_empty() {
            format!("rid:{provider}:{rid}")
        } else if route != 0 {
            format!("route:{route}:{at}")
        } else {
            format!("legacy:{text}:{}", line["offset"])
        };
        let key = Sha256::new()
            .chain_update(&id)
            .chain_update([0])
            .chain_update(identity)
            .finalize();
        let [input, output, read, short, hourly, reasoning] = counts;
        let mut tokens = json!({"input":input,"output":output,"reasoning":reasoning});
        if !unknown {
            tokens["cacheRead"] = read.into();
            tokens["cacheWrite5m"] = short.into();
            tokens["cacheWrite1h"] = hourly.into();
        }
        let mut call = json!({"key":format!("{key:x}"),"sessionID":id,"startedAtMs":at,
            "tokens":tokens,"durationMs":ms,"compaction":compact,"range":range(line)?});
        for (field, value) in [
            ("requestID", rid),
            ("requestedModel", requested),
            ("model", model),
            ("provider", provider),
            ("effort", effort),
            ("purpose", kind),
            ("threadID", thread),
        ] {
            if !value.is_empty() {
                call[field] = value.into();
            }
        }
        if ttft > 0 {
            call["firstTokenMs"] = ttft.into();
        }
        match outcome.as_str() {
            "cancelled" => call["cancelled"] = true.into(),
            "gatewayError" => call["errorCategory"] = outcome.into(),
            "" => (),
            _ => return Err(invalid()),
        }
        calls.push(call);
    }
    if !calls.is_empty() {
        session["startedAtMs"] = started.into();
        session["updatedAtMs"] = updated.into();
    }
    Ok(json!({"sessions":[session],"calls":calls,"spans":[]}))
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
            let title = item["lines"][0].as_str().and_then(|text| header(text).ok());
            items.push(match title {
                Some(id) => json!({"title":format!("Magpie · {}", &id["gateway:".len()..])}),
                None => json!({}),
            });
        } else {
            items.push(json!({"messages":[]}));
        }
    }
    Ok(json!({"items":items}))
}
