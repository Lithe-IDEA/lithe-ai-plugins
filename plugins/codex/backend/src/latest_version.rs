//! `codex.latestVersion`: the newest published version of Codex, for the
//! versions Lithe's agents page shows (`agents.cliVersions`).
//!
//! Core asks only when the host's agents page opens and its last answer is
//! six hours old, or when the user checks; it keeps the answer and compares
//! it with the installed version itself. This function only looks the
//! version up, where the `codex` the host found updates from. Codex checks
//! its own updates the same way (codex-rs `tui/src/updates.rs`), choosing by
//! how it was installed:
//!
//! | `codex` the host found | Asked | Field |
//! | --- | --- | --- |
//! | under `node_modules/@openai/codex`, or an npm shim beside it | npm registry, `@openai/codex`, dist-tag `latest` | `version` |
//! | under `Caskroom/codex` (the Homebrew cask) | Homebrew's cask API, `codex` | `version` |
//! | anything else, such as a standalone binary | GitHub Releases, `openai/codex`, latest release | `tag_name` without `rust-v`, `published_at` |
//! | none | npm registry, as above | the plugin's installer uses npm |
//!
//! All three answer without an account and over HTTPS; npm and Homebrew are
//! what `npm install -g @openai/codex` and `brew upgrade --cask codex` would
//! install, and GitHub Releases is where OpenAI publishes every build. The
//! release notes are the GitHub release of that version, `rust-v<version>`.
//!
//! The exchange goes through the proxy Codex would use: `HTTPS_PROXY`, else
//! `ALL_PROXY` (each also lowercase), skipped for the hosts of `NO_PROXY`;
//! and trusts what Codex trusts: the system's roots, or Mozilla's and the
//! PEM file `CODEX_CA_CERTIFICATE`, else `SSL_CERT_FILE`, names. Codex does
//! not start with an unreadable file there, and the check fails the same way.

use std::fs;
use std::path::{Path, PathBuf};

use lithe_plugin_sdk::{FunctionError, PluginError};
use serde_json::{json, Map, Value};

use crate::launch::AGENT;
use crate::network::{self, Budget, Failure, Network};
use crate::text::timestamp_ms;

pub const FUNCTION: &str = "codex.latestVersion";

/// The `format` of a latest-version answer.
const FORMAT: &str = "litheAgentLatestVersion";
/// Sent with every request, as the places ask clients to name themselves.
pub(crate) const USER_AGENT: &str = concat!("lithe-codex-plugin/", env!("CARGO_PKG_VERSION"));
/// The release tag of a Codex version is this prefix and the version.
const TAG_PREFIX: &str = "rust-v";
/// The largest integer a JSON number carries exactly.
const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;

/// Where Codex is published, by how the found `codex` was installed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Npm,
    Homebrew,
    GitHub,
}

/// The addresses asked. Tests point them at a local server.
pub struct Places {
    pub npm: String,
    pub homebrew: String,
    pub github: String,
}

impl Places {
    pub fn published() -> Self {
        Self {
            npm: "https://registry.npmjs.org/@openai%2fcodex/latest".into(),
            homebrew: "https://formulae.brew.sh/api/cask/codex.json".into(),
            github: "https://api.github.com/repos/openai/codex/releases/latest".into(),
        }
    }
}

fn refusal(code: &'static str, message: &'static str) -> FunctionError {
    PluginError::new(code, message).into()
}

fn unknown_agent() -> FunctionError {
    refusal(
        "codex.latestVersion.unknownAgent",
        "This plugin looks up only the codex agent's version.",
    )
}

fn invalid_params() -> FunctionError {
    refusal(
        "codex.latestVersion.invalidParams",
        "The request does not carry the agent, tool path and budget as Core sends them.",
    )
}

fn unreadable_certificates() -> FunctionError {
    refusal(
        "codex.latestVersion.unreadableCertificates",
        "The certificate file Codex is set to trust cannot be read or holds no certificate.",
    )
}

fn invalid_response() -> FunctionError {
    refusal(
        "codex.latestVersion.invalidResponse",
        "The place Codex is published did not answer with a version.",
    )
}

fn failed(failure: Failure) -> FunctionError {
    match failure {
        Failure::InvalidProxy => refusal(
            "codex.latestVersion.invalidProxy",
            "The proxy Codex is set to use is not a proxy URL.",
        ),
        Failure::Unreachable => refusal(
            "codex.latestVersion.unreachable",
            "The place Codex is published could not be reached.",
        ),
        Failure::Timeout => refusal(
            "codex.latestVersion.timeout",
            "The place Codex is published did not answer in time.",
        ),
        Failure::RateLimited => refusal(
            "codex.latestVersion.rateLimited",
            "The place Codex is published refused the request for its rate limit.",
        ),
        Failure::HttpStatus => refusal(
            "codex.latestVersion.httpStatus",
            "The place Codex is published answered with an error status.",
        ),
        Failure::TooLarge => refusal(
            "codex.latestVersion.tooLarge",
            "The answer was larger than Lithe allows.",
        ),
    }
}

/// Answers `{agentID, installedVersion?, toolPath?, timeoutMilliseconds,
/// maximumResponseBytes}` with the newest version of Codex.
pub fn latest_version(
    params: &Value,
    env: &dyn Fn(&str) -> Option<String>,
    places: &Places,
) -> Result<Value, FunctionError> {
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
    let network = network_of(env)?;
    let source = source(tool_path.as_deref());
    let (url, headers): (&str, &[(&str, &str)]) = match source {
        Source::Npm => (&places.npm, &[("Accept", "application/json")]),
        Source::Homebrew => (&places.homebrew, &[("Accept", "application/json")]),
        Source::GitHub => (
            &places.github,
            &[
                ("Accept", "application/vnd.github+json"),
                ("X-GitHub-Api-Version", "2022-11-28"),
            ],
        ),
    };
    let body = network::get(url, headers, &network, budget, USER_AGENT).map_err(failed)?;
    let (version, published_at_ms) = read(source, &body).ok_or_else(invalid_response)?;
    let mut answer = Map::new();
    answer.insert("format".into(), json!(FORMAT));
    answer.insert("version".into(), json!(0));
    answer.insert("latest".into(), json!(version));
    if let Some(at) = published_at_ms {
        answer.insert("publishedAtMs".into(), json!(at));
    }
    answer.insert(
        "releaseNotesUrl".into(),
        json!(format!(
            "https://github.com/openai/codex/releases/tag/{TAG_PREFIX}{version}"
        )),
    );
    Ok(Value::Object(answer))
}

/// The proxy and certificates Codex would use, from its environment.
pub(crate) fn network_of(env: &dyn Fn(&str) -> Option<String>) -> Result<Network, FunctionError> {
    let first = |names: &[&str]| {
        names
            .iter()
            .find_map(|name| env(name).filter(|value| !value.trim().is_empty()))
    };
    let proxy = first(&["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"]);
    let no_proxy = first(&["NO_PROXY", "no_proxy"]).unwrap_or_default();
    let extra_roots = match first(&["CODEX_CA_CERTIFICATE", "SSL_CERT_FILE"]) {
        Some(path) => {
            network::certificates(Path::new(path.trim())).map_err(|_| unreadable_certificates())?
        }
        None => Vec::new(),
    };
    Ok(Network {
        proxy: proxy.map(|proxy| proxy.trim().to_string()),
        no_proxy,
        extra_roots,
    })
}

/// Where the `codex` at `tool_path` updates from; npm when none was found,
/// the way the plugin installs Codex.
pub fn source(tool_path: Option<&Path>) -> Source {
    let Some(path) = tool_path else {
        return Source::Npm;
    };
    // Links lead to the installation: Homebrew's and npm's `bin/codex` are
    // links into the cask or the package.
    let resolved = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let text = resolved
        .to_string_lossy()
        .replace('\\', "/")
        .to_ascii_lowercase();
    // A Windows npm prefix holds `codex.cmd` beside `node_modules`.
    let shim = path.parent().is_some_and(|prefix| {
        prefix
            .join("node_modules")
            .join("@openai")
            .join("codex")
            .join("package.json")
            .is_file()
    });
    if text.contains("/caskroom/codex/") {
        Source::Homebrew
    } else if text.contains("/node_modules/@openai/codex/") || shim {
        Source::Npm
    } else {
        Source::GitHub
    }
}

/// The version, and its release time when the place gives one, of an
/// answer of `source`; `None` when the answer holds no version Core takes.
fn read(source: Source, body: &[u8]) -> Option<(String, Option<i64>)> {
    let value: Value = serde_json::from_slice(body).ok()?;
    let (version, published) = match source {
        Source::Npm | Source::Homebrew => (value["version"].as_str()?, None),
        Source::GitHub => (
            value["tag_name"].as_str()?.strip_prefix(TAG_PREFIX)?,
            value["published_at"]
                .as_str()
                .and_then(timestamp_ms)
                .filter(|at| (1..=MAX_SAFE_INTEGER).contains(at)),
        ),
    };
    is_version(version).then(|| (version.to_string(), published))
}

/// A version as the contract writes it: 1–64 bytes of ASCII letters,
/// digits, `.`, `-`, `_` and `+`.
pub fn is_version(version: &str) -> bool {
    (1..=64).contains(&version.len())
        && version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'+'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::network::tests::{response, Scratch, Server};
    use std::collections::HashMap;

    fn code(error: &FunctionError) -> String {
        let text = format!("{error:?}");
        text.split('"')
            .find(|part| part.starts_with("codex.latestVersion."))
            .unwrap_or(&text)
            .to_string()
    }

    fn request(tool_path: Option<&str>) -> Value {
        let mut params = json!({ "agentID": "codex", "installedVersion": "0.172.0",
            "timeoutMilliseconds": 20000, "maximumResponseBytes": 1048576 });
        if let Some(path) = tool_path {
            params["toolPath"] = json!(path);
        }
        params
    }

    fn no_env(_: &str) -> Option<String> {
        None
    }

    /// Places that all point at `url`, under the source's own path.
    fn places(url: &str) -> Places {
        Places {
            npm: format!("{url}/npm"),
            homebrew: format!("{url}/homebrew"),
            github: format!("{url}/github"),
        }
    }

    /// The answer the source's place gives, from the shapes the real ones
    /// answered on 2026-12-04, cut to the fields read and a neighbour.
    fn recorded(source: Source) -> &'static str {
        match source {
            Source::Npm => {
                r#"{"name":"@openai/codex","version":"0.173.0","bin":{"codex":"bin/codex.js"},"dist":{"tarball":"https://registry.npmjs.org/@openai/codex/-/codex-0.173.0.tgz"}}"#
            }
            Source::Homebrew => {
                r#"{"token":"codex","name":["Codex"],"version":"0.173.0","url":"https://github.com/openai/codex/releases/download/rust-v0.173.0/codex-package-aarch64-apple-darwin.tar.gz"}"#
            }
            Source::GitHub => {
                r#"{"tag_name":"rust-v0.173.0","name":"0.173.0","prerelease":false,"published_at":"2026-12-02T02:16:28Z","html_url":"https://github.com/openai/codex/releases/tag/rust-v0.173.0"}"#
            }
        }
    }

    #[test]
    fn the_installation_decides_where_codex_is_looked_up() {
        let scratch = Scratch::new("sources");
        let root = &scratch.0;
        let write = |path: &str| {
            let path = root.join(path);
            fs::create_dir_all(path.parent().expect("parent")).expect("dir");
            fs::write(&path, "").expect("write");
            path
        };
        assert_eq!(source(None), Source::Npm);
        let package = write("prefix/lib/node_modules/@openai/codex/bin/codex.js");
        assert_eq!(source(Some(&package)), Source::Npm);
        // A Windows npm prefix: the shim beside node_modules.
        write("npm/node_modules/@openai/codex/package.json");
        let shim = write("npm/codex.cmd");
        assert_eq!(source(Some(&shim)), Source::Npm);
        let cask = write("homebrew/Caskroom/codex/0.173.0/codex-aarch64-apple-darwin");
        assert_eq!(source(Some(&cask)), Source::Homebrew);
        let standalone = write("bin/codex");
        assert_eq!(source(Some(&standalone)), Source::GitHub);
        // A path that is gone still tells by its name.
        assert_eq!(
            source(Some(Path::new(
                "/gone/lib/node_modules/@openai/codex/bin/codex.js"
            ))),
            Source::Npm
        );
        #[cfg(unix)]
        {
            // Homebrew's and npm's bin/codex are links into the installation.
            let links = root.join("links");
            fs::create_dir_all(&links).expect("dir");
            std::os::unix::fs::symlink(&cask, links.join("brew-codex")).expect("link");
            std::os::unix::fs::symlink(&package, links.join("npm-codex")).expect("link");
            assert_eq!(source(Some(&links.join("brew-codex"))), Source::Homebrew);
            assert_eq!(source(Some(&links.join("npm-codex"))), Source::Npm);
        }
    }

    #[test]
    fn each_source_answers_its_newest_version_and_release_notes() {
        let scratch = Scratch::new("answers");
        let root = &scratch.0;
        let cask = root.join("Caskroom/codex/0.173.0/codex");
        fs::create_dir_all(cask.parent().expect("parent")).expect("dir");
        fs::write(&cask, "").expect("write");
        let standalone = root.join("bin/codex");
        fs::create_dir_all(standalone.parent().expect("parent")).expect("dir");
        fs::write(&standalone, "").expect("write");
        let cases = [
            (None, Source::Npm, "/npm", None),
            (Some(cask), Source::Homebrew, "/homebrew", None),
            (
                Some(standalone),
                Source::GitHub,
                "/github",
                Some(1_796_177_788_000_i64),
            ),
        ];
        for (path, source, asked, published) in cases {
            let server = Server::answer(response(
                "200 OK",
                &[("Content-Type", "application/json")],
                recorded(source).as_bytes(),
            ));
            let path = path.map(|path| path.to_string_lossy().into_owned());
            let answer = latest_version(&request(path.as_deref()), &no_env, &places(&server.url))
                .expect("an answer");
            let mut expected = json!({ "format": "litheAgentLatestVersion", "version": 0,
                "latest": "0.173.0",
                "releaseNotesUrl": "https://github.com/openai/codex/releases/tag/rust-v0.173.0" });
            if let Some(at) = published {
                expected["publishedAtMs"] = json!(at);
            }
            assert_eq!(answer, expected, "{source:?}");
            assert!(lithe_plugin_agents::is_page_url(
                answer["releaseNotesUrl"].as_str().expect("URL")
            ));
            let seen = server.seen();
            assert_eq!(seen[0].line, format!("GET {asked} HTTP/1.1"));
            assert!(seen[0]
                .header("user-agent")
                .is_some_and(|agent| agent.starts_with("lithe-codex-plugin/")));
            if source == Source::GitHub {
                assert_eq!(
                    seen[0].header("accept"),
                    Some("application/vnd.github+json")
                );
            }
        }
    }

    #[test]
    fn the_published_places_are_https_pages_of_codex() {
        let places = Places::published();
        for url in [&places.npm, &places.homebrew, &places.github] {
            assert!(lithe_plugin_agents::is_page_url(url), "{url}");
        }
    }

    #[test]
    fn answers_without_a_version_core_takes_are_refused() {
        let cases = [
            (Source::Npm, r#"{"name":"@openai/codex"}"#),
            (Source::Npm, r#"{"version":"0.173.0 (stable)"}"#),
            (Source::Npm, "<html>not JSON</html>"),
            (Source::Homebrew, r#"{"version":7}"#),
            (Source::GitHub, r#"{"tag_name":"v0.173.0"}"#),
            (
                Source::GitHub,
                &format!(r#"{{"tag_name":"rust-v{}"}}"#, "9".repeat(65)),
            ),
        ];
        for (source, body) in cases {
            assert_eq!(read(source, body.as_bytes()), None, "{body}");
        }
        // A release time that is not RFC 3339 is left out, not refused.
        assert_eq!(
            read(
                Source::GitHub,
                br#"{"tag_name":"rust-v1.0.0","published_at":"soon"}"#
            ),
            Some(("1.0.0".to_string(), None))
        );
        let server = Server::answer(response("200 OK", &[], b"{}"));
        let error =
            latest_version(&request(None), &no_env, &places(&server.url)).expect_err("no version");
        assert_eq!(code(&error), "codex.latestVersion.invalidResponse");
        server.seen();
    }

    #[test]
    fn failures_have_one_code_each() {
        let cases = [
            (
                response("404 Not Found", &[], b""),
                "codex.latestVersion.httpStatus",
            ),
            (
                response("403 Forbidden", &[("x-ratelimit-remaining", "0")], b""),
                "codex.latestVersion.rateLimited",
            ),
        ];
        for (answer, expected) in cases {
            let server = Server::answer(answer);
            let error = latest_version(&request(None), &no_env, &places(&server.url))
                .expect_err("a failure");
            assert_eq!(code(&error), expected);
            server.seen();
        }
        let large = Server::answer(response("200 OK", &[], &[b' '; 4096]));
        let mut small = request(None);
        small["maximumResponseBytes"] = json!(1024);
        let error = latest_version(&small, &no_env, &places(&large.url)).expect_err("too large");
        assert_eq!(code(&error), "codex.latestVersion.tooLarge");
        large.seen();

        let error = latest_version(
            &json!({ "agentID": "claude" }),
            &no_env,
            &Places::published(),
        )
        .expect_err("another agent");
        assert_eq!(code(&error), "codex.latestVersion.unknownAgent");
        for bad in [
            json!({ "agentID": "codex" }),
            json!({ "agentID": "codex", "timeoutMilliseconds": 20000,
                "maximumResponseBytes": 1048576, "toolPath": "relative/codex" }),
            json!({ "agentID": "codex", "timeoutMilliseconds": 20000,
                "maximumResponseBytes": 1048576, "installedVersion": 1 }),
        ] {
            let error = latest_version(&bad, &no_env, &Places::published()).expect_err("bad");
            assert_eq!(code(&error), "codex.latestVersion.invalidParams", "{bad}");
        }
    }

    #[test]
    fn codex_proxy_and_certificates_come_from_its_environment() {
        let env: HashMap<&str, &str> = HashMap::from([
            ("https_proxy", "http://lower.example:8080"),
            ("ALL_PROXY", "socks5://all.example:1080"),
            ("no_proxy", "localhost"),
        ]);
        let network = network_of(&|name| env.get(name).map(|v| v.to_string())).expect("network");
        assert_eq!(network.proxy.as_deref(), Some("http://lower.example:8080"));
        assert_eq!(network.no_proxy, "localhost");
        assert!(network.extra_roots.is_empty());
        let env: HashMap<&str, &str> = HashMap::from([
            ("HTTPS_PROXY", " "),
            ("all_proxy", "socks5://all.example:1080"),
        ]);
        let network = network_of(&|name| env.get(name).map(|v| v.to_string())).expect("network");
        assert_eq!(network.proxy.as_deref(), Some("socks5://all.example:1080"));
        // HTTP_PROXY applies to plain HTTP only, as in Codex.
        let env: HashMap<&str, &str> = HashMap::from([("HTTP_PROXY", "http://plain.example")]);
        let network = network_of(&|name| env.get(name).map(|v| v.to_string())).expect("network");
        assert_eq!(network.proxy, None);

        let env: HashMap<&str, &str> =
            HashMap::from([("CODEX_CA_CERTIFICATE", "/nonexistent/codex-ca.pem")]);
        let error = network_of(&|name| env.get(name).map(|v| v.to_string()))
            .expect_err("unreadable certificates");
        assert_eq!(code(&error), "codex.latestVersion.unreadableCertificates");

        // An unusable proxy fails before anything is sent.
        let env: HashMap<&str, &str> = HashMap::from([("HTTPS_PROXY", "http://[not a proxy")]);
        let error = latest_version(
            &request(None),
            &|name| env.get(name).map(|v| v.to_string()),
            &Places::published(),
        )
        .expect_err("invalid proxy");
        assert_eq!(code(&error), "codex.latestVersion.invalidProxy");
    }

    #[test]
    fn versions_follow_the_contract() {
        for good in ["0.173.0", "v2.0.0-rc.1", "1.0.0+build.7", "nightly_2026"] {
            assert!(is_version(good), "{good}");
        }
        for bad in ["", "1.0 beta", "1,0", "é", &"1".repeat(65)] {
            assert!(!is_version(bad), "{bad}");
        }
    }
}
