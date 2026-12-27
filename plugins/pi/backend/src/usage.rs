//! Pi token counts and cost as Lithe's.
//!
//! Pi's usage object gives input, output, cache reads and writes, and an
//! optional reasoning count (`reasoningTokens` in Oh My Pi) that is already part of the output. Its input
//! excludes cache reads, as Lithe's input does, so the counts pass through.

use serde_json::{Map, Value};

/// One model call's counts, or a sum of them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Counts {
    input: Option<u64>,
    output: Option<u64>,
    cache_read: Option<u64>,
    cache_write: Option<u64>,
    cache_write_1h: Option<u64>,
    reasoning: Option<u64>,
    cost_usd: Option<f64>,
}

fn count(value: &Value) -> Option<u64> {
    value.as_u64().filter(|count| i64::try_from(*count).is_ok())
}

fn number(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .filter(|value| value.is_finite() && *value >= 0.0)
}

impl Counts {
    /// The counts of a Pi `usage` object.
    pub fn of(usage: &Value) -> Self {
        Self {
            input: count(&usage["input"]),
            output: count(&usage["output"]),
            cache_read: count(&usage["cacheRead"]),
            cache_write: count(&usage["cacheWrite"]),
            cache_write_1h: count(&usage["cacheWrite1h"]),
            reasoning: count(&usage["reasoning"])
                .or_else(|| count(&usage["reasoningTokens"]))
                .filter(|reasoning| {
                    count(&usage["output"]).is_some_and(|output| *reasoning <= output)
                }),
            cost_usd: number(&usage["cost"]["total"]),
        }
    }

    /// Adds another call's counts.
    pub fn add(&mut self, other: &Counts) {
        let add = |now: Option<u64>, then: Option<u64>| match (now, then) {
            (Some(now), Some(then)) => Some(now.saturating_add(then)),
            (Some(now), None) => Some(now),
            (None, Some(then)) => Some(then),
            (None, None) => None,
        };
        self.input = add(self.input, other.input);
        self.output = add(self.output, other.output);
        self.cache_read = add(self.cache_read, other.cache_read);
        self.cache_write = add(self.cache_write, other.cache_write);
        self.cache_write_1h = add(self.cache_write_1h, other.cache_write_1h);
        self.reasoning = add(self.reasoning, other.reasoning);
        self.cost_usd = match (self.cost_usd, other.cost_usd) {
            (Some(now), Some(then)) => Some(now + then),
            (Some(now), None) => Some(now),
            (None, Some(then)) => Some(then),
            (None, None) => None,
        };
    }

    /// Lithe's `{input?, output?, cacheRead?, cacheWrite5m?, cacheWrite1h?,
    /// reasoning?}`, with a one-hour cache write taken out of the total.
    pub fn tokens(&self) -> Map<String, Value> {
        let mut tokens = Map::new();
        let mut put = |key: &str, value: Option<u64>| {
            if let Some(value) = value.filter(|value| *value > 0) {
                tokens.insert(key.into(), value.into());
            }
        };
        put("input", self.input);
        put("output", self.output);
        put("cacheRead", self.cache_read);
        let five_minute = self
            .cache_write
            .map(|written| written.saturating_sub(self.cache_write_1h.unwrap_or(0)));
        put("cacheWrite5m", five_minute);
        put("cacheWrite1h", self.cache_write_1h);
        put(
            "reasoning",
            self.reasoning
                .filter(|reasoning| self.output.is_some_and(|output| *reasoning <= output)),
        );
        tokens
    }

    /// The cost the provider estimated or billed, when it gave one.
    pub fn cost(&self) -> Option<f64> {
        self.cost_usd.filter(|cost| *cost > 0.0)
    }

    /// Whether Pi reported any count at all, even a zero one.
    pub fn reported(&self) -> bool {
        self.input.is_some()
            || self.output.is_some()
            || self.cache_read.is_some()
            || self.cache_write.is_some()
            || self.cache_write_1h.is_some()
            || self.reasoning.is_some()
            || self.cost_usd.is_some()
    }

    /// Whether Pi gave any count above zero at all.
    pub fn is_empty(&self) -> bool {
        let zero = |count: Option<u64>| count.is_none_or(|count| count == 0);
        zero(self.input)
            && zero(self.output)
            && zero(self.cache_read)
            && zero(self.cache_write)
            && zero(self.cache_write_1h)
            && zero(self.reasoning)
            && self.cost_usd.is_none_or(|cost| cost == 0.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn counts_pass_through_and_one_hour_writes_are_split_out() {
        let usage = json!({ "input": 100, "output": 50, "cacheRead": 900,
            "cacheWrite": 120, "cacheWrite1h": 20, "reasoning": 30,
            "cost": { "total": 0.25 } });
        let counts = Counts::of(&usage);
        assert_eq!(
            Value::Object(counts.tokens()),
            json!({ "input": 100, "output": 50, "cacheRead": 900,
                "cacheWrite5m": 100, "cacheWrite1h": 20, "reasoning": 30 })
        );
        assert_eq!(counts.cost(), Some(0.25));
    }

    #[test]
    fn sums_calls_and_ignores_impossible_reasoning() {
        let mut total = Counts::of(&json!({ "input": 1, "output": 10, "reasoning": 5 }));
        total.add(&Counts::of(
            &json!({ "input": 2, "output": 4, "reasoning": 9 }),
        ));
        assert_eq!(
            Value::Object(total.tokens()),
            json!({ "input": 3, "output": 14, "reasoning": 5 })
        );
    }
}
