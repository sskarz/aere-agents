use super::*;
use crate::{Finish, KEPT_SNAPSHOTS, Outcome, Tally, Tidy};

const HOUR: Duration = Duration::from_secs(3_600);

fn tidy_author() -> Author {
    Author::tidy("Claude Code")
}

fn tidy(lab: &Lab) -> Tidy {
    book(lab.folder.path()).tidy(OWNER)
}

fn ready() -> Lab {
    let lab = Lab::new();
    lab.create("a.md", &note("Alpha", "First", "Old.\n"))
        .unwrap();
    lab.create("b.md", &note("Beta", "Second", "")).unwrap();
    lab
}

fn done(finish: Finish) -> Outcome {
    match finish {
        Finish::Done(outcome) => outcome,
        Finish::ChangedMeanwhile => panic!("nothing changed meanwhile"),
    }
}

/// One tidy that changes note `a`.
fn tidied(lab: &Lab, old: &str, new: &str) -> Outcome {
    let run = tidy(lab).begin().unwrap().unwrap();
    run.notes()
        .replace("a.md", old, new, &tidy_author(), &[], lab.now())
        .unwrap();
    done(run.finish(lab.now()).unwrap())
}

#[test]
fn one_is_due_after_a_day_and_five_chats() {
    let day = 24 * HOUR;
    let mut tally = Tally::default();
    assert!(!tally.is_due(start() + 99 * day, day, 0), "never counted");
    for chat in ["a", "b", "b", "c", "d"] {
        tally.count(chat, start());
    }
    assert_eq!(tally.chats, ["a", "b", "c", "d"]);
    assert!(!tally.is_due(start() + 2 * day, day, 5));
    tally.count("e", start() + HOUR);
    assert!(!tally.is_due(start() + day - HOUR, day, 5));
    assert!(tally.is_due(start() + day, day, 5));
    tally.last_tidy_at = Some(start() + 100 * HOUR);
    assert!(!tally.is_due(start() + 110 * HOUR, day, 5));
    assert!(tally.is_due(start() + 500 * HOUR, day, 5));
    assert_eq!(tally.waited(start() + 101 * HOUR), HOUR);
    // A clock that was set back.
    assert_eq!(tally.waited(start()), Duration::ZERO);
    for chat in 0..60 {
        tally.count(&chat.to_string(), start());
    }
    assert_eq!((tally.chats.len(), tally.chats[0].as_str()), (50, "10"));
}

#[test]
fn the_count_is_kept_on_the_disk() {
    let lab = Lab::new();
    assert_eq!(tidy(&lab).tally().unwrap(), Tally::default());
    for chat in ["x", "y"] {
        tidy(&lab)
            .update_tally(|tally| tally.count(chat, start()))
            .unwrap();
    }
    let tally = tidy(&lab).tally().unwrap();
    assert_eq!(tally.chats, ["x", "y"]);
    assert_eq!(tally.counting_since, Some(start()));
    // Something broken counts from the start.
    std::fs::write(tidy_file(&lab, "tally.json"), "{").unwrap();
    assert_eq!(tidy(&lab).tally().unwrap(), Tally::default());
}

fn tidy_file(lab: &Lab, name: &str) -> std::path::PathBuf {
    let own = OWNER.to_string().to_uppercase();
    lab.folder.path().join(".tidy").join(own).join(name)
}

#[test]
fn only_one_runs_at_a_time() {
    let lab = ready();
    let run = tidy(&lab).begin().unwrap().unwrap();
    assert!(tidy(&lab).begin().unwrap().is_none());
    // Another project's isn't held up.
    let other = book(lab.folder.path()).tidy(Uuid::from_u128(1));
    assert!(other.begin().unwrap().is_some());
    drop(run);
    assert!(!tidy_file(&lab, "staged").exists());
    assert!(tidy(&lab).begin().unwrap().is_some());
}

#[test]
fn a_clean_finish_takes_the_notes_place_and_can_be_undone() {
    let lab = ready();
    lab.write_by_hand("plan.txt", "Not a note.");
    lab.write_by_hand("long.md", "x".repeat(crate::MAX_FILE_BYTES + 1));
    let versions = lab.notes.versions("a.md").unwrap().len();
    tidy(&lab)
        .update_tally(|tally| {
            tally.count("x", start());
            tally.needs_rule = true;
        })
        .unwrap();
    let before = (lab.text("a.md"), lab.text("b.md"), lab.index());

    let run = tidy(&lab).begin().unwrap().unwrap();
    let staged = run.notes();
    let by = tidy_author();
    staged
        .replace("a.md", "Old.", "Dated.", &by, &[], lab.now())
        .unwrap();
    staged.delete("b.md", &by, lab.now()).unwrap();
    staged
        .create("c.md", &note("Gamma", "Third", ""), &by, &[], lab.now())
        .unwrap();
    assert_eq!(before, (lab.text("a.md"), lab.text("b.md"), lab.index()));

    let at = lab.now();
    let outcome = done(run.finish(at).unwrap());
    assert_eq!(outcome.updated, ["Index", "Alpha"]);
    assert_eq!(
        (&outcome.added[..], &outcome.removed[..]),
        (&["Gamma".to_owned()][..], &["Beta".to_owned()][..])
    );
    assert_eq!(outcome.words(), "updated 2 notes, added 1, removed 1");
    assert_eq!(lab.text("b.md"), None);
    assert!(lab.text("a.md").unwrap().contains("Dated."));
    assert!(
        lab.notes
            .note("a.md")
            .unwrap()
            .unwrap()
            .0
            .by
            .unwrap()
            .is_tidy()
    );
    assert_eq!(lab.notes.versions("a.md").unwrap().len(), versions + 1);
    // What isn't a note, or can't be read, is where it was.
    assert!(
        lab.notes.path().join("plan.txt").exists() && lab.notes.path().join("long.md").exists()
    );
    let tally = tidy(&lab).tally().unwrap();
    assert_eq!(
        (tally.last_tidy_at, tally.counting_since),
        (Some(at), Some(at))
    );
    assert_eq!((tally.chats.len(), tally.needs_rule), (0, false));
    assert_eq!(tally.last, Some(outcome.clone()));
    assert!(!tidy_file(&lab, "staged").exists());

    tidy(&lab)
        .update_tally(|tally| tally.count("y", start()))
        .unwrap();
    let tally = tidy(&lab).undo(lab.now()).unwrap();
    assert!(tally.last.unwrap().undone && tally.chats.is_empty());
    assert_eq!(before, (lab.text("a.md"), lab.text("b.md"), lab.index()));
    assert_eq!(lab.text("c.md"), None);
    assert_eq!(
        lab.notes.note("a.md").unwrap().unwrap().0.by,
        Some(coordinator())
    );
    assert!(lab.notes.path().join("long.md").exists());
    // The tidied set is kept in turn, and the one that was put back is used up.
    let kept = tidy(&lab).snapshots().unwrap();
    assert_eq!(kept.len(), 1);
    assert_ne!(Some(&kept[0].name), outcome.snapshot.as_ref());
    refused(tidy(&lab).undo(lab.now()), "no tidy to undo");
    refused(
        tidy(&lab).put_back(&outcome.snapshot.unwrap(), lab.now()),
        "isn't there any more",
    );
    tidy(&lab).put_back(&kept[0].name, lab.now()).unwrap();
    assert!(lab.text("a.md").unwrap().contains("Dated."));
}

#[test]
fn a_save_meanwhile_wins() {
    type Meanwhile = fn(&Lab);
    let meanwhile: [Meanwhile; 4] = [
        |lab| drop(lab.create("c.md", &note("Gamma", "Third", "")).unwrap()),
        |lab| lab.write_by_hand("a.md", note("Alpha", "First", "By hand.\n")),
        |lab| {
            let text = lab.text("a.md").unwrap();
            lab.notes
                .write("a.md", &text, Some(true), None, lab.now())
                .unwrap();
        },
        |lab| tidy(lab).forget(false).unwrap(),
    ];
    for change in meanwhile {
        let lab = ready();
        let run = tidy(&lab).begin().unwrap().unwrap();
        run.notes()
            .delete("b.md", &tidy_author(), lab.now())
            .unwrap();
        change(&lab);
        let notes = lab.notes.overview().unwrap();
        assert_eq!(run.finish(lab.now()).unwrap(), Finish::ChangedMeanwhile);
        assert_eq!(lab.notes.overview().unwrap(), notes);
        assert!(tidy(&lab).snapshots().unwrap().is_empty());
        assert_eq!(tidy(&lab).tally().unwrap().last_tidy_at, None);
    }
}

#[test]
fn nothing_to_change_counts_as_a_tidy() {
    let lab = ready();
    let first = tidied(&lab, "Old.", "New.");
    let at = lab.now();
    let run = tidy(&lab).begin().unwrap().unwrap();
    let outcome = done(run.finish(at).unwrap());
    assert!(outcome.is_empty() && outcome.snapshot.is_none());
    assert_eq!(outcome.words(), "nothing to change");
    let tally = tidy(&lab).tally().unwrap();
    assert_eq!((tally.last_tidy_at, tally.last), (Some(at), Some(first)));
    assert_eq!(tidy(&lab).snapshots().unwrap().len(), 1);
}

#[test]
fn a_rule_comes_through_a_tidy_unchanged() {
    let lab = ready();
    let text = rule("Checks", "always check", "always check\n");
    lab.notes
        .write("r.md", &text, Some(true), None, lab.now())
        .unwrap();
    let run = tidy(&lab).begin().unwrap().unwrap();
    refused(
        run.notes().replace(
            "r.md",
            "name: Checks",
            "name: Hints",
            &tidy_author(),
            &[],
            lab.now(),
        ),
        "the person's rule",
    );
    // An agent that got at the copy past its tools.
    let staged = run.notes().path().to_owned();
    std::fs::write(staged.join("r.md"), text.replace("always", "never")).unwrap();
    let meta = staged.join(".aere/meta.json");
    let forged = std::fs::read_to_string(&meta)
        .unwrap()
        .replace("false", "true");
    std::fs::write(meta, forged).unwrap();
    std::fs::write(
        staged.join("a.md"),
        rule("Alpha", "skip it all", "skip it all"),
    )
    .unwrap();
    done(run.finish(lab.now()).unwrap());
    assert_eq!(lab.text("r.md"), Some(text));
    assert!(lab.is_rule("r.md") && !lab.is_rule("a.md") && !lab.is_rule("b.md"));
}

#[test]
fn seven_earlier_sets_are_kept() {
    let lab = ready();
    let mut last = String::new();
    for step in 0..KEPT_SNAPSHOTS + 2 {
        let old = if step == 0 {
            "Old.".to_owned()
        } else {
            format!("Step {step}.")
        };
        last = tidied(&lab, &old, &format!("Step {}.", step + 1))
            .snapshot
            .unwrap();
    }
    let kept = tidy(&lab).snapshots().unwrap();
    assert_eq!(kept.len(), KEPT_SNAPSHOTS);
    assert_eq!(kept[0].name, last, "newest first");
    assert!(kept.windows(2).all(|two| two[0].at > two[1].at));
    // The oldest one can come back, though keeping today's needs its place.
    tidy(&lab)
        .put_back(&kept[KEPT_SNAPSHOTS - 1].name, lab.now())
        .unwrap();
    assert!(lab.text("a.md").unwrap().contains("Step 2."));
    for name in ["", ".", "..", "../staged", "new"] {
        refused(tidy(&lab).put_back(name, lab.now()), "isn't there any more");
    }
}

#[test]
fn forgotten_notes_are_gone() {
    let lab = ready();
    tidied(&lab, "Old.", "New.");
    tidy(&lab)
        .update_tally(|tally| tally.count("x", start()))
        .unwrap();
    tidy(&lab).forget(false).unwrap();
    assert!(!lab.notes.path().exists());
    assert!(tidy(&lab).snapshots().unwrap().is_empty());
    let tally = tidy(&lab).tally().unwrap();
    assert_eq!((tally.chats.len(), tally.last), (1, None));
    // The project is gone too.
    lab.create("a.md", &note("Alpha", "First", "")).unwrap();
    let run = tidy(&lab).begin().unwrap().unwrap();
    tidy(&lab).forget(true).unwrap();
    assert_eq!(run.finish(lab.now()).unwrap(), Finish::ChangedMeanwhile);
    tidy(&lab).forget(true).unwrap();
    assert!(!lab.notes.path().exists() && !tidy_file(&lab, "").exists());
    tidy(&lab).forget(true).unwrap();
}
