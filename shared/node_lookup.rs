//! What a CLI that runs on Node.js adds to a version lookup: settings that
//! may not be readable, and certificates Node.js skips when it cannot read
//! them.

use std::path::Path;

use lithe_plugin_sdk::Context;
use serde_json::Value;
use ureq::tls::Certificate;

use crate::latest_version::FUNCTION;
use crate::network;

/// Reported when the CLI's settings cannot be read, and none of them is used.
pub const UNREADABLE_SETTINGS: &str = "latestVersion.unreadableSettings";
/// Reported when `NODE_EXTRA_CA_CERTS` names a file that cannot be read, and
/// the system's roots are used without it.
pub const UNREADABLE_CERTIFICATES: &str = "latestVersion.unreadableCertificates";
/// The largest settings file read.
pub const MAX_SETTINGS: u64 = 16 * 1024 * 1024;

/// An answer and the degradations to report with it.
pub struct Found {
    pub answer: Value,
    pub degraded: Vec<&'static str>,
}

impl Found {
    /// The answer. Logs each degradation.
    pub fn logged(self, context: &Context) -> Value {
        for code in self.degraded {
            // A diagnostic that cannot be sent has nowhere else to go.
            let _ = context.diagnostics().degraded(FUNCTION, code, None);
        }
        self.answer
    }
}

/// The certificates `NODE_EXTRA_CA_CERTS` names. A file that cannot be read
/// is skipped, as Node.js skips it, and noted in `degraded`.
pub fn extra_roots(
    env: &dyn Fn(&str) -> Option<String>,
    degraded: &mut Vec<&'static str>,
) -> Vec<Certificate<'static>> {
    let Some(path) = env("NODE_EXTRA_CA_CERTS") else {
        return Vec::new();
    };
    network::certificates(Path::new(path.trim())).unwrap_or_else(|_| {
        degraded.push(UNREADABLE_CERTIFICATES);
        Vec::new()
    })
}
