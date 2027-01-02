// Added for Aere Agents.
//! Projects at work: each has one coordinator, a chat that stays, and
//! numbered threads whose news reach it with no window open.
//!
//! What the coordinator hears, and when, is `aere-inbox`'s to say. Here it is
//! told what happens, and what it says is to be done is done:
//!
//! - [`Core::commit_step`] is the one way events are written down. It tells
//!   the inboxes about them and writes what they are after that in the same
//!   transaction, so that a daemon killed at any point has both or neither.
//! - A step ([`aere_inbox::Step`]) writes its number down with what it does
//!   ([`StepDone`]): it is done once, whenever the daemon is killed.
//! - [`Core::spawn_projects`] does the steps, and wakes when an inbox wants
//!   to be told the time. With nothing to do it sleeps.
//!
//! Lock order: the state here, then the store. Nothing commits while it
//! holds either.

use crate::agent_limits;
use crate::handoff::is_lost;
use crate::named_projects::ARCHIVED;
use crate::project_tools::address;
use crate::thread::{Outgoing, Room, ThreadCmd, from_outside};
use crate::{BusMsg, Core, CoreResult, forks::harness_display, internal, lock};
use aere_inbox::{
    About, Chat, Do, Inbox, Origin, Outlook, Press, Reply, Settled, Shown, Step, TurnEnd, Typed,
};
use aere_inbox::{NotForwarded, Report, Reported, Talk, Wants};
use aere_tools::answer::Sender;
use aere_wire::{ArtifactCard, CardKind, Choice, Id, PLAN_KIND, PlanStep};
use loft_protocol::waits::Waits;
use loft_protocol::{
    ALLOW_HERE, Allowed, CardPress, DecisionKind, ErrorBody, ErrorCode, Event, EventEnvelope,
    Folding, HarnessId, Item, ItemBody, ItemId, ItemStatus, MessageFrom, NOT_HERE, NoticeLevel,
    ProjectId, Question, QuestionAnswer, QueuedMessage, RequestId, RequestKind, RequestReply,
    RequestStatus, Response, RuntimeRequest, StartedBy, Thread, ThreadId, ThreadRole, ThreadStatus,
    Turn, TurnId, TurnStatus, Writer,
};
use loft_store::{InboxWrite, Store, now_ms};
use serde::Deserialize as _;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant, SystemTime};
use tokio::sync::Notify;
use uuid::Uuid;

/// Nobody stopped such a turn: its message waits in line for the person.
pub(crate) const HELD: &str =
    "The message waits for the person: the thread may do more than who wrote it";
/// Why a turn that ran when the daemon ended is over.
pub(crate) const RESTARTED: &str = "Aere Agents daemon restarted during this turn";
/// How long the message of a turn that was cut off waits before it is begun
/// again, by how many were in a row. It may be what ends the daemon: so more
/// and more of the other work gets done in between, and at last it is left.
const CUT_OFF_WAITS: &[Duration] = &[
    Duration::ZERO,
    Duration::ZERO,
    Duration::from_secs(60),
    Duration::from_secs(5 * 60),
    Duration::from_secs(30 * 60),
];
/// What an agent said it still runs is over, and it may begin a turn about
/// it: for so long that turn belongs to it.
const AFTER_TASKS: Duration = Duration::from_secs(8);
/// Of an alarm that is due: never a busy loop.
const SHORTEST_SLEEP: Duration = Duration::from_millis(20);
/// The computer may have slept since: look at the clock again.
const LONGEST_SLEEP: Duration = Duration::from_secs(60);
/// Between tries to do a step that didn't work. After the last one it is left
/// out: the others wait behind it.
const STEP_TRIES: &[Duration] = &[
    Duration::from_secs(2),
    Duration::from_secs(15),
    Duration::from_secs(60),
];
/// Between tries to give a free coordinator its news: its agent's program may
/// be updated just then. After the last one they wait for its next turn.
const TELL_TRIES: &[Duration] = &[
    Duration::from_secs(2),
    Duration::from_secs(30),
    Duration::from_secs(2 * 60),
    Duration::from_secs(10 * 60),
    Duration::from_secs(60 * 60),
];

/// The step of a project's inbox that a commit does.
#[derive(Debug, Clone)]
pub(crate) struct StepDone {
    project: ProjectId,
    number: u64,
}

/// How long the daemon has run, the time the computer slept included. Never
/// goes back, whatever happens to the wall clock.
struct Clock {
    instant: Instant,
    wall: SystemTime,
    now: Duration,
    /// Tests let hours pass.
    speed: u32,
}

impl Clock {
    fn new(speed: u32) -> Self {
        Self {
            instant: Instant::now(),
            wall: SystemTime::now(),
            now: Duration::ZERO,
            speed: speed.max(1),
        }
    }

    fn now(&mut self) -> Duration {
        let (instant, wall) = (Instant::now(), SystemTime::now());
        let ran = instant.duration_since(self.instant);
        // Some systems stop the first clock while the computer sleeps.
        let passed = wall.duration_since(self.wall).unwrap_or_default().max(ran);
        (self.instant, self.wall) = (instant, wall);
        self.now += passed * self.speed;
        self.now
    }
}

pub(crate) struct Projects {
    state: Mutex<State>,
    wake: Notify,
    /// Of each project whose coordinator is being looked for and made.
    opening: Locks<ProjectId>,
    /// Of each chat that writes to another one, outside its project.
    writing: Locks<(ThreadId, ThreadId)>,
}

type Locks<K> = Mutex<HashMap<K, Weak<tokio::sync::Mutex<()>>>>;

/// The lock of `key`, which is there as long as somebody has it or waits for it.
async fn held<K: std::hash::Hash + Eq>(all: &Locks<K>, key: K) -> tokio::sync::OwnedMutexGuard<()> {
    let its = {
        let mut all = lock(all);
        all.retain(|_, its| its.strong_count() > 0);
        let there = all.get(&key).and_then(Weak::upgrade);
        there.unwrap_or_else(|| {
            let its = Arc::default();
            all.insert(key, Arc::downgrade(&its));
            its
        })
    };
    its.lock_owned().await
}

impl Projects {
    /// Held while the coordinator of `project` is looked for and made: two
    /// apps that ask at once get the same one. Other projects don't wait.
    pub(crate) async fn opening(&self, project: &ProjectId) -> tokio::sync::OwnedMutexGuard<()> {
        held(&self.opening, project.clone()).await
    }

    /// Held while `from` writes to `to`: what became of that is said after the line that it wrote.
    pub(crate) async fn writing(
        &self,
        from: &ThreadId,
        to: &ThreadId,
    ) -> tokio::sync::OwnedMutexGuard<()> {
        held(&self.writing, (from.clone(), to.clone())).await
    }
}

struct State {
    clock: Clock,
    talk: Talk,
    names: HashMap<ProjectId, Named>,
    homes: HashMap<ProjectId, Home>,
    chats: HashMap<ThreadId, Known>,
    /// The person's apps that are connected.
    apps: usize,
    on_screen: HashMap<ThreadId, usize>,
    /// Projects whose inbox couldn't be read. What is written down of them
    /// stays as it is, for the next start.
    unread: HashSet<ProjectId>,
    /// The last step done in projects that have no chat.
    done: HashMap<ProjectId, u64>,
}

/// One project.
struct Home {
    inbox: Inbox,
    /// The inbox as it is to be written down, when that didn't work yet.
    unwritten: Option<Vec<u8>>,
    coordinator: Option<ThreadId>,
    /// The person's newest message that the coordinator got, for the threads
    /// it is passed on to.
    latest: Option<Outgoing>,
    forms: HashMap<Id, Form>,
    /// What was answered on this computer since the daemon started, until the
    /// agent has it.
    here: HashSet<Id>,
    /// Steps are done one after the other.
    doing: Arc<tokio::sync::Mutex<()>>,
    is_called: bool,
    /// For the step `step_tried`, which didn't work.
    step: Again,
    step_tried: u64,
    /// For news that a free coordinator didn't take.
    tell: Again,
    rests: HomeRests,
}

/// Which of a project's steps wait while the person can still take back that
/// they deleted something.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum HomeRests {
    #[default]
    No,
    /// Its coordinator's chat: nothing goes into the new one, which an Undo
    /// takes away.
    ForChat,
    /// The project itself.
    Aside,
}

/// Something that is tried again, a little later each time.
#[derive(Default)]
struct Again {
    tries: usize,
    at: Option<Duration>,
}

impl Again {
    /// It didn't work. `false`: it was tried often enough.
    fn later(&mut self, now: Duration, waits: &[Duration]) -> bool {
        self.at = waits.get(self.tries).map(|wait| now + *wait);
        self.tries += 1;
        self.at.is_some()
    }

    fn is_due(&mut self, now: Duration) -> bool {
        self.at.take_if(|at| *at <= now).is_some()
    }
}

/// What the events of a commit change, as it was before.
#[derive(Default)]
struct Undo {
    chats: Vec<(ThreadId, Option<Known>)>,
    homes: Vec<(ProjectId, Option<HomeBefore>)>,
    removed: Vec<(ProjectId, Option<Named>, Option<Home>)>,
}

struct HomeBefore {
    inbox: aere_inbox::Before,
    unwritten: Option<Vec<u8>>,
    coordinator: Option<ThreadId>,
    latest: Option<Outgoing>,
    forms: HashMap<Id, Form>,
    rests: HomeRests,
}

impl HomeBefore {
    fn of(home: &Home) -> Self {
        Self {
            inbox: home.inbox.before(),
            unwritten: home.unwritten.clone(),
            coordinator: home.coordinator.clone(),
            latest: home.latest.clone(),
            forms: home.forms.clone(),
            rests: home.rests,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Coordinator,
    /// A coordinator that the person deleted and can still take back: its
    /// project hears nothing of it.
    Aside,
    Thread,
    /// The inbox was told that it started.
    StartedThread,
}

impl Kind {
    fn is_coordinator(self) -> bool {
        matches!(self, Self::Coordinator | Self::Aside)
    }

    fn is_aside(self) -> bool {
        matches!(self, Self::Aside)
    }

    fn set_aside(&mut self) {
        if matches!(self, Self::Coordinator) {
            *self = Self::Aside;
        }
    }

    fn take_aside(&mut self) -> bool {
        if matches!(self, Self::Aside) {
            *self = Self::Coordinator;
            true
        } else {
            false
        }
    }

    fn mark_started(&mut self) -> bool {
        match self {
            Self::Thread => {
                *self = Self::StartedThread;
                false
            }
            Self::StartedThread => true,
            _ => false,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Resolution {
    Open,
    Resolved,
}

impl Resolution {
    fn from_bool(resolved: bool) -> Self {
        if resolved { Self::Resolved } else { Self::Open }
    }

    fn is_resolved(self) -> bool {
        matches!(self, Self::Resolved)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Availability {
    Ready,
    StartsAgain,
    UsedUp,
    StartsAgainUsedUp,
}

impl Availability {
    fn new(starts_again: bool, is_used_up: bool) -> Self {
        match (starts_again, is_used_up) {
            (false, false) => Self::Ready,
            (true, false) => Self::StartsAgain,
            (false, true) => Self::UsedUp,
            (true, true) => Self::StartsAgainUsedUp,
        }
    }

    fn starts_again(self) -> bool {
        matches!(self, Self::StartsAgain | Self::StartsAgainUsedUp)
    }

    fn is_used_up(self) -> bool {
        matches!(self, Self::UsedUp | Self::StartsAgainUsedUp)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Author {
    Person,
    Other,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TurnKind {
    Message,
    Housekeeping,
    Own,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PlanAnswer {
    Undecided,
    Declined,
}

struct EndedTurn {
    kind: TurnKind,
    plan: PlanAnswer,
}

#[derive(Clone)]
enum TurnPhase {
    Idle {
        author: Author,
    },
    Running {
        id: TurnId,
        author: Author,
        kind: TurnKind,
        plan: PlanAnswer,
    },
}

impl TurnPhase {
    fn idle() -> Self {
        Self::Idle {
            author: Author::Other,
        }
    }

    fn is_running(&self) -> bool {
        matches!(self, Self::Running { .. })
    }

    fn is_turn(&self, id: Option<&TurnId>) -> bool {
        match self {
            Self::Running { id: mine, .. } => id.is_some_and(|id| id == mine),
            Self::Idle { .. } => false,
        }
    }

    fn author(&self) -> Author {
        match self {
            Self::Idle { author } | Self::Running { author, .. } => *author,
        }
    }

    fn is_own(&self) -> bool {
        matches!(
            self,
            Self::Running {
                kind: TurnKind::Own,
                ..
            }
        )
    }

    fn start(&mut self, id: TurnId, author: Author, kind: TurnKind) {
        *self = Self::Running {
            id,
            author,
            kind,
            plan: PlanAnswer::Undecided,
        };
    }

    fn set_author(&mut self, author: Author) {
        match self {
            Self::Idle { author: current }
            | Self::Running {
                author: current, ..
            } => {
                *current = author;
            }
        }
    }

    fn clear_plan(&mut self) {
        if let Self::Running { plan, .. } = self {
            *plan = PlanAnswer::Undecided;
        }
    }

    fn decline_plan(&mut self, declined: bool) {
        if let Self::Running { plan, .. } = self {
            *plan = if declined {
                PlanAnswer::Declined
            } else {
                PlanAnswer::Undecided
            };
        }
    }

    fn end(&mut self) {
        let author = self.author();
        *self = Self::Idle { author };
    }

    fn finish(&mut self) -> EndedTurn {
        let ended = match self {
            Self::Running { kind, plan, .. } => EndedTurn {
                kind: *kind,
                plan: *plan,
            },
            Self::Idle { .. } => EndedTurn {
                kind: TurnKind::Message,
                plan: PlanAnswer::Undecided,
            },
        };
        let author = self.author();
        *self = Self::Idle { author };
        ended
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WaitingBy {
    Other,
    Person,
}

impl Default for WaitingBy {
    fn default() -> Self {
        Self::Other
    }
}

#[derive(Clone, Copy, Default)]
struct InLine {
    count: usize,
    persons: WaitingBy,
}

impl InLine {
    fn of(queue: &[QueuedMessage]) -> Self {
        Self {
            count: in_line(queue),
            persons: if queue.iter().any(|m| m.from.is_none()) {
                WaitingBy::Person
            } else {
                WaitingBy::Other
            },
        }
    }

    fn is_empty(self) -> bool {
        self.count == 0
    }

    fn has_persons(self) -> bool {
        matches!(self.persons, WaitingBy::Person)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Uncommitted {
    No,
    Yes,
}

impl Uncommitted {
    fn take(&mut self) -> bool {
        let was = matches!(self, Self::Yes);
        *self = Self::No;
        was
    }
}

/// What is known of a chat of a project, to say what an event changed.
#[derive(Clone)]
struct Known {
    project: ProjectId,
    id: Id,
    kind: Kind,
    agent: HarnessId,
    title: String,
    /// Where it works.
    folder: String,
    resolved: Resolution,
    tasks: usize,
    tasks_ended: Option<Duration>,
    availability: Availability,
    turn: TurnPhase,
    /// A coordinator's last turn failed, or the person stopped it: no news
    /// for it until its next turn.
    rests: Option<Rest>,
    line: InLine,
    /// Its agent was told, in this turn, that it left changes uncommitted.
    told_uncommitted: Uncommitted,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Rest {
    Failed,
    /// Nor does what an agent writes to it wake it.
    Stopped,
}

impl Rest {
    fn after(turn: &Turn) -> Option<Self> {
        match turn.status {
            TurnStatus::Failed => Some(Self::Failed),
            // One that the end of the daemon cut off goes on.
            TurnStatus::Interrupted => match turn.error.as_deref() {
                Some(RESTARTED | HELD | ARCHIVED) => None,
                _ => Some(Self::Stopped),
            },
            _ => None,
        }
    }
}

/// Whether `turn` was never begun, and its message is back in line for the
/// person.
fn was_held(turn: &Turn) -> bool {
    turn.status == TurnStatus::Interrupted && turn.error.as_deref() == Some(HELD)
}

/// The same when the project was put away: it goes on when that is back.
pub(crate) fn was_put_away(turn: &Turn) -> bool {
    turn.status == TurnStatus::Interrupted && turn.error.as_deref() == Some(ARCHIVED)
}

pub(crate) fn is_back_in_line(turn: &Turn) -> bool {
    was_held(turn) || was_put_away(turn)
}

/// The chat of the coordinator of `project` that is there. (One that was
/// deleted, and can still come back, isn't.)
fn its_chat(chats: &HashMap<ThreadId, Known>, project: &ProjectId) -> Option<ThreadId> {
    let mut its = chats.iter().filter(|(_, known)| {
        known.is_coordinator() && !known.is_aside() && known.project == *project
    });
    its.next().map(|(id, _)| id.clone())
}

/// Whether the agent itself, and none of its helpers, finished a message.
fn is_said(item: &Item) -> bool {
    matches!(item.body, ItemBody::AssistantMessage { .. })
        && item.status != ItemStatus::InProgress
        && item.parent_id.is_none()
}

/// When the person stopped the thread, if they and no agent wrote to it since.
/// Its own agent may have begun turns by itself.
fn stopped_at(store: &Store, id: &ThreadId, turns: &[Turn]) -> anyhow::Result<Option<i64>> {
    let line = store.thread(id)?.and_then(|thread| thread.stopped_at_ms);
    let is_stopped = |turn: &&Turn| Rest::after(turn) == Some(Rest::Stopped);
    if line.is_none() && !turns.iter().any(|turn| is_stopped(&turn)) {
        return Ok(None);
    }
    let items = store.items(id)?;
    let was_asked_for = |turn: &Turn| {
        let of_it = items
            .iter()
            .filter(|i| i.turn_id.as_ref() == Some(&turn.id));
        of_it.into_iter().any(|item| match item.body {
            ItemBody::UserMessage { .. } => true,
            // Another agent went on with what was asked for.
            ItemBody::Handoff { carries_on, .. } => carries_on,
            _ => false,
        })
    };
    let since = turns.iter().rposition(was_asked_for);
    let stopped = turns[since.unwrap_or(0)..].iter().filter(is_stopped);
    let turn = stopped.map(|t| t.ended_at_ms.unwrap_or(t.started_at_ms));
    let began = since.map(|at| turns[at].started_at_ms);
    Ok(turn.chain(line.filter(|at| Some(*at) >= began)).max())
}

/// Whether the person said this: typed, answered or allowed it.
pub(crate) fn is_their_word(message: &QueuedMessage) -> bool {
    use MessageFrom::{Allowed, Answer, Reply};
    matches!(
        message.from,
        None | Some(Answer { .. } | Allowed | Reply { .. })
    )
}

/// Whether a message that no agent got goes back in line when the person stops
/// the turn that it began: nobody writes it again. (They can say their own once
/// more, and what only has the agent go on is what they stopped.)
pub(crate) fn outlives_stop(message: &QueuedMessage) -> bool {
    !is_their_word(message) && ![crate::thread::CARRY_ON, CUT_OFF].contains(&&*message.text)
}

/// Whether the person had stopped `turn` before its agent got its message, when
/// Aere ended. The agent was still at something else.
pub(crate) fn was_stopped(thread: &Thread, turn: &Turn) -> bool {
    (thread.stopped_at_ms).is_some_and(|at| at >= turn.started_at_ms)
}

/// Whether something in `line` waits for the person, and with it all of it:
/// what they typed, and what else they said before they stopped the thread.
fn has_persons(stopped_at: Option<i64>, line: &[QueuedMessage]) -> bool {
    let is_held =
        |m: &QueuedMessage| is_their_word(m) && stopped_at.is_some_and(|at| m.queued_at_ms <= at);
    line.iter()
        .any(|m| matches!(m.from, None | Some(MessageFrom::Reply { .. })) || is_held(m))
}

/// Whether all of `line` was there when the person stopped the thread, or
/// what waits for them is: a turn that its agent began by itself doesn't
/// bring that on, nor does an engine that is started again.
fn stays_stopped(stopped_at: Option<i64>, line: &[QueuedMessage]) -> bool {
    let is_before = |m: &QueuedMessage| stopped_at.is_some_and(|at| m.queued_at_ms <= at);
    let mut theirs = line.iter().filter(|m| is_their_word(m)).peekable();
    match theirs.peek() {
        Some(_) => theirs.all(is_before),
        None => !line.is_empty() && line.iter().all(is_before),
    }
}

fn rest_of(store: &Store, id: &ThreadId) -> anyhow::Result<Option<Rest>> {
    let turns = store.turns(id)?;
    Ok(match stopped_at(store, id, &turns)? {
        Some(_) => Some(Rest::Stopped),
        None => turns.last().and_then(Rest::after),
    })
}

/// A request with several questions: a card has one.
#[derive(Clone)]
struct Form {
    request: RuntimeRequest,
    questions: Vec<Question>,
    at: usize,
    answers: Vec<QuestionAnswer>,
}

pub(crate) fn wire(id: &str) -> Option<Id> {
    Uuid::parse_str(id).ok().map(Id::from)
}

/// The thread that a notification of the inbox's is about: a question's says
/// it, and that of one that failed or is stuck.
fn notice_of(key: &str) -> Option<ThreadId> {
    let about = key.strip_prefix("question.");
    let mut parts = about.or_else(|| key.strip_prefix("stuck."))?.split('.');
    parts.next()?.parse().ok().map(|id| ThreadId(plain(id)))
}

/// An id as the rest of the daemon writes it.
fn plain(id: Id) -> String {
    Uuid::from(id).to_string()
}

fn chance() -> aere_inbox::Chance {
    // A v4 id's bytes are the system's randomness, but for six bits.
    Box::new(|| Uuid::new_v4().into_bytes())
}

/// Who wrote a message, as agents are told.
pub(crate) fn sender(from: Option<&MessageFrom>) -> Sender {
    match from {
        None => Sender::Person,
        Some(MessageFrom::Forwarded { note, .. }) => Sender::Forwarded { note: note.clone() },
        Some(MessageFrom::Updates { .. }) => Sender::Update,
        Some(MessageFrom::Answer { .. }) => Sender::Picked,
        Some(MessageFrom::Change) => Sender::Change,
        // Their yes, in words.
        Some(MessageFrom::Allowed | MessageFrom::Reply { .. }) => Sender::Person,
        Some(MessageFrom::Coordinator) => Sender::Coordinator,
        Some(MessageFrom::Thread { number }) => Sender::Thread(aere_tools::ThreadId(*number)),
        Some(MessageFrom::OtherProject { name, .. }) => Sender::OtherProject(name.clone()),
        Some(MessageFrom::OtherThread {
            number,
            project,
            thread,
            ..
        }) => Sender::OtherThread {
            thread: aere_tools::ThreadId(*number),
            project: project.clone(),
            answers_go_to: address(thread),
        },
        Some(MessageFrom::OtherChat { title, thread }) => Sender::OtherChat {
            title: title.clone(),
            answers_go_to: address(thread),
        },
        Some(MessageFrom::Automation) => Sender::Automation,
    }
}

impl Core {
    /// Before a message goes to its agent: whether the person lets that one answer it is what they want now, not when it came. It stays
    /// with the message, so that they can see what the agent was told.
    pub(crate) fn mark_whether_it_may_answer(&self, from: Option<&mut MessageFrom>) {
        if let Some(
            MessageFrom::OtherProject { may_answer, .. }
            | MessageFrom::OtherThread { may_answer, .. },
        ) = from
        {
            *may_answer = self.config().projects.answer_others;
        }
    }

    /// What waits for the person on the cards of the coordinator's own questions.
    #[cfg(test)]
    pub(crate) fn coordinators_questions(&self, project: &ProjectId) -> Vec<RequestId> {
        let state = self.projects.state();
        let waiting = state.homes[project].inbox.questions_of(Chat::Coordinator);
        waiting.into_iter().map(|id| RequestId(plain(id))).collect()
    }

    /// A message as its agent gets it now.
    pub(crate) fn delivered(
        &self,
        agent: &HarnessId,
        from: Option<&MessageFrom>,
        text: &str,
    ) -> String {
        if let Some(MessageFrom::Answer {
            said: Some(said), ..
        }) = from
            && said.agent == *agent
        {
            return said.text.clone();
        }
        let is_marked = matches!(
            from,
            Some(
                MessageFrom::OtherProject {
                    may_answer: true,
                    ..
                } | MessageFrom::OtherThread {
                    may_answer: true,
                    ..
                }
            )
        );
        sender(from).deliver(text, is_marked && self.config().projects.answer_others)
    }
}

/// The same, for whoever reads later what was said: nothing is allowed then.
pub(crate) fn delivered(from: Option<&MessageFrom>, text: &str) -> String {
    sender(from).deliver(text, false)
}

// MARK: Questions that don't hold up a turn

pub(crate) fn is_ask_person(request: &RuntimeRequest) -> bool {
    request.is_ask_person()
}

pub(crate) fn ask_person_detail(question: &Question) -> serde_json::Value {
    serde_json::json!({ "questions": [question], loft_protocol::ASKED_WITH: loft_protocol::ASK_PERSON })
}

/// The person's answer, for the agent.
pub(crate) fn ask_person_answered(
    request: &RuntimeRequest,
    decision: DecisionKind,
    answer: Option<&RequestReply>,
) -> String {
    let questions = request.questions();
    let given: Vec<&str> = answer
        .into_iter()
        .flat_map(|reply| reply.answers.iter())
        .flat_map(|one| one.answers.iter().map(String::as_str))
        .filter(|one| !one.trim().is_empty())
        .collect();
    let is_no = matches!(decision, DecisionKind::Deny | DecisionKind::DenyAndStop);
    if is_no || given.is_empty() {
        return "They skipped the question without answering.".to_owned();
    }
    let is_label = |one: &&str| {
        let mut options = questions.iter().flat_map(|q| q.options.iter());
        options.any(|option| option.label == **one)
    };
    if given.iter().all(is_label) {
        format!("They picked: {}", given.join(", "))
    } else {
        format!("They answered in their own words: {}", given.join("\n"))
    }
}

/// The same, for a question that the agent doesn't wait for any more.
fn answered_late(question: Option<&Question>, words: &str) -> String {
    let which = match question {
        // The agent's words, in a message that is the person's.
        Some(question) => agent_limits::quoted(&question.question, 160),
        None => "your question".to_owned(),
    };
    format!("They answered {which} in their own words, after it was closed: {words}")
}

// MARK: What the inbox is told

fn notice(waits: Waits) -> aere_inbox::Notice {
    aere_inbox::Notice {
        title: waits.title,
        line: waits.line,
    }
}

/// A permission in words. All of what is asked for has to be in them, or the
/// line break makes the card one that takes only a no: what it doesn't show
/// is allowed in the thread. `folder`: where the thread works.
fn permission(request: &RuntimeRequest, folder: &str) -> Wants {
    let detail = &request.detail;
    let offers = Allowed::deserialize(&detail[ALLOW_HERE]).ok();
    let no_always = detail[NOT_HERE].as_str().map(str::to_owned);
    if let Some((kind, tool)) = about_files(request, folder, offers.as_ref()) {
        return Wants::Permission {
            tool,
            kind: kind.to_owned(),
            offers_always: offers.is_some(),
            no_always,
        };
    }
    let kind = match request.kind {
        RequestKind::Plan => PLAN_KIND,
        RequestKind::Secret => "secret",
        RequestKind::FileChangeApproval => "edit",
        RequestKind::ToolApproval | RequestKind::Question => "execute",
    };
    let command = detail
        .pointer("/input/command")
        .or_else(|| detail.pointer("/input/CommandLine"))
        .and_then(|c| c.as_str());
    let name = detail.get("tool").and_then(|t| t.as_str());
    let is_shell = matches!(name, Some("Bash" | "Shell"));
    // Another tool's "command" can be anything.
    let command = command.filter(|_| is_shell);
    let (title, is_call) = (&request.title, request.kind == RequestKind::ToolApproval);
    let mut tool = match (command, name.map(|n| n.strip_prefix("mcp__").unwrap_or(n))) {
        // Why its reviewer refused it stands in the thread, so that is where
        // it can be allowed.
        (Some(command), _) if request.is_held() => format!("Held back: {command}"),
        (Some(command), _) => format!("Run: {command}"),
        // The title can be a description that anyone wrote.
        (None, Some(name)) if is_call && !is_name(title, name) => format!("{name}: {title}"),
        (None, _) => title.clone(),
    };
    // What only looks like a command has to be looked at in the thread.
    let is_like_command = command.is_none()
        && (is_shell
            || tool
                .split_once([':', '\u{ff1a}', '\u{2236}', '\u{a789}'])
                .is_some_and(|(before, _)| {
                    let before = before.trim().to_lowercase();
                    ["run", "shell", "bash"].contains(&before.as_str())
                }));
    let is_said = |key: &str, what: &serde_json::Value| match (key, command) {
        ("command" | "CommandLine", Some(cmd)) => what.as_str() == Some(cmd),
        // The agent's own words about the command, which allow nothing.
        ("description" | "toolSummary", Some(_)) => what.is_string(),
        ("timeout" | "WaitMsBeforeAsync" | "NotificationTimeoutSeconds", Some(_)) => {
            what.is_number()
        }
        ("BypassSandbox", Some(_)) => *what == serde_json::Value::Bool(false),
        ("cwd", Some(_)) => what.as_str() == Some(folder),
        _ => what.is_null(),
    };
    // Named by its title alone, with nothing to it.
    let all_said = match detail.get("input") {
        Some(serde_json::Value::Object(input)) => input.iter().all(|(k, v)| is_said(k, v)),
        _ => false,
    };
    // What a yes that lasts would cover: this one doesn't last. And an agent
    // may say why it wants to run a command.
    let is_beside = |key: &str| {
        matches!(
            key,
            "tool" | "input" | "covers" | "always" | ALLOW_HERE | NOT_HERE
        ) || key == "decision_reason" && command.is_some()
    };
    let has_more = detail.as_object().is_none_or(|all| {
        all.iter()
            .any(|(key, what)| !is_beside(key) && !what.is_null())
    });
    // One that asks for a yes that lasts, and no other: that isn't on this card.
    let has_more = has_more || !request.options.contains(&DecisionKind::AllowOnce);
    let is_unclear = is_like_command || name.is_none();
    if !all_said || has_more || is_unclear || !is_call {
        tool.push_str("\n(more)");
    }
    Wants::Permission {
        tool,
        kind: kind.to_owned(),
        offers_always: offers.is_some(),
        no_always,
    }
}

/// The kind and the words of a step about files of the project, or its
/// memory: which ones it is about. What a change does to them stands in the
/// thread.
fn about_files(
    request: &RuntimeRequest,
    folder: &str,
    offers: Option<&Allowed>,
) -> Option<(&'static str, String)> {
    let detail = &request.detail;
    let input = detail["input"].as_object()?;
    if offers == Some(&Allowed::Memory) {
        return Some((
            "memory",
            "Use the project\u{2019}s memory\n(more)".to_owned(),
        ));
    }
    if offers == Some(&Allowed::ProjectTools) {
        return Some((
            "project",
            "Use this project\u{2019}s Aere tools\n(more)".to_owned(),
        ));
    }
    let kind = match (request.kind, detail["tool"].as_str()?) {
        (RequestKind::FileChangeApproval, _) => "edit",
        (RequestKind::ToolApproval, "Read") => "read",
        (RequestKind::ToolApproval, "Grep" | "Glob" | "Search") => "search",
        _ => return None,
    };
    let paths = crate::allowed_here::paths(detail).filter(|all| !all.is_empty())?;
    let short = |path: &String| {
        let inside = Path::new(path).strip_prefix(folder).ok();
        let inside = inside.and_then(|p| p.to_str()).filter(|p| !p.is_empty());
        inside.unwrap_or(path).to_owned()
    };
    let paths = paths.iter().map(short).collect::<Vec<_>>().join(", ");
    let (words, said): (_, &[&str]) = match kind {
        "edit" => (format!("Edit files: {paths}"), &[]),
        // How much of it is read makes no difference.
        "read" => (
            format!("Read files: {paths}"),
            &["file_path", "path", "offset", "limit"],
        ),
        _ => (
            format!(
                "Search files: {} in {paths}",
                input.get("pattern").and_then(|p| p.as_str())?
            ),
            &["pattern", "path"],
        ),
    };
    let has_more = !input
        .iter()
        .all(|(key, what)| what.is_null() || said.contains(&key.as_str()));
    // Where the agent's program holds it back is one of the paths.
    let is_beside = |key: &str| {
        matches!(
            key,
            "tool" | "input" | "covers" | "always" | "blocked_path" | ALLOW_HERE | NOT_HERE
        )
    };
    let more = detail.as_object()?;
    let has_more = has_more
        || more
            .iter()
            .any(|(key, what)| !is_beside(key) && !what.is_null())
        || !request.options.contains(&DecisionKind::AllowOnce);
    let more = if has_more { "\n(more)" } else { "" };
    Some((kind, format!("{words}{more}")))
}

/// Whether a call's title is its tool's name and nothing else.
fn is_name(title: &str, tool: &str) -> bool {
    let title = title.strip_prefix("MCP: ").unwrap_or(title);
    title.replace(" \u{b7} ", "__") == tool
}

fn on_the_card(question: &Question, at: usize, of: usize) -> aere_wire::Question {
    let some = |text: &str| (!text.trim().is_empty()).then(|| text.to_owned());
    let options = question.options.iter().map(|option| Choice {
        label: option.label.clone(),
        detail: some(&option.description),
    });
    aere_wire::Question {
        header: some(&question.header),
        text: question.question.clone(),
        options: options.collect(),
        multi_select: question.multi_select,
        allows_other: question.allow_other || question.options.is_empty(),
        is_secret: question.secret,
        is_stored: None,
        source: None,
        earlier_answer: None,
        answered_before: None,
        position_index: at as i64,
        position_count: of as i64,
        change: None,
    }
}

fn how_settled(request: &RuntimeRequest) -> Settled {
    if request.status == RequestStatus::Expired {
        return Settled::TurnEnded;
    }
    let is_question = request.kind == RequestKind::Question && !request.is_change();
    match request.decision {
        None => Settled::TurnEnded,
        Some(DecisionKind::Deny | DecisionKind::DenyAndStop) if is_question => Settled::Skipped,
        Some(DecisionKind::Deny | DecisionKind::DenyAndStop) => Settled::Denied,
        Some(_) if is_question => {
            let answers = request.reply.iter().flat_map(|reply| reply.answers.iter());
            let words = answers.flat_map(|one| one.answers.iter().map(String::as_str));
            Settled::Answered(words.collect::<Vec<_>>().join(", "))
        }
        Some(DecisionKind::AllowOnce) => Settled::AllowedOnce,
        Some(DecisionKind::AllowSession) => Settled::Allowed,
    }
}

/// "/compact" and the like: the person looks after the chat itself.
fn is_housekeeping(text: &str) -> bool {
    matches!(
        text.split_whitespace().next(),
        Some("/compact" | "/clear" | "/context" | "/status")
    )
}

impl Known {
    fn of(thread: &Thread) -> Option<Self> {
        let is_coordinator = thread.role? == ThreadRole::Coordinator;
        Some(Self {
            project: thread.project_id.clone(),
            id: wire(thread.id.as_str())?,
            kind: if is_coordinator {
                Kind::Coordinator
            } else {
                Kind::Thread
            },
            agent: thread.harness.clone(),
            title: thread.title.clone(),
            folder: thread.cwd.clone(),
            resolved: Resolution::from_bool(is_put_away(thread)),
            tasks: 0,
            tasks_ended: None,
            availability: Availability::new(false, thread.limit.is_some()),
            turn: TurnPhase::idle(),
            rests: None,
            line: InLine::default(),
            told_uncommitted: Uncommitted::No,
        })
    }

    fn is_coordinator(&self) -> bool {
        self.kind.is_coordinator()
    }

    fn is_aside(&self) -> bool {
        self.kind.is_aside()
    }

    fn chat(&self) -> Chat {
        if self.kind.is_coordinator() {
            Chat::Coordinator
        } else {
            Chat::Thread(self.id)
        }
    }

    /// Something is in line, and nothing brings it on.
    fn waits(&self) -> bool {
        !self.line.is_empty()
            && !self.turn.is_running()
            && !self.resolved.is_resolved()
            && self.rests != Some(Rest::Stopped)
    }

    /// For a coordinator: a message may go to it.
    fn is_free(&self) -> bool {
        matches!(self.stands(), aere_inbox::Event::CoordinatorFree)
    }

    /// For a coordinator: what its inbox hears of it.
    fn stands(&self) -> aere_inbox::Event {
        if self.turn.is_running() {
            return aere_inbox::Event::CoordinatorBusy;
        }
        // What is in line then waits too.
        if self.rests.is_some() || self.availability.is_used_up() {
            return aere_inbox::Event::CoordinatorRests {
                is_stopped: self.rests == Some(Rest::Stopped),
            };
        }
        if self.availability.starts_again() || !self.line.is_empty() {
            return aere_inbox::Event::CoordinatorBusy;
        }
        aere_inbox::Event::CoordinatorFree
    }
}

/// Whether an answer from a project is in line, and nothing that the person wrote.
fn is_answered(queue: &[QueuedMessage]) -> bool {
    let mut on_its_way = queue.iter().filter(|message| !message.is_held);
    queue.iter().all(|message| message.from.is_some())
        && on_its_way.any(|message| from_outside(message.from.as_ref()).is_some())
}

/// One that the thread's permissions hold isn't on its way.
fn in_line(queue: &[QueuedMessage]) -> usize {
    queue.iter().filter(|m| !m.is_held).count()
}

pub(crate) fn is_put_away(thread: &Thread) -> bool {
    thread.is_resolved() || thread.status == ThreadStatus::Archived
}

fn about(thread: &Thread) -> Option<About> {
    let ThreadRole::Thread {
        number, started_by, ..
    } = thread.role?
    else {
        return None;
    };
    Some(About {
        number,
        title: thread.title.clone(),
        agent: thread.harness.to_string(),
        agent_name: harness_display(&thread.harness),
        origin: match started_by {
            StartedBy::Person => Origin::Person,
            StartedBy::Plan => Origin::Plan,
            StartedBy::Coordinator => Origin::Coordinator,
            StartedBy::Automation => Origin::Automation,
        },
    })
}

impl Home {
    fn new(inbox: Inbox) -> Self {
        Self {
            inbox,
            unwritten: None,
            coordinator: None,
            latest: None,
            forms: HashMap::new(),
            here: HashSet::new(),
            doing: Arc::default(),
            is_called: false,
            step: Again::default(),
            step_tried: 0,
            tell: Again::default(),
            rests: HomeRests::default(),
        }
    }

    /// Whether `step` waits until it is certain that what the person deleted
    /// is gone, or is back.
    fn is_held(&self, step: &Step) -> bool {
        let is_for_chat = matches!(
            step.what,
            Do::Show(_) | Do::Tell { .. } | Do::Unfold | Do::Say { .. }
        );
        match self.rests {
            HomeRests::No => false,
            HomeRests::ForChat => is_for_chat,
            HomeRests::Aside => true,
        }
    }

    /// The step to do now.
    fn next_step(&self) -> Option<&Step> {
        self.inbox.next().filter(|step| !self.is_held(step))
    }

    fn asked(&mut self, now: Duration, chat: Chat, known: &Known, request: &RuntimeRequest) {
        let Some(id) = wire(request.id.as_str()) else {
            return;
        };
        let questions = request.questions();
        let wants = if request.kind == RequestKind::Question && !questions.is_empty() {
            let wants = Wants::Question(on_the_card(&questions[0], 0, questions.len()));
            let form = Form {
                request: request.clone(),
                questions,
                at: 0,
                answers: Vec::new(),
            };
            self.forms.insert(id, form);
            wants
        } else {
            permission(request, &known.folder)
        };
        let agent = harness_display(&known.agent);
        let asked = aere_inbox::Event::Asked {
            chat,
            request: id,
            wants,
            notice: notice(Waits::of(&agent, request, &known.title)),
            holds_turn: !request.holds_no_turn(),
        };
        self.inbox.hear(now, asked);
    }

    /// After a restart: how far the person had got with a request of several questions was only in memory, and a card for a later one of
    /// them belongs to nothing any more. It begins with the first again.
    fn ask_from_the_start(
        &mut self,
        now: Duration,
        known: &Known,
        thread: &ThreadId,
        open: &[RuntimeRequest],
    ) {
        let here = || open.iter().filter(|r| r.thread_id == *thread);
        let waits: Vec<Id> = here().filter_map(|r| wire(r.id.as_str())).collect();
        let chat = known.chat();
        let on_cards = self.inbox.questions_of(chat);
        let is_begun = |r: &&RuntimeRequest| {
            r.holds_no_turn()
                && r.questions().len() > 1
                && wire(r.id.as_str())
                    .is_some_and(|id| !on_cards.contains(&id) && !self.inbox.is_answering(id))
        };
        let begun: Vec<&RuntimeRequest> = here().filter(is_begun).collect();
        if begun.is_empty() {
            return;
        }
        for request in on_cards.iter().filter(|id| !waits.contains(id)) {
            let settled = aere_inbox::Event::Settled {
                chat,
                request: *request,
                how: Settled::WentBack,
            };
            self.inbox.hear(now, settled);
        }
        for request in begun {
            self.asked(now, chat, known, request);
        }
    }

    fn settled(&mut self, now: Duration, chat: Chat, request: &RuntimeRequest) {
        // The card that stands for it now may be a later question's.
        let mut ids: Vec<Id> = wire(request.id.as_str()).into_iter().collect();
        self.forms.retain(|id, form| {
            let is_it = form.request.id == request.id;
            if is_it && !ids.contains(id) {
                ids.push(*id);
            }
            !is_it
        });
        for id in ids {
            self.here.remove(&id);
            let settled = aere_inbox::Event::Settled {
                chat,
                request: id,
                how: how_settled(request),
            };
            self.inbox.hear(now, settled);
        }
    }

    /// The bytes to write down, if there are any.
    fn take_unwritten(&mut self) -> Option<Vec<u8>> {
        if let Some(bytes) = self.inbox.to_save() {
            self.unwritten = Some(bytes);
        }
        self.unwritten.take()
    }
}

/// What a project's inbox has to know of it.
#[derive(Clone, Default)]
struct Named {
    name: String,
    is_muted: bool,
}

impl Named {
    fn of(project: &loft_protocol::Project) -> Self {
        Self {
            name: project.name.clone(),
            is_muted: project.is_muted,
        }
    }

    fn heard(&self) -> aere_inbox::Event {
        aere_inbox::Event::Project {
            name: self.name.clone(),
            is_muted: self.is_muted,
        }
    }
}

impl State {
    fn home(&mut self, project: &ProjectId) -> &mut Home {
        let now = self.clock.now();
        let is_away = self.apps == 0;
        let named = self.names.get(project).cloned().unwrap_or_default();
        let done = self.done.get(project).copied().unwrap_or_default();
        self.homes.entry(project.clone()).or_insert_with(|| {
            let mut home = Home::new(Inbox::new(&named.name, done, chance()));
            if named.is_muted {
                home.inbox.hear(now, named.heard());
            }
            if is_away {
                home.inbox.hear(now, aere_inbox::Event::Left);
            }
            home
        })
    }

    /// What has to be put back if `events` can't be written down. The words
    /// and steps of an agent at work come all the time, and need nothing, but
    /// for what a coordinator said.
    fn before(&self, events: &[Event]) -> Undo {
        let mut undo = Undo::default();
        for event in events {
            let (thread, project) = match event {
                Event::ItemUpserted { item }
                    if !matches!(item.body, ItemBody::UserMessage { .. })
                        && !(is_said(item)
                            && (self.chats.get(&item.thread_id))
                                .is_some_and(Known::is_coordinator)) =>
                {
                    continue;
                }
                Event::ThreadCreated { thread } => (Some(&thread.id), Some(&thread.project_id)),
                Event::ProjectUpdated { project } | Event::ProjectBack { project } => {
                    (None, Some(&project.id))
                }
                Event::ProjectAside { project_id } => (None, Some(project_id)),
                _ => (event.thread_id(), None),
            };
            let known = thread.and_then(|id| self.chats.get(id));
            if let Some(id) = thread
                && !undo.chats.iter().any(|(one, _)| one == id)
            {
                undo.chats.push((id.clone(), known.cloned()));
            }
            if let Some(id) = project.or(known.map(|known| &known.project))
                && !undo.homes.iter().any(|(one, _)| one == id)
            {
                let home = self.homes.get(id).map(HomeBefore::of);
                undo.homes.push((id.clone(), home));
            }
        }
        undo
    }

    /// None of it happened.
    fn undo(&mut self, undo: Undo) {
        for (id, name, home) in undo.removed {
            self.names.extend(name.map(|name| (id.clone(), name)));
            self.homes.extend(home.map(|home| (id, home)));
        }
        for (id, before) in undo.homes {
            match (before, self.homes.get_mut(&id)) {
                (Some(before), Some(home)) => {
                    home.inbox.undo(before.inbox);
                    home.unwritten = before.unwritten;
                    home.coordinator = before.coordinator;
                    home.latest = before.latest;
                    home.forms = before.forms;
                    home.rests = before.rests;
                }
                (None, Some(_)) => {
                    self.homes.remove(&id);
                }
                (_, None) => {}
            }
        }
        for (id, known) in undo.chats {
            match known {
                Some(known) => self.chats.insert(id, known),
                None => self.chats.remove(&id),
            };
        }
    }

    /// Tell the inboxes what `events` mean for them.
    fn hear(&mut self, events: &[Event], undo: &mut Undo) {
        let now = self.clock.now();
        let mut coordinators: Vec<ThreadId> = Vec::new();
        for event in events {
            match event {
                Event::ProjectAdded { project } | Event::ProjectUpdated { project } => {
                    let named = Named::of(project);
                    if let Some(home) = self.homes.get_mut(&project.id) {
                        home.inbox.hear(now, named.heard());
                        // What waited while it was archived is told now.
                        if let Some(id) = home.coordinator.clone().filter(|_| !project.is_archived)
                            && !coordinators.contains(&id)
                        {
                            coordinators.push(id);
                        }
                    }
                    self.names.insert(project.id.clone(), named);
                }
                Event::ProjectRemoved { project_id } => {
                    let name = self.names.remove(project_id);
                    let home = self.homes.remove(project_id);
                    undo.removed.push((project_id.clone(), name, home));
                }
                Event::ProjectAside { project_id } => {
                    if let Some(home) = self.homes.get_mut(project_id) {
                        home.rests = HomeRests::Aside;
                    }
                }
                Event::ProjectBack { project } => {
                    if let Some(home) = self.homes.get_mut(&project.id) {
                        home.rests = HomeRests::No;
                    }
                }
                Event::ThreadAside { thread_id } => self.set_aside(now, thread_id),
                Event::ThreadBack { thread } => {
                    self.came_back(now, &thread.id);
                    if thread.is_coordinator() && !coordinators.contains(&thread.id) {
                        coordinators.push(thread.id.clone());
                    }
                }
                Event::ThreadCreated { thread } => self.created(now, thread),
                // One from before projects had numbers for them.
                Event::ThreadUpdated { thread }
                    if thread.role.is_some() && !self.chats.contains_key(&thread.id) =>
                {
                    self.created(now, thread);
                }
                Event::ThreadDeleted { thread_id } => self.deleted(now, thread_id),
                _ => {
                    let Some(id) = event.thread_id() else {
                        continue;
                    };
                    let Some(known) = self.chats.get_mut(id) else {
                        continue;
                    };
                    let Some(home) = self.homes.get_mut(&known.project) else {
                        continue;
                    };
                    let is_seen = self.on_screen.contains_key(id);
                    if known.is_aside() {
                        in_old_coordinator(known, event);
                    } else if known.is_coordinator() {
                        let project =
                            by_other_side(known, event).then(|| wire(known.project.as_str()));
                        if let Some(project) = project.flatten() {
                            self.talk.other_side_wrote(project);
                        }
                        if in_coordinator(now, known, home, event) && !coordinators.contains(id) {
                            coordinators.push(id.clone());
                        }
                    } else {
                        in_thread(now, known, home, event, events, is_seen);
                    }
                }
            }
        }
        // After everything in the commit: a turn that ends and the message
        // that starts the next one come together.
        for id in coordinators {
            self.say_whether_free(now, &id);
        }
    }

    fn say_whether_free(&mut self, now: Duration, coordinator: &ThreadId) {
        if let Some(known) = self.chats.get(coordinator)
            && let Some(home) = self.homes.get_mut(&known.project)
        {
            if known.is_aside() {
                return;
            }
            home.inbox.hear(now, known.stands());
        }
    }

    fn created(&mut self, now: Duration, thread: &Thread) {
        let Some(mut known) = Known::of(thread) else {
            return;
        };
        if self.unread.contains(&thread.project_id) {
            return;
        }
        let mut started_alone = None;
        let home = self.home(&thread.project_id);
        if known.is_coordinator() {
            home.coordinator = Some(thread.id.clone());
        } else if let Some(about) = about(thread).filter(|a| a.origin == Origin::Coordinator) {
            known.kind.mark_started();
            let started = aere_inbox::Event::ThreadStarted {
                thread: known.id,
                about,
            };
            home.inbox.hear(now, started);
            if home.inbox.was_started_alone(known.id) {
                let project = wire(thread.project_id.as_str());
                started_alone = project.map(|project| (project, known.id));
            }
        }
        if let Some((project, thread)) = started_alone {
            self.talk.started_alone(project, thread);
        }
        self.chats.insert(thread.id.clone(), known);
    }

    fn deleted(&mut self, now: Duration, id: &ThreadId) {
        let Some(known) = self.chats.remove(id) else {
            return;
        };
        self.on_screen.remove(id);
        self.talk.forget(known.id);
        let chats = self.chats.values();
        // The other of the two while one can still be had back: the empty one
        // that took its place goes when it is.
        let has_other = known.is_coordinator()
            && !known.is_aside()
            && (chats.clone()).any(|one| one.is_coordinator() && one.project == known.project);
        if let Some(home) = self.homes.get_mut(&known.project) {
            if known.is_aside() {
                home.rests = HomeRests::No;
                home.inbox.hear(now, aere_inbox::Event::CoordinatorDeleted);
            } else if known.is_coordinator() {
                home.coordinator = its_chat(&self.chats, &known.project);
                if !has_other {
                    home.inbox.hear(now, aere_inbox::Event::CoordinatorAside);
                    home.inbox.hear(now, aere_inbox::Event::CoordinatorDeleted);
                }
            } else {
                home.inbox
                    .hear(now, aere_inbox::Event::Deleted { thread: known.id });
            }
            home.forms.retain(|_, form| form.request.thread_id != *id);
        }
    }

    /// The person deleted it, and can still take that back.
    fn set_aside(&mut self, now: Duration, id: &ThreadId) {
        let Some(known) = self.chats.get_mut(id) else {
            return;
        };
        let Some(home) = self.homes.get_mut(&known.project) else {
            return;
        };
        if !known.is_coordinator() {
            let hidden = aere_inbox::Event::Hidden {
                thread: known.id,
                is: true,
            };
            return home.inbox.hear(now, hidden);
        }
        known.kind.set_aside();
        let project = known.project.clone();
        home.coordinator = its_chat(&self.chats, &project);
        home.latest = None;
        home.rests = HomeRests::ForChat;
        // What it asked goes with it.
        let asked = home.forms.values().map(|form| &form.request);
        let mut asked: Vec<_> = asked.filter(|r| r.thread_id == *id).cloned().collect();
        for request in &mut asked {
            request.status = RequestStatus::Expired;
            home.settled(now, Chat::Coordinator, request);
        }
        home.inbox.hear(now, aere_inbox::Event::CoordinatorAside);
        // Nothing holds up a new one.
        home.inbox.hear(now, aere_inbox::Event::CoordinatorFree);
    }

    fn came_back(&mut self, now: Duration, id: &ThreadId) {
        let Some(known) = self.chats.get_mut(id) else {
            return;
        };
        let Some(home) = self.homes.get_mut(&known.project) else {
            return;
        };
        if !known.is_coordinator() {
            let shown = aere_inbox::Event::Hidden {
                thread: known.id,
                is: false,
            };
            return home.inbox.hear(now, shown);
        }
        if known.kind.take_aside() {
            home.coordinator = Some(id.clone());
            home.rests = HomeRests::No;
        }
    }

    /// Everything that is to be written down.
    fn take_unwritten(&mut self) -> Vec<InboxWrite> {
        let homes = self.homes.iter_mut();
        homes
            .filter_map(|(project, home)| {
                Some(InboxWrite {
                    project: project.clone(),
                    saved: Some(home.take_unwritten()?),
                    done: None,
                })
            })
            .collect()
    }

    /// It wasn't, after all.
    fn not_written(&mut self, writes: Vec<InboxWrite>) {
        for write in writes {
            if let Some(home) = self.homes.get_mut(&write.project)
                && home.unwritten.is_none()
            {
                home.unwritten = write.saved;
            }
        }
    }

    fn write(&mut self, store: &mut Store) {
        let writes = self.take_unwritten();
        if writes.is_empty() {
            return;
        }
        if let Err(err) = store.commit_with(Vec::new(), &writes) {
            tracing::error!(%err, "couldn't write down a project's inbox");
            self.not_written(writes);
        }
    }

    fn of_thread(&mut self, id: &ThreadId) -> Option<(&Known, &mut Home)> {
        let known = self.chats.get(id)?;
        Some((known, self.homes.get_mut(&known.project)?))
    }
}

/// One that is set aside: only what it is at once it is back.
fn in_old_coordinator(known: &mut Known, event: &Event) {
    match event {
        Event::TurnStarted { turn } => {
            let author = known.turn.author();
            known.turn.start(turn.id.clone(), author, TurnKind::Message);
        }
        Event::TurnUpdated { turn }
            if known.turn.is_turn(Some(&turn.id)) && turn.status.is_terminal() =>
        {
            known.turn.end();
            known.rests = Rest::after(turn);
        }
        Event::ThreadUpdated { thread } => {
            known.availability = Availability::new(thread.starts_again, thread.limit.is_some());
        }
        Event::QueueUpdated { queue, .. } => known.line = InLine::of(queue),
        _ => {}
    }
}

/// Whether `event`, in a coordinator's chat, is the message of another
/// project that begins its turn.
fn by_other_side(known: &Known, event: &Event) -> bool {
    let Event::ItemUpserted { item } = event else {
        return false;
    };
    // (One that got lost was heard before.)
    let is_new = known.turn.is_turn(item.turn_id.as_ref()) && !is_lost(item);
    let ItemBody::UserMessage { from, .. } = &item.body else {
        return false;
    };
    is_new && matches!(from, Some(MessageFrom::OtherProject { .. }))
}

/// Whether it may have changed whether the coordinator is free.
fn in_coordinator(now: Duration, known: &mut Known, home: &mut Home, event: &Event) -> bool {
    match event {
        Event::TurnStarted { turn } => {
            home.tell = Again::default();
            known
                .turn
                .start(turn.id.clone(), Author::Other, TurnKind::Message);
            true
        }
        Event::ItemUpserted { item } => {
            if let ItemBody::UserMessage {
                text,
                attachments,
                from,
            } = &item.body
                && known.turn.is_turn(item.turn_id.as_ref())
                && !is_lost(item)
            {
                let author = if matches!(from, None | Some(MessageFrom::Reply { .. })) {
                    Author::Person
                } else {
                    Author::Other
                };
                known.turn.set_author(author);
                known.rests = None;
                match from {
                    None | Some(MessageFrom::Reply { .. }) => {
                        let message = Outgoing::typed(text.clone(), attachments.clone());
                        // A command is for the agent's program.
                        home.latest = (!text.starts_with('/')).then_some(message);
                        // Something else may have come before its turn did.
                        home.inbox
                            .hear(now, aere_inbox::Event::PersonWrote(Chat::Coordinator));
                    }
                    Some(MessageFrom::Thread { .. }) => {
                        home.inbox.hear(now, aere_inbox::Event::ThreadWrote);
                    }
                    Some(
                        MessageFrom::OtherProject { .. }
                        | MessageFrom::OtherThread { .. }
                        | MessageFrom::OtherChat { .. },
                    ) => {
                        home.inbox.hear(now, aere_inbox::Event::OtherProjectWrote);
                    }
                    // Part of what was asked before. It may be the one that
                    // its turn failed with.
                    Some(MessageFrom::Updates { .. }) => {
                        home.inbox.hear(now, aere_inbox::Event::CoordinatorGoesOn);
                    }
                    Some(_) => {
                        home.inbox.hear(now, aere_inbox::Event::MessageCame);
                    }
                }
            }
            if let ItemBody::AssistantMessage { text } = &item.body
                && is_said(item)
                && known.turn.is_turn(item.turn_id.as_ref())
            {
                let said = aere_inbox::Event::CoordinatorSaid(text.clone());
                home.inbox.hear(now, said);
            }
            false
        }
        Event::TurnUpdated { turn }
            if known.turn.is_turn(Some(&turn.id)) && turn.status.is_terminal() =>
        {
            known.turn.end();
            // It would fail again, or they stopped it. The person writes. A
            // turn that its agent began by itself changes nothing about that.
            let is_stopped = known.rests == Some(Rest::Stopped);
            known.rests = if is_stopped {
                known.rests
            } else {
                Rest::after(turn)
            };
            true
        }
        Event::ThreadUpdated { thread } => {
            let is = Availability::new(thread.starts_again, thread.limit.is_some());
            let was = known.availability;
            known.availability = is;
            is != was
        }
        Event::QueueUpdated { queue, .. } => {
            known.line = InLine::of(queue);
            true
        }
        Event::RequestOpened { request } => {
            home.asked(now, Chat::Coordinator, known, request);
            false
        }
        Event::RequestUpdated { request } if request.status != RequestStatus::Open => {
            home.settled(now, Chat::Coordinator, request);
            false
        }
        _ => false,
    }
}

/// `all`: the commit `event` is in.
fn in_thread(
    now: Duration,
    known: &mut Known,
    home: &mut Home,
    event: &Event,
    all: &[Event],
    is_seen: bool,
) {
    use aere_inbox::Event as Says;
    let thread = known.id;
    match event {
        Event::ThreadUpdated { thread: is } => {
            known.folder.clone_from(&is.cwd);
            if known.agent != is.harness {
                known.agent.clone_from(&is.harness);
                let agent = is.harness.to_string();
                let agent_name = harness_display(&is.harness);
                home.inbox.hear(
                    now,
                    Says::OtherAgent {
                        thread,
                        agent,
                        agent_name,
                    },
                );
            }
            if known.title != is.title {
                known.title.clone_from(&is.title);
                let title = is.title.clone();
                home.inbox.hear(now, Says::ThreadNamed { thread, title });
            }
            let is_resolved = Resolution::from_bool(is_put_away(is));
            if known.resolved != is_resolved {
                known.resolved = is_resolved;
                let is = known.resolved.is_resolved();
                if is {
                    home.inbox.hear(now, Says::TurnUnqueued { thread });
                }
                home.inbox.hear(now, Says::Resolved { thread, is });
            }
            if known.tasks != is.waiting_on.len() {
                known.tasks = is.waiting_on.len();
                known.tasks_ended = (known.tasks == 0).then_some(now);
                let background = Says::Background {
                    thread,
                    tasks: known.tasks as u32,
                    in_turn: known.turn.is_own(),
                };
                home.inbox.hear(now, background);
            }
        }
        Event::QueueUpdated { queue, .. } => {
            let waited = !std::mem::replace(&mut known.line, InLine::of(queue)).is_empty();
            if !known.turn.is_running() && waited != !known.line.is_empty() {
                let queued = if waited {
                    Says::TurnUnqueued { thread }
                } else {
                    Says::TurnQueued { thread }
                };
                home.inbox.hear(now, queued);
            }
        }
        Event::TurnStarted { turn } => {
            let message = all.iter().find_map(|event| match event {
                Event::ItemUpserted { item } if item.turn_id.as_ref() == Some(&turn.id) => {
                    match &item.body {
                        ItemBody::UserMessage { text, from, .. } => Some((text, from)),
                        _ => None,
                    }
                }
                _ => None,
            });
            known.told_uncommitted = Uncommitted::No;
            // Another agent goes on with the turn that ended.
            let goes_on = all.iter().any(|event| {
                let Event::ItemUpserted { item } = event else {
                    return false;
                };
                let is_it = matches!(item.body, ItemBody::Handoff { carries_on, .. } if carries_on);
                is_it && item.turn_id.as_ref() == Some(&turn.id)
            });
            let is_quiet =
                message.is_some_and(|(text, from)| from.is_none() && is_housekeeping(text));
            let is_persons = goes_on && known.turn.author() == Author::Person
                || message.is_some_and(|(_, from)| {
                    matches!(from, None | Some(MessageFrom::Forwarded { note: None, .. }))
                });
            let after_tasks = known.tasks_ended.is_some_and(|at| at + AFTER_TASKS > now);
            let is_own_turn = message.is_none() && (known.tasks > 0 || after_tasks);
            let kind = if is_own_turn {
                TurnKind::Own
            } else if is_quiet {
                TurnKind::Housekeeping
            } else {
                TurnKind::Message
            };
            known.turn.start(
                turn.id.clone(),
                if is_persons {
                    Author::Person
                } else {
                    Author::Other
                },
                kind,
            );
            if goes_on {
                home.inbox.hear(now, Says::GoesOn { thread });
            }
            if !known.kind.mark_started() {
                let is = all.iter().rev().find_map(|event| match event {
                    Event::ThreadUpdated { thread } if thread.id == turn.thread_id => Some(thread),
                    _ => None,
                });
                if let Some(about) = is.and_then(about) {
                    home.inbox.hear(now, Says::ThreadStarted { thread, about });
                    let chat = Chat::Thread(thread);
                    home.inbox.hear(now, Says::OnScreen { chat, is: is_seen });
                }
            }
            if is_own_turn {
                let tasks = known.tasks as u32;
                let begun = Says::Background {
                    thread,
                    tasks,
                    in_turn: true,
                };
                home.inbox.hear(now, begun);
                // Its end comes from the agent, so it isn't timed.
                home.inbox.hear(
                    now,
                    Says::Alive {
                        thread,
                        in_step: true,
                    },
                );
            } else {
                home.inbox.hear(
                    now,
                    Says::TurnStarted {
                        thread,
                        for_person: is_persons,
                    },
                );
            }
        }
        Event::TurnUpdated { turn }
            if known.turn.is_turn(Some(&turn.id)) && turn.status.is_terminal() =>
        {
            let ended_turn = known.turn.finish();
            if ended_turn.kind == TurnKind::Own {
                if turn.status == TurnStatus::Failed {
                    // Its agent has to have been at something.
                    let for_person = false;
                    home.inbox
                        .hear(now, Says::TurnStarted { thread, for_person });
                    let why = turn.error.clone();
                    let failed = Says::ProgramEnded {
                        thread,
                        failed: Some(why.unwrap_or_else(|| "It failed.".into())),
                    };
                    return home.inbox.hear(now, failed);
                }
                let ended = Says::Background {
                    thread,
                    tasks: known.tasks as u32,
                    in_turn: false,
                };
                home.inbox.hear(now, ended);
                if turn.status == TurnStatus::Interrupted {
                    let stopped = Says::WorkStopped {
                        thread,
                        in_turn: true,
                    };
                    home.inbox.hear(now, stopped);
                }
                return;
            }
            let how = match turn.status {
                TurnStatus::Failed => {
                    TurnEnd::Failed(turn.error.clone().unwrap_or_else(|| "It failed.".into()))
                }
                TurnStatus::Interrupted if was_held(turn) => TurnEnd::Held,
                TurnStatus::Interrupted => TurnEnd::Stopped,
                _ if ended_turn.plan == PlanAnswer::Declined => TurnEnd::PlanDeclined,
                _ => TurnEnd::Finished,
            };
            let ended = Says::TurnEnded {
                thread,
                how,
                is_quiet: ended_turn.kind == TurnKind::Housekeeping,
            };
            home.inbox.hear(now, ended);
            // What waited behind that turn waits for its own now. After one
            // that ended badly nothing goes on by itself.
            if !known.line.is_empty() && turn.status == TurnStatus::Completed {
                home.inbox.hear(now, Says::TurnQueued { thread });
            }
        }
        Event::ItemUpserted { item } if item.parent_id.is_none() => match &item.body {
            ItemBody::AssistantMessage { text }
                if item.status == ItemStatus::Completed && !text.trim().is_empty() =>
            {
                known.turn.clear_plan();
                let words = text.clone();
                home.inbox.hear(now, Says::Said { thread, words });
            }
            ItemBody::ToolCall { .. } if item.status == ItemStatus::InProgress => {
                known.turn.clear_plan();
            }
            _ => {}
        },
        Event::RequestOpened { request } => {
            home.asked(now, Chat::Thread(thread), known, request);
        }
        Event::RequestUpdated { request } if request.status != RequestStatus::Open => {
            known.turn.decline_plan(
                request.kind == RequestKind::Plan
                    && matches!(
                        request.decision,
                        Some(DecisionKind::Deny | DecisionKind::DenyAndStop)
                    ),
            );
            home.settled(now, Chat::Thread(thread), request);
        }
        _ => {}
    }
}

/// What a card says, for an app that can't draw it.
fn words_of(card: &Shown) -> String {
    let card = match card {
        Shown::Away { line, .. } => return format!("While you were away: {}", line.words()),
        Shown::Card(card) => card,
    };
    let answered = |said: String, answer: &Option<String>| match answer {
        Some(answer) => format!("{said} · {answer}"),
        None => said,
    };
    match &card.kind {
        CardKind::ProjectChange { words, .. } => words.clone(),
        CardKind::ThreadStarted {
            label,
            agent,
            title,
            ..
        } => {
            let agent = harness_display(&HarnessId(agent.clone()));
            format!("{label} started with {agent}: {title}")
        }
        CardKind::Asked { name, text, .. } => format!("Wrote to {name}: {text}"),
        CardKind::Forwarded { name, .. } => format!("Forwarded your message to {name}"),
        CardKind::ReportedBack { .. } => "Reported back to the coordinator".into(),
        CardKind::Report { from, text, .. } => format!("{from} reported: {text}"),
        CardKind::Ended {
            from, text, how, ..
        } => match how.as_str() {
            "Stuck" => format!("{from} is stuck: {text}"),
            _ => format!("{from} · {how}: {text}"),
        },
        CardKind::Permission {
            thread_title,
            tool,
            answer,
            ..
        } => answered(format!("{thread_title} asks to go on: {tool}"), answer),
        CardKind::Question {
            thread_title,
            question,
            answer,
            ..
        } => answered(format!("{thread_title} asks: {}", question.text), answer),
        CardKind::Artifact { artifact } => {
            let named = format!("{} \u{b7} {}", artifact.handle, artifact.title);
            let what = match artifact.state.as_str() {
                "saved" => format!("made {named}"),
                "making" => format!("is making {}", artifact.title),
                "refused" => format!("couldn't save {}: {}", artifact.title, artifact.note),
                _ => format!("updated {named}"),
            };
            if artifact.is_from_thread {
                format!("{} {what}", artifact.by)
            } else {
                what
            }
        }
        CardKind::Plan { items } => {
            let step = |step: &PlanStep| match &step.started {
                Some(thread) => format!("{} (started as {thread})", step.title),
                None => step.title.clone(),
            };
            let steps: Vec<_> = items.iter().map(step).collect();
            format!("Proposed threads: {}", steps.join("; "))
        }
        _ => String::new(),
    }
}

fn card_body(card: &Shown) -> CoreResult<ItemBody> {
    let written = match card {
        Shown::Card(card) => serde_json::to_value(card),
        Shown::Away { id, line } => Ok(serde_json::json!({ "id": id, "kind": { "away": line } })),
    };
    Ok(ItemBody::Card {
        card: written.map_err(internal)?,
        words: words_of(card),
    })
}

/// The card, in the chat of its agent, about an artifact that it made.
pub(crate) fn artifact_body(id: &ItemId, artifact: ArtifactCard) -> CoreResult<ItemBody> {
    body_with(id, CardKind::Artifact { artifact })
}

pub(crate) fn body_with(id: &ItemId, kind: CardKind) -> CoreResult<ItemBody> {
    let id = wire(id.as_str()).ok_or_else(|| internal("a card without an id"))?;
    card_body(&Shown::Card(aere_wire::Card { id, kind }))
}

/// The line in a thread's chat about a report of its own.
pub(crate) fn reported_back(id: &ItemId, at_ms: i64) -> CoreResult<ItemBody> {
    // (On a card times count from the start of 2001.)
    const START_OF_2001: f64 = 978_307_200.;
    let at = at_ms as f64 / 1000. - START_OF_2001;
    body_with(id, CardKind::ReportedBack { at })
}

fn kind_on(body: &ItemBody) -> Option<CardKind> {
    let ItemBody::Card { card, .. } = body else {
        return None;
    };
    let card = serde_json::from_value::<aere_wire::Card>(card.clone());
    Some(card.ok()?.kind)
}

pub(crate) fn artifact_on(body: &ItemBody) -> Option<ArtifactCard> {
    match kind_on(body)? {
        CardKind::Artifact { artifact } => Some(artifact),
        _ => None,
    }
}

/// A card that says an artifact is being made, when nobody makes it any more.
pub(crate) fn stop_making(
    item: &mut Item,
    // Whether it was saved after all, and what its card says then.
    saved: impl FnOnce(&ArtifactCard, &Item) -> Option<ArtifactCard>,
) -> CoreResult<()> {
    if let Some(mut card) = artifact_on(&item.body)
        && card.state == "making"
    {
        if let Some(card) = saved(&card, item) {
            item.body = artifact_body(&item.id, card)?;
            return Ok(());
        }
        card.state = "refused".to_owned();
        card.note = crate::project_artifacts::INTERRUPTED.to_owned();
        item.body = artifact_body(&item.id, card)?;
        item.status = loft_protocol::ItemStatus::Failed;
    }
    Ok(())
}

/// Plans in a chat that wait for the person's Start since they last wrote
/// there.
pub(crate) const MAX_PLANS: usize = 3;

/// What a coordinator proposes to start.
pub(crate) struct Plan {
    pub steps: Vec<PlanStep>,
    /// What the coordinator might do when it wrote that.
    pub by: Writer,
}

/// Beside what a card shows.
const PLANNED_BY: &str = "by";

pub(crate) fn plan_body(id: &ItemId, plan: &Plan) -> CoreResult<ItemBody> {
    let items = plan.steps.clone();
    let mut body = body_with(id, CardKind::Plan { items })?;
    if let ItemBody::Card { card, .. } = &mut body {
        card[PLANNED_BY] = serde_json::to_value(&plan.by).map_err(internal)?;
    }
    Ok(body)
}

pub(crate) fn plan_on(body: &ItemBody) -> Option<Plan> {
    let (ItemBody::Card { card, .. }, CardKind::Plan { items }) = (body, kind_on(body)?) else {
        return None;
    };
    Some(Plan {
        steps: items,
        by: Writer::deserialize(&card[PLANNED_BY]).ok()?,
    })
}

/// The thread a card is about.
fn is_about(card: &serde_json::Value, thread: Id) -> bool {
    let thread = thread.to_string();
    let mut kinds = card["kind"].as_object().into_iter().flatten();
    kinds.any(|(_, of)| {
        of["thread"] == thread.as_str()
            || of["parts"]
                .as_array()
                .is_some_and(|parts| parts.iter().any(|part| part["thread"] == thread.as_str()))
    })
}

fn is_card_of(card: &serde_json::Value, request: Id) -> bool {
    let request = request.to_string();
    let mut kinds = card["kind"].as_object().into_iter().flatten();
    kinds.any(|(_, of)| of["requestID"] == request.as_str())
}

// MARK: Presence

/// The person has one of their apps in front of them. They are away when they
/// have none.
pub struct AppHere(Arc<Core>);

impl Drop for AppHere {
    fn drop(&mut self) {
        self.0.with_projects(|state| {
            state.apps -= 1;
            if state.apps == 0 {
                let now = state.clock.now();
                for home in state.homes.values_mut() {
                    home.inbox.hear(now, aere_inbox::Event::Left);
                }
            }
        });
    }
}

/// A chat is on somebody's screen.
pub struct ChatSeen {
    core: Arc<Core>,
    thread: ThreadId,
}

impl Drop for ChatSeen {
    fn drop(&mut self) {
        let thread = &self.thread;
        self.core.with_projects(|state| {
            if let Some(count) = state.on_screen.get_mut(thread) {
                *count -= 1;
                if *count == 0 {
                    state.on_screen.remove(thread);
                    state.say_on_screen(thread, false);
                }
            }
        });
    }
}

impl State {
    fn say_on_screen(&mut self, thread: &ThreadId, is: bool) {
        let now = self.clock.now();
        if let Some((known, home)) = self.of_thread(thread) {
            let chat = known.chat();
            home.inbox
                .hear(now, aere_inbox::Event::OnScreen { chat, is });
        }
    }
}

impl Projects {
    /// Reads every project's inbox back. What their agents were doing ended
    /// with the last daemon.
    pub(crate) fn open(store: &Store, speed: u32) -> Self {
        let mut state = State {
            clock: Clock::new(speed),
            talk: Talk::default(),
            names: HashMap::new(),
            homes: HashMap::new(),
            chats: HashMap::new(),
            apps: 0,
            on_screen: HashMap::new(),
            unread: HashSet::new(),
            done: HashMap::new(),
        };
        if let Err(err) = state.read(store) {
            tracing::error!(%err, "couldn't read the projects' inboxes");
        }
        Self {
            state: Mutex::new(state),
            wake: Notify::new(),
            opening: Default::default(),
            writing: Default::default(),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        crate::InStore::is_not_entered();
        lock(&self.state)
    }
}

impl State {
    fn read(&mut self, store: &Store) -> anyhow::Result<()> {
        let now = self.clock.now();
        let mut threads: HashMap<ProjectId, Vec<Thread>> = HashMap::new();
        for thread in store.threads()? {
            if thread.role.is_some() {
                let project = thread.project_id.clone();
                threads.entry(project).or_default().push(thread);
            }
        }
        let running = store.running_turns()?;
        let open = store.open_requests()?;
        for project in store.projects()? {
            self.names.insert(project.id.clone(), Named::of(&project));
            let Some(threads) = threads.remove(&project.id) else {
                match store.inbox(&project.id) {
                    Ok((_, done)) => {
                        self.done.insert(project.id, done);
                    }
                    Err(err) => {
                        tracing::error!(project = %project.id, %err, "couldn't read a project's inbox");
                        self.unread.insert(project.id);
                    }
                }
                continue;
            };
            // One that can't be read doesn't keep the others from work.
            if let Err(err) = self.read_project(store, now, &project, threads, &running, &open) {
                tracing::error!(project = %project.id, %err, "couldn't read a project's inbox");
                self.unread.insert(project.id);
            }
        }
        Ok(())
    }

    fn read_project(
        &mut self,
        store: &Store,
        now: Duration,
        project: &loft_protocol::Project,
        threads: Vec<Thread>,
        running: &[Turn],
        open: &[RuntimeRequest],
    ) -> anyhow::Result<()> {
        let (saved, done) = store.inbox(&project.id)?;
        let mut again = Vec::new();
        for turn in running {
            if let Some(thread) = threads.iter().find(|t| t.id == turn.thread_id)
                && let (Some(role), Some(id)) = (&thread.role, wire(thread.id.as_str()))
                // (Nor is anything said of one that the person stopped.)
                && (was_stopped(thread, turn)
                    || after_cut_off(store, role, turn)? == AfterCutOff::Again)
            {
                again.push(id);
            }
        }
        let opened = saved.map(|saved| Inbox::open(now, &saved, done, &again, chance()));
        let is_new = !matches!(opened, Some(Ok(_)));
        let inbox = match opened {
            Some(Ok(inbox)) => inbox,
            Some(Err(err)) => {
                tracing::error!(project = %project.id, %err, "a project's inbox is put aside");
                store.put_inbox_aside(&project.id)?;
                Inbox::new(&project.name, done, chance())
            }
            None => Inbox::new(&project.name, done, chance()),
        };
        let mut home = Home::new(inbox);
        if project.is_muted {
            home.inbox.hear(now, Named::of(project).heard());
        }
        home.inbox.hear(now, aere_inbox::Event::Left);
        for thread in threads {
            let Some(mut known) = Known::of(&thread) else {
                continue;
            };
            known.line = InLine::of(&store.queue(&thread.id)?);
            let turn = running.iter().find(|turn| turn.thread_id == thread.id);
            if let Some(turn) = turn {
                known
                    .turn
                    .start(turn.id.clone(), Author::Other, TurnKind::Message);
            }
            if known.is_coordinator() {
                known.rests = rest_of(store, &thread.id)?;
                // (The newest comes first.)
                home.coordinator.get_or_insert_with(|| thread.id.clone());
                // (That it is free the inbox takes for granted. Else it would
                // take a turn for over that goes on now.)
                if !known.is_free() {
                    home.inbox.hear(now, known.stands());
                }
            } else if is_new
                && thread.is_started()
                && let Some(about) = about(&thread)
            {
                let id = known.id;
                home.inbox
                    .hear(now, aere_inbox::Event::ThreadStarted { thread: id, about });
                let is = known.resolved.is_resolved();
                home.inbox
                    .hear(now, aere_inbox::Event::Resolved { thread: id, is });
            }
            home.ask_from_the_start(now, &known, &thread.id, open);
            self.chats.insert(thread.id, known);
        }
        self.homes.insert(project.id.clone(), home);
        Ok(())
    }
}

/// How a chat of a project hears what the person typed.
#[derive(PartialEq, Eq)]
pub(crate) enum Heard {
    /// It is a message: send it.
    Message,
    /// It answered a question, and has gone there.
    Answer,
}

impl Core {
    /// Append events, update projections, tell the projects' inboxes and
    /// broadcast, atomically ordered. `step`: the step of an inbox that this
    /// does; it counts as done exactly if this is written.
    pub(crate) fn commit_step(
        &self,
        events: Vec<Event>,
        step: Option<StepDone>,
    ) -> CoreResult<Vec<EventEnvelope>> {
        if events.is_empty() && step.is_none() {
            return Ok(vec![]);
        }
        // What waited until it was certain which chat stays may go now.
        let is_settled = events.iter().any(|event| {
            matches!(
                event,
                Event::ThreadBack { .. } | Event::ProjectBack { .. } | Event::ThreadDeleted { .. }
            )
        });
        let mut state = self.projects.state();
        let mut undo = state.before(&events);
        state.hear(&events, &mut undo);
        let mut writes = state.take_unwritten();
        if let Some(step) = &step {
            match writes.iter_mut().find(|w| w.project == step.project) {
                Some(write) => write.done = Some(step.number),
                None if state.homes.contains_key(&step.project) => writes.push(InboxWrite {
                    project: step.project.clone(),
                    saved: None,
                    done: Some(step.number),
                }),
                None => {}
            }
        }
        let is_news = !writes.is_empty();
        let mut store = lock(&self.store);
        let envs = match store.commit_with(events, &writes) {
            Ok(envs) => envs,
            Err(err) => {
                state.not_written(writes);
                state.undo(undo);
                drop(store);
                drop(state);
                // What was there before is written down later.
                self.projects.wake.notify_one();
                return Err(internal(err));
            }
        };
        self.media.hear(envs.iter().map(|env| &env.event));
        self.note_steps(&mut store, envs.iter().map(|env| &env.event));
        for env in &envs {
            let _ = self.bus.send(BusMsg::Event(Arc::new(env.clone())));
        }
        if let Some(step) = step {
            let now = state.clock.now();
            if let Some(home) = state.homes.get_mut(&step.project) {
                home.inbox.done(now, step.number);
                home.step = Again::default();
            }
            state.write(&mut store);
        }
        drop(store);
        drop(state);
        if is_news || is_settled {
            self.projects.wake.notify_one();
        }
        Ok(envs)
    }

    /// Say something to the inboxes that is no event of the store's, and
    /// write down what it changed.
    fn with_projects<T>(&self, say: impl FnOnce(&mut State) -> T) -> T {
        let mut state = self.projects.state();
        let said = say(&mut state);
        state.write(&mut lock(&self.store));
        drop(state);
        self.projects.wake.notify_one();
        said
    }

    /// One of the person's apps came to the front, on this computer or another.
    pub fn app_here(self: &Arc<Self>) -> AppHere {
        self.with_projects(|state| {
            state.apps += 1;
            if state.apps == 1 {
                let now = state.clock.now();
                for home in state.homes.values_mut() {
                    home.inbox.hear(now, aere_inbox::Event::CameBack);
                }
            }
        });
        AppHere(self.clone())
    }

    /// Somebody looks at a chat.
    pub fn chat_seen(self: &Arc<Self>, thread: &ThreadId) -> ChatSeen {
        self.with_projects(|state| {
            let count = state.on_screen.entry(thread.clone()).or_default();
            *count += 1;
            if *count == 1 {
                state.say_on_screen(thread, true);
            }
        });
        ChatSeen {
            core: self.clone(),
            thread: thread.clone(),
        }
    }

    /// The program of a thread's agent ended outside a turn, with what it
    /// still ran.
    pub(crate) fn project_agent_ended(&self, thread: &Thread) {
        if thread.number().is_some() {
            self.with_projects(|state| {
                let now = state.clock.now();
                if let Some((known, home)) = state.of_thread(&thread.id) {
                    let ended = aere_inbox::Event::ProgramEnded {
                        thread: known.id,
                        failed: None,
                    };
                    home.inbox.hear(now, ended);
                }
            });
        }
    }

    /// What a thread's agent did outside a turn was stopped.
    pub(crate) fn project_work_stopped(&self, thread: &Thread) {
        if thread.number().is_some() {
            self.with_projects(|state| {
                let now = state.clock.now();
                if let Some((known, home)) = state.of_thread(&thread.id) {
                    let stopped = aere_inbox::Event::WorkStopped {
                        thread: known.id,
                        in_turn: false,
                    };
                    home.inbox.hear(now, stopped);
                }
            });
        }
    }

    // MARK: The person

    /// The person wrote `text` to thread `id`, before them the question
    /// `answers`: it is the answer if that waits alone in the chat's box.
    pub(crate) async fn person_typed(
        self: &Arc<Self>,
        id: &ThreadId,
        text: &str,
        answers: Option<&RequestId>,
    ) -> Heard {
        self.person_wrote_of_machines(id);
        let asked = answers.and_then(|asked| wire(asked.as_str()));
        let heard = self.with_projects(|state| {
            let now = state.clock.now();
            let known = state.chats.get(id)?;
            self.changes.person_wrote(&known.project);
            let (project, chat) = (known.project.clone(), known.chat());
            let home = state.homes.get_mut(&project)?;
            if asked.is_some() && home.inbox.asks_in_the_box(chat) == asked {
                let typed = home.inbox.typed(now, chat, None, text);
                if typed != Typed::Message {
                    return Some((project, Heard::Answer));
                }
            } else {
                home.inbox.hear(now, aere_inbox::Event::PersonWrote(chat));
            }
            if let Some(project) = wire(project.as_str()) {
                state.talk.person_wrote(project);
            }
            Some((project, Heard::Message))
        });
        let Some((project, heard)) = heard else {
            // A chat outside projects, which may write to some.
            if let Some(chat) = wire(id.as_str()) {
                self.talk(|talk, _| talk.person_wrote(chat));
            }
            return Heard::Message;
        };
        // Older cards stand above the message, and an answer is a step.
        self.do_steps(&project).await;
        heard
    }

    /// What the person typed didn't get to the chat after all.
    pub(crate) fn person_not_heard(&self, id: &ThreadId) {
        self.with_projects(|state| {
            let now = state.clock.now();
            if state.chats.get(id).is_some_and(Known::is_coordinator) {
                // Nor may the one before it be passed on as their latest.
                if let Some((_, home)) = state.of_thread(id) {
                    home.inbox.hear(now, aere_inbox::Event::ThreadWrote);
                }
                state.say_whether_free(now, id);
            }
        });
    }

    /// Whether an agent's message is what chat `id` works on.
    pub(crate) fn is_at_work_for_others(&self, id: &ThreadId) -> bool {
        let state = self.projects.state();
        let known = state.chats.get(id);
        known.is_some_and(|known| known.turn.is_running() && known.turn.author() == Author::Other)
    }

    /// The person stopped it, and hasn't written since.
    pub(crate) fn is_stopped_coordinator(&self, id: &ThreadId) -> bool {
        let state = self.projects.state();
        let known = state.chats.get(id);
        known.is_some_and(|k| k.is_coordinator() && k.rests == Some(Rest::Stopped))
    }

    /// Whether what they wrote to it before waits until they write again: they
    /// stopped it, or put it away.
    pub(crate) fn waits_for_person(&self, thread: &Thread) -> CoreResult<bool> {
        let rests = self.with_store(|s| rest_of(s, &thread.id))?;
        Ok(is_put_away(thread)
            || rests == Some(Rest::Stopped)
            || self.is_stopped_coordinator(&thread.id))
    }

    /// Whether something of the person's is in `line`, the thread's queue: then
    /// all of it waits for them, no turn being one that completed.
    pub(crate) fn has_persons(&self, id: &ThreadId, line: &[QueuedMessage]) -> CoreResult<bool> {
        Ok(has_persons(self.stopped_at(id)?, line))
    }

    /// Whether the person stopped the thread, and `line` waits since then.
    pub(crate) fn stays_stopped(&self, id: &ThreadId, line: &[QueuedMessage]) -> CoreResult<bool> {
        Ok(stays_stopped(self.stopped_at(id)?, line))
    }

    /// When the person stopped the thread, if nobody wrote to it since.
    pub(crate) fn stopped_at(&self, id: &ThreadId) -> CoreResult<Option<i64>> {
        self.with_store(|s| stopped_at(s, id, &s.turns(id)?))
    }

    /// The person stopped chat `id` while nothing ran in it: what is in line
    /// waits for them, as after a turn that they stop.
    pub(crate) fn line_stopped(&self, id: &ThreadId) {
        self.with_projects(|state| {
            let now = state.clock.now();
            let Some(known) = state.chats.get_mut(id) else {
                return;
            };
            if known.is_coordinator() {
                known.rests = Some(Rest::Stopped);
                state.say_whether_free(now, id);
            } else if let Some(home) = state.homes.get_mut(&known.project) {
                let thread = known.id;
                home.inbox
                    .hear(now, aere_inbox::Event::TurnUnqueued { thread });
            }
        });
    }

    pub(crate) fn is_coordinator(&self, id: &ThreadId) -> bool {
        let state = self.projects.state();
        state.chats.get(id).is_some_and(Known::is_coordinator)
    }

    pub(crate) async fn open_coordinator(
        self: &Arc<Self>,
        project_id: ProjectId,
        harness: HarnessId,
    ) -> CoreResult<Response> {
        let _opening = self.projects.opening(&project_id).await;
        if let Some(id) = self.coordinator_of(&project_id)
            && let Some(thread) = self.with_store(|s| s.thread(&id))?
        {
            return Ok(Response::Thread { thread });
        }
        let thread = self.first_coordinator(&project_id, harness)?;
        let created = Event::ThreadCreated {
            thread: thread.clone(),
        };
        self.commit(vec![created])?;
        Ok(Response::Thread { thread })
    }

    /// The chat of a coordinator for a project without one, not written down yet. (`opening` is held.)
    pub(crate) fn first_coordinator(
        &self,
        project_id: &ProjectId,
        harness: HarnessId,
    ) -> CoreResult<Thread> {
        if self.projects.state().unread.contains(project_id) {
            return Err(ErrorBody::new(
                ErrorCode::Internal,
                "the project couldn't be read: start Aere again",
            ));
        }
        let project = self.project(project_id)?;
        if self.is_chats(&project) {
            return Err(ErrorBody::new(
                ErrorCode::BadRequest,
                "chats outside projects have no coordinator",
            ));
        }
        self.check_not_archived(&project)?;
        self.new_coordinator(&project, harness)
    }

    /// The person answered on a card in the coordinator's chat.
    pub(crate) async fn press_card(
        self: &Arc<Self>,
        project: &ProjectId,
        thread: &ThreadId,
        request: &RequestId,
        press: &CardPress,
        is_elsewhere: bool,
    ) -> CoreResult<Response> {
        let for_good = match press {
            CardPress::AllowHere => self.would_allow(project, thread, request)?,
            _ => None,
        };
        let is_taken = self.with_projects(|state| {
            let now = state.clock.now();
            let known = state.chats.get(thread).filter(|k| k.project == *project)?;
            let ask = (known.chat(), wire(request.as_str())?);
            let Home { inbox, here, .. } = state.homes.get_mut(project)?;
            let at = Chat::Coordinator;
            let is_taken = match press {
                CardPress::AllowOnce => inbox.pressed(now, at, ask, Press::AllowOnce),
                CardPress::AllowHere => {
                    for_good.is_some() && inbox.pressed(now, at, ask, Press::AllowHere)
                }
                CardPress::Deny => inbox.pressed(now, at, ask, Press::Deny),
                CardPress::Skip => inbox.pressed(now, at, ask, Press::Skip),
                CardPress::Choices { picked } => {
                    inbox.pressed(now, at, ask, Press::Choices(picked))
                }
                CardPress::Words { text } => inbox.typed(now, at, Some(ask), text) == Typed::Answer,
            };
            if is_taken && !is_elsewhere {
                here.insert(ask.1);
            }
            Some(is_taken)
        });
        if is_taken != Some(true) {
            // An in-chat permission card (such as the coordinator's own) is not tracked
            // as a thread card in the inbox; once `would_allow` verified the open request
            // still matches `ALLOW_HERE`, approve it and persist the project rule.
            if matches!(press, CardPress::AllowHere)
                && let Some(what) = for_good
            {
                self.respond(
                    thread,
                    request.clone(),
                    DecisionKind::AllowOnce,
                    None,
                    None,
                    is_elsewhere,
                )
                .await?;
                return self.allow_here(project, what, None).map(|()| Response::Ok);
            }
            let chat = self.coordinator_of(project);
            let is_there = self.with_store(|s| {
                let is_it = |r: &RuntimeRequest| r.id == *request;
                Ok(s.requests(thread)?.iter().any(is_it)
                    || match (&chat, wire(request.as_str())) {
                        // One of several that were asked at once.
                        (Some(chat), Some(id)) => s.items(chat)?.iter().any(|item| {
                            matches!(&item.body, ItemBody::Card { card, .. } if is_card_of(card, id))
                        }),
                        _ => false,
                    })
            })?;
            return Err(if is_there {
                ErrorBody::new(
                    ErrorCode::Conflict,
                    "that isn't waiting for this answer (any more)",
                )
            } else {
                ErrorBody::new(ErrorCode::NotFound, "nothing asks that here")
            });
        }
        // What waits is answered either way: it was allowed.
        let kept = for_good.map_or(Ok(()), |what| self.allow_here(project, what, None));
        self.do_steps(project).await;
        kept.map(|()| Response::Ok)
    }

    /// What the person allows for good with a press on the card of `request`.
    fn would_allow(
        &self,
        project: &ProjectId,
        thread: &ThreadId,
        request: &RequestId,
    ) -> CoreResult<Option<Allowed>> {
        let found = self.with_store(|s| {
            let requests = s.requests(thread)?;
            let is_it = |r: &RuntimeRequest| r.id == *request && r.status == RequestStatus::Open;
            Ok(s.thread(thread)?.zip(requests.into_iter().find(is_it)))
        })?;
        let found = found.filter(|(thread, _)| thread.project_id == *project);
        let Some((thread, request)) = found else {
            return Ok(None);
        };
        // What the card offered, and nothing that it has become since.
        let offered = Allowed::deserialize(&request.detail[ALLOW_HERE]).ok();
        let what = self.would_be(&thread, &request)?;
        Ok(what.filter(|what| offered.as_ref() == Some(what)))
    }

    // MARK: The agents (`project_tools`)

    pub(crate) fn coordinator_of(&self, project: &ProjectId) -> Option<ThreadId> {
        let state = self.projects.state();
        state.homes.get(project)?.coordinator.clone()
    }

    /// Whether the person wrote the message that chat `id` works on.
    pub(crate) fn works_for_person(&self, id: &ThreadId) -> bool {
        let state = self.projects.state();
        let known = state.chats.get(id);
        known.is_some_and(|known| known.turn.is_running() && known.turn.author() == Author::Person)
    }

    /// The person's newest message to the coordinator, if it may go to
    /// thread `to` (`None`: to one that is about to start) as theirs.
    pub(crate) fn to_forward(
        &self,
        project: &ProjectId,
        to: Option<&ThreadId>,
    ) -> Result<Outgoing, NotForwarded> {
        let state = self.projects.state();
        let nothing = NotForwarded::NothingToForward;
        let home = state.homes.get(project).ok_or(nothing)?;
        let mut coordinator = state.chats.values();
        // One it hasn't read is newer, and not what it means.
        if coordinator.any(|k| {
            k.is_coordinator() && !k.is_aside() && k.project == *project && k.line.has_persons()
        }) {
            return Err(nothing);
        }
        home.inbox
            .may_forward(to.and_then(|to| wire(to.as_str())))?;
        home.latest.clone().ok_or(nothing)
    }

    /// Answers all threads that have the message now.
    pub(crate) fn was_forwarded(&self, project: &ProjectId, to: Id) -> Vec<Id> {
        let mut state = self.projects.state();
        let home = state.homes.get_mut(project);
        home.map(|home| home.inbox.forwarded(to).to_vec())
            .unwrap_or_default()
    }

    /// The threads that have the message `to_forward` answers.
    pub(crate) fn has_been_forwarded(&self, project: &ProjectId) -> Vec<Id> {
        let state = self.projects.state();
        let home = state.homes.get(project);
        home.map(|home| home.inbox.forwarded_to().to_vec())
            .unwrap_or_default()
    }

    pub(crate) fn was_not_forwarded(&self, project: &ProjectId, to: Id) {
        if let Some(home) = self.projects.state().homes.get_mut(project) {
            home.inbox.not_forwarded(to);
        }
    }

    /// The limits on agents that write to each other.
    pub(crate) fn talk<T>(&self, say: impl FnOnce(&mut Talk, Duration) -> T) -> T {
        let mut state = self.projects.state();
        let now = state.clock.now();
        say(&mut state.talk, now)
    }

    /// Whether thread `id` is told for the first time in this turn that it
    /// left changes uncommitted.
    pub(crate) fn first_told_uncommitted(&self, id: &ThreadId) -> bool {
        let mut state = self.projects.state();
        let known = state.chats.get_mut(id);
        known.is_some_and(|known| known.told_uncommitted.take())
    }

    pub(crate) fn take_report(&self, id: &ThreadId, text: &str, outlook: Outlook) -> Reported {
        self.with_projects(|state| {
            let now = state.clock.now();
            let Some((known, home)) = state.of_thread(id) else {
                return Reported::NoThread;
            };
            home.inbox.report(now, known.id, text, outlook, now_ms())
        })
    }

    /// The chat of a project's coordinator that is there for a deleted one.
    pub(crate) fn new_coordinator(
        &self,
        project: &loft_protocol::Project,
        harness: HarnessId,
    ) -> CoreResult<Thread> {
        // It works right in the project's folder: it does next to nothing
        // there itself.
        let mut thread = self.new_thread_at(
            self.coordinators_place(project)?,
            ThreadId::new(),
            project,
            harness,
            Some("Coordinator".to_owned()),
        )?;
        thread.role = Some(ThreadRole::Coordinator);
        self.seat_new(project, &mut thread);
        Ok(thread)
    }

    /// The cards in `items` of threads that still wait for the person.
    pub(crate) fn cards_that_wait(items: &[loft_protocol::Item]) -> Vec<(ItemId, ItemBody)> {
        let waits = |body: &ItemBody| {
            matches!(
                kind_on(body),
                Some(
                    CardKind::Permission { answer: None, .. }
                        | CardKind::Question { answer: None, .. }
                )
            )
        };
        let waiting = items.iter().filter(|item| waits(&item.body));
        waiting.map(|i| (i.id.clone(), i.body.clone())).collect()
    }

    /// The coordinator hears of an artifact that thread `id` made or changed.
    pub(crate) fn thread_made_artifact(&self, id: &ThreadId, card: ArtifactCard) {
        self.with_projects(|state| {
            let now = state.clock.now();
            if let Some((known, home)) = state.of_thread(id) {
                let thread = known.id;
                home.inbox
                    .hear(now, aere_inbox::Event::Artifact { thread, card });
            }
        });
    }

    /// The last ones, for the coordinator's agent, which needs no note about
    /// them any more.
    pub(crate) fn read_reports(&self, project: &ProjectId, last: usize) -> Vec<Report> {
        self.with_projects(|state| {
            let now = state.clock.now();
            let Some(home) = state.homes.get_mut(project) else {
                return Vec::new();
            };
            let mut reports: Vec<Report> = home.inbox.reports().rev().take(last).cloned().collect();
            reports.reverse();
            let numbers = reports.iter().map(|report| report.number).collect();
            home.inbox
                .hear(now, aere_inbox::Event::CoordinatorRead(numbers));
            reports
        })
    }

    /// The last one of each thread.
    pub(crate) fn last_reports(&self, project: &ProjectId) -> HashMap<Id, String> {
        let state = self.projects.state();
        let home = state.homes.get(project);
        let reports = home.into_iter().flat_map(|home| home.inbox.reports());
        reports.map(|r| (r.thread, r.text.clone())).collect()
    }

    // MARK: Steps

    /// Does what the inboxes say, as long as the daemon runs. After
    /// [`Core::recover`].
    pub fn spawn_projects(self: &Arc<Self>) -> tokio::task::JoinHandle<()> {
        let core = self.clone();
        tokio::spawn(async move {
            core.send_what_waited();
            let done = core.clone();
            tokio::spawn(async move { done.finish_changes().await });
            loop {
                let sleep = core.call_projects();
                tokio::select! {
                    () = core.projects.wake.notified() => {}
                    () = tokio::time::sleep(sleep.unwrap_or_default()), if sleep.is_some() => {}
                }
            }
        })
    }

    /// Tells the inboxes the time, starts on the steps there are, and says
    /// when to come again.
    fn call_projects(self: &Arc<Self>) -> Option<Duration> {
        let mut state = self.projects.state();
        let now = state.clock.now();
        for home in state.homes.values_mut() {
            if home.inbox.wakes_at().is_some_and(|at| at <= now) {
                home.inbox.hear(now, aere_inbox::Event::Time);
            }
        }
        let state = &mut *state;
        let is_due = |home: &mut Home| home.tell.is_due(now);
        let due = state.homes.values_mut().filter_map(|home| {
            let coordinator = home.coordinator.clone();
            coordinator.filter(|_| is_due(home))
        });
        for coordinator in due.collect::<Vec<_>>() {
            state.say_whether_free(now, &coordinator);
        }
        state.write(&mut lock(&self.store));
        for (project, home) in &mut state.homes {
            if home.unwritten.is_none()
                && home.next_step().is_some()
                && !home.is_called
                && home.step.at.is_none_or(|at| at <= now)
            {
                home.is_called = true;
                let (core, project) = (self.clone(), project.clone());
                tokio::spawn(async move { core.do_steps(&project).await });
            }
        }
        let next = state.homes.values().flat_map(|home| {
            let unwritten = home.unwritten.is_some().then(|| now + LONGEST_SLEEP);
            let has_step = home.unwritten.is_none() && home.next_step().is_some();
            let step = home.step.at.filter(|_| has_step && !home.is_called);
            [home.inbox.wakes_at(), unwritten, step, home.tell.at]
        });
        let next = next.flatten().min()?.saturating_sub(now) / state.clock.speed;
        Some(next.clamp(SHORTEST_SLEEP, LONGEST_SLEEP))
    }

    async fn do_steps(self: &Arc<Self>, project: &ProjectId) {
        let doing = {
            let state = self.projects.state();
            let Some(home) = state.homes.get(project) else {
                return;
            };
            home.doing.clone()
        };
        let _doing = doing.lock().await;
        let mut last = 0;
        loop {
            let step = {
                let mut state = self.projects.state();
                let now = state.clock.now();
                let Some(home) = state.homes.get_mut(project) else {
                    return;
                };
                // What comes from now on calls again.
                home.is_called = false;
                if home.unwritten.is_some() {
                    return;
                }
                let Some(step) = home.next_step() else {
                    return;
                };
                // One that didn't work isn't tried before its time.
                let is_early = home.step.at.is_some_and(|at| at > now);
                if is_early && home.step_tried == step.number {
                    // Who called may have been counted on for it.
                    self.projects.wake.notify_one();
                    return;
                }
                step.clone()
            };
            if step.number == last {
                tracing::error!(%project, step = step.number, "a step couldn't be written down");
                return;
            }
            last = step.number;
            let done = StepDone {
                project: project.clone(),
                number: step.number,
            };
            let words = match &step.what {
                Do::Answer {
                    chat,
                    request,
                    reply: Reply::Words(words),
                } => Some((*chat, *request, words.clone())),
                _ => None,
            };
            if let Err(err) = self.do_step(&done, step.what).await {
                // Something is wrong here: that may pass.
                if err.code == ErrorCode::Internal && self.is_done_later(&done) {
                    tracing::warn!(%project, step = step.number, err = %err.message, "step put off");
                    return;
                }
                // It can't be done, or was done without its number.
                tracing::debug!(%project, step = step.number, err = %err.message, "step skipped");
                let late = words.and_then(|(chat, request, words)| {
                    let (thread, message) = self.came_too_late(project, chat, request, &words)?;
                    Some((thread, message, words))
                });
                if let Some((thread, message, words)) = late {
                    // With the step's number: neither is written down alone.
                    let told = self.thread_call(&thread, |reply| ThreadCmd::PutInLine {
                        message,
                        words,
                        step: done.clone(),
                        reply,
                    });
                    match told.await {
                        Ok(_) => continue,
                        Err(err)
                            if err.code == ErrorCode::Internal && self.is_done_later(&done) =>
                        {
                            return;
                        }
                        Err(err) => {
                            tracing::warn!(%thread, err = %err.message, "the person's words had no place to go");
                        }
                    }
                }
                if let Err(err) = self.commit_step(Vec::new(), Some(done.clone())) {
                    tracing::error!(%project, err = %err.message, "couldn't write down a step");
                    self.is_done_later(&done);
                    return;
                }
            }
        }
    }

    /// Nothing the project does goes on while it is held.
    #[cfg(test)]
    pub(crate) async fn hold_steps(&self, project: &ProjectId) -> tokio::sync::OwnedMutexGuard<()> {
        let doing = self.projects.state().homes[project].doing.clone();
        doing.lock_owned().await
    }

    /// Whether something waits until it is certain which chat stays.
    #[cfg(test)]
    pub(crate) fn holds_a_step(&self, project: &ProjectId) -> bool {
        let state = self.projects.state();
        let step = state.homes[project].inbox.next();
        step.is_some_and(|step| state.homes[project].is_held(step))
    }

    /// Whether a question of chat `id` waits for words.
    #[cfg(test)]
    pub(crate) fn asks_for_words(&self, id: &ThreadId) -> bool {
        let state = self.projects.state();
        let known = &state.chats[id];
        let inbox = &state.homes[&known.project].inbox;
        inbox.asks_in_the_box(known.chat()).is_some()
    }

    /// The question was gone before the person's `words` got there: they go to
    /// the chat, as what they are. `None`: its agent has them.
    fn came_too_late(
        &self,
        project: &ProjectId,
        chat: Chat,
        ask: Id,
        words: &str,
    ) -> Option<(ThreadId, Outgoing)> {
        let thread = match chat {
            Chat::Coordinator => self.coordinator_of(project)?,
            Chat::Thread(id) => ThreadId(plain(id)),
        };
        let asked = self.with_store(|s| s.requests(&thread)).unwrap_or_default();
        let id = RequestId(plain(ask));
        // A later question of several goes by an id of its own.
        let last_form = || asked.iter().rev().find(|it| it.questions().len() > 1);
        let request = asked.iter().find(|it| it.id == id);
        let has_it = request.or_else(last_form).is_some_and(|it| {
            let mut answers = it.reply.iter().flat_map(|reply| &reply.answers);
            answers.any(|given| given.answers.iter().any(|one| one == words))
        });
        // Where only the step's number wasn't written.
        if has_it {
            return None;
        }
        // How far they had got went with a restart: that one is asked again, from its first question.
        let is_open = |it: &RuntimeRequest| it.status == RequestStatus::Open;
        if request.is_none() && last_form().is_some_and(is_open) {
            return None;
        }
        let questions = request.map(RuntimeRequest::questions).unwrap_or_default();
        let message = Outgoing {
            text: answered_late(questions.first(), words),
            from: Some(MessageFrom::answer()),
            ..Outgoing::default()
        };
        Some((thread, message))
    }

    fn is_done_later(&self, step: &StepDone) -> bool {
        let mut state = self.projects.state();
        let now = state.clock.now();
        let is_later = state.homes.get_mut(&step.project).is_some_and(|home| {
            if std::mem::replace(&mut home.step_tried, step.number) != step.number {
                home.step = Again::default();
            }
            let is_later = home.step.later(now, STEP_TRIES);
            // That it is left out has to be written down too.
            home.step.at.get_or_insert(now + LONGEST_SLEEP);
            is_later
        });
        self.projects.wake.notify_one();
        is_later
    }

    async fn do_step(self: &Arc<Self>, step: &StepDone, what: Do) -> CoreResult<()> {
        let coordinator = self.coordinator_of(&step.project);
        let no_chat = || ErrorBody::new(ErrorCode::NotFound, "the project has no coordinator");
        match what {
            Do::Show(card) => {
                let (id, body) = (ItemId(plain(card.id())), card_body(&card)?);
                let step = step.clone();
                self.thread_call(&coordinator.ok_or_else(no_chat)?, |reply| {
                    ThreadCmd::PutCard {
                        id,
                        body,
                        step: Some(step),
                        reply,
                    }
                })
                .await?;
            }
            Do::Tell { text, folds } => {
                let folds_answer = folds;
                let message = Outgoing {
                    text,
                    from: Some(MessageFrom::Updates { folds_answer }),
                    ..Outgoing::default()
                };
                let told = match coordinator {
                    Some(id) => {
                        self.thread_call(&id, |reply| ThreadCmd::Deliver {
                            message,
                            room: Room::Now,
                            step: Some(step.clone()),
                            reply,
                        })
                        .await
                    }
                    None => Err(no_chat()),
                };
                if let Err(err) = told {
                    tracing::debug!(err = %err.message, "the coordinator takes no message now");
                    self.with_projects(|state| {
                        let now = state.clock.now();
                        let Some(home) = state.homes.get_mut(&step.project) else {
                            return;
                        };
                        home.inbox.refused(now, step.number);
                        // At work it says when it is free. Else nothing would
                        // happen that says so.
                        let known = home.coordinator.as_ref().and_then(|id| state.chats.get(id));
                        if known.is_some_and(Known::is_free) {
                            home.tell.later(now, TELL_TRIES);
                        }
                    });
                }
            }
            Do::Unfold => {
                let step = step.clone();
                self.thread_call(&coordinator.ok_or_else(no_chat)?, |reply| {
                    ThreadCmd::Unfold { step, reply }
                })
                .await?;
            }
            Do::Say { id, text } => {
                let step = step.clone();
                self.thread_call(&coordinator.ok_or_else(no_chat)?, |reply| {
                    ThreadCmd::PutCard {
                        id: ItemId(plain(id)),
                        body: ItemBody::Notice {
                            level: NoticeLevel::Info,
                            text,
                        },
                        step: Some(step),
                        reply,
                    }
                })
                .await?;
            }
            Do::Answer {
                chat,
                request,
                reply,
            } => {
                let thread = match chat {
                    Chat::Coordinator => coordinator.ok_or_else(no_chat)?,
                    Chat::Thread(id) => ThreadId(plain(id)),
                };
                self.answer(step, &thread, request, reply).await?;
            }
            Do::Resolve(id) => {
                let step = Some(step.clone());
                self.thread_call(&ThreadId(plain(id)), |reply| ThreadCmd::Resolve {
                    resolved: true,
                    stop: false,
                    by_agent: true,
                    step,
                    reply,
                })
                .await?;
            }
            Do::Notify { key, title, body } => {
                let shown = Event::NoticeShown {
                    project_id: step.project.clone(),
                    thread_id: notice_of(&key),
                    key,
                    title,
                    body,
                };
                self.commit_step(vec![shown], Some(step.clone()))?;
            }
            Do::Unnotify(key) => {
                let gone = Event::NoticeGone {
                    project_id: step.project.clone(),
                    key,
                };
                self.commit_step(vec![gone], Some(step.clone()))?;
            }
        }
        Ok(())
    }

    /// Give an agent the person's answer.
    async fn answer(
        self: &Arc<Self>,
        step: &StepDone,
        thread: &ThreadId,
        ask: Id,
        reply: Reply,
    ) -> CoreResult<()> {
        let (form, is_elsewhere) = {
            let mut state = self.projects.state();
            match state.homes.get_mut(&step.project) {
                Some(home) => (home.forms.remove(&ask), !home.here.contains(&ask)),
                None => (None, true),
            }
        };
        let taken = form.clone();
        let request_id = RequestId(plain(ask));
        let gone = || ErrorBody::new(ErrorCode::NotFound, "that question is closed");
        let form = match form {
            Some(form) => Some(form),
            // One from before the daemon restarted.
            None => self
                .with_store(|s| s.requests(thread))?
                .into_iter()
                .find(|r| r.id == request_id && r.kind == RequestKind::Question)
                .map(|r| {
                    (r.status == RequestStatus::Open)
                        .then_some(r)
                        .ok_or_else(gone)
                })
                .transpose()?
                .map(|request| Form {
                    questions: request.questions(),
                    request,
                    at: 0,
                    answers: Vec::new(),
                }),
        };
        let (request_id, decision, answer) = match form {
            None => {
                let decision = match reply {
                    Reply::AllowOnce | Reply::AllowHere => DecisionKind::AllowOnce,
                    _ => DecisionKind::Deny,
                };
                (request_id, decision, None)
            }
            Some(mut form) => {
                form.take(reply);
                if form.at < form.questions.len() {
                    if let Err(err) = self.commit_step(Vec::new(), Some(step.clone())) {
                        self.put_form_back(step, ask, taken);
                        return Err(err);
                    }
                    self.ask_next(step, form);
                    return Ok(());
                }
                let decision = if form.answers.is_empty() {
                    DecisionKind::Deny
                } else {
                    DecisionKind::AllowOnce
                };
                let answer = RequestReply {
                    answers: form.answers,
                    message: None,
                };
                (form.request.id, decision, Some(answer))
            }
        };
        let answer = answer.filter(|a| !a.answers.is_empty());
        let step_done = Some(step.clone());
        let given = self.respond(
            thread,
            request_id,
            decision,
            answer,
            step_done,
            is_elsewhere,
        );
        if let Err(err) = given.await {
            self.put_form_back(step, ask, taken);
            return Err(err);
        }
        // An answer to a running program is in no transaction.
        self.commit_step(Vec::new(), Some(step.clone())).map(|_| ())
    }

    /// Answer what an agent asked.
    pub(crate) async fn respond(
        self: &Arc<Self>,
        thread: &ThreadId,
        request_id: RequestId,
        decision: DecisionKind,
        answer: Option<RequestReply>,
        step: Option<StepDone>,
        is_elsewhere: bool,
    ) -> CoreResult<Response> {
        // The answer to a question that outlives its turn begins one, and
        // the thread's folder may have been put away since.
        let requests = self.with_store(|s| s.requests(thread))?;
        let mut open = requests.iter().filter(|r| r.status == RequestStatus::Open);
        let begins = |r: &RuntimeRequest| {
            r.holds_no_turn() && !(r.is_held() && decision == DecisionKind::Deny)
        };
        if open.any(|r| r.id == request_id && begins(r))
            && self.check_thread_goes_on(thread).is_ok()
            && let Err(err) = self.ensure_workspace(thread, "").await
        {
            // Then the answer waits in its queue.
            tracing::warn!(%thread, err = %err.message, "no folder to answer a thread in");
        }
        self.thread_call(thread, |reply| ThreadCmd::Respond {
            request_id,
            decision,
            answer,
            step,
            is_elsewhere,
            reply,
        })
        .await
    }

    fn put_form_back(&self, step: &StepDone, ask: Id, form: Option<Form>) {
        let mut state = self.projects.state();
        if let (Some(form), Some(home)) = (form, state.homes.get_mut(&step.project)) {
            home.forms.insert(ask, form);
        }
    }

    fn ask_next(&self, step: &StepDone, form: Form) {
        self.with_projects(|state| {
            let now = state.clock.now();
            let Some(known) = state.chats.get(&form.request.thread_id) else {
                return;
            };
            let chat = known.chat();
            let Some(home) = state.homes.get_mut(&step.project) else {
                return;
            };
            let id = Id::new();
            let question = on_the_card(&form.questions[form.at], form.at, form.questions.len());
            let agent = harness_display(&known.agent);
            let asks = &form.questions[form.at].question;
            let asked = aere_inbox::Event::Asked {
                chat,
                request: id,
                wants: Wants::Question(question),
                notice: notice(Waits::asks(&agent, asks)),
                holds_turn: !form.request.holds_no_turn(),
            };
            home.forms.insert(id, form);
            home.inbox.hear(now, asked);
        });
    }

    // MARK: Restart

    /// What project chats were doing when the daemon ended goes on: these
    /// messages go before the others in their queues.
    pub(crate) fn resume_projects(&self, cut_off: &[Turn]) -> CoreResult<Vec<Event>> {
        let mut events = Vec::new();
        for turn in cut_off {
            let id = &turn.thread_id;
            let (thread, items, queue, requests) = self.with_store(|s| {
                let (thread, items) = (s.thread(id)?, s.items(id)?);
                Ok((thread, items, s.queue(id)?, s.requests(id)?))
            })?;
            let Some(thread) = thread else { continue };
            let is_untold = crate::thread::held::is_untold(&requests, &turn.id);
            let Some(role) = &thread.role else { continue };
            let is_stopped = was_stopped(&thread, turn);
            // What the person sent on by hand, whoever wrote it, was for this
            // turn, not for one after a Stop or after the project is back.
            let is_limited = is_stopped || self.is_put_away(&thread);
            let queued = |text: String, attachments, from: Option<MessageFrom>, nth: usize| {
                // What the person put into the turn themselves is theirs.
                let most = turn.most.clone().filter(|_| from.is_some());
                let most = match is_limited {
                    true => most
                        .filter(|_| nth == 0)
                        .or_else(|| least(&thread, from.as_ref())),
                    false => most,
                };
                let is_held = (most.as_ref()).is_some_and(|by| agent_limits::has_more(&thread, by));
                QueuedMessage {
                    id: self.next_queued_id(),
                    text,
                    attachments,
                    // It waits with what was there when they pressed Stop.
                    queued_at_ms: (thread.stopped_at_ms.filter(|_| is_stopped))
                        .unwrap_or_else(now_ms),
                    most,
                    is_held,
                    from,
                }
            };
            let messages = self.with_store(|s| s.messages_of_last_turn(id, &turn.id))?;
            let messages = messages.into_iter().enumerate();
            let messages = messages.filter_map(|(nth, item)| match item.body {
                ItemBody::UserMessage {
                    text,
                    attachments,
                    from,
                } => Some(queued(text, attachments, from, nth)),
                _ => None,
            });
            if is_stopped {
                let mut line: Vec<_> = match role {
                    ThreadRole::Coordinator => messages.filter(outlives_stop).collect(),
                    ThreadRole::Thread { .. } => Vec::new(),
                };
                if !line.is_empty() {
                    line.extend(queue);
                    events.push(Event::QueueUpdated {
                        thread_id: id.clone(),
                        queue: line,
                    });
                }
                continue;
            }
            let mut resumed: Vec<QueuedMessage> =
                match self.with_store(|s| after_cut_off(s, role, turn))? {
                    AfterCutOff::Rests => continue,
                    AfterCutOff::Looks => {
                        // It goes on with what it was at, folded or not.
                        let folds_answer = Folding::after(&items);
                        let from = MessageFrom::Updates { folds_answer };
                        vec![queued(CUT_OFF.to_owned(), Vec::new(), Some(from), 0)]
                    }
                    AfterCutOff::Again => messages
                        .filter(|m| !(is_untold && m.from == Some(MessageFrom::Allowed)))
                        .collect(),
                };
            if resumed.is_empty() {
                continue;
            }
            resumed.extend(queue);
            events.push(Event::QueueUpdated {
                thread_id: id.clone(),
                queue: resumed,
            });
        }
        Ok(events)
    }

    /// Messages that were written down for a chat when the daemon ended, and
    /// that nobody holds back. In a chat outside projects those are the answers
    /// from one: what the person wrote there waits for them.
    fn send_what_waited(self: &Arc<Self>) {
        for GoesOn {
            id,
            last,
            wait,
            tries_again,
        } in self.what_goes_on()
        {
            let core = self.clone();
            let wait = wait / self.projects.state().clock.speed;
            tokio::spawn(async move {
                tokio::time::sleep(wait).await;
                if !core.still_waits(&id, last.as_ref()) {
                    return;
                }
                let Err(err) = core.begin_waiting(&id).await else {
                    return;
                };
                tracing::warn!(thread = %id, err = %err.message, "what waited for a thread wasn't sent");
                if tries_again {
                    core.start_later(&id);
                } else {
                    // Its coordinator decides.
                    core.could_not_start(&id, &err.message);
                    core.wont_start(&id);
                }
            });
        }
    }

    /// The chats whose line goes on by itself after a restart.
    pub(crate) fn what_goes_on(&self) -> Vec<GoesOn> {
        // (Whether it is a coordinator, and whether it is tried again here.)
        let mut waiting: Vec<(ThreadId, bool, bool)> = {
            let state = self.projects.state();
            let chats = state.chats.iter();
            let waiting = chats.filter(|(_, k)| k.waits());
            waiting
                .map(|(id, known)| {
                    let is_coordinator = known.is_coordinator();
                    (id.clone(), is_coordinator, is_coordinator)
                })
                .collect()
        };
        let outside = self.with_store(|s| {
            let mut threads = s.threads()?;
            threads.retain(|t| t.role.is_none() && t.limit.is_none() && !is_put_away(t));
            let mut waiting = Vec::new();
            for thread in threads {
                if is_answered(&s.queue(&thread.id)?) {
                    waiting.push(thread.id);
                }
            }
            Ok(waiting)
        });
        match outside {
            Ok(outside) => waiting.extend(outside.into_iter().map(|id| (id, false, true))),
            Err(err) => {
                tracing::error!(err = %err.message, "look for answers that wait outside projects");
            }
        }
        let goes_on = waiting
            .into_iter()
            .filter_map(|(id, is_coordinator, tries_again)| {
                let (last, wait) = self.may_go_on(&id, is_coordinator).ok()??;
                Some(GoesOn {
                    id,
                    last,
                    wait,
                    tries_again,
                })
            });
        goes_on.collect()
    }

    /// Its last turn and how long to wait, if what is in line for a chat that
    /// was stopped by no person (but by the end of the daemon, or with its
    /// project) may go.
    fn may_go_on(
        &self,
        id: &ThreadId,
        is_coordinator: bool,
    ) -> CoreResult<Option<(Option<TurnId>, Duration)>> {
        self.with_store(|s| {
            let turns = s.turns(id)?;
            let (stopped, line) = (stopped_at(s, id, &turns)?, s.queue(id)?);
            let is_persons = has_persons(stopped, &line);
            let is_stopped = stays_stopped(stopped, &line);
            let is_held = match turns.last() {
                None => false,
                // Its agent may have begun this one by itself.
                Some(turn) if turn.status == TurnStatus::Completed => is_stopped,
                Some(turn) if was_put_away(turn) => is_stopped,
                // After a turn that failed or was stopped, what the
                // person wrote waits for them, unless it is given again.
                Some(turn) if turn.error.as_deref() == Some(RESTARTED) => {
                    let role = s.thread(id)?.and_then(|thread| thread.role);
                    let after = role.map(|role| after_cut_off(s, &role, turn));
                    let goes_on = after.transpose()? == Some(AfterCutOff::Again);
                    is_stopped || is_persons && !is_coordinator && !goes_on
                }
                Some(_) => is_persons || is_stopped,
            };
            let last = turns.last().map(|turn| turn.id.clone());
            Ok((!is_held).then(|| (last, cut_off_wait(&turns))))
        })
    }

    /// The project of `thread` is back: what waited in it goes on.
    pub(crate) fn goes_on_with_project(self: &Arc<Self>, thread: &Thread) -> CoreResult<()> {
        let waits = {
            let state = self.projects.state();
            state.chats.get(&thread.id).is_some_and(Known::waits)
        };
        if waits
            && self
                .may_go_on(&thread.id, thread.is_coordinator())?
                .is_some()
        {
            self.start_later(&thread.id);
        }
        Ok(())
    }

    /// Whether what waited after turn `last` does: it may have gone on, or
    /// been stopped or put away.
    pub(crate) fn still_waits(&self, id: &ThreadId, last: Option<&TurnId>) -> bool {
        let newest = self.with_store(|s| Ok(s.turns(id)?.pop()));
        if !matches!(&newest, Ok(turn) if turn.as_ref().map(|t| &t.id) == last) {
            return false;
        }
        let known = (self.projects.state().chats.get(id)).map(Known::waits);
        // A chat outside projects isn't known there.
        known.unwrap_or_else(|| {
            let is_waiting = |thread: Thread| {
                thread.role.is_none() && !is_put_away(&thread) && !self.is_stopped(id)
            };
            self.load_thread(id).is_ok_and(is_waiting)
                && self
                    .with_store(|s| s.queue(id))
                    .is_ok_and(|q| !q.is_empty())
        })
    }

    /// Its last turn, if any, neither failed nor was stopped, nor does it rest
    /// since the person stopped one before.
    pub(crate) fn ended_well(&self, id: &ThreadId) -> bool {
        self.with_store(|s| rest_of(s, id))
            .is_ok_and(|rests| rests.is_none())
    }

    /// The person stopped it, and nobody wrote to it since.
    pub(crate) fn is_stopped(&self, id: &ThreadId) -> bool {
        // (Not known: then nothing goes on by itself either.)
        self.stopped_at(id).map_or(true, |at| at.is_some())
    }

    /// A little later, for what is tried again soon.
    pub(crate) fn soon(&self) -> Duration {
        STEP_TRIES[0] / self.projects.state().clock.speed
    }

    /// Send what waits for it, now or as soon as its program starts.
    pub(crate) fn begin_soon(self: &Arc<Self>, id: &ThreadId) {
        let (core, id) = (self.clone(), id.clone());
        tokio::spawn(async move {
            if let Err(err) = core.begin_waiting(&id).await {
                tracing::debug!(thread = %id, err = %err.message, "its program doesn't start now");
                core.start_later(&id);
            }
        });
    }

    /// Its program didn't start for a message, which waits now. Nothing else
    /// may come to try it again.
    pub(crate) fn start_later(self: &Arc<Self>, id: &ThreadId) {
        let (core, id) = (self.clone(), id.clone());
        let speed = self.projects.state().clock.speed;
        let Ok(last) = self.with_store(|s| Ok(s.turns(&id)?.pop())) else {
            return;
        };
        let last = last.map(|turn| turn.id);
        tokio::spawn(async move {
            let mut why = None;
            for wait in TELL_TRIES {
                tokio::time::sleep(*wait / speed).await;
                if !core.still_waits(&id, last.as_ref()) {
                    return;
                }
                match core.begin_waiting(&id).await {
                    Ok(()) => return,
                    Err(err) => why = Some(err.message),
                }
            }
            if let Some(why) = why {
                core.could_not_start(&id, &why);
                core.wont_start(&id);
            }
        });
    }

    /// Nobody tries again to start it for what is in line.
    fn wont_start(self: &Arc<Self>, id: &ThreadId) {
        if let Ok(handle) = self.thread_handle(id) {
            let _ = handle.send(ThreadCmd::CantStart);
        }
    }

    /// Send the first message that waits for a thread. Fails if its agent
    /// can't start.
    pub(crate) async fn begin_waiting(self: &Arc<Self>, id: &ThreadId) -> CoreResult<()> {
        if self.check_thread_goes_on(id).is_err() {
            // What is in line stays there.
            return Ok(());
        }
        let queue = self.with_store(|s| s.queue(id))?;
        let text = queue.first().map_or("", |m| m.text.as_str());
        self.ensure_workspace(id, text).await?;
        self.thread_call(id, |reply| ThreadCmd::Kick { reply })
            .await
            .map(|_| ())
    }

    /// The same after a restart, and its coordinator hears if it fails.
    fn could_not_start(&self, id: &ThreadId, why: &str) {
        self.with_projects(|state| {
            let now = state.clock.now();
            if let Some((known, home)) = state.of_thread(id)
                && !known.is_coordinator()
            {
                // Its agent did have something to do.
                let begun = aere_inbox::Event::TurnStarted {
                    thread: known.id,
                    for_person: false,
                };
                let failed = aere_inbox::Event::ProgramEnded {
                    thread: known.id,
                    failed: Some(why.to_owned()),
                };
                home.inbox.hear(now, begun);
                home.inbox.hear(now, failed);
            }
        });
    }

    /// The cards about a deleted thread that stand in its coordinator's chat.
    pub(crate) fn clear_cards_about(self: &Arc<Self>, project: &ProjectId, gone: &ThreadId) {
        let (Some(coordinator), Some(gone)) = (self.coordinator_of(project), wire(gone.as_str()))
        else {
            return;
        };
        let items = self
            .with_store(|s| s.items(&coordinator))
            .unwrap_or_default();
        let ids: Vec<ItemId> = items
            .into_iter()
            .filter(|i| matches!(&i.body, ItemBody::Card { card, .. } if is_about(card, gone)))
            .map(|i| i.id)
            .collect();
        if !ids.is_empty()
            && let Ok(handle) = self.thread_handle(&coordinator)
        {
            let _ = handle.send(ThreadCmd::ClearCards { ids });
        }
    }
}

/// The writer of a message that the person sent themselves, whatever `thread`
/// may do, when nobody knows any more who that was: one that may do nothing.
fn least(thread: &Thread, from: Option<&MessageFrom>) -> Option<Writer> {
    let is_limited = match from? {
        // (An answer isn't. A thread's may be, now: it doesn't say it is one.)
        MessageFrom::OtherProject { answers, .. } => !answers,
        MessageFrom::OtherThread { .. } | MessageFrom::OtherChat { .. } => true,
        // Its own threads write to a coordinator whatever it may do.
        MessageFrom::Coordinator | MessageFrom::Thread { .. } | MessageFrom::Forwarded { .. } => {
            !thread.is_coordinator()
        }
        MessageFrom::Updates { .. }
        | MessageFrom::Answer { .. }
        | MessageFrom::Allowed
        | MessageFrom::Change
        | MessageFrom::Automation
        | MessageFrom::Reply { .. } => false,
    };
    is_limited.then(|| Writer {
        agent: thread.harness.clone(),
        mode: Some(loft_protocol::PermissionMode::ReadOnly),
        mode_id: None,
    })
}

/// What was in line for a chat when the daemon ended, and goes on.
pub(crate) struct GoesOn {
    pub(crate) id: ThreadId,
    /// Its last turn.
    last: Option<TurnId>,
    wait: Duration,
    /// Else its coordinator hears that its agent can't start.
    tries_again: bool,
}

/// How a project's chat goes on whose turn was cut off by the end of the
/// daemon.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum AfterCutOff {
    /// Its agent did nothing yet, and may never have got the message: it
    /// gets the same one again.
    Again,
    /// A coordinator is told to look at what it did, and to go on.
    Looks,
    /// A thread's coordinator hears that it was cut off, and decides. And
    /// nothing is begun for ever.
    Rests,
}

pub(crate) fn after_cut_off(
    store: &Store,
    role: &ThreadRole,
    turn: &Turn,
) -> anyhow::Result<AfterCutOff> {
    let turns = store.turns(&turn.thread_id)?;
    let earlier = turns.iter().filter(|t| t.id != turn.id);
    if cut_off_in_a_row(earlier) >= CUT_OFF_WAITS.len() {
        return Ok(AfterCutOff::Rests);
    }
    let items = store.items(&turn.thread_id)?;
    if let Some(has_begun) = crate::thread::took_over(turn, &items) {
        // If it hasn't, the one at its limit has the chat back
        // (`ThreadCmd::StartCutOff`), and nobody goes on by themselves.
        return Ok(match role {
            ThreadRole::Coordinator if has_begun => AfterCutOff::Looks,
            _ => AfterCutOff::Rests,
        });
    }
    let of_turn = || {
        let items = items.iter();
        items.filter(|i| i.turn_id.as_ref() == Some(&turn.id))
    };
    // One that the agent began by itself has none to give again.
    let has_message = of_turn().any(|i| matches!(i.body, ItemBody::UserMessage { .. }));
    // What the agent did by itself while the message waited for memory (then
    // this is said in other words) isn't about it.
    let waits = of_turn().any(|i| {
        matches!(&i.body, ItemBody::Notice { text, .. } if text == crate::thread::WAITS_FOR_MEMORY)
    });
    if has_message && waits {
        return Ok(AfterCutOff::Again);
    }
    let has_begun = turn.acted
        || !has_message
        || of_turn().any(|item| match &item.body {
            ItemBody::AssistantMessage { text } => !text.trim().is_empty(),
            ItemBody::ToolCall { .. } => true,
            _ => false,
        });
    Ok(match role {
        _ if !has_begun => AfterCutOff::Again,
        ThreadRole::Coordinator => AfterCutOff::Looks,
        ThreadRole::Thread { .. } => AfterCutOff::Rests,
    })
}

/// Before the message of the last turn begins again.
fn cut_off_wait(turns: &[Turn]) -> Duration {
    let cut = cut_off_in_a_row(turns.iter()).saturating_sub(1);
    CUT_OFF_WAITS.get(cut).copied().unwrap_or_default()
}

fn cut_off_in_a_row<'a>(turns: impl DoubleEndedIterator<Item = &'a Turn>) -> usize {
    let cut = |t: &&Turn| t.error.as_deref() == Some(RESTARTED);
    turns.rev().take_while(cut).count()
}

pub(crate) const CUT_OFF: &str = "Aere restarted while you worked on the last message, and your turn was cut off. Some of it may be done \
     already: look at that first (list_threads, read_reports), don't do it again, then go on.";

impl Form {
    fn take(&mut self, reply: Reply) {
        let Some(question) = self.questions.get(self.at) else {
            return;
        };
        self.at += 1;
        let answers = match reply {
            Reply::Choices(picked) => {
                let labels = picked.iter().filter_map(|at| question.options.get(*at));
                labels.map(|option| option.label.clone()).collect()
            }
            Reply::Words(words) | Reply::Hidden(words) => vec![words],
            _ => return,
        };
        self.answers.push(QuestionAnswer {
            id: question.id.clone(),
            answers,
        });
    }
}

#[cfg(test)]
mod tests;
