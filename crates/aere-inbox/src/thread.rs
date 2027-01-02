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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) enum ReportState {
    #[default]
    None,
    Told,
    After,
    AfterTold,
    Done,
    ToldDone,
    AfterDone,
    AfterToldDone,
}
impl ReportState {
    fn from_flags(has_reported: bool, is_after_report: bool, is_done: bool) -> Self {
        match (has_reported, is_after_report, is_done) {
            (false, false, false) => Self::None,
            (true, false, false) => Self::Told,
            (false, true, false) => Self::After,
            (true, true, false) => Self::AfterTold,
            (false, false, true) => Self::Done,
            (true, false, true) => Self::ToldDone,
            (false, true, true) => Self::AfterDone,
            (true, true, true) => Self::AfterToldDone,
        }
    }
    fn has_reported(self) -> bool {
        matches!(
            self,
            Self::Told | Self::AfterTold | Self::ToldDone | Self::AfterToldDone
        )
    }
    fn is_after_report(self) -> bool {
        matches!(
            self,
            Self::After | Self::AfterTold | Self::AfterDone | Self::AfterToldDone
        )
    }
    fn is_done(self) -> bool {
        matches!(
            self,
            Self::Done | Self::ToldDone | Self::AfterDone | Self::AfterToldDone
        )
    }
    fn with_has_reported(self, value: bool) -> Self {
        Self::from_flags(value, self.is_after_report(), self.is_done())
    }
    fn with_after_report(self) -> Self {
        Self::from_flags(self.has_reported(), true, self.is_done())
    }
    fn with_done(self, is_done: bool) -> Self {
        Self::from_flags(self.has_reported(), self.is_after_report(), is_done)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) enum Outcome {
    #[default]
    Clear,
    Failed,
    Resolved,
    FailedResolved,
}
impl Outcome {
    fn is_failed(self) -> bool {
        matches!(self, Self::Failed | Self::FailedResolved)
    }
    fn is_resolved(self) -> bool {
        matches!(self, Self::Resolved | Self::FailedResolved)
    }
    fn with_failed(self, failed: bool) -> Self {
        match (self.is_resolved(), failed) {
            (false, false) => Self::Clear,
            (false, true) => Self::Failed,
            (true, false) => Self::Resolved,
            (true, true) => Self::FailedResolved,
        }
    }
    fn with_resolved(self, resolved: bool) -> Self {
        match (resolved, self.is_failed()) {
            (false, false) => Self::Clear,
            (false, true) => Self::Failed,
            (true, _) => Self::Resolved,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
enum Visibility {
    #[default]
    Visible,
    Hidden,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
enum TurnFlags {
    #[default]
    None,
    ForPerson,
    TookOver,
    ForPersonTookOver,
}
impl TurnFlags {
    fn new(is_for_person: bool, took_over: bool) -> Self {
        match (is_for_person, took_over) {
            (false, false) => Self::None,
            (true, false) => Self::ForPerson,
            (false, true) => Self::TookOver,
            (true, true) => Self::ForPersonTookOver,
        }
    }
    fn is_for_person(self) -> bool {
        matches!(self, Self::ForPerson | Self::ForPersonTookOver)
    }
    fn took_over(self) -> bool {
        matches!(self, Self::TookOver | Self::ForPersonTookOver)
    }
    fn take_took_over(&mut self) -> bool {
        let had = self.took_over();
        if had {
            *self = if self.is_for_person() {
                Self::ForPerson
            } else {
                Self::None
            };
        }
        had
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
enum Activity {
    #[default]
    Idle,
    InStep,
    OwnTurn,
    OwnTurnInStep,
}
impl Activity {
    fn is_in_own_turn(self) -> bool {
        matches!(self, Self::OwnTurn | Self::OwnTurnInStep)
    }
    fn is_in_step(self) -> bool {
        matches!(self, Self::InStep | Self::OwnTurnInStep)
    }
    fn with_own_turn(self, own: bool) -> Self {
        match (own, self.is_in_step()) {
            (false, false) => Self::Idle,
            (false, true) => Self::InStep,
            (true, false) => Self::OwnTurn,
            (true, true) => Self::OwnTurnInStep,
        }
    }
    fn with_in_step(self, in_step: bool) -> Self {
        match (self.is_in_own_turn(), in_step) {
            (false, false) => Self::Idle,
            (false, true) => Self::InStep,
            (true, false) => Self::OwnTurn,
            (true, true) => Self::OwnTurnInStep,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
enum OnScreen {
    #[default]
    Off,
    On,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
enum HoldReport {
    #[default]
    None,
    SaidMore,
    Reported,
    ReportedMore,
}
impl HoldReport {
    fn had_reported(self) -> bool {
        matches!(self, Self::Reported | Self::ReportedMore)
    }
    fn said_more(self) -> bool {
        matches!(self, Self::SaidMore | Self::ReportedMore)
    }
    fn with_had_reported(self, value: bool) -> Self {
        match (value, self.said_more()) {
            (false, false) => Self::None,
            (false, true) => Self::SaidMore,
            (true, false) => Self::Reported,
            (true, true) => Self::ReportedMore,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
enum HoldStatus {
    #[default]
    Current,
    Overdue,
    Stopped,
    OverdueStopped,
}
impl HoldStatus {
    fn is_overdue(self) -> bool {
        matches!(self, Self::Overdue | Self::OverdueStopped)
    }
    fn is_stopped(self) -> bool {
        matches!(self, Self::Stopped | Self::OverdueStopped)
    }
    fn with_overdue(self) -> Self {
        if self.is_stopped() {
            Self::OverdueStopped
        } else {
            Self::Overdue
        }
    }
    fn with_stopped(self) -> Self {
        if self.is_overdue() {
            Self::OverdueStopped
        } else {
            Self::Stopped
        }
    }
    fn without_stopped(self) -> Self {
        if self.is_overdue() {
            Self::Overdue
        } else {
            Self::Current
        }
    }
}
#[derive(Clone, Default)]
pub(crate) struct Hold {
    report: HoldReport,
    status: HoldStatus,
    since: Duration,
    settles_at: Option<Duration>,
}
impl Hold {
    fn from_saved(is_overdue: bool, had_reported: bool, said_more: bool, is_stopped: bool) -> Self {
        let report = match (had_reported, said_more) {
            (false, false) => HoldReport::None,
            (false, true) => HoldReport::SaidMore,
            (true, false) => HoldReport::Reported,
            (true, true) => HoldReport::ReportedMore,
        };
        let status = match (is_overdue, is_stopped) {
            (false, false) => HoldStatus::Current,
            (true, false) => HoldStatus::Overdue,
            (false, true) => HoldStatus::Stopped,
            (true, true) => HoldStatus::OverdueStopped,
        };
        Self {
            report,
            status,
            since: Duration::ZERO,
            settles_at: None,
        }
    }
}
#[derive(Clone, Copy, Default, Serialize, Deserialize)]
#[serde(transparent)]
struct Flag(bool);
#[derive(Serialize, Deserialize)]
struct HoldWire {
    is_overdue: Flag,
    had_reported: Flag,
    said_more: Flag,
    #[serde(default)]
    is_stopped: Flag,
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
    report: ReportState,
    outcome: Outcome,
    visibility: Visibility,
    pub tasks: u32,
    pub hold: Option<Hold>,
    turn_flags: TurnFlags,
    /// Its latest answer in this turn, until it was told.
    pub words: Option<String>,
    activity: Activity,
    last_sign: Duration,
    on_screen: OnScreen,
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
            report: ReportState::None,
            outcome: Outcome::Clear,
            visibility: Visibility::Visible,
            tasks: 0,
            hold: None,
            turn_flags: TurnFlags::None,
            words: None,
            activity: Activity::Idle,
            last_sign: Duration::ZERO,
            on_screen: OnScreen::Off,
            phrase: None,
            reported_at: VecDeque::new(),
            last_report: None,
        }
    }

    pub(crate) fn is_after_report(&self) -> bool {
        self.report.is_after_report()
    }

    pub(crate) fn has_reported(&self) -> bool {
        self.report.has_reported()
    }

    pub(crate) fn set_resolved(&mut self, is: bool) {
        self.outcome = self.outcome.with_resolved(is);
    }

    pub(crate) fn is_resolved(&self) -> bool {
        self.outcome.is_resolved()
    }

    pub(crate) fn has_failed(&self) -> bool {
        self.outcome.is_failed()
    }

    pub(crate) fn is_hidden(&self) -> bool {
        self.visibility == Visibility::Hidden
    }

    pub(crate) fn set_hidden(&mut self, is_hidden: bool) {
        self.visibility = if is_hidden {
            Visibility::Hidden
        } else {
            Visibility::Visible
        };
    }

    pub(crate) fn is_for_person(&self) -> bool {
        self.turn_flags.is_for_person()
    }

    pub(crate) fn is_in_own_turn(&self) -> bool {
        self.activity.is_in_own_turn()
    }

    pub(crate) fn is_on_screen(&self) -> bool {
        self.on_screen == OnScreen::On
    }

    pub(crate) fn set_on_screen(&mut self, is: bool) {
        self.on_screen = if is { OnScreen::On } else { OnScreen::Off };
    }

    pub(crate) fn set_failed(&mut self, failed: bool) {
        self.outcome = self.outcome.with_failed(failed);
    }

    pub(crate) fn take_failed(&mut self) -> bool {
        let failed = self.outcome.is_failed();
        self.outcome = self.outcome.with_failed(false);
        failed
    }

    pub(crate) fn include_done(&mut self, is_done: bool) {
        if is_done {
            self.report = self.report.with_done(true);
        }
    }

    pub(crate) fn take_done(&mut self) -> bool {
        let was = self.report.is_done();
        self.report = self.report.with_done(false);
        was
    }

    pub(crate) fn take_took_over(&mut self) -> bool {
        self.turn_flags.take_took_over()
    }

    fn take_has_reported(&mut self) -> bool {
        let had = self.report.has_reported();
        self.report = self.report.with_has_reported(false);
        had
    }

    fn include_has_reported(&mut self) {
        self.report = self.report.with_has_reported(true);
    }

    /// A turn runs or waits to, or work goes on in the background.
    pub fn is_at_work(&self) -> bool {
        self.turn != Turn::None
            || self
                .hold
                .as_ref()
                .is_some_and(|hold| !hold.status.is_overdue())
    }

    pub fn turn_started(&mut self, for_person: bool) {
        self.turn = Turn::Running;
        self.turn_flags = TurnFlags::new(for_person, self.hold.take().is_some());
        self.report = ReportState::None;
        self.outcome = Outcome::Clear;
        self.words = None;
        self.phrase = None;
    }

    pub fn reported(&mut self, is_done: bool) {
        self.report = self.report.with_done(is_done).with_after_report();
        // The report has what was said before it, and not what is said after it.
        self.words = None;
        if let Some(hold) = &mut self.hold {
            hold.report = HoldReport::Reported;
        } else {
            self.include_has_reported();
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
                hold.report = if hold.report.had_reported() {
                    HoldReport::ReportedMore
                } else {
                    HoldReport::SaidMore
                };
                true
            }
            None => false,
        }
    }

    pub fn sign(&mut self, now: Duration, in_step: bool) {
        self.last_sign = now;
        self.activity = self.activity.with_in_step(in_step);
    }

    /// The turn is over with commands still running: what there is to say waits.
    pub fn hold(&mut self, now: Duration) {
        let had_reported = self.take_has_reported();
        self.hold = Some(Hold {
            report: if had_reported {
                HoldReport::Reported
            } else {
                HoldReport::None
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
        self.activity = self.activity.with_own_turn(in_own_turn);
        self.last_sign = now;
        if self.turn == Turn::None
            && let Some(hold) = &mut self.hold
        {
            hold.settles_at = (tasks == 0 && !in_own_turn).then(|| now + SETTLE);
            // It goes on after all.
            if in_own_turn {
                hold.status = hold.status.without_stopped();
            }
        }
        is_new
    }

    pub fn work_stopped(&mut self, in_turn: bool) {
        if in_turn {
            self.report = self.report.with_done(false);
        }
        // A command that runs on wasn't stopped with the turn.
        let is_stopped = !in_turn || self.tasks == 0;
        if is_stopped && let Some(hold) = &mut self.hold {
            hold.status = hold.status.with_stopped();
        }
    }

    fn goes_stale_at(&self) -> Duration {
        let limit = if self.activity.is_in_step() {
            MAX_BACKGROUND
        } else {
            STALE
        };
        self.last_sign + limit
    }

    /// When [`Thread::pass`] has something to do.
    pub fn wakes_at(&self) -> Option<Duration> {
        let hold = self.hold.as_ref().filter(|_| self.turn == Turn::None)?;
        let is_waiting_for_tasks = self.tasks > 0 && !hold.status.is_overdue();
        [
            self.activity.is_in_own_turn().then(|| self.goes_stale_at()),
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
        if self.activity.is_in_own_turn() && self.goes_stale_at() <= now {
            self.background(now, self.tasks, false);
        }
        let hold = self.hold.as_mut()?;
        if hold.settles_at.is_some_and(|at| at <= now) {
            return self.end_hold(Left::Nothing);
        }
        if self.tasks > 0 && !hold.status.is_overdue() && hold.since + MAX_BACKGROUND <= now {
            hold.status = hold.status.with_overdue();
            let told = hold.report.had_reported() && !hold.report.said_more();
            self.report = self
                .report
                .with_has_reported(self.report.has_reported() || told);
            return Some(Left::Running);
        }
        None
    }

    /// It was told that something still runs, or a report said so. The end of that is news of its own.
    pub fn goes_on(&mut self) {
        if self.hold.is_none() {
            return;
        }
        let had_reported = self.take_has_reported();
        if let Some(hold) = &mut self.hold {
            hold.report = hold
                .report
                .with_had_reported(hold.report.had_reported() || had_reported);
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
        self.activity = self.activity.with_own_turn(false);
    }

    fn end_hold(&mut self, left: Left) -> Option<Left> {
        let hold = self.hold.take()?;
        let left = match hold.status.is_stopped() {
            true => Left::ByPerson,
            false => left,
        };
        // The report said it all, unless the agent said more, or what it ran was cut off. (Of one that is overdue the coordinator knows that
        // its turn ended.)
        let is_told =
            hold.report.had_reported() || hold.status.is_stopped() && hold.status.is_overdue();
        let had_reported = self.report.has_reported()
            || is_told && !hold.report.said_more() && left != Left::Stopped;
        self.report = self.report.with_has_reported(had_reported);
        Some(left)
    }

    /// As the list of threads shows it.
    pub fn standing(&self, is_asking: bool, last: Option<News>) -> Standing {
        let had_reported = self
            .hold
            .as_ref()
            .is_some_and(|hold| hold.report.had_reported());
        if is_asking {
            Standing::Waiting
        } else if self.is_at_work() {
            Standing::Working
        } else if self.outcome.is_failed() {
            Standing::Failed
        } else if self.outcome.is_resolved() {
            Standing::Finished
        } else {
            match last {
                Some(News::Failed) => Standing::Failed,
                Some(News::Reported) => Standing::Reported,
                None | Some(News::Artifact) if self.report.has_reported() || had_reported => {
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
    has_reported: Flag,
    is_after_report: Flag,
    is_done: Flag,
    has_failed: Flag,
    is_resolved: Flag,
    is_hidden: Flag,
    tasks: u32,
    hold: Option<HoldWire>,
    took_over: Flag,
    is_for_person: Flag,
    words: Option<String>,
}

impl Serialize for Thread {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        ThreadWire {
            about: self.about.clone(),
            turn: self.turn,
            has_reported: Flag(self.report.has_reported()),
            is_after_report: Flag(self.report.is_after_report()),
            is_done: Flag(self.report.is_done()),
            has_failed: Flag(self.outcome.is_failed()),
            is_resolved: Flag(self.outcome.is_resolved()),
            is_hidden: Flag(self.visibility == Visibility::Hidden),
            tasks: self.tasks,
            hold: self.hold.as_ref().map(|hold| HoldWire {
                is_overdue: Flag(hold.status.is_overdue()),
                had_reported: Flag(hold.report.had_reported()),
                said_more: Flag(hold.report.said_more()),
                is_stopped: Flag(hold.status.is_stopped()),
            }),
            took_over: Flag(self.turn_flags.took_over()),
            is_for_person: Flag(self.turn_flags.is_for_person()),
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
            report: ReportState::from_flags(
                wire.has_reported.0,
                wire.is_after_report.0,
                wire.is_done.0,
            ),
            outcome: match (wire.has_failed.0, wire.is_resolved.0) {
                (false, false) => Outcome::Clear,
                (true, false) => Outcome::Failed,
                (false, true) => Outcome::Resolved,
                (true, true) => Outcome::FailedResolved,
            },
            visibility: if wire.is_hidden.0 {
                Visibility::Hidden
            } else {
                Visibility::Visible
            },
            tasks: wire.tasks,
            hold: wire.hold.map(|hold| {
                Hold::from_saved(
                    hold.is_overdue.0,
                    hold.had_reported.0,
                    hold.said_more.0,
                    hold.is_stopped.0,
                )
            }),
            turn_flags: TurnFlags::new(wire.is_for_person.0, wire.took_over.0),
            words: wire.words,
            activity: Activity::Idle,
            last_sign: Duration::ZERO,
            on_screen: OnScreen::Off,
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
        assert!(thread.has_reported() && thread.is_after_report());
        assert!(thread.take_done() && thread.is_for_person());
        let hold = thread.hold.expect("hold");
        assert!(hold.status.is_overdue() && hold.status.is_stopped());
        assert!(hold.report.had_reported() && !hold.report.said_more());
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
