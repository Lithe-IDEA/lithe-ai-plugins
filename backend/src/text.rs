//! Bounds on the text the backend hands Core and Agent Hub.

/// The longest prefix of `text` of at most `max` bytes that ends on a
/// character boundary.
pub fn head(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// The longest suffix of `text` of at most `max` bytes that starts on a
/// character boundary.
pub fn tail(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut start = text.len() - max;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    &text[start..]
}

/// `text` on one line: every control character, line breaks included,
/// becomes a space, and the ends are trimmed.
pub fn one_line(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .trim()
        .to_string()
}

/// A one-line label of 1 to `max` bytes, or `None` when nothing is left.
pub fn label(text: &str, max: usize) -> Option<String> {
    let line = one_line(text);
    let line = head(&line, max).trim_end();
    (!line.is_empty()).then(|| line.to_string())
}

/// An ID Core's session records accept: 1 to 256 bytes of visible ASCII.
pub fn token(value: &str) -> bool {
    (1..=256).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_graphic())
}

/// The directory Claude Code keeps a project's sessions and memory in, under
/// `projects/`: the project's path with every character but an ASCII letter
/// or digit replaced by `-`.
pub fn project_key(path: &str) -> String {
    path.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

/// Milliseconds since the Unix epoch of an RFC 3339 timestamp.
pub fn timestamp_ms(value: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|time| time.timestamp_millis())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cuts_on_character_boundaries() {
        assert_eq!(head("héllo", 2), "h");
        assert_eq!(head("héllo", 3), "hé");
        assert_eq!(tail("héllo", 4), "llo");
        assert_eq!(tail("abc", 8), "abc");
    }

    #[test]
    fn labels_are_one_trimmed_line() {
        assert_eq!(label(" a\nb\t", 16).as_deref(), Some("a b"));
        assert_eq!(label("\n\n", 16), None);
        assert_eq!(label("abcdef", 3).as_deref(), Some("abc"));
    }

    #[test]
    fn tokens_are_visible_ascii() {
        assert!(token("msg_01AbC-x"));
        assert!(!token(""));
        assert!(!token("a b"));
        assert!(!token("é"));
        assert!(!token(&"a".repeat(257)));
    }

    #[test]
    fn parses_session_file_timestamps() {
        assert_eq!(
            timestamp_ms("2026-11-28T00:00:00.250Z"),
            Some(1_795_824_000_250)
        );
        assert_eq!(timestamp_ms("yesterday"), None);
    }
}
