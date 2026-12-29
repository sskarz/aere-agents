//! The notes that a project's agents and the person share, and the ones for chats outside projects: plain Markdown files that the
//! person may open and edit at any time, in the folder layout of today's Aere (`ProjectMemoryStore` in sskarz/aere-browser).
//!
//! ```text
//! <Project Memory>/<project>/MEMORY.md             the index, one line for each note
//!                           /<subject>.md          a note: name and description on top, then the text
//!                           /.aere/meta.json       who saved what and when, and which notes are the person's rules
//!                           /.aere/history/<note>/ what a save replaced or removed, the last 20
//!                 /.tidy/<project>/tally.json      which chats ended a turn since the last tidy, and what it changed
//!                                 /staged/         the copy a tidy works on
//!                                 /snapshots/      the notes before each tidy
//! ```
//!
//! [`Notebook`] is the outer folder, [`Notes`] what one project (or one profile) remembers, [`Tidy`] the files of the background
//! tidy. Nothing here runs an agent, knows the time or draws anything.
//!
//! # What holds whatever happens
//!
//! - **A save is whole or absent**, with its line in the index and its signature. Killed at any step, the old notes or the new
//!   ones are there: what is about to change is written down first (`.aere/pending.json`), and the next one to look finishes it.
//!   A save that fails is taken back in the same way. A file the person changed in between is left alone.
//! - **One at a time**, between programs too: everything happens under a lock on `<Project Memory>/.lock`. Only the person's
//!   own editor doesn't ask for it, so each save starts from the file as it is now. Today's Aere doesn't know this lock: don't let
//!   both at the same folder.
//! - **No way out of the folder.** A name is one file right in it. A link, a device or a pipe is never opened, and a folder
//!   that is a link isn't used.
//! - **Agents never change a rule** of the person's, and make one only out of one whole message of the person's: a part of it may say
//!   the opposite. Everything in it, its file's name too, is those words.
//!
//! # What the caller has to do
//!
//! - Say who saves ([`Author`]) from the connection the call came in on, never from what the agent says.
//! - Call from a thread that may wait: a call reads and writes files, and waits for another program for up to
//!   [`Notebook::patience`].
//! - Treat every text and name that comes back as an agent's words: fence it before another agent reads it.
//! - Say which notes are rules from [`Note::is_rule`], beside the index: an agent can still write about a rule there without
//!   linking to it.
//! - Have the person say yes to each rule before an agent makes it ([`Notes::rule_to_make`]): their message may have meant less than
//!   it says alone, or not have been typed by them.

mod checks;
mod file;
mod folder;
mod meta;
mod notes;
mod refusal;
mod text;
mod tidy;

#[cfg(test)]
mod tests;

pub use checks::{claims_rule, is_note_name};
pub use meta::Author;
pub use notes::{Note, Notebook, Notes, Overview, Saved, Version};
pub use refusal::Refusal;
pub use text::{Front, body, came_from, compose, is_start_line, says_rule, start_line};
pub use tidy::{Finish, Outcome, Run, Snapshot, Tally, Tidy};

pub const INDEX: &str = "MEMORY.md";
/// Claude Code's own limits for the part of its index it loads.
pub const MAX_INDEX_LINES: usize = 200;
pub const MAX_INDEX_BYTES: usize = 25_000;
/// From here a save says to shorten the index.
pub const NEAR_INDEX_LINES: usize = 170;
pub const NEAR_INDEX_BYTES: usize = 21_000;
pub const MAX_NOTE_BYTES: usize = 4_096;
pub const MAX_NAME_CHARACTERS: usize = 60;
pub const MAX_DESCRIPTION_CHARACTERS: usize = 150;
pub const MAX_FILE_NAME_CHARACTERS: usize = 64;
/// The most notes agents and the person can make here.
pub const MAX_NOTES: usize = 150;
/// The most rules agents can make: they can't take any back, and would fill the memory with them.
pub const MAX_RULES: usize = 50;
/// The most Markdown files a folder may hold, with those the person put there: above it nothing is read.
pub const MAX_FILES: usize = 500;
/// The longest file that is read: the person may have written more than a save allows.
pub const MAX_FILE_BYTES: usize = 64 * 1024;
/// Earlier versions kept of each note, and the last of the person's besides if it isn't among them.
pub const KEPT_VERSIONS: usize = 20;
/// Notes, with the deleted ones, whose earlier versions are kept.
pub const KEPT_HISTORIES: usize = 1_000;
/// A quote of the person's is at least this long, so a word or two can't pass as one.
pub const MIN_QUOTE_CHARACTERS: usize = 12;
/// The notes as they were before a tidy, or before an earlier set was put back.
pub const KEPT_SNAPSHOTS: usize = 7;
