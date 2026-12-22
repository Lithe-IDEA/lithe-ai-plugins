//! Codex 提供的模型、推理强度和速度，供 `codex.providers.read` 列出。
//!
//! 清单的来源，按先后：
//!
//! 1. `$CODEX_HOME/models_cache.json`：Codex 自己从 OpenAI 取来的模型清单缓存，
//!    `{client_version, fetched_at, etag, models}`。只在写它的 Codex 不比插件
//!    快照的版本旧时使用：旧版 Codex 写的缓存缺新模型，也可能缺新字段。
//! 2. 插件维护的快照 `model-catalog.json`：Codex 0.173.0 自带的清单
//!    （`codex debug models --bundled` 的输出，由 `scripts/model-catalog.mjs`
//!    只留下 Codex 选择器里列出的模型和这里读的字段）。更新方法见 README。
//!
//! 两者都是 Codex 的字段：`slug` 是 `config.toml` 的 `model` 写的 ID，
//! `display_name`、`description`，`supported_reasoning_levels[].effort` 和
//! `default_reasoning_level` 是推理强度，`service_tiers[].{id, name}` 和
//! `default_service_tier` 是速度，`context_window` 是上下文窗口，
//! `visibility` 只列 `list`，`priority` 小的排在前面。
//!
//! 速度写进 `config.toml` 的 `service_tier`。标准速度是 `default`（Codex
//! app-server 协议：“Use "default" for standard speed”），每个模型都有；
//! 其余速度是模型的 `service_tiers`，比如 `priority`（Codex 叫它 Fast）。
//!
//! 后端从不联网，也不读 `model_catalog_json` 指向的自定义清单：那个文件的
//! 格式和优先级没有可以离线核对的说明。

use std::path::Path;

use serde_json::{json, Map, Value};

use crate::configuration::{name_ok, read_text};
use crate::settings::{effort_name, effort_rank};

/// 插件维护的快照。
const SNAPSHOT: &str = include_str!("model-catalog.json");
/// Codex 的模型清单缓存，在 `$CODEX_HOME` 下。
const CACHE: &str = "models_cache.json";
/// 缓存最多读这么多。
const MAX_CACHE: u64 = 8 * 1024 * 1024;
/// 标准速度：`service_tier = "default"`。
pub const STANDARD: &str = "default";
/// 标准速度显示的名字，照 Codex 的叫法。
const STANDARD_NAME: &str = "Standard";
/// 列出模型的供应商：清单是 OpenAI 的。
pub const PROVIDER: &str = "openai";
// Core 对回答的限制。
const MAX_MODELS: usize = 512;
const MAX_LEVELS: usize = 16;
const MAX_LEVEL_BYTES: usize = 64;
const MAX_DESCRIPTION_CHARS: usize = 1024;
const MAX_CONTEXT_WINDOW: u64 = 1_000_000_000;

/// 推理强度或速度的 ID：1–64 字节的 ASCII 字母、数字、`-`、`_`、`.`、`+`。
pub fn level_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_LEVEL_BYTES
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'+'))
}

/// 列出的模型，以及 Codex 提供的推理强度和速度，都已是回答里的样子。
pub struct Catalog {
    pub models: Vec<Value>,
    pub efforts: Vec<Value>,
    pub speeds: Vec<Value>,
}

impl Catalog {
    /// `$CODEX_HOME` 是 `codex` 时的清单：缓存够新就用缓存，否则用快照。
    pub fn load(codex: Option<&Path>) -> Self {
        let snapshot: Value = serde_json::from_str(SNAPSHOT).unwrap_or_default();
        let cached = codex
            .and_then(|codex| match read_text(&codex.join(CACHE), MAX_CACHE) {
                Ok(Some(text)) => serde_json::from_str::<Value>(&text).ok(),
                _ => None,
            })
            .filter(|cache| {
                version(cache)
                    .zip(version(&snapshot))
                    .is_some_and(|(cache, snapshot)| cache >= snapshot)
            })
            .map(|cache| Self::of(&cache))
            .filter(|catalog| !catalog.models.is_empty());
        cached.unwrap_or_else(|| Self::of(&snapshot))
    }

    /// `{models}` 里列出的模型，按 `priority` 排好，ID 不重复。
    fn of(list: &Value) -> Self {
        let mut listed: Vec<(i64, usize, &Value)> = list["models"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
            .filter(|(_, model)| model["visibility"] == "list")
            .filter(|(_, model)| model["slug"].as_str().is_some_and(name_ok))
            .map(|(index, model)| {
                let priority = model["priority"].as_i64().unwrap_or(i64::MAX);
                (priority, index, model)
            })
            .collect();
        listed.sort_by_key(|(priority, index, _)| (*priority, *index));
        let mut seen = Vec::new();
        let listed: Vec<&Value> = listed
            .into_iter()
            .map(|(.., model)| model)
            .filter(|model| {
                let slug = model["slug"].as_str().unwrap_or_default();
                let new = !seen.contains(&slug);
                seen.push(slug);
                new
            })
            .take(MAX_MODELS)
            .collect();

        // Codex 提供的推理强度：模型用到的全部，由低到高；速度：标准速度，
        // 再加模型用到的其他速度，按第一次出现的先后。
        let mut efforts: Vec<&str> = Vec::new();
        let mut speeds: Vec<(&str, Option<&str>)> = vec![(STANDARD, Some(STANDARD_NAME))];
        for model in &listed {
            for effort in model_efforts(model) {
                if !efforts.contains(&effort) {
                    efforts.push(effort);
                }
            }
            for (id, name) in model_tiers(model) {
                if !speeds.iter().any(|(known, _)| *known == id) {
                    speeds.push((id, name));
                }
            }
        }
        efforts.sort_by_key(|effort| effort_rank(effort));
        efforts.truncate(MAX_LEVELS);
        speeds.truncate(MAX_LEVELS);

        let models = listed
            .iter()
            .map(|model| {
                let mut answer = Map::new();
                answer.insert("id".into(), model["slug"].clone());
                if let Some(name) = model["display_name"].as_str().filter(|n| name_ok(n)) {
                    answer.insert("name".into(), name.into());
                }
                answer.insert("provider".into(), PROVIDER.into());
                let takes: Vec<&str> = efforts
                    .iter()
                    .copied()
                    .filter(|effort| model_efforts(model).any(|took| took == *effort))
                    .collect();
                if !takes.is_empty() {
                    answer.insert("efforts".into(), json!(takes));
                }
                if let Some(default) = model["default_reasoning_level"]
                    .as_str()
                    .filter(|default| takes.contains(default))
                {
                    answer.insert("defaultEffort".into(), default.into());
                }
                let mut runs = vec![STANDARD];
                runs.extend(
                    model_tiers(model)
                        .map(|(id, _)| id)
                        .filter(|id| speeds.iter().any(|(known, _)| known == id)),
                );
                let default_speed = model["default_service_tier"]
                    .as_str()
                    .filter(|tier| runs.contains(tier))
                    .unwrap_or(STANDARD);
                answer.insert("speeds".into(), json!(runs));
                answer.insert("defaultSpeed".into(), default_speed.into());
                if let Some(tokens) = model["context_window"]
                    .as_u64()
                    .filter(|tokens| (1..=MAX_CONTEXT_WINDOW).contains(tokens))
                {
                    answer.insert("contextWindow".into(), tokens.into());
                }
                if let Some(text) = model["description"].as_str().filter(|text| {
                    !text.is_empty()
                        && text.chars().count() <= MAX_DESCRIPTION_CHARS
                        && !text.contains('\0')
                }) {
                    answer.insert("description".into(), text.into());
                }
                Value::Object(answer)
            })
            .collect();
        let efforts = efforts
            .into_iter()
            .map(|id| json!({ "id": id, "name": effort_name(id) }))
            .collect();
        let speeds = speeds
            .into_iter()
            .map(|(id, name)| match name {
                Some(name) => json!({ "id": id, "name": name }),
                None => json!({ "id": id }),
            })
            .collect();
        Self {
            models,
            efforts,
            speeds,
        }
    }

    /// 列出的模型 `id`。
    pub fn find(&self, id: &str) -> Option<&Value> {
        self.models.iter().find(|model| model["id"] == id)
    }
}

/// 写清单的 Codex 的版本，`0.173.0` 这样的三段数字；预发布版只看数字。
fn version(list: &Value) -> Option<(u64, u64, u64)> {
    version_number(list["client_version"].as_str()?)
}

pub(crate) fn version_number(text: &str) -> Option<(u64, u64, u64)> {
    let mut parts = text.split(['-', '+']).next()?.split('.');
    let mut number = || parts.next()?.parse::<u64>().ok();
    let version = (number()?, number()?, number()?);
    parts.next().is_none().then_some(version)
}

/// 模型的推理强度，每个一次。
fn model_efforts(model: &Value) -> impl Iterator<Item = &str> {
    let mut seen = Vec::new();
    model["supported_reasoning_levels"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|level| level["effort"].as_str())
        .filter(|effort| level_id(effort))
        .filter(move |effort| {
            let new = !seen.contains(effort);
            seen.push(*effort);
            new
        })
}

/// 模型除标准速度以外的速度和它们的名字，每个一次。
fn model_tiers(model: &Value) -> impl Iterator<Item = (&str, Option<&str>)> {
    let mut seen = Vec::new();
    model["service_tiers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|tier| {
            let id = tier["id"]
                .as_str()
                .filter(|id| level_id(id) && *id != STANDARD)?;
            Some((id, tier["name"].as_str().filter(|name| name_ok(name))))
        })
        .filter(move |(id, _)| {
            let new = !seen.contains(id);
            seen.push(*id);
            new
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let dir = std::env::temp_dir().join(format!(
                "lithe-codex-models-{}-{}",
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

    fn ids(catalog: &Catalog) -> Vec<&str> {
        catalog
            .models
            .iter()
            .map(|model| model["id"].as_str().expect("id"))
            .collect()
    }

    #[test]
    fn the_snapshot_lists_codex_0_173_models_in_its_order() {
        let snapshot: Value = serde_json::from_str(SNAPSHOT).expect("snapshot");
        assert_eq!(version(&snapshot), Some((0, 173, 0)));
        let catalog = Catalog::load(None);
        assert_eq!(
            ids(&catalog),
            [
                "gpt-6.2-sol",
                "gpt-6.2-astra",
                "gpt-6.1-terra",
                "gpt-6.1-sol",
                "gpt-6-astra",
                "gpt-6-sol",
                "gpt-6-luna",
                "gpt-5.6-sol",
                "gpt-5.6-terra",
                "gpt-5.6-luna",
                "gpt-5.5"
            ]
        );
        assert_eq!(
            catalog.find("gpt-6-sol"),
            Some(
                &json!({ "id": "gpt-6-sol", "name": "GPT-6-Sol", "provider": "openai",
                "efforts": ["low", "medium", "high", "xhigh", "max", "ultra"],
                "defaultEffort": "medium",
                "speeds": ["default", "priority"], "defaultSpeed": "priority",
                "contextWindow": 272000,
                "description": catalog.find("gpt-6-sol").unwrap()["description"] })
            )
        );
        assert_eq!(
            catalog.find("gpt-5.5").expect("gpt-5.5")["efforts"],
            json!(["low", "medium", "high", "xhigh"])
        );
        assert_eq!(
            catalog.efforts,
            json!([{ "id": "low", "name": "Low" }, { "id": "medium", "name": "Medium" },
                { "id": "high", "name": "High" }, { "id": "xhigh", "name": "Extra high" },
                { "id": "max", "name": "Max" }, { "id": "ultra", "name": "Ultra" }])
            .as_array()
            .unwrap()
            .clone()
        );
        assert_eq!(
            catalog.speeds,
            json!([{ "id": "default", "name": "Standard" }, { "id": "priority", "name": "Fast" }])
                .as_array()
                .unwrap()
                .clone()
        );
    }

    /// A cache the way Codex writes it, with synthetic models.
    fn cache(version: &str) -> String {
        json!({ "client_version": version, "fetched_at": "2026-12-01T00:00:00Z", "etag": "x",
            "models": [
                { "slug": "synthetic-b", "display_name": "Synthetic B", "visibility": "list",
                  "priority": 2, "default_reasoning_level": "high",
                  "supported_reasoning_levels": [{ "effort": "high", "description": "d" },
                      { "effort": "minimal", "description": "d" }],
                  "service_tiers": [{ "id": "ultrafast", "name": "Ultrafast", "description": "d" }],
                  "context_window": 128000 },
                { "slug": "synthetic-a", "display_name": "Synthetic A", "visibility": "list",
                  "priority": 1, "supported_reasoning_levels": [{ "effort": "bad effort" }],
                  "service_tiers": [], "default_service_tier": "priority",
                  "context_window": 0 },
                { "slug": "synthetic-hidden", "visibility": "hide", "priority": 0 },
                { "slug": "synthetic-a", "visibility": "list", "priority": 3 }
            ] })
        .to_string()
    }

    #[test]
    fn a_cache_of_this_codex_or_a_newer_one_wins() {
        let scratch = Scratch::new();
        fs::write(scratch.0.join(CACHE), cache("0.174.0-alpha.2")).expect("cache");
        let catalog = Catalog::load(Some(&scratch.0));
        assert_eq!(ids(&catalog), ["synthetic-a", "synthetic-b"]);
        // No effort that is not an ID, no default speed it does not run at,
        // no context window outside Core's bounds.
        assert_eq!(
            catalog.find("synthetic-a"),
            Some(
                &json!({ "id": "synthetic-a", "name": "Synthetic A", "provider": "openai",
                "speeds": ["default"], "defaultSpeed": "default" })
            )
        );
        assert_eq!(
            catalog.find("synthetic-b"),
            Some(
                &json!({ "id": "synthetic-b", "name": "Synthetic B", "provider": "openai",
                "efforts": ["minimal", "high"], "defaultEffort": "high",
                "speeds": ["default", "ultrafast"], "defaultSpeed": "default",
                "contextWindow": 128000 })
            )
        );
        assert_eq!(
            catalog.efforts,
            vec![
                json!({ "id": "minimal", "name": "Minimal" }),
                json!({ "id": "high", "name": "High" })
            ]
        );
        assert_eq!(
            catalog.speeds[1],
            json!({ "id": "ultrafast", "name": "Ultrafast" })
        );
    }

    #[test]
    fn an_older_or_unreadable_cache_falls_back_to_the_snapshot() {
        let scratch = Scratch::new();
        let snapshot = ids(&Catalog::load(None))
            .into_iter()
            .map(str::to_string)
            .collect::<Vec<_>>();
        for text in [
            cache("0.164.0"),
            cache("unknown"),
            "{ not json".to_string(),
            json!({ "client_version": "0.200.0", "models": [] }).to_string(),
        ] {
            fs::write(scratch.0.join(CACHE), text).expect("cache");
            assert_eq!(ids(&Catalog::load(Some(&scratch.0))), snapshot);
        }
    }
}
