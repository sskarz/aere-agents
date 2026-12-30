//! Threads that start, end and leave work in the background.

use aere_inbox::{Chat, Event, MAX_CARDS, Outlook, Shown, TurnEnd};
use aere_wire::CardKind;

use crate::desk::{Desk, id, lines, named, notice};

/// t1's turn ended with a command still running.
fn in_background(reports: bool) -> Desk {
    let mut desk = Desk::with_threads(1);
    desk.background(1, 1, true);
    if reports {
        desk.report(1, "It is being tested");
        desk.after(20);
        desk.hear(Event::CoordinatorFree);
        desk.told.clear();
    }
    desk.end(1, TurnEnd::Finished);
    desk.background(1, 1, false);
    desk
}

#[test]
fn every_thread_that_starts_gets_a_card() {
    let desk = Desk::with_threads(1);
    let cards = desk.cards();
    assert!(
        matches!(cards[..], [CardKind::ThreadStarted { thread, label, agent, title }]
            if *thread == id(1) && label == "t1" && agent == "codex" && title == "Task 1"),
    );
}

#[test]
fn a_turn_that_ends_without_a_report_gets_a_card() {
    let ends = [
        (TurnEnd::Finished, "Finished: Last words"),
        (TurnEnd::Failed("No network".into()), "Failed: No network"),
        (TurnEnd::PlanDeclined, "Plan declined: Last words"),
        (
            TurnEnd::Held,
            "Waits for you: (Its message waits in its chat until the person sends it.)",
        ),
    ];
    for (how, card) in ends {
        let mut desk = Desk::with_threads(1);
        desk.say(1, "First words");
        desk.say(1, "Last words");
        desk.end(1, how);
        assert_eq!(desk.ends(), [card]);
    }

    let mut desk = Desk::with_threads(1);
    desk.end(1, TurnEnd::Finished);
    desk.turn(1);
    desk.end(1, TurnEnd::PlanDeclined);
    desk.turn(1);
    desk.say(1, &"z".repeat(5_000));
    desk.end(1, TurnEnd::Finished);
    let ends = desk.ends();
    assert_eq!(
        ends[0],
        "Finished: (It said nothing at the end of its turn.)"
    );
    assert_eq!(
        ends[1],
        "Plan declined: (It waits for the person to say what to change.)"
    );
    assert_eq!(ends[2].chars().count(), "Finished: ".len() + 600);
}

#[test]
fn an_end_that_somebody_knows_of_gets_no_card() {
    let mut desk = Desk::with_threads(1);
    desk.end(1, TurnEnd::Stopped);
    assert!(desk.ends().is_empty(), "the person pressed Stop");

    desk.turn(1);
    desk.report(1, "Done");
    desk.end(1, TurnEnd::Finished);
    assert!(desk.ends().is_empty(), "it reported");
    desk.turn(1);
    desk.end(1, TurnEnd::Finished);
    assert_eq!(desk.ends().len(), 1, "that was the turn before");

    let quiet = Event::TurnEnded {
        thread: id(1),
        how: TurnEnd::Finished,
        is_quiet: true,
    };
    desk.turn(1);
    desk.hear(quiet);
    assert_eq!(
        desk.ends().len(),
        1,
        "a command that only looks after the chat"
    );
}

#[test]
fn a_turn_the_person_watches_gets_no_card() {
    // On screen, for the person, away: whether there is a card.
    let cases = [
        (true, true, false, false),
        (false, true, false, true),
        (true, false, false, true),
        (true, true, true, true),
    ];
    for (is_on_screen, for_person, is_away, has_card) in cases {
        let mut desk = Desk::with_threads(1);
        let thread = id(1);
        desk.hear(Event::OnScreen {
            chat: Chat::Thread(thread),
            is: is_on_screen,
        });
        desk.hear(Event::TurnStarted { thread, for_person });
        if is_away {
            desk.hear(Event::Left);
        }
        desk.end(1, TurnEnd::Finished);
        let case = (is_on_screen, for_person, is_away);
        assert_eq!(!desk.ends().is_empty(), has_card, "{case:?}");
    }
}

#[test]
fn a_failure_after_a_report_is_told_too() {
    let mut desk = Desk::with_threads(1);
    desk.report(1, "Nearly there");
    desk.hear(Event::ProgramEnded {
        thread: id(1),
        failed: Some("It crashed".into()),
    });
    assert_eq!(desk.ends(), ["Failed: It crashed"]);
    desk.hear(Event::ProgramEnded {
        thread: id(1),
        failed: Some("It crashed".into()),
    });
    assert_eq!(desk.ends().len(), 1, "it had nothing to do any more");
    desk.end(1, TurnEnd::Failed("It crashed".into()));
    assert_eq!(desk.ends().len(), 1, "nor does its turn end a second time");
}

#[test]
fn cards_wait_for_the_persons_first_message() {
    let mut desk = Desk::empty();
    desk.start(1);
    desk.turn(1);
    desk.ask_leave(1, "old", "execute");
    desk.ask_leave(1, "open", "execute");
    let thread = Chat::Thread(id(1));
    desk.press_in(thread, thread, "old", aere_inbox::Press::Deny);
    desk.report(1, "one");
    assert!(desk.shown.is_empty());
    desk.typed(Chat::Coordinator, None, "Hello");
    let kinds = desk.cards();
    assert!(matches!(kinds[0], CardKind::ThreadStarted { .. }));
    assert!(matches!(kinds[1], CardKind::Report { .. }));
    assert!(
        matches!(kinds[2], CardKind::Permission { request, .. } if *request == named("open").to_string())
    );
    assert_eq!(
        kinds.len(),
        3,
        "one that was answered meanwhile needs no card"
    );
    desk.typed(Chat::Coordinator, None, "Hello again");
    assert_eq!(desk.shown.len(), 3, "each once");
}

#[test]
fn only_so_many_cards_wait() {
    let mut desk = Desk::empty();
    for number in 0..MAX_CARDS as u32 + 10 {
        desk.start(number);
    }
    desk.person_wrote();
    assert_eq!(desk.shown.len(), MAX_CARDS);
    let first = desk.cards()[0].clone();
    assert!(matches!(first, CardKind::ThreadStarted { label, .. } if label == "t10"));
}

#[test]
fn a_thread_that_says_it_is_done_is_resolved_at_the_end_of_its_turn() {
    let mut desk = Desk::with_threads(4);
    desk.report_done(1, "Done", true);
    assert!(desk.resolved.is_empty());
    desk.end(1, TurnEnd::Finished);
    assert_eq!(desk.resolved, [id(1)]);

    desk.report(2, "Done");
    desk.report_done(2, "Done", true);
    desk.end(2, TurnEnd::Finished);
    assert_eq!(
        desk.resolved,
        [id(1), id(2)],
        "the same words, but now it is done"
    );
    desk.turn(2);
    desk.report_done(2, "Really done", true);
    desk.end(2, TurnEnd::Stopped);
    desk.report_done(3, "Done", true);
    desk.end(3, TurnEnd::Failed("No network".into()));
    desk.report_done(4, "Done", true);
    desk.report(4, "Not quite");
    desk.end(4, TurnEnd::Finished);
    assert_eq!(desk.resolved, [id(1), id(2)]);
}

#[test]
fn a_thread_that_still_asks_is_not_resolved() {
    let mut desk = Desk::with_threads(1);
    desk.report_done(1, "Done", true);
    desk.hear(Event::Asked {
        chat: Chat::Thread(id(1)),
        request: named("q"),
        wants: aere_inbox::Wants::Question(aere_wire::Question::new("Ship it?", vec![])),
        notice: notice(),
        holds_turn: false,
    });
    desk.end(1, TurnEnd::Finished);
    assert!(desk.resolved.is_empty());
}

#[test]
fn work_in_the_background_is_told_when_it_is_over() {
    let mut desk = in_background(false);
    desk.after(300);
    assert!(desk.ends().is_empty());
    // The command ended. The agent begins a turn of its own about it.
    desk.background(1, 0, false);
    desk.after(7);
    desk.background(1, 0, true);
    desk.say(1, "All 12 tests passed.");
    desk.after(30);
    assert!(desk.ends().is_empty(), "it is still writing");
    desk.background(1, 0, false);
    desk.after(7);
    assert!(desk.ends().is_empty());
    desk.after(1);
    assert_eq!(desk.ends(), ["Finished: All 12 tests passed."]);
    desk.after(600);
    assert_eq!(desk.told.len(), 1);
    assert!(
        desk.last_told()
            .contains("finished its turn without a report. Outcome: All 12")
    );
}

#[test]
fn other_notes_wait_for_work_in_the_background() {
    let mut desk = in_background(false);
    desk.start(2);
    desk.report(2, "two");
    desk.after(19);
    assert!(desk.told.is_empty());
    desk.after(1);
    assert_eq!(desk.told.len(), 1);
}

#[test]
fn a_command_that_never_ends_is_told_after_a_while_and_again_at_its_end() {
    let mut desk = in_background(false);
    desk.after(15 * 60 - 1);
    assert!(desk.ends().is_empty());
    desk.after(1);
    assert_eq!(desk.ends().len(), 1);
    desk.after(20);
    let told = "ended its turn without a report; a command it started still runs in the background";
    assert!(desk.last_told().contains(told));
    desk.hear(Event::CoordinatorFree);
    desk.after(3_600);
    assert_eq!(desk.ends().len(), 1, "once");

    desk.background(1, 0, true);
    desk.say(1, "The server stopped.");
    desk.background(1, 0, false);
    desk.after(28);
    assert_eq!(
        desk.ends().last().map(String::as_str),
        Some("Finished: The server stopped.")
    );
    assert_eq!(desk.told.len(), 2);
}

#[test]
fn after_a_report_only_something_new_is_told() {
    let mut desk = in_background(true);
    desk.background(1, 0, false);
    desk.after(600);
    assert!(
        desk.ends().is_empty() && desk.told.is_empty(),
        "the report was enough"
    );

    let mut desk = in_background(true);
    desk.background(1, 0, true);
    desk.say(1, "Two tests failed after all.");
    desk.background(1, 0, false);
    desk.after(600);
    assert_eq!(desk.ends(), ["Finished: Two tests failed after all."]);
}

#[test]
fn an_agent_that_never_ends_its_own_turn_counts_as_done() {
    let mut desk = in_background(false);
    desk.background(1, 0, true);
    for _ in 0..5 {
        desk.say(1, "Another link works.");
        desk.after(59);
    }
    desk.say(1, "All links work.");
    desk.after(59);
    desk.hear(Event::Alive {
        thread: id(1),
        in_step: false,
    });
    desk.after(67);
    assert!(desk.ends().is_empty());
    desk.after(1);
    assert_eq!(desk.ends().len(), 1);

    let mut desk = in_background(false);
    desk.background(1, 0, true);
    desk.hear(Event::Alive {
        thread: id(1),
        in_step: true,
    });
    desk.after(15 * 60);
    assert!(desk.ends().is_empty(), "a step may be quiet for long");
    desk.after(8);
    assert_eq!(desk.ends().len(), 1);
}

#[test]
fn the_next_turn_takes_over_what_there_is_to_say() {
    let mut desk = in_background(false);
    let thread = id(1);
    desk.hear(Event::TurnQueued { thread });
    desk.background(1, 0, false);
    desk.after(600);
    assert!(desk.ends().is_empty(), "its next turn will say it");
    desk.hear(Event::TurnUnqueued { thread });
    desk.after(8);
    assert_eq!(desk.ends().len(), 1, "that message was taken back");

    // "/compact" says nothing about the work before it.
    let mut desk = in_background(false);
    desk.turn(1);
    desk.background(1, 0, true);
    desk.hear(Event::TurnEnded {
        thread,
        how: TurnEnd::Finished,
        is_quiet: true,
    });
    assert_eq!(desk.ends().len(), 1);
}

#[test]
fn a_program_that_ends_takes_its_commands_along() {
    let mut desk = in_background(true);
    desk.hear(Event::ProgramEnded {
        thread: id(1),
        failed: None,
    });
    desk.after(20);
    let told = "a command it started in the background was stopped before it ended";
    assert!(desk.last_told().contains(told), "also after a report");

    let mut desk = in_background(false);
    desk.hear(Event::ProgramEnded {
        thread: id(1),
        failed: Some("It crashed".into()),
    });
    assert_eq!(desk.ends(), ["Failed: It crashed"]);

    let mut desk = Desk::with_threads(1);
    desk.end(1, TurnEnd::Finished);
    desk.hear(Event::ProgramEnded {
        thread: id(1),
        failed: None,
    });
    desk.after(20);
    assert_eq!(
        lines(desk.last_told()).len(),
        1,
        "a thread at rest is no news"
    );
}

#[test]
fn a_deleted_thread_leaves_no_card_behind() {
    let mut desk = Desk::empty();
    desk.start(1);
    desk.start(2);
    desk.turn(1);
    desk.ask_leave(1, "q", "execute");
    desk.report(1, "one");
    desk.hear(Event::Deleted { thread: id(1) });
    desk.person_wrote();
    desk.after(600);
    assert!(
        matches!(desk.cards()[..], [CardKind::ThreadStarted { thread, .. }] if *thread == id(2))
    );
    assert_eq!(desk.inbox.reports().count(), 0);
    assert!(desk.told.is_empty());
}

#[test]
fn what_is_said_about_an_unknown_thread_is_skipped() {
    let mut desk = Desk::new();
    desk.turn(7);
    desk.say(7, "Hello");
    desk.ask_leave(7, "q", "execute");
    desk.end(7, TurnEnd::Finished);
    desk.after(600);
    assert!(desk.shown.is_empty() && desk.told.is_empty());
}

/// The person knows of their Stop. That the turn before it ended is news all the same, if nobody heard of it.
#[test]
fn what_the_person_stops_in_the_background_hides_no_end() {
    let stop = |desk: &mut Desk| {
        desk.hear(Event::WorkStopped {
            thread: id(1),
            in_turn: false,
        });
    };
    let told = "ended its turn without a report; the person stopped what it still did in the background. Outcome: It runs";
    // Its agent ends the command itself, or its program goes with it.
    for ends_program in [false, true] {
        let ends = |desk: &mut Desk| {
            stop(desk);
            if ends_program {
                desk.hear(Event::ProgramEnded {
                    thread: id(1),
                    failed: None,
                });
            } else {
                desk.background(1, 0, false);
            }
        };
        let mut desk = Desk::with_threads(1);
        desk.background(1, 1, true);
        desk.say(1, "It runs");
        desk.end(1, TurnEnd::Finished);
        ends(&mut desk);
        desk.after(600);
        assert_eq!(desk.ends(), ["Finished: It runs"]);
        assert_eq!(desk.told.len(), 1);
        assert!(desk.last_told().contains(told), "{}", desk.last_told());

        // A report was enough, and one that is done is resolved.
        let mut desk = Desk::with_threads(1);
        desk.background(1, 1, true);
        desk.report_done(1, "Done", true);
        desk.end(1, TurnEnd::Finished);
        desk.after(20);
        desk.hear(Event::CoordinatorFree);
        desk.told.clear();
        ends(&mut desk);
        desk.after(600);
        assert_eq!(desk.resolved, [id(1)]);
        assert!(desk.ends().is_empty() && desk.told.is_empty());

        // So was word that something still runs.
        let mut desk = in_background(false);
        desk.after(3_600);
        desk.hear(Event::CoordinatorFree);
        assert_eq!((desk.ends().len(), desk.told.len()), (1, 1));
        ends(&mut desk);
        desk.after(600);
        assert_eq!((desk.ends().len(), desk.told.len()), (1, 1), "once");
    }

    // Another command runs on, and its end is told as ever.
    let mut desk = in_background(false);
    desk.background(1, 1, true);
    desk.background(1, 1, false);
    desk.after(300);
    assert!(desk.ends().is_empty());
    // One that goes on after the Stop wasn't stopped.
    stop(&mut desk);
    desk.background(1, 0, true);
    desk.say(1, "All 12 tests passed.");
    desk.background(1, 0, false);
    desk.after(600);
    assert_eq!(desk.ends(), ["Finished: All 12 tests passed."]);
    let told = "finished its turn without a report";
    assert!(desk.last_told().contains(told), "{}", desk.last_told());
}

/// It said that it is done, then began a turn of its own, which the person stopped: they want something else of it.
#[test]
fn a_thread_whose_own_turn_was_stopped_is_not_done() {
    // Whether another command ran on or not.
    for runs_on in [0, 1] {
        let mut desk = Desk::with_threads(1);
        desk.background(1, 1 + runs_on, true);
        desk.report_done(1, "Done", true);
        desk.end(1, TurnEnd::Finished);
        desk.background(1, runs_on, true);
        desk.background(1, runs_on, false);
        desk.hear(Event::WorkStopped {
            thread: id(1),
            in_turn: true,
        });
        desk.after(20);
        desk.background(1, 0, false);
        desk.after(600);
        assert!(desk.resolved.is_empty(), "{runs_on}");
    }
}

/// Whoever put a thread away and stopped it needs no word that it ended.
#[test]
fn a_thread_that_was_put_away_with_a_stop_is_no_news() {
    for in_turn in [false, true] {
        let mut desk = in_background(false);
        desk.background(1, 0, in_turn);
        desk.background(1, 0, false);
        desk.hear(Event::WorkStopped {
            thread: id(1),
            in_turn,
        });
        desk.hear(Event::Resolved {
            thread: id(1),
            is: true,
        });
        desk.after(600);
        assert!(desk.ends().is_empty() && desk.told.is_empty());
    }
}

#[test]
fn a_command_that_goes_on_after_a_report_is_told_at_its_end() {
    let mut desk = in_background(true);
    desk.after(3_600);
    assert!(desk.ends().is_empty(), "the report was enough");
    desk.background(1, 0, true);
    desk.say(1, "Two tests failed after all.");
    desk.background(1, 0, false);
    desk.after(8);
    assert_eq!(desk.ends(), ["Finished: Two tests failed after all."]);

    let mut desk = in_background(true);
    desk.after(3_600);
    desk.hear(Event::ProgramEnded {
        thread: id(1),
        failed: None,
    });
    desk.after(20);
    assert!(desk.last_told().contains("was stopped before it ended"));
}

#[test]
fn a_thread_that_is_done_is_not_resolved_while_its_command_runs() {
    let mut desk = Desk::with_threads(1);
    desk.background(1, 1, true);
    desk.report_done(1, "Done", true);
    desk.end(1, TurnEnd::Finished);
    desk.after(3_600);
    assert!(desk.resolved.is_empty());
    desk.background(1, 0, false);
    desk.after(8);
    assert_eq!(desk.resolved, [id(1)]);
}

#[test]
fn a_failure_with_a_command_running_is_told_at_once() {
    let mut desk = Desk::with_threads(1);
    desk.background(1, 1, true);
    desk.end(1, TurnEnd::Failed("No network".into()));
    assert_eq!(desk.ends(), ["Failed: No network"]);
}

#[test]
fn a_new_command_goes_on_from_the_last() {
    let mut desk = in_background(false);
    desk.background(1, 0, false);
    desk.after(5);
    desk.background(1, 1, false);
    desk.after(60);
    assert!(desk.ends().is_empty());
    desk.background(1, 0, false);
    desk.hear(Event::ProgramEnded {
        thread: id(1),
        failed: None,
    });
    desk.after(20);
    let told = "finished its turn without a report";
    assert!(
        desk.last_told().contains(told),
        "the command had ended by itself"
    );
}

#[test]
fn a_thread_says_nothing_from_the_turn_before() {
    let mut desk = Desk::with_threads(1);
    desk.say(1, "Old words");
    desk.end(1, TurnEnd::Stopped);
    desk.turn(1);
    desk.end(1, TurnEnd::Finished);
    assert_eq!(
        desk.ends(),
        ["Finished: (It said nothing at the end of its turn.)"]
    );
}

#[test]
fn a_declined_plan_is_neither_urgent_nor_news() {
    let mut desk = Desk::with_threads(2);
    desk.hear(Event::Left);
    desk.end(1, TurnEnd::PlanDeclined);
    desk.after(19);
    assert!(desk.told.is_empty());
    desk.after(1);
    let told = "showed its plan and the person declined it; it waits for the person";
    assert!(desk.last_told().contains(told));
    desk.end(2, TurnEnd::Stopped);
    desk.hear(Event::CameBack);
    let is_line = |shown: &Shown| matches!(shown, Shown::Away { .. });
    assert!(!desk.shown.iter().any(is_line));
}

#[test]
fn a_deleted_thread_takes_its_steps_along() {
    let mut desk = Desk::with_threads(2);
    for number in [1, 2] {
        desk.ask_person(Chat::Thread(id(number)), "q");
    }
    let (cards, now) = (desk.shown.len(), desk.now);
    for number in [1, 2] {
        let thread = id(number);
        let (at, press) = (Chat::Thread(thread), aere_inbox::Press::Skip);
        assert!(desk.inbox.pressed(now, at, (at, named("q")), press));
        desk.inbox.report(now, thread, "one", Outlook::Done, 0);
        let (how, is_quiet) = (TurnEnd::Finished, false);
        desk.inbox.hear(
            now,
            Event::TurnEnded {
                thread,
                how,
                is_quiet,
            },
        );
    }
    desk.hear(Event::Deleted { thread: id(1) });
    assert_eq!(desk.shown.len(), cards + 1, "only the other one's report");
    assert!(desk.answers.len() == 1 && desk.answers[0].0 == Chat::Thread(id(2)));
    assert_eq!(desk.resolved, [id(2)]);
}

#[test]
fn a_report_has_what_was_said_before_it() {
    let mut desk = in_background(false);
    desk.background(1, 1, true);
    desk.say(1, "The server is up.");
    desk.report(1, "The server is up");
    desk.background(1, 1, false);
    desk.after(3_600);
    desk.background(1, 0, false);
    desk.after(600);
    assert!(desk.ends().is_empty(), "{:?}", desk.ends());
}

#[test]
fn a_turn_that_ends_with_its_program_is_told_once() {
    for how in [TurnEnd::Finished, TurnEnd::Failed("It was closed".into())] {
        let mut desk = Desk::with_threads(1);
        desk.say(1, "All done.");
        desk.hear(Event::ProgramEnded {
            thread: id(1),
            failed: None,
        });
        desk.end(1, how);
        assert_eq!(desk.ends(), ["Finished: All done."]);
    }
}

#[test]
fn last_words_are_said_once() {
    let mut desk = Desk::with_threads(1);
    desk.say(1, "All done.");
    desk.end(1, TurnEnd::Finished);
    desk.background(1, 1, false);
    desk.hear(Event::TurnQueued { thread: id(1) });
    desk.hear(Event::ProgramEnded {
        thread: id(1),
        failed: Some("It crashed".into()),
    });
    assert_eq!(desk.ends(), ["Finished: All done.", "Failed: It crashed"]);
}

#[test]
fn what_comes_after_a_report_about_the_background_is_told() {
    let reported = || {
        let mut desk = in_background(false);
        desk.background(1, 1, true);
        desk.report(1, "Half way");
        desk
    };
    let mut desk = reported();
    desk.say(1, "Three tests failed.");
    desk.background(1, 0, false);
    desk.after(8);
    assert_eq!(desk.ends(), ["Finished: Three tests failed."]);
    desk.after(120);
    let told = "finished its turn after its report. Outcome: Three tests failed.";
    assert!(desk.last_told().contains(told), "{}", desk.last_told());

    let mut desk = reported();
    desk.hear(Event::ProgramEnded {
        thread: id(1),
        failed: None,
    });
    assert_eq!(desk.ends().len(), 1, "it was cut off");
}

#[test]
fn a_program_that_ends_in_a_turn_cuts_its_commands_off() {
    for (has_reported, expected) in [
        (
            false,
            "ended its turn without a report; a command it started in the background was stopped before it ended. Outcome: It builds.",
        ),
        (
            true,
            "ended its turn after its report; a command it started in the background was stopped before it ended. Outcome: (It said nothing after its report.)",
        ),
    ] {
        let mut desk = Desk::with_threads(1);
        desk.background(1, 1, false);
        desk.say(1, "It builds.");
        if has_reported {
            desk.report(1, "The build started");
        }
        desk.hear(Event::ProgramEnded {
            thread: id(1),
            failed: None,
        });
        assert_eq!(desk.ends().len(), 1);
        desk.after(20);
        assert!(desk.last_told().contains(expected), "{}", desk.last_told());
    }
}

#[test]
fn what_took_long_says_its_last_words_again_when_it_ends() {
    let mut desk = in_background(false);
    desk.say(1, "The server is up.");
    desk.after(15 * 60);
    assert_eq!(desk.ends().len(), 1);
    desk.background(1, 0, false);
    desk.after(8);
    assert_eq!(desk.ends(), ["Finished: The server is up."; 2]);
}

/// Another agent took over: nobody has to do anything about it, and what it says next is its own.
#[test]
fn a_failure_that_another_agent_goes_on_after_is_no_news() {
    let mut desk = Desk::with_threads(2);
    desk.hear(Event::Left);
    desk.hear(Event::CoordinatorBusy);
    desk.report(1, "Half of it");
    desk.end(1, TurnEnd::Failed("At its limit".into()));
    desk.hear(Event::OtherAgent {
        thread: id(1),
        agent: "claude".into(),
        agent_name: "Claude Code".into(),
    });
    desk.hear(Event::GoesOn { thread: id(1) });
    desk.turn(1);
    desk.after(600);
    desk.hear(Event::CoordinatorFree);
    let told = desk.last_told().to_owned();
    assert!(
        told.contains("Half of it") && !told.contains("At its limit"),
        "{told}"
    );
    desk.say(1, "All of it");
    desk.end(1, TurnEnd::Finished);
    desk.hear(Event::CoordinatorFree);
    desk.after(200);
    let told = desk.last_told();
    assert!(
        told.contains("Claude Code") && told.contains("All of it") && !told.contains("limit"),
        "{told}"
    );
    // One that it was told of already stays told.
    desk.end(2, TurnEnd::Failed("No network".into()));
    desk.hear(Event::CoordinatorFree);
    desk.after(200);
    assert!(desk.last_told().contains("No network"));
    let count = desk.told.len();
    desk.hear(Event::GoesOn { thread: id(2) });
    desk.turn(2);
    desk.hear(Event::CoordinatorFree);
    desk.after(200);
    assert_eq!(desk.told.len(), count);
}

/// Nor does it keep what comes after it from being said.
#[test]
fn the_person_hears_of_the_end_after_a_failure_that_was_gone_on_after() {
    let mut desk = Desk::with_threads(1);
    desk.hear(Event::Left);
    desk.hear(Event::CoordinatorRests { is_stopped: false });
    desk.end(1, TurnEnd::Failed("At its limit".into()));
    assert_eq!(desk.notices.len(), 2);
    desk.notices.clear();
    desk.hear(Event::GoesOn { thread: id(1) });
    desk.turn(1);
    desk.end(1, TurnEnd::Finished);
    desk.after(600);
    assert_eq!(desk.notices.len(), 1);
}

/// Nor what another thread did meanwhile.
#[test]
fn the_person_hears_of_the_others_when_a_thread_goes_on() {
    let thread = id(1);
    for gone in [Event::GoesOn { thread }, Event::Deleted { thread }] {
        let mut desk = Desk::with_threads(3);
        desk.end(2, TurnEnd::Finished);
        desk.end(3, TurnEnd::Finished);
        desk.hear(Event::Left);
        desk.hear(Event::CoordinatorRests { is_stopped: false });
        desk.end(1, TurnEnd::Failed("At its limit".into()));
        assert_eq!(desk.notices.len(), 2);
        desk.notices.clear();
        desk.turn(3);
        desk.turn(2);
        desk.end(2, TurnEnd::Finished);
        desk.after(600);
        assert_eq!(desk.notices.len(), 0);
        desk.hear(gone);
        // No news itself.
        desk.end(3, TurnEnd::PlanDeclined);
        desk.after(600);
        assert_eq!(desk.notices.len(), 1);
    }
}
