use crate::{Kind, Line, Running, Step, Words, words};
use serde_json::{Value, json};

const BEGAN: i64 = 1_000_000;

/// A line and the steps that run, with a clock that is moved by hand. It looks when a step starts or ends, and else only when the line asked.
#[derive(Default)]
struct Turn {
    line: Line,
    runs: Vec<Running>,
    /// The next playful words, the last one first; then always the same.
    playful: Vec<&'static str>,
    instead: Option<&'static str>,
    /// Milliseconds into the turn.
    looked: i64,
    next: i64,
}

fn named(kind: Kind, input: &Value) -> Words {
    words(Step {
        kind,
        tool: "Tool",
        title: "",
        input,
    })
}

impl Turn {
    fn look(&mut self, now: i64) {
        self.looked = now;
        let instead = self.instead.map(str::to_owned);
        let playful = || self.playful.pop().unwrap_or("Working");
        self.next = self
            .line
            .look(BEGAN + now, &self.runs, BEGAN, || instead, playful)
            - BEGAN;
        assert!(self.next > now, "it looks again and again");
    }

    fn starts(&mut self, now: i64, id: &str, kind: Kind, input: &Value) {
        self.at(now);
        self.runs.push(Running {
            id: id.to_owned(),
            words: named(kind, input),
            began: BEGAN + now,
        });
        self.look(now);
    }

    fn reads(&mut self, now: i64, id: &str) {
        self.starts(now, id, Kind::Read, &json!({ "file_path": id }));
    }

    fn ends(&mut self, now: i64, id: &str) {
        self.at(now);
        self.runs.retain(|step| step.id != id);
        self.look(now);
    }

    /// What stands there then.
    fn at(&mut self, now: i64) -> String {
        while self.next <= now {
            self.look(self.next);
        }
        let Some(shown) = self.line.shown() else {
            return String::new();
        };
        let clock = shown.clock(BEGAN + self.looked);
        let clock = clock.map(|gone| (gone / 1000).to_string());
        let parts = [
            Some(shown.verb.clone()),
            Some(shown.link.to_owned()),
            Some(shown.rest.clone()),
            shown.others(),
            clock,
        ];
        let parts = parts.into_iter().flatten().filter(|part| !part.is_empty());
        parts.collect::<Vec<_>>().join(" ")
    }
}

#[test]
fn a_step_is_named_at_once_and_stays_a_moment_after_its_end() {
    let mut turn = Turn::default();
    assert_eq!(turn.at(500), "Working");
    turn.reads(1000, "a.rs");
    assert_eq!(turn.at(1000), "Reading a.rs");
    turn.ends(2000, "a.rs");
    assert_eq!(turn.at(3299), "Reading a.rs");
    assert_eq!(turn.at(3300), "Working 3");
    assert_eq!(turn.at(5000), "Working 5");
}

#[test]
fn the_seconds_are_the_steps_own_from_three_on_and_stand_still_once_it_is_over() {
    let mut turn = Turn::default();
    turn.reads(1000, "a.rs");
    assert_eq!(turn.at(3999), "Reading a.rs");
    assert_eq!(turn.at(4000), "Reading a.rs 3");
    assert_eq!(turn.at(17_500), "Reading a.rs 16");
    turn.ends(17_500, "a.rs");
    assert_eq!(turn.at(18_700), "Reading a.rs 16");
}

#[test]
fn quick_steps_do_not_flicker() {
    let mut turn = Turn::default();
    turn.reads(1000, "a.rs");
    turn.ends(1100, "a.rs");
    turn.reads(1200, "b.rs");
    turn.ends(1300, "b.rs");
    turn.reads(1400, "c.rs");
    assert_eq!(turn.at(1799), "Reading a.rs");
    assert_eq!(turn.at(1800), "Reading c.rs");
    turn.ends(1900, "c.rs");
    turn.reads(2000, "d.rs");
    turn.ends(2100, "d.rs");
    // What ran last is named, though it is over already.
    assert_eq!(turn.at(2599), "Reading c.rs");
    assert_eq!(turn.at(2600), "Reading d.rs");
    assert_eq!(turn.at(3400), "Working 3");
}

#[test]
fn playful_words_do_not_flicker_either() {
    let mut turn = Turn::default();
    assert_eq!(turn.at(100), "Working");
    turn.reads(200, "a.rs");
    assert_eq!(turn.at(799), "Working");
    assert_eq!(turn.at(800), "Reading a.rs");
    turn.ends(1500, "a.rs");
    assert_eq!(turn.at(2800), "Working");
    turn.reads(2850, "b.rs");
    turn.ends(2900, "b.rs");
    assert_eq!(turn.at(3599), "Working 3");
    assert_eq!(turn.at(3600), "Reading b.rs");
}

#[test]
fn several_of_a_kind_are_counted_and_the_count_does_not_fall() {
    let mut turn = Turn::default();
    turn.reads(0, "a.rs");
    turn.reads(10, "b.rs");
    turn.reads(20, "c.rs");
    assert_eq!(turn.at(900), "Reading 3 files");
    turn.ends(1000, "a.rs");
    assert_eq!(turn.at(1900), "Reading 3 files");
    // One of them goes on: it is named, but not for a blink.
    turn.ends(2000, "b.rs");
    assert_eq!(turn.at(2799), "Reading 3 files");
    assert_eq!(turn.at(2800), "Reading c.rs");

    let mut turn = Turn::default();
    turn.reads(0, "a.rs");
    turn.reads(0, "b.rs");
    turn.at(900);
    turn.ends(1000, "a.rs");
    turn.ends(1050, "b.rs");
    assert_eq!(turn.at(2300), "Reading 2 files");
    assert_eq!(turn.at(2350), "Working");
}

#[test]
fn of_different_ones_the_longest_running_is_named_until_it_ends() {
    let mut turn = Turn::default();
    turn.starts(0, "c", Kind::Command, &json!({ "command": "cargo test" }));
    turn.reads(1000, "a.rs");
    assert_eq!(turn.at(1600), "Running the tests and 1 more step");
    turn.reads(1700, "b.rs");
    assert_eq!(turn.at(2400), "Running the tests and 2 more steps");
    turn.ends(4000, "c");
    assert_eq!(turn.at(4000), "Reading 2 files 3");
    // A new kind counts anew.
    turn.ends(5000, "a.rs");
    turn.starts(5000, "d", Kind::Command, &json!({ "command": "ls" }));
    assert_eq!(turn.at(5900), "Reading b.rs and 1 more step 4");
}

#[test]
fn one_without_a_name_yet_is_not_said_for_a_moment() {
    let nothing = json!({});
    let mut turn = Turn::default();
    turn.starts(100, "x", Kind::Command, &nothing);
    assert_eq!(turn.at(1000), "Working");
    turn.ends(1000, "x");
    turn.starts(1000, "x", Kind::Command, &json!({ "command": "ls" }));
    assert_eq!(turn.at(1000), "Listing files");

    let mut turn = Turn::default();
    turn.starts(100, "x", Kind::Command, &nothing);
    assert_eq!(turn.at(1399), "Working");
    assert_eq!(turn.at(1400), "Running a command");
    // And then it is over with it.
    turn.ends(2300, "x");
    assert_eq!(turn.at(2300), "Working");
}

#[test]
fn a_helper_that_is_done_is_over() {
    let mut turn = Turn::default();
    let input = json!({ "description": "Review the diff" });
    turn.starts(0, "h", Kind::Helper, &input);
    assert_eq!(turn.at(61_000), "A helper is reviewing the diff 61");
    turn.ends(61_500, "h");
    assert_eq!(turn.at(61_500), "Working 61");
}

#[test]
fn the_one_that_is_named_stays_named_until_it_ends() {
    let mut turn = Turn::default();
    turn.starts(100, "x", Kind::Command, &json!({}));
    turn.reads(200, "a.rs");
    assert_eq!(turn.at(1300), "Reading a.rs");
    // The older one has waited long enough for a name, and is said beside it.
    assert_eq!(turn.at(1600), "Reading a.rs and 1 more step");
}

#[test]
fn a_step_that_gets_its_name_is_said_at_once() {
    let mut turn = Turn::default();
    turn.starts(1100, "x", Kind::Command, &json!({}));
    assert_eq!(turn.at(1600), "Working");
    turn.runs[0].words = named(Kind::Command, &json!({ "command": "ls" }));
    turn.look(1600);
    assert_eq!(turn.at(1600), "Listing files");
}

#[test]
fn a_clock_that_was_put_back_does_no_harm() {
    let mut turn = Turn::default();
    turn.reads(60_000, "a.rs");
    turn.runs.clear();
    turn.look(-3_600_000);
    assert_eq!(turn.at(-3_600_000), "Working");
    turn.reads(-3_500_000, "b.rs");
    assert_eq!(turn.at(-3_500_000), "Reading b.rs");

    for began in [i64::MIN, 0, i64::MAX] {
        let mut line = Line::default();
        let step = Running {
            id: "a".into(),
            words: named(Kind::Read, &json!({ "file_path": "a.rs" })),
            began,
        };
        assert!(line.look(BEGAN, &[step], began, || None, || "Working") > BEGAN);
        assert!(line.look(BEGAN + 9000, &[], began, || None, || "Working") > BEGAN);
    }
}

#[test]
fn playful_words_stay_four_seconds_and_come_anew_after_a_step() {
    let mut turn = Turn {
        playful: vec!["d", "c", "b", "a"],
        ..Turn::default()
    };
    assert_eq!(turn.at(0), "a");
    assert_eq!(turn.at(3999), "a 3");
    assert_eq!(turn.at(4000), "b 4");
    assert_eq!(turn.at(7999), "b 7");
    assert_eq!(turn.at(8000), "c 8");
    turn.reads(8900, "a.rs");
    turn.ends(9800, "a.rs");
    assert_eq!(turn.at(11_100), "d 11");
    assert_eq!(turn.at(15_099), "d 15");
    assert!(turn.playful.is_empty());
    let shown = turn.line.shown().unwrap();
    assert!(shown.is_by_hand && !shown.is_still);
}

#[test]
fn words_that_were_never_seen_do_not_shorten_the_next() {
    let mut turn = Turn {
        playful: vec!["c", "b", "a"],
        ..Turn::default()
    };
    assert_eq!(turn.at(0), "a");
    let input = json!({ "description": "Look around" });
    turn.starts(1000, "h", Kind::Helper, &input);
    // A helper that is done is over, but no sentence goes within a blink: "b" comes too early.
    turn.ends(1100, "h");
    assert_eq!(turn.at(1799), "A helper is looking around");
    assert_eq!(turn.at(1800), "c");
    assert!(turn.playful.is_empty());
    assert_eq!(turn.at(5799), "c 5");
    assert_eq!(turn.at(5800), "Working 5");
}

#[test]
fn what_it_reads_stands_instead_of_playful_words_until_it_writes() {
    let mut turn = Turn {
        playful: vec!["b", "a"],
        instead: Some("Reading what t2 found"),
        ..Turn::default()
    };
    turn.look(0);
    assert_eq!(turn.at(700), "Reading what t2 found");
    assert_eq!(turn.at(5000), "Reading what t2 found 5");
    // A step is named all the same.
    turn.reads(5000, "a.rs");
    assert_eq!(turn.at(5000), "Reading a.rs");
    turn.ends(6000, "a.rs");
    assert_eq!(turn.at(7300), "Reading what t2 found 7");
    // It writes: too early for others, and then they come at once.
    turn.instead = None;
    turn.look(7400);
    assert_eq!(turn.at(7400), "Reading what t2 found 7");
    assert_eq!(turn.at(8100), "Working 8");

    // Playful words that came first give way at once.
    let mut turn = Turn::default();
    turn.look(0);
    assert_eq!(turn.at(0), "Working");
    turn.instead = Some("Reading what t2 found");
    turn.look(10);
    assert_eq!(turn.at(10), "Reading what t2 found");
}

#[test]
fn waiting_is_said_at_once_without_a_clock_and_so_is_what_follows() {
    let mut turn = Turn::default();
    turn.reads(1000, "a.rs");
    turn.line.waits(BEGAN + 1100, "Waiting for you");
    let shown = turn.line.shown().unwrap();
    assert_eq!(shown.verb, "Waiting for you");
    assert!(shown.is_still && !shown.is_by_hand);
    assert_eq!(shown.clock(BEGAN + 60_000), None);
    // A blink later it goes on.
    turn.look(1200);
    assert_eq!(turn.at(1200), "Reading a.rs");
    turn.line.waits(BEGAN + 1300, "Waiting for you");
    turn.runs.clear();
    turn.look(5000);
    assert_eq!(turn.at(5000), "Working 5");
}
