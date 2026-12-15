//! Pi's JSON configuration files: how Pi 1.8.0 reads each one, and the text
//! a change writes back.
//!
//! Pi drops a leading byte order mark from every file. `settings.json`
//! (`core/settings-manager.js`) and `mcp.json` (`extensions/mcp/config.js`)
//! are then strict JSON for `JSON.parse`. `models.json`
//! (`core/model-config.js`) first goes through `stripJsonComments` of
//! `utils/json.js`, which removes each `//` comment up to the end of its
//! line and a comma that comes before `}` or `]`, leaving string literals
//! alone; a `/* */` comment stays in and fails the parse. [`object`] reads a
//! file the same way, so the plugin reads what Pi reads and refuses what Pi
//! refuses. A JSONC parser would take more than Pi does (block comments,
//! for one), and list providers Pi does not load.
//!
//! A change to a file of plain JSON is written as pretty JSON with the
//! file's indentation ([`json_text`]). A `models.json` with comments or
//! trailing commas is changed in place through jsonc-parser's concrete
//! syntax tree instead ([`models_text`]): only the values the change
//! touches are written, and the rest of the text stays as it was, comments
//! included, but for the comments inside a property the change removes or
//! after it on its line. The result is read back the way Pi reads it; when
//! that is not exactly the changed file, or another comment went missing,
//! nothing is written.

use jsonc_parser::cst::{CstInputValue, CstNode, CstObject, CstRootNode};
use jsonc_parser::ParseOptions;
use serde_json::{Map, Value};

/// How Pi reads a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Syntax {
    /// Strict JSON: `settings.json` and `mcp.json`.
    Json,
    /// JSON with `//` comments and trailing commas: `models.json`.
    Models,
}

const BOM: &str = "\u{feff}";

/// The byte order mark the text starts with, if any, and the rest.
fn split_bom(text: &str) -> (&str, &str) {
    match text.strip_prefix(BOM) {
        Some(body) => (BOM, body),
        None => ("", text),
    }
}

/// What Pi reads from a file's text; `None` when it refuses the text.
pub(crate) fn parse(text: &str, syntax: Syntax) -> Option<Value> {
    let body = split_bom(text).1;
    match syntax {
        Syntax::Json => serde_json::from_str(body).ok(),
        Syntax::Models => serde_json::from_str(&strip(body)).ok(),
    }
}

/// The object a file holds: empty when the file has no text, `None` when Pi
/// refuses the text or it is not an object.
pub(crate) fn object(text: &str, syntax: Syntax) -> Option<Map<String, Value>> {
    if split_bom(text).1.trim().is_empty() {
        return Some(Map::new());
    }
    match parse(text, syntax)? {
        Value::Object(root) => Some(root),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Pi's `stripJsonComments`, scanned the way its two regular expressions scan:
// `/"(?:\\.|[^"\\])*"|\/\/[^\n]*/g`, then `/"(?:\\.|[^"\\])*"|,(\s*[}\]])/g`.

/// A character a JavaScript `.` does not match, which ends a `\` escape.
fn line_break(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

/// JavaScript's `\s`.
fn js_space(c: char) -> bool {
    const SPACES: [char; 14] = [
        '\t', '\n', '\u{b}', '\u{c}', '\r', ' ', '\u{a0}', '\u{1680}', '\u{2028}', '\u{2029}',
        '\u{202f}', '\u{205f}', '\u{3000}', '\u{feff}',
    ];
    SPACES.contains(&c) || ('\u{2000}'..='\u{200a}').contains(&c)
}

/// The end of the string literal that starts with the `"` at `at`, as the
/// pattern `"(?:\\.|[^"\\])*"` matches it; when it does not match, `Err`
/// with where the match failed. A `"` before that point, other than the one
/// at `at`, was taken by a `\"` escape, so no match starts there either.
fn string_end(text: &str, at: usize) -> Result<usize, usize> {
    let start = at + 1;
    let mut chars = text[start..].char_indices().map(|(i, c)| (start + i, c));
    while let Some((i, c)) = chars.next() {
        match c {
            '"' => return Ok(i + 1),
            '\\' => match chars.next() {
                Some((_, next)) if !line_break(next) => {}
                Some((stop, _)) => return Err(stop),
                None => return Err(text.len()),
            },
            _ => {}
        }
    }
    Err(text.len())
}

/// Scans `text` as Pi's expressions do: a string literal where one starts,
/// else whatever `other` takes at that position (the bytes it consumed and
/// what to write for them), else one character as it is.
fn scan<'a>(text: &'a str, mut other: impl FnMut(&'a str) -> Option<(usize, &'a str)>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    // Strings cannot start before here: a failed match got this far.
    let mut no_string_before = 0;
    while let Some(c) = text[at..].chars().next() {
        if c == '"' && at >= no_string_before {
            match string_end(text, at) {
                Ok(end) => {
                    out.push_str(&text[at..end]);
                    at = end;
                    continue;
                }
                Err(stop) => no_string_before = stop,
            }
        }
        if let Some((taken, written)) = other(&text[at..]) {
            out.push_str(written);
            at += taken;
        } else {
            out.push(c);
            at += c.len_utf8();
        }
    }
    out
}

/// `text` without its `//` comments, and the comments, each up to the end
/// of its line.
fn line_comments(text: &str) -> (String, Vec<&str>) {
    let mut comments = Vec::new();
    let kept = scan(text, |rest| {
        if !rest.starts_with("//") {
            return None;
        }
        let end = rest.find('\n').unwrap_or(rest.len());
        comments.push(&rest[..end]);
        Some((end, ""))
    });
    (kept, comments)
}

/// `text` without a comma that comes before `}` or `]`.
fn trailing_commas(text: &str) -> String {
    scan(text, |rest| {
        let tail = rest.strip_prefix(',')?;
        let space = tail.len() - tail.trim_start_matches(js_space).len();
        tail[space..]
            .starts_with(['}', ']'])
            .then(|| (1 + space + 1, &tail[..space + 1]))
    })
}

/// Pi's `stripJsonComments`.
fn strip(text: &str) -> String {
    trailing_commas(&line_comments(text).0)
}

/// How many `//` comments and trailing commas Pi strips from a file.
#[cfg(test)]
pub(crate) fn extras(text: &str) -> (usize, usize) {
    let (uncommented, comments) = line_comments(split_bom(text).1);
    // Each trailing comma is one byte.
    let commas = uncommented.len() - trailing_commas(&uncommented).len();
    (comments.len(), commas)
}

// ---------------------------------------------------------------------------
// Writing.

/// The file's indentation, so a rewrite keeps the layout the user had.
fn indent_of(text: &str) -> usize {
    text.lines()
        .skip(1)
        .find_map(|line| {
            let spaces = line.len() - line.trim_start_matches(' ').len();
            (spaces > 0).then_some(spaces)
        })
        .unwrap_or(2)
}

/// `root` as the text of a file that held `original`: pretty JSON with the
/// file's indentation, its keys in their order, its byte order mark if it
/// had one, and a final line break when the file had one. Pi writes
/// `settings.json` without one; a new file gets one.
pub(crate) fn json_text(root: Value, original: &str) -> String {
    let (bom, original) = split_bom(original);
    let mut text = serde_json::to_string_pretty(&root).unwrap_or_else(|_| "{}".to_string());
    let indent = indent_of(original).clamp(1, 8);
    if indent != 2 {
        let mut adjusted = String::with_capacity(text.len());
        for (index, line) in text.split('\n').enumerate() {
            if index > 0 {
                adjusted.push('\n');
            }
            let spaces = line.len() - line.trim_start_matches(' ').len();
            if spaces > 0 {
                adjusted.push_str(&" ".repeat(spaces / 2 * indent));
                adjusted.push_str(&line[spaces..]);
            } else {
                adjusted.push_str(line);
            }
        }
        text = adjusted;
    }
    if original.trim().is_empty() || original.ends_with('\n') {
        text.push('\n');
    }
    // The file's line breaks: Windows ones when its first one is.
    if original
        .find('\n')
        .is_some_and(|at| original[..at].ends_with('\r'))
    {
        text = text.replace('\n', "\r\n");
    }
    format!("{bom}{text}")
}

/// The text of a `models.json` that held `original` (Pi reads it as
/// `before`) once changed to `after`. Plain JSON is written by
/// [`json_text`]; a file with comments or trailing commas keeps them, and
/// `None` means it cannot: the edited text would not read as `after`, or a
/// comment outside what the change removes would be lost.
pub(crate) fn models_text(
    original: &str,
    before: &Map<String, Value>,
    after: Map<String, Value>,
) -> Option<String> {
    let (bom, body) = split_bom(original);
    let (uncommented, comments) = line_comments(body);
    if comments.is_empty() && trailing_commas(&uncommented) == body {
        return Some(json_text(Value::Object(after), original));
    }
    let tree = CstRootNode::parse(body, &pi_options()).ok()?;
    let mut dropped = Vec::new();
    patch(&tree.object_value()?, before, &after, &mut dropped)?;
    let text = tree.to_string();
    let read = parse(&text, Syntax::Models)?;
    // Compared as text, so the keys must also be in their order.
    if serde_json::to_string(&read).ok()? != serde_json::to_string(&after).ok()? {
        return None;
    }
    only_dropped(&comments, &line_comments(&text).1, &dropped).then(|| format!("{bom}{text}"))
}

/// What jsonc-parser takes beyond JSON: only what Pi takes.
fn pi_options() -> ParseOptions {
    ParseOptions {
        allow_comments: true,
        allow_trailing_commas: true,
        allow_loose_object_property_names: false,
        allow_missing_commas: false,
        allow_single_quoted_strings: false,
        allow_hexadecimal_numbers: false,
        allow_unary_plus_numbers: false,
        allow_bare_decimal_point_numbers: false,
        allow_non_finite_numbers: false,
        allow_extended_string_escapes: false,
    }
}

/// Changes the properties of `object` from `before` to `after`, noting in
/// `dropped` the comments a removed property takes with it. Values that
/// differ are replaced, objects changed property by property, and an array
/// whose items it keeps stay in their order loses the items it drops, with
/// their comments, and gets the new ones where they stand. `None` when the
/// tree has no property or item Pi read.
fn patch(
    object: &CstObject,
    before: &Map<String, Value>,
    after: &Map<String, Value>,
    dropped: &mut Vec<String>,
) -> Option<()> {
    for key in before.keys().filter(|key| !after.contains_key(*key)) {
        let property = object.get(key)?;
        dropped.extend(own_comments(property.to_string(), property.next_siblings()));
        property.remove();
    }
    for (key, new) in after {
        let Some(old) = before.get(key) else {
            object.append(key, input(new));
            continue;
        };
        if old == new {
            continue;
        }
        let property = object.get(key)?;
        match (old, new) {
            (Value::Object(old), Value::Object(new)) => {
                patch(&property.object_value()?, old, new, dropped)?;
            }
            (Value::Array(old), Value::Array(new)) if keeps_order(old, new) => {
                let array = property.array_value()?;
                let elements = array.elements();
                if elements.len() != old.len() {
                    return None;
                }
                for (element, item) in elements.into_iter().zip(old).rev() {
                    if !new.contains(item) {
                        dropped.extend(own_comments(element.to_string(), element.next_siblings()));
                        element.remove();
                    }
                }
                for (index, item) in new.iter().enumerate() {
                    if !old.contains(item) {
                        array.insert(index, input(item));
                    }
                }
            }
            _ => property.set_value(input(new)),
        }
    }
    Some(())
}

/// Whether the items `old` and `new` share stand in the same order in both,
/// so `old` becomes `new` by removing and inserting items alone.
fn keeps_order(old: &[Value], new: &[Value]) -> bool {
    let kept = old.iter().filter(|item| new.contains(item));
    let stays = new.iter().filter(|item| old.contains(item));
    kept.eq(stays)
}

/// The comments that go with a removed property or array item: those inside
/// it and those after it on its last line.
fn own_comments(text: String, next: impl Iterator<Item = CstNode>) -> Vec<String> {
    let mut comments: Vec<String> = line_comments(&text)
        .1
        .into_iter()
        .map(str::to_string)
        .collect();
    for sibling in next {
        if sibling.is_newline() {
            break;
        }
        if let Some(comment) = sibling.as_comment() {
            comments.push(comment.to_string());
        } else if !sibling.is_whitespace() && !sibling.is_comma() {
            break;
        }
    }
    comments
}

/// Whether `now` is `original` in its order without exactly the comments
/// of `dropped`.
fn only_dropped(original: &[&str], now: &[&str], dropped: &[String]) -> bool {
    let mut now = now.iter().map(|comment| comment.trim_end()).peekable();
    let mut lost = Vec::new();
    for comment in original.iter().map(|comment| comment.trim_end()) {
        if now.peek() == Some(&comment) {
            now.next();
        } else {
            lost.push(comment);
        }
    }
    let mut dropped: Vec<&str> = dropped.iter().map(|comment| comment.trim_end()).collect();
    lost.sort_unstable();
    dropped.sort_unstable();
    now.next().is_none() && lost == dropped
}

/// A value as jsonc-parser inserts it.
fn input(value: &Value) -> CstInputValue {
    match value {
        Value::Null => CstInputValue::Null,
        Value::Bool(value) => CstInputValue::Bool(*value),
        Value::Number(number) => CstInputValue::Number(number.to_string()),
        Value::String(text) => CstInputValue::String(text.clone()),
        Value::Array(items) => CstInputValue::Array(items.iter().map(input).collect()),
        Value::Object(entries) => CstInputValue::Object(
            entries
                .iter()
                .map(|(key, value)| (key.clone(), input(value)))
                .collect(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn models(text: &str) -> Option<Value> {
        parse(text, Syntax::Models)
    }

    #[test]
    fn models_json_reads_as_pi_strips_it() {
        let read = |text: &str, expected: Value| {
            assert_eq!(models(text), Some(expected), "{text:?}");
        };
        read(
            "{\n  // a provider\n  \"a\": \"x // not a comment\", // after\n  \"b\": [1, 2,],\n}\n",
            json!({ "a": "x // not a comment", "b": [1, 2] }),
        );
        // Escapes, a comment at the very end, line breaks of Windows.
        read(
            r#"{"a": "q\"//", "b": "\\"} // end"#,
            json!({ "a": "q\"//", "b": "\\" }),
        );
        read(
            "{\r\n  \"http://x\": 1, // c\r\n}\r\n",
            json!({ "http://x": 1 }),
        );
        // A comment swallows a comma on its line; the comma before it stays.
        read("{\"a\": 1, // ,}\n\"b\": 2}", json!({ "a": 1, "b": 2 }));
        // As Pi's expression does, a lone comma in brackets goes too.
        read("{\"a\": [,], \"b\": {,}}", json!({ "a": [], "b": {} }));
        // A byte order mark is dropped.
        read("\u{feff}{\"a\": 1}", json!({ "a": 1 }));
    }

    #[test]
    fn models_json_refuses_what_pi_refuses() {
        for text in [
            "{ /* block */ \"a\": 1 }",
            "{\"a\": [1,,]}",
            "{\"a\": 1,,}",
            "{'a': 1}",
            "{\"a\": \"open} // c",
            "{\"a\": 1 // no line break before the brace }",
            "{\"a\": \"\\\n\"}",
        ] {
            assert_eq!(models(text), None, "{text:?}");
        }
    }

    #[test]
    fn settings_and_mcp_json_are_strict_json() {
        assert_eq!(
            parse("\u{feff}{\"a\": 1}", Syntax::Json),
            Some(json!({ "a": 1 }))
        );
        for text in ["{\"a\": 1 // c\n}", "{\"a\": 1,}", "{\"a\": [1,]}"] {
            assert_eq!(parse(text, Syntax::Json), None, "{text:?}");
            assert!(models(text).is_some(), "{text:?}");
        }
        assert_eq!(object(" \n", Syntax::Json), Some(Map::new()));
        assert_eq!(object("\u{feff}", Syntax::Json), Some(Map::new()));
        assert_eq!(object("[1]", Syntax::Models), None);
    }

    #[test]
    fn a_failed_string_does_not_rescan_the_quotes_it_passed() {
        // Each `\"` here would start a string that runs to the end.
        let text = format!("[\"{}", "\\\"".repeat(200_000));
        let started = std::time::Instant::now();
        assert_eq!(models(&text), None);
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
    }

    fn object_of(value: Value) -> Map<String, Value> {
        value.as_object().expect("object").clone()
    }

    #[test]
    fn plain_json_is_written_as_before() {
        let before = object_of(json!({ "a": 1 }));
        let after = object_of(json!({ "a": 2 }));
        assert_eq!(
            models_text("{\n    \"a\": 1\n}", &before, after.clone()),
            Some("{\n    \"a\": 2\n}".to_string())
        );
        // A byte order mark stays, and an empty file gets a line break.
        assert_eq!(
            models_text("\u{feff}{\"a\": 1}\n", &before, after.clone()),
            Some("\u{feff}{\n  \"a\": 2\n}\n".to_string())
        );
        assert_eq!(
            models_text("", &Map::new(), after),
            Some("{\n  \"a\": 2\n}\n".to_string())
        );
    }

    #[test]
    fn an_unchanged_file_is_written_back_byte_for_byte() {
        let text = "\u{feff}// top\n{\n\t\"a\": [1, 2,], // a\n\t/* not Pi's */\n}\n";
        // Pi refuses the block comment, so nothing reads it.
        assert_eq!(models(text), None);
        let text = "// top\n{\n\t\"a\": [1, 2,], // a\n\t\"b\": { \"c\": null, },\n}\n";
        let root = object_of(models(text).expect("read"));
        assert_eq!(
            models_text(text, &root, root.clone()).as_deref(),
            Some(text)
        );
    }

    #[test]
    fn comments_stay_unless_inside_or_beside_what_is_removed() {
        let text = "{\n  // providers\n  \"a\": 1, // about a\n  \"b\": {\n    // inside b\n    \"c\": 2,\n  }, // about b\n  \"d\": [\"x\",], // d\n}\n";
        let before = object_of(models(text).expect("read"));
        let mut after = before.clone();
        after.remove("b");
        after.insert("a".into(), json!(10));
        after.insert("d".into(), json!(["w", "x"]));
        after.insert("e".into(), json!({ "f": "g" }));
        assert_eq!(
            models_text(text, &before, after).as_deref(),
            Some(
                "{\n  // providers\n  \"a\": 10, // about a\n  \"d\": [\"w\", \"x\",], // d\n  \"e\": {\n    \"f\": \"g\",\n  },\n}\n"
            )
        );
    }

    #[test]
    fn array_items_are_removed_and_inserted_keeping_the_other_comments() {
        let text = "{\n  \"m\": [\n    // first\n    { \"id\": \"a\" },\n    { \"id\": \"b\" }, // about b\n    { \"id\": \"c\" },\n  ],\n}\n";
        let before = object_of(models(text).expect("read"));
        let mut after = before.clone();
        after.insert(
            "m".into(),
            json!([{ "id": "a" }, { "id": "n" }, { "id": "c" }, { "id": "z" }]),
        );
        let written = models_text(text, &before, after.clone()).expect("written");
        assert_eq!(models(&written), Some(Value::Object(after)));
        assert!(written.contains("// first"), "{written}");
        assert!(!written.contains("// about b"), "{written}");
        // Items that change places cannot keep their comments in place.
        let mut swapped = before.clone();
        swapped.insert("m".into(), json!([{ "id": "c" }, { "id": "a" }]));
        assert_eq!(models_text(text, &before, swapped), None);
    }

    #[test]
    fn a_change_that_would_lose_a_comment_or_miss_is_not_written() {
        // Replacing a value with a comment inside it loses the comment.
        let text = "{\n  \"a\": {\n    // keep me\n    \"b\": 1\n  },\n}\n";
        let before = object_of(models(text).expect("read"));
        let mut after = before.clone();
        after.insert("a".into(), json!("flat"));
        assert_eq!(models_text(text, &before, after), None);
        // Pi reads the last of two equal keys; the tree edits the first.
        let text = "{\n  \"a\": 1,\n  \"a\": 2, // twice\n}\n";
        let before = object_of(models(text).expect("read"));
        let mut after = before.clone();
        after.insert("a".into(), json!(3));
        assert_eq!(models_text(text, &before, after), None);
    }
}
