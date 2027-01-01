// Added for Aere Agents.
//! What the agents of a project ask Aere for: `aere-tools` reads the call
//! and has the words of the answer, here it is done.
//!
//! An agent gets only what belongs to its project, whatever its permission
//! mode is, and a thread it starts or writes to has no more rights than it
//! has itself (`agent_limits`). What it writes to others is marked as an
//! agent's, by the app.

use crate::agent_limits::{one_line, thread_level, writer};
use crate::projects::{sender, wire};
use crate::thread::{Outgoing, Room, ThreadCmd, is_line_full};
use crate::worktrees::blocking;
use crate::{AgentPass, Core, CoreResult, harness_config, internal, lock};
use aere_inbox::{NotForwarded, Outlook, Reported, Separation, Unsent, separation};
use aere_tools::answer::Said;
use aere_tools::answer::threads::{self as words, Problem};
use aere_tools::{
    Agent, Answer, Call, Command, Forward, Nonce, PersonQuestion, Place, Refusal, Role, Seat,
    Sharer, Start, To, Workplace, limits,
};
use aere_wire::CardKind;
use loft_protocol::{
    DecisionKind, ErrorBody, ErrorCode, Event, HarnessId, Item, ItemBody, MessageFrom, Project,
    ProjectId, Question, QuestionOption, QueuedMessage, RequestId, RequestKind, RequestStatus,
    Response, RuntimeRequest, StartedBy, Thread, ThreadId, ThreadRole, ThreadStatus,
    ThreadWorkspace, Turn, TurnStatus, thread_ref,
};
use loft_store::now_ms;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use uuid::Uuid;

mod across;
mod earlier;
mod plan;
mod skills;

use across::SHOWN;

pub(crate) use across::address;

/// Rows of `list_threads`, so that it stays one answer. How many there are
/// is the coordinator's choice, and it hears of those left out.
const LISTED: usize = 400;
/// Copies that git looks into at once for all such lists: each look starts a
/// program.
pub(crate) const LOOKS_AT_ONCE: usize = 8;

/// Done, or why not: both are answers for the agent.
pub(crate) type Done = Result<Answer, Refusal>;

pub(crate) fn nonce() -> Nonce {
    // A v4 id is random but for six bits, none of them in the last bytes.
    let (a, b) = (Uuid::new_v4().into_bytes(), Uuid::new_v4().into_bytes());
    let mut bytes = [0; 8];
    bytes[..4].copy_from_slice(&a[12..]);
    bytes[4..].copy_from_slice(&b[12..]);
    Nonce(bytes)
}

pub(crate) fn agent(harness: &HarnessId) -> Agent {
    let mut all = Agent::ALL.into_iter();
    all.find(|agent| agent.name() == harness.as_str())
        .unwrap_or(Agent::Other)
}

/// It can't mention a thread for the person.
fn plain(text: &str) -> String {
    thread_ref::without_ids(text).into_owned()
}

fn number(thread: &Thread) -> aere_tools::ThreadId {
    aere_tools::ThreadId(thread.number().unwrap_or_default())
}

fn is_open(thread: &Thread) -> bool {
    !thread.is_resolved() && thread.status != ThreadStatus::Archived
}

fn trouble(err: ErrorBody) -> Refusal {
    Refusal(err.message)
}

fn unforwarded(why: NotForwarded, to: Option<&Thread>) -> Refusal {
    match (why, to) {
        (NotForwarded::HasIt, Some(to)) => Problem::AlreadyForwarded(number(to)),
        (NotForwarded::WroteThereLater, Some(to)) => Problem::PersonWroteThere(number(to)),
        _ => Problem::NothingToForward,
    }
    .into()
}

/// An agent of a project that calls, and the project's threads.
struct Caller {
    me: Thread,
    project: Project,
    /// All of the project's numbered threads.
    threads: Vec<Thread>,
}

impl Caller {
    fn thread(&self, id: aere_tools::ThreadId) -> Result<&Thread, Problem> {
        let mut threads = self.threads.iter();
        threads
            .find(|t| number(t) == id && t.status != ThreadStatus::Archived)
            .ok_or(Problem::NoSuchThread)
    }

    fn numbers(&self, of: &[aere_wire::Id]) -> Vec<u32> {
        let is_one = |t: &&Thread| wire(t.id.as_str()).is_some_and(|id| of.contains(&id));
        let its = self.threads.iter().filter(is_one);
        let mut numbers: Vec<u32> = its.filter_map(Thread::number).collect();
        numbers.sort_unstable();
        numbers
    }

    /// Where `of` works.
    fn place(&self, of: &Thread) -> Place {
        match &of.workspace {
            ThreadWorkspace::Worktree { path, branch, .. }
            | ThreadWorkspace::Released { path, branch, .. } => Place::OwnCopy {
                of: self.project.root_path.clone(),
                copy: path.clone(),
                branch: Some(branch.clone()),
            },
            ThreadWorkspace::NewWorktree { .. } | ThreadWorkspace::NewWorkbench { .. } => {
                Place::CopyBeingMade
            }
            ThreadWorkspace::Workbench { path, .. } => {
                let shared_with = if in_place(of).next().is_some() {
                    self.sharers(of)
                } else {
                    Vec::new()
                };
                Place::Workbench {
                    folder: path.clone(),
                    shared_with,
                }
            }
            ThreadWorkspace::Local if self.project.folders.is_empty() => Place::Scratch {
                folder: of.cwd.clone(),
            },
            ThreadWorkspace::Local => Place::ProjectFolder {
                folder: of.cwd.clone(),
                shared_with: self.sharers(of),
            },
        }
    }

    /// Who works in a folder that `of` works right in.
    fn sharers(&self, of: &Thread) -> Vec<Sharer> {
        // The coordinator is in the first one.
        let first = &self.project.root_path;
        let coordinator = if self.me.is_coordinator() {
            Sharer::You
        } else {
            Sharer::Coordinator
        };
        let coordinator = in_place(of).any(|f| f == first).then_some(coordinator);
        let others = self.threads.iter().filter(|t| {
            t.id != of.id && is_open(t) && in_place(t).any(|f| in_place(of).any(|own| own == f))
        });
        let others = others.map(|t| Sharer::Thread(number(t)));
        coordinator.into_iter().chain(others).collect()
    }
}

/// The folders `thread` works right in, with whoever else does.
fn in_place(thread: &Thread) -> impl Iterator<Item = &String> {
    let (own, linked) = match &thread.workspace {
        ThreadWorkspace::Local => (Some(&thread.cwd), &[][..]),
        ThreadWorkspace::Workbench { parts, .. } => (None, &parts[..]),
        _ => (None, &[][..]),
    };
    let linked = linked.iter().filter(|part| part.copy.is_none());
    own.into_iter().chain(linked.map(|part| &part.folder))
}

/// The copies `thread` works in.
fn copies_of(thread: &Thread) -> Vec<PathBuf> {
    match &thread.workspace {
        ThreadWorkspace::Worktree { path, .. } => vec![PathBuf::from(path)],
        ThreadWorkspace::Workbench { path, parts } => (parts.iter())
            .filter(|part| part.copy.is_some())
            .map(|part| Path::new(path).join(&part.name))
            .collect(),
        _ => Vec::new(),
    }
}

/// What was said and done in a chat with agent `by`.
pub(crate) fn said(items: Vec<Item>, by: Agent) -> impl Iterator<Item = Said> {
    let said = (items.into_iter())
        .filter(|item| item.parent_id.is_none() && !crate::handoff::is_lost(item));
    said.filter_map(move |item| match item.body {
        ItemBody::UserMessage { text, from, .. } => Some(Said::To {
            from: sender(from.as_ref()),
            text,
        }),
        ItemBody::AssistantMessage { text } if !text.trim().is_empty() => {
            Some(Said::By { agent: by, text })
        }
        ItemBody::ToolCall { title, .. } => Some(Said::Did(title)),
        ItemBody::Notice { text, .. } if text == crate::thread::OFFERS_ANSWERS => None,
        ItemBody::Notice { text, .. } | ItemBody::Error { text } => Some(Said::Notice(text)),
        ItemBody::Card { words, .. } if !words.is_empty() => Some(Said::Did(words)),
        _ => None,
    })
}

impl Core {
    pub(crate) fn seat(&self, me: &Thread) -> Seat {
        let in_chats = || {
            let project = self.project(&me.project_id);
            project.is_ok_and(|project| self.is_chats(&project))
        };
        Seat {
            role: match me.role {
                Some(ThreadRole::Coordinator) => Role::Coordinator,
                Some(ThreadRole::Thread { .. }) => Role::Thread,
                None => Role::Chat,
            },
            asks_by_itself: me.harness.as_str() == HarnessId::CLAUDE,
            remembers: self.config().threads.remember_chats && me.role.is_none() && in_chats(),
            carries_on: self.carries_on(me),
            reaches_projects: self.reaches_projects(me),
            sets_up: me.role.is_some() && !in_chats() && {
                self.agents_may(&me.project_id) != loft_protocol::AgentsMay::Never
            },
            spec_override: me.role.is_some()
                && self
                    .project(&me.project_id)
                    .ok()
                    .and_then(|project| self.artifact_spec(&project))
                    .is_some_and(|spec| spec.has_require_override()),
        }
    }

    fn caller(&self, me: &ThreadId) -> CoreResult<Caller> {
        let me = self.load_thread(me)?;
        let project = self.project(&me.project_id)?;
        let mut threads = self.with_store(|s| s.threads_of(&project.id))?;
        threads.retain(|t| t.number().is_some());
        Ok(Caller {
            me,
            project,
            threads,
        })
    }

    /// The tools of this agent's chat, and what it is told of its part.
    pub(crate) async fn agent_tools(&self, me: &ThreadId) -> CoreResult<Response> {
        let me = self.load_thread(me)?;
        let seat = self.seat(&me);
        let instructions = if seat.role == Role::Chat {
            let has_notes = seat.remembers && self.has_chat_notes().await;
            seat.instructions("", None, has_notes)
        } else {
            let place = self.caller(&me.id)?.place(&me);
            seat.instructions("", Some(&place), false)
        };
        let env = self.env_async().await;
        let env = crate::agent_env(&env, &harness_config(&self.config(), &me.harness));
        let missing: Vec<_> = (self.give_skills(&me, &env).into_iter())
            .map(aere_tools::skill::Skill::name)
            .collect();
        let instructions = match missing.as_slice() {
            [] => instructions,
            // First: some agents get only the beginning.
            missing => format!(
                "(No {} skill here.)\n\n{instructions}",
                missing.join(" or ")
            ),
        };
        // (No name or list of these goes before the chat's own part.)
        // Codex has it in its own instructions ([`Core::codex_machines`]).
        let machines = self.machines_line();
        let instructions = match machines.filter(|_| me.harness.as_str() != HarnessId::CODEX) {
            Some(line) if instructions.is_empty() => line,
            Some(line) => format!("{instructions}\n\n{line}"),
            None => instructions,
        };
        Ok(Response::Json {
            value: serde_json::json!({ "tools": seat.tools(), "instructions": instructions }),
        })
    }

    pub(crate) async fn agent_tool_call(
        self: &Arc<Self>,
        agent: &AgentPass,
        name: &str,
        arguments: serde_json::Value,
    ) -> CoreResult<Response> {
        let caller = self.caller(agent.thread())?;
        let answered = |answer: Answer| {
            let value = serde_json::to_value(answer).map_err(internal)?;
            Ok(Response::Json { value })
        };
        let answer = match aere_tools::read(self.seat(&caller.me), name, arguments) {
            Ok(call) => {
                let only_reads = matches!(
                    call,
                    Call::ListThreads { .. }
                        | Call::ReadThread { .. }
                        | Call::ReadReports { .. }
                        | Call::Memory(Command::View(_))
                        | Call::ListArtifacts { .. }
                        | Call::ReadArtifact { .. }
                        | Call::EarlierChat { .. }
                        | Call::ProjectSetup(None)
                );
                if !only_reads {
                    if self.is_stopped_coordinator(agent.thread()) {
                        return answered(Problem::PersonStoppedYou.into());
                    }
                    self.thread_call(agent.thread(), |reply| ThreadCmd::Acts { reply })
                        .await?;
                }
                self.do_call(caller, call)
                    .await
                    .unwrap_or_else(Answer::from)
            }
            Err(refusal) => refusal.into(),
        };
        answered(answer)
    }

    async fn do_call(self: &Arc<Self>, caller: Caller, call: Call) -> Done {
        match call {
            Call::ListThreads { models } => self.list_for_agent(&caller, models).await,
            Call::ReadThread { thread, last } => self.read_for_agent(&caller, thread, last),
            Call::StartThread(start) => self.start_for_agent(caller, start).await,
            Call::MessageThread { to, text, forward } => match to {
                To::Thread(to) => self.write_to_thread(&caller, to, text, forward).await,
                To::Project(name) => self.write_to_project(&caller, &name, &text).await,
                To::Chat(address) => self.answer_across(&caller, address, &text).await,
            },
            Call::ReadReports { last } => Ok(self.reports_for_agent(&caller, last)),
            Call::ResolveThread { thread, stop } => {
                self.resolve_for_agent(&caller, thread, stop).await
            }
            Call::ReopenThread(thread) => self.reopen_for_agent(&caller, thread).await,
            Call::AskCoordinator { question } => self.ask_coordinator(&caller, question).await,
            Call::Report { text, done, stuck } => self.report(&caller, &text, done, stuck).await,
            Call::Memory(command) => {
                self.memory_for_agent(&caller.me, &caller.project, command)
                    .await
            }
            call @ (Call::CreateArtifact { .. }
            | Call::UpdateArtifact { .. }
            | Call::EditArtifact { .. }
            | Call::ListArtifacts { .. }
            | Call::ReadArtifact { .. }) => {
                self.artifacts_for_agent(&caller.me, &caller.project, call)
                    .await
            }
            Call::ProjectSetup(setup) => {
                self.setup_for_agent(&caller.me, &caller.project, setup)
                    .await
            }
            Call::NotifyPerson { message, title } => {
                self.notify_person(&caller, message, title).await
            }
            Call::AskPerson(question) => self.ask_the_person(&caller, question).await,
            Call::ProposeThreads(planned) => self.propose(&caller, planned).await,
            Call::EarlierChat {
                words,
                before,
                message,
            } => self.earlier_chat(caller.me, &words, before, message).await,
        }
    }

    // MARK: Looking

    /// "Working", "Needs you · Run npm test?", whether it asks the person,
    /// and the turns that says it from.
    fn state_of(&self, thread: &Thread) -> CoreResult<(String, bool, Vec<Turn>)> {
        let (requests, turns, queue) = self.with_store(|s| {
            let id = &thread.id;
            Ok((s.requests(id)?, s.turns(id)?, s.queue(id)?))
        })?;
        // It goes on without what its reviewer held back.
        let mut waits_for =
            (requests.iter()).filter(|r| r.status == RequestStatus::Open && !r.is_held());
        if let Some(open) = waits_for.next() {
            return Ok((format!("Needs you · {}", open.title), true, turns));
        }
        let last = turns.last();
        let state = match thread.status {
            _ if self.turns.is_held(&thread.id) => crate::thread::WAITS_FOR_MEMORY.to_owned(),
            ThreadStatus::Running | ThreadStatus::WaitingApproval => "Working".to_owned(),
            _ if !thread.waiting_on.is_empty() => {
                "Waiting for what it left running in the background".to_owned()
            }
            _ => match last.map(|turn| (turn.status, turn.error.as_deref())) {
                None => "Not started".to_owned(),
                Some((TurnStatus::Failed, why)) => {
                    format!("Failed · {}", why.unwrap_or("it didn't say why"))
                }
                Some((TurnStatus::Interrupted, Some(crate::projects::RESTARTED))) => {
                    "Cut off · Aere restarted while it worked".to_owned()
                }
                Some((TurnStatus::Interrupted, Some(crate::projects::HELD))) => {
                    "Not begun · the message waits for the person".to_owned()
                }
                Some((TurnStatus::Interrupted, _)) => "Stopped".to_owned(),
                Some(_) if queue.iter().any(|m| m.is_held) => {
                    "Resting · a message waits for the person to send it".to_owned()
                }
                Some(_) => "Resting".to_owned(),
            },
        };
        Ok((state, false, turns))
    }

    async fn list_for_agent(&self, caller: &Caller, models: bool) -> Done {
        let reports = self.last_reports(&caller.project.id);
        let mut rows = Vec::new();
        let mut open: Vec<&Thread> = caller.threads.iter().filter(|t| is_open(t)).collect();
        open.sort_by_key(|t| t.number());
        let older = open.len().saturating_sub(LISTED);
        let open = open.split_off(older);
        let rests =
            (open.iter()).filter(|t| matches!(t.status, ThreadStatus::Idle | ThreadStatus::Error));
        let copies: HashSet<_> = rests.flat_map(|t| copies_of(t)).collect();
        let uncommitted = self.uncommitted(copies).await;
        for thread in open {
            let (state, _, turns) = self.state_of(thread).map_err(trouble)?;
            let changes = turns.iter().rev().flat_map(|t| t.changes.iter().flatten());
            let mut changed: Vec<String> = Vec::new();
            for file in changes {
                if !changed.contains(&file.path) {
                    changed.push(file.path.clone());
                }
            }
            rows.push(words::Row {
                thread: number(thread),
                agent: agent(&thread.harness),
                title: thread.title.clone(),
                state,
                place: Some(caller.place(thread)),
                uncommitted: copies_of(thread)
                    .iter()
                    .any(|c| uncommitted.contains_key(c)),
                changed,
                remarks: Vec::new(),
                started_by: match thread.role {
                    Some(ThreadRole::Thread {
                        started_by: StartedBy::Coordinator,
                        ..
                    }) => words::StartedBy::Coordinator,
                    Some(ThreadRole::Thread {
                        started_by: StartedBy::Plan,
                        ..
                    }) => words::StartedBy::Plan,
                    Some(ThreadRole::Thread {
                        started_by: StartedBy::Automation,
                        ..
                    }) => words::StartedBy::Automation,
                    _ => words::StartedBy::Person,
                },
                report: wire(thread.id.as_str()).and_then(|id| reports.get(&id).cloned()),
            });
        }
        let resolved = caller.threads.iter().filter(|t| t.is_resolved());
        let mut resolved: Vec<_> = resolved
            .filter(|t| t.status != ThreadStatus::Archived)
            .map(|t| words::Resolved {
                thread: number(t),
                kept_in: None,
            })
            .collect();
        resolved.sort_by_key(|one| one.thread.0);
        let mut answer = words::list(&rows, older, &[], &resolved, nonce());
        if models {
            answer.text.push_str("\n\n");
            answer.text.push_str(&self.live_models_section());
        }
        Ok(answer)
    }

    /// Live models and per-model efforts from the engine's model cache (never hardcoded).
    fn live_models_section(&self) -> String {
        let cached = lock(&self.models);
        let kinds: Vec<Agent> = Agent::ALL
            .into_iter()
            .filter(|kind| {
                let harness = HarnessId(kind.name().to_owned());
                let config = crate::harness_config(&self.config(), &harness);
                config.enabled
                    && (self.is_set_up(&harness) || cached.contains_key(harness.as_str()))
            })
            .collect();
        if kinds.is_empty() {
            return "Live models: none known yet (start an agent once to populate its live model list).".to_owned();
        }
        let mut lines = vec!["Live models (pass exact ids to start_thread):".to_owned()];
        for kind in kinds {
            let name = kind.title();
            let offers = cached.get(kind.name()).map(Vec::as_slice).unwrap_or(&[]);
            if offers.is_empty() {
                lines.push(format!("- {} ({name}): no live models yet", kind.name()));
                continue;
            }
            lines.push(format!("- {} ({name}):", kind.name()));
            for model in offers {
                let id = one_line(model.id.trim(), 120);
                let label = one_line(model.display_name.trim(), 80);
                let title = if !label.is_empty() && label != id {
                    format!("{id} ({label})")
                } else {
                    id
                };
                let effort = if model.efforts.is_empty() {
                    " · no efforts".to_owned()
                } else {
                    let values = model
                        .efforts
                        .iter()
                        .map(|effort| one_line(effort, 40))
                        .collect::<Vec<_>>()
                        .join(", ");
                    let default = model
                        .default_effort
                        .as_deref()
                        .filter(|default| {
                            model
                                .efforts
                                .iter()
                                .any(|effort| effort.as_str() == *default)
                        })
                        .map(|default| one_line(default, 40));
                    match default {
                        Some(default) => format!(" · efforts: {values} (default: {default})"),
                        None => format!(" · efforts: {values}"),
                    }
                };
                lines.push(format!("  - {title}{effort}"));
            }
        }
        lines.join("\n")
    }

    fn read_for_agent(&self, caller: &Caller, id: aere_tools::ThreadId, last: usize) -> Done {
        let thread = caller.thread(id)?;
        let (state, asks_person, _) = self.state_of(thread).map_err(trouble)?;
        let (mut items, queue) = self
            .with_store(|s| Ok((s.items(&thread.id)?, s.queue(&thread.id)?)))
            .map_err(trouble)?;
        {
            let live = self.live();
            for item in &mut items {
                if let Some(now) = live.get(&item.id) {
                    item.clone_from(now);
                }
            }
        }
        let by = agent(&thread.harness);
        let said: Vec<Said> = said(items, by).collect();
        let about = words::Thread {
            thread: id,
            agent: by,
            title: thread.title.clone(),
            state,
            place: Some(caller.place(thread)),
            asks_person,
            waiting: queue.len(),
        };
        Ok(words::read(&about, &said, last, nonce()))
    }

    fn reports_for_agent(&self, caller: &Caller, last: usize) -> Answer {
        let now = now_ms();
        let numbers: std::collections::HashMap<_, _> = caller
            .threads
            .iter()
            .filter_map(|t| Some((wire(t.id.as_str())?, number(t))))
            .collect();
        let reports = self.read_reports(&caller.project.id, last);
        let reports: Vec<words::Report> = reports
            .into_iter()
            .filter_map(|report| {
                Some(words::Report {
                    thread: *numbers.get(&report.thread)?,
                    text: report.text,
                    seconds_ago: u64::try_from((now - report.at) / 1000).unwrap_or_default(),
                    seen: report.is_read,
                })
            })
            .collect();
        words::reports(&reports, last, nonce())
    }

    // MARK: Starting

    pub(crate) fn is_set_up(&self, harness: &HarnessId) -> bool {
        self.harness(harness).is_some() && self.harness_bin(harness).is_ok()
    }

    /// The one a coordinator asks for, or without a wish the one that the
    /// person has for the project's threads. Never another one.
    fn agent_there(&self, caller: &Caller, wish: Option<Agent>) -> Result<HarnessId, Refusal> {
        let harness = match wish {
            Some(wish) => HarnessId(wish.name().to_owned()),
            None => self.threads_agent(&caller.project, caller.me.harness.clone()),
        };
        if self.is_set_up(&harness) {
            return Ok(harness);
        }
        Err(match wish {
            Some(wish) => Problem::AgentNotSetUp(wish),
            None => Problem::OwnAgentNotSetUp(agent(&harness)),
        }
        .into())
    }

    fn validate_thread_model_and_effort(
        &self,
        project: &Project,
        harness: &HarnessId,
        requested_model: Option<&str>,
        requested_effort: Option<&str>,
    ) -> Result<(Option<String>, Option<String>), Refusal> {
        if requested_model.is_none() && requested_effort.is_none() {
            return Ok((None, None));
        }
        let format_list = |values: Vec<&str>| -> String {
            let clean: Vec<_> = values.iter().map(|value| one_line(value, 80)).collect();
            if clean.len() <= 25 {
                clean.join(", ")
            } else {
                format!("{}, … ({} total)", clean[..25].join(", "), clean.len())
            }
        };
        let cached = lock(&self.models);
        let offers = cached.get(harness.as_str()).map(Vec::as_slice);
        if let Some(requested) = requested_model {
            let Some(offers) = offers.filter(|offers| !offers.is_empty()) else {
                return Err(Refusal(format!(
                    "{harness} has no live model list yet. Omit model, or check list_threads(models: true) after {harness} has started once."
                )));
            };
            if !offers.iter().any(|model| model.id == requested) {
                let shown = one_line(requested, 80);
                let valid = format_list(offers.iter().map(|model| model.id.as_str()).collect());
                return Err(Refusal(format!(
                    "{harness} doesn't offer model \"{shown}\". Valid live models: {valid}. Omit model or call list_threads(models: true)."
                )));
            }
        }
        let effective_model: Option<String> = match requested_model {
            Some(model) => Some(model.to_owned()),
            None => self
                .model_in(
                    &project.defaults,
                    loft_protocol::project_models::Seat::Threads,
                    harness,
                )
                .flatten(),
        };
        if let Some(requested) = requested_effort {
            let model_label = effective_model
                .as_deref()
                .map(|model| format!(" model \"{}\"", one_line(model, 80)))
                .unwrap_or_default();
            let matches = |model: &loft_protocol::ModelInfo| {
                effective_model
                    .as_deref()
                    .is_some_and(|id| model.id == id || model.resolved_id.as_deref() == Some(id))
            };
            let choice = offers.and_then(|offers| offers.iter().find(|offer| matches(offer)));
            let Some(choice) = choice else {
                return Err(Refusal(format!(
                    "No live effort options are known for {harness}{model_label} yet. Omit effort or check list_threads(models: true)."
                )));
            };
            if choice.efforts.is_empty() {
                return Err(Refusal(format!(
                    "{harness}{model_label} advertises no effort options. Omit effort or check list_threads(models: true)."
                )));
            }
            if !choice
                .efforts
                .iter()
                .any(|effort| effort.as_str() == requested)
            {
                let shown = one_line(requested, 80);
                let valid = format_list(choice.efforts.iter().map(String::as_str).collect());
                return Err(Refusal(format!(
                    "{harness}{model_label} doesn't offer effort \"{shown}\". Valid live efforts: {valid}. Omit effort or call list_threads(models: true)."
                )));
            }
        }
        Ok((
            requested_model.map(str::to_owned),
            requested_effort.map(str::to_owned),
        ))
    }

    async fn start_for_agent(self: &Arc<Self>, caller: Caller, start: Start) -> Done {
        let harness = self.agent_there(&caller, start.agent)?;
        let (picked_model, picked_effort) = self.validate_thread_model_and_effort(
            &caller.project,
            &harness,
            start.model.as_deref(),
            start.effort.as_deref(),
        )?;
        let project = &caller.project.id;
        let persons = match start.forward {
            Forward::None => None,
            Forward::Latest => Some(
                self.to_forward(project, None)
                    .map_err(|why| unforwarded(why, None))?,
            ),
            Forward::IfThereIsOne => self.to_forward(project, None).ok(),
        };
        let task = plain(&start.task);
        let has_task = !task.is_empty();
        let forwarded = persons.is_some();
        let message = match persons {
            None if !has_task => return Err(Problem::NeedsTask.into()),
            None => Outgoing {
                text: task,
                attachments: Vec::new(),
                from: Some(MessageFrom::Coordinator),
                most: Some(writer(&caller.me)),
                lifted: None,
                answers: None,
                is_typed: false,
                with_others: Vec::new(),
            },
            Some(persons) => Outgoing {
                from: Some(MessageFrom::Forwarded {
                    note: has_task.then_some(task),
                    also_in: caller.numbers(&self.has_been_forwarded(project)),
                }),
                most: Some(writer(&caller.me)),
                ..persons
            },
        };

        let title = start.title.unwrap_or_else(|| message.text.clone());
        let title = one_line(&plain(&title), limits::THREAD_TITLE);
        let mut thread = self
            .new_thread(ThreadId::new(), &caller.project, harness, Some(title))
            .map_err(trouble)?;
        let is_apart = self
            .place_apart(&mut thread, &caller.project, start.workplace)
            .map_err(trouble)?;
        self.hold_to(&mut thread, &caller.me);

        self.create_with_message(
            &mut thread,
            message,
            StartedBy::Coordinator,
            (picked_model.clone(), picked_effort.clone()),
            |_| Ok(Vec::new()),
        )
        .map_err(trouble)?;
        let have_it = match wire(thread.id.as_str()).filter(|_| forwarded) {
            Some(id) => self.was_forwarded(project, id),
            None => Vec::new(),
        };
        if let Err(err) = self.begin_waiting(&thread.id).await {
            tracing::warn!(thread = %thread.id, err = %err.message, "a thread wasn't started");
            if let Err(err) = self.delete_thread(&thread.id).await {
                tracing::warn!(thread = %thread.id, err = %err.message, "it wasn't deleted either");
            }
            return Err(Problem::NotStarted.into());
        }

        let caller = self.caller(&caller.me.id).map_err(trouble)?;
        self.say_who_has_it(&caller, &have_it).await;
        let thread = self.load_thread(&thread.id).map_err(trouble)?;
        let place = caller.place(&thread);
        let is_copied = |folder: &str| match &thread.workspace {
            ThreadWorkspace::Local => false,
            ThreadWorkspace::Workbench { parts, .. } => {
                (parts.iter()).any(|part| part.copy.is_some() && part.folder == folder)
            }
            _ => true,
        };
        let folders = caller.project.folders.iter().map(|folder| &folder.path);
        let copied: Vec<_> = folders.filter(|folder| is_copied(folder)).collect();
        let mut files = self.uncommitted(copied.iter().map(PathBuf::from)).await;
        let left_out: Vec<_> = (copied.into_iter())
            .filter_map(|folder| Some((folder.clone(), files.remove(Path::new(folder))?)))
            .collect();
        let other_folders = left_out.len().saturating_sub(1);
        let started = words::Started {
            thread: number(&thread),
            agent: agent(&thread.harness),
            nothing_to_copy: is_apart && !thread.workspace.is_apart(),
            uncommitted: (left_out.into_iter().next()).map(|(folder, files)| words::Uncommitted {
                folder,
                files,
                other_folders,
            }),
            place,
            forwarded,
            has_task,
            waits_for_memory: self.turns.is_held(&thread.id),
            model: picked_model,
            effort: picked_effort,
        };
        Ok(words::started(&started, nonce()))
    }

    /// The new `thread` gets no more rights than `me`, whose agent starts it.
    fn hold_to(&self, thread: &mut Thread, me: &Thread) {
        let usual = thread.permission_mode;
        // What `me` has is the most: not left to the agent, which could find
        // itself a freer one with another model.
        thread.mode_open = false;
        if thread.harness != me.harness {
            // Left unset, another agent would go by its own habits.
            let mine = thread_level(me.permission_mode);
            thread.permission_mode = Some(mine.min(thread_level(usual)));
            return;
        }
        let mine = me.permission_mode.filter(|_| !me.mode_unsure);
        let is_less = matches!((usual, mine), (Some(usual), Some(mine)) if usual < mine);
        if !is_less {
            thread.permission_mode = me.permission_mode;
            thread.mode_id.clone_from(&me.mode_id);
            thread.mode_unsure = me.mode_unsure;
        }
    }

    /// The thread and its first message are written down in one stroke.
    /// `also`: what goes with it, about the thread that has its number.
    fn create_with_message(
        &self,
        thread: &mut Thread,
        message: Outgoing,
        by: StartedBy,
        picked: (Option<String>, Option<String>),
        also: impl FnOnce(&Thread) -> CoreResult<Vec<Event>>,
    ) -> CoreResult<()> {
        let refused = |why: Problem| ErrorBody::new(ErrorCode::Conflict, Refusal::from(why).0);
        // Each has its number before the next one comes.
        let _starting = lock(&self.starting_threads);
        let project = self.project(&thread.project_id);
        let project = project.map_err(|_| refused(Problem::ProjectGone))?;
        thread.role = self.role_in(&project, by)?;
        self.seat_new(&project, thread);
        let (picked_model, picked_effort) = picked;
        if let Some(model) = picked_model {
            thread.model = Some(model);
            thread.own_model = true;
        }
        if let Some(effort) = picked_effort {
            thread.effort = Some(effort);
            thread.effort_inherited = false;
        }
        let also = also(thread)?;
        let created = Event::ThreadCreated {
            thread: thread.clone(),
        };
        let queued = Event::QueueUpdated {
            thread_id: thread.id.clone(),
            queue: vec![QueuedMessage {
                id: self.next_queued_id(),
                text: message.text,
                attachments: message.attachments,
                queued_at_ms: now_ms(),
                from: message.from,
                most: message.most,
                is_held: false,
            }],
        };
        let events = [created, queued].into_iter().chain(also).collect();
        self.commit(events).map(|_| ())
    }

    // MARK: Writing to each other

    /// Counts a message from `me` to `to` in the same project, if it may go.
    fn may_send(&self, me: &Thread, to: &ThreadId, text: &str) -> Result<(), Unsent> {
        let id = |id: &str| wire(id).unwrap_or(aere_wire::Id::from(Uuid::nil()));
        let from = aere_inbox::Sender {
            chat: id(me.id.as_str()),
            side: id(me.project_id.as_str()),
            is_coordinator: me.is_coordinator(),
        };
        self.talk(|talk, now| talk.send(now, from, id(to.as_str()), None, text))
    }

    /// The files that nobody committed, by the folders that have any. A folder
    /// that git can't say in time has none.
    pub(crate) async fn uncommitted(
        &self,
        folders: impl IntoIterator<Item = PathBuf>,
    ) -> HashMap<PathBuf, Vec<String>> {
        let patience = self.opts().git_wait;
        let mut looks = tokio::task::JoinSet::new();
        for folder in folders {
            let turns = self.git_looks.clone();
            looks.spawn(async move {
                let turn = turns.acquire_owned().await;
                let look = blocking(move || {
                    // Kept until git is over, also when nobody waits any more.
                    let _turn = turn;
                    let files = loft_git::worktree::uncommitted(&folder, patience)?;
                    Ok((!files.is_empty()).then_some((folder, files)))
                });
                look.await.ok().flatten()
            });
        }
        let mut found = HashMap::new();
        // A disk that doesn't answer keeps nobody waiting. (Those that came
        // after ones that git was ended for have as long again.)
        let all = async {
            while let Some(look) = looks.join_next().await {
                found.extend(look.ok().flatten());
            }
        };
        let _ = tokio::time::timeout(2 * patience, all).await;
        found
    }

    /// The threads of `project` wrote as much as they may before the person
    /// writes.
    fn too_many_exchanges(&self, project: &ProjectId) -> Refusal {
        let count = wire(project.as_str())
            .map(|project| self.talk(|talk, _| talk.exchanges(project)))
            .unwrap_or_default();
        Problem::TooManyExchanges(count).into()
    }

    fn did_not_arrive(&self, me: &ThreadId, to: &ThreadId) {
        if let (Some(me), Some(to)) = (wire(me.as_str()), wire(to.as_str())) {
            self.talk(|talk, _| talk.did_not_arrive(me, to));
        }
    }

    /// Whether it waits there for a turn to end.
    async fn deliver(self: &Arc<Self>, to: &ThreadId, message: Outgoing) -> CoreResult<bool> {
        // Its own refusals say "conflict" too, and mean something else here.
        let ready = self.ensure_workspace(to, &message.text).await;
        ready.map_err(|err| internal(err.message))?;
        let room = Room::Queue(limits::QUEUED);
        let sent = self.thread_call(to, |reply| ThreadCmd::Deliver {
            message,
            room,
            step: None,
            reply,
        });
        let sent = sent.await.map_err(|err| {
            // Neither is a project that was put away a line that is full.
            match self.check_thread_goes_on(to) {
                Err(why) => internal(why.message),
                Ok(()) => err,
            }
        })?;
        Ok(matches!(sent, Response::Json { value } if value["waits"] == true))
    }

    async fn write_to_thread(
        self: &Arc<Self>,
        caller: &Caller,
        id: aere_tools::ThreadId,
        text: String,
        forward: bool,
    ) -> Done {
        let to = caller.thread(id)?;
        if to.id == caller.me.id {
            return Err(Problem::ItsYou.into());
        }
        // The person may have given it more since.
        self.check_agent_reaches(&caller.me.id, to, "the thread it writes to")
            .map_err(trouble)?;
        let most = Some(writer(&caller.me));
        let text = plain(&text);
        let project = &caller.project.id;
        let message = if forward {
            let persons = self.to_forward(project, Some(&to.id));
            let persons = persons.map_err(|why| unforwarded(why, Some(to)))?;
            Outgoing {
                from: Some(MessageFrom::Forwarded {
                    note: (!text.is_empty()).then(|| text.clone()),
                    also_in: caller.numbers(&self.has_been_forwarded(project)),
                }),
                most,
                ..persons
            }
        } else {
            Outgoing {
                text: text.clone(),
                attachments: Vec::new(),
                from: Some(if caller.me.is_coordinator() {
                    MessageFrom::Coordinator
                } else {
                    MessageFrom::Thread {
                        number: caller.me.number().unwrap_or_default(),
                    }
                }),
                most,
                lifted: None,
                answers: None,
                is_typed: false,
                with_others: Vec::new(),
            }
        };
        let counted = if forward {
            format!("{}\n{text}", message.text)
        } else {
            text.clone()
        };
        match self.may_send(&caller.me, &to.id, &counted) {
            Ok(()) => {}
            Err(Unsent::Repeat) => return Ok(words::already_sent(id)),
            Err(Unsent::TooFast) => return Err(Problem::SentTooMany.into()),
            Err(_) => return Err(self.too_many_exchanges(&caller.project.id)),
        }
        let wire = wire(to.id.as_str()).filter(|_| forward);
        let have_it = match wire {
            Some(to) => self.was_forwarded(project, to),
            None => Vec::new(),
        };
        match self.deliver(&to.id, message).await {
            Ok(waits) => {
                self.say_who_has_it(caller, &have_it).await;
                self.show_sent(&caller.me, to, &text, forward).await;
                Ok(words::sent(id, waits, forward && !text.is_empty()))
            }
            Err(err) => {
                self.did_not_arrive(&caller.me.id, &to.id);
                if let Some(to) = wire {
                    self.was_not_forwarded(project, to);
                }
                Err(match err.code {
                    _ if is_line_full(&err) => Problem::QueueFull(id),
                    _ => Problem::CantWake(id),
                }
                .into())
            }
        }
    }

    async fn ask_coordinator(self: &Arc<Self>, caller: &Caller, question: String) -> Done {
        let to = self
            .coordinator_of(&caller.project.id)
            .and_then(|id| self.load_thread(&id).ok())
            .filter(Thread::is_started)
            .ok_or(Problem::NoCoordinator)?;
        let text = plain(&question);
        match self.may_send(&caller.me, &to.id, &text) {
            Ok(()) => {}
            Err(Unsent::Repeat) => return Ok(words::already_asked_coordinator()),
            Err(Unsent::TooFast) => return Err(Problem::SentTooMany.into()),
            Err(_) => return Err(self.too_many_exchanges(&caller.project.id)),
        }
        let message = Outgoing {
            text,
            attachments: Vec::new(),
            from: Some(MessageFrom::Thread {
                number: caller.me.number().unwrap_or_default(),
            }),
            // A thread mostly has less than its coordinator, and asks it all
            // the same: what it writes is marked as an agent's.
            most: None,
            lifted: None,
            answers: None,
            is_typed: false,
            with_others: Vec::new(),
        };
        match self.deliver(&to.id, message).await {
            Ok(_) => Ok(words::asked_coordinator()),
            Err(err) => {
                self.did_not_arrive(&caller.me.id, &to.id);
                Err(if err.code == ErrorCode::Conflict {
                    Problem::CoordinatorQueueFull
                } else {
                    Problem::CantWakeCoordinator
                }
                .into())
            }
        }
    }

    // MARK: Ending

    /// The threads that got the same message of the person's say so of each other.
    async fn say_who_has_it(self: &Arc<Self>, caller: &Caller, have_it: &[aere_wire::Id]) {
        /// To more of them it isn't said: each would be written again for
        /// every new one.
        const MOST: usize = 20;
        if !(2..=MOST).contains(&have_it.len()) {
            return;
        }
        let all = caller.numbers(have_it);
        for thread in &caller.threads {
            if !wire(thread.id.as_str()).is_some_and(|id| have_it.contains(&id)) {
                continue;
            }
            let to = all.clone();
            let told = self.thread_call(&thread.id, |reply| ThreadCmd::AlsoWent { to, reply });
            if let Err(err) = told.await {
                tracing::warn!(thread = %thread.id, err = %err.message, "it doesn't say who else has the message");
            }
        }
    }

    /// The line in the coordinator's chat about what it wrote to a thread of its project.
    async fn show_sent(self: &Arc<Self>, me: &Thread, to: &Thread, text: &str, forwarded: bool) {
        let (true, Some(thread)) = (me.is_coordinator(), wire(to.id.as_str())) else {
            return;
        };
        let name = format!("t{} \u{b7} {}", to.number().unwrap_or_default(), to.title);
        let name = one_line(&name, 2 * limits::THREAD_TITLE);
        let kind = match forwarded {
            true => CardKind::Forwarded { thread, name },
            false => CardKind::Asked {
                thread,
                name,
                text: one_line(text, SHOWN),
            },
        };
        let shown = self.thread_call(&me.id, |reply| ThreadCmd::NewCard { kind, reply });
        // (It went, whether the person sees that here or not.)
        if let Err(err) = shown.await {
            tracing::warn!(thread = %me.id, err = %err.message, "no line about a message");
        }
    }

    async fn resolve_for_agent(
        self: &Arc<Self>,
        caller: &Caller,
        id: aere_tools::ThreadId,
        stop: bool,
    ) -> Done {
        let thread = caller.thread(id)?;
        if thread.is_resolved() {
            return Ok(words::already_resolved(id));
        }
        // Only the person has a thread at work stopped, and only what they
        // write themselves says so.
        let stop = stop && self.works_for_person(&caller.me.id);
        let ran = lock(&self.threads).contains_key(&thread.id);
        let resolved = self.thread_call(&thread.id, |reply| ThreadCmd::Resolve {
            resolved: true,
            stop,
            by_agent: true,
            step: None,
            reply,
        });
        match resolved.await {
            Ok(_) => Ok(words::resolved(id, ran)),
            Err(err) if err.code == ErrorCode::Conflict => Err(Problem::AtWork {
                thread: id,
                waits_for_person: self.state_of(thread).is_ok_and(|(_, asks, _)| asks),
            }
            .into()),
            Err(_) => Err(Problem::CantResolve(id).into()),
        }
    }

    async fn reopen_for_agent(self: &Arc<Self>, caller: &Caller, id: aere_tools::ThreadId) -> Done {
        let thread = caller.thread(id)?;
        if !thread.is_resolved() {
            return Ok(words::not_resolved(id));
        }
        let reopened = self.thread_call(&thread.id, |reply| ThreadCmd::Resolve {
            resolved: false,
            stop: false,
            by_agent: true,
            step: None,
            reply,
        });
        reopened.await.map_err(trouble)?;
        Ok(words::reopened(id))
    }

    async fn report(
        self: &Arc<Self>,
        caller: &Caller,
        text: &str,
        done: bool,
        stuck: bool,
    ) -> Done {
        // One that can't go on isn't done.
        let done = done && !stuck;
        let left = match done {
            true => {
                let copies = copies_of(&caller.me);
                let mut files = self.uncommitted(copies.clone()).await;
                let its = copies.iter().filter_map(|copy| files.remove(copy));
                its.flatten().collect()
            }
            false => Vec::new(),
        };
        // Said once: it may have its reasons.
        let is_held = !left.is_empty() && self.first_told_uncommitted(&caller.me.id);
        let is_done = done && !is_held;
        let outlook = match (stuck, is_done) {
            (true, _) => Outlook::Stuck,
            (false, true) => Outlook::Done,
            (false, false) => Outlook::GoesOn,
        };
        let text = plain(text);
        let taken = self.take_report(&caller.me.id, &text, outlook);
        if taken == Reported::Taken {
            let shown = self.thread_call(&caller.me.id, |reply| ThreadCmd::HasReported {
                text,
                is_done,
                reply,
            });
            if let Err(err) = shown.await {
                tracing::warn!(thread = %caller.me.id, err = %err.message, "no line about a report");
            }
        }
        match taken {
            Reported::Taken | Reported::Repeat if is_held => {
                Ok(words::reported_not_done(&left, nonce()))
            }
            Reported::Taken => Ok(words::reported(done)),
            Reported::Repeat => Ok(words::already_reported(done)),
            Reported::TooMany => Err(Problem::ReportedTooMany.into()),
            Reported::Empty | Reported::NoThread => Err(Problem::NoSuchThread.into()),
        }
    }

    pub(crate) fn answer_notify(&self, id: &RequestId, decision: DecisionKind) {
        if let Some(sender) = lock(&self.notify_asks).remove(id) {
            let _ = sender.send(decision);
        }
    }

    fn notify_rate_guard(&self, key: &str, record: bool) -> Result<(), String> {
        let now = now_ms();
        let mut times = lock(&self.notify_times);
        times.retain(|_, stamps| {
            stamps.retain(|at| *at <= now && now - *at < 3_600_000);
            !stamps.is_empty()
        });
        let stamps = times.entry(key.to_owned()).or_default();
        if let Some(last) = stamps.last().copied() {
            let elapsed = now - last;
            if elapsed < 15_000 {
                let wait = u64::try_from(15_000 - elapsed)
                    .unwrap_or_default()
                    .div_ceil(1_000)
                    .max(1);
                return Err(format!(
                    "Wait {wait} s before sending another notification from this chat."
                ));
            }
        }
        if stamps.len() >= 10 {
            return Err("Reached the limit of 10 notifications per hour for this chat.".into());
        }
        if record {
            stamps.push(now);
        }
        Ok(())
    }

    async fn notify_person(&self, caller: &Caller, message: String, title: Option<String>) -> Done {
        if self
            .project(&caller.project.id)
            .map_or(caller.project.is_muted, |project| project.is_muted)
        {
            return Ok(words::notify_muted());
        }
        let key = caller.me.id.as_str().to_owned();
        if let Err(why) = self.notify_rate_guard(&key, false) {
            return Ok(words::notify_rate_limited(&why));
        }
        let title = title
            .filter(|title| !title.is_empty())
            .unwrap_or_else(|| one_line(&caller.project.name, limits::NOTIFY_TITLE));
        let id = RequestId::new();
        let request = RuntimeRequest {
            id: id.clone(),
            thread_id: caller.me.id.clone(),
            turn_id: None,
            item_id: None,
            kind: RequestKind::ToolApproval,
            title: format!("Send notification: {title}"),
            detail: serde_json::json!({
                loft_protocol::ASKED_WITH: loft_protocol::NOTIFY_PERSON,
                "message": message,
            }),
            options: vec![DecisionKind::AllowOnce, DecisionKind::Deny],
            status: RequestStatus::Open,
            decision: None,
            opened_at_ms: now_ms(),
            reply: None,
        };
        let (sender, receiver) = tokio::sync::oneshot::channel();
        lock(&self.notify_asks).insert(id.clone(), sender);
        if let Err(err) = self.commit(vec![Event::RequestOpened { request }]) {
            lock(&self.notify_asks).remove(&id);
            return Err(trouble(err));
        }
        let decision = receiver.await.unwrap_or(DecisionKind::Deny);
        if decision != DecisionKind::AllowOnce {
            return Err(Refusal(
                "Notification denied: the person did not approve sending it.".into(),
            ));
        }
        if self
            .project(&caller.project.id)
            .map_or(caller.project.is_muted, |project| project.is_muted)
        {
            return Ok(words::notify_muted());
        }
        if let Err(why) = self.notify_rate_guard(&key, true) {
            return Ok(words::notify_rate_limited(&why));
        }
        let event = Event::NoticeShown {
            project_id: caller.project.id.clone(),
            thread_id: Some(caller.me.id.clone()),
            key: format!("notify.{}", Uuid::new_v4()),
            title,
            body: message,
        };
        self.commit(vec![event]).map_err(trouble)?;
        Ok(words::notified())
    }

    async fn ask_the_person(self: &Arc<Self>, caller: &Caller, asked: PersonQuestion) -> Done {
        let option = |label: String| QuestionOption {
            label,
            description: String::new(),
        };
        let question = Question {
            id: "answer".to_owned(),
            header: asked.header.unwrap_or_default(),
            question: asked.question,
            options: asked.options.into_iter().map(option).collect(),
            multi_select: asked.multi_select,
            allow_other: true,
            secret: false,
        };
        let asked = self.thread_call(&caller.me.id, |reply| ThreadCmd::AskPerson {
            question,
            reply,
        });
        match asked.await {
            Ok(_) => Ok(words::asked_person()),
            Err(err) if err.code == ErrorCode::Conflict => Err(Problem::QuestionsFull.into()),
            Err(err) => Err(trouble(err)),
        }
    }
}

impl Core {
    /// Where a thread that an agent asked for works: apart, if its project
    /// has that so or the agent `asked` for it. (There has to be something to
    /// copy: without folders each thread has its own anyway.)
    fn place_apart(
        &self,
        thread: &mut Thread,
        project: &Project,
        asked: Option<Workplace>,
    ) -> CoreResult<bool> {
        if project.folders.is_empty() {
            return Ok(false);
        }
        let set = match project.folders.iter().any(|f| f.own_copy) {
            false => Separation::Folder,
            true => Separation::OwnCopy,
        };
        let asked = asked.map(|place| match place {
            Workplace::OwnCopy => Separation::OwnCopy,
            Workplace::ProjectFolder => Separation::Folder,
        });
        let wanted = separation(set, asked, aere_inbox::StartedBy::Agent);
        let is_apart = wanted == Separation::OwnCopy;
        if wanted != set {
            let place = self.place_in(project, &thread.id, Some(is_apart))?;
            self.say_at_start(&thread.id, place.notice.clone());
            place.give_to(thread);
        }
        Ok(is_apart)
    }
}

/// Whether a project with `name` is meant by `said`: a name as an answer gave
/// it, which has no double quotation marks and may be cut.
fn is_called(name: &str, said: &str) -> bool {
    let same = |text: &str| {
        let is_mark = |c: char| {
            matches!(
                c,
                '"' | '\'' | '«' | '»' | '\u{2018}'..='\u{201f}' | '\u{2033}' | '\u{ff02}'
            )
        };
        let text = one_line(text, usize::MAX).replace(is_mark, "'");
        text.trim().to_lowercase()
    };
    let (name, said) = (same(name), same(said));
    match said.strip_suffix('…') {
        Some(start) if start.chars().count() >= 40 => name.starts_with(start.trim_end()),
        _ => name == said,
    }
}
