// Changed for Aere Agents.
//! An engine that keeps its chats in memory, and remembers what it was asked.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard};

use futures::FutureExt as _;
use futures::future::BoxFuture;
use futures::stream::{self, BoxStream, StreamExt as _};
use loft_protocol::*;
use serde_json::json;

use crate::engine::{Change, Engine, Made, NewChat};

pub const CHAT: &str = "ab12cd34-0000-4000-8000-000000000001";
pub const PROJECT: &str = "ab12cd34-0000-4000-8000-000000000002";
pub const PLAIN: &str = "ab12cd34-0000-4000-8000-000000000008";
pub const COORDINATOR: &str = "ab12cd34-0000-4000-8000-000000000003";
pub const CHATS: &str = "ab12cd34-0000-4000-8000-0000000000cc";

#[derive(Default)]
pub struct Fake(Mutex<State>);

#[derive(Default)]
pub struct State {
    seq: u64,
    pub projects: Vec<Project>,
    pub threads: Vec<Thread>,
    pub turns: Vec<Turn>,
    pub items: Vec<Item>,
    pub requests: Vec<RuntimeRequest>,
    pub queues: Vec<(ThreadId, Vec<QueuedMessage>)>,
    pub asked: Vec<Request>,
    pub changes: VecDeque<Change>,
    /// `None`: it asks first.
    pub usual_mode: Option<Option<PermissionMode>>,
    /// None is installed.
    pub has_no_agents: bool,
    /// Messages wait behind others.
    pub is_queueing: bool,
    /// Happens between the look at the projects and the one at the open questions.
    pub meanwhile: Vec<Event>,
    /// The next request with this in its `{:?}` is refused.
    pub refuses: Option<(&'static str, ErrorBody)>,
}

pub fn thread(id: &str, project: &str) -> Thread {
    let thread = json!({
        "id": id, "project_id": project, "title": "New grid", "harness": "claude", "cwd": "/nowhere",
        "model": null, "permission_mode": "auto", "native_session_id": null, "status": "idle",
        "created_at_ms": 1_000, "updated_at_ms": 1_000, "started_at_ms": 1_000,
    });
    serde_json::from_value(thread).expect("a thread")
}

pub fn coordinator(project: &str) -> Thread {
    let role = Some(ThreadRole::Coordinator);
    let title = "Coordinator".into();
    Thread {
        role,
        title,
        ..thread(COORDINATOR, project)
    }
}

/// "t3", as the project's agents call it.
pub fn numbered(mut thread: Thread, resolved: bool) -> Thread {
    thread.role = Some(ThreadRole::Thread {
        number: 3,
        started_by: StartedBy::Person,
        resolved,
    });
    thread
}

pub fn project(id: &str, name: &str, path: &str) -> Project {
    let project = json!({ "id": id, "name": name, "root_path": path, "created_at_ms": 1 });
    serde_json::from_value(project).expect("a project")
}

pub fn item(id: &str, ordinal: u64, status: ItemStatus, body: ItemBody) -> Item {
    Item {
        id: ItemId(id.into()),
        thread_id: ThreadId(CHAT.into()),
        turn_id: None,
        ordinal,
        status,
        body,
        updated_at_ms: 5_000,
        parent_id: None,
        started_at_ms: Some(1_000),
    }
}

pub fn turn(ordinal: u32, status: TurnStatus) -> Turn {
    let turn = json!({
        "id": format!("turn-{ordinal}"), "thread_id": CHAT, "ordinal": ordinal, "status": status,
        "started_at_ms": 978_307_200_000_i64 + 7, "ended_at_ms": null, "usage": null, "error": null,
    });
    serde_json::from_value(turn).expect("a turn")
}

pub fn request(id: &str, kind: RequestKind, detail: serde_json::Value) -> RuntimeRequest {
    use DecisionKind::*;
    RuntimeRequest {
        id: RequestId(id.into()),
        thread_id: ThreadId(CHAT.into()),
        turn_id: None,
        item_id: None,
        kind,
        title: "Shell: git push".into(),
        detail,
        options: vec![AllowOnce, AllowSession, Deny, DenyAndStop],
        status: RequestStatus::Open,
        decision: None,
        opened_at_ms: 1,
        reply: None,
    }
}

impl Fake {
    /// A project with a chat in it, and one chat outside.
    pub fn new(home: &std::path::Path) -> Arc<Self> {
        let app = home.join("code/app");
        let fake = Self::default();
        {
            let mut state = fake.state();
            let app = app.to_str().expect("text");
            state.projects = vec![project(PROJECT, "App", app), project(CHATS, "Chats", "/c")];
            state.threads = vec![thread(CHAT, PROJECT), thread(PLAIN, CHATS)];
        }
        Arc::new(fake)
    }

    pub fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().expect("no test broke while it held this")
    }

    pub fn happen(&self, event: Event) {
        self.state().happen(event);
    }

    /// What it was asked since the last time, without what only looks.
    pub fn told(&self) -> Vec<Request> {
        let asked = std::mem::take(&mut self.state().asked);
        let looks = |request: &Request| {
            matches!(
                request,
                Request::ProbeHarness { .. }
                    | Request::ListModels { .. }
                    | Request::ListCommands { .. }
                    | Request::PlanLimits { .. }
            )
        };
        asked.into_iter().filter(|one| !looks(one)).collect()
    }
}

impl State {
    /// As the engine does it: kept first, then told.
    pub fn happen(&mut self, event: Event) {
        self.seq += 1;
        match &event {
            Event::ThreadCreated { thread } => self.threads.push(thread.clone()),
            Event::ThreadUpdated { thread } => {
                let mut threads = self.threads.iter_mut();
                if let Some(one) = threads.find(|one| one.id == thread.id) {
                    *one = thread.clone();
                }
            }
            Event::ThreadDeleted { thread_id } => self.threads.retain(|it| it.id != *thread_id),
            Event::ProjectAdded { project } => self.projects.push(project.clone()),
            Event::ItemUpserted { item } => {
                self.items.retain(|one| one.id != item.id);
                self.items.push(item.clone());
            }
            Event::TurnStarted { turn } | Event::TurnUpdated { turn } => {
                self.turns.retain(|one| one.id != turn.id);
                self.turns.push(turn.clone());
            }
            Event::RequestOpened { request } => self.requests.push(request.clone()),
            Event::RequestUpdated { request } => self.requests.retain(|it| it.id != request.id),
            _ => {}
        }
        let envelope = EventEnvelope {
            seq: self.seq,
            at_ms: 1,
            event,
        };
        self.changes.push_back(Change::Event(Arc::new(envelope)));
    }

    fn go_on_meanwhile(&mut self) {
        for event in std::mem::take(&mut self.meanwhile) {
            self.happen(event);
        }
    }

    fn answer(&mut self, request: Request) -> Result<Response, ErrorBody> {
        self.asked.push(request.clone());
        let is = |(part, _): &mut (&str, _)| format!("{request:?}").contains(*part);
        if let Some((_, error)) = self.refuses.take_if(is) {
            return Err(error);
        }
        Ok(match request {
            Request::ProbeHarness { harness } => Response::HarnessStatus {
                status: HarnessStatus {
                    installed: harness.as_str() != "opencode" && !self.has_no_agents,
                    path: None,
                    version: None,
                    error: None,
                    update: None,
                    auth: None,
                    is_ours: false,
                    can_be_set_up: false,
                },
            },
            Request::ListModels { .. } => {
                let models = json!([
                    { "id": "sonnet", "display_name": "Sonnet", "is_default": true, "efforts": ["low", "high"] },
                    { "id": "opus", "display_name": "Opus", "resolved_id": "claude-opus-5-6" },
                ]);
                let models = serde_json::from_value(models).expect("models");
                let modes = json!([
                    { "id": "plan", "name": "Plan", "level": "read-only" },
                    { "id": "default", "name": "Manual", "level": "ask-all" },
                    { "id": "auto", "name": "Auto", "level": "auto" },
                    { "id": "build", "name": "Build", "level": "ask-all", "at_least": true },
                    { "id": "mine", "name": "Mine" },
                    { "name": "Bypass", "level": "full-access" },
                ]);
                let modes = serde_json::from_value(modes).expect("modes");
                Response::Models { models, modes }
            }
            Request::ListCommands { .. } => Response::Commands {
                commands: vec![SlashCommandInfo {
                    name: "review".into(),
                    description: "Look at\nthe changes".into(),
                    ..Default::default()
                }],
            },
            Request::PlanLimits { .. } => Response::AgentInfo {
                info: json!({ "subscription_type": "max", "rate_limits": { "limits": [
                    { "group": "session", "percent": 40.0, "resets_at": "2026-12-27T12:00:05Z" },
                ] }, "days": [{ "date": "2026-12-25", "tokens": 7 }] }),
            },
            Request::Enqueue { .. } if self.is_queueing => Response::Ok,
            Request::Enqueue {
                thread_id, text, ..
            } => {
                let ordinal = self.items.len() as u64 + 1;
                let attachments = Vec::new();
                let body = ItemBody::UserMessage {
                    text,
                    attachments,
                    from: None,
                };
                let mut item = item(
                    &format!("item-{ordinal}"),
                    ordinal,
                    ItemStatus::Completed,
                    body,
                );
                item.thread_id = thread_id;
                self.happen(Event::ItemUpserted { item });
                // A turn that began.
                Response::Pong
            }
            Request::OpenCoordinator {
                project_id,
                harness,
            } => {
                let is_it = |it: &&Thread| it.is_coordinator() && it.project_id == project_id;
                if let Some(thread) = self.threads.iter().find(is_it).cloned() {
                    return Ok(Response::Thread { thread });
                }
                let mut made = coordinator(project_id.as_str());
                made.started_at_ms = None;
                made.permission_mode = self.usual_mode.unwrap_or(Some(PermissionMode::AskAll));
                made.harness = harness;
                let thread = made.clone();
                self.happen(Event::ThreadCreated { thread });
                Response::Thread { thread: made }
            }
            Request::DeleteThread { thread_id } => {
                self.happen(Event::ThreadDeleted { thread_id });
                Response::Ok
            }
            _ => Response::Ok,
        })
    }

    fn look(&self, topic: Topic) -> Result<Snapshot, ErrorBody> {
        let gone = || ErrorBody::new(ErrorCode::NotFound, "not found");
        match topic {
            Topic::Workspace => Ok(Snapshot::Workspace {
                seq: self.seq,
                projects: self.projects.clone(),
                threads: self.threads.clone(),
                automations: Vec::new(),
            }),
            Topic::Thread(id) => {
                let thread = self.threads.iter().find(|thread| thread.id == id);
                let queue = self.queues.iter().find(|(of, _)| *of == id);
                let items = self.items.iter().filter(|item| item.thread_id == id);
                let turns = self.turns.iter().filter(|turn| turn.thread_id == id);
                let requests = self.requests.iter().filter(|one| one.thread_id == id);
                Ok(Snapshot::Thread {
                    seq: self.seq,
                    thread: thread.ok_or_else(gone)?.clone(),
                    turns: turns.cloned().collect(),
                    items: items.cloned().collect(),
                    requests: requests.cloned().collect(),
                    queue: queue.map(|(_, queue)| queue.clone()).unwrap_or_default(),
                    older: false,
                    outline: Vec::new(),
                })
            }
            _ => Err(gone()),
        }
    }
}

impl Engine for Fake {
    fn ask(&self, request: Request) -> BoxFuture<'_, Result<Response, ErrorBody>> {
        async { self.state().answer(request) }.boxed()
    }

    fn new_chat(&self, new: NewChat) -> BoxFuture<'_, Result<Made<Thread>, ErrorBody>> {
        async move {
            let mut state = self.state();
            if let Some(thread) = state.threads.iter().find(|thread| thread.id == new.id) {
                return Ok(Made::There(thread.clone()));
            }
            let project = new.project.map_or(CHATS.into(), |project| project.0);
            let mut made = thread(new.id.as_str(), &project);
            made.harness = new.agent;
            let thread = made.clone();
            state.happen(Event::ThreadCreated { thread });
            Ok(Made::New(made))
        }
        .boxed()
    }

    fn new_project(
        &self,
        id: ProjectId,
        path: String,
        name: Option<String>,
    ) -> BoxFuture<'_, Result<Made<Project>, ErrorBody>> {
        async move {
            let made = project(id.as_str(), name.as_deref().unwrap_or("?"), &path);
            let project = made.clone();
            self.happen(Event::ProjectAdded { project });
            Ok(Made::New(made))
        }
        .boxed()
    }

    fn look(&self, topic: Topic) -> BoxFuture<'_, Result<Snapshot, ErrorBody>> {
        async {
            let mut state = self.state();
            let is_all = topic == Topic::Workspace;
            let snapshot = state.look(topic);
            if is_all {
                state.go_on_meanwhile();
            }
            snapshot
        }
        .boxed()
    }

    fn open_requests(&self) -> BoxFuture<'_, Result<Vec<RuntimeRequest>, ErrorBody>> {
        async {
            let mut state = self.state();
            let open = state.requests.clone();
            state.go_on_meanwhile();
            Ok(open)
        }
        .boxed()
    }

    fn follow(&self) -> BoxStream<'static, Change> {
        stream::pending().boxed()
    }

    fn agents(&self) -> Vec<HarnessId> {
        ["claude", "codex", "opencode"]
            .map(|kind| HarnessId(kind.into()))
            .into()
    }

    fn usual_mode(&self, _: &HarnessId) -> Option<PermissionMode> {
        let usual = self.state().usual_mode;
        usual.unwrap_or(Some(PermissionMode::AskAll))
    }

    fn is_chats(&self, project: &Project) -> bool {
        project.id.as_str() == CHATS
    }
}
