// Added for Aere Agents.
//! Projects with stand-in agents: a coordinator and its threads, with nobody
//! connected, and a daemon that is killed at every point.

use crate::tests::{thread_snapshot, wait_for};
use crate::{Core, CoreOptions, McpBridge, SESSION_PASS_ENV};
use loft_harness::{
    Capabilities, Harness, HarnessEvent, SessionCommand, SessionConfig, SessionEnds, SessionHandle,
};
use loft_protocol::{
    CardPress, DecisionKind, DiffScope, HarnessId, ItemBody, ItemStatus, MessageFrom, ModelInfo,
    PermissionMode, ProjectId, Request, Response, Thread, ThreadId, ThreadStatus, ToolKind,
    TurnStatus,
};
use loft_store::{Life, Store};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;

#[cfg(unix)]
mod agent_plugins;
mod always;
mod artifacts;
#[cfg(unix)]
mod changes;
mod designs;
mod folders;
mod given;
mod many;
#[cfg(unix)]
mod market;
mod models;
mod notes;
mod plans;
mod rules;
mod setup;
#[cfg(unix)]
mod shared;
#[cfg(unix)]
mod tools;
mod unsaved;

/// Longer than anything takes that works. Only a broken test waits so long.
const HUNG: Duration = Duration::from_secs(60);

/// How an agent got a call answered.
pub(crate) struct Answered {
    pub text: String,
    pub is_error: bool,
}

/// An agent's call of one of its project's tools.
pub(crate) async fn call(
    core: &Arc<Core>,
    agent: &crate::AgentPass,
    name: &str,
    arguments: Value,
) -> Answered {
    let call = Request::AgentToolCall {
        name: name.to_owned(),
        arguments,
    };
    let answer = match core.handle_agent(call, agent).await {
        Ok(Response::Json { value }) => value,
        Ok(other) => panic!("{other:?}"),
        Err(err) => {
            return Answered {
                text: err.message,
                is_error: true,
            };
        }
    };
    Answered {
        text: answer["content"][0]["text"].as_str().unwrap().to_owned(),
        is_error: answer["isError"] == true,
    }
}

/// The project's coordinator, of the agent it was made with.
pub(crate) async fn coordinator(core: &Arc<Core>, project: &ProjectId) -> Thread {
    coordinator_of(core, project, HarnessId::FAKE).await
}

pub(crate) async fn coordinator_of(core: &Arc<Core>, project: &ProjectId, agent: &str) -> Thread {
    let open = Request::OpenCoordinator {
        project_id: project.clone(),
        harness: HarnessId(agent.into()),
    };
    match core.handle(open).await.unwrap() {
        Response::Thread { thread } => thread,
        other => panic!("{other:?}"),
    }
}

pub(crate) fn threads_of(core: &Core, project: &ProjectId) -> Vec<Thread> {
    let mut threads = core.with_store(|s| s.threads()).unwrap();
    threads.retain(|t| t.project_id == *project && t.number().is_some());
    threads.sort_by_key(|t| t.number());
    threads
}

pub(crate) fn newest_thread(core: &Core, project: &ProjectId) -> Thread {
    threads_of(core, project).pop().unwrap()
}

// MARK: Stand-in agents

/// What an agent keeps of a conversation, as the real ones do on their own
/// disk: it outlives the daemon.
#[derive(Default, Clone)]
struct Mind {
    /// How often it began to do something: no two of its texts are the same.
    tries: usize,
    /// Questions that others asked it and that it hasn't answered.
    questions: Vec<String>,
    part: Option<String>,
    /// The coordinator's: which thread does which part.
    threads: BTreeMap<&'static str, String>,
    has_asked: bool,
    answer: Option<String>,
    is_done: bool,
}

/// What agents did that the daemon said it did, for the end of the test.
#[derive(Default, Clone)]
struct Log {
    minds: HashMap<String, Mind>,
    /// Texts that were sent to another agent, and whether that was
    /// confirmed.
    sent: BTreeMap<String, bool>,
    reported: BTreeMap<String, bool>,
    /// Every message as its agent got it.
    heard: Vec<String>,
    /// Agents that were told to wait still do.
    holds: bool,
    /// The agents' programs don't start.
    is_broken: bool,
    /// How often one of them didn't.
    failed_starts: usize,
    /// They do, and end before they are ready for the message they were started for: once nothing holds them.
    dies: bool,
    /// So they do because of the plan's limit.
    dies_at_limit: bool,
    /// Looked for whenever an agent starts, and whether it was there.
    looks_for: Vec<PathBuf>,
    found: Vec<bool>,
    /// What the person decided, by what the agent asked.
    decided: HashMap<String, DecisionKind>,
    /// The models each agent has.
    offers: HashMap<&'static str, Vec<ModelInfo>>,
    /// How often each was asked for them.
    asked_for_models: HashMap<&'static str, usize>,
    /// The agents that were started, each with its model, and the models
    /// they were given while they ran.
    ran_on: Vec<(&'static str, Option<String>)>,
    /// An agent that is told to stop still takes its time.
    is_slow_to_stop: bool,
    /// What the project's files have every agent start.
    brings: Vec<loft_harness::Brought>,
    /// The effort each was started with.
    efforts: Vec<Option<String>>,
    /// How many of them ended.
    ended: usize,
    /// How often one that does nothing it was told was told to stop.
    stops: usize,
    /// They can end what they left running themselves.
    stops_background: bool,
}

type Doing<'a> = Pin<Box<dyn Future<Output = String> + Send + 'a>>;
/// What an agent does with a message, and says at the end.
type Script = for<'a> fn(&'a Working, String) -> Doing<'a>;

/// An agent whose program is a script, and calls its project's tools with
/// the key it was given.
struct StandIn {
    id: &'static str,
    script: Script,
    core: Arc<OnceLock<Weak<Core>>>,
    life: Life,
    log: Arc<Mutex<Log>>,
}

/// An agent in a turn.
#[derive(Clone)]
struct Working {
    core: Arc<Core>,
    pass: crate::AgentPass,
    session: String,
    life: Life,
    log: Arc<Mutex<Log>>,
    events: loft_harness::events::EventSender,
}

impl Working {
    /// A dead daemon's agents are gone with it.
    async fn live(&self) {
        if self.life.is_over() {
            std::future::pending::<()>().await;
        }
    }

    fn mind<T>(&self, think: impl FnOnce(&mut Mind) -> T) -> T {
        let mut log = crate::lock(&self.log);
        think(log.minds.entry(self.session.clone()).or_default())
    }

    async fn call(&self, name: &str, arguments: Value) -> Answered {
        self.live().await;
        let id = uuid::Uuid::new_v4().to_string();
        // The daemon hears of the call from the tool first, as with some of
        // the real ones.
        let answer = call(&self.core, &self.pass, name, arguments.clone()).await;
        self.live().await;
        self.events.send(HarnessEvent::ItemStarted {
            native_id: id.clone(),
            body: ItemBody::ToolCall {
                tool: format!("mcp__agentloft__{name}"),
                tool_kind: ToolKind::Mcp,
                title: name.to_owned(),
                input: arguments,
                output: None,
                is_error: false,
                images: Vec::new(),
            },
            parent: None,
        });
        self.events.send(HarnessEvent::ItemCompleted {
            native_id: id,
            body: None,
            tool_result: None,
            status: ItemStatus::Completed,
        });
        answer
    }

    /// What `list_threads` says of each part. The threads are remembered: one
    /// that is done leaves the list.
    async fn list(&self) -> BTreeMap<&'static str, String> {
        let listed = self.call("list_threads", json!({})).await.text;
        let mut rows = BTreeMap::new();
        for row in listed.lines().filter_map(|l| l.strip_prefix("- ")) {
            let part = PARTS
                .into_iter()
                .find(|p| row.contains(&format!("Build the {p}")));
            if let (Some(part), Some((id, _))) = (part, row.split_once(' ')) {
                self.mind(|m| m.threads.insert(part, id.to_owned()));
                rows.insert(part, row.to_owned());
            }
        }
        rows
    }

    /// Sends `text` with a call, each text once.
    async fn send(&self, name: &str, text: &str, mut arguments: Value) -> bool {
        let text = format!(
            "{text} (try {})",
            self.mind(|m| {
                m.tries += 1;
                m.tries
            })
        );
        let field = if name == "ask_coordinator" {
            "question"
        } else {
            "text"
        };
        arguments[field] = json!(text);
        let sent = |log: &mut Log, is: bool| {
            let to = if name == "report" {
                &mut log.reported
            } else {
                &mut log.sent
            };
            to.insert(text.clone(), is);
        };
        self.live().await;
        sent(&mut crate::lock(&self.log), false);
        // There is a limit for each minute, and it is told to wait.
        for _ in 0..20 {
            if !self.call(name, arguments.clone()).await.is_error {
                sent(&mut crate::lock(&self.log), true);
                return true;
            }
            tokio::time::sleep(Duration::from_secs(20) / SPEED).await;
        }
        false
    }
}

impl Harness for StandIn {
    fn id(&self) -> HarnessId {
        HarnessId(self.id.into())
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            client_session_id: true,
            compact: true,
            stops_background: crate::lock(&self.log).stops_background,
            ..Default::default()
        }
    }

    fn project_files(&self, _: &Path, _: &HashMap<String, String>) -> Vec<loft_harness::Brought> {
        crate::lock(&self.log).brings.clone()
    }

    fn list_models(
        &self,
        _: &HashMap<String, String>,
        _: Option<PathBuf>,
    ) -> anyhow::Result<loft_harness::Offered> {
        let mut log = crate::lock(&self.log);
        *log.asked_for_models.entry(self.id).or_default() += 1;
        let models = log.offers.get(self.id).cloned();
        Ok(loft_harness::Offered {
            models: models.unwrap_or_default(),
            modes: Vec::new(),
        })
    }

    fn open_session(&self, cfg: SessionConfig) -> anyhow::Result<SessionHandle> {
        {
            let mut log = crate::lock(&self.log);
            log.failed_starts += usize::from(log.is_broken);
            anyhow::ensure!(!log.is_broken, "no such program");
            let found = log.looks_for.iter().all(|file| file.is_file());
            log.found.push(found);
            log.ran_on.push((self.id, cfg.model.clone()));
            log.efforts.push(cfg.effort.clone());
        }
        let (handle, ends) = SessionHandle::pair();
        let core = self.core.get().and_then(Weak::upgrade).unwrap();
        let pass = core.agent_with_key(&cfg.env[SESSION_PASS_ENV]).unwrap();
        let working = Working {
            core,
            pass,
            session: cfg.resume.or(cfg.new_session_id).unwrap(),
            life: self.life.clone(),
            log: self.log.clone(),
            events: ends.events.clone(),
        };
        tokio::spawn(run(self.id, ends, working, self.script));
        Ok(handle)
    }
}

/// Said at the end of a turn that fails.
const FAILS: &str = "It broke.";
/// Returned by a script that has ended its turn itself.
const ENDED: &str = "Ended.";

async fn run(id: &'static str, mut ends: SessionEnds, working: Working, script: Script) {
    working.live().await;
    if crate::lock(&working.log).dies {
        while let Some(command) = ends.commands.recv().await {
            match command {
                // Real ones say so before they know.
                SessionCommand::StartTurn(_) => ends.emit(HarnessEvent::TurnStarted),
                SessionCommand::Shutdown => return,
                _ => continue,
            }
            while crate::lock(&working.log).holds {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            if crate::lock(&working.log).dies_at_limit {
                ends.emit(HarnessEvent::LimitReached(loft_harness::LimitHit {
                    resets_at_ms: Some(loft_store::now_ms() + 3_600_000),
                }));
            }
            break;
        }
        ends.emit(HarnessEvent::Exited {
            code: Some(1),
            stderr_tail: "not signed in".to_owned(),
        });
        return;
    }
    ends.emit(HarnessEvent::SessionReady {
        models: vec![],
        native_session_id: working.session.clone(),
        model: None,
        slash_commands: vec![],
    });
    while let Some(command) = ends.commands.recv().await {
        let SessionCommand::StartTurn(input) = command else {
            match command {
                SessionCommand::Shutdown => break,
                SessionCommand::Interrupt => crate::lock(&working.log).stops += 1,
                SessionCommand::SetModel(Some(asked)) if asked.starts_with("refused") => {
                    let ran_on = crate::lock(&working.log).ran_on.clone();
                    let mut its = ran_on.into_iter().rev().filter(|(agent, _)| *agent == id);
                    let now = its.next().and_then(|(_, model)| model).expect("a model");
                    let asked = Some(asked);
                    ends.emit(HarnessEvent::StaysOnModel { asked, now });
                }
                SessionCommand::SetModel(model) => {
                    crate::lock(&working.log).ran_on.push((id, model));
                }
                SessionCommand::Respond {
                    native_request_id,
                    decision,
                    ..
                } => {
                    let mut log = crate::lock(&working.log);
                    log.decided.insert(native_request_id, decision);
                }
                _ => {}
            }
            continue;
        };
        working.live().await;
        ends.emit(HarnessEvent::TurnStarted);
        crate::lock(&working.log).heard.push(input.text.clone());
        let turn = script(&working, input.text);
        tokio::pin!(turn);
        let said = loop {
            tokio::select! {
                said = &mut turn => break Some(said),
                command = ends.commands.recv() => match command {
                    Some(SessionCommand::Interrupt) => {
                        while crate::lock(&working.log).is_slow_to_stop {
                            tokio::time::sleep(Duration::from_millis(2)).await;
                        }
                        break None;
                    }
                    Some(SessionCommand::Shutdown) | None => return,
                    Some(SessionCommand::Respond { native_request_id, decision, .. }) => {
                        let mut log = crate::lock(&working.log);
                        log.decided.insert(native_request_id, decision);
                    }
                    _ => {}
                },
            }
        };
        if said.as_deref() == Some(ENDED) {
            continue;
        }
        working.live().await;
        let status = match said.as_deref() {
            Some(FAILS) => TurnStatus::Failed,
            Some(_) => TurnStatus::Completed,
            None => TurnStatus::Interrupted,
        };
        if let Some(text) = said {
            let native_id = uuid::Uuid::new_v4().to_string();
            let body = ItemBody::AssistantMessage { text };
            ends.emit(HarnessEvent::ItemStarted {
                native_id: native_id.clone(),
                body: body.clone(),
                parent: None,
            });
            ends.emit(HarnessEvent::ItemCompleted {
                native_id,
                body: Some(body),
                tool_result: None,
                status: ItemStatus::Completed,
            });
        }
        ends.emit(HarnessEvent::TurnCompleted {
            status,
            usage: None,
            error: (status == TurnStatus::Failed).then(|| "It broke.".to_owned()),
        });
    }
    crate::lock(&working.log).ended += 1;
    ends.emit(HarnessEvent::Exited {
        code: Some(0),
        stderr_tail: String::new(),
    });
}

// MARK: The daemon

const LEAD: &str = "claude";
const HAND: &str = "codex";

struct Daemon {
    core: Arc<Core>,
    life: Life,
    projects: tokio::task::JoinHandle<()>,
}

/// A computer: what is on its disk outlives a daemon.
struct Machine {
    dir: tempfile::TempDir,
    log: Arc<Mutex<Log>>,
    scripts: [(&'static str, Script); 2],
    extra_script: Option<(&'static str, Script)>,
    /// How long a deleted artifact can be had back.
    undo: Duration,
    /// Aere's own folder, for tests that have one.
    paths: Option<loft_config::Paths>,
    /// Where the agents read skills, for tests that have some.
    skills_home: Option<PathBuf>,
    /// How much faster than the clock the inbox goes.
    speed: u32,
    /// What turns wait for.
    turns: crate::TurnRules,
    git_wait: Duration,
    /// A chat is made shorter before its next message, however short it is.
    makes_shorter: bool,
}

impl Machine {
    fn new(lead: Script, hand: Script) -> Self {
        let dir = tempfile::tempdir().unwrap();
        for name in ["work", "home"] {
            std::fs::create_dir_all(dir.path().join(name)).unwrap();
        }
        std::fs::write(dir.path().join("agent"), "").unwrap();
        Self {
            dir,
            log: Arc::default(),
            scripts: [(LEAD, lead), (HAND, hand)],
            extra_script: None,
            undo: HUNG,
            paths: None,
            skills_home: None,
            speed: SPEED,
            turns: crate::TurnRules::default(),
            git_wait: Duration::from_secs(10),
            makes_shorter: false,
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    /// What a daemon that is gone left of a project's inbox.
    fn write_inbox(&self, project: &ProjectId, saved: Option<Vec<u8>>, done: u64) {
        let write = loft_store::InboxWrite {
            project: project.clone(),
            saved,
            done: Some(done),
        };
        let mut store = Store::open(&self.path("db.sqlite")).unwrap();
        store.commit_with(Vec::new(), &[write]).unwrap();
    }

    /// Starts the daemon as `loftd` does. Killed after `writes`.
    fn start(&self, killed_after: Option<usize>) -> Daemon {
        let store = Store::open(&self.path("db.sqlite")).unwrap();
        let life = store.life.clone();
        if let Some(writes) = killed_after {
            life.ends_after(writes);
        }
        let known = Arc::new(OnceLock::new());
        let mut harnesses: Vec<Arc<dyn Harness>> = Vec::new();
        for (id, script) in self.scripts.into_iter().chain(self.extra_script) {
            harnesses.push(Arc::new(StandIn {
                id,
                script,
                core: known.clone(),
                life: life.clone(),
                log: self.log.clone(),
            }));
        }
        let mut config = loft_config::Config::default();
        let program = self.path("agent").to_string_lossy().into_owned();
        for agent in [
            &mut config.harness.claude,
            &mut config.harness.codex,
            &mut config.harness.opencode,
        ] {
            agent.path.clone_from(&program);
        }
        if self.makes_shorter {
            config.threads.compact_when_idle = true;
            config.threads.compact_idle_minutes = 0;
            config.threads.compact_min_tokens = 1;
        }
        let options = CoreOptions {
            config,
            mcp_bridge: Some(McpBridge {
                exe: self.path("agent"),
                home: self.path("home"),
            }),
            chats_dir: self.path("chats"),
            scratch_dir: self.path("scratch"),
            projects_dir: self.path("projects"),
            attachments_dir: self.path("attachments"),
            secrets_dir: self.path("secrets"),
            worktrees_dir: self.path("worktrees"),
            notes_dir: Some(self.path("notes")),
            artifacts_file: Some(self.path("private/artifacts.db")),
            artifact_undo: self.undo,
            undo_wait: 60 * HUNG,
            paths: self.paths.clone(),
            skills_home: self.skills_home.clone(),
            flush_interval: Duration::from_millis(5),
            stop_wait: Duration::from_millis(100),
            inbox_speed: self.speed,
            turns: self.turns.clone(),
            git_wait: self.git_wait,
            ..Default::default()
        };
        let core = Core::new(store, harnesses, options);
        known.set(Arc::downgrade(&core)).unwrap();
        let _ = core.recover();
        Daemon {
            projects: core.spawn_projects(),
            core,
            life,
        }
    }
}

/// Twenty seconds in twenty milliseconds.
const SPEED: u32 = 1000;

impl Drop for Daemon {
    fn drop(&mut self) {
        self.projects.abort();
    }
}

impl Daemon {
    /// The person's project, made if it isn't there, and its coordinator.
    async fn open(&self, folder: &Path) -> Option<(ProjectId, ThreadId)> {
        let path = folder.to_string_lossy().into_owned();
        let known = self.core.with_store(|s| s.projects()).ok()?;
        let project = match known.into_iter().next() {
            Some(project) => project.id,
            None => match self
                .core
                .handle(Request::AddProject { path, name: None })
                .await
            {
                Ok(Response::Project { project }) => project.id,
                _ => return None,
            },
        };
        let open = Request::OpenCoordinator {
            project_id: project.clone(),
            harness: HarnessId(LEAD.into()),
        };
        match self.core.handle(open).await {
            Ok(Response::Thread { thread }) => Some((project, thread.id)),
            _ => None,
        }
    }

    /// The person sends `text`, if it isn't in the chat already.
    async fn write(&self, chat: &ThreadId, text: &str) {
        let items = self.core.with_store(|s| s.items(chat)).unwrap();
        let queue = self.core.with_store(|s| s.queue(chat)).unwrap();
        let is_there = queue.iter().any(|m| m.text == text)
            || items
                .iter()
                .any(|i| matches!(&i.body, ItemBody::UserMessage { text: t, .. } if t == text));
        if !is_there {
            let send = Request::SendMessage {
                thread_id: chat.clone(),
                text: text.to_owned(),
                attachments: vec![],
            };
            // News may have begun a turn just before.
            for _ in 0..1_000 {
                match self.core.handle(send.clone()).await {
                    Err(err) if err.code == loft_protocol::ErrorCode::Conflict => {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                    _ => return,
                }
            }
        }
    }
}

// MARK: Three threads

const PARTS: [&str; 3] = ["roof", "walls", "floor"];

/// Starts a thread for each part that has none, answers what they ask, and
/// sends on those that were cut off.
fn lead(me: &Working, message: String) -> Doing<'_> {
    Box::pin(async move {
        for line in message.lines().filter(|l| l.contains("Which colour")) {
            // Aere's words may stand before it.
            let at = line.find("Which colour").unwrap_or_default();
            me.mind(|m| m.questions.push(line[at..].trim().to_owned()));
        }
        // Asked for the first time it begins at once. Later it looks: it may
        // have started one and never heard that it did.
        let listed = if message == WISH {
            BTreeMap::new()
        } else {
            me.list().await
        };
        for part in PARTS {
            if me.mind(|m| m.threads.contains_key(part)) {
                continue;
            }
            let start = json!({
                "agent": HAND,
                "title": format!("Build the {part}"),
                "task": format!("Your part is the {part}."),
                "pass_on": "none",
            });
            if !listed.contains_key(part) {
                let started = me.call("start_thread", start).await;
                assert!(!started.is_error, "{}", started.text);
            }
        }
        let listed = me.list().await;
        for question in me.mind(|m| m.questions.clone()) {
            let part = PARTS.into_iter().find(|p| question.contains(p)).unwrap();
            let thread = me.mind(|m| m.threads[part].clone());
            // It may have been answered just before a restart.
            let read = json!({ "thread": thread, "last": 30 });
            let read = me.call("read_thread", read).await.text;
            let words = format!("Red, to: {question}");
            if read.contains(&words)
                || me
                    .send("message_thread", &words, json!({ "thread": thread }))
                    .await
            {
                me.mind(|m| m.questions.retain(|q| *q != question));
            }
        }
        for (part, row) in listed {
            if row.contains("Cut off") {
                let thread = me.mind(|m| m.threads[part].clone());
                // What it was told last may never have reached its program.
                let read = json!({ "thread": thread, "last": 30 });
                let read = me.call("read_thread", read).await.text;
                let on = match read.contains("Red, to: ") {
                    true => "Go on. Red, to: your question.",
                    false => "Go on.",
                };
                me.send("message_thread", on, json!({ "thread": thread }))
                    .await;
            }
        }
        "I looked at it.".to_owned()
    })
}

/// Asks the coordinator one thing, and reports once it has the answer.
fn hand(me: &Working, message: String) -> Doing<'_> {
    Box::pin(async move {
        if let Some((_, part)) = message.split_once("Your part is the ") {
            let part = part.split('.').next().unwrap().to_owned();
            me.mind(|m| m.part = Some(part));
        }
        if message.contains("Red, to: ") {
            me.mind(|m| m.answer = Some("red".to_owned()));
        }
        let mind = me.mind(|m| m.clone());
        let Some(part) = mind.part else {
            return "I was never told what to do.".to_owned();
        };
        if !mind.has_asked && mind.answer.is_none() {
            let question = format!("Which colour for the {part}?");
            if me.send("ask_coordinator", &question, json!({})).await {
                me.mind(|m| m.has_asked = true);
            }
        } else if mind.answer.is_some() && !mind.is_done {
            let text = format!("The {part} is red.");
            if me.send("report", &text, json!({ "done": true })).await {
                me.mind(|m| m.is_done = true);
            }
        }
        "That is all for now.".to_owned()
    })
}

const WISH: &str = "Build me a house.";

/// Everything three threads were started for is done, and nothing is going on.
fn is_over(core: &Core, log: &Mutex<Log>, project: &ProjectId, lead: &ThreadId) -> bool {
    let is_done = |thread: &Thread| {
        let session = thread.native_session_id.as_ref();
        let log = crate::lock(log);
        let is_done = session
            .and_then(|s| log.minds.get(s))
            .is_some_and(|m| m.is_done);
        is_done && thread.status == ThreadStatus::Idle
    };
    let is_quiet = || {
        let threads = threads_of(core, project);
        threads.len() == PARTS.len()
            && threads.iter().all(is_done)
            && core.load_thread(lead).unwrap().status == ThreadStatus::Idle
            && core.with_store(|s| s.queue(lead)).unwrap().is_empty()
    };
    // First: what is said while this looks would be missing below.
    if !is_quiet() {
        return false;
    }
    let (reported, sent) = {
        let log = crate::lock(log);
        (log.reported.clone(), log.sent.clone())
    };
    let told = updates(core, lead);
    // One of the last may still be on its way to its thread.
    let threads = threads_of(core, project);
    let chats = threads.iter().map(|t| &t.id).chain([lead]);
    let there: HashSet<_> = chats
        .flat_map(|id| delivered(core, id))
        .map(|(text, _)| text)
        .collect();
    let has_come = |(text, sure): (&String, &bool)| !sure || there.contains(text);
    sent.iter().all(has_come)
        && reported
            .iter()
            .all(|(text, sure)| !sure || told.contains(text.as_str()))
        && is_quiet()
}

/// The messages of a chat, each with who wrote it. One that its agent had done
/// nothing about when the daemon ended is given to it again: it counts once.
fn delivered(core: &Core, chat: &ThreadId) -> Vec<(String, Option<MessageFrom>)> {
    let (_, turns, items, _) = thread_snapshot(core, chat);
    let turns = &turns;
    let of_turn = |at: usize| {
        items
            .iter()
            .filter(move |i| i.turn_id.as_ref() == Some(&turns[at].id))
    };
    let messages = |at: usize| -> Vec<_> {
        let messages = of_turn(at).filter_map(|item| match &item.body {
            // The daemon's own word that it ended says nothing new.
            ItemBody::UserMessage { text, .. } if text == crate::projects::CUT_OFF => None,
            ItemBody::UserMessage { text, from, .. } => {
                // (Its mark may go later: it is the same message.)
                let from = match from {
                    Some(MessageFrom::Updates { .. }) => Some(MessageFrom::Updates {
                        folds_answer: false,
                    }),
                    from => from.clone(),
                };
                Some((text.clone(), from))
            }
            _ => None,
        });
        messages.collect()
    };
    let mut all = Vec::new();
    for (at, turn) in turns.iter().enumerate() {
        let is_cut_off = turn.error.as_deref() == Some(crate::projects::RESTARTED);
        let is_given_again = is_cut_off
            && at + 1 < turns.len()
            && !messages(at).is_empty()
            && messages(at) == messages(at + 1);
        if is_given_again {
            let did = of_turn(at).any(|i| matches!(i.body, ItemBody::ToolCall { .. }));
            assert!(!did && !turn.acted, "its agent had begun");
        } else {
            all.extend(messages(at));
        }
    }
    all
}

/// All that the coordinator's agent was told of its threads.
fn updates(core: &Core, lead: &ThreadId) -> String {
    let updates = delivered(core, lead).into_iter();
    let updates = updates.filter(|(_, from)| matches!(from, Some(MessageFrom::Updates { .. })));
    updates.map(|(text, _)| text).collect()
}

/// A daemon that lives through `kills`, one after the other. How many writes
/// the last one took.
async fn build(kills: &[usize]) -> usize {
    let machine = Machine::new(lead, hand);
    for kill in kills {
        let daemon = machine.start(Some(*kill));
        let opened = daemon.open(&machine.path("work")).await;
        if let Some((_, lead)) = &opened {
            daemon.write(lead, WISH).await;
        }
        // It may be through before so many writes.
        let is_through = || {
            opened
                .as_ref()
                .is_some_and(|(project, lead)| is_over(&daemon.core, &machine.log, project, lead))
        };
        let ends = async {
            while !daemon.life.is_over() && !is_through() {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        };
        if tokio::time::timeout(HUNG, ends).await.is_err() {
            let (project, lead) = opened.expect("a coordinator");
            let story = story(&daemon.core, &project, &lead, &machine.log);
            panic!("kills {kills:?}: it stands still before {kill}\n{story}");
        }
        daemon.life.ends_after(0);
    }
    let daemon = machine.start(None);
    let (project, lead) = daemon.open(&machine.path("work")).await.unwrap();
    daemon.write(&lead, WISH).await;
    let over = async {
        while !is_over(&daemon.core, &machine.log, &project, &lead) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let is_through = tokio::time::timeout(HUNG, over).await.is_ok();
    let story = || story(&daemon.core, &project, &lead, &machine.log);
    assert!(
        is_through,
        "kills {kills:?}: not everything was done\n{}",
        story()
    );

    let threads = threads_of(&daemon.core, &project);
    let mut titles: Vec<_> = threads.iter().map(|t| t.title.as_str()).collect();
    titles.sort_unstable();
    assert_eq!(
        titles,
        ["Build the floor", "Build the roof", "Build the walls"],
        "{kills:?}"
    );

    // Not held: `story` takes it too.
    let log = crate::lock(&machine.log).clone();
    let items = |id: &ThreadId| daemon.core.with_store(|s| s.items(id)).unwrap();
    let mut sent: HashMap<String, usize> = HashMap::new();
    let mut cards: HashMap<String, usize> = HashMap::new();
    for id in threads.iter().map(|t| &t.id).chain([&lead]) {
        for (text, _) in delivered(&daemon.core, id) {
            *sent.entry(text).or_default() += 1;
        }
        for item in items(id) {
            if let ItemBody::Card { words, .. } = item.body {
                *cards.entry(words).or_default() += 1;
            }
        }
    }
    for (text, sure) in &log.sent {
        let times = sent.get(text).copied().unwrap_or_default();
        assert!(
            times == 1 || !sure && times == 0,
            "{kills:?}: {times} times: {text}\n{}",
            story()
        );
    }
    let told = updates(&daemon.core, &lead);
    for (text, sure) in &log.reported {
        let shown: usize = cards
            .iter()
            .filter(|(words, _)| words.contains(text.as_str()))
            .map(|(_, n)| n)
            .sum();
        for times in [shown, told.matches(text.as_str()).count()] {
            assert!(
                times == 1 || !sure && times == 0,
                "{kills:?}: {times} times: {text}\n{}",
                story()
            );
        }
    }
    // Every thread's start stands there once.
    for part in PARTS {
        let shown = cards
            .iter()
            .filter(|(words, _)| words.contains(&format!("started with Codex: Build the {part}")));
        let times: usize = shown.map(|(_, n)| n).sum();
        assert_eq!(times, 1, "{kills:?}: {part}\n{}", story());
    }
    daemon.life.writes()
}

/// All chats, for whoever looks into a test that failed.
fn story(core: &Core, project: &ProjectId, lead: &ThreadId, log: &Mutex<Log>) -> String {
    use std::fmt::Write as _;
    let mut all = String::new();
    let threads = threads_of(core, project);
    for id in [lead].into_iter().chain(threads.iter().map(|t| &t.id)) {
        let (thread, turns, items, _) = thread_snapshot(core, id);
        let queue = core.with_store(|s| s.queue(id)).unwrap();
        let _ = writeln!(
            all,
            "== {} {:?}, {} waiting",
            thread.title,
            thread.status,
            queue.len()
        );
        for item in items {
            let turn = turns
                .iter()
                .position(|t| Some(&t.id) == item.turn_id.as_ref());
            let turn = turn.map(|at| (at, turns[at].status));
            let what = match item.body {
                ItemBody::UserMessage { text, from, .. } => format!("{from:?}: {text}"),
                ItemBody::AssistantMessage { text } => format!("said: {text}"),
                ItemBody::ToolCall { title, input, .. } => format!("did: {title} {input}"),
                ItemBody::Card { words, .. } => format!("card: {words}"),
                other => format!("{other:?}"),
            };
            let _ = writeln!(all, "{turn:?} {what}");
        }
    }
    let log = crate::lock(log);
    let _ = writeln!(all, "sent {:?}\nreported {:?}", log.sent, log.reported);
    all
}

/// Each daemon has a runtime of its own, as a program has.
fn alone<T: Send + 'static>(work: impl Future<Output = T> + Send + 'static) -> T {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let done = runtime.block_on(work);
    runtime.shutdown_background();
    done
}

/// Nobody connected: the person wrote once and went. The coordinator starts
/// three threads, hears from each, answers, and hears that they are done.
#[test]
fn a_coordinator_works_with_three_threads_and_nobody_there() {
    let writes = alone(build(&[]));
    println!("{writes} writes");
}

/// Runs `build` with each of `lives`, a few at a time, and says which failed.
fn try_all(lives: &[Vec<usize>]) {
    let failed: Vec<_> = std::thread::scope(|scope| {
        let some = (0..4).map(|nth| {
            scope.spawn(move || {
                let mine = lives.iter().skip(nth).step_by(4);
                let failed = mine.filter(|kills| {
                    let kills = (*kills).clone();
                    let run = std::thread::spawn(|| alone(async move { build(&kills).await }));
                    run.join().is_err()
                });
                failed.collect::<Vec<_>>()
            })
        });
        let some: Vec<_> = some.collect();
        some.into_iter().flat_map(|t| t.join().unwrap()).collect()
    });
    assert!(failed.is_empty(), "failed when killed after {failed:?}");
}

#[test]
fn nothing_is_lost_or_done_twice_wherever_the_daemon_is_killed() {
    let writes = alone(build(&[]));
    let lives: Vec<_> = (1..=writes).map(|kill| vec![kill]).collect();
    try_all(&lives);
}

/// And again soon after it was started again, up to four times in a row.
#[test]
fn nothing_is_lost_or_done_twice_when_it_is_killed_again_and_again() {
    let writes = alone(build(&[]));
    let first = (1..=writes).step_by(3);
    let lives: Vec<_> = first
        .zip((1..=40).cycle())
        .map(|(a, b)| match b % 4 {
            0 => vec![a, b / 8 + 1, 4],
            1 => vec![a, 5, b / 8 + 1, 3],
            _ => vec![a, b],
        })
        .collect();
    try_all(&lives);
}

/// One of them again: `AERE_KILLS=12,3 cargo test -p loft-core one_of_them -- --ignored`.
#[test]
#[ignore = "for looking into one that failed"]
fn one_of_them() {
    let kills = std::env::var("AERE_KILLS").unwrap_or_default();
    let kills: Vec<usize> = kills.split(',').flat_map(str::parse).collect();
    alone(async move { build(&kills).await });
}

// MARK: What a coordinator may do

/// Says that it is done, and does nothing.
fn rest(_: &Working, _: String) -> Doing<'_> {
    Box::pin(async { "Done.".to_owned() })
}

/// Is at it for ever.
fn toil(_: &Working, _: String) -> Doing<'_> {
    Box::pin(std::future::pending())
}

struct Lead {
    daemon: Daemon,
    /// Its folder goes with it.
    machine: Machine,
    project: ProjectId,
    chat: ThreadId,
    _key: crate::agent_role::SessionKey,
    agent: crate::AgentPass,
}

impl Lead {
    async fn new(hand: Script) -> Self {
        Self::with(rest, hand).await
    }

    async fn with(lead: Script, hand: Script) -> Self {
        Self::on(Machine::new(lead, hand)).await
    }

    async fn on(machine: Machine) -> Self {
        let daemon = machine.start(None);
        let (project, chat) = daemon.open(&machine.path("work")).await.unwrap();
        let (_key, agent) = crate::tests::agent_of(&daemon.core, &chat);
        Self {
            daemon,
            machine,
            project,
            chat,
            _key,
            agent,
        }
    }

    async fn call(&self, name: &str, arguments: Value) -> Answered {
        call(&self.daemon.core, &self.agent, name, arguments).await
    }

    async fn start(&self, title: &str) -> Answered {
        let start = json!({ "agent": HAND, "task": "look", "title": title, "pass_on": "none" });
        self.call("start_thread", start).await
    }

    async fn person_writes(&self, text: &str) {
        self.daemon.write(&self.chat, text).await;
    }

    /// What the cards in the coordinator's chat say.
    fn cards(&self) -> Vec<String> {
        let items = self.daemon.core.with_store(|s| s.items(&self.chat));
        let cards = items.unwrap().into_iter().filter_map(|i| match i.body {
            ItemBody::Card { words, .. } => Some(words),
            _ => None,
        });
        cards.collect()
    }

    async fn mode(&self, chat: &ThreadId, mode: PermissionMode) {
        let set = Request::SetPermissionMode {
            thread_id: chat.clone(),
            mode: Some(mode),
            id: None,
            agent: None,
        };
        self.daemon.core.handle(set).await.unwrap();
    }

    fn threads(&self) -> Vec<Thread> {
        threads_of(&self.daemon.core, &self.project)
    }
}

/// The agent never heard of a yes: the project asks for it again.
#[tokio::test]
async fn a_card_that_is_back_is_back_in_the_project() {
    use loft_protocol::{
        Event, HELD, RequestId, RequestKind, RequestStatus, RuntimeRequest, TurnId,
    };
    let it = Lead::new(rest).await;
    it.person_writes("Begin.").await;
    assert!(!it.start("one").await.is_error);
    let core = &it.daemon.core;
    let mut request = RuntimeRequest {
        id: RequestId::new(),
        thread_id: it.threads().remove(0).id,
        turn_id: None,
        item_id: None,
        kind: RequestKind::ToolApproval,
        title: "Shell: push".into(),
        detail: json!({ "tool": "Shell", "input": { "command": "push" }, HELD: { "a": 1 } }),
        options: vec![DecisionKind::AllowOnce, DecisionKind::Deny],
        status: RequestStatus::Open,
        decision: None,
        opened_at_ms: 1,
        reply: None,
    };
    let open = || {
        let cards = it.cards();
        let of_it = |card: &&String| card.contains("push") && !card.contains("Allowed");
        cards.iter().filter(of_it).count()
    };
    let opened = Event::RequestOpened {
        request: request.clone(),
    };
    core.commit(vec![opened]).unwrap();
    until("the card is open", || open() == 1).await;
    request.status = RequestStatus::Resolved;
    request.decision = Some(DecisionKind::AllowOnce);
    let allowed = Event::RequestUpdated {
        request: request.clone(),
    };
    core.commit(vec![allowed]).unwrap();
    until("the card is answered", || open() == 0).await;
    core.commit(crate::thread::held::cut_off(
        &TurnId::new(),
        vec![request],
        &[],
    ))
    .unwrap();
    until("the card is open", || open() == 1).await;
}

/// Aere's tools are allowed without asking, so through them a coordinator
/// gives no thread more than it has itself.
#[tokio::test]
async fn a_thread_never_gets_more_than_its_coordinator_has() {
    let lead = Lead::new(rest).await;
    lead.mode(&lead.chat, PermissionMode::ReadOnly).await;
    let started = lead.start("Look").await;
    assert!(!started.is_error, "{}", started.text);
    let child = lead.threads().remove(0);
    assert_eq!(child.permission_mode, Some(PermissionMode::ReadOnly));
    let go_on = |text: &str| lead.call("message_thread", json!({ "thread": "t1", "text": text }));
    let answer = go_on("go on").await;
    assert!(!answer.is_error, "{}", answer.text);
    // The person gave it more since: it isn't one to work through.
    lead.mode(&child.id, PermissionMode::Auto).await;
    assert!(go_on("and now write").await.is_error);
}

/// Windows that open a project's coordinator at once get the same one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_project_has_one_coordinator() {
    let machine = Machine::new(rest, rest);
    let daemon = machine.start(None);
    let path = machine.path("work").to_string_lossy().into_owned();
    let added = daemon
        .core
        .handle(Request::AddProject { path, name: None })
        .await;
    let Ok(Response::Project { project }) = added else {
        panic!("{added:?}")
    };
    let opening = daemon.core.projects.opening(&project.id).await;
    let mut opens = tokio::task::JoinSet::new();
    for _ in 0..8 {
        let (core, project) = (daemon.core.clone(), project.id.clone());
        opens.spawn(async move { coordinator_of(&core, &project, LEAD).await.id });
    }
    // While one looks for it and makes it, the others wait.
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!(opens.try_join_next().is_none());
    drop(opening);
    let opened = opens.join_all().await;
    assert!(opened.iter().all(|id| *id == opened[0]), "{opened:?}");
}

pub(crate) async fn until(what: &str, is: impl Fn() -> bool) {
    let wait = async {
        while !is() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let waited = tokio::time::timeout(HUNG, wait).await;
    waited.unwrap_or_else(|_| panic!("never: {what}"));
}

fn is_free(core: &Core, chat: &ThreadId) -> bool {
    let turns = core.with_store(|s| s.turns(chat)).unwrap();
    let status = core.load_thread(chat).unwrap().status;
    !turns.is_empty() && matches!(status, ThreadStatus::Idle | ThreadStatus::Error)
}

/// Asks the person, and reports what they said.
fn wonder(me: &Working, message: String) -> Doing<'_> {
    Box::pin(async move {
        if message.contains("look") {
            let ask = json!({ "question": "Which door?", "options": ["Oak", "Pine"] });
            let asked = me.call("ask_person", ask).await;
            assert!(!asked.is_error, "{}", asked.text);
        }
        "Done.".to_owned()
    })
}

/// A question for the person waits for them over a restart, and is answered
/// once, however often they press.
#[tokio::test]
async fn a_question_waits_for_the_person_and_is_answered_once() {
    let machine = Machine::new(rest, wonder);
    let daemon = machine.start(None);
    let (project, chat) = daemon.open(&machine.path("work")).await.unwrap();
    daemon.write(&chat, "Build a door.").await;
    let (_key, agent) = crate::tests::agent_of(&daemon.core, &chat);
    let start = json!({ "agent": HAND, "task": "look", "title": "Door", "pass_on": "none" });
    let started = call(&daemon.core, &agent, "start_thread", start).await;
    assert!(!started.is_error, "{}", started.text);
    let door = newest_thread(&daemon.core, &project).id;
    until("the thread asked and rests", || {
        let (_, _, _, requests) = thread_snapshot(&daemon.core, &door);
        !requests.is_empty() && is_free(&daemon.core, &door)
    })
    .await;
    daemon.life.ends_after(0);
    drop(daemon);

    let daemon = machine.start(None);
    let (_, _, _, requests) = thread_snapshot(&daemon.core, &door);
    let mut presses = tokio::task::JoinSet::new();
    let options = ["Oak", "Pine"];
    for picked in [0, 1, 0, 1] {
        let press = Request::PressCard {
            project_id: project.clone(),
            thread_id: door.clone(),
            request_id: requests[0].id.clone(),
            press: CardPress::Choices {
                picked: vec![picked],
            },
        };
        let core = daemon.core.clone();
        let received = machine.path("received");
        // One presses here, the other on a phone.
        presses.spawn(async move {
            let pressed = match picked {
                0 => core.handle(press).await,
                _ => core.handle_device(press, received.as_ref()).await,
            };
            (picked, pressed)
        });
    }
    let pressed = presses.join_all().await;
    let taken: Vec<_> = pressed.iter().filter(|(_, p)| p.is_ok()).collect();
    assert_eq!(taken.len(), 1, "{pressed:?}");
    let (taken, other) = (options[taken[0].0], options[1 - taken[0].0]);
    until("the thread worked on the answer", || {
        let turns = daemon.core.with_store(|s| s.turns(&door)).unwrap();
        turns.len() == 2 && is_free(&daemon.core, &door)
    })
    .await;
    let told = delivered(&daemon.core, &door);
    assert_eq!(told.len(), 2, "{told:?}");
    assert!(
        told[1].0.contains(taken) && !told[1].0.contains(other),
        "{taken}: {told:?}"
    );
}

/// A thread at work is only stopped when the person wrote what the
/// coordinator works on.
#[tokio::test]
async fn only_the_person_has_a_thread_stopped() {
    let stop = json!({ "thread": "t1", "stop": true });
    let lead = Lead::new(toil).await;
    assert!(!lead.start("Look").await.is_error);
    let child = lead.threads().remove(0);
    let is_at_work = |lead: &Lead, id: &ThreadId| {
        lead.daemon.core.load_thread(id).unwrap().status == ThreadStatus::Running
    };
    until("it works", || is_at_work(&lead, &child.id)).await;
    assert!(lead.call("resolve_thread", stop.clone()).await.is_error);
    assert!(is_at_work(&lead, &child.id));

    let lead = Lead::with(toil, toil).await;
    lead.person_writes("Stop the first one.").await;
    assert!(!lead.start("Look").await.is_error);
    let child = lead.threads().remove(0);
    until("both work", || {
        is_at_work(&lead, &child.id) && is_at_work(&lead, &lead.chat)
    })
    .await;
    let stopped = lead.call("resolve_thread", stop).await;
    assert!(!stopped.is_error, "{}", stopped.text);
    until("it is stopped", || is_free(&lead.daemon.core, &child.id)).await;
    assert!(lead.threads()[0].is_resolved());
}

/// Nor may a coordinator that works on what an agent wrote.
#[tokio::test]
async fn an_agents_word_isnt_enough_to_stop_a_thread() {
    let begins: Script = |_, message| {
        Box::pin(async move {
            if message != "Begin." {
                std::future::pending::<()>().await;
            }
            "Done.".to_owned()
        })
    };
    let lead = Lead::with(begins, toil).await;
    lead.person_writes("Begin.").await;
    until("it is read", || is_free(&lead.daemon.core, &lead.chat)).await;
    assert!(!lead.start("Look").await.is_error);
    let child = lead.threads().remove(0);
    until("it works", || !is_free(&lead.daemon.core, &child.id)).await;
    let (_key, agent) = crate::tests::agent_of(&lead.daemon.core, &child.id);
    let ask = json!({ "question": "Shall I stop?" });
    let asked = call(&lead.daemon.core, &agent, "ask_coordinator", ask).await;
    assert!(!asked.is_error, "{}", asked.text);
    until("both work", || !is_free(&lead.daemon.core, &lead.chat)).await;
    let stop = json!({ "thread": "t1", "stop": true });
    assert!(lead.call("resolve_thread", stop).await.is_error);
    assert!(!is_free(&lead.daemon.core, &child.id));
}

/// What the person wrote goes on in their own words, once to each thread.
/// A command of an agent's isn't sent on as one.
#[tokio::test]
async fn the_persons_words_are_passed_on() {
    let lead = Lead::new(rest).await;
    let words = "Paint it \u{1f3a8} red, please.";
    let pass_on = json!({ "agent": HAND, "title": "Paint", "pass_on": "latest" });
    assert!(lead.call("start_thread", pass_on.clone()).await.is_error);
    lead.person_writes(words).await;
    until("it is read", || is_free(&lead.daemon.core, &lead.chat)).await;
    let started = lead.call("start_thread", pass_on.clone()).await;
    assert!(!started.is_error, "{}", started.text);
    let told = delivered(&lead.daemon.core, &lead.threads()[0].id);
    assert!(told[0].0.contains(words), "{told:?}");
    let again = json!({ "thread": "t1", "text": "Here:", "pass_on": "latest" });
    assert!(lead.call("message_thread", again).await.is_error);

    lead.person_writes("/clear").await;
    until("it is read too", || {
        let told = delivered(&lead.daemon.core, &lead.chat);
        told.iter().any(|(text, _)| text == "/clear") && is_free(&lead.daemon.core, &lead.chat)
    })
    .await;
    assert!(lead.call("start_thread", pass_on).await.is_error);
}

/// What the coordinator and its threads say to each other is a line in the
/// chat of who said it, and the list of threads knows the last words.
#[tokio::test]
async fn what_goes_between_a_coordinator_and_its_threads_is_a_line() {
    // (What the first one says at its end comes after the second has begun.)
    let lead = Lead::new(rest_later).await;
    let core = &lead.daemon.core;
    lead.person_writes("Paint the shed, please.").await;
    until("it is read", || is_free(core, &lead.chat)).await;
    for title in ["Walls", "Door"] {
        let start = json!({ "agent": HAND, "title": title, "pass_on": "latest" });
        let started = lead.call("start_thread", start).await;
        assert!(!started.is_error, "{}", started.text);
    }
    let of = |number: u32| {
        let mut threads = lead.threads().into_iter();
        threads.find(|t| t.number() == Some(number)).unwrap()
    };
    let (walls, door) = (of(1).id, of(2).id);
    let also_in = |chat: &ThreadId| match &delivered(core, chat)[0].1 {
        Some(MessageFrom::Forwarded { also_in, .. }) => also_in.clone(),
        from => panic!("{from:?}"),
    };
    until("both have the message", || {
        is_free(core, &walls) && is_free(core, &door)
    })
    .await;
    assert_eq!((also_in(&walls), also_in(&door)), (vec![2], vec![1]));
    assert_eq!(of(1).glance.said.as_deref(), Some("Done."));

    let ask = json!({ "thread": "t1", "text": "How far?", "pass_on": "none" });
    let asked = lead.call("message_thread", ask).await;
    assert!(!asked.is_error, "{}", asked.text);
    let cards = lead.cards();
    assert!(
        cards
            .iter()
            .any(|c| c == "Wrote to t1 \u{b7} Walls: How far?"),
        "{cards:?}"
    );

    let (_key, agent) = crate::tests::agent_of(core, &walls);
    let report = json!({ "text": "All **red** now." });
    let reported = call(core, &agent, "report", report).await;
    assert!(!reported.is_error, "{}", reported.text);
    let said = || {
        let items = core.with_store(|s| s.items(&walls)).unwrap();
        let is_it = |i: &&loft_protocol::Item| matches!(&i.body, ItemBody::Card { card, .. } if card["kind"]["reportedBack"].is_object());
        items.iter().filter(is_it).count()
    };
    assert_eq!(said(), 1);
    let of_walls = of(1).glance.reported;
    assert_eq!(of_walls.as_deref(), Some("All **red** now."));

    let turns = core.with_store(|s| s.turns(&door)).unwrap();
    let began = turns.last().map(|turn| turn.started_at_ms);
    assert_eq!(of(2).glance.turn_began_ms, began);
    let ended = lead.call("resolve_thread", json!({ "thread": "t2" })).await;
    assert!(!ended.is_error, "{}", ended.text);
    assert_eq!(
        of(2).glance.resolved_by,
        Some(loft_protocol::ResolvedBy::Coordinator)
    );
    let again = Request::SetThreadResolved {
        thread_id: door,
        resolved: false,
    };
    core.handle(again).await.unwrap();
    assert_eq!(of(2).glance.resolved_by, None);
}

fn rest_later(_: &Working, _: String) -> Doing<'_> {
    Box::pin(async {
        tokio::time::sleep(Duration::from_millis(1_500)).await;
        "Done.".to_owned()
    })
}

/// Says that it is done, in the turn it does it in.
fn finish(me: &Working, _: String) -> Doing<'_> {
    Box::pin(async move {
        let done = json!({ "text": "All of it.", "done": true });
        let reported = me.call("report", done).await;
        assert!(!reported.is_error, "{}", reported.text);
        "Done.".to_owned()
    })
}

#[tokio::test]
async fn who_resolved_a_thread_is_kept() {
    let lead = Lead::new(finish).await;
    assert!(!lead.start("Look").await.is_error);
    let thread = || lead.threads().remove(0);
    until("it is resolved", || thread().is_resolved()).await;
    let itself = Some(loft_protocol::ResolvedBy::Itself);
    assert_eq!(thread().glance.resolved_by, itself);
    for resolved in [false, true] {
        let thread_id = thread().id;
        let resolves = Request::SetThreadResolved {
            thread_id,
            resolved,
        };
        lead.daemon.core.handle(resolves).await.unwrap();
    }
    assert!(thread().is_resolved() && thread().glance.resolved_by.is_none());
}

/// A message that still waits in line says who else has it, too.
#[tokio::test]
async fn threads_at_work_hear_who_else_has_the_message() {
    let lead = Lead::new(toil).await;
    let core = &lead.daemon.core;
    for title in ["Walls", "Door"] {
        assert!(!lead.start(title).await.is_error);
    }
    lead.person_writes("Red, please.").await;
    until("it is read", || is_free(core, &lead.chat)).await;
    for number in ["t1", "t2"] {
        let on = json!({ "thread": number, "text": "", "pass_on": "latest" });
        let sent = lead.call("message_thread", on).await;
        assert!(!sent.is_error, "{}", sent.text);
    }
    let cards = lead.cards();
    let card = "Forwarded your message to t2 \u{b7} Door";
    assert!(cards.iter().any(|c| c == card), "{cards:?}");
    let also_in = |number: u32| {
        let mut threads = lead.threads().into_iter();
        let chat = threads.find(|t| t.number() == Some(number)).unwrap().id;
        let (_, _, items, _) = thread_snapshot(core, &chat);
        let sent = items.into_iter().filter_map(|item| match item.body {
            ItemBody::UserMessage { from, .. } => from,
            _ => None,
        });
        let waits = core.with_store(|s| s.queue(&chat)).unwrap();
        let all = sent.chain(waits.into_iter().filter_map(|m| m.from));
        let also = all.filter_map(|from| match from {
            MessageFrom::Forwarded { also_in, .. } => Some(also_in),
            _ => None,
        });
        also.collect::<Vec<_>>()
    };
    assert_eq!((also_in(1), also_in(2)), (vec![vec![2]], vec![vec![1]]));
}

/// A thread from before they were kept gets its last words from its chat.
#[tokio::test]
async fn last_words_are_looked_up_once() {
    let lead = Lead::new(rest).await;
    let core = &lead.daemon.core;
    assert!(!lead.start("Look").await.is_error);
    let id = lead.threads().remove(0).id;
    until("it rests", || is_free(core, &id)).await;
    core.stop_thread_actor(&id).await.unwrap();
    let mut thread = core.load_thread(&id).unwrap();
    thread.glance = loft_protocol::Glance::default();
    core.commit(vec![loft_protocol::Event::ThreadUpdated { thread }])
        .unwrap();
    core.recall_last_words().await;
    let said = core.load_thread(&id).unwrap().glance.said;
    assert_eq!(said.as_deref(), Some("Done."));
}

/// An agent says "t1" where Aere Agents' own tools want an id.
#[tokio::test]
async fn a_diff_is_asked_for_by_number() {
    let lead = Lead::new(rest).await;
    assert!(!lead.start("Look").await.is_error);
    let id = lead.threads().remove(0).id;
    let diff = |of: &str| {
        let request = Request::GetDiff {
            thread_id: ThreadId(of.to_owned()),
            scope: DiffScope::WorkingTree,
            from: Some(lead.chat.clone()),
        };
        lead.daemon.core.handle_agent(request, &lead.agent)
    };
    assert_eq!(diff("t1").await, diff(&id.0).await);
    assert!(diff("t2").await.is_err());
}

/// Nothing of a thread that the person deleted stays in the coordinator's
/// chat.
#[tokio::test]
async fn the_cards_of_a_deleted_thread_go() {
    let lead = Lead::new(rest).await;
    lead.person_writes("Begin.").await;
    assert!(!lead.start("The secret shed").await.is_error);
    let shed = lead.threads().remove(0).id;
    let says = || lead.cards().iter().any(|words| words.contains("shed"));
    until("both cards", || {
        lead.cards().iter().filter(|w| w.contains("shed")).count() == 2
    })
    .await;
    let delete = Request::DeleteThread { thread_id: shed };
    lead.daemon.core.handle(delete).await.unwrap();
    until("they are gone", || !says()).await;
}
