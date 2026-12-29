// Added for Aere Agents.
//! The line by itself, on a clock of the test's own.

use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

struct Line {
    turns: Arc<Turns>,
    is_short: Arc<AtomicBool>,
    now: Arc<Mutex<Instant>>,
    thread: ThreadId,
}

impl Line {
    fn new() -> Self {
        let is_short = Arc::new(AtomicBool::new(false));
        let memory = is_short.clone();
        let rules = TurnRules {
            is_short_of_memory: Arc::new(move || memory.load(Ordering::SeqCst)),
            ..Default::default()
        };
        let now = Arc::new(Mutex::new(Instant::now()));
        let clock = now.clone();
        let clock = Box::new(move || *lock(&clock));
        Self {
            turns: Arc::new(Turns::by(rules, clock)),
            is_short,
            now,
            thread: ThreadId::new(),
        }
    }

    /// Memory is short or not, and it was looked.
    fn memory_is_short(&self, is: bool) {
        self.is_short.store(is, Ordering::SeqCst);
        self.turns.change(|_| ());
    }

    /// The watch looks after `seconds`.
    fn looks_after(&self, seconds: u64) {
        *lock(&self.now) += Duration::from_secs(seconds);
        self.turns.change(|_| ());
    }

    /// In how many seconds the watch looks again.
    fn next_look(&self) -> Option<u64> {
        let (at, _) = self.turns.next_look()?;
        Some((at - *lock(&self.now)).as_secs())
    }

    fn ask(&self, is_paced: bool) -> Place {
        self.turns.ask(&self.thread, is_paced, Box::new(|| ()))
    }

    fn some(&self, count: usize, is_paced: bool) -> Vec<Place> {
        (0..count).map(|_| self.ask(is_paced)).collect()
    }
}

fn going(places: &[Place]) -> usize {
    places.iter().filter(|place| place.may_go()).count()
}

#[test]
fn with_memory_every_turn_begins_at_once() {
    let line = Line::new();
    let all = line.some(200, false);
    assert_eq!(going(&all), 200);
    assert!(!line.turns.takes_watch(), "nobody waits");
}

#[test]
fn without_memory_turns_go_one_after_the_other() {
    let line = Line::new();
    line.memory_is_short(true);
    let mut all = line.some(5, false);
    for left in (1..=5).rev() {
        assert_eq!(going(&all), 1, "{left} left");
        assert!(all[0].may_go(), "the oldest");
        assert_eq!(line.turns.is_held(&line.thread), left > 1);
        all.remove(0);
    }
    assert!(line.ask(false).may_go(), "one always goes");
}

#[test]
fn what_runs_when_memory_gets_short_runs_on() {
    let line = Line::new();
    let mut running = line.some(3, false);
    line.memory_is_short(true);
    let next = line.ask(false);
    assert_eq!(going(&running), 3);
    while running.pop().is_some() {
        assert_eq!(next.may_go(), running.is_empty());
    }
}

/// The system may never say that it is over: it is looked at when something
/// changes, and by the watch.
#[test]
fn memory_that_is_free_again_lets_all_go() {
    let line = Line::new();
    line.memory_is_short(true);
    let all = line.some(9, false);
    assert!(line.turns.takes_watch());
    assert!(!line.turns.takes_watch(), "one watch is enough");
    assert!(line.turns.next_look().is_some_and(|(_, is_short)| is_short));
    assert_eq!(line.next_look(), Some(5));
    line.memory_is_short(false);
    assert_eq!(going(&all), 9);
    assert_eq!(line.next_look(), None);
    // It is over: the next one that waits needs a new one.
    line.memory_is_short(true);
    let _waits = line.ask(false);
    assert!(line.turns.takes_watch());
}

#[test]
fn who_waits_for_the_person_isnt_at_work() {
    let line = Line::new();
    line.memory_is_short(true);
    let mut all = line.some(3, false);
    all[0].waits_for_person(true);
    assert_eq!(going(&all), 2);
    // It goes on, beside the one that works by then.
    all[0].waits_for_person(false);
    assert_eq!(going(&all), 2);
    drop(all.remove(1));
    assert_eq!(going(&all), 1, "one works still");
    drop(all.remove(0));
    assert_eq!(going(&all), 1);
}

/// One in the line that is asked about has no turn to wait with.
#[test]
fn who_is_in_the_line_doesnt_wait_for_the_person() {
    let line = Line::new();
    line.memory_is_short(true);
    let mut all = line.some(3, false);
    all[1].waits_for_person(true);
    drop(all.remove(0));
    assert_eq!(going(&all), 1);
    // It can once it goes.
    all[0].waits_for_person(true);
    assert_eq!(going(&all), 2);
}

/// Every one that asks keeps its memory, so no more are loaded beside a few;
/// what the person writes goes all the same.
#[test]
fn without_memory_a_few_ask_the_person_and_no_more_are_loaded() {
    let line = Line::new();
    line.memory_is_short(true);
    let mut all = line.some(9, true);
    for asking in 0..4 {
        assert_eq!(going(&all), asking + 1);
        all[asking].waits_for_person(true);
    }
    assert_eq!(going(&all), 4);
    let mut persons = line.ask(false);
    assert!(persons.may_go());
    persons.waits_for_person(true);
    assert_eq!(going(&all), 4);
    drop(persons);
    // One is answered and done.
    drop(all.remove(0));
    assert_eq!(going(&all), 4);
}

#[test]
fn without_memory_the_person_goes_before_threads_that_have_to_load() {
    let line = Line::new();
    line.memory_is_short(true);
    let works = line.ask(false);
    let (one, other) = (line.ask(true), line.ask(true));
    let persons = line.ask(false);
    drop(works);
    assert!(persons.may_go() && !one.may_go() && !other.may_go());
    // They write to the other thread too.
    other.is_wanted();
    drop(persons);
    assert!(other.may_go() && !one.may_go());
    drop(other);
    assert!(one.may_go());
}

#[test]
fn four_programs_load_at_a_time() {
    let line = Line::new();
    let all = line.some(10, true);
    assert_eq!(going(&all), 4);
    assert!(!line.turns.is_held(&line.thread), "that isn't for memory");
    // The person's turns and those whose program is there go past them.
    assert!(line.ask(false).may_go());
    all[0].is_loaded();
    all[0].is_loaded();
    assert_eq!(going(&all), 5);
    // One that failed makes room too.
    let mut all = all;
    all.remove(1);
    assert_eq!(going(&all), 5);
    assert!(all[4].may_go());
}

#[test]
fn a_program_that_hangs_holds_the_others_up_only_so_long() {
    let line = Line::new();
    let all = line.some(9, true);
    assert_eq!(line.next_look(), Some(5));
    line.looks_after(9);
    assert_eq!(going(&all), 4);
    assert_eq!(line.next_look(), Some(1));
    line.looks_after(1);
    assert_eq!(going(&all), 8);
    all[4].is_loaded();
    assert_eq!(going(&all), 9);
}

#[test]
fn who_the_person_writes_to_waits_for_no_other_program() {
    let line = Line::new();
    let all = line.some(7, true);
    all[6].is_wanted();
    assert!(all[6].may_go());
    assert_eq!(going(&all), 5);
    // But for memory like everybody.
    line.memory_is_short(true);
    all[5].is_wanted();
    assert!(!all[5].may_go() && all[5].waits_for_memory());
}

#[test]
fn a_turn_that_began_by_itself_is_at_work() {
    let line = Line::new();
    line.memory_is_short(true);
    let own = line.turns.began();
    let next = line.ask(false);
    assert!(own.may_go() && !next.may_go());
    drop(own);
    assert!(next.may_go());
}

/// Each is told once, and only if it had to wait or was let go at once.
#[test]
fn each_is_told_that_it_may_go_once() {
    let line = Line::new();
    line.memory_is_short(true);
    let told = Arc::new(Mutex::new(Vec::new()));
    let mut all = Vec::new();
    for nth in 0..4 {
        let told = told.clone();
        let go = Box::new(move || lock(&told).push(nth));
        all.push(line.turns.ask(&line.thread, false, go));
    }
    assert_eq!(*lock(&told), [0]);
    // One that is taken out is never told.
    all.remove(2);
    all.remove(0);
    line.memory_is_short(false);
    assert_eq!(*lock(&told), [0, 1, 3]);
    drop(all);
    assert_eq!(*lock(&told), [0, 1, 3]);
}
