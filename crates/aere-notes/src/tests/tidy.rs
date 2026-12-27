use super::*;
use crate::{Finish, KEPT_SNAPSHOTS, Outcome, Tally, Tidy, meta::Meta};

const HOUR: Duration = Duration::from_secs(3_600);

fn tidy_author() -> Author {
    Author::tidy("Claude Code")
}

fn tidy(lab: &Lab) -> Tidy {
    book(&lab.base()).tidy(OWNER)
}

fn ready() -> Lab {
    let lab = Lab::new();
    lab.create("a.md", &note("Alpha", "First", "Old.\n"))
        .unwrap();
    lab.create("b.md", &note("Beta", "Second", "")).unwrap();
    lab
}

/// As the tally writes a time down.
fn whole(at: SystemTime) -> Option<SystemTime> {
    let seconds = at.duration_since(UNIX_EPOCH).unwrap().as_secs();
    Some(UNIX_EPOCH + Duration::from_secs(seconds))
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
    let never = tally.is_due(start() + 99 * day, Duration::ZERO, 0);
    assert!(!never, "nothing was counted");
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
    assert_eq!(tally.counting_since, whole(start()));
    // Something broken counts from the start.
    std::fs::write(tidy_file(&lab, "tally.json"), "{").unwrap();
    assert_eq!(tidy(&lab).tally().unwrap(), Tally::default());
}

fn tidy_file(lab: &Lab, name: &str) -> std::path::PathBuf {
    tidy_folder(lab).join(name)
}

#[test]
fn only_one_runs_at_a_time() {
    let lab = ready();
    let run = tidy(&lab).begin().unwrap().unwrap();
    assert!(tidy(&lab).begin().unwrap().is_none());
    // Which left the copy of the first one alone.
    assert_eq!(run.notes().overview().unwrap().notes.len(), 2);
    // Another project's isn't held up.
    let other = book(&lab.base()).tidy(Uuid::from_u128(1));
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
        (whole(at), whole(at))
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
            let text = rule("Alpha", "always check", "always check");
            lab.notes.write("a.md", &text, None, lab.now()).unwrap();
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
    assert_eq!((tally.last_tidy_at, tally.last), (whole(at), Some(first)));
    assert_eq!(tidy(&lab).snapshots().unwrap().len(), 1);
}

#[test]
fn a_rule_comes_through_a_tidy_unchanged() {
    let lab = ready();
    let text = rule("Checks", "always check", "always check\n");
    lab.notes.write("r.md", &text, None, lab.now()).unwrap();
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
    drop(run);

    // An agent that got at the copy past its tools. The rule stays as it is.
    let tamper = |change: &dyn Fn(&std::path::Path)| {
        let run = tidy(&lab).begin().unwrap().unwrap();
        change(run.notes().path());
        run.finish(lab.now())
    };
    let changes: [&dyn Fn(&std::path::Path); 4] = [
        &|staged| std::fs::write(staged.join("r.md"), "Never check.").unwrap(),
        &|staged| std::fs::remove_file(staged.join("r.md")).unwrap(),
        // Another name for the same file, where names don't tell case apart.
        &|staged| {
            std::fs::remove_file(staged.join("r.md")).unwrap();
            std::fs::write(staged.join("R.md"), note("Checks", "Never", "")).unwrap();
        },
        // The signatures too: no other note is one, and nobody else signed.
        &|staged| {
            let text = note("Alpha", "First", "Theirs.\n");
            std::fs::write(staged.join("a.md"), &text).unwrap();
            let mut meta = Meta::default();
            for file in ["a.md", "b.md", INDEX] {
                meta.sign(file, &text, &Author::person(), true, start());
            }
            std::fs::write(staged.join("c.md"), note("Gamma", "Third", "")).unwrap();
            meta.sign("c.md", "", &tidy_author(), true, start());
            let meta = serde_json::to_vec(&meta).unwrap();
            std::fs::write(staged.join(".aere/meta.json"), meta).unwrap();
        },
    ];
    for change in changes {
        done(tamper(change).unwrap());
        assert_eq!(lab.text("r.md").as_ref(), Some(&text));
        assert!(lab.is_rule("r.md") && !lab.is_rule("a.md") && !lab.is_rule("b.md"));
        assert!(!lab.notes.path().join("R.md").exists() || lab.text("R.md") == lab.text("r.md"));
    }
    assert!(!lab.is_rule("c.md"));
    let by = |file| lab.notes.note(file).unwrap().unwrap().0.by;
    assert_eq!((by("a.md"), by("b.md")), (None, Some(coordinator())));

    // What the tools refuse isn't taken either.
    let line = "- [Checks](r.md): What the person said about it\n";
    let index = lab.index();
    assert!(index.contains(line));
    for (file, bad, why) in [
        (
            "a.md",
            rule("Alpha", "always check", "always check"),
            "made a rule",
        ),
        ("a.md", "No front matter".to_owned(), "front matter"),
        ("a.md", note("Alpha", "First", "\u{202E}"), "can't be seen"),
        (
            "a.md",
            note("Alpha", "First", "password: abcdef123456"),
            "password",
        ),
        (INDEX, index.replace(line, ""), "the person's rule"),
    ] {
        let refusal = tamper(&|staged| std::fs::write(staged.join(file), &bad).unwrap());
        refused(refusal, why);
        assert_eq!(lab.index(), index);
    }
    let refusal = tamper(&|staged| std::fs::remove_file(staged.join(INDEX)).unwrap());
    refused(refusal, "removed the index");
    let refusal = tamper(&|staged| {
        for number in 0..=crate::MAX_NOTES {
            let text = note(&format!("N{number}"), "One more", "");
            std::fs::write(staged.join(format!("n{number}.md")), text).unwrap();
        }
    });
    refused(refusal, "too many notes");
    for name in ["x](a.md) y.md", "a b.md"] {
        let text = note("Odd", "Something else", "");
        let refusal = tamper(&|staged| std::fs::write(staged.join(name), &text).unwrap());
        refused(refusal, "a name that agents can't");
    }
    assert_eq!(lab.index(), index);
    assert!(lab.text("a.md").unwrap().contains("Theirs."));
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
    // Nothing of it is in the way of a tidy, or of the next one.
    let run = tidy(&lab).begin().unwrap().unwrap();
    assert_eq!(
        done(run.finish(lab.now()).unwrap()).words(),
        "nothing to change"
    );
    // The project is gone too.
    lab.create("a.md", &note("Alpha", "First", "")).unwrap();
    let run = tidy(&lab).begin().unwrap().unwrap();
    tidy(&lab).forget(true).unwrap();
    assert!(!tidy_file(&lab, "staged").exists() && !tidy_file(&lab, "tally.json").exists());
    assert!(tidy(&lab).begin().unwrap().is_none(), "it still runs");
    assert_eq!(run.finish(lab.now()).unwrap(), Finish::ChangedMeanwhile);
    // The tidy that ran took the last of it along.
    assert!(!lab.notes.path().exists() && !tidy_file(&lab, "").exists());
    tidy(&lab).forget(true).unwrap();
}

/// Of a project with no notes left: they are the same before and after.
#[test]
fn a_tidy_of_forgotten_notes_isnt_one() {
    let lab = Lab::new();
    tidy(&lab)
        .update_tally(|tally| tally.count("x", start()))
        .unwrap();
    let run = tidy(&lab).begin().unwrap().unwrap();
    tidy(&lab).forget(false).unwrap();
    assert_eq!(run.finish(lab.now()).unwrap(), Finish::ChangedMeanwhile);
}

#[test]
fn two_tidies_in_one_moment_keep_two_sets() {
    let lab = ready();
    let now = lab.now();
    for (old, new) in [("Old.", "1."), ("1.", "2.")] {
        let run = tidy(&lab).begin().unwrap().unwrap();
        run.notes()
            .replace("a.md", old, new, &tidy_author(), &[], now)
            .unwrap();
        done(run.finish(now).unwrap());
    }
    assert_eq!(tidy(&lab).snapshots().unwrap().len(), 2);
    tidy(&lab).undo(now).unwrap();
    assert!(lab.text("a.md").unwrap().ends_with("1.\n"));
}

/// Picked from the earlier sets, it is an Undo all the same.
#[test]
fn putting_back_the_last_tidys_set_undoes_it() {
    let lab = ready();
    let first = tidied(&lab, "Old.", "1.").snapshot.unwrap();
    let second = tidied(&lab, "1.", "2.").snapshot.unwrap();
    let is_undone = || tidy(&lab).tally().unwrap().last.unwrap().undone;
    tidy(&lab).put_back(&first, lab.now()).unwrap();
    assert!(lab.text("a.md").unwrap().contains("Old.") && !is_undone());
    tidy(&lab).put_back(&second, lab.now()).unwrap();
    assert!(lab.text("a.md").unwrap().contains("1.") && is_undone());
    refused(tidy(&lab).undo(lab.now()), "no tidy to undo");
    // One that is the same as what is there leaves nothing behind.
    let kept = tidy(&lab).snapshots().unwrap();
    assert_eq!(kept.len(), 2);
}

/// Only some systems have both.
#[test]
fn two_notes_that_differ_in_case_come_back_as_two() {
    let lab = Lab::new();
    lab.write_by_hand("A.md", note("Big", "First", ""));
    lab.write_by_hand("a.md", note("Small", "Second", ""));
    let before: Vec<_> = ["A.md", "a.md"].map(|file| lab.text(file)).into();
    let run = tidy(&lab).begin().unwrap().unwrap();
    run.notes()
        .delete("a.md", &tidy_author(), lab.now())
        .unwrap();
    done(run.finish(lab.now()).unwrap());
    tidy(&lab).undo(lab.now()).unwrap();
    let after: Vec<_> = ["A.md", "a.md"].map(|file| lab.text(file)).into();
    assert_eq!(before, after);
}

/// What the tidy's tools let it do, it can finish.
#[test]
fn a_tidy_can_shorten_what_was_too_long() {
    let lab = ready();
    let text = rule("Checks", "always check", "always check\n");
    lab.notes.write("r.md", &text, None, lab.now()).unwrap();
    // By hand: an index over the limit, and a note whose line names the rule.
    let sly = note("Gamma", "Read before r.md", "");
    lab.notes.write("c.md", &sly, None, lab.now()).unwrap();
    let more = "- more\n".repeat(crate::MAX_INDEX_LINES + 5);
    // The rule's own line is in the person's words.
    let index = lab.index().replace("(r.md): What", "(r.md): Exactly what");
    lab.write_by_hand(INDEX, index + &more);
    let run = tidy(&lab).begin().unwrap().unwrap();
    let notes = run.notes();
    notes.delete("c.md", &tidy_author(), lab.now()).unwrap();
    notes
        .replace(
            INDEX,
            &"- more\n".repeat(crate::MAX_INDEX_LINES),
            "",
            &tidy_author(),
            &[],
            lab.now(),
        )
        .unwrap();
    assert_eq!(done(run.finish(lab.now()).unwrap()).removed, ["Gamma"]);
    // A line of the person's that names it doesn't stop an edit of another.
    lab.notes.write("c.md", &sly, None, lab.now()).unwrap();
    lab.replace(INDEX, "- more\n- more\n- more\n- more\n- more\n", "")
        .unwrap();
    lab.notes.delete("c.md", &thread(), lab.now()).unwrap();
    assert!(!lab.index().contains("c.md") && lab.index().contains("(r.md): Exactly"));
}

/// The person pasted a book into a note since. Undo leaves that one alone.
#[test]
fn one_file_that_cant_be_read_doesnt_block_undo() {
    let lab = ready();
    let run = tidy(&lab).begin().unwrap().unwrap();
    for file in ["a.md", "b.md"] {
        run.notes().delete(file, &tidy_author(), lab.now()).unwrap();
    }
    done(run.finish(lab.now()).unwrap());
    let long = "x".repeat(crate::MAX_FILE_BYTES + 1);
    lab.write_by_hand("a.md", &long);
    tidy(&lab).undo(lab.now()).unwrap();
    assert!(lab.text("b.md").is_some());
    let theirs = std::fs::read_to_string(lab.notes.path().join("a.md")).unwrap();
    assert_eq!(theirs, long);
}

#[test]
fn a_set_like_todays_notes_goes_without_a_trace() {
    let lab = ready();
    let kept = tidied(&lab, "Old.", "New.").snapshot.unwrap();
    lab.replace("a.md", "New.", "Old.").unwrap();
    tidy(&lab).put_back(&kept, lab.now()).unwrap();
    assert!(tidy(&lab).snapshots().unwrap().is_empty());
}

#[test]
fn a_tidy_thrown_away_leaves_the_earlier_sets() {
    let lab = ready();
    tidied(&lab, "Old.", "New.");
    let run = tidy(&lab).begin().unwrap().unwrap();
    std::fs::remove_file(tidy_file(&lab, "tally.json")).unwrap();
    drop(run);
    assert_eq!(tidy(&lab).snapshots().unwrap().len(), 1);
}

/// The set that Undo needs is still there, and so is what it is for.
#[test]
fn a_failed_tidy_leaves_the_undo_of_the_one_before() {
    let lab = ready();
    let first = tidied(&lab, "Old.", "New.");
    let run = tidy(&lab).begin().unwrap().unwrap();
    run.notes()
        .replace("a.md", "New.", "Newer.", &tidy_author(), &[], lab.now())
        .unwrap();
    let finish = || run.finish(lab.now());
    refused(crate::file::failing::locked("a.md", finish), "locked");
    assert_eq!(tidy(&lab).tally().unwrap().last, Some(first));
    tidy(&lab).undo(lab.now()).unwrap();
    assert!(lab.text("a.md").unwrap().contains("Old."));
}

#[test]
fn the_first_notes_of_a_tidy_can_be_undone() {
    let lab = Lab::new();
    let run = tidy(&lab).begin().unwrap().unwrap();
    let text = note("Alpha", "First", "");
    run.notes()
        .create("a.md", &text, &tidy_author(), &[], lab.now())
        .unwrap();
    done(run.finish(lab.now()).unwrap());
    tidy(&lab).undo(lab.now()).unwrap();
    assert!(lab.notes.overview().unwrap().notes.is_empty());
    assert_eq!(lab.notes.overview().unwrap().index, None);
}

/// Killed in the middle of clearing one away, or with made up times among them.
#[test]
fn a_set_is_whole_or_not_there() {
    let lab = ready();
    let kept = tidied(&lab, "Old.", "0.").snapshot.unwrap();
    let sets = tidy_file(&lab, "snapshots");
    // What is left of one isn't offered, and goes with the next.
    std::fs::create_dir_all(sets.join("gone")).unwrap();
    std::fs::write(sets.join("gone/b.md"), "").unwrap();
    assert_eq!(tidy(&lab).snapshots().unwrap().len(), 1);
    for number in 0..KEPT_SNAPSHOTS + 2 {
        std::fs::create_dir(sets.join(format!("9999-01-0{}T00_00_00.000Z", number + 1))).unwrap();
    }
    let last = tidied(&lab, "0.", "1.").snapshot.unwrap();
    let left: Vec<_> = tidy(&lab).snapshots().unwrap();
    assert_eq!(left.len(), KEPT_SNAPSHOTS);
    for real in [&kept, &last] {
        assert!(left.iter().any(|set| &set.name == real), "{real}");
    }
    assert!(!sets.join("gone").exists());
    // Whatever is there by that name.
    std::fs::write(sets.join("gone"), "").unwrap();
    tidy(&lab).put_back(&last, lab.now()).unwrap();
    assert!(!sets.join(&last).exists() && !sets.join("gone").exists());
}
