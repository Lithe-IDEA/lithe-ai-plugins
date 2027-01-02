//! Antigravity backend: native sessions over `agy acp`, local transcript
//! scanning with read-only SQLite summary enrichment, MCP/hooks configuration,
//! and custom Gemini-compatible provider management.

#![allow(clippy::result_large_err)]

#[path = "../../../../shared/agent_adapter.rs"]
mod agent_adapter;
mod configuration;
#[cfg(test)]
mod core_cache;
mod launch;
#[path = "../../../../shared/managed_cli.rs"]
mod managed_cli;
mod probe;
#[path = "../../../../shared/process_tree.rs"]
mod process_tree;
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
#[path = "../../../../shared/opening.rs"]
mod opening;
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
    build(None)
}

fn build(outer: Option<lithe_plugin_sdk::BackendHandle>) -> Result<Backend, SdkError> {
    let mut backend = Backend::new("antigravity").version(env!("CARGO_PKG_VERSION"));
    let diagnostics = backend.handle().diagnostics();
    let services = outer.clone().unwrap_or_else(|| backend.handle());
    let editor_host = services.clone();
    if outer.is_none() {
        backend.function("antigravity.launch", |params, context| {
            launch::launch(&params, Some(&context.credentials()))
        })?;
    }
    let reader_host = services.clone();
    backend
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
        .function(providers::READ, move |params, _| {
            let creds = reader_host.credentials();
            providers::read(&params, Some(&creds))
        })?
        .function(providers::EDIT, move |params, _| {
            let creds = editor_host.credentials();
            providers::edit(&params, Some(&creds))
        })?
        .function(probe::FUNCTION, move |params, context| {
            context.check_cancelled()?;
            let creds = services.credentials();
            probe::probe(&params, Some(&creds))
        })?
        .on_agent_sessions(move |start, handle| {
            AntigravitySession::start(
                start,
                &serde_json::Value::Null,
                outbox::Outbox::new(handle, diagnostics.clone(), None),
            )
        });
    Ok(backend)
}

fn main() {
    match backend() {
        Ok(backend) => std::process::exit(managed_cli::listen(
            backend,
            build,
            &[(launch::AGENT, launch::TOOL)],
            |params, host| launch::launch(params, Some(&host.credentials())),
            AntigravitySession::start,
        )),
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
        let package_manifest = manifest;
        let manifest = agent_adapter::agents_manifest(&package_manifest);

        lithe_plugin_manifest::validate_manifest_value(manifest.clone())
            .expect("manifest must pass Core validation");

        let agent = &manifest["agents"][0];
        assert_eq!(agent["id"], launch::AGENT);
        assert_eq!(agent["tool"], launch::TOOL);
        assert_eq!(agent["native"]["function"], "agentAdapter.lease");
        let sources = agent["sessionSources"].as_array().expect("sources");
        assert_eq!(sources.len(), records::SOURCES.len());
        for (source, id) in sources.iter().zip(records::SOURCES) {
            assert_eq!(source["id"], id);
            assert_eq!(source["scan"], records::SCAN);
            assert_eq!(source["read"], records::READ);
        }

        let cfg = &agent["configuration"];
        assert_eq!(cfg["read"], configuration::READ);
        assert_eq!(cfg["edit"], configuration::EDIT);
        assert_eq!(cfg["providers"]["read"], providers::READ);
        assert_eq!(cfg["providers"]["edit"], providers::EDIT);
        assert_eq!(cfg["providers"]["operations"], json!(providers::OPERATIONS));
        assert_eq!(cfg["providers"]["probe"], probe::FUNCTION);
        assert_eq!(cfg["providers"]["probes"], json!(probe_answer::PROBES));
    }
}
