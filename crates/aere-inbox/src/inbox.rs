use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use std::ops::{Deref, DerefMut};
use std::sync::Arc;
use std::time::Duration;

use aere_wire::{ArtifactCard, Card, CardKind, Id, MAX_MESSAGE_CHARACTERS};
use serde::{Deserialize, Serialize, Serializer};
use unicode_segmentation::UnicodeSegmentation;

use crate::ask::{Ask, Notice};
use crate::forward::Forwards;
use crate::note::{self, MAX_NOTES, MAX_NOTES_OF_ONE, MAX_REPORT_NOTES, Made, Note, Things};
use crate::talk::allowance;
use crate::text::{quoted, single_line, without_marks};
use crate::thread::{self, Left, News, Thread, Turn, WORDS};
use crate::{
    About, AwayLine, AwayPart, Chat, NotForwarded, Phrase, Press, Reply, Settled, Wants, time_away,
};

/// A note goes so soon after its thread is done: what comes together goes as one message, since each is one more turn of the coordinator.
pub const GATHERS: Duration = Duration::from_secs(1);
/// A note about a thread that failed or needs the person waits for no thread, only until no other of its kind came for so long: often
/// several fail together. At most [`MAX_WAIT_FOR_ITS_OWN`] in all.
pub const QUIET: Duration = Duration::from_secs(5);
/// While the thread that a note is about works on, the note waits for it at most this long.
pub const MAX_WAIT_FOR_ITS_OWN: Duration = Duration::from_secs(20);
/// While other threads work, notes wait for them at most this long.
pub const MAX_WAIT_FOR_OTHERS: Duration = Duration::from_secs(20);
/// Messages to the coordinator with nothing from the person between them, so that it and its threads don't go on for ever. Or more,
/// when they are about many threads (`allowance`).
pub const MAX_WITHOUT_PERSON: u32 = 6;
/// Threads that work side by side and are done this close together count once towards that, as when what they say goes as one message.
pub const SAME_ROUND: Duration = Duration::from_secs(120);
/// But each thread only so often before the person writes, so that this ends too.
pub const MAX_ALONG: u32 = 2;
/// What the coordinator wrote was folded for so long, and some threads still work: the person hears what is done so far.
pub const TELLS_AFTER: Duration = Duration::from_secs(10 * 60);
/// After the last thing that happened, before it is looked at what the person still has to hear: often a note comes that does it.
const SETTLES: Duration = Duration::from_secs(2);
/// What stands in the coordinator's chat once that many went.
pub const THEY_WAIT: &str =
    "The agents went on by themselves for a while. What the threads say now waits until you write.";
/// Kept while nobody has written to the coordinator. More than that: the oldest go.
pub const MAX_CARDS: usize = 400;
/// An absence shorter than this needs no line.
pub const MIN_AWAY: Duration = Duration::from_secs(60);
/// More are only kept when each is its thread's latest.
pub const MAX_REPORTS: usize = 100;
pub const REPORT_CHARACTERS: usize = 2_000;
pub const REPORTS_PER_MINUTE: usize = 3;
const MINUTE: Duration = Duration::from_secs(60);
/// The same report later than this is news again.
const REPEAT: Duration = Duration::from_secs(10 * 60);
/// Waiting for the person in one chat. An agent that asks for more gets no card for them.
const MAX_ASKS: usize = 32;
const MAX_ASKS_IN_ALL: usize = 100;
/// Of a chat that has no more than this waiting, an ask gets its card however many there are.
const ALWAYS_ASKS: usize = 2;
const MAX_ASKS_AT_ALL: usize = 8 * MAX_ASKS_IN_ALL;
const ASKS_PER_MINUTE: usize = 30;
const MAX_NEWS: usize = 1_000;
const MAX_SAVED_BYTES: usize = 64 * 1024 * 1024;

const DIGEST: &str = "digest";
/// `how` on the card of a thread that can't go on. (An iPhone app that doesn't know it says so in this word.)
const STUCK: &str = "Stuck";
/// Of what the coordinator said, in a notification.
const TOLD_CHARACTERS: usize = 160;

/// Something that happened in the project. What is said about a thread nobody started is skipped.
pub enum Event {
    /// Nothing did, but it is now this late ([`Inbox::wakes_at`]).
    Time,
    Project {
        name: String,
        /// No notifications.
        is_muted: bool,
    },

    /// Somebody looks at the chat, in an app that is in front. For a thread: also right after [`Event::ThreadStarted`].
    OnScreen {
        chat: Chat,
        is: bool,
    },
    /// No app is in front any more, on any device. Say it at the start too, when that is so.
    Left,
    CameBack,
    /// The person wrote a command, or a message with files. What else they write goes through [`Inbox::typed`].
    PersonWrote(Chat),
    /// An agent of this project did, to the coordinator.
    ThreadWrote,
    /// An agent outside this project did, to its coordinator.
    OtherProjectWrote,
    /// Another message came to the coordinator that isn't a note from here: what the person answered, an automation's.
    MessageCame,
    /// It has a note from here again, or goes on with one: its turn was cut off, or failed and is tried once more.
    CoordinatorGoesOn,
    /// The coordinator finished a message.
    CoordinatorSaid(String),

    /// The coordinator's agent got these reports ([`Report::number`]) by itself, with one of its tools: it needs no note about them.
    CoordinatorRead(Vec<u64>),
    /// The coordinator can't take a message now: it has a turn, or messages wait for it.
    CoordinatorBusy,
    /// Nor will it say anything by itself: its turn failed or was stopped, or it is at its limit.
    CoordinatorRests {
        /// The person stopped it: they saw what it wrote.
        is_stopped: bool,
    },
    /// Its chat is gone, and what it wrote.
    CoordinatorDeleted,
    /// The person deleted its chat, and can still take that back. What it asked goes with it.
    CoordinatorAside,
    /// Its turn is over and ended well, nothing waits. Its program needn't run: a message wakes it. Said after everything that went to it, whatever
    /// became of that: a message from here, the person's own, the answer to its question.
    CoordinatorFree,

    ThreadStarted {
        thread: Id,
        about: About,
    },
    ThreadNamed {
        thread: Id,
        title: String,
    },
    /// Another agent works in it from now on.
    OtherAgent {
        thread: Id,
        agent: String,
        agent_name: String,
    },
    /// What failed last isn't over: another agent goes on with it. Said before [`Event::TurnStarted`].
    GoesOn {
        thread: Id,
    },
    /// It has a message, and waits until its turn may run.
    TurnQueued {
        thread: Id,
    },
    /// The message was taken back before that.
    TurnUnqueued {
        thread: Id,
    },
    TurnStarted {
        thread: Id,
        /// The message is the person's own, also one that was forwarded without a note.
        for_person: bool,
    },
    /// The agent finished a message.
    Said {
        thread: Id,
        words: String,
    },
    /// A sign of life while the agent is in a turn that it began by itself. `in_step`: a tool runs, which can be quiet for long.
    Alive {
        thread: Id,
        in_step: bool,
    },
    /// What the agent said about commands it left running, and whether it is in a turn. Only some agents say so.
    Background {
        thread: Id,
        tasks: u32,
        in_turn: bool,
    },
    /// The person stopped what the agent did outside a turn that was asked for: the commands, or the turn it began by itself.
    WorkStopped {
        thread: Id,
        /// It was a turn: what the agent wanted to do still isn't done, whatever it reported before.
        in_turn: bool,
    },
    TurnEnded {
        thread: Id,
        how: TurnEnd,
        /// It ran only a command that looks after the chat itself ("/compact"), or one that showed nothing.
        is_quiet: bool,
    },
    /// Its program ended. `failed`: why, when that wasn't meant to happen. If a turn ran, say how that ended before this.
    ProgramEnded {
        thread: Id,
        failed: Option<String>,
    },
    Resolved {
        thread: Id,
        is: bool,
    },
    /// The person deleted it and can still undo that.
    Hidden {
        thread: Id,
        is: bool,
    },
    /// For good. The cards about it that are in the coordinator's chat are the engine's to take out.
    Deleted {
        thread: Id,
    },
    /// It made or changed an artifact.
    Artifact {
        thread: Id,
        card: ArtifactCard,
    },
    /// What a small model said the thread works on, while the person is away.
    Phrase {
        thread: Id,
        phrase: Phrase,
    },

    /// An agent waits for the person. `request`: a new id from the engine for each, never the agent's own number, which comes again:
    /// an old press would answer the new request. An agent that asks too much gets no card for all of it: its own chat has the rest.
    Asked {
        chat: Chat,
        request: Id,
        wants: Wants,
        /// What the person is told of it while they are away.
        notice: Notice,
        /// It goes with the agent's program. Not so what was asked with `ask_person`, or what the agent doesn't wait for. (What goes with the end
        /// of a turn is said, [`Event::Settled`], before that: a subagent's question may stay.)
        holds_turn: bool,
    },
    /// It was answered elsewhere, or taken back.
    Settled {
        chat: Chat,
        request: Id,
        how: Settled,
    },
}

#[derive(Clone, PartialEq, Eq)]
pub enum TurnEnd {
    Finished,
    /// The person said no to its plan, and nothing was done after that.
    PlanDeclined,
    /// The person pressed Stop.
    Stopped,
    /// Its message wasn't begun: it waits in the thread's chat for the person to send it, because the thread was allowed more
    /// meanwhile than who wrote it.
    Held,
    Failed(String),
}

/// Something to do, in this order. See the crate's page for how nothing is lost or done twice.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct Step {
    pub number: u64,
    pub what: Do,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub enum Do {
    /// Put the card at the end of the coordinator's chat, or in place of the one with the same id.
    Show(Shown),
    /// Send the coordinator a message from [`crate::Source::ThreadUpdates`]. `folds`: other threads still work, so what it writes after it,
    /// up to the next message of anyone or its question that is answered, is folded into the message's line. It is a mark on the message,
    /// kept with it, and nothing its words say.
    Tell { text: String, folds: bool },
    /// Take that mark from the newest message that has it and that the coordinator wrote something after.
    Unfold,
    /// Put a line of Aere's own at the end of the coordinator's chat: for the person, not for its agent.
    Say { id: Id, text: String },
    /// Give an agent the person's answer.
    Answer {
        chat: Chat,
        request: Id,
        reply: Reply,
    },
    /// The thread said it is done: resolve it, unless a message waits for it.
    Resolve(Id),
    /// Show a notification, in place of one with the same key.
    Notify {
        key: String,
        title: String,
        body: String,
    },
    /// Take it away, if it is there.
    Unnotify(String),
}

/// Only what it is: the words are people's and agents'.
impl fmt::Debug for Do {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Show(card) => write!(f, "Show {}", card.id()),
            Self::Tell { text, folds } => write!(f, "Tell, {} bytes, folds: {folds}", text.len()),
            Self::Unfold => f.write_str("Unfold"),
            Self::Say { id, .. } => write!(f, "Say {id}"),
            Self::Answer { chat, reply, .. } => write!(f, "Answer {chat:?}: {reply:?}"),
            Self::Resolve(thread) => write!(f, "Resolve {thread}"),
            Self::Notify { key, .. } => write!(f, "Notify {}", key.escape_debug()),
            Self::Unnotify(key) => write!(f, "Unnotify {}", key.escape_debug()),
        }
    }
}

/// A card in the coordinator's chat.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub enum Shown {
    Card(Card),
    /// "While you were away". `aere-wire` has no such card: the door writes it as the iPhone app reads it.
    Away {
        id: Id,
        line: AwayLine,
    },
}

impl Shown {
    pub fn id(&self) -> Id {
        match self {
            Self::Card(card) => card.id,
            Self::Away { id, .. } => *id,
        }
    }

    fn without(self, thread: Id) -> Option<Self> {
        match self {
            Self::Away { id, line } => Some(Self::Away {
                id,
                line: line.without(thread)?,
            }),
            Self::Card(card) => (thread_of(&card.kind) != Some(thread)).then_some(Self::Card(card)),
        }
    }
}

/// The thread a card is about. An artifact stays when its thread is deleted.
fn thread_of(kind: &CardKind) -> Option<Id> {
    match kind {
        CardKind::ThreadStarted { thread, .. }
        | CardKind::Permission { thread, .. }
        | CardKind::Question { thread, .. } => Some(*thread),
        CardKind::Report { thread, .. } | CardKind::Ended { thread, .. } => *thread,
        _ => None,
    }
}

/// What became of the words the person typed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Typed {
    /// An ordinary message: send it to the chat it was typed in. Do the steps first: older cards stand above it.
    Message,
    /// The answer to a question. It goes with the steps, and the question is closed.
    Answer,
    /// It was written under a question that is over, or that takes no words. Nothing was sent: leave the words with the person.
    TooLate,
}

/// What a thread says with its report about what comes next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outlook {
    GoesOn,
    /// Nothing is left for it to do.
    Done,
    /// It can't go on without help.
    Stuck,
}

/// What became of a report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reported {
    Taken,
    Empty,
    /// The same as the last one, minutes ago.
    Repeat,
    /// More than [`REPORTS_PER_MINUTE`].
    TooMany,
    NoThread,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Report {
    /// Its own in this project.
    pub number: u64,
    pub thread: Id,
    /// "Fix the export button · Codex".
    pub from: String,
    pub text: String,
    /// As it was handed in.
    pub at: i64,
    /// Somebody saw it.
    pub is_read: bool,
}

/// These bytes are no inbox.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unreadable;

impl fmt::Display for Unreadable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the saved inbox can't be read")
    }
}

impl std::error::Error for Unreadable {}

#[derive(Clone, Serialize, Deserialize)]
struct Unshown {
    chat: Chat,
    request: Id,
    holds_turn: bool,
}

/// Everything that outlives a restart.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Kept {
    name: String,
    is_muted: bool,
    /// The person wrote to the coordinator once: there is a chat for cards.
    has_chat: bool,
    /// Messages to the coordinator since the person last wrote. Those that went with the one before aren't counted ([`Round`]).
    told: u32,
    /// The threads there was something to say about since then.
    #[serde(default)]
    heard_of: BTreeSet<Id>,
    /// Those the coordinator started since then while it answered a note or a thread, and not the person.
    #[serde(default)]
    started_alone: BTreeSet<Id>,
    /// How often each went along with a message that was counted ([`Round`]).
    #[serde(default)]
    went_along: BTreeMap<Id, u32>,
    /// Its chat says that notes wait for the person.
    #[serde(default)]
    said_they_wait: bool,
    /// Of the newest step.
    number: u64,
    #[serde(serialize_with = "without_secrets")]
    steps: VecDeque<Step>,
    notes: VecDeque<Note>,
    /// Some about these threads were left out, there were too many.
    left_out: BTreeSet<Id>,
    /// The message that is among the steps.
    telling: Option<Telling>,
    /// The coordinator still has to tell the person something: what it wrote was folded.
    #[serde(default)]
    owed: Option<Owed>,
    /// Its turn does that, and nothing is owed once it ended.
    #[serde(default)]
    is_told_now: bool,
    /// The turn that would have done that failed.
    #[serde(default)]
    was_told_badly: bool,
    /// What the coordinator writes now is folded.
    #[serde(default)]
    folds: bool,
    /// The start of its newest folded words, unless something stands under them in the open.
    #[serde(default)]
    folded: Option<String>,
    /// Threads with a notification that they failed or are stuck.
    #[serde(default)]
    problems: BTreeSet<Id>,
    /// Threads that called the person for that since they left: none does twice, whatever it says in between.
    #[serde(default)]
    called: BTreeSet<Id>,
    /// For when there is a chat.
    cards: VecDeque<Shown>,
    asks: Vec<Ask>,
    /// Questions that got no card, there were too many: with them there isn't only one.
    unshown: Vec<Unshown>,
    threads: BTreeMap<Id, Thread>,
    reports: VecDeque<Report>,
    /// Of the newest report.
    report: u64,
    has_digest: bool,
}

#[derive(Clone, Serialize, Deserialize)]
struct Telling {
    /// What it says.
    notes: Vec<Note>,
    /// And that something about these was left out.
    left_out: BTreeSet<Id>,
    /// What the coordinator answers is folded.
    folds: bool,
    /// The person has heard of everything after that.
    is_all: bool,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Owed {
    #[serde(skip)]
    since: Duration,
}

/// What the coordinator does, as far as that is said here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stands {
    Free,
    /// It is being told something.
    Called,
    Busy,
    /// It takes no message and won't say anything by itself.
    Rests,
}

/// Of the coordinator, as long as the engine runs.
#[derive(Clone, Debug)]
struct Now {
    stands: Stands,
    /// The newest message to it came from here.
    is_ours: bool,
    /// The start of what it said in the open since then.
    said: Option<String>,
    /// When something last happened that may leave the person with something to hear.
    changed_at: Duration,
}

/// The answer to a question that hides it is never written down. A restart ends the program that asked, so nobody waits for it.
fn without_secrets<S: Serializer>(steps: &VecDeque<Step>, to: S) -> Result<S::Ok, S::Error> {
    to.collect_seq(steps.iter().filter(|step| !step.what.is_secret()))
}

impl Do {
    fn is_secret(&self) -> bool {
        matches!(
            self,
            Self::Answer {
                reply: Reply::Hidden(_),
                ..
            }
        )
    }
}

#[derive(Clone)]
#[cfg_attr(test, derive(Debug))]
struct Away {
    since: Duration,
    news: VecDeque<(Id, News)>,
    /// How many there were, also those that are gone from the list.
    count: usize,
    /// How many of them the notification counts.
    said: usize,
}

impl Away {
    /// The one at `at` in the list is no news any more. What the notification didn't count yet stays that.
    fn forget(&mut self, at: usize) {
        let gone = self.count.saturating_sub(self.news.len());
        if self.news.remove(at).is_some() {
            self.count -= 1;
            self.said -= usize::from(gone + at < self.said);
        }
    }
}

/// The newest message that was counted.
#[derive(Clone)]
#[cfg_attr(test, derive(Debug))]
struct Round {
    since: Duration,
    /// The threads that were at work beside it, and weren't heard of since: nothing the coordinator did after it made what they say.
    still_at_work: BTreeSet<Id>,
}

/// What was counted before the message that is on its way.
#[derive(Clone)]
#[cfg_attr(test, derive(Debug))]
struct Counted {
    told: u32,
    round: Option<Round>,
    went_along: BTreeMap<Id, u32>,
}

/// Where ids and the marks around threads' words come from: random bytes that nobody can guess.
pub type Chance = Box<dyn FnMut() -> [u8; 16] + Send>;

/// A copy costs nothing until one of the two changes.
#[derive(Clone)]
struct Shared<T>(Arc<T>);

impl<T> Deref for Shared<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.0
    }
}

impl<T: Clone> DerefMut for Shared<T> {
    fn deref_mut(&mut self) -> &mut T {
        Arc::make_mut(&mut self.0)
    }
}

/// An inbox as it was: [`Inbox::undo`].
pub struct Before {
    kept: Shared<Kept>,
    is_unsaved: bool,
    coordinator: Now,
    is_chat_on_screen: bool,
    away: Option<Away>,
    forwards: Forwards,
    asked_at: BTreeMap<Chat, Vec<Duration>>,
    last_artifact: Option<(Id, ArtifactCard)>,
    away_line: Option<Id>,
    is_by_itself: bool,
    round: Option<Round>,
    counted: Option<Counted>,
}

/// The inbox of one project's coordinator. The crate's page says how to use it.
pub struct Inbox {
    kept: Shared<Kept>,
    chance: Chance,
    is_unsaved: bool,
    coordinator: Now,
    is_chat_on_screen: bool,
    away: Option<Away>,
    forwards: Forwards,
    /// When each chat asked, in the last minute.
    asked_at: BTreeMap<Chat, Vec<Duration>>,
    /// The card that stands last in the chat, when it is about a changed artifact.
    last_artifact: Option<(Id, ArtifactCard)>,
    /// The newest line about an absence, since the engine started: after a restart it is old news.
    away_line: Option<Id>,
    /// The newest message to the coordinator was a note or a thread's, not the person's.
    is_by_itself: bool,
    round: Option<Round>,
    counted: Option<Counted>,
}

impl Inbox {
    /// `after`: the number of the last step that was ever done for this project (0 for a new one).
    pub fn new(name: &str, after: u64, chance: Chance) -> Self {
        Self::with(
            Kept {
                name: single_line(name, 100),
                number: after,
                ..Kept::default()
            },
            chance,
        )
    }

    fn with(kept: Kept, chance: Chance) -> Self {
        Self {
            coordinator: Now {
                stands: if kept.telling.is_none() {
                    Stands::Free
                } else {
                    Stands::Called
                },
                is_ours: false,
                said: None,
                changed_at: Duration::ZERO,
            },
            kept: Shared(Arc::new(kept)),
            chance,
            is_unsaved: true,
            is_chat_on_screen: false,
            away: None,
            forwards: Forwards::default(),
            asked_at: BTreeMap::new(),
            last_artifact: None,
            away_line: None,
            is_by_itself: false,
            round: None,
            counted: None,
        }
    }

    /// Reads back what [`Inbox::to_save`] gave. `done`: the number of the last step that was done. The programs of all agents ended
    /// meanwhile, so what they were doing is over. A message that waited for its turn is the engine's to send again.
    /// `again`: threads that get the message of their last turn again, because their agents had done nothing about it. Nothing
    /// is said of that turn: the one that follows is it.
    pub fn open(
        now: Duration,
        saved: &[u8],
        done: u64,
        again: &[Id],
        chance: Chance,
    ) -> Result<Self, Unreadable> {
        if saved.len() > MAX_SAVED_BYTES {
            return Err(Unreadable);
        }
        let mut kept: Kept = serde_json::from_slice(saved).map_err(|_| Unreadable)?;
        let numbers = || kept.steps.iter().map(|step| step.number);
        let is_in_order =
            numbers().is_sorted_by(|a, b| a < b) && numbers().all(|one| one <= kept.number);
        // No engine counts that far, and there has to be room to go on.
        if !is_in_order || kept.number.max(kept.report).max(done) > u64::MAX / 2 {
            return Err(Unreadable);
        }
        kept.steps.retain(|step| step.number > done);
        kept.number = kept.number.max(done);
        let is_told = !(kept.steps.iter()).any(|step| matches!(step.what, Do::Tell { .. }));
        let mut inbox = Self::with(kept, chance);
        inbox.coordinator.changed_at = now;
        if is_told {
            inbox.was_told(now);
            inbox.coordinator = Now {
                stands: Stands::Free,
                is_ours: false,
                ..inbox.coordinator
            };
        }
        // The clock is a new one.
        if let Some(owed) = &mut inbox.kept.owed {
            owed.since = now;
        }
        inbox.drop_asks(
            |chat, _, holds_turn| chat == Chat::Coordinator && holds_turn,
            &Settled::TurnEnded,
        );
        let threads: Vec<Id> = inbox.kept.threads.keys().copied().collect();
        for thread in threads {
            if again.contains(&thread) {
                inbox.begins_again(thread);
                continue;
            }
            let is_cut_off = inbox.kept.threads[&thread].turn == Turn::Running;
            let why = is_cut_off.then(|| "Aere restarted while it worked.".to_owned());
            inbox.program_ended(now, thread, why);
        }
        Ok(inbox)
    }

    /// The inbox as bytes, when it changed since the last call. Write them where only the person can read them, before anything else.
    pub fn to_save(&mut self) -> Option<Vec<u8>> {
        if !std::mem::take(&mut self.is_unsaved) {
            return None;
        }
        // Nothing in it can fail to be written: every key is text.
        serde_json::to_vec(&*self.kept).ok()
    }

    /// The inbox as it is now, to go back to when what it hears next turns out not to have happened.
    pub fn before(&self) -> Before {
        Before {
            kept: self.kept.clone(),
            is_unsaved: self.is_unsaved,
            coordinator: self.coordinator.clone(),
            is_chat_on_screen: self.is_chat_on_screen,
            away: self.away.clone(),
            forwards: self.forwards.clone(),
            asked_at: self.asked_at.clone(),
            last_artifact: self.last_artifact.clone(),
            away_line: self.away_line,
            is_by_itself: self.is_by_itself,
            round: self.round.clone(),
            counted: self.counted.clone(),
        }
    }

    /// Forgets all it heard since [`Inbox::before`]. Only while nothing of it was written down.
    pub fn undo(&mut self, before: Before) {
        let Before {
            kept,
            is_unsaved,
            coordinator,
            is_chat_on_screen,
            away,
            forwards,
            asked_at,
            last_artifact,
            away_line,
            is_by_itself,
            round,
            counted,
        } = before;
        self.kept = kept;
        self.is_unsaved = is_unsaved;
        self.coordinator = coordinator;
        self.is_chat_on_screen = is_chat_on_screen;
        self.away = away;
        self.forwards = forwards;
        self.asked_at = asked_at;
        self.last_artifact = last_artifact;
        self.away_line = away_line;
        self.is_by_itself = is_by_itself;
        self.round = round;
        self.counted = counted;
    }

    /// Whether the coordinator started the thread while it answered a note or a thread's question, with nothing from the person since.
    pub fn was_started_alone(&self, thread: Id) -> bool {
        self.kept.started_alone.contains(&thread)
    }

    /// The next thing to do. `None` also while there is something to save: only what is written down may be done.
    pub fn next(&self) -> Option<&Step> {
        self.kept.steps.front().filter(|_| !self.is_unsaved)
    }

    /// The step was done, and its number written down in the same stroke.
    pub fn done(&mut self, now: Duration, number: u64) {
        if let Some(step) = self.take_step(number)
            && matches!(step.what, Do::Tell { .. })
        {
            self.was_told(now);
        }
        self.pass(now);
    }

    /// The coordinator has the message that was among the steps.
    fn was_told(&mut self, now: Duration) {
        self.counted = None;
        let Some(telling) = self.kept.telling.take() else {
            return;
        };
        self.is_unsaved = true;
        self.coordinator.stands = Stands::Busy;
        self.coordinator.is_ours = true;
        self.coordinator.said = None;
        self.kept.folds = telling.folds;
        self.kept.is_told_now = telling.is_all;
        self.kept.was_told_badly = false;
        if !telling.is_all {
            self.kept.owed.get_or_insert(Owed { since: now });
        }
    }

    /// The step can't be done: the chat takes no message. Notes wait for [`Event::CoordinatorFree`].
    pub fn refused(&mut self, now: Duration, number: u64) {
        if let Some(step) = self.take_step(number) {
            self.is_unsaved = true;
            if matches!(step.what, Do::Tell { .. }) && self.untell() {
                // Nobody said why. It may take long: a person who is away hears that there is news.
                if self.coordinator.stands != Stands::Busy {
                    self.coordinator.stands = Stands::Rests;
                    self.digest(None);
                }
            }
        }
        self.pass(now);
    }

    /// The message that was among the steps doesn't go: its notes wait again. Whether there was one.
    fn untell(&mut self) -> bool {
        let Some(telling) = self.kept.telling.take() else {
            return false;
        };
        let kept = &mut *self.kept;
        for note in telling.notes.into_iter().rev() {
            if kept.threads.contains_key(&note.thread) {
                kept.notes.push_front(note);
            }
        }
        let left_out = telling.left_out.into_iter();
        let left_out = left_out.filter(|id| kept.threads.contains_key(id));
        kept.left_out.extend(left_out);
        match self.counted.take() {
            Some(before) => {
                (self.kept.told, self.round) = (before.told, before.round);
                self.kept.went_along = before.went_along;
            }
            // The person wrote meanwhile, or Aere restarted.
            None => self.kept.told = self.kept.told.saturating_sub(1),
        }
        self.fit_notes();
        true
    }

    fn take_step(&mut self, number: u64) -> Option<Step> {
        let is_next = self.kept.steps.front()?.number == number;
        is_next.then(|| self.kept.steps.pop_front())?
    }

    /// When to say [`Event::Time`], if nothing else happens before. `None`: there is nothing to wait for.
    pub fn wakes_at(&self) -> Option<Duration> {
        let threads = self.kept.threads.values().filter_map(Thread::wakes_at);
        threads.chain(self.tells_at()).min()
    }

    // MARK: What happens

    /// `now`: how long the engine has run, by a clock that never goes back and that counts while the computer sleeps.
    pub fn hear(&mut self, now: Duration, event: Event) {
        self.take(now, event);
        self.pass(now);
    }

    fn take(&mut self, now: Duration, event: Event) {
        // These change nothing that is saved.
        self.is_unsaved |= !matches!(
            event,
            Event::Time
                | Event::OnScreen { .. }
                | Event::Left
                | Event::ThreadWrote
                | Event::MessageCame
                | Event::CoordinatorSaid(_)
                | Event::CoordinatorBusy
                | Event::CoordinatorRests { .. }
                | Event::Said { .. }
                | Event::Alive { .. }
                | Event::Background { .. }
                | Event::Phrase { .. }
        );
        if matches!(
            event,
            Event::CameBack
                | Event::CoordinatorFree
                | Event::TurnUnqueued { .. }
                | Event::TurnEnded { .. }
                | Event::ProgramEnded { .. }
                | Event::Background { .. }
                | Event::Hidden { .. }
                | Event::Deleted { .. }
        ) {
            self.coordinator.changed_at = now;
        }
        match event {
            Event::Time => {}
            Event::Project { name, is_muted } => {
                self.kept.name = single_line(&name, 100);
                self.kept.is_muted = is_muted;
            }
            Event::OnScreen { chat, is } => self.on_screen(chat, is),
            Event::Left => {
                self.away.get_or_insert_with(|| Away {
                    since: now,
                    news: VecDeque::new(),
                    count: 0,
                    said: 0,
                });
            }
            Event::CameBack => self.came_back(now),
            Event::PersonWrote(chat) => self.person_wrote(now, chat),
            Event::ThreadWrote => self.something_came(),
            Event::OtherProjectWrote => {
                self.start_counting();
                self.something_came();
                self.is_by_itself = false;
            }
            Event::MessageCame => self.answers_in_the_open(),
            Event::CoordinatorGoesOn => {
                if std::mem::take(&mut self.kept.was_told_badly) {
                    self.is_unsaved = true;
                    self.kept.is_told_now = true;
                    self.coordinator.is_ours = true;
                }
            }
            Event::CoordinatorSaid(words) => self.coordinator_said(&words),
            Event::CoordinatorRead(reports) => {
                let is_news = |note: &Note| note.report.is_none_or(|one| !reports.contains(&one));
                self.kept.notes.retain(is_news);
                if let Some(telling) = &mut self.kept.telling {
                    telling.notes.retain(is_news);
                }
            }
            Event::CoordinatorBusy => {
                self.coordinator.stands = Stands::Busy;
                self.last_artifact = None;
            }
            Event::CoordinatorRests { is_stopped } => {
                self.coordinator.stands = Stands::Rests;
                if is_stopped {
                    // They saw what it wrote. Without a word of it, they see what it wrote before.
                    if self.is_told() && self.coordinator.said.is_none() {
                        self.unfold();
                    }
                } else if std::mem::take(&mut self.kept.is_told_now) {
                    // They didn't hear it: it is owed until a turn tells them.
                    self.is_unsaved = true;
                    self.kept.was_told_badly = true;
                }
                self.last_artifact = None;
                self.digest(None);
            }
            Event::CoordinatorDeleted => self.coordinator_deleted(),
            Event::CoordinatorAside => {
                self.drop_asks(
                    |chat, _, _| chat == Chat::Coordinator,
                    &Settled::ThreadEnded,
                );
            }
            Event::CoordinatorFree => {
                self.coordinator.stands = Stands::Free;
                self.coordinator_ended();
            }
            Event::ThreadStarted { thread, about } => self.thread_started(thread, about.fitted()),
            Event::Asked {
                chat,
                request,
                wants,
                notice,
                holds_turn,
            } => self.asked(now, chat, request, wants, &notice, holds_turn),
            Event::Settled { chat, request, how } => {
                if how != Settled::TurnEnded {
                    self.was_answered(chat, request);
                }
                self.drop_asks(|of, one, _| of == chat && one == request, &how);
            }
            Event::TurnEnded {
                thread,
                how,
                is_quiet,
            } => self.turn_ended(now, thread, how, is_quiet),
            Event::ProgramEnded { thread, failed } => self.program_ended(now, thread, failed),
            Event::Deleted { thread } => self.deleted(thread),
            Event::Artifact { thread, card } => self.artifact(now, thread, card),
            Event::GoesOn { thread } => self.goes_on(thread),
            Event::ThreadNamed { thread, .. }
            | Event::OtherAgent { thread, .. }
            | Event::TurnQueued { thread }
            | Event::TurnUnqueued { thread }
            | Event::TurnStarted { thread, .. }
            | Event::Said { thread, .. }
            | Event::Alive { thread, .. }
            | Event::Background { thread, .. }
            | Event::WorkStopped { thread, .. }
            | Event::Resolved { thread, .. }
            | Event::Hidden { thread, .. }
            | Event::Phrase { thread, .. } => {
                if let Some(thread) = self.kept.threads.get_mut(&thread) {
                    self.is_unsaved |= Self::take_in_thread(now, thread, event);
                }
                // A thread that is shown again may bring the line that something was left out.
                self.fit_notes();
            }
        }
    }

    /// Whether one of those that seldom change what is saved did.
    fn take_in_thread(now: Duration, thread: &mut Thread, event: Event) -> bool {
        match event {
            Event::ThreadNamed { title, .. } => thread.about.title = thread::title(&title),
            Event::OtherAgent {
                agent, agent_name, ..
            } => {
                thread.about = About {
                    agent,
                    agent_name,
                    ..thread.about.clone()
                }
                .fitted();
            }
            Event::TurnQueued { .. } if thread.turn == Turn::None => thread.turn = Turn::Queued,
            Event::TurnUnqueued { .. } if thread.turn == Turn::Queued => {
                thread.turn = Turn::None;
                // What it left in the background counts again.
                let in_own_turn = thread.runtime.is_in_own_turn;
                thread.background(now, thread.tasks, in_own_turn);
            }
            Event::TurnStarted { for_person, .. } => thread.turn_started(for_person),
            Event::Said { words, .. } => return thread.said(now, &words),
            Event::Alive { in_step, .. } => thread.sign(now, in_step),
            Event::Background { tasks, in_turn, .. } => {
                return thread.background(now, tasks, in_turn);
            }
            Event::WorkStopped { in_turn, .. } => thread.work_stopped(in_turn),
            Event::Resolved { is, .. } => {
                thread.outcome.is_resolved = is;
                thread.outcome.has_failed &= !is;
            }
            Event::Hidden { is, .. } => thread.outcome.is_hidden = is,
            Event::Phrase { phrase, .. } => thread.phrase = Some(phrase),
            _ => {}
        }
        false
    }

    /// Whatever is due by `now`.
    fn pass(&mut self, now: Duration) {
        (self.round).take_if(|round| now.saturating_sub(round.since) >= SAME_ROUND);
        let due: Vec<_> = self
            .kept
            .threads
            .iter_mut()
            .filter_map(|(id, thread)| Some((*id, thread.pass(now)?)))
            .collect();
        for (thread, left) in due {
            self.is_unsaved = true;
            self.coordinator.changed_at = now;
            self.thread_is_done(now, thread, TurnEnd::Finished, left, false);
            if let Some(thread) = self.kept.threads.get_mut(&thread) {
                thread.goes_on();
            }
        }
        if !self.takes_a_note() {
            return;
        }
        if let Some(at) = self.notes_due() {
            if at > now {
                return;
            }
            if self.may_go_on() {
                self.count(now);
                return self.tell(now);
            }
            self.kept.said_they_wait = true;
            let id = self.id();
            let text = THEY_WAIT.to_owned();
            self.step(Do::Say { id, text });
            self.digest(None);
        }
        if self.owed_due().is_some_and(|at| at <= now) {
            self.tell_what_is_owed(now);
        }
    }

    // MARK: The person

    fn on_screen(&mut self, chat: Chat, is: bool) {
        match chat {
            Chat::Coordinator => self.is_chat_on_screen = is,
            Chat::Thread(id) => {
                if let Some(thread) = self.kept.threads.get_mut(&id) {
                    thread.runtime.is_on_screen = is;
                }
            }
        }
        if !is {
            return;
        }
        for report in &mut self.kept.reports {
            if !report.is_read && (chat == Chat::Coordinator || chat == Chat::Thread(report.thread))
            {
                report.is_read = true;
                self.is_unsaved = true;
            }
        }
    }

    fn person_wrote(&mut self, now: Duration, chat: Chat) {
        self.is_unsaved = true;
        self.start_counting();
        match chat {
            Chat::Thread(thread) => {
                self.forwards.wrote_to(thread);
                self.kept.called.remove(&thread);
            }
            Chat::Coordinator => {
                self.forwards.wrote_to_coordinator();
                // What the person wrote goes first.
                self.coordinator.stands = Stands::Busy;
                self.answers_in_the_open();
                self.kept.folded = None;
                // It answers them now: what is done so far has time again.
                if let Some(owed) = &mut self.kept.owed {
                    owed.since = now;
                }
                self.is_by_itself = false;
                self.last_artifact = None;
                self.chat_began();
            }
        }
    }

    /// Notes may go again. What there is now is part of what the person wants.
    fn start_counting(&mut self) {
        let kept = &mut *self.kept;
        kept.told = 0;
        kept.said_they_wait = false;
        kept.started_alone.clear();
        kept.went_along.clear();
        let notes = kept.notes.iter().filter(|note| note.artifact.is_none());
        kept.heard_of = notes.map(|note| note.thread).collect();
        self.round = None;
        self.counted = None;
    }

    /// Something that the person didn't write goes to the coordinator.
    fn something_came(&mut self) {
        self.answers_in_the_open();
        self.is_by_itself = true;
        self.forwards.something_came_after();
        self.last_artifact = None;
    }

    /// The person's first words to the coordinator: the cards that waited stand above it, then one for each open question.
    fn chat_began(&mut self) {
        if std::mem::replace(&mut self.kept.has_chat, true) {
            return;
        }
        for card in std::mem::take(&mut self.kept.cards) {
            self.step(Do::Show(card));
        }
        for at in 0..self.kept.asks.len() {
            self.show_ask(at);
        }
    }

    /// The questions of the chat's own agent that wait for the person, by their requests.
    pub fn questions_of(&self, chat: Chat) -> Vec<Id> {
        let shown = self.kept.asks.iter();
        let shown = shown.filter(|ask| ask.chat == chat && ask.question().is_some());
        shown.map(|ask| ask.request).collect()
    }

    /// Its answer is on its way to the agent.
    pub fn is_answering(&self, asked: Id) -> bool {
        let mut steps = self.kept.steps.iter();
        steps.any(|step| matches!(&step.what, Do::Answer { request, .. } if *request == asked))
    }

    /// The request that words in the box of the chat `at` would answer now.
    pub fn asks_in_the_box(&self, at: Chat) -> Option<Id> {
        self.asked_in_the_box(at)
            .map(|index| self.kept.asks[index].request)
    }

    /// The only question that waits there, when the agent of that chat asked it.
    fn asked_in_the_box(&self, at: Chat) -> Option<usize> {
        let is_here = |chat: Chat| chat == at || at == Chat::Coordinator;
        if self.kept.unshown.iter().any(|one| is_here(one.chat)) {
            return None;
        }
        let asks = self.kept.asks.iter().enumerate();
        let mut waiting = asks.filter(|(_, ask)| ask.question().is_some() && is_here(ask.chat));
        let only = waiting.next().filter(|_| waiting.next().is_none());
        only.filter(|(_, ask)| ask.chat == at && ask.takes_words(at) && !ask.hides_answer())
            .map(|(index, _)| index)
    }

    /// The person typed `words` in the box of the chat `at`, or `under` a question's card there (the chat that asked, and its name for
    /// the request).
    ///
    /// Under a card they answer that question. In the box they answer the only question that waits there, when the agent of that chat
    /// asked it. Otherwise they are a message, and every question stays open. Nobody allows anything by typing, and a password or
    /// what another program asks for goes only where it was asked.
    pub fn typed(
        &mut self,
        now: Duration,
        at: Chat,
        under: Option<(Chat, Id)>,
        words: &str,
    ) -> Typed {
        let is_an_answer = !words.trim().is_empty() && is_within(words, MAX_MESSAGE_CHARACTERS);
        let asks = &self.kept.asks;
        let answered = match under {
            Some((chat, request)) => asks
                .iter()
                .position(|ask| ask.chat == chat && ask.request == request)
                .filter(|index| asks[*index].takes_words(at)),
            None => self.asked_in_the_box(at),
        };
        let answered = answered.filter(|_| is_an_answer);
        if let Some(index) = answered {
            let hides_answer = self.kept.asks[index].hides_answer();
            let reply = if hides_answer {
                Reply::Hidden
            } else {
                Reply::Words
            };
            self.answer(index, reply(words.to_owned()));
        }
        // An answer is no new message: it can't be passed on, and doesn't make an older one new.
        if under.is_none() && answered.is_none() {
            self.person_wrote(now, at);
        } else if answered.is_some() && at == Chat::Coordinator {
            self.chat_began();
        }
        self.pass(now);
        match (answered, under) {
            (Some(_), _) => Typed::Answer,
            (None, Some(_)) => Typed::TooLate,
            (None, None) => Typed::Message,
        }
    }

    /// The person pressed something in the chat `at`, on the card of a question (the chat that asked, and its id). `false`: it is
    /// answered already, or that can't be pressed there. Nothing is sent then.
    ///
    /// In the coordinator's chat only what the card shows can be allowed. The asking chat has to show all of it.
    pub fn pressed(
        &mut self,
        now: Duration,
        at: Chat,
        (chat, request): (Chat, Id),
        press: Press<'_>,
    ) -> bool {
        let Some(index) = self.find_ask(chat, request) else {
            return false;
        };
        let Some(reply) = self.kept.asks[index].reply(at, press) else {
            return false;
        };
        self.answer(index, reply);
        if at == Chat::Coordinator {
            self.chat_began();
        }
        self.pass(now);
        true
    }

    fn came_back(&mut self, now: Duration) {
        if std::mem::take(&mut self.kept.has_digest) {
            self.step(Do::Unnotify(DIGEST.into()));
        }
        self.kept.called.clear();
        for thread in std::mem::take(&mut self.kept.problems) {
            self.step(Do::Unnotify(problem(thread)));
        }
        let Some(away) = self.away.take() else {
            return;
        };
        let time = now.saturating_sub(away.since);
        if time < MIN_AWAY {
            return;
        }
        let mut order: Vec<Id> = Vec::new();
        for (thread, _) in away.news.iter().rev() {
            if !order.contains(thread) {
                order.push(*thread);
            }
        }
        order.retain(|id| {
            self.kept
                .threads
                .get(id)
                .is_some_and(|thread| !thread.outcome.is_hidden)
        });
        if order.is_empty() {
            return;
        }
        // Those at work or waiting for the person are in the line without news too.
        let mut others: Vec<(u32, Id)> = self
            .kept
            .threads
            .iter()
            .filter(|(id, thread)| {
                !thread.outcome.is_hidden
                    && !order.contains(id)
                    && (thread.is_at_work() || self.is_asking(**id))
            })
            .map(|(id, thread)| (thread.about.number, *id))
            .collect();
        others.sort_unstable();
        order.extend(others.into_iter().map(|(_, id)| id));
        let parts = order.into_iter().map(|id| {
            let thread = &self.kept.threads[&id];
            let mut news = away.news.iter().rev();
            let last = news.find(|(of, what)| *of == id && *what != News::Artifact);
            AwayPart {
                thread: id,
                label: format!("t{}", thread.about.number),
                title: single_line(&thread.about.title.replace(['`', '*'], ""), 60),
                phrase: thread.phrase.clone(),
                standing: thread.standing(self.is_asking(id), last.map(|(_, what)| *what)),
            }
        });
        let line = AwayLine::new(parts.collect(), time_away(time));
        let id = self.id();
        self.show(Shown::Away { id, line });
        self.away_line = Some(id);
        // The line says how things stand: what is done so far has time again.
        if let Some(owed) = &mut self.kept.owed {
            owed.since = now;
        }
    }

    /// The line about the last absence, while nobody has written to the coordinator: its empty box shows no other card.
    pub fn away_line(&self) -> Option<&AwayLine> {
        self.kept.cards.iter().find_map(|card| match card {
            Shown::Away { id, line } if Some(*id) == self.away_line => Some(line),
            _ => None,
        })
    }

    // MARK: Questions and permissions

    fn find_ask(&self, chat: Chat, request: Id) -> Option<usize> {
        let mut asks = self.kept.asks.iter();
        asks.position(|ask| ask.chat == chat && ask.request == request)
    }

    fn is_asking(&self, thread: Id) -> bool {
        let chat = Chat::Thread(thread);
        self.kept.asks.iter().any(|ask| ask.chat == chat)
    }

    fn asked(
        &mut self,
        now: Duration,
        chat: Chat,
        request: Id,
        wants: Wants,
        notice: &Notice,
        holds_turn: bool,
    ) {
        let title = match chat {
            Chat::Coordinator => String::new(),
            Chat::Thread(id) => match self.kept.threads.get(&id) {
                Some(thread) => thread.about.label(),
                None => return,
            },
        };
        if self.find_ask(chat, request).is_some() {
            return;
        }
        let waiting = self.kept.asks.iter().filter(|ask| ask.chat == chat).count();
        let all = self.kept.asks.len();
        let is_full = waiting >= MAX_ASKS
            || waiting >= ALWAYS_ASKS && all >= MAX_ASKS_IN_ALL
            || all >= MAX_ASKS_AT_ALL;
        let times = self.asked_at.entry(chat).or_default();
        times.retain(|then| now.saturating_sub(*then) < MINUTE);
        if is_full || times.len() >= ASKS_PER_MINUTE {
            if matches!(wants, Wants::Question(_)) {
                self.went_unshown(chat, request, holds_turn);
            }
            return;
        }
        times.push(now);
        let offers_always = wants.can_be_allowed_for_good();
        let (wants, is_whole) = wants.fitted();
        let mut ask = Ask {
            chat,
            request,
            title,
            wants,
            holds_turn,
            is_whole,
            offers_always,
            card: None,
            is_notified: false,
        };
        // The person hears of a question at once, whatever else waits.
        // The coordinator's own stands in its chat.
        if chat != Chat::Coordinator && self.away.is_some() && !self.kept.is_muted {
            ask.is_notified = true;
            self.step(Do::Notify {
                key: notification(&ask),
                title: single_line(&notice.title, 60),
                body: single_line(&notice.line, 200),
            });
        }
        self.kept.asks.push(ask);
        if self.kept.has_chat {
            self.show_ask(self.kept.asks.len() - 1);
        }
        // It tells nothing more until that is answered.
        if chat == Chat::Coordinator {
            self.digest(None);
        }
    }

    fn show_ask(&mut self, index: usize) {
        let id = self.id();
        let ask = &mut self.kept.asks[index];
        if let Some(card) = ask.as_card(id, None) {
            ask.card = Some(id);
            self.show(Shown::Card(card));
        }
    }

    /// The coordinator asked the person in its turn, and they answered: what it says to that is for them.
    fn was_answered(&mut self, chat: Chat, request: Id) {
        let ask = self.find_ask(chat, request).map(|at| &self.kept.asks[at]);
        if chat == Chat::Coordinator
            && ask.is_some_and(|ask| ask.holds_turn && ask.question().is_some())
        {
            self.is_unsaved |= std::mem::take(&mut self.kept.folds);
        }
    }

    fn answer(&mut self, index: usize, reply: Reply) {
        self.is_unsaved = true;
        self.was_answered(self.kept.asks[index].chat, self.kept.asks[index].request);
        let ask = self.kept.asks.remove(index);
        // Its agent goes on with the answer.
        if ask.chat == Chat::Coordinator {
            (self.coordinator.stands, self.is_by_itself) = (Stands::Busy, false);
        }
        let said = ask.said(&reply);
        self.step(Do::Answer {
            chat: ask.chat,
            request: ask.request,
            reply,
        });
        self.close(&ask, said);
    }

    /// Too many wait for this one to get a card.
    fn went_unshown(&mut self, chat: Chat, request: Id, holds_turn: bool) {
        let of_chat = || self.kept.unshown.iter().filter(|one| one.chat == chat);
        if of_chat().any(|one| one.request == request) {
            return;
        }
        if of_chat().count() < MAX_ASKS {
            self.kept.unshown.push(Unshown {
                chat,
                request,
                holds_turn,
            });
        } else {
            // One that nobody remembers would make a typed answer go to another question.
            if chat == Chat::Coordinator {
                self.coordinator.stands = Stands::Busy;
            }
            self.step(Do::Answer {
                chat,
                request,
                reply: Reply::Skip,
            });
        }
    }

    /// `which`: by chat, request and whether it goes with the turn.
    fn drop_asks(&mut self, which: impl Fn(Chat, Id, bool) -> bool, how: &Settled) {
        self.kept
            .unshown
            .retain(|one| !which(one.chat, one.request, one.holds_turn));
        let which = |ask: &mut Ask| which(ask.chat, ask.request, ask.holds_turn);
        let dropped: Vec<Ask> = self.kept.asks.extract_if(.., which).collect();
        for ask in dropped {
            self.close(&ask, ask.ended(how));
        }
    }

    /// Its card says how it ended, and nobody is called for it any more.
    fn close(&mut self, ask: &Ask, said: String) {
        if let Some(card) = ask.card.and_then(|id| ask.as_card(id, Some(said))) {
            self.step(Do::Show(Shown::Card(card)));
        }
        if ask.is_notified {
            self.step(Do::Unnotify(notification(ask)));
        }
    }

    // MARK: Threads

    fn thread_started(&mut self, id: Id, about: About) {
        if let Some(thread) = self.kept.threads.get_mut(&id) {
            thread.about = about;
            return;
        }
        if about.origin == note::Origin::Coordinator && self.is_by_itself {
            self.kept.started_alone.insert(id);
        }
        let kind = CardKind::ThreadStarted {
            thread: id,
            label: format!("t{}", about.number),
            agent: about.agent.clone(),
            title: about.title.clone(),
        };
        self.kept.threads.insert(id, Thread::new(about));
        self.show_kind(kind);
        self.news(id, News::Started);
    }

    /// A thread reported. `at`: the time for people, kept with it.
    pub fn report(
        &mut self,
        now: Duration,
        id: Id,
        text: &str,
        outlook: Outlook,
        at: i64,
    ) -> Reported {
        let text = single_line(text, REPORT_CHARACTERS);
        let (is_done, is_stuck) = (outlook == Outlook::Done, outlook == Outlook::Stuck);
        let Some(thread) = self.kept.threads.get_mut(&id) else {
            return Reported::NoThread;
        };
        if text.is_empty() {
            return Reported::Empty;
        }
        let ago = |then: Duration| now.saturating_sub(then);
        // (What it said before is news again when it is stuck now.)
        if let Some((then, last, was_stuck)) = &thread.last_report
            && *last == text
            && *was_stuck == is_stuck
            && ago(*then) < REPEAT
        {
            // The same words, and now it is done with it.
            self.is_unsaved |= is_done;
            thread.report.is_done |= is_done;
            if is_done {
                self.no_problem(id);
            }
            return Reported::Repeat;
        }
        let times = &mut thread.reported_at;
        times.retain(|then| ago(*then) < MINUTE);
        if times.len() >= REPORTS_PER_MINUTE {
            return Reported::TooMany;
        }
        times.push_back(now);
        thread.last_report = Some((now, text.clone(), is_stuck));
        thread.reported(is_done);
        let about = thread.about.clone();
        self.is_unsaved = true;
        self.kept.report += 1;
        let number = self.kept.report;
        let is_read = self.away.is_none()
            && (self.is_chat_on_screen || self.kept.threads[&id].runtime.is_on_screen);
        self.kept.reports.push_back(Report {
            number,
            thread: id,
            from: format!("{} \u{B7} {}", about.title, about.agent_name),
            text: text.clone(),
            at,
            is_read,
        });
        self.fit_reports();
        let (thread, from) = (Some(id), about.label());
        let shown = text.clone();
        self.show_kind(if is_stuck {
            CardKind::Ended {
                thread,
                from,
                text: shown,
                how: STUCK.into(),
            }
        } else {
            CardKind::Report {
                thread,
                from,
                text: shown,
            }
        });
        let what = if is_stuck { "is stuck" } else { "reported" };
        self.note(now, id, what, &text, is_stuck, Some(number));
        if is_stuck {
            self.news(id, News::Failed);
            self.call_for(id, what, &text);
        } else {
            self.news(id, News::Reported);
        }
        if is_done {
            self.no_problem(id);
        }
        self.pass(now);
        Reported::Taken
    }

    /// The oldest go, but never a thread's latest one.
    fn fit_reports(&mut self) {
        let reports = &mut self.kept.reports;
        let mut over = reports.len().saturating_sub(MAX_REPORTS);
        if over == 0 {
            return;
        }
        let latest: BTreeMap<Id, u64> = (reports.iter())
            .map(|report| (report.thread, report.number))
            .collect();
        reports.retain(|report| {
            let goes = over > 0 && latest.get(&report.thread) != Some(&report.number);
            over -= usize::from(goes);
            !goes
        });
    }

    /// The last ones, the newest last.
    pub fn reports(&self) -> impl DoubleEndedIterator<Item = &Report> {
        self.kept.reports.iter()
    }

    fn turn_ended(&mut self, now: Duration, id: Id, how: TurnEnd, is_quiet: bool) {
        let Some(thread) = self.kept.threads.get_mut(&id) else {
            return;
        };
        // Its program ended before, and that was told.
        if thread.turn != Turn::Running {
            return;
        }
        thread.turn = Turn::None;
        let is_quiet = is_quiet && !std::mem::take(&mut thread.turn_flags.took_over);
        let goes_on = how == TurnEnd::Finished && thread.tasks > 0;
        if goes_on {
            thread.hold(now);
        }
        if !goes_on {
            self.thread_is_done(now, id, how, Left::Nothing, is_quiet);
        }
    }

    fn begins_again(&mut self, id: Id) {
        if let Some(thread) = self.kept.threads.get_mut(&id) {
            thread.program_ended();
            let chat = Chat::Thread(id);
            // One that waits for the person still does.
            self.drop_asks(
                |of, _, holds_turn| of == chat && holds_turn,
                &Settled::ThreadEnded,
            );
        }
    }

    fn program_ended(&mut self, now: Duration, id: Id, failed: Option<String>) {
        let Some(thread) = self.kept.threads.get_mut(&id) else {
            return;
        };
        let chat = Chat::Thread(id);
        let (how, left) = match failed {
            Some(why) => {
                let had_work = thread.turn != Turn::None || thread.hold.is_some();
                thread.program_ended();
                thread.outcome.has_failed = true;
                (TurnEnd::Failed(why), had_work.then_some(Left::Nothing))
            }
            None => (TurnEnd::Finished, thread.rested()),
        };
        // What it doesn't wait for can still be answered.
        self.drop_asks(
            |of, _, holds_turn| of == chat && holds_turn,
            &Settled::ThreadEnded,
        );
        if let Some(left) = left {
            self.thread_is_done(now, id, how, left, false);
        }
    }

    /// A thread has nothing more to do by itself. When it didn't report, and nobody saw it, that gets a card and a note: nothing a
    /// thread does goes unseen.
    fn thread_is_done(&mut self, now: Duration, id: Id, how: TurnEnd, left: Left, is_quiet: bool) {
        // What its reviewer held back keeps no turn, and it goes on without: it can be done all the same.
        let holds = |ask: &Ask| ask.holds_turn || matches!(ask.wants, Wants::Question(_));
        let mut asks = self.kept.asks.iter();
        let is_asking = asks.any(|ask| ask.chat == Chat::Thread(id) && holds(ask));
        let is_away = self.away.is_some();
        let Some(thread) = self.kept.threads.get_mut(&id) else {
            return;
        };
        let ended_well = how == TurnEnd::Finished;
        thread.outcome.has_failed = matches!(how, TurnEnd::Failed(_));
        // What still runs may bring something up: it is resolved after that.
        let resolves = left != Left::Running
            && std::mem::take(&mut thread.report.is_done)
            && ended_well
            && !is_asking;
        // The person's own housekeeping, or their Stop: they know. A report said it already. Or they sit in front of it. Whoever put it
        // away and stopped it is done with it.
        let is_known = is_quiet && ended_well
            || thread.outcome.is_resolved && left == Left::ByPerson
            || how == TurnEnd::Stopped
            || thread.report.has_reported && !thread.outcome.has_failed
            || thread.runtime.is_on_screen && thread.turn_flags.is_for_person && !is_away;
        let words = if left == Left::Running {
            thread.words.clone()
        } else {
            thread.words.take()
        };
        if resolves {
            self.step(Do::Resolve(id));
        }
        if !is_known {
            self.tell_the_end(now, id, how, left, words);
        }
        self.digest(None);
    }

    fn tell_the_end(
        &mut self,
        now: Duration,
        id: Id,
        how: TurnEnd,
        left: Left,
        words: Option<String>,
    ) {
        let thread = &self.kept.threads[&id];
        let from = thread.about.label();
        let (report, silence) = if thread.report.is_after_report {
            ("after its report", "(It said nothing after its report.)")
        } else {
            (
                "without a report",
                "(It said nothing at the end of its turn.)",
            )
        };
        let nothing = |text: &str| words.clone().unwrap_or_else(|| text.to_owned());
        let (how, what, text, news) = match how {
            TurnEnd::Failed(why) => ("Failed", "failed".into(), why, Some(News::Failed)),
            TurnEnd::PlanDeclined => (
                "Plan declined",
                "showed its plan and the person declined it; it waits for the person".to_owned(),
                nothing("(It waits for the person to say what to change.)"),
                // It was the person who said no.
                None,
            ),
            TurnEnd::Held => (
                "Waits for you",
                "didn't begin with its message: that waits in its chat for the person to send it, because the thread may do more by now than who wrote it"
                    .to_owned(),
                "(Its message waits in its chat until the person sends it.)".to_owned(),
                Some(News::Ended),
            ),
            TurnEnd::Finished | TurnEnd::Stopped => (
                "Finished",
                match left {
                    Left::Nothing => format!("finished its turn {report}"),
                    Left::Running => {
                        format!(
                            "ended its turn {report}; a command it started still runs in the background"
                        )
                    }
                    Left::Stopped => format!(
                        "ended its turn {report}; a command it started in the background was stopped before it ended"
                    ),
                    Left::ByPerson => format!(
                        "ended its turn {report}; the person stopped what it still did in the background"
                    ),
                },
                nothing(silence),
                Some(News::Ended),
            ),
        };
        let text = single_line(&text, WORDS);
        self.show_kind(CardKind::Ended {
            thread: Some(id),
            from,
            text: text.clone(),
            how: how.into(),
        });
        let has_failed = news == Some(News::Failed);
        self.note(now, id, &what, &text, has_failed, None);
        if let Some(news) = news {
            self.news(id, news);
        }
        if has_failed {
            self.call_for(id, &what, &text);
        }
    }

    /// The coordinator needn't do anything about a failure it hasn't heard of yet.
    fn goes_on(&mut self, id: Id) {
        let Some(thread) = self.kept.threads.get_mut(&id) else {
            return;
        };
        let has_failed = std::mem::take(&mut thread.outcome.has_failed);
        // (Also of one that was stuck.)
        self.no_problem(id);
        self.is_unsaved |= self.kept.called.remove(&id);
        if !has_failed {
            return;
        }
        self.is_unsaved = true;
        let is_it = |note: &Note| {
            note.thread == id && note.is_urgent && note.report.is_none() && note.artifact.is_none()
        };
        if let Some(at) = self.kept.notes.iter().rposition(is_it) {
            self.kept.notes.remove(at);
        }
        if let Some(away) = &mut self.away
            && let Some(at) = (away.news.iter()).rposition(|one| *one == (id, News::Failed))
        {
            away.forget(at);
        }
    }

    fn deleted(&mut self, id: Id) {
        let chat = Chat::Thread(id);
        self.kept.threads.remove(&id);
        self.asked_at.remove(&chat);
        self.kept.unshown.retain(|one| one.chat != chat);
        self.kept.left_out.remove(&id);
        self.forwards.forget(id);
        self.no_problem(id);
        self.kept.called.remove(&id);
        let asks: Vec<Ask> = self
            .kept
            .asks
            .extract_if(.., |ask| ask.chat == chat)
            .collect();
        for ask in asks.iter().filter(|ask| ask.is_notified) {
            self.step(Do::Unnotify(notification(ask)));
        }
        self.kept.notes.retain(|note| note.thread != id);
        self.kept.reports.retain(|report| report.thread != id);
        let cards = std::mem::take(&mut self.kept.cards);
        self.kept.cards = cards
            .into_iter()
            .filter_map(|card| card.without(id))
            .collect();
        // Nor does a card about it come into the chat from now on. (A message that is about to go may still name it.)
        self.kept.steps.retain_mut(|step| match &mut step.what {
            Do::Show(card) => match card.clone().without(id) {
                Some(left) => {
                    *card = left;
                    true
                }
                None => false,
            },
            Do::Answer { chat: to, .. } => *to != chat,
            Do::Resolve(thread) => *thread != id,
            _ => true,
        });
        if let Some(away) = &mut self.away {
            while let Some(at) = away.news.iter().position(|(thread, _)| *thread == id) {
                away.forget(at);
            }
        }
    }

    /// A thread's artifact: a card, and a line in the next note about the thread, which it doesn't bring about by itself. Several
    /// changes in a row are one card, and one line.
    fn artifact(&mut self, now: Duration, id: Id, card: ArtifactCard) {
        let Some(thread) = self.kept.threads.get(&id) else {
            return;
        };
        if !matches!(card.state.as_str(), "saved" | "updated") {
            return;
        }
        let by = format!("t{}", thread.about.number);
        let card = ArtifactCard {
            handle: single_line(&card.handle, 20),
            title: single_line(&card.title, 120),
            kind: card.kind.map(|kind| single_line(&kind, 40)),
            by: by.clone(),
            note: single_line(&card.note, 300),
            is_from_thread: true,
            ..card
        };
        let was_new = |note: &Note| {
            let made = note.artifact.as_ref();
            (note.thread == id && made.is_some_and(|made| made.handle == card.handle))
                .then(|| made.is_some_and(|made| made.is_new))
        };
        let earlier = self
            .kept
            .notes
            .iter()
            .position(|note| was_new(note).is_some());
        let earlier = earlier.and_then(|at| self.kept.notes.remove(at));
        let is_new = card.state == "saved" || earlier.as_ref().and_then(was_new) == Some(true);
        self.kept.notes.push_back(Note {
            thread: id,
            line: note::artifact_line(&by, &card, is_new),
            is_urgent: false,
            is_problem: false,
            report: None,
            artifact: Some(Made {
                handle: card.handle.clone(),
                is_new,
            }),
            at: Some(now),
        });
        self.fit_notes();

        let same = self.last_artifact.take().filter(|(_, last)| {
            last.artifact == card.artifact && last.state == "updated" && card.state == "updated"
        });
        let kind = CardKind::Artifact {
            artifact: card.clone(),
        };
        let shown = match same {
            Some((shown, _)) => {
                self.show(Shown::Card(Card { id: shown, kind }));
                shown
            }
            None => self.show_kind(kind),
        };
        self.last_artifact = Some((shown, card));
        self.news(id, News::Artifact);
    }

    // MARK: Forwarding

    /// Whether the person's latest message to the coordinator may go to `thread` as it is (`None`: to one that is about to start).
    /// `Err`: why not, in words for the coordinator.
    pub fn may_forward(&self, thread: Option<Id>) -> Result<(), NotForwarded> {
        self.forwards.check(thread)
    }

    /// It went to `thread`. Returns the threads that have it ("also in t5, t6").
    pub fn forwarded(&mut self, thread: Id) -> &[Id] {
        self.forwards.went_to(thread);
        self.forwards.has_it()
    }

    /// The threads that have the person's latest message.
    pub fn forwarded_to(&self) -> &[Id] {
        self.forwards.has_it()
    }

    /// It didn't arrive there after all.
    pub fn not_forwarded(&mut self, thread: Id) {
        self.forwards.did_not_go_to(thread);
    }

    // MARK: Notes for the coordinator's agent

    fn note(
        &mut self,
        now: Duration,
        id: Id,
        what: &str,
        outcome: &str,
        is_problem: bool,
        report: Option<u64>,
    ) {
        let waits = self.is_asking(id);
        let about = &self.kept.threads[&id].about;
        let line = note::line(
            &format!("t{} \u{B7} {}", about.number, quoted(&about.title)),
            &about.agent_name,
            what,
            waits,
            outcome,
            about.origin,
        );
        self.kept.notes.push_back(Note {
            thread: id,
            line,
            is_urgent: waits || is_problem,
            is_problem,
            report,
            artifact: None,
            at: Some(now),
        });
        self.kept.heard_of.insert(id);
        self.fit_notes();
    }

    /// What goes first when there are too many: lines about artifacts (their cards are there, and nothing waits for them), then those of
    /// hidden threads, then what is
    /// older than another note about the same thread, so that no thread takes the others' places. The oldest of those. When a thread
    /// has more than [`MAX_NOTES_OF_ONE`], one of its own goes.
    fn fit_notes(&mut self) {
        loop {
            let count = self.kept.notes.len() + usize::from(self.leaves_out());
            let has_artifact = || self.kept.notes.iter().any(|note| note.artifact.is_some());
            let has_room = count <= MAX_NOTES || count <= MAX_REPORT_NOTES && !has_artifact();
            let talks_most = self.talks_too_much();
            if has_room && talks_most.is_none() {
                return;
            }
            let notes = &self.kept.notes;
            let place = |(at, note): &(usize, &Note)| {
                let mut later = notes.iter().skip(at + 1);
                let is_newest =
                    !later.any(|one| one.thread == note.thread && one.artifact.is_none());
                (
                    note.artifact.is_none(),
                    !self.is_hidden(note.thread),
                    is_newest,
                    note.is_urgent,
                )
            };
            // The first of those that are alike.
            let may_go = |(_, note): &(usize, &Note)| {
                talks_most.is_none_or(|it| note.thread == it && note.artifact.is_none())
            };
            let least = notes.iter().enumerate().filter(may_go).min_by_key(place);
            let least = least.map_or(0, |(at, _)| at);
            let gone = self.kept.notes.remove(least);
            if let Some(gone) = gone.filter(|gone| gone.artifact.is_none()) {
                self.kept.left_out.insert(gone.thread);
                self.waits_since(&gone);
            }
        }
    }

    fn talks_too_much(&self) -> Option<Id> {
        let mut count = BTreeMap::new();
        let notes = self.kept.notes.iter();
        let mut notes = notes.filter(|note| note.artifact.is_none());
        let too_many = notes.find(|note| {
            let its = count.entry(note.thread).or_insert(0);
            *its += 1;
            *its > MAX_NOTES_OF_ONE
        })?;
        Some(too_many.thread)
    }

    /// The others waited as long as the one that was left out: else notes could put off the message for as long as they come.
    fn waits_since(&mut self, gone: &Note) {
        if self.is_hidden(gone.thread) {
            return;
        }
        let Kept { notes, threads, .. } = &mut *self.kept;
        let is_hidden = |note: &Note| {
            threads
                .get(&note.thread)
                .is_some_and(|it| it.outcome.is_hidden)
        };
        let others = notes.iter_mut();
        let others = others.filter(|note| note.artifact.is_none() && !is_hidden(note));
        // One about the same thread, if there is one.
        if let Some(next) = others.min_by_key(|note| note.thread != gone.thread) {
            next.at = next.at.min(gone.at);
        }
    }

    /// Whether the next message has to say that something was left out.
    fn leaves_out(&self) -> bool {
        self.kept
            .left_out
            .iter()
            .any(|thread| !self.is_hidden(*thread))
    }

    fn is_hidden(&self, thread: Id) -> bool {
        self.kept
            .threads
            .get(&thread)
            .is_some_and(|thread| thread.outcome.is_hidden)
    }

    /// When the coordinator is told something, or what it wrote unfolds. `None`: something has to happen first, or there is nothing.
    fn tells_at(&self) -> Option<Duration> {
        let is_open = self.takes_a_note();
        is_open.then(|| self.notes_due().or_else(|| self.owed_due()))?
    }

    fn takes_a_note(&self) -> bool {
        self.kept.has_chat
            && self.coordinator.stands == Stands::Free
            && self.kept.telling.is_none()
            && !self.has_asked()
    }

    /// The coordinator waits for the person's answer. (While no turn of its runs, only a subagent waits for what goes with one.)
    fn has_asked(&self) -> bool {
        let is_free = self.coordinator.stands == Stands::Free;
        let mut asks = self.kept.asks.iter();
        asks.any(|ask| ask.chat == Chat::Coordinator && !(is_free && ask.holds_turn))
    }

    /// When the notes that wait go to a coordinator that takes them.
    fn notes_due(&self) -> Option<Duration> {
        if self.kept.said_they_wait && !self.may_go_on() {
            return None;
        }
        // Artifacts alone are no reason for a turn.
        let notes = || {
            let notes = self.kept.notes.iter();
            notes.filter(|note| note.artifact.is_none() && !self.is_hidden(note.thread))
        };
        // Something was left out: that is said even when nothing else is left to say.
        let left_out = self.leaves_out().then_some(None);
        let first = notes().map(|note| note.at).min().or(left_out)?;
        // From before a restart: it waited long enough.
        let Some(first) = first else {
            return Some(Duration::ZERO);
        };
        let urgent = notes().filter(|note| note.is_urgent);
        let urgent = urgent.filter_map(|note| note.at);
        if let (Some(first), Some(newest)) = (urgent.clone().min(), urgent.max()) {
            return Some((newest + QUIET).min(first + MAX_WAIT_FOR_ITS_OWN));
        }
        // The oldest of each thread's.
        let mut own = BTreeMap::new();
        for note in notes() {
            if let Some(at) = note.at {
                let oldest = own.entry(note.thread).or_insert(at);
                *oldest = at.min(*oldest);
            }
        }
        let threads = self.kept.threads.iter();
        let waits = threads.filter_map(|(id, thread)| {
            if !thread.is_at_work() || thread.outcome.is_hidden {
                return None;
            }
            // A report comes in the middle of a turn: what is said at its end may go with it.
            if let Some(own) = own.get(id) {
                return Some(*own + MAX_WAIT_FOR_ITS_OWN);
            }
            (!self.is_asking(*id)).then_some(first + MAX_WAIT_FOR_OTHERS)
        });
        Some(waits.fold(first + GATHERS, Duration::max))
    }

    /// Whether one more message may go before the person writes.
    fn may_go_on(&self) -> bool {
        let Kept {
            heard_of,
            started_alone,
            ..
        } = &*self.kept;
        let most = allowance(MAX_WITHOUT_PERSON as usize, heard_of, started_alone);
        (self.kept.told as usize) < most || self.goes_with_the_last().is_some()
    }

    /// The threads that the waiting notes are about, when all of them were at work beside the newest message that was counted.
    fn goes_with_the_last(&self) -> Option<BTreeSet<Id>> {
        let round = self.round.as_ref()?;
        let about = self.waiting_threads();
        (!about.is_empty() && about.is_subset(&round.still_at_work)).then_some(about)
    }

    fn waiting_threads(&self) -> BTreeSet<Id> {
        let notes = self.kept.notes.iter();
        let notes = notes.filter(|note| note.artifact.is_none() && !self.is_hidden(note.thread));
        notes.map(|note| note.thread).collect()
    }

    /// When the person hears what is owed, with no note to bring it about.
    fn owed_due(&self) -> Option<Duration> {
        let owed = self.kept.owed.as_ref()?;
        // Those that wait here wait for the person's word, and may say otherwise.
        let has_notes = !self.waiting_threads().is_empty() || self.leaves_out();
        let settled = self.coordinator.changed_at + SETTLES;
        if self.unfinished().next().is_none() {
            return (!has_notes || self.kept.folded.is_some()).then_some(settled);
        }
        (self.away.is_none() && !has_notes).then(|| settled.max(owed.since + TELLS_AFTER))
    }

    /// The threads at work, also those that wait for the person's answer in the middle of it.
    fn unfinished(&self) -> impl Iterator<Item = (&Id, &Thread)> {
        let threads = self.kept.threads.iter();
        threads.filter(|(_, thread)| thread.is_at_work() && !thread.outcome.is_hidden)
    }

    /// The last thread ended without a note (the person stopped it, or was in it), or the others take long.
    fn tell_what_is_owed(&mut self, now: Duration) {
        // All ended: what the coordinator wrote last stands there then, and it needs no turn for that.
        if self.unfinished().next().is_none()
            && let Some(words) = self.unfold()
        {
            self.kept.owed = None;
            return self.digest(Some(words));
        }
        self.counted = Some(Counted {
            told: self.kept.told,
            round: self.round.clone(),
            went_along: self.kept.went_along.clone(),
        });
        // Also past the last one that may go: it comes at most once after a note that counted.
        self.kept.told += 1;
        self.tell(now);
    }

    /// `None`: it wrote nothing, or something was said in the open since. Then that would stand too far up to be seen.
    fn unfold(&mut self) -> Option<String> {
        let words = self.kept.folded.take()?;
        self.kept.folds = false;
        self.step(Do::Unfold);
        Some(words)
    }

    /// Something else than a note from here came to the coordinator.
    fn answers_in_the_open(&mut self) {
        self.is_unsaved |= std::mem::take(&mut self.kept.folds);
        self.is_unsaved |= std::mem::take(&mut self.kept.was_told_badly);
        self.coordinator.is_ours = false;
        self.coordinator.said = None;
    }

    /// What was owed and folded went with the chat. A message for it that waits goes to the new one, which wrote nothing before.
    fn coordinator_deleted(&mut self) {
        self.answers_in_the_open();
        self.is_unsaved = true;
        self.kept.owed = None;
        self.kept.folded = None;
        self.kept.is_told_now = false;
        let steps = &mut self.kept.steps;
        steps.retain(|step| !matches!(step.what, Do::Unfold | Do::Tell { .. }));
        if self.untell() && self.coordinator.stands == Stands::Called {
            self.coordinator.stands = Stands::Free;
        }
    }

    /// Whether the turn that is over was the one to tell the person what is owed. Then nothing is any more.
    fn is_told(&mut self) -> bool {
        let is_told = std::mem::take(&mut self.kept.is_told_now) && self.kept.owed.take().is_some();
        self.is_unsaved |= is_told;
        is_told
    }

    fn coordinator_said(&mut self, words: &str) {
        let words = single_line(&without_marks(words), TOLD_CHARACTERS);
        if words.is_empty() {
            return;
        }
        if self.kept.folds {
            self.kept.folded = Some(words);
            self.is_unsaved = true;
            return;
        }
        self.is_unsaved |= self.kept.folded.take().is_some();
        if self.coordinator.is_ours {
            self.coordinator.said = Some(words);
        }
    }

    /// Its turn ended well.
    fn coordinator_ended(&mut self) {
        let mut told = self.coordinator.said.take();
        if self.is_told() {
            // It wrote nothing now.
            told = told.or_else(|| self.unfold());
        }
        self.digest(told);
    }

    /// Whether the coordinator still has something to say about its threads, or says it now.
    fn will_tell(&self) -> bool {
        self.kept.has_chat
            && !self.has_asked()
            && match self.coordinator.stands {
                Stands::Rests => false,
                Stands::Called | Stands::Busy => true,
                Stands::Free => {
                    self.kept.telling.is_some()
                        || self.notes_due().or_else(|| self.owed_due()).is_some()
                }
            }
    }

    /// One more message goes: it counts, unless it only says what else came of the work that the one before was about.
    fn count(&mut self, now: Duration) {
        self.counted = Some(Counted {
            told: self.kept.told,
            round: self.round.clone(),
            went_along: self.kept.went_along.clone(),
        });
        if let Some(about) = self.goes_with_the_last() {
            // Each only once: what it says next may be about what the coordinator told it.
            if let Some(round) = &mut self.round {
                round.still_at_work.retain(|thread| !about.contains(thread));
            }
            for thread in about {
                *self.kept.went_along.entry(thread).or_default() += 1;
            }
            return;
        }
        let about = self.waiting_threads();
        let threads = self.kept.threads.iter();
        let is_new = |id| (self.kept.went_along.get(id)).is_none_or(|times| *times < MAX_ALONG);
        let at_work = threads.filter(|(id, thread)| {
            thread.is_at_work()
                && !thread.outcome.is_hidden
                && !about.contains(id)
                && !self.is_asking(**id)
                && is_new(id)
        });
        self.round = Some(Round {
            since: now,
            still_at_work: at_work.map(|(id, _)| *id).collect(),
        });
        self.kept.told += 1;
    }

    fn tell(&mut self, now: Duration) {
        let is_due = self.away.is_none()
            && (self.kept.owed.as_ref())
                .is_some_and(|owed| now.saturating_sub(owed.since) >= TELLS_AFTER);
        let spoke = self.waiting_threads();
        let others = self.unfinished().filter(|(id, _)| !spoke.contains(id));
        let mut others: Vec<_> = others
            .map(|(id, thread)| (thread.about.number, self.is_asking(*id)))
            .collect();
        others.sort_unstable();
        let numbers = |is_asking: bool| {
            let those = others.iter().filter(move |(_, asks)| *asks == is_asking);
            those.map(|(number, _)| *number).collect()
        };
        let mut things = Things {
            at_work: numbers(false),
            waiting: numbers(true),
            is_owed: self.kept.owed.is_some(),
            is_due,
            ..Things::default()
        };
        let notes = std::mem::take(&mut self.kept.notes);
        let (held, going): (Vec<_>, Vec<_>) = notes
            .into_iter()
            .partition(|note| self.is_hidden(note.thread));
        self.kept.notes = held.into();
        let left_out = std::mem::take(&mut self.kept.left_out);
        let (held, left_out): (BTreeSet<_>, BTreeSet<_>) = left_out
            .into_iter()
            .partition(|thread| self.is_hidden(*thread));
        self.kept.left_out = held;
        things.is_urgent = going.iter().any(|note| note.is_urgent);
        things.is_problem = going.iter().any(|note| note.is_problem);
        let stands = things.stand();
        let lines: Vec<&str> = going.iter().map(|note| note.line.as_str()).collect();
        let text = note::message(&lines, !left_out.is_empty(), &stands.words, (self.chance)());
        self.something_came();
        self.kept.telling = Some(Telling {
            notes: going,
            left_out,
            folds: stands.folds,
            is_all: stands.is_all,
        });
        self.coordinator.stands = Stands::Called;
        self.step(Do::Tell {
            text,
            folds: stands.folds,
        });
    }

    // MARK: News for a person who is away

    fn news(&mut self, thread: Id, what: News) {
        if let Some(away) = &mut self.away {
            away.count += 1;
            away.news.push_back((thread, what));
            keep_newest(&mut away.news, MAX_NEWS);
        }
    }

    /// A thread failed or is stuck: a person who is away hears that at once, and once for each thread.
    fn call_for(&mut self, id: Id, what: &str, why: &str) {
        if self.away.is_none() || self.kept.is_muted || !self.kept.called.insert(id) {
            return;
        }
        self.kept.problems.insert(id);
        let label = self.kept.threads[&id].about.label();
        self.step(Do::Notify {
            key: problem(id),
            title: with_name(&label, what),
            body: single_line(why, 100),
        });
    }

    fn no_problem(&mut self, id: Id) {
        if self.kept.problems.remove(&id) {
            self.step(Do::Unnotify(problem(id)));
        }
    }

    /// One notification, once none of the threads works any more: with the start of what the coordinator tells the person (`told`), and
    /// from a coordinator that won't, how much happened.
    fn digest(&mut self, told: Option<String>) {
        if self.will_tell() {
            return;
        }
        let Some(away) = &mut self.away else {
            return;
        };
        let count = away.count;
        if self.kept.is_muted
            || count == 0
            || told.is_none() && count == away.said
            || self.kept.threads.values().any(Thread::is_at_work)
        {
            return;
        }
        away.said = count;
        self.kept.has_digest = true;
        let s = if count == 1 { "" } else { "s" };
        self.step(Do::Notify {
            key: DIGEST.into(),
            title: single_line(&self.kept.name, 60),
            body: told.unwrap_or_else(|| {
                format!("{count} update{s} from its threads while you were away.")
            }),
        });
    }

    // MARK: Steps

    fn step(&mut self, what: Do) {
        self.is_unsaved = true;
        self.kept.number += 1;
        let number = self.kept.number;
        self.kept.steps.push_back(Step { number, what });
    }

    fn id(&mut self) -> Id {
        uuid::Builder::from_random_bytes((self.chance)())
            .into_uuid()
            .into()
    }

    fn show_kind(&mut self, kind: CardKind) -> Id {
        let id = self.id();
        self.show(Shown::Card(Card { id, kind }));
        id
    }

    /// Into the chat, or kept until there is one.
    fn show(&mut self, card: Shown) {
        self.last_artifact = None;
        if self.kept.has_chat {
            return self.step(Do::Show(card));
        }
        self.is_unsaved = true;
        match self
            .kept
            .cards
            .iter_mut()
            .find(|kept| kept.id() == card.id())
        {
            Some(kept) => *kept = card,
            None => self.kept.cards.push_back(card),
        }
        keep_newest(&mut self.kept.cards, MAX_CARDS);
    }
}

/// The title of a notification: of a long name the end goes, not what is said of it.
fn with_name(name: &str, what: &str) -> String {
    let room = 59_usize.saturating_sub(what.chars().count());
    format!("{} {what}", single_line(name, room))
}

/// The key of the notification that a thread failed or is stuck.
fn problem(thread: Id) -> String {
    format!("stuck.{thread}")
}

/// The key of the notification about a thread's question.
fn notification(ask: &Ask) -> String {
    match ask.chat {
        Chat::Coordinator => String::new(),
        Chat::Thread(thread) => format!("question.{thread}.{}", ask.request),
    }
}

fn keep_newest<T>(list: &mut VecDeque<T>, most: usize) {
    while list.len() > most {
        list.pop_front();
    }
}

fn is_within(text: &str, characters: usize) -> bool {
    text.len() <= characters
        || text.len() <= characters.saturating_mul(12)
            && text.graphemes(true).nth(characters).is_none()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Origin;
    use aere_wire::Question;

    /// All that [`Inbox::undo`] puts back.
    fn seen(inbox: &Inbox) -> String {
        let kept = serde_json::to_string(&*inbox.kept).unwrap();
        let last = inbox.last_artifact.as_ref().map(|(id, _)| id);
        let rest = (
            (
                inbox.is_unsaved,
                &inbox.coordinator,
                inbox.is_chat_on_screen,
            ),
            (&inbox.away, inbox.away_line, last),
            (&inbox.forwards, &inbox.asked_at),
            (inbox.is_by_itself, &inbox.round, &inbox.counted),
        );
        format!("{kept} {rest:?}")
    }

    #[test]
    fn undo_puts_everything_back() {
        let (thread, now) = (Id::new(), Duration::from_secs(1_000));
        let plan = Id::new();
        let artifact = |version| Event::Artifact {
            thread,
            card: ArtifactCard {
                state: "updated".into(),
                artifact: Some(plan),
                handle: "a1".into(),
                title: "Plan".into(),
                kind: None,
                version,
                by: "t1".into(),
                is_from_thread: true,
                note: String::new(),
                is_storage_full: false,
            },
        };
        let mut last = 0_u8;
        let chance = move || {
            last += 1;
            [last; 16]
        };
        let mut inbox = Inbox::new("Shop", 0, Box::new(chance));
        let about = About {
            number: 1,
            title: "Plan".into(),
            agent: "claude".into(),
            agent_name: "Claude Code".into(),
            origin: Origin::Coordinator,
        };
        inbox.hear(now, Event::ThreadStarted { thread, about });
        for (nth, event) in [
            Event::PersonWrote(Chat::Coordinator),
            Event::CoordinatorFree,
            Event::OnScreen {
                chat: Chat::Coordinator,
                is: true,
            },
            Event::PersonWrote(Chat::Thread(thread)),
            artifact(1),
            Event::ThreadWrote,
            Event::Left,
            artifact(2),
            Event::Asked {
                chat: Chat::Thread(thread),
                request: Id::new(),
                wants: Wants::Question(Question::new("Which?", vec![])),
                notice: Notice {
                    title: "Codex has a question".into(),
                    line: "Which?".into(),
                },
                holds_turn: true,
            },
            Event::CameBack,
            Event::CoordinatorBusy,
            Event::CoordinatorRests { is_stopped: false },
        ]
        .into_iter()
        .enumerate()
        {
            let (was, before) = (seen(&inbox), inbox.before());
            // Long enough for an absence to be one.
            let now = now + Duration::from_secs(4_000) * nth as u32;
            inbox.hear(now, event);
            assert_ne!(seen(&inbox), was, "{nth}");
            let after = inbox.before();
            inbox.undo(before);
            assert_eq!(seen(&inbox), was, "{nth}");
            inbox.undo(after);
        }
    }
}
