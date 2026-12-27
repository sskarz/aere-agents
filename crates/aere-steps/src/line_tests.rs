use crate::{Kind, Line, Running, Step, words};
use serde_json::{Value, json};

const BEGAN: i64 = 1_000_000;

/// A line and the steps that run, with a clock that is moved by hand.
#[derive(Default)]
struct Turn {
    line: Line,
    runs: Vec<Running>,
    now: i64,
}

impl Turn {
    /// `now`: milliseconds into the turn.
    fn starts(&mut self, now: i64, id: &str, kind: Kind, input: &Value) {
        self.at(now);
        let step = Step {
            kind,
            tool: "Tool",
            title: "",
            input,
        };
        self.runs.push(Running {
            id: id.to_owned(),
            words: words(step),
            began: BEGAN + now,
        });
        self.at(now);
    }

    fn reads(&mut self, now: i64, id: &str) {
        self.starts(now, id, Kind::Read, &json!({ "file_path": id }));
    }

    fn ends(&mut self, now: i64, id: &str) {
        self.at(now);
        self.runs.retain(|step| step.id != id);
        self.at(now);
    }

    /// Looks as often as the line asks to until then, and answers what stands there.
    fn at(&mut self, now: i64) -> String {
        loop {
            let again = self.line.look(BEGAN + self.now, &self.runs, BEGAN);
            assert!(again > BEGAN + self.now, "it looks again and again");
            if self.now == now {
                break;
            }
            self.now = (again - BEGAN).min(now);
        }
        let shown = self.line.shown().unwrap();
        let clock = shown
            .clock(BEGAN + now)
            .map(|gone| (gone / 1000).to_string());
        let parts = [
            shown.verb.as_str(),
            shown.link,
            &shown.rest,
            clock.as_deref().unwrap_or(""),
        ];
        (parts.into_iter().filter(|part| !part.is_empty()))
            .collect::<Vec<_>>()
            .join(" ")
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
    turn.reads(0, "a.rs");
    turn.ends(100, "a.rs");
    turn.reads(200, "b.rs");
    turn.ends(300, "b.rs");
    turn.reads(400, "c.rs");
    assert_eq!(turn.at(799), "Reading a.rs");
    assert_eq!(turn.at(800), "Reading c.rs");
    turn.ends(900, "c.rs");
    turn.reads(1000, "d.rs");
    turn.ends(1100, "d.rs");
    // What ran last is named, though it is over already.
    assert_eq!(turn.at(1599), "Reading c.rs");
    assert_eq!(turn.at(1600), "Reading d.rs");
    assert_eq!(turn.at(2400), "Working");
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
    assert_eq!(turn.at(1000), "Running the tests and 1 more step");
    turn.reads(1500, "b.rs");
    assert_eq!(turn.at(2000), "Running the tests and 2 more steps");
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
fn a_clock_that_was_put_back_does_no_harm() {
    let mut line = Line::default();
    let step = Running {
        id: "a".into(),
        words: words(Step {
            kind: Kind::Read,
            tool: "Read",
            title: "a.rs",
            input: &Value::Null,
        }),
        began: BEGAN + 60_000,
    };
    for now in [BEGAN, BEGAN - 90_000, i64::from(i32::MIN)] {
        assert!(line.look(now, std::slice::from_ref(&step), BEGAN) > now);
        assert_eq!(line.shown().unwrap().clock(now), None);
    }
}
