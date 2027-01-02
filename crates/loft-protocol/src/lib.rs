// Changed for Aere Agents.
//! Wire types shared by `aere-agentsd` and its clients (PLAN §1.6).
//!
//! Everything here is plain serde data: no I/O, no async, no GPUI. Frames are
//! length-delimited JSON (`u32` big-endian length prefix) carrying [`ClientMsg`]
//! and [`ServerMsg`].

pub mod accounts;
pub mod agent_plugins;
pub mod agent_rows;
pub mod artifacts;
pub mod automation;
pub mod command_text;
pub mod deleting;
pub mod devices;
pub mod door;
pub mod earlier;
pub mod folding;
pub mod ids;
pub mod machines;
pub mod model;
pub mod pages;
pub mod pay;
pub mod project_change;
pub mod project_kit;
pub mod project_models;
pub mod project_shape;
pub mod thread_ref;
pub mod updates;
pub mod voice;
pub mod waits;
pub mod workbench;

pub use accounts::*;
pub use agent_plugins::*;
pub use artifacts::*;
pub use automation::*;
pub use deleting::*;
pub use devices::*;
pub use door::*;
pub use earlier::*;
pub use folding::*;
pub use ids::*;
pub use machines::*;
pub use model::*;
pub use pages::*;
pub use pay::*;
pub use project_change::{
    AgentsMay, ChangeState, MadeChange, NewInstructions, NewModel, NewSkill, NewTool, ProjectChange,
};
pub use project_shape::*;
pub use updates::*;
pub use voice::*;
pub use workbench::*;

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// For `skip_serializing_if`: an offset of 0 is left off the wire.
pub(crate) fn is_zero(n: &u64) -> bool {
    *n == 0
}

/// For `skip_serializing_if`: `false` is left off the wire.
pub(crate) fn is_false(b: &bool) -> bool {
    !*b
}

/// Bumped on any incompatible wire change. The daemon accepts `N` and `N-1`.
pub const PROTOCOL_VERSION: u32 = 1;

/// Largest message either side sends or accepts (256 MiB). A long thread's
/// snapshot alone runs to tens of megabytes; nothing should come near this.
pub const MAX_FRAME_LEN: usize = 256 * 1024 * 1024;

/// Largest message the daemon accepts from a web session (16 MiB): requests
/// are small, and the browser is on the network.
pub const MAX_REMOTE_FRAME_LEN: usize = 16 * 1024 * 1024;

/// The same for an agent's programs, both ways. More than the pictures one
/// browser script may answer with (24 MB).
pub const MAX_AGENT_FRAME_LEN: usize = 32 * 1024 * 1024;

/// The capability of a browser that unpacks compressed messages: the daemon
/// then sends any message of [`DEFLATE_FROM`] bytes or more as a binary
/// WebSocket message holding raw deflate (RFC 1951) of its JSON. Smaller
/// ones stay text. A thread's snapshot can be megabytes, and over a slow
/// link shrinking it fourfold saves seconds per thread switch.
pub const DEFLATE: &str = "deflate";

/// The notice in a chat, in progress for as long as its turn waits for memory.
pub const WAITS_FOR_MEMORY: &str = "Waiting for memory to free up";
/// The capability of an app on the daemon's own computer: someone at it
/// hears what it plays. The pages of the daemon's browser it watches play
/// their sound on that computer's speakers, unless someone elsewhere (a
/// phone) used the page since. Every other tab is muted. They are also
/// pictured for it at every device pixel and as often as Chrome draws:
/// nothing between it and the browser is slower than memory. Only counts on
/// the daemon's socket, never from a browser session.
pub const SOUND: &str = "sound";
/// Hello capability: this client says itself when the person has it in front
/// of them ([`ClientMsg::InFront`]). Of any other they are said to be there
/// as long as it is connected.
pub const PRESENCE: &str = "presence";
/// Hello capability: no window shows what this client hears, so whatever the
/// person has to read is kept for the next one that does.
pub const NO_WINDOW: &str = "no-window";
/// Messages at least this long are compressed for a [`DEFLATE`] client.
pub const DEFLATE_FROM: usize = 8 * 1024;

// ---------------------------------------------------------------------------
// Client → daemon
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMsg {
    /// Who is calling, before anything else on the daemon's local socket:
    /// the person's own programs show the key only they can read, an agent's
    /// the key of its session (`docs/who-may.md`). A browser signs in with
    /// its cookie instead and never sends this.
    Key {
        key: SecretString,
    },
    /// Instead of [`ClientMsg::Hello`], from the person's own program: another
    /// machine of theirs is on this connection (`aere-agentsd attach`). From
    /// here on each frame, both ways, is one line of `aere-wire`.
    Attach,
    /// Instead of [`ClientMsg::Hello`], from an agent's program: from here on
    /// each frame, both ways, is one MCP message to or from this tool of its
    /// project (`aere-agentsd tool`). The answer is [`ServerMsg::Tool`].
    Tool {
        id: String,
    },
    /// Instead of [`ClientMsg::Hello`], from an agent's program: from here on
    /// each frame, both ways, is bytes of one `ssh` to or from this machine of
    /// the person's (`aere-agentsd machine`); an empty one ends its side. The
    /// answer is [`ServerMsg::Machine`], or [`ServerMsg::Fatal`] with why not.
    Machine {
        id: String,
        /// What it says it is to do there, for the person to read.
        command: Option<String>,
    },
    Hello(Hello),
    Request {
        id: u64,
        body: Request,
    },
    Subscribe {
        sub_id: u64,
        topic: Topic,
    },
    Unsubscribe {
        sub_id: u64,
    },
    /// This viewer has shown [`ServerMsg::PageFrame`] (or
    /// [`ServerMsg::DeviceFrame`]) `seq` and is ready for the next. One frame is in flight per subscription, so a slow link
    /// gets fewer frames instead of a growing queue.
    PageFrameAck {
        sub_id: u64,
        seq: u64,
    },
    /// The person has one of this client's windows in front of them now, or
    /// none any more. From a client with [`PRESENCE`]; no answer.
    InFront {
        is: bool,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Hello {
    pub protocol_version: u32,
    pub client_kind: ClientKind,
    pub client_build: String,
    /// Optional client capabilities, e.g. [`DEFLATE`] (a browser that unpacks
    /// compressed messages) or [`SOUND`]. Unknown ones are ignored
    /// (`"browser"`, which app windows sent while they hosted agents'
    /// browser, is now unused).
    #[serde(default)]
    pub capabilities: Vec<String>,
    /// Its process on its computer: an app has a connection for each window
    /// ([`ShutdownReason::AppEnds`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process: Option<u32>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum ClientKind {
    LocalUi,
    RemoteUi,
    McpBridge,
    Cli,
    Test,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    Ping,
    AddProject {
        path: String,
        #[serde(default)]
        name: Option<String>,
    },
    RenameProject {
        project_id: ProjectId,
        name: String,
    },
    /// Whether the person hears of its threads outside the app
    /// (`Response::Project`).
    MuteProject {
        project_id: ProjectId,
        is_muted: bool,
    },
    /// Settings for agents: current values, settable keys, themes
    /// (`Response::Json`).
    GetSettings,
    /// Tokens and cost over every thread's turns (`Response::Json`): totals,
    /// and per day, agent, model, project and thread over the days
    /// `from_day..=to_day` (unset: since the first turn / up to today).
    /// Days are local to the asker (`utc_offset_min` east of UTC), counted
    /// from 1970-01-01.
    UsageReport {
        #[serde(default)]
        utc_offset_min: i32,
        #[serde(default)]
        from_day: Option<i64>,
        #[serde(default)]
        to_day: Option<i64>,
    },
    /// Set one known setting (`ui.theme`, `harness.codex.default_model`…);
    /// `null` resets it (`Response::Text`).
    ChangeSetting {
        key: String,
        value: serde_json::Value,
    },
    /// Save a colour theme (its TOML) and optionally switch to it. Saved
    /// under `id` (`custom:<name>`) when given, else under a name made from
    /// the theme's own.
    SaveTheme {
        toml: String,
        #[serde(default)]
        select: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
    },
    /// A new project: a name is all it takes. Without folders its threads
    /// work in a folder of their own that Aere makes. Another project may
    /// have the same folders. No `icon`: a star. Answers
    /// `Response::Project`.
    NewProject {
        name: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        folders: Vec<PickedFolder>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        icon: Option<NewIcon>,
    },
    /// Change a project's name, folders or icon; what is left out stays as
    /// it is. Threads that have begun stay where they work. Answers
    /// `Response::Project`. `over`: the folders it had when `folders` was
    /// made of them. If it has others by now nothing is changed, and the
    /// answer is `Response::ProjectChanged`.
    EditProject {
        project_id: ProjectId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        folders: Option<Vec<PickedFolder>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        over: Option<Vec<WorkFolder>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        icon: Option<NewIcon>,
    },
    /// Put a project away, or bring it back. Nothing of it is lost; nothing
    /// new begins in it meanwhile. Answers `Response::Project`.
    ArchiveProject {
        project_id: ProjectId,
        archived: bool,
    },
    /// What a folder is that the person may pick (`Response::Folders`: the
    /// folder, or none if it isn't there).
    LookAtFolder {
        path: String,
    },
    /// Folders in the person's home with `name` in theirs, the best match
    /// first (`Response::Folders`).
    FindFolders {
        name: String,
    },
    /// A project's icon: an image file, or `None` for its stamp (answers
    /// `Response::Project`).
    SetProjectIcon {
        project_id: ProjectId,
        #[serde(default)]
        icon: Option<String>,
    },
    /// What new threads in a project start with (answers
    /// `Response::Project`).
    SetProjectDefaults {
        project_id: ProjectId,
        defaults: ProjectDefaults,
    },
    /// Remove a project from Aere Agents: its threads are deleted (worktrees
    /// and checkpoints too); the folder on disk is left alone.
    RemoveProject {
        project_id: ProjectId,
    },
    /// A new project named `name`: a git repository (README, first commit)
    /// in a folder named after it, under `parent` (default: Aere Agents'
    /// projects folder), optionally published as a private GitHub
    /// repository. Answers `Response::Project`.
    CreateProject {
        #[serde(default)]
        parent: Option<String>,
        name: String,
        #[serde(default)]
        github: bool,
    },
    /// The GitHub account `gh` is signed in to (`Response::Text`, empty if
    /// none).
    GitHubLogin,
    /// A project cloned from `source` (a git URL, or GitHub `owner/repo`
    /// with `github`) into `parent` (answers `Response::Project`).
    CloneProject {
        parent: String,
        source: String,
        #[serde(default)]
        github: bool,
    },
    /// A thread without a project (a chat): kept in the built-in "Chats"
    /// project, working in an empty folder of its own, or in `folder`: right
    /// in it, or (`own_copy`, git only) in a copy of its own. Answers
    /// `Response::Thread`.
    CreateChat {
        harness: HarnessId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        folder: Option<String>,
        #[serde(default, skip_serializing_if = "is_false")]
        own_copy: bool,
    },
    /// Another folder for a chat outside projects that hasn't begun, or none
    /// (answers `Response::Thread`).
    SetChatFolder {
        thread_id: ThreadId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        folder: Option<String>,
        #[serde(default, skip_serializing_if = "is_false")]
        own_copy: bool,
    },
    /// Give one chat a folder more, whatever its part and whether it has
    /// begun, or take one of those out again (answers `Response::Thread`).
    /// An agent that runs goes on without a word of it until it has nothing
    /// left to do.
    ChangeChatFolders {
        thread_id: ThreadId,
        change: ChatFolderChange,
    },
    /// The agent's own earlier chats, the ones from its terminal too, the
    /// newest first. `after`: the `next` of the page before. Answers
    /// `Response::EarlierChats`.
    EarlierChats {
        harness: HarnessId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after: Option<String>,
    },
    /// Go on with one of the chats that `EarlierChats` listed, in the folder
    /// it ran in. Answers `Response::Thread`: the one that has it already, or
    /// a new one with what was said in it.
    OpenEarlierChat {
        harness: HarnessId,
        id: String,
    },
    /// The person's own name for a listed chat. The agent isn't told.
    RenameEarlierChat {
        harness: HarnessId,
        id: String,
        title: String,
    },
    /// Take a listed chat off Aere's lists, or (`hidden: false`) put it back.
    HideEarlierChat {
        harness: HarnessId,
        id: String,
        hidden: bool,
        /// Delete it: once Undo is over, which `hidden: false` is, the agent
        /// is asked to delete its own copy too. (An older window doesn't say
        /// this, and tells the person that the agent keeps it.)
        #[serde(default, skip_serializing_if = "is_false")]
        at_agent: bool,
    },
    CreateThread {
        project_id: ProjectId,
        harness: HarnessId,
        #[serde(default)]
        title: Option<String>,
    },
    SendMessage {
        thread_id: ThreadId,
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<Attachment>,
    },
    /// A message for the running turn: the agent takes it in at its next
    /// step, without stopping. With no turn running, it starts one.
    Steer {
        thread_id: ThreadId,
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<Attachment>,
        /// Optional reply provenance (`a6` / `a9` Option A).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reply: Option<ReplyMeta>,
    },
    /// Hold a message in the thread's queue: it is sent when the running
    /// turn completes (after those ahead of it). With no turn running and
    /// nothing ahead, it is sent at once. Answers `Response::Ok`.
    Enqueue {
        thread_id: ThreadId,
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<Attachment>,
        /// The question that the person saw above the message box as they
        /// typed this there: it is the answer, if that question still waits
        /// alone. `None` for what a button says for them.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        answers: Option<RequestId>,
        /// Optional reply provenance (`a6` / `a9` Option A).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reply: Option<ReplyMeta>,
    },
    /// Take a queued message out: dropped, or back to the composer.
    Dequeue {
        thread_id: ThreadId,
        id: u64,
    },
    /// Move queued message `id` to where `to` is: after it when moving
    /// down, before it when moving up. The first in line goes next.
    MoveQueued {
        thread_id: ThreadId,
        id: u64,
        to: u64,
    },
    /// Send a queued message now: into the running turn (the agent takes it
    /// in at its next step), or as the next turn when none is running. The
    /// rest stay queued.
    SendQueued {
        thread_id: ThreadId,
        id: u64,
    },
    /// What is queued goes now, message `first` before the others: a running
    /// turn is stopped for it, as `Interrupt` does. It goes as it would after
    /// a turn that completed: as the agent takes it, together or one a turn.
    SendQueueNow {
        thread_id: ThreadId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        first: Option<u64>,
    },
    /// For a thread its agent's usage limit stopped (`Thread::limit`):
    /// carry on by itself when the limit resets (`on`), or don't.
    ResumeAtReset {
        thread_id: ThreadId,
        on: bool,
    },
    /// For a thread whose agent is nearly out of its plan or stopped by its
    /// limit (`Thread::low`): the agent that goes on, one of those offered.
    /// `None`: stay with this one. The agent the thread already has, just
    /// picked by hand: it goes on with the turn the one before was cut off
    /// in, if it was.
    HandOff {
        thread_id: ThreadId,
        #[serde(default)]
        to: Option<HarnessId>,
    },
    /// Stops the running turn, and the turns of threads this one's agent
    /// started (and theirs).
    Interrupt {
        thread_id: ThreadId,
    },
    /// The same, or where no turn runs what the agent left at work in the
    /// background (`Thread::waiting_on`): with its process, if it has no other
    /// way to end that.
    StopWork {
        thread_id: ThreadId,
    },
    /// Ask the thread's agent for a report (`Response::AgentInfo`): its
    /// context window, or plan usage and limits.
    AgentInfo {
        thread_id: ThreadId,
        kind: AgentInfoKind,
    },
    /// Ask an agent directly for its plan limits (`Response::AgentInfo`),
    /// without starting or resuming a thread session.
    PlanLimits {
        harness: HarnessId,
        /// Skip the daemon's short cache and ask the agent again.
        #[serde(default)]
        refresh: bool,
    },
    /// Stop one running subagent (its Agent tool call item), leaving the
    /// rest of the turn alone.
    StopSubagent {
        thread_id: ThreadId,
        item_id: ItemId,
    },
    RespondRequest {
        thread_id: ThreadId,
        request_id: RequestId,
        decision: DecisionKind,
        /// Answers to a question, or feedback on a plan.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reply: Option<RequestReply>,
    },
    /// Pick a mode: one of the agent's own by its `id` (`ModeInfo`), else
    /// the one of the agent's that fits `mode`, else (`None`) whatever the
    /// agent has by itself.
    SetPermissionMode {
        thread_id: ThreadId,
        mode: Option<PermissionMode>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        /// Whose mode was picked. Refused if the thread has another agent by
        /// then: that one may do more in a mode of the same name.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent: Option<HarnessId>,
    },
    /// Switch the model (`None` = the harness default). Applies from the
    /// next turn (Claude switches live).
    SetModel {
        thread_id: ThreadId,
        model: Option<String>,
        /// Whose model was picked. Refused if the thread has another agent by
        /// then.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent: Option<HarnessId>,
    },
    /// Set the reasoning effort (`None` = the model's default). Codex applies
    /// it from the next turn; Claude restarts its process between turns.
    SetEffort {
        thread_id: ThreadId,
        effort: Option<String>,
        /// As in `SetModel`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent: Option<HarnessId>,
    },
    /// Change a thread's harness. Allowed before the first message and
    /// between turns on a started thread (context is handed off when the
    /// next message runs on the new harness).
    SetThreadHarness {
        thread_id: ThreadId,
        harness: HarnessId,
        /// Optional model to select on the target harness.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        /// Optional reasoning effort to select on the target harness.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        effort: Option<String>,
    },
    /// Work in the project checkout or in a new worktree (created on the
    /// first message); only allowed before the first message.
    SetThreadWorkspace {
        thread_id: ThreadId,
        worktree: bool,
        /// Where the worktree starts; `None` = the main branch.
        #[serde(default)]
        base: Option<WorktreeBase>,
    },
    /// A project's branches, for choosing where a worktree starts.
    ListBranches {
        project_id: ProjectId,
    },
    /// Squash-merge a worktree thread's branch into its base branch in the
    /// project checkout (uncommitted work is committed to the branch first).
    /// Answers `Response::Text` with a summary.
    MergeThread {
        thread_id: ThreadId,
        /// Commit message; defaults to the thread title.
        #[serde(default)]
        message: Option<String>,
    },
    /// What `MergeThread` would do now. Changes nothing. Answers
    /// `Response::Merge`.
    LookAtMerge {
        thread_id: ThreadId,
    },
    /// Fork a thread (ADR-0011). The same harness forks natively; another
    /// harness gets a handoff digest saved as inherited context.
    /// The fork gets its own worktree from the parent's
    /// current state unless `share_workspace` (or not a git repo).
    ForkThread {
        thread_id: ThreadId,
        /// Harness for the fork; defaults to the parent's.
        #[serde(default)]
        harness: Option<HarnessId>,
        #[serde(default)]
        share_workspace: bool,
        /// Fork from the end of this turn instead of the latest one.
        #[serde(default)]
        at_turn: Option<TurnId>,
    },
    /// Restore the thread's files to how they were before `turn_id` (undoing
    /// that turn and every later one). The conversation is kept; the agent
    /// is told on its next turn. Answers `Response::Text` with a summary.
    RevertTurn {
        thread_id: ThreadId,
        turn_id: TurnId,
    },
    /// Send what was asked in a turn (its messages and their images) again,
    /// as a new turn: for one that failed (signed out, network down, …).
    RetryTurn {
        thread_id: ThreadId,
        turn_id: TurnId,
    },
    RenameThread {
        thread_id: ThreadId,
        title: String,
    },
    /// One self-contained question to an agent, without tools or a thread
    /// (e.g. "design a colour theme"). Answers `Response::Text`.
    AskOnce {
        prompt: String,
        /// Defaults to Claude Code.
        #[serde(default)]
        harness: Option<HarnessId>,
        /// The agent's default when unset.
        #[serde(default)]
        model: Option<String>,
    },
    /// Save the composer's unsent text (empty clears it).
    SetDraft {
        thread_id: ThreadId,
        text: String,
    },
    /// The person looked at these threads: they have nothing new
    /// (`Thread::is_unread`).
    MarkSeen {
        thread_ids: Vec<ThreadId>,
    },
    /// Bring an archived thread back (its worktree is re-created from the
    /// kept branch).
    UnarchiveThread {
        thread_id: ThreadId,
    },
    /// Push a worktree thread's branch and open a GitHub pull request into
    /// its base with `gh`. Answers `Response::Text` with the PR URL.
    CreatePullRequest {
        thread_id: ThreadId,
    },
    /// Ask GitHub about the thread's pull request now (its state, checks and
    /// review), or look for one on its branch when none is known. What is
    /// new arrives as a thread update; answers `Response::Ok` either way.
    RefreshPullRequest {
        thread_id: ThreadId,
    },
    /// Stop the thread's agent and terminal and remove its worktree (the
    /// branch is kept). A dirty worktree needs `force`.
    ArchiveThread {
        thread_id: ThreadId,
        #[serde(default)]
        force: bool,
    },
    /// Delete a thread for good: stop it, remove its worktree and
    /// checkpoints, and erase its history. Its branch is kept unless its
    /// work is in the base branch and `worktrees.delete_branch` is on.
    DeleteThread {
        thread_id: ThreadId,
    },
    /// What deleting this would take, and what of that Undo couldn't bring
    /// back. Answers `Response::Takes`.
    LookAtDelete {
        what: Doomed,
    },
    /// Take it out of sight and stop its agents, and delete it for good once
    /// there was time for `UndoDelete`. Answers `Response::Deletion`, or
    /// `Response::Takes`, with nothing done, if more would be lost than the
    /// person was `told`.
    Delete {
        what: Doomed,
        #[serde(default)]
        told: Loses,
        /// A project's copies with uncommitted changes that the person was
        /// told of stay, in `<home>/kept`. A thread's always do.
        keep_copies: bool,
    },
    /// Bring back what `Delete` took. `NotFound`: it is deleted for good.
    UndoDelete {
        id: DeletionId,
    },
    /// Remove a worktree thread's worktree (and, per `[worktrees]`, its
    /// branch) once everything on it is in the base branch. The thread
    /// stays (`ThreadWorkspace::Released`); its next message gets a new
    /// worktree. Refused while anything is running there or its work isn't
    /// in the base yet. Answers `Response::Thread`.
    CleanUpWorktree {
        thread_id: ThreadId,
    },
    /// Bring back the branch a cleanup deleted, where it was. Answers
    /// `Response::Thread`.
    RestoreBranch {
        thread_id: ThreadId,
    },
    /// Worktrees and Aere Agents branches that no active thread works in,
    /// across projects, and whether their work is in the main branch.
    /// Answers `Response::WorktreeLeftovers`.
    WorktreeLeftovers,
    /// Remove these leftovers. Each is checked again first: only clean
    /// folders, and only branches whose work is in the main branch, go.
    /// Answers `Response::Text` with a summary.
    RemoveWorktreeLeftovers {
        leftovers: Vec<WorktreeLeftover>,
    },
    /// Re-read `config.toml` (harness and worktree settings changed).
    ReloadConfig,
    /// The update check result kept from the last check. Answers
    /// `Response::UpdateCheck`.
    UpdateStatus,
    /// Check the signed update feed for a newer Aere Agents. `automatic`
    /// only runs while `[updates] check_automatically` is on. Answers
    /// `Response::UpdateCheck`.
    CheckForUpdates {
        #[serde(default)]
        automatic: bool,
    },
    /// Is the harness's CLI installed, where, and which version.
    ProbeHarness {
        harness: HarnessId,
    },
    /// Install the newer release `ProbeHarness` found (its
    /// `HarnessUpdate::command`). Answers `Response::HarnessStatus` once
    /// done; an error carries the end of the command's output.
    UpdateHarness {
        harness: HarnessId,
    },
    /// Set up an agent that isn't installed, or sign in to it. Only from the
    /// app on the daemon's computer.
    SetUpAgent {
        harness: HarnessId,
        action: AgentAction,
    },
    /// The accounts `harness` is signed in to, asked of its own program.
    /// Answers `Response::AgentAccounts`.
    AgentAccounts {
        harness: HarnessId,
    },
    /// The person's own keys, without the keys. Answers
    /// `Response::ServiceKeys`.
    ServiceKeys,
    /// Keep one, look whether it works, or delete it. Answers
    /// `Response::KeysChanged`.
    ChangeKeys {
        change: KeyChange,
    },
    /// Files under a root matching `query` fuzzily (composer `@` mentions).
    FindFiles {
        root: FsRoot,
        query: String,
        #[serde(default = "default_find_limit")]
        limit: u32,
    },
    /// The models a harness offers (cached by the daemon).
    ListModels {
        harness: HarnessId,
        /// Skip the daemon's cache and ask the agent again.
        #[serde(default)]
        refresh: bool,
    },
    /// The slash commands (and skills) `harness` offers in `cwd`, asked of
    /// the agent without a session (answers `Response::Commands`).
    ListCommands {
        harness: HarnessId,
        cwd: String,
        /// The thread they are for, which works there. Without one, what the
        /// folder's own files bring stays out unless it is harmless.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        thread_id: Option<ThreadId>,
    },
    /// Ask the daemon to exit (graceful shutdown or upgrade).
    Shutdown {
        reason: ShutdownReason,
    },
    // -- workbench: files, diffs, terminals, browser, thread queries --------
    ListDir {
        root: FsRoot,
        #[serde(default)]
        rel_path: String,
    },
    /// Answers `Response::File` with the file from `offset` on, as much as
    /// one answer holds; `FileContent::truncated` says there is more.
    ReadFile {
        root: FsRoot,
        rel_path: String,
        #[serde(default, skip_serializing_if = "is_zero")]
        offset: u64,
    },
    GetDiff {
        thread_id: ThreadId,
        scope: DiffScope,
        /// The thread whose agent asks (Aere Agents' MCP server): it sees
        /// only threads it may read (`agent_limits`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<ThreadId>,
    },
    /// More of a thread than its snapshot carries (`Snapshot::Thread::older`).
    ThreadItems {
        thread_id: ThreadId,
        page: ItemsPage,
    },
    /// Open a shell. With `key`, a live terminal opened earlier with the same
    /// key is returned (resized, unless `cols`/`rows` are 0) instead, so a UI
    /// restart reattaches. `command` is typed into the shell as its user
    /// would (so it can be stopped and run again there): into a new one
    /// once it is ready, into a live one only if nothing is running in it.
    TerminalOpen {
        root: FsRoot,
        cols: u16,
        rows: u16,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        command: Option<String>,
        /// In this one of the folders that the thread works on together.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        folder: Option<String>,
    },
    TerminalInput {
        id: TerminalId,
        data: Bytes,
        /// Nobody typed it: the window's own answer to what a program asked.
        #[serde(default)]
        is_answer: bool,
    },
    TerminalResize {
        id: TerminalId,
        cols: u16,
        rows: u16,
        /// The person went into it in this window: it is theirs, whoever used
        /// it elsewhere. Without, the window only has another size, which
        /// counts for nothing while another device uses the terminal.
        #[serde(default)]
        is_taken: bool,
    },
    TerminalClose {
        id: TerminalId,
    },
    /// Live terminals whose key starts with `key_prefix` (a UI rebuilding a
    /// thread's terminal tabs after a restart).
    ListTerminals {
        key_prefix: String,
    },
    /// Open one of the thread's tabs in the daemon's browser (ADR-0017):
    /// `tab` if it is still open, a new one with `new_tab`, else the tab the
    /// thread used last (a new one if it has none). `url` only applies to a
    /// new tab. The tab takes the size asked for; a zero width or height
    /// leaves it as it is (a viewer showing it small). Answers
    /// `Response::Page`; subscribe to [`Topic::Page`] for its pictures.
    PageOpen {
        thread_id: ThreadId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        url: Option<String>,
        width: u32,
        height: u32,
        scale: f32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab: Option<PageId>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        new_tab: bool,
    },
    /// Open a chromeless browser page previewing a local file (scoped to
    /// `root`, or an absolute/`~` path as `ReadPath` takes). Not a browser
    /// tab of the thread (never in `PageList`, never driven by agents); closes
    /// when the viewer closes it or goes idle. Answers `Response::Page`.
    PageOpenFile {
        root: FsRoot,
        rel_path: String,
        width: u32,
        height: u32,
        scale: f32,
    },
    /// The thread's open tabs, oldest first (`Response::Pages`).
    PageList {
        thread_id: ThreadId,
    },
    PageNavigate {
        id: PageId,
        nav: PageNav,
    },
    PageInput {
        id: PageId,
        input: PageInput,
    },
    /// The viewer's size changed: the page lays out to it.
    PageResize {
        id: PageId,
        width: u32,
        height: u32,
        scale: f32,
    },
    /// The page's selected text (`Response::Text`), for the viewer's
    /// clipboard.
    PageSelection {
        id: PageId,
    },
    PageClose {
        id: PageId,
    },
    /// The page's zoom (1 is 100%; kept between 0.25 and 5).
    PageZoom {
        id: PageId,
        zoom: f32,
    },
    /// Show the page as `device`, or at its viewers' size (`None`).
    PageEmulate {
        id: PageId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        device: Option<PageDevice>,
    },
    /// Forget what sites stored in the daemon's browser: cookies and site
    /// data, the cache, or both. Every page of that browser is affected.
    PageClearData {
        id: PageId,
        #[serde(default)]
        cookies: bool,
        #[serde(default)]
        cache: bool,
    },
    /// A PNG of the page as it shows (notes' pins included), at its scale:
    /// `Response::Picture`.
    PageCapture {
        id: PageId,
    },
    /// Turn annotation mode on or off. Notes come back as
    /// [`PageAction::Note`] to the viewer who left them.
    PageAnnotate {
        id: PageId,
        on: bool,
    },
    /// Take note `n`'s pin off the page, or every pin (`None`).
    PageUnpin {
        id: PageId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        n: Option<u32>,
    },
    /// A person pressed **Continue** (or **Done**) on the card of a tab
    /// its agent handed them ([`PageHandoff`]): the agent goes on.
    PageHandoffDone {
        id: PageId,
    },
    /// Open the page that draws a view an agent made (the `show_ui` call
    /// `item_id`, ADR-0018), or return the one it has. Answers
    /// `Response::Page`; subscribe to [`Topic::Page`] for its pictures and
    /// send [`Request::PageInput`] as for any page. The page is as wide as
    /// asked and as tall as its content; it closes by itself a while after
    /// its last viewer leaves.
    ViewOpen {
        thread_id: ThreadId,
        item_id: ItemId,
        width: u32,
        scale: f32,
        theme: Box<ViewTheme>,
    },
    /// The viewer's look changed (light to dark, another accent).
    ViewTheme {
        id: PageId,
        theme: Box<ViewTheme>,
    },
    /// What a view asked to be remembered (`agentloft.setState`), for a
    /// client that shows the view itself rather than the daemon's page.
    /// Answers `Response::Json` (`null` if nothing was kept).
    ViewState {
        thread_id: ThreadId,
        item_id: ItemId,
    },
    /// Remember this for a view (from a client that shows it itself).
    ViewKeep {
        thread_id: ThreadId,
        item_id: ItemId,
        state: serde_json::Value,
    },
    /// An agent's `show_ui` call, from the MCP bridge: check the page, make
    /// sure the thread has an item for it (a harness that didn't report the
    /// call gets one made), and load it once to see whether its script
    /// runs. Answers `Response::Json`: `{ item_id, problems: [..] }`.
    ShowView {
        thread_id: ThreadId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        html: String,
    },
    /// Run a browser command (a `loft_page_script::BrowserCommand` as JSON)
    /// on one of the thread's tabs of the daemon's browser, opening one if
    /// it has none (from an agent). Answers `Response::Browser`.
    BrowserCall {
        thread_id: ThreadId,
        command: serde_json::Value,
        /// Which tab: its id, or the name the agent gave it. None: the tab
        /// the thread used last (ADR-0017 §9).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab: Option<String>,
    },
    /// The simulators and emulators on the daemon's computer, and what it
    /// can run (ADR-0020). Answers `Response::Devices`.
    DeviceList,
    /// Boot a stopped device, headless (its screen is only streamed).
    /// Answers `Ok` at once; its state comes on [`Topic::Devices`] and
    /// [`Topic::Device`]. `thread_id`: the thread whose agent asked, if one.
    /// `wait` (agents): answer only once it runs, with
    /// `Response::Device`, or fail if it doesn't within a few minutes.
    DeviceBoot {
        id: DeviceId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        thread_id: Option<ThreadId>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        wait: bool,
    },
    DeviceShutdown {
        id: DeviceId,
    },
    /// Touches, keys, buttons. Answers `Ok` once the device took them.
    DeviceInput {
        id: DeviceId,
        input: DeviceInput,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        thread_id: Option<ThreadId>,
    },
    /// A PNG of the screen at its full size (`Response::Picture`).
    DeviceCapture {
        id: DeviceId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        thread_id: Option<ThreadId>,
    },
    /// Install, start or stop an app, or open an address (`Ok`).
    DeviceApp {
        id: DeviceId,
        app: DeviceApp,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        thread_id: Option<ThreadId>,
    },
    DeviceSet {
        id: DeviceId,
        setting: DeviceSetting,
    },
    /// The device's settings as they are now (`Response::DeviceSettings`).
    DeviceSettings {
        id: DeviceId,
    },
    /// An agent starts another thread (orchestration): a child of `from`,
    /// with `from`'s agent, model, effort and permissions unless given, in
    /// `from`'s workspace (or a new worktree from it), sent `prompt` at
    /// once. Answers `Response::Thread`. Aere Agents' own, kept for merges
    /// from there: agents start threads with their project's tools.
    SpawnThread {
        from: ThreadId,
        prompt: String,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        harness: Option<HarnessId>,
        #[serde(default)]
        model: Option<String>,
        #[serde(default)]
        effort: Option<String>,
        #[serde(default)]
        permission_mode: Option<PermissionMode>,
        #[serde(default)]
        worktree: bool,
        /// A thread of its own in the sidebar instead of one under `from`.
        #[serde(default)]
        top_level: bool,
        /// Start it as a chat (no project).
        #[serde(default)]
        chat: bool,
    },
    /// Where a thread stands, for an orchestrating agent: status, settings,
    /// its latest reply and who spawned it (`Response::Json`).
    ThreadOutcome {
        thread_id: ThreadId,
        /// The thread whose agent asks (Aere Agents' MCP server): it sees
        /// only threads it may read (`agent_limits`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<ThreadId>,
    },
    /// Threads whose messages contain `query` (case-insensitive), most
    /// recent first, one hit per thread (answers `Response::SearchHits`).
    SearchThreads {
        query: String,
        #[serde(default = "default_search_limit")]
        limit: u32,
    },
    /// A file by its path on the daemon's machine (`~`, `file://` and paths
    /// relative to `thread_id`'s folder allowed): images in replies,
    /// attachments, project icons. For a browser session the path must
    /// resolve inside a project, a thread's folder, or Aere Agents' own
    /// attachments and icons (ADR-0016). Answers `Response::File`.
    ReadPath {
        path: String,
        #[serde(default)]
        thread_id: Option<ThreadId>,
        /// Where in the file to start, as for `ReadFile`.
        #[serde(default, skip_serializing_if = "is_zero")]
        offset: u64,
    },
    /// Which of `paths` are files, resolved as for `ReadPath` (and as
    /// confined for a browser session, where "outside" reads as "no"): for
    /// clients that can't look at the daemon's disk, so a path in a reply
    /// can link to its file. At most [`MAX_FILES_EXIST`] paths. Answers
    /// `Response::FilesExist`.
    FilesExist {
        paths: Vec<String>,
        #[serde(default)]
        thread_id: Option<ThreadId>,
    },
    // -- what the desktop app reads from disk, for clients that can't -------
    /// The settings files a UI needs (config.toml, colour themes, sidebar
    /// state), unless they still match `known` (a `UiFiles::stamp`).
    /// Answers `Response::UiFiles`.
    UiFiles {
        #[serde(default)]
        known: Option<String>,
    },
    /// Save a piece of UI state shared by every window and browser
    /// (`name`: `sidebar`), as JSON.
    PutUiState {
        name: String,
        json: String,
    },
    /// Delete a colour theme the user added (`custom:<name>`).
    DeleteTheme {
        id: String,
    },
    /// A project's icon: the image chosen for it, else the one found in its
    /// folder (answers `Response::File`; `NotFound` when it has none).
    ProjectIcon {
        project_id: ProjectId,
    },
    /// The commands a project runs often (`[[actions]]` in its
    /// `.aere-agents/config.toml`), read from the file as it is now. Answers
    /// `Response::Actions`: none when it has no such file. For a thread,
    /// those of the folders it works on.
    ProjectActions {
        project_id: ProjectId,
        #[serde(default)]
        thread_id: Option<ThreadId>,
    },
    // -- web access (ADR-0016); local clients only -------------------------
    /// Web access as it stands: listening or not, the pairing link, and the
    /// browsers signed in (answers `Response::WebStatus`, as do the next
    /// three).
    WebStatus,
    /// Replace the pairing token and sign every browser out.
    WebRotateToken,
    /// Sign one browser out.
    WebRevokeSession {
        id: String,
    },
    /// Sign every browser out (the pairing link keeps working).
    WebRevokeAllSessions,
    // -- the door for the person's iPhone and other machines ----------------
    /// Let the devices that were allowed come in, or send them all away. That is about coming in: the machines that this one opens
    /// ([`DoorDevice::machine`]) stay open to it until they are removed.
    DoorShare {
        on: bool,
    },
    /// Which of the person's machines agents may work on by `ssh` ([`Response::MachineWork`]).
    MachineWork,
    /// The same, changed. `machine`: the agents here on that one. `None`: other machines' agents on this one.
    SetMachineWork {
        machine: Option<String>,
        may: MayWork,
    },
    /// What this chat's agent has running on that machine ends, and it is asked about anew ([`Thread::on_machines`]).
    StopMachineWork {
        thread_id: ThreadId,
        machine: String,
    },
    /// Allow or Don't Allow for the device in [`DoorStatus::asking`]. `code`: the digits the person saw. Allow turns sharing on,
    /// for another machine once its person said yes too ([`DoorStatus::let_in_by_a_yes`]).
    DoorAnswer {
        allow: bool,
        code: String,
    },
    /// Take a device out of the list ([`DoorDevice::id`]).
    DoorRemove {
        id: String,
    },
    /// In a terminal of another machine's. `view`: [`TerminalLook::view`]. These are done in the order they come.
    TerminalThere {
        view: String,
        act: TerminalThereAct,
    },
    /// Whether that device may use a terminal on this computer.
    DoorGrant {
        id: String,
        terminal: bool,
    },
    /// The answer to [`DoorStatus::wish`], for the device it is of ([`DoorWish::device`]). `terminal`: what was picked there. `None`:
    /// Don't Allow.
    DoorWish {
        id: String,
        terminal: Option<bool>,
    },
    /// What that device may do with this computer's screen (Off, Look, Control).
    DoorScreenGrant {
        id: String,
        screen: DoorScreenGrant,
    },
    /// The answer to a screen [`DoorStatus::wish`]. `screen`: what was picked there. `None`: Don't Allow.
    DoorScreenWish {
        id: String,
        screen: Option<DoorScreenGrant>,
    },
    /// Stop sharing this computer's screen with `id` immediately (20 s cooldown before it may reopen).
    DoorStopScreen {
        id: String,
    },
    /// Connect another machine from here. `to`: [`DoorFound::sign`], or the text of the code on that machine's page. Once both people said
    /// yes, sharing is on ([`DoorStatus::let_in_by_a_yes`]).
    DoorConnect {
        to: String,
    },
    /// Connect a machine by the address that the person uses for SSH. This computer opens it then, and it can't open this one.
    DoorConnectSsh {
        address: String,
    },
    /// Allow, or Don't Allow and Cancel, for the machine in [`DoorStatus::connecting`]. `code`: the digits the person saw. Also once it is
    /// over, when the person has read why.
    DoorConfirm {
        allow: bool,
        #[serde(default)]
        code: String,
    },
    /// What the person does on another one of their machines ([`Machine::id`]). Answered once that machine did it, or said why not.
    Machine {
        machine: String,
        #[serde(flatten)]
        act: MachineAct,
    },
    /// Agent-facing thread queries (ADR-0013). Aere Agents' own, kept for
    /// merges from there, as `SpawnThread` is.
    ListThreads {
        #[serde(default)]
        query: Option<String>,
        #[serde(default)]
        project_id: Option<ProjectId>,
        /// The thread whose agent asks (Aere Agents' MCP server): it sees
        /// only threads it may read (`agent_limits`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<ThreadId>,
    },
    ReadThread {
        thread_id: ThreadId,
        #[serde(default)]
        detail: ReadDetail,
        /// The thread whose agent asks (Aere Agents' MCP server): it sees
        /// only threads it may read (`agent_limits`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<ThreadId>,
    },
    /// An agent (Aere Agents' MCP server, for thread `thread_id`) requests a
    /// secret from the user out-of-band. Always prompts the user in the UI
    /// (desktop or mobile web) and delivers the secret directly on the host
    /// machine without ever putting the value into chat, logs, or LLM context.
    /// Answers `Response::Json` with non-secret destination metadata.
    RequestSecret {
        thread_id: ThreadId,
        label: String,
        #[serde(default)]
        reason: String,
        #[serde(default)]
        target: SecretTarget,
    },
    /// Submit (or cancel) a pending [`RequestKind::Secret`] from the desktop
    /// or mobile web UI. The secret is written directly to its approved host
    /// target and never stored in chat history, transcripts, or logs.
    SubmitSecret {
        thread_id: ThreadId,
        request_id: RequestId,
        /// `Some(secret)` to deliver out-of-band; `None` to cancel/decline.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        value: Option<SecretString>,
    },
    /// Delete an ephemeral secret file created by [`Request::RequestSecret`]
    /// once local commands are finished consuming it (local MCP bridge only).
    DeleteSecret {
        path: String,
    },
    // -- automations -------------------------------------------------------
    /// Every automation (`Response::Json`: a list of [`Automation`]s).
    ListAutomations,
    /// Create an automation (`id: None`) or replace one's spec. `from`: the
    /// thread whose agent asks. Answers `Response::Automation`.
    SaveAutomation {
        #[serde(default)]
        id: Option<AutomationId>,
        spec: AutomationSpec,
        #[serde(default)]
        from: Option<ThreadId>,
    },
    /// Pause or resume one.
    SetAutomationEnabled {
        id: AutomationId,
        enabled: bool,
    },
    DeleteAutomation {
        id: AutomationId,
    },
    /// Run one now, whatever its schedule (`Response::Thread`: the run's
    /// thread).
    RunAutomation {
        id: AutomationId,
    },
    /// The browser agents' pages run in: which it is, and setting one up
    /// where there is none (`Response::BrowserApp`). Only from the app on
    /// the daemon's computer.
    BrowserApp {
        action: BrowserAppAction,
    },
    /// The speech and cleanup models and their state (`Response::Voice`).
    VoiceStatus,
    /// Start downloading a model (`Response::Voice`); `VoiceStatus` then
    /// shows its progress.
    VoiceDownload {
        model: String,
    },
    /// Stop a download (`Response::Voice`).
    VoiceCancelDownload {
        model: String,
    },
    /// Delete a downloaded model (`Response::Voice`).
    VoiceRemoveModel {
        model: String,
    },
    /// Turn a recording into text with `[voice] model` (`Response::Text`).
    /// `audio` is 16 kHz mono 16-bit little-endian PCM, at most
    /// [`VOICE_MAX_SECONDS`] long.
    VoiceTranscribe {
        audio: Bytes,
        /// Overrides `[voice] language` (an ISO code, or `auto`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        language: Option<String>,
        /// Overrides `[voice] model` (Settings' "Try it").
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
    },
    /// Tidy a transcript with `[voice] cleanup` (`Response::Text`; the
    /// transcript itself when cleanup is off). `before` and `after` are
    /// the draft's text around where it goes, so the result fits in.
    VoiceCleanup {
        transcript: String,
        #[serde(default)]
        before: String,
        #[serde(default)]
        after: String,
    },
    /// Unload every model now (`Response::Voice`).
    VoiceUnload,
    /// Start transcribing while the person speaks, with `[voice] model`
    /// (`Response::VoiceLive`; its `id` is `None` when the model doesn't
    /// transcribe live: send the whole recording with `VoiceTranscribe`).
    VoiceLiveStart {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        language: Option<String>,
    },
    /// The recording since the last piece sent (16 kHz mono 16-bit
    /// little-endian); answers the text so far (`Response::VoiceLive`).
    VoiceLiveFeed {
        id: u64,
        audio: Bytes,
    },
    /// The rest of the recording; answers the final text (`Response::Text`).
    VoiceLiveFinish {
        id: u64,
        audio: Bytes,
    },
    VoiceLiveCancel {
        id: u64,
    },
    /// Stage, unstage, or discard a single file in a thread's working tree
    /// (`Response::Ok`).
    GitFileAction {
        thread_id: ThreadId,
        path: String,
        action: GitFileActionKind,
    },
    /// Detailed CI check statuses, failed log tails, and unresolved review
    /// comments for the thread's pull request (`Response::PullRequestDetails`).
    PullRequestDetails {
        thread_id: ThreadId,
    },
    /// How the pull requests stand that an answer in this chat names, and
    /// which repository its folders lead to (`Response::Pulls`). At most
    /// [`MAX_NAMED_PULLS`].
    LookUpPulls {
        thread_id: ThreadId,
        #[serde(default)]
        pulls: Vec<NamedPull>,
    },
    /// What the chat may show for a picture, video or sound that its agent
    /// named as `target`: a file, or an address on the web, which this may
    /// load from there (`Response::Media`). `pressed`: the person pressed it.
    /// `typed`: they typed this very address in the chat's message box.
    FindMedia {
        thread_id: ThreadId,
        target: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        pressed: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        typed: bool,
    },
    /// Open GitHub issues for `project_id`'s repository (`Response::Issues`).
    ListIssues {
        project_id: ProjectId,
        #[serde(default)]
        query: Option<String>,
        #[serde(default)]
        limit: Option<u32>,
    },
    /// Listening TCP ports owned by `thread_id`'s terminals (`Response::Ports`).
    ListPorts {
        thread_id: ThreadId,
    },
    /// Saved prompt templates for `project_id` (plus user-global ones;
    /// `Response::Prompts`).
    ListPrompts {
        #[serde(default)]
        project_id: Option<ProjectId>,
    },
    /// Save or update a reusable prompt template (`Response::Prompts`).
    SavePrompt {
        #[serde(default)]
        project_id: Option<ProjectId>,
        scope: PromptScope,
        id: String,
        name: String,
        #[serde(default)]
        description: String,
        body: String,
    },
    /// Delete a saved prompt template (`Response::Prompts`).
    DeletePrompt {
        #[serde(default)]
        project_id: Option<ProjectId>,
        scope: PromptScope,
        id: String,
    },
    /// Write UTF-8 text content to a file scoped inside `root` (`Response::Ok`).
    WriteFile {
        root: FsRoot,
        rel_path: String,
        content: String,
    },
    /// Inspect rules (`AGENTS.md`/`CLAUDE.md`), `SKILL.md` skills, and MCP
    /// server definitions for `project_id` and the user's home
    /// (`Response::WorkspaceContext`).
    InspectWorkspaceContext {
        #[serde(default)]
        project_id: Option<ProjectId>,
    },
    /// Apply a unified diff patch (for hunk-level staging or discarding;
    /// `Response::Ok`).
    GitApplyPatch {
        thread_id: ThreadId,
        patch: String,
        #[serde(default)]
        cached: bool,
        #[serde(default)]
        reverse: bool,
    },
    /// List `[[verify]]` verification gates configured in the project's
    /// `.aere-agents/config.toml` (`Response::VerifyChecks`).
    ListVerifyChecks {
        project_id: ProjectId,
    },
    // -- projects: the coordinator and its threads --------------------------
    /// The project's coordinator, made if it has none yet (with `harness`,
    /// or the project's own default). Always the same chat, whoever asks
    /// (`Response::Thread`).
    OpenCoordinator {
        project_id: ProjectId,
        harness: HarnessId,
    },
    /// The person's answer on a card in the coordinator's chat, to what one
    /// of the project's threads (or the coordinator) asks. `NotFound` if it
    /// isn't waiting any more, or if that can't be answered there: a card
    /// that can't show all of what it asks for takes only a no.
    PressCard {
        project_id: ProjectId,
        /// The chat that asks, and its request, as the card names them.
        thread_id: ThreadId,
        request_id: RequestId,
        press: CardPress,
    },
    /// The person starts what the coordinator proposed on a plan's card, item
    /// `card` of its chat: one `step`, or all that aren't started (`None`).
    /// The card says which threads they are, in the same stroke. If one can't
    /// be started, the others are all the same. `Conflict`: they were started
    /// already. `Unsupported`: enough of the coordinator's threads are open.
    StartPlanned {
        project_id: ProjectId,
        card: ItemId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        step: Option<usize>,
    },
    /// A thread of a project is done, or isn't after all
    /// (`Response::Thread`).
    SetThreadResolved {
        thread_id: ThreadId,
        resolved: bool,
    },
    /// What a project's agents and the person wrote down for later ones; of
    /// the "Chats" project, what those chats remember (`Response::Notes`).
    ListNotes {
        project_id: ProjectId,
    },
    /// One note, or the index, `MEMORY.md` (`Response::Note`).
    ReadNote {
        project_id: ProjectId,
        file: String,
    },
    /// The person saves a note: a new one, or `over` the one they were
    /// shown. `Conflict` if it says something else by now; one that was
    /// deleted meanwhile is there again. For the index
    /// only the draft's `body` counts (`Response::Note`).
    SaveNote {
        project_id: ProjectId,
        draft: NoteDraft,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        over: Option<NoteSeen>,
    },
    /// What it said can be put back (`Response::Notes`).
    DeleteNote {
        project_id: ProjectId,
        file: String,
    },
    /// An earlier version, of a deleted note too (`Response::Note`).
    RestoreNote {
        project_id: ProjectId,
        file: String,
        version: String,
    },
    /// All notes of a project and their earlier versions, for good
    /// (`Response::Notes`).
    ForgetNotes {
        project_id: ProjectId,
    },
    /// What the person gave a project for its agents
    /// (`Response::ProjectContext`).
    ProjectContext {
        project_id: ProjectId,
    },
    /// The person changes that. Agents have it from their next start on
    /// (`Response::ProjectContext`).
    ChangeProjectContext {
        project_id: ProjectId,
        change: ContextChange,
    },
    /// The person's yes to what an agent wants to change about its project
    /// ([`RuntimeRequest::change`]), from the card that shows all of it. No
    /// other answer to such a request is a yes. `keys`: the ones it needs, as
    /// they typed them; they go into the project and nowhere else.
    /// `Conflict`: why it can't be, and the card stays.
    AllowChange {
        thread_id: ThreadId,
        request_id: RequestId,
        #[serde(default)]
        keys: BTreeMap<String, SecretString>,
    },
    /// Takes back what an agent changed about its project
    /// ([`ProjectContext::changes`]), or does it again. `Conflict`: why it
    /// can't be (`Response::ChangeSet`).
    SetChangeUndone {
        project_id: ProjectId,
        id: String,
        is_undone: bool,
    },
    /// Tries a tool as it is typed, before it is saved: starts it as an agent
    /// would and asks what it can do. `Conflict`: something in it is wrong or
    /// missing (`Response::ToolFound`).
    CheckToolDraft {
        project_id: ProjectId,
        draft: ToolDraft,
    },
    /// The same with one that is saved, which keeps what was found
    /// (`Response::ToolFound`).
    CheckProjectTool {
        project_id: ProjectId,
        tool_id: String,
    },
    /// The servers that agents have in the person's own settings, read now.
    /// Nothing is started. What is off in the project and isn't there any
    /// more is forgotten (`Response::AgentsTools`).
    AgentsTools {
        project_id: ProjectId,
    },
    /// Moves one of them, as `AgentsTool` names it, out of these agents'
    /// settings into the project, once it was tried from here. It runs to
    /// its end, and leaves it in one of the two places at least.
    /// `Conflict`: why it stays where it is (`Response::ToolMoved`).
    MoveToolHere {
        project_id: ProjectId,
        name: String,
        agents: Vec<HarnessId>,
        /// The one that the person saw.
        seen: String,
    },
    /// Moves it back into the settings it came from
    /// (`Response::ToolMoved`). `NotFound`: the project has no such tool.
    MoveToolBack {
        project_id: ProjectId,
        tool_id: String,
    },
    /// Nobody waits for the check of this tool any more.
    StopToolCheck {
        project_id: ProjectId,
        tool_id: String,
    },
    /// The person signs in to a tool at a web address: its service's page,
    /// for them to open (`Response::ToolSignInPage`). Another one that
    /// waits for the same tool is over.
    StartToolSignIn {
        project_id: ProjectId,
        tool_id: String,
    },
    /// Waits until they are done there, then tries the tool
    /// (`Response::ToolFound`). `Conflict`: it came to nothing, and why.
    FinishToolSignIn {
        project_id: ProjectId,
        tool_id: String,
    },
    /// Its page isn't waited for any more.
    StopToolSignIn {
        project_id: ProjectId,
        tool_id: String,
    },
    /// What the marketplaces have for a project. It is answered at once with
    /// what is known; what is due is read then, and
    /// `Event::MarketplacesChanged` says that there is more
    /// (`Response::PluginsFound`).
    FindPlugins {
        project_id: ProjectId,
        search: PluginSearch,
        /// The person has just opened the marketplace: what the agents here
        /// say of theirs is read again, unless that was a moment ago.
        #[serde(default)]
        opens: bool,
    },
    /// Fetches a plugin, and says what is in it (`Response::PluginLook`).
    /// `look`: a number of the app's own, for `StopLookingAtPlugin`.
    /// `Conflict`: why it can't be had.
    LookAtPlugin {
        project_id: ProjectId,
        look: String,
        at: PluginAt,
    },
    /// Nobody looks any more: what was fetched goes.
    StopLookingAtPlugin {
        look: String,
    },
    /// Adds what the person looked at, or puts it in the place of the
    /// version the project has (`Response::PluginAdded`).
    AddPlugin {
        project_id: ProjectId,
        look: String,
        keys: Vec<ToolKey>,
    },
    /// What an agent has for all of its chats, as far as it is known
    /// (`Response::AgentHas`). `Event::AgentHasChanged` says when there is
    /// more to know.
    LookAtAgent {
        agent: HarnessId,
        #[serde(default)]
        read: AgentRead,
    },
    /// The person's press on one of an agent's own things. Answered when it
    /// is done (`Response::AgentChanged`).
    ChangeAgent {
        agent: HarnessId,
        change: AgentChange,
    },
    /// Lets the person sign in to a server, or to a plugin's, in the browser
    /// of the engine's computer. Answered when that is over.
    SignInForAgent {
        agent: HarnessId,
        item: AgentItem,
    },
    /// The plugins in one agent's own marketplaces (`Response::PluginsFound`).
    FindAgentPlugins {
        agent: HarnessId,
        #[serde(default)]
        typed: String,
        most: u32,
        /// As in `FindPlugins`.
        #[serde(default)]
        opens: bool,
    },
    /// The person opens the page of a plugin, which `look` is the app's
    /// number for. Its files are fetched for each agent that can have it
    /// (`Response::AgentPluginPage`; `Event::AgentHasChanged` says when to
    /// ask again).
    OpenAgentPlugin {
        look: String,
        at: AgentPluginAt,
    },
    AgentPluginPage {
        look: String,
    },
    CloseAgentPlugin {
        look: String,
    },
    /// One of OpenCode's on npm, by its name (`Response::AgentPackage`).
    FindAgentPackage {
        name: String,
    },
    /// A picture of a plugin that a marketplace names
    /// (`Response::PluginIcon`).
    AgentPluginIcon {
        logo: String,
    },
    /// The picture that a marketplace or a project's plugin names
    /// (`Response::PluginIcon`).
    PluginIcon {
        project_id: ProjectId,
        logo: String,
    },
    /// Another marketplace: a repository on GitHub, for every project.
    AddMarketplace {
        repo: String,
    },
    /// The last one can be put back. Its plugins stay in the projects.
    RemoveMarketplace {
        repo: String,
    },
    RestoreMarketplace {
        repo: String,
    },
    /// What a project's agents made, the newest change first; of the "Chats"
    /// project, what those chats made (`Response::Artifacts`).
    ListArtifacts {
        project_id: ProjectId,
    },
    /// What the agents of all projects made, and those of chats outside them
    /// (of the "Chats" project), the newest change first
    /// (`Response::Artifacts`).
    ListAllArtifacts,
    /// One of them, its versions and the comments on it that aren't answered
    /// yet (`Response::Artifact`, as for each change of one below).
    ReadArtifact {
        artifact_id: ArtifactId,
    },
    /// Show a version (`None`: the latest) in a page of the daemon's browser
    /// that reaches nothing but the library sites. Answers `Response::Page`: subscribe to
    /// [`Topic::Page`] and send it input as any page. Asked for again, the
    /// version keeps its page and takes the new size and look. A new version
    /// is another page. The page closes a while after its last viewer left.
    ///
    /// A link the person clicks there comes back as [`PageAction::Open`]:
    /// the artifact chose the address, so show it to them before it opens.
    ///
    /// The latest of a design is its canvas, which the person changes: it stays
    /// one page while new versions come, saves by itself, and says the rest in
    /// [`PageAction::Canvas`]. `play`: one of its pages instead, as it is.
    ArtifactOpen {
        artifact_id: ArtifactId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        version: Option<u32>,
        width: u32,
        height: u32,
        scale: f32,
        #[serde(default, skip_serializing_if = "is_false")]
        is_dark: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        play: Option<String>,
    },
    /// Something for the canvas that page `id` shows.
    ArtifactCanvas {
        id: PageId,
        ask: CanvasAsk,
    },
    /// The frames of a design's version (`Response::DesignFrames`).
    DesignFrames {
        artifact_id: ArtifactId,
        version: u32,
    },
    /// The person's words about an artifact, to the chat that comments on it
    /// would go to (`SendArtifactComments`). `part`: what is picked on a design or in a document, as
    /// its canvas tells it (`DesignPart`); the line it makes goes with the words.
    AskAboutArtifact {
        artifact_id: ArtifactId,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        part: Option<serde_json::Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to: Option<ThreadId>,
    },
    /// The person changes a design, slides or a document where it is shown (its canvas or page). `base` is the design.json or
    /// text it was made on and `on` the stamp of the version the canvas showed; `change_id` is the sender's so that one asked twice
    /// is saved once. Answers `Response::Ok`.
    DrawArtifact {
        artifact_id: ArtifactId,
        change_id: ArtifactChangeId,
        design: String,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        files: BTreeMap<String, String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        gone: Vec<String>,
        #[serde(default = "one_change")]
        steps: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base: Option<String>,
        #[serde(default)]
        on: String,
    },
    /// A small picture of its latest version, for lists. Drawn when it is
    /// first asked for (`Response::Picture`).
    ArtifactPicture {
        artifact_id: ArtifactId,
    },
    RenameArtifact {
        artifact_id: ArtifactId,
        title: String,
    },
    /// Pin or unpin an artifact as a living foundation. No new version; answers
    /// `Response::Artifact`.
    PinArtifact {
        artifact_id: ArtifactId,
        pinned: bool,
    },
    /// An old version once more, as a new one.
    MakeArtifactLatest {
        artifact_id: ArtifactId,
        version: u32,
    },
    /// Another artifact, the person's own, made of a version of this one. It
    /// is what the answer is about.
    DuplicateArtifact {
        artifact_id: ArtifactId,
        version: u32,
    },
    /// Gone from every list, and a little later for good. Until then
    /// `RestoreArtifact` is the Undo. Answers `Response::Ok`.
    DeleteArtifact {
        artifact_id: ArtifactId,
    },
    RestoreArtifact {
        artifact_id: ArtifactId,
    },
    /// Save a version to `to`, a path on the daemon's computer that the person
    /// chose, with the format's ending. A folder is never written over what is
    /// there.
    SaveArtifact {
        artifact_id: ArtifactId,
        version: u32,
        format: ArtifactFormat,
        to: String,
        /// The page of a design that a picture is of. `None`: the first.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        frame: Option<String>,
    },
    /// A version as a file, or a folder, in a place of the engine's own, to be
    /// shown to the person there (`Response::Text`: its path). It stays until
    /// the next one of that artifact, or the next start.
    PlaceArtifact {
        artifact_id: ArtifactId,
        version: u32,
    },
    /// What a version is, for the clipboard (`Response::ArtifactCopy`).
    CopyArtifact {
        artifact_id: ArtifactId,
        version: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        frame: Option<String>,
    },
    /// What is at a point of an artifact's page (in its viewport), or which
    /// words are between it and `to`. The page isn't told
    /// (`Response::ArtifactSpot`).
    ArtifactAt {
        id: PageId,
        x: f64,
        y: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to: Option<(f64, f64)>,
    },
    /// Whether something at a point of an artifact's page takes a press itself:
    /// a link, a button, a field (`Response::TakesPress`). Yes, if the page
    /// doesn't say.
    ArtifactTakesPress {
        id: PageId,
        x: f64,
        y: f64,
    },
    /// Where the comments on an artifact are in its page now
    /// (`Response::ArtifactPins`).
    ArtifactPins {
        id: PageId,
    },
    /// The person comments on `anchor`, an [`ArtifactSpot`]'s.
    AddArtifactComment {
        artifact_id: ArtifactId,
        version: u32,
        anchor: serde_json::Value,
        body: String,
    },
    /// Other words. A comment that was sent meanwhile stays, and these are a
    /// new one.
    EditArtifactComment {
        artifact_id: ArtifactId,
        comment_id: ArtifactCommentId,
        body: String,
    },
    RemoveArtifactComments {
        artifact_id: ArtifactId,
        comment_ids: Vec<ArtifactCommentId>,
    },
    /// The Undo of that, for ten minutes.
    RestoreArtifactComments {
        artifact_id: ArtifactId,
        comment_ids: Vec<ArtifactCommentId>,
    },
    /// Send these comments as one message from the person: to `to`, or else to
    /// the chat that made the artifact, or if that is gone to the project's
    /// coordinator. `Conflict` if that chat can't take a message now: nothing
    /// is sent then.
    SendArtifactComments {
        artifact_id: ArtifactId,
        comment_ids: Vec<ArtifactCommentId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to: Option<ThreadId>,
    },
    /// What this agent can call, and what it is told of its part
    /// (`Response::Json`: `tools` and `instructions`, as MCP has them).
    AgentTools,
    /// An agent's call of one of those tools, as it came. Answers with the
    /// call's MCP result (`Response::Json`), refusals too.
    AgentToolCall {
        name: String,
        #[serde(default)]
        arguments: serde_json::Value,
    },
    /// Run one or all `[[verify]]` verification gates in `thread_id`'s working
    /// directory (`Response::VerifyResults`). None runs while the person has
    /// not allowed every one of them (`Response::VerifyAsk`).
    RunVerify {
        thread_id: ThreadId,
        #[serde(default)]
        check: Option<String>,
    },
    /// The person was shown these commands of a project's checks or actions
    /// and allowed them, to the letter, from now on: for the folders that
    /// `thread_id` works on, else for the project's own.
    AllowCommands {
        project_id: ProjectId,
        #[serde(default)]
        thread_id: Option<ThreadId>,
        commands: Vec<String>,
    },
    /// What the person allowed a project's threads for good
    /// (`Response::Allowed`).
    ListAllowed {
        project_id: ProjectId,
    },
    /// Its threads ask before that again.
    TakeBackAllowed {
        project_id: ProjectId,
        allowed: Allowed,
    },
    /// They took it back a moment ago, and want it as it was. `at`: its
    /// place in the list.
    PutBackAllowed {
        project_id: ProjectId,
        allowed: Allowed,
        at: usize,
    },
}

/// What the person pressed (or typed) on a card.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CardPress {
    AllowOnce,
    /// And all that is like it in this project, until they take it back.
    AllowHere,
    Deny,
    /// Which of the question's choices, from 0.
    Choices {
        picked: Vec<usize>,
    },
    /// Their own words.
    Words {
        text: String,
    },
    Skip,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ShutdownReason {
    /// The person wants the agents to stop.
    User,
    Upgrade,
    /// The app that asks ends, and wants to leave nothing behind. Refused
    /// while another one is on this daemon.
    AppEnds,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
pub enum Topic {
    /// Projects and thread summaries.
    Workspace,
    /// Full timeline of one thread.
    Thread(ThreadId),
    /// Output of one terminal (snapshot replays the scrollback buffer).
    Terminal(TerminalId),
    /// Pictures and state of one tab of the daemon's browser.
    Page(PageId),
    /// The list of simulators and emulators, as they come, go, boot and
    /// stop (ADR-0020).
    Devices,
    /// Pictures and state of one simulator or emulator. Watching it is
    /// what makes it stream; it doesn't boot it.
    Device(DeviceId),
    /// Who may come in from other machines ([`DoorStatus`]).
    Door,
    /// The same, for the page about it: while somebody follows this, a device that is new may ask.
    DoorPage,
    /// Only what one asks that wants to come in ([`DoorStatus::asking`]), for a window that shows neither: a computer of the person's own
    /// may ask while no page is open. And whether any may come in ([`DoorStatus::lets_in`]). Nobody is reached because of this.
    DoorAsks,
    /// The person's other machines with their projects and chats ([`Machine`]). While somebody follows this, there are lines to them.
    Machines,
    /// A terminal of one of them ([`ServerMsg::TerminalThere`]).
    TerminalThere(TerminalLook),
    /// The agents that are being set up or signed in to ([`AgentSetup`]).
    AgentSetup,
}

// ---------------------------------------------------------------------------
// Daemon → client
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMsg {
    Welcome(Welcome),
    /// To [`ClientMsg::Tool`]: from here on it is the tool that speaks.
    Tool,
    /// To [`ClientMsg::Machine`]: from here on it is that machine that speaks.
    Machine,
    Response {
        id: u64,
        result: Result<Response, ErrorBody>,
    },
    Snapshot {
        sub_id: u64,
        snapshot: Snapshot,
    },
    Event {
        sub_id: u64,
        event: EventEnvelope,
    },
    Delta {
        sub_id: u64,
        delta: Delta,
    },
    TerminalOutput {
        sub_id: u64,
        id: TerminalId,
        data: Bytes,
    },
    TerminalExited {
        sub_id: u64,
        id: TerminalId,
        code: Option<i32>,
    },
    /// A terminal of another machine's ([`Topic::TerminalThere`]).
    TerminalThere {
        sub_id: u64,
        told: Vec<TerminalTold>,
    },
    /// Another device uses it in a window of this size ([`TerminalInfo::is_elsewhere`]), or none does any more.
    TerminalSized {
        sub_id: u64,
        id: TerminalId,
        cols: u16,
        rows: u16,
        is_elsewhere: bool,
    },
    /// A new picture of a device's screen. Acknowledge it with
    /// [`ClientMsg::PageFrameAck`] to get the next.
    DeviceFrame {
        sub_id: u64,
        id: DeviceId,
        frame: DeviceFrame,
    },
    /// A device's state, size or error changed ([`Topic::Device`]).
    DeviceState {
        sub_id: u64,
        device: DeviceInfo,
    },
    /// The devices now ([`Topic::Devices`]).
    DeviceList {
        sub_id: u64,
        devices: Vec<DeviceInfo>,
        support: DeviceSupport,
    },
    /// An agent is using a device for `thread_id`: sent to subscribers of
    /// that thread (`Topic::Thread`), at most about once a second per
    /// device, so a window can show it while the agent works.
    DeviceDriven {
        thread_id: ThreadId,
        device: DeviceInfo,
    },
    /// A new picture of a page. Acknowledge it with
    /// [`ClientMsg::PageFrameAck`] to get the next.
    PageFrame {
        sub_id: u64,
        id: PageId,
        frame: PageFrame,
    },
    /// A page's address, title, loading state or size changed.
    PageState {
        sub_id: u64,
        page: PageInfo,
    },
    /// A thread's browser tabs changed (one opened or closed): all of them,
    /// oldest first. Sent to subscribers of the thread, so every window
    /// showing it has the same tabs.
    PageTabs {
        thread_id: ThreadId,
        pages: Vec<PageInfo>,
    },
    /// The page is gone (closed, or the browser stopped).
    PageClosed {
        sub_id: u64,
        id: PageId,
        reason: String,
    },
    /// A view asked for something on this viewer's click.
    PageAction {
        sub_id: u64,
        id: PageId,
        action: PageAction,
    },
    /// An agent is using `thread_id`'s page of the daemon's browser (its
    /// `browser_*` tools, ADR-0017): sent to each connection subscribed to
    /// that thread (`Topic::Thread`), at most about once a second per page,
    /// so a window can show the page while the agent works. Not tied to a
    /// subscription; a browser session that may not use the browser isn't
    /// sent it.
    PageDriven {
        thread_id: ThreadId,
        page: PageInfo,
    },
    /// Connection-level error (bad handshake, unsupported version…).
    Fatal(ErrorBody),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Welcome {
    pub protocol_version: u32,
    pub daemon_build: String,
    pub daemon_pid: u32,
    /// Modification time of the daemon's executable when it started. If the
    /// binary on disk changed since (rebuild, app update), the app restarts
    /// the daemon once it's idle.
    #[serde(default)]
    pub daemon_exe_mtime_ms: Option<i64>,
    /// Set for a browser (or other remote) session: what it may do beyond
    /// the defaults (ADR-0016). Absent for local clients, which may do
    /// everything.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<RemoteAccess>,
}

/// The limits of a remote session, so its UI can hide what it can't use.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct RemoteAccess {
    /// Terminals (a shell on the daemon's machine) are allowed.
    #[serde(default)]
    pub terminal: bool,
    /// The daemon's browser (pages it loads on its machine) is allowed.
    #[serde(default)]
    pub browser: bool,
}

fn default_search_limit() -> u32 {
    100
}

fn default_find_limit() -> u32 {
    20
}

fn one_change() -> i64 {
    1
}

/// Modification time of a file in ms since the epoch (exe staleness check).
pub fn file_mtime_ms(path: &std::path::Path) -> Option<i64> {
    let modified = std::fs::metadata(path).ok()?.modified().ok()?;
    let since = modified.duration_since(std::time::UNIX_EPOCH).ok()?;
    i64::try_from(since.as_millis()).ok()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Response {
    Pong,
    Ok,
    /// The agent's own report, as it gave it (shape depends on the kind).
    AgentInfo {
        info: serde_json::Value,
    },
    Project {
        project: Project,
    },
    /// Another window was first: nothing was changed, and this is what the
    /// project is now.
    ProjectChanged {
        project: Project,
    },
    Thread {
        thread: Thread,
    },
    EarlierChats {
        page: EarlierPage,
    },
    Folders {
        folders: Vec<FoundFolder>,
    },
    DirListing {
        entries: Vec<DirEntry>,
    },
    MachineFolders {
        folders: MachineFolders,
    },
    File {
        file: FileContent,
    },
    /// For `FilesExist`: one answer per path, in order.
    FilesExist {
        files: Vec<bool>,
    },
    Diff {
        diff: DiffResult,
    },
    /// A page of a thread's items, oldest first. `older`: there are earlier
    /// turns still (for `ItemsPage::Before`).
    Items {
        items: Vec<Item>,
        #[serde(default, skip_serializing_if = "is_false")]
        older: bool,
    },
    Terminal {
        terminal: TerminalInfo,
    },
    Terminals {
        terminals: Vec<TerminalInfo>,
    },
    Actions {
        actions: Vec<ProjectAction>,
    },
    Page {
        page: PageInfo,
    },
    Merge {
        look: MergeLook,
    },
    Branches {
        branches: BranchList,
    },
    WorktreeLeftovers {
        leftovers: Vec<WorktreeLeftover>,
    },
    /// What would be deleted (`Request::LookAtDelete`).
    Takes {
        takes: Takes,
    },
    Deletion {
        deletion: Deletion,
    },
    Json {
        value: serde_json::Value,
    },
    /// Aere Agents' update check (`Request::UpdateStatus` or
    /// `Request::CheckForUpdates`).
    UpdateCheck {
        check: UpdateCheck,
    },
    /// A thread's browser tabs, oldest first.
    Pages {
        pages: Vec<PageInfo>,
    },
    /// What an agent's browser command answered (`Request::BrowserCall`).
    Browser {
        reply: Box<BrowserReply>,
    },
    /// `Request::DeviceSettings`.
    DeviceSettings {
        settings: DeviceSettings,
    },
    /// `Request::DeviceList`.
    Devices {
        devices: Vec<DeviceInfo>,
        support: DeviceSupport,
    },
    /// One device (`Request::DeviceBoot` with `wait`).
    Device {
        device: DeviceInfo,
    },
    /// A picture (`Request::PageCapture`, `Request::DeviceCapture`).
    Picture {
        png: Bytes,
    },
    Text {
        text: String,
    },
    Models {
        models: Vec<ModelInfo>,
        /// The modes the agent offers.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        modes: Vec<ModeInfo>,
        /// Chats where something else pays than for the models of that name
        /// in `models`: whatever pays there pays for each of them. `None`:
        /// it isn't known there.
        #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
        chats: std::collections::BTreeMap<ThreadId, Option<Pay>>,
    },
    Commands {
        commands: Vec<SlashCommandInfo>,
    },
    SearchHits {
        hits: Vec<SearchHit>,
    },
    HarnessStatus {
        status: HarnessStatus,
    },
    AgentAccounts {
        accounts: Vec<AgentAccount>,
    },
    ServiceKeys {
        keys: ServiceKeys,
    },
    KeysChanged {
        answer: KeyAnswer,
    },
    Paths {
        paths: Vec<String>,
    },
    WebStatus {
        status: WebStatus,
    },
    /// `None`: nothing changed since `known`.
    UiFiles {
        #[serde(default)]
        files: Option<Box<UiFiles>>,
    },
    /// A new fork with its inherited context already saved.
    Forked {
        thread: Thread,
        /// Legacy composer prefill; new forks leave this empty.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        draft: Option<String>,
    },
    Automation {
        automation: Automation,
    },
    BrowserApp {
        app: BrowserApp,
    },
    ToolFound {
        found: ToolFound,
    },
    ToolSignInPage {
        url: String,
    },
    AgentHas {
        has: Box<AgentHas>,
    },
    MachineWork {
        work: MachineWork,
    },
    AgentChanged {
        done: AgentChanged,
    },
    AgentPluginPage {
        page: Box<AgentPluginPage>,
    },
    AgentPackage {
        package: AgentPackage,
    },
    AgentsTools {
        found: AgentsTools,
    },
    /// `left`: what is to be said of the agents that may still have it.
    ToolMoved {
        tool_id: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        left: Vec<String>,
    },
    /// `left`: what it leaves to the person, in a sentence.
    ChangeSet {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        left: Option<String>,
    },
    PluginsFound {
        found: PluginsFound,
    },
    PluginLook {
        look: Box<PluginLook>,
    },
    PluginAdded {
        plugin_id: String,
        context: ProjectContext,
    },
    /// A PNG or an SVG. `None`: there is none to be had.
    PluginIcon {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        data: Option<Bytes>,
    },
    MarketplaceAdded {
        /// "owner/name"
        repo: String,
    },
    ProjectContext {
        context: ProjectContext,
    },
    Notes {
        notes: NotesOverview,
    },
    Note {
        note: NoteInfo,
        /// The whole file, to be shown to `SaveNote` again.
        text: String,
        /// Without what stands above it (name, description).
        body: String,
        /// Newest first.
        versions: Vec<NoteVersion>,
    },
    Artifacts {
        artifacts: Vec<ArtifactInfo>,
    },
    Artifact {
        artifact: ArtifactInfo,
        /// Newest first. The oldest go when there are many, but never the
        /// first.
        versions: Vec<ArtifactVersion>,
        /// In the order they were made.
        comments: Vec<ArtifactComment>,
        /// What went wrong in the page of its latest version since the daemon
        /// started, in the words of its scripts.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        page_errors: Vec<String>,
        /// What `AddArtifactComment` made, so that a caller sends its own and not one that came at once.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        added_comment: Option<ArtifactCommentId>,
    },
    /// One of both: its text (of several files, the one it begins with), or a
    /// picture as a PNG.
    ArtifactCopy {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        png: Option<Bytes>,
    },
    /// `None`: there is nothing to comment on there.
    ArtifactSpot {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        spot: Option<ArtifactSpot>,
    },
    TakesPress {
        is_it: bool,
    },
    DesignFrames {
        frames: Vec<DesignFrame>,
    },
    CanvasSaid {
        said: Vec<CanvasSaid>,
    },
    ArtifactPins {
        pins: Vec<ArtifactPin>,
    },
    Voice {
        status: VoiceStatus,
    },
    /// A live transcription's text so far: `committed` stays, `tentative`
    /// may still change.
    VoiceLive {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<u64>,
        #[serde(default)]
        committed: String,
        #[serde(default)]
        tentative: String,
    },
    Pulls {
        /// `owner/name`, where the chat's folders lead to one on GitHub.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repo: Option<String>,
        /// Those that GitHub said something about.
        pulls: Vec<SeenPull>,
    },
    Media {
        found: MediaFound,
    },
    PullRequestDetails {
        details: PullRequestDetails,
    },
    Issues {
        issues: Vec<GitHubIssue>,
    },
    Ports {
        ports: Vec<ListeningPort>,
    },
    Prompts {
        prompts: Vec<PromptTemplate>,
    },
    WorkspaceContext {
        context: WorkspaceContext,
    },
    VerifyChecks {
        checks: Vec<VerifyCheckSpec>,
    },
    VerifyResults {
        results: Vec<VerifyCheckResult>,
    },
    /// The checks whose commands the person has to allow first
    /// (`Request::AllowCommands`), then ask for the run again.
    VerifyAsk {
        checks: Vec<VerifyCheckSpec>,
    },
    Allowed {
        allowed: Vec<Allowed>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ErrorBody {
    pub code: ErrorCode,
    pub message: String,
}

impl ErrorBody {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for ErrorBody {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}: {}", self.code, self.message)
    }
}

impl std::error::Error for ErrorBody {}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    BadRequest,
    NotFound,
    Conflict,
    Unsupported,
    Harness,
    Internal,
    IncompatibleVersion,
    /// This connection isn't allowed to do that (a browser session asking
    /// for something only the desktop app may do).
    Forbidden,
    /// There is no browser for the pages: `Request::BrowserApp` sets one up.
    NoBrowser,
    /// It was stopped, by the person or by a newer one: nobody has to be told.
    Stopped,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)] // wire type, built once per subscription
pub enum Snapshot {
    Workspace {
        seq: u64,
        projects: Vec<Project>,
        threads: Vec<Thread>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        automations: Vec<Automation>,
    },
    Thread {
        seq: u64,
        thread: Thread,
        turns: Vec<Turn>,
        items: Vec<Item>,
        requests: Vec<RuntimeRequest>,
        /// Messages waiting for the running turn to end, in order.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        queue: Vec<QueuedMessage>,
        /// A long thread comes in part: `items` holds its last turns, and of
        /// each subagent only its latest steps. Earlier turns and a
        /// subagent's whole run come with `Request::ThreadItems`. `true` when
        /// earlier turns were left out.
        #[serde(default, skip_serializing_if = "is_false")]
        older: bool,
        /// The earlier turns left out: each one's message and the start of
        /// its reply (the turn markers beside the timeline, recall).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        outline: Vec<TurnOutline>,
    },
    Terminal {
        seq: u64,
        terminal: TerminalInfo,
        replay: Bytes,
    },
    Devices {
        devices: Vec<DeviceInfo>,
        support: DeviceSupport,
    },
    /// Comes again whenever something changed.
    Door { status: DoorStatus },
    /// Comes again whenever something changed.
    Machines {
        machines: Vec<Machine>,
        /// What this computer is called, and what it is, for its own heading beside theirs.
        #[serde(default)]
        here: String,
        #[serde(default)]
        here_kind: String,
    },
    /// Beside a thread of another machine's ([`ThreadId::there`]), before it and whenever this changed.
    MachineChat {
        thread_id: ThreadId,
        state: MachineChatState,
    },
    /// Comes again whenever something changed.
    AgentSetup { agents: Vec<AgentSetup> },
    /// A device as it is now, with its latest picture if it has one.
    Device {
        seq: u64,
        device: DeviceInfo,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        frame: Option<DeviceFrame>,
    },
    /// A page as it is now, with its latest picture if it has one (`seq`
    /// is that picture's).
    Page {
        seq: u64,
        page: PageInfo,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        frame: Option<PageFrame>,
    },
}

/// A committed, persisted domain event with its global sequence number.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EventEnvelope {
    pub seq: u64,
    pub at_ms: i64,
    pub event: Event,
}

/// Domain events. Applied to what the daemon keeps and fanned out to
/// subscribers. Each variant carries the full new state of the entity it
/// touches, so clients can apply them without extra queries.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    ProjectAdded {
        project: Project,
    },
    /// Renamed (or otherwise changed).
    ProjectUpdated {
        project: Project,
    },
    /// The project's entry is gone (its threads were deleted first; files
    /// on disk are untouched).
    ProjectRemoved {
        project_id: ProjectId,
    },
    ThreadCreated {
        thread: Thread,
    },
    ThreadUpdated {
        thread: Thread,
    },
    TurnStarted {
        turn: Turn,
    },
    TurnUpdated {
        turn: Turn,
    },
    ItemUpserted {
        item: Item,
    },
    RequestOpened {
        request: RuntimeRequest,
    },
    RequestUpdated {
        request: RuntimeRequest,
    },
    /// The thread and its history are gone.
    ThreadDeleted {
        thread_id: ThreadId,
    },
    /// The person deleted it, and can still take that back: until then it is
    /// nowhere to be seen. Then comes `ThreadBack` or `ThreadDeleted`.
    ThreadAside {
        thread_id: ThreadId,
    },
    /// It is there again, as it says now.
    ThreadBack {
        thread: Thread,
    },
    /// The same for a project, with all its threads and automations.
    ProjectAside {
        project_id: ProjectId,
    },
    /// Its threads and automations come after it.
    ProjectBack {
        project: Project,
    },
    /// What there is to say about something that is deleted for good: a copy
    /// that stays, an agent that keeps its own. For the window that deleted
    /// it. Without an `id` that was before the daemon started. Written down
    /// nowhere.
    DeleteSettled {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<DeletionId>,
        text: String,
        /// Something went wrong with it.
        #[serde(default, skip_serializing_if = "is_false")]
        is_problem: bool,
    },
    /// A notification about a project for a person who is away, in place of
    /// the one with the same `key`. Written down nowhere.
    NoticeShown {
        project_id: ProjectId,
        /// The thread that needs them. `None`: it is about the project.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        thread_id: Option<ThreadId>,
        key: String,
        title: String,
        body: String,
    },
    NoticeGone {
        project_id: ProjectId,
        key: String,
    },
    /// A thread's queue as it is now (empty: nothing waits).
    QueueUpdated {
        thread_id: ThreadId,
        queue: Vec<QueuedMessage>,
    },
    /// Created, changed, or run (its state carries the run's outcome).
    AutomationUpdated {
        automation: Automation,
    },
    AutomationDeleted {
        automation_id: AutomationId,
    },
    /// Somebody saved or deleted a note of this project. Whoever shows them
    /// asks again.
    NotesChanged {
        project_id: ProjectId,
    },
    /// Something was allowed in this project for good, or no longer is.
    /// Whoever shows that asks again.
    AllowedChanged {
        project_id: ProjectId,
    },
    /// The person changed what they gave this project for its agents.
    ProjectContextChanged {
        project_id: ProjectId,
    },
    /// The marketplaces have something `Request::FindPlugins` didn't answer
    /// before, or stopped having it. Whoever shows them asks again.
    MarketplacesChanged,
    /// More is known of what this agent has, or something of it changed.
    /// Whoever shows it asks again.
    AgentHasChanged {
        agent: HarnessId,
    },
    /// This agent's models, or what pays for them, are no longer what
    /// `Request::ListModels` last answered. Whoever shows them asks again.
    ModelsChanged {
        harness: HarnessId,
    },
    /// An artifact of this project, or a comment on one, was made, changed or
    /// deleted.
    ArtifactsChanged {
        project_id: ProjectId,
        artifact_id: ArtifactId,
        /// It is new, and its agent would like it open beside this chat: for
        /// a window that shows the chat with nothing beside it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        open_in: Option<ThreadId>,
        /// The agent didn't ask for that: a new design opens by itself, and
        /// never takes the place of something else.
        #[serde(default, skip_serializing_if = "is_false")]
        by_itself: bool,
    },
}

impl Event {
    /// The thread this event belongs to, if any (workspace-level otherwise).
    pub fn thread_id(&self) -> Option<&ThreadId> {
        match self {
            Event::ProjectAdded { .. }
            | Event::ProjectUpdated { .. }
            | Event::ProjectRemoved { .. }
            | Event::ProjectAside { .. }
            | Event::ProjectBack { .. }
            | Event::AutomationUpdated { .. }
            | Event::AutomationDeleted { .. }
            | Event::NotesChanged { .. }
            | Event::MarketplacesChanged
            | Event::AgentHasChanged { .. }
            | Event::AllowedChanged { .. }
            | Event::ModelsChanged { .. }
            | Event::ProjectContextChanged { .. }
            | Event::ArtifactsChanged { .. }
            | Event::DeleteSettled { .. }
            | Event::NoticeShown { .. }
            | Event::NoticeGone { .. } => None,
            Event::ThreadCreated { thread }
            | Event::ThreadUpdated { thread }
            | Event::ThreadBack { thread } => Some(&thread.id),
            Event::TurnStarted { turn } | Event::TurnUpdated { turn } => Some(&turn.thread_id),
            Event::ItemUpserted { item } => Some(&item.thread_id),
            Event::RequestOpened { request } | Event::RequestUpdated { request } => {
                Some(&request.thread_id)
            }
            Event::ThreadDeleted { thread_id }
            | Event::ThreadAside { thread_id }
            | Event::QueueUpdated { thread_id, .. } => Some(thread_id),
        }
    }

    /// Whether workspace subscribers should receive this event.
    pub fn is_workspace_event(&self) -> bool {
        matches!(
            self,
            Event::ProjectAdded { .. }
                | Event::ProjectUpdated { .. }
                | Event::ProjectRemoved { .. }
                | Event::ThreadCreated { .. }
                | Event::ThreadUpdated { .. }
                | Event::ThreadDeleted { .. }
                | Event::ThreadAside { .. }
                | Event::ThreadBack { .. }
                | Event::ProjectAside { .. }
                | Event::ProjectBack { .. }
                | Event::AutomationUpdated { .. }
                | Event::AutomationDeleted { .. }
                | Event::NotesChanged { .. }
                | Event::MarketplacesChanged
                | Event::AgentHasChanged { .. }
                | Event::AllowedChanged { .. }
                | Event::ModelsChanged { .. }
                | Event::ProjectContextChanged { .. }
                | Event::ArtifactsChanged { .. }
                | Event::DeleteSettled { .. }
                | Event::NoticeShown { .. }
                | Event::NoticeGone { .. }
        )
    }
}

/// Ephemeral streaming chunk. Not persisted; the item snapshot catches up.
///
/// `offset` is the length (in bytes) of the item's streamed text *before* this
/// chunk, so clients can drop chunks they already have from a snapshot.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Delta {
    pub thread_id: ThreadId,
    pub item_id: ItemId,
    pub channel: DeltaChannel,
    pub offset: usize,
    pub text: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DeltaChannel {
    Text,
    Reasoning,
    Output,
}

#[cfg(test)]
mod tests {
    #[test]
    fn money_is_said_shortly() {
        for (amount, said) in [
            (0., "$0.00"),
            (0.008, "$0.008"),
            (0.00123, "$0.0012"),
            (0.06, "$0.06"),
            (12.3, "$12.30"),
            (999.999, "$1,000.00"),
            (1_234_567.891, "$1,234,567.89"),
            (-3., "$0.00"),
            (f64::NAN, "$0.00"),
        ] {
            assert_eq!(super::dollars(amount), said);
        }
        assert!(super::dollars(f64::MAX).len() < 30);
    }

    #[test]
    fn a_chat_used_what_its_last_turn_that_says_so_says() {
        use super::{ChatCount, ChatUse, HarnessId, Tokens, Turn, TurnStatus, Usage};
        let turn = |n: u32, usage: Option<Usage>| -> Turn {
            let turn = serde_json::json!({ "id": n.to_string(), "thread_id": "t", "ordinal": n,
                "status": "completed", "started_at_ms": 0, "ended_at_ms": null,
                "usage": usage, "error": null });
            serde_json::from_value(turn).unwrap()
        };
        let tokens = |total| Tokens {
            total,
            ..Tokens::default()
        };
        let said = |reply: u64, whole: Option<ChatCount>| {
            Some(Usage {
                reply: Some(tokens(reply)),
                whole: whole.map(Box::new),
                at_rates: true,
                ..Usage::default()
            })
        };
        let whole = |total: u64| ChatCount {
            tokens: Some(tokens(total)),
            cost_usd: Some(0.5),
            ..ChatCount::default()
        };
        assert!(ChatUse::of(&[]).is_empty());
        // One from before agents' own counts were kept says nothing.
        assert!(ChatUse::of(&[turn(1, Some(Usage::default()))]).is_empty());
        let mut turns = vec![turn(1, said(10, Some(whole(10)))), turn(2, None)];
        let expected = ChatUse {
            reply: Some(&tokens(10)),
            whole: Some(&tokens(10)),
            cost_usd: Some(0.5),
            at_rates: true,
        };
        assert_eq!(ChatUse::of(&turns), expected);
        // Its whole count is not the chat's any more: none is shown.
        turns.push(turn(3, said(7, Some(ChatCount::default()))));
        let used = ChatUse::of(&turns);
        assert_eq!((used.reply, used.whole), (Some(&tokens(7)), None));
        assert_eq!(used.cost_usd, None);
        // Another agent goes on, and says nothing when it is done.
        turns[2].harness = Some(HarnessId("one".into()));
        let mut other = turn(4, None);
        other.harness = Some(HarnessId("other".into()));
        other.status = TurnStatus::Running;
        turns.push(other);
        assert_eq!(ChatUse::of(&turns).reply, Some(&tokens(7)));
        turns[3].status = TurnStatus::Completed;
        assert!(ChatUse::of(&turns).is_empty());
    }

    use super::*;

    #[test]
    fn client_msg_round_trip() {
        let msgs = vec![
            ClientMsg::Hello(Hello {
                protocol_version: PROTOCOL_VERSION,
                client_kind: ClientKind::LocalUi,
                client_build: "test".into(),
                capabilities: vec!["browser".into()],
                process: Some(7),
            }),
            ClientMsg::Request {
                id: 7,
                body: Request::SendMessage {
                    thread_id: ThreadId::new(),
                    text: "hi".into(),
                    attachments: vec![],
                },
            },
            ClientMsg::Subscribe {
                sub_id: 1,
                topic: Topic::Thread(ThreadId::new()),
            },
        ];
        for msg in msgs {
            let json = serde_json::to_string(&msg).unwrap();
            let back: ClientMsg = serde_json::from_str(&json).unwrap();
            assert_eq!(msg, back, "{json}");
        }
    }

    #[test]
    fn a_message_answers_a_question_that_takes_words() {
        let request = |kind: &str, status: &str, questions: serde_json::Value| -> RuntimeRequest {
            let request = serde_json::json!({
                "id": "r", "thread_id": "t", "turn_id": null, "item_id": null, "kind": kind, "title": "Asks",
                "detail": { "questions": questions }, "options": ["allow_once", "deny"], "status": status,
                "decision": null, "opened_at_ms": 1_000,
            });
            serde_json::from_value(request).unwrap()
        };
        let [claude, codex] = [HarnessId::CLAUDE, HarnessId::CODEX].map(|id| HarnessId(id.into()));
        let options = serde_json::json!([{ "label": "One" }]);
        let which = serde_json::json!([
            { "id": "a", "question": "Which?", "options": options, "allow_other": true },
        ]);
        let asks = request("question", "open", which.clone());
        assert!(asks.takes_a_message(&claude));

        let only_these =
            serde_json::json!([{ "id": "a", "question": "Which?", "options": options }]);
        let secret = serde_json::json!([
            { "id": "a", "question": "Key?", "options": options, "allow_other": true, "secret": true },
        ]);
        for not in [
            request("question", "resolved", which.clone()),
            request("tool_approval", "open", which),
            request("question", "open", only_these),
            request("question", "open", secret),
            request("question", "open", serde_json::json!([])),
        ] {
            assert!(!not.takes_a_message(&claude), "{not:?}");
        }
        // A field of a form, which may be a number for some tool's server.
        let field =
            serde_json::json!([{ "id": "a", "question": "How many?", "allow_other": true }]);
        let field = request("question", "open", field);
        assert!(!field.takes_a_message(&claude));
        assert!(field.takes_a_message(&codex));

        assert!(can_be_answer("Neither") && can_be_answer(" /usr/local is fine"));
        for not in ["", "  ", "/compact", "/model opus a/b"] {
            assert!(!can_be_answer(not), "{not}");
        }
    }

    #[test]
    fn a_thread_without_commands_is_the_thread_but_for_them() {
        // Every field set to something that isn't its default, from JSON so
        // that a field added later can be added here without a constructor.
        let json = serde_json::json!({
            "id": "t1", "project_id": "p1", "title": "A thread", "harness": "claude",
            "cwd": "/repo/wt", "model": "fable", "permission_mode": "accept-edits", "effort": "high",
            "native_session_id": "s1", "status": "running",
            "created_at_ms": 5, "updated_at_ms": 9,
            "workspace": {"kind": "worktree", "path": "/repo/wt", "branch": "b", "base": "main"},
            "parent": {"thread_id": "t0", "turn_id": "u0", "kind": "spawned", "detached": true},
            "slash_commands": ["help", "compact"],
            "command_info": [{"name": "help", "description": "What you can do"}],
            "started_at_ms": 6, "draft": "half a thought", "waiting_on": ["a dev server"],
            "suggestion": "run the tests",
        });
        let thread: Thread = serde_json::from_value(json).unwrap();
        assert!(!thread.command_info.is_empty() && !thread.slash_commands.is_empty());
        let bare = thread.without_commands();
        assert!(bare.command_info.is_empty() && bare.slash_commands.is_empty());
        let mut expected = thread.clone();
        expected.slash_commands.clear();
        expected.command_info.clear();
        assert_eq!(bare, expected);
        // Nothing above was left at a default that would hide a field the
        // copy dropped.
        let as_json = serde_json::to_value(&bare).unwrap();
        for field in [
            "model",
            "permission_mode",
            "effort",
            "native_session_id",
            "parent",
            "started_at_ms",
            "draft",
            "waiting_on",
            "suggestion",
        ] {
            assert!(!as_json[field].is_null(), "{field}");
        }
    }

    #[test]
    fn server_msg_round_trip() {
        let msg = ServerMsg::Response {
            id: 1,
            result: Err(ErrorBody::new(ErrorCode::NotFound, "no such thread")),
        };
        let json = serde_json::to_string(&msg).unwrap();
        assert_eq!(serde_json::from_str::<ServerMsg>(&json).unwrap(), msg);

        // An agent is using a thread's page.
        let thread_id = ThreadId::new();
        let driven = ServerMsg::PageDriven {
            thread_id: thread_id.clone(),
            page: PageInfo {
                id: PageId::new(),
                thread_id,
                url: "https://example.com/".into(),
                title: "Example".into(),
                loading: false,
                can_go_back: false,
                can_go_forward: false,
                width: 1280,
                height: 800,
                scale: 2.0,
                view: false,
                overflow: false,
                cursor: String::new(),
                zoom: 1.0,
                device: None,
                annotating: false,
                editing: false,
                fields: Vec::new(),
                agent: Default::default(),
            },
        };
        let value = serde_json::to_value(&driven).unwrap();
        assert_eq!(value["type"], "page_driven");
        assert_eq!(value["page"]["width"], 1280);
        // A person's tab says nothing of agents.
        assert!(value["page"].get("agent").is_none());
        assert_eq!(serde_json::from_value::<ServerMsg>(value).unwrap(), driven);

        // An agent's tab, handed to a person.
        let mut handed = driven.clone();
        if let ServerMsg::PageDriven { page, .. } = &mut handed {
            page.agent = PageAgent {
                name: Some("docs".into()),
                opened: true,
                allowed_origins: vec!["example.com".into()],
                read_only: false,
                handoff: Some(PageHandoff {
                    kind: HandoffKind::Handoff,
                    reason: "Sign in".into(),
                    origin: "https://example.com".into(),
                    since_ms: 1,
                }),
            };
        }
        let value = serde_json::to_value(&handed).unwrap();
        assert_eq!(value["page"]["agent"]["handoff"]["kind"], "handoff");
        assert_eq!(serde_json::from_value::<ServerMsg>(value).unwrap(), handed);
    }

    #[test]
    fn browser_calls_name_their_tab_only_when_asked() {
        let call = Request::BrowserCall {
            thread_id: ThreadId("t".into()),
            command: serde_json::json!({ "action": "snapshot" }),
            tab: None,
        };
        let value = serde_json::to_value(&call).unwrap();
        assert!(value.get("tab").is_none());
        // What an older bridge sends still reads.
        let old = serde_json::json!({
            "op": "browser_call", "thread_id": "t", "command": { "action": "back" }
        });
        assert!(matches!(
            serde_json::from_value::<Request>(old).unwrap(),
            Request::BrowserCall { tab: None, .. }
        ));
    }
}

/// The settings files behind the UI, as text (`Request::UiFiles`).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct UiFiles {
    /// Changes when any of the files does.
    pub stamp: String,
    /// Aere Agents' data home on the daemon's machine (`~/.aere-agents`).
    pub home: String,
    /// The user's home folder there.
    pub user_home: String,
    /// `config.toml` (empty if there is none). A browser session gets it
    /// with agents' environment values hidden and `[web]` left out.
    pub config_toml: String,
    /// Colour themes in `<home>/themes`: file stem and TOML.
    #[serde(default)]
    pub themes: Vec<UiFile>,
    /// `ui-sidebar.json`: folded and pinned projects, folded threads.
    #[serde(default)]
    pub sidebar: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct UiFile {
    pub name: String,
    pub text: String,
}

/// The most paths one `Request::FilesExist` may ask about.
pub const MAX_FILES_EXIST: usize = 128;

/// Web access as the daemon sees it (Settings ▸ Web access).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct WebStatus {
    /// `[web] enabled` in config.toml.
    pub enabled: bool,
    /// The listener is up.
    pub running: bool,
    /// Why it isn't, when it should be (bad address, port in use, a
    /// non-loopback address without TLS, unreadable certificate…).
    #[serde(default)]
    pub error: Option<String>,
    /// Where it listens: `http://127.0.0.1:4780`.
    #[serde(default)]
    pub url: Option<String>,
    /// `url` with the pairing token in its fragment. Secret: opening it
    /// signs a browser in.
    #[serde(default)]
    pub pairing_url: Option<String>,
    #[serde(default)]
    pub tls: bool,
    /// Reachable from other machines.
    #[serde(default)]
    pub remote: bool,
    /// Reachable from other machines over plain HTTP.
    #[serde(default)]
    pub insecure_remote: bool,
    /// The web client's files were found (`cargo xtask web`, or the app
    /// bundle's copy).
    #[serde(default)]
    pub bundle: bool,
    #[serde(default)]
    pub sessions: Vec<WebSession>,
    /// Network access is on: only private networks may connect.
    #[serde(default)]
    pub network: bool,
    /// Where other devices (and this one) can reach it, the one the
    /// pairing link uses marked `default`.
    #[serde(default)]
    pub addresses: Vec<WebAddress>,
}

/// One address web access can be reached at.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct WebAddress {
    /// `local` (this computer only), `lan` (the local network) or `name` (a
    /// name in `allowed_hosts`).
    pub kind: String,
    /// The host part (`192.168.1.209`), what `[web] link_host` names.
    pub host: String,
    /// `http://192.168.1.209:4780`.
    pub url: String,
    /// The pairing link uses this one.
    #[serde(default)]
    pub default: bool,
}

/// A browser signed in to web access.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct WebSession {
    /// Names the session for revoking it; not a secret.
    pub id: String,
    /// "Chrome on macOS", from the browser's User-Agent.
    pub label: String,
    /// The address it signed in from.
    pub addr: String,
    pub created_ms: i64,
    pub last_seen_ms: i64,
    pub expires_ms: i64,
    /// Connections open right now.
    #[serde(default)]
    pub connections: u32,
}

/// A report an agent can give about itself.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AgentInfoKind {
    /// What fills the context window.
    Context,
    /// Plan limits, session cost and tips.
    Usage,
    /// Account, limits and this thread's tokens (Codex's `/status`).
    Status,
}
