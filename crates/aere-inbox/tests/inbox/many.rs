//! A project may have any number of threads: nothing they say is lost, and they come to an end all the same.

use aere_inbox::{
    Chat, Event, MAX_ALONG, MAX_NOTES_OF_ONE, MAX_REPORTS, MAX_WITHOUT_PERSON, SAME_ROUND,
    THEY_WAIT, TurnEnd,
};
use aere_wire::CardKind;

use crate::desk::{Desk, id, lines};

const MOST: usize = MAX_WITHOUT_PERSON as usize;

/// The thread says something new, and the coordinator's turn about it is over long after.
fn a_round_about(desk: &mut Desk, number: u32) {
    let text = format!("At {:?}", desk.now);
    desk.report(number, &text);
    desk.after(SAME_ROUND.as_secs());
    desk.hear(Event::CoordinatorFree);
}

#[test]
fn every_report_of_forty_threads_arrives() {
    let mut desk = Desk::with_threads(40);
    desk.hear(Event::CoordinatorBusy);
    for number in 1..=40 {
        for part in 1..=3 {
            desk.report(number, &format!("part {part} of {number}."));
        }
        desk.end(number, TurnEnd::Finished);
    }
    desk.hear(Event::CoordinatorFree);
    desk.after(20);
    assert_eq!(desk.told.len(), 1);
    let told = lines(desk.last_told());
    assert_eq!(told.len(), 120);
    assert!(told[119].ends_with("part 3 of 40."), "{}", told[119]);
    let reports = |card: &&&CardKind| matches!(card, CardKind::Report { .. });
    assert_eq!(desk.cards().iter().filter(reports).count(), 120);
    assert_eq!(desk.inbox.reports().count(), MAX_REPORTS);
}

#[test]
fn a_threads_latest_report_is_never_dropped() {
    let mut desk = Desk::with_threads(MAX_REPORTS as u32 + 20);
    desk.report(1, "early");
    desk.report(1, "its latest");
    for number in 2..=MAX_REPORTS as u32 + 20 {
        desk.report(number, "one");
    }
    let reports: Vec<_> = desk.inbox.reports().collect();
    assert_eq!(reports.len(), MAX_REPORTS + 20);
    assert_eq!(reports[0].text, "its latest");
}

#[test]
fn threads_that_finish_one_after_another_all_get_through() {
    let mut desk = Desk::with_threads(40);
    for number in 1..=40 {
        desk.report(number, "It is done");
        desk.end(number, TurnEnd::Finished);
        desk.after(SAME_ROUND.as_secs());
        desk.hear(Event::CoordinatorFree);
    }
    assert_eq!(desk.told.len(), 40);
    assert!(desk.said.is_empty());
}

#[test]
fn a_round_of_threads_counts_once() {
    let mut desk = Desk::with_threads(1);
    for _ in 1..MOST {
        a_round_about(&mut desk, 1);
    }
    assert_eq!(desk.told.len(), MOST - 1);
    // Three threads that the coordinator started when it heard that, done 30 seconds after each other.
    for number in 2..=4 {
        desk.start(number);
        desk.turn(number);
    }
    for number in 2..=4 {
        desk.report(number, "It is done");
        desk.end(number, TurnEnd::Finished);
        desk.after(30);
        desk.hear(Event::CoordinatorFree);
    }
    assert_eq!(desk.told.len(), MOST + 2);
}

/// What a thread says for the second time may be about what the coordinator told it meanwhile, and one that begins after the
/// message was started by it.
#[test]
fn only_what_was_at_work_then_is_of_the_same_round() {
    let mut counted = Desk::with_threads(2);
    let mut rounds = 0;
    while counted.said.is_empty() {
        counted.report(1 + rounds % 2, &format!("update {rounds}"));
        counted.after(25);
        counted.hear(Event::CoordinatorFree);
        rounds += 1;
        assert!(rounds < 100, "it never ends");
    }
    // t1 counts, t2 is of its round; then t1 counts again, and so on, twice for each of them.
    assert_eq!(counted.told.len(), MOST + 2 * MAX_ALONG as usize);

    let mut desk = Desk::with_threads(1);
    for number in 2..100 {
        desk.report(number - 1, "It is done");
        desk.end(number - 1, TurnEnd::Finished);
        desk.after(25);
        desk.start(number);
        desk.turn(number);
        desk.hear(Event::CoordinatorFree);
    }
    assert_eq!(desk.said.len(), 1, "a thread for every note stops");
    // Twice for the first one, and forty times for all it started by itself.
    assert_eq!(desk.told.len(), 42);
}

/// Whatever they do, and however many there are: twice for each thread, and twice more along with another one.
#[test]
fn threads_that_never_stop_come_to_an_end() {
    let mut desk = Desk::with_threads(20);
    for round in 0..100 {
        for number in 1..=20 {
            desk.report(number, &format!("{number} in {round}"));
            desk.after(2);
            desk.hear(Event::CoordinatorFree);
        }
    }
    desk.after(600);
    assert_eq!(desk.said.len(), 1);
    assert!((40..=80).contains(&desk.told.len()), "{}", desk.told.len());
}

#[test]
fn a_thread_that_says_a_lot_doesnt_make_the_message_long() {
    let mut desk = Desk::with_threads(2);
    desk.hear(Event::CoordinatorBusy);
    desk.report(2, "Only this");
    for number in 0..30 {
        desk.report(1, &format!("update {number}"));
        desk.after(20);
    }
    desk.hear(Event::CoordinatorFree);
    desk.after(20);
    let told = lines(desk.last_told());
    assert_eq!(told.len(), 1 + 1 + MAX_NOTES_OF_ONE, "{told:?}");
    assert!(told[0].starts_with("- (older"), "{}", told[0]);
    assert!(told[1].contains("Only this"), "{}", told[1]);
    assert!(told[2].contains("update 18"), "{}", told[2]);
}

/// The notes beside the newest counted message are about its round only for so long, and only if their threads were at work then.
#[test]
fn what_isnt_of_the_round_waits_for_the_person() {
    let at_the_limit = |before: fn(&mut Desk)| {
        let mut desk = Desk::with_threads(3);
        for _ in 1..MOST {
            a_round_about(&mut desk, 1);
        }
        before(&mut desk);
        desk.report(1, "The last one that counts");
        desk.after(20);
        desk.hear(Event::CoordinatorFree);
        assert_eq!(desk.told.len(), MOST);
        desk
    };
    let mut works = at_the_limit(|_| ());
    works.report(2, "one");
    works.after(20);
    works.hear(Event::CoordinatorFree);
    assert_eq!(works.told.len(), MOST + 1);
    works.report(2, "two");
    works.after(20);
    assert_eq!(works.told.len(), MOST + 1, "only once in a round");
    assert_eq!(works.said.len(), 1);

    let mut later = at_the_limit(|_| ());
    later.after(SAME_ROUND.as_secs());
    later.report(2, "one");
    later.after(20);
    assert_eq!((later.told.len(), later.said.len()), (MOST, 1), "too late");

    let mut rested = at_the_limit(|desk| desk.end(2, TurnEnd::Finished));
    // (That it ended was told with t1's.)
    rested.turn(2);
    rested.report(2, "one");
    rested.after(20);
    assert_eq!(
        (rested.told.len(), rested.said.len()),
        (MOST, 1),
        "it rested"
    );
}

#[test]
fn the_person_begins_a_new_count() {
    let mut desk = Desk::with_threads(3);
    desk.report(1, "one");
    desk.after(20);
    desk.person_wrote();
    // t2 was at work beside t1's, but the person wrote since: it counts.
    for number in 0..MOST {
        assert!(desk.said.is_empty(), "{number}");
        a_round_about(&mut desk, 2);
    }
    a_round_about(&mut desk, 2);
    assert_eq!(desk.told.len(), 1 + MOST);
    assert_eq!(desk.said.len(), 1);
}

/// What waits when the person writes is what they write about.
#[test]
fn what_waits_when_the_person_writes_is_part_of_what_they_want() {
    let mut desk = Desk::with_threads(10);
    desk.hear(Event::CoordinatorBusy);
    for number in 1..=10 {
        desk.report(number, "one");
    }
    desk.person_wrote();
    desk.after(20);
    desk.hear(Event::CoordinatorFree);
    while desk.said.is_empty() {
        a_round_about(&mut desk, 1);
        assert!(desk.told.len() < 100, "it never ends");
    }
    assert_eq!(desk.told.len(), 20);
}

/// More may go once there is something about more threads.
#[test]
fn notes_that_wait_go_with_those_of_more_threads() {
    let mut desk = Desk::with_threads(1);
    for _ in 0..=MOST {
        a_round_about(&mut desk, 1);
    }
    assert_eq!((desk.told.len(), desk.said.len()), (MOST, 1));
    for number in 2..=4 {
        desk.start(number);
        desk.turn(number);
        desk.report(number, "It is done");
        desk.end(number, TurnEnd::Finished);
    }
    desk.after(20);
    assert_eq!(desk.told.len(), MOST + 1);
    assert_eq!(lines(desk.last_told()).len(), 4);
}

#[test]
fn research_first_and_then_many_threads_goes_on() {
    let mut desk = Desk::with_threads(1);
    a_round_about(&mut desk, 1);
    // It was the note that made the coordinator start them.
    for number in 2..=31 {
        desk.start(number);
        desk.turn(number);
        assert!(desk.inbox.was_started_alone(id(number)));
    }
    for number in 2..=31 {
        a_round_about(&mut desk, number);
    }
    assert_eq!(desk.told.len(), 31);
    assert!(desk.said.is_empty());
}

#[test]
fn threads_for_the_person_are_not_started_alone() {
    let mut desk = Desk::with_threads(1);
    let is_alone = |desk: &mut Desk, number| {
        desk.start(number);
        desk.inbox.was_started_alone(id(number))
    };
    assert!(!desk.inbox.was_started_alone(id(1)));
    desk.hear(Event::ThreadWrote);
    assert!(is_alone(&mut desk, 2));
    desk.hear(Event::OtherProjectWrote);
    assert!(!desk.inbox.was_started_alone(id(2)));
    assert!(!is_alone(&mut desk, 3));
    a_round_about(&mut desk, 1);
    assert!(is_alone(&mut desk, 4));
    desk.ask_person(Chat::Coordinator, "q");
    desk.typed(Chat::Coordinator, Some((Chat::Coordinator, "q")), "Yes");
    assert!(!is_alone(&mut desk, 5), "the person answered");
    desk.restart();
    assert!(desk.inbox.was_started_alone(id(4)), "it was written down");
    desk.person_wrote();
    assert!(!desk.inbox.was_started_alone(id(4)));
}

#[test]
fn the_chat_says_once_that_notes_wait_for_the_person() {
    let mut desk = Desk::with_threads(1);
    for _ in 0..MOST {
        a_round_about(&mut desk, 1);
        assert!(desk.said.is_empty());
    }
    for _ in 0..3 {
        a_round_about(&mut desk, 1);
        assert_eq!(desk.said.values().collect::<Vec<_>>(), [THEY_WAIT]);
        assert_eq!(desk.inbox.wakes_at(), None);
        assert_eq!(desk.told.len(), MOST);
    }
    desk.restart();
    desk.after(600);
    assert_eq!(desk.said.len(), 1, "not again after a restart");
    desk.person_wrote();
    assert_eq!(desk.told.len(), MOST + 1);
    desk.hear(Event::CoordinatorFree);
    for _ in 0..MOST {
        a_round_about(&mut desk, 1);
    }
    assert_eq!(desk.said.len(), 2, "the person wrote in between");
}

/// The coordinator took none of it, so nothing was counted, and who was of the round still is.
#[test]
fn a_refused_message_leaves_the_round_as_it_was() {
    let mut desk = Desk::with_threads(2);
    desk.report(1, "one");
    desk.after(20);
    desk.hear(Event::CoordinatorFree);
    desk.report(2, "two");
    desk.now += std::time::Duration::from_secs(20);
    for _ in 0..3 {
        desk.inbox.hear(desk.now, Event::CoordinatorFree);
        desk.inbox.to_save();
        let number = desk.inbox.next().expect("a message").number;
        desk.inbox.refused(desk.now, number);
    }
    desk.hear(Event::CoordinatorFree);
    assert_eq!(desk.told.len(), 2);
    desk.end(2, TurnEnd::Stopped);
    desk.hear(Event::CoordinatorFree);
    // One was counted so far.
    for left in (0..MOST - 1).rev() {
        desk.after(SAME_ROUND.as_secs());
        a_round_about(&mut desk, 1);
        assert!(desk.said.is_empty(), "{left}");
    }
    a_round_about(&mut desk, 1);
    assert_eq!(desk.said.len(), 1);
}
