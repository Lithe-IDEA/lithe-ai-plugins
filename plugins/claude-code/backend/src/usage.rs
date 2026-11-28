//! Anthropic API usage objects as Lithe token counts. The CLI writes the same
//! object into its session files and into stream-json messages.

use serde_json::{Map, Value};

/// `{input?, output?, cacheRead?, cacheWrite5m?, cacheWrite1h?, reasoning?}`
/// from an API `usage` object; a count the object lacks is left out.
pub fn tokens(usage: &Value) -> Map<String, Value> {
    let count = |value: &Value| value.as_u64().filter(|count| i64::try_from(*count).is_ok());
    let mut tokens = Map::new();
    let mut put = |key: &str, value: Option<u64>| {
        if let Some(value) = value {
            tokens.insert(key.into(), value.into());
        }
    };
    let output = count(&usage["output_tokens"]);
    put("input", count(&usage["input_tokens"]));
    put("output", output);
    put("cacheRead", count(&usage["cache_read_input_tokens"]));
    let split = &usage["cache_creation"];
    if split.is_object() {
        put("cacheWrite5m", count(&split["ephemeral_5m_input_tokens"]));
        put("cacheWrite1h", count(&split["ephemeral_1h_input_tokens"]));
    } else {
        // Older CLIs give only the total, which is written at the 5-minute rate.
        put("cacheWrite5m", count(&usage["cache_creation_input_tokens"]));
    }
    // Thinking is billed as output, so it can never exceed it.
    put(
        "reasoning",
        count(&usage["output_tokens_details"]["thinking_tokens"])
            .filter(|reasoning| output.is_some_and(|output| *reasoning <= output)),
    );
    tokens
}

/// The tokens of the context a request sent: its input, read from cache or
/// not, which is what the next request starts from.
pub fn context_used(usage: &Value) -> Option<u64> {
    let input = usage["input_tokens"].as_u64()?;
    let cached = usage["cache_read_input_tokens"].as_u64().unwrap_or(0);
    let written = usage["cache_creation_input_tokens"].as_u64().unwrap_or(0);
    input.checked_add(cached)?.checked_add(written)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn splits_cache_writes_by_duration() {
        let usage = json!({
            "input_tokens": 3, "output_tokens": 40, "cache_read_input_tokens": 1000,
            "cache_creation_input_tokens": 120,
            "cache_creation": { "ephemeral_5m_input_tokens": 20, "ephemeral_1h_input_tokens": 100 },
            "output_tokens_details": { "thinking_tokens": 25 }
        });
        assert_eq!(
            Value::Object(tokens(&usage)),
            json!({ "input": 3, "output": 40, "cacheRead": 1000, "cacheWrite5m": 20,
                "cacheWrite1h": 100, "reasoning": 25 })
        );
        assert_eq!(context_used(&usage), Some(1123));
    }

    #[test]
    fn falls_back_to_the_cache_write_total() {
        let usage = json!({ "input_tokens": 3, "output_tokens": 4,
            "cache_creation_input_tokens": 7, "output_tokens_details": { "thinking_tokens": 9 } });
        assert_eq!(
            Value::Object(tokens(&usage)),
            json!({ "input": 3, "output": 4, "cacheWrite5m": 7 })
        );
        assert!(tokens(&json!(null)).is_empty());
        assert_eq!(context_used(&json!({})), None);
    }
}
