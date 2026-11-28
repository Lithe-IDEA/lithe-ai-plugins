//! Reads the answer of `lithe/host/agents/usage`. Fields this version does
//! not know are ignored and missing optional ones count as absent, so a
//! newer Core answer still reads.

use serde_json::Value;

/// How the summaries are grouped, the `groupBy` param.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Group {
    Day,
    Agent,
    Model,
}

impl Group {
    pub const ALL: [Group; 3] = [Group::Day, Group::Agent, Group::Model];

    pub fn id(self) -> &'static str {
        match self {
            Group::Day => "day",
            Group::Agent => "agent",
            Group::Model => "model",
        }
    }

    pub fn parse(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|group| group.id() == id)
    }
}

/// What one summary row sums.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Key {
    Day(String),
    /// `<pluginID>/<agentID>`.
    Agent(String),
    /// `None` for calls whose model the records do not name.
    Model(Option<String>),
    Other,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tokens {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub reasoning: u64,
}

impl Tokens {
    fn add(&mut self, other: &Tokens) {
        self.input = self.input.saturating_add(other.input);
        self.output = self.output.saturating_add(other.output);
        self.cache_read = self.cache_read.saturating_add(other.cache_read);
        self.cache_write = self.cache_write.saturating_add(other.cache_write);
        self.reasoning = self.reasoning.saturating_add(other.reasoning);
    }

    /// Cache reads over all input sent, Core's own formula, for a total
    /// that Core did not compute.
    pub fn cache_hit_rate(&self) -> Option<f64> {
        let sent = self
            .input
            .saturating_add(self.cache_read)
            .saturating_add(self.cache_write);
        (sent > 0).then(|| self.cache_read as f64 / sent as f64)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Cost {
    pub usd: f64,
    pub priced_calls: u64,
    pub approximate_calls: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Summary {
    pub key: Key,
    pub calls: u64,
    pub failed_calls: u64,
    pub tokens: Tokens,
    pub cache_hit_rate: Option<f64>,
    pub cost: Option<Cost>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Speed {
    pub model: Option<String>,
    pub calls: u64,
    pub median_tokens_per_second: f64,
    pub lower_bound: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Window {
    pub id: String,
    pub label: Option<String>,
    pub used_percent: f64,
    pub window_minutes: Option<u64>,
    pub resets_at_ms: Option<i64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RateLimits {
    /// `<pluginID>/<agentID>`.
    pub agent: String,
    pub at_ms: Option<i64>,
    pub plan: Option<String>,
    pub windows: Vec<Window>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Usage {
    pub summaries: Vec<Summary>,
    pub speeds: Vec<Speed>,
    pub rate_limits: Vec<RateLimits>,
}

/// The sum of every row.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Totals {
    pub calls: u64,
    pub failed_calls: u64,
    pub tokens: Tokens,
    pub cost: Option<Cost>,
}

impl Usage {
    pub fn totals(&self) -> Totals {
        let mut totals = Totals::default();
        for summary in &self.summaries {
            totals.calls = totals.calls.saturating_add(summary.calls);
            totals.failed_calls = totals.failed_calls.saturating_add(summary.failed_calls);
            totals.tokens.add(&summary.tokens);
            if let Some(cost) = summary.cost {
                let sum = totals.cost.get_or_insert_with(Cost::default);
                sum.usd += cost.usd;
                sum.priced_calls = sum.priced_calls.saturating_add(cost.priced_calls);
                sum.approximate_calls =
                    sum.approximate_calls.saturating_add(cost.approximate_calls);
            }
        }
        totals
    }
}

fn number(value: &Value, key: &str) -> u64 {
    value.get(key).and_then(Value::as_u64).unwrap_or(0)
}

fn text(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty())
        .map(str::to_string)
}

fn finite(value: &Value, key: &str) -> Option<f64> {
    value
        .get(key)
        .and_then(Value::as_f64)
        .filter(|value| value.is_finite())
}

fn array<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value
        .get(key)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
}

fn key(value: Option<&Value>) -> Key {
    let Some(value) = value else {
        return Key::Other;
    };
    match value.get("kind").and_then(Value::as_str) {
        Some("day") => text(value, "date").map_or(Key::Other, Key::Day),
        Some("agent") => text(value, "agent").map_or(Key::Other, Key::Agent),
        Some("model") => Key::Model(text(value, "model")),
        _ => Key::Other,
    }
}

fn summary(value: &Value) -> Summary {
    let tokens = value.get("tokens").unwrap_or(&Value::Null);
    let cost = value
        .get("cost")
        .filter(|cost| cost.is_object())
        .and_then(|cost| {
            Some(Cost {
                usd: finite(cost, "usd").filter(|usd| *usd >= 0.0)?,
                priced_calls: number(cost, "pricedCalls"),
                approximate_calls: number(cost, "approximateCalls"),
            })
        });
    Summary {
        key: key(value.get("key")),
        calls: number(value, "calls"),
        failed_calls: number(value, "failedCalls"),
        tokens: Tokens {
            input: number(tokens, "input"),
            output: number(tokens, "output"),
            cache_read: number(tokens, "cacheRead"),
            cache_write: number(tokens, "cacheWrite5m")
                .saturating_add(number(tokens, "cacheWrite1h")),
            reasoning: number(tokens, "reasoning"),
        },
        cache_hit_rate: finite(value, "cacheHitRate").filter(|rate| (0.0..=1.0).contains(rate)),
        cost,
    }
}

fn speed(value: &Value) -> Option<Speed> {
    Some(Speed {
        model: text(value, "model"),
        calls: number(value, "calls"),
        median_tokens_per_second: finite(value, "medianTokensPerSecond")
            .filter(|speed| *speed >= 0.0)?,
        lower_bound: value
            .get("lowerBound")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    })
}

fn window(value: &Value) -> Option<Window> {
    Some(Window {
        id: text(value, "id")?,
        label: text(value, "label"),
        used_percent: finite(value, "usedPercent")?.clamp(0.0, 100.0),
        window_minutes: value
            .get("windowMinutes")
            .and_then(Value::as_u64)
            .filter(|minutes| *minutes > 0),
        resets_at_ms: value.get("resetsAtMs").and_then(Value::as_i64),
    })
}

fn rate_limits(value: &Value) -> Option<RateLimits> {
    let agent = format!("{}/{}", text(value, "pluginID")?, text(value, "agentID")?);
    let windows: Vec<Window> = array(value, "windows").iter().filter_map(window).collect();
    if windows.is_empty() {
        return None;
    }
    Some(RateLimits {
        agent,
        at_ms: value.get("atMs").and_then(Value::as_i64),
        plan: text(value, "plan"),
        windows,
    })
}

/// The usage answer. `speeds` is absent from a Core that does not rank
/// speeds yet, which shows no speed table.
pub fn parse(answer: &Value) -> Usage {
    Usage {
        summaries: array(answer, "summaries").iter().map(summary).collect(),
        speeds: array(answer, "speeds").iter().filter_map(speed).collect(),
        rate_limits: array(answer, "rateLimits")
            .iter()
            .filter_map(rate_limits)
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_summaries_speeds_and_quotas() {
        let usage = parse(&json!({
            "sinceMs": 0,
            "untilMs": 1,
            "summaries": [
                {
                    "key": {"kind": "model", "model": "claude-opus-4"},
                    "calls": 4, "failedCalls": 1, "compactionCalls": 0,
                    "tokens": {"input": 100, "output": 50, "cacheRead": 300, "cacheWrite5m": 40, "cacheWrite1h": 60, "reasoning": 5},
                    "cacheHitRate": 0.6,
                    "cost": {"usd": 1.5, "basis": "apiPriceEquivalent", "pricedCalls": 4, "unpricedCalls": 0, "approximateCalls": 1},
                    "firstStartedAtMs": 1, "lastStartedAtMs": 2
                },
                {"key": {"kind": "model"}, "calls": 2, "failedCalls": 0, "tokens": {"input": 10, "output": 5}}
            ],
            "speeds": [{"model": "claude-opus-4", "calls": 4, "medianTokensPerSecond": 61.5, "lowerBound": true}],
            "rateLimits": [{
                "atMs": 5, "pluginID": "io.github.lithe-idea.codex", "agentID": "codex", "plan": "plus",
                "windows": [{"id": "primary", "usedPercent": 42.5, "windowMinutes": 300, "resetsAtMs": 9}, {"id": "bad"}]
            }],
            "futureField": true
        }));
        assert_eq!(usage.summaries.len(), 2);
        let first = &usage.summaries[0];
        assert_eq!(first.key, Key::Model(Some("claude-opus-4".into())));
        assert_eq!(first.tokens.cache_write, 100);
        assert_eq!(first.cache_hit_rate, Some(0.6));
        assert_eq!(first.cost.map(|cost| cost.approximate_calls), Some(1));
        assert_eq!(usage.summaries[1].key, Key::Model(None));
        assert_eq!(usage.summaries[1].cost, None);
        assert!(usage.speeds[0].lower_bound);
        let quota = &usage.rate_limits[0];
        assert_eq!(quota.agent, "io.github.lithe-idea.codex/codex");
        assert_eq!(quota.windows.len(), 1);
        assert_eq!(quota.windows[0].window_minutes, Some(300));
    }

    #[test]
    fn totals_add_rows_and_compute_the_hit_rate() {
        let usage = parse(&json!({"summaries": [
            {"key": {"kind": "day", "date": "2026-11-27"}, "calls": 3, "failedCalls": 1,
             "tokens": {"input": 100, "cacheRead": 300, "cacheWrite5m": 100},
             "cost": {"usd": 0.5, "pricedCalls": 3, "approximateCalls": 0}},
            {"key": {"kind": "day", "date": "2026-11-28"}, "calls": 2, "failedCalls": 0,
             "tokens": {"input": 0, "cacheRead": 500}}
        ]}));
        let totals = usage.totals();
        assert_eq!(totals.calls, 5);
        assert_eq!(totals.failed_calls, 1);
        assert_eq!(totals.tokens.cache_read, 800);
        assert_eq!(totals.tokens.cache_hit_rate(), Some(0.8));
        assert_eq!(totals.cost.map(|cost| cost.usd), Some(0.5));
    }

    #[test]
    fn an_answer_without_speeds_or_quotas_reads_empty() {
        let usage = parse(&json!({"summaries": []}));
        assert!(usage.speeds.is_empty());
        assert!(usage.rate_limits.is_empty());
        assert_eq!(Tokens::default().cache_hit_rate(), None);
    }
}
