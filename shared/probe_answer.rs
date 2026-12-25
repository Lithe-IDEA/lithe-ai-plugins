//! The answer to a probe of a provider: what it was for, how it ended, and
//! the models listed.
//!
//! No key, header value or server message reaches the answer: it holds the
//! category, the status, the server's error code and the time taken.

use std::collections::BTreeSet;
use std::time::Instant;

use lithe_plugin_sdk::FunctionError;
use serde_json::{Map, Value};

use crate::configuration::invalid_params;
use crate::names::name_ok;

const FORMAT: &str = "litheAgentProvidersProbe";
/// The longest a probe takes, in milliseconds.
pub const MAX_DURATION_MS: u64 = 30_000;
/// The most models an answer lists, and the largest context window.
const MAX_MODELS: usize = 2048;
const MAX_CONTEXT_WINDOW: u64 = 1_000_000_000;

/// The probes, as the manifest declares them.
#[cfg(test)]
pub const PROBES: [&str; 2] = ["fetchModels", "testConnection"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Probe {
    FetchModels,
    TestConnection,
}

impl Probe {
    /// The `probe` of a request.
    pub fn of(params: &Value) -> Result<Self, FunctionError> {
        match params["probe"].as_str() {
            Some("fetchModels") => Ok(Self::FetchModels),
            Some("testConnection") => Ok(Self::TestConnection),
            _ => Err(invalid_params()),
        }
    }
}

/// How a probe ended.
pub struct Outcome {
    pub category: &'static str,
    pub status: Option<u16>,
    pub code: Option<String>,
    pub duration_ms: u64,
    pub models: Option<Vec<Value>>,
}

impl Outcome {
    /// An end without an answer of the server.
    pub fn unsent(category: &'static str) -> Self {
        Self {
            category,
            status: None,
            code: None,
            duration_ms: 0,
            models: None,
        }
    }

    /// The answer Core takes; `model` is the one a connection test asked.
    pub fn answer(self, model: Option<&str>) -> Value {
        let mut result = Map::new();
        result.insert("category".into(), self.category.into());
        if let Some(status) = self.status {
            result.insert("status".into(), status.into());
        }
        if let Some(code) = self.code {
            result.insert("code".into(), code.into());
        }
        result.insert("durationMs".into(), self.duration_ms.into());
        if let Some(model) = model {
            result.insert("model".into(), model.into());
        }
        let mut answer = Map::new();
        answer.insert("format".into(), FORMAT.into());
        answer.insert("version".into(), 0.into());
        answer.insert("result".into(), Value::Object(result));
        if let Some(models) = self.models {
            answer.insert("models".into(), models.into());
        }
        Value::Object(answer)
    }
}

/// The milliseconds since `started`, at most what Core takes.
pub fn elapsed_ms(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis())
        .unwrap_or(u64::MAX)
        .min(MAX_DURATION_MS)
}

/// The category of a status that is no success; `None` for any other.
pub fn status_category(status: u16) -> Option<&'static str> {
    Some(match status {
        300..=399 => "redirected",
        401 | 403 => "unauthorized",
        404 => "notFound",
        429 => "rateLimited",
        400..=499 => "requestRejected",
        500..=599 => "serverError",
        _ => return None,
    })
}

/// The models of a listing's `items`: the ID `id` finds, the name under the
/// first of `names` and the context window under the first of `windows` that
/// has one. An ID or name Core does not take is left out, an ID listed again
/// is skipped, and at most 2048 are listed.
pub fn listed_models(
    items: &[Value],
    id: impl Fn(&Value) -> Option<&str>,
    names: &[&str],
    windows: &[&str],
) -> Vec<Value> {
    let mut seen = BTreeSet::new();
    let mut models = Vec::new();
    for item in items {
        if models.len() >= MAX_MODELS {
            break;
        }
        let Some(id) = id(item).filter(|id| name_ok(id)) else {
            continue;
        };
        if !seen.insert(id) {
            continue;
        }
        let mut model = Map::new();
        model.insert("id".into(), id.into());
        if let Some(name) = names.iter().find_map(|key| {
            item[*key]
                .as_str()
                .filter(|name| name_ok(name) && *name != id)
        }) {
            model.insert("name".into(), name.into());
        }
        if let Some(tokens) = windows
            .iter()
            .find_map(|key| item[*key].as_u64())
            .filter(|tokens| (1..=MAX_CONTEXT_WINDOW).contains(tokens))
        {
            model.insert("contextWindow".into(), tokens.into());
        }
        models.push(Value::Object(model));
    }
    models
}
