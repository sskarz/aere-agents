// Changed for Aere Agents.
//! An engine that keeps its chats in memory, and remembers what it was asked.

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use aere_wire::{
    BytesProblem, DesignComment, Id, SignIn, SignInAsk, SignInOffer, SmallPicture, WorkHere,
    WorkOpening,
};
use futures::FutureExt as _;
use futures::future::BoxFuture;
use futures::stream::{self, BoxStream, StreamExt as _};
use loft_protocol::agent_rows::RowChange;
use loft_protocol::project_kit::{Setup, SetupChange};
use loft_protocol::project_models::Seat;
use loft_protocol::*;
use serde_json::json;

use uuid::Uuid;

use crate::engine::{
    Beginning, Change, Engine, Made, MadeThing, MadeVersion, NewChat, NewKey, NewProject, NewShell,
    NotKept, Read, ServedFile, Shell, ShellChange, Shells, Usual, UsualChange,
};

use crate::pipe::Line;

pub const CHAT: &str = "ab12cd34-0000-4000-8000-000000000001";
pub const PROJECT: &str = "ab12cd34-0000-4000-8000-000000000002";
pub const PLAIN: &str = "ab12cd34-0000-4000-8000-000000000008";
pub const COORDINATOR: &str = "ab12cd34-0000-4000-8000-000000000003";
pub const CHATS: &str = "ab12cd34-0000-4000-8000-0000000000cc";

#[derive(Default)]
pub struct Fake(Mutex<State>, Arc<FakeShells>);

/// Terminals without a shell: what one writes is what a test says ([`FakeShells::write`]).
#[derive(Default)]
pub struct FakeShells(Mutex<ShellState>);

#[derive(Default)]
pub struct ShellState {
    /// None is listed: the one that is asked for isn't there yet.
    pub is_unlisted: bool,
    pub shells: Vec<FakeShell>,
    pub changes: VecDeque<Change>,
    /// What it was asked to do, in order.
    pub did: Vec<String>,
    /// Why the next one isn't opened.
    pub refuses: Option<BytesProblem>,
    /// The next one opens once this comes.
    pub is_held_up: Option<tokio::sync::oneshot::Receiver<()>>,
    /// Of each thing that was typed, whether its device may use none any more.
    pub typed_over: Vec<Arc<AtomicBool>>,
}

pub struct FakeShell {
    pub shell: Shell,
    pub owner: Option<String>,
    pub wrote: Vec<u8>,
    /// What came before this is gone.
    pub start: usize,
    pub is_over: bool,
}

pub fn shell(id: Id) -> Shell {
    Shell {
        id,
        name: "zsh".into(),
        is_busy: false,
        folder: "~/code/app".into(),
        chat: Some(ThreadId(CHAT.into())),
        project: None,
        began_ms: 1_500,
        size: (80, 24),
        is_used_here: false,
    }
}

impl FakeShells {
    pub fn state(&self) -> MutexGuard<'_, ShellState> {
        self.0.lock().expect("no test broke while it held this")
    }

    /// One that the person at this machine opened.
    pub fn is_there(&self, shell: Shell) {
        let mut state = self.state();
        state.add(shell, None);
        state.changes.push_back(Change::Shells);
    }

    pub fn write(&self, id: Id, bytes: &[u8]) {
        let mut state = self.state();
        if let Some(one) = state.find(id) {
            one.wrote.extend_from_slice(bytes);
        }
        let wrote = Change::Shell(id, ShellChange::Wrote);
        state.changes.push_back(wrote);
    }

    /// The person at this machine goes into it, in a window of this size.
    pub fn use_here(&self, id: Id, size: (u16, u16)) {
        let mut state = self.state();
        if let Some(one) = state.find(id) {
            (one.shell.is_used_here, one.shell.size) = (true, size);
        }
        let here = Change::Shell(id, ShellChange::UsedHere(size));
        state.changes.push_back(here);
    }

    pub fn end(&self, id: Id, code: i32) {
        let mut state = self.state();
        if let Some(one) = state.find(id) {
            one.is_over = true;
        }
        let ended = Change::Shell(id, ShellChange::Ended(Some(code)));
        state.changes.extend([ended, Change::Shells]);
    }

    /// How much of what was typed isn't called off.
    pub fn typed_that_counts(&self) -> usize {
        let state = self.state();
        let typed = state.typed_over.iter();
        typed.filter(|over| !over.load(Ordering::SeqCst)).count()
    }

    pub fn all_ids(&self) -> Vec<Id> {
        self.all().into_iter().map(|one| one.id).collect()
    }

    pub fn did(&self) -> Vec<String> {
        std::mem::take(&mut self.state().did)
    }
}

pub fn missed() -> Change {
    Change::Missed
}

impl ShellState {
    pub fn find(&mut self, id: Id) -> Option<&mut FakeShell> {
        self.shells.iter_mut().find(|one| one.shell.id == id)
    }

    fn add(&mut self, shell: Shell, owner: Option<String>) {
        self.shells.push(FakeShell {
            shell,
            owner,
            wrote: Vec::new(),
            start: 0,
            is_over: false,
        });
    }

    fn close(&mut self, which: impl Fn(&FakeShell) -> bool) {
        let closed = self.shells.extract_if(.., |one| which(one));
        let closed: Vec<_> = closed.map(|one| one.shell.id).collect();
        for id in closed {
            self.did.push("close".into());
            let ended = Change::Shell(id, ShellChange::Ended(None));
            self.changes.extend([Change::Shells, ended]);
        }
    }
}

impl Shells for FakeShells {
    fn all(&self) -> Vec<Shell> {
        let state = self.state();
        let runs = state.shells.iter().filter(|one| !one.is_over);
        let runs = runs.filter(|_| !state.is_unlisted);
        runs.map(|one| one.shell.clone()).collect()
    }

    fn open(&self, new: NewShell) -> BoxFuture<'static, Result<(), BytesProblem>> {
        let mut state = self.state();
        state
            .did
            .push(format!("open {}x{}", new.size.0, new.size.1));
        if let Some(why) = state.refuses.take() {
            return async move { Err(why) }.boxed();
        }
        let more = Shell {
            chat: new.chat,
            project: new.project,
            size: new.size,
            ..shell(new.id)
        };
        state.add(more, Some(new.owner));
        state.changes.push_back(Change::Shells);
        let held_up = state.is_held_up.take();
        async move {
            if let Some(held_up) = held_up {
                held_up.await.expect("it goes on");
            }
            Ok(())
        }
        .boxed()
    }

    fn beginning(&self, id: Id, have: Option<u64>) -> Option<Beginning> {
        let mut state = self.state();
        let one = state.find(id)?;
        let (start, end) = (one.start as u64, one.wrote.len() as u64);
        let have = have.filter(|have| *have > 0);
        let place = have.filter(|have| (start..=end).contains(have));
        Some(Beginning {
            place: place.unwrap_or(start),
            modes: if place.is_none() && start > 0 {
                "\u{1B}[?1049h"
            } else {
                ""
            }
            .into(),
            end,
            is_cut: place.is_none() && start > 0,
        })
    }

    fn read(&self, id: Id, from: u64, most: usize) -> Read {
        let mut state = self.state();
        let Some(one) = state.find(id) else {
            return Read::Gone;
        };
        let from = usize::try_from(from).expect("a small number");
        if from < one.start {
            return Read::Behind;
        }
        let rest = &one.wrote[from..];
        Read::Bytes(rest[..rest.len().min(most)].to_vec())
    }

    fn type_in(&self, _: Id, bytes: Vec<u8>, is_over: Arc<AtomicBool>) -> BoxFuture<'static, ()> {
        self.state().typed_over.push(is_over);
        let mut state = self.state();
        let typed = String::from_utf8_lossy(&bytes).into_owned();
        state.did.push(format!("type {typed}"));
        async {}.boxed()
    }

    fn use_at(&self, id: Id, size: (u16, u16)) {
        let mut state = self.state();
        state.did.push(format!("use {}x{}", size.0, size.1));
        if let Some(one) = state.find(id) {
            one.shell.size = size;
            one.shell.is_used_here = false;
        }
    }

    fn is_used_here(&self, id: Id) -> bool {
        let mut state = self.state();
        state.find(id).is_some_and(|one| one.shell.is_used_here)
    }

    fn leave(&self, _: Id) {
        self.state().did.push("leave".into());
    }

    fn redraw(&self, _: Id) {
        self.state().did.push("redraw".into());
    }

    fn close(&self, id: Id) {
        self.state().close(|one| one.shell.id == id);
    }

    fn close_all_of(&self, device: Option<&str>) {
        self.state().close(|one| match device {
            Some(device) => one.owner.as_deref() == Some(device),
            None => one.owner.is_some(),
        });
    }
}

type Files = Vec<(&'static str, Vec<u8>)>;

#[derive(Default)]
pub struct State {
    seq: u64,
    pub screen: Option<Arc<dyn crate::engine::Screen>>,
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
    pub usual_model: Option<String>,
    pub usual_effort: Option<String>,
    pub answers_projects: bool,
    pub keys: Vec<ServiceKey>,
    /// What came of trying the next key.
    pub key_trouble: Option<NotKept>,
    /// How Codex says it is signed in.
    pub codex: Option<AccountState>,
    /// How often it was asked that.
    pub asked_codex: usize,
    pub is_claude_signed_out: bool,
    pub sign_ins: Vec<SignInOffer>,
    /// By the phone that began it.
    pub signing_in: Vec<(String, SignIn)>,
    /// Why the next one isn't begun, or goes on.
    pub cant_sign_in: Option<String>,
    /// What phones did about them.
    pub signed_in: Vec<(Id, SignInAsk)>,
    pub looks_at_sign_ins: usize,
    pub forgot: Vec<String>,
    /// Of the project.
    pub instructions: String,
    /// How each project is set up, but for the instructions.
    pub setup: Setup,
    /// What other machines are told of work here.
    pub work: Option<WorkHere>,
    /// The `ssh`s that came here, with their keys: a test is the `sshd` of each.
    pub works: Vec<(String, tokio::io::DuplexStream)>,
    /// Why the next one gets none.
    pub refuses_work: Option<BytesProblem>,
    /// What the agents have, and what was asked for of it.
    pub agents: Vec<AgentHas>,
    pub agent_reads: Vec<(HarnessId, AgentRead)>,
    /// How each change of theirs ends; the first is the next one's. When there is none it is done.
    pub agent_answers: VecDeque<Result<Option<String>, ErrorBody>>,
    /// Of each change, whether its phone was taken out.
    pub changes_over: Vec<Arc<AtomicBool>>,
    pub small_pictures: Vec<(String, SmallPicture)>,
    pub asked_pictures: Vec<(Option<ProjectId>, String)>,
    pub agents_may: AgentsMay,
    /// What a change that is put back still needs.
    pub left: Option<String>,
    pub agents_changes: Vec<MadeChange>,
    /// The list of them can't be read.
    pub has_damaged_changes: bool,
    /// What it did that isn't a request.
    pub did: Vec<String>,
    /// Gets to work once another chat got its message.
    pub works_after: Option<ThreadId>,
    /// One that the settings here say nothing of.
    pub by_hand: Option<HarnessId>,
    /// It is usually not installed.
    pub has_opencode: bool,
    /// None is installed.
    pub has_no_agents: bool,
    /// Models of a company of their own, and what pays for them.
    pub more_models: Vec<ModelInfo>,
    /// Chats that something else pays for.
    pub pays: BTreeMap<ThreadId, Option<Pay>>,
    /// Messages wait behind others.
    pub is_queueing: bool,
    /// Happens between the look at the projects and the one at the open questions.
    pub meanwhile: Vec<Event>,
    /// The next request with this in its `{:?}` is refused.
    pub refuses: Option<(&'static str, ErrorBody)>,
    /// The next message waits for this.
    pub is_held_up: Option<tokio::sync::oneshot::Receiver<()>>,
    /// How many of the next looks at the projects fail.
    pub cant_look: usize,
    /// And at one chat too.
    pub cant_look_at_chats: bool,
    pub forgets: bool,
    /// The settings can't be written.
    pub cant_set: bool,
    /// What an artifact is can't be read, but its files can.
    pub cant_say_what: bool,
    pub notes: Vec<FakeNote>,
    /// Someone else writes this into the first note just before the next one is saved.
    pub overtaken_by: Option<&'static str>,
    /// The project, what it is, and the bytes of its files: every version has the same.
    pub made: Vec<(Uuid, MadeThing, Files)>,
    /// The files that were read from the store.
    pub served: Vec<String>,
}

#[derive(Clone)]
pub struct FakeNote {
    pub project: &'static str,
    pub info: NoteInfo,
    pub body: String,
    pub is_gone: bool,
}

/// Some systems don't tell `A.md` from `a.md`.
fn is_called(note: &FakeNote, file: &str) -> bool {
    note.info.file.eq_ignore_ascii_case(file)
}

pub fn note(project: &'static str, file: &str, body: &str) -> FakeNote {
    let info = NoteInfo {
        file: file.into(),
        name: file.trim_end_matches(".md").into(),
        description: body.lines().next().unwrap_or_default().into(),
        is_rule: false,
        bytes: body.len() as u64,
        by: Some("t3 (Codex)".into()),
        at_ms: Some(2_500),
    };
    FakeNote {
        project,
        info,
        body: body.into(),
        is_gone: false,
    }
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
    let folder = json!({ "path": path, "is_git": false, "own_copy": false });
    let project = json!({ "id": id, "name": name, "root_path": path, "created_at_ms": 1, "folders": [folder] });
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

    pub fn terminals(&self) -> &FakeShells {
        &self.1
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
                    | Request::ListNotes { .. }
                    | Request::ReadNote { .. }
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
            Event::ThreadDeleted { thread_id } | Event::ThreadAside { thread_id } => {
                self.threads.retain(|it| it.id != *thread_id);
            }
            Event::ThreadBack { thread } => self.threads.push(thread.clone()),
            Event::ProjectAside { project_id } => {
                self.projects.retain(|it| it.id != *project_id);
                self.threads.retain(|it| it.project_id != *project_id);
            }
            Event::ProjectBack { project } => self.projects.push(project.clone()),
            Event::ProjectAdded { project } => self.projects.push(project.clone()),
            Event::ProjectUpdated { project } => {
                let mut projects = self.projects.iter_mut();
                if let Some(one) = projects.find(|one| one.id == project.id) {
                    *one = project.clone();
                }
            }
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
                    installed: (harness.as_str() != "opencode" || self.has_opencode)
                        && !self.has_no_agents,
                    path: None,
                    version: None,
                    error: None,
                    update: None,
                    auth: (harness.as_str() == "claude").then(|| HarnessAuth {
                        signed_in: !self.is_claude_signed_out,
                        ..HarnessAuth::default()
                    }),
                    is_ours: false,
                    can_be_set_up: false,
                },
            },
            Request::ListModels { .. } => {
                let models = json!([
                    { "id": "sonnet", "display_name": "Sonnet", "is_default": true, "efforts": ["low", "high"] },
                    { "id": "opus", "display_name": "Opus", "resolved_id": "claude-opus-5-6" },
                ]);
                let mut models: Vec<ModelInfo> = serde_json::from_value(models).expect("models");
                models.splice(1..1, self.more_models.clone());
                let modes = json!([
                    { "id": "plan", "name": "Plan", "level": "read-only" },
                    { "id": "default", "name": "Manual", "level": "ask-all" },
                    { "id": "auto", "name": "Auto", "level": "auto" },
                    { "id": "build", "name": "Build", "level": "ask-all", "at_least": true },
                    { "id": "mine", "name": "Mine" },
                    { "name": "Bypass", "level": "full-access" },
                ]);
                let modes = serde_json::from_value(modes).expect("modes");
                Response::Models {
                    models,
                    modes,
                    chats: self.pays.clone(),
                }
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
            Request::Enqueue {
                thread_id, text, ..
            } if self.is_queueing => {
                let line = match self.queues.iter().position(|(of, _)| *of == thread_id) {
                    Some(at) => at,
                    None => {
                        self.queues.push((thread_id, Vec::new()));
                        self.queues.len() - 1
                    }
                };
                let line = &mut self.queues[line].1;
                let id = line.iter().map(|one| one.id).max().unwrap_or(0) + 1;
                let one = json!({ "id": id, "text": text, "queued_at_ms": 2 });
                line.push(serde_json::from_value(one).expect("a message"));
                Response::Ok
            }
            Request::Dequeue { thread_id, id } => {
                let lines = self.queues.iter_mut().filter(|(of, _)| *of == thread_id);
                lines.for_each(|(_, line)| line.retain(|one| one.id != id));
                Response::Ok
            }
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
                if let Some(id) = self.works_after.take() {
                    let mut threads = self.threads.iter().filter(|one| one.id == id);
                    let mut thread = threads.next().expect("the chat").clone();
                    thread.status = ThreadStatus::Running;
                    self.happen(Event::ThreadUpdated { thread });
                }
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
            Request::ListNotes { project_id } => {
                let of = |one: &&FakeNote| one.project == project_id.as_str();
                let (gone, here): (Vec<_>, _) =
                    self.notes.iter().filter(of).partition(|one| one.is_gone);
                let notes = here.into_iter().map(|one| one.info.clone()).collect();
                let gone = gone.into_iter().map(|one| GoneNote {
                    file: one.info.file.clone(),
                    version: NoteVersion {
                        id: "last".into(),
                        at_ms: 1,
                        by: "the person".into(),
                    },
                });
                let notes = NotesOverview {
                    index: Some("The index".into()),
                    notes,
                    gone: gone.collect(),
                    ..NotesOverview::default()
                };
                Response::Notes { notes }
            }
            Request::ReadNote { project_id, file } => {
                self.note(&project_id, &file).map(Self::as_read)?
            }
            Request::SaveNote {
                project_id,
                draft,
                over,
            } => {
                if let Some(words) = self.overtaken_by.take() {
                    self.notes[0].body = words.into();
                }
                let file = match &over {
                    Some(over) => over.file.clone(),
                    None => format!("{}.md", draft.name.to_lowercase().replace(' ', "-")),
                };
                let is_it =
                    |one: &FakeNote| one.project == project_id.as_str() && is_called(one, &file);
                let old = self.notes.iter().find(|one| is_it(one) && !one.is_gone);
                let is_gone = old.is_none() && over.as_ref().is_some_and(|it| !it.text.is_empty());
                let has_changed =
                    |old: &FakeNote| over.is_none_or(|it| it.text != format!("---\n{}", old.body));
                if is_gone || old.is_some_and(has_changed) {
                    let words = "This note was changed meanwhile.";
                    return Err(ErrorBody::new(ErrorCode::Conflict, words));
                }
                let was_rule = old.is_some_and(|old| old.info.is_rule);
                self.notes.retain(|one| !is_it(one));
                let known = [CHATS, PROJECT].into_iter();
                let project = known.clone().find(|id| *id == project_id.as_str());
                let mut new = note(project.expect("a project"), &file, &draft.body);
                new.info.name = draft.name;
                // As the engine does with a device's.
                new.info.is_rule = was_rule;
                new.info.by = Some("the person".into());
                if !draft.description.is_empty() {
                    new.info.description = draft.description;
                }
                self.notes.insert(0, new.clone());
                self.happen(Event::NotesChanged { project_id });
                Self::as_read(&mut new)
            }
            Request::DeleteNote { project_id, file } => {
                self.note(&project_id, &file)?.is_gone = true;
                self.happen(Event::NotesChanged { project_id });
                Response::Ok
            }
            Request::RestoreNote {
                project_id,
                file,
                version,
            } => {
                assert_eq!(version, "last");
                let mut notes = self.notes.iter_mut();
                let one =
                    notes.find(|one| one.project == project_id.as_str() && one.info.file == file);
                let one = one.expect("a note");
                one.is_gone = false;
                self.happen(Event::NotesChanged { project_id });
                Response::Ok
            }
            Request::RenameArtifact { artifact_id, title } => {
                self.made(&artifact_id).title = title;
                self.changed(&artifact_id)
            }
            Request::MakeArtifactLatest {
                artifact_id,
                version,
            } => {
                let thing = self.made(&artifact_id);
                let old = thing.versions.iter().find(|one| one.version == version);
                let mut new = old.expect("a version").clone();
                new.version = thing.versions[0].version + 1;
                new.by = "you".into();
                new.stamp = format!("v{}", new.version);
                thing.stamp = new.stamp.clone();
                thing.versions.insert(0, new);
                self.changed(&artifact_id)
            }
            Request::DeleteArtifact { artifact_id } => {
                let changed = self.changed(&artifact_id);
                self.made
                    .retain(|(id, ..)| id.to_string() != artifact_id.as_str());
                changed
            }
            Request::DrawArtifact {
                artifact_id,
                change_id,
                design: _,
                files: _,
                gone: _,
                steps,
                base: _,
                on,
            } => {
                let Some((_, thing, _)) = self
                    .made
                    .iter_mut()
                    .find(|(one, ..)| one.to_string() == artifact_id.as_str())
                else {
                    return Err(ErrorBody::new(
                        ErrorCode::NotFound,
                        "that artifact isn't there",
                    ));
                };
                if !matches!(
                    thing.kind,
                    ArtifactKind::Design | ArtifactKind::Slides | ArtifactKind::Doc
                ) {
                    return Err(ErrorBody::new(
                        ErrorCode::Conflict,
                        "That isn’t changed where it is shown.",
                    ));
                }
                let Some(old) = thing.versions.first().cloned() else {
                    return Err(ErrorBody::new(ErrorCode::Conflict, "it has no version"));
                };
                let old_stamp = thing.stamp.clone();
                let version = old.version + 1;
                let stamp = format!("v{version}");
                let note = if steps <= 1 {
                    "1 change".to_owned()
                } else {
                    format!("{} changes", steps.clamp(-1_000, 1_000))
                };
                let new = MadeVersion {
                    version,
                    by: "you".into(),
                    note,
                    at_ms: 1_500 * i64::from(version),
                    file: old.file.clone(),
                    view: old.view.clone(),
                    stamp: stamp.clone(),
                };
                thing.versions.insert(0, new);
                thing.stamp = stamp;
                thing.change = if on == old_stamp {
                    change_id.0.parse::<Uuid>().ok().map(Id::from)
                } else {
                    None
                };
                self.changed(&artifact_id);
                Response::Ok
            }
            Request::AddArtifactComment {
                artifact_id,
                version: _,
                anchor,
                body,
            } => {
                let design = anchor.get("design");
                let pair = |key: &str| {
                    design
                        .and_then(|one| one.get(key))
                        .and_then(|one| one.as_array())
                        .filter(|list| list.len() == 2)
                        .map(|list| {
                            [
                                list[0].as_f64().unwrap_or(0.5),
                                list[1].as_f64().unwrap_or(0.5),
                            ]
                        })
                        .unwrap_or([0.5, 0.5])
                };
                let (at, on) = (pair("at"), pair("on"));
                let frame = design
                    .and_then(|one| one.get("frame"))
                    .and_then(|one| one.as_str())
                    .unwrap_or("")
                    .to_owned();
                let selector = design
                    .and_then(|one| one.get("selector"))
                    .and_then(|one| one.as_str())
                    .map(str::to_owned);
                let Some((_, thing, _)) = self
                    .made
                    .iter_mut()
                    .find(|(one, ..)| one.to_string() == artifact_id.as_str())
                else {
                    return Err(ErrorBody::new(
                        ErrorCode::NotFound,
                        "that artifact isn't there",
                    ));
                };
                let number = thing
                    .comments
                    .iter()
                    .map(|one| one.number)
                    .max()
                    .unwrap_or(0)
                    + 1;
                let comment = DesignComment {
                    id: Id::new(),
                    number,
                    state: "open".into(),
                    text: body.trim().to_owned(),
                    frame,
                    selector,
                    at,
                    on,
                    answer: None,
                    by: None,
                    problem: None,
                };
                let added = ArtifactCommentId(comment.id.to_string());
                thing.comments.push(comment);
                self.changed(&artifact_id);
                let mut answer = self.artifact_response(&artifact_id);
                if let Response::Artifact { added_comment, .. } = &mut answer {
                    *added_comment = Some(added);
                }
                answer
            }
            Request::SendArtifactComments {
                artifact_id,
                comment_ids,
                to: _,
            } => {
                let ids: Vec<String> = comment_ids
                    .iter()
                    .map(|id| id.to_string().to_lowercase())
                    .collect();
                if let Some((_, thing, _)) = self
                    .made
                    .iter_mut()
                    .find(|(one, ..)| one.to_string() == artifact_id.as_str())
                {
                    for comment in &mut thing.comments {
                        if ids.contains(&comment.id.to_string().to_lowercase()) {
                            comment.state = "sent".into();
                        }
                    }
                }
                self.changed(&artifact_id);
                self.artifact_response(&artifact_id)
            }
            Request::RemoveArtifactComments {
                artifact_id,
                comment_ids,
            } => {
                let ids: Vec<String> = comment_ids
                    .iter()
                    .map(|id| id.to_string().to_lowercase())
                    .collect();
                if let Some((_, thing, _)) = self
                    .made
                    .iter_mut()
                    .find(|(one, ..)| one.to_string() == artifact_id.as_str())
                {
                    thing
                        .comments
                        .retain(|comment| !ids.contains(&comment.id.to_string().to_lowercase()));
                }
                self.changed(&artifact_id);
                self.artifact_response(&artifact_id)
            }
            Request::SetThreadHarness {
                thread_id,
                harness,
                model,
                effort,
            } => {
                let mut threads = self.threads.iter();
                let mut thread = threads
                    .find(|it| it.id == thread_id)
                    .expect("a chat")
                    .clone();
                (thread.harness, thread.model, thread.effort) = (harness, model, effort);
                thread.permission_mode = self.usual_mode.unwrap_or(Some(PermissionMode::AskAll));
                let now = thread.clone();
                self.happen(Event::ThreadUpdated { thread: now });
                Response::Thread { thread }
            }
            Request::DeleteThread { thread_id } => {
                self.happen(Event::ThreadDeleted { thread_id });
                Response::Ok
            }
            Request::SetChangeUndone { .. } => Response::ChangeSet {
                left: self.left.take(),
            },
            _ => Response::Ok,
        })
    }

    fn note(&mut self, project: &ProjectId, file: &str) -> Result<&mut FakeNote, ErrorBody> {
        let gone = ErrorBody::new(ErrorCode::NotFound, "that note isn't there");
        let mut notes = self.notes.iter_mut();
        let is_it = |one: &&mut FakeNote| {
            one.project == project.as_str() && is_called(one, file) && !one.is_gone
        };
        notes.find(is_it).ok_or(gone)
    }

    fn as_read(one: &mut FakeNote) -> Response {
        Response::Note {
            note: one.info.clone(),
            text: format!("---\n{}", one.body),
            body: format!("{}\n", one.body),
            versions: Vec::new(),
        }
    }

    fn made(&mut self, id: &ArtifactId) -> &mut MadeThing {
        let mut made = self.made.iter_mut();
        let (_, thing, _) = made
            .find(|(one, ..)| one.to_string() == id.as_str())
            .expect("an artifact");
        thing
    }

    /// Its answer isn't looked at.
    fn changed(&mut self, id: &ArtifactId) -> Response {
        let project_id = self.made(id).project.clone();
        self.happen(Event::ArtifactsChanged {
            project_id,
            artifact_id: id.clone(),
            open_in: None,
            by_itself: false,
        });
        Response::Ok
    }

    /// What one of them is, as `ReadArtifact` and adding comments answer.
    fn artifact_response(&self, id: &ArtifactId) -> Response {
        let Some((_, thing, _)) = self
            .made
            .iter()
            .find(|(one, ..)| one.to_string() == id.as_str())
        else {
            return Response::Ok;
        };
        let newest = thing
            .versions
            .first()
            .cloned()
            .unwrap_or_else(|| MadeVersion {
                version: 1,
                by: "t3".into(),
                note: String::new(),
                at_ms: 1_500,
                file: "index.html".into(),
                view: "index.html".into(),
                stamp: "v1".into(),
            });
        let artifact = ArtifactInfo {
            id: id.clone(),
            project_id: thing.project.clone(),
            thread_id: ThreadId(CHAT.into()),
            handle: "a4".into(),
            kind: thing.kind,
            agent: None,
            title: thing.title.clone(),
            summary: String::new(),
            by: newest.by.clone(),
            version: newest.version,
            created_at_ms: 1,
            updated_at_ms: newest.at_ms,
            bytes: 0,
            saves: 1,
        };
        let versions = thing
            .versions
            .iter()
            .map(|one| ArtifactVersion {
                version: one.version,
                by: one.by.clone(),
                agent: None,
                note: one.note.clone(),
                bytes: 0,
                at_ms: one.at_ms,
                formats: Vec::new(),
                picture: String::new(),
                video: String::new(),
            })
            .collect();
        let comments = thing
            .comments
            .iter()
            .map(|one| ArtifactComment {
                id: ArtifactCommentId(one.id.to_string()),
                version: newest.version,
                place: format!("On {}", one.frame),
                short_place: one.frame.clone(),
                body: one.text.clone(),
                at_ms: 1,
                sent: (one.state != "open").then(|| ArtifactCommentSent {
                    to: "chat".into(),
                    at_ms: 1,
                    is_on_its_way: false,
                }),
            })
            .collect();
        Response::Artifact {
            artifact,
            versions,
            comments,
            page_errors: Vec::new(),
            added_comment: None,
        }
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

impl Fake {
    fn set(
        &self,
        what: String,
        change: impl FnOnce(&mut State) + Send + 'static,
    ) -> BoxFuture<'_, Result<(), ErrorBody>> {
        async move {
            let mut state = self.state();
            if state.cant_set {
                return Err(ErrorBody::new(ErrorCode::Internal, "read-only"));
            }
            state.did.push(what);
            change(&mut state);
            Ok(())
        }
        .boxed()
    }
}

impl Engine for Fake {
    fn ask(&self, request: Request) -> BoxFuture<'_, Result<Response, ErrorBody>> {
        async {
            if matches!(request, Request::Enqueue { .. }) {
                let held_up = self.state().is_held_up.take();
                if let Some(held_up) = held_up {
                    held_up.await.expect("it goes on");
                }
            }
            self.state().answer(request)
        }
        .boxed()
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
            if new.is_own_copy {
                made.workspace = loft_protocol::ThreadWorkspace::NewWorktree { base: None };
            }
            made.folder = new.folder;
            let thread = made.clone();
            state.happen(Event::ThreadCreated { thread });
            Ok(Made::New(made))
        }
        .boxed()
    }

    fn goes_on(
        &self,
        id: ThreadId,
        from: ThreadId,
        agent: HarnessId,
    ) -> BoxFuture<'_, Result<Made<Thread>, ErrorBody>> {
        async move {
            let mut state = self.state();
            if let Some(thread) = state.threads.iter().find(|thread| thread.id == id) {
                return Ok(Made::There(thread.clone()));
            }
            state.did.push(format!("{agent} goes on from {from}"));
            let before = state.threads.iter().find(|thread| thread.id == from);
            let before = before.expect("a chat").clone();
            let made = Thread {
                id,
                harness: agent,
                started_at_ms: None,
                parent: Some(ThreadParent {
                    thread_id: before.id.clone(),
                    turn_id: None,
                    kind: ForkKind::Handoff,
                    detached: false,
                    took_over: false,
                    source: None,
                }),
                // Its mode is that of the one before.
                ..before
            };
            let thread = made.clone();
            state.happen(Event::ThreadCreated { thread });
            Ok(Made::New(made))
        }
        .boxed()
    }

    fn goes_back(
        &self,
        before: Thread,
        had: Option<String>,
    ) -> BoxFuture<'_, Result<(), ErrorBody>> {
        async move {
            let mut state = self.state();
            state
                .did
                .push(format!("back to {}, had {had:?}", before.harness));
            state.happen(Event::ThreadUpdated { thread: before });
            Ok(())
        }
        .boxed()
    }

    fn went_on(&self, from: ThreadId, to: ThreadId) -> BoxFuture<'_, Result<(), ErrorBody>> {
        async move {
            let mut state = self.state();
            state.did.push(format!("{from} went on as {to}"));
            let before = state.threads.iter().find(|thread| thread.id == from);
            let mut thread = before.expect("a chat").clone();
            thread.status = loft_protocol::ThreadStatus::Archived;
            state.happen(Event::ThreadUpdated { thread });
            Ok(())
        }
        .boxed()
    }

    fn new_project(&self, new: NewProject) -> BoxFuture<'_, Result<Made<Project>, ErrorBody>> {
        async move {
            let folder = new.folder.clone().unwrap_or_default();
            let mut made = project(new.id.as_str(), &new.name, &folder);
            if new.folder.is_none() {
                made.folders.clear();
            }
            if let Some(NewIcon::Stamp { stamp }) = new.icon {
                made.stamp = stamp;
            }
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
            if (is_all || state.cant_look_at_chats) && state.cant_look > 0 {
                state.cant_look -= 1;
                return Err(ErrorBody::new(ErrorCode::Internal, "the disk is busy"));
            }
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

    fn has_usual(&self, agent: &HarnessId) -> bool {
        Some(agent) != self.state().by_hand.as_ref()
    }

    fn usual(&self, _: &HarnessId) -> Usual {
        let state = self.state();
        Usual {
            model: state.usual_model.clone(),
            effort: state.usual_effort.clone(),
            mode: state.usual_mode.unwrap_or(Some(PermissionMode::AskAll)),
        }
    }

    fn set_usual(
        &self,
        agent: HarnessId,
        change: UsualChange,
    ) -> BoxFuture<'_, Result<(), ErrorBody>> {
        self.set(
            format!("{agent} begins with {change:?}"),
            move |state| match change {
                UsualChange::Model(model) => state.usual_model = model,
                UsualChange::Effort(effort) => state.usual_effort = effort,
                UsualChange::Mode(mode) => state.usual_mode = Some(mode),
            },
        )
    }

    fn answers_projects(&self) -> bool {
        self.state().answers_projects
    }

    fn set_answers_projects(&self, on: bool) -> BoxFuture<'_, Result<(), ErrorBody>> {
        self.set(format!("projects answer each other: {on}"), move |state| {
            state.answers_projects = on;
        })
    }

    fn keys(&self) -> Vec<ServiceKey> {
        self.state().keys.clone()
    }

    fn put_key(&self, key: NewKey, anyway: bool) -> BoxFuture<'_, Result<(), NotKept>> {
        async move {
            let mut state = self.state();
            let line = match &key {
                NewKey::Key(service, key) => format!("Key({service:?}, {key:?})"),
                NewKey::Own(agent, service, key) => {
                    format!("Own({agent}, {service:?}, {key:?})")
                }
                NewKey::Server(server, at, key) => format!("Server({server:?}, {at:?}, {key:?})"),
            };
            state.did.push(format!("{line}, anyway: {anyway}"));
            let trouble = state.key_trouble.take();
            if let Some(trouble) = trouble.filter(|it| !(it.may_insist && anyway)) {
                return Err(trouble);
            }
            let shown = "sk-\u{2026}4f2a".to_owned();
            if let NewKey::Own(agent, ..) = &key {
                state.changes.push_back(Change::Agent(agent.clone()));
                if agent.as_str() == HarnessId::CODEX {
                    state.codex = Some(AccountState::Key);
                    return Ok(());
                }
                state.is_claude_signed_out = false;
            }
            let agent = match &key {
                NewKey::Own(agent, ..) => Some(agent.clone()),
                _ => None,
            };
            let (service, server, shown, has_key) = match key {
                NewKey::Key(service, _) | NewKey::Own(_, service, _) => {
                    (service, None, shown, false)
                }
                NewKey::Server(server, at, key) => {
                    (KeyService::Local, Some(server), at, key.is_some())
                }
            };
            let is_it = |one: &ServiceKey| one.service == service && one.agent == agent;
            state.keys.retain(|one| !is_it(one));
            state.keys.push(ServiceKey {
                service,
                agent,
                server,
                shown,
                is_connected: false,
                has_key,
                check: KeyCheck::Works,
            });
            Ok(())
        }
        .boxed()
    }

    fn remove_key(
        &self,
        agent: Option<HarnessId>,
        service: KeyService,
    ) -> BoxFuture<'_, Result<(), ErrorBody>> {
        let of = agent
            .as_ref()
            .map_or(String::new(), |it| format!(" for {it}"));
        self.set(format!("no key of {service:?}{of}"), move |state| {
            let is_it = |one: &ServiceKey| one.service == service && one.agent == agent;
            state.keys.retain(|one| !is_it(one));
            if let Some(agent) = agent {
                if agent.as_str() == HarnessId::CODEX {
                    state.codex = Some(AccountState::SignedOut);
                }
                state.changes.push_back(Change::Agent(agent));
            }
        })
    }

    fn sign_in_of(&self, agent: HarnessId) -> BoxFuture<'_, Option<AccountState>> {
        let mut state = self.state();
        assert_eq!(agent.as_str(), HarnessId::CODEX);
        state.asked_codex += 1;
        std::future::ready(state.codex).boxed()
    }

    fn sign_ins(&self) -> Vec<SignInOffer> {
        self.state().sign_ins.clone()
    }

    fn signing_in(&self, phone: &str) -> Vec<SignIn> {
        let state = self.state();
        let its = state.signing_in.iter().filter(|(by, _)| by == phone);
        its.map(|(_, one)| one.clone()).collect()
    }

    fn sign_in(&self, _: &str, run: Id, ask: SignInAsk) -> Result<(), String> {
        let mut state = self.state();
        state.signed_in.push((run, ask));
        state.cant_sign_in.take().map_or(Ok(()), Err)
    }

    fn look_at_sign_ins(&self) {
        self.state().looks_at_sign_ins += 1;
    }

    fn forget_phone(&self, phone: &str) {
        self.state().forgot.push(phone.into());
    }

    fn agent(
        &self,
        agent: HarnessId,
        read: AgentRead,
    ) -> BoxFuture<'_, Result<AgentHas, ErrorBody>> {
        let mut state = self.state();
        state.agent_reads.push((agent.clone(), read));
        let has = state.agents.iter().find(|has| has.agent == agent).cloned();
        let none = AgentHas {
            phase: AgentPhase::Missing,
            ..AgentHas::of(agent)
        };
        std::future::ready(Ok(has.unwrap_or(none))).boxed()
    }

    fn plugin_agents(&self) -> Vec<HarnessId> {
        self.state()
            .agents
            .iter()
            .map(|has| has.agent.clone())
            .collect()
    }

    fn change_agent(
        &self,
        agent: HarnessId,
        item: AgentItem,
        change: RowChange,
        is_over: Arc<AtomicBool>,
    ) -> BoxFuture<'_, Result<Option<String>, ErrorBody>> {
        async move {
            let mut state = self.state();
            state
                .did
                .push(format!("{} {item:?} {change:?}", agent.as_str()));
            let was_over = is_over.load(Ordering::SeqCst);
            state.changes_over.push(is_over);
            if was_over {
                state.did.pop();
                return Err(ErrorBody::new(ErrorCode::Stopped, "It isn't allowed here."));
            }
            let its = state.agents.iter_mut().find(|has| has.agent == agent);
            if let (AgentItem::Plugin { id }, RowChange::Turn(is_on), Some(its)) =
                (&item, &change, its)
            {
                let its = its.plugins.iter_mut();
                its.filter(|one| one.id == *id)
                    .for_each(|one| one.is_on = *is_on);
            }
            state.agent_answers.pop_front().unwrap_or(Ok(None))
        }
        .boxed()
    }

    fn small_picture(
        &self,
        project: Option<ProjectId>,
        logo: String,
    ) -> BoxFuture<'_, Option<SmallPicture>> {
        let mut state = self.state();
        state.asked_pictures.push((project, logo.clone()));
        let found = state.small_pictures.iter().find(|(at, _)| *at == logo);
        std::future::ready(found.map(|(_, picture)| picture.clone())).boxed()
    }

    fn setup(&self, _: ProjectId) -> BoxFuture<'_, Result<Setup, ErrorBody>> {
        async {
            let state = self.state();
            let mut setup = state.setup.clone();
            setup.context.instructions = state.instructions.clone();
            if state.has_damaged_changes {
                setup.context.agents_may = AgentsMay::Never;
            } else {
                setup.context.agents_may = state.agents_may;
                setup.context.changes = state.agents_changes.clone();
            }
            Ok(setup)
        }
        .boxed()
    }

    fn change_setup(
        &self,
        _: ProjectId,
        change: SetupChange,
    ) -> BoxFuture<'_, Result<(), ErrorBody>> {
        async move {
            let mut state = self.state();
            let what = format!("{change:?}");
            if let Some((_, why)) = state.refuses.take_if(|(it, _)| what.contains(*it)) {
                return Err(why);
            }
            if let SetupChange::Disallow(what) = &change {
                state.setup.allowed.retain(|one| one != what);
            }
            state.did.push(what);
            Ok(())
        }
        .boxed()
    }

    fn instructions(&self, _: ProjectId) -> BoxFuture<'_, Result<String, ErrorBody>> {
        async { Ok(self.state().instructions.clone()) }.boxed()
    }

    fn instruct(
        &self,
        _: ProjectId,
        text: String,
        over: String,
    ) -> BoxFuture<'_, Result<(), ErrorBody>> {
        async move {
            let mut state = self.state();
            if let Some(words) = state.overtaken_by.take() {
                state.instructions = words.into();
            }
            if state.instructions != over {
                return Err(ErrorBody::new(ErrorCode::Conflict, "They were changed."));
            }
            state.did.push(format!("instructions: {text}"));
            state.instructions = text;
            Ok(())
        }
        .boxed()
    }

    fn set_agents_may(&self, _: ProjectId, may: AgentsMay) -> BoxFuture<'_, Result<(), ErrorBody>> {
        self.set(format!("agents may: {}", may.as_str()), move |state| {
            state.agents_may = may;
        })
    }

    fn pick_model(
        &self,
        project: ProjectId,
        seat: Seat,
        agent: HarnessId,
        model: Option<String>,
    ) -> BoxFuture<'_, Result<(), ErrorBody>> {
        self.set(format!("{seat:?} of {agent}: {model:?}"), move |state| {
            let its = state.threads.iter().find(|it| it.is_coordinator());
            let its = its.map(|it| it.harness.clone());
            let mut projects = state.projects.iter_mut();
            let one = projects.find(|it| it.id == project).expect("a project");
            one.defaults.pick(seat, &agent, model, its.as_ref());
            let project = one.clone();
            state.happen(Event::ProjectUpdated { project });
        })
    }

    fn is_chats(&self, project: &Project) -> bool {
        project.id.as_str() == CHATS
    }

    fn chats(&self) -> BoxFuture<'_, Result<ProjectId, ErrorBody>> {
        async {
            let mut state = self.state();
            let is_there = state.projects.iter().any(|one| one.id.as_str() == CHATS);
            if !is_there {
                let project = project(CHATS, "Chats", "/c");
                state.happen(Event::ProjectAdded { project });
            }
            Ok(ProjectId(CHATS.into()))
        }
        .boxed()
    }

    fn remembers(&self) -> bool {
        !self.state().forgets
    }

    fn set_remembers(&self, on: bool) -> BoxFuture<'_, Result<(), ErrorBody>> {
        async move {
            let mut state = self.state();
            if state.cant_set {
                return Err(ErrorBody::new(ErrorCode::Internal, "read-only"));
            }
            state.forgets = !on;
            Ok(())
        }
        .boxed()
    }

    fn artifacts(
        &self,
        project: ProjectId,
    ) -> BoxFuture<'_, Result<Vec<(ArtifactInfo, bool)>, ErrorBody>> {
        async move {
            let state = self.state();
            let made = state
                .made
                .iter()
                .filter(|(_, one, _)| one.project == project);
            let all = made.map(|(id, one, _)| {
                let newest = &one.versions[0];
                let info = ArtifactInfo {
                    id: ArtifactId(id.to_string()),
                    project_id: project.clone(),
                    thread_id: ThreadId(CHAT.into()),
                    handle: "a4".into(),
                    kind: one.kind,
                    agent: None,
                    title: one.title.clone(),
                    summary: "Sums".into(),
                    by: newest.by.clone(),
                    version: newest.version,
                    created_at_ms: 1,
                    updated_at_ms: newest.at_ms,
                    bytes: 1_000,
                    saves: 1,
                };
                (info, one.picture.is_some())
            });
            Ok(all.collect())
        }
        .boxed()
    }

    fn artifact(&self, id: Uuid) -> BoxFuture<'_, Result<Option<MadeThing>, ErrorBody>> {
        async move {
            let state = self.state();
            if state.cant_say_what {
                return Err(ErrorBody::new(ErrorCode::Internal, "the disk is busy"));
            }
            let found = state.made.iter().find(|(one, ..)| *one == id);
            Ok(found.map(|(_, thing, _)| thing.clone()))
        }
        .boxed()
    }

    fn artifact_file(
        &self,
        id: Uuid,
        version: u32,
        file: String,
    ) -> BoxFuture<'_, Result<Option<ServedFile>, ErrorBody>> {
        async move {
            let mut state = self.state();
            state.served.push(format!("{file} of v{version}"));
            let stamp = state
                .made
                .iter()
                .find(|(one, ..)| *one == id)
                .and_then(|(_, thing, _)| {
                    thing
                        .versions
                        .iter()
                        .find(|one| one.version == version)
                        .map(|one| one.stamp.clone())
                })
                .unwrap_or_else(|| format!("v{version}"));
            let found = state.made.iter().find(|(one, ..)| *one == id);
            let found =
                found.and_then(|(_, _, files)| files.iter().find(|(name, _)| *name == file));
            Ok(found.map(|(_, data)| ServedFile {
                mime: "text/html".into(),
                data: data.clone().into(),
                stamp,
            }))
        }
        .boxed()
    }

    fn work_here(&self) -> Option<WorkHere> {
        self.state().work.clone()
    }

    fn work(
        &self,
        opening: WorkOpening,
    ) -> BoxFuture<'static, Result<Box<dyn Line>, BytesProblem>> {
        let mut state = self.state();
        let refused = state.refuses_work.take();
        let line = match refused {
            Some(why) => Err(why),
            None => {
                let (ours, theirs) = tokio::io::duplex(64);
                state.works.push((opening.key, theirs));
                Ok(Box::new(ours) as Box<dyn Line>)
            }
        };
        std::future::ready(line).boxed()
    }

    fn shells(&self) -> Arc<dyn Shells> {
        self.1.clone()
    }

    fn screen(&self) -> Arc<dyn crate::engine::Screen> {
        self.state()
            .screen
            .clone()
            .unwrap_or_else(|| Arc::new(DefaultNoScreen))
    }
}

struct DefaultNoScreen;

impl crate::engine::Screen for DefaultNoScreen {
    fn is_offered(&self) -> bool {
        false
    }
    fn is_allowed(&self) -> bool {
        false
    }
    fn may_control(&self) -> bool {
        false
    }
    fn is_locked(&self) -> bool {
        false
    }
    fn displays(&self) -> Vec<aere_wire::DisplayInfo> {
        Vec::new()
    }
    fn shows_marks(&self, _device: &str, _display: i64) -> bool {
        false
    }
    fn update_marks(&self, _shares: &[crate::engine::ScreenShareInfo]) {}
    fn start(
        &self,
        _display: i64,
        _size: aere_wire::ScreenSize,
        _rate: f64,
    ) -> Option<Box<dyn crate::engine::ScreenCapture>> {
        None
    }
    fn act(&self, _display: i64, _act: aere_wire::HandAct) -> bool {
        false
    }
    fn copy(&self, _display: i64) -> BoxFuture<'static, Option<String>> {
        std::future::ready(None).boxed()
    }
    fn ask_screen_access(&self) {}
    fn ask_control_access(&self) {}
    fn save_held(&self, _held: Option<&aere_wire::HandsHeld>) -> bool {
        true
    }
    fn let_go_of_leftovers(&self) -> bool {
        true
    }
    fn person_moved_at(&self) -> Option<std::time::Instant> {
        None
    }
}
