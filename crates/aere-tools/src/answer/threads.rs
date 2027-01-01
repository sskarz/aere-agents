//! The words of a project's threads, reports, questions and messages.

use super::{Answer, Nonce, Said, line, named, plain, some};
use crate::seat::Sharer;
use crate::text::{ago, counted, cut, length, listed, quoted, single_line};
use crate::{Agent, Place, Refusal, ThreadId, limits};

// What can't be done.

/// Why something about threads and messages wasn't done.
#[derive(Clone, Eq, PartialEq)]
pub enum Problem {
    NoSuchThread,
    ItsYou,
    /// `start_thread` without a task, and without a message of the person's to forward.
    NeedsTask,
    /// The person hasn't written since the coordinator's last turn.
    NothingToForward,
    AlreadyForwarded(ThreadId),
    PersonWroteThere(ThreadId),
    MessageGone,
    AgentNotSetUp(Agent),
    /// The one that the project's threads run on.
    OwnAgentNotSetUp(Agent),
    /// The person stopped the coordinator, and something it left running goes on.
    PersonStoppedYou,
    ProjectGone,
    ChangedMeanwhile,
    NotStarted,
    CantWake(ThreadId),
    CantResolve(ThreadId),
    /// Only the person can have it stopped.
    AtWork {
        thread: ThreadId,
        waits_for_person: bool,
    },
    Stopped(ThreadId),
    QueueFull(ThreadId),
    SentTooMany,
    /// The project's threads wrote so many messages since the person last did.
    TooManyExchanges(usize),
    ReportedTooMany,
    NoCoordinator,
    CantWakeCoordinator,
    CoordinatorQueueFull,
    QuestionsFull,
    Other(OtherProject),
}

/// Why a message didn't go to another project.
#[derive(Clone, Eq, PartialEq)]
pub enum OtherProject {
    /// With the names there are.
    NoneCalled {
        name: String,
        others: Vec<String>,
    },
    SeveralCalled {
        name: String,
        count: usize,
    },
    Own,
    OwnIsArchived,
    Archived(String),
    /// Its coordinator would be started for the message, but the agent the person has for it isn't there.
    AgentNotReady {
        project: String,
        agent: Agent,
    },
    CantStart(String),
    /// The person deleted its coordinator's chat a moment ago, and can still take that back.
    IsReplaced(String),
    /// `own`: the sender's project; None: it is a chat outside projects.
    TooManyExchanges {
        own: Option<String>,
        other: Peer,
    },
    /// With all the others together.
    TooManyInAll {
        own: Option<String>,
    },
    CantWake(Peer),
    QueueFull(Peer),
    /// Nobody wrote to this chat from the address it answers.
    NeverWrote,
    ThreadGone {
        thread: ThreadId,
        project: String,
    },
    ChatGone,
}

/// Who gets a message outside the sender's project.
#[derive(Clone, Eq, PartialEq)]
pub enum Peer {
    /// The coordinator of the project with this name.
    Coordinator(String),
    Thread {
        thread: ThreadId,
        project: String,
    },
    /// A chat outside projects, by its title.
    Chat(String),
}

impl Peer {
    fn name(&self) -> String {
        match self {
            Self::Coordinator(project) => format!("the coordinator of {}", named(project)),
            Self::Thread { thread, project } => format!("thread {thread} of {}", named(project)),
            Self::Chat(title) => format!("the chat {}", named(title)),
        }
    }

    /// The same at the start of a sentence.
    fn start(&self) -> String {
        match self {
            Self::Coordinator(project) => format!("The coordinator of {}", named(project)),
            Self::Thread { thread, project } => format!("Thread {thread} of {}", named(project)),
            Self::Chat(title) => format!("The chat {}", named(title)),
        }
    }

    /// What the messages to and fro are counted for.
    fn side(&self) -> String {
        match self {
            Self::Coordinator(project) | Self::Thread { project, .. } => named(project),
            Self::Chat(_) => self.name(),
        }
    }

    /// What the person can do when it can't be reached.
    fn way_in(&self) -> &'static str {
        match self {
            Self::Chat(_) => "If the person needs the answer, say it here.",
            _ => "Ask the person to open that project.",
        }
    }
}

fn own_side(own: Option<&String>) -> String {
    own.map_or_else(|| "this chat".to_owned(), |own| named(own))
}

impl From<Problem> for Refusal {
    fn from(problem: Problem) -> Self {
        Self(problem.words())
    }
}

impl From<Problem> for Answer {
    fn from(problem: Problem) -> Self {
        Refusal::from(problem).into()
    }
}

impl Problem {
    fn words(&self) -> String {
        let sent = limits::MESSAGES_A_MINUTE;
        match self {
            Self::NoSuchThread => {
                "No such thread. list_threads shows their ids (t1, t2…).".to_owned()
            }
            Self::ItsYou => "That's you.".to_owned(),
            Self::NeedsTask => {
                "start_thread needs task, or pass_on \"latest\" to forward the person's message."
                    .to_owned()
            }
            Self::NothingToForward => {
                "The person hasn't written since your last turn (or wrote before Aere restarted), so there's no \
                 message of theirs to forward. Use pass_on \"none\" and put what the thread needs in your text."
                    .to_owned()
            }
            Self::AlreadyForwarded(id) => format!(
                "{id} already has the person's latest message. Use pass_on \"none\" to send it a note."
            ),
            Self::PersonWroteThere(id) => format!(
                "The person wrote in {id} after that message, so it isn't forwarded. Use pass_on \"none\" to send a note."
            ),
            Self::MessageGone => {
                "The person's message isn't there any more, so nothing was sent.".to_owned()
            }
            Self::AgentNotSetUp(agent) => format!(
                "{} isn't set up on this computer. Pick another agent, or ask the person to set it up in Aere.",
                agent.name()
            ),
            Self::OwnAgentNotSetUp(agent) => format!(
                "{} is this project's agent for threads, and it isn't set up on this computer. Don't use another one: \
                 ask the person.",
                agent.title()
            ),
            Self::PersonStoppedYou => "Not done: the person stopped you. End your turn and wait for them.".to_owned(),
            Self::ProjectGone => "The project isn't there any more.".to_owned(),
            Self::ChangedMeanwhile => {
                "The project changed while the thread was starting, so it wasn't started.".to_owned()
            }
            Self::NotStarted => "Aere couldn't start the thread.".to_owned(),
            Self::CantWake(id) => format!("Thread {id} is asleep and couldn't be reopened."),
            Self::CantResolve(id) => format!("Aere couldn't resolve {id}."),
            Self::AtWork {
                thread,
                waits_for_person,
            } => {
                let why = if *waits_for_person {
                    "is waiting on the person"
                } else {
                    "is still working"
                };
                format!(
                    "{thread} {why}, so it wasn't resolved. Tell the person and ask whether to stop it. Only once they \
                     say to stop it, call again with stop: true."
                )
            }
            Self::Stopped(id) => format!("Thread {id} has stopped; it can't take messages."),
            Self::QueueFull(id) => format!(
                "Thread {id} already has {} messages waiting. Try again when it's done.",
                limits::QUEUED
            ),
            Self::SentTooMany => format!(
                "Not sent: you've sent it {sent} messages in the last minute. Wait a minute, or put it all in one message."
            ),
            Self::TooManyExchanges(count) => format!(
                "{count} messages have gone between agents since the person last wrote, so no more until they do. Use \
                 report to tell them where things stand."
            ),
            Self::ReportedTooMany => format!(
                "Not reported: you've sent {} reports in the last minute. Put it in one report, or wait a minute.",
                limits::REPORTS_A_MINUTE
            ),
            Self::NoCoordinator => {
                "This project has no coordinator chat yet. Use report to ask the person.".to_owned()
            }
            Self::CantWakeCoordinator => {
                "The coordinator can't be reached now. Try again later, or use report.".to_owned()
            }
            Self::CoordinatorQueueFull => {
                "The coordinator has too many messages waiting. Try again later, or use report."
                    .to_owned()
            }
            Self::QuestionsFull => format!(
                "{} questions already wait for the person.",
                limits::QUESTIONS
            ),
            Self::Other(problem) => problem.words(),
        }
    }
}

impl OtherProject {
    fn words(&self) -> String {
        match self {
            Self::NoneCalled { others, .. } if others.is_empty() => {
                "There is no other project to write to.".to_owned()
            }
            Self::NoneCalled { name, others } => {
                let shown = others.iter().take(limits::LISTED_PROJECTS);
                // Whole: it is with one of these that the agent calls again.
                let shown = shown.map(|name| format!("“{}”", plain(name, limits::PROJECT)));
                let shown: Vec<_> = shown.collect();
                let more = match others.len().saturating_sub(limits::LISTED_PROJECTS) {
                    0 => String::new(),
                    more => format!(" and {more} more"),
                };
                let what = if name.is_empty() {
                    "message_thread needs project, the name of one.".to_owned()
                } else {
                    format!(
                        "No other project is called “{}”.",
                        plain(name, limits::ECHO)
                    )
                };
                format!("{what} The others: {}{more}.", shown.join(", "))
            }
            Self::SeveralCalled { name, count } => format!(
                "{count} projects are called {}. Ask the person which one, and to rename it.",
                named(name)
            ),
            Self::Own => "That's your own project: give thread (t2) instead.".to_owned(),
            Self::OwnIsArchived => {
                "Your project is archived, so it doesn't write to others. Tell the person."
                    .to_owned()
            }
            Self::Archived(name) => format!(
                "{} is archived. The person can unarchive it; then you can write to it.",
                named(name)
            ),
            Self::AgentNotReady { project, agent } => format!(
                "{} has no coordinator chat yet, and it can't start: its agent ({}) isn't ready on this computer. Tell the \
                 person.",
                named(project),
                agent.title()
            ),
            Self::CantStart(name) => format!(
                "The coordinator of {} couldn't be started. Ask the person to write to it once.",
                named(name)
            ),
            Self::IsReplaced(name) => format!(
                "The person is just starting a new coordinator chat in {}. Try again in a minute.",
                named(name)
            ),
            Self::TooManyExchanges { own, other } => format!(
                "{} messages have gone between {} and {} since the person last wrote in either, so no more until they do. \
                 Tell the person where things stand.",
                limits::ACROSS,
                own_side(own.as_ref()),
                other.side()
            ),
            Self::TooManyInAll { own } => format!(
                "{} messages have gone between {} and others since the person last wrote in it, so no more until they do. \
                 Tell the person where things stand.",
                limits::ACROSS_IN_ALL,
                own_side(own.as_ref())
            ),
            Self::CantWake(peer) => {
                format!("{} can't be reached now. {}", peer.start(), peer.way_in())
            }
            Self::QueueFull(peer) => format!(
                "{} has too many messages waiting. Try again later.",
                peer.start()
            ),
            Self::NeverWrote => {
                "No chat with that id wrote to you. Only the one that did can be answered."
                    .to_owned()
            }
            Self::ThreadGone { thread, project } => format!(
                "Thread {thread} of {} isn't there any more. You can write to that project's coordinator instead.",
                named(project)
            ),
            Self::ChatGone => {
                "That chat isn't open any more. If the person needs the answer, say it here."
                    .to_owned()
            }
        }
    }
}

// The threads there are.

/// A thread as `list_threads` shows it.
#[derive(Clone)]
pub struct Row {
    pub thread: ThreadId,
    pub agent: Agent,
    pub title: String,
    /// "Working", "Needs you · Run npm test?"
    pub state: String,
    pub place: Option<Place>,
    /// It ended with changes that nobody committed.
    pub uncommitted: bool,
    /// The files it changed, newest first.
    pub changed: Vec<String>,
    /// What Aere noticed: two threads in one file, whether its branch merges.
    pub remarks: Vec<String>,
    pub started_by: StartedBy,
    pub report: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StartedBy {
    Person,
    /// The person, from the coordinator's plan.
    Plan,
    /// Another chat that the person made a thread.
    HandOver,
    Coordinator,
    /// An automation that an agent saved.
    Automation,
}

/// A thread from before Aere restarted.
#[derive(Clone)]
pub struct Asleep {
    pub thread: ThreadId,
    pub agent: Agent,
    pub title: String,
}

#[derive(Clone)]
pub struct Resolved {
    pub thread: ThreadId,
    /// Where uncommitted changes of it are kept.
    pub kept_in: Option<String>,
}

/// `older`: how many more there are before the `rows`.
pub fn list(
    rows: &[Row],
    older: usize,
    asleep: &[Asleep],
    resolved: &[Resolved],
    nonce: Nonce,
) -> Answer {
    const SHOWN: usize = 40;
    const RESOLVED: usize = 20;
    if rows.is_empty() && asleep.is_empty() && resolved.is_empty() {
        return Answer::said(
            "No threads yet. Start one with start_thread, or propose some with propose_threads.",
        );
    }
    // With many of them it stays a list that the coordinator can read again and again: read_reports has the whole reports.
    let report = if rows.len() + asleep.len() > 12 {
        100
    } else {
        300
    };
    let mut lines: Vec<String> = rows.iter().map(|one| row(one, report)).collect();
    if older > 0 {
        lines.insert(0, format!("- {older} older ones aren't shown"));
    }
    lines.extend(asleep.iter().take(SHOWN).map(|one| {
        format!(
            "- {} · {} · {} · asleep (from before Aere restarted; a message wakes it)",
            one.thread,
            one.agent.title(),
            line(&one.title)
        )
    }));
    if asleep.len() > SHOWN {
        lines.push(format!("- {} more asleep", asleep.len() - SHOWN));
    }
    if !resolved.is_empty() {
        let last = &resolved[resolved.len().saturating_sub(RESOLVED)..];
        let last = last.iter().map(|one| match &one.kept_in {
            None => one.thread.to_string(),
            Some(folder) => format!(
                "{} (uncommitted changes kept in {})",
                one.thread,
                line(folder)
            ),
        });
        let last: Vec<_> = last.collect();
        lines.push(format!(
            "- Resolved: {} (a message reopens one)",
            last.join(", ")
        ));
    }
    Answer::said(format!(
        "{}:\n{}",
        counted(rows.len() + older + asleep.len(), "thread"),
        nonce.fence(&lines.join("\n"))
    ))
}

/// `characters`: of its latest report.
fn row(row: &Row, characters: usize) -> String {
    let mut parts = vec![
        format!("- {}", row.thread),
        row.agent.title().to_owned(),
        line(&row.title),
        line(&row.state),
    ];
    if let Some(place) = &row.place {
        parts.push(format!("works in {}", place.name()));
    }
    if row.uncommitted {
        parts.push("uncommitted changes".to_owned());
    }
    if !row.changed.is_empty() {
        parts.push(format!("changed {}", some(&row.changed, 5)));
    }
    parts.extend(row.remarks.iter().take(10).map(|remark| line(remark)));
    let by = match row.started_by {
        StartedBy::Person => "started by the person",
        StartedBy::Plan => "started by the person from your plan",
        StartedBy::HandOver => "handed over by the person",
        StartedBy::Coordinator => "started by the coordinator",
        StartedBy::Automation => "started by an agent's automation",
    };
    parts.push(by.to_owned());
    let mut all = parts.join(" · ");
    if let Some(report) = &row.report {
        all.push_str("\n  latest report: ");
        all.push_str(&single_line(report, characters));
    }
    all
}

const SHORTENED: &str = " …(shortened)";

/// The thread whose messages `read_thread` shows.
#[derive(Clone)]
pub struct Thread {
    pub thread: ThreadId,
    pub agent: Agent,
    pub title: String,
    pub state: String,
    pub place: Option<Place>,
    /// It waits for the person to answer a permission question.
    pub asks_person: bool,
    /// Messages that wait to be sent to it.
    pub waiting: usize,
}

/// `said`: newest last, of which the `last` ones are shown, as many as fit.
pub fn read(thread: &Thread, said: &[Said], last: usize, nonce: Nonce) -> Answer {
    let mut head = format!("{} · {}", thread.thread, thread.agent.title());
    if thread.asks_person {
        head.push_str(
            "\nIt is waiting for the person to answer a permission question (only the person can).",
        );
    }
    if thread.waiting > 0 {
        head.push_str(&format!(
            "\n{} waiting to be sent to it.",
            counted(thread.waiting, "message")
        ));
    }
    let mut left = limits::READ;
    let mut lines = Vec::new();
    for one in said.iter().rev().take(last.min(limits::READ_ENTRIES)) {
        let line = one.line(limits::READ_ENTRY, SHORTENED);
        let Some(rest) = left.checked_sub(length(&line)) else {
            break;
        };
        left = rest;
        lines.push(line);
    }
    match said.len() - lines.len() {
        0 => {}
        // The thread's agent can write so much that the person's words don't fit.
        older => head.push_str(&format!(
            "\n{} before these.",
            counted(older, "more message")
        )),
    }
    if lines.is_empty() {
        lines.push("(nothing in this thread yet)".to_owned());
    }
    // The thread's agent wrote the title and the question it waits with, and folders and branches are called anything.
    let mut about = format!(
        "Title: {}\nState: {}",
        line(&thread.title),
        line(&thread.state)
    );
    if let Some(place) = &thread.place {
        about.push_str(&format!("\nWorks in {}", place.name()));
    }
    lines.push(about);
    lines.reverse();
    Answer::said(format!("{head}\n\n{}", nonce.fence(&lines.join("\n\n"))))
}

// Starting, resolving and writing to threads.

pub struct Started {
    pub thread: ThreadId,
    pub agent: Agent,
    pub place: Place,
    /// The folder has no commits yet, so the thread works in it and not in a copy.
    pub nothing_to_copy: bool,
    /// Changes in the project's folder that its copy doesn't have.
    pub uncommitted: Option<Uncommitted>,
    /// It got the person's latest message.
    pub forwarded: bool,
    pub has_task: bool,
    /// The computer is short on memory, so its first turn waits.
    pub waits_for_memory: bool,
    /// Live model override requested at start.
    pub model: Option<String>,
    /// Live effort override requested at start.
    pub effort: Option<String>,
}

pub struct Uncommitted {
    pub folder: String,
    pub files: Vec<String>,
    /// More of the project's folders that have some.
    pub other_folders: usize,
}

pub fn started(started: &Started, nonce: Nonce) -> Answer {
    let place = match &started.place {
        Place::OwnCopy { .. } | Place::CopyBeingMade | Place::HandedOver { .. } => {
            "its own copy of the project"
        }
        Place::Workbench { .. } => {
            "its own workbench, with an entry for each of the project's folders"
        }
        Place::Scratch { .. } => "a scratch folder of its own",
        Place::ProjectFolder { .. } if started.nothing_to_copy => {
            "the project folder itself (the project has no commits yet, so there's nothing to copy)"
        }
        Place::ProjectFolder { .. } => "the project folder",
    };
    let overrides: Vec<String> = [
        started
            .model
            .as_ref()
            .map(|model| format!("model: {}", line(model))),
        started
            .effort
            .as_ref()
            .map(|effort| format!("effort: {}", line(effort))),
    ]
    .into_iter()
    .flatten()
    .collect();
    let override_suffix = if overrides.is_empty() {
        String::new()
    } else {
        format!(" ({})", overrides.join(", "))
    };
    let mut said = format!(
        "Started thread {} with {}{override_suffix}. It works in {place}.",
        started.thread,
        started.agent.title()
    );
    // What folders and files are called stands in a fence, below.
    let mut names = Vec::new();
    if let Place::ProjectFolder { folder, .. } = &started.place {
        names.push(format!("Folder: {}", line(folder)));
    }
    let there = match &started.place {
        Place::Workbench { .. } => "in one of those folders",
        _ => "in that folder",
    };
    match started.place.shared_with() {
        [] => {}
        [Sharer::You] => said.push_str(&format!(
            " You work right {there} too, so you can overwrite each other's files: leave the files of its task to it."
        )),
        others => said.push_str(&format!(
            " Working right {there} too: {}. So they can overwrite each other's files: give each thread its own files.",
            listed(others)
        )),
    }
    if let Some(uncommitted) = &started.uncommitted {
        let more = match uncommitted.other_folders {
            0 => String::new(),
            more => format!(" (and {more} more of the project's folders have some too)"),
        };
        said.push_str(&format!(
            " The project's folder has {} that the thread's copy doesn't have{more}: commit them first, or tell the thread \
             about them.",
            counted(uncommitted.files.len(), "uncommitted change"),
        ));
        names.push(format!(
            "Not committed in {}: {}",
            line(&uncommitted.folder),
            some(&uncommitted.files, 3)
        ));
    }
    said.push_str(match (started.forwarded, started.has_task) {
        (false, _) => " Your task is its first message.",
        (true, false) => " It got the person's latest message, word for word, as theirs.",
        (true, true) => {
            " It got the person's latest message, word for word, as theirs, and your task with it as a note."
        }
    });
    if started.forwarded && started.has_task {
        said.push_str(NOTE_CAVEAT);
    }
    if started.waits_for_memory {
        said.push_str(
            " This computer is short on memory: the thread starts when memory frees up or no other agent works.",
        );
    }
    said.push_str(" Check on it with read_thread or list_threads.");
    if !names.is_empty() {
        said.push_str("\n\n");
        said.push_str(&nonce.fence(&names.join("\n")));
    }
    Answer::said(said)
}

/// What a note costs: the person never sees it, so the thread doesn't act on their trust after it.
const NOTE_CAVEAT: &str = " Only its agent reads the note, so the person's saved permission rules and Always allow don't apply \
     to what it does next; leave the note out when their words are enough.";

/// `busy`: it goes when the thread's turn ends. `with_note`: the person's message, with a note of the coordinator's.
pub fn sent(thread: ThreadId, busy: bool, with_note: bool) -> Answer {
    let sent = if busy {
        format!("Thread {thread} is busy; your message waits and goes when its turn ends.")
    } else {
        format!("Sent to thread {thread}.")
    };
    Answer::said(sent + if with_note { NOTE_CAVEAT } else { "" })
}

/// The same message as the last one to `thread`.
pub fn already_sent(thread: ThreadId) -> Answer {
    Answer::said(format!("Dropped: you just sent {thread} the same message."))
}

/// How one outside the project got a message.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Reached {
    Now,
    Busy,
    /// It is the first one its coordinator gets, and starts it.
    First,
}

pub fn sent_across(to: &Peer, reached: Reached) -> Answer {
    let sent = match reached {
        Reached::Now => format!("Sent to {}.", to.name()),
        Reached::Busy => format!(
            "{} is busy; your message waits and goes when its turn ends.",
            to.start()
        ),
        Reached::First => format!(
            "Sent to {}, which is starting for the first time.",
            to.name()
        ),
    };
    Answer::said(sent + " If it answers, that comes as a message from it.")
}

/// For the person, in the chat that wrote to it.
pub fn unsent_across(to: &Peer) -> String {
    format!(
        "{} couldn't start, so the message to it wasn't sent.",
        to.start()
    )
}

/// The same once the person has sent it after all.
pub fn sent_after_all(to: &Peer) -> String {
    format!("The message to {} has been sent now.", to.name())
}

pub fn already_sent_across(to: &Peer) -> Answer {
    Answer::said(format!(
        "Dropped: you just sent {} the same message.",
        to.name()
    ))
}

/// `ran`: its agent's program was running.
pub fn resolved(thread: ThreadId, ran: bool) -> Answer {
    let ended = if ran {
        "Its program ended; a message"
    } else {
        "A message"
    };
    Answer::said(format!("Resolved {thread}. {ended} reopens it."))
}

pub fn already_resolved(thread: ThreadId) -> Answer {
    Answer::said(format!("{thread} is already resolved."))
}

pub fn reopened(thread: ThreadId) -> Answer {
    Answer::said(format!(
        "Reopened {thread}. It starts again when it gets a message."
    ))
}

pub fn not_resolved(thread: ThreadId) -> Answer {
    Answer::said(format!("{thread} isn't resolved."))
}

// Plans, questions and reports.

pub fn proposed(threads: usize) -> Answer {
    Answer::said(format!(
        "Proposed {}. They start when the person presses Start on the plan card.",
        counted(threads, "thread")
    ))
}

pub fn asked_person() -> Answer {
    Answer::said(
        "Asked. The person sees it as a card; their pick comes as your next message, once this turn has ended.",
    )
}

pub fn asked_coordinator() -> Answer {
    Answer::said("Asked. The coordinator answers with message_thread when it can.")
}

pub fn already_asked_coordinator() -> Answer {
    Answer::said("Dropped: you just asked the coordinator that.")
}

const RESOLVES: &str = "Your thread is resolved when this turn ends.";

pub fn reported(done: bool) -> Answer {
    let reported = "Reported. The person and the coordinator see it.";
    Answer::said(if done {
        format!("{reported} {RESOLVES}")
    } else {
        reported.to_owned()
    })
}

/// The same report as the last one. That it is done now still counts.
pub fn already_reported(done: bool) -> Answer {
    Answer::said(if done {
        format!("Dropped the repeated report. {RESOLVES}")
    } else {
        "Dropped: you just reported that.".to_owned()
    })
}

/// Its copy has changes that nobody committed: it is told once.
pub fn reported_not_done(files: &[String], nonce: Nonce) -> Answer {
    Answer::said(format!(
        "Reported, but not marked done: your copy has {} nobody committed. Commit them on your branch and report done \
         again, or report done again saying why they should stay uncommitted.\n\n{}",
        counted(files.len(), "changed file"),
        nonce.fence(&some(files, 4))
    ))
}

#[derive(Clone)]
pub struct Report {
    pub thread: ThreadId,
    pub text: String,
    pub seconds_ago: u64,
    pub seen: bool,
}

/// `reports`: newest last, of which the `last` ones are shown. Long ones are cut, so that none hides the others.
pub fn reports(reports: &[Report], last: usize, nonce: Nonce) -> Answer {
    let shown = &reports[reports.len().saturating_sub(last.min(limits::REPORTS))..];
    if shown.is_empty() {
        return Answer::said("No reports yet.");
    }
    let texts: Vec<_> = shown.iter().map(|report| quoted(&report.text)).collect();
    // The room is shared out from the shortest one up, so what they leave goes to the long ones.
    let mut sizes: Vec<_> = texts.iter().map(|text| length(text)).collect();
    sizes.sort_unstable();
    let mut left = limits::READ_REPORTS;
    let mut share = 0;
    for (index, size) in sizes.iter().enumerate() {
        share = left / (sizes.len() - index);
        left -= share.min(*size);
    }
    let mut are_cut = false;
    let rows = shown.iter().zip(&texts).map(|(report, text)| {
        let seen = if report.seen {
            ", seen by the person"
        } else {
            ""
        };
        let (text, end) = match cut(text, share) {
            (text, false) => (text, ""),
            (text, true) => {
                are_cut = true;
                (text, SHORTENED)
            }
        };
        format!(
            "- {} ({}{seen}): {text}{end}",
            report.thread,
            ago(report.seconds_ago)
        )
    });
    let rows: Vec<_> = rows.collect();
    let more = if are_cut {
        " (long ones are cut: a smaller last shows more of them)"
    } else {
        ""
    };
    Answer::said(format!(
        "{}, newest last{more}:\n{}",
        counted(rows.len(), "report"),
        nonce.fence(&rows.join("\n"))
    ))
}

/// `notify_person` sent a notification on this Mac.
pub fn notified() -> Answer {
    Answer::said("Notification sent on this Mac.")
}

/// `notify_person` in a muted project.
pub fn notify_muted() -> Answer {
    Answer::said("Not sent: notifications are muted for this project.")
}

/// `notify_person` held back by its rate guard.
pub fn notify_rate_limited(why: &str) -> Answer {
    Refusal(format!("Not sent: {why}")).into()
}
