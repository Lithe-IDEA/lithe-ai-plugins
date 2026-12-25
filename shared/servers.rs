//! MCP servers as a snapshot gives them and as Core puts them.
//!
//! The plugin's `configuration::invalid_params` refuses a malformed request.

use lithe_plugin_sdk::FunctionError;
use serde_json::{Map, Value};

use crate::configuration::invalid_params;
use crate::limits::{args_ok, command_ok, strings, web_url};
use crate::names::name_ok;
use crate::variables::put_variables;

/// The most servers a snapshot holds.
pub const MAX_SERVERS: usize = 256;

/// A server as a snapshot gives it, without its origin; `None` when Core
/// would refuse it. A stdio server has a `command` and `args`, any other a
/// `url`; `variables` are the environment of the one and the headers of the
/// other.
pub fn server(
    name: &str,
    transport: &str,
    command: Option<&str>,
    args: &Value,
    url: Option<&str>,
    variables: Vec<Value>,
) -> Option<Map<String, Value>> {
    if !name_ok(name) {
        return None;
    }
    let mut server = Map::new();
    server.insert("name".into(), name.into());
    server.insert("transport".into(), transport.into());
    let key = if transport == "stdio" {
        let command = command.filter(|command| command_ok(command))?;
        let args = strings(args).filter(|args| args_ok(args))?;
        server.insert("command".into(), command.into());
        if !args.is_empty() {
            server.insert("args".into(), args.into());
        }
        "environment"
    } else {
        server.insert("url".into(), url.filter(|url| web_url(url))?.into());
        "headers"
    };
    if !variables.is_empty() {
        server.insert(key.into(), variables.into());
    }
    Some(server)
}

/// What every server the library puts has.
pub struct PutServer {
    pub name: String,
    /// Of a stdio server only.
    pub command: Option<String>,
    pub args: Vec<String>,
    /// Of any other server.
    pub url: Option<String>,
    /// The environment of a stdio server or the headers of another, by name
    /// with their values.
    pub variables: Vec<(String, String)>,
}

impl PutServer {
    /// The server Core puts. `url_ok` is what the CLI takes as a URL, and
    /// `sse` answers whether it speaks the older SSE transport.
    pub fn of(
        server: &Value,
        url_ok: impl Fn(&str) -> bool,
        sse: impl Fn() -> Result<(), FunctionError>,
    ) -> Result<Self, FunctionError> {
        let name = server["name"]
            .as_str()
            .filter(|name| name_ok(name))
            .ok_or_else(invalid_params)?;
        let args = strings(&server["args"]).ok_or_else(invalid_params)?;
        let stdio = match server["transport"].as_str() {
            Some("stdio") => true,
            Some("http") => false,
            Some("sse") => {
                sse()?;
                false
            }
            _ => return Err(invalid_params()),
        };
        let has = |key: &str| !server[key].is_null();
        let (command, url, variables) = if stdio {
            let command = server["command"]
                .as_str()
                .filter(|command| command_ok(command))
                .ok_or_else(invalid_params)?;
            if has("url") || has("headers") || !args_ok(&args) {
                return Err(invalid_params());
            }
            let variables = put_variables(&server["environment"], false)?;
            (Some(command.to_string()), None, variables)
        } else {
            let url = server["url"]
                .as_str()
                .filter(|url| url_ok(url))
                .ok_or_else(invalid_params)?;
            if has("command") || has("environment") || !args.is_empty() {
                return Err(invalid_params());
            }
            let variables = put_variables(&server["headers"], true)?;
            (None, Some(url.to_string()), variables)
        };
        Ok(Self {
            name: name.to_string(),
            command,
            args: args.into_iter().map(str::to_string).collect(),
            url,
            variables,
        })
    }
}
