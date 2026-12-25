//! The error code a provider's server answers with.

use serde_json::Value;

use crate::names::code_word;

/// The code of an error answer: the first of `keys` in `error` that is a
/// code word, or a whole number under `code`. Never the server's message.
pub fn server_code(body: &[u8], keys: &[&str]) -> Option<String> {
    let body: Value = serde_json::from_slice(body).ok()?;
    let error = &body["error"];
    keys.iter()
        .find_map(|key| error[*key].as_str().filter(|code| code_word(code)))
        .map(str::to_string)
        .or_else(|| error["code"].as_i64().map(|code| code.to_string()))
}
