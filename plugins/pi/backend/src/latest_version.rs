//! `pi.latestVersion`: the newest published version of Pi, for the versions
//! Lithe's agents page shows (`agents.cliVersions`).
//!
//! Core asks only when the host's agents page opens and its last answer is
//! six hours old, or when the user checks; it keeps the answer and compares
//! it with the installed version itself. This function only looks the
//! version up where `pi update` does: Pi 1.8.0 (`utils/version-check.js`)
//! asks `https://pi.dev/api/latest-version` however Pi was installed, and
//! reads `version` from its JSON answer. Pi keeps its changes on one page,
//! `https://pi.dev/changelog`, which is the release notes of every version.
//!
//! The exchange goes through the proxy Pi would use. Pi's fetch takes the
//! first of `https_proxy` and `HTTPS_PROXY`; when neither is set, Pi sets
//! `HTTPS_PROXY` to `httpProxy` of its `settings.json`; without that it
//! takes `http_proxy` or `HTTP_PROXY`. It skips the hosts of `no_proxy` or
//! `NO_PROXY`. It trusts the system's roots, or Mozilla's and the PEM file
//! `NODE_EXTRA_CA_CERTS` names; like Node.js, it skips that file when it
//! cannot read it, and reports the degradation. With `PI_OFFLINE` set, Pi
//! makes no version lookup, and neither does this function.

use std::fs;
use std::path::{Path, PathBuf};

use lithe_plugin_sdk::{FunctionError, PluginError};
use serde_json::{json, Value};

use crate::jsonc::{self, Syntax};
use crate::launch::AGENT;
use crate::network::{self, Budget, Failure, Network};

pub const FUNCTION: &str = "pi.latestVersion";
/// Reported when Pi's `settings.json` cannot be read, and no `httpProxy`
/// of it is used.
pub const UNREADABLE_SETTINGS: &str = "latestVersion.unreadableSettings";
/// Reported when `NODE_EXTRA_CA_CERTS` names a file that cannot be read,
/// and the system's roots are used without it.
pub const UNREADABLE_CERTIFICATES: &str = "latestVersion.unreadableCertificates";

/// The `format` of a latest-version answer.
const FORMAT: &str = "litheAgentLatestVersion";
/// Sent with every request, as the place asks clients to name themselves.
pub(crate) const USER_AGENT: &str = concat!("lithe-pi-plugin/", env!("CARGO_PKG_VERSION"));
/// Where Pi's changes are written, version by version.
const RELEASE_NOTES: &str = "https://pi.dev/changelog";
/// The largest settings file read.
const MAX_SETTINGS: u64 = 16 * 1024 * 1024;

/// The address asked. Tests point it at a local server.
pub struct Places {
    pub latest: String,
}

impl Places {
    pub fn published() -> Self {
        Self {
            latest: "https://pi.dev/api/latest-version".into(),
        }
    }
}

/// What Pi's `settings.json` says about version lookups.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Settings {
    /// `httpProxy`, when it is a string that is not blank.
    pub http_proxy: Option<String>,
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
        "pi.latestVersion.unknownAgent",
        "This plugin looks up only the pi agent's version.",
    )
}

fn invalid_params() -> FunctionError {
    refusal(
        "pi.latestVersion.invalidParams",
        "The request does not carry the agent, tool path and budget as Core sends them.",
    )
}

fn disabled() -> FunctionError {
    refusal(
        "pi.latestVersion.disabled",
        "Pi is set to work offline (PI_OFFLINE), so its version is not looked up.",
    )
}

fn invalid_response() -> FunctionError {
    refusal(
        "pi.latestVersion.invalidResponse",
        "The place Pi is published did not answer with a version.",
    )
}

fn failed(failure: Failure) -> FunctionError {
    match failure {
        Failure::InvalidProxy => refusal(
            "pi.latestVersion.invalidProxy",
            "The proxy Pi is set to use is not a proxy URL.",
        ),
        Failure::Unreachable => refusal(
            "pi.latestVersion.unreachable",
            "The place Pi is published could not be reached.",
        ),
        Failure::Timeout => refusal(
            "pi.latestVersion.timeout",
            "The place Pi is published did not answer in time.",
        ),
        Failure::RateLimited => refusal(
            "pi.latestVersion.rateLimited",
            "The place Pi is published refused the request for its rate limit.",
        ),
        Failure::HttpStatus => refusal(
            "pi.latestVersion.httpStatus",
            "The place Pi is published answered with an error status.",
        ),
        Failure::TooLarge => refusal(
            "pi.latestVersion.tooLarge",
            "The answer was larger than Lithe allows.",
        ),
    }
}

/// Pi's `settings.json`: in `PI_CODING_AGENT_DIR` (a leading `~` is the
/// home directory, as Pi expands it), else in `~/.pi/agent`.
pub fn settings_path() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from);
    let directory = match std::env::var("PI_CODING_AGENT_DIR") {
        Ok(dir) if !dir.is_empty() => match dir.strip_prefix('~') {
            Some(rest) => home?.join(rest.trim_start_matches(['/', '\\'])),
            None => PathBuf::from(dir),
        },
        _ => home?.join(".pi").join("agent"),
    };
    Some(directory.join("settings.json"))
}

/// Reads the settings at `path`. A missing file is no settings; one that
/// cannot be read or is not a JSON object is `Err`, and no settings.
pub fn read_settings(path: Option<&Path>) -> Result<Settings, Settings> {
    let Some(path) = path else {
        return Ok(Settings::default());
    };
    match fs::metadata(path) {
        Ok(metadata) if metadata.len() > MAX_SETTINGS => return Err(Settings::default()),
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Settings::default())
        }
        Err(_) => return Err(Settings::default()),
    }
    let Ok(text) = fs::read_to_string(path) else {
        return Err(Settings::default());
    };
    let Some(root) = jsonc::object(&text, Syntax::Json) else {
        return Err(Settings::default());
    };
    let http_proxy = root
        .get("httpProxy")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|proxy| !proxy.is_empty())
        .map(str::to_string);
    Ok(Settings { http_proxy })
}

/// Answers `{agentID, installedVersion?, toolPath?, timeoutMilliseconds,
/// maximumResponseBytes}` with the newest version of Pi. `env` is the
/// backend's environment; `settings` reads Pi's settings, with
/// [`read_settings`], once the request is valid.
pub fn latest_version(
    params: &Value,
    env: &dyn Fn(&str) -> Option<String>,
    settings: impl FnOnce() -> Result<Settings, Settings>,
    places: &Places,
) -> Result<Found, FunctionError> {
    if params["agentID"] != AGENT {
        return Err(unknown_agent());
    }
    let budget = Budget::of(params).ok_or_else(invalid_params)?;
    if !matches!(params.get("toolPath"), None | Some(Value::Null))
        && !params["toolPath"]
            .as_str()
            .is_some_and(|path| Path::new(path).is_absolute())
    {
        return Err(invalid_params());
    }
    if !matches!(
        params.get("installedVersion"),
        None | Some(Value::Null | Value::String(_))
    ) {
        return Err(invalid_params());
    }
    let set = |name: &str| env(name).filter(|value| !value.trim().is_empty());
    if set("PI_OFFLINE").is_some() {
        return Err(disabled());
    }
    let mut degraded = Vec::new();
    let settings = settings().unwrap_or_else(|settings| {
        degraded.push(UNREADABLE_SETTINGS);
        settings
    });
    let network = network_of(&set, settings, &mut degraded);
    let body = network::get(
        &places.latest,
        &[("Accept", "application/json")],
        &network,
        budget,
        USER_AGENT,
    )
    .map_err(failed)?;
    let version = read(&body).ok_or_else(invalid_response)?;
    Ok(Found {
        answer: json!({ "format": FORMAT, "version": 0, "latest": version,
            "releaseNotesUrl": RELEASE_NOTES }),
        degraded,
    })
}

/// The proxy and certificates Pi would use, from its environment (`set`
/// gives a variable that is set and not blank) and its settings; a
/// certificate file that cannot be read is left out and noted in `degraded`.
pub(crate) fn network_of(
    set: &dyn Fn(&str) -> Option<String>,
    settings: Settings,
    degraded: &mut Vec<&'static str>,
) -> Network {
    let proxy = set("https_proxy")
        .or_else(|| set("HTTPS_PROXY"))
        .or(settings.http_proxy)
        .or_else(|| set("http_proxy"))
        .or_else(|| set("HTTP_PROXY"));
    let extra_roots = match set("NODE_EXTRA_CA_CERTS") {
        Some(path) => network::certificates(Path::new(path.trim())).unwrap_or_else(|_| {
            degraded.push(UNREADABLE_CERTIFICATES);
            Vec::new()
        }),
        None => Vec::new(),
    };
    Network {
        proxy: proxy.map(|proxy| proxy.trim().to_string()),
        no_proxy: set("no_proxy")
            .or_else(|| set("NO_PROXY"))
            .unwrap_or_default(),
        extra_roots,
    }
}

/// The version of an answer of pi.dev, trimmed as Pi trims it; `None` when
/// the answer holds no version Core takes.
fn read(body: &[u8]) -> Option<String> {
    let value: Value = serde_json::from_slice(body).ok()?;
    let version = value["version"].as_str()?.trim();
    is_version(version).then(|| version.to_string())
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
            .find(|part| part.starts_with("pi.latestVersion."))
            .unwrap_or(&text)
            .to_string()
    }

    fn request() -> Value {
        json!({ "agentID": "pi", "installedVersion": "1.7.0",
            "toolPath": std::env::temp_dir().join("pi"),
            "timeoutMilliseconds": 20000, "maximumResponseBytes": 1048576 })
    }

    fn no_env(_: &str) -> Option<String> {
        None
    }

    fn no_settings() -> Result<Settings, Settings> {
        Ok(Settings::default())
    }

    fn env_of(pairs: &[(&'static str, &'static str)]) -> HashMap<&'static str, &'static str> {
        pairs.iter().copied().collect()
    }

    /// The answer pi.dev gave on 2026-12-04.
    const RECORDED: &str =
        r#"{"ok":true,"version":"1.8.0","packageName":"@earendil-works/pi-coding-agent"}"#;

    #[test]
    fn pi_dev_answers_the_newest_version_and_the_changelog() {
        let server = Server::answer(response(
            "200 OK",
            &[("Content-Type", "application/json")],
            RECORDED.as_bytes(),
        ));
        let places = Places {
            latest: format!("{}/api/latest-version", server.url),
        };
        let found = latest_version(&request(), &no_env, no_settings, &places).expect("an answer");
        assert_eq!(
            found.answer,
            json!({ "format": "litheAgentLatestVersion", "version": 0, "latest": "1.8.0",
                "releaseNotesUrl": "https://pi.dev/changelog" })
        );
        assert!(found.degraded.is_empty());
        assert!(lithe_plugin_agents::is_page_url(RELEASE_NOTES));
        let seen = server.seen();
        assert_eq!(seen[0].line, "GET /api/latest-version HTTP/1.1");
        assert_eq!(seen[0].header("accept"), Some("application/json"));
        assert!(seen[0]
            .header("user-agent")
            .is_some_and(|agent| agent.starts_with("lithe-pi-plugin/")));
    }

    #[test]
    fn the_published_place_is_an_https_page_of_pi() {
        assert!(lithe_plugin_agents::is_page_url(
            &Places::published().latest
        ));
    }

    #[test]
    fn answers_without_a_version_core_takes_are_refused() {
        for body in [
            r#"{"ok":true}"#,
            r#"{"version":7}"#,
            r#"{"version":"  "}"#,
            r#"{"version":"1.8.0 (stable)"}"#,
            "<html>not JSON</html>",
        ] {
            assert_eq!(read(body.as_bytes()), None, "{body}");
        }
        // Pi trims the version it reads.
        assert_eq!(
            read(br#"{"version":" 1.8.0\n"}"#),
            Some("1.8.0".to_string())
        );
        let server = Server::answer(response("200 OK", &[], b"{}"));
        let places = Places {
            latest: server.url.clone(),
        };
        let error = latest_version(&request(), &no_env, no_settings, &places)
            .err()
            .expect("no version");
        assert_eq!(code(&error), "pi.latestVersion.invalidResponse");
        server.seen();
    }

    #[test]
    fn failures_have_one_code_each() {
        let cases = [
            (
                response("503 Service Unavailable", &[], b""),
                "pi.latestVersion.httpStatus",
            ),
            (
                response("429 Too Many Requests", &[], b""),
                "pi.latestVersion.rateLimited",
            ),
        ];
        for (answer, expected) in cases {
            let server = Server::answer(answer);
            let places = Places {
                latest: server.url.clone(),
            };
            let error = latest_version(&request(), &no_env, no_settings, &places)
                .err()
                .expect("a failure");
            assert_eq!(code(&error), expected);
            server.seen();
        }
        let large = Server::answer(response("200 OK", &[], &[b' '; 4096]));
        let mut small = request();
        small["maximumResponseBytes"] = json!(1024);
        let places = Places {
            latest: large.url.clone(),
        };
        let error = latest_version(&small, &no_env, no_settings, &places)
            .err()
            .expect("too large");
        assert_eq!(code(&error), "pi.latestVersion.tooLarge");
        large.seen();

        let error = latest_version(
            &json!({ "agentID": "codex", "timeoutMilliseconds": 20000,
                "maximumResponseBytes": 1048576 }),
            &no_env,
            no_settings,
            &Places::published(),
        )
        .err()
        .expect("another agent");
        assert_eq!(code(&error), "pi.latestVersion.unknownAgent");
        for bad in [
            json!({ "agentID": "pi" }),
            json!({ "agentID": "pi", "timeoutMilliseconds": 20000,
                "maximumResponseBytes": 1048576, "toolPath": "relative/pi" }),
            json!({ "agentID": "pi", "timeoutMilliseconds": 20000,
                "maximumResponseBytes": 1048576, "toolPath": 7 }),
            json!({ "agentID": "pi", "timeoutMilliseconds": 20000,
                "maximumResponseBytes": 1048576, "installedVersion": 1 }),
        ] {
            let error = latest_version(&bad, &no_env, no_settings, &Places::published())
                .err()
                .expect("bad");
            assert_eq!(code(&error), "pi.latestVersion.invalidParams", "{bad}");
        }
    }

    #[test]
    fn pi_offline_means_no_lookup() {
        let env = env_of(&[("PI_OFFLINE", "1")]);
        let error = latest_version(
            &request(),
            &|name| env.get(name).map(|v| v.to_string()),
            || panic!("settings are not read when Pi is offline"),
            &Places::published(),
        )
        .err()
        .expect("offline");
        assert_eq!(code(&error), "pi.latestVersion.disabled");
    }

    /// The proxy and the hosts that bypass it for `env` and `settings`.
    fn proxy_of(
        env: &[(&'static str, &'static str)],
        settings: Settings,
    ) -> (Option<String>, String) {
        let env = env_of(env);
        let set = |name: &str| {
            env.get(name)
                .map(|v| v.to_string())
                .filter(|v| !v.trim().is_empty())
        };
        let network = network_of(&set, settings, &mut Vec::new());
        (network.proxy, network.no_proxy)
    }

    #[test]
    fn the_proxy_follows_pis_order() {
        let with = |proxy: &str| Settings {
            http_proxy: Some(proxy.to_string()),
        };
        let proxy = |env: &[(&'static str, &'static str)], settings| proxy_of(env, settings).0;
        // https_proxy, then HTTPS_PROXY, then httpProxy of the settings, then
        // http_proxy and HTTP_PROXY.
        assert_eq!(
            proxy(
                &[("https_proxy", "http://a"), ("HTTPS_PROXY", "http://b")],
                with("http://s")
            ),
            Some("http://a".into())
        );
        assert_eq!(
            proxy(
                &[("HTTPS_PROXY", "http://b"), ("http_proxy", "http://c")],
                with("http://s")
            ),
            Some("http://b".into())
        );
        assert_eq!(
            proxy(
                &[("http_proxy", "http://c"), ("HTTP_PROXY", "http://d")],
                with(" http://s ")
            ),
            Some("http://s".into())
        );
        assert_eq!(
            proxy(
                &[("http_proxy", "http://c"), ("HTTP_PROXY", "http://d")],
                Settings::default()
            ),
            Some("http://c".into())
        );
        assert_eq!(
            proxy(
                &[("HTTPS_PROXY", " "), ("HTTP_PROXY", "http://d")],
                Settings::default()
            ),
            Some("http://d".into())
        );
        assert_eq!(proxy(&[], Settings::default()), None);
        assert_eq!(
            proxy_of(
                &[("no_proxy", "localhost"), ("NO_PROXY", "pi.dev")],
                Settings::default()
            )
            .1,
            "localhost"
        );
        assert_eq!(
            proxy_of(&[("NO_PROXY", "pi.dev")], Settings::default()).1,
            "pi.dev"
        );

        // An unusable proxy fails before anything is sent.
        let env = env_of(&[("HTTPS_PROXY", "http://[not a proxy")]);
        let error = latest_version(
            &request(),
            &|name| env.get(name).map(|v| v.to_string()),
            no_settings,
            &Places::published(),
        )
        .err()
        .expect("an unusable proxy");
        assert_eq!(code(&error), "pi.latestVersion.invalidProxy");
    }

    #[test]
    fn settings_give_the_proxy_and_unreadable_ones_are_reported() {
        let scratch = Scratch::new("settings");
        let root = &scratch.0;
        let path = root.join("settings.json");
        assert_eq!(read_settings(Some(&path)), Ok(Settings::default()));
        fs::write(
            &path,
            "\u{feff}{\"httpProxy\": \" http://proxy.example:8080 \", \"theme\": \"dark\"}",
        )
        .expect("write");
        assert_eq!(
            read_settings(Some(&path)),
            Ok(Settings {
                http_proxy: Some("http://proxy.example:8080".into())
            })
        );
        fs::write(&path, "{\"httpProxy\": 7}").expect("write");
        assert_eq!(read_settings(Some(&path)), Ok(Settings::default()));
        fs::write(&path, "not JSON").expect("write");
        assert_eq!(read_settings(Some(&path)), Err(Settings::default()));
        assert_eq!(read_settings(None), Ok(Settings::default()));

        // An unreadable settings file and certificate file are reported, and
        // the lookup goes on without them.
        let server = Server::answer(response("200 OK", &[], RECORDED.as_bytes()));
        let places = Places {
            latest: server.url.clone(),
        };
        let env = env_of(&[("NODE_EXTRA_CA_CERTS", "/nonexistent/pi-ca.pem")]);
        let found = latest_version(
            &request(),
            &|name| env.get(name).map(|v| v.to_string()),
            || Err(Settings::default()),
            &places,
        )
        .expect("an answer");
        assert_eq!(found.answer["latest"], "1.8.0");
        assert_eq!(
            found.degraded,
            [UNREADABLE_SETTINGS, UNREADABLE_CERTIFICATES]
        );
        server.seen();
    }

    #[test]
    fn versions_follow_the_contract() {
        for good in ["1.8.0", "v2.0.0-rc.1", "1.0.0+build.7", "nightly_2026"] {
            assert!(is_version(good), "{good}");
        }
        for bad in ["", "1.0 beta", "1,0", "é", &"1".repeat(65)] {
            assert!(!is_version(bad), "{bad}");
        }
    }
}
