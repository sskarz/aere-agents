//! While nobody looks, and when the person comes back.

use aere_inbox::{
    AwayLine, AwayPart, Chat, Event, Phrase, PhraseInput, Press, Shown, Standing, TurnEnd,
    time_away,
};
use std::time::Duration;

use crate::desk::{Desk, id};

fn lines(desk: &Desk) -> Vec<&AwayLine> {
    let mut lines = Vec::new();
    for shown in &desk.shown {
        if let Shown::Away { line, .. } = shown {
            lines.push(line);
        }
    }
    lines
}

fn phrase(words: &str) -> Phrase {
    let input = PhraseInput::new(words, &[words], None).expect("it was asked something");
    Phrase::accept(words, &input).expect("a good phrase")
}

fn part(standing: Standing, words: Option<&str>, title: &str) -> AwayPart {
    AwayPart {
        thread: id(1),
        label: "t1".into(),
        title: title.into(),
        phrase: words.map(phrase),
        standing,
    }
}

fn line(parts: Vec<AwayPart>) -> AwayLine {
    AwayLine::new(parts, "2 h".into())
}

#[test]
fn a_question_calls_the_person_at_once() {
    let mut desk = Desk::with_threads(1);
    desk.hear(Event::Left);
    desk.ask_leave(1, "p", "execute");
    let notice = desk.notices.values().next().expect("a notification");
    assert_eq!(
        *notice,
        (
            "t1 \u{B7} Task 1 needs you".into(),
            "Run rm -r build".into()
        )
    );
    desk.press(Chat::Thread(id(1)), "p", Press::Deny);
    assert!(desk.notices.is_empty(), "answered");

    desk.ask_leave(1, "q", "execute");
    desk.hear(Event::Deleted { thread: id(1) });
    assert!(desk.notices.is_empty());
}

#[test]
fn nobody_is_called_while_they_are_here_or_from_a_muted_project() {
    let mut desk = Desk::with_threads(1);
    desk.ask_leave(1, "p", "execute");
    desk.hear(Event::Project {
        name: "Website".into(),
        is_muted: true,
    });
    desk.hear(Event::Left);
    desk.ask_leave(1, "q", "execute");
    desk.end(1, TurnEnd::Finished);
    desk.after(600);
    assert!(desk.notices.is_empty());
}

#[test]
fn one_notification_for_all_the_rest_once_no_thread_works() {
    let mut desk = Desk::with_threads(2);
    desk.hear(Event::Left);
    // A coordinator that tells nothing itself.
    desk.hear(Event::CoordinatorRests { is_stopped: false });
    desk.report(1, "one");
    desk.end(1, TurnEnd::Finished);
    assert!(desk.notices.is_empty(), "the other one still works");
    desk.end(2, TurnEnd::Finished);
    let body = |desk: &Desk| desk.notices.values().next().map(|(_, body)| body.clone());
    let expected = "2 updates from its threads while you were away.";
    assert_eq!(body(&desk).as_deref(), Some(expected));
    assert_eq!(desk.notices.values().next().expect("one").0, "Website");
    desk.start(3);
    desk.turn(3);
    desk.end(3, TurnEnd::Finished);
    assert_eq!(desk.notices.len(), 1, "in place of the one before");
    let expected = "4 updates from its threads while you were away.";
    assert_eq!(body(&desk).as_deref(), Some(expected));
    desk.hear(Event::CameBack);
    assert!(desk.notices.is_empty());
}

#[test]
fn a_turn_that_was_reported_or_failed_still_counts() {
    let mut desk = Desk::with_threads(1);
    desk.hear(Event::Left);
    desk.end(1, TurnEnd::Stopped);
    assert!(desk.notices.is_empty(), "no news");
    desk.turn(1);
    desk.end(1, TurnEnd::Failed("No network".into()));
    assert!(desk.notices.contains_key(&format!("stuck.{}", id(1))));
    desk.hear(Event::CoordinatorRests { is_stopped: false });
    assert_eq!(desk.notices.len(), 2);
}

#[test]
fn one_line_on_coming_back() {
    let mut desk = Desk::with_threads(6);
    desk.hear(Event::Left);
    desk.ask_leave(1, "p", "execute");
    desk.end(2, TurnEnd::Failed("No network".into()));
    desk.report_done(3, "Done", true);
    desk.end(3, TurnEnd::Finished);
    desk.hear(Event::Resolved {
        thread: id(3),
        is: true,
    });
    desk.report(4, "Half of it");
    desk.end(4, TurnEnd::Finished);
    desk.end(5, TurnEnd::Finished);
    desk.after(600);
    desk.hear(Event::Phrase {
        thread: id(6),
        phrase: phrase("fixing the export button"),
    });
    desk.hear(Event::CameBack);
    let shown = lines(&desk);
    assert_eq!(shown.len(), 1);
    assert_eq!(
        shown[0].words(),
        "Waiting for you: Task 1. Ran into a problem: Task 2. Finished: Task 3. Reported back: Task 4. Paused: Task 5. \
         Still fixing the export button."
    );
    assert_eq!(shown[0].away, "10 min");
}

#[test]
fn no_line_after_a_moment_or_without_news() {
    let mut desk = Desk::with_threads(1);
    desk.hear(Event::Left);
    desk.end(1, TurnEnd::Finished);
    desk.after(59);
    desk.hear(Event::CameBack);
    desk.hear(Event::Left);
    desk.after(600);
    desk.hear(Event::CameBack);
    assert!(lines(&desk).is_empty());
    desk.hear(Event::CameBack);
    desk.hear(Event::Left);
    desk.turn(1);
    desk.end(1, TurnEnd::Finished);
    desk.after(30);
    desk.hear(Event::Left);
    desk.after(30);
    desk.hear(Event::CameBack);
    assert_eq!(
        lines(&desk).len(),
        1,
        "gone since the first time it was said"
    );
}

#[test]
fn a_box_nobody_wrote_in_shows_the_newest_line() {
    let mut desk = Desk::empty();
    for number in [1, 2] {
        desk.start(number);
        desk.hear(Event::Left);
        desk.turn(number);
        desk.end(number, TurnEnd::Finished);
        desk.after(120);
        desk.hear(Event::CameBack);
    }
    assert!(desk.shown.is_empty());
    let words = desk.inbox.away_line().map(AwayLine::words);
    assert_eq!(words.as_deref(), Some("Paused: Task 2."));
    desk.restart();
    assert!(desk.inbox.away_line().is_none(), "old news by then");
    desk.hear(Event::PersonWrote(Chat::Coordinator));
    assert_eq!(lines(&desk).len(), 2, "they stand where they belong");
}

#[test]
fn a_deleted_or_hidden_thread_is_not_in_the_line() {
    let mut desk = Desk::with_threads(3);
    desk.hear(Event::Left);
    for number in 1..=3 {
        desk.end(number, TurnEnd::Finished);
    }
    desk.hear(Event::Deleted { thread: id(1) });
    desk.hear(Event::Hidden {
        thread: id(2),
        is: true,
    });
    desk.after(600);
    desk.hear(Event::CameBack);
    assert_eq!(lines(&desk)[0].words(), "Paused: Task 3.");

    let mut desk = Desk::empty();
    desk.hear(Event::Left);
    for number in [1, 2] {
        desk.start(number);
        desk.turn(number);
        desk.end(number, TurnEnd::Finished);
    }
    desk.after(600);
    desk.hear(Event::CameBack);
    desk.hear(Event::Deleted { thread: id(1) });
    let words = desk.inbox.away_line().map(AwayLine::words);
    assert_eq!(words.as_deref(), Some("Paused: Task 2."));
    desk.hear(Event::Deleted { thread: id(2) });
    assert!(desk.inbox.away_line().is_none(), "nobody is left in it");
}

// MARK: The words

#[test]
fn each_standing_has_its_words() {
    let words = Some("comparing the two plans");
    let expected = [
        (
            Standing::Waiting,
            "Waiting for you while comparing the two plans.",
            "Waiting for you: Compare plans.",
        ),
        (
            Standing::Failed,
            "Ran into a problem while comparing the two plans.",
            "Ran into a problem: Compare plans.",
        ),
        (
            Standing::Finished,
            "Finished comparing the two plans.",
            "Finished: Compare plans.",
        ),
        (
            Standing::Reported,
            "Reported back after comparing the two plans.",
            "Reported back: Compare plans.",
        ),
        (
            Standing::Paused,
            "Paused after comparing the two plans.",
            "Paused: Compare plans.",
        ),
        (
            Standing::Working,
            "Still comparing the two plans.",
            "Still working: Compare plans.",
        ),
    ];
    for (standing, with_phrase, with_title) in expected {
        assert_eq!(line(vec![part(standing, words, "")]).words(), with_phrase);
        assert_eq!(
            line(vec![part(standing, None, "Compare plans")]).words(),
            with_title
        );
    }
}

#[test]
fn threads_alike_are_said_together_and_the_rest_are_counted() {
    let line = line(vec![
        part(Standing::Working, Some("fixing the export button"), ""),
        part(Standing::Finished, Some("redrawing the toolbar icons"), ""),
        part(Standing::Finished, None, "Why is it slow?"),
        part(Standing::Finished, Some("tidying the footer"), ""),
        part(Standing::Finished, Some("renaming the build files"), ""),
        part(Standing::Waiting, Some("choosing a date"), ""),
    ]);
    assert_eq!(
        line.words(),
        "Waiting for you while choosing a date. Finished redrawing the toolbar icons, tidying the footer and renaming the build \
         files. Finished: Why is it slow? Still fixing the export button."
    );
    let said = |count| -> String {
        line.pieces(count)
            .iter()
            .map(aere_inbox::Piece::words)
            .collect()
    };
    let two =
        "Waiting for you while choosing a date. Finished redrawing the toolbar icons. +4 more";
    assert_eq!(said(2), two);
    assert_eq!(
        said(0),
        "Waiting for you while choosing a date. +5 more",
        "never nothing"
    );
}

#[test]
fn the_time_away_is_rounded_down() {
    let expected = [
        (20, "1 min"),
        (600, "10 min"),
        (3_599, "59 min"),
        (7_300, "2 h"),
        (86_400, "1 day"),
        (200_000, "2 days"),
    ];
    for (seconds, words) in expected {
        assert_eq!(time_away(Duration::from_secs(seconds)), words);
    }
}

#[test]
fn what_the_model_reads_is_short() {
    let long = "a very long message with `code` in it ".repeat(2_000);
    let input = PhraseInput::new(&long, &[&long, "In between", "The last"], Some(&long));
    let input = input.expect("it was asked something");
    let size: usize = input.blocks().map(|(_, text)| text.chars().count()).sum();
    assert!(size <= 80 + 500 + 300 + 700, "{size}");
    assert!(input.blocks().all(|(_, text)| !text.contains('`')));

    let input = PhraseInput::new(
        "Docs",
        &["", "Write the docs", "Shorter", "Add a picture"],
        None,
    );
    let input = input.expect("it was asked something");
    let blocks: Vec<_> = input.blocks().collect();
    let expected = [
        ("title", "Docs"),
        ("first request", "Write the docs"),
        ("latest request", "Add a picture"),
    ];
    assert_eq!(blocks, expected);
    assert!(
        PhraseInput::new("Docs", &[" "], Some("Hello")).is_none(),
        "its title will do"
    );
}

#[test]
fn only_a_plain_phrase_about_the_work_is_used() {
    let asks = ["Look through my GitHub repos and the website"];
    let input = PhraseInput::new("Inspect repos", &asks, Some("Inspected all 3 repos."));
    let input = input.expect("it was asked something");
    let accept = |answer| Phrase::accept(answer, &input).map(|phrase| phrase.as_str().to_owned());
    let good = [
        (
            "\"Inspecting the GitHub repos.\"",
            "inspecting the GitHub repos",
        ),
        (
            "looking through 3 repos and the website",
            "looking through 3 repos and the website",
        ),
        ("Using the GitHub repos", "using the GitHub repos"),
    ];
    for (answer, used) in good {
        assert_eq!(accept(answer).as_deref(), Some(used));
    }
    let long = format!("Inspecting the repos {}", "a".repeat(80));
    let refused = [
        ("", "nothing"),
        ("Inspecting", "one word"),
        ("The agent inspected the repos", "no -ing word first"),
        ("Nothing about the repos", "not a verb"),
        ("Inspecting the GitLab repos", "a name nobody said"),
        ("Inspecting 4 repos", "a number nobody said"),
        ("Baking a chocolate cake", "nothing to do with it"),
        ("Inspecting `main` in the repos", "code"),
        ("Inspecting https://example.com repos", "an address"),
        ("Inspecting the repos. They look good", "two sentences"),
        ("Inspecting the repos, which is done", "how it went"),
        ("Inspecting repos still", "how it stands"),
        (
            "Finishing the repos",
            "how it stands, as if it were the work",
        ),
        ("Bring the repos together", "not an -ing form"),
        ("Inspected the repos", "not an -ing form either"),
        ("Insp\u{E9}cting the repos", "a word that isn't plain"),
        ("Baking the big cake", "it shares only a small word"),
        (long.as_str(), "twelve words or less, but long ones"),
        (
            "Inspecting the repos and the website and then all of the other things that were there",
            "too long",
        ),
    ];
    for (answer, why) in refused {
        assert_eq!(accept(answer), None, "{why}");
    }
}

#[test]
fn each_question_has_its_own_notification() {
    let mut desk = Desk::with_threads(2);
    desk.hear(Event::Left);
    desk.ask_leave(1, "p", "execute");
    desk.ask_leave(2, "p", "execute");
    desk.ask_person(Chat::Coordinator, "p");
    assert_eq!(
        desk.notices.len(),
        2,
        "the coordinator's own stands in its chat"
    );
    desk.press(Chat::Thread(id(1)), "p", Press::Deny);
    let titles: Vec<_> = desk
        .notices
        .values()
        .map(|(title, _)| title.as_str())
        .collect();
    assert_eq!(titles, ["t2 \u{B7} Task 2 needs you"]);
}

#[test]
fn news_counts_on_after_the_list_is_full() {
    let mut desk = Desk::with_threads(1);
    desk.hear(Event::Left);
    // A coordinator that tells nothing itself.
    desk.hear(Event::CoordinatorRests { is_stopped: false });
    for number in 0..250 {
        let card = crate::desk::artifact(number, "saved", 1);
        desk.hear(Event::Artifact {
            thread: id(1),
            card,
        });
    }
    let body = |desk: &Desk| desk.notices.get("digest").map(|(_, body)| body.clone());
    desk.end(1, TurnEnd::Finished);
    let expected = "251 updates from its threads while you were away.";
    assert_eq!(body(&desk).as_deref(), Some(expected));
    desk.turn(1);
    desk.end(1, TurnEnd::Failed("No network".into()));
    let expected = "252 updates from its threads while you were away.";
    assert_eq!(body(&desk).as_deref(), Some(expected));
}

#[test]
fn how_a_thread_stands_goes_by_the_last_that_happened() {
    let mut desk = Desk::with_threads(3);
    desk.hear(Event::Left);
    desk.report(1, "Done");
    let card = crate::desk::artifact(1, "saved", 1);
    desk.hear(Event::Artifact {
        thread: id(1),
        card,
    });
    desk.end(1, TurnEnd::Finished);
    desk.end(2, TurnEnd::Failed("No network".into()));
    desk.hear(Event::Resolved {
        thread: id(2),
        is: true,
    });
    desk.end(3, TurnEnd::Stopped);
    desk.after(120);
    desk.hear(Event::CameBack);
    let words = "Finished: Task 2. Reported back: Task 1.";
    assert_eq!(
        lines(&desk)[0].words(),
        words,
        "a thread at rest without news isn't in it"
    );
}

#[test]
fn news_of_a_deleted_thread_does_not_count() {
    let mut desk = Desk::with_threads(3);
    desk.hear(Event::Left);
    // A coordinator that tells nothing itself.
    desk.hear(Event::CoordinatorRests { is_stopped: false });
    desk.report(1, "one");
    desk.report(2, "two");
    desk.hear(Event::Deleted { thread: id(1) });
    desk.end(2, TurnEnd::Finished);
    desk.end(3, TurnEnd::Finished);
    let expected = "2 updates from its threads while you were away.";
    assert_eq!(desk.notices["digest"].1, expected);
    desk.hear(Event::Deleted { thread: id(3) });
    desk.start(4);
    desk.turn(4);
    desk.end(4, TurnEnd::Failed("No network".into()));
    let expected = "3 updates from its threads while you were away.";
    assert_eq!(desk.notices["digest"].1, expected);
}

#[test]
fn an_artifact_after_a_report_does_not_hide_it() {
    let mut desk = Desk::with_threads(1);
    desk.hear(Event::Left);
    desk.report(1, "one");
    desk.hear(Event::Artifact {
        thread: id(1),
        card: crate::desk::artifact(1, "saved", 1),
    });
    desk.end(1, TurnEnd::Finished);
    desk.turn(1);
    desk.end(1, TurnEnd::Stopped);
    desk.after(120);
    desk.hear(Event::CameBack);
    let part = &lines(&desk)[0].parts()[0];
    assert_eq!((part.thread, part.standing), (id(1), Standing::Reported));
}

#[test]
fn a_phrase_shares_a_word_that_means_something() {
    let ask = "Look at this code with care";
    let input = PhraseInput::new(ask, &[ask], None).expect("it was asked something");
    assert!(Phrase::accept("Baking cakes with love", &input).is_none());
    assert!(Phrase::accept("Reading this again", &input).is_none());
    assert!(Phrase::accept("Reading old code", &input).is_some());
}

#[test]
fn how_a_thread_stands_goes_by_its_last_news() {
    let stands = |before: fn(&mut Desk), while_away: fn(&mut Desk)| {
        let mut desk = Desk::with_threads(1);
        before(&mut desk);
        desk.hear(Event::Left);
        while_away(&mut desk);
        desk.after(120);
        desk.hear(Event::CameBack);
        lines(&desk)[0].parts()[0].standing
    };
    let makes: fn(&mut Desk) = |desk| {
        let card = crate::desk::artifact(1, "saved", 1);
        desk.hear(Event::Artifact {
            thread: id(1),
            card,
        });
    };
    let ends: fn(&mut Desk) = |desk| desk.end(1, TurnEnd::Finished);
    let reports: fn(&mut Desk) = |desk| {
        desk.report(1, "one");
        desk.end(1, TurnEnd::Finished);
    };
    let fails_and_is_stopped: fn(&mut Desk) = |desk| {
        desk.end(1, TurnEnd::Failed("No network".into()));
        desk.turn(1);
        desk.end(1, TurnEnd::Stopped);
    };
    assert_eq!(stands(reports, makes), Standing::Reported);
    assert_eq!(stands(ends, makes), Standing::Paused);
    assert_eq!(stands(|_| (), fails_and_is_stopped), Standing::Failed);
}
