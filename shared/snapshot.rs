//! What a `read` of the CLI's configuration answers.
//!
//! The plugin's `configuration::READ` names the function in the log.

use lithe_plugin_sdk::Context;
use serde_json::Value;

use crate::configuration::READ;

/// A `litheAgentConfiguration` answer, with the counts the backend logs.
pub struct Snapshot {
    pub answer: Value,
    /// Files that could not be read.
    pub unreadable: u64,
    /// Items Core would refuse, or beyond its limits.
    pub skipped: u64,
}

impl Snapshot {
    /// The answer. Logs how many files and items the library cannot show,
    /// never which; `skipped` is the code of the items.
    pub fn logged(self, context: &Context, skipped: &str) -> Value {
        for (code, count) in [
            ("configuration.unreadableFiles", self.unreadable),
            (skipped, self.skipped),
        ] {
            if count > 0 {
                // A diagnostic that cannot be sent has nowhere else to go.
                let _ = context.diagnostics().degraded(READ, code, Some(count));
            }
        }
        self.answer
    }
}
