//! Builds the tool window's view from what the hub has read. Pure: the same
//! page always gives the same nodes, so the layout is tested without a host.

use std::collections::HashMap;

use serde_json::{json, Value};

use crate::format::{self, cell, line};
use crate::peers::{self, AgentProviders, AgentResources, Location, CATEGORIES};
use crate::usage::{Cost, Group, Key, Summary, Usage};
use crate::words::Words;

/// At most this many resources are drawn, leaving room in the tree's 2000
/// items for the category rows.
const MAX_TREE_RESOURCES: usize = 1990;
/// A table holds at most 256 rows.
const MAX_ROWS: usize = 256;
/// Long labels in a tree item.
const LONG: usize = 240;
/// Labels and table cells.
const SHORT: usize = 120;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Usage,
    Quota,
    Resources,
    Providers,
}

impl Tab {
    const ALL: [Tab; 4] = [Tab::Usage, Tab::Quota, Tab::Resources, Tab::Providers];

    fn id(self) -> &'static str {
        match self {
            Tab::Usage => "usage",
            Tab::Quota => "quota",
            Tab::Resources => "resources",
            Tab::Providers => "providers",
        }
    }

    pub fn parse(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|tab| tab.id() == id)
    }

    fn title(self, words: &Words) -> &'static str {
        match self {
            Tab::Usage => words.tab_usage,
            Tab::Quota => words.tab_quota,
            Tab::Resources => words.tab_resources,
            Tab::Providers => words.tab_providers,
        }
    }
}

/// The days the usage tab sums, ending today.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Range {
    Today,
    Week,
    Month,
    Quarter,
}

impl Range {
    const ALL: [Range; 4] = [Range::Today, Range::Week, Range::Month, Range::Quarter];

    fn id(self) -> &'static str {
        match self {
            Range::Today => "today",
            Range::Week => "7d",
            Range::Month => "30d",
            Range::Quarter => "90d",
        }
    }

    pub fn parse(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|range| range.id() == id)
    }

    pub fn days(self) -> u64 {
        match self {
            Range::Today => 1,
            Range::Week => 7,
            Range::Month => 30,
            Range::Quarter => 90,
        }
    }

    fn title(self, words: &Words) -> &'static str {
        match self {
            Range::Today => words.range_today,
            Range::Week => words.range_7,
            Range::Month => words.range_30,
            Range::Quarter => words.range_90,
        }
    }
}

/// The usage answer, or why there is none.
#[derive(Clone, Debug, PartialEq)]
pub enum UsageState {
    Loading,
    Ready(Usage),
    /// The user has not allowed reading session records: an expected absence.
    NotOpened,
    Busy,
    Failed,
}

/// An open project folder of the window, as this plugin's `getFolders` names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Folder {
    pub root_id: String,
    pub name: String,
}

/// What one agent plugin answered.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PluginAnswers {
    pub plugin_id: String,
    pub agents: Vec<peers::Agent>,
    pub resources: Vec<AgentResources>,
    pub providers: Vec<AgentProviders>,
    /// At least one of its functions failed; what did answer is shown.
    pub failed: bool,
}

impl PluginAnswers {
    /// The agent IDs the plugin named in any answer, in the order it named
    /// them, `describe` first.
    fn agent_ids(&self) -> Vec<&str> {
        let mut ids: Vec<&str> = Vec::new();
        let named = self.agents.iter().map(|agent| agent.agent_id.as_str());
        let listed = self.resources.iter().map(|agent| agent.agent_id.as_str());
        let configured = self.providers.iter().map(|agent| agent.agent_id.as_str());
        for id in named.chain(listed).chain(configured) {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        ids
    }

    fn display_name(&self, agent_id: &str) -> String {
        self.agents
            .iter()
            .find(|agent| agent.agent_id == agent_id)
            .map_or_else(|| agent_id.to_string(), |agent| agent.display_name.clone())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Peers {
    pub plugins: Vec<PluginAnswers>,
    pub folders: Vec<Folder>,
}

impl Peers {
    /// Every agent, as `(key, display name)` with key `<pluginID>/<agentID>`.
    pub fn agents(&self) -> Vec<(String, String)> {
        self.plugins
            .iter()
            .flat_map(|plugin| {
                plugin
                    .agent_ids()
                    .into_iter()
                    .map(|id| {
                        (
                            format!("{}/{id}", plugin.plugin_id),
                            plugin.display_name(id),
                        )
                    })
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    /// The display name of `<pluginID>/<agentID>`, or the agent ID when no
    /// plugin names it.
    fn name_of(&self, key: &str) -> String {
        if let Some((_, name)) = self.agents().into_iter().find(|(agent, _)| agent == key) {
            return name;
        }
        key.rsplit_once('/')
            .map_or(key, |(_, agent)| agent)
            .to_string()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum PeersState {
    Loading,
    /// The window has no workspace context, which cross-plugin calls need.
    NoWorkspace,
    /// The host could not list the plugins that export the functions.
    Failed,
    Ready(Peers),
}

/// A project file a tree item opens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub root_id: String,
    pub path: String,
}

/// Everything one view shows.
pub struct Page<'a> {
    pub words: &'static Words,
    pub tab: Tab,
    pub range: Range,
    pub group: Group,
    /// `<pluginID>/<agentID>`, or every agent.
    pub agent: Option<&'a str>,
    pub usage: &'a UsageState,
    pub peers: &'a PeersState,
    /// A banner for the last action that failed.
    pub notice: Option<&'static str>,
}

/// The nodes of a view and the files its tree items open, by item ID.
pub struct Rendered {
    pub nodes: Vec<Value>,
    pub targets: HashMap<String, Target>,
}

fn label(text: &str) -> Value {
    json!({ "type": "label", "text": text })
}

fn caption(text: &str) -> Value {
    json!({ "type": "label", "text": text, "style": "caption", "tone": "secondary" })
}

fn banner(text: &str, tone: &str) -> Value {
    json!({ "type": "banner", "text": text, "tone": tone })
}

fn option(value: &str, title: &str) -> Value {
    json!({ "value": value, "label": title })
}

fn column(title: &str, end: bool) -> Value {
    if end {
        json!({ "title": title, "align": "end" })
    } else {
        json!({ "title": title })
    }
}

fn pair(name: &str, value: &str) -> Value {
    json!({ "label": name, "value": value })
}

pub fn view(page: &Page) -> Rendered {
    let words = page.words;
    let tabs: Vec<Value> = Tab::ALL
        .into_iter()
        .map(|tab| option(tab.id(), tab.title(words)))
        .collect();
    let mut nodes = vec![json!({ "type": "row", "children": [
        { "type": "segmented", "id": "tab", "value": page.tab.id(), "options": tabs },
        { "type": "button", "id": "refresh", "text": words.refresh, "icon": "refresh" }
    ] })];
    if let Some(notice) = page.notice {
        nodes.push(banner(notice, "warning"));
    }
    let mut targets = HashMap::new();
    match page.tab {
        Tab::Usage => usage_tab(page, &mut nodes),
        Tab::Quota => quota_tab(page, &mut nodes),
        Tab::Resources => resources_tab(page, &mut nodes, &mut targets),
        Tab::Providers => providers_tab(page, &mut nodes),
    }
    Rendered { nodes, targets }
}

/// Why the usage answer is missing, or `None` once it is here.
fn usage_unavailable<'a>(page: &Page<'a>, nodes: &mut Vec<Value>) -> Option<&'a Usage> {
    let words = page.words;
    match page.usage {
        UsageState::Ready(usage) => return Some(usage),
        UsageState::Loading => nodes.push(caption(words.loading)),
        UsageState::NotOpened => nodes.push(banner(words.usage_not_opened, "secondary")),
        UsageState::Busy => nodes.push(banner(words.usage_busy, "secondary")),
        UsageState::Failed => nodes.push(banner(words.usage_failed, "warning")),
    }
    None
}

fn peers_of<'a>(page: &Page<'a>) -> Option<&'a Peers> {
    match page.peers {
        PeersState::Ready(peers) => Some(peers),
        _ => None,
    }
}

fn agent_name(page: &Page, key: &str) -> String {
    match peers_of(page) {
        Some(peers) => peers.name_of(key),
        None => key
            .rsplit_once('/')
            .map_or(key, |(_, agent)| agent)
            .to_string(),
    }
}

fn usage_tab(page: &Page, nodes: &mut Vec<Value>) {
    let words = page.words;
    let ranges: Vec<Value> = Range::ALL
        .into_iter()
        .map(|range| option(range.id(), range.title(words)))
        .collect();
    let groups = [
        option(Group::Day.id(), words.group_day),
        option(Group::Agent.id(), words.group_agent),
        option(Group::Model.id(), words.group_model),
    ];
    nodes.push(json!({ "type": "row", "children": [
        { "type": "select", "id": "range", "label": words.range, "value": page.range.id(), "options": ranges },
        { "type": "segmented", "id": "group", "label": words.group, "value": page.group.id(), "options": groups }
    ] }));
    let Some(usage) = usage_unavailable(page, nodes) else {
        return;
    };
    if usage.summaries.is_empty() {
        nodes.push(label(words.no_usage));
        return;
    }
    nodes.push(totals(words, usage));
    nodes.push(summary_table(page, usage));
    if !usage.speeds.is_empty() {
        nodes.push(speed_section(words, usage));
    }
}

fn cost_text(cost: Option<Cost>) -> String {
    match cost {
        Some(cost) if cost.priced_calls > 0 => format::usd(cost.usd, cost.approximate_calls > 0),
        _ => format::NONE.to_string(),
    }
}

fn totals(words: &Words, usage: &Usage) -> Value {
    let totals = usage.totals();
    let mut calls = format::count(totals.calls);
    if totals.failed_calls > 0 {
        calls = format!(
            "{calls} · {} {}",
            words.failed_calls,
            format::count(totals.failed_calls)
        );
    }
    let mut items = vec![
        pair(words.calls, &calls),
        pair(words.input, &format::tokens(totals.tokens.input)),
        pair(words.output, &format::tokens(totals.tokens.output)),
        pair(words.cache_read, &format::tokens(totals.tokens.cache_read)),
        pair(
            words.cache_write,
            &format::tokens(totals.tokens.cache_write),
        ),
    ];
    if totals.tokens.reasoning > 0 {
        items.push(pair(
            words.reasoning,
            &format::tokens(totals.tokens.reasoning),
        ));
    }
    let hit_rate = totals
        .tokens
        .cache_hit_rate()
        .map_or_else(|| format::NONE.to_string(), format::ratio);
    items.push(pair(words.cache_hit_rate, &hit_rate));
    items.push(pair(words.cost, &cost_text(totals.cost)));
    json!({ "type": "section", "id": "totals", "title": words.total, "info": words.cost_info, "children": [
        { "type": "keyValue", "items": items }
    ] })
}

fn key_text(page: &Page, key: &Key) -> String {
    let words = page.words;
    match key {
        Key::Day(date) => cell(date, SHORT),
        Key::Agent(agent) => cell(&agent_name(page, agent), SHORT),
        Key::Model(Some(model)) => cell(model, SHORT),
        Key::Model(None) | Key::Other => words.unknown_model.to_string(),
    }
}

fn summary_table(page: &Page, usage: &Usage) -> Value {
    let words = page.words;
    let mut summaries: Vec<&Summary> = usage.summaries.iter().collect();
    match page.group {
        // Newest day first; dates are ISO, so text order is time order.
        Group::Day => summaries.sort_by(|a, b| key_order(&b.key).cmp(key_order(&a.key))),
        Group::Agent | Group::Model => {
            summaries.sort_by_key(|summary| std::cmp::Reverse(summary.calls))
        }
    }
    let first = match page.group {
        Group::Day => words.day,
        Group::Agent => words.agent,
        Group::Model => words.model,
    };
    let columns = vec![
        column(first, false),
        column(words.calls, true),
        column(words.failed_calls, true),
        column(words.input, true),
        column(words.output, true),
        column(words.cache_read, true),
        column(words.cache_write, true),
        column(words.cache_hit_rate, true),
        column(words.cost, true),
    ];
    let rows: Vec<Value> = summaries
        .into_iter()
        .take(MAX_ROWS)
        .map(|summary| {
            let hit_rate = summary
                .cache_hit_rate
                .or_else(|| summary.tokens.cache_hit_rate())
                .map_or_else(|| format::NONE.to_string(), format::ratio);
            json!([
                key_text(page, &summary.key),
                format::count(summary.calls),
                format::count(summary.failed_calls),
                format::tokens(summary.tokens.input),
                format::tokens(summary.tokens.output),
                format::tokens(summary.tokens.cache_read),
                format::tokens(summary.tokens.cache_write),
                hit_rate,
                cost_text(summary.cost),
            ])
        })
        .collect();
    json!({ "type": "table", "id": "summaries", "columns": columns, "rows": rows })
}

fn key_order(key: &Key) -> &str {
    match key {
        Key::Day(date) => date,
        _ => "",
    }
}

fn speed_section(words: &Words, usage: &Usage) -> Value {
    let rows: Vec<Value> = usage
        .speeds
        .iter()
        .take(MAX_ROWS)
        .map(|speed| {
            let model = speed.model.as_deref().map_or_else(
                || words.unknown_model.to_string(),
                |model| cell(model, SHORT),
            );
            let mark = if speed.lower_bound { "≥" } else { "" };
            json!([
                model,
                format!("{mark}{}", format::speed(speed.median_tokens_per_second)),
                format::count(speed.calls),
            ])
        })
        .collect();
    let median = format!("{} ({})", words.median_speed, words.tokens_per_second);
    json!({ "type": "section", "id": "speeds", "title": words.speeds, "info": words.speeds_info, "children": [
        { "type": "table", "id": "speedTable", "columns": [
            column(words.model, false), column(&median, true), column(words.calls, true)
        ], "rows": rows }
    ] })
}

fn quota_tab(page: &Page, nodes: &mut Vec<Value>) {
    let words = page.words;
    let Some(usage) = usage_unavailable(page, nodes) else {
        return;
    };
    if usage.rate_limits.is_empty() {
        nodes.push(label(words.no_quota));
        return;
    }
    for limits in &usage.rate_limits {
        let mut items = Vec::new();
        if let Some(plan) = limits.plan.as_deref().and_then(|plan| line(plan, 1024)) {
            items.push(pair(words.plan, &plan));
        }
        for window in &limits.windows {
            let name = window
                .label
                .as_deref()
                .and_then(|label| line(label, SHORT))
                .or_else(|| {
                    window
                        .window_minutes
                        .map(|minutes| format::window_length(minutes, words))
                })
                .unwrap_or_else(|| cell(&window.id, SHORT));
            let mut value = format!("{} {}", words.used, format::percent(window.used_percent));
            if let Some(reset) = window.resets_at_ms.and_then(format::local_time) {
                value = format!("{value} · {} {reset}", words.resets);
            }
            let tone = if window.used_percent >= 90.0 {
                Some("error")
            } else if window.used_percent >= 70.0 {
                Some("warning")
            } else {
                None
            };
            let mut item = pair(&name, &value);
            if let Some(tone) = tone {
                item["tone"] = json!(tone);
            }
            items.push(item);
        }
        let items: Vec<Value> = items.into_iter().take(64).collect();
        let mut children = vec![json!({ "type": "keyValue", "items": items })];
        if let Some(at) = limits.at_ms.and_then(format::local_time) {
            children.push(caption(&format!("{} {at}", words.updated)));
        }
        nodes.push(json!({
            "type": "section",
            "title": cell(&agent_name(page, &limits.agent), SHORT),
            "children": children
        }));
    }
}

/// The banners every tab that shows the plugins' answers starts with, and
/// the answers once they are here and some plugin answers.
fn peer_banners<'a>(page: &Page<'a>, nodes: &mut Vec<Value>) -> Option<&'a Peers> {
    let words = page.words;
    let peers = match page.peers {
        PeersState::Loading => {
            nodes.push(caption(words.loading));
            return None;
        }
        PeersState::NoWorkspace => {
            nodes.push(banner(words.needs_workspace, "secondary"));
            return None;
        }
        PeersState::Failed => {
            nodes.push(banner(words.peers_failed, "warning"));
            return None;
        }
        PeersState::Ready(peers) => peers,
    };
    if peers.plugins.is_empty() {
        nodes.push(banner(words.no_providers, "secondary"));
        return None;
    }
    let failed: Vec<&str> = peers
        .plugins
        .iter()
        .filter(|plugin| plugin.failed)
        .map(|plugin| plugin.plugin_id.as_str())
        .collect();
    if !failed.is_empty() {
        let text = format!("{}{}", words.plugin_failed, failed.join(", "));
        nodes.push(banner(&line(&text, 1024).unwrap_or_default(), "warning"));
    }
    Some(peers)
}

/// The agent filter, shown when more than one agent answered.
fn agent_filter(page: &Page, peers: &Peers, nodes: &mut Vec<Value>) {
    let words = page.words;
    let agents = peers.agents();
    if agents.len() < 2 {
        return;
    }
    let mut options = vec![option("all", words.all_agents)];
    options.extend(
        agents
            .iter()
            .take(127)
            .filter_map(|(key, name)| Some(option(&line(key, SHORT)?, &cell(name, SHORT)))),
    );
    nodes.push(json!({ "type": "row", "children": [{
        "type": "select", "id": "agent", "label": words.agent_filter,
        "value": page.agent.unwrap_or("all"), "options": options
    }] }));
}

fn selected(page: &Page, key: &str) -> bool {
    page.agent.is_none_or(|agent| agent == key)
}

fn place(location: &Location, folders: &[Folder]) -> String {
    match location {
        Location::Workspace {
            root_name, path, ..
        } if folders.len() > 1 => format!("{root_name}/{path}"),
        Location::Workspace { path, .. } => path.clone(),
        Location::User { display } => display.clone(),
    }
}

/// The open project folder a workspace location names: the folder at that
/// position, if it still has that name.
fn target(location: &Location, folders: &[Folder]) -> Option<Target> {
    let Location::Workspace {
        root_index,
        root_name,
        path,
    } = location
    else {
        return None;
    };
    let folder = folders
        .get(*root_index)
        .filter(|folder| &folder.name == root_name)?;
    Some(Target {
        root_id: folder.root_id.clone(),
        path: path.clone(),
    })
}

fn resources_tab(page: &Page, nodes: &mut Vec<Value>, targets: &mut HashMap<String, Target>) {
    let words = page.words;
    let Some(peers) = peer_banners(page, nodes) else {
        return;
    };
    agent_filter(page, peers, nodes);
    let several = peers.agents().len() > 1 && page.agent.is_none();
    let mut categories: Vec<Vec<Value>> = vec![Vec::new(); CATEGORIES.len()];
    let mut drawn = 0usize;
    let mut truncated = false;
    for plugin in &peers.plugins {
        for agent in &plugin.resources {
            let key = format!("{}/{}", plugin.plugin_id, agent.agent_id);
            if !selected(page, &key) {
                continue;
            }
            truncated |= agent.truncated;
            for resource in &agent.resources {
                if drawn == MAX_TREE_RESOURCES {
                    truncated = true;
                    break;
                }
                let id = format!("r-{drawn}");
                drawn += 1;
                let mut parts = Vec::new();
                if several {
                    parts.push(plugin.display_name(&agent.agent_id));
                }
                if let Some(scope) = resource.scope {
                    parts.push(words.scopes[scope].to_string());
                }
                if let Some(detail) = &resource.detail {
                    parts.push(detail.clone());
                }
                if let Some(location) = &resource.location {
                    parts.push(place(location, &peers.folders));
                    if let Some(target) = target(location, &peers.folders) {
                        targets.insert(id.clone(), target);
                    }
                }
                if resource.enabled == Some(false) {
                    parts.push(words.disabled.to_string());
                }
                let mut item = json!({ "id": id, "label": resource.name });
                if let Some(detail) = line(&parts.join(" · "), LONG) {
                    item["detail"] = json!(detail);
                }
                categories[resource.category].push(item);
            }
        }
    }
    if truncated {
        nodes.push(banner(words.truncated, "secondary"));
    }
    if drawn == 0 {
        nodes.push(label(words.no_resources));
        return;
    }
    let items: Vec<Value> = categories
        .into_iter()
        .enumerate()
        .filter(|(_, children)| !children.is_empty())
        .map(|(index, children)| {
            json!({
                "id": format!("c-{}", CATEGORIES[index]),
                "label": format!("{} ({})", words.categories[index], children.len()),
                "children": children
            })
        })
        .collect();
    nodes.push(json!({ "type": "tree", "id": "resources", "label": words.resources_label, "items": items }));
    nodes.push(caption(words.resources_hint));
}

fn providers_tab(page: &Page, nodes: &mut Vec<Value>) {
    let words = page.words;
    let Some(peers) = peer_banners(page, nodes) else {
        return;
    };
    agent_filter(page, peers, nodes);
    let mut shown = false;
    for plugin in &peers.plugins {
        for agent in &plugin.providers {
            let key = format!("{}/{}", plugin.plugin_id, agent.agent_id);
            if !selected(page, &key) {
                continue;
            }
            shown = true;
            nodes.push(provider_section(
                words,
                &cell(&plugin.display_name(&agent.agent_id), SHORT),
                agent,
            ));
        }
    }
    if !shown {
        nodes.push(label(words.no_provider_info));
    }
}

fn provider_section(words: &Words, title: &str, agent: &AgentProviders) -> Value {
    let or_default = |value: &Option<String>| {
        value
            .clone()
            .unwrap_or_else(|| words.default_value.to_string())
    };
    let mut items = vec![pair(words.current_model, &or_default(&agent.model))];
    if let Some(source) = &agent.model_source {
        items.push(pair(words.model_source, source));
    }
    items.push(pair(words.current_provider, &or_default(&agent.provider)));
    let mut children = vec![json!({ "type": "keyValue", "items": items })];
    let state = |active: bool| if active { words.active } else { format::NONE }.to_string();
    let optional =
        |value: &Option<String>| value.clone().unwrap_or_else(|| format::NONE.to_string());
    if !agent.providers.is_empty() {
        let rows: Vec<Value> = agent
            .providers
            .iter()
            .map(|provider| {
                json!([
                    provider.name,
                    optional(&provider.base_url),
                    optional(&provider.key_variable),
                    optional(&provider.source),
                    state(provider.active),
                ])
            })
            .collect();
        children.push(json!({ "type": "table", "columns": [
            column(words.provider_name, false), column(words.address, false), column(words.key_variable, false),
            column(words.source, false), column(words.state, false)
        ], "rows": rows }));
    }
    if !agent.profiles.is_empty() {
        let rows: Vec<Value> = agent
            .profiles
            .iter()
            .map(|profile| {
                json!([
                    profile.name,
                    optional(&profile.model),
                    optional(&profile.provider),
                    state(profile.active),
                ])
            })
            .collect();
        children.push(
            json!({ "type": "section", "title": words.profiles, "children": [
            { "type": "table", "columns": [
                column(words.profiles, false), column(words.model, false),
                column(words.provider_name, false), column(words.state, false)
            ], "rows": rows }
        ] }),
        );
    }
    json!({ "type": "section", "title": title, "children": children })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage;
    use crate::words::for_language;

    fn page<'a>(tab: Tab, usage: &'a UsageState, peers: &'a PeersState) -> Page<'a> {
        Page {
            words: for_language("zh-Hans"),
            tab,
            range: Range::Week,
            group: Group::Model,
            agent: None,
            usage,
            peers,
            notice: None,
        }
    }

    fn sample_usage() -> UsageState {
        UsageState::Ready(usage::parse(&json!({
            "summaries": [
                {"key": {"kind": "model", "model": "small"}, "calls": 1, "failedCalls": 0, "tokens": {"input": 10, "output": 1}},
                {"key": {"kind": "model", "model": "big"}, "calls": 3, "failedCalls": 1,
                 "tokens": {"input": 100, "output": 20, "cacheRead": 300},
                 "cost": {"usd": 0.25, "pricedCalls": 3, "approximateCalls": 0}}
            ],
            "speeds": [{"model": "big", "calls": 3, "medianTokensPerSecond": 50.0, "lowerBound": true}],
            "rateLimits": [{"atMs": 1_764_000_000_000i64, "pluginID": "io.github.lithe-idea.codex", "agentID": "codex",
                "windows": [{"id": "primary", "usedPercent": 91.0, "windowMinutes": 300}]}]
        })))
    }

    fn sample_peers() -> PeersState {
        let claude = PluginAnswers {
            plugin_id: "io.github.lithe-idea.claude-code".into(),
            agents: vec![peers::Agent {
                agent_id: "claude".into(),
                display_name: "Claude Code".into(),
            }],
            resources: peers::resources(&json!({"agents": [{"agentID": "claude", "resources": [
                {"category": "instructions", "name": "CLAUDE.md", "scope": "project",
                 "location": {"kind": "workspace", "rootIndex": 0, "rootName": "app", "path": "CLAUDE.md"}},
                {"category": "mcpServers", "name": "github", "scope": "user", "detail": "stdio · npx", "enabled": false,
                 "location": {"kind": "user", "display": "~/.claude.json"}}
            ]}]})),
            providers: peers::providers(&json!({"agents": [{"agentID": "claude", "providers": [
                {"id": "anthropic", "name": "Anthropic", "active": true, "keyVariable": "ANTHROPIC_API_KEY"}
            ]}]})),
            failed: false,
        };
        let codex = PluginAnswers {
            plugin_id: "io.github.lithe-idea.codex".into(),
            agents: vec![peers::Agent {
                agent_id: "codex".into(),
                display_name: "Codex".into(),
            }],
            failed: true,
            ..PluginAnswers::default()
        };
        PeersState::Ready(Peers {
            plugins: vec![claude, codex],
            folders: vec![Folder {
                root_id: "root-1".into(),
                name: "app".into(),
            }],
        })
    }

    fn find<'a>(nodes: &'a [Value], kind: &str) -> Vec<&'a Value> {
        let mut found = Vec::new();
        for node in nodes {
            if node["type"] == kind {
                found.push(node);
            }
            if let Some(children) = node["children"].as_array() {
                found.extend(find(children, kind));
            }
        }
        found
    }

    #[test]
    fn usage_tab_sums_rows_and_ranks_models_by_calls() {
        let usage = sample_usage();
        let peers = sample_peers();
        let rendered = view(&page(Tab::Usage, &usage, &peers));
        let tables = find(&rendered.nodes, "table");
        assert_eq!(tables[0]["rows"][0][0], "big");
        assert_eq!(tables[0]["rows"][0][7], "75.0%");
        assert_eq!(tables[0]["rows"][0][8], "$0.25");
        assert_eq!(tables[0]["rows"][1][8], "—");
        assert_eq!(tables[1]["rows"][0][1], "≥50.0");
        let totals = find(&rendered.nodes, "keyValue")[0];
        assert_eq!(totals["items"][0]["value"], "4 · 失败 1");
    }

    #[test]
    fn usage_states_explain_why_nothing_shows() {
        let peers = PeersState::Loading;
        for (state, text) in [
            (
                UsageState::NotOpened,
                for_language("zh-Hans").usage_not_opened,
            ),
            (UsageState::Busy, for_language("zh-Hans").usage_busy),
        ] {
            let rendered = view(&page(Tab::Usage, &state, &peers));
            assert_eq!(find(&rendered.nodes, "banner")[0]["text"], text);
        }
    }

    #[test]
    fn quota_tab_names_the_agent_and_warns_near_the_limit() {
        let usage = sample_usage();
        let peers = sample_peers();
        let rendered = view(&page(Tab::Quota, &usage, &peers));
        let section = find(&rendered.nodes, "section")[0];
        assert_eq!(section["title"], "Codex");
        let item = &find(&rendered.nodes, "keyValue")[0]["items"][0];
        assert_eq!(item["label"], "5 小时");
        assert_eq!(item["tone"], "error");
    }

    #[test]
    fn resources_tab_groups_by_category_and_maps_project_files() {
        let usage = UsageState::Loading;
        let peers = sample_peers();
        let rendered = view(&page(Tab::Resources, &usage, &peers));
        let tree = find(&rendered.nodes, "tree")[0];
        assert_eq!(tree["items"][0]["id"], "c-instructions");
        assert_eq!(tree["items"][0]["label"], "指令 (1)");
        assert_eq!(tree["items"][1]["label"], "MCP 服务器 (1)");
        assert_eq!(
            tree["items"][1]["children"][0]["detail"],
            "Claude Code · 用户 · stdio · npx · ~/.claude.json · 已停用"
        );
        assert_eq!(
            rendered.targets.get("r-0"),
            Some(&Target {
                root_id: "root-1".into(),
                path: "CLAUDE.md".into()
            })
        );
        assert!(!rendered.targets.contains_key("r-1"));
        let banner = find(&rendered.nodes, "banner")[0];
        assert_eq!(
            banner["text"],
            "这些插件没有回答：io.github.lithe-idea.codex"
        );
        assert_eq!(
            find(&rendered.nodes, "select")[0]["options"]
                .as_array()
                .map(Vec::len),
            Some(3)
        );
    }

    #[test]
    fn a_renamed_folder_is_not_opened() {
        let location = Location::Workspace {
            root_index: 0,
            root_name: "old".into(),
            path: "a.md".into(),
        };
        let folders = [Folder {
            root_id: "r".into(),
            name: "new".into(),
        }];
        assert_eq!(target(&location, &folders), None);
    }

    #[test]
    fn providers_tab_shows_names_without_values() {
        let usage = UsageState::Loading;
        let peers = sample_peers();
        let mut shown = page(Tab::Providers, &usage, &peers);
        shown.agent = Some("io.github.lithe-idea.claude-code/claude");
        let rendered = view(&shown);
        let table = find(&rendered.nodes, "table")[0];
        assert_eq!(
            table["rows"][0],
            json!(["Anthropic", "—", "ANTHROPIC_API_KEY", "—", "使用中"])
        );
        assert_eq!(
            find(&rendered.nodes, "keyValue")[0]["items"][0]["value"],
            "默认"
        );
    }

    fn checked(nodes: Vec<Value>) -> Result<(), String> {
        let tools = std::collections::BTreeSet::new();
        let context = lithe_plugin_ui::Context {
            surface: lithe_plugin_ui::Surface::ToolWindow,
            settings: &[],
            actions: &[],
            tools: &tools,
        };
        let nodes = Value::Array(nodes);
        lithe_plugin_ui::check(&context, &nodes)
            .map_err(|rejection| format!("{rejection:?}\n{nodes:#}"))
    }

    /// Every tab in every state and language passes the check Core runs
    /// before a host draws the view.
    #[test]
    fn every_view_passes_cores_check() {
        assert!(checked(vec![json!({"type": "bogus"})]).is_err());
        let usages = [
            UsageState::Loading,
            sample_usage(),
            UsageState::Ready(Usage::default()),
            UsageState::NotOpened,
            UsageState::Busy,
            UsageState::Failed,
        ];
        let peers = [
            PeersState::Loading,
            PeersState::NoWorkspace,
            PeersState::Failed,
            PeersState::Ready(Peers::default()),
            sample_peers(),
        ];
        for language in ["zh-Hans", "en"] {
            for tab in [Tab::Usage, Tab::Quota, Tab::Resources, Tab::Providers] {
                for group in Group::ALL {
                    for usage in &usages {
                        for peers in &peers {
                            for agent in [None, Some("io.github.lithe-idea.claude-code/claude")] {
                                let mut shown = page(tab, usage, peers);
                                shown.words = for_language(language);
                                shown.group = group;
                                shown.agent = agent;
                                shown.notice = Some(shown.words.open_failed);
                                if let Err(why) = checked(view(&shown).nodes) {
                                    panic!("{language} {tab:?} {group:?}: {why}");
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    /// Resource lists at the item limit, from several plugins, still fit
    /// the tree budget.
    #[test]
    fn full_resource_lists_fit_the_tree_budget() {
        let resources: Vec<Value> = (0..peers::MAX_RESOURCES)
            .map(|index| {
                json!({"category": peers::CATEGORIES[index % 9], "name": format!("item-{index}"),
                       "scope": "user", "detail": "x".repeat(300)})
            })
            .collect();
        let plugins = (0..3)
            .map(|plugin| PluginAnswers {
                plugin_id: format!("io.github.example.agent{plugin}"),
                agents: vec![peers::Agent {
                    agent_id: "a".into(),
                    display_name: format!("Agent {plugin}"),
                }],
                resources: peers::resources(
                    &json!({"agents": [{"agentID": "a", "resources": resources}]}),
                ),
                ..PluginAnswers::default()
            })
            .collect();
        let state = PeersState::Ready(Peers {
            plugins,
            folders: Vec::new(),
        });
        let usage = UsageState::Loading;
        checked(view(&page(Tab::Resources, &usage, &state)).nodes).expect("full lists fit");
    }

    #[test]
    fn tabs_without_a_workspace_or_plugins_say_so() {
        let usage = UsageState::Loading;
        let english = |peers: &PeersState| {
            let mut shown = page(Tab::Resources, &usage, peers);
            shown.words = for_language("en");
            view(&shown).nodes
        };
        let none = english(&PeersState::NoWorkspace);
        assert_eq!(
            find(&none, "banner")[0]["text"],
            for_language("en").needs_workspace
        );
        let empty = english(&PeersState::Ready(Peers::default()));
        assert_eq!(
            find(&empty, "banner")[0]["text"],
            for_language("en").no_providers
        );
    }
}
