//! `claude.latestVersion`: the newest published version of Claude Code, for
//! the versions Lithe's agents page shows (`agents.cliVersions`).
//!
//! Core asks only when the host's agents page opens and its last answer is
//! six hours old, or when the user checks; it keeps the answer and compares
//! it with the installed version itself. This function only looks the
//! version up, where the `claude` the host found updates from, the way
//! `claude update` and `claude doctor` do:
//!
//! | `claude` the host found | Asked | Answer |
//! | --- | --- | --- |
//! | under `Caskroom/claude-code` or `Caskroom/claude-code@latest` | Homebrew's cask API for that cask | `version` |
//! | under `node_modules/@anthropic-ai/claude-code`, or an npm shim beside it | npm registry, `@anthropic-ai/claude-code`, the channel's dist-tag | `version` |
//! | anything else: the native installer, WinGet, a system package | `downloads.claude.ai/claude-code-releases/<channel>` | the version as plain text |
//! | none | npm registry, as above | the plugin's installer uses npm |
//!
//! The channel is `autoUpdatesChannel` of the user's settings, `latest` or
//! `stable`, and `latest` when unset; a Homebrew cask follows its own
//! channel, `claude-code` stable and `claude-code@latest` latest. All three
//! places answer without an account over HTTPS. Anthropic keeps no release
//! page per version: the release notes are the CHANGELOG `/release-notes`
//! reads.
//!
//! The exchange goes through the proxy Claude Code would use: the first of
//! `https_proxy`, `HTTPS_PROXY`, `http_proxy` and `HTTP_PROXY`, skipped for
//! the hosts of `no_proxy` or `NO_PROXY`. Each variable comes from the
//! environment, else from the `env` of the user's settings, as Claude Code
//! reads them. It trusts the system's roots, or Mozilla's and the PEM file
//! `NODE_EXTRA_CA_CERTS` names. Like Claude Code, it skips that file when it
//! cannot read it, and reports the degradation. With
//! `CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC` on, Claude Code makes no
//! version lookup, and neither does this function.

use std::fs;
use std::path::{Path, PathBuf};

use lithe_plugin_sdk::{FunctionError, PluginError};
use serde_json::{json, Map, Value};

use crate::configuration::{json_object, read_text};
use crate::launch::AGENT;
use crate::network::{self, Budget, Failure, Network};

pub const FUNCTION: &str = "claude.latestVersion";
/// Reported when the user's `settings.json` cannot be read, and the default
/// channel and no settings `env` are used instead.
pub const UNREADABLE_SETTINGS: &str = "latestVersion.unreadableSettings";
/// Reported when `NODE_EXTRA_CA_CERTS` names a file that cannot be read,
/// and the system's roots are used without it.
pub const UNREADABLE_CERTIFICATES: &str = "latestVersion.unreadableCertificates";

/// The `format` of a latest-version answer.
const FORMAT: &str = "litheAgentLatestVersion";
/// Sent with every request, as the places ask clients to name themselves.
pub(crate) const USER_AGENT: &str = concat!("lithe-claude-code-plugin/", env!("CARGO_PKG_VERSION"));
/// Where Claude Code's changes are written, version by version.
const RELEASE_NOTES: &str = "https://github.com/anthropics/claude-code/blob/main/CHANGELOG.md";
/// The largest settings file read.
const MAX_SETTINGS: u64 = 16 * 1024 * 1024;

/// A release channel of Claude Code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    Latest,
    Stable,
}

impl Channel {
    fn name(self) -> &'static str {
        match self {
            Self::Latest => "latest",
            Self::Stable => "stable",
        }
    }
}

/// Where Claude Code is published, by how the found `claude` was installed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// The cask of this channel.
    Homebrew(Channel),
    Npm,
    /// Anthropic's release channel, which the native installer follows.
    Native,
}

/// The addresses asked, each followed by the channel or cask. Tests point
/// them at a local server.
pub struct Places {
    pub npm: String,
    pub homebrew: String,
    pub native: String,
}

impl Places {
    pub fn published() -> Self {
        Self {
            npm: "https://registry.npmjs.org/@anthropic-ai%2fclaude-code/".into(),
            homebrew: "https://formulae.brew.sh/api/cask/".into(),
            native: "https://downloads.claude.ai/claude-code-releases/".into(),
        }
    }
}

/// What Claude Code's user settings say about version lookups.
#[derive(Debug, Default)]
pub struct Settings {
    /// `autoUpdatesChannel`, when it is a channel.
    pub channel: Option<Channel>,
    /// The string values of `env`.
    pub env: Map<String, Value>,
}

/// An answer and the degradations to report with it.
pub struct Found {
    pub answer: Value,
    pub degraded: Vec<&'static str>,
}

fn refusal(code: &'static str, message: &'static str) -> FunctionError {
    PluginError::new(code, message).into()
}

fn unknown_agent() -> FunctionError {
    refusal(
        "claude.latestVersion.unknownAgent",
        "This plugin looks up only the claude agent's version.",
    )
}

fn invalid_params() -> FunctionError {
    refusal(
        "claude.latestVersion.invalidParams",
        "The request does not carry the agent, tool path and budget as Core sends them.",
    )
}

fn disabled() -> FunctionError {
    refusal(
        "claude.latestVersion.disabled",
        "Claude Code is set to make no nonessential requests (CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC), so its version is not looked up.",
    )
}

fn invalid_response() -> FunctionError {
    refusal(
        "claude.latestVersion.invalidResponse",
        "The place Claude Code is published did not answer with a version.",
    )
}

fn failed(failure: Failure) -> FunctionError {
    match failure {
        Failure::InvalidProxy => refusal(
            "claude.latestVersion.invalidProxy",
            "The proxy Claude Code is set to use is not a proxy URL.",
        ),
        Failure::Unreachable => refusal(
            "claude.latestVersion.unreachable",
            "The place Claude Code is published could not be reached.",
        ),
        Failure::Timeout => refusal(
            "claude.latestVersion.timeout",
            "The place Claude Code is published did not answer in time.",
        ),
        Failure::RateLimited => refusal(
            "claude.latestVersion.rateLimited",
            "The place Claude Code is published refused the request for its rate limit.",
        ),
        Failure::HttpStatus => refusal(
            "claude.latestVersion.httpStatus",
            "The place Claude Code is published answered with an error status.",
        ),
        Failure::TooLarge => refusal(
            "claude.latestVersion.tooLarge",
            "The answer was larger than Lithe allows.",
        ),
    }
}

/// The user's settings file: `settings.json` in `$CLAUDE_CONFIG_DIR`, else
/// in `~/.claude`.
pub fn settings_path() -> Option<PathBuf> {
    crate::configuration::Places::of_this_user()
        .config
        .map(|config| config.join("settings.json"))
}

/// Reads the settings at `path`. A missing file is no settings; one that
/// cannot be read or is not a JSON object is `Err`, and no settings.
pub fn read_settings(path: Option<&Path>) -> Result<Settings, Settings> {
    let Some(path) = path else {
        return Ok(Settings::default());
    };
    let text = match read_text(path, MAX_SETTINGS) {
        Ok(Some(text)) => text,
        Ok(None) => return Ok(Settings::default()),
        Err(_) => return Err(Settings::default()),
    };
    let Some(root) = json_object(&text) else {
        return Err(Settings::default());
    };
    let channel = match root.get("autoUpdatesChannel").and_then(Value::as_str) {
        Some("latest") => Some(Channel::Latest),
        Some("stable") => Some(Channel::Stable),
        _ => None,
    };
    let env = root
        .get("env")
        .and_then(Value::as_object)
        .map(|env| {
            env.iter()
                .filter(|(_, value)| value.is_string())
                .map(|(name, value)| (name.clone(), value.clone()))
                .collect()
        })
        .unwrap_or_default();
    Ok(Settings { channel, env })
}

/// Answers `{agentID, installedVersion?, toolPath?, timeoutMilliseconds,
/// maximumResponseBytes}` with the newest version of Claude Code.
/// `process_env` is the backend's environment; `settings` reads the user's
/// settings, with [`read_settings`], once the request is valid.
pub fn latest_version(
    params: &Value,
    process_env: &dyn Fn(&str) -> Option<String>,
    settings: impl FnOnce() -> Result<Settings, Settings>,
    places: &Places,
) -> Result<Found, FunctionError> {
    if params["agentID"] != AGENT {
        return Err(unknown_agent());
    }
    let budget = Budget::of(params).ok_or_else(invalid_params)?;
    let tool_path = match params.get("toolPath") {
        None | Some(Value::Null) => None,
        Some(Value::String(path)) if Path::new(path).is_absolute() => Some(PathBuf::from(path)),
        Some(_) => return Err(invalid_params()),
    };
    if !matches!(
        params.get("installedVersion"),
        None | Some(Value::Null | Value::String(_))
    ) {
        return Err(invalid_params());
    }
    let mut degraded = Vec::new();
    let settings = settings().unwrap_or_else(|settings| {
        degraded.push(UNREADABLE_SETTINGS);
        settings
    });
    // Claude Code reads a variable from its environment first, then from
    // the `env` of its settings.
    let env = |name: &str| {
        process_env(name)
            .or_else(|| {
                settings
                    .env
                    .get(name)
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .filter(|value| !value.trim().is_empty())
    };
    if env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC").is_some_and(|value| truthy(&value)) {
        return Err(disabled());
    }
    let network = network_of(&env, &mut degraded);
    let channel = settings.channel.unwrap_or(Channel::Latest);
    let source = source(tool_path.as_deref());
    let url = match source {
        Source::Homebrew(Channel::Stable) => format!("{}claude-code.json", places.homebrew),
        Source::Homebrew(Channel::Latest) => format!("{}claude-code@latest.json", places.homebrew),
        Source::Npm => format!("{}{}", places.npm, channel.name()),
        Source::Native => format!("{}{}", places.native, channel.name()),
    };
    let accept = match source {
        Source::Native => "text/plain",
        _ => "application/json",
    };
    let body =
        network::get(&url, &[("Accept", accept)], &network, budget, USER_AGENT).map_err(failed)?;
    let version = read(source, &body).ok_or_else(invalid_response)?;
    Ok(Found {
        answer: json!({ "format": FORMAT, "version": 0, "latest": version,
            "releaseNotesUrl": RELEASE_NOTES }),
        degraded,
    })
}

/// Whether Claude Code reads `value` as on.
fn truthy(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

/// Where the `claude` at `tool_path` updates from; npm when none was found,
/// the way the plugin installs Claude Code.
pub fn source(tool_path: Option<&Path>) -> Source {
    let Some(path) = tool_path else {
        return Source::Npm;
    };
    // Links lead to the installation: the native launcher links into
    // `versions/`, Homebrew's and npm's `bin/claude` into the cask or the
    // package.
    let resolved = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let text = resolved
        .to_string_lossy()
        .replace('\\', "/")
        .to_ascii_lowercase();
    // A Windows npm prefix holds `claude.cmd` beside `node_modules`.
    let shim = path.parent().is_some_and(|prefix| {
        prefix
            .join("node_modules")
            .join("@anthropic-ai")
            .join("claude-code")
            .join("package.json")
            .is_file()
    });
    if text.contains("/caskroom/claude-code@latest/") {
        Source::Homebrew(Channel::Latest)
    } else if text.contains("/caskroom/claude-code/") {
        Source::Homebrew(Channel::Stable)
    } else if text.contains("/node_modules/@anthropic-ai/claude-code/") || shim {
        Source::Npm
    } else {
        Source::Native
    }
}

/// The version an answer of `source` gives; `None` when it holds no
/// version Core takes.
fn read(source: Source, body: &[u8]) -> Option<String> {
    let version = match source {
        Source::Native => std::str::from_utf8(body).ok()?.trim().to_string(),
        Source::Homebrew(_) | Source::Npm => serde_json::from_slice::<Value>(body).ok()?["version"]
            .as_str()?
            .to_string(),
    };
    is_version(&version).then_some(version)
}

/// A version as the contract writes it: 1–64 bytes of ASCII letters,
/// digits, `.`, `-`, `_` and `+`.
pub fn is_version(version: &str) -> bool {
    (1..=64).contains(&version.len())
        && version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'+'))
}

/// The proxy and certificates Claude Code would use, from `env`: the
/// variables of its environment, else of the `env` of its settings, blank
/// ones left out. A certificate file that cannot be read is skipped, as
/// Claude Code skips it, and reported in `degraded`.
pub(crate) fn network_of(
    env: &dyn Fn(&str) -> Option<String>,
    degraded: &mut Vec<&'static str>,
) -> Network {
    let first = |names: &[&str]| names.iter().find_map(|name| env(name));
    let extra_roots = match env("NODE_EXTRA_CA_CERTS") {
        Some(path) => network::certificates(Path::new(path.trim())).unwrap_or_else(|_| {
            degraded.push(UNREADABLE_CERTIFICATES);
            Vec::new()
        }),
        None => Vec::new(),
    };
    Network {
        proxy: first(&["https_proxy", "HTTPS_PROXY", "http_proxy", "HTTP_PROXY"])
            .map(|proxy| proxy.trim().to_string()),
        no_proxy: first(&["no_proxy", "NO_PROXY"]).unwrap_or_default(),
        extra_roots,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::network::tests::{response, Scratch, Server};
    use std::collections::HashMap;

    fn code(error: &FunctionError) -> String {
        let text = format!("{error:?}");
        text.split('"')
            .find(|part| part.starts_with("claude.latestVersion."))
            .unwrap_or(&text)
            .to_string()
    }

    fn request(tool_path: Option<&Path>) -> Value {
        let mut params = json!({ "agentID": "claude", "installedVersion": "2.1.330",
            "timeoutMilliseconds": 20000, "maximumResponseBytes": 1048576 });
        if let Some(path) = tool_path {
            params["toolPath"] = json!(path.to_string_lossy());
        }
        params
    }

    fn no_env(_: &str) -> Option<String> {
        None
    }

    fn places(url: &str) -> Places {
        Places {
            npm: format!("{url}/npm/"),
            homebrew: format!("{url}/cask/"),
            native: format!("{url}/releases/"),
        }
    }

    fn settings(
        channel: Option<Channel>,
        env: &[(&str, &str)],
    ) -> impl FnOnce() -> Result<Settings, Settings> {
        let env = env
            .iter()
            .map(|(name, value)| (name.to_string(), json!(value)))
            .collect();
        move || Ok(Settings { channel, env })
    }

    fn write(root: &Path, path: &str) -> PathBuf {
        let path = root.join(path);
        fs::create_dir_all(path.parent().expect("parent")).expect("dir");
        fs::write(&path, "").expect("write");
        path
    }

    #[test]
    fn the_installation_decides_where_claude_code_is_looked_up() {
        let scratch = Scratch::new("claude-sources");
        let root = &scratch.0;
        assert_eq!(source(None), Source::Npm);
        let package = write(
            root,
            "prefix/lib/node_modules/@anthropic-ai/claude-code/bin/claude.exe",
        );
        assert_eq!(source(Some(&package)), Source::Npm);
        write(
            root,
            "npm/node_modules/@anthropic-ai/claude-code/package.json",
        );
        assert_eq!(source(Some(&write(root, "npm/claude.cmd"))), Source::Npm);
        let stable = write(root, "homebrew/Caskroom/claude-code/2.1.332/claude");
        assert_eq!(source(Some(&stable)), Source::Homebrew(Channel::Stable));
        let latest = write(root, "homebrew/Caskroom/claude-code@latest/2.1.336/claude");
        assert_eq!(source(Some(&latest)), Source::Homebrew(Channel::Latest));
        let native = write(root, "home/.local/share/claude/versions/2.1.335");
        assert_eq!(source(Some(&native)), Source::Native);
        #[cfg(unix)]
        {
            // The launchers are links into the installation.
            let bin = root.join("bin");
            fs::create_dir_all(&bin).expect("dir");
            std::os::unix::fs::symlink(&native, bin.join("native")).expect("link");
            std::os::unix::fs::symlink(&latest, bin.join("brew")).expect("link");
            std::os::unix::fs::symlink(&package, bin.join("npm")).expect("link");
            assert_eq!(source(Some(&bin.join("native"))), Source::Native);
            assert_eq!(
                source(Some(&bin.join("brew"))),
                Source::Homebrew(Channel::Latest)
            );
            assert_eq!(source(Some(&bin.join("npm"))), Source::Npm);
        }
    }

    #[test]
    fn each_source_asks_its_channel_and_answers_the_changelog() {
        let scratch = Scratch::new("claude-answers");
        let root = &scratch.0;
        let native = write(root, "versions/2.1.335");
        let cask = write(root, "Caskroom/claude-code/2.1.332/claude");
        // Recorded on 2026-12-04, cut to the fields read and a neighbour.
        let npm = br#"{"name":"@anthropic-ai/claude-code","version":"2.1.336","bin":{"claude":"bin/claude.exe"}}"#;
        let brew = br#"{"token":"claude-code","name":["Claude Code"],"version":"2.1.332"}"#;
        // Where the CLI is, the settings' channel, the path asked, the answer
        // and the version read from it.
        type Case<'a> = (
            Option<&'a Path>,
            Option<Channel>,
            &'a str,
            &'a [u8],
            &'a str,
        );
        let cases: [Case; 5] = [
            (None, None, "/npm/latest", npm, "2.1.336"),
            (None, Some(Channel::Stable), "/npm/stable", npm, "2.1.336"),
            (
                Some(&native),
                None,
                "/releases/latest",
                b"2.1.336\n",
                "2.1.336",
            ),
            (
                Some(&native),
                Some(Channel::Stable),
                "/releases/stable",
                b"2.1.332",
                "2.1.332",
            ),
            // The cask's own channel, whatever the settings say.
            (
                Some(&cask),
                Some(Channel::Latest),
                "/cask/claude-code.json",
                brew,
                "2.1.332",
            ),
        ];
        for (path, channel, asked, body, version) in cases {
            let server = Server::answer(response("200 OK", &[], body));
            let found = latest_version(
                &request(path),
                &no_env,
                settings(channel, &[]),
                &places(&server.url),
            )
            .expect("an answer");
            assert_eq!(
                found.answer,
                json!({ "format": "litheAgentLatestVersion", "version": 0, "latest": version,
                    "releaseNotesUrl": "https://github.com/anthropics/claude-code/blob/main/CHANGELOG.md" })
            );
            assert!(found.degraded.is_empty());
            assert!(lithe_plugin_agents::is_page_url(RELEASE_NOTES));
            let seen = server.seen();
            assert_eq!(seen[0].line, format!("GET {asked} HTTP/1.1"), "{asked}");
            assert!(seen[0]
                .header("user-agent")
                .is_some_and(|agent| agent.starts_with("lithe-claude-code-plugin/")));
        }
    }

    #[test]
    fn the_published_places_are_https() {
        let places = Places::published();
        for url in [
            format!("{}latest", places.npm),
            format!("{}claude-code@latest.json", places.homebrew),
            format!("{}stable", places.native),
        ] {
            assert!(lithe_plugin_agents::is_page_url(&url), "{url}");
        }
    }

    #[test]
    fn settings_give_the_channel_and_env() {
        let scratch = Scratch::new("claude-settings");
        let path = scratch.0.join("settings.json");
        assert!(read_settings(Some(&path)).is_ok_and(|s| s.channel.is_none()));
        fs::write(
            &path,
            r#"{ "autoUpdatesChannel": "stable", "env": { "HTTPS_PROXY": "http://p:1", "N": 1 } }"#,
        )
        .expect("write");
        let read = read_settings(Some(&path)).expect("settings");
        assert_eq!(read.channel, Some(Channel::Stable));
        assert_eq!(read.env.get("HTTPS_PROXY"), Some(&json!("http://p:1")));
        assert_eq!(read.env.get("N"), None);
        fs::write(&path, r#"{ "autoUpdatesChannel": "beta" }"#).expect("write");
        assert!(read_settings(Some(&path)).is_ok_and(|s| s.channel.is_none()));
        fs::write(&path, "{ not json").expect("write");
        assert!(read_settings(Some(&path)).is_err());
    }

    #[test]
    fn the_environment_wins_over_settings_and_failed_reads_degrade() {
        // The proxy in the settings is only used when the environment has
        // none; a proxy that is not a URL fails before anything is sent.
        let env: HashMap<&str, &str> = HashMap::from([("HTTPS_PROXY", "http://[not a proxy")]);
        let error = latest_version(
            &request(None),
            &|name| env.get(name).map(|v| v.to_string()),
            settings(None, &[("HTTPS_PROXY", "http://127.0.0.1:9")]),
            &Places::published(),
        )
        .err()
        .expect("invalid proxy");
        assert_eq!(code(&error), "claude.latestVersion.invalidProxy");
        let error = latest_version(
            &request(None),
            &no_env,
            settings(None, &[("https_proxy", "http://[not a proxy")]),
            &Places::published(),
        )
        .err()
        .expect("invalid proxy from settings");
        assert_eq!(code(&error), "claude.latestVersion.invalidProxy");

        // Unreadable settings and certificates degrade the lookup, which
        // still answers.
        let server = Server::answer(response("200 OK", &[], b"2.1.336"));
        let scratch = Scratch::new("claude-native");
        let native = write(&scratch.0, "versions/2.1.335");
        let found = latest_version(
            &request(Some(&native)),
            &|name| (name == "NODE_EXTRA_CA_CERTS").then(|| "/nonexistent/ca.pem".to_string()),
            || Err(Settings::default()),
            &places(&server.url),
        )
        .expect("an answer");
        assert_eq!(found.answer["latest"], "2.1.336");
        assert_eq!(
            found.degraded,
            [UNREADABLE_SETTINGS, UNREADABLE_CERTIFICATES]
        );
        server.seen();
    }

    #[test]
    fn no_lookup_while_nonessential_traffic_is_off() {
        for value in ["1", "true", " YES ", "on"] {
            let error = latest_version(
                &request(None),
                &|name| {
                    (name == "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC").then(|| value.to_string())
                },
                settings(None, &[]),
                &Places::published(),
            )
            .err()
            .expect("disabled");
            assert_eq!(code(&error), "claude.latestVersion.disabled");
        }
        let error = latest_version(
            &request(None),
            &no_env,
            settings(None, &[("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1")]),
            &Places::published(),
        )
        .err()
        .expect("disabled in settings");
        assert_eq!(code(&error), "claude.latestVersion.disabled");
        assert!(!truthy("0") && !truthy("false") && !truthy(""));
    }

    #[test]
    fn failures_have_one_code_each() {
        for (answer, expected) in [
            (
                response("200 OK", &[], b"<html>"),
                "claude.latestVersion.invalidResponse",
            ),
            (
                response("200 OK", &[], br#"{"version":"2.1 beta"}"#),
                "claude.latestVersion.invalidResponse",
            ),
            (
                response("503 Service Unavailable", &[], b""),
                "claude.latestVersion.httpStatus",
            ),
            (
                response("429 Too Many Requests", &[], b""),
                "claude.latestVersion.rateLimited",
            ),
        ] {
            let server = Server::answer(answer);
            let error = latest_version(
                &request(None),
                &no_env,
                settings(None, &[]),
                &places(&server.url),
            )
            .err()
            .expect("a failure");
            assert_eq!(code(&error), expected);
            server.seen();
        }
        let error = latest_version(
            &json!({ "agentID": "codex" }),
            &no_env,
            settings(None, &[]),
            &Places::published(),
        )
        .err()
        .expect("another agent");
        assert_eq!(code(&error), "claude.latestVersion.unknownAgent");
        for bad in [
            json!({ "agentID": "claude", "timeoutMilliseconds": 20000 }),
            json!({ "agentID": "claude", "timeoutMilliseconds": 20000,
                "maximumResponseBytes": 1048576, "toolPath": 7 }),
        ] {
            let error = latest_version(&bad, &no_env, settings(None, &[]), &Places::published())
                .err()
                .expect("bad");
            assert_eq!(code(&error), "claude.latestVersion.invalidParams", "{bad}");
        }
    }
}
