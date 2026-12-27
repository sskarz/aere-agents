//! Hours of random events, with the engine killed at any point: no note is lost and none is sent twice.
//!
//! A failure names its seed. `AERE_INBOX_SEED=<seed> cargo test -p aere-inbox random` runs that one alone.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use aere_inbox::{
    Chat, Do, Event, Inbox, MAX_NOTES, MAX_WITHOUT_PERSON, Press, Reported, Settled, Shown, Step,
    TurnEnd, Typed, Wants,
};
use aere_wire::{CardKind, Id, Question};

use crate::desk::{about, artifact, chance, choices, id, lines};

const THREADS: u32 = 5;

/// A small and well-known generator (splitmix64).
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, end: u32) -> u32 {
        u32::try_from(self.next() % u64::from(end)).expect("smaller than a u32")
    }

    fn one_in(&mut self, count: u32) -> bool {
        self.below(count) == 0
    }
}

/// What is written down in one stroke each: the inbox, and everything a step does with its number.
#[derive(Default)]
struct Disk {
    inbox: Vec<u8>,
    done: u64,
    /// Cards about something the coordinator has to hear of, that it didn't hear of yet, in their order.
    untold: Vec<(Id, String)>,
    /// Every report on a card.
    reports: BTreeSet<String>,
    /// Those the coordinator read by itself.
    read: BTreeSet<String>,
    answered: BTreeSet<String>,
    since_person: u32,
    is_busy: bool,
}

struct Run {
    random: Random,
    now: Duration,
    inbox: Inbox,
    disk: Disk,
    /// Counts what is said, so that every word of a thread is its own.
    count: u32,
    restarts: u64,
    /// Reports that were taken and written down.
    taken: Vec<(Id, String)>,
    /// The same, not written down yet.
    fresh: Option<(Id, String)>,
    asked: Vec<(Chat, String)>,
    /// Since the last message something about a hidden thread may have been left out.
    may_miss_hidden: bool,
    hidden: BTreeSet<Id>,
    /// This run deletes and hides threads.
    is_rough: bool,
    /// This one has nothing that takes a note away again: lines are only left out when there are too many.
    is_simple: bool,
    told: usize,
    /// Nothing is killed any more.
    is_winding_up: bool,
}

impl Run {
    fn new(seed: u64) -> Self {
        let mut run = Self {
            random: Random(seed),
            now: Duration::from_secs(50),
            inbox: Inbox::new("Website", 0, chance(0)),
            disk: Disk::default(),
            count: 0,
            restarts: 0,
            taken: Vec::new(),
            fresh: None,
            asked: Vec::new(),
            may_miss_hidden: false,
            hidden: BTreeSet::new(),
            is_rough: seed % 2 == 1,
            is_simple: seed.is_multiple_of(4),
            told: 0,
            is_winding_up: false,
        };
        run.disk.inbox = run.inbox.to_save().expect("it is new");
        run
    }

    fn word(&mut self, kind: &str) -> String {
        self.count += 1;
        format!("{kind}-{}-", self.count)
    }

    // MARK: The engine

    fn is_killed(&mut self) -> bool {
        !self.is_winding_up && self.random.one_in(150)
    }

    /// Whatever isn't on the disk is gone.
    fn restart(&mut self) {
        self.restarts += 1;
        self.fresh = None;
        self.disk.is_busy = false;
        self.now = Duration::from_secs(u64::from(self.random.below(100)));
        self.inbox = Inbox::open(
            self.now,
            &self.disk.inbox,
            self.disk.done,
            chance(self.restarts),
        )
        .expect("the engine wrote it itself");
    }

    /// Writes down and does, or is killed on the way.
    fn work(&mut self) {
        loop {
            if self.is_killed() {
                self.restart();
            }
            if let Some(bytes) = self.inbox.to_save() {
                self.disk.inbox = bytes;
                self.taken.extend(self.fresh.take());
            }
            if self.is_killed() {
                self.restart();
                continue;
            }
            let Some(step) = self.inbox.next().cloned() else {
                return;
            };
            assert!(step.number > self.disk.done, "{step:?} was done already");
            if matches!(step.what, Do::Tell(_)) && self.random.one_in(5) {
                self.inbox.refused(self.now, step.number);
                self.disk.is_busy = true;
                continue;
            }
            let number = step.number;
            self.step(step);
            if self.is_killed() {
                self.restart();
                continue;
            }
            self.inbox.done(self.now, number);
        }
    }

    fn step(&mut self, step: Step) {
        self.disk.done = step.number;
        match step.what {
            Do::Show(Shown::Card(card)) => match card.kind {
                CardKind::Report { thread, text, .. } => {
                    let is_new = self.disk.reports.insert(text.clone());
                    assert!(is_new, "a second card for {text}");
                    if !self.disk.read.contains(&text) {
                        self.disk.untold.push((thread.expect("a thread's"), text));
                    }
                }
                CardKind::Ended { thread, text, .. } => {
                    self.disk.untold.push((thread.expect("a thread's"), text));
                }
                _ => {}
            },
            Do::Tell(text) => self.hear_as_coordinator(&text),
            Do::Answer { request, .. } => {
                let is_new = self.disk.answered.insert(request.clone());
                assert!(is_new, "a second answer to {request}");
            }
            _ => {}
        }
    }

    fn hear_as_coordinator(&mut self, text: &str) {
        self.told += 1;
        assert!(!self.disk.is_busy, "it was busy");
        self.disk.is_busy = true;
        self.disk.since_person += 1;
        assert!(self.disk.since_person <= MAX_WITHOUT_PERSON);

        let lines = lines(text);
        assert!(lines.len() <= MAX_NOTES);
        let some_left_out = lines[0].starts_with("- (older");
        let mut outcomes = Vec::new();
        for line in &lines {
            if let Some((start, outcome)) = line.split_once("Outcome: ") {
                let number = start.trim_start_matches("- t").split(' ').next();
                let number = number.and_then(|number| number.parse().ok());
                outcomes.push((id(number.expect("a thread's number")), outcome.to_owned()));
            }
        }
        assert!(!outcomes.is_empty(), "a message about nothing: {text}");
        // Each line is about something that happened and wasn't told yet, in the order it happened in. (Notes about a thread that
        // comes back may be late.)
        let mut missing = std::mem::take(&mut self.disk.untold);
        let mut from = 0;
        for outcome in &outcomes {
            let at = missing[from..].iter().position(|one| one == outcome);
            let at = at.unwrap_or_else(|| panic!("told twice, or never happened: {outcome:?}"));
            missing.remove(from + at);
            from = if self.is_rough { 0 } else { from + at };
        }
        // Whatever isn't in the message still waits, or the message says that it was left out.
        self.may_miss_hidden |= some_left_out;
        if some_left_out && self.is_simple {
            assert_eq!(lines.len(), MAX_NOTES, "there was room: {text}");
        }
        for (thread, outcome) in missing {
            if self.hidden.contains(&thread) {
                self.disk.untold.push((thread, outcome));
            } else {
                let is_said = some_left_out || self.is_rough && self.may_miss_hidden;
                assert!(is_said, "lost: {outcome}");
            }
        }
    }

    // MARK: What happens

    fn hear(&mut self, event: Event) {
        self.inbox.hear(self.now, event);
        let next = self.inbox.wakes_at();
        assert!(next.is_none_or(|next| next > self.now), "it rings for ever");
        self.work();
    }

    fn person_writes(&mut self) {
        self.disk.since_person = 0;
        let word = self.word("hello");
        let typed = self.inbox.typed(self.now, Chat::Coordinator, None, &word);
        let restarts = self.restarts;
        self.work();
        // It goes to the chat after the cards that waited for it, if the engine still runs.
        self.disk.is_busy = typed == Typed::Message && self.restarts == restarts;
    }

    fn coordinator_ends(&mut self) {
        self.disk.is_busy = false;
        self.hear(Event::CoordinatorFree);
    }

    fn report(&mut self, thread: Id) {
        let text = self.word("report");
        let is_done = self.random.one_in(4);
        let reported = self.inbox.report(self.now, thread, &text, is_done, 0);
        if reported == Reported::Taken {
            self.fresh = Some((thread, text));
        }
        self.work();
    }

    fn end(&mut self, thread: Id) {
        let how = match self.random.below(8) {
            0 => TurnEnd::Stopped,
            1 => TurnEnd::Failed(self.word("failure")),
            2 => TurnEnd::PlanDeclined,
            _ => TurnEnd::Finished,
        };
        let is_quiet = self.random.one_in(10);
        self.hear(Event::TurnEnded {
            thread,
            how,
            is_quiet,
        });
    }

    fn ask(&mut self, chat: Chat) {
        let request = self.word("ask");
        self.asked.push((chat, request.clone()));
        let wants = if self.random.one_in(2) {
            Wants::Question(Question::new("Which?", choices(&["This", "That"])))
        } else {
            Wants::Permission {
                tool: "Run it".into(),
                kind: "execute".into(),
                offers_always: false,
            }
        };
        let holds_turn = self.random.one_in(2);
        self.hear(Event::Asked {
            chat,
            request,
            wants,
            holds_turn,
        });
    }

    /// One of the last cards, also one that was answered.
    fn press(&mut self) {
        if self.asked.is_empty() {
            return;
        }
        let back = self.random.below(4) as usize;
        let at = self.asked.len().saturating_sub(1 + back);
        let (chat, request) = self.asked[at].clone();
        let press = [Press::Skip, Press::Deny, Press::Choices(&[1])][self.random.below(3) as usize];
        let is_sent = self.inbox.pressed(self.now, chat, &request, press);
        assert!(
            !(is_sent && self.disk.answered.contains(&request)),
            "answered before"
        );
        self.work();
    }

    fn anything(&mut self) {
        let number = self.random.below(THREADS) + 1;
        let thread = id(number);
        self.now += Duration::from_millis(u64::from(self.random.below(15_000)));
        self.hear(Event::Time);
        match self.random.below(26) {
            0 => self.hear(Event::ThreadStarted {
                thread,
                about: about(number, "Task"),
            }),
            1..=3 => self.hear(Event::TurnStarted {
                thread,
                for_person: number == 1,
            }),
            4..=6 => self.report(thread),
            7 | 8 => {
                let words = self.word("answer");
                self.hear(Event::Said { thread, words });
            }
            9..=11 => self.end(thread),
            12 => {
                let (tasks, in_turn) = (self.random.below(2), self.random.one_in(3));
                self.hear(Event::Background {
                    thread,
                    tasks,
                    in_turn,
                });
            }
            13 => {
                let failed = self.random.one_in(2).then(|| self.word("crash"));
                self.hear(Event::ProgramEnded { thread, failed });
            }
            14 => self.ask(Chat::Thread(thread)),
            15 if self.random.one_in(3) => self.ask(Chat::Coordinator),
            16 | 24 => self.press(),
            17 => self.person_writes(),
            15 | 18 | 19 => self.coordinator_ends(),
            20 | 23 if self.is_simple => {}
            20 => {
                let version = i64::from(self.count);
                let state = if self.random.one_in(2) {
                    "saved"
                } else {
                    "updated"
                };
                let card = artifact(self.random.below(3), state, version);
                self.hear(Event::Artifact { thread, card });
            }
            21 => {
                let event = if self.random.one_in(2) {
                    Event::Left
                } else {
                    Event::CameBack
                };
                self.hear(event);
            }
            23 => self.coordinator_reads(),
            22 => {
                let queued = self.random.one_in(2);
                self.hear(if queued {
                    Event::TurnQueued { thread }
                } else {
                    Event::TurnUnqueued { thread }
                });
            }
            _ if self.is_rough => self.hide_or_delete(thread),
            _ => self.now += Duration::from_secs(200),
        }
    }

    /// Some of the reports, with a tool.
    fn coordinator_reads(&mut self) {
        let from = self.random.below(20) as usize;
        let read: Vec<_> = self.inbox.reports().skip(from).cloned().collect();
        let numbers = read.iter().map(|report| report.number).collect();
        self.inbox.hear(self.now, Event::CoordinatorRead(numbers));
        self.write_down();
        self.disk
            .read
            .extend(read.into_iter().map(|report| report.text));
        let Disk { read, untold, .. } = &mut self.disk;
        untold.retain(|(_, text)| !read.contains(text));
        self.work();
    }

    /// Right away: the engine isn't killed before.
    fn write_down(&mut self) {
        self.disk.inbox = self.inbox.to_save().expect("it changed");
    }

    fn hide_or_delete(&mut self, thread: Id) {
        let is_deleted = self.random.one_in(3);
        let is = !self.hidden.contains(&thread);
        self.inbox.hear(
            self.now,
            if is_deleted {
                Event::Deleted { thread }
            } else {
                Event::Hidden { thread, is }
            },
        );
        self.write_down();
        if is_deleted {
            self.hidden.remove(&thread);
            self.disk.untold.retain(|(of, _)| *of != thread);
            self.taken.retain(|(of, _)| *of != thread);
        } else if is {
            self.hidden.insert(thread);
        } else {
            self.hidden.remove(&thread);
        }
        self.work();
    }

    /// Everybody is done, and the person writes until there is nothing left to tell.
    fn wind_up(&mut self) {
        self.is_winding_up = true;
        for (chat, request) in std::mem::take(&mut self.asked) {
            let how = Settled::Skipped;
            self.hear(Event::Settled { chat, request, how });
        }
        for number in 1..=THREADS {
            let thread = id(number);
            if self.hidden.remove(&thread) {
                self.hear(Event::Hidden { thread, is: false });
            }
            let failed = None;
            self.hear(Event::ProgramEnded { thread, failed });
        }
        for _ in 0..10 {
            self.person_writes();
            self.coordinator_ends();
            self.now += Duration::from_secs(200);
            self.hear(Event::Time);
        }
        let untold = &self.disk.untold;
        assert!(
            untold.is_empty() || self.may_miss_hidden,
            "never told: {untold:?}"
        );
        let cards = &self.disk.reports;
        for (_, report) in &self.taken {
            assert!(cards.contains(report), "no card for {report}");
        }
        assert!(
            self.inbox.wakes_at().is_none(),
            "nothing is left to wait for"
        );
    }
}

/// How often anything of interest happened, so that a run which does nothing can't pass.
fn run(seed: u64) -> BTreeMap<&'static str, usize> {
    let mut run = Run::new(seed);
    let writes_at = run.random.below(25);
    for at in 0..400 {
        if at == writes_at {
            run.person_writes();
        }
        run.anything();
    }
    run.wind_up();
    BTreeMap::from([
        ("messages", run.told),
        ("reports", run.taken.len()),
        ("answers", run.disk.answered.len()),
        ("restarts", usize::try_from(run.restarts).expect("few")),
    ])
}

#[test]
fn random_events_lose_nothing_and_repeat_nothing() {
    let one = std::env::var("AERE_INBOX_SEED").ok();
    let seeds = match one.as_deref().map(str::parse) {
        Some(Ok(seed)) => seed..seed + 1,
        Some(Err(why)) => panic!("AERE_INBOX_SEED: {why}"),
        None => 0..150,
    };
    let mut all: BTreeMap<&str, usize> = BTreeMap::new();
    for seed in seeds {
        // Shown only when the test fails.
        println!("seed {seed}");
        for (what, count) in run(seed) {
            *all.entry(what).or_default() += count;
        }
    }
    println!("{all:?}");
    if one.is_none() {
        assert!(
            all.values().all(|count| *count > 500),
            "too little happened: {all:?}"
        );
    }
}
