//! How one thread stands, and when it is really done.
//!
//! An agent that leaves a command running ends its turn at once, and begins one of its own when the command is over. Such a thread
//! isn't finished: what there is to say about it waits until the command, and what the agent does about it, are over.

use std::collections::VecDeque;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::note::Origin;
use crate::text::single_line;
use crate::{Phrase, Standing};

/// After the last command: how long the agent has to begin a turn about it.
pub(crate) const SETTLE: Duration = Duration::from_secs(8);
/// A command that never ends (a server) keeps its thread at work for so long.
pub(crate) const MAX_BACKGROUND: Duration = Duration::from_secs(15 * 60);
/// The end of a turn that an agent began by itself can get lost: without a sign for so long it counts as over.
pub(crate) const STALE: Duration = Duration::from_secs(60);
/// Of what a thread said last.
pub(crate) const WORDS: usize = 600;

/// What there is to know about a thread that starts.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct About {
    /// 3 for "t3".
    pub number: u32,
    pub title: String,
    /// Which agent it is ("claude"), and what people call it.
    pub agent: String,
    pub agent_name: String,
    pub origin: Origin,
}

impl About {
    pub(crate) fn fitted(self) -> Self {
        Self {
            title: title(&self.title),
            agent: single_line(&self.agent, 40),
            agent_name: single_line(&self.agent_name, 40),
            ..self
        }
    }

    /// "t3 · Fix the export button".
    pub(crate) fn label(&self) -> String {
        format!("t{} \u{B7} {}", self.number, self.title)
    }
}

pub(crate) fn title(title: &str) -> String {
    let title = single_line(title, 80);
    if title.is_empty() {
        "A thread".into()
    } else {
        title
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub(crate) enum Turn {
    #[default]
    None,
    /// It has a message and waits for its turn to run.
    Queued,
    Running,
}

/// What the turn reported. Independent facts, kept together as they stand.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Report {
    /// It reported in this turn: the end of it needs no card.
    pub(crate) has_reported: bool,
    /// The same, also when it went on after the report.
    pub(crate) is_after_report: bool,
    /// It said with its report that it is done.
    pub(crate) is_done: bool,
}

/// How the latest turn ended and whether the thread is hidden.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Outcome {
    pub(crate) has_failed: bool,
    pub(crate) is_resolved: bool,
    /// Its deletion can still be undone.
    pub(crate) is_hidden: bool,
}

/// What the turn took over and whether it is the person's.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct TurnFlags {
    /// This turn began while there still was something to say about the background: its end says it.
    pub(crate) took_over: bool,
    /// The person wrote the message it works on.
    pub(crate) is_for_person: bool,
}

/// Facts that live only while the engine runs.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Runtime {
    /// It is in a turn it began by itself.
    pub(crate) is_in_own_turn: bool,
    /// The last sign of life was inside a step.
    pub(crate) is_in_step: bool,
    pub(crate) is_on_screen: bool,
}

/// Its turn is over, and something it started isn't.
#[derive(Clone, Default)]
pub(crate) struct Hold {
    status: HoldStatus,
    report: HoldReport,
    since: Duration,
    settles_at: Option<Duration>,
}

#[derive(Clone, Copy, Default)]
struct HoldStatus {
    /// It took longer than [`MAX_BACKGROUND`]. The coordinator was told that much, and hears again when it ends.
    is_overdue: bool,
    /// The person stopped what it still did. That is no news to them, the turn before it still is.
    is_stopped: bool,
}

#[derive(Clone, Copy, Default)]
struct HoldReport {
    /// The turn reported: only what the agent says after it is worth another note.
    had_reported: bool,
    said_more: bool,
}

/// A flag in the saved JSON shape; the runtime keeps ordinary facts.
#[derive(Clone, Copy, Default, Serialize, Deserialize)]
#[serde(transparent)]
struct WireBool(bool);

#[derive(Serialize, Deserialize)]
struct HoldWire {
    is_overdue: WireBool,
    had_reported: WireBool,
    said_more: WireBool,
    #[serde(default)]
    is_stopped: WireBool,
}

/// What a thread that is done left in the background.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Left {
    Nothing,
    Running,
    /// Ended with the agent's program.
    Stopped,
    ByPerson,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum News {
    Started,
    Reported,
    Ended,
    Failed,
    Artifact,
}

#[derive(Clone)]
pub(crate) struct Thread {
    pub about: About,
    pub turn: Turn,
    pub(crate) report: Report,
    pub(crate) outcome: Outcome,
    pub(crate) turn_flags: TurnFlags,
    pub(crate) runtime: Runtime,
    pub tasks: u32,
    pub hold: Option<Hold>,
    /// Its latest answer in this turn, until it was told.
    pub words: Option<String>,
    last_sign: Duration,
    pub phrase: Option<Phrase>,
    pub reported_at: VecDeque<Duration>,
    /// And whether it was stuck then.
    pub last_report: Option<(Duration, String, bool)>,
}

impl Thread {
    pub fn new(about: About) -> Self {
        Self {
            about,
            turn: Turn::None,
            report: Report::default(),
            outcome: Outcome::default(),
            turn_flags: TurnFlags::default(),
            runtime: Runtime::default(),
            tasks: 0,
            hold: None,
            words: None,
            last_sign: Duration::ZERO,
            phrase: None,
            reported_at: VecDeque::new(),
            last_report: None,
        }
    }

    /// A turn runs or waits to, or work goes on in the background.
    pub fn is_at_work(&self) -> bool {
        self.turn != Turn::None
            || self
                .hold
                .as_ref()
                .is_some_and(|hold| !hold.status.is_overdue)
    }

    pub fn turn_started(&mut self, for_person: bool) {
        self.turn = Turn::Running;
        self.turn_flags = TurnFlags {
            took_over: self.hold.take().is_some(),
            is_for_person: for_person,
        };
        self.report = Report::default();
        self.outcome.has_failed = false;
        self.outcome.is_resolved = false;
        self.words = None;
        self.phrase = None;
    }

    pub fn reported(&mut self, is_done: bool) {
        self.report.is_done = is_done;
        self.report.is_after_report = true;
        // The report has what was said before it, and not what is said after it.
        self.words = None;
        if let Some(hold) = &mut self.hold {
            hold.report.had_reported = true;
            hold.report.said_more = false;
        } else {
            self.report.has_reported = true;
        }
    }

    /// Whether this has to outlive a restart: a turn that is cut off is told as that, whatever it said.
    pub fn said(&mut self, now: Duration, words: &str) -> bool {
        self.last_sign = now;
        let words = single_line(words, WORDS);
        if words.is_empty() {
            return false;
        }
        self.words = Some(words);
        match &mut self.hold {
            Some(hold) => {
                hold.report.said_more = true;
                true
            }
            None => false,
        }
    }

    pub fn sign(&mut self, now: Duration, in_step: bool) {
        self.last_sign = now;
        self.runtime.is_in_step = in_step;
    }

    /// The turn is over with commands still running: what there is to say waits.
    pub fn hold(&mut self, now: Duration) {
        self.hold = Some(Hold {
            report: HoldReport {
                had_reported: std::mem::take(&mut self.report.has_reported),
                said_more: false,
            },
            since: now,
            ..Hold::default()
        });
    }

    /// The agent said what it still does outside a turn that was asked for.
    /// Whether this has to outlive a restart.
    pub fn background(&mut self, now: Duration, tasks: u32, in_own_turn: bool) -> bool {
        let is_new = self.tasks != tasks;
        self.tasks = tasks;
        self.runtime.is_in_own_turn = in_own_turn;
        self.last_sign = now;
        if self.turn == Turn::None
            && let Some(hold) = &mut self.hold
        {
            hold.settles_at = (tasks == 0 && !in_own_turn).then(|| now + SETTLE);
            // It goes on after all.
            hold.status.is_stopped &= !in_own_turn;
        }
        is_new
    }

    pub fn work_stopped(&mut self, in_turn: bool) {
        self.report.is_done &= !in_turn;
        // A command that runs on wasn't stopped with the turn.
        if let Some(hold) = &mut self.hold {
            hold.status.is_stopped |= !in_turn || self.tasks == 0;
        }
    }

    fn goes_stale_at(&self) -> Duration {
        let limit = if self.runtime.is_in_step {
            MAX_BACKGROUND
        } else {
            STALE
        };
        self.last_sign + limit
    }

    /// When [`Thread::pass`] has something to do.
    pub fn wakes_at(&self) -> Option<Duration> {
        let hold = self.hold.as_ref().filter(|_| self.turn == Turn::None)?;
        let is_waiting_for_tasks = self.tasks > 0 && !hold.status.is_overdue;
        [
            self.runtime.is_in_own_turn.then(|| self.goes_stale_at()),
            hold.settles_at,
            is_waiting_for_tasks.then(|| hold.since + MAX_BACKGROUND),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    /// It is `now`. `Some`: there is something to say about what it left in the background.
    pub fn pass(&mut self, now: Duration) -> Option<Left> {
        if self.wakes_at().is_none_or(|at| at > now) {
            return None;
        }
        if self.runtime.is_in_own_turn && self.goes_stale_at() <= now {
            self.background(now, self.tasks, false);
        }
        let hold = self.hold.as_mut()?;
        if hold.settles_at.is_some_and(|at| at <= now) {
            return self.end_hold(Left::Nothing);
        }
        if self.tasks > 0 && !hold.status.is_overdue && hold.since + MAX_BACKGROUND <= now {
            hold.status.is_overdue = true;
            self.report.has_reported |= hold.report.had_reported && !hold.report.said_more;
            return Some(Left::Running);
        }
        None
    }

    /// It was told that something still runs, or a report said so. The end of that is news of its own.
    pub fn goes_on(&mut self) {
        if let Some(hold) = &mut self.hold {
            hold.report.had_reported |= std::mem::take(&mut self.report.has_reported);
        }
    }

    /// The agent's program ended without anything going wrong. `Some`: with it ended what it ran.
    pub fn rested(&mut self) -> Option<Left> {
        // Nobody said how its turn ended. That is told too.
        let was_running = self.turn == Turn::Running;
        let left = if self.tasks > 0 {
            if was_running {
                self.hold(self.last_sign);
            }
            Left::Stopped
        } else {
            Left::Nothing
        };
        let left = self.end_hold(left);
        self.program_ended();
        left.or(was_running.then_some(Left::Nothing))
    }

    pub fn program_ended(&mut self) {
        self.turn = Turn::None;
        self.hold = None;
        self.tasks = 0;
        self.runtime.is_in_own_turn = false;
    }

    fn end_hold(&mut self, left: Left) -> Option<Left> {
        let hold = self.hold.take()?;
        let left = match hold.status.is_stopped {
            true => Left::ByPerson,
            false => left,
        };
        // The report said it all, unless the agent said more, or what it ran was cut off. (Of one that is overdue the coordinator knows that
        // its turn ended.)
        let is_told = hold.report.had_reported || hold.status.is_stopped && hold.status.is_overdue;
        self.report.has_reported |= is_told && !hold.report.said_more && left != Left::Stopped;
        Some(left)
    }

    /// As the list of threads shows it.
    pub fn standing(&self, is_asking: bool, last: Option<News>) -> Standing {
        let had_reported = self
            .hold
            .as_ref()
            .is_some_and(|hold| hold.report.had_reported);
        if is_asking {
            Standing::Waiting
        } else if self.is_at_work() {
            Standing::Working
        } else if self.outcome.has_failed {
            Standing::Failed
        } else if self.outcome.is_resolved {
            Standing::Finished
        } else {
            match last {
                Some(News::Failed) => Standing::Failed,
                Some(News::Reported) => Standing::Reported,
                None | Some(News::Artifact) if self.report.has_reported || had_reported => {
                    Standing::Reported
                }
                _ => Standing::Paused,
            }
        }
    }
}

#[derive(Serialize, Deserialize)]
struct ThreadWire {
    about: About,
    turn: Turn,
    has_reported: WireBool,
    is_after_report: WireBool,
    is_done: WireBool,
    has_failed: WireBool,
    is_resolved: WireBool,
    is_hidden: WireBool,
    tasks: u32,
    hold: Option<HoldWire>,
    took_over: WireBool,
    is_for_person: WireBool,
    words: Option<String>,
}

impl Serialize for Thread {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        ThreadWire {
            about: self.about.clone(),
            turn: self.turn,
            has_reported: WireBool(self.report.has_reported),
            is_after_report: WireBool(self.report.is_after_report),
            is_done: WireBool(self.report.is_done),
            has_failed: WireBool(self.outcome.has_failed),
            is_resolved: WireBool(self.outcome.is_resolved),
            is_hidden: WireBool(self.outcome.is_hidden),
            tasks: self.tasks,
            hold: self.hold.as_ref().map(|hold| HoldWire {
                is_overdue: WireBool(hold.status.is_overdue),
                had_reported: WireBool(hold.report.had_reported),
                said_more: WireBool(hold.report.said_more),
                is_stopped: WireBool(hold.status.is_stopped),
            }),
            took_over: WireBool(self.turn_flags.took_over),
            is_for_person: WireBool(self.turn_flags.is_for_person),
            words: self.words.clone(),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Thread {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        ThreadWire::deserialize(deserializer).map(|wire| Thread {
            about: wire.about,
            turn: wire.turn,
            report: Report {
                has_reported: wire.has_reported.0,
                is_after_report: wire.is_after_report.0,
                is_done: wire.is_done.0,
            },
            outcome: Outcome {
                has_failed: wire.has_failed.0,
                is_resolved: wire.is_resolved.0,
                is_hidden: wire.is_hidden.0,
            },
            turn_flags: TurnFlags {
                took_over: wire.took_over.0,
                is_for_person: wire.is_for_person.0,
            },
            runtime: Runtime::default(),
            tasks: wire.tasks,
            hold: wire.hold.map(|hold| Hold {
                status: HoldStatus {
                    is_overdue: hold.is_overdue.0,
                    is_stopped: hold.is_stopped.0,
                },
                report: HoldReport {
                    had_reported: hold.had_reported.0,
                    said_more: hold.said_more.0,
                },
                since: Duration::ZERO,
                settles_at: None,
            }),
            words: wire.words,
            last_sign: Duration::ZERO,
            phrase: None,
            reported_at: VecDeque::new(),
            last_report: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_thread_json_round_trips_unchanged() {
        let old = r#"{
            "about": {"number":3,"title":"Fix","agent":"claude","agent_name":"Claude Code","origin":"Coordinator"},
            "turn":"Running",
            "has_reported":true,
            "is_after_report":true,
            "is_done":true,
            "has_failed":false,
            "is_resolved":false,
            "is_hidden":false,
            "tasks":2,
            "hold":{"is_overdue":true,"had_reported":true,"said_more":false,"is_stopped":true},
            "took_over":true,
            "is_for_person":true,
            "words":"hello"
        }"#;
        let thread: Thread = serde_json::from_str(old).expect("old thread");
        let back = serde_json::to_value(&thread).expect("serialize");
        let expected: serde_json::Value = serde_json::from_str(old).expect("json");
        assert_eq!(back, expected);
        assert!(thread.report.has_reported && thread.report.is_after_report);
        assert!(thread.report.is_done && thread.turn_flags.is_for_person);
        let hold = thread.hold.expect("hold");
        assert!(hold.status.is_overdue && hold.status.is_stopped);
        assert!(hold.report.had_reported && !hold.report.said_more);
    }

    #[test]
    fn every_old_flag_combination_reads_back_the_same() {
        for bits in 0..256u16 {
            let flag = |n: u8| bits & (1 << n) != 0;
            let old = serde_json::json!({
                "about": {"number":1,"title":"T","agent":"claude","agent_name":"Claude","origin":"Coordinator"},
                "turn":"None",
                "has_reported": flag(0),
                "is_after_report": flag(1),
                "is_done": flag(2),
                "has_failed": flag(3),
                "is_resolved": flag(4),
                "is_hidden": flag(5),
                "tasks": 0,
                "hold": null,
                "took_over": flag(6),
                "is_for_person": flag(7),
                "words": null
            });
            let thread: Thread = serde_json::from_value(old.clone()).expect("thread");
            let back = serde_json::to_value(&thread).expect("back");
            assert_eq!(back, old);
        }
    }

    #[test]
    fn old_hold_json_without_is_stopped_stays_compatible() {
        let old = r#"{"is_overdue":false,"had_reported":false,"said_more":true}"#;
        let hold: HoldWire = serde_json::from_str(old).expect("old hold");
        assert!(!hold.is_overdue.0 && !hold.is_stopped.0);
        assert!(hold.said_more.0);
        let back = serde_json::to_value(&hold).expect("back");
        assert_eq!(
            back,
            serde_json::json!({"is_overdue":false,"had_reported":false,"said_more":true,"is_stopped":false})
        );
    }
}
