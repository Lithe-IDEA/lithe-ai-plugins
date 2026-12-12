//! Bounds and replacement semantics of Core's API-45 composer catalog.
//! The catalog holds what the CLI's ACP reports and the names of the MCP
//! servers its own `mcp_config.json` switches on; nothing here reads files.

use std::collections::{BTreeMap, HashSet};

use lithe_plugin_sdk::{AgentComposerItem, AgentComposerKind, AgentReference};
use serde_json::{json, Value};

use crate::text::head;

#[derive(Default)]
pub struct Catalog {
    pub enabled: bool,
    groups: BTreeMap<&'static str, Vec<AgentComposerItem>>,
    reported: Option<Value>,
}

impl Catalog {
    pub fn replace(&mut self, group: &'static str, items: Vec<AgentComposerItem>) {
        self.groups.insert(group, items);
    }

    pub fn event(&mut self) -> Option<Value> {
        if !self.enabled || self.groups.is_empty() {
            return None;
        }
        let mut seen = HashSet::new();
        let items: Vec<_> = self
            .groups
            .values()
            .flatten()
            .filter(|item| {
                let kind = match item.kind {
                    AgentComposerKind::Command => 0,
                    AgentComposerKind::Skill => 1,
                    AgentComposerKind::Mcp => 2,
                };
                seen.insert((kind, &item.id))
            })
            .take(512)
            .collect();
        let event = json!({ "kind": "composerItems", "items": items });
        if self.reported.as_ref() == Some(&event) {
            return None;
        }
        self.reported = Some(event.clone());
        Some(event)
    }
}

pub fn item(
    kind: AgentComposerKind,
    id: &str,
    name: &str,
    description: Option<&str>,
    argument_hint: Option<&str>,
    source: Option<&str>,
) -> Option<AgentComposerItem> {
    if !(1..=256).contains(&id.len())
        || !(1..=128).contains(&name.len())
        || name.starts_with(['/', '$'])
        || name.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return None;
    }
    Some(AgentComposerItem {
        kind,
        id: id.into(),
        name: name.into(),
        description: description.map(|s| head(s, 1024).into()),
        argument_hint: argument_hint.map(|s| head(s, 256).into()),
        source: source.map(|s| head(s, 64).into()),
    })
}

/// Translate only whole selected tokens. Keep every byte of surrounding text,
/// including Unicode whitespace; an ID never becomes a path or authorization.
pub fn rewrite(
    text: &str,
    references: &[AgentReference],
    native: impl Fn(&AgentReference) -> Option<String>,
) -> String {
    let replacements: Vec<_> = references
        .iter()
        .filter_map(|reference| {
            let marker = if reference.kind == AgentComposerKind::Command {
                '/'
            } else {
                '$'
            };
            Some((format!("{marker}{}", reference.name), native(reference)?))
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

pub fn prompt_text(text: &str, references: &[AgentReference]) -> String {
    rewrite(text, references, |reference| match reference.kind {
        AgentComposerKind::Command => None,
        AgentComposerKind::Skill => Some(format!("[Skill: {}]", reference.name)),
        AgentComposerKind::Mcp => Some(format!("[MCP server: {}]", reference.name)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn references_stay_in_supported_acp_text_blocks_including_queued_prompts() {
        let references = vec![
            AgentReference {
                kind: AgentComposerKind::Command,
                id: "c".into(),
                name: "plan".into(),
            },
            AgentReference {
                kind: AgentComposerKind::Skill,
                id: "s".into(),
                name: "review".into(),
            },
            AgentReference {
                kind: AgentComposerKind::Mcp,
                id: "m".into(),
                name: "docs".into(),
            },
        ];
        let text = "/plan  $review\t$docs\n$review, $reviewer x$review 中文\u{3000}$review";
        let native = prompt_text(text, &references);
        assert_eq!(native, "/plan  [Skill: review]\t[MCP server: docs]\n$review, $reviewer x$review 中文\u{3000}[Skill: review]");
        assert_eq!(prompt_text(text, &[]), text);
        let mut translator = crate::translate::Translator::new("/w", None);
        translator.initialize();
        assert!(translator
            .prompt(
                1,
                &native,
                vec![crate::translate::ImageBlock {
                    media_type: "image/png".into(),
                    data: "image-bytes".into(),
                }]
            )
            .writes
            .is_empty());
        translator.output(&[json!({ "id": 1, "result": { "protocolVersion": 1 } }).to_string()]);
        let effects =
            translator.output(&[json!({ "id": 2, "result": { "sessionId": "s1" } }).to_string()]);
        let request: Value = serde_json::from_str(&effects.writes[0]).unwrap();
        assert_eq!(request["method"], "session/prompt");
        assert_eq!(request["params"]["prompt"][0]["type"], "image");
        assert_eq!(request["params"]["prompt"][1]["text"], native);
        assert!(request["params"].get("references").is_none());
    }
}

#[cfg(test)]
mod catalog_tests {
    use super::*;

    #[test]
    fn catalog_bounds_keep_reports_valid_and_replace_without_losing_other_groups() {
        let mut catalog = Catalog {
            enabled: true,
            ..Catalog::default()
        };
        assert!(catalog.event().is_none());
        for name in ["", "/bad", "$bad", "bad name", "bad\nname"] {
            assert!(item(AgentComposerKind::Command, "id", name, None, None, None).is_none());
        }
        assert!(item(
            AgentComposerKind::Skill,
            &"x".repeat(257),
            "valid",
            None,
            None,
            None
        )
        .is_none());
        let description = "字".repeat(400);
        let command = item(
            AgentComposerKind::Command,
            "shared",
            "review",
            Some(&description),
            Some(&description),
            Some(&description),
        )
        .unwrap();
        assert_eq!(command.description.as_ref().unwrap().len(), 1023);
        assert_eq!(command.argument_hint.as_ref().unwrap().len(), 255);
        assert_eq!(command.source.as_ref().unwrap().len(), 63);
        catalog.replace("commands", vec![command.clone(), command]);
        catalog.replace(
            "skills",
            vec![item(
                AgentComposerKind::Skill,
                "shared",
                "review",
                None,
                None,
                None,
            )
            .unwrap()],
        );
        assert_eq!(
            catalog.event().unwrap()["items"].as_array().unwrap().len(),
            2
        );
        assert!(catalog.event().is_none());
        catalog.replace("commands", Vec::new());
        assert_eq!(catalog.event().unwrap()["items"][0]["kind"], "skill");
        catalog.replace("skills", Vec::new());
        assert_eq!(
            catalog.event().unwrap(),
            json!({ "kind": "composerItems", "items": [] })
        );
        catalog.replace(
            "commands",
            (0..600)
                .map(|index| {
                    item(
                        AgentComposerKind::Command,
                        &index.to_string(),
                        &format!("cmd-{index}"),
                        None,
                        None,
                        None,
                    )
                    .unwrap()
                })
                .collect(),
        );
        assert_eq!(
            catalog.event().unwrap()["items"].as_array().unwrap().len(),
            512
        );
        catalog.enabled = false;
        assert!(catalog.event().is_none());
    }
}
