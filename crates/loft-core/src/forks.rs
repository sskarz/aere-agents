// Changed for Aere Agents.
//! Forks (ADR-0011): same harness → the provider's native fork; another
//! harness → a deterministic handoff digest saved as inherited context.
//! By default the fork gets its own worktree from the parent's current
//! state, so conversation and code start from the same point.

use crate::worktrees::{blocking, slug_or};
use crate::{Core, CoreResult, handoff};
use loft_git::worktree as wt;
use loft_protocol::{
    DiffScope, ErrorBody, ErrorCode, Event, ForkKind, ForkSource, HarnessId, Item, ItemBody,
    ItemId, ItemStatus, Response, StartedBy, Thread, ThreadId, ThreadParent, ThreadStatus,
    ThreadWorkspace, Turn, TurnId,
};
use loft_store::now_ms;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub(crate) fn harness_display(h: &HarnessId) -> String {
    match h.as_str() {
        HarnessId::CLAUDE => "Claude Code".into(),
        HarnessId::CODEX => "Codex".into(),
        HarnessId::OPENCODE => "OpenCode".into(),
        HarnessId::ANTIGRAVITY => "Antigravity".into(),
        HarnessId::COPILOT => "GitHub Copilot".into(),
        other => {
            let mut c = other.chars();
            c.next()
                .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
                .unwrap_or_default()
        }
    }
}

/// How deep agents may spawn agents (a spawned thread's spawned thread…).
const MAX_SPAWN_DEPTH: usize = 3;
/// How many spawned threads one thread may have running at once.
const MAX_RUNNING_CHILDREN: usize = 8;

/// What an agent asked for when spawning a thread.
pub(crate) struct SpawnSpec {
    pub from: ThreadId,
    pub prompt: String,
    pub title: Option<String>,
    pub harness: Option<HarnessId>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub permission_mode: Option<loft_protocol::PermissionMode>,
    pub worktree: bool,
    pub top_level: bool,
    pub chat: bool,
}

fn is_summary(item: &Item) -> bool {
    matches!(item.body, ItemBody::ContextSummary { .. })
}

fn summary(item: Item) -> Option<String> {
    match item.body {
        ItemBody::ContextSummary { text } => Some(text),
        _ => None,
    }
}

/// What `chat` has from the one it was forked from: before all else.
fn summary_item(chat: &ThreadId, text: String) -> Item {
    Item {
        id: ItemId::new(),
        thread_id: chat.clone(),
        turn_id: None,
        ordinal: 0,
        status: ItemStatus::Completed,
        body: ItemBody::ContextSummary { text },
        updated_at_ms: now_ms(),
        parent_id: None,
        started_at_ms: None,
    }
}

/// Of a chat's `items`, those up to the end of its turn `last`.
fn through(turns: &[Turn], items: Vec<Item>, last: &Turn) -> Vec<Item> {
    let kept: HashSet<_> = (turns.iter())
        .filter(|t| t.ordinal <= last.ordinal)
        .map(|t| t.id.clone())
        .collect();
    let is_in = |i: &Item| i.turn_id.as_ref().is_none_or(|t| kept.contains(t));
    items.into_iter().filter(is_in).collect()
}

/// Whether a turn runs in it, or waits for the person.
pub(crate) fn is_busy(thread: &Thread) -> bool {
    matches!(
        thread.status,
        ThreadStatus::Running | ThreadStatus::WaitingApproval
    )
}

impl Core {
    /// Refuse one more running thread to `parent`'s agent if so many of
    /// those it started run already.
    pub(crate) fn check_running_children(&self, parent: &ThreadId) -> CoreResult<()> {
        let running = self
            .with_store(|s| s.threads())?
            .iter()
            .filter(|t| {
                t.parent
                    .as_ref()
                    .is_some_and(|p| &p.thread_id == parent && p.kind == ForkKind::Spawned)
                    && is_busy(t)
            })
            .count();
        if running >= MAX_RUNNING_CHILDREN {
            return Err(ErrorBody::new(
                ErrorCode::BadRequest,
                format!("{running} spawned threads are still running; wait for some first"),
            ));
        }
        Ok(())
    }

    /// Orchestration: `spec.from`'s agent starts another thread. Unless
    /// asked otherwise it gets the same agent, model, effort and
    /// permissions, and works in the same checkout.
    pub(crate) async fn spawn_thread(self: &Arc<Self>, spec: SpawnSpec) -> CoreResult<Response> {
        let bad = |m: String| ErrorBody::new(ErrorCode::BadRequest, m);
        let prompt = spec.prompt.trim().to_owned();
        if prompt.is_empty() {
            return Err(bad("prompt is empty".into()));
        }
        let (parent, threads) = self.with_store(|s| Ok((s.thread(&spec.from)?, s.threads()?)))?;
        let parent =
            parent.ok_or_else(|| ErrorBody::new(ErrorCode::NotFound, "thread not found"))?;
        self.check_not_archived(&self.project(&parent.project_id)?)?;
        // Agents spawning agents spawning agents… stops somewhere.
        let mut depth = 0;
        let mut at = parent.parent.clone();
        while let Some(p) = at.filter(|p| p.kind == ForkKind::Spawned) {
            depth += 1;
            at = threads
                .iter()
                .find(|t| t.id == p.thread_id)
                .and_then(|t| t.parent.clone());
        }
        if depth + 1 > MAX_SPAWN_DEPTH {
            return Err(bad(format!(
                "spawned threads may not nest deeper than {MAX_SPAWN_DEPTH}"
            )));
        }
        self.check_running_children(&parent.id)?;
        let harness = spec.harness.unwrap_or_else(|| parent.harness.clone());
        if self.harness(&harness).is_none() {
            return Err(bad(format!("unknown agent `{harness}`")));
        }
        // Never more than the spawning thread's own mode: its agent's tools
        // here can run without a question (`agent_limits`).
        let same = harness == parent.harness;
        let permission_mode = match spec.permission_mode {
            Some(wanted) => {
                self.check_agent_grants(&parent.id, wanted, "the new thread")?;
                Some(wanted)
            }
            None if same => parent.permission_mode,
            // Left unset, another agent would go by its own habits.
            None => {
                let have = crate::agent_limits::thread_level(parent.permission_mode);
                Some(have.min(self.mode_or_default(&harness, parent.permission_mode)))
            }
        };
        let mode_unsure = same && spec.permission_mode.is_none() && parent.mode_unsure;
        // The parent's own mode by the agent's name for it, for the same agent.
        let mode_id = (same && spec.permission_mode.is_none())
            .then(|| parent.mode_id.clone())
            .flatten();
        let (default_model, _, default_effort) = crate::thread_defaults(&self.config(), &harness);
        let model = spec.model.or_else(|| {
            if same {
                parent.model.clone()
            } else {
                default_model
            }
        });
        let effort = spec.effort.or_else(|| {
            if same {
                parent.effort.clone()
            } else {
                default_effort
            }
        });
        let id = ThreadId::new();
        // A chat: a folder and a thread of its own.
        let elsewhere = if spec.chat {
            let chats = self.chats_project()?;
            Some((chats, self.place_of_chat(&id, None, false)?))
        } else {
            None
        };
        let detached = spec.top_level || elsewhere.is_some();
        let (project_id, folder, cwd, workspace) = match elsewhere {
            Some((project, place)) => (project.id, place.folder, place.cwd, place.workspace),
            None if spec.worktree => {
                let (cwd, workspace) = self.fork_workspace(&parent, &id, None).await?;
                (
                    parent.project_id.clone(),
                    parent.folder.clone(),
                    cwd,
                    workspace,
                )
            }
            None => (
                parent.project_id.clone(),
                parent.folder.clone(),
                parent.cwd.clone(),
                parent.workspace.clone(),
            ),
        };
        let title = spec
            .title
            .map(|t| crate::agent_limits::one_line(&t, 200))
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| {
                let line = prompt.lines().next().unwrap_or(&prompt).trim();
                let mut t: String = line.chars().take(60).collect();
                if line.chars().count() > 60 {
                    t.push('…');
                }
                t
            });
        let now = now_ms();
        let thread = Thread {
            id: id.clone(),
            project_id,
            title,
            harness,
            cwd,
            folder,
            model,
            permission_mode,
            mode_id,
            // What the parent has is the most: not left to the agent, which
            // could find itself a freer one with another model.
            mode_open: false,
            mode_unsure,
            effort,
            native_session_id: None,
            status: ThreadStatus::Idle,
            created_at_ms: now,
            updated_at_ms: now,
            workspace,
            parent: Some(ThreadParent {
                thread_id: parent.id.clone(),
                turn_id: None,
                kind: ForkKind::Spawned,
                detached,
                source: None,
            }),
            slash_commands: Vec::new(),
            command_info: Vec::new(),
            started_at_ms: None,
            draft: None,
            waiting_on: Vec::new(),
            stopped_at_ms: None,
            limit: None,
            low: None,
            ran_low: false,
            left: None,
            starts_again: false,
            waits_for_person: false,
            used_at_ms: None,
            is_unread: false,
            automation_id: None,
            pull_request: None,
            landed: false,
            suggestion: None,
            handover: None,
            harness_sessions: Default::default(),
            role: None,
            doing: None,
            own_model: false,
        };
        self.commit(vec![Event::ThreadCreated {
            thread: thread.clone(),
        }])?;
        // (Not through `handle`, which may be what called this: it is so large
        // that two of them don't fit on a test's stack.)
        Box::pin(self.person_sends(&id, prompt, Vec::new(), crate::Way::Send, None)).await?;
        let thread = self.with_store(|s| s.thread(&id))?.unwrap_or(thread);
        Ok(Response::Thread { thread })
    }

    /// What a fork of `thread` for `agent`, through its turn `turn`, goes on
    /// from: the agent's session, or, as long as `thread` is itself a fork
    /// that hasn't begun, what that goes on from.
    pub(crate) fn fork_source(
        &self,
        thread: &Thread,
        agent: &HarnessId,
        turn: Option<&TurnId>,
    ) -> CoreResult<Option<ForkSource>> {
        let session = thread.harness_sessions.get(agent.as_str());
        let now = (thread.harness == *agent).then_some(thread.native_session_id.as_ref());
        let id = session.and_then(|s| s.native_session_id.as_ref());
        let Some(id) = id.or(now.flatten()) else {
            let from = thread.parent.as_ref().and_then(|p| p.source.as_deref());
            return Ok(from.filter(|from| from.harness == *agent).cloned());
        };
        let turns = self.with_store(|s| s.turns(&thread.id))?;
        let last = turn.and_then(|turn| turns.into_iter().find(|t| t.id == *turn));
        // It wasn't this agent's: where that is in its session, nobody knows.
        if (last.as_ref()).is_some_and(|t| t.harness.as_ref().is_some_and(|its| its != agent)) {
            return Ok(None);
        }
        Ok(Some(ForkSource {
            harness: agent.clone(),
            native_session_id: id.clone(),
            native_turn: last.and_then(|turn| turn.native_turn),
            had_mode: thread.permission_mode.is_some() || session.is_some_and(|s| s.left_mode),
            instructions: session.and_then(|s| s.instructions.clone()),
        }))
    }

    /// For the first session of `fork`, a native one: what it goes on from.
    pub(crate) fn native_fork_source(&self, fork: &Thread) -> Option<ForkSource> {
        let parent = fork.parent.as_ref()?;
        if fork.native_session_id.is_some() || parent.kind != ForkKind::Native {
            return None;
        }
        let kept = parent.source.as_deref();
        match kept.filter(|source| source.harness == fork.harness) {
            Some(kept) => Some(self.source_now(parent, kept.clone())),
            None => self.source_there(parent, &fork.harness),
        }
    }

    /// The parent's session with `agent` as it is now, also while Undo can
    /// bring the parent back.
    fn source_there(&self, parent: &ThreadParent, agent: &HarnessId) -> Option<ForkSource> {
        let there = self.with_store(|s| s.thread_even_aside(&parent.thread_id));
        let turn = parent.turn_id.as_ref();
        self.fork_source(&there.ok()??, agent, turn).ok()?
    }

    /// `source` with what the parent came to know after the fork was made.
    fn source_now(&self, parent: &ThreadParent, mut source: ForkSource) -> ForkSource {
        if let Some(now) = self.source_there(parent, &source.harness) {
            source.had_mode |= now.had_mode;
            // It may have been at that turn then.
            if now.native_session_id == source.native_session_id && now.native_turn.is_some() {
                source.native_turn = now.native_turn;
            }
        }
        source
    }

    /// The chat that `fork` is from goes for good: what its first agent still
    /// needs of that, if it has something else or nothing.
    pub(crate) fn source_to_keep(&self, fork: &Thread) -> Option<ForkSource> {
        let parent = fork.parent.as_ref()?;
        let had = parent.source.as_deref();
        let source = match had {
            Some(had) => Some(self.source_now(parent, had.clone())),
            None => self.native_fork_source(fork),
        }?;
        (had != Some(&source)).then_some(source)
    }

    /// What `fork`, a native one, is to have for an agent that wasn't in the
    /// chat it is from, if it has nothing like that yet. `goes`: that chat
    /// can't be read any more after this.
    pub(crate) fn summary_to_add(&self, fork: &Thread, goes: bool) -> CoreResult<Option<Item>> {
        let is_native = (fork.parent.as_ref()).is_some_and(|p| p.kind == ForkKind::Native);
        let has = |s: &mut loft_store::Store| Ok(s.items(&fork.id)?.iter().any(is_summary));
        if !is_native || self.with_store(has)? {
            return Ok(None);
        }
        let text = self.inherited(fork, goes)?;
        Ok(text.map(|text| summary_item(&fork.id, text)))
    }

    /// What another agent is told of the chat that `fork` is from.
    fn inherited(&self, fork: &Thread, goes: bool) -> CoreResult<Option<String>> {
        let items = self.with_store(|s| s.items(&fork.id))?;
        if let Some(text) = items.into_iter().find_map(summary) {
            return Ok(Some(text));
        }
        let parent = fork.parent.as_ref();
        let Some(parent) = parent.filter(|p| p.kind == ForkKind::Native) else {
            return Ok(None);
        };
        let from = self.with_store(|s| s.thread_even_aside(&parent.thread_id))?;
        let Some(from) = from else { return Ok(None) };
        // (That one is itself a fork that hadn't begun then.)
        let Some(turn) = &parent.turn_id else {
            return self.inherited(&from, goes);
        };
        let (turns, items) = self.with_store(|s| Ok((s.turns(&from.id)?, s.items(&from.id)?)))?;
        let items = handoff::without_held(&turns, items);
        let items = match turns.iter().find(|t| t.id == *turn) {
            Some(last) => through(&turns, items, last),
            None => items,
        };
        let items = self.with_inherited(&from, items)?;
        let name = harness_display(&from.harness);
        Ok((!items.is_empty()).then(|| handoff::digest(&from, &name, &items, &[], goes)))
    }

    /// The `items` of `chat`, after what it has from the one it is from.
    fn with_inherited(&self, chat: &Thread, mut items: Vec<Item>) -> CoreResult<Vec<Item>> {
        if !items.iter().any(is_summary)
            && let Some(text) = self.inherited(chat, false)?
        {
            items.insert(0, summary_item(&chat.id, text));
        }
        Ok(items)
    }

    pub(crate) async fn fork_thread(
        self: &Arc<Self>,
        parent_id: &ThreadId,
        harness: Option<HarnessId>,
        share_workspace: bool,
        at_turn: Option<loft_protocol::TurnId>,
    ) -> CoreResult<Response> {
        let parent = self
            .with_store(|s| s.thread(parent_id))?
            .ok_or_else(|| ErrorBody::new(ErrorCode::NotFound, "thread not found"))?;
        self.check_not_archived(&self.project(&parent.project_id)?)?;
        let harness = harness.unwrap_or_else(|| parent.harness.clone());
        let Some(h) = self.harness(&harness) else {
            return Err(ErrorBody::new(
                ErrorCode::BadRequest,
                format!("unknown harness `{harness}`"),
            ));
        };
        let (turns, items) = self.with_store(|s| Ok((s.turns(parent_id)?, s.items(parent_id)?)))?;
        // Forking from an earlier turn: the conversation and files as they
        // were when it ended.
        let at = match &at_turn {
            Some(id) => Some(
                turns
                    .iter()
                    .find(|t| &t.id == id)
                    .cloned()
                    .ok_or_else(|| ErrorBody::new(ErrorCode::NotFound, "turn not found"))?,
            ),
            None => None,
        };
        let at = at.filter(|t| turns.last().map(|l| &l.id) != Some(&t.id));
        let items = handoff::without_held(&turns, items);
        let items = match &at {
            Some(at) => through(&turns, items, at),
            None => items,
        };
        let source_harness = at
            .as_ref()
            .and_then(|t| t.harness.as_ref())
            .or_else(|| turns.last().and_then(|t| t.harness.as_ref()))
            .unwrap_or(&parent.harness);
        let through = at.as_ref().or(turns.last()).map(|turn| turn.id.clone());
        // A native fork from an earlier turn needs the agent's marker for it.
        let can_be_native = harness == *source_harness
            && h.capabilities().native_fork
            && at.as_ref().is_none_or(|t| t.native_turn.is_some());
        let source = match can_be_native {
            true => self.fork_source(&parent, &harness, through.as_ref())?,
            false => None,
        };
        let context = if source.is_some() {
            None
        } else if turns.is_empty() {
            // All there is was said in the one that it is from.
            self.inherited(&parent, false)?
        } else {
            let items = self.with_inherited(&parent, items)?;
            let files = match &at {
                None => self
                    .diff(parent_id, DiffScope::Thread)
                    .await
                    .map(|d| d.files)
                    .unwrap_or_default(),
                Some(at) => {
                    let first = turns.iter().find_map(|t| t.checkpoint_before.clone());
                    match (first, at.checkpoint_after.clone()) {
                        (Some(from), Some(to)) => {
                            let dir = PathBuf::from(&parent.cwd);
                            blocking(move || loft_git::diff(&dir, &from, &to))
                                .await
                                .map(|d| {
                                    d.files
                                        .into_iter()
                                        .map(|f| loft_protocol::DiffFileStat {
                                            path: f.path,
                                            added: f.added,
                                            removed: f.removed,
                                            binary: f.binary,
                                        })
                                        .collect()
                                })
                                .unwrap_or_default()
                        }
                        _ => Vec::new(),
                    }
                }
            };
            Some(handoff::digest(
                &parent,
                &harness_display(&parent.harness),
                &items,
                &files,
                false,
            ))
        };

        let id = ThreadId::new();
        let (cwd, workspace) = if share_workspace {
            (parent.cwd.clone(), parent.workspace.clone())
        } else {
            let start = at.as_ref().and_then(|t| t.checkpoint_after.clone());
            self.fork_workspace(&parent, &id, start).await?
        };
        let now = now_ms();
        // The model and the mode are of the parent's agent now, which needn't
        // be the one of the turn it forks from. Another one gets no more than
        // that has, as when it goes on in the same thread.
        let same = harness == parent.harness;
        let permission_mode = if same {
            parent.permission_mode
        } else {
            Some(self.level_there(&parent, &harness))
        };
        let thread = Thread {
            id,
            project_id: parent.project_id.clone(),
            title: parent.title.clone(),
            harness,
            cwd,
            folder: parent.folder.clone(),
            model: same.then(|| parent.model.clone()).flatten(),
            permission_mode,
            mode_id: same.then(|| parent.mode_id.clone()).flatten(),
            mode_open: same && parent.mode_open,
            mode_unsure: same && parent.mode_unsure,
            effort: same.then(|| parent.effort.clone()).flatten(),
            native_session_id: None,
            status: ThreadStatus::Idle,
            created_at_ms: now,
            updated_at_ms: now,
            workspace,
            parent: Some(ThreadParent {
                thread_id: parent.id.clone(),
                turn_id: through,
                kind: if source.is_some() {
                    ForkKind::Native
                } else {
                    ForkKind::Handoff
                },
                detached: false,
                source: source.map(Box::new),
            }),
            slash_commands: if same {
                parent.slash_commands.clone()
            } else {
                Vec::new()
            },
            command_info: if same {
                parent.command_info.clone()
            } else {
                Vec::new()
            },
            started_at_ms: Some(now),
            draft: None,
            waiting_on: Vec::new(),
            stopped_at_ms: None,
            limit: None,
            low: None,
            ran_low: false,
            left: None,
            starts_again: false,
            waits_for_person: false,
            used_at_ms: None,
            is_unread: false,
            automation_id: None,
            pull_request: None,
            landed: false,
            suggestion: None,
            handover: None,
            harness_sessions: Default::default(),
            role: self.role_in(&self.project(&parent.project_id)?, StartedBy::Person)?,
            doing: None,
            // As the chat it comes from, a coordinator's too.
            own_model: same && (parent.own_model || parent.is_coordinator()),
        };
        let mut events = vec![Event::ThreadCreated {
            thread: thread.clone(),
        }];
        if let Some(text) = context {
            events.push(Event::ItemUpserted {
                item: summary_item(&thread.id, text),
            });
        }
        self.commit(events)?;
        Ok(Response::Forked {
            thread,
            draft: None,
        })
    }

    /// A new worktree from a checkpoint of the parent's current state (or
    /// from `start`, a turn's checkpoint), or the parent's workspace when
    /// the project isn't a git repo.
    async fn fork_workspace(
        &self,
        parent: &Thread,
        child: &ThreadId,
        start: Option<String>,
    ) -> CoreResult<(String, ThreadWorkspace)> {
        let project = self
            .with_store(|s| s.project(&parent.project_id))?
            .ok_or_else(|| ErrorBody::new(ErrorCode::NotFound, "project not found"))?;
        if let Some(made) = Box::pin(self.fork_bench(parent, child)).await? {
            return Ok(made);
        }
        let Some(repo) = self.repo_of(parent, &project) else {
            return Ok((parent.cwd.clone(), parent.workspace.clone()));
        };
        self.check_place(parent)?;
        // A parent whose worktree was cleaned up: its work is in its base,
        // so the fork starts there (or at the turn it forks from).
        let released = matches!(parent.workspace, ThreadWorkspace::Released { .. });
        if loft_git::repo_root(&repo).is_none() || (!released && !Path::new(&parent.cwd).exists()) {
            return Ok((parent.cwd.clone(), parent.workspace.clone()));
        }
        let parent_cwd = PathBuf::from(&parent.cwd);
        let base = match &parent.workspace {
            ThreadWorkspace::Worktree { base, .. } | ThreadWorkspace::Released { base, .. } => {
                Some(base.clone())
            }
            _ => None,
        };
        let stem = match &parent.workspace {
            ThreadWorkspace::Worktree { branch, .. } | ThreadWorkspace::Released { branch, .. } => {
                branch.rsplit('/').next().unwrap_or("thread").to_owned()
            }
            _ => slug_or(&parent.title, "thread"),
        };
        let prefix = self.config().worktrees.branch_prefix.clone();
        let dir = self.copies_dir(parent, &project);
        let ref_name = format!("{}/{}/fork", loft_git::REF_PREFIX, child);
        let project_cfg = loft_config::ProjectConfig::load(&repo);
        let setup = project_cfg.worktree.setup.clone();
        let private = self.private_dir();
        let workspace = blocking(move || {
            let base = base
                .or_else(|| wt::current_branch(&repo))
                .unwrap_or_else(|| "HEAD".to_owned());
            // Uncommitted work comes along as the fork-point commit.
            let commit = match start {
                Some(commit) => commit,
                None if released => wt::base_revs(&repo, &base, None)
                    .into_iter()
                    .next()
                    .unwrap_or_else(|| base.clone()),
                None => loft_git::checkpoint(&parent_cwd, &ref_name, "Agentloft fork point")?,
            };
            let branch = wt::unique_branch(&repo, &prefix, &format!("{stem}-fork"));
            let leaf = branch.rsplit('/').next().unwrap_or("fork").to_owned();
            let mut path = dir.join(&leaf);
            let mut n = 2;
            while path.exists() {
                path = dir.join(format!("{leaf}-{n}"));
                n += 1;
            }
            wt::add(&repo, &path, &branch, &commit)?;
            wt::copy_untracked(&repo, &path, &project_cfg.worktree.copy, private.as_deref());
            Ok(ThreadWorkspace::Worktree {
                path: path.to_string_lossy().into_owned(),
                branch,
                base,
            })
        })
        .await?;
        if let Some(command) = setup.filter(|c| !c.trim().is_empty()) {
            self.with_store(|s| s.set_setup(child, Some(&command)))?;
        }
        let cwd = match &workspace {
            ThreadWorkspace::Worktree { path, .. } => path.clone(),
            _ => parent.cwd.clone(),
        };
        Ok((cwd, workspace))
    }
}
