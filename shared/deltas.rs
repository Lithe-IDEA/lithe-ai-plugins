//! Streamed text of a CLI that sends it piece by piece.

use serde_json::{json, Value};

use crate::outbox::Effects;
use crate::text::head;

/// Longest text of a message (contract limit).
const MAX_TEXT: usize = 1024 * 1024;

impl Effects {
    /// Streamed text, joined to the previous event when it continues the
    /// same message, so a batch of deltas is one event.
    pub fn delta(&mut self, turn: u64, role: &str, id: &str, text: &str) {
        if text.is_empty() {
            return;
        }
        if let Some(last) = self.events.last_mut() {
            let continues = last["kind"] == "message"
                && last["delta"] == true
                && last["turn"] == turn
                && last["messageID"] == id;
            if let (true, Some(Value::String(joined))) = (continues, last.get_mut("text")) {
                if joined.len() + text.len() <= MAX_TEXT {
                    joined.push_str(text);
                    return;
                }
            }
        }
        self.event(json!({ "kind": "message", "turn": turn, "role": role,
            "messageID": id, "text": head(text, MAX_TEXT), "delta": true }));
    }
}
