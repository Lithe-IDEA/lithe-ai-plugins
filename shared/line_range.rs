//! Where a line stands in a session file.

use serde_json::{json, Value};

/// The bytes of one or more lines, from `start` up to `end`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Range {
    pub start: u64,
    pub end: u64,
}

impl Range {
    /// The place of a line Core passes to a scan: `{offset, length}`.
    pub fn of(line: &Value) -> Option<Self> {
        let start = line["offset"].as_u64()?;
        let end = start.checked_add(line["length"].as_u64()?)?;
        (start < end).then_some(Self { start, end })
    }

    /// The place as a record gives it.
    pub fn json(self) -> Value {
        json!({ "start": self.start, "end": self.end })
    }
}
