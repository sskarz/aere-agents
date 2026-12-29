//! What a project's coordinator hears about its threads, and when.
//!
//! An [`Inbox`] is told what happens in one project ([`Event`]), and says what is to be done ([`Do`]). It opens nothing, starts nothing
//! and has no clock: the time is handed in. Its rules, in short:
//!
//! - **Nothing a thread does goes unseen.** What starts, reports, ends without a report, fails or asks gets a card in the coordinator's
//!   chat. While nobody has written there yet, the cards are kept for the person's first message.
//! - **The coordinator's agent gets notes**, one line for each event and never a transcript, with the threads' words marked as data.
//!   Those that come close together go as one message, only while the coordinator is free, after the other threads at work, and only so
//!   often without a word from the person: [`MAX_WITHOUT_PERSON`] times, or twice for each thread there is something to say about. What
//!   comes along with one of those ([`SAME_ROUND`]) isn't counted, [`MAX_ALONG`] times for each thread.
//! - **The person hears once, when the work is done.** While other threads work, what the coordinator writes to a note is folded into the
//!   note's line, and the note says how things stand, as facts. What they still have to hear then ([`TELLS_AFTER`] at most, while they
//!   are here) is told with the last note, or by unfolding what the coordinator wrote last. A thread that failed or is stuck is told at
//!   once.
//! - **There is no limit on threads.** What they bring about grows with how many there are, and has an end all the same.
//! - **A thread with a command in the background isn't done** until the command is, and what the agent does about it.
//! - **A question is answered once**, by a press on its card or by typing ([`Inbox::typed`]).
//! - **A person who is away** gets a notification for each question and each problem, one with what the coordinator says when all is
//!   done, and one line when they come back.
//!
//! # Using it
//!
//! ```text
//! inbox.hear(now, event);                        // or typed, pressed, report
//! if let Some(bytes) = inbox.to_save() { … }     // write them down first
//! while let Some(step) = inbox.next() { … }      // do it, write its number down with it, inbox.done(now, number)
//! set_alarm(inbox.wakes_at());                   // then: hear(now, Event::Time)
//! ```
//!
//! So that nothing is lost and nothing done twice, also when the engine is killed at any point:
//!
//! - An event has happened once the bytes of [`Inbox::to_save`] are written. [`Inbox::next`] gives nothing before that.
//! - When they can't be written with what happened, it didn't happen: [`Inbox::undo`].
//! - A step's number is written in the same transaction as what the step does to a chat. [`Inbox::open`] takes the last one.
//! - Notifications and answers to a running program are in no transaction: the one step that was going on when the engine was killed may
//!   be done again. A notification replaces itself, and the program that waited for the answer is gone.
//!
//! The bytes hold what agents and people said, answers too: they belong where only the person can read them, and in no log.
//!
//! # What the engine has to see to
//!
//! - A press and typed words come from an app of the person's, never from an agent. A permission is allowed for what the agent really
//!   asked, not for the words on the card.
//! - A permission whose card can't show all of it (a long command, characters that can't be seen, a plan) can only be denied in the
//!   coordinator's chat: [`Inbox::pressed`] sends nothing for an Allow there. Until a card can say so (piece 13, with the iPhone's side),
//!   show no Allow on it and point to the thread, where all of it is shown and Allow works.
//! - A request's id is one the engine makes new for each request, never the agent's own number: agents count from 1 again. The engine
//!   keeps the way back to that number (piece 12).
//! - A question that comes while 32 of the same chat already wait without a card is skipped at once ([`Reply::Skip`]).
//! - An answer goes only to the request with that id. After a restart most of them are gone: such an answer is dropped.
//! - An answer to a question that hides it is in memory only. When the engine is killed before it went out, it is lost.
//! - What [`Inbox::may_forward`] allows is the person's newest message to the coordinator, the one that was [`Typed::Message`]. An
//!   answer is none.
//! - How many artifacts and signs of life an agent may bring about is limited where they are made.
//! - Bytes that are [`Unreadable`] are put aside, not written over, and [`Inbox::new`] goes on after the last step that was done.
//!
//! Beside the inbox: limits on agents writing to each other ([`Talk`]), who a message comes from ([`Source`]) and where a new thread
//! works ([`separation`]).

mod ask;
mod away;
mod forward;
mod inbox;
mod note;
mod phrase;
mod separation;
mod source;
mod talk;
mod text;
mod thread;

pub use ask::{Chat, NOT_ALL, Notice, Press, Reply, Settled, Wants, ask_person_answer};
pub use away::{AwayLine, AwayPart, Piece, Standing, time_away};
pub use forward::NotForwarded;
pub use inbox::{
    Before, Chance, Do, Event, GATHERS, Inbox, MAX_ALONG, MAX_CARDS, MAX_REPORTS,
    MAX_WAIT_FOR_ITS_OWN, MAX_WAIT_FOR_OTHERS, MAX_WITHOUT_PERSON, MIN_AWAY, Outlook, QUIET,
    REPORT_CHARACTERS, REPORTS_PER_MINUTE, Report, Reported, SAME_ROUND, Shown, Step, TELLS_AFTER,
    THEY_WAIT, TurnEnd, Typed, Unreadable,
};
pub use note::{MAX_NOTES, MAX_NOTES_OF_ONE, MAX_REPORT_NOTES, NOTE_CHARACTERS, Origin};
pub use phrase::{Phrase, PhraseInput};
pub use separation::{Separation, StartedBy, separation};
pub use source::{ANSWER_SOURCE, ANSWERS_SWITCH, Source};
pub use talk::{Sender, Talk, Unsent};
pub use text::{fenced, single_line};
pub use thread::About;
