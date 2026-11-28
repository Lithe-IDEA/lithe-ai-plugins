//! Codex token counts as Lithe's. Session files write them in snake_case and
//! the app-server protocol in camelCase; the counts mean the same.
//!
//! OpenAI counts cached input inside the input total, so Lithe's `input` is
//! what was neither read from nor written to the cache. Reasoning is billed
//! as output and is part of it.

use serde_json::{Map, Value};

/// One request's counts, or a sum of them; a count Codex did not give is
/// `None`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Counts {
    input: Option<u64>,
    cached: Option<u64>,
    cache_write: Option<u64>,
    output: Option<u64>,
    reasoning: Option<u64>,
}

fn count(value: &Value) -> Option<u64> {
    value.as_u64().filter(|count| i64::try_from(*count).is_ok())
}

impl Counts {
    /// `{input_tokens, cached_input_tokens, cache_write_input_tokens,
    /// output_tokens, reasoning_output_tokens}` from a session file.
    pub fn snake(usage: &Value) -> Self {
        Self {
            input: count(&usage["input_tokens"]),
            cached: count(&usage["cached_input_tokens"]),
            cache_write: count(&usage["cache_write_input_tokens"]),
            output: count(&usage["output_tokens"]),
            reasoning: count(&usage["reasoning_output_tokens"]),
        }
    }

    /// The same counts in the app-server protocol.
    pub fn camel(usage: &Value) -> Self {
        Self {
            input: count(&usage["inputTokens"]),
            cached: count(&usage["cachedInputTokens"]),
            cache_write: count(&usage["cacheWriteInputTokens"]),
            output: count(&usage["outputTokens"]),
            reasoning: count(&usage["reasoningOutputTokens"]),
        }
    }

    /// What was added since `base`: the counts of a turn from two running
    /// totals of a thread.
    pub fn since(&self, base: &Counts) -> Counts {
        let minus = |now: Option<u64>, then: Option<u64>| {
            now.map(|now| now.saturating_sub(then.unwrap_or(0)))
        };
        Counts {
            input: minus(self.input, base.input),
            cached: minus(self.cached, base.cached),
            cache_write: minus(self.cache_write, base.cache_write),
            output: minus(self.output, base.output),
            reasoning: minus(self.reasoning, base.reasoning),
        }
    }

    /// Lithe's `{input?, output?, cacheRead?, cacheWrite5m?, reasoning?}`.
    pub fn tokens(&self) -> Map<String, Value> {
        let mut tokens = Map::new();
        let mut put = |key: &str, value: Option<u64>| {
            if let Some(value) = value {
                tokens.insert(key.into(), value.into());
            }
        };
        put(
            "input",
            self.input.map(|input| {
                input
                    .saturating_sub(self.cached.unwrap_or(0))
                    .saturating_sub(self.cache_write.unwrap_or(0))
            }),
        );
        put("output", self.output);
        put("cacheRead", self.cached.filter(|cached| *cached > 0));
        // OpenAI has one cache lifetime; Lithe's 5-minute rate is the one
        // its prices fill in.
        put(
            "cacheWrite5m",
            self.cache_write.filter(|written| *written > 0),
        );
        put(
            "reasoning",
            self.reasoning
                .filter(|reasoning| self.output.is_some_and(|output| *reasoning <= output)),
        );
        tokens
    }

    /// Whether Codex gave any count at all.
    pub fn is_empty(&self) -> bool {
        *self == Counts::default()
    }
}

/// The ID of a quota window: `primary` or `secondary` of the account's Codex
/// limit, prefixed by the limit's ID for any other limit, such as one model's.
pub fn window_id(limit: Option<&str>, key: &str) -> String {
    match limit {
        Some(limit) if limit != "codex" && crate::text::token(limit) && limit.len() <= 64 => {
            format!("{limit}.{key}")
        }
        _ => key.to_string(),
    }
}

/// One quota window as Lithe's `{id, label?, usedPercent, windowMinutes?,
/// resetsAtMs?}`; `None` without a used percentage. Codex gives the reset
/// time in seconds; a value already in milliseconds is taken as is.
pub fn window(
    id: &str,
    label: Option<&str>,
    used: Option<f64>,
    minutes: Option<u64>,
    resets_at: Option<i64>,
) -> Option<Value> {
    let used = used.filter(|used| used.is_finite())?;
    let mut window = Map::new();
    window.insert("id".into(), id.into());
    if let Some(label) = label.and_then(|label| crate::text::label(label, 64)) {
        window.insert("label".into(), label.into());
    }
    window.insert("usedPercent".into(), used.clamp(0.0, 100.0).into());
    if let Some(minutes) = minutes.filter(|minutes| *minutes > 0) {
        window.insert("windowMinutes".into(), minutes.into());
    }
    if let Some(resets) = resets_at.filter(|at| *at > 0) {
        let ms = if resets > 1_000_000_000_000 {
            resets
        } else {
            resets.saturating_mul(1000)
        };
        window.insert("resetsAtMs".into(), ms.into());
    }
    Some(Value::Object(window))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn input_leaves_out_the_cache() {
        let usage = json!({ "input_tokens": 1000, "cached_input_tokens": 900,
            "cache_write_input_tokens": 40, "output_tokens": 50,
            "reasoning_output_tokens": 30, "total_tokens": 1050 });
        assert_eq!(
            Value::Object(Counts::snake(&usage).tokens()),
            json!({ "input": 60, "output": 50, "cacheRead": 900, "cacheWrite5m": 40,
                "reasoning": 30 })
        );
        let camel = json!({ "inputTokens": 1000, "cachedInputTokens": 900,
            "cacheWriteInputTokens": 40, "outputTokens": 50, "reasoningOutputTokens": 30 });
        assert_eq!(Counts::camel(&camel), Counts::snake(&usage));
    }

    #[test]
    fn a_turn_is_the_difference_of_two_totals() {
        let before = Counts::camel(&json!({ "inputTokens": 100, "cachedInputTokens": 0,
            "outputTokens": 10, "reasoningOutputTokens": 4 }));
        let after = Counts::camel(&json!({ "inputTokens": 350, "cachedInputTokens": 200,
            "outputTokens": 30, "reasoningOutputTokens": 9 }));
        assert_eq!(
            Value::Object(after.since(&before).tokens()),
            json!({ "input": 50, "output": 20, "cacheRead": 200, "reasoning": 5 })
        );
        assert!(Counts::camel(&json!({})).is_empty());
        // Reasoning above the output it belongs to is not believed.
        let odd = Counts::snake(&json!({ "output_tokens": 1, "reasoning_output_tokens": 5 }));
        assert_eq!(Value::Object(odd.tokens()), json!({ "output": 1 }));
    }
}
