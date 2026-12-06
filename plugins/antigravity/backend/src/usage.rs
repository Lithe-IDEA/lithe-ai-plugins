//! Antigravity token counts as Lithe's usage counts.
//!
//! `transcript.jsonl` records `input_tokens`, `cache_read_tokens`, and
//! `output_tokens` on `PLANNER_RESPONSE` entries. ACP `usage` objects use
//! camelCase or snake_case token counters.

use serde_json::{Map, Value};

/// One model call's counts, or a sum of them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Counts {
    input: Option<u64>,
    output: Option<u64>,
    cache_read: Option<u64>,
    cache_write: Option<u64>,
    reasoning: Option<u64>,
}

fn count(value: &Value) -> Option<u64> {
    value.as_u64().filter(|count| i64::try_from(*count).is_ok())
}

fn first_count(value: &Value, keys: &[&str]) -> Option<u64> {
    keys.iter().find_map(|key| count(&value[*key]))
}

impl Counts {
    /// Counts from a `transcript.jsonl` `PLANNER_RESPONSE` entry.
    pub fn of_transcript(entry: &Value) -> Self {
        Self {
            input: count(&entry["input_tokens"]),
            output: count(&entry["output_tokens"]),
            cache_read: count(&entry["cache_read_tokens"]),
            cache_write: count(&entry["cache_write_tokens"]),
            reasoning: count(&entry["reasoning_tokens"])
                .filter(|r| count(&entry["output_tokens"]).is_some_and(|out| *r <= out)),
        }
    }

    /// Counts from an ACP usage object (`usage_update` or prompt result).
    pub fn of_acp(usage: &Value) -> Self {
        let output = first_count(usage, &["outputTokens", "output_tokens", "output"]);
        let reasoning = first_count(
            usage,
            &["thoughtTokens", "reasoningTokens", "reasoning_tokens"],
        )
        .filter(|r| output.is_some_and(|out| *r <= out));
        Self {
            input: first_count(usage, &["inputTokens", "input_tokens", "input"]),
            output,
            cache_read: first_count(
                usage,
                &[
                    "cachedReadTokens",
                    "cacheReadTokens",
                    "cache_read_tokens",
                    "cacheRead",
                ],
            ),
            cache_write: first_count(
                usage,
                &[
                    "cachedWriteTokens",
                    "cacheWriteTokens",
                    "cache_write_tokens",
                    "cacheWrite",
                ],
            ),
            reasoning,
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
        self.reasoning = add(self.reasoning, other.reasoning);
    }

    /// Lithe's `{input?, output?, cacheRead?, cacheWrite5m?, reasoning?}`.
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
        put("cacheWrite5m", self.cache_write);
        put(
            "reasoning",
            self.reasoning
                .filter(|reasoning| self.output.is_some_and(|output| *reasoning <= output)),
        );
        tokens
    }

    /// Whether any count above zero is present.
    pub fn is_empty(&self) -> bool {
        let zero = |count: Option<u64>| count.is_none_or(|count| count == 0);
        zero(self.input)
            && zero(self.output)
            && zero(self.cache_read)
            && zero(self.cache_write)
            && zero(self.reasoning)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_transcript_and_acp_counts() {
        let transcript = Counts::of_transcript(&json!({
            "input_tokens": 18762,
            "cache_read_tokens": 1200,
            "output_tokens": 610
        }));
        assert_eq!(
            Value::Object(transcript.tokens()),
            json!({ "input": 18762, "output": 610, "cacheRead": 1200 })
        );

        let mut total = transcript;
        total.add(&Counts::of_acp(&json!({
            "inputTokens": 100,
            "outputTokens": 50,
            "cachedReadTokens": 20
        })));
        assert_eq!(
            Value::Object(total.tokens()),
            json!({ "input": 18862, "output": 660, "cacheRead": 1220 })
        );
    }
}
