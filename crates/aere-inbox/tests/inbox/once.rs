//! The person hears once, when the work is done: what is folded meanwhile, what is owed, and what unfolds.

use aere_inbox::{
    Chat, Event, MAX_WITHOUT_PERSON, Outlook, Press, Reported, Settled, TELLS_AFTER, THEY_WAIT,
    TurnEnd,
};
use aere_wire::{CardKind, Question};

use crate::desk::{Desk, choices, id, lines};

const FOLDED: &str = "What you write now is folded away; the person sees what you write once no thread works. Question cards show at once.";
const SEEN: &str =
    "The person sees what you write now; your earlier answers to these updates are folded away.";
const NOTHING: &str = "If nothing needs doing, end your turn without replying.";

/// What the newest message says about how things stand.
fn stands(desk: &Desk) -> &str {
    let first = desk.last_told().lines().next().expect("it was told");
    let after = ["No new thread updates. ", "read_thread has the details. "];
    let words = after.iter().find_map(|words| first.split_once(words));
    words.expect("the first line").1
}

/// `count` threads, of which the last is done, and what the coordinator wrote about it is folded.
fn folded(count: u32) -> Desk {
    let mut desk = Desk::with_threads(count);
    desk.end(count, TurnEnd::Finished);
    desk.after(20);
    desk.answers("That one is done.");
    assert_eq!((desk.told.len(), &*desk.folds), (1, &[true][..]));
    desk
}

fn digest(desk: &Desk) -> Option<&str> {
    desk.notices.get("digest").map(|(_, body)| body.as_str())
}

#[test]
fn the_person_hears_once_when_the_work_is_done() {
    // Nothing was kept back: as ever.
    let mut desk = Desk::with_threads(2);
    desk.report(1, "one");
    desk.end(1, TurnEnd::Finished);
    desk.report(2, "two");
    desk.end(2, TurnEnd::Finished);
    desk.after(1);
    assert_eq!(stands(&desk), NOTHING);
    assert_eq!(desk.folds, [false]);
    desk.answers("Both are done.");
    desk.after(2_000);
    assert_eq!(desk.told.len(), 1, "nothing is owed");

    // One works on: what is written about the other one is folded, and told when all is done.
    let mut desk = folded(3);
    assert_eq!(
        stands(&desk),
        format!("t1 and t2 still work. {FOLDED} {NOTHING}")
    );
    desk.end(2, TurnEnd::Finished);
    desk.after(20);
    assert_eq!(stands(&desk), format!("t1 still works. {FOLDED} {NOTHING}"));
    desk.answers("");
    desk.end(1, TurnEnd::Finished);
    desk.after(1);
    assert_eq!(stands(&desk), format!("No other thread is working. {SEEN}"));
    assert_eq!(desk.folds, [true, true, false]);
    desk.answers("All three are done.");
    assert_eq!(desk.inbox.wakes_at(), None);
    assert_eq!(desk.folds, [true, true, false], "nothing unfolds");
}

#[test]
fn a_thread_that_reports_in_the_middle_of_its_turn_is_the_news() {
    let mut desk = Desk::with_threads(1);
    desk.report(1, "Half of it");
    desk.after(20);
    assert_eq!(
        stands(&desk),
        NOTHING,
        "it isn't named as one of the others"
    );
    assert_eq!(desk.folds, [false]);
}

#[test]
fn what_is_done_so_far_after_ten_minutes() {
    let mut desk = folded(2);
    let minutes = TELLS_AFTER.as_secs();
    desk.after(minutes - 1);
    assert_eq!(desk.told.len(), 1);
    desk.after(1);
    assert_eq!(
        desk.last_told(),
        format!("No new thread updates. t1 still works. {SEEN}")
    );
    assert_eq!(desk.folds, [true, false]);
    desk.answers("Half of it is done.");
    desk.after(2 * minutes);
    assert_eq!(desk.told.len(), 2, "once: nothing new is owed");

    // The time starts with the first one that was folded, and a note that comes then says it too.
    let mut desk = folded(3);
    desk.after(minutes - 10);
    desk.end(2, TurnEnd::Finished);
    desk.after(20);
    assert_eq!(desk.told.len(), 2);
    assert_eq!(lines(desk.last_told()).len(), 1);
    assert_eq!(stands(&desk), format!("t1 still works. {SEEN}"));
}

#[test]
fn what_is_done_so_far_is_not_told_while_nobody_is_there() {
    let mut desk = folded(3);
    desk.hear(Event::Left);
    desk.after(2_000);
    assert_eq!(desk.told.len(), 1);
    // The line about the absence says how things stand, so the time starts again.
    desk.report(1, "Half of it");
    desk.after(20);
    desk.answers("");
    let told = desk.told.len();
    desk.hear(Event::CameBack);
    desk.after(TELLS_AFTER.as_secs() - 1);
    assert_eq!(desk.told.len(), told);
    desk.after(1);
    assert_eq!(desk.told.len(), told + 1);
}

#[test]
fn a_question_of_the_persons_is_answered_in_the_open_and_the_time_starts_again() {
    let mut desk = folded(2);
    desk.after(500);
    desk.hear(Event::PersonWrote(Chat::Coordinator));
    desk.answers("It goes well.");
    desk.after(500);
    assert_eq!(desk.told.len(), 1);
    desk.after(100);
    assert_eq!(desk.told.len(), 2);
}

#[test]
fn what_it_wrote_last_unfolds_when_the_last_thread_ends_without_a_note() {
    let mut desk = folded(2);
    desk.end(1, TurnEnd::Stopped);
    desk.after(1);
    assert_eq!(desk.folds, [true]);
    desk.after(1);
    assert_eq!(desk.folds, [false]);
    desk.after(2_000);
    assert_eq!(desk.told.len(), 1, "it needed no turn for that");

    // Only the newest that says something.
    let mut desk = folded(3);
    desk.end(2, TurnEnd::Finished);
    desk.after(20);
    desk.answers("");
    desk.end(1, TurnEnd::Stopped);
    desk.after(5);
    assert_eq!(desk.folds, [false, true]);

    // It wrote nothing: it is asked.
    let mut desk = Desk::with_threads(2);
    desk.end(2, TurnEnd::Finished);
    desk.after(20);
    desk.answers("");
    desk.end(1, TurnEnd::Stopped);
    desk.after(2);
    let expected = format!("No new thread updates. No other thread is working. {SEEN}");
    assert_eq!(desk.last_told(), expected);
    desk.answers("");
    desk.after(2_000);
    assert_eq!(desk.told.len(), 2, "once");

    // Something was said in the open since: that would stand too far up.
    let mut desk = folded(2);
    desk.hear(Event::PersonWrote(Chat::Coordinator));
    desk.answers("It goes well.");
    desk.end(1, TurnEnd::Stopped);
    desk.after(2);
    assert_eq!((desk.told.len(), desk.folds[0]), (2, true));
}

#[test]
fn a_coordinator_that_could_tell_and_wrote_nothing_told_it_before() {
    let mut desk = folded(2);
    desk.end(1, TurnEnd::Finished);
    desk.after(1);
    desk.answers("");
    assert_eq!(desk.folds, [false, false]);
    desk.after(2_000);
    assert_eq!(desk.told.len(), 2);
}

#[test]
fn it_is_owed_until_it_was_said() {
    let mut desk = folded(2);
    desk.end(1, TurnEnd::Finished);
    desk.after(1);
    desk.hear(Event::CoordinatorRests { is_stopped: false });
    desk.after(2_000);
    assert_eq!(desk.told.len(), 2, "it would fail again");
    // The person tries again, and hears it with the next note.
    desk.hear(Event::PersonWrote(Chat::Coordinator));
    desk.hear(Event::CoordinatorBusy);
    desk.turn(1);
    desk.end(1, TurnEnd::Finished);
    desk.hear(Event::CoordinatorFree);
    desk.after(1);
    assert_eq!(stands(&desk), format!("No other thread is working. {SEEN}"));

    // Stopped by the person: they saw it.
    let mut desk = folded(2);
    desk.end(1, TurnEnd::Finished);
    desk.after(1);
    desk.hear(Event::CoordinatorRests { is_stopped: true });
    desk.person_wrote();
    desk.after(2_000);
    assert_eq!(desk.told.len(), 2);
}

#[test]
fn what_is_owed_survives_a_restart() {
    let mut desk = folded(2);
    desk.restart_with(&[id(1)]);
    desk.turn(1);
    desk.end(1, TurnEnd::Finished);
    desk.after(1);
    assert_eq!(stands(&desk), format!("No other thread is working. {SEEN}"));

    // Nothing works any more, and nobody says so.
    let mut desk = folded(2);
    desk.restart_with(&[id(1)]);
    desk.after(2);
    assert_eq!((desk.told.len(), desk.folds[0]), (1, false));

    // The engine ended right after it was told.
    let mut desk = Desk::with_threads(2);
    desk.end(2, TurnEnd::Finished);
    desk.now += std::time::Duration::from_secs(20);
    desk.inbox.hear(desk.now, Event::Time);
    desk.saved = desk.inbox.to_save().expect("a message to send");
    desk.done = desk.inbox.next().expect("the message").number;
    desk.restart_with(&[id(1)]);
    desk.after(2);
    let expected = format!("No new thread updates. No other thread is working. {SEEN}");
    assert_eq!(desk.last_told(), expected);
}

#[test]
fn a_thread_that_waits_for_the_person_is_not_done() {
    let mut desk = Desk::with_threads(3);
    desk.ask_leave(2, "p", "execute");
    desk.end(3, TurnEnd::Finished);
    desk.after(20);
    assert_eq!(
        stands(&desk),
        format!("t1 still works. t2 waits for the person's answer. {FOLDED} {NOTHING}")
    );
    desk.answers("One of three.");
    desk.end(1, TurnEnd::Stopped);
    desk.after(60);
    assert_eq!(desk.folds, [true], "t2 has more to come");
    // A thread whose deletion can be taken back holds nothing up.
    desk.hear(Event::Hidden {
        thread: id(2),
        is: true,
    });
    desk.after(2);
    assert_eq!(desk.folds, [false]);
}

#[test]
fn a_question_is_not_folded_and_what_is_said_to_its_answer_neither() {
    // Its card is in front of the person already.
    let mut desk = Desk::with_threads(2);
    desk.ask_leave(2, "p", "execute");
    desk.report(2, "I need an answer");
    desk.after(5);
    assert_eq!(stands(&desk), format!("t1 still works. {NOTHING}"));
    assert_eq!(desk.folds, [false]);

    // The coordinator asks the person while the others work.
    let question = || Question::new("Which?", choices(&["This", "That"]));
    for is_pressed in [true, false] {
        let mut desk = Desk::with_threads(2);
        desk.end(2, TurnEnd::Finished);
        desk.after(20);
        desk.writes("Let me ask.");
        desk.ask(Chat::Coordinator, "q", question());
        if is_pressed {
            assert!(desk.press(Chat::Coordinator, "q", Press::Choices(&[0])));
        } else {
            desk.settled(Chat::Coordinator, "q", Settled::Answered("This".into()));
        }
        desk.answers("This one, then.");
        desk.end(1, TurnEnd::Stopped);
        desk.after(2);
        assert_eq!(desk.told.len(), 2, "the newest words are seen already");
    }

    // One it doesn't wait for: the answer comes as a message.
    let mut desk = Desk::with_threads(2);
    desk.end(2, TurnEnd::Finished);
    desk.after(20);
    desk.ask_person(Chat::Coordinator, "q");
    desk.answers("I asked.");
    assert!(desk.press(Chat::Coordinator, "q", Press::Skip));
    desk.hear(Event::MessageCame);
    desk.answers("All right.");
    desk.end(1, TurnEnd::Stopped);
    desk.after(2);
    assert_eq!(desk.told.len(), 2);
}

#[test]
fn an_agents_message_is_answered_in_the_open() {
    for event in [Event::ThreadWrote, Event::OtherProjectWrote] {
        let mut desk = Desk::with_threads(2);
        desk.end(2, TurnEnd::Finished);
        desk.after(20);
        desk.hear(event);
        desk.answers("Do it like this.");
        desk.end(1, TurnEnd::Stopped);
        desk.after(2);
        assert_eq!((desk.told.len(), desk.folds[0]), (2, true));
    }
}

#[test]
fn a_stuck_thread_is_told_at_once() {
    let mut desk = Desk::with_threads(3);
    desk.report(3, "No key");
    assert_eq!(desk.report_as(3, "No key", Outlook::Stuck), Reported::Taken);
    assert_eq!(
        desk.report_as(3, "No key", Outlook::Stuck),
        Reported::Repeat
    );
    desk.end(3, TurnEnd::Finished);
    let stuck = |card: &&CardKind| matches!(card, CardKind::Ended { how, text, .. } if how == "Stuck" && text == "No key");
    assert_eq!(desk.cards().iter().filter(|card| stuck(card)).count(), 1);
    assert!(desk.resolved.is_empty());
    desk.after(4);
    assert!(desk.told.is_empty());
    desk.after(1);
    assert!(lines(desk.last_told())[1].contains("(Codex) is stuck. Outcome: No key"));
    assert_eq!(
        stands(&desk),
        "t1 and t2 still work. The person sees what you write now."
    );
    assert_eq!(desk.folds, [false]);
    desk.answers("It needs a key.");

    // One that failed is the same, and says so when it was the last.
    desk.end(2, TurnEnd::Finished);
    desk.after(20);
    desk.answers("Two is done.");
    desk.end(1, TurnEnd::Failed("No network".into()));
    desk.after(5);
    assert_eq!(stands(&desk), format!("No other thread is working. {SEEN}"));
    desk.answers("One failed.");
    desk.after(2_000);
    assert_eq!(desk.told.len(), 3);
}

#[test]
fn a_stuck_thread_calls_a_person_who_is_away() {
    let mut desk = Desk::with_threads(2);
    desk.report_as(1, "No key", Outlook::Stuck);
    assert!(desk.notices.is_empty(), "they are here");
    desk.hear(Event::Left);
    desk.report_as(1, "Still no key", Outlook::Stuck);
    let key = format!("stuck.{}", id(1));
    let (title, body) = &desk.notices[&key];
    assert_eq!(
        (&**title, &**body),
        ("t1 \u{B7} Task 1 is stuck", "Still no key")
    );
    desk.end(2, TurnEnd::Failed("No network".into()));
    let key = format!("stuck.{}", id(2));
    assert_eq!(desk.notices[&key].0, "t2 \u{B7} Task 2 failed");
    // Another agent goes on with it, or it is deleted: nobody has to look any more.
    desk.hear(Event::GoesOn { thread: id(2) });
    assert_eq!(desk.notices.len(), 1);
    desk.restart_with(&[id(1), id(2)]);
    desk.hear(Event::CameBack);
    assert!(desk.notices.is_empty(), "also after a restart");

    let mut desk = Desk::with_threads(1);
    desk.hear(Event::Left);
    desk.report_as(1, "No key", Outlook::Stuck);
    desk.hear(Event::Deleted { thread: id(1) });
    assert!(desk.notices.is_empty());

    let mut desk = Desk::with_threads(1);
    desk.hear(Event::Project {
        name: "Website".into(),
        is_muted: true,
    });
    desk.hear(Event::Left);
    desk.report_as(1, "No key", Outlook::Stuck);
    assert!(desk.notices.is_empty());
}

#[test]
fn a_person_who_is_away_gets_the_coordinators_words_once() {
    let mut desk = Desk::with_threads(2);
    desk.hear(Event::Left);
    desk.end(2, TurnEnd::Finished);
    desk.after(20);
    desk.answers("Two is done.");
    assert_eq!(digest(&desk), None, "the other one still works");
    desk.end(1, TurnEnd::Finished);
    assert_eq!(digest(&desk), None, "the coordinator will tell them");
    desk.after(1);
    desk.writes("Let me look.");
    desk.writes("**Both** are done, see `main`.\n\nMore below.");
    assert_eq!(digest(&desk), None, "it writes");
    desk.hear(Event::CoordinatorFree);
    let words = "Both are done, see main. More below.";
    assert_eq!(digest(&desk), Some(words));
    // Nothing new: not again.
    desk.notices.clear();
    desk.hear(Event::CoordinatorFree);
    desk.after(2_000);
    assert_eq!(digest(&desk), None);
    // The next piece of work.
    desk.turn(1);
    desk.end(1, TurnEnd::Finished);
    desk.after(1);
    desk.answers("");
    let count = "3 updates from its threads while you were away.";
    assert_eq!(digest(&desk), Some(count), "it said nothing about it");
    desk.hear(Event::CameBack);
    assert_eq!(digest(&desk), None);
}

#[test]
fn the_notification_has_what_unfolds() {
    let mut desk = folded(2);
    desk.hear(Event::Left);
    desk.turn(2);
    desk.end(2, TurnEnd::Finished);
    desk.after(20);
    desk.answers("Two is done, again.");
    desk.end(1, TurnEnd::Stopped);
    desk.after(2);
    assert_eq!(digest(&desk), Some("Two is done, again."));
}

#[test]
fn a_coordinator_that_tells_nothing_does_not_hold_up_the_notification() {
    let count = Some("1 update from its threads while you were away.");
    let away = || {
        let mut desk = Desk::with_threads(1);
        desk.hear(Event::Left);
        desk
    };
    // Its turn failed.
    let mut desk = away();
    desk.end(1, TurnEnd::Finished);
    desk.after(1);
    assert_eq!(digest(&desk), None);
    desk.hear(Event::CoordinatorRests { is_stopped: false });
    assert_eq!(digest(&desk), count);

    // It asks the person something first.
    let mut desk = away();
    desk.end(1, TurnEnd::Finished);
    desk.after(1);
    let question = Question::new("Which?", choices(&["This", "That"]));
    desk.ask(Chat::Coordinator, "q", question);
    assert_eq!(digest(&desk), count);

    // It took no message.
    let mut desk = away();
    desk.end(1, TurnEnd::Finished);
    desk.now += std::time::Duration::from_secs(1);
    desk.inbox.hear(desk.now, Event::Time);
    desk.saved = desk.inbox.to_save().expect("a message to send");
    let number = desk.inbox.next().expect("the message").number;
    desk.inbox.refused(desk.now, number);
    desk.work();
    assert_eq!(digest(&desk), count);
    desk.hear(Event::CoordinatorFree);
    desk.answers("One is done.");
    assert_eq!(digest(&desk), Some("One is done."), "in its place");
}

/// What it wrote last doesn't stay folded because the notes wait for the person's word.
#[test]
fn notes_that_wait_for_the_person_do_not_keep_it_folded() {
    let mut desk = Desk::with_threads(2);
    for number in 0..=MAX_WITHOUT_PERSON {
        desk.turn(2);
        desk.end(2, TurnEnd::Finished);
        desk.after(25);
        if desk.told.len() > number as usize {
            desk.answers("That one is done.");
        }
    }
    assert!(desk.said.values().any(|words| words == THEY_WAIT));
    let told = desk.told.len();
    assert_eq!(desk.folds.last(), Some(&true));
    desk.end(1, TurnEnd::Stopped);
    desk.after(2);
    assert_eq!(desk.folds.last(), Some(&false));
    desk.after(2_000);
    assert_eq!(desk.told.len(), told);
}

#[test]
fn a_new_coordinator_owes_nothing() {
    let mut desk = folded(2);
    desk.hear(Event::CoordinatorDeleted);
    desk.hear(Event::CoordinatorFree);
    desk.end(1, TurnEnd::Stopped);
    desk.after(2_000);
    assert_eq!((desk.told.len(), desk.folds[0]), (1, true));
}
