use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use std::ops::{Deref, DerefMut};
use std::sync::Arc;
use std::time::Duration;

use aere_wire::{ArtifactCard, Card, CardKind, Id, MAX_MESSAGE_CHARACTERS};
use serde::{Deserialize, Serialize, Serializer};
use unicode_segmentation::UnicodeSegmentation;

use crate::ask::Ask;
use crate::forward::Forwards;
use crate::note::{self, MAX_NOTES, MAX_NOTES_OF_ONE, MAX_REPORT_NOTES, Made, Note};
use crate::talk::allowance;
use crate::text::{quoted, single_line};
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

    /// The coordinator's agent got these reports ([`Report::number`]) by itself, with one of its tools: it needs no note about them.
    CoordinatorRead(Vec<u64>),
    /// The coordinator can't take a message now: it has a turn, or messages wait for it, or it failed.
    CoordinatorBusy,
    /// Its turn is over, nothing waits. Its program needn't run: a message wakes it. Said after everything that went to it, whatever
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
        /// It goes with the turn. Not so what was asked with `ask_person`, or what the agent doesn't wait for.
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
    /// Send the coordinator a message from [`crate::Source::ThreadUpdates`].
    Tell(String),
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
            Self::Tell(text) => write!(f, "Tell, {} bytes", text.len()),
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
    /// The notes of a message that is among the steps, and what it says was left out.
    telling: Option<(Vec<Note>, BTreeSet<Id>)>,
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
    is_free: bool,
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
    is_free: bool,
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
            is_free: kept.telling.is_none(),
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
        if !kept
            .steps
            .iter()
            .any(|step| matches!(step.what, Do::Tell(_)))
        {
            kept.telling = None;
        }
        let mut inbox = Self::with(kept, chance);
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
            is_free: self.is_free,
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
            is_free,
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
        self.is_free = is_free;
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
            && matches!(step.what, Do::Tell(_))
        {
            self.kept.telling = None;
            self.counted = None;
            self.is_free = false;
        }
        self.pass(now);
    }

    /// The step can't be done: the chat takes no message. Notes wait for [`Event::CoordinatorFree`].
    pub fn refused(&mut self, now: Duration, number: u64) {
        if let Some(step) = self.take_step(number) {
            self.is_unsaved = true;
            if matches!(step.what, Do::Tell(_))
                && let Some((notes, left_out)) = self.kept.telling.take()
            {
                for note in notes.into_iter().rev() {
                    if self.kept.threads.contains_key(&note.thread) {
                        self.kept.notes.push_front(note);
                    }
                }
                let kept = &mut *self.kept;
                let left_out = left_out.into_iter();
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
                self.is_free = false;
                self.fit_notes();
            }
        }
        self.pass(now);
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
                | Event::CoordinatorBusy
                | Event::Said { .. }
                | Event::Alive { .. }
                | Event::Background { .. }
                | Event::Phrase { .. }
        );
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
            Event::PersonWrote(chat) => self.person_wrote(chat),
            Event::ThreadWrote => self.something_came(),
            Event::OtherProjectWrote => {
                self.start_counting();
                self.something_came();
                self.is_by_itself = false;
            }
            Event::CoordinatorRead(reports) => {
                let is_news = |note: &Note| note.report.is_none_or(|one| !reports.contains(&one));
                self.kept.notes.retain(is_news);
                if let Some((notes, _)) = &mut self.kept.telling {
                    notes.retain(is_news);
                }
            }
            Event::CoordinatorBusy => {
                self.is_free = false;
                self.last_artifact = None;
            }
            Event::CoordinatorFree => {
                self.is_free = true;
                self.drop_asks(
                    |chat, _, holds_turn| chat == Chat::Coordinator && holds_turn,
                    &Settled::TurnEnded,
                );
            }
            Event::ThreadStarted { thread, about } => self.thread_started(thread, about.fitted()),
            Event::Asked {
                chat,
                request,
                wants,
                holds_turn,
            } => self.asked(now, chat, request, wants, holds_turn),
            Event::Settled { chat, request, how } => {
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
                thread.background(now, thread.tasks, thread.is_in_own_turn);
            }
            Event::TurnStarted { for_person, .. } => thread.turn_started(for_person),
            Event::Said { words, .. } => return thread.said(now, &words),
            Event::Alive { in_step, .. } => thread.sign(now, in_step),
            Event::Background { tasks, in_turn, .. } => {
                return thread.background(now, tasks, in_turn);
            }
            Event::Resolved { is, .. } => {
                thread.is_resolved = is;
                thread.has_failed &= !is;
            }
            Event::Hidden { is, .. } => thread.is_hidden = is,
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
            self.thread_is_done(now, thread, TurnEnd::Finished, left, false);
            if let Some(thread) = self.kept.threads.get_mut(&thread) {
                thread.goes_on();
            }
        }
        if self.tells_at().is_some_and(|at| at <= now) {
            if self.may_go_on() {
                self.tell(now);
            } else {
                self.kept.said_they_wait = true;
                let id = self.id();
                let text = THEY_WAIT.to_owned();
                self.step(Do::Say { id, text });
            }
        }
    }

    // MARK: The person

    fn on_screen(&mut self, chat: Chat, is: bool) {
        match chat {
            Chat::Coordinator => self.is_chat_on_screen = is,
            Chat::Thread(id) => {
                if let Some(thread) = self.kept.threads.get_mut(&id) {
                    thread.is_on_screen = is;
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

    fn person_wrote(&mut self, chat: Chat) {
        self.is_unsaved = true;
        self.start_counting();
        match chat {
            Chat::Thread(thread) => self.forwards.wrote_to(thread),
            Chat::Coordinator => {
                self.forwards.wrote_to_coordinator();
                // What the person wrote goes first.
                self.is_free = false;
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
            self.person_wrote(at);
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
                .is_some_and(|thread| !thread.is_hidden)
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
                !thread.is_hidden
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

    fn asked(&mut self, now: Duration, chat: Chat, request: Id, wants: Wants, holds_turn: bool) {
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
                title: single_line(&format!("{} needs you", ask.title), 60),
                body: ask.wants.in_a_line(),
            });
        }
        self.kept.asks.push(ask);
        if self.kept.has_chat {
            self.show_ask(self.kept.asks.len() - 1);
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

    fn answer(&mut self, index: usize, reply: Reply) {
        self.is_unsaved = true;
        let ask = self.kept.asks.remove(index);
        // Its agent goes on with the answer.
        if ask.chat == Chat::Coordinator {
            (self.is_free, self.is_by_itself) = (false, false);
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
            self.is_free &= chat != Chat::Coordinator;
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

    /// A thread reported. `at`: the time for people, kept with it. `is_done`: nothing is left for it to do.
    pub fn report(
        &mut self,
        now: Duration,
        id: Id,
        text: &str,
        is_done: bool,
        at: i64,
    ) -> Reported {
        let text = single_line(text, REPORT_CHARACTERS);
        let Some(thread) = self.kept.threads.get_mut(&id) else {
            return Reported::NoThread;
        };
        if text.is_empty() {
            return Reported::Empty;
        }
        let ago = |then: Duration| now.saturating_sub(then);
        if let Some((then, last)) = &thread.last_report
            && *last == text
            && ago(*then) < REPEAT
        {
            // The same words, and now it is done with it.
            self.is_unsaved |= is_done;
            thread.is_done |= is_done;
            return Reported::Repeat;
        }
        let times = &mut thread.reported_at;
        times.retain(|then| ago(*then) < MINUTE);
        if times.len() >= REPORTS_PER_MINUTE {
            return Reported::TooMany;
        }
        times.push_back(now);
        thread.last_report = Some((now, text.clone()));
        thread.reported(is_done);
        let about = thread.about.clone();
        self.is_unsaved = true;
        self.kept.report += 1;
        let number = self.kept.report;
        let is_read =
            self.away.is_none() && (self.is_chat_on_screen || self.kept.threads[&id].is_on_screen);
        self.kept.reports.push_back(Report {
            number,
            thread: id,
            from: format!("{} \u{B7} {}", about.title, about.agent_name),
            text: text.clone(),
            at,
            is_read,
        });
        self.fit_reports();
        self.show_kind(CardKind::Report {
            thread: Some(id),
            from: about.label(),
            text: text.clone(),
        });
        self.note(now, id, "reported", &text, false, Some(number));
        self.news(id, News::Reported);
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
        let is_quiet = is_quiet && !std::mem::take(&mut thread.took_over);
        let goes_on = how == TurnEnd::Finished && thread.tasks > 0;
        if goes_on {
            thread.hold(now);
        }
        let chat = Chat::Thread(id);
        self.drop_asks(
            |of, _, holds_turn| of == chat && holds_turn,
            &Settled::TurnEnded,
        );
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
                thread.has_failed = true;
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
        thread.has_failed = matches!(how, TurnEnd::Failed(_));
        // What still runs may bring something up: it is resolved after that.
        let resolves = left != Left::Running
            && std::mem::take(&mut thread.is_done)
            && ended_well
            && !is_asking;
        // The person's own housekeeping, or their Stop: they know. A report said it already. Or they sit in front of it.
        let is_known = is_quiet && ended_well
            || how == TurnEnd::Stopped
            || thread.has_reported && !thread.has_failed
            || thread.is_on_screen && thread.is_for_person && !is_away;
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
        self.digest();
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
        let (report, silence) = if thread.is_after_report {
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
        self.note(now, id, &what, &text, news == Some(News::Failed), None);
        if let Some(news) = news {
            self.news(id, news);
        }
    }

    /// The coordinator needn't do anything about a failure it hasn't heard of yet.
    fn goes_on(&mut self, id: Id) {
        let Some(thread) = self.kept.threads.get_mut(&id) else {
            return;
        };
        if !std::mem::take(&mut thread.has_failed) {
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
        has_failed: bool,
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
            is_urgent: waits || has_failed,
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
        let is_hidden = |note: &Note| threads.get(&note.thread).is_some_and(|it| it.is_hidden);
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
            .is_some_and(|thread| thread.is_hidden)
    }

    /// When the notes that wait go to the coordinator. `None`: something has to happen first, or there are none.
    fn tells_at(&self) -> Option<Duration> {
        let asks = &self.kept.asks;
        if !self.kept.has_chat
            || !self.is_free
            || self.kept.telling.is_some()
            || self.kept.said_they_wait && !self.may_go_on()
            || asks.iter().any(|ask| ask.chat == Chat::Coordinator)
        {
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
            if !thread.is_at_work() || thread.is_hidden {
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
                && !thread.is_hidden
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
        self.count(now);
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
        let lines: Vec<&str> = going.iter().map(|note| note.line.as_str()).collect();
        let text = note::message(&lines, !left_out.is_empty(), (self.chance)());
        self.kept.telling = Some((going, left_out));
        self.is_free = false;
        self.something_came();
        self.step(Do::Tell(text));
    }

    // MARK: News for a person who is away

    fn news(&mut self, thread: Id, what: News) {
        if let Some(away) = &mut self.away {
            away.count += 1;
            away.news.push_back((thread, what));
            keep_newest(&mut away.news, MAX_NEWS);
        }
    }

    /// One notification, once none of the threads works any more.
    fn digest(&mut self) {
        let Some(away) = &mut self.away else {
            return;
        };
        let count = away.count;
        if self.kept.is_muted
            || count == away.said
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
            body: format!("{count} update{s} from its threads while you were away."),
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
            (inbox.is_unsaved, inbox.is_free, inbox.is_chat_on_screen),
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
                holds_turn: true,
            },
            Event::CameBack,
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
