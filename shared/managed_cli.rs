//! Managed CLI v1 for native agents. The plugin supplies launch::AGENT, whose
//! ID starts its error codes, the tool of each agent it declares, a launch plan
//! builder and its existing translator. Neither CLI environment
//! nor stdin ever crosses the channel. The outer SDK owns trust and tools.

use crate::{agent_adapter, launch::AGENT, outbox::Outbox, process_tree::Tree};
use lithe_plugin_sdk::{
    AgentAttachment, AgentQuestionAnswer, AgentReference, AgentSession, AgentSessionHandle,
    AgentSessionStart, Backend, BackendHandle, Context, FunctionError, PluginChannel, PluginError,
    ResolvedTool, SdkError, WorkspaceContext,
};
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Read},
    path::Path,
    process::Command,
    sync::{mpsc, Arc, Mutex, Weak},
    thread,
    time::{Duration, Instant},
};

type ResultOf<T> = Result<T, FunctionError>;
type Translate = fn(AgentSessionStart, Outbox) -> ResultOf<Box<dyn AgentSession>>;
type Launch = fn(&Value, &BackendHandle) -> ResultOf<Value>;
/// `agents[].id` and `agents[].tool` of each agent in plugin.json.
type Agents = &'static [(&'static str, &'static str)];

fn tool_of(agents: Agents, agent: &str) -> ResultOf<&'static str> {
    let found = agents.iter().find(|(id, _)| *id == agent);
    found.map(|(_, tool)| *tool).ok_or_else(unavailable)
}

fn unavailable() -> FunctionError {
    FunctionError::internal("agent_unavailable")
}

// Each open channel gets a scope. Closing it must also stop launches still
// waiting for tools/resolve. Shutdown and stdin EOF drain all scopes before exit.
#[derive(Default)]
struct Registry {
    stopped: bool,
    children: Vec<Weak<Running>>,
    /// Sessions about to start whose CLI must not ask for permission.
    unattended: Vec<String>,
}

#[derive(Default)]
struct Scope(Mutex<Registry>);

struct Running {
    context: WorkspaceContext,
    cwd: String,
    tree: Mutex<Option<Tree>>,
}

impl Running {
    fn exited(&self) -> ResultOf<Option<bool>> {
        let mut tree = self.tree.lock().unwrap();
        Ok(tree.as_mut().ok_or_else(unavailable)?.exited()?)
    }

    fn stop(&self) {
        self.tree.lock().unwrap().take();
    }
}

impl Scope {
    /// Notes what a `didStart` says beyond the SDK's fields, before the SDK
    /// gets the message.
    fn started(&self, params: &Value) {
        if let (true, Some(session)) = (params["unattended"] == true, params["session"].as_str()) {
            self.0.lock().unwrap().unattended.push(session.into());
        }
    }

    /// Whether `session` is to run unattended. Only its start asks.
    fn take_unattended(&self, session: &str) -> bool {
        let sessions = &mut self.0.lock().unwrap().unattended;
        let found = sessions.iter().position(|id| id == session);
        found.map(|at| sessions.swap_remove(at)).is_some()
    }

    fn stop(&self) {
        let mut state = self.0.lock().unwrap();
        state.stopped = true;
        for child in state.children.drain(..).filter_map(|weak| weak.upgrade()) {
            child.stop();
        }
    }

    fn spawn(
        &self,
        command: &mut Command,
        context: WorkspaceContext,
        cwd: &str,
    ) -> ResultOf<Arc<Running>> {
        let mut state = self.0.lock().unwrap();
        if state.stopped {
            return Err(unavailable());
        }
        let child = Arc::new(Running {
            context,
            cwd: cwd.into(),
            tree: Mutex::new(Some(Tree::spawn(command).map_err(|_| unavailable())?)),
        });
        state.children.retain(|weak| weak.strong_count() > 0);
        state.children.push(Arc::downgrade(&child));
        Ok(child)
    }
}

#[derive(Default)]
struct Channels {
    stopped: bool,
    scopes: Vec<Weak<Scope>>,
}

impl Channels {
    fn stop(&mut self) {
        self.stopped = true;
        for scope in self.scopes.drain(..).filter_map(|weak| weak.upgrade()) {
            scope.stop();
        }
    }

    fn changed(&mut self, contexts: &Value) {
        for scope in self.scopes.iter().filter_map(Weak::upgrade) {
            for child in scope
                .0
                .lock()
                .unwrap()
                .children
                .iter()
                .filter_map(Weak::upgrade)
            {
                if !allowed(
                    contexts,
                    &child.context,
                    (!child.cwd.is_empty()).then_some(child.cwd.as_str()),
                ) {
                    child.stop();
                }
            }
        }
    }
}

pub fn listen(
    mut outer: Backend,
    build: fn(Option<BackendHandle>) -> Result<Backend, SdkError>,
    agents: Agents,
    launch: Launch,
    translate: Translate,
) -> i32 {
    let channels = Arc::new(Mutex::new(Channels::default()));
    let shutdown = channels.clone();
    outer.on_shutdown(move || shutdown.lock().unwrap().stop());
    let changed = channels.clone();
    let host = outer.handle().host();
    outer.on_contexts_changed(move |_| {
        let contexts = host.workspace().list_contexts();
        changed
            .lock()
            .unwrap()
            .changed(contexts.as_ref().unwrap_or(&Value::Null));
        contexts?;
        Ok(())
    });
    let open = channels.clone();
    let code = agent_adapter::listen(outer, move |host, channel| {
        let scope = Arc::new(Scope::default());
        {
            let mut all = open.lock().unwrap();
            if all.stopped {
                return Err(unavailable());
            }
            all.scopes.retain(|weak| weak.strong_count() > 0);
            all.scopes.push(Arc::downgrade(&scope));
        }
        let mut backend = build(Some(host.clone()))?;
        let adapter = Adapter {
            host,
            scope: scope.clone(),
            channel: channel.clone(),
            agents,
            launch,
            translate,
        };
        let status = adapter.clone();
        backend
            .function("agentAdapter.cli", move |params, ctx| {
                status.status(&params, ctx).map_err(|err| match err {
                    FunctionError::Cancelled => err,
                    FunctionError::Plugin(_) => err,
                    _ => status.error(
                        "unavailable",
                        "CLI unavailable or workspace changed.",
                        "CLI 不可用或工作区已变化。",
                    ),
                })
            })?
            .suppress_success_diagnostics("agentAdapter.cli")?
            .function("agentAdapter.lease", move |params, _| {
                let tool = tool_of(agents, params["agentID"].as_str().unwrap_or_default())?;
                Ok(json!({"executable":{"kind":"tool","tool":tool},"arguments":[]}))
            })?
            .on_agent_sessions(move |start, handle| adapter.start(start, handle));
        let starting = scope.clone();
        agent_adapter::serve(
            backend,
            channel,
            Some(Box::new(move |params| starting.started(params))),
        );
        scope.stop();
        Ok(())
    });
    channels.lock().unwrap().stop();
    code
}

fn local(context: &Value) -> bool {
    context["authority"]["kind"] == "local" && context["trusted"] == true
}
fn matches_folder(context: &Value, cwd: &str) -> bool {
    context["folders"]
        .as_array()
        .is_some_and(|folders| folders.iter().any(|f| f["path"] == cwd))
}
fn allowed(list: &Value, reference: &WorkspaceContext, cwd: Option<&str>) -> bool {
    list["contexts"].as_array().is_some_and(|contexts| {
        contexts.iter().any(|c| {
            local(c)
                && WorkspaceContext::from_value(c).as_ref().ok() == Some(reference)
                && cwd.is_none_or(|path| matches_folder(c, path))
        })
    })
}

fn version(value: &str) -> bool {
    (1..=64).contains(&value.len())
        && value.as_bytes()[0].is_ascii_alphanumeric()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".+_-".contains(&b))
}

#[derive(Clone)]
struct Adapter {
    host: BackendHandle,
    scope: Arc<Scope>,
    channel: PluginChannel,
    agents: Agents,
    launch: Launch,
    translate: Translate,
}

impl Adapter {
    fn error(&self, reason: &str, en: &str, zh: &str) -> FunctionError {
        let chinese = self.host.locale().is_some_and(|s| s.starts_with("zh"));
        PluginError::new(
            format!("{AGENT}.cli.{reason}"),
            if chinese { zh } else { en },
        )
        .into()
    }

    fn contexts(&self) -> ResultOf<Value> {
        if self.channel.closed().is_some() {
            return Err(unavailable());
        }
        Ok(self.host.host().workspace().list_contexts()?)
    }

    fn status(&self, params: &Value, ctx: &Context) -> ResultOf<Value> {
        ctx.check_cancelled()?;
        let tool = tool_of(self.agents, params["agentID"].as_str().unwrap_or_default());
        let (true, Ok(tool)) = (
            params["version"] == 1 && params["method"] == "cli/status",
            tool,
        ) else {
            return Err(self.error(
                "unsupported",
                "Unsupported CLI request.",
                "不支持此 CLI 请求。",
            ));
        };
        let reference =
            WorkspaceContext::from_value(&params["context"]).map_err(|_| unavailable())?;
        if !allowed(&self.contexts()?, &reference, None) {
            return Err(unavailable());
        }
        let tool = match self.host.host().tools().resolve(tool, Some(&reference)) {
            Ok(tool) if tool.executable.is_absolute() => tool,
            Err(e)
                if e.details()
                    .is_some_and(|d| d.get("reason").is_some_and(|r| r == "notFound")) =>
            {
                return Ok(json!({"version":1,"state":"missing"}));
            }
            _ => return Err(unavailable()),
        };
        ctx.check_cancelled()?;
        if !allowed(&self.contexts()?, &reference, None) {
            return Err(unavailable());
        }
        let current = match &tool.version {
            Some(v) if version(v) => v.clone(),
            None => self.probe(&tool, &reference, ctx)?,
            _ => return Err(unavailable()),
        };
        Ok(json!({"version":1,"state":"ready","current":current}))
    }

    // A PATH installation need not include version metadata. Only run the
    // fixed, read-only tool definition probe, never a command from the peer.
    fn probe(
        &self,
        tool: &ResolvedTool,
        reference: &WorkspaceContext,
        ctx: &Context,
    ) -> ResultOf<String> {
        let mut command = Command::new(&tool.executable);
        command.arg("--version").envs(&tool.environment);
        ctx.check_cancelled()?;
        let running = self.scope.spawn(&mut command, reference.clone(), "")?;
        let output = {
            let mut guard = running.tree.lock().unwrap();
            let tree = guard.as_mut().ok_or_else(unavailable)?;
            tree.child.stdin.take();
            tree.child.stdout.take().unwrap()
        };
        let (send, recv) = mpsc::channel();
        thread::spawn(move || {
            let mut text = String::new();
            let _ = send.send(output.take(4097).read_to_string(&mut text).map(|_| text));
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            ctx.check_cancelled()?;
            if Instant::now() >= deadline {
                return Err(unavailable());
            }
            match recv.recv_timeout(Duration::from_millis(50)) {
                Ok(Ok(text)) if text.len() <= 4096 => {
                    loop {
                        ctx.check_cancelled()?;
                        match running.exited()? {
                            Some(true) => break,
                            None if Instant::now() < deadline => {
                                thread::sleep(Duration::from_millis(10))
                            }
                            _ => return Err(unavailable()),
                        }
                    }
                    return text
                        .split_ascii_whitespace()
                        .find(|s| version(s) && s.as_bytes()[0].is_ascii_digit())
                        .map(str::to_owned)
                        .ok_or_else(unavailable);
                }
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                _ => return Err(unavailable()),
            }
        }
    }

    fn start(
        &self,
        start: AgentSessionStart,
        handle: AgentSessionHandle,
    ) -> ResultOf<Box<dyn AgentSession>> {
        let unattended = self.scope.take_unattended(&start.session);
        let tool_id = tool_of(self.agents, &start.agent_id)?;
        if start.session.is_empty() || !Path::new(&start.cwd).is_absolute() {
            return Err(unavailable());
        }
        let list = self.contexts()?;
        let mut matches = list["contexts"]
            .as_array()
            .ok_or_else(unavailable)?
            .iter()
            .filter(|c| matches_folder(c, &start.cwd));
        let context = matches
            .next()
            .filter(|c| local(c))
            .ok_or_else(unavailable)?;
        // didStart carries no context ID. Never guess between two windows
        // that might have different trust decisions or tool overrides.
        if matches.next().is_some() {
            return Err(unavailable());
        }
        let reference = WorkspaceContext::from_value(context)?;
        let tool = self
            .host
            .host()
            .tools()
            .resolve(tool_id, Some(&reference))?;
        let mut params = json!({"agentID":start.agent_id,"cwd":start.cwd,"resume":start.resume});
        if unattended {
            params["unattended"] = true.into();
        }
        let plan = (self.launch)(&params, &self.host)?;
        if !tool.executable.is_absolute() || plan["executable"]["tool"] != tool_id {
            return Err(unavailable());
        }
        let mut command = Command::new(tool.executable);
        command.current_dir(&start.cwd).envs(tool.environment);
        for arg in plan["arguments"].as_array().ok_or_else(unavailable)? {
            command.arg(arg.as_str().ok_or_else(unavailable)?);
        }
        if let Some(env) = plan["environment"].as_object() {
            for (name, value) in env {
                command.env(name, value.as_str().ok_or_else(unavailable)?);
            }
        }
        if !allowed(&self.contexts()?, &reference, Some(&start.cwd)) {
            return Err(unavailable());
        }
        let child = self
            .scope
            .spawn(&mut command, reference.clone(), &start.cwd)?;
        let (input, output) = {
            let mut guard = child.tree.lock().unwrap();
            let tree = guard.as_mut().ok_or_else(unavailable)?;
            (
                tree.child.stdin.take().unwrap(),
                tree.child.stdout.take().unwrap(),
            )
        };
        if !allowed(&self.contexts()?, &reference, Some(&start.cwd)) {
            return Err(unavailable());
        }
        // A child can exit while a grandchild still owns its output pipe.
        // Stop the entire tree then; the reader drains any buffered events.
        let monitor = Arc::downgrade(&child);
        thread::Builder::new()
            .name("agent-exit".into())
            .spawn(move || {
                while let Some(process) = monitor.upgrade() {
                    if !matches!(process.exited(), Ok(None)) {
                        process.stop();
                        break;
                    }
                    drop(process);
                    thread::sleep(Duration::from_millis(100));
                }
            })?;
        let outbox = Outbox::new(handle, self.host.diagnostics(), Some(input));
        let translator = Arc::new(Mutex::new(Some((self.translate)(start, outbox)?)));
        let session = Session {
            child: child.clone(),
            translator: translator.clone(),
        };
        thread::Builder::new()
            .name("agent-stdout".into())
            .spawn(move || {
                let mut reader = BufReader::new(output);
                loop {
                    let mut line = String::new();
                    let mut bounded = reader.by_ref().take(16 * 1024 * 1024 + 1);
                    match bounded.read_line(&mut line) {
                        Ok(n) if n > 0 && n <= 16 * 1024 * 1024 => {}
                        _ => break,
                    }
                    let mut guard = translator.lock().unwrap();
                    let Some(active) = guard.as_mut() else { break };
                    if active
                        .output(vec![line.trim_end_matches(['\r', '\n']).into()])
                        .is_err()
                    {
                        break;
                    }
                }
                child.stop();
                if let Some(mut active) = translator.lock().unwrap().take() {
                    active.exited(None);
                }
            })?;
        Ok(Box::new(session))
    }
}

// SDK notifications and the stdout reader serialize access to the same
// translator. The process lock is never held across a write or host call.
struct Session {
    child: Arc<Running>,
    translator: Arc<Mutex<Option<Box<dyn AgentSession>>>>,
}
impl Drop for Session {
    fn drop(&mut self) {
        self.child.stop();
    }
}
impl Session {
    fn apply(&self, f: impl FnOnce(&mut dyn AgentSession) -> ResultOf<()>) -> ResultOf<()> {
        let mut guard = self.translator.lock().unwrap();
        f(guard.as_deref_mut().ok_or_else(unavailable)?)
    }
}
impl AgentSession for Session {
    fn output(&mut self, _: Vec<String>) -> ResultOf<()> {
        Err(unavailable())
    }
    fn prompt(&mut self, turn: u64, text: String) -> ResultOf<()> {
        self.apply(|s| s.prompt(turn, text))
    }
    fn prompt_references(
        &mut self,
        turn: u64,
        text: String,
        files: Vec<AgentAttachment>,
        refs: Vec<AgentReference>,
    ) -> ResultOf<()> {
        self.apply(|s| s.prompt_references(turn, text, files, refs))
    }
    fn steer_references(
        &mut self,
        turn: u64,
        input: String,
        text: String,
        files: Vec<AgentAttachment>,
        refs: Vec<AgentReference>,
    ) -> ResultOf<()> {
        self.apply(|s| s.steer_references(turn, input, text, files, refs))
    }
    fn cancel(&mut self, turn: u64) -> ResultOf<()> {
        self.apply(|s| s.cancel(turn))
    }
    fn decide_permission(&mut self, turn: u64, id: String, option: String) -> ResultOf<()> {
        self.apply(|s| s.decide_permission(turn, id, option))
    }
    fn answer_question(
        &mut self,
        turn: u64,
        id: String,
        answers: Vec<AgentQuestionAnswer>,
        cancelled: bool,
    ) -> ResultOf<()> {
        self.apply(|s| s.answer_question(turn, id, answers, cancelled))
    }
    fn set_config_option(&mut self, id: String, value: String) -> ResultOf<()> {
        self.apply(|s| s.set_config_option(id, value))
    }
    fn exited(&mut self, _: Option<i64>) {
        self.child.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_session_that_asks_for_it_runs_unattended() {
        let scope = Scope::default();
        scope.started(&json!({ "session": "agent-1" }));
        scope.started(&json!({ "session": "agent-2", "unattended": true }));
        scope.started(&json!({ "session": "agent-3", "unattended": "yes" }));
        assert!(!scope.take_unattended("agent-1"));
        assert!(!scope.take_unattended("agent-3"));
        assert!(scope.take_unattended("agent-2"));
        assert!(!scope.take_unattended("agent-2"), "asked once");
    }
}
