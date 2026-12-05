//! One bounded HTTPS GET, as the latest-version function needs it, and one
//! bounded request of a provider probe (`probe.rs`).
//!
//! Core gives the function a budget: `timeoutMilliseconds` for the whole
//! exchange (the name, the connection, the proxy, TLS, the request and the
//! body) and `maximumResponseBytes` of body. The exchange goes through the
//! proxy the CLI itself would use and trusts the certificates it would
//! trust; where both come from is the CLI's business (`latest_version.rs`),
//! this module only applies them:
//!
//! - The proxy is one URL for HTTPS, skipped for a host its `NO_PROXY` list
//!   names. ureq's own reading of the environment is never used.
//! - Without extra certificates the system's trust store decides, through
//!   the system's TLS (native-tls). With them, Mozilla's roots and the extra
//!   certificates decide, which is what Node.js does with
//!   `NODE_EXTRA_CA_CERTS`.
//!
//! A redirect may not leave HTTPS. No cookie or credential of the user's is
//! sent, and nothing of the answer is logged.

use std::fs;
use std::io::Read as _;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use ureq::tls::{Certificate, PemItem, RootCerts, TlsConfig, TlsProvider};
use ureq::{Agent, Proxy};

/// Core waits 30 seconds for the function; the exchange never waits longer.
const MAX_TIMEOUT_MS: u64 = 30_000;
/// Core asks for at most 1 MiB of a latest-version answer.
const MAX_BODY_BYTES: u64 = 1024 * 1024;
/// Core asks for at most 8 MiB of a probe's answer, a provider's list of
/// models.
const MAX_PROBE_BODY_BYTES: u64 = 8 * 1024 * 1024;
/// Redirects followed before the exchange gives up.
const MAX_REDIRECTS: u32 = 5;
/// The largest certificate file read.
const MAX_CERTIFICATE_FILE: u64 = 16 * 1024 * 1024;

/// What one exchange may spend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Budget {
    pub timeout: Duration,
    pub max_bytes: u64,
}

impl Budget {
    /// The budget of a `latestVersion` request: `timeoutMilliseconds` and
    /// `maximumResponseBytes`, positive integers, held to Core's own
    /// limits. `None` when either is missing or not a positive integer.
    pub fn of(params: &Value) -> Option<Self> {
        Self::within(params, MAX_BODY_BYTES)
    }

    /// The budget of a provider probe: the same fields, with Core's larger
    /// limit for a list of models.
    pub fn of_probe(params: &Value) -> Option<Self> {
        Self::within(params, MAX_PROBE_BODY_BYTES)
    }

    fn within(params: &Value, max_body_bytes: u64) -> Option<Self> {
        let timeout = params["timeoutMilliseconds"]
            .as_u64()
            .filter(|ms| *ms > 0)?;
        let max_bytes = params["maximumResponseBytes"]
            .as_u64()
            .filter(|bytes| *bytes > 0)?;
        Some(Self {
            timeout: Duration::from_millis(timeout.min(MAX_TIMEOUT_MS)),
            max_bytes: max_bytes.min(max_body_bytes),
        })
    }
}

/// How the CLI reaches the network.
#[derive(Debug, Clone, Default)]
pub struct Network {
    /// The proxy for HTTPS, a URL as the CLI's setting writes it.
    pub proxy: Option<String>,
    /// The hosts that bypass the proxy: a `NO_PROXY` list.
    pub no_proxy: String,
    /// Certificates trusted besides the default roots. Empty: the system's
    /// trust store alone.
    pub extra_roots: Vec<Certificate<'static>>,
}

/// Why an exchange did not give an answer. Each is one code of the
/// function (`latest_version.rs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// The proxy is not a proxy URL.
    InvalidProxy,
    /// No connection or no complete exchange: the name, the connection,
    /// the proxy or TLS failed, or the connection broke.
    Unreachable,
    /// The exchange did not finish within the budget.
    Timeout,
    /// The place refused the request for its rate limit.
    RateLimited,
    /// The place answered another status than success, a redirect the
    /// exchange does not follow included.
    HttpStatus,
    /// The answer is larger than the budget.
    TooLarge,
}

/// Whether `no_proxy`, a list separated by commas or white space, names
/// `host`: `*` names every host; `example.com`, `.example.com` and
/// `*.example.com` name example.com and every host below it; an entry with
/// a port names the host only on that port.
pub fn bypasses(no_proxy: &str, host: &str, port: u16) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    no_proxy
        .split(|c: char| c == ',' || c.is_whitespace())
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .any(|entry| {
            if entry == "*" {
                return true;
            }
            let (name, entry_port) = match entry.rsplit_once(':') {
                Some((name, digits))
                    if !name.contains(':') && digits.bytes().all(|b| b.is_ascii_digit()) =>
                {
                    (name, digits.parse::<u16>().ok())
                }
                _ => (entry, None),
            };
            if entry_port.is_some_and(|entry_port| entry_port != port) {
                return false;
            }
            let name = name
                .trim_start_matches("*.")
                .trim_start_matches('.')
                .trim_end_matches('.')
                .to_ascii_lowercase();
            !name.is_empty()
                && (host == name
                    || host
                        .strip_suffix(name.as_str())
                        .is_some_and(|above| above.ends_with('.')))
        })
}

/// Why a certificate file could not be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnreadableCertificates;

/// The certificates in the PEM file at `path`. A file that cannot be read,
/// is larger than 16 MiB, is not PEM or holds no certificate is refused.
pub fn certificates(path: &Path) -> Result<Vec<Certificate<'static>>, UnreadableCertificates> {
    let file = fs::File::open(path).map_err(|_| UnreadableCertificates)?;
    let mut pem = Vec::new();
    file.take(MAX_CERTIFICATE_FILE + 1)
        .read_to_end(&mut pem)
        .map_err(|_| UnreadableCertificates)?;
    if pem.len() as u64 > MAX_CERTIFICATE_FILE {
        return Err(UnreadableCertificates);
    }
    let mut certificates = Vec::new();
    for item in ureq::tls::parse_pem(&pem) {
        match item {
            Ok(PemItem::Certificate(certificate)) => certificates.push(certificate),
            Ok(_) => {}
            Err(_) => return Err(UnreadableCertificates),
        }
    }
    if certificates.is_empty() {
        return Err(UnreadableCertificates);
    }
    Ok(certificates)
}

/// GETs `url` with `headers` and returns the body of a successful answer.
/// `url` is HTTPS in every use but the tests, which serve plain HTTP on the
/// loopback address.
pub fn get(
    url: &str,
    headers: &[(&str, &str)],
    network: &Network,
    budget: Budget,
    user_agent: &str,
) -> Result<Vec<u8>, Failure> {
    let target: ureq::http::Uri = url.parse().map_err(|_| Failure::Unreachable)?;
    let https = target.scheme_str() == Some("https");
    let host = target.host().unwrap_or_default();
    let port = target.port_u16().unwrap_or(if https { 443 } else { 80 });
    let proxy = match network.proxy.as_deref() {
        Some(proxy) if !bypasses(&network.no_proxy, host, port) => {
            Some(Proxy::new(proxy).map_err(|_| Failure::InvalidProxy)?)
        }
        _ => None,
    };
    let agent: Agent = Agent::config_builder()
        .timeout_global(Some(budget.timeout))
        .https_only(https)
        .http_status_as_error(false)
        .max_redirects(MAX_REDIRECTS)
        // Always set: ureq would otherwise read the proxy from the
        // environment by its own rules.
        .proxy(proxy)
        .user_agent(user_agent)
        .tls_config(tls(network))
        .build()
        .into();
    let mut request = agent.get(url);
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let mut response = request.call().map_err(failure)?;
    let status = response.status().as_u16();
    if !(200..300).contains(&status) {
        let exhausted = response
            .headers()
            .get("x-ratelimit-remaining")
            .is_some_and(|remaining| remaining.as_bytes() == b"0");
        return Err(if status == 429 || (status == 403 && exhausted) {
            Failure::RateLimited
        } else {
            Failure::HttpStatus
        });
    }
    response
        .body_mut()
        .with_config()
        .limit(budget.max_bytes)
        .read_to_vec()
        .map_err(failure)
}

/// A request of a provider probe (`probe.rs`): the method, the URL, the
/// headers and the body.
pub struct Request<'a> {
    pub post: bool,
    pub url: &'a str,
    pub headers: &'a [(String, String)],
    pub body: Option<&'a [u8]>,
}

/// A provider's answer to a probe: its status and as much of its body as the
/// budget allows.
#[derive(Debug)]
pub struct Answer {
    pub status: u16,
    pub body: Vec<u8>,
}

/// Why a probe's exchange gave no whole answer, one category of the probe's
/// result each.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeFailure {
    /// No whole answer within the budget.
    Timeout,
    /// The host name did not resolve.
    DnsFailed,
    /// No connection, directly or through the proxy, or it broke.
    ConnectFailed,
    /// The TLS handshake or the certificate check failed.
    TlsFailed,
    /// The answer was larger than the budget, with the status when it came.
    TooLarge(Option<u16>),
}

/// Sends one probe request, HTTP or HTTPS, and returns the provider's
/// answer whatever its status. A redirect is an answer: it is never followed,
/// so the request reaches only the scheme, host and port of its URL. A host on
/// this computer is reached without the proxy, which could not reach it.
pub fn exchange(
    request: &Request,
    network: &Network,
    budget: Budget,
    user_agent: &str,
) -> Result<Answer, ProbeFailure> {
    let target: ureq::http::Uri = request
        .url
        .parse()
        .map_err(|_| ProbeFailure::ConnectFailed)?;
    let https = target.scheme_str() == Some("https");
    let host = target.host().unwrap_or_default();
    let port = target.port_u16().unwrap_or(if https { 443 } else { 80 });
    let loopback = matches!(
        host.trim_start_matches('[').trim_end_matches(']'),
        "localhost" | "127.0.0.1" | "::1"
    );
    let proxy = match network.proxy.as_deref() {
        Some(proxy) if !loopback && !bypasses(&network.no_proxy, host, port) => {
            Some(Proxy::new(proxy).map_err(|_| ProbeFailure::ConnectFailed)?)
        }
        _ => None,
    };
    let agent: Agent = Agent::config_builder()
        .timeout_global(Some(budget.timeout))
        .http_status_as_error(false)
        .max_redirects(0)
        .proxy(proxy)
        .user_agent(user_agent)
        .tls_config(tls(network))
        .build()
        .into();
    let mut response = if request.post {
        let mut call = agent.post(request.url);
        for (name, value) in request.headers {
            call = call.header(name.as_str(), value.as_str());
        }
        call.send(request.body.unwrap_or_default())
    } else {
        let mut call = agent.get(request.url);
        for (name, value) in request.headers {
            call = call.header(name.as_str(), value.as_str());
        }
        call.call()
    }
    .map_err(|error| probe_failure(error, None))?;
    let status = response.status().as_u16();
    let body = response
        .body_mut()
        .with_config()
        .limit(budget.max_bytes)
        .read_to_vec()
        .map_err(|error| probe_failure(error, Some(status)))?;
    Ok(Answer { status, body })
}

/// The certificates an exchange trusts: the system's trust store, or
/// Mozilla's roots and the extra certificates.
fn tls(network: &Network) -> TlsConfig {
    let roots = if network.extra_roots.is_empty() {
        RootCerts::PlatformVerifier
    } else {
        let mozilla = webpki_root_certs::TLS_SERVER_ROOT_CERTS
            .iter()
            .map(|der| Certificate::from_der(der.as_ref()));
        RootCerts::Specific(Arc::new(
            mozilla.chain(network.extra_roots.iter().cloned()).collect(),
        ))
    };
    TlsConfig::builder()
        .provider(TlsProvider::NativeTls)
        .root_certs(roots)
        .build()
}

/// The category of a probe's failed exchange. The system resolver's failure
/// comes as an I/O error, told apart by the words each system uses.
fn probe_failure(error: ureq::Error, status: Option<u16>) -> ProbeFailure {
    match error {
        ureq::Error::Timeout(_) | ureq::Error::BodyStalled => ProbeFailure::Timeout,
        ureq::Error::Io(error) if error.kind() == std::io::ErrorKind::TimedOut => {
            ProbeFailure::Timeout
        }
        ureq::Error::BodyExceedsLimit(_) | ureq::Error::LargeResponseHeader(..) => {
            ProbeFailure::TooLarge(status)
        }
        ureq::Error::HostNotFound => ProbeFailure::DnsFailed,
        ureq::Error::Io(error) if unresolved(&error.to_string()) => ProbeFailure::DnsFailed,
        ureq::Error::Tls(_)
        | ureq::Error::NativeTls(_)
        | ureq::Error::Pem(_)
        | ureq::Error::Der(_)
        | ureq::Error::TlsRequired => ProbeFailure::TlsFailed,
        _ => ProbeFailure::ConnectFailed,
    }
}

/// Whether an I/O error's text is the system resolver's: getaddrinfo on
/// macOS and Linux, Winsock on Windows.
fn unresolved(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    [
        "failed to lookup address",
        "nodename nor servname",
        "name or service not known",
        "no such host is known",
        "temporary failure in name resolution",
        "no address associated with hostname",
    ]
    .iter()
    .any(|words| text.contains(words))
}

fn failure(error: ureq::Error) -> Failure {
    match error {
        ureq::Error::Timeout(_) => Failure::Timeout,
        ureq::Error::Io(error) if error.kind() == std::io::ErrorKind::TimedOut => Failure::Timeout,
        ureq::Error::BodyExceedsLimit(_) | ureq::Error::LargeResponseHeader(..) => {
            Failure::TooLarge
        }
        ureq::Error::InvalidProxyUrl => Failure::InvalidProxy,
        ureq::Error::StatusCode(_)
        | ureq::Error::TooManyRedirects
        | ureq::Error::RedirectFailed
        | ureq::Error::RequireHttpsOnly(_) => Failure::HttpStatus,
        _ => Failure::Unreachable,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::mpsc;
    use std::thread;

    /// What a test server saw of one request.
    #[derive(Debug)]
    pub(crate) struct Seen {
        /// The request line, such as `GET /x HTTP/1.1`.
        pub(crate) line: String,
        /// Header lines, lowercased names.
        pub(crate) headers: Vec<(String, String)>,
        /// The body, as long as the request's `Content-Length` says.
        pub(crate) body: Vec<u8>,
    }

    impl Seen {
        pub(crate) fn header(&self, name: &str) -> Option<&str> {
            self.headers
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.as_str())
        }
    }

    fn read_head(reader: &mut impl BufRead) -> Option<Seen> {
        let mut line = String::new();
        reader.read_line(&mut line).ok()?;
        let mut headers = Vec::new();
        loop {
            let mut header = String::new();
            if reader.read_line(&mut header).ok()? == 0 {
                return None;
            }
            let header = header.trim_end();
            if header.is_empty() {
                break;
            }
            let (name, value) = header.split_once(':')?;
            headers.push((name.trim().to_ascii_lowercase(), value.trim().to_string()));
        }
        let length = headers
            .iter()
            .find(|(name, _)| name == "content-length")
            .and_then(|(_, value)| value.parse::<usize>().ok())
            .unwrap_or(0);
        let mut body = vec![0; length];
        reader.read_exact(&mut body).ok()?;
        Some(Seen {
            line: line.trim_end().to_string(),
            headers,
            body,
        })
    }

    /// A one-request HTTP server on the loopback address: it answers the
    /// first request with `response` (raw bytes after the head is read) and
    /// reports what it saw. With `tunnel`, it first takes a CONNECT as a
    /// proxy would and serves the tunnelled request itself.
    pub(crate) struct Server {
        pub(crate) url: String,
        seen: mpsc::Receiver<Seen>,
        worker: Option<thread::JoinHandle<()>>,
    }

    impl Server {
        pub(crate) fn answer(response: Vec<u8>) -> Self {
            Self::start(response, false, None)
        }

        pub(crate) fn proxy(response: Vec<u8>) -> Self {
            Self::start(response, true, None)
        }

        /// Accepts the connection and then sends nothing until the client
        /// gives up or `release` fires.
        pub(crate) fn silent(release: mpsc::Receiver<()>) -> Self {
            Self::start(Vec::new(), false, Some(release))
        }

        fn start(response: Vec<u8>, tunnel: bool, hold: Option<mpsc::Receiver<()>>) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").expect("a loopback port");
            let url = format!("http://{}", listener.local_addr().expect("address"));
            let (sender, seen) = mpsc::channel();
            let worker = thread::spawn(move || {
                let Ok((stream, _)) = listener.accept() else {
                    return;
                };
                serve(stream, &response, tunnel, hold, &sender);
            });
            Self {
                url,
                seen,
                worker: Some(worker),
            }
        }

        /// The requests the server saw, in order: the CONNECT first for a
        /// proxy. Waits for the server to finish, bounded.
        pub(crate) fn seen(mut self) -> Vec<Seen> {
            let mut seen = Vec::new();
            while let Ok(request) = self.seen.recv_timeout(Duration::from_secs(10)) {
                seen.push(request);
            }
            if let Some(worker) = self.worker.take() {
                worker.join().expect("the test server");
            }
            seen
        }
    }

    fn serve(
        stream: TcpStream,
        response: &[u8],
        tunnel: bool,
        hold: Option<mpsc::Receiver<()>>,
        seen: &mpsc::Sender<Seen>,
    ) {
        // Bounded: a client that stops talking does not hold the test.
        let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
        let mut writer = stream.try_clone().expect("stream");
        let mut reader = BufReader::new(stream);
        if let Some(release) = hold {
            let _ = release.recv_timeout(Duration::from_secs(10));
            return;
        }
        let Some(first) = read_head(&mut reader) else {
            return;
        };
        let connect = first.line.starts_with("CONNECT ");
        let _ = seen.send(first);
        if tunnel && connect {
            let _ = writer.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n");
            let Some(inner) = read_head(&mut reader) else {
                return;
            };
            let _ = seen.send(inner);
        }
        let _ = writer.write_all(response);
        let _ = writer.flush();
    }

    /// A raw HTTP/1.1 answer with `status`, `headers` and `body`.
    pub(crate) fn response(status: &str, headers: &[(&str, &str)], body: &[u8]) -> Vec<u8> {
        let mut head = format!(
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n",
            body.len()
        );
        for (name, value) in headers {
            head.push_str(&format!("{name}: {value}\r\n"));
        }
        head.push_str("\r\n");
        let mut bytes = head.into_bytes();
        bytes.extend_from_slice(body);
        bytes
    }

    pub(crate) const BUDGET: Budget = Budget {
        timeout: Duration::from_secs(10),
        max_bytes: 1024 * 1024,
    };

    #[test]
    fn the_budget_is_read_from_the_request_and_held_to_cores_limits() {
        let budget = Budget::of(&serde_json::json!({
            "agentID": "x", "timeoutMilliseconds": 20000, "maximumResponseBytes": 1048576 }))
        .expect("budget");
        assert_eq!(budget.timeout, Duration::from_secs(20));
        assert_eq!(budget.max_bytes, 1024 * 1024);
        let held = Budget::of(&serde_json::json!({
            "timeoutMilliseconds": 600000, "maximumResponseBytes": 1u64 << 40 }))
        .expect("budget");
        assert_eq!(held.timeout, Duration::from_secs(30));
        assert_eq!(held.max_bytes, 1024 * 1024);
        for bad in [
            serde_json::json!({ "maximumResponseBytes": 1 }),
            serde_json::json!({ "timeoutMilliseconds": 0, "maximumResponseBytes": 1 }),
            serde_json::json!({ "timeoutMilliseconds": 1, "maximumResponseBytes": -1 }),
            serde_json::json!({ "timeoutMilliseconds": "1", "maximumResponseBytes": 1 }),
        ] {
            assert_eq!(Budget::of(&bad), None, "{bad}");
        }
    }

    #[test]
    fn no_proxy_names_hosts_domains_and_ports() {
        assert!(bypasses("*", "registry.npmjs.org", 443));
        assert!(bypasses("localhost, npmjs.org", "registry.npmjs.org", 443));
        assert!(bypasses("localhost .npmjs.org", "registry.npmjs.org", 443));
        assert!(bypasses("*.npmjs.org", "registry.npmjs.org", 443));
        assert!(bypasses("REGISTRY.npmjs.org", "registry.npmjs.org.", 443));
        assert!(bypasses(
            "registry.npmjs.org:443",
            "registry.npmjs.org",
            443
        ));
        assert!(!bypasses(
            "registry.npmjs.org:8443",
            "registry.npmjs.org",
            443
        ));
        assert!(!bypasses("npmjs.org", "registry.npmjs.com", 443));
        assert!(!bypasses("js.org", "registry.npmjs.org", 443));
        assert!(!bypasses("", "registry.npmjs.org", 443));
        assert!(!bypasses(" , ", "registry.npmjs.org", 443));
    }

    /// A directory of its own for one test, removed after it.
    pub(crate) struct Scratch(pub(crate) std::path::PathBuf);

    impl Scratch {
        pub(crate) fn new(name: &str) -> Self {
            use std::sync::atomic::{AtomicU32, Ordering};
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let dir = std::env::temp_dir().join(format!(
                "lithe-network-{name}-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&dir).expect("scratch");
            Self(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn certificate_files_hold_certificates() {
        let scratch = Scratch::new("certificates");
        let directory = &scratch.0;
        let missing = directory.join("missing.pem");
        assert_eq!(certificates(&missing).err(), Some(UnreadableCertificates));
        let empty = directory.join("empty.pem");
        fs::write(&empty, "no certificate here\n").expect("write");
        assert_eq!(certificates(&empty).err(), Some(UnreadableCertificates));
        // One of Mozilla's roots, written as PEM.
        let der = webpki_root_certs::TLS_SERVER_ROOT_CERTS[0].as_ref();
        let pem = format!(
            "-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n",
            base64_lines(der)
        );
        let one = directory.join("one.pem");
        fs::write(&one, pem).expect("write");
        let read = certificates(&one).expect("a certificate");
        assert_eq!(read.len(), 1);
        assert_eq!(read[0].der(), der);
    }

    /// Standard base64 in lines of 64, for a PEM body.
    fn base64_lines(bytes: &[u8]) -> String {
        const ALPHABET: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut text = String::new();
        for chunk in bytes.chunks(3) {
            let n = chunk
                .iter()
                .enumerate()
                .fold(0u32, |n, (i, b)| n | (u32::from(*b) << (16 - 8 * i)));
            for i in 0..4 {
                if i <= chunk.len() {
                    text.push(ALPHABET[((n >> (18 - 6 * i)) & 63) as usize] as char);
                } else {
                    text.push('=');
                }
            }
        }
        text.as_bytes()
            .chunks(64)
            .map(|line| std::str::from_utf8(line).expect("ASCII"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn a_successful_answer_gives_its_body_and_sends_the_headers() {
        let server = Server::answer(response("200 OK", &[], b"{\"version\":\"1.2.3\"}"));
        let url = format!("{}/x/latest", server.url);
        let body = get(
            &url,
            &[("Accept", "application/json")],
            &Network::default(),
            BUDGET,
            "lithe-test/1",
        )
        .expect("body");
        assert_eq!(body, b"{\"version\":\"1.2.3\"}");
        let seen = server.seen();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].line, "GET /x/latest HTTP/1.1");
        assert_eq!(seen[0].header("accept"), Some("application/json"));
        assert_eq!(seen[0].header("user-agent"), Some("lithe-test/1"));
        assert_eq!(seen[0].header("cookie"), None);
        assert_eq!(seen[0].header("authorization"), None);
    }

    #[test]
    fn statuses_rate_limits_and_large_answers_fail_with_their_own_reason() {
        let cases: [(Vec<u8>, Failure); 5] = [
            (response("404 Not Found", &[], b"{}"), Failure::HttpStatus),
            (
                response("500 Internal Server Error", &[], b""),
                Failure::HttpStatus,
            ),
            (
                response("429 Too Many Requests", &[], b""),
                Failure::RateLimited,
            ),
            (
                response("403 Forbidden", &[("X-RateLimit-Remaining", "0")], b"{}"),
                Failure::RateLimited,
            ),
            (response("403 Forbidden", &[], b"{}"), Failure::HttpStatus),
        ];
        for (answer, expected) in cases {
            let server = Server::answer(answer);
            let failed = get(&server.url, &[], &Network::default(), BUDGET, "t");
            assert_eq!(failed, Err(expected));
            server.seen();
        }
        let server = Server::answer(response("200 OK", &[], &[b'x'; 2048]));
        let small = Budget {
            max_bytes: 1024,
            ..BUDGET
        };
        assert_eq!(
            get(&server.url, &[], &Network::default(), small, "t"),
            Err(Failure::TooLarge)
        );
        server.seen();
    }

    #[test]
    fn a_silent_place_times_out_within_the_budget() {
        let (release, hold) = mpsc::channel();
        let server = Server::silent(hold);
        let short = Budget {
            timeout: Duration::from_millis(300),
            ..BUDGET
        };
        let started = std::time::Instant::now();
        assert_eq!(
            get(&server.url, &[], &Network::default(), short, "t"),
            Err(Failure::Timeout)
        );
        assert!(started.elapsed() < Duration::from_secs(5));
        let _ = release.send(());
        server.seen();
    }

    #[test]
    fn a_closed_port_is_unreachable() {
        // Bind and drop: nothing listens on the port afterwards.
        let port = TcpListener::bind("127.0.0.1:0")
            .expect("port")
            .local_addr()
            .expect("address")
            .port();
        assert_eq!(
            get(
                &format!("http://127.0.0.1:{port}/"),
                &[],
                &Network::default(),
                BUDGET,
                "t"
            ),
            Err(Failure::Unreachable)
        );
    }

    #[test]
    fn the_exchange_goes_through_the_proxy_unless_no_proxy_names_the_host() {
        // The target's name does not resolve: only the proxy can reach it.
        let proxy = Server::proxy(response("200 OK", &[], b"via proxy"));
        let network = Network {
            proxy: Some(proxy.url.clone()),
            ..Network::default()
        };
        let body = get(
            "http://latest.example.invalid/feed",
            &[],
            &network,
            BUDGET,
            "t",
        )
        .expect("an answer through the proxy");
        assert_eq!(body, b"via proxy");
        let seen = proxy.seen();
        assert_eq!(seen[0].line, "CONNECT latest.example.invalid:80 HTTP/1.1");
        assert_eq!(seen[1].line, "GET /feed HTTP/1.1");

        // NO_PROXY names the loopback address: the server is asked directly.
        let unused = Server::proxy(Vec::new());
        let direct = Server::answer(response("200 OK", &[], b"direct"));
        let network = Network {
            proxy: Some(unused.url.clone()),
            no_proxy: "localhost,127.0.0.1".into(),
            ..Network::default()
        };
        assert_eq!(
            get(&direct.url, &[], &network, BUDGET, "t").expect("direct"),
            b"direct"
        );
        assert_eq!(direct.seen().len(), 1);
        // The unused proxy saw nothing; free its worker.
        let _ = TcpStream::connect(unused.url.trim_start_matches("http://"));
        assert!(unused.seen().is_empty());

        let network = Network {
            proxy: Some("http://[not a proxy".into()),
            ..Network::default()
        };
        assert_eq!(
            get("http://latest.example.invalid/", &[], &network, BUDGET, "t"),
            Err(Failure::InvalidProxy)
        );
    }
}
