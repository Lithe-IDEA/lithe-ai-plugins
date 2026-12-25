//! Documents kept as Markdown with YAML front matter.

use serde_yaml_ng::{Mapping, Value as Yaml};

/// The front matter's keys and values; `None` when it is not a YAML mapping.
pub fn mapping(front: &str) -> Option<Mapping> {
    if front.trim().is_empty() {
        return Some(Mapping::new());
    }
    match serde_yaml_ng::from_str::<Yaml>(front).ok()? {
        Yaml::Mapping(mapping) => Some(mapping),
        Yaml::Null => Some(Mapping::new()),
        _ => None,
    }
}

/// The text of a YAML scalar as the CLI reads it back: plain when YAML gives
/// the same string back, otherwise double-quoted.
pub fn yaml_scalar(text: &str) -> String {
    let plain = !text.is_empty()
        && !text.contains(['\n', '\r'])
        && matches!(
            serde_yaml_ng::from_str::<Yaml>(&format!("k: {text}")),
            Ok(Yaml::Mapping(mapping)) if mapping.get("k") == Some(&Yaml::String(text.into()))
        );
    if plain {
        text.to_string()
    } else {
        // JSON's escapes are YAML's double-quoted ones.
        serde_json::to_string(text).unwrap_or_default()
    }
}

/// The top-level entries of front matter text: each a key, or `None` for a
/// comment or blank line, with its lines, the value's own lines following a
/// key's.
pub fn blocks(front: &str) -> Vec<(Option<String>, Vec<&str>)> {
    let mut blocks: Vec<(Option<String>, Vec<&str>)> = Vec::new();
    for line in front.lines() {
        let top =
            !line.is_empty() && !line.starts_with([' ', '\t', '-', '#']) && line.contains(':');
        if top {
            let key = line.split(':').next().unwrap_or_default().trim();
            let key = key.trim_matches(['"', '\'']).to_string();
            blocks.push((Some(key), vec![line]));
        } else if line.starts_with([' ', '\t', '-']) && !blocks.is_empty() {
            blocks.last_mut().expect("a block").1.push(line);
        } else {
            blocks.push((None, vec![line]));
        }
    }
    blocks
}
