//! What is written down, and what is there after a restart.

use std::time::Duration;

use aere_inbox::{
    About, Chat, Event, Inbox, MAX_STARTS_WITHOUT_PERSON, Origin, Press, Reply, Reported, TurnEnd,
    Typed, Unreadable, Wants,
};
use aere_wire::Question;

use crate::desk::{Desk, about, chance, id, lines, named};

fn open(saved: &[u8]) -> Result<Inbox, Unreadable> {
    Inbox::open(Duration::from_secs(1), saved, 0, &[], chance(9))
}

#[test]
fn cards_notes_and_reports_survive() {
    let mut desk = Desk::empty();
    desk.start(1);
    desk.report(1, "one");
    desk.restart();
    assert_eq!(desk.inbox.reports().next().expect("the report").text, "one");
    desk.person_wrote();
    assert_eq!(desk.shown.len(), 2);
    assert_eq!(desk.told.len(), 1, "it waited long enough");
}

#[test]
fn the_limit_without_the_person_survives() {
    let mut desk = Desk::with_threads(1);
    for number in 0..6 {
        desk.report(1, &format!("update {number}"));
        desk.after(60);
        desk.hear(Event::CoordinatorFree);
    }
    desk.end(1, TurnEnd::Finished);
    desk.restart();
    desk.turn(1);
    desk.report(1, "one more");
    desk.after(600);
    assert_eq!(desk.told.len(), 6);
}

#[test]
fn a_thread_that_was_cut_off_is_told_as_failed() {
    let mut desk = Desk::with_threads(2);
    desk.end(2, TurnEnd::Finished);
    desk.restart();
    assert_eq!(
        desk.ends().last().map(String::as_str),
        Some("Failed: Aere restarted while it worked.")
    );
    assert_eq!(desk.ends().len(), 2);
    desk.after(20);
    assert_eq!(lines(desk.last_told()).len(), 2);
    desk.restart();
    desk.after(600);
    assert_eq!(desk.ends().len(), 2, "once");
}

#[test]
fn a_thread_that_gets_its_message_again_is_told_once() {
    let mut desk = Desk::with_threads(2);
    desk.restart_with(&[id(1)]);
    let ends = desk.ends();
    assert_eq!(ends, ["Failed: Aere restarted while it worked."], "only t2");
    desk.hear(Event::TurnStarted {
        thread: id(1),
        for_person: false,
    });
    desk.end(1, TurnEnd::Finished);
    assert_eq!(desk.ends().len(), 2);
    desk.after(20);
    assert_eq!(lines(desk.last_told()).len(), 2);
}

#[test]
fn a_command_in_the_background_was_stopped() {
    let mut desk = Desk::with_threads(1);
    desk.background(1, 1, true);
    desk.end(1, TurnEnd::Finished);
    desk.restart();
    desk.after(20);
    assert!(desk.last_told().contains("was stopped before it ended"));
}

#[test]
fn only_a_question_nobody_waits_for_stays_open() {
    let mut desk = Desk::with_threads(1);
    let thread = Chat::Thread(id(1));
    desk.ask(thread, "a", Question::new("Which day?", vec![]));
    let wants = Wants::Question(Question::new("Which month?", vec![]));
    desk.hear(Event::Asked {
        chat: thread,
        request: named("b"),
        wants,
        holds_turn: false,
    });
    desk.end(1, TurnEnd::Finished);
    desk.turn(1);
    desk.ask(Chat::Coordinator, "c", Question::new("Which year?", vec![]));
    desk.end(1, TurnEnd::Finished);
    desk.restart();
    assert!(!desk.press(thread, "a", Press::Skip));
    assert!(!desk.press(Chat::Coordinator, "c", Press::Skip));
    assert_eq!(
        desk.typed(Chat::Coordinator, Some((thread, "b")), "May"),
        Typed::Answer
    );
    assert_eq!(desk.answer_on_card("b").as_deref(), Some("Answered: May"));
}

#[test]
fn a_step_that_was_done_is_not_done_again() {
    let mut desk = Desk::with_threads(1);
    desk.inbox.report(desk.now, id(1), "one", false, 0);
    desk.now += Duration::from_secs(20);
    desk.inbox.hear(desk.now, Event::Time);
    desk.saved = desk.inbox.to_save().expect("it changed");
    let mut steps = Vec::new();
    let inbox = &mut desk.inbox;
    while let Some(step) = inbox.next().cloned() {
        steps.push(step.clone());
        inbox.done(desk.now, step.number);
    }
    assert_eq!(steps.len(), 2, "a card and a message: {steps:?}");
    // Killed after `count` of them.
    for count in 0..=2 {
        let done = desk.done + count as u64;
        let mut inbox =
            Inbox::open(Duration::ZERO, &desk.saved, done, &[], chance(9)).expect("an inbox");
        inbox.to_save();
        let left = inbox.next().map(|step| step.number);
        assert_eq!(left.filter(|number| *number <= done), None);
        let same = steps.get(count).map(|step| step.number);
        assert_eq!(left.is_some_and(|left| Some(left) == same), count < 2);
    }
}

#[test]
fn a_lost_file_never_repeats_a_number() {
    let mut inbox = Inbox::new("Website", 41, chance(9));
    inbox.hear(Duration::ZERO, Event::PersonWrote(Chat::Coordinator));
    let about = crate::desk::about(1, "Task");
    inbox.hear(
        Duration::ZERO,
        Event::ThreadStarted {
            thread: id(1),
            about,
        },
    );
    inbox.to_save();
    assert_eq!(inbox.next().map(|step| step.number), Some(42));
}

#[test]
fn a_secret_is_never_written_down() {
    let mut desk = Desk::with_threads(1);
    let thread = Chat::Thread(id(1));
    let secret = Question {
        is_secret: true,
        ..Question::new("The password?", vec![])
    };
    desk.ask(thread, "q", secret);
    desk.inbox
        .typed(desk.now, thread, Some((thread, named("q"))), "hunter2");
    let saved = desk.inbox.to_save().expect("it changed");
    assert!(!String::from_utf8(saved).expect("text").contains("hunter2"));
    desk.work();
    assert_eq!(
        desk.answers[0].2,
        Reply::Hidden("hunter2".into()),
        "its agent gets it"
    );
}

#[test]
fn what_people_and_agents_say_is_in_no_log() {
    let mut desk = Desk::with_threads(1);
    let thread = Chat::Thread(id(1));
    desk.ask(thread, "q", Question::new("hunter2?", vec![]));
    let now = desk.now;
    desk.inbox.typed(now, thread, None, "hunter2");
    desk.inbox.report(now, id(1), "hunter2", false, 0);
    desk.inbox.hear(now + Duration::from_secs(20), Event::Time);
    desk.inbox.to_save();
    let mut count = 0;
    while let Some(step) = desk.inbox.next().cloned() {
        assert!(!format!("{step:?}").contains("hunter2"), "{step:?}");
        desk.inbox.done(now, step.number);
        count += 1;
    }
    assert_eq!(count, 4, "the answer, two cards and a message");
}

#[test]
fn something_else_than_an_inbox_is_refused() {
    let mut desk = Desk::with_threads(1);
    desk.report(1, "one");
    assert!(open(&desk.saved).is_ok());
    for bytes in [
        &b""[..],
        b"{",
        b"[]",
        b"null",
        b"\xFF\xFE",
        &desk.saved[..desk.saved.len() / 2],
    ] {
        assert_eq!(open(bytes).err(), Some(Unreadable));
    }
    let mut large = desk.saved.clone();
    large.resize(65 * 1024 * 1024, b' ');
    assert_eq!(open(&large).err(), Some(Unreadable));
}

#[test]
fn it_is_only_written_when_something_changed() {
    let mut desk = Desk::with_threads(1);
    desk.inbox.hear(desk.now, Event::Time);
    desk.inbox.hear(
        desk.now,
        Event::Said {
            thread: id(1),
            words: "Hm".into(),
        },
    );
    desk.inbox.hear(
        desk.now,
        Event::Alive {
            thread: id(1),
            in_step: true,
        },
    );
    assert!(desk.inbox.to_save().is_none());
    desk.inbox.hear(
        desk.now,
        Event::Resolved {
            thread: id(1),
            is: true,
        },
    );
    assert!(desk.inbox.to_save().is_some());
    assert!(desk.inbox.to_save().is_none());
}

#[test]
fn an_answer_survives() {
    let mut desk = Desk::with_threads(1);
    let thread = Chat::Thread(id(1));
    desk.ask_person(thread, "q");
    assert!(
        desk.inbox
            .pressed(desk.now, thread, (thread, named("q")), Press::Skip)
    );
    desk.saved = desk.inbox.to_save().expect("it changed");
    desk.restart();
    assert_eq!(desk.answers, [(thread, "q".into(), Reply::Skip)]);
}

#[test]
fn hidden_muted_and_called_survive() {
    let mut desk = Desk::with_threads(1);
    desk.report(1, "one");
    desk.hear(Event::Hidden {
        thread: id(1),
        is: true,
    });
    desk.restart();
    desk.after(600);
    assert!(desk.told.is_empty());

    let mut desk = Desk::with_threads(1);
    desk.hear(Event::Project {
        name: "Website".into(),
        is_muted: true,
    });
    desk.restart();
    desk.hear(Event::Left);
    desk.ask_leave(1, "q", "execute");
    assert!(desk.notices.is_empty());

    let mut desk = Desk::with_threads(1);
    desk.hear(Event::Left);
    desk.ask_person(Chat::Thread(id(1)), "q");
    desk.end(1, TurnEnd::Finished);
    assert_eq!(desk.notices.len(), 2);
    desk.restart();
    desk.hear(Event::CameBack);
    assert_eq!(desk.notices.len(), 1);
    desk.press(Chat::Thread(id(1)), "q", Press::Skip);
    assert!(desk.notices.is_empty());
}

#[test]
fn what_a_thread_said_after_its_turn_survives() {
    let mut desk = Desk::with_threads(1);
    desk.background(1, 1, true);
    desk.report(1, "It is being tested");
    desk.end(1, TurnEnd::Finished);
    desk.background(1, 0, true);
    desk.say(1, "Two tests failed after all.");
    desk.restart();
    assert_eq!(desk.ends(), ["Finished: Two tests failed after all."]);
}

#[test]
fn an_older_file_never_repeats_a_number() {
    let desk = Desk::new();
    let mut inbox = Inbox::open(Duration::ZERO, &desk.saved, 90, &[], chance(9)).expect("an inbox");
    let about = crate::desk::about(1, "Task");
    inbox.hear(
        Duration::ZERO,
        Event::ThreadStarted {
            thread: id(1),
            about,
        },
    );
    inbox.to_save();
    assert_eq!(inbox.next().map(|step| step.number), Some(91));
    let far = Inbox::open(Duration::ZERO, &desk.saved, u64::MAX, &[], chance(9));
    assert_eq!(far.err(), Some(Unreadable), "no room to go on");
}

#[test]
fn the_fullest_inbox_can_be_read_back() {
    let long = "e\u{301}\u{302}\u{303}\u{304}".repeat(3_000);
    let mut desk = Desk::empty();
    for number in 1..=60 {
        desk.start(number);
        for ask in 0..6 {
            let question = Question {
                options: vec![
                    aere_wire::Choice {
                        label: long.clone(),
                        detail: Some(long.clone()),
                    };
                    8
                ],
                ..Question::new(long.clone(), vec![])
            };
            desk.ask(
                Chat::Thread(id(number)),
                &format!("q{number}-{ask}"),
                question,
            );
        }
        desk.report(number, &long);
    }
    // All cards are steps now, none of them done.
    desk.inbox
        .hear(desk.now, Event::PersonWrote(Chat::Coordinator));
    let saved = desk.inbox.to_save().expect("it changed");
    assert!(saved.len() > 5_000_000, "{}", saved.len());
    assert!(open(&saved).is_ok(), "{}", saved.len());
}

#[test]
fn signs_of_life_are_not_written_down() {
    let mut desk = Desk::with_threads(1);
    desk.background(1, 1, true);
    let again = |thread| Event::Background {
        thread,
        tasks: 1,
        in_turn: false,
    };
    desk.inbox.hear(desk.now, again(id(1)));
    desk.inbox.hear(desk.now, again(id(9)));
    assert!(desk.inbox.to_save().is_none());
}

#[test]
fn a_command_that_began_or_ended_is_written_down() {
    let mut desk = Desk::with_threads(1);
    desk.inbox.hear(
        desk.now,
        Event::Background {
            thread: id(1),
            tasks: 1,
            in_turn: true,
        },
    );
    assert!(desk.inbox.to_save().is_some());
    desk.report(1, "Done");
    assert_eq!(
        desk.inbox.report(desk.now, id(1), "Done", true, 0),
        Reported::Repeat
    );
    assert!(desk.inbox.to_save().is_some(), "that it is done now");
    desk.inbox.hear(desk.now, Event::ThreadWrote);
    assert!(desk.inbox.to_save().is_none());
}

#[test]
fn steps_out_of_order_are_refused() {
    let mut desk = Desk::new();
    let about = |number| crate::desk::about(number, "Task");
    for number in [1, 2] {
        let event = Event::ThreadStarted {
            thread: id(number),
            about: about(number),
        };
        desk.inbox.hear(desk.now, event);
    }
    let saved = String::from_utf8(desk.inbox.to_save().expect("it changed")).expect("text");
    let first = desk.done + 1;
    let step = |number: u64| format!("{{\"number\":{number},\"what\"");
    assert!(saved.contains(&step(first)) && saved.contains(&step(first + 1)));
    for number in [first, first - 1, first + 2] {
        let bad = saved.replace(&step(first + 1), &step(number));
        assert_eq!(open(bad.as_bytes()).err(), Some(Unreadable), "{number}");
    }
}

/// Its message begins again; the question it left to the person stands as it stood.
#[test]
fn a_question_is_still_there_when_its_thread_begins_again() {
    let mut desk = Desk::with_threads(1);
    let thread = Chat::Thread(id(1));
    desk.ask_person(thread, "a");
    desk.ask(thread, "b", Question::new("Now?", vec![]));
    desk.restart_with(&[id(1)]);
    assert!(!desk.press(thread, "b", Press::Skip), "of the turn");
    assert!(desk.press(thread, "a", Press::Skip));
}

/// The answer to it begins a turn, whatever became of the program.
#[test]
fn a_question_outlives_a_program_that_failed() {
    let mut desk = Desk::with_threads(1);
    let thread = Chat::Thread(id(1));
    desk.ask_person(thread, "a");
    desk.ask(thread, "b", Question::new("Now?", vec![]));
    desk.hear(Event::ProgramEnded {
        thread: id(1),
        failed: Some("It broke.".into()),
    });
    assert!(!desk.press(thread, "b", Press::Skip));
    assert!(desk.press(thread, "a", Press::Skip));
}

/// So many threads one after the other with nobody there, then the person is asked.
#[test]
fn threads_are_started_only_so_long_without_the_person() {
    let mut desk = Desk::with_threads(0);
    let mine = |desk: &mut Desk, number| {
        let about = About {
            origin: Origin::Person,
            ..about(number, "Their own")
        };
        let thread = id(number);
        desk.hear(Event::ThreadStarted { thread, about });
    };
    for number in 1..=MAX_STARTS_WITHOUT_PERSON {
        assert!(desk.inbox.may_start(), "{number}");
        desk.start(number);
        mine(&mut desk, 1_000 + number);
        if number % 5 == 0 {
            desk.restart();
        }
    }
    assert!(!desk.inbox.may_start());
    desk.restart();
    assert!(!desk.inbox.may_start());
    desk.person_wrote();
    assert!(desk.inbox.may_start());
}

/// What was heard for a write that failed is forgotten, all of it.
#[test]
fn what_was_never_written_down_was_never_heard() {
    let begin = || {
        let mut desk = Desk::with_threads(2);
        desk.ask_person(Chat::Thread(id(1)), "a");
        desk.report(2, "one");
        desk
    };
    let mut desk = begin();
    let before = desk.inbox.before();
    for event in [
        Event::OnScreen {
            chat: Chat::Coordinator,
            is: true,
        },
        Event::PersonWrote(Chat::Coordinator),
        Event::CoordinatorBusy,
        Event::CameBack,
        Event::Deleted { thread: id(2) },
        Event::ThreadWrote,
    ] {
        desk.inbox.hear(desk.now, event);
    }
    desk.inbox.undo(before);
    assert!(desk.inbox.to_save().is_none(), "nothing to write down");
    assert!(desk.inbox.next().is_none(), "nor to do");
    let after = |mut desk: Desk| {
        desk.after(60);
        desk.end(2, TurnEnd::Finished);
        let is_answered = desk.press(Chat::Thread(id(1)), "a", Press::Skip);
        desk.after(600);
        let notices: Vec<_> = desk.notices.into_values().collect();
        (desk.told, desk.shown.len(), is_answered, notices)
    };
    assert_eq!(after(desk), after(begin()));
}
