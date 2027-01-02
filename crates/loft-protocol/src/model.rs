// Changed for Aere Agents.
//! Domain model shared over the wire (PLAN §1.4).

use crate::agent_plugins::{LeftOut, LeftOutBy};
use crate::ids::*;
use crate::is_false;
use crate::project_change::{AgentsMay, MadeChange, ProjectChange};
use crate::project_shape::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Project {
    pub id: ProjectId,
    pub name: String,
    /// Where it works: its first folder, or the one Aere made for it while
    /// it has none. Read [`Project::folders`] for what the person gave it.
    pub root_path: String,
    pub created_at_ms: i64,
    /// The folders the person gave it: none, one or several.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folders: Vec<WorkFolder>,
    /// Its icon, unless it has a picture (`icon`).
    #[serde(default)]
    pub stamp: Stamp,
    /// Put away: it stays readable, and nothing new begins in it.
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_archived: bool,
    /// What new threads in this project start with (unset = the global
    /// defaults).
    #[serde(default, skip_serializing_if = "ProjectDefaults::is_empty")]
    pub defaults: ProjectDefaults,
    /// A picture chosen as its icon, instead of its stamp.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// The person wants no notifications of its threads.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_muted: bool,
}

/// A project's own defaults for new threads.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProjectDefaults {
    /// The agent new threads use. In a project with a coordinator, unset is
    /// the coordinator's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<HarnessId>,
    /// Its model (for `agent`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// `Some(true)`: a new worktree each; `Some(false)`: the checkout.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<bool>,
    /// What the coordinator runs on, for each agent it was picked for.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub coordinator: BTreeMap<String, String>,
    /// The models that were picked for threads with other agents than
    /// `agent`: for a thread that is asked for with one of them.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub earlier: BTreeMap<String, String>,
}

impl ProjectDefaults {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// A thread whose conversation mentions what was searched for.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SearchHit {
    pub thread_id: ThreadId,
    /// The first message that matches.
    pub item_id: ItemId,
    /// Whether it was the user's message (else the agent's).
    pub from_user: bool,
    /// A line of that message around the match.
    pub snippet: String,
    /// Byte range of the match within `snippet`.
    pub start: usize,
    pub end: usize,
    /// How many messages in the thread match.
    pub count: u32,
}

/// A slash command the agent accepts.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct SlashCommandInfo {
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// What to type after it, e.g. `<model>`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub argument_hint: String,
    /// One of the agent's own commands (vs. a skill or plugin).
    #[serde(default)]
    pub builtin: bool,
    /// What picking it puts in the composer when not `/name` (e.g. a
    /// Codex skill's `$name`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub insert: String,
}

/// App-level slash commands Aere Agents runs itself for every agent (merged
/// into the `/` menu alongside whatever the agent advertises).
pub fn app_builtin_commands() -> Vec<SlashCommandInfo> {
    let c = |name: &str, description: &str| SlashCommandInfo {
        name: name.into(),
        description: description.into(),
        argument_hint: String::new(),
        builtin: true,
        insert: String::new(),
    };
    vec![
        c("model", "Choose the model and reasoning effort"),
        c("permissions", "Choose what the agent may do without asking"),
        c("diff", "Show this thread's changes"),
        c(
            "verify",
            "Run project [[verify]] checks from .aere-agents/config.toml",
        ),
        c("pr", "Inspect pull request checks & review comments"),
        c(
            "btw",
            "Ask a quick one-shot side question without interrupting the thread",
        ),
        c("inbox", "Open the needs-attention inbox"),
        c("board", "Open the Kanban thread board"),
        c("issues", "Start a new thread from a GitHub issue"),
        c("prompts", "Open the reusable prompt library"),
        c(
            "skills",
            "Inspect project & global Rules, Skills, and MCP servers",
        ),
        c("new", "Start a new thread"),
        c("fork", "Fork this thread into a new one"),
    ]
}

/// The commands Aere Agents runs for Codex (through its app-server or the
/// app itself); its skills come on top, once its session reports them.
pub fn codex_builtin_commands() -> Vec<SlashCommandInfo> {
    let c = |name: &str, hint: &str, description: &str| SlashCommandInfo {
        name: name.into(),
        description: description.into(),
        argument_hint: hint.into(),
        builtin: true,
        insert: String::new(),
    };
    vec![
        c(
            "review",
            "[instructions]",
            "Review the uncommitted changes (or follow your instructions)",
        ),
        c(
            "compact",
            "",
            "Free up context by summarizing the conversation so far",
        ),
        c(
            "goal",
            "[objective | pause | resume | clear]",
            "Set a goal Codex keeps working toward until it is done (no argument: show it)",
        ),
        c("status", "", "Account, limits and this thread's token use"),
        c("model", "", "Choose the model and reasoning effort"),
        c("diff", "", "Show this thread's changes"),
        c("new", "", "Start a new thread"),
    ]
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Thread {
    pub id: ThreadId,
    pub project_id: ProjectId,
    pub title: String,
    pub harness: HarnessId,
    /// Working directory the agent runs in (repo root or worktree).
    pub cwd: String,
    /// The folder it works in or has its copy of, as it was when the thread
    /// was made. `None`: its project's (threads from before), or a folder
    /// Aere made.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    /// More folders that the person gave this chat alone, whatever its
    /// project has (`Request::ChangeChatFolders`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub added: Vec<AddedFolder>,
    pub model: Option<String>,
    /// The model was picked for this chat alone: it doesn't follow what its
    /// project has for it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub own_model: bool,
    /// Whether `effort` came from a project/role/ordinary default rather than
    /// an explicit pick (or a legacy chat saved before this flag existed).
    /// Absent in legacy JSON deserializes as `false`, preserving saved effort.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub effort_inherited: bool,
    /// How much its agent may do. `None` = whatever the agent has by itself.
    /// With a `mode_id` whose level isn't known, the least there is.
    pub permission_mode: Option<PermissionMode>,
    /// The agent's own mode that was picked (`ModeInfo::id`). `None` = the
    /// one that fits `permission_mode`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode_id: Option<String>,
    /// Nobody picked the mode: the agent works in its own Auto, or as it does
    /// by itself if it has none. `permission_mode` and `mode_id` say in which
    /// one it does.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mode_open: bool,
    /// The agent's mode may let it do more than `permission_mode` says: one
    /// of its own that nobody knows, or that it works in by itself.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mode_unsure: bool,
    /// Reasoning effort (`low` … `max`); `None` = the model's default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// Provider session id (Claude session UUID, Codex thread id, …).
    pub native_session_id: Option<String>,
    pub status: ThreadStatus,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    /// Where the agent works: the project checkout or its own worktree.
    #[serde(default)]
    pub workspace: ThreadWorkspace,
    /// Set on forks: the thread this one was forked from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<ThreadParent>,
    /// Slash commands the agent reported (composer completions).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub slash_commands: Vec<String>,
    /// The same commands with what they do, when the agent says so.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub command_info: Vec<SlashCommandInfo>,
    /// When the first message was sent. Unstarted threads stay out of the
    /// sidebar unless they hold a draft.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at_ms: Option<i64>,
    /// Unsent composer text, kept across restarts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<String>,
    /// Background work the agent started that hasn't finished (what each
    /// is): with no turn running, the thread is waiting on these.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub waiting_on: Vec<String>,
    /// Its agent has to be started again once those are done and it has said
    /// what came of them, and takes no message before. `Request::Interrupt` ends them.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub starts_again: bool,
    /// Something in it waits for the person, whether its agent works or not:
    /// a request, a message that is held, a browser tab they were handed, or
    /// that its latest turn failed. The store sees to it, whatever is here,
    /// so it goes by what the thread was last written with.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub waits_for_person: bool,
    /// When something was last done in it: a turn began or ended, or the
    /// person wrote. The store sees to it, as to what follows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used_at_ms: Option<i64>,
    /// Its agent finished, and nobody has looked at it since
    /// (`Request::MarkSeen`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_unread: bool,
    /// The last turn was stopped by the agent's usage limit. Gone when the
    /// next turn starts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<LimitStop>,
    /// The agent has nearly used up its plan, or a limit stopped it: which
    /// agents could go on in its place (`Request::HandOff`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub low: Option<LowUsage>,
    /// The person's setting has just changed the agent, because the one
    /// before ran low: said with the next message (`ItemBody::Handoff`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ran_low: bool,
    /// The agent it had before, as long as the one it has now hasn't worked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left: Option<Box<LeftAgent>>,
    /// Started by this automation (one of its runs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub automation_id: Option<AutomationId>,
    /// The pull request for its branch, as GitHub last described it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull_request: Option<PullRequest>,
    /// Everything on its worktree's branch is in the base branch (merged
    /// back, or its pull request merged) and nothing is left uncommitted:
    /// the worktree can be cleaned up without losing anything.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub landed: bool,
    /// The agent's guess at the user's next message, offered in the empty
    /// composer. Gone when the next turn starts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggestion: Option<String>,
    /// The agent handed the person one of its browser tabs and waits for
    /// them there (`browser_handoff`, ADR-0017 §9): what for. The thread is
    /// `WaitingApproval` meanwhile. Cleared when the daemon starts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handover: Option<String>,
    /// Native session state remembered per harness across mid-thread
    /// cross-harness handoffs. The active harness's session id is also
    /// mirrored in `native_session_id`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub harness_sessions: BTreeMap<String, HarnessSessionState>,
    /// Its part in its project. `None`: a chat outside projects.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<ThreadRole>,
    /// What the agent of a project's thread last said it is at.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doing: Option<Doing>,
    /// When the person last stopped it while no turn ran, but it was about to
    /// go on. (A turn that they stop says so itself.)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stopped_at_ms: Option<i64>,
    /// The person's other machines that its agent works on by `ssh`, or may.
    /// Only until the engine stops.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub on_machines: Vec<OnMachine>,
    /// What a list of threads says of it, beside its state.
    #[serde(default, skip_serializing_if = "Glance::is_empty")]
    pub glance: Glance,
}

/// `Thread::glance`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Glance {
    /// The beginning of the latest report it gave its coordinator, in its agent's words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reported: Option<String>,
    /// The beginning of the last thing its agent said in it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub said: Option<String>,
    /// Who resolved it, when that wasn't the person.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_by: Option<ResolvedBy>,
    /// When its latest turn began.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_began_ms: Option<i64>,
    /// Its branch had something after that turn that its base hasn't,
    /// committed or not (`Request::LookAtMerge`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub has_work: bool,
}

impl Glance {
    /// So much is kept of what an agent said.
    pub const WORDS: usize = 600;

    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// `Glance::resolved_by`.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ResolvedBy {
    /// Its own agent, which said it is done.
    Itself,
    Coordinator,
}

/// What `Request::MergeThread` would bring into the base branch now.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct MergeLook {
    pub branch: String,
    pub base: String,
    /// The folder it is merged in.
    pub folder: String,
    pub commits: u32,
    /// Files in the thread's copy that nobody committed. They come along.
    pub uncommitted: u32,
    /// What the base has already (squashed, or by another way) is nothing.
    pub is_nothing: bool,
    /// The files in which both changed the same, the first of them. It
    /// can't be merged then.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conflicts: Vec<String>,
}

/// Another machine of the person's, for an agent's work there.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub struct OnMachine {
    /// Whose it is, also after it was set up again: the machine's key.
    pub id: String,
    /// "Mac mini", as the person knows it.
    pub name: String,
}

/// `Thread::doing`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Doing {
    /// One line, in the agent's words.
    pub text: String,
    pub since_ms: i64,
}

/// A chat's part in its project.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ThreadRole {
    /// The one chat that plans the project's work with the person, starts
    /// threads and hears from them.
    Coordinator,
    /// A piece of the work.
    Thread {
        /// 3 for "t3": what the project's agents call it. Never used again
        /// in its project.
        number: u32,
        started_by: StartedBy,
        /// Nothing is left for it to do. A message opens it again.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        resolved: bool,
    },
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum StartedBy {
    Person,
    /// The person, from the coordinator's plan (`Request::StartPlanned`).
    Plan,
    Coordinator,
    /// An automation that an agent saved. (The person's own start theirs.)
    Automation,
}

/// Per-harness session state kept across cross-harness handoffs.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct HarnessSessionState {
    /// As in [`Thread::own_model`].
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub own_model: bool,
    /// As in [`Thread::effort_inherited`].
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub effort_inherited: bool,
    /// Provider's native session id for this harness on this thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_session_id: Option<String>,
    /// Highest turn ordinal whose conversation has been delivered to
    /// (or produced by) this harness session.
    #[serde(default)]
    pub last_seen_ordinal: u32,
    /// Model last used by this harness on this thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Effort last used by this harness on this thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// A mode was picked for it and then taken back: the harness may still
    /// have it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub left_mode: bool,
    /// The mode this harness's conversation began in by itself, for an agent
    /// that keeps the last one it was given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub own_mode: Option<String>,
    /// The modes the agent offers in this conversation, where they aren't
    /// the ones `ListModels` answers with (OpenCode's differ by project).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub modes: Vec<crate::ModeInfo>,
    /// Which of the project's instructions this conversation has, for a
    /// harness that keeps the ones it began with: a hash of them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
    /// What a Codex conversation was told last of the person's other machines: a hash of their names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machines: Option<String>,
    /// The agent lost its conversation. The one it has now, if any, wasn't
    /// told yet what was said in this thread: the next message brings it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_lost: bool,
}

impl Thread {
    /// Idle, but waiting on background work it started, or for its word on it.
    pub fn is_waiting(&self) -> bool {
        (!self.waiting_on.is_empty() || self.starts_again)
            && matches!(self.status, ThreadStatus::Idle)
    }

    /// The person has to do something here before it goes on.
    pub fn needs_person(&self) -> bool {
        self.status == ThreadStatus::WaitingApproval
            || (self.waits_for_person && self.status != ThreadStatus::Archived)
    }
}

impl Thread {
    /// Whether a message was ever sent (threads from before
    /// `started_at_ms` have a native session by then).
    pub fn is_started(&self) -> bool {
        self.started_at_ms.is_some() || self.native_session_id.is_some()
    }

    /// When it was last used, for a list that has the newest first. Looking
    /// at it or renaming it is no use of it.
    pub fn last_used_ms(&self) -> i64 {
        (self.used_at_ms).map_or(self.created_at_ms, |at| at.max(self.created_at_ms))
    }

    pub fn is_coordinator(&self) -> bool {
        self.role == Some(ThreadRole::Coordinator)
    }

    /// 3 for a project's thread "t3".
    pub fn number(&self) -> Option<u32> {
        match self.role? {
            ThreadRole::Thread { number, .. } => Some(number),
            ThreadRole::Coordinator => None,
        }
    }

    /// No agent runs that doesn't have its folders yet.
    pub fn nothing_waits(&mut self) {
        self.added
            .iter_mut()
            .for_each(|folder| folder.waits = false);
    }

    /// The folders the person gave this chat alone, without those they took
    /// out again.
    pub fn added_folders(&self) -> impl Iterator<Item = &AddedFolder> {
        self.added.iter().filter(|folder| !folder.leaves)
    }

    pub fn is_resolved(&self) -> bool {
        matches!(self.role, Some(ThreadRole::Thread { resolved: true, .. }))
    }

    /// The draft, if it has anything in it.
    pub fn draft_text(&self) -> Option<&str> {
        self.draft.as_deref().filter(|d| !d.trim().is_empty())
    }

    /// A copy without the agent's commands, for whoever lists or labels
    /// threads. The commands are most of a thread (a hundred or so, each
    /// with a description: tens of kilobytes), and a list drawn on every
    /// frame has no use for them.
    pub fn without_commands(&self) -> Thread {
        // Every field by name: a new one is a compile error here, not a
        // value that goes missing from the copy.
        let Thread {
            id,
            project_id,
            title,
            harness,
            cwd,
            folder,
            added,
            model,
            permission_mode,
            mode_id,
            mode_open,
            mode_unsure,
            effort,
            native_session_id,
            status,
            created_at_ms,
            updated_at_ms,
            workspace,
            parent,
            slash_commands: _,
            command_info: _,
            started_at_ms,
            draft,
            waiting_on,
            starts_again,
            waits_for_person,
            used_at_ms,
            is_unread,
            limit,
            low,
            ran_low,
            left,
            automation_id,
            pull_request,
            landed,
            suggestion,
            handover,
            harness_sessions,
            role,
            doing,
            stopped_at_ms,
            on_machines,
            own_model,
            effort_inherited,
            glance,
        } = self;
        Thread {
            id: id.clone(),
            project_id: project_id.clone(),
            title: title.clone(),
            harness: harness.clone(),
            cwd: cwd.clone(),
            folder: folder.clone(),
            added: added.clone(),
            model: model.clone(),
            permission_mode: *permission_mode,
            mode_id: mode_id.clone(),
            mode_open: *mode_open,
            mode_unsure: *mode_unsure,
            effort: effort.clone(),
            native_session_id: native_session_id.clone(),
            status: *status,
            created_at_ms: *created_at_ms,
            updated_at_ms: *updated_at_ms,
            workspace: workspace.clone(),
            parent: parent.clone(),
            slash_commands: Vec::new(),
            command_info: Vec::new(),
            started_at_ms: *started_at_ms,
            draft: draft.clone(),
            waiting_on: waiting_on.clone(),
            starts_again: *starts_again,
            waits_for_person: *waits_for_person,
            used_at_ms: *used_at_ms,
            is_unread: *is_unread,
            limit: *limit,
            low: low.clone(),
            ran_low: *ran_low,
            left: left.clone(),
            automation_id: automation_id.clone(),
            pull_request: pull_request.clone(),
            landed: *landed,
            suggestion: suggestion.clone(),
            handover: handover.clone(),
            harness_sessions: harness_sessions.clone(),
            role: *role,
            doing: doing.clone(),
            stopped_at_ms: *stopped_at_ms,
            on_machines: on_machines.clone(),
            own_model: *own_model,
            effort_inherited: *effort_inherited,
            glance: glance.clone(),
        }
    }
}

/// A thread's pull request (kept small: a thread is logged whole on every
/// change).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PullRequest {
    pub number: u64,
    pub url: String,
    pub title: String,
    pub state: PullRequestState,
    /// How its checks stand (all zero: none reported).
    #[serde(default, skip_serializing_if = "PullRequestChecks::is_empty")]
    pub checks: PullRequestChecks,
    /// What reviewers decided, when the repository asks for reviews or
    /// someone has reviewed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<ReviewDecision>,
    /// The commit its branch was at on GitHub (what a merge took).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    /// When GitHub last said something new about it. A look that finds it
    /// unchanged is not recorded.
    #[serde(default)]
    pub refreshed_at_ms: i64,
}

impl PullRequest {
    /// Still open (a draft is): its checks and reviews can change.
    pub fn is_open(&self) -> bool {
        matches!(self.state, PullRequestState::Open | PullRequestState::Draft)
    }

    /// The same pull request in the same state, whenever each was fetched.
    pub fn same_as(&self, other: &PullRequest) -> bool {
        // Every field by name: a new one must be compared (or left out) here.
        let PullRequest {
            number,
            url,
            title,
            state,
            checks,
            review,
            head,
            refreshed_at_ms: _,
        } = self;
        *number == other.number
            && *url == other.url
            && *title == other.title
            && *state == other.state
            && *checks == other.checks
            && *review == other.review
            && *head == other.head
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PullRequestState {
    Open,
    Draft,
    Merged,
    Closed,
}

/// Most pull requests that are looked up at once ([`crate::Request::LookUpPulls`]).
pub const MAX_NAMED_PULLS: usize = 40;

/// A pull request on GitHub that an agent's words name.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub struct NamedPull {
    /// `owner/name`. `None`: of the repository that the chat works in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    pub number: u32,
}

/// What GitHub says of one that was named.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SeenPull {
    /// `owner/name`, as it was named.
    pub repo: String,
    pub number: u32,
    /// `None`: there is no such pull request, or the person can't see it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<PullRequestState>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
}

/// A pull request's checks, counted by how each stands. Skipped checks are
/// left out.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PullRequestChecks {
    #[serde(default, skip_serializing_if = "is_zero")]
    pub passing: u32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub failing: u32,
    /// Queued or running.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub pending: u32,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

impl PullRequestChecks {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// All of them in one word: failing if any failed, else running if any
    /// is still going, else passing. `None`: there are no checks.
    pub fn rollup(&self) -> Option<ChecksState> {
        if self.failing > 0 {
            Some(ChecksState::Failing)
        } else if self.pending > 0 {
            Some(ChecksState::Pending)
        } else if self.passing > 0 {
            Some(ChecksState::Passing)
        } else {
            None
        }
    }

    /// "3 passing, 1 failing, 2 running" (`None`: there are no checks).
    pub fn summary(&self) -> Option<String> {
        let parts: Vec<String> = [
            (self.passing, "passing"),
            (self.failing, "failing"),
            (self.pending, "running"),
        ]
        .into_iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, what)| format!("{n} {what}"))
        .collect();
        (!parts.is_empty()).then(|| parts.join(", "))
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ChecksState {
    Passing,
    Failing,
    Pending,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ReviewDecision {
    Approved,
    ChangesRequested,
    ReviewRequired,
}

/// A turn the agent's usage limit stopped (`Thread::limit`).
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct LimitStop {
    /// When the limit resets, if the agent said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at_ms: Option<i64>,
    /// Carry on by itself when it resets (`Request::ResumeAtReset`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub resume: bool,
}

/// The agent that worked last in a thread, and the thread as it was with it
/// (`Thread::left`): whoever goes back to it finds everything so.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LeftAgent {
    pub agent: HarnessId,
    /// As in `Thread`, and so the next three.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<PermissionMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode_id: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mode_open: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mode_unsure: bool,
    /// The person has picked a mode since: that one counts, or where `limit`
    /// is set the lower of the two.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mode_is_old: bool,
    /// The limit that stopped it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<LimitStop>,
    #[serde(default)]
    pub stage: LeftStage,
    /// When the agent after it was picked last. 0: nobody waits for the
    /// person to be done choosing, they have stopped it.
    #[serde(default)]
    pub picked_at_ms: i64,
}

/// How far the agent after it has come.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LeftStage {
    /// It is picked, and waits for a message.
    #[default]
    Picked,
    /// It is to go on with the turn that was cut off.
    Starts,
    /// It has taken that up.
    Began,
    /// It can't before the person picks another mode, and does then.
    NeedsMode,
}

/// What an agent that takes over was told, in short (`ItemBody::Handoff`).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Told {
    /// The first thing the person asked for.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub asked: String,
    /// The last, if there was more than one.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub last: String,
    /// What the agent before said last.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub got_to: String,
}

/// `Thread::low`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct LowUsage {
    /// Percent used of the limit that ends its work first. `None`: a limit
    /// stopped it, and that is all it said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used: Option<u8>,
    /// When that limit resets, if the agent said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at_ms: Option<i64>,
    /// Who could go on, the one with the most left first. Empty: nobody
    /// has enough.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub others: Vec<OtherAgent>,
    /// The person stays with this agent: not offered again before the limit
    /// has reset or stops the agent.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub staying: bool,
}

/// An agent that could go on with a thread (`LowUsage::others`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OtherAgent {
    pub harness: HarnessId,
    /// Percent of its plan left; `None`: the agent doesn't say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left: Option<u8>,
}

/// A message waiting in a thread's queue: sent, in order, as each turn
/// completes. The daemon holds it, so it outlives the window that typed it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct QueuedMessage {
    /// Stays the same while others are sent or moved around it.
    pub id: u64,
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<AttachmentRef>,
    pub queued_at_ms: i64,
    /// Who wrote it, when that wasn't the person.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<MessageFrom>,
    /// The agent that wrote it. While the thread may do more than that one,
    /// the message waits for the person to send it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub most: Option<Writer>,
    /// It does so now.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_held: bool,
}

impl QueuedMessage {
    /// The person wrote it. One without a sender may still go on with an
    /// agent's work.
    pub fn is_persons(&self) -> bool {
        matches!(&self.from, None | Some(MessageFrom::Reply { .. })) && self.most.is_none()
    }

    /// The person wrote it, answered with it or passed it on: it is theirs
    /// to change and to send.
    pub fn is_the_persons(&self) -> bool {
        let theirs = matches!(
            &self.from,
            None | Some(
                MessageFrom::Answer { .. }
                    | MessageFrom::Forwarded { note: None, .. }
                    | MessageFrom::Reply { .. }
            )
        );
        theirs && self.most.is_none()
    }
}

/// An agent that wrote to another, and the mode it was in then
/// (`Thread::permission_mode`, `Thread::mode_id`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Writer {
    pub agent: HarnessId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<PermissionMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode_id: Option<String>,
}

/// `MessageFrom::Answer::said`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SaidToAgent {
    /// Any other that the chat has by now is told in words.
    pub agent: HarnessId,
    pub text: String,
}

/// Who a message to an agent comes from, when it isn't the person. The
/// daemon says so to the agent; nothing in the message's text does.
/// Provenanced reference to an earlier message in the same chat (`a6` / `a9` Option A).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReplyMeta {
    pub target: ItemId,
    pub speaker: String,
    pub excerpt: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "who", rename_all = "snake_case")]
pub enum MessageFrom {
    /// The person's own message to the coordinator, passed on to a thread
    /// word for word. `note`: what the coordinator said with it.
    Forwarded {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
        /// The other threads it went to, by their numbers.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        also_in: Vec<u32>,
    },
    /// The app, about the project's threads.
    Updates {
        /// Other threads still work: what the coordinator writes after it is
        /// folded into its line ([`crate::Folding`]).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        folds_answer: bool,
    },
    /// The app, with the person's answer to what the agent asked them.
    Answer {
        /// The same as the agent that asked reads it, where it has a form of its own for answers.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        said: Option<SaidToAgent>,
        /// The chat shows the answers where the questions stood, so the message isn't shown as well.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        is_with_question: bool,
    },
    /// The app, about a change of its project that the agent asked for.
    Change,
    /// The app, in the person's name: they allowed what the agent's reviewer
    /// held back.
    Allowed,
    Coordinator,
    /// The project's thread with this number.
    Thread {
        number: u32,
    },
    /// The coordinator of another project, by the project's name.
    OtherProject {
        name: String,
        /// The chat that wrote: another one of the same project, which the person began later, didn't.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        thread: Option<ThreadId>,
        /// This chat had written to it first.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        answers: bool,
        /// The agent was told that the person lets it answer without asking them ("Answer your other projects").
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        may_answer: bool,
    },
    /// A thread of another project, by the names they had then.
    OtherThread {
        number: u32,
        project: String,
        thread: ThreadId,
        /// The agent was told that the person lets it answer without asking them ("Answer your other projects").
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        may_answer: bool,
    },
    /// A chat outside projects, by the title it had then.
    OtherChat {
        title: String,
        thread: ThreadId,
    },
    /// An automation that an agent saved: its prompt.
    Automation,
    /// The person's reply to an earlier message in this chat (`a6` / `a9` Option A).
    Reply {
        target: ItemId,
        speaker: String,
        excerpt: String,
    },
}

impl MessageFrom {
    /// The person's answers in their own words, from outside a card, or on one that goes.
    pub fn answer() -> Self {
        Self::Answer {
            said: None,
            is_with_question: false,
        }
    }

    pub fn is_with_question(&self) -> bool {
        matches!(self, Self::Answer { is_with_question, .. } if *is_with_question)
    }
}

/// Where a fork came from (ADR-0011).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ThreadParent {
    pub thread_id: ThreadId,
    /// The parent's last turn at the fork point.
    #[serde(default)]
    pub turn_id: Option<TurnId>,
    pub kind: ForkKind,
    /// Shown as a thread of its own in the sidebar, not under its parent
    /// (still linked: who started it can follow it).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub detached: bool,
    /// It took the parent's place: what was for that one is for it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub took_over: bool,
    /// What a native fork goes on from, until its own first turn is done: the
    /// parent may be deleted before that.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<Box<ForkSource>>,
}

/// An agent's session as it was when a thread was forked from it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ForkSource {
    pub harness: HarnessId,
    pub native_session_id: String,
    /// The agent's marker of the last turn that belongs to the fork
    /// (`None` = all of them).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_turn: Option<String>,
    /// A mode is, or was, picked for it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub had_mode: bool,
    /// As in [`HarnessSessionState::instructions`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
    /// As in [`HarnessSessionState::machines`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machines: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ForkKind {
    /// The provider's own fork: the full conversation carries over.
    Native,
    /// A different provider: the new thread starts from a handoff digest.
    Handoff,
    /// Started by another thread's agent (orchestration): a fresh
    /// conversation with its own prompt.
    Spawned,
}

/// An attachment stored by the daemon (`~/.aere-agents/attachments`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AttachmentRef {
    pub name: String,
    pub mime: String,
    pub path: String,
}

/// The image types agents take as pictures; any other attachment is a file
/// the agent reads from its path.
pub const IMAGE_MIMES: [&str; 4] = ["image/png", "image/jpeg", "image/gif", "image/webp"];

impl AttachmentRef {
    /// A picture the agent sees, not a file it reads.
    pub fn is_image(&self) -> bool {
        IMAGE_MIMES.contains(&self.mime.as_str())
    }
}

/// A thread's workspace (ADR-0008, PLAN §5.2).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ThreadWorkspace {
    /// The project checkout itself.
    #[default]
    Local,
    /// A worktree is created when the first message is sent, on a branch
    /// named after it, starting from `base` (default: the main branch).
    NewWorktree {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base: Option<WorktreeBase>,
    },
    /// A git worktree on its own `aere/<slug>` branch.
    Worktree {
        path: String,
        branch: String,
        /// Branch (or commit) it was created from; merge-back target.
        base: String,
    },
    /// Its worktree was cleaned up once its work was in `base`. The next
    /// message makes a new one at `path` (so the agent's session, kept per
    /// folder, carries on) on a new branch from `base`.
    Released {
        path: String,
        /// The branch it had.
        branch: String,
        base: String,
        /// Where that branch was when it was deleted (`None`: it was kept),
        /// to bring it back.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tip: Option<String>,
    },
    /// A project with several folders: when the first message is sent, a
    /// folder is made that holds them all.
    NewWorkbench { parts: Vec<WorkFolder> },
    /// A folder with an entry for each of the project's folders: a copy of
    /// it, or a link to it.
    Workbench {
        path: String,
        parts: Vec<WorkbenchPart>,
    },
}

/// One entry of a workbench.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkbenchPart {
    /// What it is called there.
    pub name: String,
    /// The project's folder it stands for.
    pub folder: String,
    /// It is a copy (a git worktree); else a link to the folder itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy: Option<PartCopy>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PartCopy {
    /// The repository it is a copy of: the folder, or one it lies in.
    pub repo: String,
    pub branch: String,
    /// Branch (or commit) it was created from.
    pub base: String,
}

/// A folder that the person gave one chat (`Thread::added`).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct AddedFolder {
    pub path: String,
    /// There can be copies of it.
    pub is_git: bool,
    /// The chat works in a copy of its own, which is made as its agent
    /// starts with it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub own_copy: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copy: Option<AddedCopy>,
    /// What its copy starts from, for one in a fork: what the first chat's
    /// copy held.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<CopyStart>,
    /// What its repository wants run in the copy, until that is done.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub setup: Option<String>,
    /// An agent has started with it: how the chat works in it stays.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub is_used: bool,
    /// The agent that runs doesn't know of the change yet: it hears of it
    /// once it has nothing left to do.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub waits: bool,
    /// The person took it out again.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub leaves: bool,
    /// The person gave it to the chat's project from here. The chat goes on
    /// in it as it did.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub is_projects: bool,
}

/// `AddedFolder::from`
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CopyStart {
    pub commit: String,
    pub base: String,
    /// The repository it is in.
    #[serde(default)]
    pub repo: String,
    /// The ref that keeps the commit there until the copy is made, if it has
    /// one of its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kept_as: Option<String>,
}

/// A chat's own copy of a folder it was given: a git worktree.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AddedCopy {
    pub path: String,
    /// The repository it is a copy of: the folder, or one it lies in.
    pub repo: String,
    pub branch: String,
    /// Branch (or commit) it was created from.
    pub base: String,
}

/// `Request::ChangeChatFolders`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ChatFolderChange {
    /// `own_copy: None`: a copy, if there can be one.
    Add {
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        own_copy: Option<bool>,
    },
    /// Before an agent has started with it.
    Copies {
        path: String,
        own_copy: bool,
    },
    Remove {
        path: String,
    },
    /// The chat's project gets it, for all its chats.
    ToProject {
        path: String,
    },
}

/// Where a new worktree starts: a branch, as the local copy has it or (with
/// `remote`) as fetched from that remote.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorktreeBase {
    pub branch: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<String>,
}

/// A worktree folder or an Aere Agents branch that no active thread works
/// in (`WorktreeLeftovers`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorktreeLeftover {
    pub project_id: ProjectId,
    /// The repository it is of: a project can have several, and chats
    /// outside projects have theirs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    /// The worktree's folder, if it still has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Its branch (`aere/<slug>`), if it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// The archived thread it belongs to, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<ThreadId>,
    /// Everything on it is in the main branch (and the folder, if any, has
    /// nothing uncommitted): removing it loses nothing.
    pub landed: bool,
    /// Commits on the branch that the main branch doesn't have.
    #[serde(default)]
    pub ahead: u32,
    /// Uncommitted changes in the folder.
    #[serde(default)]
    pub dirty: bool,
}

/// A repository's branches (`ListBranches`).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct BranchList {
    /// Local branches, most recently committed first.
    pub local: Vec<String>,
    /// Remote-tracking branches, most recent first.
    pub remote: Vec<RemoteBranch>,
    /// The main branch (`origin/HEAD`, else `main`/`master`).
    #[serde(default)]
    pub default_branch: Option<String>,
    #[serde(default)]
    pub current: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RemoteBranch {
    pub remote: String,
    pub branch: String,
}

impl ThreadWorkspace {
    /// It works in a copy of its own, or in one that is yet to be made.
    pub fn is_apart(&self) -> bool {
        match self {
            ThreadWorkspace::Local => false,
            ThreadWorkspace::NewWorktree { .. }
            | ThreadWorkspace::Worktree { .. }
            | ThreadWorkspace::Released { .. } => true,
            ThreadWorkspace::NewWorkbench { parts } => parts.iter().any(|f| f.own_copy && f.is_git),
            ThreadWorkspace::Workbench { parts, .. } => parts.iter().any(|p| p.copy.is_some()),
        }
    }

    pub fn is_new_worktree(&self) -> bool {
        matches!(self, ThreadWorkspace::NewWorktree { .. })
    }

    pub fn branch(&self) -> Option<&str> {
        match self {
            ThreadWorkspace::Worktree { branch, .. } => Some(branch),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ThreadStatus {
    Idle,
    Running,
    WaitingApproval,
    Error,
    Archived,
}

/// Aere Agents' canonical permission modes (PLAN §2.7), from the one that lets
/// an agent do the least to the one that lets it do everything.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "kebab-case")]
pub enum PermissionMode {
    ReadOnly,
    AskAll,
    AcceptEdits,
    Auto,
    FullAccess,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Turn {
    pub id: TurnId,
    pub thread_id: ThreadId,
    pub ordinal: u32,
    pub status: TurnStatus,
    pub started_at_ms: i64,
    pub ended_at_ms: Option<i64>,
    pub usage: Option<Usage>,
    pub error: Option<String>,
    /// Git checkpoint commits captured before/after the turn (ADR-0008).
    #[serde(default)]
    pub checkpoint_before: Option<String>,
    #[serde(default)]
    pub checkpoint_after: Option<String>,
    /// The agent's own marker for the end of this turn (Claude's last
    /// assistant message uuid, Codex's turn id), to fork from it natively.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_turn: Option<String>,
    /// The files the turn changed (between its checkpoints), worked out
    /// once when it ends; older turns get it the first time it's asked for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changes: Option<Vec<crate::DiffFileStat>>,
    /// The agent used a project's tool that does something. Written down
    /// before the tool is used: after a restart such a turn has begun.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub acted: bool,
    /// Of the message it is about: [`QueuedMessage::most`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub most: Option<Writer>,
    /// How full the agent's context was at its latest step in this turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<ContextUse>,
    /// The model that ran the turn, as the agent named it (older turns
    /// don't have it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The harness that ran the turn (older turns don't have it; fall back
    /// to the thread's harness).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<HarnessId>,
}

impl Turn {
    /// Whether it says anything that [`ChatUse`] is made of.
    pub fn says_use(&self) -> bool {
        self.usage.as_ref().is_some_and(Usage::is_of_chat)
    }

    /// It is over, and an agent other than `earlier`'s did it: what that one
    /// said the chat used isn't so any more.
    pub fn is_by_another_than(&self, earlier: &Turn) -> bool {
        let agents = self.harness.as_ref().zip(earlier.harness.as_ref());
        self.status.is_terminal() && agents.is_some_and(|(now, was)| now != was)
    }
}

/// Tokens in the agent's context, and the most it holds when it says.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ContextUse {
    pub tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<u64>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TurnStatus {
    Running,
    Completed,
    Interrupted,
    Failed,
}

impl TurnStatus {
    pub fn is_terminal(self) -> bool {
        !matches!(self, TurnStatus::Running)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub cost_usd: Option<f64>,
    pub duration_ms: Option<u64>,
    /// The turn's tokens, only as the agent counted them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply: Option<Tokens>,
    /// The agent's own count of the whole chat, as the turn ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub whole: Option<Box<ChatCount>>,
    /// The costs are what the work would cost at API rates: the account is
    /// on a plan that doesn't charge them, or may be.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub at_rates: bool,
}

impl Usage {
    /// Whether it is what [`ChatUse`] is made of.
    pub fn is_of_chat(&self) -> bool {
        self.reply.is_some() || self.whole.is_some()
    }
}

/// What an agent counted for a whole chat.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ChatCount {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<Tokens>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
    /// As [`Usage::at_rates`], for any part of the cost.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub at_rates: bool,
    /// The agent's own id of the conversation this is of.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation: Option<String>,
}

/// What tokens went to, as the agent counts them. A part it doesn't report
/// is `None`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Tokens {
    pub total: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_input: Option<u64>,
    /// In place of `new_input` from an agent whose counts don't add up in a
    /// known way.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<u64>,
    /// The most used first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<ModelTokens>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModelTokens {
    pub name: String,
    pub total: u64,
}

/// What an account used on one day, in all its chats.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DayTokens {
    /// "2026-12-25".
    pub date: String,
    pub tokens: u64,
}

const MAX_DAYS: usize = 31;
const MAX_DATE: usize = 10;

impl DayTokens {
    /// The last days in an agent's report about its plan, the oldest first.
    /// Empty: it says nothing of them.
    pub fn in_report(report: &serde_json::Value) -> Vec<Self> {
        let days = report.get("days").cloned().unwrap_or_default();
        let mut days: Vec<Self> = serde_json::from_value(days).unwrap_or_default();
        // (It may come from another computer.)
        days.retain(|day| day.date.len() <= MAX_DATE);
        days.drain(..days.len().saturating_sub(MAX_DAYS));
        days
    }
}

/// What a chat used, as its agent says it. What it doesn't say is `None`.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ChatUse<'a> {
    pub reply: Option<&'a Tokens>,
    pub whole: Option<&'a Tokens>,
    pub cost_usd: Option<f64>,
    /// As [`Usage::at_rates`].
    pub at_rates: bool,
}

impl<'a> ChatUse<'a> {
    /// Of the chat with these turns, the oldest first.
    pub fn of(turns: &'a [Turn]) -> Self {
        let last = turns.iter().rposition(Turn::says_use);
        let last = last.map(|at| (&turns[at], &turns[at + 1..]));
        let last = last.filter(|(last, later)| !later.iter().any(|t| t.is_by_another_than(last)));
        let usage = last.and_then(|(turn, _)| turn.usage.as_ref());
        usage.map_or_else(Self::default, Self::said)
    }

    /// As it was when a turn with this usage ended.
    pub fn said(usage: &'a Usage) -> Self {
        let whole = usage.whole.as_ref();
        let at_rates = usage.at_rates || whole.is_some_and(|w| w.at_rates);
        let cost = whole.and_then(|w| w.cost_usd);
        Self {
            reply: usage.reply.as_ref(),
            whole: whole.and_then(|w| w.tokens.as_ref()),
            // A plan's chat for nothing has no price to tell.
            cost_usd: cost.filter(|cost| !at_rates || *cost > 0.),
            at_rates,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.reply.is_none() && self.whole.is_none() && self.cost_usd.is_none()
    }
}

/// "$1,234.56", "$0.008".
pub fn dollars(amount: f64) -> String {
    let digits = if amount > 0. && amount < 0.01 { 4 } else { 2 };
    let scale = 10_u64.pow(digits);
    // (A float too big for it, or below nothing, stays within bounds.)
    let all = (amount * scale as f64).round() as u64;
    let mut whole = (all / scale).to_string();
    let count = whole.len();
    for threes in 1..count.div_ceil(3) {
        whole.insert(count - 3 * threes, ',');
    }
    let mut rest = format!("{:0width$}", all % scale, width = digits as usize);
    while rest.len() > 2 && rest.ends_with('0') {
        rest.pop();
    }
    format!("${whole}.{rest}")
}

/// An earlier turn a thread's snapshot left out, as its outline shows it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TurnOutline {
    /// The message that started it, whole.
    pub message: Item,
    /// The start of the agent's last reply in it, if it replied.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reply: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Item {
    pub id: ItemId,
    pub thread_id: ThreadId,
    pub turn_id: Option<TurnId>,
    /// Position within the thread timeline.
    pub ordinal: u64,
    pub status: ItemStatus,
    pub body: ItemBody,
    pub updated_at_ms: i64,
    /// The subagent (Task/Agent tool call) this item belongs to, if any.
    #[serde(default)]
    pub parent_id: Option<ItemId>,
    /// When the item began (older items don't have it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at_ms: Option<i64>,
}

/// What a project's agents and the person wrote down for later ones.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct NotesOverview {
    /// `MEMORY.md`, a line for each note. `None`: there is none yet, or it
    /// can't be read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index: Option<String>,
    /// The last changed first.
    pub notes: Vec<NoteInfo>,
    /// Deleted ones that can be put back, the last deleted first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gone: Vec<GoneNote>,
    /// What a note said before, by its file, the last one first: as many as
    /// a menu shows.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub earlier: BTreeMap<String, Vec<NoteVersion>>,
    /// Where they are on the engine's computer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
}

/// So many characters a project's instructions may have.
pub const MAX_INSTRUCTIONS: usize = 4_000;

/// What the person gave a project for its agents, beside its folders.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProjectContext {
    /// The person's words for every chat of the project; empty when there are
    /// none.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub instructions: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<ProjectSkill>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<ProjectTool>,
    /// From the marketplace. Each one's tools are among the `tools`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plugins: Vec<ProjectPlugin>,
    /// What agents have for all chats and the project's go without.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub agents_off: LeftOutBy,
    /// Its chats that have some of that still, as their agent started before
    /// it was turned off and isn't done: what each of them has.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agents_still: Vec<(HarnessId, LeftOut)>,
    /// What its agents may change about it.
    #[serde(default)]
    pub agents_may: AgentsMay,
    /// What they changed, the newest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changes: Vec<MadeChange>,
    /// Why some of it is missing here: it can't be read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProjectSkill {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    pub is_on: bool,
    /// Why agents can't be given it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    /// The project's own copy of its folder, for the person to change.
    pub path: String,
    /// The agents that have one of that name among their own skills, and so load it in every chat of theirs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub also_in: Vec<HarnessId>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ContextChange {
    /// `over`: what the person was shown. `Conflict` if they are others by
    /// now.
    Instructions {
        text: String,
        over: String,
    },
    /// The folder with the skill's SKILL.md, which is copied.
    AddSkill {
        path: String,
    },
    TurnSkill {
        id: String,
        is_on: bool,
    },
    /// The last one can be put back.
    RemoveSkill {
        id: String,
    },
    RestoreSkill {
        id: String,
    },
    /// Adds the tool, or puts it in the place of the one with its id.
    SaveTool {
        draft: ToolDraft,
    },
    TurnTool {
        id: String,
        is_on: bool,
    },
    /// Its keys go with it. The last one can be put back.
    RemoveTool {
        id: String,
    },
    RestoreTool {
        id: String,
    },
    /// Forgets the person's sign-in to it, and tells its service. One of a
    /// plugin's: to all of the plugin's.
    SignOutOfTool {
        id: String,
    },
    /// With its tools.
    TurnPlugin {
        id: String,
        is_on: bool,
    },
    /// With its tools and their keys. The last one can be put back.
    RemovePlugin {
        id: String,
    },
    RestorePlugin {
        id: String,
    },
    /// Those that are in `keys`; the others stay.
    SavePluginKeys {
        id: String,
        keys: Vec<ToolKey>,
    },
    /// Whether the project's chats have these of what their agents have for
    /// all chats. Nothing is written into an agent's settings.
    TurnAgents {
        parts: LeftOutBy,
        is_on: bool,
    },
    /// Whether its agents may change it themselves.
    AgentsMay {
        may: AgentsMay,
    },
}

/// An MCP server that agents have in the person's own settings, for every
/// chat.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentsTool {
    pub name: String,
    /// The ones that have it, and run the same.
    pub agents: Vec<HarnessId>,
    /// Those of them that load it in every chat: they can't go without it in
    /// a project.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub always: Vec<HarnessId>,
    /// Which one it is, for `Request::MoveToolHere`: another one that takes
    /// its name has another. It says nothing of what it runs.
    pub seen: String,
    /// Why it can't move into a project, in a sentence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub obstacle: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct AgentsTools {
    pub tools: Vec<AgentsTool>,
    /// Agents whose settings can't be read.
    pub unread: Vec<HarnessId>,
}

/// A plugin the person added to a project from the marketplace.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProjectPlugin {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// For `Request::PluginIcon`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logo: Option<String>,
    /// The marketplace it came from: "Claude Code".
    pub from: String,
    pub is_on: bool,
    /// "Tools, 4 skills and 6 commands"
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub brings: String,
    /// Its marketplace had another version of it, when that was last read.
    #[serde(default, skip_serializing_if = "is_false")]
    pub has_update: bool,
}

/// What to look for in the marketplace.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct PluginSearch {
    pub typed: String,
    /// `None`: the popular ones. Something typed looks through all of them.
    pub kind: Option<PluginKind>,
    /// Only one marketplace (`Marketplace::id`).
    pub market: Option<String>,
    /// How many cards are wanted.
    pub most: u32,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PluginKind {
    Work,
    Design,
    Data,
    Coding,
    Writing,
}

/// What the marketplaces have, as far as they were read.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PluginsFound {
    /// The likeliest first.
    pub cards: Vec<PluginCard>,
    /// How many there are, with those left out here.
    pub count: u32,
    /// The marketplaces something came from.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub markets: Vec<Marketplace>,
    /// The ones the person added: "owner/name" on GitHub.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub added: Vec<String>,
    /// More is on its way: `Event::MarketplacesChanged` says when.
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_loading: bool,
    /// Nothing at all could be read so far.
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_empty: bool,
    /// The names of those that couldn't be read.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failed: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Marketplace {
    pub id: String,
    pub name: String,
}

/// One plugin in the marketplace.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PluginCard {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logo: Option<String>,
    /// The agents whose marketplaces have it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agents: Vec<HarnessId>,
    /// The marketplace it is from, if that is no agent's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// The project has it.
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_added: bool,
}

/// Which plugin the person looks at.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PluginAt {
    /// A card of the marketplace; `market`: of the one that was picked.
    Card {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        market: Option<String>,
    },
    /// One the project has.
    Project { id: String },
}

/// A plugin as the person sees it before they add it, and after. Nothing in
/// it has run.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PluginLook {
    /// What was fetched, for `Request::AddPlugin`. `None`: nothing was; it is
    /// what the project has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// The project's plugin, if it has this one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<String>,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logo: Option<String>,
    /// "By Acme · From Claude Code · also in Codex"
    pub from: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<String>,
    /// "Tools, 4 skills and 6 commands"
    pub brings: String,
    /// What each agent has of it.
    pub agents: Vec<(String, String)>,
    /// "Connects to mcp.example.com"
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub places: String,
    /// Tools of it that can't be used, and why.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub left_out: Vec<(String, String)>,
    /// When something in it runs by itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scripts: Option<String>,
    /// All that does.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub runs: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub asks: Vec<PluginAsk>,
    /// There is a newer version, and why it can't be had now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_update: Option<String>,
}

/// Something the person has to give a plugin.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PluginAsk {
    pub name: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub help: String,
    /// It is an address, not a key.
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_address: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_optional: bool,
    /// Its maker has words for it.
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_told: bool,
    /// There is one, which stays if nothing is typed.
    #[serde(default, skip_serializing_if = "is_false")]
    pub has_one: bool,
}

/// One of a project's own MCP servers. Never with a key in it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProjectTool {
    pub id: String,
    pub name: String,
    /// What the person typed: a command line, or a web address.
    pub target: String,
    pub is_web: bool,
    /// The plugin it came with (`ProjectPlugin::id`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<String>,
    /// The variables or headers whose values are kept.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub key_names: Vec<String>,
    pub is_on: bool,
    /// How many tools it had when it was last tried.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_count: Option<u32>,
    /// Why it couldn't start the last time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    #[serde(default)]
    pub sign_in: ToolSignIn,
    /// It was in these agents' own settings, and can go back there.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub moved_from: Vec<HarnessId>,
}

/// How it stands with the person's sign-in to a tool at a web address.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ToolSignIn {
    pub is_done: bool,
    /// It wants one, or another one.
    pub is_wanted: bool,
    /// The person is signed in, and it needs them to allow more.
    pub wants_more: bool,
    /// Its page is open, or about to be.
    pub is_waiting: bool,
    /// Whose page it is: "accounts.example.com".
    pub at: Option<String>,
}

/// A tool as the person types it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ToolDraft {
    /// A new one's is made by the app (a UUID), and stays through its checks.
    pub id: String,
    pub name: String,
    pub target: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keys: Vec<ToolKey>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ToolKey {
    pub name: String,
    /// `None`: the one that is saved stays.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<SecretString>,
}

/// What trying a tool came to.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ToolFound {
    /// The names of what it has.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<String>,
    /// Why it doesn't work, in a sentence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    /// Signing in would solve it.
    #[serde(default, skip_serializing_if = "is_false")]
    pub wants_sign_in: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NoteInfo {
    /// Its name among the project's notes: `release-flow.md`.
    pub file: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// The person's rule: written by them, or by an agent in their words.
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_rule: bool,
    pub bytes: u64,
    /// "the person", "t3 (Claude Code)". `None`: changed outside the app.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_ms: Option<i64>,
}

/// What a note said before.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NoteVersion {
    pub id: String,
    /// When it was replaced or deleted.
    pub at_ms: i64,
    /// Who had written it.
    pub by: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GoneNote {
    pub file: String,
    /// What it said when it was deleted. One that was taken away outside
    /// the app: what the last save before that replaced.
    pub version: NoteVersion,
}

/// A note as the person writes it.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct NoteDraft {
    #[serde(default)]
    pub name: String,
    /// What it says, or when to read it: agents see this first.
    #[serde(default)]
    pub description: String,
    /// Agents can't change it then.
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_rule: bool,
    pub body: String,
}

/// The note that the person had before them (`Response::Note`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NoteSeen {
    pub file: String,
    pub text: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ItemStatus {
    InProgress,
    Completed,
    Failed,
    Declined,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ItemBody {
    /// Inherited fork context, saved before the first turn and included
    /// with the user's first message to the agent.
    ContextSummary {
        text: String,
    },
    /// Cross-harness context handoff recorded when a thread switches
    /// harnesses mid-conversation.
    Handoff {
        from_harness: HarnessId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from_model: Option<String>,
        to_harness: HarnessId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to_model: Option<String>,
        strategy: HandoffStrategy,
        #[serde(default)]
        selected_items: u32,
        #[serde(default)]
        omitted_items: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        delivery: Option<HandoffDelivery>,
        text: String,
        /// `text` in short, for the person.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        told: Option<Box<Told>>,
        /// The person's setting changed the agent, because the one before
        /// ran low (`[threads] when_low`).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        ran_low: bool,
        /// The new agent goes on with a turn that was cut off: the message
        /// after this is the engine's, not the person's.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        carries_on: bool,
        /// A limit had ended that turn, not a mistake or a stop.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        after_limit: bool,
    },
    UserMessage {
        text: String,
        /// Images sent with the message.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<AttachmentRef>,
        /// Who wrote it, when that wasn't the person.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<MessageFrom>,
    },
    /// What happened in the project, in its coordinator's chat: a thread
    /// started, reported, ended or asks something. The item's id is the
    /// card's, and a card that changes is this item again.
    Card {
        /// As `aere-wire`'s `Card` is written. An app that can't draw it
        /// shows `words`.
        card: serde_json::Value,
        words: String,
    },
    AssistantMessage {
        text: String,
    },
    Reasoning {
        text: String,
    },
    ToolCall {
        tool: String,
        tool_kind: ToolKind,
        title: String,
        input: serde_json::Value,
        output: Option<String>,
        is_error: bool,
        /// Pictures the tool answered with (an image file it read, a
        /// screenshot), stored by the daemon with the thread's attachments.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        images: Vec<AttachmentRef>,
    },
    Notice {
        level: NoticeLevel,
        text: String,
    },
    Error {
        text: String,
    },
}

impl ItemBody {
    /// Mutable access to the streamed text of this item, if it has one.
    pub fn stream_text_mut(&mut self, channel: crate::DeltaChannel) -> Option<&mut String> {
        use crate::DeltaChannel::*;
        match (self, channel) {
            (ItemBody::AssistantMessage { text }, Text) => Some(text),
            (ItemBody::Reasoning { text }, Reasoning) => Some(text),
            (ItemBody::ToolCall { output, .. }, Output) => Some(output.get_or_insert_default()),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HandoffStrategy {
    Full,
    Delta,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HandoffDelivery {
    Injected,
    Inline,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ToolKind {
    Command,
    FileChange,
    FileRead,
    Search,
    WebFetch,
    Mcp,
    Subagent,
    Todo,
    Other,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum NoticeLevel {
    Info,
    Warning,
}

/// An approval or question the harness is waiting on.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RuntimeRequest {
    pub id: RequestId,
    pub thread_id: ThreadId,
    pub turn_id: Option<TurnId>,
    pub item_id: Option<ItemId>,
    pub kind: RequestKind,
    pub title: String,
    pub detail: serde_json::Value,
    pub options: Vec<DecisionKind>,
    pub status: RequestStatus,
    pub decision: Option<DecisionKind>,
    pub opened_at_ms: i64,
    /// What the user answered (questions) or said (a plan sent back).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply: Option<RequestReply>,
}

/// What the threads of a project may do without asking, because the person
/// picked "Always allow in this project". Aere keeps it: the agent hears a
/// yes for once each time, so taking it back works at once.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Allowed {
    /// Files of the project.
    Read,
    Search,
    Edit,
    /// Exactly this one, in this folder.
    Command {
        command: String,
        folder: String,
    },
    /// The project's memory.
    Memory,
    /// Safe Aere project tools (never `project_setup`, cross-project
    /// `message_thread`, `resolve_thread(stop: true)`, or external MCP tools).
    ProjectTools,
}

/// What an answer shows beside its words.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum MediaKind {
    Picture,
    Video,
    Audio,
}

/// What a chat has for a picture, video or sound its agent named
/// ([`crate::Request::FindMedia`]).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "found", rename_all = "snake_case")]
pub enum MediaFound {
    /// A file on the daemon's computer. `size`: a picture's, upright.
    File {
        path: String,
        kind: MediaKind,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        size: Option<(u32, u32)>,
        /// Another number once the file was written again.
        #[serde(default)]
        version: u64,
    },
    /// A video or sound on the web, of which nothing was loaded.
    Web {
        address: String,
        kind: MediaKind,
    },
    /// It is only looked for once the person presses it.
    Asks,
    /// On the web, and nothing to show here. It opens.
    Link {
        address: String,
    },
    /// A file of another kind.
    Other {
        path: String,
    },
    /// Nobody answered. It may later.
    Offline,
    Missing,
}

impl Allowed {
    /// "Edit files". `line`: how its command and folder fit into a line of
    /// so many characters.
    pub fn words(&self, line: impl Fn(&str, usize) -> String) -> String {
        match self {
            Self::Read => "Read files".into(),
            Self::Search => "Search files".into(),
            Self::Edit => "Edit files".into(),
            Self::Command { command, folder } => {
                format!("Run `{}` in {}", line(command, 80), line(folder, 60))
            }
            Self::Memory => "Use the project\u{2019}s memory".into(),
            Self::ProjectTools => "Use this project\u{2019}s Aere tools".into(),
        }
    }
}

/// In a step's input: the agent didn't say what it runs, and `command` holds
/// what it calls the step.
pub const COMMAND_IS_TITLE: &str = "_command_is_title";

/// In the `detail` of a thread's request, from the daemon alone: the
/// [`Allowed`] that "Always allow in this project" would add for it.
pub const ALLOW_HERE: &str = "allow_here";
/// The same: why that isn't offered this time, in words.
pub const NOT_HERE: &str = "allow_here_not";

/// In the `detail` of a request the daemon makes: a yes sets up a browser.
/// Agents' own requests have nothing of theirs at this level.
pub const SETS_UP_BROWSER: &str = "sets_up_browser";

/// The same for a question an agent asked with our `ask_person`.
pub const ASKED_WITH: &str = "asked_with";
pub const ASK_PERSON: &str = "ask_person";
/// The same for `notify_person`'s app-owned approval request.
pub const NOTIFY_PERSON: &str = "notify_person";
/// The same for questions an agent put to the person in a message, by itself, without waiting for the answer: the message's own id.
pub const ASKED_IN: &str = "asked_in";
/// The same for a change of its project that an agent wants. What that is
/// stands under [`CHANGE`].
pub const PROJECT_SETUP: &str = "project_setup";
pub const CHANGE: &str = "change";

/// The same for a chat that wants to work on another machine: which one
/// ([`OnMachine`]).
pub const ON_MACHINE: &str = "on_machine";

/// The same for a step the agent's own reviewer refused, which the person may
/// allow once: what the agent is told then, `true` once it was.
pub const HELD: &str = "held";
/// The most characters of such a step, its call and its change together. Its
/// card shows all of them, so that a yes is to nothing the person can't see.
pub const MAX_HELD_CHARS: usize = 6000;

/// The person's answer to one of the questions an agent asked in passing, as it stands in the chat.
pub fn answered_line(question: &str, answer: &str) -> String {
    format!("Re: {question}\n{answer}")
}

impl RuntimeRequest {
    /// Whether a yes to it sets up a browser.
    pub fn sets_up_a_browser(&self) -> bool {
        self.detail.get(SETS_UP_BROWSER).is_some()
    }

    /// Asked with our `ask_person`, or in passing in a way of the agent's own: it outlives its turn, and restarts.
    pub fn is_ask_person(&self) -> bool {
        self.kind == RequestKind::Question
            && (self.asked_in().is_some()
                || self.detail.get(ASKED_WITH).and_then(|v| v.as_str()) == Some(ASK_PERSON))
    }

    /// Asked with our `notify_person`: the daemon's app-owned approval card, never auto-allowed.
    pub fn is_notify_person(&self) -> bool {
        self.kind == RequestKind::ToolApproval
            && self.detail.get(ASKED_WITH).and_then(|v| v.as_str()) == Some(NOTIFY_PERSON)
    }

    /// The agent's own id of the message these questions came in, which goes on in the meantime.
    pub fn asked_in(&self) -> Option<&str> {
        self.detail.get(ASKED_IN).and_then(|v| v.as_str())
    }

    /// Asked with our `project_setup`: only
    /// [`Request::AllowChange`](crate::Request::AllowChange) says yes to it.
    pub fn is_change(&self) -> bool {
        self.kind == RequestKind::Question
            && self.detail.get(ASKED_WITH).and_then(|v| v.as_str()) == Some(PROJECT_SETUP)
    }

    /// What the agent wants to change about its project.
    pub fn change(&self) -> Option<ProjectChange> {
        let change = self.detail.get(CHANGE).filter(|_| self.is_change())?;
        ProjectChange::deserialize(change).ok()
    }

    /// The machine the chat wants to work on, if this asks for that: a yes for
    /// once is one for the chat, the one that lasts is for every chat.
    pub fn on_machine(&self) -> Option<OnMachine> {
        OnMachine::deserialize(self.detail.get(ON_MACHINE)?).ok()
    }

    /// The words on its button for `decision`, but for a plan's.
    pub fn label(&self, decision: DecisionKind) -> &'static str {
        match decision {
            // Some agents keep a yes for longer than the session.
            DecisionKind::AllowSession if self.detail.get("always").is_some() => "Always allow",
            DecisionKind::AllowOnce if self.detail.get(ON_MACHINE).is_some() => {
                "Allow in this chat"
            }
            DecisionKind::AllowOnce if self.is_held() => "Allow once",
            _ => decision.label(),
        }
    }

    /// Held back by the agent's own reviewer: the agent went on without it.
    pub fn is_held(&self) -> bool {
        self.detail.get(HELD).is_some()
    }

    /// The agent doesn't stand still for it, so it outlives the turn and the
    /// agent's program: the answer begins a turn of its own.
    pub fn holds_no_turn(&self) -> bool {
        self.is_ask_person()
            || self.is_change()
            || self.is_held()
            || self.detail.get(ON_MACHINE).is_some()
    }

    /// A question request's questions (`detail.questions`).
    pub fn questions(&self) -> Vec<Question> {
        self.detail
            .get("questions")
            .and_then(|q| serde_json::from_value(q.clone()).ok())
            .unwrap_or_default()
    }

    /// Whether a message the person writes to `harness` is the answer to this,
    /// as typed under "something else" ([`can_be_answer`]).
    pub fn takes_a_message(&self, harness: &HarnessId) -> bool {
        let questions = self.questions();
        // A field without choices may want a number, or be some tool server's
        // (Codex refuses those forms itself).
        let is_agents = harness.as_str() == HarnessId::CODEX || self.is_ask_person();
        self.kind == RequestKind::Question
            && self.status == RequestStatus::Open
            && !questions.is_empty()
            && questions.iter().all(|q| {
                let takes_words = q.allow_other || q.options.is_empty();
                takes_words && !q.secret && (is_agents || !q.options.is_empty())
            })
    }

    /// A plan request's plan, as Markdown (`detail.plan`).
    pub fn plan(&self) -> Option<&str> {
        self.detail.get("plan").and_then(|p| p.as_str())
    }

    /// A secret request's details (`detail.secret`).
    pub fn secret_prompt(&self) -> Option<SecretPrompt> {
        self.detail
            .get("secret")
            .and_then(|s| serde_json::from_value(s.clone()).ok())
    }
}

/// Default auto-delete timeout for ephemeral secret files (5 minutes).
pub const DEFAULT_SECRET_TTL_SECONDS: u64 = 300;
/// Minimum allowed auto-delete timeout for ephemeral secret files.
pub const MIN_SECRET_TTL_SECONDS: u64 = 10;
/// Maximum allowed auto-delete timeout for ephemeral secret files (1 hour).
pub const MAX_SECRET_TTL_SECONDS: u64 = 3600;

fn default_secret_ttl_seconds() -> u64 {
    DEFAULT_SECRET_TTL_SECONDS
}

/// A secret string carried only between the UI and the daemon for out-of-band
/// delivery. Never reveals its value in `Debug`, and zeroes its buffer on drop.
#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(transparent)]
pub struct SecretString(String);

impl SecretString {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn expose(&self) -> &str {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl std::fmt::Debug for SecretString {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[REDACTED]")
    }
}

impl Drop for SecretString {
    fn drop(&mut self) {
        let mut bytes = std::mem::take(&mut self.0).into_bytes();
        bytes.fill(0);
    }
}

/// Where Aere Agents writes a secret submitted out-of-band on the host machine.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SecretTarget {
    /// A one-time private file under `<home>/run/secrets/` auto-deleted after
    /// `ttl_seconds` (or sooner via `delete_secret`).
    EphemeralFile {
        #[serde(default = "default_secret_ttl_seconds")]
        ttl_seconds: u64,
    },
    /// Write the secret directly to a specific file on the host.
    File {
        path: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        append_newline: bool,
    },
    /// Set or update `env_key=...` inside a `.env`-style file on the host.
    EnvFile { path: String, env_key: String },
}

impl Default for SecretTarget {
    fn default() -> Self {
        Self::EphemeralFile {
            ttl_seconds: DEFAULT_SECRET_TTL_SECONDS,
        }
    }
}

/// Details of an open out-of-band secret request (`RequestKind::Secret`;
/// stored under `detail.secret`). Never holds the secret value itself.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SecretPrompt {
    /// Short name of the secret (e.g. "Production DB password").
    pub label: String,
    /// Why the agent needs it and how it will be used.
    #[serde(default)]
    pub reason: String,
    /// Where Aere Agents will write the secret on the host machine.
    pub target: SecretTarget,
    /// Exact resolved path on the host (for `File` / `EnvFile`), or the
    /// private secrets directory (for `EphemeralFile`), shown to the user so
    /// they can verify the destination before submitting.
    #[serde(default)]
    pub resolved_path: String,
}

/// Whether `message` can be the answer to a question: something is said, and
/// it is no command of the agent's ("/compact"; "/usr/local is fine" is none).
/// One that names another chat gives the right to read it, as only a message
/// does.
pub fn can_be_answer(message: &str) -> bool {
    let message = message.trim();
    let is_command = message
        .strip_prefix('/')
        .is_some_and(|rest| !rest.split_whitespace().next().unwrap_or("").contains('/'));
    !message.is_empty() && !is_command && crate::thread_ref::ids(message).next().is_none()
}

/// One question an agent asks (`RequestKind::Question`; the request's
/// `detail` is `{"questions": [Question…]}`).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Question {
    /// What the answer is keyed by when it goes back to the agent.
    pub id: String,
    /// A short label for it (a tab, a chip).
    #[serde(default)]
    pub header: String,
    pub question: String,
    #[serde(default)]
    pub options: Vec<QuestionOption>,
    /// More than one option may be picked.
    #[serde(default)]
    pub multi_select: bool,
    /// The user may type an answer of their own.
    #[serde(default)]
    pub allow_other: bool,
    /// The typed answer is a secret (hide it as it is typed).
    #[serde(default)]
    pub secret: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct QuestionOption {
    pub label: String,
    #[serde(default)]
    pub description: String,
}

/// What goes back with a decision beyond allow/deny.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct RequestReply {
    /// Answers to a question request, one per question answered.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub answers: Vec<QuestionAnswer>,
    /// Words for the agent (a plan sent back: what to change).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct QuestionAnswer {
    /// The question's `id`.
    pub id: String,
    /// Labels picked and/or text typed.
    pub answers: Vec<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RequestKind {
    ToolApproval,
    FileChangeApproval,
    /// The agent asks the user something (`detail.questions`).
    Question,
    /// The agent has a plan and asks to go ahead with it (`detail.plan`).
    /// Allow = approve, AllowSession = approve and accept edits, Deny =
    /// keep planning (with `RequestReply::message` as feedback).
    Plan,
    /// The agent requests a secret delivered out-of-band on the host machine
    /// (`detail.secret`). The secret never enters chat, logs, or model context.
    Secret,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RequestStatus {
    Open,
    Resolved,
    Expired,
}

/// Canonical approval decisions (PLAN §2.7 mapping table).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DecisionKind {
    AllowOnce,
    AllowSession,
    Deny,
    DenyAndStop,
}

impl DecisionKind {
    pub fn label(self) -> &'static str {
        match self {
            DecisionKind::AllowOnce => "Allow",
            DecisionKind::AllowSession => "Allow for session",
            DecisionKind::Deny => "Deny",
            DecisionKind::DenyAndStop => "Deny & stop",
        }
    }
}
