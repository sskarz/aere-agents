//! A program that is killed, or a disk that fails, at every step of every save.

use super::*;
use crate::{
    Finish,
    file::failing::{Then, after},
};

type Work = fn(&Lab) -> Result<(), Refusal>;

/// What a person sees of the notes, and what a save leaves behind.
#[derive(PartialEq, Debug)]
struct State {
    overview: crate::Overview,
    texts: Vec<Option<String>>,
}

impl State {
    /// As another program finds it.
    fn of(lab: &Lab) -> Self {
        let notes = book(lab.folder.path()).notes(OWNER);
        let overview = notes.overview().unwrap();
        let texts = overview.notes.iter().map(|note| lab.text(&note.file));
        Self {
            texts: texts.collect(),
            overview,
        }
    }
}

fn ready() -> Lab {
    let lab = Lab::new();
    lab.create("a.md", &note("Alpha", "First", "Old.\n"))
        .unwrap();
    lab.create("b.md", &note("Beta", "Second", "Two.\n"))
        .unwrap();
    lab.replace("a.md", "Old.", "One.").unwrap();
    lab
}

const SAVES: [(&str, Work); 6] = [
    ("create", |lab| {
        lab.create("c.md", &note("Gamma", "Third", "New.\n"))
            .map(drop)
    }),
    ("rename", |lab| {
        lab.replace(
            "a.md",
            "name: Alpha\ndescription: First",
            "name: Omega\ndescription: Last",
        )
        .map(drop)
    }),
    ("delete", |lab| {
        lab.notes.delete("a.md", &thread(), lab.now()).map(drop)
    }),
    ("write", |lab| {
        let text = note("Omega", "Last", "Theirs.\n");
        lab.notes
            .write("a.md", &text, Some(true), None, lab.now())
            .map(drop)
    }),
    ("restore", |lab| {
        let id = lab.notes.versions("a.md")?[0].id.clone();
        lab.notes.restore("a.md", &id, lab.now()).map(drop)
    }),
    ("tidy", |lab| {
        let run = book(lab.folder.path()).tidy(OWNER).begin()?.unwrap();
        let tidy = Author::tidy("Claude Code");
        let notes = run.notes();
        notes.delete("b.md", &tidy, lab.now())?;
        notes.create("c.md", &note("Gamma", "Third", ""), &tidy, &[], lab.now())?;
        notes.replace("a.md", "One.", "1.", &tidy, &[], lab.now())?;
        assert!(matches!(run.finish(lab.now())?, Finish::Done(_)));
        Ok(())
    }),
];

#[test]
fn a_kill_at_any_step_leaves_the_old_notes_or_the_new_ones() {
    for (name, save) in SAVES {
        let old = State::of(&ready());
        let lab = ready();
        save(&lab).unwrap();
        let new = State::of(&lab);
        assert_ne!(old, new);

        let (mut olds, mut news) = (0, 0);
        for steps in 0.. {
            let lab = ready();
            let (_, was_killed) = after(steps, Then::Dead, || save(&lab).is_ok());
            let state = State::of(&lab);
            if state == old {
                assert_eq!(news, 0, "{name}: old again after {steps} steps");
                olds += 1;
            } else {
                assert_eq!(state, new, "{name}: half made after {steps} steps");
                news += 1;
            }
            // Nothing is left over, and the next save works.
            assert!(!lab.notes.path().join(".aere/pending.json").exists());
            lab.create("z.md", &note("Zeta", "Something else", ""))
                .unwrap();
            if !was_killed {
                break;
            }
        }
        // More than the one that wasn't killed: some kills came in the middle, and the next program finished it.
        assert!(olds > 3 && news > 3, "{name}: {olds} old, {news} new");
    }
}

#[test]
fn a_save_that_fails_changed_nothing() {
    for (name, save) in SAVES {
        let old = State::of(&ready());
        let mut failures = 0;
        for steps in 0.. {
            let lab = ready();
            let (is_saved, has_failed) = after(steps, Then::Fine, || save(&lab).is_ok());
            // The tidy's own count comes after its save, and an old copy that can't be cleared is no failure.
            if !is_saved && name != "tidy" {
                assert_eq!(State::of(&lab), old, "{name}: changed after {steps} steps");
                failures += 1;
            }
            if !has_failed {
                assert!(is_saved);
                break;
            }
        }
        assert!(failures > 5 || name == "tidy", "{name}: {failures}");
    }
}

#[test]
fn what_the_person_wrote_after_the_kill_stays() {
    let mut seen = 0;
    for steps in 0.. {
        let lab = ready();
        let old = lab.text("a.md");
        let (_, was_killed) = after(steps, Then::Dead, || {
            lab.replace(
                "a.md",
                "name: Alpha\ndescription: First",
                "name: Omega\ndescription: Last",
            )
        });
        let path = lab.notes.path().join("a.md");
        let is_half_made = lab.notes.path().join(".aere/pending.json").exists();
        if is_half_made && std::fs::read_to_string(&path).ok() == old {
            seen += 1;
            let theirs = note("Alpha", "First", "By hand.\n");
            lab.write_by_hand("a.md", &theirs);
            assert_eq!(lab.text("a.md"), Some(theirs));
            assert_eq!(lab.notes.note("a.md").unwrap().unwrap().0.by, None);
            // Taken away stays away.
            std::fs::remove_file(&path).unwrap();
            assert_eq!(lab.text("a.md"), None);
        }
        if !was_killed {
            break;
        }
    }
    assert!(seen > 0);
}

#[test]
fn a_broken_or_forged_note_of_a_save_does_nothing_outside() {
    let lab = ready();
    let old = State::of(&lab);
    let outside = lab.folder.path().join("outside.md");
    for pending in [
        "",
        "{",
        "[]",
        r#"{"changes":[{"file":"../outside.md","now":"x","was":null}],"meta":{"files":{}}}"#,
        r#"{"changes":[{"file":"/tmp/x/outside.md","now":"x","was":null}],"meta":{"files":{}}}"#,
    ] {
        let meta = std::fs::read(lab.notes.path().join(".aere/meta.json")).unwrap();
        lab.write_by_hand(".aere/pending.json", pending);
        lab.notes.overview().unwrap();
        assert!(!outside.exists());
        lab.write_by_hand(".aere/meta.json", meta);
        assert_eq!(State::of(&lab), old);
    }
}
