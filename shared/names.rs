//! Core's rules for the names and codes of an answer. Core refuses a whole
//! answer for one item that breaks them, so an item goes only when it keeps
//! to them.

/// The longest identifier, in bytes, and the longest name, in characters.
const MAX_NAME: usize = 128;
/// The longest code, in bytes.
const MAX_CODE: usize = 64;
/// The longest key, in bytes.
const MAX_KEY_BYTES: usize = 1024;

/// A provider ID, header name or query parameter: 1 to 128 bytes of ASCII
/// letters, digits, `-`, `_` and `.`.
pub fn identifier(text: &str) -> bool {
    (1..=MAX_NAME).contains(&text.len())
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// A code word, such as a version, a protocol, a reasoning effort or a
/// server's error code: 1 to 64 bytes of ASCII letters, digits, `-`, `_`,
/// `.` and `+`.
pub fn code_word(text: &str) -> bool {
    (1..=MAX_CODE).contains(&text.len())
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'+'))
}

/// A name people read, such as a server's or a model's: 1 to 128 characters
/// without leading or trailing spaces or control characters.
pub fn name_ok(name: &str) -> bool {
    (1..=MAX_NAME).contains(&name.chars().count())
        && name.trim() == name
        && !name.chars().any(char::is_control)
}

/// A provider's key: 1 to 1024 bytes without a control character.
pub fn key_ok(key: &str) -> bool {
    (1..=MAX_KEY_BYTES).contains(&key.len()) && !key.chars().any(char::is_control)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_keep_to_cores_rules() {
        for id in ["a", "OpenAI_1.x-y", &"a".repeat(128)] {
            assert!(identifier(id), "{id}");
        }
        for id in ["", "a b", "a+b", "é", &"a".repeat(129)] {
            assert!(!identifier(id), "{id}");
        }
        for code in ["v1.2.3-beta+5", "rate_limit", &"a".repeat(64)] {
            assert!(code_word(code), "{code}");
        }
        for code in ["", "a b", "1,0", "a/b", "é", &"a".repeat(65)] {
            assert!(!code_word(code), "{code}");
        }
        for name in ["Gemini 4 Neon (High)", "文档", &"é".repeat(128)] {
            assert!(name_ok(name), "{name}");
        }
        for name in ["", " a", "a ", "a\nb", &"é".repeat(129)] {
            assert!(!name_ok(name), "{name}");
        }
        assert!(key_ok(&"k".repeat(1024)));
        for key in ["", "a\nb", &"k".repeat(1025)] {
            assert!(!key_ok(key), "{key}");
        }
    }
}
