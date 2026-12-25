//! The address of a provider's API.

/// The longest address Core takes, in bytes.
const MAX_URL_BYTES: usize = 2048;

/// An address Lithe may show and a probe may ask: `http` or `https` with a
/// host, no user name, password, query or fragment, no space or control
/// character, at most 2048 bytes. Any other may carry a secret and is never
/// reported.
pub fn endpoint(url: &str) -> bool {
    if url.len() > MAX_URL_BYTES
        || url
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '?' || c == '#')
    {
        return false;
    }
    let Some(rest) = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
    else {
        return false;
    };
    let authority = rest.split('/').next().unwrap_or_default();
    let host = authority.strip_prefix('[').map_or_else(
        || authority.split(':').next().unwrap_or_default(),
        |v6| v6.split(']').next().unwrap_or_default(),
    );
    !authority.contains('@') && !host.is_empty()
}
