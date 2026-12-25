//! What the user picked in the composer, in a CLI's own words.

use lithe_plugin_sdk::{AgentComposerKind, AgentReference};

/// `text` with each reference the user picked as the CLI takes it: a command
/// as it is, a skill as `skill` writes its name, and an MCP server, which no
/// CLI has a syntax for, by its name.
///
/// Only whole selected tokens change. Every byte of the surrounding text,
/// Unicode whitespace included, stays, and an ID never becomes a path or an
/// authorization.
pub fn prompt_text(
    text: &str,
    references: &[AgentReference],
    skill: impl Fn(&str) -> String,
) -> String {
    let replacements: Vec<_> = references
        .iter()
        .filter_map(|reference| {
            match reference.kind {
                AgentComposerKind::Command => None,
                AgentComposerKind::Skill => Some(skill(&reference.name)),
                AgentComposerKind::Mcp => Some(format!("[MCP server: {}]", reference.name)),
            }
            .map(|native| (format!("${}", reference.name), native))
        })
        .collect();
    text.split_inclusive(char::is_whitespace)
        .map(|part| {
            let token = part.trim_end_matches(char::is_whitespace);
            let replacement = replacements
                .iter()
                .find(|(selected, _)| selected == token)
                .map_or(token, |(_, replacement)| replacement.as_str());
            format!("{replacement}{}", &part[token.len()..])
        })
        .collect()
}
