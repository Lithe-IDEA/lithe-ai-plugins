//! The tool window's state and the host calls behind it.
//!
//! The host gives a view call 2 seconds, and a call to another plugin may
//! wait for that plugin's backend to start. So a view event only reads what
//! is cached and answers at once; usage and the agent plugins' answers are
//! read on a worker thread, which stores them and asks the host to refresh
//! the view (`views/refresh`). Each open view instance keeps its own tab,
//! range, grouping and answers; they live in memory and end with the view.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;

use chrono::{Days, Duration, Local, NaiveDate, NaiveTime};
use lithe_plugin_sdk::view::{ViewEvent, ViewEventKind, ViewResult};
use lithe_plugin_sdk::{
    sdk_codes, BackendHandle, Context, FunctionError, Host, SdkError, WorkspaceContext,
};
use serde_json::{json, Value};

use crate::peers;
use crate::render::{
    self, Folder, Page, Peers, PeersState, PluginAnswers, Range, Tab, Target, UsageState,
};
use crate::usage::{self, Group};
use crate::words::{for_language, Words};

/// The tool window's view function.
pub const VIEW: &str = "hub.view";

const DESCRIBE: &str = "agentHub.describe";
const RESOURCES: &str = "agentHub.resources";
const PROVIDERS: &str = "agentHub.providers";
/// The functions, in the order a plugin is asked.
const FUNCTIONS: [&str; 3] = [DESCRIBE, RESOURCES, PROVIDERS];
/// The version of the three functions `pluginFunctions.calls` declares.
const VERSION: u64 = 1;

/// The first call to a plugin may wait for its backend to start.
const FIRST_CALL_MS: u64 = 40_000;
const CALL_MS: u64 = 15_000;
/// Core lets one caller run 8 relayed calls; the hub asks 4 plugins at once.
const PARALLEL_PLUGINS: usize = 4;
/// At most this many agent plugins are asked.
const MAX_PLUGINS: usize = 32;

/// Controlled diagnostic codes, each reported once until it recovers.
const USAGE_BUSY: &str = "usage.busy";
const USAGE_FAILED: &str = "usage.failed";
const PROVIDERS_UNLISTED: &str = "provider.listFailed";
const PROVIDER_FAILED: &str = "provider.failed";
const FOLDERS_FAILED: &str = "workspace.foldersFailed";
const OPEN_FAILED: &str = "editor.openFailed";

struct Instance {
    tab: Tab,
    range: Range,
    group: Group,
    /// `<pluginID>/<agentID>`, or every agent.
    agent: Option<String>,
    context: Option<WorkspaceContext>,
    usage: UsageState,
    /// The range and grouping `usage` was asked for.
    usage_for: Option<(Range, Group)>,
    usage_generation: u64,
    peers: PeersState,
    /// The workspace context `peers` was asked in; the folders it maps
    /// locations to belong to that context.
    peers_for: Option<Option<WorkspaceContext>>,
    peers_generation: u64,
    targets: HashMap<String, Target>,
    notice: Option<&'static str>,
}

impl Instance {
    fn new(context: Option<WorkspaceContext>) -> Self {
        Self {
            tab: Tab::Usage,
            range: Range::Week,
            group: Group::Day,
            agent: None,
            context,
            usage: UsageState::Loading,
            usage_for: None,
            usage_generation: 0,
            peers: PeersState::Loading,
            peers_for: None,
            peers_generation: 0,
            targets: HashMap::new(),
            notice: None,
        }
    }

    fn page(&self, words: &'static Words) -> Page<'_> {
        Page {
            words,
            tab: self.tab,
            range: self.range,
            group: self.group,
            agent: self.agent.as_deref(),
            usage: &self.usage,
            peers: &self.peers,
            notice: self.notice,
        }
    }

    /// Applies a control's change; unknown controls and values are ignored.
    fn change(&mut self, node: &str, value: &str) {
        match node {
            "tab" => self.tab = Tab::parse(value).unwrap_or(self.tab),
            "range" => self.range = Range::parse(value).unwrap_or(self.range),
            "group" => self.group = Group::parse(value).unwrap_or(self.group),
            "agent" => self.agent = (value != "all").then(|| value.to_string()),
            _ => {}
        }
    }

    /// Forgets every answer, so the next plan asks again.
    fn reload(&mut self) {
        self.usage_for = None;
        self.peers_for = None;
    }

    /// The reads this instance is missing, marking them as loading.
    fn plan(&mut self) -> Vec<Job> {
        let mut jobs = Vec::new();
        let wanted = (self.range, self.group);
        if self.usage_for != Some(wanted) {
            self.usage_for = Some(wanted);
            self.usage = UsageState::Loading;
            self.usage_generation += 1;
            jobs.push(Job::Usage {
                range: wanted.0,
                group: wanted.1,
                generation: self.usage_generation,
            });
        }
        if self.peers_for.as_ref() != Some(&self.context) {
            self.peers_for = Some(self.context.clone());
            self.peers_generation += 1;
            self.peers = match &self.context {
                Some(context) => {
                    jobs.push(Job::Peers {
                        context: context.clone(),
                        generation: self.peers_generation,
                    });
                    PeersState::Loading
                }
                None => PeersState::NoWorkspace,
            };
        }
        jobs
    }
}

enum Job {
    Usage {
        range: Range,
        group: Group,
        generation: u64,
    },
    Peers {
        context: WorkspaceContext,
        generation: u64,
    },
}

#[derive(Default)]
struct State {
    instances: HashMap<String, Instance>,
    /// Degradations reported and not yet recovered.
    reported: HashSet<&'static str>,
}

#[derive(Default)]
pub struct Hub {
    state: Mutex<State>,
}

fn cancelled(error: &SdkError) -> bool {
    error.code() == sdk_codes::CALL_CANCELLED || error.code() == "plugin.host.cancelled"
}

impl Hub {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn handle(
        self: &Arc<Self>,
        event: ViewEvent,
        context: &Context,
    ) -> Result<ViewResult, FunctionError> {
        let words = for_language(&event.language);
        let id = event.instance.clone();
        let known = self.lock().instances.contains_key(&id);
        match event.kind {
            ViewEventKind::Close => {
                self.lock().instances.remove(&id);
                return Ok(ViewResult::Unchanged);
            }
            ViewEventKind::Activate if known && event.node.as_deref() == Some("resources") => {
                if !self.open(&event, context, words)? {
                    return Ok(ViewResult::Unchanged);
                }
            }
            ViewEventKind::Open
            | ViewEventKind::Refresh
            | ViewEventKind::Change
            | ViewEventKind::Click => {}
            // Selection, expansion and scrolling change nothing the hub draws.
            _ if known => return Ok(ViewResult::Unchanged),
            _ => {}
        }
        let workspace = context.workspace_context().cloned();
        let jobs = {
            let mut state = self.lock();
            let instance = state
                .instances
                .entry(id.clone())
                .or_insert_with(|| Instance::new(workspace.clone()));
            if event.kind == ViewEventKind::Open {
                *instance = Instance::new(workspace.clone());
            }
            instance.context = workspace.clone();
            match (event.kind, event.node.as_deref()) {
                (ViewEventKind::Change, Some(node)) => {
                    instance.notice = None;
                    if let Some(value) = event.value.as_ref().and_then(Value::as_str) {
                        instance.change(node, value);
                    }
                }
                (ViewEventKind::Click, Some("refresh")) => {
                    instance.notice = None;
                    instance.reload();
                }
                _ => {}
            }
            instance.plan()
        };
        let backend = context.backend();
        let mut background = Vec::new();
        for job in jobs {
            match (job, &workspace) {
                // Without a workspace context the view cannot be refreshed
                // later, so usage, which Core answers itself, is read now.
                (
                    Job::Usage {
                        range,
                        group,
                        generation,
                    },
                    None,
                ) => {
                    let (answer, failure) = read_usage(context.host(), range, group);
                    self.store_usage(&id, generation, answer);
                    self.outcome(
                        &backend,
                        &[USAGE_BUSY, USAGE_FAILED],
                        &failure.into_iter().collect::<Vec<_>>(),
                    );
                }
                (job, Some(workspace)) => background.push((job, workspace.clone())),
                (Job::Peers { .. }, None) => {}
            }
        }
        let nodes = {
            let mut state = self.lock();
            let Some(instance) = state.instances.get_mut(&id) else {
                return Ok(ViewResult::Unchanged);
            };
            let rendered = render::view(&instance.page(words));
            instance.targets = rendered.targets;
            rendered.nodes
        };
        for (job, workspace) in background {
            self.spawn(job, id.clone(), workspace, backend.clone());
        }
        Ok(ViewResult::View(nodes))
    }

    /// Opens the project file of an activated tree item. `true` when the
    /// view has a notice to show, `false` when nothing changed.
    fn open(
        &self,
        event: &ViewEvent,
        context: &Context,
        words: &'static Words,
    ) -> Result<bool, FunctionError> {
        let target = {
            let state = self.lock();
            let instance = state.instances.get(&event.instance);
            event
                .item
                .as_ref()
                .and_then(|item| instance?.targets.get(item).cloned())
        };
        // Category rows and files outside the project open nothing.
        let (Some(target), Some(workspace)) = (target, context.workspace_context()) else {
            return Ok(false);
        };
        let request = json!({
            "resource": { "rootID": target.root_id, "path": target.path },
            "activation": "select"
        });
        let failure = match context.host().editor().open(workspace, request) {
            Ok(_) => None,
            Err(error) if cancelled(&error) => return Err(error.into()),
            Err(_) => Some((OPEN_FAILED, 1)),
        };
        self.outcome(
            &context.backend(),
            &[OPEN_FAILED],
            &failure.into_iter().collect::<Vec<_>>(),
        );
        if failure.is_none() {
            return Ok(false);
        }
        if let Some(instance) = self.lock().instances.get_mut(&event.instance) {
            instance.notice = Some(words.open_failed);
        }
        Ok(true)
    }

    fn spawn(
        self: &Arc<Self>,
        job: Job,
        id: String,
        workspace: WorkspaceContext,
        backend: BackendHandle,
    ) {
        let hub = Arc::clone(self);
        thread::spawn(move || {
            let host = backend.host();
            let stored = match job {
                Job::Usage {
                    range,
                    group,
                    generation,
                } => {
                    let (answer, failure) = read_usage(&host, range, group);
                    hub.outcome(
                        &backend,
                        &[USAGE_BUSY, USAGE_FAILED],
                        &failure.into_iter().collect::<Vec<_>>(),
                    );
                    hub.store_usage(&id, generation, answer)
                }
                Job::Peers {
                    context,
                    generation,
                } => {
                    let (answer, family, failures) = read_peers(&host, &context);
                    hub.outcome(&backend, &family, &failures);
                    hub.store_peers(&id, generation, answer)
                }
            };
            if stored {
                // A view closed meanwhile answers notFound, which is expected.
                let _ = host.views().refresh(&workspace, json!({ "instance": id }));
            }
        });
    }

    fn store_usage(&self, id: &str, generation: u64, answer: UsageState) -> bool {
        let mut state = self.lock();
        match state.instances.get_mut(id) {
            Some(instance) if instance.usage_generation == generation => {
                instance.usage = answer;
                true
            }
            _ => false,
        }
    }

    fn store_peers(&self, id: &str, generation: u64, answer: PeersState) -> bool {
        let mut state = self.lock();
        match state.instances.get_mut(id) {
            Some(instance) if instance.peers_generation == generation => {
                instance.peers = answer;
                true
            }
            _ => false,
        }
    }

    /// Reports each cause of `family` that failed once, until a later read
    /// of the same family no longer fails, which reports its recovery.
    fn outcome(
        &self,
        backend: &BackendHandle,
        family: &[&'static str],
        failures: &[(&'static str, u64)],
    ) {
        let mut degraded = Vec::new();
        let mut recovered = Vec::new();
        {
            let mut state = self.lock();
            for cause in family {
                match failures.iter().find(|(failed, _)| failed == cause) {
                    Some(&(cause, count)) if state.reported.insert(cause) => {
                        degraded.push((cause, count))
                    }
                    Some(_) => {}
                    None if state.reported.remove(cause) => recovered.push(*cause),
                    None => {}
                }
            }
        }
        let diagnostics = backend.diagnostics();
        for (cause, count) in degraded {
            let _ = diagnostics.degraded(VIEW, cause, Some(count));
        }
        for cause in recovered {
            let _ = diagnostics.recovered(VIEW, cause, None);
        }
    }
}

/// The params of `agents/usage` for the local days of `range`, ending today.
pub fn usage_params(range: Range, group: Group) -> Value {
    let now = Local::now();
    let today = now.date_naive();
    let first = today
        .checked_sub_days(Days::new(range.days() - 1))
        .unwrap_or(today);
    let midnight = |day: NaiveDate| {
        day.and_time(NaiveTime::MIN)
            .and_local_timezone(Local)
            .earliest()
            .map(|time| time.timestamp_millis())
    };
    let days = i64::try_from(range.days()).unwrap_or(1);
    let since = midnight(first).unwrap_or_else(|| (now - Duration::days(days)).timestamp_millis());
    let until = today
        .checked_add_days(Days::new(1))
        .and_then(midnight)
        .unwrap_or_else(|| (now + Duration::days(1)).timestamp_millis());
    json!({
        "groupBy": group.id(),
        "sinceMs": since,
        "untilMs": until,
        "utcOffsetSeconds": now.offset().local_minus_utc(),
    })
}

/// Usage and, for a failure worth reporting, its cause. Records the user
/// has not enabled are an expected absence and report nothing.
fn read_usage(
    host: &Host,
    range: Range,
    group: Group,
) -> (UsageState, Option<(&'static str, u64)>) {
    match host.agents().usage(usage_params(range, group)) {
        Ok(answer) => (UsageState::Ready(usage::parse(&answer)), None),
        Err(error) => match error.rpc_code() {
            Some(-32601) => (UsageState::NotOpened, None),
            Some(-32020) => (UsageState::Busy, Some((USAGE_BUSY, 1))),
            _ if cancelled(&error) => (UsageState::Failed, None),
            _ => (UsageState::Failed, Some((USAGE_FAILED, 1))),
        },
    }
}

fn folders(answer: &Value) -> Vec<Folder> {
    answer
        .get("folders")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(|folder| {
            Some(Folder {
                root_id: folder.get("rootID")?.as_str()?.to_string(),
                name: folder.get("name")?.as_str()?.to_string(),
            })
        })
        .collect()
}

/// The answer of `function` from `plugin_id`, the value inside `{ value }`.
fn invoke(
    host: &Host,
    context: &WorkspaceContext,
    plugin_id: &str,
    function: &str,
    timeout: u64,
) -> Result<Value, SdkError> {
    let answer = host.functions().invoke(
        context,
        json!({
            "pluginID": plugin_id,
            "functionID": function,
            "params": {},
            "timeoutMilliseconds": timeout,
        }),
    )?;
    Ok(answer.get("value").cloned().unwrap_or(Value::Null))
}

/// Asks one plugin each function it exports, in [`FUNCTIONS`] order.
fn ask(
    host: &Host,
    context: &WorkspaceContext,
    plugin_id: String,
    exports: [bool; 3],
) -> PluginAnswers {
    let mut answers = PluginAnswers {
        plugin_id,
        ..PluginAnswers::default()
    };
    let mut first = true;
    for (index, function) in FUNCTIONS.into_iter().enumerate() {
        if !exports[index] {
            continue;
        }
        let timeout = if first { FIRST_CALL_MS } else { CALL_MS };
        first = false;
        match invoke(host, context, &answers.plugin_id, function, timeout) {
            Ok(value) => match function {
                DESCRIBE => answers.agents = peers::describe(&value),
                RESOURCES => answers.resources = peers::resources(&value),
                _ => answers.providers = peers::providers(&value),
            },
            Err(_) => answers.failed = true,
        }
    }
    answers
}

/// The agent plugins' answers, the causes this read checked, and those that failed.
fn read_peers(
    host: &Host,
    context: &WorkspaceContext,
) -> (PeersState, Vec<&'static str>, Vec<(&'static str, u64)>) {
    let mut exports: BTreeMap<String, [bool; 3]> = BTreeMap::new();
    for (index, function) in FUNCTIONS.into_iter().enumerate() {
        let listed = match host.functions().providers(function) {
            Ok(listed) => listed,
            Err(_) => {
                return (
                    PeersState::Failed,
                    vec![PROVIDERS_UNLISTED],
                    vec![(PROVIDERS_UNLISTED, 1)],
                )
            }
        };
        let providers = listed
            .get("providers")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default();
        // Only providers of the version the manifest calls; Core would
        // refuse a call to any other with `plugin.function.versionMismatch`.
        let current = providers
            .iter()
            .filter(|provider| provider.get("version").and_then(Value::as_u64) == Some(VERSION));
        for provider in current {
            if let Some(plugin_id) = provider.get("pluginID").and_then(Value::as_str) {
                if exports.len() < MAX_PLUGINS || exports.contains_key(plugin_id) {
                    exports.entry(plugin_id.to_string()).or_default()[index] = true;
                }
            }
        }
    }
    let mut failures = Vec::new();
    let folders = if exports.is_empty() {
        Vec::new()
    } else {
        match host.workspace().get_folders(context) {
            Ok(answer) => folders(&answer),
            Err(_) => {
                failures.push((FOLDERS_FAILED, 1));
                Vec::new()
            }
        }
    };
    let exports: Vec<(String, [bool; 3])> = exports.into_iter().collect();
    let mut plugins = Vec::with_capacity(exports.len());
    for chunk in exports.chunks(PARALLEL_PLUGINS) {
        thread::scope(|scope| {
            let asked: Vec<_> = chunk
                .iter()
                .map(|(plugin_id, exported)| {
                    let host = host.clone();
                    let plugin_id = plugin_id.clone();
                    let exported = *exported;
                    scope.spawn(move || ask(&host, context, plugin_id, exported))
                })
                .collect();
            for (asked, (plugin_id, _)) in asked.into_iter().zip(chunk) {
                plugins.push(asked.join().unwrap_or_else(|_| PluginAnswers {
                    plugin_id: plugin_id.clone(),
                    failed: true,
                    ..PluginAnswers::default()
                }));
            }
        });
    }
    let failed = plugins.iter().filter(|plugin| plugin.failed).count() as u64;
    if failed > 0 {
        failures.push((PROVIDER_FAILED, failed));
    }
    let family = vec![PROVIDERS_UNLISTED, FOLDERS_FAILED, PROVIDER_FAILED];
    (
        PeersState::Ready(Peers { plugins, folders }),
        family,
        failures,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_params_cover_whole_local_days() {
        let week = usage_params(Range::Week, Group::Model);
        let since = week["sinceMs"].as_i64().expect("since");
        let until = week["untilMs"].as_i64().expect("until");
        assert_eq!(week["groupBy"], "model");
        // Seven local days, give or take a daylight-saving hour.
        let hours = (until - since) / 3_600_000;
        assert!((167..=169).contains(&hours), "{hours}");
        assert!(
            since <= Local::now().timestamp_millis() && Local::now().timestamp_millis() < until
        );
        let offset = week["utcOffsetSeconds"].as_i64().expect("offset");
        assert!(offset.abs() <= 14 * 3600);
        let today = usage_params(Range::Today, Group::Day);
        let hours =
            (today["untilMs"].as_i64().unwrap() - today["sinceMs"].as_i64().unwrap()) / 3_600_000;
        assert!((23..=25).contains(&hours), "{hours}");
    }

    #[test]
    fn plans_read_usage_on_change_and_peers_per_context() {
        let mut instance = Instance::new(None);
        let jobs = instance.plan();
        assert_eq!(jobs.len(), 1);
        assert!(matches!(jobs[0], Job::Usage { generation: 1, .. }));
        assert_eq!(instance.peers, PeersState::NoWorkspace);
        assert!(instance.plan().is_empty());

        instance.change("group", "model");
        instance.change("tab", "nonsense");
        assert_eq!(instance.tab, Tab::Usage);
        let jobs = instance.plan();
        assert!(matches!(
            jobs[0],
            Job::Usage {
                group: Group::Model,
                generation: 2,
                ..
            }
        ));

        instance.context = Some(WorkspaceContext::new("w1", 1).expect("context"));
        let jobs = instance.plan();
        assert!(matches!(&jobs[0], Job::Peers { generation: 2, .. }));
        assert_eq!(instance.peers, PeersState::Loading);

        instance.reload();
        assert_eq!(instance.plan().len(), 2);
        instance.change("agent", "io.github.lithe-idea.codex/codex");
        assert_eq!(
            instance.agent.as_deref(),
            Some("io.github.lithe-idea.codex/codex")
        );
        instance.change("agent", "all");
        assert_eq!(instance.agent, None);
    }

    #[test]
    fn folders_keep_root_ids_and_names() {
        let read = folders(&json!({"folders": [
            {"rootID": "r1", "name": "app", "path": "/Users/me/app"},
            {"rootID": "r2"}
        ]}));
        assert_eq!(
            read,
            vec![Folder {
                root_id: "r1".into(),
                name: "app".into()
            }]
        );
    }
}
