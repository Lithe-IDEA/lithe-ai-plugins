//! Antigravity backend: native sessions over `agy acp`, local transcript
//! scanning with read-only SQLite summary enrichment, MCP/hooks configuration,
//! and custom Gemini-compatible provider management.

#![allow(clippy::result_large_err)]

mod configuration;
#[cfg(test)]
mod core_cache;
mod launch;
mod probe;
mod providers;
mod questions;
mod records;
mod session;
mod translate;
mod usage;

// What this plugin shares with the others; `shared/README.md` says how.
#[path = "../../../../shared/composer.rs"]
mod composer;
#[path = "../../../../shared/hooks.rs"]
mod hooks;
#[path = "../../../../shared/images.rs"]
mod images;
#[path = "../../../../shared/json_file.rs"]
mod json_file;
#[cfg(test)]
#[path = "../../../../shared/testing/keys.rs"]
mod keys;
#[path = "../../../../shared/limits.rs"]
mod limits;
#[path = "../../../../shared/line_range.rs"]
mod line_range;
#[path = "../../../../shared/names.rs"]
mod names;
#[path = "../../../../shared/outbox.rs"]
mod outbox;
#[path = "../../../../shared/probe_answer.rs"]
mod probe_answer;
#[path = "../../../../shared/provider_changes.rs"]
mod provider_changes;
#[path = "../../../../shared/references.rs"]
mod references;
#[path = "../../../../shared/saved_providers.rs"]
mod saved_providers;
#[cfg(test)]
#[path = "../../../../shared/testing/scratch.rs"]
mod scratch;
#[path = "../../../../shared/server_code.rs"]
mod server_code;
#[path = "../../../../shared/servers.rs"]
mod servers;
#[path = "../../../../shared/snapshot.rs"]
mod snapshot;
#[path = "../../../../shared/staging.rs"]
mod staging;
#[cfg(test)]
#[path = "../../../../shared/testing/store.rs"]
mod store;
#[path = "../../../../shared/text.rs"]
mod text;
#[path = "../../../../shared/variable_tables.rs"]
mod variable_tables;
#[path = "../../../../shared/variables.rs"]
mod variables;

use lithe_plugin_sdk::{Backend, SdkError};

use crate::session::AntigravitySession;

fn backend() -> Result<Backend, SdkError> {
    let mut backend = Backend::new("antigravity").version(env!("CARGO_PKG_VERSION"));
    let diagnostics = backend.handle().diagnostics();
    backend
        .function("antigravity.launch", |params, context| {
            let creds = context.credentials();
            launch::launch(&params, Some(&creds))
        })?
        .function(records::SCAN, |params, _| records::scan(&params))?
        .function(records::READ, |params, _| records::read(&params))?
        .suppress_success_diagnostics(records::SCAN)?
        .suppress_success_diagnostics(records::READ)?
        .function(configuration::READ, |params, context| {
            let snapshot = configuration::read(&params)?;
            Ok(snapshot.logged(context, "configuration.skippedItems"))
        })?
        .function(configuration::EDIT, |params, _| {
            configuration::edit(&params)
        })?
        .function(providers::READ, |params, context| {
            let creds = context.credentials();
            providers::read(&params, Some(&creds))
        })?
        .function(providers::EDIT, |params, context| {
            let creds = context.credentials();
            providers::edit(&params, Some(&creds))
        })?
        .function(probe::FUNCTION, |params, context| {
            context.check_cancelled()?;
            let creds = context.credentials();
            probe::probe(&params, Some(&creds))
        })?
        .on_agent_sessions(move |start, handle| {
            AntigravitySession::start(start, handle, diagnostics.clone())
        });
    Ok(backend)
}

fn main() {
    match backend() {
        Ok(backend) => std::process::exit(backend.listen()),
        Err(_) => std::process::exit(1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    #[test]
    fn the_manifest_passes_cores_validation() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../io.github.lithe-idea.antigravity/plugin.json"
        );
        let manifest: Value =
            serde_json::from_str(&std::fs::read_to_string(path).expect("plugin.json"))
                .expect("JSON");

        lithe_plugin_manifest::validate_manifest_value(manifest.clone())
            .expect("manifest must pass Core validation");

        let agent = &manifest["agents"][0];
        assert_eq!(agent["id"], launch::AGENT);
        assert_eq!(agent["tool"], launch::TOOL);
        assert_eq!(agent["native"]["function"], "antigravity.launch");
        assert_eq!(
            agent["terminal"]["resumeArguments"],
            json!(["--conversation", "${sessionID}"])
        );
        assert!(lithe_plugin_agents::is_page_url(
            agent["install"]["url"].as_str().expect("install.url")
        ));

        let sources = agent["sessionSources"].as_array().expect("sources");
        assert_eq!(sources.len(), records::SOURCES.len());
        assert_eq!(sources[0]["id"], records::SOURCES[0]);
        assert_eq!(sources[0]["scan"], records::SCAN);
        assert_eq!(sources[0]["read"], records::READ);

        let cfg = &agent["configuration"];
        assert_eq!(cfg["read"], configuration::READ);
        assert_eq!(cfg["edit"], configuration::EDIT);
        assert_eq!(cfg["providers"]["read"], providers::READ);
        assert_eq!(cfg["providers"]["edit"], providers::EDIT);
        assert_eq!(cfg["providers"]["operations"], json!(providers::OPERATIONS));
        assert_eq!(cfg["providers"]["probe"], probe::FUNCTION);
        assert_eq!(cfg["providers"]["probes"], json!(probe_answer::PROBES));

        // Verify icon files exist in the package.
        let pkg = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../io.github.lithe-idea.antigravity"
        );
        for key in ["path", "darkPath"] {
            if let Some(file) = agent["icon"][key].as_str() {
                assert!(std::path::Path::new(pkg).join(file).is_file(), "{file}");
            }
        }
    }
}
