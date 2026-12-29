//! Hours of random events, with the engine killed at any point: no note is lost and none is sent twice.
//!
//! A failure names its seed. `AERE_INBOX_SEED=<seed> cargo test -p aere-inbox random` runs that one alone.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use aere_inbox::{
    Chat, Do, Event, Inbox, MAX_ALONG, MAX_NOTES_OF_ONE, MAX_REPORT_NOTES, MAX_WITHOUT_PERSON,
    Outlook, Press, Reported, Settled, Shown, Step, TurnEnd, Typed, Wants,
};
use aere_wire::{CardKind, Id, Question};

use crate::desk::{about, artifact, chance, choices, id, lines, named, notice};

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

/// Of the coordinator's chat.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Line {
    Note {
        folds: bool,
    },
    Person,
    /// The coordinator's.
    Words,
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
    /// And everything else that is on one.
    ends: BTreeSet<String>,
    /// Those the coordinator read by itself.
    read: BTreeSet<String>,
    answered: BTreeSet<Id>,
    /// How many threads were told as cut off by a restart.
    cut_off: usize,
    since_person: u32,
    is_busy: bool,
    chat: Vec<Line>,
}

/// What happened, for the checks at the end.
#[derive(Clone, Default)]
struct World {
    threads: BTreeSet<Id>,
    running: BTreeSet<Id>,
    /// Reports that were taken.
    reports: Vec<(Id, String)>,
    /// Those that reported in this turn, and those with commands in the background.
    reported: BTreeSet<Id>,
    in_background: BTreeSet<Id>,
    /// Ends of a turn that nobody knows of: each has to get a card.
    ends: Vec<(Id, String)>,
    /// What the person answered.
    answers: Vec<(Chat, Id)>,
    cut_off: usize,
}

struct Run {
    random: Random,
    now: Duration,
    inbox: Inbox,
    disk: Disk,
    /// Counts what is said, so that every word of a thread is its own.
    count: u32,
    restarts: u64,
    world: World,
    /// The same, as far as it is on the disk.
    written: World,
    asked: Vec<(Chat, Id)>,
    /// About hidden threads: a message said that something was left out, and it may have been these.
    /// Or about a failure that another agent went on after.
    excused: Vec<(Id, String)>,
    gone_on: BTreeSet<String>,
    hidden: BTreeSet<Id>,
    /// This run deletes and hides threads.
    is_rough: bool,
    /// This one has nothing that takes a note away again: lines are only left out when there are too many.
    is_simple: bool,
    told: usize,
    /// With nothing but how things stand.
    owed: usize,
    unfolded: usize,
    left_out: usize,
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
            world: World::default(),
            written: World::default(),
            asked: Vec::new(),
            excused: Vec::new(),
            gone_on: BTreeSet::new(),
            hidden: BTreeSet::new(),
            is_rough: seed % 2 == 1,
            is_simple: seed.is_multiple_of(4),
            told: 0,
            owed: 0,
            unfolded: 0,
            left_out: 0,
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
        self.world = self.written.clone();
        // Some are given their message again, and nothing is said of them.
        let running = std::mem::take(&mut self.world.running);
        let (again, cut_off): (Vec<Id>, Vec<Id>) =
            running.into_iter().partition(|_| self.random.below(3) == 0);
        self.world.cut_off += cut_off.len();
        self.world.in_background.clear();
        self.disk.is_busy = false;
        self.now = Duration::from_secs(u64::from(self.random.below(100)));
        self.inbox = Inbox::open(
            self.now,
            &self.disk.inbox,
            self.disk.done,
            &again,
            chance(self.restarts),
        )
        .expect("the engine wrote it itself");
    }

    /// Does all there is to do.
    fn finish(&mut self) {
        while self.work() {}
    }

    /// Writes down and does, or is killed on the way. Whether there is more to do: other things happen meanwhile.
    fn work(&mut self) -> bool {
        loop {
            if self.is_killed() {
                self.restart();
            }
            if let Some(bytes) = self.inbox.to_save() {
                self.disk.inbox = bytes;
                self.written = self.world.clone();
            }
            if self.is_killed() {
                self.restart();
                continue;
            }
            let Some(step) = self.inbox.next().cloned() else {
                return false;
            };
            assert!(step.number > self.disk.done, "{step:?} was done already");
            if matches!(step.what, Do::Tell { .. }) && self.random.one_in(5) {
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
            if self.random.one_in(3) {
                return true;
            }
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
                CardKind::Ended {
                    thread, text, how, ..
                } if how == "Stuck" => {
                    let is_new = self.disk.reports.insert(text.clone());
                    assert!(is_new, "a second card for {text}");
                    if !self.disk.read.contains(&text) {
                        self.disk.untold.push((thread.expect("a thread's"), text));
                    }
                }
                CardKind::Ended { thread, text, .. } => {
                    self.disk.cut_off += usize::from(text.starts_with("Aere restarted"));
                    self.disk.ends.insert(text.clone());
                    let to = if self.gone_on.contains(&text) {
                        &mut self.excused
                    } else {
                        &mut self.disk.untold
                    };
                    to.push((thread.expect("a thread's"), text));
                }
                _ => {}
            },
            Do::Tell { text, folds } => {
                self.disk.chat.push(Line::Note { folds });
                self.hear_as_coordinator(&text);
            }
            Do::Unfold => {
                let chat = &mut self.disk.chat;
                let words = chat.iter().rposition(|line| *line == Line::Words);
                let words = words.expect("something was written");
                let note = chat[..words].iter().rposition(|line| *line != Line::Words);
                let note = note.expect("a message");
                let folded = Line::Note { folds: true };
                assert_eq!(chat[note], folded, "it was seen already");
                let later = chat[note..].iter_mut().filter(|line| **line == folded);
                later.for_each(|line| *line = Line::Note { folds: false });
                self.unfolded += 1;
            }
            Do::Answer { request, .. } => {
                let is_new = self.disk.answered.insert(request);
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
        // Twice for each thread, and twice more along with another one's.
        let most = MAX_WITHOUT_PERSON.max(2 * THREADS) + MAX_ALONG * THREADS;
        // And once more after each of those, when the person waited long for what it wrote.
        assert!(self.disk.since_person <= 2 * most);
        if text.starts_with("No new thread updates. ") {
            self.owed += 1;
            return;
        }

        let lines = lines(text);
        assert!(lines.len() <= MAX_REPORT_NOTES);
        let some_left_out = lines[0].starts_with("- (older");
        self.left_out += usize::from(some_left_out);
        let mut outcomes = Vec::new();
        for line in &lines {
            if let Some((start, outcome)) = line.split_once("Outcome: ") {
                let number = start.trim_start_matches("- t").split(' ').next();
                let number = number.and_then(|number| number.parse().ok());
                outcomes.push((id(number.expect("a thread's number")), outcome.to_owned()));
            }
        }
        // Lines about artifacts go along with word of how things stand.
        let is_how_things_stand = text.contains("The person sees what you write now;");
        let is_about_something = some_left_out || !outcomes.is_empty() || is_how_things_stand;
        assert!(is_about_something, "a message about nothing: {text}");
        // Each line is about something that happened and wasn't told yet, in the order it happened in. (Notes about a thread that
        // comes back may be late.)
        let mut missing = std::mem::take(&mut self.disk.untold);
        let mut from = 0;
        for outcome in &outcomes {
            if let Some(at) = missing[from..].iter().position(|one| one == outcome) {
                missing.remove(from + at);
                from = if self.is_rough { 0 } else { from + at };
                continue;
            }
            let at = self.excused.iter().position(|one| one == outcome);
            let at = at.unwrap_or_else(|| panic!("told twice, or never happened: {outcome:?}"));
            self.excused.remove(at);
        }
        // Whatever isn't in the message still waits, or the message says that it was left out.
        let of = |thread| outcomes.iter().filter(|(it, _)| *it == thread).count();
        for one in missing {
            if some_left_out && self.is_simple && !self.hidden.contains(&one.0) {
                assert_eq!(of(one.0), MAX_NOTES_OF_ONE, "there was room: {text}");
            }
            match (self.hidden.contains(&one.0), some_left_out) {
                (true, true) => self.excused.push(one),
                (true, false) => self.disk.untold.push(one),
                (false, true) => {}
                (false, false) => panic!("lost: {one:?}"),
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
        self.finish();
        self.disk.since_person = 0;
        let word = self.word("hello");
        let typed = self.inbox.typed(self.now, Chat::Coordinator, None, &word);
        let restarts = self.restarts;
        self.finish();
        // It goes to the chat after the cards that waited for it, if the engine still runs.
        self.disk.is_busy = typed == Typed::Message && self.restarts == restarts;
        if typed == Typed::Message {
            self.disk.chat.push(Line::Person);
        }
    }

    fn coordinator_ends(&mut self) {
        if self.disk.is_busy && (self.is_winding_up || self.random.one_in(2)) {
            // Both are written down in one stroke.
            let words = self.word("words");
            self.inbox.hear(self.now, Event::CoordinatorSaid(words));
            if let Some(bytes) = self.inbox.to_save() {
                self.disk.inbox = bytes;
                self.written = self.world.clone();
            }
            self.disk.chat.push(Line::Words);
        }
        if self.disk.is_busy && !self.is_winding_up && self.random.one_in(6) {
            let is_stopped = self.random.one_in(2);
            return self.hear(Event::CoordinatorRests { is_stopped });
        }
        self.disk.is_busy = false;
        self.hear(Event::CoordinatorFree);
    }

    fn report(&mut self, thread: Id) {
        let text = self.word("report");
        let outlook = match self.random.below(6) {
            0 | 1 => Outlook::Done,
            2 => Outlook::Stuck,
            _ => Outlook::GoesOn,
        };
        let reported = self.inbox.report(self.now, thread, &text, outlook, 0);
        if reported == Reported::Taken {
            self.world.reports.push((thread, text));
            self.world.reported.insert(thread);
        }
        self.work();
    }

    fn end(&mut self, thread: Id) {
        let words = self.word("last");
        let said = Event::Said {
            thread,
            words: words.clone(),
        };
        self.hear(said);
        let (how, text) = match self.random.below(8) {
            0 => (TurnEnd::Stopped, None),
            1 => (TurnEnd::Failed(self.word("failure")), None),
            2 => (TurnEnd::PlanDeclined, Some(words)),
            _ => (TurnEnd::Finished, Some(words)),
        };
        let text = match &how {
            TurnEnd::Failed(why) => Some(why.clone()),
            _ => text,
        };
        let is_quiet = self.random.one_in(10);
        let was_running = self.world.running.remove(&thread);
        let has_failed = matches!(how, TurnEnd::Failed(_));
        let is_known = self.world.reported.contains(&thread) || is_quiet;
        let is_later = how == TurnEnd::Finished && self.world.in_background.contains(&thread);
        if was_running && (has_failed || !is_known && !is_later) {
            self.world.ends.extend(text.map(|text| (thread, text)));
        }
        let why = match &how {
            TurnEnd::Failed(why) if was_running => Some(why.clone()),
            _ => None,
        };
        self.hear(Event::TurnEnded {
            thread,
            how,
            is_quiet,
        });
        if let Some(why) = why.filter(|_| self.random.one_in(2)) {
            self.goes_on(thread, why);
        }
    }

    /// More happens while the coordinator is busy than it can be told of.
    fn flood(&mut self) {
        for _ in 0..100 {
            let threads = u32::try_from(self.world.threads.len()).expect("few");
            if threads == 0 {
                return;
            }
            let nth = self.random.below(threads) as usize;
            let thread = *self.world.threads.iter().nth(nth).expect("one of them");
            let for_person = false;
            // Whatever is on its way arrives before.
            self.finish();
            self.inbox.hear(self.now, Event::CoordinatorBusy);
            self.disk.is_busy = true;
            self.world.running.insert(thread);
            self.world.reported.remove(&thread);
            self.hear(Event::TurnStarted { thread, for_person });
            let why = self.word("flood");
            if self.world.running.remove(&thread) {
                self.world.ends.push((thread, why.clone()));
            }
            let (how, is_quiet) = (TurnEnd::Failed(why), false);
            self.hear(Event::TurnEnded {
                thread,
                how,
                is_quiet,
            });
        }
    }

    /// Another agent goes on with what failed.
    fn goes_on(&mut self, thread: Id, why: String) {
        let untold = &mut self.disk.untold;
        if let Some(at) = untold.iter().position(|(_, text)| *text == why) {
            self.excused.push(untold.remove(at));
        }
        self.gone_on.insert(why);
        let agent = self.word("agent");
        self.hear(Event::OtherAgent {
            thread,
            agent: agent.clone(),
            agent_name: agent,
        });
        self.hear(Event::GoesOn { thread });
        self.world.running.insert(thread);
        self.world.reported.remove(&thread);
        let for_person = self.random.one_in(2);
        self.hear(Event::TurnStarted { thread, for_person });
    }

    fn ask(&mut self, chat: Chat) {
        let request = named(&self.word("ask"));
        self.asked.push((chat, request));
        let wants = if self.random.one_in(2) {
            Wants::Question(Question::new("Which?", choices(&["This", "That"])))
        } else {
            Wants::Permission {
                tool: "Run it".into(),
                kind: "execute".into(),
                offers_always: false,
                no_always: None,
            }
        };
        let holds_turn = self.random.one_in(2);
        self.hear(Event::Asked {
            chat,
            request,
            wants,
            notice: notice(),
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
        let (chat, request) = self.asked[at];
        let press = [Press::Skip, Press::Deny, Press::Choices(&[1])][self.random.below(3) as usize];
        let is_sent = self
            .inbox
            .pressed(self.now, Chat::Coordinator, (chat, request), press);
        if is_sent {
            let is_new = !self.world.answers.contains(&(chat, request));
            assert!(is_new, "answered before");
            self.world.answers.push((chat, request));
        }
        self.work();
    }

    fn anything(&mut self) {
        let number = self.random.below(THREADS) + 1;
        let thread = id(number);
        self.now += Duration::from_millis(u64::from(self.random.below(15_000)));
        self.hear(Event::Time);
        match self.random.below(26) {
            0 => {
                self.world.threads.insert(thread);
                let about = about(number, "Task");
                self.hear(Event::ThreadStarted { thread, about });
            }
            1..=3 => {
                if self.world.threads.contains(&thread) {
                    self.world.running.insert(thread);
                    self.world.reported.remove(&thread);
                }
                let for_person = number == 1;
                self.hear(Event::TurnStarted { thread, for_person });
            }
            4..=6 => self.report(thread),
            7 | 8 => {
                let words = self.word("answer");
                self.hear(Event::Said { thread, words });
            }
            9..=11 => self.end(thread),
            12 => {
                let (tasks, in_turn) = (self.random.below(2), self.random.one_in(3));
                if tasks == 0 {
                    self.world.in_background.remove(&thread);
                } else if self.world.threads.contains(&thread) {
                    self.world.in_background.insert(thread);
                }
                self.hear(Event::Background {
                    thread,
                    tasks,
                    in_turn,
                });
            }
            13 => {
                let failed = self.random.one_in(2).then(|| self.word("crash"));
                if self.world.running.remove(&thread) {
                    let end = failed.clone().map(|why| (thread, why));
                    self.world.ends.extend(end);
                }
                self.world.in_background.remove(&thread);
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
                let card = artifact(self.random.below(16), state, version);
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
        self.finish();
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
        self.written = self.world.clone();
    }

    fn hide_or_delete(&mut self, thread: Id) {
        self.finish();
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
        if is_deleted {
            self.world.threads.remove(&thread);
            self.world.running.remove(&thread);
            self.world.in_background.remove(&thread);
            self.world.ends.retain(|(of, _)| *of != thread);
            self.world.reports.retain(|(of, _)| *of != thread);
            self.world
                .answers
                .retain(|(of, _)| *of != Chat::Thread(thread));
        }
        self.write_down();
        if is_deleted {
            self.hidden.remove(&thread);
            self.disk.untold.retain(|(of, _)| *of != thread);
            self.excused.retain(|(of, _)| *of != thread);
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
        self.finish();
        for (chat, request) in std::mem::take(&mut self.asked) {
            let how = Settled::Skipped;
            self.hear(Event::Settled { chat, request, how });
        }
        for number in 1..=THREADS {
            let thread = id(number);
            // A message that is on its way was written before.
            self.finish();
            if self.hidden.remove(&thread) {
                self.hear(Event::Hidden { thread, is: false });
            }
            let failed = None;
            self.world.running.remove(&thread);
            self.hear(Event::ProgramEnded { thread, failed });
        }
        for _ in 0..10 {
            self.person_writes();
            self.coordinator_ends();
            self.now += Duration::from_secs(200);
            self.hear(Event::Time);
        }
        self.finish();
        // Whatever the coordinator wrote last, the person sees.
        let chat = &self.disk.chat;
        let words = chat.iter().rposition(|line| *line == Line::Words);
        let words = words.expect("it wrote something");
        let after = chat[..words].iter().rfind(|line| **line != Line::Words);
        assert_ne!(after, Some(&Line::Note { folds: true }), "it is folded");
        let Self { disk, world, .. } = self;
        assert!(disk.untold.is_empty(), "never told: {:?}", disk.untold);
        for (_, report) in &world.reports {
            assert!(disk.reports.contains(report), "no card for {report}");
        }
        for (_, end) in &world.ends {
            assert!(disk.ends.contains(end), "no card for the end {end}");
        }
        for (_, request) in &world.answers {
            assert!(disk.answered.contains(request), "no answer to {request}");
        }
        if !self.is_rough {
            assert_eq!(disk.cut_off, world.cut_off, "threads that were cut off");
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
        // One in which nothing takes notes away, and a rough one.
        if at == 300 && seed % 6 == 1 {
            run.flood();
        }
    }
    run.wind_up();
    BTreeMap::from([
        ("messages", run.told),
        ("reports", run.world.reports.len()),
        ("ends", run.world.ends.len()),
        ("answers", run.disk.answered.len()),
        ("left out", run.left_out),
        ("only how things stand", run.owed),
        ("unfolded", run.unfolded),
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
            all.iter().all(|(what, count)| *count
                > match *what {
                    "only how things stand" | "unfolded" => 5,
                    "left out" => 20,
                    _ => 150,
                }),
            "too little happened: {all:?}"
        );
    }
}
