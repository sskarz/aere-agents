// Changed for Aere Agents.
//! One actor per active thread. It owns the harness session, maps native ids
//! to app ids, turns harness events into domain events, and coalesces
//! streaming deltas into periodic item snapshots.

mod asked;
mod folders;
pub(crate) mod held;
mod lost_chat;
mod low_usage;
mod machines;
mod new_version;
mod own_ways;
mod starts_again;
mod takes_over;
pub(crate) use low_usage::{starts, took_over};
#[cfg(test)]
mod held_tests;
#[cfg(test)]
mod low_usage_tests;
#[cfg(test)]
mod own_ways_tests;

use crate::agent_limits::{has_more, writer};
use crate::agent_versions::Installed;
use crate::allowed_here::{self, Here};
use crate::forks::harness_display;
use crate::git_filters::{self, Filter};
use crate::project_context::{GivenNow, Gives, StartedWith};
use crate::project_files::{Answers, Brings};
use crate::projects::{self, StepDone};
use crate::{Core, CoreResult, internal};
use loft_harness::given::Words;
use loft_harness::modes::Picked;
use loft_harness::{
    Brought, HandoffContext, Harness, HarnessEvent, ProjectFiles, SaysPlan, SessionCommand,
    SessionConfig, SessionHandle, TurnInput,
};
use loft_protocol::{
    Allowed, AttachmentRef, DecisionKind, Delta, DeltaChannel, ErrorBody, ErrorCode, Event,
    ForkKind, ForkSource, Glance, HandoffDelivery, HandoffStrategy, HarnessId, Item, ItemBody,
    ItemId, ItemStatus, LeftAgent, LeftStage, LimitStop, MessageFrom, NoticeLevel, PermissionMode,
    QueuedMessage, RequestId, RequestKind, RequestStatus, ResolvedBy, Response, RuntimeRequest,
    StartedBy, Thread, ThreadRole, ThreadStatus, ToolKind, Turn, TurnId, TurnStatus, Writer,
};
use loft_store::now_ms;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use tokio::sync::{mpsc, oneshot};

/// The person reads it. It is left out of what agents are told of a chat.
pub(crate) const OFFERS_ANSWERS: &str = "Codex may ask you before it answers another project. To always allow answers, turn on \u{201c}Answer your other projects\u{201d} in Settings \u{25b8} AI Agents.";
/// So many open steps of earlier turns are remembered at most.
const MAX_LEFT_OPEN: usize = 1000;
/// Of what the person is told that a chat goes on without.
const MAX_WARNED: usize = 20;
/// Of the threads that one notice names.
const NAMED_THREADS: usize = 10;
/// What an agent is sent to go on with a turn that was cut off.
pub(crate) const CARRY_ON: &str = "Continue where you left off.";

pub(crate) type Reply = oneshot::Sender<CoreResult<Response>>;

/// What is done with the person's answer to an agent's ask.
pub(crate) type Decided = Box<dyn FnOnce(DecisionKind) + Send>;

/// A message on its way to an agent.
#[derive(Clone, Default)]
pub(crate) struct Outgoing {
    pub text: String,
    pub attachments: Vec<AttachmentRef>,
    /// Who wrote it, when that wasn't the person.
    pub from: Option<MessageFrom>,
    /// The agent that wrote it: it starts nothing in a thread that may do
    /// more.
    pub most: Option<Writer>,
    /// As `most`, but the person sent it themselves, whatever this thread may
    /// do. Once: stopped before the agent got it, it is as it was.
    pub lifted: Option<Writer>,
    /// The question it is the answer to, if that still waits
    /// ([`ThreadActor::question_for`]).
    pub answers: Option<RequestId>,
    /// Straight from the person, so a draft that was kept of these words
    /// goes. (One from the queue left the box long before.)
    pub is_typed: bool,
    /// What others wrote that goes in the same turn, each as a message of
    /// its own. Only for one that begins a turn now.
    pub with_others: Vec<(MessageFrom, String)>,
}

impl Outgoing {
    /// The person's own.
    pub(crate) fn typed(text: String, attachments: Vec<AttachmentRef>) -> Self {
        Self {
            text,
            attachments,
            ..Self::default()
        }
    }

    /// What came of a change that the agent asked for.
    fn about_change(text: String) -> Self {
        Self {
            from: Some(MessageFrom::Change),
            ..Self::typed(text, Vec::new())
        }
    }

    pub(crate) fn beside_an_answer(files: Vec<AttachmentRef>) -> Self {
        Self::typed("This goes with my answer.".into(), files)
    }
}

impl From<QueuedMessage> for Outgoing {
    fn from(message: QueuedMessage) -> Self {
        Self {
            text: message.text,
            attachments: message.attachments,
            from: message.from,
            most: message.most,
            lifted: None,
            answers: None,
            is_typed: false,
            with_others: Vec::new(),
        }
    }
}

fn too_much() -> ErrorBody {
    ErrorBody::new(
        ErrorCode::Forbidden,
        "the thread has more permissions than the agent that wrote",
    )
}

/// How a turn ended, all but the thread as it is then.
struct UnwrittenEnd {
    events: Vec<Event>,
    finished: Option<Turn>,
    status: TurnStatus,
    /// The chats outside its project whose messages it never got.
    unsent: Vec<loft_protocol::ThreadId>,
}

/// What is written down together with a message's turn.
#[derive(Default)]
struct With {
    /// The step of its project's inbox that this does.
    step: Option<StepDone>,
    /// The message was in the queue, and isn't any more.
    left_queue: bool,
    /// When it was written, if not now.
    written_at_ms: Option<i64>,
    /// The app goes on with a turn that was cut off: no word of the person's.
    goes_on: bool,
    /// Its time had come: an automation's, also one that the person wrote.
    comes_by_itself: bool,
    also: Vec<Event>,
}

pub(crate) enum ThreadCmd {
    /// If `agent`'s process has nothing to do, end it now.
    Rest {
        agent: HarnessId,
        done: oneshot::Sender<()>,
    },
    /// The chat, which hasn't begun, works there. An agent that was started for its list of commands ends.
    Place {
        place: crate::named_projects::Place,
        reply: Reply,
    },
    /// The turn that waited in line may begin.
    Go,
    /// Memory is short and a turn waits: if this chat's process has nothing
    /// to do, it ends.
    MakeRoom,
    /// Something of the project's that this chat goes on without: says
    /// `text`, once.
    Warn {
        text: String,
    },
    /// A new version of `agent` was tried.
    NewVersion {
        agent: HarnessId,
    },
    /// Try again to write down that a turn ended.
    WriteEnd,
    /// The chat this one was forked from goes for good: this is what it
    /// still needs of that.
    KeepSource {
        source: ForkSource,
        reply: Reply,
    },
    /// The agent asks to do something that deletes or lasts beyond its
    /// turn (`Core::ask_agent`): ask the person; `decided` gets their
    /// answer, one of `options`, before anything else happens in the thread
    /// (dropped unanswered if the turn ends first).
    AskAgent {
        title: String,
        /// The card's `detail`: its `decision_reason`, at least.
        detail: serde_json::Value,
        options: Vec<DecisionKind>,
        decided: Decided,
    },
    SendMessage {
        message: Outgoing,
        /// They write it now: not an automation's, nor another agent's.
        by_person: bool,
        reply: Reply,
    },
    Steer {
        message: Outgoing,
        reply: Reply,
    },
    /// A message the person didn't write themselves: now if the thread is
    /// free, else in its queue (`Response::Json`: `{"waits": bool}`).
    Deliver {
        message: Outgoing,
        room: Room,
        step: Option<StepDone>,
        reply: Reply,
    },
    /// The person's `words` that came too late for what they were about, and
    /// the `message` that tells the agent of them.
    PutInLine {
        message: Outgoing,
        words: String,
        step: StepDone,
        reply: Reply,
    },
    /// Send what waits in the queue, if nothing runs.
    Kick {
        reply: Reply,
    },
    /// Put a card at the end of the chat, or in place of the one with `id`.
    PutCard {
        id: ItemId,
        body: ItemBody,
        step: Option<StepDone>,
        reply: Reply,
    },
    /// What the coordinator wrote last to news of its threads, and that was
    /// folded, stands in the chat.
    Unfold {
        step: StepDone,
        reply: Reply,
    },
    /// The agent made or changed an artifact: its card, one for a turn.
    ArtifactCard {
        card: aere_wire::ArtifactCard,
        /// The card that says it is being made. This one takes its place, or is it.
        of: Option<ItemId>,
        reply: Reply,
    },
    /// An agent begins this chat with a message: [`Core::hold_first`], if nobody else began it or picked a mode meanwhile.
    HoldFirst {
        by: Box<Thread>,
        reply: Reply,
    },
    /// Something the agent did, on a card of its own.
    NewCard {
        kind: aere_wire::CardKind,
        reply: Reply,
    },
    /// `text`, a line for the person about a message that the agent wrote to somebody: it didn't get there, or does after all.
    SayOfMessage {
        text: String,
        /// The person hasn't heard of it.
        is_news: bool,
        reply: Reply,
    },
    /// The agent couldn't start for what waits in line, and isn't tried again.
    CantStart,
    /// The agent proposes threads: a card with them.
    PlanCard {
        plan: projects::Plan,
        reply: Reply,
    },
    /// The agent is about to do something with a project's tool.
    Acts {
        reply: Reply,
    },
    /// A thread that these cards are about was deleted.
    ClearCards {
        ids: Vec<ItemId>,
    },
    /// Nothing is left for a project's thread to do, or something is after
    /// all. `stop`: also if it is at work.
    Resolve {
        resolved: bool,
        stop: bool,
        /// The coordinator asks for it: only so many of its threads are open.
        by_agent: bool,
        step: Option<StepDone>,
        reply: Reply,
    },
    /// The agent asks the person something that doesn't hold up its turn.
    AskPerson {
        question: loft_protocol::Question,
        reply: Reply,
    },
    /// The chat wants to work on another machine (`machine_work.rs`).
    AskMachine {
        on: loft_protocol::OnMachine,
        title: String,
        detail: serde_json::Value,
        reply: Reply,
    },
    /// Its card goes unanswered. `None`: all of them do.
    WithdrawMachine {
        id: Option<String>,
    },
    /// Its card is answered: every chat may work there now.
    MachineIsAllowed {
        on: loft_protocol::OnMachine,
    },
    /// Those it works on may be others now.
    OnMachines,
    /// The agent asks whether something of its project may be changed
    /// (`project_changes.rs`).
    AskChange {
        title: String,
        detail: serde_json::Value,
        reply: Reply,
    },
    /// The person's yes to that: `card`, the line `id`, stands in the chat.
    TakeChange {
        request_id: RequestId,
        id: ItemId,
        card: ItemBody,
        reply: Reply,
    },
    /// It was made, or couldn't be: the line says so, and `text` is the
    /// agent's next message.
    ChangeDone {
        id: ItemId,
        card: ItemBody,
        text: String,
        /// The agent has it only once it starts again.
        starts_anew: bool,
        was_allowed: bool,
        reply: Reply,
    },
    Interrupt {
        /// Not because a thread above this one is stopped.
        by_person: bool,
        /// `Request::StopWork`.
        background: bool,
        reply: Reply,
    },
    /// Hold a message until the running turn completes (see
    /// `Request::Enqueue`).
    Enqueue {
        message: Outgoing,
        reply: Reply,
    },
    Dequeue {
        id: u64,
        reply: Reply,
    },
    MoveQueued {
        id: u64,
        to: u64,
        reply: Reply,
    },
    SendQueued {
        id: u64,
        reply: Reply,
    },
    /// See `Request::SendQueueNow`.
    SendQueueNow {
        first: Option<u64>,
        /// Told when a turn is stopped for it.
        stops: oneshot::Sender<()>,
        reply: Reply,
    },
    /// Carry on when the usage limit resets, or don't.
    ResumeAtReset {
        on: bool,
        reply: Reply,
    },
    /// Internal: the usage limit that stopped this thread has reset.
    LimitReset {
        /// When it was to reset: another limit may have come since.
        at: i64,
    },
    /// The person's answer to `Thread::low`: who goes on (`None`: nobody else).
    HandOff {
        to: Option<HarnessId>,
        reply: Reply,
    },
    /// Internal: how much of its plan the agent has used, and who else has
    /// some left (`low_usage`).
    UsageFound {
        look: u64,
        low: bool,
        found: low_usage::Found,
    },
    /// Internal: go on with the turn a limit ended, on another agent.
    CarryOn,
    /// The engine was ended while one was starting to.
    StartCutOff,
    /// The agent's `show_ui` call, as its bridge saw it: answer with the
    /// item that holds it (`{ item_id }`). `make`: if the harness reported
    /// no call of its own (it ran inside some other tool), add an item for
    /// it; otherwise `item_id` is null and the caller asks again.
    ShowView {
        title: Option<String>,
        html: String,
        make: bool,
        reply: Reply,
    },
    StopSubagent {
        item_id: ItemId,
        reply: Reply,
    },
    AgentInfo {
        kind: loft_protocol::AgentInfoKind,
        reply: Reply,
    },
    Respond {
        request_id: RequestId,
        decision: DecisionKind,
        /// Answers to a question, or feedback on a plan.
        answer: Option<loft_protocol::RequestReply>,
        step: Option<StepDone>,
        /// The person answered on another machine: a yes counts this once.
        is_elsewhere: bool,
        reply: Reply,
    },
    SetPermissionMode {
        picked: Picked,
        /// Whose it is, where that matters.
        agent: Option<HarnessId>,
        reply: Reply,
    },
    SetModel {
        model: Option<String>,
        /// As in [`Thread::own_model`].
        own_model: bool,
        /// The agent it was picked for.
        agent: Option<HarnessId>,
        reply: Reply,
    },
    /// `Request::ChangeChatFolders`
    Folders {
        change: crate::chat_folders::Change,
        reply: Reply,
    },
    SetEffort {
        effort: Option<String>,
        /// The agent it was picked for.
        agent: Option<HarnessId>,
        reply: Reply,
    },
    SetHarness {
        harness: HarnessId,
        model: Option<String>,
        effort: Option<String>,
        /// It stops no agent that works.
        only_at_rest: bool,
        reply: Reply,
    },
    /// Another agent was to go on, and didn't get its message: the thread is
    /// again as it was `before`.
    GoesBack {
        before: Box<Thread>,
        reply: Reply,
    },
    /// This chat takes the place of `from`, which it was forked from and which is put away: what waits there waits here.
    TakeOver {
        from: loft_protocol::ThreadId,
        reply: Reply,
    },
    Rename {
        title: String,
        reply: Reply,
    },
    SetDraft {
        draft: Option<String>,
        reply: Reply,
    },
    /// Internal: an agent's guess at the next message after turn
    /// `turn_id` (`crate::suggestions`). Dropped if another turn started.
    Suggested {
        turn_id: TurnId,
        text: String,
    },
    /// Internal: the agent handed the person one of its browser tabs
    /// (`reason`, ADR-0017 §9), or one such handoff is over (`None`). The
    /// thread waits for its person meanwhile, as for an approval.
    Handover {
        reason: Option<String>,
    },
    /// Internal: an agent named the thread. Applied only while the title
    /// is still `placeholder` (a rename in between wins).
    GeneratedTitle {
        placeholder: String,
        title: String,
    },
    /// The worktree setup command finished (internal).
    SetupDone {
        turn_id: TurnId,
        item_id: ItemId,
        ok: bool,
        text: String,
    },
    /// Files were restored to before turn `ordinal`: show a notice and tell
    /// the agent before its next prompt.
    Reverted {
        ordinal: u32,
        files: usize,
        reply: Reply,
    },
    /// Write down what couldn't be so far, before its actor may go.
    Settle {
        reply: oneshot::Sender<CoreResult<Response>>,
    },
    Shutdown {
        done: oneshot::Sender<()>,
    },
    /// Internal: a checkpoint around a turn was captured (ADR-0008).
    Checkpoint {
        turn_id: TurnId,
        before: bool,
        sha: Option<String>,
        /// After a turn: the files it changed.
        changes: Option<Vec<loft_protocol::DiffFileStat>>,
    },
    /// Internal: what GitHub says about the thread's pull request
    /// (`crate::pull_requests`). Saved only if it differs.
    SetPullRequest {
        pull_request: loft_protocol::PullRequest,
        reply: Reply,
    },
    /// Internal: whether the worktree's work is in its base branch
    /// (`crate::cleanup`). Saved only if it changed.
    SetLanded {
        landed: bool,
        reply: Reply,
    },
    /// Internal: whether its branch has something to merge. Saved only if it
    /// changed.
    SetHasWork {
        has_work: bool,
        reply: Reply,
    },
    /// What it said last, for a thread that kept no last words yet.
    Recalls {
        said: String,
        reply: Reply,
    },
    /// Its coordinator took a report from it: a line in its chat, and the
    /// words for the list of threads. `is_done`: accepted completion report
    /// (not stuck or held by uncommitted changes).
    HasReported {
        text: String,
        is_done: bool,
        reply: Reply,
    },
    /// The person's message that was forwarded to it last went to these
    /// threads too.
    AlsoWent {
        to: Vec<u32>,
        reply: Reply,
    },
    /// Agent asks the user for a secret out-of-band (`request_secret` MCP tool).
    AskSecret {
        prompt: loft_protocol::SecretPrompt,
        decided: oneshot::Sender<CoreResult<serde_json::Value>>,
    },
    /// User submits (or cancels) a pending out-of-band secret request from
    /// desktop or mobile web UI.
    SubmitSecret {
        request_id: RequestId,
        value: Option<loft_protocol::SecretString>,
        reply: Reply,
    },
}

/// As much of an agent's words as `Thread::glance` keeps.
pub(crate) fn beginning(text: &str) -> Option<String> {
    let text: String = text.trim_start().chars().take(Glance::WORDS).collect();
    (!text.is_empty()).then_some(text)
}

/// In the chat, and in the project's list of threads.
pub(crate) use loft_protocol::WAITS_FOR_MEMORY;

/// To the person who answered, and the agent was gone just then.
const ANSWER_NOT_SENT: &str = "Your answer wasn't sent: this chat stopped.";
const STOPPED_IN_LINE: &str = "Stopped before memory was freed up";
/// Where a message that isn't the person's may go.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Room {
    /// Only to a chat that is free.
    Now,
    /// Into the queue too, while fewer than so many of the same sender wait
    /// there.
    Queue(usize),
}

/// Whether one agent wrote both.
fn is_same_sender(one: &Option<MessageFrom>, other: &Option<MessageFrom>) -> bool {
    let is_coordinators = |from: &Option<MessageFrom>| {
        matches!(
            from,
            Some(MessageFrom::Coordinator | MessageFrom::Forwarded { .. })
        )
    };
    one == other
        || (is_coordinators(one) && is_coordinators(other))
        // Whatever its project is called by now, and whether it answers or asks.
        || from_outside(one.as_ref())
            .is_some_and(|chat| from_outside(other.as_ref()) == Some(chat))
}

/// The chat outside the project that wrote it.
pub(crate) fn from_outside(from: Option<&MessageFrom>) -> Option<&loft_protocol::ThreadId> {
    match from? {
        MessageFrom::OtherProject { thread, .. } => thread.as_ref(),
        MessageFrom::OtherThread { thread, .. } | MessageFrom::OtherChat { thread, .. } => {
            Some(thread)
        }
        _ => None,
    }
}

impl ThreadCmd {
    /// It may begin a turn, so the agent's session has to be of the harness
    /// the thread is set to, and its environment has to be known.
    fn begins_a_turn(&self) -> bool {
        matches!(
            self,
            Self::SendMessage { .. }
                | Self::Steer { .. }
                | Self::Enqueue { .. }
                | Self::Deliver { .. }
                | Self::Kick { .. }
                | Self::Respond { .. }
                | Self::AgentInfo { .. }
                | Self::SendQueued { .. }
                | Self::LimitReset { .. }
                | Self::CarryOn
        )
    }

    /// What it has the agent do, in somebody's words.
    fn words(&self) -> Option<&str> {
        match self {
            Self::SendMessage { message, .. }
            | Self::Steer { message, .. }
            | Self::Enqueue { message, .. }
            | Self::Deliver { message, .. } => Some(&message.text),
            _ => None,
        }
    }

    fn refuse(self, err: ErrorBody) {
        match self {
            Self::SendMessage { reply, .. }
            | Self::Steer { reply, .. }
            | Self::Enqueue { reply, .. }
            | Self::Deliver { reply, .. }
            | Self::Kick { reply }
            | Self::Respond { reply, .. }
            | Self::AgentInfo { reply, .. }
            | Self::SendQueued { reply, .. } => {
                let _ = reply.send(Err(err));
            }
            _ => {}
        }
    }
}

const LINE_FULL: &str = "too many messages wait for this thread";

/// Whether a message didn't go because too many wait there already.
pub(crate) fn is_line_full(err: &ErrorBody) -> bool {
    err.code == ErrorCode::Conflict && err.message == LINE_FULL
}

/// A subagent's call that has its receipt: it works on in the background.
fn is_launched(call: &ItemBody) -> bool {
    matches!(
        call,
        ItemBody::ToolCall {
            output: Some(_),
            ..
        }
    )
}

/// What `thread` is while no turn runs: failed, if its latest turn did and
/// nothing goes on without a word of the person's.
pub(crate) fn at_rest(thread: &Thread, has_failed: bool) -> ThreadStatus {
    let goes_on = thread.limit.is_some_and(|limit| limit.resume)
        || thread.starts_again
        || !thread.waiting_on.is_empty();
    if has_failed && !goes_on && !thread.is_resolved() {
        ThreadStatus::Error
    } else {
        ThreadStatus::Idle
    }
}

pub(crate) type ThreadHandle = mpsc::UnboundedSender<ThreadCmd>;

pub(crate) fn spawn(core: Arc<Core>, thread: Thread) -> ThreadHandle {
    let (tx, rx) = mpsc::unbounded_channel();
    let queue = core.with_store(|s| s.queue(&thread.id)).unwrap_or_default();
    let handoff_pending = thread
        .parent
        .as_ref()
        .is_some_and(|p| p.kind == ForkKind::Handoff);
    let has_failed = (core.with_store(|s| s.last_turn(&thread.id)))
        .is_ok_and(|last| last.is_some_and(|turn| turn.status == TurnStatus::Failed));
    let actor = ThreadActor {
        queue,
        handoff_pending: Flag::from_bool(handoff_pending),
        limit_hit: None,
        is_signed_out: Flag::No,
        resumed: Flag::No,
        look: low_usage::Look::default(),
        has_failed: Flag::from_bool(has_failed),
        carries_on: Flag::No,
        needs_mode: Flag::No,
        send_next: false,
        goes_first: None,
        person_stop: PersonStop::None,
        unread: Vec::new(),
        back_in_line: Vec::new(),
        for_the_turn: Vec::new(),
        unwritten_end: None,
        goes_back: false,
        unread_at_stop: Vec::new(),
        writers: Vec::new(),
        limit_tries: 0,
        suggest_after: None,
        self_tx: tx.downgrade(),
        prompt: Prompt::None,
        machines_instructed: None,
        machines_said: None,
        stop: StopState::Running,
        next_agent: None,
        session_model: None,
        pending_note: None,
        unheard: None,
        yes_on_its_way: Vec::new(),
        yes_not_told: Vec::new(),
        core,
        thread,
        session: None,
        session_state: SessionState::Closed,
        session_began: std::time::Instant::now(),
        restart_session: Flag::No,
        folders_left: Flag::No,
        not_copied: Default::default(),
        rests_soon: Flag::No,
        waits_for: None,
        reset: ResetState::default(),
        line_waits: Flag::No,
        turn: None,
        place: None,
        held: None,
        turn_started: Flag::No,
        is_ready: Flag::No,
        is_forking: Flag::No,
        lost_chat: None,
        lost: None,
        turn_deferred_handoff: Flag::No,
        active_handoff: None,
        pending_handoff_ctx: None,
        items: HashMap::new(),
        left_open: HashMap::new(),
        subagents: HashMap::new(),
        requests: HashMap::new(),
        setup: SetupPhase::None,
        files_found: None,
        none_out: None,
        warned: Default::default(),
        files_asked: None,
        files_answered: Answers::default(),
        agent_asked: HashMap::new(),
        secret_asked: HashMap::new(),
        handovers: 0,
        dirty: HashSet::new(),
        flush_at: None,
        flush_retries: 0,
        resolves_after: false,
        authorship: Authorship::default(),
        title_state: TitleState::Auto,
        unprompted: Flag::No,
        goes_ahead: Flag::No,
        limits: SessionLimits::Clear,
        reported_done: Flag::No,
        live_tool_order: Vec::new(),
        rest_at: None,
        rest_armed_at: None,
        version_look: VersionLook::default(),
    };
    tokio::spawn(actor.run(rx));
    tx
}

/// A command that sets up a copy the thread works in.
#[derive(Debug, Clone)]
struct Setup {
    command: String,
    /// The added folder whose copy it is for. `None`: the thread's own.
    of: Option<String>,
}

/// Whether the worktree setup still asks the person, runs, or is done.
#[derive(Default)]
enum SetupPhase {
    #[default]
    None,
    Asking {
        request: RequestId,
        setup: Setup,
    },
    Running {
        item: ItemId,
        setup: Setup,
        runs: tokio::task::JoinSet<()>,
    },
}

impl SetupPhase {
    fn setup_for(&self, id: &RequestId) -> Option<Setup> {
        match self {
            Self::Asking { request, setup } if request == id => Some(setup.clone()),
            _ => None,
        }
    }

    fn take_asking(&mut self) -> bool {
        if matches!(self, Self::Asking { .. }) {
            *self = Self::None;
            true
        } else {
            false
        }
    }

    fn clear_asking(&mut self) {
        if matches!(self, Self::Asking { .. }) {
            *self = Self::None;
        }
    }

    fn take_running(&mut self) -> Option<(ItemId, Setup)> {
        match std::mem::replace(self, Self::None) {
            Self::Running { item, setup, .. } => Some((item, setup)),
            other => {
                *self = other;
                None
            }
        }
    }
}

/// Which agent and folder, and what there is for them.
type Found = (HarnessId, String, Vec<Brought>, Gives, Vec<Filter>);

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Flag {
    #[default]
    No,
    Yes,
}

impl Flag {
    fn from_bool(value: bool) -> Self {
        if value { Self::Yes } else { Self::No }
    }

    fn is(self) -> bool {
        matches!(self, Self::Yes)
    }

    fn set(&mut self, value: bool) {
        *self = Self::from_bool(value);
    }

    fn take(&mut self) -> bool {
        let had = self.is();
        *self = Self::No;
        had
    }
}

impl std::ops::BitOrAssign<bool> for Flag {
    fn bitor_assign(&mut self, rhs: bool) {
        if rhs {
            *self = Self::Yes;
        }
    }
}

impl std::ops::BitAndAssign<bool> for Flag {
    fn bitand_assign(&mut self, rhs: bool) {
        if !rhs {
            *self = Self::No;
        }
    }
}

enum ResetState {
    Idle(Option<tokio::time::Instant>),
    Waiting(Option<tokio::time::Instant>),
}

impl Default for ResetState {
    fn default() -> Self {
        Self::Idle(None)
    }
}

impl ResetState {
    fn is_waiting(&self) -> bool {
        matches!(self, Self::Waiting(_))
    }

    fn retry_at(&self) -> Option<tokio::time::Instant> {
        match self {
            Self::Idle(at) | Self::Waiting(at) => *at,
        }
    }

    fn set_waiting(&mut self, on: bool) {
        let retry = self.retry_at();
        *self = if on {
            Self::Waiting(retry)
        } else {
            Self::Idle(retry)
        };
    }

    fn clear(&mut self) {
        *self = Self::Idle(None);
    }

    fn set_retry(&mut self, at: tokio::time::Instant) {
        match self {
            Self::Idle(retry) | Self::Waiting(retry) => *retry = Some(at),
        }
    }
}

#[derive(Clone, Copy)]
enum VersionLook {
    Busy {
        waited_for_work: bool,
    },
    Ready {
        since: tokio::time::Instant,
        waited_for_work: bool,
        looked: bool,
    },
}

impl Default for VersionLook {
    fn default() -> Self {
        Self::Busy {
            waited_for_work: false,
        }
    }
}

impl VersionLook {
    fn waited_for_work(self) -> bool {
        match self {
            Self::Busy { waited_for_work }
            | Self::Ready {
                waited_for_work, ..
            } => waited_for_work,
        }
    }

    fn free_since(self) -> Option<tokio::time::Instant> {
        match self {
            Self::Ready { since, .. } => Some(since),
            Self::Busy { .. } => None,
        }
    }

    fn unlooked_since(self) -> Option<tokio::time::Instant> {
        match self {
            Self::Ready {
                since,
                looked: false,
                ..
            } => Some(since),
            _ => None,
        }
    }

    fn make_ready(&mut self) {
        if let Self::Busy { waited_for_work } = *self {
            *self = Self::Ready {
                since: tokio::time::Instant::now(),
                waited_for_work,
                looked: false,
            };
        }
    }

    fn make_busy(&mut self, waited_for_work: bool) {
        *self = Self::Busy { waited_for_work };
    }

    fn mark_looked(&mut self) {
        if let Self::Ready { looked, .. } = self {
            *looked = true;
        }
    }

    fn unlook(&mut self) {
        if let Self::Ready { looked, .. } = self {
            *looked = false;
        }
    }
}

#[derive(Clone, Copy, Default)]
enum FilesByMode {
    #[default]
    No,
    ByMode,
}

impl FilesByMode {
    fn from_bool(by_mode: bool) -> Self {
        if by_mode { Self::ByMode } else { Self::No }
    }

    fn is_by_mode(self) -> bool {
        matches!(self, Self::ByMode)
    }
}

struct LiveSession {
    harness: HarnessId,
    key: Option<crate::agent_role::SessionKey>,
    agent_there: Option<crate::sites::AgentThere>,
    pid: Option<u32>,
    given: Option<GivenNow>,
    program: Option<crate::agent_versions::Program>,
    files_by_mode: FilesByMode,
}

#[derive(Default)]
enum SessionState {
    #[default]
    Closed,
    Live(Box<LiveSession>),
}

impl SessionState {
    fn harness(&self) -> Option<&HarnessId> {
        match self {
            Self::Live(live) => Some(&live.harness),
            Self::Closed => None,
        }
    }

    fn program(&self) -> Option<&crate::agent_versions::Program> {
        match self {
            Self::Live(live) => live.program.as_ref(),
            Self::Closed => None,
        }
    }

    fn files_by_mode(&self) -> bool {
        match self {
            Self::Live(live) => live.files_by_mode.is_by_mode(),
            Self::Closed => false,
        }
    }

    fn take_given(&mut self) -> Option<GivenNow> {
        match self {
            Self::Live(live) => live.given.take(),
            Self::Closed => None,
        }
    }

    fn close(&mut self) -> Option<Box<LiveSession>> {
        match std::mem::take(self) {
            Self::Live(live) => Some(live),
            Self::Closed => None,
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum StopState {
    #[default]
    Running,
    Stopped,
    Told,
    StoppedTold,
}

impl StopState {
    fn is_stopped(self) -> bool {
        matches!(self, Self::Stopped | Self::StoppedTold)
    }

    fn is_told(self) -> bool {
        matches!(self, Self::Told | Self::StoppedTold)
    }

    fn stop(&mut self) {
        *self = if self.is_told() {
            Self::StoppedTold
        } else {
            Self::Stopped
        };
    }

    fn tell(&mut self) {
        *self = if self.is_stopped() {
            Self::StoppedTold
        } else {
            Self::Told
        };
    }

    fn clear(&mut self) {
        *self = Self::Running;
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum PersonStop {
    #[default]
    None,
    AfterStop,
    ByPerson,
    ByPersonAfter,
}

impl PersonStop {
    fn is_by_person(self) -> bool {
        matches!(self, Self::ByPerson | Self::ByPersonAfter)
    }

    fn sends_after(self) -> bool {
        matches!(self, Self::AfterStop | Self::ByPersonAfter)
    }

    fn set_by_person(&mut self, on: bool) {
        *self = match (on, self.sends_after()) {
            (false, false) => Self::None,
            (false, true) => Self::AfterStop,
            (true, false) => Self::ByPerson,
            (true, true) => Self::ByPersonAfter,
        };
    }

    fn set_after(&mut self, on: bool) {
        *self = match (self.is_by_person(), on) {
            (false, false) => Self::None,
            (false, true) => Self::AfterStop,
            (true, false) => Self::ByPerson,
            (true, true) => Self::ByPersonAfter,
        };
    }

    fn take_after(&mut self) -> bool {
        let had = self.sends_after();
        if had {
            self.set_after(false);
        }
        had
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum SessionLimits {
    #[default]
    Clear,
    Holds,
    CannotResume,
    Both,
}

impl SessionLimits {
    fn holds(self) -> bool {
        matches!(self, Self::Holds | Self::Both)
    }

    fn cannot_resume(self) -> bool {
        matches!(self, Self::CannotResume | Self::Both)
    }

    fn set_holds(&mut self, on: bool) {
        *self = match (on, self.cannot_resume()) {
            (false, false) => Self::Clear,
            (false, true) => Self::CannotResume,
            (true, false) => Self::Holds,
            (true, true) => Self::Both,
        };
    }

    fn set_cannot_resume(&mut self, on: bool) {
        *self = match (self.holds(), on) {
            (false, false) => Self::Clear,
            (false, true) => Self::CannotResume,
            (true, false) => Self::Holds,
            (true, true) => Self::Both,
        };
    }

    fn take_holds(&mut self) -> bool {
        let had = self.holds();
        if had {
            self.set_holds(false);
        }
        had
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Authorship {
    Agent,
    Prompted,
    TheirWords,
    PersonOwn,
}

impl Default for Authorship {
    fn default() -> Self {
        Self::Prompted
    }
}

impl Authorship {
    fn new(is_persons: bool, in_their_words: bool) -> Self {
        match (is_persons, in_their_words) {
            (false, false) => Self::Agent,
            (true, false) => Self::Prompted,
            (false, true) => Self::TheirWords,
            (true, true) => Self::PersonOwn,
        }
    }

    fn is_persons(self) -> bool {
        matches!(self, Self::Prompted | Self::PersonOwn)
    }

    fn in_their_words(self) -> bool {
        matches!(self, Self::TheirWords | Self::PersonOwn)
    }
}

#[derive(Default)]
enum TitleState {
    #[default]
    Auto,
    Given(String),
    Person,
    PersonGiven(String),
}

impl TitleState {
    fn has_given(&self) -> bool {
        matches!(self, Self::Given(_) | Self::PersonGiven(_))
    }

    fn given(&self) -> Option<&str> {
        match self {
            Self::Given(title) | Self::PersonGiven(title) => Some(title),
            Self::Auto | Self::Person => None,
        }
    }

    fn is_named(&self) -> bool {
        matches!(self, Self::Person | Self::PersonGiven(_))
    }

    fn set_given(&mut self, title: String) {
        *self = if self.is_named() {
            Self::PersonGiven(title)
        } else {
            Self::Given(title)
        };
    }

    fn set_person_named(&mut self) {
        *self = Self::Person;
    }
}

type Draft = (String, Vec<AttachmentRef>);

/// A prompt waiting for its turn to begin, and whether compaction comes first.
#[derive(Default)]
enum Prompt {
    #[default]
    None,
    Waiting(Draft),
    /// `/compact` is about to go; the person's message waits behind it.
    CompactReady(Draft),
    /// Compaction is running; the person's message waits behind it.
    Compacting(Draft),
}

impl Prompt {
    fn has_start(&self) -> bool {
        matches!(self, Self::Waiting(_) | Self::CompactReady(_))
    }

    fn has_after_compact(&self) -> bool {
        matches!(self, Self::CompactReady(_) | Self::Compacting(_))
    }

    fn is_active(&self) -> bool {
        !matches!(self, Self::None)
    }

    fn message_mut(&mut self) -> Option<&mut Draft> {
        match self {
            Self::Waiting(draft) | Self::CompactReady(draft) | Self::Compacting(draft) => {
                Some(draft)
            }
            Self::None => None,
        }
    }

    fn take_start(&mut self) -> Option<Draft> {
        match std::mem::replace(self, Self::None) {
            Self::Waiting(draft) => Some(draft),
            Self::CompactReady(message) => {
                *self = Self::Compacting(message);
                Some(("/compact".into(), Vec::new()))
            }
            Self::Compacting(message) => {
                *self = Self::Compacting(message);
                None
            }
            Self::None => None,
        }
    }

    fn take_after_compact(&mut self) -> Option<Draft> {
        match std::mem::replace(self, Self::None) {
            Self::CompactReady(message) => {
                *self = Self::Waiting(("/compact".into(), Vec::new()));
                Some(message)
            }
            Self::Compacting(message) => Some(message),
            other => {
                *self = other;
                None
            }
        }
    }

    fn take_all(&mut self) -> bool {
        !matches!(std::mem::replace(self, Self::None), Self::None)
    }

    fn clear_start(&mut self) {
        let state = std::mem::replace(self, Self::None);
        match state {
            Self::Waiting(_) => {}
            Self::CompactReady(message) => *self = Self::Compacting(message),
            other => *self = other,
        }
    }

    fn set_waiting(&mut self, draft: Draft) {
        *self = Self::Waiting(draft);
    }

    fn pending_clone(&self) -> Option<Draft> {
        match self {
            Self::Waiting(draft) | Self::CompactReady(draft) => Some(draft.clone()),
            Self::Compacting(_) | Self::None => None,
        }
    }
}

struct ThreadActor {
    /// Stop looking up inherited context once the provider has it.
    handoff_pending: Flag,
    /// Messages waiting for the running turn to complete, in order
    /// (mirrored in the store on every change).
    queue: Vec<QueuedMessage>,
    /// The agent said its usage limit is what ends the running turn.
    limit_hit: Option<loft_harness::LimitHit>,
    /// The turn that runs fails because nobody is signed in to its agent.
    is_signed_out: Flag,
    /// The running turn is one started by a limit's reset.
    resumed: Flag,
    /// The look at how much of its plan the agent has used.
    look: low_usage::Look,
    /// The latest turn failed. The thread says so while nobody goes on with it.
    has_failed: Flag,
    /// Another agent took over a turn that a limit ended (`CarryOn`).
    carries_on: Flag,
    /// The running turn can't go out in the mode that was picked.
    needs_mode: Flag,
    /// A turn completed with messages queued: send the first.
    send_next: bool,
    /// Whether the person stopped the turn, and what goes right after.
    person_stop: PersonStop,
    /// The one in line that goes before the others, when they go next.
    goes_first: Option<u64>,
    /// What went into the running turn and wasn't read yet.
    unread: Vec<own_ways::Unread>,
    /// What the agent was sent of those that are in line again since the
    /// last turn ended.
    back_in_line: Vec<String>,
    /// Those in line that go into the running turn once the agent runs a tool.
    for_the_turn: Vec<u64>,
    unwritten_end: Option<UnwrittenEnd>,
    /// The message of the turn that ends now is in line again.
    goes_back: bool,
    /// What goes back in line when the turn that the person stopped ends
    /// ([`ThreadActor::unread_messages`]).
    unread_at_stop: Vec<QueuedMessage>,
    /// Who wrote the messages of the running turn that agents did.
    writers: Vec<(ItemId, Writer)>,
    /// How often carrying on after the limit's reset didn't work.
    limit_tries: u32,
    /// The turn an agent was asked to suggest a next message after; any
    /// newer turn makes the answer moot.
    suggest_after: Option<TurnId>,
    self_tx: mpsc::WeakUnboundedSender<ThreadCmd>,
    /// Prompt waiting for its checkpoint, compaction or first send.
    prompt: Prompt,
    /// Which of the person's other machines the running Codex has in its instructions, and which it is being told of: as in
    /// `HarnessSessionState::machines`.
    machines_instructed: Option<String>,
    machines_said: Option<String>,
    /// Whether the running turn is stopped or told to stop.
    stop: StopState,
    /// Another agent was picked, which has the thread once that has stopped.
    next_agent: Option<takes_over::Next>,
    /// The model the running session said it uses (recorded on each turn).
    session_model: Option<String>,
    /// Said to the agent ahead of the next prompt (e.g. after a revert).
    pending_note: Option<String>,
    /// The note in this turn's prompt, until the agent does something: said
    /// again with the next one if the turn ends without that.
    unheard: Option<String>,
    /// What the person allowed that went to the session, as it was before,
    /// until that says the agent was told.
    yes_on_its_way: Vec<RuntimeRequest>,
    /// Of these, what the agent won't be told, now that its turn failed.
    yes_not_told: Vec<RuntimeRequest>,
    core: Arc<Core>,
    thread: Thread,
    session: Option<SessionHandle>,
    /// When `session` was last about to start.
    session_began: std::time::Instant,
    /// What belongs to the running session, and goes when it does.
    session_state: SessionState,
    /// A setting the running session can't take live changed: restart it
    /// (resuming the conversation) once it's idle.
    restart_session: Flag,
    /// The agent was started to answer a question alone, without the added
    /// folders that no turn had yet.
    folders_left: Flag,
    /// Copies of added folders that couldn't be made: that is said once.
    not_copied: std::collections::HashSet<String>,
    /// The process ends once it has nothing left to do: it was started with a key, an account or a program that is gone.
    rests_soon: Flag,
    /// The same, once this is over. It gets no message before.
    waits_for: Option<starts_again::WaitsFor>,
    /// The limit was reset meanwhile: whether it goes on, and when that is tried again.
    reset: ResetState,
    /// What agents wrote waits in line behind what goes on first.
    line_waits: Flag,
    turn: Option<Turn>,
    /// The running turn's place among all chats' turns.
    place: Option<crate::turns::Place>,
    /// The running turn waits in line and does nothing yet, and the row that
    /// says so if it is for long.
    held: Option<Option<ItemId>>,
    /// Whether the harness acknowledged `TurnStarted` for the running turn.
    turn_started: Flag,
    /// Whether the agent that runs, or ran last, has opened its conversation. (It says that a turn has started before it knows.)
    is_ready: Flag,
    /// The agent that runs was to go on in a copy of another chat's session.
    is_forking: Flag,
    /// It can't go on with the conversation, for this reason.
    lost_chat: Option<lost_chat::Said>,
    /// Until a new session has begun in its place.
    lost: Option<lost_chat::Lost>,
    /// True when the running turn is a slash command that deferred any
    /// pending cross-harness handoff (so completing it must not advance
    /// `last_seen_ordinal` past unseen turns from other harnesses).
    turn_deferred_handoff: Flag,
    /// The agent gets what was said in the thread with the running turn: the
    /// item that says so, if another agent said it, and whether it goes on in
    /// a session it had before.
    active_handoff: Option<(Option<ItemId>, bool)>,
    /// Prepared handoff context waiting for the pre-turn checkpoint before
    /// `start_prompt` dispatches `TurnInput`.
    pending_handoff_ctx: Option<HandoffContext>,
    /// native item id → app item id (current session).
    items: HashMap<String, ItemId>,
    /// The same for steps that ended without what they gave, by a turn's end
    /// or by themselves: it can come later (Codex, when a command leaves
    /// something running).
    left_open: HashMap<String, ItemId>,
    /// Subagents (native id → item) for the whole session: background ones
    /// keep working after their turn ends, and their steps must still find
    /// their parent.
    subagents: HashMap<String, ItemId>,
    /// app request id → native request id.
    requests: HashMap<RequestId, String>,
    /// The project's worktree setup command, asked about or running.
    setup: SetupPhase,
    /// What the project's own files bring for this agent in this folder, and
    /// what the person gave the project, as it was found just now
    /// ([`Self::find_files`]).
    files_found: Option<Found>,
    /// What was said of an agent that can't leave out what is off here.
    none_out: Option<String>,
    /// What the person was told that this chat goes on without.
    warned: std::collections::HashSet<String>,
    /// What the project's own files bring for the agent, asked about before
    /// it starts: the request asking, and what was found.
    files_asked: Option<(RequestId, Brings)>,
    /// The person's last answer to that in this thread: for which agent,
    /// and to what.
    files_answered: Answers,
    /// What the agent asked to do through Aere Agents' own tools, by the
    /// key its request is filed under in `requests`: who waits for the
    /// answer.
    agent_asked: HashMap<String, Decided>,
    /// Pending out-of-band secret requests (`request_secret` MCP tool), by
    /// their key in `requests`.
    secret_asked: HashMap<
        String,
        (
            loft_protocol::SecretPrompt,
            oneshot::Sender<CoreResult<serde_json::Value>>,
        ),
    >,
    /// Browser tabs the agent handed the person that they haven't finished
    /// with (`ThreadCmd::Handover`).
    handovers: usize,
    /// Streaming items whose live text hasn't been snapshotted yet.
    dirty: HashSet<ItemId>,
    /// Next coalesced checkpoint deadline for `dirty` items (`None` when clean).
    ///
    /// Checkpoint contract: during delta streaming, deltas are broadcast
    /// immediately and live items are checkpointed in a single batched SQLite
    /// transaction after `flush_interval` (default 250 ms under normal load;
    /// exponential backoff up to 5 s on write failures or actor delay). Because
    /// deltas publish before checkpoint commit (and SQLite uses WAL
    /// `synchronous=NORMAL`), an abrupt crash or power loss can lose deltas
    /// buffered since the last committed checkpoint. Semantic barriers
    /// (`ItemStarted`, finalized `ToolInput`, `ToolOutput`, `ItemCompleted`,
    /// `open_card`, `Interrupt`, `finish_turn`, `Settle`, `write_end`, and
    /// `stop_session`/shutdown) flush dirty items synchronously without
    /// discarding `self.dirty` on failure.
    flush_at: Option<tokio::time::Instant>,
    /// Consecutive failed `flush_dirty` attempts (drives bounded retry backoff).
    flush_retries: u32,
    /// It was stopped to be resolved: that comes with the end of the turn.
    resolves_after: bool,
    /// Who last gave the thread its name.
    title_state: TitleState,
    /// Whose words began the running turn.
    authorship: Authorship,
    /// The session began a conversation and was never sent a message: the
    /// agent has nothing saved to resume it from.
    unprompted: Flag,
    /// The prompt on its way tells the agent that the person allowed what its
    /// reviewer held back.
    goes_ahead: Flag,
    /// Whether the session holds something, or can't be resumed.
    limits: SessionLimits,
    /// This project thread received an accepted completion report in the turn
    /// that is running or just finished, so once free it uses the shorter
    /// [`PROJECT_THREAD_IDLE_REST`] timeout (unless configured otherwise).
    /// Cleared when a new turn begins or the thread is reopened.
    reported_done: Flag,
    /// Native ids of top-level tool calls in the order they started, so the
    /// derived live status always picks the newest still-running step even
    /// when multiple start in the same millisecond.
    live_tool_order: Vec<String>,
    /// When the agent's process is ended for having had nothing to do;
    /// `None` while it has, or is never to be.
    rest_at: Option<tokio::time::Instant>,
    /// When `rest_at` was armed (used to re-check eligibility if a stored
    /// deadline fires; `None` for immediate memory-pressure eviction).
    rest_armed_at: Option<tokio::time::Instant>,
    /// How the look for a new version of its agent stands.
    version_look: VersionLook,
}

/// "use this" as a question of its own: "Use this?".
fn question(what: &str) -> String {
    let mut chars = what.chars();
    let first = chars.next().into_iter().flat_map(char::to_uppercase);
    first.chain(chars).chain(['?']).collect()
}

impl Core {
    /// Keep the pictures a tool answered with (an image file it read, a
    /// screenshot) with the thread's attachments, so the chat can show what
    /// the agent saw; they go when the thread does.
    pub(crate) fn store_images(
        &self,
        thread: &loft_protocol::ThreadId,
        images: Vec<loft_harness::ToolImage>,
    ) -> Vec<AttachmentRef> {
        use base64::Engine as _;
        const MAX_COUNT: usize = 10;
        const MAX_BYTES: usize = 20 * 1024 * 1024;
        if images.is_empty() {
            return Vec::new();
        }
        let dir = self.opts().attachments_dir.join(thread.as_str());
        if let Err(err) = std::fs::create_dir_all(&dir) {
            tracing::warn!(%thread, %err, "can't keep a tool's pictures");
            return Vec::new();
        }
        let mut stored = Vec::new();
        for image in images.into_iter().take(MAX_COUNT) {
            // Base64 is 4 characters per 3 bytes: too big is known undecoded.
            if image.data.len() / 4 * 3 > MAX_BYTES {
                continue;
            }
            let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(image.data.trim())
            else {
                continue;
            };
            let ext = match image.mime.as_str() {
                "image/jpeg" => "jpg",
                "image/gif" => "gif",
                "image/webp" => "webp",
                _ => "png",
            };
            let path = dir.join(format!("tool-{}.{ext}", uuid::Uuid::now_v7()));
            if let Err(err) = std::fs::write(&path, bytes) {
                tracing::warn!(%thread, %err, "can't keep a tool's picture");
                continue;
            }
            stored.push(AttachmentRef {
                name: format!("image.{ext}"),
                mime: image.mime,
                path: path.to_string_lossy().into_owned(),
            });
        }
        stored
    }
}

impl ThreadActor {
    async fn run(mut self, mut rx: mpsc::UnboundedReceiver<ThreadCmd>) {
        self.begin_choosing_again();
        // The first command may be what ends the wait.
        self.free_the_line();
        loop {
            let (word_by, look_at) = (self.word_by(), self.look_for_version_at());
            let rest_clock = self.rest_clock();
            tokio::select! {
                cmd = rx.recv() => match cmd {
                    Some(ThreadCmd::Shutdown { done }) => {
                        self.agent_asked.clear();
                        self.secret_asked.clear();
                        if let Err(err) = self.write_end() {
                            tracing::warn!(thread = %self.thread.id, err = %err.message, "write the end of a turn");
                        }
                        self.core.plan_use.set_changing(&self.thread.id, false);
                        // The thread may be going too: nothing to say in it.
                        self.limits.set_holds(false);
                        self.waits_for = None;
                        self.stop_session().await;
                        if !self.dirty.is_empty()
                            && let Err(err) = self.flush_dirty_before_stop().await
                        {
                            tracing::error!(
                                thread = %self.thread.id,
                                dirty = self.dirty.len(),
                                err = %err.message,
                                "shutdown could not persist dirty streaming items"
                            );
                        }
                        if let Err(err) = self.unsay_not_told() {
                            tracing::error!(?err, "keep what was allowed");
                        }
                        // What was asked in a turn that nothing ends now.
                        if let Err(err) = self
                            .expire_requests()
                            .and_then(|expired| self.core.commit(expired))
                        {
                            tracing::error!(?err, "failed to expire what was asked");
                        }
                        let _ = done.send(());
                        return;
                    }
                    Some(ThreadCmd::Place { place, reply }) => {
                        let core = self.core.clone();
                        let before = self.thread.clone();
                        let put = if self.turn.is_some() || self.prompt.has_start() {
                            Err(crate::named_projects::has_begun())
                        } else {
                            core.put_chat(&mut self.thread, place)
                                .inspect(|_| self.settle_what_went(before))
                        };
                        let is_put = put.is_ok();
                        if is_put {
                            // (What ends below has nothing left to write then: whoever is answered may go on without this actor.)
                            self.forget_unprompted(self.session_state.harness().cloned());
                        }
                        // (First, for whoever asked holds up the worktrees of every other thread. What comes next waits here anyway.)
                        let _ = reply.send(put);
                        if is_put {
                            self.stop_session().await;
                        }
                    }
                    Some(ThreadCmd::Rest { agent, done }) => {
                        // (One at work does once it has nothing left to do.)
                        if self.session_state.harness() == Some(&agent) {
                            self.rests_soon.set(true);
                            self.rest_if_free().await;
                            if self.session.is_some() {
                                self.core.agent_is_late(&self.thread.id);
                            }
                        }
                        let _ = done.send(());
                    }
                    Some(ThreadCmd::MakeRoom) => self.make_room(),
                    Some(ThreadCmd::Go) => {
                        // It was to end or start again after its last turn, and
                        // this one hasn't reached it.
                        if self.goes_to_a_new_one() {
                            self.restart_session.set(false);
                            self.stop_session().await;
                        }
                        self.goes_now();
                    }
                    Some(cmd) => {
                        if matches!(cmd, ThreadCmd::AgentInfo { .. }) {
                            // It has been of use: count from now.
                            self.rest_at = None;
                            self.version_look.make_busy(self.version_look.waited_for_work());
                        }
                        // How the last turn ended says who has the chat, and
                        // whether its agent starts again.
                        if self.unwritten_end.is_some()
                            && !matches!(cmd, ThreadCmd::WriteEnd)
                            && self.write_end().is_ok()
                            && self.turn.is_none()
                            && !self.prompt.has_start()
                            && self.restart_session.take()
                        {
                            self.stop_session().await;
                        }
                        if self.session.is_some()
                            && self.session_state.harness() != Some(&self.thread.harness)
                            && self.turn.is_none()
                            && !self.prompt.has_start()
                            && cmd.begins_a_turn()
                        {
                            if !self.thread.waiting_on.is_empty() {
                                let err = ErrorBody::new(
                                    ErrorCode::Conflict,
                                    "Wait for background work to finish before switching agents.",
                                );
                                cmd.refuse(err);
                                continue;
                            }
                            self.stop_session().await;
                        }
                        if cmd.begins_a_turn()
                            && self.is_free_for_version()
                            && self.is_silent()
                            && self.installed() == Installed::New
                        {
                            self.move_to_new_version().await;
                        }
                        // The agent has left full access while the prompt was
                        // on its way: another one gets it.
                        // (Or one was started since, for a question alone.)
                        if (self.waits_for.is_some() || self.folders_left.is())
                            && self.prompt.has_start()
                            && matches!(cmd, ThreadCmd::Checkpoint { before: true, .. })
                        {
                            self.stop_session().await;
                            self.close_what_it_asked();
                        }
                        let is_question = matches!(cmd, ThreadCmd::AgentInfo { .. });
                        if self.folders_left.is() && !is_question && cmd.begins_a_turn() && self.can_rest()
                        {
                            // It was started for a question alone.
                            self.stop_session().await;
                        }
                        if self.session.is_none() && cmd.begins_a_turn() {
                            let _ = self.core.env_async().await;
                        }
                        let may_start = match &cmd {
                            ThreadCmd::Checkpoint { before, .. } => *before,
                            // An answer to the agent's own question is its
                            // next message.
                            ThreadCmd::Respond { request_id, .. } => {
                                matches!(self.asked_person(request_id), Ok(Some(_)))
                                    || matches!(self.asked_change(request_id), Ok(Some(_)))
                            }
                            cmd => cmd.begins_a_turn(),
                        };
                        if may_start && is_question {
                            self.folders_left |= self.session.is_none() && self.has_unused();
                        } else if may_start {
                            self.make_copies(cmd.words()).await;
                        }
                        if may_start {
                            self.find_files().await;
                        }
                        self.on_command(cmd);
                        self.files_found = None;
                    }
                    None => {
                        self.stop_session().await;
                        if !self.dirty.is_empty()
                            && let Err(err) = self.flush_dirty_before_stop().await
                        {
                            tracing::error!(
                                thread = %self.thread.id,
                                dirty = self.dirty.len(),
                                err = %err.message,
                                "actor exit could not persist dirty streaming items"
                            );
                        }
                        return;
                    }
                },
                event = next_event(&mut self.session) => match event {
                    Some(event) => {
                        self.on_harness_event(event);
                        self.version_look.make_busy(self.version_look.waited_for_work());
                        if let Some(said) = self.lost_chat.take() {
                            self.begin_anew(said).await;
                        }
                    }
                    None => self.on_session_lost(None, String::new()),
                },
                // Coalesce streaming delta writes into a single checkpoint
                // after `flush_interval` from the first dirty delta, instead
                // of firing an immediate SQLite write on every delta. On write
                // failure, `flush_dirty` retains dirty IDs and re-arms backoff.
                () = reached(self.flush_at), if !self.dirty.is_empty() => {
                    let _ = self.flush_dirty();
                }
                () = reached(word_by) => {}
                () = reached(look_at) => {
                    // What came at the same moment goes first.
                    if rx.is_empty() && self.is_silent() && self.installed() == Installed::New {
                        self.move_to_new_version().await;
                    }
                }
                () = reached_rest(self.rest_at, rest_clock) => {
                    let busy = !rx.is_empty() || !self.is_silent();
                    if !busy && self.installed() == Installed::Unsure {
                        // It would come back as one that may not start.
                        self.rest_at = None;
                        self.rest_armed_at = None;
                        self.note_rest_deadline();
                    } else if !busy {
                        let Some(expected) = self.rest_after() else {
                            self.rest_at = None;
                            self.rest_armed_at = None;
                            self.note_rest_deadline();
                            continue;
                        };
                        if let Some(armed_at) = self.rest_armed_at {
                            let due = armed_at + expected;
                            if self.rest_now() < due {
                                self.rest_at = Some(due);
                                self.note_rest_deadline();
                                continue;
                            }
                        }
                        tracing::info!(thread = %self.thread.id, "nothing to do: ending the agent until the next message");
                        self.stop_session().await;
                    }
                }
            }
            self.next_agent_takes_over().await;
            self.rest_if_free().await;
            self.restart_session |= self.is_free_to_start_again();
            if self.turn.is_none() && !self.prompt.has_start() {
                if self.restart_session.take() {
                    self.stop_session().await;
                }
                let is_time = self
                    .reset
                    .retry_at()
                    .is_none_or(|at| at <= tokio::time::Instant::now());
                #[cfg(test)]
                let is_time = self.core.plan_use.is_reset_time().unwrap_or(is_time);
                if self.reset.is_waiting() && is_time && self.waits_for.is_none() {
                    self.make_copies(None).await;
                    self.find_files().await;
                    if !self.go_on_after_reset() {
                        self.reset.set_waiting(true);
                        let wait = self.reset_wait();
                        self.reset.set_retry(tokio::time::Instant::now() + wait);
                        // Whatever comes, it is looked at again.
                        self.tell_later(wait, ThreadCmd::WriteEnd);
                    }
                    self.files_found = None;
                }
            }
            if self.session.is_none() {
                self.folders_are_in();
            }
            self.look_again();
            self.free_the_line();
            if self.waits_for.is_none() && std::mem::take(&mut self.send_next) {
                self.make_copies(None).await;
                self.find_files().await;
                self.send_next_queued();
                self.files_found = None;
            }
            self.say_if_changing();
            self.say_if_starts_again();
            self.say_if_failed();
            self.count_free_time();
            let waits = self.thread.status == ThreadStatus::WaitingApproval;
            if let Some(place) = &mut self.place {
                place.waits_for_person(waits);
            }
            if !self.can_rest() {
                self.rest_at = None;
                self.rest_armed_at = None;
            } else if self.rest_at.is_none() {
                let now = self.rest_now();
                self.rest_at = self.rest_after().map(|d| {
                    self.rest_armed_at = Some(now);
                    now + d
                });
            }
            self.note_rest_deadline();
        }
    }

    async fn rest_if_free(&mut self) {
        // (What it said and wasn't read yet may be that it has begun something.)
        if self.rests_soon.is() && self.can_rest() && self.is_silent() {
            self.stop_session().await;
        }
    }

    /// Whether the agent has nothing to do that ending its process would
    /// stop or lose: the next message then starts it again, with the same
    /// conversation.
    fn can_rest(&self) -> bool {
        self.turn.is_none() && !self.prompt.has_start() && self.has_nothing_to_do()
    }

    /// The same for one whose next turn hasn't reached it.
    fn has_nothing_to_do(&self) -> bool {
        self.session.is_some()
            && self.requests.is_empty()
            && self.handovers == 0
            && self.thread.waiting_on.is_empty()
            && self.waits_for.is_none()
            && !self.limits.holds()
            && !self.limits.cannot_resume()
            && (self.subagents.is_empty() && self.items.is_empty() || {
                let live = self.core.live();
                // A step no turn is for: one the person said yes to since.
                let alone = |i: &Item| {
                    i.turn_id.is_none()
                        && i.parent_id.is_none()
                        && matches!(i.body, ItemBody::ToolCall { .. })
                };
                !self.subagents.values().any(|id| live.contains_key(id))
                    && !(self.items.values()).any(|id| live.get(id).is_some_and(alone))
            })
    }

    /// Whether the agent has said nothing that wasn't read yet.
    fn is_silent(&self) -> bool {
        self.session.as_ref().is_none_or(|s| s.events.is_empty())
    }

    /// How long the agent may have nothing to do
    /// (`[harness.*] idle_timeout_minutes`, or [`PROJECT_THREAD_IDLE_REST`] for
    /// a finished project thread using the default timeout); `None`: for as
    /// long as it likes.
    fn rest_after(&self) -> Option<std::time::Duration> {
        rest_duration(
            self.core.opts().idle_timeout,
            &self.core.config(),
            self.thread.role,
            self.session_state.harness()?,
            self.reported_done.is(),
        )
    }

    fn rest_clock(&self) -> RestClockHandle {
        #[cfg(test)]
        {
            crate::lock(&self.core.rest_clock).clone()
        }
        #[cfg(not(test))]
        {
            RestClockHandle
        }
    }

    fn rest_now(&self) -> tokio::time::Instant {
        #[cfg(test)]
        if let Some(clock) = self.rest_clock() {
            return clock.now();
        }
        tokio::time::Instant::now()
    }

    fn note_rest_deadline(&self) {
        #[cfg(test)]
        if let Some(clock) = self.rest_clock() {
            clock.set_deadline(&self.thread.id, self.rest_at);
        }
    }

    // -- commands -----------------------------------------------------------

    fn on_command(&mut self, cmd: ThreadCmd) {
        match cmd {
            ThreadCmd::Warn { text } => {
                // (So many that nobody reads them: an agent that starts its tools again and again.)
                if self.warned.len() < MAX_WARNED && self.warned.insert(text.clone()) {
                    let level = NoticeLevel::Warning;
                    self.on_harness_event(HarnessEvent::Notice { level, text });
                }
            }
            ThreadCmd::NewVersion { agent } => self.look_again_for_version(&agent),
            ThreadCmd::AskAgent {
                title,
                detail,
                options,
                decided,
            } => {
                if let Err(err) = self.ask_agent(title, detail, options, decided) {
                    tracing::warn!(?err, "ask about an agent's action");
                }
            }
            ThreadCmd::AskSecret { prompt, decided } => {
                if let Err(err) = self.ask_secret(prompt, decided) {
                    tracing::warn!(?err, "open secret request");
                }
            }
            ThreadCmd::SubmitSecret {
                request_id,
                value,
                reply,
            } => {
                let _ = reply.send(self.submit_secret(request_id, value));
            }
            ThreadCmd::SendMessage {
                message,
                by_person,
                reply,
            } => {
                if by_person {
                    self.person_goes_on();
                }
                // One that comes by itself would fail at the limit, or be sent
                // before what was cut off.
                let sent = if !by_person && (self.goes_on_first() || self.is_changing()) {
                    let why = match self.thread.limit.filter(|limit| limit.resume) {
                        Some(_) => "its chat waits for a usage limit to reset",
                        None => "another agent is about to go on in its chat",
                    };
                    Err(ErrorBody::new(ErrorCode::Conflict, why))
                } else {
                    let with = With {
                        comes_by_itself: !by_person,
                        ..With::default()
                    };
                    self.send(message, with)
                };
                let _ = reply.send(sent);
            }
            ThreadCmd::Steer { message, reply } => {
                let is_theirs = message.from.is_none();
                self.is_wanted(is_theirs);
                let _ = reply.send(if is_theirs && self.is_ending() {
                    self.wait_for_the_end(message)
                } else if is_theirs && self.waits_for_a_step() {
                    self.wait_for_a_step(message)
                } else {
                    self.steer(message, false)
                });
            }
            ThreadCmd::Enqueue { message, reply } => {
                self.is_wanted(message.from.is_none());
                let res = match self.question_for(&message) {
                    Ok(Some(question)) => self.answer_with(question, message),
                    Ok(None) => {
                        if message.from.is_none() {
                            self.person_goes_on();
                            let after = self.is_ending()
                                && self.ways().is_some_and(|ways| ways.goes_after_stop);
                            self.person_stop
                                .set_after(self.person_stop.sends_after() || after);
                        }
                        self.enqueue(message)
                    }
                    Err(err) => Err(err),
                };
                let _ = reply.send(res);
            }
            ThreadCmd::Deliver {
                message,
                room,
                step,
                reply,
            } => {
                let _ = reply.send(self.deliver(message, room, step));
            }
            ThreadCmd::PutInLine {
                message,
                words,
                step,
                reply,
            } => {
                let _ = reply.send(self.put_in_line(message, words, step));
            }
            ThreadCmd::Kick { reply } => {
                self.holds_others();
                let is_busy = self.turn.is_some() || self.queue.is_empty();
                // Put away while this was on its way: that is no failure of
                // its agent's, what is in line waits for the person.
                let res = if is_busy || projects::is_put_away(&self.thread) {
                    Ok(Response::Ok)
                } else {
                    self.send_first_queued()
                };
                let _ = reply.send(res);
            }
            ThreadCmd::KeepSource { source, reply } => {
                let _ = reply.send(self.keep_source(source));
            }
            ThreadCmd::PutCard {
                id,
                body,
                step,
                reply,
            } => {
                let _ = reply.send(self.put_card(id, body, step));
            }
            ThreadCmd::Unfold { step, reply } => {
                let _ = reply.send(self.unfold(step));
            }
            ThreadCmd::ArtifactCard { card, of, reply } => {
                let _ = reply.send(self.artifact_card(card, of));
            }
            ThreadCmd::HoldFirst { by, reply } => {
                let mut held = self.thread.clone();
                if held.is_started() || !self.core.hold_first(&mut held, &by) {
                    let _ = reply.send(Ok(Response::Ok));
                    return;
                }
                let picked = Picked {
                    level: held.permission_mode,
                    id: held.mode_id,
                    ..Default::default()
                };
                let agent = None;
                self.on_command(ThreadCmd::SetPermissionMode {
                    picked,
                    agent,
                    reply,
                });
            }
            ThreadCmd::NewCard { kind, reply } => {
                let _ = reply.send(self.new_card(|id| projects::body_with(id, kind)));
            }
            ThreadCmd::SayOfMessage {
                text,
                is_news,
                reply,
            } => {
                let _ = reply.send(self.say_of_message(text, is_news));
            }
            ThreadCmd::CantStart => self.cant_start(),
            ThreadCmd::PlanCard { plan, reply } => {
                let _ = reply.send(self.plan_card(&plan));
            }
            ThreadCmd::Acts { reply } => {
                let _ = reply.send(self.write_down_that_it_acts());
            }
            ThreadCmd::ClearCards { ids } => {
                if let Err(err) = self.clear_cards(&ids) {
                    tracing::warn!(?err, "clear the cards about a deleted thread");
                }
            }
            ThreadCmd::Resolve {
                resolved,
                stop,
                by_agent,
                step,
                reply,
            } => {
                let _ = reply.send(self.resolve(resolved, stop, by_agent, step));
            }
            ThreadCmd::AskPerson { question, reply } => {
                let _ = reply.send(self.ask_person(question));
            }
            ThreadCmd::AskMachine {
                on,
                title,
                detail,
                reply,
            } => {
                let _ = reply.send(self.ask_machine(&on, title, detail));
            }
            ThreadCmd::WithdrawMachine { id } => {
                if let Err(err) = self.withdraw_machine(id.as_deref()) {
                    tracing::warn!(err = %err.message, "withdraw a question about a machine");
                }
            }
            ThreadCmd::MachineIsAllowed { on } => {
                if let Err(err) = self.machine_is_allowed(&on) {
                    tracing::warn!(err = %err.message, "answer a question about a machine");
                }
            }
            ThreadCmd::OnMachines => {
                if let Err(err) = self.is_on_machines() {
                    tracing::warn!(err = %err.message, "show what a chat works on");
                }
            }
            ThreadCmd::AskChange {
                title,
                detail,
                reply,
            } => {
                let _ = reply.send(self.ask_change(title, detail));
            }
            ThreadCmd::TakeChange {
                request_id,
                id,
                card,
                reply,
            } => {
                let _ = reply.send(self.take_change(&request_id, id, card));
            }
            ThreadCmd::ChangeDone {
                id,
                card,
                text,
                starts_anew,
                was_allowed,
                reply,
            } => {
                let done = self.change_done(id, card, text, starts_anew, was_allowed);
                let _ = reply.send(done);
            }
            ThreadCmd::Dequeue { id, reply } => {
                let _ = reply.send(self.take_out(id));
            }
            ThreadCmd::MoveQueued { id, to, reply } => {
                let res = if move_in_line(&mut self.queue, id, to) {
                    self.save_queue()
                } else {
                    Ok(())
                };
                let _ = reply.send(res.map(|_| Response::Ok));
            }
            ThreadCmd::SendQueueNow {
                first,
                stops,
                reply,
            } => {
                let _ = reply.send(self.send_all_queued(first, stops));
            }
            ThreadCmd::SendQueued { id, reply } => {
                self.person_goes_on();
                self.is_wanted(true);
                let _ = reply.send(self.send_queued(id));
            }
            ThreadCmd::ResumeAtReset { on, reply } => {
                let _ = reply.send(self.resume_at_reset(on));
            }
            ThreadCmd::LimitReset { at } => self.on_limit_reset(at),
            ThreadCmd::HandOff { to, reply } => {
                let _ = reply.send(self.answer_low(to));
            }
            ThreadCmd::UsageFound { look, low, found } => self.on_usage_found(look, low, found),
            ThreadCmd::CarryOn => self.on_carry_on(),
            ThreadCmd::StartCutOff => self.on_start_cut_off(),
            ThreadCmd::WriteEnd => {
                if self.write_end().is_err() {
                    self.write_end_later();
                }
            }
            ThreadCmd::Checkpoint {
                turn_id,
                before,
                sha,
                changes,
            } => self.on_checkpoint(turn_id, before, sha, changes),
            ThreadCmd::SetDraft { draft, reply } => {
                // Not a change worth re-sorting the sidebar for.
                let res = if self.thread.draft == draft {
                    Ok(Response::Ok)
                } else {
                    self.thread.draft = draft;
                    // Keep `updated_at_ms`: typing mustn't re-sort the sidebar.
                    self.core
                        .commit(vec![Event::ThreadUpdated {
                            thread: self.thread.clone(),
                        }])
                        .map(|_| Response::Ok)
                };
                let _ = reply.send(res);
            }
            ThreadCmd::Rename { title, reply } => {
                self.thread.title = title;
                self.title_state.set_person_named();
                self.thread.updated_at_ms = now_ms();
                let res = self.save_thread().map(|_| Response::Thread {
                    thread: self.thread.clone(),
                });
                let _ = reply.send(res);
            }
            ThreadCmd::Suggested { turn_id, text } => {
                if self.suggest_after.as_ref() == Some(&turn_id) {
                    self.offer_suggestion(text);
                }
            }
            ThreadCmd::Handover { reason } => self.on_handover(reason),
            ThreadCmd::GeneratedTitle { placeholder, title } => {
                if self.thread.title == placeholder && title != placeholder {
                    self.thread.title = title;
                    // Keep `updated_at_ms`: a new name mustn't re-sort the
                    // sidebar.
                    if let Err(err) = self.core.commit(vec![Event::ThreadUpdated {
                        thread: self.thread.clone(),
                    }]) {
                        tracing::warn!(?err, "save generated title");
                    }
                }
            }
            ThreadCmd::SetupDone {
                turn_id,
                item_id,
                ok,
                text,
            } => self.on_setup_done(turn_id, item_id, ok, text),
            ThreadCmd::ShowView {
                title,
                html,
                make,
                reply,
            } => {
                let _ = reply.send(self.show_view(title, html, make));
            }
            ThreadCmd::Interrupt {
                by_person,
                background,
                reply,
            } => {
                // Persist streamed text up to the interrupt point; still send
                // the interrupt even if the checkpoint fails, and surface any
                // checkpoint error to the caller while retaining dirty retries.
                let flush_err = self.flush_dirty().err();
                let alone = background && self.works_on_alone() && !self.starts_again();
                let mut answer = if by_person {
                    self.stopped_by_person()
                } else {
                    self.interrupt()
                };
                if alone {
                    self.core.project_work_stopped(&self.thread);
                    self.stop_background();
                    answer = Ok(Response::Ok);
                }
                if let (Ok(_), Some(err)) = (&answer, flush_err) {
                    answer = Err(err);
                }
                let _ = reply.send(answer);
            }
            ThreadCmd::AgentInfo { kind, reply } => {
                // Starts the agent if it isn't running (it answers at once),
                // but not past a question about the project's files, which
                // belongs to a message.
                let asks = match &self.files_asked {
                    Some(_) => Ok(true),
                    None => self.ensure_session().map(|asks| asks.is_some()),
                };
                let started = asks.and_then(|asks| match asks {
                    false => Ok(()),
                    true => Err(ErrorBody::new(
                        ErrorCode::Conflict,
                        "this project has settings for the agent that you haven't answered \
                         for yet: send a message first",
                    )),
                });
                if let Err(err) = started {
                    let _ = reply.send(Err(err));
                } else if let Some(s) = &self.session {
                    let (tx, rx) = tokio::sync::oneshot::channel();
                    let _ = s.commands.send(SessionCommand::Query { kind, reply: tx });
                    tokio::spawn(async move {
                        let res = match tokio::time::timeout(std::time::Duration::from_secs(20), rx)
                            .await
                        {
                            Ok(Ok(Ok(info))) => Ok(Response::AgentInfo { info }),
                            Ok(Ok(Err(msg))) => Err(ErrorBody::new(ErrorCode::Harness, msg)),
                            Ok(Err(_)) => Err(ErrorBody::new(
                                ErrorCode::Unsupported,
                                "this agent doesn't report that",
                            )),
                            Err(_) => Err(ErrorBody::new(
                                ErrorCode::Harness,
                                "the agent didn't answer",
                            )),
                        };
                        let _ = reply.send(res);
                    });
                }
            }
            ThreadCmd::StopSubagent { item_id, reply } => {
                let native = self
                    .subagents
                    .iter()
                    .find(|(_, id)| **id == item_id)
                    .map(|(n, _)| n.clone());
                let res = match (&self.session, native) {
                    (Some(s), Some(native)) => {
                        let _ = s.commands.send(SessionCommand::StopSubagent(native));
                        // Mark it stopped (shown as such, never as done).
                        let item = match self.core.live().remove(&item_id) {
                            Some(item) => Some(item),
                            None => self.load_item(&item_id).ok().flatten(),
                        };
                        if let Some(mut item) = item {
                            item.status = ItemStatus::Declined;
                            item.updated_at_ms = now_ms();
                            let _ = self.core.commit(vec![Event::ItemUpserted { item }]);
                        }
                        Ok(Response::Ok)
                    }
                    _ => Err(ErrorBody::new(
                        ErrorCode::Conflict,
                        "that subagent isn't running",
                    )),
                };
                let _ = reply.send(res);
            }
            ThreadCmd::Respond {
                request_id,
                decision,
                answer,
                step,
                is_elsewhere,
                reply,
            } => {
                let _ = reply.send(self.respond(request_id, decision, answer, step, is_elsewhere));
            }
            ThreadCmd::SetPermissionMode {
                picked,
                agent,
                reply,
            } => {
                // It got another while the first one's list was looked up.
                if agent.is_some_and(|agent| agent != self.thread.harness) {
                    let _ = reply.send(Err(another_agent()));
                    return;
                }
                let mode = picked.level;
                let matches = self.session_matches_harness();
                let restart = matches
                    && self.core.harness(&self.thread.harness).is_some_and(|h| {
                        h.permission_mode_requires_restart(self.thread.permission_mode, mode)
                    });
                let full = mode == Some(PermissionMode::FullAccess);
                // Nobody was asked about what the session started with.
                let unasked = matches && self.session_state.files_by_mode() && !full;
                let waits = !self.thread.waiting_on.is_empty() || self.starts_again();
                // It would still get this one.
                let unsent = self.prompt.is_active();
                if restart && (self.turn.is_some() || waits) || unasked && (waits || unsent) {
                    let _ = reply.send(Err(ErrorBody::new(
                        ErrorCode::Conflict,
                        "Stop the turn and any background work first: the agent has to be started again for this mode.",
                    )));
                    return;
                }
                let previous = self.picked();
                self.set_picked(picked.clone());
                self.person_picked_mode();
                if (previous.level.is_some() || previous.open) && mode.is_none() {
                    self.thread
                        .harness_sessions
                        .entry(self.thread.harness.as_str().to_owned())
                        .or_default()
                        .left_mode = true;
                }
                let res = self.save_thread().map(|_| Response::Ok);
                if full && res.is_ok() {
                    // More than an earlier answer about the project's files.
                    self.files_answered = Answers::default();
                    self.waits_for = None;
                }
                if res.is_err() {
                    self.set_picked(previous);
                } else {
                    self.core.sites_narrowed(&self.thread.id);
                    self.holds_others();
                    if restart {
                        self.restart_session.set(true);
                    } else if matches && let Some(s) = &self.session {
                        let _ = s.commands.send(SessionCommand::SetPermissionMode(picked));
                    }
                    self.goes_on_in_mode();
                    if unasked {
                        self.start_again_when_free();
                    }
                }
                let _ = reply.send(res);
            }
            ThreadCmd::SetModel {
                model,
                own_model,
                agent,
                reply,
            } => {
                if agent.is_some_and(|agent| agent != self.thread.harness) {
                    let _ = reply.send(Err(another_agent()));
                    return;
                }
                // What the session said it ran no longer holds.
                self.session_model = None;
                if self.thread.model != model {
                    // The limit may have been the other model's.
                    self.thread.low = None;
                    self.look_is_moot();
                }
                self.thread.model = model.clone();
                self.thread.own_model = own_model;
                if self.session_matches_harness()
                    && let Some(s) = &self.session
                {
                    let _ = s.commands.send(SessionCommand::SetModel(model));
                }
                let res = self.save_thread().map(|_| Response::Ok);
                let _ = reply.send(res);
            }
            ThreadCmd::Folders { change, reply } => {
                let _ = reply.send(self.change_folders(change));
            }
            ThreadCmd::SetEffort {
                effort,
                agent,
                reply,
            } => {
                if agent.is_some_and(|agent| agent != self.thread.harness) {
                    let _ = reply.send(Err(another_agent()));
                    return;
                }
                let live = self
                    .core
                    .harness(&self.thread.harness)
                    .is_some_and(|h| h.capabilities().live_effort_switch);
                if self.thread.effort != effort
                    && self.session_matches_harness()
                    && let Some(s) = &self.session
                {
                    if live {
                        let _ = s.commands.send(SessionCommand::SetEffort(effort.clone()));
                    } else if self.waits_for.is_none() {
                        // Else it is started again soon, and gets it then.
                        self.restart_session.set(true);
                    }
                }
                self.thread.effort = effort;
                self.thread.effort_inherited = self.thread.effort.is_none();
                let res = self.save_thread().map(|_| Response::Ok);
                let _ = reply.send(res);
            }
            ThreadCmd::SetHarness {
                harness,
                model,
                effort,
                only_at_rest,
                reply,
            } => {
                if only_at_rest {
                    let _ = reply.send(self.pick_agent(harness, model, effort));
                } else {
                    self.agent_picked(harness, model, effort, reply);
                }
            }
            ThreadCmd::GoesBack { before, reply } => {
                let _ = reply.send(self.go_back(*before));
            }
            ThreadCmd::TakeOver { from, reply } => {
                let _ = reply.send(self.take_over(from));
            }
            ThreadCmd::Reverted {
                ordinal,
                files,
                reply,
            } => {
                let text = if files == 0 {
                    format!(
                        "Nothing to undo: files already match how they were before turn {ordinal}."
                    )
                } else {
                    self.add_note(format!(
                        "[Aere Agents: the user reverted the workspace files to their state before turn {ordinal}. Changes made from that turn on are gone; re-read files before relying on earlier edits.]"
                    ));
                    format!(
                        "Restored {files} file{} to how they were before turn {ordinal}.",
                        if files == 1 { "" } else { "s" }
                    )
                };
                let res = self
                    .new_item(
                        None,
                        ItemBody::Notice {
                            level: loft_protocol::NoticeLevel::Info,
                            text: text.clone(),
                        },
                        ItemStatus::Completed,
                    )
                    .and_then(|item| self.core.commit(vec![Event::ItemUpserted { item }]))
                    .map(|_| Response::Text { text });
                let _ = reply.send(res);
            }
            ThreadCmd::SetPullRequest {
                pull_request,
                reply,
            } => {
                let res = crate::pull_requests::apply(&self.core, &mut self.thread, pull_request);
                let _ = reply.send(res);
            }
            ThreadCmd::SetLanded { landed, reply } => {
                // Not over a turn that has started since the look began.
                let res = if self.thread.landed == landed || (landed && self.turn.is_some()) {
                    Ok(Response::Ok)
                } else {
                    // Without touching `updated_at_ms`: the sidebar keeps
                    // its order.
                    self.thread.landed = landed;
                    self.core
                        .commit(vec![Event::ThreadUpdated {
                            thread: self.thread.clone(),
                        }])
                        .map(|_| Response::Ok)
                };
                let _ = reply.send(res);
            }
            ThreadCmd::SetHasWork { has_work, reply } => {
                let glance = Glance {
                    has_work,
                    ..self.thread.glance.clone()
                };
                let _ = reply.send(self.set_glance(glance, None));
            }
            ThreadCmd::Recalls { said, reply } => {
                let mut glance = self.thread.glance.clone();
                glance.said.get_or_insert(said);
                let _ = reply.send(self.set_glance(glance, None));
            }
            ThreadCmd::HasReported {
                text,
                is_done,
                reply,
            } => {
                let _ = reply.send(self.has_reported(&text, is_done));
            }
            ThreadCmd::AlsoWent { to, reply } => {
                let _ = reply.send(self.also_went(&to));
            }
            ThreadCmd::Settle { reply } => {
                let settled = self
                    .flush_dirty()
                    .and_then(|()| self.write_end())
                    .map(|()| Response::Ok);
                let _ = reply.send(settled);
            }
            ThreadCmd::Go
            | ThreadCmd::Shutdown { .. }
            | ThreadCmd::Rest { .. }
            | ThreadCmd::Place { .. }
            | ThreadCmd::MakeRoom => {
                unreachable!("handled in run loop")
            }
        }
    }

    /// Who writes to a turn that waits for other programs to load waits for
    /// none of them.
    fn is_wanted(&self, by_person: bool) {
        if let Some(place) = self
            .place
            .as_ref()
            .filter(|_| by_person && self.held.is_some())
        {
            place.is_wanted();
        }
    }

    // -- the queue ----------------------------------------------------------

    /// Tell the store and whoever watches the thread what the queue is now.
    fn save_queue(&self) -> CoreResult<()> {
        self.core.commit(vec![self.queue_now()]).map(|_| ())
    }

    fn queue_now(&self) -> Event {
        let mut queue = self.queue.clone();
        for message in &mut queue {
            message.is_held = self.is_too_much(message.most.as_ref());
        }
        Event::QueueUpdated {
            thread_id: self.thread.id.clone(),
            queue,
        }
    }

    /// The thread may have other permissions now: say which messages that
    /// holds, and have what it doesn't any more sent.
    fn holds_others(&mut self) {
        let held: Vec<bool> = (self.queue.iter())
            .map(|m| self.is_too_much(m.most.as_ref()))
            .collect();
        if held.iter().eq(self.queue.iter().map(|m| &m.is_held)) {
            return;
        }
        if let Err(err) = self.save_queue() {
            // Seen again the next time.
            tracing::warn!(thread = %self.thread.id, err = %err.message, "save the queue");
            return;
        }
        let mut is_released = false;
        for (message, is_held) in self.queue.iter_mut().zip(held) {
            is_released |= message.is_held && !is_held;
            message.is_held = is_held;
        }
        // Not where the queue waits for the person anyway.
        if is_released
            && self.turn.is_none()
            && self.queue.iter().all(|m| m.from.is_some())
            && self.core.ended_well(&self.thread.id)
        {
            self.core.start_later(&self.thread.id);
        }
    }

    /// No message is in line that may go.
    fn is_clear(&self) -> bool {
        self.queue.iter().all(|m| self.is_too_much(m.most.as_ref()))
    }

    fn queued(&self, message: Outgoing) -> QueuedMessage {
        QueuedMessage {
            id: self.core.next_queued_id(),
            text: message.text,
            attachments: message.attachments,
            queued_at_ms: now_ms(),
            from: message.from,
            most: message.most,
            is_held: false,
        }
    }

    fn enqueue(&mut self, message: Outgoing) -> CoreResult<Response> {
        // Nothing to wait for (the turn ended as this was on its way).
        if self.turn.is_none() && self.is_clear() {
            return self.send(message, With::default());
        }
        let message = self.queued(message);
        self.queue.push(message);
        if let Err(err) = self.save_queue() {
            self.queue.pop();
            return Err(err);
        }
        Ok(Response::Ok)
    }

    /// The question the agent waits with, when `message` is the answer to it:
    /// what the person writes then isn't one more thing for later. (What a
    /// project's chats ask is the project's: `Core::person_typed`.)
    fn question_for(&self, message: &Outgoing) -> CoreResult<Option<RuntimeRequest>> {
        let Some(answers) = &message.answers else {
            return Ok(None);
        };
        if self.thread.role.is_some() {
            return Ok(None);
        }
        let requests = self.core.with_store(|s| s.requests(&self.thread.id))?;
        // What a reviewer held back waits for a press, and holds nothing up.
        let mut open = requests
            .into_iter()
            .filter(|r| r.status == RequestStatus::Open && !r.is_held());
        let only = open.next().filter(|_| open.next().is_none());
        let waits = |r: &RuntimeRequest| self.requests.contains_key(&r.id) || r.is_ask_person();
        Ok(only.filter(|only| only.id == *answers && waits(only)))
    }

    fn answer_with(&mut self, asked: RuntimeRequest, message: Outgoing) -> CoreResult<Response> {
        let mut message = message;
        // An answer is words. Its files go into the turn before it, or after
        // the turn where the agent takes nothing meanwhile.
        let files = std::mem::take(&mut message.attachments);
        if !files.is_empty() {
            let files = Outgoing::beside_an_answer(files);
            if self.steer(files.clone(), false).is_err() {
                self.enqueue(files)?;
            }
        }
        let answers = asked.questions().into_iter();
        let answers = answers.map(|question| loft_protocol::QuestionAnswer {
            id: question.id,
            answers: vec![message.text.trim().to_owned()],
        });
        let reply = loft_protocol::RequestReply {
            answers: answers.collect(),
            message: None,
        };
        let yes = DecisionKind::AllowOnce;
        match self.respond(asked.id, yes, Some(reply), None, false) {
            // The agent is gone: it is a message like any other.
            Err(err) => {
                tracing::debug!(?err, "a message didn't answer the question");
                self.person_goes_on();
                self.enqueue(message)
            }
            told => told,
        }
    }

    /// A message from the app or another agent. It never goes into a turn
    /// that runs, and never past what the person left waiting.
    fn deliver(
        &mut self,
        message: Outgoing,
        room: Room,
        step: Option<StepDone>,
    ) -> CoreResult<Response> {
        let waits = |waits: bool| {
            Ok(Response::Json {
                value: serde_json::json!({ "waits": waits }),
            })
        };
        if self.is_too_much(message.most.as_ref()) {
            return Err(too_much());
        }
        // How the last turn ended says what comes now.
        self.write_end()?;
        let core = self.core.clone();
        // What the person stopped goes on when they write.
        let is_stopped = core.is_stopped_coordinator(&self.thread.id);
        // One would fail at the limit, or be sent before what was cut off.
        let rests = is_stopped || self.goes_on_first();
        if self.turn.is_none() && self.is_clear() && !rests && !self.is_between() {
            let with = With {
                step,
                ..With::default()
            };
            self.send(message, with)?;
            return waits(false);
        }
        let has_room = |most| {
            let is_its = |m: &&QueuedMessage| is_same_sender(&m.from, &message.from);
            let its = self.queue.iter().filter(is_its);
            its.count() < most
        };
        if !matches!(room, Room::Queue(most) if has_room(most)) {
            return Err(ErrorBody::new(ErrorCode::Conflict, LINE_FULL));
        }
        let message = self.queued(message);
        self.queue.push(message);
        if let Err(err) = self.core.commit_step(vec![self.queue_now()], step) {
            self.queue.pop();
            return Err(err);
        }
        // What agents wrote waited for a turn that ended badly: this one
        // starts it again. (What the person wrote waits for the person.)
        let line = &self.queue;
        if self.turn.is_none() && !rests && !core.has_persons(&self.thread.id, line)? {
            self.send_next_queued();
            return waits(!self.is_clear());
        }
        waits(true)
    }

    /// The person's words, too late for what they were about: in line in any
    /// case, written down in one stroke with the `step`. Where they stopped or
    /// put this away since, they are one more message of theirs, which waits
    /// for them as those do.
    fn put_in_line(
        &mut self,
        message: Outgoing,
        words: String,
        step: StepDone,
    ) -> CoreResult<Response> {
        // How the last turn ended says whether they stopped it.
        self.write_end()?;
        let waits = self.core.waits_for_person(&self.thread)?;
        let message = if waits && loft_protocol::can_be_answer(&words) {
            Outgoing::typed(words, Vec::new())
        } else {
            message
        };
        let mut message = self.queued(message);
        if waits && let Some(at) = self.core.stopped_at(&self.thread.id)? {
            // Like what they said before they stopped it.
            message.queued_at_ms = message.queued_at_ms.min(at);
        }
        self.queue.push(message);
        let line = vec![self.queue_now()];
        if let Err(err) = self.core.commit_step(line, Some(step)) {
            self.queue.pop();
            return Err(err);
        }
        // Behind what else the person wrote it waits for them.
        if waits {
            self.core.line_stopped(&self.thread.id);
        } else if self.turn.is_none() && self.queue.iter().all(|m| m.from.is_some()) {
            self.core.begin_soon(&self.thread.id);
        }
        Ok(Response::Ok)
    }

    /// (The person's own words stay in the chat that they wrote them in.)
    fn take_over(&mut self, from: loft_protocol::ThreadId) -> CoreResult<Response> {
        // How the last turn ended says what comes now.
        self.write_end()?;
        let line = self.core.with_store(|s| s.queue(&from))?;
        let (stays, comes): (Vec<_>, Vec<_>) = line.into_iter().partition(|m| m.is_persons());
        let is_known = self.thread.parent.as_ref().is_some_and(|p| p.took_over);
        if comes.is_empty() && is_known {
            return Ok(Response::Ok);
        }
        let mut thread = self.thread.clone();
        if let Some(parent) = thread.parent.as_mut().filter(|p| p.thread_id == from) {
            parent.took_over = true;
        } else {
            return Err(internal("it isn't that one's fork"));
        }
        let mut events = vec![Event::ThreadUpdated {
            thread: thread.clone(),
        }];
        let had = self.queue.len();
        if !comes.is_empty() {
            self.queue.extend(comes.into_iter().map(|mut message| {
                message.is_held = message
                    .most
                    .as_ref()
                    .is_some_and(|by| has_more(&thread, by));
                message
            }));
            events.push(self.queue_now());
            events.push(Event::QueueUpdated {
                thread_id: from,
                queue: stays,
            });
        }
        if let Err(err) = self.core.commit(events) {
            self.queue.truncate(had);
            return Err(err);
        }
        self.thread = thread;
        // (A turn that runs says at its end what comes next.)
        if self.turn.is_none()
            && !self.is_clear()
            && self.queue.iter().all(|m| m.from.is_some())
            && self.core.ended_well(&self.thread.id)
        {
            self.core.begin_soon(&self.thread.id);
        }
        Ok(Response::Ok)
    }

    /// Whether this thread may do more than who wrote.
    fn is_too_much(&self, most: Option<&Writer>) -> bool {
        most.is_some_and(|by| has_more(&self.thread, by))
    }

    /// No turn runs, but none may begin: the agent has to start again first,
    /// or it isn't known yet which one goes on.
    fn is_between(&self) -> bool {
        self.turn.is_none() && (self.waits_for.is_some() || self.is_changing())
    }

    /// A queued message, now: into the running turn if there is one (it
    /// stays queued if the agent can't take it), else as the next turn.
    fn send_queued(&mut self, id: u64) -> CoreResult<Response> {
        let Some(index) = self.queue.iter().position(|m| m.id == id) else {
            return Err(ErrorBody::new(
                ErrorCode::NotFound,
                "that message is no longer queued",
            ));
        };
        // The person sends it, whatever this thread may do.
        self.send_from_queue(index, true)
    }

    /// Off the queue and to the agent, in one stroke: stopped in between,
    /// the message is in one place, not in both or none. `lifts`: the person
    /// sends it, whatever this thread may do.
    fn send_from_queue(&mut self, index: usize, lifts: bool) -> CoreResult<Response> {
        let message = self.queue.remove(index);
        let mut goes = Outgoing::from(message.clone());
        if lifts {
            goes.lifted = goes.most.take();
        }
        let sent = if self.turn.is_some() {
            self.steer(goes, true)
        } else {
            let with = With {
                left_queue: true,
                written_at_ms: Some(message.queued_at_ms),
                goes_on: goes.most.is_some(),
                ..With::default()
            };
            self.send(goes, with)
        };
        if sent.is_err() {
            self.queue.insert(index, message);
        }
        sent
    }

    /// The first that may go. One that an agent wrote before the person gave
    /// this thread more than that agent has waits for the person, as do all
    /// that agents wrote to a coordinator the person stopped.
    fn send_first_queued(&mut self) -> CoreResult<Response> {
        self.write_end()?;
        if self.core.is_put_away(&self.thread) {
            // What is in line stays there.
            return Ok(Response::Ok);
        }
        if self.is_between() {
            // Then it does, by itself.
            self.send_next = true;
            self.hold_queue();
            return Ok(Response::Ok);
        }
        if self.goes_on_first() {
            // After the turn that does.
            return Ok(Response::Ok);
        }
        if let Some(sent) = self.send_the_persons_first() {
            return sent;
        }
        let is_stopped = self.core.is_stopped_coordinator(&self.thread.id);
        let is_persons = |m: &QueuedMessage| {
            matches!(
                m.from,
                None | Some(
                    MessageFrom::Answer { .. } | MessageFrom::Allowed | MessageFrom::Change
                )
            )
        };
        let may_go = |m: &QueuedMessage| {
            !self.is_too_much(m.most.as_ref()) && (!is_stopped || is_persons(m))
        };
        match self.queue.iter().position(may_go) {
            Some(first) => self.send_with_the_next(first, false),
            None => Ok(Response::Ok),
        }
    }

    /// What agents wrote waits while something that was cut off goes on first.
    /// If that doesn't go on after all, and without a turn that it could follow,
    /// it goes: the person said so, or the going on waits for them. Never past
    /// what the person has in line, which waits for them.
    fn free_the_line(&mut self) {
        if self.goes_on_first() {
            self.line_waits
                .set(self.queue.iter().any(|m| !m.is_persons()));
        } else if self.turn.is_some() {
            // Its end says what comes next.
            self.line_waits.set(false);
        } else if self.line_waits.is()
            && !self.thread.is_resolved()
            && self.queue.iter().all(|m| !m.is_persons())
        {
            self.line_waits.set(false);
            self.send_next |= self.queue.iter().any(|m| !m.is_held);
        }
    }

    /// A turn completed: the first message in line starts the next one.
    /// (After one that failed or was stopped the queue waits: the user
    /// sends the next when they have seen what happened.)
    fn send_next_queued(&mut self) {
        if self.turn.is_some() || self.queue.is_empty() {
            return;
        }
        if let Err(err) = self.send_first_queued() {
            tracing::warn!(thread = %self.thread.id, err = %err.message, "queued message not sent");
            // The person sends their own again.
            if self.turn.is_none() && self.queue.iter().all(|m| m.from.is_some()) {
                self.core.start_later(&self.thread.id);
            }
        }
    }

    // -- a project's chats --------------------------------------------------

    fn set_resolved(&mut self, to: bool) {
        if let Some(ThreadRole::Thread { resolved, .. }) = &mut self.thread.role {
            *resolved = to;
        }
        if !to {
            self.reported_done.set(false);
            self.rest_at = None;
            self.rest_armed_at = None;
            self.note_rest_deadline();
            self.thread.glance.resolved_by = None;
        }
    }

    fn is_resting(&self) -> bool {
        matches!(self.thread.status, ThreadStatus::Idle | ThreadStatus::Error)
    }

    /// What the thread is while a turn runs: a subagent from before may still
    /// wait for the person.
    fn at_work(&self) -> ThreadStatus {
        match self.requests.is_empty() {
            true => ThreadStatus::Running,
            false => ThreadStatus::WaitingApproval,
        }
    }

    /// What the thread is while no turn runs: failed, if its latest turn did
    /// and neither it nor another agent goes on without a word of the person's.
    fn at_rest(&self) -> ThreadStatus {
        match self.is_changing() {
            true => ThreadStatus::Idle,
            false => at_rest(&self.thread, self.has_failed.is()),
        }
    }

    /// Who goes on may have changed since the turn ended.
    fn say_if_failed(&mut self) {
        let (is, was) = (self.at_rest(), self.thread.status);
        if self.turn.is_some() || !self.is_resting() || is == was {
            return;
        }
        self.thread.status = is;
        if let Err(err) = self.save_quietly() {
            // As in the store, until it can be written.
            self.thread.status = was;
            self.write_end_later();
            tracing::warn!(thread = %self.thread.id, err = %err.message, "save whether a thread failed");
        }
    }

    pub(super) fn stay_at_limit(&mut self, stays: bool) {
        if let Some(limit) = &mut self.thread.limit {
            limit.resume &= !stays;
        }
    }

    /// Its program ends with it, and starts again with the next message.
    fn resolve(
        &mut self,
        resolved: bool,
        stop: bool,
        by_agent: bool,
        step: Option<StepDone>,
    ) -> CoreResult<Response> {
        if self.thread.number().is_none() {
            return Err(ErrorBody::new(
                ErrorCode::BadRequest,
                "only a project's threads are resolved",
            ));
        }
        let is_at_work = self.turn.is_some()
            || !self.thread.waiting_on.is_empty()
            // Its own word, given in the turn that just ended, counts.
            || (self.starts_again() && step.is_none())
            || self.is_changing();
        // What agents wrote to it and what waits for its next turn doesn't keep
        // the person from it.
        let waits = (self.queue.iter()).any(|m| by_agent || m.from.is_none());
        if resolved && !stop && (is_at_work || waits) {
            return Err(ErrorBody::new(
                ErrorCode::Conflict,
                "the thread is still at work: stop it first",
            ));
        }
        let by = by_agent.then_some(match step {
            // It said itself that it is done.
            Some(_) => ResolvedBy::Itself,
            None => ResolvedBy::Coordinator,
        });
        if resolved && self.turn.is_some() {
            self.resolves_after = true;
            self.thread.glance.resolved_by = by;
            self.interrupt()?;
        } else if resolved != self.thread.is_resolved() {
            let mut events = Vec::new();
            if resolved {
                self.take_back_yes()?;
                events = self.drop_held(None)?;
            }
            let before = self.thread.clone();
            let stops_work = resolved && self.works_on_alone();
            self.set_resolved(resolved);
            self.thread.glance.resolved_by = by.filter(|_| resolved);
            // Nor does it go on at the reset.
            self.stay_at_limit(resolved);
            if self.is_resting() {
                self.thread.status = self.at_rest();
            }
            self.thread.updated_at_ms = now_ms();
            events.push(Event::ThreadUpdated {
                thread: self.thread.clone(),
            });
            let saved = self.core.commit_step(events, step);
            if let Err(err) = saved {
                self.thread = before;
                return Err(err);
            }
            if stops_work {
                self.core.project_work_stopped(&self.thread);
            }
            if resolved {
                self.core.limit_changed(&self.thread.id, None);
                self.restart_session.set(true);
                if let Err(err) = self.nothing_goes_on() {
                    // It doesn't in a thread that is put away, whatever is written.
                    self.reset.clear();
                    self.look.choosing = None;
                    self.line_waits.set(false);
                    tracing::warn!(thread = %self.thread.id, err = %err.message, "forget a limit");
                }
            }
        } else {
            if !resolved && self.reported_done.is() {
                self.reported_done.set(false);
                self.rest_at = None;
                self.rest_armed_at = None;
                self.note_rest_deadline();
            }
            if step.is_some() {
                self.core.commit_step(Vec::new(), step)?;
            }
        }
        Ok(Response::Thread {
            thread: self.thread.clone(),
        })
    }

    fn interrupt(&mut self) -> CoreResult<Response> {
        self.take_back_yes()?;
        // The agent works by itself while its next message waits in line: the
        // message goes, and what ends the turn is the agent's end.
        if self.turn_started.is() && self.session.is_some() && self.held.is_some() {
            self.unread_at_stop = self.unread_messages();
            self.prompt.clear_start();
            // However that ends, which may be just now, the turn is stopped.
            self.stop.stop();
            self.write_stop();
            if let Some(said) = self.held.take() {
                self.waited(said, STOPPED_IN_LINE);
            }
        }
        if self.prompt.has_start() {
            // The prompt never reached the agent; just end the turn.
            self.stop_setup();
            if self.setup.take_asking() {
                let _ = self.resolve_request(Self::SETUP_REQUEST, Some(DecisionKind::DenyAndStop));
            }
            if self.files_asked.take().is_some() {
                let _ = self.resolve_request(Self::FILES_REQUEST, Some(DecisionKind::DenyAndStop));
            }
            return self
                .finish_turn(TurnStatus::Interrupted, None, None)
                .map(|_| Response::Ok);
        }
        if self.turn.is_some() && self.session.is_some() {
            if self.prompt.has_after_compact() && !self.stop.is_stopped() {
                self.stop.stop();
                self.write_stop();
            }
            if let Some(s) = &self.session {
                let _ = s.commands.send(SessionCommand::Interrupt);
            }
            self.stop.tell();
            return Ok(Response::Ok);
        }
        // One press for both.
        let starts_again = self.starts_again();
        if starts_again {
            // What it left running may never end by itself.
            self.restart_session.set(true);
        }
        if self.nothing_goes_on()? || starts_again {
            Ok(Response::Ok)
        } else {
            Err(ErrorBody::new(ErrorCode::Conflict, "no running turn"))
        }
    }

    /// The person stopped a turn whose message the agent hasn't got, and what
    /// the agent is at has to end first: an engine that ends before that
    /// doesn't go on with it ([`projects::was_stopped`]).
    fn write_stop(&mut self) {
        self.thread.stopped_at_ms = Some(now_ms());
        if let Err(err) = self.save_quietly() {
            // It is written with the thread's next change.
            tracing::warn!(thread = %self.thread.id, err = %err.message, "save when it was stopped");
        }
    }

    /// What the agent left at work ends, though no turn runs.
    fn stop_background(&mut self) {
        let harness = self.session_state.harness();
        let harness = harness.and_then(|id| self.core.harnesses.get(id.as_str()));
        let can_stop = harness.is_some_and(|h| h.capabilities().stops_background);
        if let Some(session) = self.session.as_ref().filter(|_| can_stop) {
            let _ = session.commands.send(SessionCommand::Interrupt);
            return;
        }
        self.restart_session.set(true);
        let notice = HarnessEvent::Notice {
            level: NoticeLevel::Info,
            text: format!(
                "Stopped in the background: {}",
                self.thread.waiting_on.join(", ")
            ),
        };
        self.on_harness_event(notice);
    }

    /// Whether no turn runs, only what the agent left at work.
    fn works_on_alone(&self) -> bool {
        self.turn.is_none()
            && !self.prompt.has_start()
            && self.session.is_some()
            && !self.thread.waiting_on.is_empty()
    }

    /// As after a turn that is stopped, nothing goes on alone, nor does
    /// another agent. Whether one was about to.
    fn nothing_goes_on(&mut self) -> CoreResult<bool> {
        let agent = self.thread.harness.clone();
        let was_changing = self.stop_changing();
        let was_given_back = self.thread.harness != agent;
        let was_choosing = self.is_choosing();
        if was_choosing && let Some(left) = &mut self.thread.left {
            let at = std::mem::take(&mut left.picked_at_ms);
            if let Err(err) = self.save_quietly() {
                // As below.
                if let Some(left) = &mut self.thread.left {
                    left.picked_at_ms = at;
                }
                return Err(err);
            }
        }
        self.look.choosing = None;
        // What agents wrote waits for the person now, or for the next that
        // comes, also in a thread that is put away and opened again.
        self.line_waits.set(false);
        let starts_again = self.starts_again();
        if starts_again {
            self.look_is_moot();
            self.send_next = false;
        }
        let was_waiting = self.reset.is_waiting();
        let was_to = was_changing || was_waiting || was_choosing || starts_again;
        if was_to {
            let before = (self.thread.limit, self.thread.stopped_at_ms);
            if was_waiting {
                self.thread.limit = None;
            }
            // Nor does it go on at a reset that is still to come. (An agent
            // that has the chat back waits for its own, as before.)
            let was_armed = !was_given_back && self.thread.limit.is_some_and(|limit| limit.resume);
            if was_armed && let Some(limit) = &mut self.thread.limit {
                limit.resume = false;
            }
            self.thread.stopped_at_ms = Some(now_ms());
            match self.save_quietly() {
                Ok(_) => {}
                Err(err) if was_waiting || was_armed => {
                    // It isn't stopped until that is written down.
                    (self.thread.limit, self.thread.stopped_at_ms) = before;
                    return Err(err);
                }
                Err(err) => {
                    // It is written with the thread's next change.
                    tracing::warn!(thread = %self.thread.id, err = %err.message, "save when it was stopped");
                }
            }
            if was_waiting {
                self.reset.clear();
                self.core.limit_changed(&self.thread.id, None);
            }
            if was_armed {
                self.core.limit_changed(&self.thread.id, self.thread.limit);
            }
            self.core.line_stopped(&self.thread.id);
        }
        Ok(was_to)
    }

    fn put_card(
        &mut self,
        id: ItemId,
        body: ItemBody,
        step: Option<StepDone>,
    ) -> CoreResult<Response> {
        let item = self.card_now(id, body)?;
        self.core
            .commit_step(vec![Event::ItemUpserted { item }], step)?;
        Ok(Response::Ok)
    }

    fn card_now(&mut self, id: ItemId, body: ItemBody) -> CoreResult<Item> {
        Ok(match self.load_item(&id)? {
            Some(there) => Item {
                body,
                updated_at_ms: now_ms(),
                ..there
            },
            None => Item {
                id,
                ..self.new_item(None, body, ItemStatus::Completed)?
            },
        })
    }

    fn unfold(&mut self, step: StepDone) -> CoreResult<Response> {
        let items = self.core.with_store(|s| s.items(&self.thread.id))?;
        let marked = loft_protocol::to_unfold(&items);
        let unmarked = marked.into_iter().filter_map(|id| {
            let mut item = items.iter().find(|item| item.id == *id)?.clone();
            if let ItemBody::UserMessage { from, .. } = &mut item.body {
                let folds_answer = false;
                *from = Some(MessageFrom::Updates { folds_answer });
            }
            item.updated_at_ms = now_ms();
            Some(Event::ItemUpserted { item })
        });
        self.core.commit_step(unmarked.collect(), Some(step))?;
        Ok(Response::Ok)
    }

    /// Several changes of one artifact in a turn are one card, where the first
    /// was.
    fn artifact_card(
        &mut self,
        mut card: aere_wire::ArtifactCard,
        of: Option<ItemId>,
    ) -> CoreResult<Response> {
        let status = match card.state.as_str() {
            "making" => ItemStatus::InProgress,
            "refused" => ItemStatus::Failed,
            _ => ItemStatus::Completed,
        };
        if let Some(id) = of {
            let item = match self.load_item(&id)? {
                Some(item) => Item {
                    status,
                    updated_at_ms: now_ms(),
                    ..item
                },
                None => {
                    let turn = self.turn.as_ref().map(|turn| turn.id.clone());
                    let nothing = ItemBody::Card {
                        card: serde_json::Value::Null,
                        words: String::new(),
                    };
                    Item {
                        id,
                        ..self.new_item(turn, nothing, status)?
                    }
                }
            };
            let body = projects::artifact_body(&item.id, card)?;
            let item = Item { body, ..item };
            self.core.commit(vec![Event::ItemUpserted { item }])?;
            return Ok(Response::Ok);
        }
        let turn = self.turn.as_ref().map(|turn| turn.id.clone());
        let is_known = card.artifact.is_some();
        // The turn's own are the newest.
        let earlier = self.core.with_store(|s| {
            s.find_item_newest_first(&self.thread.id, |item| {
                if !is_known || turn.is_none() || item.turn_id != turn {
                    return Some(None);
                }
                let there = projects::artifact_on(&item.body)?;
                // (And one try after the other that fails for the same reason is one, too.)
                let is_same = match card.state == "refused" {
                    true => there.state == "refused" && there.note == card.note,
                    false => there.state != "refused",
                };
                let is_its = there.artifact == card.artifact && is_same;
                is_its.then_some(Some((item, there)))
            })
        })?;
        let item = match earlier.flatten() {
            Some((item, there)) => {
                if there.state == "saved" {
                    card.state = there.state;
                }
                Item {
                    body: projects::artifact_body(&item.id, card)?,
                    updated_at_ms: now_ms(),
                    ..item
                }
            }
            None => {
                let nothing = ItemBody::Card {
                    card: serde_json::Value::Null,
                    words: String::new(),
                };
                let mut item = self.new_item(turn, nothing, status)?;
                item.body = projects::artifact_body(&item.id, card)?;
                item
            }
        };
        self.core.commit(vec![Event::ItemUpserted { item }])?;
        Ok(Response::Ok)
    }

    /// (`Conflict`: enough of them wait for the person's Start.)
    fn plan_card(&mut self, plan: &projects::Plan) -> CoreResult<Response> {
        let mut waiting = 0;
        self.core.with_store(|s| {
            s.find_item_newest_first(&self.thread.id, |item| match &item.body {
                // The person wrote since.
                ItemBody::UserMessage { from: None, .. } => Some(()),
                body => {
                    let waits =
                        |plan: projects::Plan| plan.steps.iter().any(|s| s.started.is_none());
                    waiting += usize::from(projects::plan_on(body).is_some_and(waits));
                    (waiting >= projects::MAX_PLANS).then_some(())
                }
            })
        })?;
        if waiting >= projects::MAX_PLANS {
            return Err(ErrorBody::new(ErrorCode::Conflict, "enough plans wait"));
        }
        self.new_card(|id| projects::plan_body(id, plan))
    }

    /// The item's id is the card's.
    fn new_card(
        &mut self,
        body: impl FnOnce(&ItemId) -> CoreResult<ItemBody>,
    ) -> CoreResult<Response> {
        let turn = self.turn.as_ref().map(|turn| turn.id.clone());
        let nothing = ItemBody::Card {
            card: serde_json::Value::Null,
            words: String::new(),
        };
        let mut item = self.new_item(turn, nothing, ItemStatus::Completed)?;
        item.body = body(&item.id)?;
        self.core.commit(vec![Event::ItemUpserted { item }])?;
        Ok(Response::Ok)
    }

    /// Without touching `updated_at_ms`: the lists keep their order. `with`:
    /// an item that is written down in the same stroke.
    fn set_glance(&mut self, glance: Glance, with: Option<Item>) -> CoreResult<Response> {
        let mut events: Vec<Event> = (with.into_iter())
            .map(|item| Event::ItemUpserted { item })
            .collect();
        if glance != self.thread.glance {
            let thread = Thread {
                glance: glance.clone(),
                ..self.thread.clone()
            };
            events.push(Event::ThreadUpdated { thread });
        }
        if !events.is_empty() {
            self.core.commit(events)?;
        }
        self.thread.glance = glance;
        Ok(Response::Ok)
    }

    fn has_reported(&mut self, text: &str, is_done: bool) -> CoreResult<Response> {
        let turn = self.turn.as_ref().map(|turn| turn.id.clone());
        let nothing = ItemBody::Card {
            card: serde_json::Value::Null,
            words: String::new(),
        };
        let mut item = self.new_item(turn, nothing, ItemStatus::Completed)?;
        item.body = projects::reported_back(&item.id, now_ms())?;
        let glance = Glance {
            reported: beginning(text),
            ..self.thread.glance.clone()
        };
        let saved = self.set_glance(glance, Some(item))?;
        if is_done && !self.reported_done.is() {
            self.reported_done.set(true);
            // Start a fresh 45s grace period once the thread becomes eligible.
            self.rest_at = None;
            self.rest_armed_at = None;
        }
        Ok(saved)
    }

    fn also_went(&mut self, to: &[u32]) -> CoreResult<Response> {
        let me = self.thread.number();
        let adds = |from: &mut Option<MessageFrom>| {
            let Some(MessageFrom::Forwarded { also_in, .. }) = from else {
                return false;
            };
            let before = also_in.len();
            also_in.extend(to.iter().filter(|number| Some(**number) != me));
            also_in.sort_unstable();
            also_in.dedup();
            also_in.len() != before
        };
        // One that waits in line is the newer one.
        let is_forwarded =
            |m: &&mut QueuedMessage| matches!(m.from, Some(MessageFrom::Forwarded { .. }));
        if let Some(waits) = self.queue.iter_mut().rev().find(is_forwarded) {
            if adds(&mut waits.from) {
                self.core.commit(vec![self.queue_now()])?;
            }
            return Ok(Response::Ok);
        }
        let is_it = |item: Item| match &item.body {
            ItemBody::UserMessage {
                from: Some(MessageFrom::Forwarded { .. }),
                ..
            } => Some(item),
            _ => None,
        };
        let thread = &self.thread.id;
        let found = (self.core).with_store(|s| s.find_item_with(thread, "forwarded", is_it))?;
        if let Some(mut item) = found
            && let ItemBody::UserMessage { from, .. } = &mut item.body
            && adds(from)
        {
            self.core.commit(vec![Event::ItemUpserted { item }])?;
        }
        Ok(Response::Ok)
    }

    /// What the agent said last is in the list of threads once its turn ends.
    fn heard(&mut self, item: &Item) {
        if self.thread.number().is_some()
            && item.parent_id.is_none()
            && let ItemBody::AssistantMessage { text } = &item.body
            && let Some(said) = beginning(text)
        {
            self.thread.glance.said = Some(said);
        }
    }

    /// A line that belongs to no turn, and so stays in view when the work of the one that runs is folded. Not a problem: that would count
    /// as this chat's own.
    fn say_of_message(&mut self, text: String, is_news: bool) -> CoreResult<Response> {
        let is_it =
            |item: Item| Some(matches!(item.body, ItemBody::Notice { text: t, .. } if t == text));
        let is_said =
            (self.core).with_store(|s| s.find_item_newest_first(&self.thread.id, is_it))?;
        if is_said == Some(true) {
            return Ok(Response::Ok);
        }
        let level = NoticeLevel::Info;
        let line = ItemBody::Notice { level, text };
        let item = self.new_item(None, line, ItemStatus::Completed)?;
        self.core.commit(vec![Event::ItemUpserted { item }])?;
        if is_news {
            self.core.mark_unseen(&self.thread.id)?;
        }
        Ok(Response::Ok)
    }

    /// Whether an agent that asks the person before it answers another project got something to answer. (Codex does; what comes as an
    /// answer to itself needs none.)
    fn may_ask_first(&self, from: &MessageFrom) -> bool {
        self.thread.harness.as_str() == HarnessId::CODEX
            && self.thread.role.is_some()
            && matches!(
                from,
                MessageFrom::OtherProject { answers: false, .. } | MessageFrom::OtherThread { .. }
            )
    }

    /// Once: how the person can let it.
    fn offer_answers(&mut self) {
        if self.core.offers_answers()
            && let Err(err) = self.say_of_message(OFFERS_ANSWERS.to_owned(), false)
        {
            tracing::warn!(thread = %self.thread.id, err = %err.message, "say how projects answer each other");
        }
    }

    /// The agent can't start: what others wrote from outside the project, in the turn that was to begin and in line, goes nowhere. Answers
    /// the chats that wrote it, which may write again. (One that waits for the person still does.) What the turn had stays in the chat as
    /// one that failed: nobody else is told of it. An agent that is there and only refused the turn's message still gets what is in line.
    fn drop_from_outside(&mut self, events: &mut Vec<Event>) -> Vec<loft_protocol::ThreadId> {
        let its = self.messages_of_turn().unwrap_or_else(|err| {
            tracing::warn!(thread = %self.thread.id, err = %err.message, "look who wrote to an agent that can't start");
            Vec::new()
        });
        let mut writers = Vec::new();
        for (mut item, message) in its {
            if let Some(writer) = from_outside(message.from.as_ref()) {
                writers.push(writer.clone());
                item.status = ItemStatus::Failed;
                item.updated_at_ms = now_ms();
                events.push(Event::ItemUpserted { item });
            }
        }
        let is_there = self.is_ready.is()
            && (self.session.as_ref()).is_some_and(|session| !session.commands.is_closed());
        let line = std::mem::take(&mut self.queue);
        let (gone, stays): (Vec<_>, Vec<_>) = line.into_iter().partition(|message| {
            !is_there
                && from_outside(message.from.as_ref()).is_some()
                && !self.is_too_much(message.most.as_ref())
        });
        self.queue = stays;
        self.goes_back |= !gone.is_empty();
        writers.extend(
            gone.iter()
                .filter_map(|m| from_outside(m.from.as_ref()).cloned()),
        );
        let mut seen = HashSet::new();
        writers.retain(|writer| seen.insert(writer.clone()));
        writers
    }

    /// The same without a turn: what waits in line was tried often enough.
    fn cant_start(&mut self) {
        if self.turn.is_some() || self.is_between() {
            return;
        }
        let line = self.queue.clone();
        let writers = self.drop_from_outside(&mut Vec::new());
        if !std::mem::take(&mut self.goes_back) {
            return;
        }
        if let Err(err) = self.core.commit(vec![self.queue_now()]) {
            tracing::warn!(thread = %self.thread.id, err = %err.message, "drop what an agent that can't start was written");
            self.queue = line;
            return;
        }
        self.core.say_it_cant_start(&self.thread.id, writers);
    }

    /// What a tool does may be there before the step that says so.
    fn write_down_that_it_acts(&mut self) -> CoreResult<Response> {
        if let Some(turn) = self.turn.as_ref().filter(|turn| !turn.acted) {
            let turn = Turn {
                acted: true,
                ..turn.clone()
            };
            self.core
                .commit(vec![Event::TurnUpdated { turn: turn.clone() }])?;
            self.turn = Some(turn);
        }
        Ok(Response::Ok)
    }

    /// Nothing of a deleted thread stays on them.
    fn clear_cards(&mut self, ids: &[ItemId]) -> CoreResult<()> {
        let mut events = Vec::new();
        for id in ids {
            if let Some(mut item) = self.load_item(id)?
                && matches!(item.body, ItemBody::Card { .. })
            {
                item.body = ItemBody::Card {
                    card: serde_json::Value::Null,
                    words: String::new(),
                };
                item.updated_at_ms = now_ms();
                events.push(Event::ItemUpserted { item });
            }
        }
        self.core.commit(events).map(|_| ())
    }

    fn ask_person(&mut self, question: loft_protocol::Question) -> CoreResult<Response> {
        if self.asked_with_tools()?.len() >= aere_tools::limits::QUESTIONS {
            return Err(ErrorBody::new(
                ErrorCode::Conflict,
                "enough questions wait for the person",
            ));
        }
        let request = RuntimeRequest {
            id: RequestId::new(),
            thread_id: self.thread.id.clone(),
            turn_id: self.turn_id(),
            item_id: None,
            kind: RequestKind::Question,
            title: format!("Question: {}", question.question),
            detail: projects::ask_person_detail(&question),
            options: vec![DecisionKind::AllowOnce, DecisionKind::Deny],
            status: RequestStatus::Open,
            decision: None,
            opened_at_ms: now_ms(),
            reply: None,
        };
        self.core.commit(vec![Event::RequestOpened { request }])?;
        Ok(Response::Ok)
    }

    /// What waits for the person without holding up the agent's turn.
    fn asked_with_tools(&self) -> CoreResult<Vec<RuntimeRequest>> {
        let mut requests = self.core.with_store(|s| s.requests(&self.thread.id))?;
        requests.retain(|r| {
            r.status == RequestStatus::Open && (projects::is_ask_person(r) || r.is_change())
        });
        Ok(requests)
    }

    fn ask_change(&mut self, title: String, detail: serde_json::Value) -> CoreResult<Response> {
        let refused = |why: &str| ErrorBody::new(ErrorCode::Conflict, why);
        let waiting = self.asked_with_tools()?;
        if waiting.iter().any(|r| r.is_change() && r.detail == detail) {
            return Err(refused("That already waits for the person."));
        }
        if waiting.len() >= aere_tools::limits::QUESTIONS {
            return Err(refused("3 questions already wait for the person."));
        }
        let request = RuntimeRequest {
            id: RequestId::new(),
            thread_id: self.thread.id.clone(),
            turn_id: self.turn_id(),
            item_id: None,
            kind: RequestKind::Question,
            title,
            detail,
            options: vec![DecisionKind::AllowOnce, DecisionKind::Deny],
            status: RequestStatus::Open,
            decision: None,
            opened_at_ms: now_ms(),
            reply: None,
        };
        self.core.commit(vec![Event::RequestOpened { request }])?;
        Ok(Response::Ok)
    }

    /// The change it asked for, if `id` is that and waits.
    fn asked_change(&self, id: &RequestId) -> CoreResult<Option<RuntimeRequest>> {
        Ok(self.open_request(id)?.filter(RuntimeRequest::is_change))
    }

    /// Only a no comes this way: [`Core::allow_change`] says yes.
    fn answer_change(
        &mut self,
        mut request: RuntimeRequest,
        decision: DecisionKind,
        step: Option<StepDone>,
    ) -> CoreResult<Response> {
        if !matches!(decision, DecisionKind::Deny | DecisionKind::DenyAndStop) {
            return Err(ErrorBody::new(
                ErrorCode::BadRequest,
                "a yes to this is given on its own card",
            ));
        }
        let text = format!(
            "The person said no to \u{201c}{}\u{201d} Nothing was changed.",
            request.title
        );
        request.status = RequestStatus::Resolved;
        request.decision = Some(decision);
        self.answer_goes_out(request, Outgoing::about_change(text), step)
    }

    fn take_change(
        &mut self,
        request: &RequestId,
        id: ItemId,
        card: ItemBody,
    ) -> CoreResult<Response> {
        let mut request = self
            .asked_change(request)?
            .ok_or_else(|| ErrorBody::new(ErrorCode::NotFound, "request is not open"))?;
        request.status = RequestStatus::Resolved;
        request.decision = Some(DecisionKind::AllowOnce);
        let item = self.card_now(id, card)?;
        self.person_goes_on();
        self.core.commit(vec![
            Event::RequestUpdated { request },
            Event::ItemUpserted { item },
        ])?;
        Ok(Response::Ok)
    }

    fn change_done(
        &mut self,
        id: ItemId,
        card: ItemBody,
        text: String,
        starts_anew: bool,
        was_allowed: bool,
    ) -> CoreResult<Response> {
        let item = self.card_now(id, card)?;
        let mut events = vec![Event::ItemUpserted { item }];
        // A thread that is done isn't begun again for what nobody waits for.
        let is_told = was_allowed || !self.thread.is_resolved();
        if is_told {
            let message = self.queued(Outgoing::about_change(text));
            self.queue.push(message);
            events.push(self.queue_now());
        }
        if let Err(err) = self.core.commit(events) {
            if is_told {
                self.queue.pop();
            }
            return Err(err);
        }
        self.rests_soon |= starts_anew && self.session.is_some();
        // Behind what the person wrote it waits for them.
        if is_told
            && self.turn.is_none()
            && self.queue.iter().all(|m| m.from.is_some())
            && (was_allowed || !self.core.is_stopped(&self.thread.id))
        {
            self.core.begin_soon(&self.thread.id);
        }
        Ok(Response::Ok)
    }

    /// What the agent asked with `ask_person`, if `id` is that and waits.
    fn asked_person(&self, id: &RequestId) -> CoreResult<Option<RuntimeRequest>> {
        Ok(self.open_request(id)?.filter(projects::is_ask_person))
    }

    /// The answer goes to the agent as its next message, written down in
    /// the same stroke.
    fn answer_person_asked(
        &mut self,
        mut request: RuntimeRequest,
        decision: DecisionKind,
        answer: Option<loft_protocol::RequestReply>,
        step: Option<StepDone>,
    ) -> CoreResult<Response> {
        if let Some(message) = request.asked_in().map(str::to_owned) {
            return self.answer_in_passing(request, &message, decision, answer, step);
        }
        let text = projects::ask_person_answered(&request, decision, answer.as_ref());
        request.status = RequestStatus::Resolved;
        request.decision = Some(decision);
        request.reply = answer;
        let message = Outgoing {
            text,
            attachments: Vec::new(),
            from: Some(MessageFrom::answer()),
            most: None,
            lifted: None,
            answers: None,
            is_typed: false,
            with_others: Vec::new(),
        };
        self.answer_goes_out(request, message, step)
    }

    /// The answered `request`, and the message that tells the agent.
    fn answer_goes_out(
        &mut self,
        request: RuntimeRequest,
        message: Outgoing,
        step: Option<StepDone>,
    ) -> CoreResult<Response> {
        self.person_goes_on();
        let answered = Event::RequestUpdated { request };
        // What other agents wrote waits behind it.
        if self.turn.is_none() && self.queue.iter().all(|m| m.from.is_some()) {
            let with = With {
                step: step.clone(),
                also: vec![answered.clone()],
                ..With::default()
            };
            match self.send(message.clone(), with) {
                Err(_) if self.turn.is_none() => {}
                sent => return sent,
            }
        }
        // It waits for the turn that runs, or for an agent that can't start
        // now.
        let message = self.queued(message);
        self.queue.push(message);
        let written = self
            .core
            .commit_step(vec![answered, self.queue_now()], step);
        if let Err(err) = written {
            self.queue.pop();
            return Err(err);
        }
        // Behind what the person wrote it waits for them.
        if self.turn.is_none() && self.queue.iter().all(|m| m.from.is_some()) {
            self.core.start_later(&self.thread.id);
        }
        Ok(Response::Ok)
    }

    // -- usage limits -------------------------------------------------------

    fn resume_at_reset(&mut self, on: bool) -> CoreResult<Response> {
        let Some(limit) = self.thread.limit.as_mut() else {
            return Err(ErrorBody::new(
                ErrorCode::Conflict,
                "this thread isn't stopped by a usage limit",
            ));
        };
        if on && limit.resets_at_ms.is_none() {
            return Err(ErrorBody::new(
                ErrorCode::Conflict,
                "the agent didn't say when the limit resets",
            ));
        }
        if limit.resume != on {
            limit.resume = on;
            let limit = *limit;
            // Not activity: keep `updated_at_ms` (sidebar order).
            if let Err(err) = self.core.commit(vec![Event::ThreadUpdated {
                thread: self.thread.clone(),
            }]) {
                self.thread.limit = Some(LimitStop {
                    resume: !on,
                    ..limit
                });
                return Err(err);
            }
            self.core.limit_changed(&self.thread.id, Some(limit));
        }
        self.reset.set_waiting(self.reset.is_waiting() && on);
        Ok(Response::Ok)
    }

    /// The limit reset and the thread was to carry on: do, unless the user
    /// got there first (a turn since clears the limit).
    fn on_limit_reset(&mut self, at: i64) {
        let limit = self.thread.limit.filter(|l| l.resume);
        // (In an archived project it is told again once that is back.)
        let is_put_away = self.thread.is_resolved() || self.core.is_put_away(&self.thread);
        if limit.and_then(|l| l.resets_at_ms) != Some(at) || is_put_away {
            return;
        }
        if self.waits_for.is_some() {
            self.reset.set_waiting(true);
            return;
        }
        if self.turn.is_none() && !self.go_on_after_reset() {
            let wait = self.reset_wait();
            self.tell_later(wait, ThreadCmd::LimitReset { at });
        }
    }

    /// Later and later: from a minute to an hour.
    fn reset_wait(&mut self) -> std::time::Duration {
        let wait = self.core.soon() * (30 << self.limit_tries.min(6));
        self.limit_tries += 1;
        wait
    }

    /// Whether it does. It may have waited until the agent had started again,
    /// even past a turn in which that only said what came of its work.
    fn go_on_after_reset(&mut self) -> bool {
        self.reset.clear();
        self.resumed.set(true);
        if let Err(err) = self.send_go_on(Vec::new()) {
            self.resumed.set(false);
            tracing::warn!(thread = %self.thread.id, err = %err.message, "resume after limit reset");
            return false;
        }
        true
    }

    /// Go on with the turn that was cut off. What an agent wrote stays that
    /// agent's: if the thread may do more by now, the person says so.
    fn send_go_on(&mut self, attachments: Vec<AttachmentRef>) -> CoreResult<()> {
        let turns = self.core.with_store(|s| s.turns(&self.thread.id))?;
        // What it goes on with was folded, or not.
        let folds_answer = self.thread.is_coordinator()
            && loft_protocol::Folding::after(&self.core.with_store(|s| s.items(&self.thread.id))?);
        let is_in_project = self.thread.role.is_some();
        let message = Outgoing {
            // In a project the person's word allows more than going on.
            from: is_in_project.then_some(MessageFrom::Updates { folds_answer }),
            most: turns.into_iter().next_back().and_then(|turn| turn.most),
            ..Outgoing::typed(CARRY_ON.to_owned(), attachments)
        };
        // An agent before this one may have left it in line.
        let is_same = |m: &QueuedMessage| {
            m.most.is_some() && m.from == message.from && m.text == message.text
        };
        let in_line = self.queue.iter().position(is_same);
        let (before, line) = (self.thread.clone(), self.queue.clone());
        if let Some(at) = in_line {
            self.queue.remove(at);
        }
        if !self.is_too_much(message.most.as_ref()) {
            let with = With {
                left_queue: in_line.is_some(),
                goes_on: true,
                ..With::default()
            };
            return match self.send(message, with) {
                Ok(_) => Ok(()),
                Err(err) => {
                    self.queue = line;
                    Err(err)
                }
            };
        }
        let message = self.queued(message);
        self.queue.insert(0, message);
        self.thread.limit = None;
        self.thread.left = None;
        let thread = self.thread.clone();
        let events = vec![self.queue_now(), Event::ThreadUpdated { thread }];
        if let Err(err) = self.core.commit(events) {
            (self.queue, self.thread) = (line, before);
            return Err(err);
        }
        if before.limit.is_some() {
            self.core.limit_changed(&self.thread.id, None);
            self.limit_tries = 0;
        }
        self.queue[0].is_held = true;
        self.resumed.set(false);
        self.carries_on.set(false);
        // What else is in line needn't wait for this one.
        self.look_is_moot();
        self.look.choosing = None;
        Ok(())
    }

    fn session_matches_harness(&self) -> bool {
        self.session.is_some() && self.session_state.harness() == Some(&self.thread.harness)
    }

    /// Switch the thread's active harness. Allowed before the first message
    /// and between turns on a started thread; context is handed off once the
    /// next message runs on the new harness, in `mode`. What `also` changes in
    /// the thread is written down in the same stroke.
    fn set_harness(
        &mut self,
        harness: HarnessId,
        model: Option<String>,
        effort: Option<String>,
        mode: Picked,
        also: impl FnOnce(&mut Self),
    ) -> CoreResult<Response> {
        if self.core.harness(&harness).is_none() {
            return Err(ErrorBody::new(
                ErrorCode::BadRequest,
                format!("unknown harness `{harness}`"),
            ));
        }
        if self.turn.is_some() || self.prompt.has_start() {
            return Err(ErrorBody::new(
                ErrorCode::Conflict,
                "Wait for the current turn to finish before switching agents.",
            ));
        }
        let waits = !self.thread.waiting_on.is_empty() || self.starts_again();
        if waits && harness != self.thread.harness {
            return Err(ErrorBody::new(
                ErrorCode::Conflict,
                "Wait for background work to finish before switching agents.",
            ));
        }
        if harness == self.thread.harness {
            let mut changed = false;
            // (A coordinator's is the project's.)
            if model.is_some() && self.thread.number().is_some() && !self.thread.own_model {
                self.thread.own_model = true;
                changed = true;
            }
            if model.is_some() && self.thread.model != model {
                self.session_model = None;
                self.thread.model = model;
                changed = true;
            }
            if let Some(explicit_effort) = effort {
                // Mark ownership even when the explicit value already equals the
                // inherited one so later launches never overwrite it as inherited.
                if self.thread.effort_inherited {
                    self.thread.effort_inherited = false;
                    changed = true;
                }
                if self.thread.effort.as_deref() != Some(explicit_effort.as_str()) {
                    self.thread.effort = Some(explicit_effort);
                    changed = true;
                }
            }
            if changed {
                self.save_thread()?;
            }
            return Ok(Response::Thread {
                thread: self.thread.clone(),
            });
        }

        let turns = self.core.with_store(|s| s.turns(&self.thread.id))?;
        let started = !turns.is_empty();
        let before = self.thread.clone();
        let old_harness = self.thread.harness.clone();
        self.take_back_yes()?;
        let mut events = self.drop_held(None)?;

        if started {
            // Stamp legacy turns that predate `Turn::harness` so handoff
            // attribution and deltas stay exact.
            let mut max_terminal = 0u32;
            // Its turn is there, but it couldn't be sent anything.
            let heard_nothing =
                (self.thread.left.as_ref()).is_some_and(|l| l.stage == LeftStage::NeedsMode);
            for mut t in turns {
                if t.harness.is_none() {
                    t.harness = Some(old_harness.clone());
                    if t.status.is_terminal() {
                        max_terminal = max_terminal.max(t.ordinal);
                    }
                    events.push(Event::TurnUpdated { turn: t });
                } else if t.harness.as_ref() == Some(&old_harness) && t.status.is_terminal() {
                    max_terminal = max_terminal.max(t.ordinal);
                }
            }
            let entry = self
                .thread
                .harness_sessions
                .entry(old_harness.as_str().to_owned())
                .or_default();
            if self.thread.native_session_id.is_some() {
                entry.native_session_id = self.thread.native_session_id.clone();
            }
            if entry.last_seen_ordinal == 0 && max_terminal > 0 && !heard_nothing {
                entry.last_seen_ordinal = max_terminal;
            }
            entry.model = self.thread.model.clone();
            entry.own_model = self.thread.own_model;
            entry.effort = self.thread.effort.clone();
            entry.effort_inherited = self.thread.effort_inherited;
            // The mode is the thread's: it may be taken back while another
            // agent runs.
            entry.left_mode |= self.thread.permission_mode.is_some();
        }

        let (default_model, _, default_effort) = self.core.defaults_for(&self.thread, &harness);
        let saved = self.thread.harness_sessions.get(harness.as_str()).cloned();
        // (A coordinator's is the project's.)
        let was_own = saved.as_ref().is_some_and(|s| s.own_model);
        let own_model = self.thread.number().is_some() && (model.is_some() || was_own);
        self.thread.own_model = own_model;
        let had_model = saved.as_ref().and_then(|s| s.model.clone());
        // In a project it is what the project has now, not what it had then.
        let had_model = had_model.filter(|_| own_model || self.thread.role.is_none());

        self.thread.harness = harness;
        self.thread.native_session_id = saved.as_ref().and_then(|s| s.native_session_id.clone());
        self.thread.model = model.or(had_model).or(default_model);
        let saved_effort = saved.as_ref().and_then(|s| s.effort.clone());
        let saved_inherited = saved.as_ref().is_some_and(|s| s.effort_inherited);
        if effort.is_some() {
            self.thread.effort = effort;
            self.thread.effort_inherited = false;
        } else if let Some(prev) = saved_effort.filter(|_| !saved_inherited) {
            // Preserve explicit and legacy (absent `effort_inherited`) saved efforts.
            self.thread.effort = Some(prev);
            self.thread.effort_inherited = false;
        } else {
            self.thread.effort = default_effort;
            self.thread.effort_inherited = true;
        }
        self.set_picked(mode);
        self.thread.slash_commands.clear();
        self.thread.command_info.clear();
        // Offered, and allowed, for the agent before.
        self.thread.low = None;
        self.thread.ran_low = false;
        let was_stopped = self.thread.limit.take().is_some();
        also(self);
        self.thread.updated_at_ms = now_ms();
        events.push(Event::ThreadUpdated {
            thread: self.thread.clone(),
        });
        if let Err(err) = self.core.commit(events) {
            self.thread = before;
            return Err(err);
        }
        // It isn't the new one's reset.
        self.reset.clear();
        self.look_is_moot();
        // The one the thread leaves is done here: nothing it still does or
        // says may count as the new one's.
        self.restart_session |= self.session.is_some() && !self.session_matches_harness();
        if self.session_state.harness() != Some(&self.thread.harness) {
            self.session_model = None;
        }
        self.core.sites_new_agent(&self.thread.id);
        if let Err(err) = self.is_on_machines() {
            tracing::warn!(err = %err.message, "show what a chat works on");
        }
        let limit = self.thread.limit;
        if was_stopped || limit.is_some() {
            self.core.limit_changed(&self.thread.id, limit);
        }
        self.holds_others();
        self.tell_out_of_reach(&before);
        Ok(Response::Thread {
            thread: self.thread.clone(),
        })
    }

    /// A project's new coordinator may be allowed less than the one `before`,
    /// and can't write to threads that may do more than it. The project would
    /// stand still, and only the person can change that.
    fn tell_out_of_reach(&mut self, before: &Thread) {
        if !self.thread.is_coordinator() {
            return;
        }
        let threads = self.core.with_store(|s| s.threads_of(&before.project_id));
        let mut lost: Vec<_> = threads
            .unwrap_or_default()
            .iter()
            .filter(|t| !t.is_resolved() && t.status != ThreadStatus::Archived)
            .filter(|t| has_more(t, &writer(&self.thread)) && !has_more(t, &writer(before)))
            .filter_map(Thread::number)
            .collect();
        if lost.is_empty() {
            return;
        }
        lost.sort_unstable();
        let more = lost.len().saturating_sub(NAMED_THREADS);
        lost.truncate(NAMED_THREADS);
        let mut lost: Vec<_> = lost.iter().map(|number| format!("t{number}")).collect();
        lost.extend((more > 0).then(|| format!("{more} more")));
        let text = format!(
            "{} can't write to {}: more is allowed there than here. Allow as much here, or write there yourself.",
            harness_display(&self.thread.harness),
            lost.join(", ")
        );
        let level = loft_protocol::NoticeLevel::Warning;
        let told = self
            .new_item(
                None,
                ItemBody::Notice { level, text },
                ItemStatus::Completed,
            )
            .and_then(|item| self.core.commit(vec![Event::ItemUpserted { item }]));
        if let Err(err) = told {
            tracing::warn!(thread = %self.thread.id, err = %err.message, "say which threads are out of reach");
        }
    }

    /// Decide whether sending `text` on the thread's current harness needs a
    /// cross-harness context handoff, or the same because it lost its
    /// conversation, and build the budgeted payload.
    fn plan_cross_harness_handoff(
        &self,
        text: &str,
        attachments: &[AttachmentRef],
    ) -> CoreResult<Option<PlannedHandoff>> {
        // Slash commands (e.g. `/compact`, `/status`, `/clear`) must reach
        // the harness bare; inline context waits for the next normal message.
        if is_slash_command(text) {
            return Ok(None);
        }
        let (turns, items) = self
            .core
            .with_store(|s| Ok((s.turns(&self.thread.id)?, s.items(&self.thread.id)?)))?;
        if turns.is_empty() {
            return Ok(None);
        }

        // Latest completed `/clear` turn resets the conversation boundary.
        let clear_turn_ids: HashSet<&TurnId> = items
            .iter()
            .filter_map(|i| match (&i.turn_id, &i.body) {
                (Some(tid), ItemBody::UserMessage { text, from, .. })
                    if from.is_none() && text.split_whitespace().next() == Some("/clear") =>
                {
                    Some(tid)
                }
                _ => None,
            })
            .collect();
        let clear_boundary = turns
            .iter()
            .filter(|t| t.status == TurnStatus::Completed && clear_turn_ids.contains(&t.id))
            .map(|t| t.ordinal)
            .max()
            .unwrap_or(0);

        let target = &self.thread.harness;
        let saved = self.thread.harness_sessions.get(target.as_str());
        let saved_native = saved
            .and_then(|s| s.native_session_id.as_ref())
            .or(self.thread.native_session_id.as_ref());
        let saved_seen = saved.map(|s| s.last_seen_ordinal).unwrap_or(0);

        // If `/clear` ran after the target harness last saw this thread, its
        // saved native session still holds pre-clear history: start fresh.
        let reset_native_session = saved_native.is_some() && clear_boundary > saved_seen;
        let is_lost = saved.is_some_and(|s| s.is_lost);
        let can_resume_target =
            !is_lost && !reset_native_session && saved_native.is_some() && saved_seen > 0;
        let since_ordinal = if can_resume_target {
            saved_seen.max(clear_boundary)
        } else {
            clear_boundary
        };

        let source_turns: Vec<&Turn> = turns
            .iter()
            .filter(|t| {
                t.ordinal > since_ordinal
                    && t.status.is_terminal()
                    // What waits in line isn't told by the way.
                    && !projects::is_back_in_line(t)
                    && !clear_turn_ids.contains(&t.id)
            })
            .collect();

        // (What it heard of before it lost it is no other agent's news.)
        let is_news =
            |t: &&&Turn| t.harness.as_ref() != Some(target) && (!is_lost || t.ordinal > saved_seen);
        let from_turn = source_turns.iter().rev().find(is_news).copied();
        if from_turn.is_none() && !(is_lost && !source_turns.is_empty()) {
            return Ok(None);
        }

        let strategy = if can_resume_target {
            HandoffStrategy::Delta
        } else {
            HandoffStrategy::Full
        };
        let from = from_turn.map(|turn| {
            let harness = turn.harness.clone().unwrap_or_else(|| target.clone());
            (harness, turn.model.clone())
        });
        let from_harness = from.as_ref().map_or(target, |(harness, _)| harness);
        let (target_used, target_window) = if can_resume_target {
            let last_ctx = turns
                .iter()
                .rev()
                .filter(|t| t.harness.as_ref() == Some(target))
                .find_map(|t| t.context);
            let window = turns
                .iter()
                .rev()
                .filter(|t| t.harness.as_ref() == Some(target))
                .find_map(|t| t.context.and_then(|c| c.window));
            (last_ctx.map(|c| c.tokens), window)
        } else {
            (None, None)
        };

        let token_cap = crate::handoff::handoff_token_cap();
        let budget = crate::handoff::handoff_budget(
            token_cap,
            text,
            attachments,
            target_used,
            target_window,
        );
        let excluded_turn_ids: HashSet<&TurnId> = turns
            .iter()
            .filter(|t| t.ordinal <= since_ordinal)
            .map(|t| &t.id)
            .collect();
        let min_unturned_ordinal = items
            .iter()
            .filter(|i| {
                i.turn_id
                    .as_ref()
                    .is_some_and(|tid| excluded_turn_ids.contains(tid))
            })
            .map(|i| i.ordinal + 1)
            .max()
            .unwrap_or(0);

        let prepared = crate::handoff::prepare_handoff(crate::handoff::HandoffInput {
            thread_id: &self.thread.id,
            strategy,
            covered_turns: &source_turns,
            items: &items,
            fallback_harness: from_harness,
            include_inherited: strategy == HandoffStrategy::Full && clear_boundary == 0,
            min_unturned_ordinal,
            budget,
        });

        Ok(Some(PlannedHandoff {
            from,
            strategy,
            prepared,
            told: low_usage::told(items.iter().filter(|i| {
                !turns
                    .iter()
                    .any(|t| t.ordinal <= clear_boundary && i.turn_id.as_ref() == Some(&t.id))
            })),
            can_resume_target,
            reset_native_session,
        }))
    }

    /// Begin a turn with `message`.
    fn send(&mut self, mut message: Outgoing, with: With) -> CoreResult<Response> {
        self.core.mark_whether_it_may_answer(message.from.as_mut());
        // Who wrote it, if that wasn't the person.
        let mut text =
            self.core
                .delivered(&self.thread.harness, message.from.as_ref(), &message.text);
        for (from, others) in &mut message.with_others {
            self.core.mark_whether_it_may_answer(Some(from));
            text.push_str("\n\n");
            text.push_str(
                &self
                    .core
                    .delivered(&self.thread.harness, Some(from), others),
            );
        }
        let attachments = message.attachments.clone();
        let mut writers = (message.from.iter()).chain(message.with_others.iter().map(|(f, _)| f));
        let may_ask_first = writers.any(|from| self.may_ask_first(from));
        let is_persons = message.from.is_none();
        let carries_on = self.carries_on.is() && message.text == CARRY_ON;
        let is_in_their_words = match &message.from {
            // (One that came by itself is theirs once they send it again.)
            None => {
                let is_an_agents = message.most.is_some() || message.lifted.is_some();
                !(is_an_agents || with.comes_by_itself || with.goes_on || carries_on)
            }
            Some(
                MessageFrom::Answer { .. }
                | MessageFrom::Forwarded { note: None, .. }
                | MessageFrom::Reply { .. },
            ) => true,
            _ => false,
        };
        // Every turn begins here, whoever wants it.
        if self.core.is_put_away(&self.thread) {
            let why = crate::named_projects::ARCHIVED;
            return Err(ErrorBody::new(ErrorCode::Conflict, why));
        }
        if self.is_too_much(message.most.as_ref()) {
            return Err(too_much());
        }
        // The end of the last one comes first.
        self.write_end()?;
        if self.turn.is_some() {
            return Err(ErrorBody::new(
                ErrorCode::Conflict,
                "a turn is already running in this thread",
            ));
        }
        // Another window can have asked for a copy after this one's folder was looked at: never in the person's own folder then.
        if matches!(
            self.thread.workspace,
            loft_protocol::ThreadWorkspace::NewWorktree { .. }
                | loft_protocol::ThreadWorkspace::NewWorkbench { .. }
        ) {
            return Err(ErrorBody::new(
                ErrorCode::Conflict,
                "The chat's folder has just changed. Send it once more.",
            ));
        }
        // That end can give the chat to another agent than the one that runs.
        if self.session.is_some() && (self.restart_session.is() || !self.session_matches_harness())
        {
            return Err(ErrorBody::new(
                ErrorCode::Conflict,
                "The agent is being started again. Send it once more.",
            ));
        }
        if self.waits_for.is_some() {
            return Err(ErrorBody::new(
                ErrorCode::Conflict,
                "Wait for background work to finish, or press Stop to end it: the agent has to be started again for its mode.",
            ));
        }
        // They go on without what the agent's reviewer held back.
        let mut dropped = Vec::new();
        if is_persons && !with.goes_on {
            let written_at_ms = with.written_at_ms.unwrap_or_else(now_ms);
            dropped = self.drop_held(Some(written_at_ms))?;
            // Its message went with a turn that never began.
            if !self.yes_waits() {
                dropped.extend(self.forget_yes(None)?);
            }
        }
        self.goes_ahead
            .set(message.from == Some(MessageFrom::Allowed));
        self.turn_started.set(false);
        self.turn_deferred_handoff
            .set(is_slash_command(&text) && text.split_whitespace().next() != Some("/clear"));
        self.active_handoff = None;
        self.pending_handoff_ctx = None;

        self.bring_what_was_said()?;

        // Plan any cross-harness handoff before starting the session or
        // deciding whether to idle-compact.
        let planned_handoff = self.plan_cross_harness_handoff(&text, &attachments)?;
        if planned_handoff
            .as_ref()
            .is_some_and(|p| p.reset_native_session)
        {
            self.thread.native_session_id = None;
            if let Some(entry) = self
                .thread
                .harness_sessions
                .get_mut(self.thread.harness.as_str())
            {
                entry.native_session_id = None;
                entry.last_seen_ordinal = 0;
            }
        }

        // Worked out before this turn joins the thread's turns. Not for a
        // message that compacts or clears the conversation itself, nor on a
        // cross-harness handoff.
        let command = text.split_whitespace().next().unwrap_or_default();
        let compact_first = (planned_handoff.is_none()
            && !matches!(command, "/compact" | "/clear"))
        .then(|| self.idle_compaction(now_ms()))
        .flatten();
        // (An answer is the person's word too.)
        let is_wanted = is_persons
            || matches!(
                message.from,
                Some(MessageFrom::Answer { .. } | MessageFrom::Change)
            );
        let is_paced = !is_wanted && !self.thread.is_coordinator() && self.session.is_none();
        let tell = &self.self_tx;
        let place = (self.core).place_for_turn(&self.thread.id, is_paced, tell);
        // Not started when the person has to be asked about the project's
        // files first, or while the turn waits in line: that comes last,
        // right before the prompt.
        if place.may_go() {
            self.ensure_session()?;
        }
        // (Something else can go while words wait in the box: a button's
        // "/compact", or what was typed on the phone.)
        let sent = message.text.trim();
        // (What was pasted follows the words, after an empty line.)
        let is_the_draft = |draft: &str| {
            let rest = sent.strip_prefix(draft.trim());
            rest.is_some_and(|rest| rest.is_empty() || rest.starts_with("\n\n"))
        };
        let leaves_the_box =
            message.is_typed && self.thread.draft.as_deref().is_some_and(is_the_draft);
        if self.thread.started_at_ms.is_none() || leaves_the_box {
            self.thread.started_at_ms.get_or_insert_with(now_ms);
            if leaves_the_box {
                self.thread.draft = None;
            }
            self.save_thread()?;
        }

        let now = now_ms();
        let ordinal = self
            .core
            .with_store(|s| s.next_turn_ordinal(&self.thread.id))?;
        let turn = Turn {
            id: TurnId::new(),
            thread_id: self.thread.id.clone(),
            ordinal,
            status: TurnStatus::Running,
            started_at_ms: now,
            ended_at_ms: None,
            usage: None,
            error: None,
            checkpoint_before: None,
            checkpoint_after: None,
            native_turn: None,
            acted: false,
            most: message.most,
            changes: None,
            context: None,
            model: None,
            harness: Some(self.thread.harness.clone()),
        };
        let mut next_ord = self.next_item_ordinal()?;
        let mut handoff_item = None;
        if let Some(plan) = planned_handoff {
            handoff_item = plan.from.map(|(from_harness, from_model)| Item {
                id: ItemId::new(),
                thread_id: self.thread.id.clone(),
                turn_id: Some(turn.id.clone()),
                ordinal: next_ord,
                status: ItemStatus::InProgress,
                body: ItemBody::Handoff {
                    from_harness,
                    from_model,
                    to_harness: self.thread.harness.clone(),
                    to_model: self.thread.model.clone(),
                    strategy: plan.strategy,
                    selected_items: plan.prepared.selected_items,
                    omitted_items: plan.prepared.omitted_items,
                    delivery: None,
                    text: plan.prepared.context.inline.clone(),
                    told: Some(Box::new(plan.told)),
                    ran_low: self.thread.ran_low,
                    carries_on,
                    after_limit: self.carries_on.is()
                        && (self.thread.left.as_ref()).is_some_and(|left| left.limit.is_some()),
                },
                updated_at_ms: now,
                parent_id: None,
                started_at_ms: Some(now),
            });
            next_ord += u64::from(handoff_item.is_some());
            let id = handoff_item.as_ref().map(|item| item.id.clone());
            self.active_handoff = Some((id, plan.can_resume_target));
            self.pending_handoff_ctx = Some(plan.prepared.context);
        }
        let user_item = Item {
            id: ItemId::new(),
            thread_id: self.thread.id.clone(),
            turn_id: Some(turn.id.clone()),
            ordinal: next_ord,
            status: ItemStatus::Completed,
            body: ItemBody::UserMessage {
                text: message.text,
                attachments: message.attachments,
                from: message.from,
            },
            updated_at_ms: now,
            parent_id: None,
            started_at_ms: Some(now),
        };
        next_ord += 1;
        let mut others = Vec::new();
        for (from, text) in message.with_others {
            let body = ItemBody::UserMessage {
                text,
                attachments: Vec::new(),
                from: Some(from),
            };
            others.push(Item {
                id: ItemId::new(),
                ordinal: next_ord,
                body,
                ..user_item.clone()
            });
            next_ord += 1;
        }
        // A new worktree in place of one that was cleaned up: said in the
        // conversation, and to the agent with this prompt.
        let renewed = match self.core.take_pending_note(&self.thread.id) {
            Some((notice, note)) => {
                // (What only the person reads comes without one.)
                if !note.is_empty() {
                    self.pending_note = Some(match self.pending_note.take() {
                        Some(earlier) => format!("{earlier}\n{note}"),
                        None => note,
                    });
                }
                Some(Item {
                    id: ItemId::new(),
                    thread_id: self.thread.id.clone(),
                    turn_id: Some(turn.id.clone()),
                    ordinal: next_ord,
                    status: ItemStatus::Completed,
                    body: ItemBody::Notice {
                        level: loft_protocol::NoticeLevel::Info,
                        text: notice,
                    },
                    updated_at_ms: now,
                    parent_id: None,
                    started_at_ms: Some(now),
                })
            }
            None => None,
        };
        let before = self.thread.clone();
        let is_new = ordinal == 1 && self.thread.title == "New thread";
        if is_new {
            self.thread.title = title_from(&text);
            self.title_state.set_given(self.thread.title.clone());
        } else if ordinal == 1
            && !self.title_state.is_named()
            && self.thread.title == title_from(&text)
        {
            // An agent started this thread and gave it no title.
            self.title_state.set_given(self.thread.title.clone());
        }
        self.thread.status = self.at_work();
        self.thread.updated_at_ms = now;
        self.thread.stopped_at_ms = None;
        self.set_resolved(false);
        self.resolves_after = false;
        // The agent may change the worktree; looked at again when it ends.
        self.thread.landed = false;
        self.thread.glance.turn_began_ms = Some(now);
        self.limit_hit = None;
        self.is_signed_out.set(false);
        // Back to it if the new agent can't begin, which it hasn't while it
        // needs another mode; else there is no way back.
        let needs_mode = |left: &LeftAgent| left.stage == LeftStage::NeedsMode;
        let left = self.thread.left.take();
        self.thread.left = left.filter(|left| carries_on || needs_mode(left));
        self.thread.ran_low = false;
        self.thread.doing = None;
        self.reported_done.set(false);
        self.live_tool_order.clear();
        self.rest_at = None;
        self.rest_armed_at = None;
        if self.thread.limit.take().is_some() {
            self.thread.low = None;
        }
        self.thread.suggestion = None;
        self.suggest_after = None;
        self.core.sites_turn_ended(&self.thread.id);
        let writer = turn.most.clone().or(message.lifted);
        let writer = writer.map(|writer| (user_item.id.clone(), writer));
        let mut events = vec![Event::TurnStarted { turn: turn.clone() }];
        events.extend(handoff_item.map(|item| Event::ItemUpserted { item }));
        events.push(Event::ItemUpserted { item: user_item });
        events.extend(others.into_iter().map(|item| Event::ItemUpserted { item }));
        events.extend(renewed.map(|item| Event::ItemUpserted { item }));
        events.push(Event::ThreadUpdated {
            thread: self.thread.clone(),
        });
        let line = self.queue.clone();
        if self.goes_ahead.is() {
            // This one speaks for whatever else was allowed by now.
            self.queue.retain(|m| m.from != Some(MessageFrom::Allowed));
        }
        if with.left_queue || self.queue.len() < line.len() {
            events.push(self.queue_now());
        }
        events.extend(with.also);
        events.extend(dropped);
        if let Err(err) = self.core.commit_step(events, with.step) {
            // None of it happened.
            self.thread = before;
            self.queue = line;
            return Err(err);
        }
        if may_ask_first {
            self.offer_answers();
        }
        if before.limit.is_some() {
            self.core.limit_changed(&self.thread.id, None);
            self.limit_tries = 0;
        }
        self.has_failed.set(false);
        self.reset.set_waiting(false);
        self.carries_on.set(false);
        self.needs_mode.set(false);
        self.look_is_moot();
        self.look.choosing = None;
        if is_new {
            self.generate_title(&text, &attachments);
        }
        self.turn = Some(turn.clone());
        self.writers = writer.into_iter().collect();
        self.place = Some(place);
        self.authorship = Authorship::new(is_persons, is_in_their_words);

        let begun = self.begin(&turn, compact_first, (text, attachments));
        self.or_fails(begun)
    }

    fn begin(
        &mut self,
        turn: &Turn,
        compact_first: Option<String>,
        message: (String, Vec<AttachmentRef>),
    ) -> CoreResult<()> {
        // Compact a conversation that sat idle first; the message follows
        // once that's done.
        self.prompt = match compact_first {
            Some(why) => {
                let notice = self.new_item(
                    Some(turn.id.clone()),
                    ItemBody::Notice {
                        level: loft_protocol::NoticeLevel::Info,
                        text: why,
                    },
                    ItemStatus::Completed,
                )?;
                self.core
                    .commit(vec![Event::ItemUpserted { item: notice }])?;
                Prompt::CompactReady(message)
            }
            None => Prompt::Waiting(message),
        };
        // Snapshot the work tree first; the prompt goes out once that's done
        // so the turn's diff covers exactly the agent's changes.
        if self.place.as_ref().is_some_and(|place| !place.may_go()) {
            self.held = Some(None);
            self.say_it_waits();
            return Ok(());
        }
        self.set_up(turn)
    }

    /// Whether the turn that waited in line may begin.
    fn may_go_now(&self) -> bool {
        // (One that was stopped meanwhile has no place any more. While the
        // agent does something by itself, it waits for the end of that.)
        self.held.is_some()
            && !self.turn_started.is()
            && self.place.as_ref().is_some_and(crate::turns::Place::may_go)
    }

    /// Whether that turn has to start the agent again: with another key, or
    /// another effort. If it still has something to do, that comes later.
    fn goes_to_a_new_one(&self) -> bool {
        self.may_go_now()
            && (self.rests_soon.is() || self.restart_session.is())
            && self.has_nothing_to_do()
    }

    /// The turn's place in line has come.
    fn goes_now(&mut self) {
        if !self.may_go_now() {
            return;
        }
        let Some(said) = self.held.take() else {
            return;
        };
        self.waited(said, "Waited for memory to free up");
        if let Err(err) = self.mark_again() {
            tracing::warn!(thread = %self.thread.id, err = %err.message, "look whether a message may be answered");
        }
        // Its project was put away, or it may do more by now.
        if self.holds_prompt() {
            return;
        }
        if let Some(turn) = self.turn.clone() {
            let begun = self.set_up(&turn);
            if let Err(err) = self.or_fails(begun) {
                tracing::error!(thread = %self.thread.id, err = %err.message, "begin a turn that waited");
            }
        }
    }

    /// Whether agents outside the project are answered without a question is
    /// the person's setting as it is when their message goes, not as it was
    /// when that got in line.
    fn mark_again(&mut self) -> CoreResult<()> {
        let (mut events, mut texts) = (Vec::new(), Vec::new());
        for (mut item, mut message) in self.messages_of_turn()? {
            let was = message.from.clone();
            self.core.mark_whether_it_may_answer(message.from.as_mut());
            texts.push(self.core.delivered(
                &self.thread.harness,
                message.from.as_ref(),
                &message.text,
            ));
            if message.from != was
                && let ItemBody::UserMessage { from, .. } = &mut item.body
            {
                *from = message.from;
                item.updated_at_ms = now_ms();
                events.push(Event::ItemUpserted { item });
            }
        }
        if events.is_empty() {
            return Ok(());
        }
        if let Some((prompt, _)) = self.prompt.message_mut() {
            *prompt = texts.join("\n\n");
        }
        self.core.commit(events).map(|_| ())
    }

    /// The messages that the turn began with, as they were written.
    fn messages_of_turn(&self) -> CoreResult<Vec<(Item, Outgoing)>> {
        let Some(turn) = &self.turn else {
            return Ok(Vec::new());
        };
        let its = (self.core).with_store(|s| s.messages_of_last_turn(&self.thread.id, &turn.id))?;
        let writer = |item: &Item| {
            let mut writers = self.writers.iter();
            writers.find_map(|(id, writer)| (*id == item.id).then(|| writer.clone()))
        };
        let messages = its.into_iter().filter_map(|item| match &item.body {
            ItemBody::UserMessage {
                text,
                attachments,
                from,
            } => {
                let message = Outgoing {
                    from: from.clone(),
                    most: writer(&item),
                    ..Outgoing::typed(text.clone(), attachments.clone())
                };
                Some((item, message))
            }
            _ => None,
        });
        Ok(messages.collect())
    }

    /// What agents and Aere wrote to a coordinator that is stopped before it
    /// got it goes back in line: nobody writes it again. It waits there until
    /// the person writes, like all that is written to a stopped one.
    fn unread_messages(&self) -> Vec<QueuedMessage> {
        if !self.thread.is_coordinator() {
            return Vec::new();
        }
        let messages = self.messages_of_turn().unwrap_or_else(|err| {
            tracing::error!(thread = %self.thread.id, err = %err.message, "keep what wasn't read");
            Vec::new()
        });
        let messages = messages.into_iter().map(|(_, message)| message);
        messages
            .map(|message| self.queued(message))
            .filter(projects::outlives_stop)
            .collect()
    }

    /// What the agent did by itself while its next message waits in line has
    /// ended, or its process has.
    fn own_turn_is_over(&mut self) {
        self.turn_started.set(false);
        self.close_what_it_asked();
        if let Some(me) = self.self_tx.upgrade() {
            let _ = me.send(ThreadCmd::Go);
        }
    }

    /// What was asked ahead of the message that the turn is for isn't answered
    /// any more: another turn's or process' question may have the same name.
    /// A subagent of a process that is still there waits for its answer.
    fn close_what_it_asked(&mut self) {
        let kept = match self.session.is_some() {
            true => self.asked_by_subagents(),
            false => Ok(HashSet::new()),
        };
        let events = kept.and_then(|kept| self.expire_but(&kept));
        let events = events.and_then(|mut events| {
            let is = match self.thread.status {
                _ if !self.requests.is_empty() => ThreadStatus::WaitingApproval,
                ThreadStatus::WaitingApproval if self.handovers == 0 => ThreadStatus::Running,
                as_it_is => as_it_is,
            };
            if is != self.thread.status {
                self.thread.status = is;
                self.thread.updated_at_ms = now_ms();
                let thread = self.thread.clone();
                events.push(Event::ThreadUpdated { thread });
            }
            self.core.commit(events).map(|_| ())
        });
        if let Err(err) = events {
            tracing::error!(thread = %self.thread.id, err = %err.message, "expire what was asked");
        }
    }

    /// Says once that the turn waits for memory, if it does. (Else it goes in
    /// a moment.)
    fn say_it_waits(&mut self) {
        let is_for_memory = |place: &crate::turns::Place| place.waits_for_memory();
        if self.held != Some(None) || !self.place.as_ref().is_some_and(is_for_memory) {
            return;
        }
        let body = ItemBody::Notice {
            level: NoticeLevel::Info,
            text: WAITS_FOR_MEMORY.to_owned(),
        };
        let mut thread = self.thread.clone();
        if thread.number().is_some() {
            thread.doing = Some(loft_protocol::Doing {
                text: WAITS_FOR_MEMORY.to_owned(),
                since_ms: now_ms(),
            });
        }
        let said = self
            .new_item(self.turn_id(), body, ItemStatus::InProgress)
            .and_then(|item| {
                let id = item.id.clone();
                let thread = thread.clone();
                let events = vec![
                    Event::ItemUpserted { item },
                    Event::ThreadUpdated { thread },
                ];
                self.core.commit(events).map(|_| id)
            });
        match said {
            Ok(id) => {
                self.held = Some(Some(id));
                self.thread = thread;
            }
            // It is said the next time.
            Err(err) => {
                tracing::warn!(thread = %self.thread.id, err = %err.message, "say that a turn waits");
            }
        }
    }

    /// It doesn't wait any more.
    fn waited(&mut self, said: Option<ItemId>, text: &str) {
        let Some(item) = said else {
            return;
        };
        self.setup_says(&item, true, text.to_owned());
        if self.thread.doing.take().is_some()
            && let Err(err) = self.save_quietly()
        {
            tracing::warn!(thread = %self.thread.id, err = %err.message, "say that a turn begins");
        }
    }

    /// Somebody's turn waits for memory.
    fn make_room(&mut self) {
        self.say_it_waits();
        // Not one that only just finished: it may be written to at once.
        let is_free = self
            .version_look
            .free_since()
            .is_some_and(|since| since.elapsed() >= self.core.turns.just_free());
        if is_free && self.can_rest() && self.rest_after().is_some() {
            self.rest_at = Some(self.rest_now());
            self.rest_armed_at = None;
            self.note_rest_deadline();
        }
    }

    /// A new worktree's setup runs first, so the turn's checkpoint (and diff)
    /// start after it.
    fn set_up(&mut self, turn: &Turn) -> CoreResult<()> {
        match self.setup_to_do()? {
            Some(setup) if self.setup_needs_asking(&setup) => self.ask_setup(turn, setup),
            Some(setup) => self.run_setup(turn, setup),
            None => {
                self.capture_checkpoint(turn, true);
                Ok(())
            }
        }
    }

    /// What still has to set up this thread's worktree. It stays to do until
    /// it ran to its end or the person said no: stopped, or cut off with the
    /// daemon, it comes before the next turn. The copies of added folders
    /// come after it, one by one.
    fn setup_to_do(&self) -> CoreResult<Option<Setup>> {
        let is_apart = matches!(
            self.thread.workspace,
            loft_protocol::ThreadWorkspace::Worktree { .. }
                | loft_protocol::ThreadWorkspace::Workbench { .. }
        );
        let own = match is_apart {
            true => self.core.with_store(|s| s.setup(&self.thread.id))?,
            false => None,
        };
        let own = own.map(|command| Setup { command, of: None });
        Ok(own.or_else(|| self.added_setup()))
    }

    /// What comes after that: the next one, or the turn.
    fn setup_is_done(&mut self, turn: Option<&Turn>, setup: &Setup) -> CoreResult<()> {
        let done = match &setup.of {
            Some(folder) => self.added_is_set_up(folder),
            None => self.core.with_store(|s| s.set_setup(&self.thread.id, None)),
        };
        if let Err(err) = &done {
            // It comes once more.
            tracing::warn!(err = %err.message, "the worktree's setup is done");
        }
        match turn {
            Some(turn) if done.is_ok() => self.set_up(turn),
            Some(turn) => {
                self.capture_checkpoint(turn, true);
                Ok(())
            }
            None => Ok(()),
        }
    }

    /// Ends the setup that runs, with all it started.
    fn stop_setup(&mut self) {
        let Some((item, setup)) = self.setup.take_running() else {
            return;
        };
        let cmd = setup.command;
        self.setup_says(&item, false, format!("Worktree setup stopped: `{cmd}`"));
    }

    /// How the setup went, in the row that said it began.
    fn setup_says(&self, item: &ItemId, is_well: bool, text: String) {
        if let Ok(Some(mut item)) = self.load_item(item) {
            item.status = ItemStatus::Completed;
            let level = if is_well {
                loft_protocol::NoticeLevel::Info
            } else {
                loft_protocol::NoticeLevel::Warning
            };
            item.body = ItemBody::Notice { level, text };
            item.updated_at_ms = now_ms();
            let _ = self.core.commit(vec![Event::ItemUpserted { item }]);
        }
    }

    /// A message into the running turn, without stopping it: it shows in
    /// the turn now, and the agent takes it in at its next step. With no
    /// turn running it's an ordinary message.
    /// `left_queue`: it was in the queue, and isn't any more.
    fn steer(&mut self, mut message: Outgoing, left_queue: bool) -> CoreResult<Response> {
        let Some(turn) = self.turn.clone() else {
            let with = With {
                left_queue,
                ..With::default()
            };
            return self.send(message, with);
        };
        if self.only_ends() {
            return Err(ErrorBody::new(
                ErrorCode::Conflict,
                "the agent has to start again for its mode before it takes a message",
            ));
        }
        // Kiro takes no pictures into a turn.
        let loses_files =
            self.thread.harness.as_str() == HarnessId::KIRO && !message.attachments.is_empty();
        let can_steer = !loses_files
            && self
                .core
                .harness(&self.thread.harness)
                .is_some_and(|h| h.capabilities().steer);
        // Not sent yet (the checkpoint is being taken, or the conversation
        // is being compacted first): it joins the prompt.
        let joins_prompt = self.prompt.is_active();
        // The agent is told who wrote the prompt: what the person adds would
        // count as that one's words.
        if joins_prompt && !self.authorship.is_persons() && message.from.is_none() && !left_queue {
            return self.enqueue(message);
        }
        // Nor does that prompt go out any more once the person pressed Stop.
        if joins_prompt && self.stop.is_stopped() {
            if !left_queue {
                return self.enqueue(message);
            }
            return Err(ErrorBody::new(
                ErrorCode::Conflict,
                "the turn is being stopped; the message stays in line",
            ));
        }
        if !can_steer && !joins_prompt {
            return Err(ErrorBody::new(
                ErrorCode::Conflict,
                "this agent can't take a message mid-turn; it will be sent when the turn ends",
            ));
        }
        self.core.mark_whether_it_may_answer(message.from.as_mut());
        let (text, attachments) = (
            self.core
                .delivered(&self.thread.harness, message.from.as_ref(), &message.text),
            message.attachments.clone(),
        );
        let writer = message.most.clone().or_else(|| message.lifted.clone());
        let as_queued = QueuedMessage {
            most: writer.clone(),
            ..self.queued(message.clone())
        };
        let is_yes = message.from == Some(MessageFrom::Allowed);
        let may_ask_first = (message.from.as_ref()).is_some_and(|from| self.may_ask_first(from));
        let dropped = if message.from.is_none() {
            self.drop_held(Some(now_ms()))?
        } else {
            Vec::new()
        };
        let item = self.new_item(
            Some(turn.id.clone()),
            ItemBody::UserMessage {
                text: message.text,
                attachments: message.attachments,
                from: message.from,
            },
            ItemStatus::Completed,
        )?;
        let item_id = item.id.clone();
        self.thread.updated_at_ms = now_ms();
        let mut events = vec![
            Event::ItemUpserted { item },
            Event::ThreadUpdated {
                thread: self.thread.clone(),
            },
        ];
        if left_queue {
            events.push(self.queue_now());
        }
        events.extend(dropped);
        self.core.commit(events)?;
        if may_ask_first {
            self.offer_answers();
        }
        self.writers
            .extend(writer.map(|writer| (item_id.clone(), writer)));
        if let Some((prompt, images)) = self.prompt.message_mut() {
            prompt.push_str("\n\n");
            prompt.push_str(&text);
            images.extend(attachments);
            self.goes_ahead |= is_yes;
            return Ok(Response::Ok);
        }
        let yes = if is_yes {
            self.say_allowed()?
        } else {
            Vec::new()
        };
        let (text, images) = crate::agent_input(text, attachments);
        let sent = self.session.as_ref().is_some_and(|s| {
            s.commands
                .send(SessionCommand::Steer(TurnInput {
                    text: text.clone(),
                    images,
                    allowed: held::approvals(&yes),
                    beside: None,
                    handoff: None,
                    name_for: None,
                }))
                .is_ok()
        });
        if !sent {
            // Its message is tried again from the line, and this goes with it.
            self.unsay(yes)?;
            return Err(ErrorBody::new(
                ErrorCode::Conflict,
                "the agent session closed; the message wasn't sent",
            ));
        }
        // What tells of a yes has its own way back (`held`).
        if !is_yes {
            self.went_in(item_id, as_queued, text);
        }
        self.yes_on_its_way.extend(yes);
        Ok(Response::Ok)
    }

    /// The setup command comes from the project's own config: a cloned
    /// repository's, or one an agent just edited. It runs outside any
    /// agent's sandbox, so it is asked about first, unless this very
    /// command was allowed for the project before, or the thread has full
    /// access (its agent could run it anyway). For a thread another agent
    /// started it is asked about each time: nobody but that agent asked for
    /// the worktree.
    fn setup_needs_asking(&self, setup: &Setup) -> bool {
        let mode = crate::agent_limits::thread_level(self.thread.permission_mode);
        mode != PermissionMode::FullAccess
            && (self.started_by_an_agent()
                || !self
                    .core
                    .setup_approved(&self.setup_key(setup), &setup.command))
    }

    /// What a yes to it is kept under.
    fn setup_key(&self, setup: &Setup) -> String {
        match &setup.of {
            Some(folder) => {
                crate::allowed_commands::works_on(&self.thread.project_id, &[folder.as_str()])
            }
            None => self.core.works_on(&self.thread),
        }
    }

    fn started_by_an_agent(&self) -> bool {
        let by_agent = matches!(
            self.thread.role,
            Some(ThreadRole::Thread {
                started_by: StartedBy::Coordinator | StartedBy::Plan | StartedBy::Automation,
                ..
            })
        );
        let spawned = |p: &loft_protocol::ThreadParent| p.kind == ForkKind::Spawned;
        by_agent || self.thread.parent.as_ref().is_some_and(spawned)
    }

    const SETUP_REQUEST: &'static str = "aere-agents-worktree-setup";

    /// Open an approval card for what the agent asked to do through
    /// Aere Agents' own tools (`ThreadCmd::AskAgent`).
    fn ask_agent(
        &mut self,
        title: String,
        mut detail: serde_json::Value,
        options: Vec<DecisionKind>,
        decided: Decided,
    ) -> CoreResult<()> {
        if self.core.sites.agent_left(&self.thread.id) {
            return Ok(());
        }
        detail["ask"] = question(&title).into();
        let key = format!("aere-agents-ask-{}", uuid::Uuid::new_v4());
        let request = RuntimeRequest {
            id: RequestId::new(),
            thread_id: self.thread.id.clone(),
            turn_id: self.turn_id(),
            item_id: None,
            kind: RequestKind::ToolApproval,
            title: format!("Aere Agents: {title}"),
            detail,
            options,
            status: RequestStatus::Open,
            decision: None,
            opened_at_ms: now_ms(),
            reply: None,
        };
        self.open_card(request, key.clone())?;
        self.agent_asked.insert(key, decided);
        Ok(())
    }

    /// The person allowed this in the project for good: the agent hears a yes
    /// at once, and the chat says so. Where that can't be said, they are
    /// asked.
    fn is_allowed_here(&self, what: &Allowed, request: &RuntimeRequest, native: &str) -> bool {
        let Some(session) = &self.session else {
            return false;
        };
        let line = crate::agent_limits::one_line;
        let text = format!(
            "Allowed without asking (you said this project\u{2019}s threads may: {}): {}",
            what.words(line),
            line(&request.title, 120)
        );
        let level = NoticeLevel::Info;
        let notice = ItemBody::Notice { level, text };
        let said = self
            .new_item(self.turn_id(), notice, ItemStatus::Completed)
            .and_then(|item| self.core.commit(vec![Event::ItemUpserted { item }]));
        if let Err(err) = said {
            tracing::warn!(err = %err.message, "what is allowed can't be said in the chat");
            return false;
        }
        let _ = session.commands.send(SessionCommand::Respond {
            native_request_id: native.to_owned(),
            decision: DecisionKind::AllowOnce,
            reply: None,
        });
        true
    }

    /// The person is asked, or nothing has changed.
    fn open_card(&mut self, request: RuntimeRequest, native: String) -> CoreResult<()> {
        // Persist any streamed text before pausing on an approval/question prompt.
        self.flush_dirty()?;
        let before = (self.thread.status, self.thread.updated_at_ms);
        let id = request.id.clone();
        self.requests.insert(id.clone(), native);
        self.thread.status = ThreadStatus::WaitingApproval;
        self.thread.updated_at_ms = now_ms();
        let opened = self.core.commit(vec![
            Event::RequestOpened { request },
            Event::ThreadUpdated {
                thread: self.thread.clone(),
            },
        ]);
        if let Err(err) = opened {
            self.requests.remove(&id);
            (self.thread.status, self.thread.updated_at_ms) = before;
            return Err(err);
        }
        Ok(())
    }

    /// Open a secret-entry card for an agent's `request_secret` MCP call.
    fn ask_secret(
        &mut self,
        prompt: loft_protocol::SecretPrompt,
        decided: oneshot::Sender<CoreResult<serde_json::Value>>,
    ) -> CoreResult<()> {
        if self.core.sites.agent_left(&self.thread.id) {
            return Ok(());
        }
        let key = format!("aere-agents-secret-{}", uuid::Uuid::new_v4());
        let request = RuntimeRequest {
            id: RequestId::new(),
            thread_id: self.thread.id.clone(),
            turn_id: self.turn_id(),
            item_id: None,
            kind: RequestKind::Secret,
            title: format!("Secret: {}", prompt.label),
            detail: serde_json::json!({ "secret": prompt }),
            options: vec![DecisionKind::AllowOnce, DecisionKind::Deny],
            status: RequestStatus::Open,
            decision: None,
            opened_at_ms: now_ms(),
            reply: None,
        };
        self.open_card(request, key.clone())?;
        self.secret_asked.insert(key, (prompt, decided));
        Ok(())
    }

    /// Deliver (or cancel) a pending secret request directly on the host.
    /// Never puts the secret value into `RuntimeRequest`, events, SQLite, or logs.
    fn submit_secret(
        &mut self,
        request_id: RequestId,
        value: Option<loft_protocol::SecretString>,
    ) -> CoreResult<Response> {
        let native = self
            .requests
            .get(&request_id)
            .cloned()
            .ok_or_else(|| ErrorBody::new(ErrorCode::NotFound, "request is not open"))?;
        let Some((prompt, decided)) = self.secret_asked.remove(&native) else {
            return Err(ErrorBody::new(
                ErrorCode::BadRequest,
                "request is not a secret prompt",
            ));
        };
        let Some(secret) = value else {
            if let Err(err) = self.resolve_request(&native, Some(DecisionKind::Deny)) {
                self.secret_asked.insert(native, (prompt, decided));
                return Err(err);
            }
            let _ = decided.send(Err(ErrorBody::new(
                ErrorCode::Forbidden,
                format!(
                    "The user canceled the secret request ({}). Do not ask them to paste it in chat; ask how they would like to proceed.",
                    prompt.label
                ),
            )));
            return Ok(Response::Ok);
        };
        let delivered =
            crate::secrets::deliver_secret(&self.core.opts().secrets_dir, &prompt, &secret);
        let resolved = delivered.and_then(|meta| {
            self.resolve_request(&native, Some(DecisionKind::AllowOnce))
                .map(|()| meta)
        });
        match resolved {
            Ok(meta) => {
                let _ = decided.send(Ok(meta));
                Ok(Response::Ok)
            }
            Err(err) => {
                // Keep the secret request open so the user sees the error and
                // can retry or cancel.
                self.secret_asked.insert(native, (prompt, decided));
                Err(err)
            }
        }
    }

    fn ask_setup(&mut self, turn: &Turn, setup: Setup) -> CoreResult<()> {
        let cmd = &setup.command;
        let whose = match &setup.of {
            Some(folder) => format!(
                "The .aere-agents/config.toml of {}",
                crate::deleting::one_line(folder)
            ),
            None => "This project's .aere-agents/config.toml".to_owned(),
        };
        let allowed = if self.started_by_an_agent() {
            "An agent started this thread, so you are asked each time."
        } else {
            "Allowed on this computer, it runs without asking until the command changes."
        };
        let request = RuntimeRequest {
            id: RequestId::new(),
            thread_id: self.thread.id.clone(),
            turn_id: Some(turn.id.clone()),
            item_id: None,
            kind: RequestKind::ToolApproval,
            title: format!("Worktree setup: {cmd}"),
            detail: serde_json::json!({
                "input": { "command": cmd },
                "decision_reason": format!(
                    "{whose} asks to run this to set up \
                     the new worktree, outside the agent's sandbox. {allowed} \
                     Denied, the agent starts without it."
                ),
            }),
            options: vec![
                DecisionKind::AllowOnce,
                DecisionKind::Deny,
                DecisionKind::DenyAndStop,
            ],
            status: RequestStatus::Open,
            decision: None,
            opened_at_ms: now_ms(),
            reply: None,
        };
        let id = request.id.clone();
        self.open_card(request, Self::SETUP_REQUEST.to_owned())?;
        self.setup = SetupPhase::Asking { request: id, setup };
        Ok(())
    }

    /// The person answered whether the setup command may run.
    fn answer_setup(
        &mut self,
        setup: Setup,
        decision: DecisionKind,
        is_elsewhere: bool,
    ) -> CoreResult<Response> {
        self.resolve_request_with(Self::SETUP_REQUEST, Some(decision), None)?;
        self.setup.clear_asking();
        let Some(turn) = self.turn.clone() else {
            return Ok(Response::Ok);
        };
        let went_on = self.after_setup_asked(&turn, setup, decision, is_elsewhere);
        self.or_fails(went_on)
    }

    /// A turn that couldn't begin has to end, or it would run for ever.
    fn or_fails(&mut self, begun: CoreResult<()>) -> CoreResult<Response> {
        if let Err(err) = begun {
            self.finish_turn(TurnStatus::Failed, None, Some(err.message))?;
        }
        Ok(Response::Ok)
    }

    fn after_setup_asked(
        &mut self,
        turn: &Turn,
        setup: Setup,
        decision: DecisionKind,
        is_elsewhere: bool,
    ) -> CoreResult<()> {
        match decision {
            DecisionKind::AllowOnce | DecisionKind::AllowSession => {
                if !self.started_by_an_agent() && !is_elsewhere {
                    let key = self.setup_key(&setup);
                    self.core.approve_setup(&key, &setup.command);
                }
                self.run_setup(turn, setup)?;
            }
            DecisionKind::Deny => {
                let notice = self.new_item(
                    Some(turn.id.clone()),
                    ItemBody::Notice {
                        level: loft_protocol::NoticeLevel::Warning,
                        text: format!("Worktree setup skipped: `{}`", setup.command),
                    },
                    ItemStatus::Completed,
                )?;
                self.add_note(
                    "[Aere Agents: the person chose not to run this project's worktree setup \
                     command, so dependencies may be missing.]"
                        .to_owned(),
                );
                self.core
                    .commit(vec![Event::ItemUpserted { item: notice }])?;
                self.setup_is_done(Some(turn), &setup)?;
            }
            DecisionKind::DenyAndStop => {
                self.take_back_yes()?;
                self.finish_turn(TurnStatus::Interrupted, None, None)?;
            }
        }
        Ok(())
    }

    const FILES_REQUEST: &'static str = "aere-agents-project-files";

    fn ask_files(&mut self, harness: &dyn Harness, brings: Brings) -> CoreResult<()> {
        let request = crate::project_files::request(
            &self.thread.id,
            self.turn_id(),
            harness,
            &brings,
            &self.thread.workspace,
        );
        let id = request.id.clone();
        self.open_card(request, Self::FILES_REQUEST.to_owned())?;
        self.files_asked = Some((id, brings));
        Ok(())
    }

    /// The person answered whether the project's files may have their say.
    fn answer_files(
        &mut self,
        brings: Brings,
        decision: DecisionKind,
        is_elsewhere: bool,
    ) -> CoreResult<Response> {
        self.resolve_request_with(Self::FILES_REQUEST, Some(decision), None)?;
        self.files_asked = None;
        let Some(turn) = self.turn.clone() else {
            return Ok(Response::Ok);
        };
        let went_on = self.after_files_asked(&turn, brings, decision, is_elsewhere);
        self.or_fails(went_on)
    }

    fn after_files_asked(
        &mut self,
        turn: &Turn,
        brings: Brings,
        decision: DecisionKind,
        is_elsewhere: bool,
    ) -> CoreResult<()> {
        let leaves_out = self
            .core
            .harness(&self.thread.harness)
            .is_some_and(|h| brings.can_be_left_out(&*h, &self.thread.workspace));
        match decision {
            DecisionKind::AllowOnce | DecisionKind::AllowSession => {
                if !is_elsewhere {
                    let works_on = self.core.works_on(&self.thread);
                    self.core
                        .approve_all(&works_on, &self.thread.harness, &brings);
                }
                for filter in &brings.filters {
                    self.core.allow_filter(&filter.driver, !is_elsewhere);
                }
                self.files_answered.add(&self.thread.harness, &brings, true);
                // Once more: the files may have changed while it was asked.
                self.capture_checkpoint(turn, true);
            }
            DecisionKind::Deny if leaves_out => {
                let text = match (brings.own.is_empty(), brings.given.is_empty()) {
                    (true, true) => "Git goes without the settings you were asked about",
                    (false, true) => "Started without this project's settings for the agent",
                    (false, false) => {
                        "Started without this project's settings for the agent, and without the \
                         folders and skills you were asked about"
                    }
                    (true, _) => "Started without the folders and skills you were asked about",
                };
                let notice = self.new_item(
                    self.turn_id(),
                    ItemBody::Notice {
                        level: loft_protocol::NoticeLevel::Warning,
                        text: text.into(),
                    },
                    ItemStatus::Completed,
                )?;
                self.core
                    .commit(vec![Event::ItemUpserted { item: notice }])?;
                self.files_answered
                    .add(&self.thread.harness, &brings, false);
                self.capture_checkpoint(turn, true);
            }
            DecisionKind::Deny | DecisionKind::DenyAndStop => {
                self.take_back_yes()?;
                self.finish_turn(TurnStatus::Interrupted, None, None)?;
            }
        }
        Ok(())
    }

    fn run_setup(&mut self, turn: &Turn, setup: Setup) -> CoreResult<()> {
        let cmd = setup.command.clone();
        let item = self.new_item(
            Some(turn.id.clone()),
            ItemBody::Notice {
                level: loft_protocol::NoticeLevel::Info,
                text: format!("Setting up the worktree: `{cmd}`…"),
            },
            ItemStatus::InProgress,
        )?;
        let item_id = item.id.clone();
        let item_for_state = item_id.clone();
        self.core.commit(vec![Event::ItemUpserted { item }])?;
        let env = self.core.env();
        // A login shell, so the script sees what the user's terminal does;
        // `cmd /C` on Windows.
        let (shell, flag) = if cfg!(windows) {
            ("cmd.exe".to_owned(), "/C")
        } else {
            let shell = env
                .get("SHELL")
                .cloned()
                .unwrap_or_else(|| "/bin/sh".into());
            (shell, "-lc")
        };
        let cwd = self.setup_place(&setup);
        let tx = self.self_tx.clone();
        let turn_id = turn.id.clone();
        // Dropped, it ends.
        let mut runs = tokio::task::JoinSet::new();
        let (core, thread) = (self.core.clone(), self.thread.id.clone());
        runs.spawn(async move {
            let started = std::time::Instant::now();
            let mut run = tokio::process::Command::new(&shell);
            run.args([flag, &cmd])
                .current_dir(&cwd)
                .env_clear()
                .envs(env.iter())
                .stdin(std::process::Stdio::null());
            let limit = std::time::Duration::from_secs(15 * 60);
            let started_as = |pid| core.recorded(pid, crate::SETUP, &thread);
            let ran = loft_harness::process::output_of(&mut run, limit, started_as);
            let (ok, text) = match ran.await {
                Ok(Some(out)) if out.status.success() => (
                    true,
                    format!(
                        "Worktree set up: `{cmd}` ({:.1}s)",
                        started.elapsed().as_secs_f64()
                    ),
                ),
                Ok(Some(out)) => {
                    let all = format!(
                        "{}{}",
                        String::from_utf8_lossy(&out.stdout),
                        String::from_utf8_lossy(&out.stderr)
                    );
                    let tail: Vec<&str> = all.lines().rev().take(12).collect();
                    let tail: Vec<&str> = tail.into_iter().rev().collect();
                    (
                        false,
                        format!(
                            "Setup failed ({}): `{cmd}`\n{}",
                            out.status,
                            tail.join("\n")
                        ),
                    )
                }
                Err(err) => (false, format!("Setup couldn't start: `{cmd}`: {err}")),
                Ok(None) => (false, format!("Setup timed out after 15 minutes: `{cmd}`")),
            };
            if let Some(tx) = tx.upgrade() {
                let _ = tx.send(ThreadCmd::SetupDone {
                    turn_id,
                    item_id,
                    ok,
                    text,
                });
            }
        });
        self.setup = SetupPhase::Running {
            item: item_for_state,
            setup,
            runs,
        };
        Ok(())
    }

    fn on_setup_done(&mut self, turn_id: TurnId, item_id: ItemId, ok: bool, text: String) {
        self.setup_says(&item_id, ok, text.clone());
        // One that was stopped as it ended says nothing about the next.
        if matches!(&self.setup, SetupPhase::Running { item, .. } if item != &item_id) {
            return;
        }
        let ran = self.setup.take_running().map(|(_, setup)| setup);
        // Stopped while setting up: nothing more to do.
        let turn = self.turn.clone().filter(|t| t.id == turn_id);
        let turn = turn.filter(|_| self.prompt.has_start());
        if !ok && turn.is_some() {
            // The agent goes ahead, but knows the environment may be incomplete.
            self.add_note(format!(
                "[Aere Agents: the worktree setup command failed, so dependencies may be missing.]\n{text}"
            ));
        }
        let Some(ran) = ran else {
            return;
        };
        let went_on = self.setup_is_done(turn.as_ref(), &ran);
        if let Err(err) = self.or_fails(went_on) {
            tracing::error!(thread = %self.thread.id, err = %err.message, "end a turn that couldn't begin");
        }
    }

    fn capture_checkpoint(&self, turn: &Turn, before: bool) {
        let dir = std::path::PathBuf::from(&self.thread.cwd);
        let ref_name = format!(
            "{}/{}/{}-{}",
            loft_git::REF_PREFIX,
            self.thread.id,
            turn.ordinal,
            if before { "before" } else { "after" }
        );
        let message = format!(
            "Aere Agents checkpoint: thread {} turn {} ({})",
            self.thread.id,
            turn.ordinal,
            if before { "before" } else { "after" }
        );
        let tx = self.self_tx.clone();
        let turn_id = turn.id.clone();
        let thread = self.thread.clone();
        // What was allowed just now is as it should be from the start.
        let fills_in = (before && self.session.is_none()).then(|| self.core.clone());
        let start = turn.checkpoint_before.clone().filter(|_| !before);
        tokio::spawn(async move {
            let (sha, changes) = tokio::task::spawn_blocking(move || {
                loft_git::repo_root(&dir)?;
                let _lets = git_filters::by_mode(&thread);
                if let Some(core) = fills_in {
                    // (Said when the agent starts, if it fails.)
                    git_filters::fill_in(&core.all_copies(&thread));
                }
                let sha = match loft_git::checkpoint(&dir, &ref_name, &message) {
                    Ok(sha) => sha,
                    Err(err) => {
                        tracing::warn!(%err, "checkpoint failed");
                        return None;
                    }
                };
                // What the turn changed, for its "changed files" card.
                let changes = start.and_then(|start| {
                    loft_git::turn_diff(&dir, &start, &sha, false)
                        .inspect_err(|err| tracing::warn!(%err, "turn diff stat failed"))
                        .ok()
                        .map(|d| d.files.into_iter().map(file_stat).collect())
                });
                Some((Some(sha), changes))
            })
            .await
            .ok()
            .flatten()
            .unwrap_or((None, None));
            if let Some(tx) = tx.upgrade() {
                let _ = tx.send(ThreadCmd::Checkpoint {
                    turn_id,
                    before,
                    sha,
                    changes,
                });
            }
        });
    }

    fn on_checkpoint(
        &mut self,
        turn_id: TurnId,
        before: bool,
        sha: Option<String>,
        changes: Option<Vec<loft_protocol::DiffFileStat>>,
    ) {
        if before {
            let Some(turn) = self.turn.as_mut().filter(|t| t.id == turn_id) else {
                return;
            };
            if sha.is_some() {
                turn.checkpoint_before = sha;
                let turn = turn.clone();
                let _ = self.core.commit(vec![Event::TurnUpdated { turn }]);
            }
            // The copy of a folder that came since then is set up first.
            let turn = self.turn.clone().filter(|_| self.prompt.has_start());
            if let Some((turn, _)) = turn.zip(self.added_setup()) {
                let went_on = self.set_up(&turn);
                if let Err(err) = self.or_fails(went_on) {
                    tracing::error!(thread = %self.thread.id, err = %err.message, "end a turn that couldn't begin");
                }
                return;
            }
            self.send_pending();
        } else if let Some(sha) = sha {
            let turn = self
                .core
                .with_store(|s| s.turns(&self.thread.id))
                .ok()
                .and_then(|turns| turns.into_iter().find(|t| t.id == turn_id));
            if let Some(mut turn) = turn {
                turn.checkpoint_after = Some(sha);
                turn.changes = changes;
                let _ = self.core.commit(vec![Event::TurnUpdated { turn }]);
            }
        }
    }

    /// Send the turn's first prompt, once the agent runs: the person may have
    /// to be asked about the project's files first.
    fn send_pending(&mut self) {
        if !self.prompt.has_start() || self.holds_prompt() {
            return;
        }
        let asks = self.ensure_session().and_then(|brings| {
            let Some(brings) = brings else {
                return Ok(false);
            };
            let harness = self
                .core
                .harness(&self.thread.harness)
                .ok_or_else(|| ErrorBody::new(ErrorCode::Harness, "the agent is not available"))?;
            self.ask_files(&*harness, brings).map(|()| true)
        });
        match asks {
            Ok(false) => {}
            Ok(true) => return,
            Err(err) => {
                let _ = self.finish_turn(TurnStatus::Failed, None, Some(err.message));
                return;
            }
        }
        let Some((text, attachments)) = self.prompt.take_start() else {
            return;
        };
        // A note waits for the user's message, not `/compact`.
        let note = if self.prompt.has_after_compact() {
            None
        } else {
            self.pending_note.take()
        };
        self.start_prompt(text, attachments, note);
    }

    /// Send `text` to the agent as the running turn's prompt (after `note`).
    fn start_prompt(
        &mut self,
        text: String,
        attachments: Vec<AttachmentRef>,
        note: Option<String>,
    ) {
        // (A compaction before it may have.)
        self.turn_started.set(false);
        let handoff = self.pending_handoff_ctx.take();
        self.unheard.clone_from(&note);
        let name_for = (self.title_state.has_given()
            && self.turn.as_ref().is_some_and(|t| t.ordinal == 1)
            && !self.core.config().titles.generate)
            .then(|| text.clone());
        // The summary belongs to the fork, not its composer. Read the
        // saved item here so it survives a restart before the first send.
        // Keep including it after a failed first turn; once a turn has
        // completed the provider's session carries the context forward.
        // Skip when a cross-harness handoff already carries inherited context.
        let context = if handoff.is_none() && self.handoff_pending.is() && !text.starts_with('/') {
            self.core.with_store(|s| {
                let turns = s.turns(&self.thread.id)?;
                let items = s.items(&self.thread.id)?;
                let delivered = items.iter().any(|i| {
                    matches!(&i.body, ItemBody::UserMessage { text, .. } if !text.starts_with('/'))
                        && turns.iter().any(|t| {
                            i.turn_id.as_ref() == Some(&t.id) && t.status == TurnStatus::Completed
                        })
                });
                Ok((!delivered)
                    .then(|| {
                        items.into_iter().find_map(|i| match i.body {
                            ItemBody::ContextSummary { text } => Some(text),
                            _ => None,
                        })
                    })
                    .flatten())
            })
        } else {
            Ok(None)
        };
        if !text.starts_with('/') && matches!(&context, Ok(None)) {
            self.handoff_pending.set(false);
        }
        let text = match note {
            Some(note) => format!("{note}\n\n{text}"),
            None => text,
        };
        let text = match context {
            Ok(Some(context)) => format!("{context}\n\n## Next message\n{text}"),
            Ok(None) => text,
            Err(err) => {
                let _ = self.finish_turn(TurnStatus::Failed, None, Some(err.message));
                return;
            }
        };
        let (text, images) = crate::agent_input(text, attachments);
        let beside = self.machines_to_tell();
        // Not ahead of a compaction, which would leave nothing of it.
        let yes = if self.goes_ahead.is() && !self.prompt.has_after_compact() {
            match self.say_allowed() {
                Ok(yes) => yes,
                Err(err) => {
                    let _ = self.finish_turn(TurnStatus::Failed, None, Some(err.message));
                    return;
                }
            }
        } else {
            Vec::new()
        };
        let sent = self.session.as_ref().is_some_and(|s| {
            s.commands
                .send(SessionCommand::StartTurn(TurnInput {
                    text,
                    images,
                    allowed: held::approvals(&yes),
                    beside,
                    handoff,
                    name_for,
                }))
                .is_ok()
        });
        self.unprompted &= !sent;
        if !sent {
            if let Err(err) = self.unsay(yes) {
                tracing::error!(thread = %self.thread.id, err = %err.message, "keep what was allowed");
            }
            let _ = self.finish_turn(
                TurnStatus::Failed,
                None,
                Some("The agent session closed before the turn started.".into()),
            );
        } else {
            self.yes_on_its_way.extend(yes);
        }
    }

    /// Why a message now should compact the conversation first, if it
    /// should: on (`threads.compact_when_idle`), an agent that can, idle
    /// past the prompt cache, and a context worth shrinking.
    fn idle_compaction(&self, now: i64) -> Option<String> {
        let cfg = self.core.config().threads;
        if !cfg.compact_when_idle
            || self.thread.native_session_id.is_none()
            || !self
                .core
                .harness(&self.thread.harness)
                .is_some_and(|h| h.capabilities().compact)
        {
            return None;
        }
        let turns = self.core.with_store(|s| s.turns(&self.thread.id)).ok()?;
        let own_turns: Vec<&Turn> = turns
            .iter()
            .filter(|t| t.harness.as_ref().unwrap_or(&self.thread.harness) == &self.thread.harness)
            .collect();
        let idle_ms = now - own_turns.last()?.ended_at_ms?;
        if idle_ms < i64::from(cfg.compact_idle_minutes) * 60_000 {
            return None;
        }
        let tokens = own_turns.iter().rev().find_map(|t| t.context)?.tokens;
        if tokens < cfg.compact_min_tokens.max(1) {
            return None;
        }
        Some(format!(
            "Compacting first: idle for {}, {} tokens in context",
            idle_for(idle_ms),
            short_tokens(tokens)
        ))
    }

    /// The compaction before a held message ended: send the message.
    fn after_compaction(
        &mut self,
        status: TurnStatus,
        error: Option<String>,
        text: String,
        attachments: Vec<AttachmentRef>,
    ) {
        if status != TurnStatus::Completed {
            let why = error.unwrap_or_else(|| "the agent didn't say why".into());
            let text = format!("Couldn't compact ({why}); sending the message as it is");
            let level = loft_protocol::NoticeLevel::Warning;
            let notice = ItemBody::Notice { level, text };
            let written = self
                .new_item(self.turn_id(), notice, ItemStatus::Completed)
                .and_then(|item| self.core.commit(vec![Event::ItemUpserted { item }]));
            if let Err(err) = written {
                // The message goes all the same.
                tracing::warn!(thread = %self.thread.id, err = %err.message, "say that it wasn't compacted");
            }
        }
        if self.waits_for.is_some()
            && let Some(turn) = &self.turn
        {
            // Not to this agent any more.
            self.prompt = Prompt::Waiting((text, attachments));
            self.capture_checkpoint(turn, true);
            return;
        }
        if self.holds_prompt() {
            return;
        }
        let note = self.pending_note.take();
        self.start_prompt(text, attachments, note);
    }

    /// Whether the thread was allowed more than who wrote the message has
    /// while that was still on its way to the agent (behind a card, or a
    /// setup), or its project was put away. It is back in line then, and
    /// waits for the person.
    fn holds_prompt(&mut self) -> bool {
        let is_put_away = self.core.is_put_away(&self.thread);
        let turn = self.turn.as_ref();
        let Some(turn) = turn.filter(|t| is_put_away || self.is_too_much(t.most.as_ref())) else {
            return false;
        };
        // (What the person sent on by hand has its writer's limit again.)
        let writers = self.writers.iter().map(|(_, by)| by);
        let most = crate::agent_limits::lowest(writers.chain(&turn.most));
        let id = turn.id.clone();
        // What they allowed goes only with its own message, not in this one.
        let asked = self.goes_ahead.take().then(|| self.ask_again(Some(&id)));
        let asked = asked.unwrap_or_else(|| Ok(Vec::new()));
        let asked = asked.and_then(|again| match again.is_empty() {
            true => Ok(()),
            false => self.core.commit(again).map(|_| ()),
        });
        let prompt = asked.and_then(|()| self.core.turn_prompt(&self.thread.id, &id));
        let ended = match prompt {
            Ok(message) => {
                // An agent that was to go on for another one keeps the chat:
                // once the person sends the message, it does.
                self.thread.left = None;
                let is_held = self.is_too_much(most.as_ref());
                let message = self.queued(Outgoing { most, ..message });
                self.queue.insert(0, message);
                self.queue[0].is_held = is_held;
                self.goes_back = true;
                let why = if is_held {
                    projects::HELD
                } else {
                    crate::named_projects::ARCHIVED
                };
                self.finish_turn(TurnStatus::Interrupted, None, Some(why.to_owned()))
            }
            Err(err) => self.finish_turn(TurnStatus::Failed, None, Some(err.message)),
        };
        if let Err(err) = ended {
            tracing::error!(thread = %self.thread.id, err = %err.message, "hold a message back");
        }
        true
    }

    fn respond(
        &mut self,
        request_id: RequestId,
        decision: DecisionKind,
        answer: Option<loft_protocol::RequestReply>,
        step: Option<StepDone>,
        is_elsewhere: bool,
    ) -> CoreResult<Response> {
        if !self.requests.contains_key(&request_id)
            && let Some(asked) = self.asked_person(&request_id)?
        {
            return self.answer_person_asked(asked, decision, answer, step);
        }
        if !self.requests.contains_key(&request_id)
            && let Some(asked) = self.asked_change(&request_id)?
        {
            return self.answer_change(asked, decision, step);
        }
        if !self.requests.contains_key(&request_id)
            && let Some(held) = self.open_request(&request_id)?.filter(|r| r.is_held())
        {
            return self.answer_held(held, decision, step);
        }
        if !self.requests.contains_key(&request_id)
            && let Some(asked) = self.open_request(&request_id)?
            && let Some(on) = asked.on_machine()
        {
            return self.answer_machine(asked, &on, decision, step);
        }
        if !self.requests.contains_key(&request_id)
            && let Some(mut asked) = self.open_request(&request_id)?
            && asked.is_notify_person()
        {
            if !asked.options.contains(&decision) {
                return Err(ErrorBody::new(
                    ErrorCode::BadRequest,
                    "this answer was not among the choices",
                ));
            }
            let id = asked.id.clone();
            asked.status = RequestStatus::Resolved;
            asked.decision = Some(decision);
            if let Err(err) = self
                .core
                .commit_step(vec![Event::RequestUpdated { request: asked }], step)
            {
                self.core.answer_notify(&id, DecisionKind::Deny);
                return Err(err);
            }
            self.core.answer_notify(&id, decision);
            return Ok(Response::Ok);
        }
        if let Some(setup) = self.setup.setup_for(&request_id) {
            return self.answer_setup(setup, decision, is_elsewhere);
        }
        if let Some((id, brings)) = &self.files_asked
            && *id == request_id
        {
            let brings = brings.clone();
            return self.answer_files(brings, decision, is_elsewhere);
        }
        let native = self
            .requests
            .get(&request_id)
            .cloned()
            .ok_or_else(|| ErrorBody::new(ErrorCode::NotFound, "request is not open"))?;
        let request = self
            .find_open_request(&native)?
            .ok_or_else(|| ErrorBody::new(ErrorCode::NotFound, "request is not open"))?;
        // A yes the card didn't offer would be taken for some other yes.
        if matches!(
            decision,
            DecisionKind::AllowOnce | DecisionKind::AllowSession
        ) && !request.options.contains(&decision)
        {
            return Err(ErrorBody::new(
                ErrorCode::BadRequest,
                "this answer was not among the choices",
            ));
        }
        if self.agent_asked.contains_key(&native) {
            self.resolve_request(&native, Some(decision))?;
            if let Some(decided) = self.agent_asked.remove(&native) {
                decided(decision);
            }
            return Ok(Response::Ok);
        }
        if self.secret_asked.contains_key(&native) {
            if matches!(decision, DecisionKind::Deny | DecisionKind::DenyAndStop) {
                return self.submit_secret(request_id, None);
            }
            return Err(ErrorBody::new(
                ErrorCode::BadRequest,
                "secret requests must be answered with submit_secret",
            ));
        }
        let commands = self
            .session
            .as_ref()
            .map(|session| session.commands.clone())
            .ok_or_else(|| ErrorBody::new(ErrorCode::Conflict, ANSWER_NOT_SENT))?;
        let plan = request.kind == RequestKind::Plan;
        // Written down first: an answer the agent has can't be given again.
        self.resolve_request_with(&native, Some(decision), answer.clone())?;
        let told = commands.send(SessionCommand::Respond {
            native_request_id: native.clone(),
            decision,
            reply: answer,
        });
        if decision == DecisionKind::DenyAndStop {
            self.take_back_yes()?;
        }
        if told.is_err() {
            self.wasnt_told(&request_id);
            return Err(ErrorBody::new(ErrorCode::Conflict, ANSWER_NOT_SENT));
        }
        // An approved plan ends planning: the thread leaves read-only mode
        // (edits asked about, or accepted with "approve & accept edits").
        if plan {
            let mode = match decision {
                DecisionKind::AllowSession => Some(PermissionMode::AcceptEdits),
                DecisionKind::AllowOnce => Some(PermissionMode::AskAll),
                _ => None,
            };
            let current = self.thread.permission_mode;
            // One of unknown reach isn't for planning.
            let keep = self.thread.mode_unsure
                || (current.is_some() && current == mode)
                || matches!(
                    current,
                    Some(PermissionMode::Auto | PermissionMode::FullAccess)
                )
                || (current == Some(PermissionMode::AcceptEdits)
                    && mode == Some(PermissionMode::AskAll));
            if let Some(mode) = mode.filter(|_| !keep) {
                self.set_picked(Picked {
                    level: Some(mode),
                    ..Default::default()
                });
                self.save_thread()?;
                self.holds_others();
            }
            // The agent leaves plan mode for the thread's mode (one it
            // entered planning from on its own, e.g. Full access, stays).
            if mode.is_some()
                && let Some(s) = &self.session
            {
                let back = SessionCommand::SetPermissionMode(self.picked());
                let _ = s.commands.send(back);
            }
        }
        Ok(Response::Ok)
    }

    /// The thread's mode.
    fn picked(&self) -> Picked {
        low_usage::mode_of_thread(&self.thread)
    }

    fn set_picked(&mut self, picked: Picked) {
        self.thread.permission_mode = picked.level;
        self.thread.mode_id = picked.id;
        self.thread.mode_open = picked.open;
        self.thread.mode_unsure = picked.unsure;
    }

    /// Whether `thread`'s agent ran in a mode that is no longer picked.
    fn left_mode(&self, thread: &Thread) -> bool {
        let session = thread.harness_sessions.get(self.thread.harness.as_str());
        session.is_some_and(|s| s.left_mode)
    }

    /// For a native fork's first session: what it goes on from.
    fn native_fork_source(&self) -> Option<ForkSource> {
        self.core.native_fork_source(&self.thread)
    }

    /// `ThreadCmd::KeepSource`
    fn keep_source(&mut self, source: ForkSource) -> CoreResult<Response> {
        let is_its = |parent: &&mut loft_protocol::ThreadParent| {
            // (Its first turn may be done meanwhile.)
            parent.source.is_some() || self.thread.native_session_id.is_none()
        };
        if let Some(parent) = self.thread.parent.as_mut().filter(is_its) {
            let before = parent.source.replace(Box::new(source));
            if let Err(err) = self.save_quietly() {
                if let Some(parent) = self.thread.parent.as_mut() {
                    parent.source = before;
                }
                return Err(err);
            }
        }
        Ok(Response::Ok)
    }

    /// A native fork gets a message for an agent that has no session to go on
    /// from: it is told what was said in the chat this is from.
    fn bring_what_was_said(&mut self) -> CoreResult<()> {
        let agent = self.thread.harness.as_str();
        let has_session = self.thread.native_session_id.is_some()
            || (self.thread.harness_sessions.get(agent))
                .is_some_and(|s| s.native_session_id.is_some());
        let parent = self.thread.parent.as_ref();
        if !parent.is_some_and(|p| p.kind == ForkKind::Native)
            || has_session
            || self.native_fork_source().is_some()
        {
            return Ok(());
        }
        // (Once for each fork.)
        if let Some(text) = self.core.inherited(&self.thread, false)? {
            self.core.add_summary(&self.thread.id, text)?;
        }
        self.handoff_pending.set(true);
        Ok(())
    }

    /// Looks up what the project's files bring for the agent, when it may be
    /// started now. That can take a while: beside the other threads' work.
    async fn find_files(&mut self) {
        if self.session.is_some() {
            return;
        }
        let Some(harness) = self.core.harness(&self.thread.harness) else {
            return;
        };
        self.core.know_models_for(&self.thread).await;
        let (core, cwd) = (self.core.clone(), self.thread.cwd.clone());
        let works_on = core.works_on(&self.thread);
        let answers = self.files_answered.clone();
        let thread = self.as_it_starts();
        let find = move || {
            let brought = core.project_files(&*harness, Path::new(&cwd), &thread.workspace);
            let gives = core.given(&*harness, &thread, &works_on, &answers);
            let _lets = git_filters::by_mode(&thread);
            let failed = git_filters::fill_in(&core.all_copies(&thread));
            let filters = git_filters::of(&thread);
            ((harness.id(), cwd, brought, gives, filters), failed)
        };
        let Ok((found, failed)) = tokio::task::spawn_blocking(find).await else {
            self.files_found = None;
            return;
        };
        self.files_found = Some(found);
        if let Some(text) = failed.filter(|text| self.warned.insert(text.clone())) {
            self.say(text);
        }
    }

    /// Starts the agent, unless it runs. What the project's files bring for
    /// it comes back when the person has to be asked about that first: then
    /// it isn't started.
    fn ensure_session(&mut self) -> CoreResult<Option<Brings>> {
        if self.session.is_some() {
            return Ok(None);
        }
        self.is_ready.set(false);
        self.session_began = std::time::Instant::now();
        let harness = self.core.harness(&self.thread.harness).ok_or_else(|| {
            ErrorBody::new(
                ErrorCode::Harness,
                format!("harness `{}` is not available", self.thread.harness),
            )
        })?;
        self.core.check_place(&self.thread)?;
        let full = self.thread.permission_mode == Some(PermissionMode::FullAccess);
        let id = &self.thread.harness;
        let found = self.files_found.take();
        let found = found.filter(|(agent, cwd, ..)| agent == id && *cwd == self.thread.cwd);
        let works_on = self.core.works_on(&self.thread);
        let give = || {
            let answers = &self.files_answered;
            let thread = self.as_it_starts();
            self.core.given(&*harness, &thread, &works_on, answers)
        };
        let (own, mut gives, mut filters) = match found {
            Some((_, _, brought, gives, filters)) => (brought, gives, filters),
            None => (
                self.core.project_files(
                    &*harness,
                    Path::new(&self.thread.cwd),
                    &self.thread.workspace,
                ),
                give(),
                git_filters::of(&self.thread),
            ),
        };
        let answer = |brought: &[Brought]| {
            let here = &self.files_answered;
            self.core.files_answer(&works_on, id, here, brought)
        };
        if gives.brings.iter().any(|list| answer(list) == Some(true)) {
            // Agreed to since it was looked up.
            gives = give();
        }
        let to_own = match own.is_empty() {
            true => Some(true),
            false => answer(&own),
        };
        let mut given = std::mem::take(&mut gives.brings);
        let is_without = given.iter().any(|list| answer(list) == Some(false));
        given.retain(|list| answer(list).is_none());
        let project_files = match to_own {
            _ if own.is_empty() => ProjectFiles::BringNothing,
            Some(false) => ProjectFiles::LeftOut,
            _ => ProjectFiles::Allowed,
        };
        filters.retain(|f| !full && !f.driver.may_run() && !self.files_answered.has(f));
        let asks = Brings {
            own: if to_own.is_none() { own } else { Vec::new() },
            given,
            filters,
        };
        // The agent could run all of it anyway with full access.
        let by_mode = !asks.is_empty();
        if by_mode && !full {
            return Ok(Some(asks));
        }
        self.files_answered.used();
        let mut changed = false;
        if !self.thread.own_model
            && let Some(model) = (self.core).projects_model(&self.thread, &self.thread.harness)
            && self.thread.model != model
        {
            self.thread.model = model;
            changed = true;
        }
        let launch_effort = if self.thread.effort_inherited {
            if let Some(next) = self
                .core
                .projects_effort(&self.thread, &self.thread.harness)
            {
                if self.thread.effort != next {
                    self.thread.effort = next.clone();
                    changed = true;
                }
                next
            } else {
                self.core.validated_explicit_effort(
                    &self.thread,
                    &self.thread.harness,
                    self.thread.effort.as_deref(),
                )
            }
        } else {
            // Explicit or legacy preserved effort: validate against live metadata
            // for the final launch model, omitting from `SessionConfig` if
            // unvalidated while keeping `self.thread.effort` preserved.
            self.core.validated_explicit_effort(
                &self.thread,
                &self.thread.harness,
                self.thread.effort.as_deref(),
            )
        };
        if changed {
            self.save_thread()?;
        }
        let mut folders = StartedWith::default();
        let given = match is_without {
            true => {
                let all = gives.given.folders.into_iter();
                let left_out = all.filter(|folder| !gives.without.folders.contains(folder));
                folders.left_out = left_out.collect();
                gives.without
            }
            false => gives.given,
        };
        folders.folders = given.folders.clone();
        folders.agent = self.thread.harness.0.clone();
        // (It has the project's own of a name, whatever its settings say.)
        let ours = gives.tools.iter().map(|(name, _)| name.clone());
        folders.without = given.without.clone();
        folders.without.servers.extend(ours);
        if harness.takes().instructions == Some(Words::Text) {
            self.keep_instructions(given.instructions.as_ref().map(|i| i.text.as_str()));
        }
        // Which other machines there are, whatever the setting of the note below.
        let (machines, mark) = (self.thread.harness.as_str() == HarnessId::CODEX)
            .then(|| self.core.codex_machines())
            .flatten()
            .unzip();
        self.begins_with_machines(mark);
        let opts = self.core.opts();
        let base_env = self.core.env();
        let hcfg = crate::harness_config(&self.core.config(), &self.thread.harness);
        let new_session_id = (self.thread.native_session_id.is_none()
            && harness.capabilities().client_session_id)
            .then(|| uuid::Uuid::new_v4().to_string());
        let fork = self.native_fork_source();
        self.is_forking.set(fork.is_some());
        let forks_mode = fork.as_ref().is_some_and(|source| source.had_mode);
        let (fork_from, fork_at) = fork
            .map(|source| (source.native_session_id, source.native_turn))
            .unzip();
        let fork_at = fork_at.flatten();
        let is_picked = self.thread.permission_mode.is_some() && !self.thread.mode_open;
        let left_mode = !is_picked && (forks_mode || self.left_mode(&self.thread));
        if forks_mode {
            // This session may end before the agent is told. Saved with the
            // conversation's id.
            let entry = self.thread.harness_sessions.entry(harness.id().0);
            entry.or_default().left_mode = true;
        }
        let begins = self.thread.native_session_id.is_none();
        // Codex keeps the notes our tools come with from its model; the
        // user can have them said to it here. Every other agent reads them.
        let standing_note = (self.thread.harness.as_str() == HarnessId::CODEX
            && opts.mcp_bridge.is_some()
            && self.core.config().threads.codex_note)
            .then(|| {
                self.core
                    .seat(&self.thread)
                    .note_for_codex(self.core.config().projects.answer_others)
            })
            .flatten();
        let standing_note = match (standing_note, machines) {
            (Some(note), Some(line)) => Some(format!("{note}\n\n{line}")),
            (note, line) => note.or(line),
        };
        // Only agents that are given our tools need one.
        let key = (opts.mcp_bridge.is_some()).then(|| self.core.agent_keys.issue(&self.thread.id));
        if key.is_some() {
            let env = crate::agent_env(&base_env, &hcfg);
            self.core.give_skills(&self.thread, &env);
        }
        let mut env = crate::session_env(
            &base_env,
            &hcfg,
            opts.mcp_bridge.as_ref(),
            &self.thread.id,
            key.as_ref(),
        );
        self.core.add_keys(&self.thread.harness, &mut env);
        let cfg = SessionConfig {
            thread_label: self.thread.id.to_string(),
            cwd: self.thread.cwd.clone().into(),
            model: self.thread.model.clone(),
            effort: launch_effort,
            permission_mode: self.thread.permission_mode,
            mode_id: self.thread.mode_id.clone(),
            mode_open: self.thread.mode_open,
            modes: self.core.modes(&self.thread.harness),
            own_mode: self
                .thread
                .harness_sessions
                .get(self.thread.harness.as_str())
                .and_then(|s| s.own_mode.clone()),
            left_mode,
            resume: self.thread.native_session_id.clone(),
            new_session_id: new_session_id.clone(),
            fork_from,
            fork_at,
            env: std::sync::Arc::new(env),
            binary: (hcfg.path != "auto").then(|| hcfg.path.clone().into()),
            extra_args: hcfg.extra_args.clone(),
            mcp_servers: opts
                .mcp_bridge
                .as_ref()
                .map(|b| {
                    // Each is this program, which has only the session's key.
                    let server = |name: &str, args: &[&str]| loft_harness::McpServer {
                        name: name.into(),
                        command: b.exe.to_string_lossy().into_owned(),
                        args: (args.iter().map(|arg| (*arg).to_owned()))
                            .chain(["--home".into(), b.home.to_string_lossy().into_owned()])
                            .collect(),
                        env: vec![crate::SESSION_PASS_ENV.into()],
                    };
                    let ours = server(
                        crate::OUR_SERVER,
                        &["mcp", "--thread", self.thread.id.as_str()],
                    );
                    let tools = gives.tools.iter();
                    let tools = tools.map(|(name, id)| server(name, &["tool", &id.to_string()]));
                    std::iter::once(ours).chain(tools).collect()
                })
                .unwrap_or_default(),
            // Our own tools (browser panel, thread reading) don't need prompts,
            // where the agent can be told so.
            allowed_tools: if opts.mcp_bridge.is_some() {
                vec![format!("mcp__{}", crate::OUR_SERVER)]
            } else {
                vec![]
            },
            project_files,
            standing_note,
            given,
            private_dir: opts.paths.as_ref().map(|paths| {
                // As the computer names it, behind any link on the way.
                let dir = paths.private_dir();
                loft_config::canonicalize(&dir).unwrap_or(dir)
            }),
        };
        // Before the start: one that is replaced meanwhile is another one.
        let program = self.core.program_of(&self.thread.harness);
        let session = harness
            .open_session(cfg)
            .map_err(|e| ErrorBody::new(ErrorCode::Harness, format!("{e:#}")))?;
        let pid = session.pid;
        if let Some(pid) = pid {
            self.core
                .record_process(pid, self.thread.harness.as_str(), &self.thread.id);
        }
        self.session = Some(session);
        // (Letting go of an old one after this would take the new one along.)
        let given = Some((self.core).agent_has(&self.thread.id, folders, gives.held));
        let agent_there = Some(self.core.agent_came(&self.thread.id));
        let harness = self.thread.harness.clone();
        self.session_state = SessionState::Live(Box::new(LiveSession {
            harness,
            key,
            agent_there,
            pid,
            given,
            program,
            files_by_mode: FilesByMode::from_bool(by_mode),
        }));
        self.unprompted.set(begins);
        self.folders_are_used();
        // Each start would say it again.
        let notices = gives.notices.into_iter().filter(|_| begins);
        for text in notices.chain(gives.says_now) {
            self.on_harness_event(HarnessEvent::Notice {
                level: NoticeLevel::Warning,
                text,
            });
        }
        if let Some(id) = new_session_id {
            // Persist the pre-assigned id right away so a crash can resume it.
            self.thread.native_session_id = Some(id);
            self.save_thread()?;
        }
        Ok(None)
    }

    /// The agent starts with `now` as the project's instructions. In a
    /// conversation that goes on it keeps the ones that began with (Claude
    /// Code 2.1.358 and Codex 0.180.0 do, until they shorten it): it is told
    /// of others with the next message.
    fn keep_instructions(&mut self, now: Option<&str>) {
        let has = |thread: &Thread, agent: &str| {
            let session = thread.harness_sessions.get(agent);
            session.and_then(|s| s.instructions.clone())
        };
        let agent = self.thread.harness.0.clone();
        let goes_on = match self.thread.native_session_id.is_some() {
            true => Some(has(&self.thread, &agent)),
            false => self.native_fork_source().map(|source| source.instructions),
        };
        let print = now.map(crate::project_context::print_of);
        if goes_on.is_some_and(|had| had != print) {
            self.add_note(match now {
                Some(now) => format!(
                    "[Aere Agents: the user changed this project's instructions. These count from \
                     now on, and none from before:]\n{now}\n[Aere Agents: that is all of them.]"
                ),
                None => "[Aere Agents: the user took this project's instructions away. None from \
                         before count any more.]"
                    .to_owned(),
            });
        }
        let session = self.thread.harness_sessions.entry(agent).or_default();
        session.instructions = print;
    }

    /// Codex starts with the machines of `mark` in its instructions. A conversation that begins knows of them by that. One that goes on
    /// knows what it was told, a fork what that was.
    fn begins_with_machines(&mut self, mark: Option<String>) {
        self.machines_instructed.clone_from(&mark);
        if self.thread.harness.as_str() != HarnessId::CODEX
            || self.thread.native_session_id.is_some()
        {
            return;
        }
        self.knows_machines(match self.native_fork_source() {
            Some(source) => source.machines,
            None => mark,
        });
    }

    fn knows_machines(&mut self, mark: Option<String>) {
        let entry = self.thread.harness_sessions.entry(HarnessId::CODEX.into());
        entry.or_default().machines = mark;
    }

    /// Codex (0.180.0) heeds other instructions in a conversation that goes on only once it shortens that. So one that began before a
    /// machine was connected is told of it beside the next message (`TurnInput::beside`), and again once it was shortened with older
    /// instructions.
    fn machines_to_tell(&mut self) -> Option<String> {
        let is_codex = self.thread.harness.as_str() == HarnessId::CODEX;
        // (Only with words of the person's own: that is what they said yes to.)
        if !is_codex || !self.authorship.in_their_words() || self.prompt.has_after_compact() {
            return None;
        }
        let (line, mark) = self.core.codex_machines()?;
        let known = self.thread.harness_sessions.get(HarnessId::CODEX);
        if known.and_then(|its| its.machines.as_ref()) == Some(&mark) {
            return None;
        }
        self.machines_said = Some(mark);
        Some(line)
    }

    /// The agent has shown no sign of having heard the last note.
    fn note_goes_again(&mut self) {
        if let Some(note) = self.unheard.take() {
            self.pending_note = Some(match self.pending_note.take() {
                Some(later) => format!("{note}\n{later}"),
                None => note,
            });
        }
    }

    /// The agent hears of it with the next message.
    fn add_note(&mut self, note: String) {
        self.pending_note = Some(match self.pending_note.take() {
            Some(earlier) => format!("{earlier}\n{note}"),
            None => note,
        });
    }

    async fn stop_session(&mut self) {
        self.rests_soon.set(false);
        self.folders_left.set(false);
        self.say_what_ends("The agent had to start again for its mode.");
        if let Err(err) = self.flush_dirty_before_stop().await {
            tracing::error!(
                thread = %self.thread.id,
                dirty = self.dirty.len(),
                err = %err.message,
                "failed to flush dirty streaming items before stopping session"
            );
        }
        let (harness, pid, mut given) = match self.session_state.close() {
            Some(live) => {
                let live = *live;
                drop(live.key);
                drop(live.agent_there);
                drop(live.program);
                (Some(live.harness), live.pid, live.given)
            }
            None => (None, None, None),
        };
        self.core.session_pays_no_more(&self.thread.id);
        if let Some(session) = self.session.take() {
            let _ = session.commands.send(SessionCommand::Shutdown);
            // Give the adapter a moment to close stdin and stop the child.
            let mut events = session.events;
            let stopped = tokio::time::timeout(self.core.opts().stop_wait, async {
                while let Some(event) = events.recv().await {
                    if let HarnessEvent::ToldAllowed(told) = event {
                        self.yes_was_told(&told);
                    }
                }
            })
            .await;
            if stopped.is_err()
                && let Some(pid) = pid
            {
                // Its adapter hangs too. Forgotten below, nothing else
                // would end it.
                loft_harness::process::signal_group(pid, loft_harness::process::SIGKILL);
            }
            self.core
                .late_agent_ended(&self.thread.project_id, given.take());
            self.yes_not_told.append(&mut self.yes_on_its_way);
            if self.turn.is_none() {
                self.say_not_told();
            }
            self.background_work_gone();
            self.forget_unprompted(harness);
        }
        if let Some(pid) = pid {
            self.core.forget_process(pid);
        }
    }

    /// A conversation that ended before its first message: the agent saved
    /// nothing under its id, so the next session begins one instead of
    /// asking for that. `harness` ran it; the thread may have gone back to
    /// another one, whose conversation stays.
    fn forget_unprompted(&mut self, harness: Option<HarnessId>) {
        if !self.unprompted.take() {
            return;
        }
        let Some(harness) = harness else {
            return;
        };
        if harness == self.thread.harness {
            self.thread.native_session_id = None;
        }
        if let Some(session) = self.thread.harness_sessions.get_mut(harness.as_str()) {
            session.native_session_id = None;
        }
        // Not activity: keep `updated_at_ms` (sidebar order).
        if let Err(err) = self.core.commit(vec![Event::ThreadUpdated {
            thread: self.thread.clone(),
        }]) {
            tracing::warn!(?err, "forget a session without a message");
        }
    }

    // -- harness events -----------------------------------------------------

    fn store_tool_images(&self, images: Vec<loft_harness::ToolImage>) -> Vec<AttachmentRef> {
        self.core.store_images(&self.thread.id, images)
    }

    fn on_harness_event(&mut self, event: HarnessEvent) {
        if let Err(err) = self.apply_harness_event(event) {
            tracing::error!(thread = %self.thread.id, %err, "failed to apply harness event");
        }
    }

    fn apply_harness_event(&mut self, event: HarnessEvent) -> CoreResult<()> {
        if matches!(
            event,
            HarnessEvent::ItemStarted { .. }
                | HarnessEvent::ItemDelta { .. }
                | HarnessEvent::ItemCompleted { .. }
        ) {
            self.unheard = None;
        }
        match event {
            HarnessEvent::ContextUsed(context) => {
                if let Some(turn) = self.turn.as_mut()
                    && turn.context != Some(context)
                {
                    // Keep a window the agent told us before if it doesn't
                    // repeat it every step.
                    let window = context.window.or(turn.context.and_then(|c| c.window));
                    turn.context = Some(loft_protocol::ContextUse { window, ..context });
                    let turn = turn.clone();
                    self.core.commit(vec![Event::TurnUpdated { turn }])?;
                }
            }
            HarnessEvent::TurnMarker { native_turn } => {
                if let Some(turn) = self.turn.as_mut() {
                    turn.native_turn = Some(native_turn);
                }
            }
            HarnessEvent::SessionReady {
                native_session_id,
                model,
                slash_commands,
                models,
            } => {
                self.is_ready.set(true);
                if let Some(place) = &self.place {
                    place.is_loaded();
                }
                let on = model.as_deref().or(self.thread.model.as_deref());
                if self.core.says_plan(&self.thread.harness, on) == SaysPlan::Apart {
                    // (Before its models, which ask what pays for them.)
                    self.core.plan_use.want(&self.thread.harness);
                }
                if !models.is_empty() {
                    self.core.set_models(&self.thread.harness, models);
                }
                let mut changed = false;
                if !slash_commands.is_empty() && self.thread.slash_commands != slash_commands {
                    self.thread.slash_commands = slash_commands;
                    changed = true;
                }
                if !native_session_id.is_empty() {
                    self.has_begun_anew()?;
                }
                if !native_session_id.is_empty()
                    && self.thread.native_session_id.as_deref() != Some(&native_session_id)
                {
                    self.thread.native_session_id = Some(native_session_id.clone());
                    if let Some(entry) = self
                        .thread
                        .harness_sessions
                        .get_mut(self.thread.harness.as_str())
                    {
                        entry.native_session_id = Some(native_session_id);
                    }
                    changed = true;
                }
                if model.is_some() {
                    self.session_model.clone_from(&model);
                }
                if self.thread.model.is_none() && model.is_some() {
                    self.thread.model = model;
                    changed = true;
                }
                if changed {
                    self.save_thread()?;
                }
            }
            HarnessEvent::Pays(pay) => {
                if self.session_matches_harness() {
                    let agent = &self.thread.harness;
                    self.core.session_pays(&self.thread.id, agent, pay);
                }
            }
            HarnessEvent::BackgroundTasks(tasks) => {
                if self.thread.waiting_on != tasks {
                    self.thread.waiting_on = tasks;
                    // Not activity: keep `updated_at_ms` (sidebar order).
                    self.core.commit(vec![Event::ThreadUpdated {
                        thread: self.thread.clone(),
                    }])?;
                }
            }
            HarnessEvent::CommandsAvailable(commands) => {
                self.core.set_commands(&self.thread, commands.clone());
                if self.thread.command_info != commands {
                    self.thread.command_info = commands;
                    // Not activity: keep `updated_at_ms` (sidebar order).
                    self.core.commit(vec![Event::ThreadUpdated {
                        thread: self.thread.clone(),
                    }])?;
                }
            }
            // A turn the agent started itself (Codex working toward a goal):
            // track it like one we started, without a message from the user.
            HarnessEvent::TurnStarted if self.turn.is_none() && !self.prompt.has_start() => {
                self.write_end()?;
                if !self.session_matches_harness() {
                    // The chat went back to another one, and this one ends.
                    return Ok(());
                }
                self.look_is_moot();
                self.look.choosing = None;
                self.carries_on.set(false);
                self.thread.left = None;
                let now = now_ms();
                let (ordinal, turns) = self.core.with_store(|s| {
                    let turns = s.turns(&self.thread.id)?;
                    Ok((s.next_turn_ordinal(&self.thread.id)?, turns))
                })?;
                // It goes on with what it was told last, by whoever did.
                let most = turns.into_iter().next_back().and_then(|turn| turn.most);
                let turn = Turn {
                    id: TurnId::new(),
                    thread_id: self.thread.id.clone(),
                    ordinal,
                    status: TurnStatus::Running,
                    started_at_ms: now,
                    ended_at_ms: None,
                    usage: None,
                    error: None,
                    checkpoint_before: None,
                    checkpoint_after: None,
                    native_turn: None,
                    acted: false,
                    most,
                    changes: None,
                    context: None,
                    model: None,
                    harness: Some(self.thread.harness.clone()),
                };
                self.thread.status = self.at_work();
                self.thread.doing = None;
                self.reported_done.set(false);
                self.live_tool_order.clear();
                self.rest_at = None;
                self.rest_armed_at = None;
                self.thread.updated_at_ms = now;
                self.thread.glance.turn_began_ms = Some(now);
                self.core.sites_turn_ended(&self.thread.id);
                // (First: whoever sees the turn can count on it.)
                let place = self.core.turns.began();
                self.core.commit(vec![
                    Event::TurnStarted { turn: turn.clone() },
                    Event::ThreadUpdated {
                        thread: self.thread.clone(),
                    },
                ])?;
                self.turn = Some(turn);
                self.place = Some(place);
                self.turn_started.set(true);
            }
            HarnessEvent::TurnStarted => {
                if let Some(place) = &self.place {
                    place.is_loaded();
                }
                self.turn_started.set(true);
                self.new_agent_begins(true);
            }
            HarnessEvent::HandoffDelivered { injected } => {
                if let Some((Some(handoff_id), _)) = &self.active_handoff
                    && let Some(mut item) = self.load_item(handoff_id)?
                    && let ItemBody::Handoff { delivery, .. } = &mut item.body
                {
                    *delivery = Some(if injected {
                        HandoffDelivery::Injected
                    } else {
                        HandoffDelivery::Inline
                    });
                    item.updated_at_ms = now_ms();
                    self.core.commit(vec![Event::ItemUpserted { item }])?;
                }
            }
            HarnessEvent::ItemStarted {
                native_id,
                body,
                parent,
            } => {
                // Flush any earlier streaming items before crossing an item/tool boundary.
                if !self.dirty.is_empty() {
                    self.flush_dirty()?;
                }
                let mut item = self.new_item(self.turn_id(), body, ItemStatus::InProgress)?;
                item.parent_id = parent.and_then(|p| {
                    self.items
                        .get(&p)
                        .or_else(|| self.subagents.get(&p))
                        .cloned()
                });
                if matches!(&item.body, ItemBody::ToolCall { tool_kind, .. }
                    if *tool_kind == loft_protocol::ToolKind::Subagent)
                {
                    self.subagents.insert(native_id.clone(), item.id.clone());
                }
                self.left_open.remove(&native_id);
                self.items.insert(native_id.clone(), item.id.clone());
                self.core.live().insert(item.id.clone(), item.clone());
                let is_subagents = item.parent_id.is_some();
                let is_tool = matches!(item.body, ItemBody::ToolCall { .. });
                self.core.commit(vec![Event::ItemUpserted { item }])?;
                if !is_subagents {
                    self.went_on();
                    if is_tool {
                        self.live_tool_order.retain(|id| id != &native_id);
                        self.live_tool_order.push(native_id);
                        self.refresh_live_doing();
                    }
                }
                self.a_step_began();
            }
            HarnessEvent::ItemDelta {
                native_id,
                channel,
                text,
            } => self.on_delta(&native_id, channel, text),
            HarnessEvent::ToolInput {
                native_id,
                mut input,
                partial,
            } => {
                let Some(item_id) = self.items.get(&native_id).cloned() else {
                    return Ok(());
                };
                let Some(mut item) = self.core.live().get(&item_id).cloned() else {
                    return Ok(());
                };
                let ItemBody::ToolCall {
                    tool, input: slot, ..
                } = &mut item.body
                else {
                    return Ok(());
                };
                let view = loft_view::is_tool(tool);
                if partial && let Some(map) = input.as_object_mut() {
                    // Marks an input that isn't all there yet.
                    map.insert(loft_view::PARTIAL.into(), true.into());
                }
                let html = input["html"].as_str().unwrap_or_default().to_owned();
                *slot = input;
                item.updated_at_ms = now_ms();
                self.core.live().insert(item_id.clone(), item.clone());
                // What is half-written stays in memory; the log gets the
                // input once, whole.
                if !partial {
                    if !self.dirty.is_empty() {
                        self.flush_dirty()?;
                    }
                    self.core.commit(vec![Event::ItemUpserted { item }])?;
                }
                if view {
                    self.core
                        .view_written(&self.thread.id, &item_id, html, !partial);
                }
            }
            HarnessEvent::ToolOutput { native_id, result } => {
                let Some(item_id) = self.items.get(&native_id).cloned() else {
                    return Ok(());
                };
                let Some(mut item) = self.core.live().get(&item_id).cloned() else {
                    return Ok(());
                };
                let stored = self.store_tool_images(result.images);
                if let ItemBody::ToolCall {
                    output,
                    is_error,
                    images,
                    ..
                } = &mut item.body
                {
                    *output = Some(result.output);
                    *is_error = result.is_error;
                    if !stored.is_empty() {
                        *images = stored;
                    }
                }
                item.updated_at_ms = now_ms();
                self.core.live().insert(item_id, item.clone());
                if !self.dirty.is_empty() {
                    self.flush_dirty()?;
                }
                self.core.commit(vec![Event::ItemUpserted { item }])?;
            }
            HarnessEvent::ItemReopened { native_id } => {
                let Some(item_id) = self
                    .items
                    .get(&native_id)
                    .or_else(|| self.subagents.get(&native_id))
                    .cloned()
                else {
                    return Ok(());
                };
                let item = match self.core.live().get(&item_id).cloned() {
                    Some(item) => Some(item),
                    None => self.load_item(&item_id)?,
                };
                let Some(mut item) = item else {
                    return Ok(());
                };
                item.status = ItemStatus::InProgress;
                item.updated_at_ms = now_ms();
                self.items.insert(native_id, item_id.clone());
                self.core.live().insert(item_id, item.clone());
                self.core.commit(vec![Event::ItemUpserted { item }])?;
            }
            HarnessEvent::ItemCompleted {
                native_id,
                body,
                tool_result,
                status,
            } => {
                let known = self.items.get(&native_id);
                let Some(item_id) = known.or_else(|| self.left_open.get(&native_id)).cloned()
                else {
                    return Ok(());
                };
                // Flush any *other* dirty streaming items BEFORE removing this
                // completing item from live/dirty state, so a flush failure
                // never drops this item's in-flight state or final upsert.
                if self.dirty.iter().any(|id| id != &item_id) {
                    self.flush_dirty()?;
                }
                let mut item = match self.core.live().remove(&item_id) {
                    Some(item) => item,
                    None => match self.load_item(&item_id)? {
                        Some(item) => item,
                        None => return Ok(()),
                    },
                };
                self.dirty.remove(&item_id);
                if self.dirty.is_empty() {
                    self.flush_at = None;
                    self.flush_retries = 0;
                }
                // Pictures an earlier answer (`ToolOutput`) brought stay
                // unless this one has its own.
                let unsaid = body.is_none();
                let kept = match &item.body {
                    ItemBody::ToolCall { images, .. } => images.clone(),
                    _ => Vec::new(),
                };
                if let Some(body) = body {
                    item.body = body;
                }
                if let (
                    Some(result),
                    ItemBody::ToolCall {
                        output,
                        is_error,
                        images,
                        ..
                    },
                ) = (tool_result, &mut item.body)
                {
                    let stored = self.store_tool_images(result.images);
                    *output = Some(result.output);
                    *is_error = result.is_error;
                    *images = if stored.is_empty() { kept } else { stored };
                    self.left_open.remove(&native_id);
                } else if unsaid && matches!(item.body, ItemBody::ToolCall { .. }) {
                    // What it gave can still come (Codex, whose command was
                    // found to run no more), all of what it streamed too.
                    self.leave_open(native_id.clone(), item_id);
                }
                item.status = status;
                item.updated_at_ms = now_ms();
                let is_top_tool =
                    item.parent_id.is_none() && matches!(item.body, ItemBody::ToolCall { .. });
                let completed_native = is_top_tool.then_some(native_id);
                self.step_ended(&item);
                self.heard(&item);
                self.core.commit(vec![Event::ItemUpserted { item }])?;
                if let Some(done) = completed_native {
                    self.live_tool_order.retain(|id| id != &done);
                    self.refresh_live_doing();
                }
            }
            HarnessEvent::RequestOpened {
                native_id,
                kind,
                title,
                detail,
                options,
                related_item,
            } => {
                let mut request = RuntimeRequest {
                    id: RequestId::new(),
                    thread_id: self.thread.id.clone(),
                    turn_id: self.turn_id(),
                    item_id: related_item.and_then(|n| self.items.get(&n).cloned()),
                    kind,
                    title,
                    detail,
                    options,
                    status: RequestStatus::Open,
                    decision: None,
                    opened_at_ms: now_ms(),
                    reply: None,
                };
                let here = self
                    .core
                    .here(&self.thread, &request)
                    .unwrap_or_else(|err| {
                        tracing::warn!(err = %err.message, "what is allowed can't be looked up");
                        Here::Ask
                    });
                if let Here::Yes(what) = &here
                    && self.is_allowed_here(what, &request, &native_id)
                {
                    return Ok(());
                }
                allowed_here::say(&mut request, &here);
                if let Err(err) = self.open_card(request, native_id.clone()) {
                    // Nobody will see it, and the agent waits for an answer.
                    if let Some(s) = &self.session {
                        let _ = s.commands.send(SessionCommand::Respond {
                            native_request_id: native_id,
                            decision: DecisionKind::Deny,
                            reply: None,
                        });
                    }
                    return Err(err);
                }
            }
            HarnessEvent::HeldBack {
                kind,
                title,
                detail,
                approval,
            } => self.hold_back(kind, title, detail, approval)?,
            HarnessEvent::Asked {
                native_id,
                questions,
            } => self.asked_in_passing(&native_id, questions)?,
            HarnessEvent::ToldAllowed(told) => self.yes_was_told(&told),
            HarnessEvent::Told => self.knows_machines(self.machines_said.clone()),
            HarnessEvent::Shortened => self.knows_machines(self.machines_instructed.clone()),
            HarnessEvent::NotToldAllowed(untold) => self.yes_goes_nowhere(&untold),
            HarnessEvent::RequestResolved { native_id } => {
                self.resolve_request(&native_id, None)?;
            }
            // One the agent began by itself while the next one waits in line.
            HarnessEvent::TurnCompleted { .. } if self.held.is_some() => self.own_turn_is_over(),
            HarnessEvent::TurnCompleted { usage, .. } if self.stop.is_stopped() => {
                self.finish_turn(TurnStatus::Interrupted, usage, None)?;
            }
            // The compaction ahead of a held message is done: on with it.
            HarnessEvent::TurnCompleted { status, error, .. }
                if status != TurnStatus::Interrupted && self.prompt.has_after_compact() =>
            {
                let (text, attachments) = self.prompt.take_after_compact().unwrap_or_default();
                self.after_compaction(status, error, text, attachments);
            }
            HarnessEvent::TurnCompleted {
                status,
                usage,
                error,
            } => self.finish_turn(status, usage, error)?,
            HarnessEvent::LimitReached(hit) => self.limit_hit = Some(hit),
            HarnessEvent::SignedOut => {
                if self.session_matches_harness() && !self.is_on_former() {
                    let (chat, agent) = (&self.thread.id, &self.thread.harness);
                    self.is_signed_out.set(self.core.is_signed_out(chat, agent));
                }
            }
            HarnessEvent::NeedsMode => {
                self.needs_mode.set(true);
                self.turn_started.set(false);
            }
            HarnessEvent::Holds(holds) => self.limits.set_holds(holds),
            HarnessEvent::CannotResume => self.limits.set_cannot_resume(true),
            HarnessEvent::LostChat { why, is_gone } => {
                self.lost_chat = Some(lost_chat::Said { why, is_gone });
            }
            HarnessEvent::ModesAvailable(modes) => {
                if self.session_matches_harness() {
                    self.on_modes(modes)?;
                }
            }
            HarnessEvent::Unsent => {
                self.turn_started.set(false);
                self.new_agent_begins(false);
            }
            HarnessEvent::InMode { asked, now } => {
                // Unless the person picked another since.
                if self.session_matches_harness() && self.picked().same_as(&asked) {
                    let full = now.level == Some(PermissionMode::FullAccess);
                    self.set_picked(now);
                    self.save_thread()?;
                    // It may allow less than the picked one.
                    self.core.sites_narrowed(&self.thread.id);
                    self.holds_others();
                    // Nobody was asked about what the session started with.
                    if self.session_state.files_by_mode() && !full {
                        self.start_again_when_free();
                    }
                }
            }
            HarnessEvent::StaysOnModel { asked, now } => {
                // Unless the person picked another since.
                if self.session_matches_harness() && self.thread.model == asked {
                    self.session_model = Some(now.clone());
                    if self.thread.model.as_ref() != Some(&now) {
                        // The limit may have been the other model's.
                        self.thread.low = None;
                        self.look_is_moot();
                        self.core.stays_on_model(&mut self.thread, now)?;
                        self.save_thread()?;
                    }
                }
            }
            HarnessEvent::OwnMode(id) if !self.session_matches_harness() => drop(id),
            HarnessEvent::OwnMode(id) => {
                let harness = self.thread.harness.as_str().to_owned();
                let entry = self.thread.harness_sessions.entry(harness).or_default();
                if entry.own_mode.as_ref() != Some(&id) {
                    entry.own_mode = Some(id);
                    self.save_thread()?;
                }
            }
            HarnessEvent::Title(title) => self.on_agents_title(&title)?,
            HarnessEvent::PromptSuggestion(text) => self.offer_suggestion(text),
            HarnessEvent::Read(text) => self.has_read(&text),
            HarnessEvent::Notice { text, .. } if self.is_back_in_line(&text) => {}
            // (Each start of the agent would say it again.)
            HarnessEvent::Notice { text, .. } if self.none_out.as_ref() == Some(&text) => {}
            HarnessEvent::Notice { level, text } => {
                let agent = crate::forks::harness_display(&self.thread.harness);
                if text == loft_harness::given::leaves_none_out(&agent) {
                    self.none_out = Some(text.clone());
                }
                let item = self.new_item(
                    self.turn_id(),
                    ItemBody::Notice { level, text },
                    ItemStatus::Completed,
                )?;
                self.core.commit(vec![Event::ItemUpserted { item }])?;
            }
            HarnessEvent::Exited { code, stderr_tail } => {
                self.session = None;
                self.on_session_lost(code, stderr_tail);
            }
        }
        Ok(())
    }

    /// The agent named the conversation: that is the thread's title, unless
    /// the person gave it one, or has an agent asked for titles
    /// (`[titles] generate`).
    fn on_agents_title(&mut self, title: &str) -> CoreResult<()> {
        if self.title_state.given() != Some(self.thread.title.as_str())
            || self.core.config().titles.generate
        {
            return Ok(());
        }
        let Some(title) = crate::titles::clean(title).filter(|t| *t != self.thread.title) else {
            return Ok(());
        };
        self.title_state.set_given(title.clone());
        self.thread.title = title;
        // Not activity: keep `updated_at_ms` (sidebar order).
        self.core
            .commit(vec![Event::ThreadUpdated {
                thread: self.thread.clone(),
            }])
            .map(|_| ())
    }

    fn on_delta(&mut self, native_id: &str, channel: DeltaChannel, text: String) {
        let Some(item_id) = self.items.get(native_id).cloned() else {
            return;
        };
        let offset = {
            let mut live = self.core.live();
            let Some(item) = live.get_mut(&item_id) else {
                return;
            };
            let Some(buf) = item.body.stream_text_mut(channel) else {
                return;
            };
            let offset = buf.len();
            buf.push_str(&text);
            item.updated_at_ms = now_ms();
            offset
        };
        self.dirty.insert(item_id.clone());
        self.arm_flush();
        self.core.publish_delta(Delta {
            thread_id: self.thread.id.clone(),
            item_id,
            channel,
            offset,
            text,
        });
    }

    fn leave_open(&mut self, native_id: String, item: ItemId) {
        if self.left_open.len() >= MAX_LEFT_OPEN {
            self.left_open.clear();
        }
        self.left_open.insert(native_id, item);
    }

    fn on_session_lost(&mut self, code: Option<i32>, stderr_tail: String) {
        self.say_what_ends("The agent's process ended.");
        self.core.session_pays_no_more(&self.thread.id);
        // Its process is gone. What it was given goes first: whoever sees that
        // the session has ended can count on it.
        let given = self.session_state.take_given();
        self.core.late_agent_ended(&self.thread.project_id, given);
        self.session = None;
        self.rests_soon.set(false);
        let (harness, pid) = match self.session_state.close() {
            Some(live) => {
                let live = *live;
                drop(live.key);
                drop(live.agent_there);
                drop(live.program);
                drop(live.given);
                (Some(live.harness), live.pid)
            }
            None => (None, None),
        };
        self.yes_not_told.append(&mut self.yes_on_its_way);
        self.background_work_gone();
        self.forget_unprompted(harness);
        if let Some(pid) = pid {
            self.core.forget_process(pid);
        }
        if self.held.is_some() {
            // Its turn hasn't begun: it gets a new process.
            self.own_turn_is_over();
        } else if self.turn.is_some() && self.stop.is_stopped() {
            if let Err(err) = self.finish_turn(TurnStatus::Interrupted, None, None) {
                tracing::error!(%err, "failed to record session loss");
            }
            self.left_open.clear();
        } else if self.turn.is_some() {
            let mut msg = match code {
                Some(c) => format!("The agent process exited unexpectedly (code {c})."),
                None => "The agent process exited unexpectedly.".to_owned(),
            };
            let tail = stderr_tail.trim();
            if !tail.is_empty() {
                msg.push_str("\n\n");
                msg.push_str(tail);
            }
            if let Err(err) = self.finish_turn(TurnStatus::Failed, None, Some(msg)) {
                tracing::error!(%err, "failed to record session loss");
            }
            self.left_open.clear();
        } else {
            self.say_not_told();
        }
    }

    /// The session is gone and its background work with it: nothing is
    /// waited on any more, and subagents it left working (and their steps)
    /// are closed, since nothing more will come from them.
    fn background_work_gone(&mut self) {
        if self.turn.is_none() && !self.thread.waiting_on.is_empty() {
            self.core.project_agent_ended(&self.thread);
        }
        self.limits.set_cannot_resume(false);
        let mut events = Vec::new();
        if self.limits.take_holds() {
            let notice = ItemBody::Notice {
                level: loft_protocol::NoticeLevel::Warning,
                text: "The agent's process ended, and with it what it had left running or \
                       planned for later (a command, a scheduled job, a goal)."
                    .into(),
            };
            match self.new_item(self.turn_id(), notice, ItemStatus::Completed) {
                Ok(item) => events.push(Event::ItemUpserted { item }),
                Err(err) => tracing::warn!(%err, "say what ended with the agent"),
            }
        }
        if self.turn.is_none() {
            let subagents: HashSet<&ItemId> = self.subagents.values().collect();
            for item_id in self.items.values() {
                if let Some(mut item) = self.core.live().remove(item_id) {
                    item.status = if subagents.contains(item_id) {
                        // Shown as stopped, not as done.
                        ItemStatus::Declined
                    } else {
                        ItemStatus::Failed
                    };
                    item.updated_at_ms = now_ms();
                    events.push(Event::ItemUpserted { item });
                }
            }
            self.items.clear();
            self.dirty.clear();
            self.flush_at = None;
            self.flush_retries = 0;
        }
        self.left_open.clear();
        self.subagents.clear();
        // What it asked outside a turn; a turn's end sees to its own.
        if self.turn.is_none() && !self.requests.is_empty() {
            match self.expire_requests() {
                Ok(expired) => events.extend(expired),
                Err(err) => tracing::error!(%err, "failed to expire what the session asked"),
            }
            if self.handovers == 0 && self.thread.status == ThreadStatus::WaitingApproval {
                self.thread.status = self.at_rest();
                self.thread.updated_at_ms = now_ms();
                events.push(Event::ThreadUpdated {
                    thread: self.thread.clone(),
                });
            }
        }
        if !self.thread.waiting_on.is_empty() || self.thread.starts_again {
            self.thread.waiting_on.clear();
            self.thread.starts_again = false;
            if self.turn.is_none() && self.is_resting() {
                self.thread.status = self.at_rest();
            }
            events.push(Event::ThreadUpdated {
                thread: self.thread.clone(),
            });
        }
        if !events.is_empty()
            && let Err(err) = self.core.commit(events)
        {
            tracing::error!(%err, "failed to close what the session left open");
        }
    }

    /// The session's modes are kept with the thread if they aren't the ones
    /// its agent is known to have anywhere.
    fn on_modes(&mut self, modes: Vec<loft_protocol::ModeInfo>) -> CoreResult<()> {
        let modes = loft_harness::modes::tidy(modes);
        if self.core.modes(&self.thread.harness).is_empty() {
            self.core.set_modes(&self.thread.harness, modes.clone());
        }
        let own = if self.core.modes(&self.thread.harness) == modes {
            Vec::new()
        } else {
            modes
        };
        let harness = self.thread.harness.as_str().to_owned();
        let entry = self.thread.harness_sessions.entry(harness).or_default();
        if entry.modes != own {
            entry.modes = own;
            self.save_thread()?;
        }
        Ok(())
    }

    fn finish_turn(
        &mut self,
        status: TurnStatus,
        usage: Option<loft_protocol::Usage>,
        error: Option<String>,
    ) -> CoreResult<()> {
        let is_signed_out = self.is_signed_out.take();
        let error = match status {
            TurnStatus::Failed if is_signed_out => {
                Some(crate::sign_ins_afar::signed_out(&self.thread.harness))
            }
            TurnStatus::Completed if self.session_matches_harness() => {
                // (By a key, or as somebody who isn't signed in any more, it
                // says nothing of who is.)
                if !self.is_on_former() && !self.core.who_pays.is_by_key(&self.thread.id) {
                    self.core.sign_ins_afar.worked(&self.thread.harness);
                }
                error
            }
            _ => error,
        };
        if status != TurnStatus::Completed {
            self.note_goes_again();
        }
        self.unheard = None;
        self.word_is_over(status);
        // The next in line may go. (The thread's own next turn is behind it.)
        self.place = None;
        if let Some(said) = self.held.take() {
            self.waited(said, STOPPED_IN_LINE);
        }
        // Nothing is set up for a turn that is over.
        self.stop_setup();
        self.setup = SetupPhase::None;
        self.files_asked = None;
        let mut events = Vec::new();
        // A subagent launched in the background works on after the turn,
        // whichever way that ended: it stays open until the agent says it
        // finished. It is the one call that is still open with its result
        // (a receipt, `HarnessEvent::ToolOutput`) already in. Its steps
        // carry on too: keep them (and their ids) unless the turn was
        // stopped or failed. One that the agent never heard of ends nothing
        // of theirs.
        let works_on = status == TurnStatus::Completed || !self.turn_started.is();
        let keep: HashMap<String, ItemId> = {
            let live = self.core.live();
            self.items
                .iter()
                .filter(|(native, id)| {
                    live.get(*id).is_some_and(|i| {
                        let launched = self.subagents.contains_key(*native) && is_launched(&i.body);
                        // Non-subagent background tools (e.g. Antigravity's
                        // backgrounded `run_command` / `schedule`) stay open
                        // after the turn until the agent reports them done.
                        let background_tool = works_on
                            && !self.thread.waiting_on.is_empty()
                            && i.status == ItemStatus::InProgress
                            && matches!(&i.body, ItemBody::ToolCall { .. });
                        launched || background_tool || (i.parent_id.is_some() && works_on)
                    })
                })
                .map(|(n, id)| (n.clone(), id.clone()))
                .collect()
        };
        // Close anything else still streaming.
        let (mut left_open, mut closed) = (Vec::new(), Vec::new());
        for (native, item_id) in &self.items {
            if keep.contains_key(native) {
                continue;
            }
            if let Some(mut item) = self.core.live().remove(item_id) {
                if matches!(item.body, ItemBody::ToolCall { .. }) {
                    left_open.push((native.clone(), item_id.clone()));
                }
                item.status = if status == TurnStatus::Failed {
                    ItemStatus::Failed
                } else {
                    ItemStatus::Completed
                };
                closed.push(item);
            }
        }
        for item in closed {
            self.heard(&item);
            events.push(Event::ItemUpserted { item });
        }
        self.dirty.retain(|id| keep.values().any(|k| k == id));
        if self.dirty.is_empty() {
            self.flush_at = None;
            self.flush_retries = 0;
        } else if let Err(err) = self.flush_dirty() {
            // Dirty IDs stay retained with retry backoff; do not abort turn
            // finalization before recording the turn's terminal state.
            tracing::error!(
                thread = %self.thread.id,
                dirty = self.dirty.len(),
                err = %err.message,
                "failed to flush retained background items at turn end; keeping retry armed"
            );
        }
        self.items = keep;
        for (native_id, item_id) in left_open {
            self.leave_open(native_id, item_id);
        }
        // First, so that a store that fails can't leave the turn's yeses standing.
        self.core.sites_turn_ended(&self.thread.id);
        // What can't be read now doesn't keep the turn from ending.
        let unread = |err: &ErrorBody| tracing::warn!(err = %err.message, "end a turn");
        let kept = match works_on && self.session.is_some() {
            true => self.asked_by_subagents(),
            false => Ok(HashSet::new()),
        };
        let kept = kept.inspect_err(unread).unwrap_or_default();
        if let Some(session) = &self.session {
            // The agent may still wait for what nobody answers any more.
            let goes = self.requests.iter().filter(|(id, _)| !kept.contains(id));
            for (_, native) in goes {
                let _ = session.commands.send(SessionCommand::Respond {
                    native_request_id: native.clone(),
                    decision: DecisionKind::Deny,
                    reply: None,
                });
            }
        }
        events.extend(
            self.expire_but(&kept)
                .inspect_err(unread)
                .unwrap_or_default(),
        );
        if let Some(text) = error.clone().filter(|_| status == TurnStatus::Failed) {
            let error = ItemBody::Error { text };
            let item = self.new_item(self.turn_id(), error, ItemStatus::Completed);
            let item = item.inspect_err(unread).ok();
            events.extend(item.map(|item| Event::ItemUpserted { item }));
        }
        // (Said before the turn's end is.)
        self.unread_back_in_line(status, &mut events);
        let mut unread_at_stop = std::mem::take(&mut self.unread_at_stop);
        // The agent never got its message. (One that is held back is in line.)
        let is_unsent = self.prompt.take_all();
        if is_unsent && status == TurnStatus::Interrupted && !self.goes_back {
            unread_at_stop = self.unread_messages();
        }
        self.goes_back |= !unread_at_stop.is_empty();
        self.queue.splice(0..0, unread_at_stop);
        // (What a limit cut off goes on after it, or with another agent.)
        let cant_start = status == TurnStatus::Failed
            && self.limit_hit.is_none()
            && (is_unsent || !self.turn_started.is() || !self.is_ready.is())
            && !self.another_goes_on();
        let mut unsent = match cant_start {
            true => self.drop_from_outside(&mut events),
            false => Vec::new(),
        };
        self.writers.clear();
        self.stop.clear();
        let goes_ahead = self.goes_ahead.take();
        self.pending_handoff_ctx = None;
        let was_turn_started = self.turn_started.take();
        let ends = self.turn_id();
        // It has the message that tells of a yes, and didn't tell.
        let untold = ends.as_ref().filter(|_| goes_ahead);
        let deferred_handoff = self.turn_deferred_handoff.take();
        let handoff_succeeded = status == TurnStatus::Completed
            || (status == TurnStatus::Interrupted && was_turn_started);
        if let Some((handoff_id, had_prior_session)) = self.active_handoff.take() {
            if !handoff_succeeded && !had_prior_session && !was_turn_started {
                // If a brand-new target session failed before the prompt
                // started, discard its native id so retry starts fresh.
                self.thread.native_session_id = None;
                self.restart_session.set(true);
            }
            let item = handoff_id.map(|id| self.load_item(&id).inspect_err(unread));
            if let Some(Ok(Some(mut item))) = item
                && let ItemBody::Handoff { delivery, .. } = &mut item.body
            {
                if handoff_succeeded {
                    item.status = ItemStatus::Completed;
                    if delivery.is_none() {
                        *delivery = Some(HandoffDelivery::Inline);
                    }
                } else {
                    item.status = ItemStatus::Failed;
                }
                item.updated_at_ms = now_ms();
                events.push(Event::ItemUpserted { item });
            }
        }
        let mut finished = None;
        let mut read = None;
        if let Some(mut turn) = self.turn.take() {
            turn.status = status;
            turn.error = error;
            turn.model = self
                .session_model
                .clone()
                .or_else(|| self.thread.model.clone());
            if turn.harness.is_none() {
                turn.harness = Some(self.thread.harness.clone());
            }
            turn.usage = usage;
            if let Some((usage, harness)) = turn.usage.as_mut().zip(turn.harness.as_ref()) {
                let id = &self.thread.id;
                let conversation = self.thread.native_session_id.as_deref();
                let before = self.core.with_store(|s| {
                    let last = s.last_whole_count(id)?;
                    let after = last.as_ref().map(|turn| turn.ordinal);
                    Ok(crate::usage::Before {
                        had_another: s.had_another_agent(id, harness, after)?,
                        whole: last.and_then(|turn| turn.usage?.whole),
                    })
                });
                match before {
                    Ok(before) => crate::usage::settle(usage, conversation, &before),
                    // Whether the count is the whole chat's isn't known.
                    Err(err) => {
                        unread(&err);
                        usage.whole = None;
                    }
                }
            }
            turn.ended_at_ms = Some(now_ms());
            if handoff_succeeded {
                let entry = self
                    .thread
                    .harness_sessions
                    .entry(self.thread.harness.as_str().to_owned())
                    .or_default();
                if self.thread.native_session_id.is_some() {
                    entry.native_session_id = self.thread.native_session_id.clone();
                }
                if !deferred_handoff {
                    entry.last_seen_ordinal = entry.last_seen_ordinal.max(turn.ordinal);
                    entry.is_lost = false;
                }
                entry.model = turn.model.clone();
                entry.effort = self.thread.effort.clone();
                // What it was forked from can go from here on.
                if let Some(parent) = self.thread.parent.as_mut() {
                    read = parent.source.take();
                    let is_its = |s: &ForkSource| s.harness == self.thread.harness;
                    if !read.as_deref().is_none_or(is_its) {
                        // Another agent began it, from the summary.
                        parent.kind = ForkKind::Handoff;
                    }
                }
            }
            finished = Some(turn.clone());
            events.push(Event::TurnUpdated { turn });
        }
        self.has_failed.set(status == TurnStatus::Failed);
        self.thread.updated_at_ms = now_ms();
        // Stopped by the usage limit: say so on the thread, and carry on at
        // the reset if that is wanted (the setting, or a turn that was
        // itself such a carrying-on and met the next limit).
        let resumed = self.resumed.take();
        let limit = self
            .limit_hit
            .take()
            .filter(|_| status == TurnStatus::Failed)
            .map(|hit| LimitStop {
                resets_at_ms: hit.resets_at_ms,
                resume: hit.resets_at_ms.is_some_and(|at| at > now_ms())
                    && (resumed || self.core.config().threads.resume_at_reset)
                    // The agent may have begun this turn by itself.
                    && !self.core.is_stopped(&self.thread.id),
            });
        // A newer limit has a reset of its own, and after a stop nothing goes
        // on by itself.
        self.reset.set_waiting(
            self.reset.is_waiting() && limit.is_none() && status != TurnStatus::Interrupted,
        );
        // Kept until its reset has been used: an engine that is started again
        // knows of it only from this.
        let keeps = self.reset.is_waiting() && self.thread.limit.is_some();
        if limit != self.thread.limit && !keeps {
            self.thread.limit = limit;
            self.core.limit_changed(&self.thread.id, limit);
        }
        if std::mem::take(&mut self.resolves_after) {
            self.set_resolved(true);
            self.stay_at_limit(true);
            self.core.limit_changed(&self.thread.id, None);
            self.restart_session.set(true);
            events.extend(self.drop_held(None).unwrap_or_default());
            // A yes that came while it was being stopped, too.
            let dropped = self.drop_yes(untold);
            events.extend(dropped.inspect_err(unread).unwrap_or_default());
            events.extend(self.drop_sent_yes(ends.as_ref()));
        } else {
            events.extend(self.not_told(ends.as_ref()));
            if !self.yes_waits() {
                // Its message went with this turn, which may never have begun.
                let unsaid = if status == TurnStatus::Failed {
                    self.ask_again(ends.as_ref())
                } else {
                    self.forget_yes(untold)
                };
                events.extend(unsaid.inspect_err(unread).unwrap_or_default());
            }
        }
        self.may_still_have_it();
        // Else it would be called failed until it is known who goes on.
        self.thread.status = match self.may_change(status) {
            _ if !self.requests.is_empty() => ThreadStatus::WaitingApproval,
            true => ThreadStatus::Idle,
            false => self.at_rest(),
        };
        // Live tool status belongs only to the running turn.
        self.live_tool_order.clear();
        self.thread.doing = None;
        if std::mem::take(&mut self.goes_back) {
            events.push(self.queue_now());
        }
        events.push(Event::ThreadUpdated {
            thread: self.thread.clone(),
        });
        // The end of an earlier one comes first.
        let written = self.write_end();
        if let Err(err) = written.and_then(|()| self.core.commit(events.clone())) {
            // A turn that nobody hears the end of would run for ever.
            tracing::error!(thread = %self.thread.id, err = %err.message, "a turn's end isn't written down yet");
            events.pop();
            let end = self.unwritten_end.get_or_insert_with(|| UnwrittenEnd {
                events: Vec::new(),
                finished: None,
                status,
                unsent: Vec::new(),
            });
            end.events.extend(events);
            end.finished = finished.or(end.finished.take());
            end.status = status;
            end.unsent.append(&mut unsent);
            self.write_end_later();
            return Ok(());
        }
        self.core.say_it_cant_start(&self.thread.id, unsent);
        if let Some(source) = read {
            self.core.source_was_read(&source);
        }
        self.after_turn(finished, status);
        Ok(())
    }

    /// What follows a turn's end once it is written down.
    fn after_turn(&mut self, finished: Option<Turn>, status: TurnStatus) {
        crate::pull_requests::turn_ended(&self.core, &self.thread);
        crate::cleanup::turn_ended(&self.core, &self.thread);
        let finished_id = finished.as_ref().map(|t| t.id.clone());
        // Its message is back in line: the others needn't wait for it.
        let is_held = finished.as_ref().is_some_and(projects::is_back_in_line);
        if let Some(turn) = finished.filter(|t| t.checkpoint_before.is_some()) {
            self.capture_checkpoint(&turn, false);
        }
        // The run loop sends it, after a session restart that was waiting
        // for the thread to be idle.
        let is_completed = status == TurnStatus::Completed;
        // One that was put away meanwhile stays so, by itself or with its
        // project.
        let is_put_away = self.thread.is_resolved() || self.core.is_put_away(&self.thread);
        let was_stopped = self.person_stop.take_after();
        let goes_after = was_stopped && status == TurnStatus::Interrupted;
        let goes_on = (is_completed || is_held || goes_after) && !is_put_away;
        self.person_stop.set_by_person(false);
        let line = &self.queue;
        // (Where what they wrote goes on after a stop, it does.)
        let is_stopped = goes_on
            && !goes_after
            && !line.is_empty()
            && (self.core.stays_stopped(&self.thread.id, line)).unwrap_or_default();
        if !goes_on || is_stopped {
            self.goes_first = None;
        } else if goes_after && self.goes_first.is_none() {
            // They stopped it for what they wrote, not for what agents did.
            let theirs = self.queue.iter().find(|m| m.is_the_persons());
            self.goes_first = theirs.map(|m| m.id);
        }
        self.for_the_turn.clear();
        self.send_next = goes_on && !self.queue.is_empty() && !is_stopped;
        self.turn_ended(status);
        if is_stopped {
            self.core.line_stopped(&self.thread.id);
        }
        if is_completed
            && self.queue.is_empty()
            && let Some(turn_id) = finished_id
        {
            self.ask_for_suggestion(turn_id);
        }
    }

    /// The end of a turn that couldn't be written down at first.
    fn write_end(&mut self) -> CoreResult<()> {
        if !self.dirty.is_empty() {
            self.flush_dirty()?;
        }
        let Some(end) = &self.unwritten_end else {
            return Ok(());
        };
        let mut events = end.events.clone();
        events.push(Event::ThreadUpdated {
            thread: self.thread.clone(),
        });
        self.core.commit(events)?;
        if let Some(end) = self.unwritten_end.take() {
            self.core.say_it_cant_start(&self.thread.id, end.unsent);
            self.after_turn(end.finished, end.status);
        }
        Ok(())
    }

    fn tell_later(&self, wait: std::time::Duration, cmd: ThreadCmd) {
        let tx = self.self_tx.clone();
        tokio::spawn(async move {
            tokio::time::sleep(wait).await;
            if let Some(tx) = tx.upgrade() {
                let _ = tx.send(cmd);
            }
        });
    }

    fn write_end_later(&self) {
        self.tell_later(self.core.soon(), ThreadCmd::WriteEnd);
    }

    /// Offer `text` as the next message, if nothing has been sent since,
    /// suggestions are wanted and none is offered yet (the first one stays:
    /// text shouldn't change under the user's eyes).
    fn offer_suggestion(&mut self, text: String) {
        // An agent wrote it, and once sent it counts as the person's words.
        let text = loft_protocol::thread_ref::without_ids(text.trim());
        if text.is_empty()
            || self.turn.is_some()
            || self.prompt.has_start()
            || !self.queue.is_empty()
            || !self.core.config().threads.suggest_next
            || self.thread.suggestion.is_some()
        {
            return;
        }
        self.thread.suggestion = Some(text.into_owned());
        // Not activity: keep `updated_at_ms` (sidebar order).
        if let Err(err) = self.core.commit(vec![Event::ThreadUpdated {
            thread: self.thread.clone(),
        }]) {
            tracing::warn!(?err, "save suggestion");
        }
    }

    /// Ask the thread's agent once, in the background, for the user's
    /// likely next message after `turn_id` (the way titles are written).
    fn ask_for_suggestion(&mut self, turn_id: TurnId) {
        if !self.core.config().threads.suggest_next
            || !crate::suggestions::can_ask(&self.thread.harness)
        {
            return;
        }
        let exchange = self.core.with_store(|s| {
            let thread = &self.thread.id;
            let reply = s.find_item_newest_first(thread, |i| match i.body {
                ItemBody::AssistantMessage { text }
                    if i.parent_id.is_none() && i.turn_id.as_ref() == Some(&turn_id) =>
                {
                    (!text.trim().is_empty()).then_some(text)
                }
                _ => None,
            })?;
            let prompt = s.find_item_newest_first(thread, |i| match i.body {
                ItemBody::UserMessage { text, from, .. }
                    if i.turn_id.as_ref() == Some(&turn_id) =>
                {
                    Some((text, from))
                }
                _ => None,
            })?;
            Ok((prompt, reply))
        });
        // The person has no next message in a conversation between agents.
        if matches!(exchange, Ok((Some((_, Some(_))), _))) {
            return;
        }
        let prompt = |p: Option<(String, _)>| p.map(|(text, _)| text);
        let Ok((prompt, Some(reply))) = exchange.map(|(p, r)| (prompt(p), r)) else {
            tracing::debug!(thread = %self.thread.id, "no reply to suggest a next message after");
            return;
        };
        let prompt = crate::suggestions::prompt(prompt.as_deref().unwrap_or(""), &reply);
        self.suggest_after = Some(turn_id.clone());
        let (core, thread_id) = (self.core.clone(), self.thread.id.clone());
        let harness = self.thread.harness.clone();
        let model = self.thread.model.clone();
        tokio::spawn(async move {
            let system = Some(crate::suggestions::SYSTEM);
            let text = match core
                .ask_once_as(system, prompt, harness.clone(), model)
                .await
            {
                Ok(Response::Text { text }) => {
                    tracing::debug!(%thread_id, answer = %text, "suggestion asked");
                    crate::suggestions::clean(&text)
                }
                Ok(_) => None,
                Err(err) => {
                    tracing::warn!(harness = %harness.as_str(), err = %err.message, "suggestion failed");
                    None
                }
            };
            if let Some(text) = text
                && let Ok(handle) = core.thread_handle(&thread_id)
            {
                let _ = handle.send(ThreadCmd::Suggested { turn_id, text });
            }
        });
    }

    // -- helpers ------------------------------------------------------------

    fn turn_id(&self) -> Option<TurnId> {
        self.turn.as_ref().map(|t| t.id.clone())
    }

    /// The item that holds a `show_ui` call (see [`ThreadCmd::ShowView`]).
    fn show_view(
        &mut self,
        title: Option<String>,
        html: String,
        make: bool,
    ) -> CoreResult<Response> {
        // The call as the harness reported it: still open, same page.
        let reported = self
            .core
            .live()
            .values()
            .filter(|i| i.thread_id == self.thread.id)
            .find(|i| {
                matches!(&i.body, ItemBody::ToolCall { tool, input, .. }
                    if loft_view::is_tool(tool) && input["html"].as_str() == Some(html.as_str()))
            })
            .map(|i| i.id.clone());
        let item_id = match reported {
            Some(id) => Some(id),
            None if make => {
                let tool = format!("mcp__agentloft__{}", loft_view::TOOL);
                let item = self.new_item(
                    self.turn_id(),
                    ItemBody::ToolCall {
                        title: tool.clone(),
                        tool,
                        tool_kind: loft_protocol::ToolKind::Mcp,
                        input: serde_json::json!({ "title": title, "html": html }),
                        output: Some("Shown in the chat.".into()),
                        is_error: false,
                        images: Vec::new(),
                    },
                    ItemStatus::Completed,
                )?;
                let id = item.id.clone();
                self.core.commit(vec![Event::ItemUpserted { item }])?;
                Some(id)
            }
            None => None,
        };
        Ok(Response::Json {
            value: serde_json::json!({ "item_id": item_id.map(|id| id.0) }),
        })
    }

    fn next_item_ordinal(&self) -> CoreResult<u64> {
        let ordinal = self
            .core
            .with_store(|s| s.next_item_ordinal(&self.thread.id))?;
        // The first place is for what was said in the chat it is from.
        let is_native = |p: &loft_protocol::ThreadParent| p.kind == ForkKind::Native;
        let ordinal = ordinal.max(self.thread.parent.as_ref().is_some_and(is_native).into());
        // Live (uncommitted-ordinal) items must also be counted.
        let live_max = self
            .core
            .live()
            .values()
            .filter(|i| i.thread_id == self.thread.id)
            .map(|i| i.ordinal + 1)
            .max()
            .unwrap_or(0);
        Ok(ordinal.max(live_max))
    }

    fn new_item(
        &self,
        turn_id: Option<TurnId>,
        body: ItemBody,
        status: ItemStatus,
    ) -> CoreResult<Item> {
        Ok(Item {
            id: ItemId::new(),
            thread_id: self.thread.id.clone(),
            turn_id,
            ordinal: self.next_item_ordinal()?,
            status,
            body,
            updated_at_ms: now_ms(),
            parent_id: None,
            started_at_ms: Some(now_ms()),
        })
    }

    fn load_item(&self, id: &ItemId) -> CoreResult<Option<Item>> {
        self.core.with_store(|s| s.item(&self.thread.id, id))
    }

    /// The open request the agent knows as `native`; none when it was
    /// answered already, whatever else is open.
    fn find_open_request(&self, native: &str) -> CoreResult<Option<RuntimeRequest>> {
        let app_id = self
            .requests
            .iter()
            .find(|(_, n)| n.as_str() == native)
            .map(|(id, _)| id.clone());
        app_id.map_or(Ok(None), |id| self.open_request(&id))
    }

    fn open_request(&self, id: &RequestId) -> CoreResult<Option<RuntimeRequest>> {
        let requests = self.core.with_store(|s| s.requests(&self.thread.id))?;
        Ok(requests
            .into_iter()
            .find(|r| r.status == RequestStatus::Open && &r.id == id))
    }

    /// Nobody waits for an answer any more: every open request expires, and
    /// an answer that still comes for one reaches nothing.
    fn expire_requests(&mut self) -> CoreResult<Vec<Event>> {
        self.expire_but(&HashSet::new())
    }

    /// What subagents that work on in the background asked: their steps, and
    /// questions the agent doesn't say whose they are. (It takes back what
    /// nobody waits for any more itself.)
    fn asked_by_subagents(&self) -> CoreResult<HashSet<RequestId>> {
        let is_step = |id: &ItemId| {
            let live = self.core.live();
            live.get(id).is_some_and(|step| step.parent_id.is_some())
        };
        let works = |id: &ItemId| {
            let live = self.core.live();
            live.get(id).is_some_and(|item| is_launched(&item.body))
        };
        if self.requests.is_empty() || !self.subagents.values().any(works) {
            return Ok(HashSet::new());
        }
        let requests = self.core.with_store(|s| s.requests(&self.thread.id))?;
        let its = requests.into_iter().filter(|request| {
            let native = self.requests.get(&request.id);
            let is_agents = native.is_some_and(|native| {
                !self.agent_asked.contains_key(native) && !self.secret_asked.contains_key(native)
            });
            is_agents
                && match &request.item_id {
                    Some(step) => is_step(step),
                    None => {
                        request.kind == RequestKind::Question
                            && !projects::is_ask_person(request)
                            && !request.is_change()
                    }
                }
        });
        Ok(its.map(|request| request.id).collect())
    }

    fn expire_but(&mut self, kept: &HashSet<RequestId>) -> CoreResult<Vec<Event>> {
        // Whoever waits on the agent's own asks hears no.
        self.agent_asked.clear();
        self.secret_asked.clear();
        if self.requests.is_empty() {
            return Ok(Vec::new());
        }
        let requests = self.core.with_store(|s| s.requests(&self.thread.id));
        let open: HashMap<_, _> = self
            .requests
            .extract_if(|id, _| !kept.contains(id))
            .collect();
        Ok(requests?
            .into_iter()
            .filter(|r| r.status == RequestStatus::Open && open.contains_key(&r.id))
            .map(|mut request| {
                request.status = RequestStatus::Expired;
                Event::RequestUpdated { request }
            })
            .collect())
    }

    fn resolve_request(&mut self, native: &str, decision: Option<DecisionKind>) -> CoreResult<()> {
        self.resolve_request_with(native, decision, None)
    }

    fn resolve_request_with(
        &mut self,
        native: &str,
        decision: Option<DecisionKind>,
        reply: Option<loft_protocol::RequestReply>,
    ) -> CoreResult<()> {
        let Some(mut request) = self.find_open_request(native)? else {
            return Ok(());
        };
        let before = (self.requests.clone(), self.thread.status);
        self.requests.retain(|_, n| n != native);
        request.status = RequestStatus::Resolved;
        if decision.is_some() {
            request.decision = decision;
        }
        if let Some(reply) = reply {
            // The agent was sent the answer itself; what is kept (and shown
            // to every window) hides what was typed as a secret.
            request.reply = Some(masked_reply(&request.questions(), reply));
        }
        // What the person answered stays in the chat, also where the agent has
        // no step for its question.
        let mut events = Vec::new();
        let is_answer = decision.is_some_and(|d| d != DecisionKind::DenyAndStop);
        if is_answer
            && request.kind == RequestKind::Question
            && request.item_id.is_none()
            && !projects::is_ask_person(&request)
        {
            let body = ItemBody::ToolCall {
                tool: "AskUserQuestion".into(),
                tool_kind: ToolKind::Other,
                title: request.title.clone(),
                input: serde_json::json!({ "questions": request.questions() }),
                output: None,
                is_error: false,
                images: Vec::new(),
            };
            let item = self.new_item(request.turn_id.clone(), body, ItemStatus::Completed);
            let item = item.inspect_err(|_| self.requests.clone_from(&before.0))?;
            request.item_id = Some(item.id.clone());
            events.push(Event::ItemUpserted { item });
        }
        events.push(Event::RequestUpdated { request });
        // A browser tab handed to the person still waits for them.
        if self.requests.is_empty()
            && self.handovers == 0
            && self.thread.status == ThreadStatus::WaitingApproval
        {
            self.thread.status = if self.turn.is_some() {
                ThreadStatus::Running
            } else {
                self.at_rest()
            };
            self.thread.updated_at_ms = now_ms();
            events.push(Event::ThreadUpdated {
                thread: self.thread.clone(),
            });
        }
        if let Err(err) = self.core.commit(events) {
            // Still open: its answer may be given again.
            (self.requests, self.thread.status) = before;
            return Err(err);
        }
        Ok(())
    }

    /// Its answer was written down, but the agent is gone: whoever looks for
    /// it there mustn't take it for given.
    fn wasnt_told(&self, id: &RequestId) {
        let requests = self.core.with_store(|s| s.requests(&self.thread.id));
        let answered = requests.map(|all| all.into_iter().find(|it| it.id == *id));
        let taken_back = answered.and_then(|request| {
            let Some(mut request) = request else {
                return Ok(());
            };
            (request.decision, request.reply) = (None, None);
            self.core
                .commit(vec![Event::RequestUpdated { request }])
                .map(|_| ())
        });
        if let Err(err) = taken_back {
            tracing::warn!(err = %err.message, "an answer that wasn't given stays written down");
        }
    }

    /// The agent handed the person a browser tab (`Some`), or the person
    /// finished with one (`None`, also when it was given up): the thread
    /// waits for them meanwhile, with the Dock badge and a notification as
    /// for an approval (ADR-0017 §9).
    fn on_handover(&mut self, reason: Option<String>) {
        match reason {
            Some(reason) => {
                self.handovers += 1;
                self.thread.handover = Some(reason);
                self.thread.status = ThreadStatus::WaitingApproval;
            }
            None => {
                self.handovers = self.handovers.saturating_sub(1);
                if self.handovers > 0 {
                    return;
                }
                self.thread.handover = None;
                if self.requests.is_empty() && self.thread.status == ThreadStatus::WaitingApproval {
                    self.thread.status = if self.turn.is_some() {
                        ThreadStatus::Running
                    } else {
                        self.at_rest()
                    };
                }
            }
        }
        self.thread.updated_at_ms = now_ms();
        if let Err(err) = self.core.commit(vec![Event::ThreadUpdated {
            thread: self.thread.clone(),
        }]) {
            tracing::warn!(?err, "save a thread's handover");
        }
    }

    fn arm_flush(&mut self) {
        if self.flush_at.is_none() && !self.dirty.is_empty() {
            self.flush_at = Some(tokio::time::Instant::now() + self.core.opts().flush_interval);
        }
    }

    /// Bounded retry flush used when stopping a session or shutting down so a
    /// transient SQLite busy/write error resolves before the actor exits.
    async fn flush_dirty_before_stop(&mut self) -> CoreResult<()> {
        let mut last_err = None;
        for attempt in 0..3u8 {
            match self.flush_dirty() {
                Ok(()) => return Ok(()),
                Err(err) => {
                    last_err = Some(err);
                    if attempt < 2 {
                        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                    }
                }
            }
        }
        Err(last_err.unwrap_or_else(|| {
            ErrorBody::new(ErrorCode::Internal, "failed to flush dirty streaming items")
        }))
    }

    /// Persist all dirty streaming items in one SQLite transaction.
    ///
    /// Dirty IDs stay in `self.dirty` until SQLite commits. On error, they are
    /// retained and `self.flush_at` is re-armed with bounded exponential backoff
    /// so no streamed update is silently dropped.
    fn flush_dirty(&mut self) -> CoreResult<()> {
        self.flush_at = None;
        if self.dirty.is_empty() {
            self.flush_retries = 0;
            return Ok(());
        }
        let (present, items): (Vec<ItemId>, Vec<Item>) = {
            let live = self.core.live();
            self.dirty.retain(|id| live.contains_key(id));
            self.dirty
                .iter()
                .filter_map(|id| live.get(id).cloned().map(|item| (id.clone(), item)))
                .unzip()
        };
        if items.is_empty() {
            self.flush_retries = 0;
            return Ok(());
        }
        match self.core.with_store(|s| s.snapshot_items(&items)) {
            Ok(()) => {
                for id in present {
                    self.dirty.remove(&id);
                }
                self.flush_retries = 0;
                self.arm_flush();
                Ok(())
            }
            Err(err) => {
                self.flush_retries = self.flush_retries.saturating_add(1);
                let base = self
                    .core
                    .opts()
                    .flush_interval
                    .max(std::time::Duration::from_millis(50));
                let shift = self.flush_retries.saturating_sub(1).min(4);
                let backoff = base
                    .saturating_mul(1u32 << shift)
                    .min(std::time::Duration::from_secs(5));
                self.flush_at = Some(tokio::time::Instant::now() + backoff);
                tracing::warn!(
                    thread = %self.thread.id,
                    err = %err.message,
                    dirty = self.dirty.len(),
                    retry_ms = backoff.as_millis() as u64,
                    "failed to checkpoint dirty streaming items; retaining for retry"
                );
                Err(err)
            }
        }
    }

    fn save_thread(&mut self) -> CoreResult<()> {
        self.thread.updated_at_ms = now_ms();
        self.core.commit(vec![Event::ThreadUpdated {
            thread: self.thread.clone(),
        }])?;
        Ok(())
    }
    /// Derives the live 1-line status for a project thread from the newest
    /// still-running top-level tool call, clearing it when none remain.
    fn refresh_live_doing(&mut self) {
        if self.thread.number().is_none() || self.held.is_some() {
            return;
        }
        let next = {
            let live = self.core.live();
            self.live_tool_order
                .iter()
                .rev()
                .filter_map(|native| self.items.get(native))
                .filter_map(|id| live.get(id))
                .find(|item| {
                    item.parent_id.is_none()
                        && item.status == ItemStatus::InProgress
                        && matches!(item.body, ItemBody::ToolCall { .. })
                })
                .and_then(|item| live_step_status(&item.body))
        };
        if self.thread.doing.as_ref().map(|d| d.text.as_str()) == next.as_deref() {
            return;
        }
        let mut thread = self.thread.clone();
        thread.doing = next.map(|text| loft_protocol::Doing {
            text,
            since_ms: now_ms(),
        });
        // Not activity: keep `updated_at_ms` (sidebar order).
        if let Err(err) = self.core.commit(vec![Event::ThreadUpdated {
            thread: thread.clone(),
        }]) {
            tracing::warn!(thread = %self.thread.id, err = %err.message, "update live thread status");
            return;
        }
        self.thread = thread;
    }
}

/// How long an agent of a finished project thread with nothing to do may stay
/// running before it is ended when using the default idle timeout.
pub(crate) const PROJECT_THREAD_IDLE_REST: std::time::Duration = std::time::Duration::from_secs(45);

/// How long an agent with nothing to do may stay running before it is ended,
/// given an optional explicit override (`CoreOptions::idle_timeout`), the
/// config, the thread's role, the running harness, and whether this project
/// thread received an accepted completion report (`Outlook::Done`) for the
/// current turn.
///
/// Only project threads (`ThreadRole::Thread`) with an accepted completion
/// report (`is_reported_done`, from `Outlook::Done`) using the default
/// unconfigured timeout rest after [`PROJECT_THREAD_IDLE_REST`] (45 s). Manual
/// resolution without a completion report, explicit per-harness settings
/// (positive or `0`), `CoreOptions::idle_timeout`, coordinators, standalone
/// chats, and unfinished project threads keep the configured timeout.
pub(crate) fn rest_duration(
    override_timeout: Option<std::time::Duration>,
    config: &loft_config::Config,
    role: Option<ThreadRole>,
    harness: &HarnessId,
    is_reported_done: bool,
) -> Option<std::time::Duration> {
    override_timeout.or_else(|| {
        let cfg = crate::harness_config(config, harness);
        let configured = minutes(cfg.idle_timeout_minutes)?;
        let is_explicit = cfg.idle_timeout_explicit
            || cfg.idle_timeout_minutes != loft_config::HarnessConfig::DEFAULT_IDLE_TIMEOUT_MINUTES;
        let is_finished_thread =
            matches!(role, Some(ThreadRole::Thread { .. })) && is_reported_done;
        Some(if is_finished_thread && !is_explicit {
            configured.min(PROJECT_THREAD_IDLE_REST)
        } else {
            configured
        })
    })
}

/// Returns a strictly static, secret-safe activity label for a running tool call.
///
/// Never republishes any argument value, file name, host, URL, command line,
/// search term, free-form title, or tool name to the thread list or phone.
pub(crate) fn live_step_status(body: &ItemBody) -> Option<String> {
    let ItemBody::ToolCall {
        tool, tool_kind, ..
    } = body
    else {
        return None;
    };
    if tool.eq_ignore_ascii_case("secret") || tool.eq_ignore_ascii_case("request_secret") {
        return Some("Waiting for a secret".into());
    }
    let text = match tool_kind {
        ToolKind::Command => "Running a command",
        ToolKind::FileRead => "Reading files",
        ToolKind::FileChange => "Editing files",
        ToolKind::Search => "Searching",
        ToolKind::WebFetch => "Reading a page",
        ToolKind::Subagent => "Working with a helper",
        ToolKind::Todo => "Updating tasks",
        ToolKind::Mcp => "Using a tool",
        ToolKind::Other => "Working\u{2026}",
    };
    Some(text.into())
}

/// Controlled monotonic clock used by `ThreadActor`'s idle-rest deadline in tests.
#[cfg(test)]
pub(crate) struct RestClock {
    base: tokio::time::Instant,
    tx: tokio::sync::watch::Sender<std::time::Duration>,
    deadlines: tokio::sync::watch::Sender<HashMap<loft_protocol::ThreadId, tokio::time::Instant>>,
}

#[cfg(test)]
impl RestClock {
    pub(crate) fn new() -> Self {
        let (tx, _rx) = tokio::sync::watch::channel(std::time::Duration::ZERO);
        let (deadlines, _drx) = tokio::sync::watch::channel(HashMap::new());
        Self {
            base: tokio::time::Instant::now(),
            tx,
            deadlines,
        }
    }

    pub(crate) fn now(&self) -> tokio::time::Instant {
        self.base + *self.tx.borrow()
    }

    pub(crate) fn advance(&self, by: std::time::Duration) {
        self.tx.send_modify(|elapsed| *elapsed += by);
    }

    pub(crate) fn set_deadline(
        &self,
        thread_id: &loft_protocol::ThreadId,
        at: Option<tokio::time::Instant>,
    ) {
        self.deadlines.send_if_modified(|map| match at {
            Some(at) => map.insert(thread_id.clone(), at) != Some(at),
            None => map.remove(thread_id).is_some(),
        });
    }

    pub(crate) async fn wait_deadline(
        &self,
        thread_id: &loft_protocol::ThreadId,
        expected: tokio::time::Instant,
    ) {
        let mut rx = self.deadlines.subscribe();
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                if rx.borrow_and_update().get(thread_id) == Some(&expected) {
                    return;
                }
                if rx.changed().await.is_err() {
                    panic!("rest clock closed before deadline {expected:?}");
                }
            }
        })
        .await
        .expect("timed out waiting for expected idle-rest deadline");
    }

    pub(crate) async fn wait_until(&self, at: tokio::time::Instant) {
        let mut rx = self.tx.subscribe();
        loop {
            let elapsed = *rx.borrow_and_update();
            if self.base + elapsed >= at {
                return;
            }
            if rx.changed().await.is_err() {
                std::future::pending::<()>().await;
            }
        }
    }
}

#[cfg(test)]
type RestClockHandle = Option<Arc<RestClock>>;
#[cfg(not(test))]
struct RestClockHandle;

async fn reached_rest(at: Option<tokio::time::Instant>, clock: RestClockHandle) {
    #[cfg(test)]
    if let Some(clock) = clock {
        match at {
            Some(at) => clock.wait_until(at).await,
            None => std::future::pending().await,
        }
        return;
    }
    let _ = clock;
    reached(at).await;
}

/// How long this agent may have nothing to do before it is ended.
#[cfg(test)]
pub(crate) fn idle_time(
    config: &loft_config::Config,
    harness: &HarnessId,
) -> Option<std::time::Duration> {
    minutes(crate::harness_config(config, harness).idle_timeout_minutes)
}

/// A mode, a model or how hard to think was picked for one the thread no
/// longer has.
pub(crate) fn another_agent() -> ErrorBody {
    ErrorBody::new(
        ErrorCode::Conflict,
        "The chat has another agent now. Pick again.",
    )
}

/// A time given in minutes; `None` for 0.
fn minutes(n: u64) -> Option<std::time::Duration> {
    // A year at most, so that nothing overflows.
    (n > 0).then(|| std::time::Duration::from_secs(n.min(525_600) * 60))
}

/// At `at`; never without one.
async fn reached(at: Option<tokio::time::Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

async fn next_event(session: &mut Option<SessionHandle>) -> Option<HarnessEvent> {
    match session {
        Some(s) => s.events.recv().await,
        None => std::future::pending().await,
    }
}

impl ThreadActor {
    /// Ask an agent for a title in the background (`[titles]`); the
    /// first-line title stays until it answers, and if it can't.
    fn generate_title(&self, text: &str, attachments: &[AttachmentRef]) {
        let cfg = self.core.config().titles;
        let Some((harness, model)) = crate::titles::writer(&cfg, &self.thread.harness) else {
            return;
        };
        let prompt = crate::titles::prompt(text, attachments, &cfg.instructions);
        let placeholder = self.thread.title.clone();
        let (core, thread_id) = (self.core.clone(), self.thread.id.clone());
        tokio::spawn(async move {
            let title = match core.ask_once(prompt, harness.clone(), model).await {
                Ok(Response::Text { text }) => crate::titles::clean(&text),
                Ok(_) => None,
                Err(err) => {
                    tracing::warn!(harness = %harness.as_str(), err = %err.message, "title generation failed");
                    None
                }
            };
            // The thread's actor may have stopped meanwhile; this wakes it.
            if let Some(title) = title
                && let Ok(handle) = core.thread_handle(&thread_id)
            {
                let _ = handle.send(ThreadCmd::GeneratedTitle { placeholder, title });
            }
        });
    }
}

/// Cross-harness handoff planned for the turn being started.
struct PlannedHandoff {
    /// The agent that takes this over from another one, and that one's model.
    from: Option<(HarnessId, Option<String>)>,
    strategy: HandoffStrategy,
    prepared: crate::handoff::PreparedHandoff,
    told: loft_protocol::Told,
    can_resume_target: bool,
    reset_native_session: bool,
}

/// Whether `text` opens with a slash command (a first token starting with `/`
/// that contains no second `/`, so filesystem paths like `/tmp/foo` are not
/// mistaken for commands).
fn is_slash_command(text: &str) -> bool {
    let Some(first) = text.split_whitespace().next() else {
        return false;
    };
    let Some(rest) = first.strip_prefix('/') else {
        return false;
    };
    !rest.is_empty() && !rest.contains('/')
}

/// "2 h 5 min", "45 min", "3 days".
fn idle_for(ms: i64) -> String {
    let mins = ms / 60_000;
    match mins {
        m if m >= 2 * 1440 => format!("{} days", m / 1440),
        m if m >= 60 && m % 60 == 0 => format!("{} h", m / 60),
        m if m >= 60 => format!("{} h {} min", m / 60, m % 60),
        m => format!("{m} min"),
    }
}

/// "230K", "1.2M".
fn short_tokens(n: u64) -> String {
    match n {
        n if n >= 1_000_000 => format!("{:.1}M", n as f64 / 1e6),
        n if n >= 1_000 => format!("{}K", n / 1_000),
        n => n.to_string(),
    }
}

fn title_from(text: &str) -> String {
    let line = text
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("New thread")
        .trim();
    let mut title: String = line.chars().take(60).collect();
    if line.chars().count() > 60 {
        title.push('…');
    }
    title
}

pub(crate) fn file_stat(f: loft_git::FileStat) -> loft_protocol::DiffFileStat {
    loft_protocol::DiffFileStat {
        path: f.path,
        added: f.added,
        removed: f.removed,
        binary: f.binary,
    }
}

/// Move message `id` to where `to` is: after it when moving down, before
/// it when moving up. Whether anything moved.
fn move_in_line(queue: &mut Vec<QueuedMessage>, id: u64, to: u64) -> bool {
    let (Some(from), Some(at)) = (
        queue.iter().position(|m| m.id == id),
        queue.iter().position(|m| m.id == to),
    ) else {
        return false;
    };
    if from == at {
        return false;
    }
    let message = queue.remove(from);
    queue.insert(at, message);
    true
}

/// `reply` as it is kept: answers to questions marked secret (a password,
/// a key) replaced by dots.
fn masked_reply(
    questions: &[loft_protocol::Question],
    mut reply: loft_protocol::RequestReply,
) -> loft_protocol::RequestReply {
    for answer in &mut reply.answers {
        if questions.iter().any(|q| q.id == answer.id && q.secret) {
            answer.answers = vec!["•••".into()];
        }
    }
    reply
}

impl Core {
    /// Assemble a length-prefixed `ServerMsg::Snapshot` frame for `Topic::Thread`
    /// straight from SQLite when the thread fits in a single page and has no
    /// in-flight live streaming items. Falls back to [`Core::snapshot`] otherwise.
    pub fn thread_snapshot_raw_frame(
        &self,
        sub_id: u64,
        id: &loft_protocol::ThreadId,
    ) -> CoreResult<loft_store::RawThreadSnapshot> {
        let raw = self.with_store(|s| {
            s.thread_snapshot_raw_frame(
                sub_id,
                id,
                crate::item_pages::WHOLE_UP_TO,
                loft_protocol::MAX_FRAME_LEN,
            )
        })?;
        if matches!(raw, loft_store::RawThreadSnapshot::Ready { .. })
            && self.live().values().any(|item| item.thread_id == *id)
        {
            return Ok(loft_store::RawThreadSnapshot::Fallback);
        }
        Ok(raw)
    }

    /// Release unused SQLite page-cache and scratch memory when the daemon settles
    /// or goes idle.
    pub fn shrink_store_memory(&self) {
        let _ = self.with_store(|s| {
            s.shrink_memory();
            Ok(())
        });
    }
}

#[cfg(test)]
mod reply_tests {
    use super::*;

    #[test]
    fn what_the_coordinator_passes_on_is_its_own_message_too() {
        let forwarded = MessageFrom::Forwarded {
            note: None,
            also_in: Vec::new(),
        };
        let coordinators = [Some(MessageFrom::Coordinator), Some(forwarded)];
        let news = MessageFrom::Updates {
            folds_answer: false,
        };
        let others = [None, Some(news), Some(MessageFrom::answer())];
        for one in &coordinators {
            assert!(coordinators.iter().all(|other| is_same_sender(one, other)));
            assert!(!others.iter().any(|other| is_same_sender(one, other)));
        }
        assert!(others.iter().all(|one| is_same_sender(one, one)));
        assert!(!is_same_sender(&others[1], &others[2]));
    }

    #[test]
    fn a_time_in_minutes() {
        assert_eq!(minutes(0), None);
        assert_eq!(minutes(10).map(|d| d.as_secs()), Some(600));
        let longest = minutes(u64::MAX).unwrap();
        assert!(tokio::time::Instant::now().checked_add(longest).is_some());
    }

    #[test]
    fn a_secret_answer_is_not_kept() {
        let question = |id: &str, secret: bool| {
            serde_json::from_value::<loft_protocol::Question>(serde_json::json!({
                "id": id, "header": "", "question": "?", "secret": secret,
            }))
            .unwrap()
        };
        let answer = |id: &str, text: &str| loft_protocol::QuestionAnswer {
            id: id.into(),
            answers: vec![text.into()],
        };
        let kept = masked_reply(
            &[question("db", false), question("token", true)],
            loft_protocol::RequestReply {
                answers: vec![answer("db", "SQLite"), answer("token", "hunter2")],
                message: None,
            },
        );
        assert_eq!(kept.answers[0].answers, ["SQLite"]);
        assert_eq!(kept.answers[1].answers, ["•••"]);
    }

    #[test]
    fn raw_thread_snapshot_falls_back_only_for_live_items_of_that_thread() {
        let core = Core::new(
            loft_store::Store::open_in_memory().unwrap(),
            vec![],
            crate::CoreOptions::default(),
        );
        let project = loft_protocol::Project {
            id: loft_protocol::ProjectId::new(),
            name: "p".into(),
            root_path: "/tmp/p".into(),
            created_at_ms: 1,
            folders: Vec::new(),
            stamp: Default::default(),
            is_archived: false,
            defaults: Default::default(),
            icon: None,
            is_muted: false,
        };
        let make_thread = || -> Thread {
            serde_json::from_value(serde_json::json!({
                "id": loft_protocol::ThreadId::new(),
                "project_id": project.id,
                "title": "t",
                "harness": "fake",
                "cwd": "/tmp/p",
                "model": null,
                "permission_mode": null,
                "native_session_id": null,
                "status": "idle",
                "created_at_ms": 1,
                "updated_at_ms": 1
            }))
            .unwrap()
        };
        let (t1, t2) = (make_thread(), make_thread());
        let item1 = Item {
            id: ItemId::new(),
            thread_id: t1.id.clone(),
            turn_id: None,
            ordinal: 0,
            status: ItemStatus::Completed,
            body: ItemBody::AssistantMessage {
                text: "done".into(),
            },
            updated_at_ms: 2,
            parent_id: None,
            started_at_ms: Some(1),
        };
        core.commit(vec![
            Event::ProjectAdded { project },
            Event::ThreadCreated { thread: t1.clone() },
            Event::ThreadCreated { thread: t2.clone() },
            Event::ItemUpserted {
                item: item1.clone(),
            },
        ])
        .unwrap();

        // No live items -> Ready frame matches Core::snapshot exactly.
        let loft_store::RawThreadSnapshot::Ready { seq, frame } =
            core.thread_snapshot_raw_frame(7, &t1.id).unwrap()
        else {
            panic!("expected Ready");
        };
        let decoded: loft_protocol::ServerMsg = serde_json::from_slice(&frame[4..]).unwrap();
        let expected = loft_protocol::ServerMsg::Snapshot {
            sub_id: 7,
            snapshot: core
                .snapshot(&loft_protocol::Topic::Thread(t1.id.clone()))
                .unwrap(),
        };
        assert_eq!(decoded, expected);
        assert!(seq > 0);

        // Live item on t2 does NOT block t1's fast path.
        let live_t2 = Item {
            id: ItemId::new(),
            thread_id: t2.id.clone(),
            turn_id: None,
            ordinal: 0,
            status: ItemStatus::InProgress,
            body: ItemBody::AssistantMessage {
                text: "streaming".into(),
            },
            updated_at_ms: 3,
            parent_id: None,
            started_at_ms: Some(3),
        };
        core.live().insert(live_t2.id.clone(), live_t2);
        assert!(matches!(
            core.thread_snapshot_raw_frame(7, &t1.id).unwrap(),
            loft_store::RawThreadSnapshot::Ready { .. }
        ));

        // Live item on t1 forces Fallback so in-flight text is overlaid.
        let mut live_t1 = item1;
        live_t1.status = ItemStatus::InProgress;
        core.live().insert(live_t1.id.clone(), live_t1);
        assert_eq!(
            core.thread_snapshot_raw_frame(7, &t1.id).unwrap(),
            loft_store::RawThreadSnapshot::Fallback
        );
        core.shrink_store_memory();
    }

    #[tokio::test]
    async fn flush_dirty_retains_ids_on_store_failure_and_persists_on_retry() {
        let store = loft_store::Store::open_in_memory().unwrap();
        let life = store.life.clone();
        let core = Core::new(
            store,
            vec![],
            crate::CoreOptions {
                flush_interval: std::time::Duration::from_millis(50),
                ..crate::CoreOptions::default()
            },
        );
        let project = loft_protocol::Project {
            id: loft_protocol::ProjectId::new(),
            name: "p".into(),
            root_path: "/tmp/p".into(),
            created_at_ms: 1,
            folders: Vec::new(),
            stamp: Default::default(),
            is_archived: false,
            defaults: Default::default(),
            icon: None,
            is_muted: false,
        };
        let thread: Thread = serde_json::from_value(serde_json::json!({
            "id": loft_protocol::ThreadId::new(),
            "project_id": project.id,
            "title": "t",
            "harness": "fake",
            "cwd": "/tmp/p",
            "model": null,
            "permission_mode": null,
            "native_session_id": null,
            "status": "idle",
            "created_at_ms": 1,
            "updated_at_ms": 1
        }))
        .unwrap();
        let mut live_item = Item {
            id: ItemId::new(),
            thread_id: thread.id.clone(),
            turn_id: None,
            ordinal: 0,
            status: ItemStatus::InProgress,
            body: ItemBody::AssistantMessage {
                text: "initial".into(),
            },
            updated_at_ms: 2,
            parent_id: None,
            started_at_ms: Some(1),
        };
        core.commit(vec![
            Event::ProjectAdded { project },
            Event::ThreadCreated {
                thread: thread.clone(),
            },
            Event::ItemUpserted {
                item: live_item.clone(),
            },
        ])
        .unwrap();

        let (tx, _rx) = mpsc::unbounded_channel();
        let mut actor = ThreadActor {
            queue: Vec::new(),
            handoff_pending: Flag::No,
            limit_hit: None,
            is_signed_out: Flag::No,
            resumed: Flag::No,
            look: low_usage::Look::default(),
            has_failed: Flag::No,
            carries_on: Flag::No,
            needs_mode: Flag::No,
            send_next: false,
            goes_first: None,
            person_stop: PersonStop::None,
            unread: Vec::new(),
            back_in_line: Vec::new(),
            for_the_turn: Vec::new(),
            unwritten_end: None,
            goes_back: false,
            unread_at_stop: Vec::new(),
            writers: Vec::new(),
            limit_tries: 0,
            suggest_after: None,
            self_tx: tx.downgrade(),
            prompt: Prompt::None,
            machines_instructed: None,
            machines_said: None,
            stop: StopState::Running,
            next_agent: None,
            session_model: None,
            pending_note: None,
            unheard: None,
            yes_on_its_way: Vec::new(),
            yes_not_told: Vec::new(),
            core: core.clone(),
            thread: thread.clone(),
            session: None,
            session_state: SessionState::Closed,
            session_began: std::time::Instant::now(),
            restart_session: Flag::No,
            folders_left: Flag::No,
            not_copied: Default::default(),
            rests_soon: Flag::No,
            waits_for: None,
            reset: ResetState::default(),
            line_waits: Flag::No,
            turn: None,
            place: None,
            held: None,
            turn_started: Flag::No,
            is_ready: Flag::No,
            is_forking: Flag::No,
            lost_chat: None,
            lost: None,
            turn_deferred_handoff: Flag::No,
            active_handoff: None,
            pending_handoff_ctx: None,
            items: HashMap::new(),
            left_open: HashMap::new(),
            subagents: HashMap::new(),
            requests: HashMap::new(),
            setup: SetupPhase::None,
            files_found: None,
            none_out: None,
            warned: Default::default(),
            files_asked: None,
            files_answered: Answers::default(),
            agent_asked: HashMap::new(),
            secret_asked: HashMap::new(),
            handovers: 0,
            dirty: HashSet::from([live_item.id.clone()]),
            flush_at: None,
            flush_retries: 0,
            resolves_after: false,
            authorship: Authorship::default(),
            title_state: TitleState::Auto,
            unprompted: Flag::No,
            goes_ahead: Flag::No,
            limits: SessionLimits::Clear,
            reported_done: Flag::No,
            live_tool_order: Vec::new(),
            rest_at: None,
            rest_armed_at: None,
            version_look: VersionLook::default(),
        };
        live_item.body = ItemBody::AssistantMessage {
            text: "initial + streamed".into(),
        };
        core.live().insert(live_item.id.clone(), live_item.clone());

        // First flush fails -> dirty ID is retained and retry deadline is armed.
        life.fails_once(0);
        assert!(actor.flush_dirty().is_err());
        assert!(actor.dirty.contains(&live_item.id));
        assert_eq!(actor.flush_retries, 1);
        assert!(actor.flush_at.is_some());

        // Retry succeeds -> dirty set clears and SQLite holds the streamed text.
        actor.flush_dirty().unwrap();
        assert!(actor.dirty.is_empty());
        assert_eq!(actor.flush_retries, 0);
        assert!(actor.flush_at.is_none());
        let stored = core
            .with_store(|s| s.item(&thread.id, &live_item.id))
            .unwrap()
            .unwrap();
        assert_eq!(stored.body, live_item.body);

        // Shutdown/stop retry helper recovers from a transient failure automatically.
        live_item.body = ItemBody::AssistantMessage {
            text: "initial + streamed + final".into(),
        };
        core.live().insert(live_item.id.clone(), live_item.clone());
        actor.dirty.insert(live_item.id.clone());
        life.fails_once(0);
        actor.flush_dirty_before_stop().await.unwrap();
        assert!(actor.dirty.is_empty());
        let stored = core
            .with_store(|s| s.item(&thread.id, &live_item.id))
            .unwrap()
            .unwrap();
        assert_eq!(stored.body, live_item.body);
    }
}
