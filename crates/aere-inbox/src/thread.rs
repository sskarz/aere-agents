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

/// Its turn is over, and something it started isn't.
#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct Hold {
    /// It took longer than [`MAX_BACKGROUND`]. The coordinator was told that much, and hears again when it ends.
    is_overdue: bool,
    /// The turn reported: only what the agent says after it is worth another note.
    had_reported: bool,
    said_more: bool,
    /// The person stopped what it still did. That is no news to them, the turn before it still is.
    #[serde(default)]
    is_stopped: bool,
    #[serde(skip)]
    since: Duration,
    #[serde(skip)]
    settles_at: Option<Duration>,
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

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Thread {
    pub about: About,
    pub turn: Turn,
    /// It reported in this turn: the end of it needs no card.
    pub has_reported: bool,
    /// The same, also when it went on after the report.
    pub is_after_report: bool,
    /// It said with its report that it is done.
    pub is_done: bool,
    pub has_failed: bool,
    pub is_resolved: bool,
    /// Its deletion can still be undone.
    pub is_hidden: bool,
    pub tasks: u32,
    pub hold: Option<Hold>,
    /// This turn began while there still was something to say about the background: its end says it.
    pub took_over: bool,
    /// The person wrote the message it works on.
    pub is_for_person: bool,
    /// Its latest answer in this turn, until it was told.
    pub words: Option<String>,
    #[serde(skip)]
    pub is_in_own_turn: bool,
    #[serde(skip)]
    is_in_step: bool,
    #[serde(skip)]
    last_sign: Duration,
    #[serde(skip)]
    pub is_on_screen: bool,
    #[serde(skip)]
    pub phrase: Option<Phrase>,
    #[serde(skip)]
    pub reported_at: VecDeque<Duration>,
    #[serde(skip)]
    /// And whether it was stuck then.
    pub last_report: Option<(Duration, String, bool)>,
}

impl Thread {
    pub fn new(about: About) -> Self {
        Self {
            about,
            turn: Turn::None,
            has_reported: false,
            is_after_report: false,
            is_done: false,
            has_failed: false,
            is_resolved: false,
            is_hidden: false,
            tasks: 0,
            hold: None,
            took_over: false,
            is_for_person: false,
            words: None,
            is_in_own_turn: false,
            is_in_step: false,
            last_sign: Duration::ZERO,
            is_on_screen: false,
            phrase: None,
            reported_at: VecDeque::new(),
            last_report: None,
        }
    }

    /// A turn runs or waits to, or work goes on in the background.
    pub fn is_at_work(&self) -> bool {
        self.turn != Turn::None || self.hold.as_ref().is_some_and(|hold| !hold.is_overdue)
    }

    pub fn turn_started(&mut self, for_person: bool) {
        self.turn = Turn::Running;
        self.took_over = self.hold.take().is_some();
        self.is_for_person = for_person;
        self.has_reported = false;
        self.is_after_report = false;
        self.is_done = false;
        self.has_failed = false;
        self.is_resolved = false;
        self.words = None;
        self.phrase = None;
    }

    pub fn reported(&mut self, is_done: bool) {
        self.is_done = is_done;
        self.is_after_report = true;
        // The report has what was said before it, and not what is said after it.
        self.words = None;
        if let Some(hold) = &mut self.hold {
            hold.had_reported = true;
            hold.said_more = false;
        } else {
            self.has_reported = true;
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
                hold.said_more = true;
                true
            }
            None => false,
        }
    }

    pub fn sign(&mut self, now: Duration, in_step: bool) {
        self.last_sign = now;
        self.is_in_step = in_step;
    }

    /// The turn is over with commands still running: what there is to say waits.
    pub fn hold(&mut self, now: Duration) {
        self.hold = Some(Hold {
            had_reported: std::mem::take(&mut self.has_reported),
            since: now,
            ..Hold::default()
        });
    }

    /// The agent said what it still does outside a turn that was asked for.
    /// Whether this has to outlive a restart.
    pub fn background(&mut self, now: Duration, tasks: u32, in_own_turn: bool) -> bool {
        let is_new = self.tasks != tasks;
        self.tasks = tasks;
        self.is_in_own_turn = in_own_turn;
        self.last_sign = now;
        if self.turn == Turn::None
            && let Some(hold) = &mut self.hold
        {
            hold.settles_at = (tasks == 0 && !in_own_turn).then(|| now + SETTLE);
            // It goes on after all.
            hold.is_stopped &= !in_own_turn;
        }
        is_new
    }

    pub fn work_stopped(&mut self, in_turn: bool) {
        self.is_done &= !in_turn;
        // A command that runs on wasn't stopped with the turn.
        if let Some(hold) = &mut self.hold {
            hold.is_stopped |= !in_turn || self.tasks == 0;
        }
    }

    fn goes_stale_at(&self) -> Duration {
        let limit = if self.is_in_step {
            MAX_BACKGROUND
        } else {
            STALE
        };
        self.last_sign + limit
    }

    /// When [`Thread::pass`] has something to do.
    pub fn wakes_at(&self) -> Option<Duration> {
        let hold = self.hold.as_ref().filter(|_| self.turn == Turn::None)?;
        let is_waiting_for_tasks = self.tasks > 0 && !hold.is_overdue;
        [
            self.is_in_own_turn.then(|| self.goes_stale_at()),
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
        if self.is_in_own_turn && self.goes_stale_at() <= now {
            self.background(now, self.tasks, false);
        }
        let hold = self.hold.as_mut()?;
        if hold.settles_at.is_some_and(|at| at <= now) {
            return self.end_hold(Left::Nothing);
        }
        if self.tasks > 0 && !hold.is_overdue && hold.since + MAX_BACKGROUND <= now {
            hold.is_overdue = true;
            self.has_reported |= hold.had_reported && !hold.said_more;
            return Some(Left::Running);
        }
        None
    }

    /// It was told that something still runs, or a report said so. The end of that is news of its own.
    pub fn goes_on(&mut self) {
        if let Some(hold) = &mut self.hold {
            hold.had_reported |= std::mem::take(&mut self.has_reported);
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
        self.is_in_own_turn = false;
    }

    fn end_hold(&mut self, left: Left) -> Option<Left> {
        let hold = self.hold.take()?;
        let left = match hold.is_stopped {
            true => Left::ByPerson,
            false => left,
        };
        // The report said it all, unless the agent said more, or what it ran was cut off. (Of one that is overdue the coordinator knows that
        // its turn ended.)
        let is_told = hold.had_reported || hold.is_stopped && hold.is_overdue;
        self.has_reported |= is_told && !hold.said_more && left != Left::Stopped;
        Some(left)
    }

    /// As the list of threads shows it.
    pub fn standing(&self, is_asking: bool, last: Option<News>) -> Standing {
        let had_reported = self.hold.as_ref().is_some_and(|hold| hold.had_reported);
        if is_asking {
            Standing::Waiting
        } else if self.is_at_work() {
            Standing::Working
        } else if self.has_failed {
            Standing::Failed
        } else if self.is_resolved {
            Standing::Finished
        } else {
            match last {
                Some(News::Failed) => Standing::Failed,
                Some(News::Reported) => Standing::Reported,
                None | Some(News::Artifact) if self.has_reported || had_reported => {
                    Standing::Reported
                }
                _ => Standing::Paused,
            }
        }
    }
}
