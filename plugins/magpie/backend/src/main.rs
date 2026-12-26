//! Read-only Magpie gateway history for Lithe's converted session source.

#[path = "../../../../shared/agent_adapter.rs"]
mod agent_adapter;
mod ledger;
mod snapshot;

use lithe_plugin_sdk::{Backend, FunctionError, PluginError, SdkError};
use serde_json::Value;

const CONVERT: &str = "magpie.sessions.convert";
const SCAN: &str = "magpie.sessions.scan";
const READ: &str = "magpie.sessions.read";

fn invalid() -> FunctionError {
    PluginError::new("magpie.invalidSource", "Invalid Magpie session source.").into()
}

fn check_source(params: &Value) -> Result<(), FunctionError> {
    if params["agentID"] != "magpie" || params["sourceID"] != "usage" {
        return Err(invalid());
    }
    Ok(())
}

fn backend() -> Result<Backend, Box<SdkError>> {
    let pages = snapshot::Pages::default();
    let mut backend = Backend::new("magpie").version(env!("CARGO_PKG_VERSION"));
    backend
        .function(CONVERT, move |params, context| {
            let (page, skipped) = pages.convert(params, || Ok(context.check_cancelled()?))?;
            if skipped > 0 {
                // Diagnostics are best effort; never log a line, path or identifier.
                let _ =
                    context
                        .diagnostics()
                        .degraded(CONVERT, "magpie.invalidRows", Some(skipped));
            }
            Ok(page)
        })?
        .function(SCAN, |params, _| ledger::scan(&params))?
        .function(READ, |params, _| ledger::read(&params))?
        .suppress_success_diagnostics(CONVERT)?
        .suppress_success_diagnostics(SCAN)?
        .suppress_success_diagnostics(READ)?;
    Ok(backend)
}

fn main() {
    let Ok(plugin) = backend() else {
        std::process::exit(1)
    };
    std::process::exit(agent_adapter::listen(plugin, |host, channel| {
        let mut adapter = backend().map_err(|err| *err)?;
        adapter
            .function("agentAdapter.resolveTool", move |params, _| {
                host.host()
                    .request("lithe/host/tools/resolve", params)
                    .map_err(|err| {
                        let missing = err
                            .details()
                            .and_then(|details| details.get("reason"))
                            .is_some_and(|r| r == "notFound");
                        PluginError::new(
                            if missing { "tool.notFound" } else { err.code() },
                            err.message(),
                        )
                        .into()
                    })
            })?
            .suppress_success_diagnostics("agentAdapter.resolveTool")?;
        agent_adapter::serve(adapter, channel, false);
        Ok(())
    }));
}

#[cfg(test)]
mod tests;
