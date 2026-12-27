//! What a project's coordinator hears about its threads, and when.
//!
//! An [`Inbox`] is told what happens in one project ([`Event`]), and says what is to be done ([`Do`]). It opens nothing, starts nothing
//! and has no clock: the time is handed in. Its rules, in short:
//!
//! - **Nothing a thread does goes unseen.** What starts, reports, ends without a report, fails or asks gets a card in the coordinator's
//!   chat. While nobody has written there yet, the cards are kept for the person's first message.
//! - **The coordinator's agent gets notes**, one line for each event and never a transcript, with the threads' words marked as data.
//!   Those that come close together go as one message, only while the coordinator is free, after the other threads at work, and at most
//!   [`MAX_WITHOUT_PERSON`] times without a word from the person.
//! - **A thread with a command in the background isn't done** until the command is, and what the agent does about it.
//! - **A question is answered once**, by a press on its card or by typing ([`Inbox::typed`]).
//! - **A person who is away** gets a notification for each question and one for all the rest, and one line when they come back.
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
//! - A step's number is written in the same transaction as what the step does to a chat. [`Inbox::open`] takes the last one.
//! - Notifications and answers to a running program are in no transaction: the one step that was going on when the engine was killed may
//!   be done again. A notification replaces itself, and the program that waited for the answer is gone.
//!
//! The bytes hold what agents and people said: they belong where only the person can read them, and in no log.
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

pub use ask::{Chat, Press, Reply, Settled, Wants, ask_person_answer};
pub use away::{AwayLine, AwayPart, Piece, Standing, time_away};
pub use forward::NotForwarded;
pub use inbox::{
    BATCH, Chance, Do, Event, Inbox, MAX_CARDS, MAX_REPORTS, MAX_WAIT_FOR_OTHERS,
    MAX_WITHOUT_PERSON, MIN_AWAY, REPORT_CHARACTERS, REPORTS_PER_MINUTE, Report, Reported, Shown,
    Step, TurnEnd, Typed, Unreadable,
};
pub use note::{MAX_NOTES, NOTE_CHARACTERS, Origin};
pub use phrase::{Phrase, PhraseInput};
pub use separation::{Separation, StartedBy, separation};
pub use source::{ANSWER_SOURCE, ANSWERS_SWITCH, Source};
pub use talk::{Sender, Talk, Unsent};
pub use text::{fenced, single_line};
pub use thread::About;
