//! A program that is killed, or a disk that fails, at every step of every save.

use super::*;
use crate::{
    Finish,
    file::failing::{Then, after, locked, steps_of},
    folder::Change,
};

type Work = fn(&Lab) -> Result<(), Refusal>;

/// What a person sees of the notes, and what a save leaves behind.
#[derive(PartialEq, Debug)]
struct State {
    overview: crate::Overview,
    texts: Vec<Option<String>>,
}

impl State {
    fn place(&self, file: &str) -> usize {
        let mut notes = self.overview.notes.iter();
        notes.position(|note| note.file == file).unwrap()
    }

    /// As another program finds it.
    fn of(lab: &Lab) -> Self {
        let notes = book(&lab.base()).notes(OWNER);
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

const SAVES: [(&str, Work); 5] = [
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
        lab.notes.write("a.md", &text, None, lab.now()).map(drop)
    }),
    ("restore", |lab| {
        let id = lab.notes.versions("a.md")?[0].id.clone();
        lab.notes.restore("a.md", &id, lab.now()).map(drop)
    }),
];

/// A save when it wasn't killed, and the notes before and after it.
fn old_and_new(first: &Lab, save: Work) -> (State, State) {
    let old = State::of(first);
    let lab = first.copy();
    save(&lab).unwrap();
    let new = State::of(&lab);
    assert_ne!(old, new);
    (old, new)
}

#[test]
fn a_kill_at_any_step_leaves_the_old_notes_or_the_new_ones() {
    let first = ready();
    for (name, save) in SAVES {
        let (old, new) = old_and_new(&first, save);
        let (mut olds, mut news) = (0, 0);
        for steps in 0.. {
            let lab = first.copy();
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

/// The program that finishes it is killed too.
#[test]
fn a_kill_while_it_is_finished_is_no_different() {
    let first = ready();
    for (name, save) in SAVES {
        let (old, new) = old_and_new(&first, save);
        let mut half_made = 0;
        for steps in 0.. {
            let killed = first.copy();
            let (_, was_killed) = after(steps, Then::Dead, || save(&killed).is_ok());
            if !was_killed {
                break;
            }
            // Otherwise there is nothing to finish.
            if !killed.notes.path().join(".aere/pending.json").exists() {
                continue;
            }
            half_made += 1;
            for more in 0.. {
                let lab = killed.copy();
                let look = || lab.notes.overview().is_ok();
                let (_, was_killed_again) = after(more, Then::Dead, look);
                let state = State::of(&lab);
                assert!(state == old || state == new, "{name}: {steps}, {more}");
                if !was_killed_again {
                    break;
                }
            }
        }
        assert!(half_made > 3, "{name}: {half_made}");
    }
}

#[test]
fn a_save_that_fails_changed_nothing() {
    let first = ready();
    let kinds = [Then::Fine, Then::Full];
    for ((name, save), then) in SAVES.iter().flat_map(|save| kinds.map(|then| (save, then))) {
        let (old, new) = old_and_new(&first, *save);
        let mut failures = 0;
        for steps in 0.. {
            let lab = first.copy();
            let (is_saved, has_failed) = after(steps, then, || save(&lab).is_ok());
            // The very last step only clears up.
            let expected = if is_saved { &new } else { &old };
            assert_eq!(&State::of(&lab), expected, "{name}: after {steps} steps");
            failures += usize::from(!is_saved);
            if !has_failed {
                assert!(is_saved);
                break;
            }
        }
        assert!(failures > 5, "{name}: {failures}");
    }
}

/// One file that can't be changed: the person locked it, or a program on Windows has it open.
#[test]
fn a_locked_file_stops_only_its_own_save() {
    for file in ["a.md", INDEX] {
        let lab = ready();
        let old = State::of(&lab);
        let rename = || {
            let (old, new) = (
                "name: Alpha\ndescription: First",
                "name: Omega\ndescription: Last",
            );
            lab.replace("a.md", old, new)
        };
        locked(file, || {
            refused(rename(), "the file is locked");
            // Everything else goes on, and what was refused isn't saved later.
            lab.notes.overview().unwrap();
            lab.replace("b.md", "Two.", "2.").unwrap();
            lab.replace("b.md", "2.", "Two.").unwrap();
        });
        assert_eq!(lab.text("a.md"), old.texts[old.place("a.md")]);
        assert_eq!(Some(lab.index()), old.overview.index);
        rename().unwrap();
    }
}

/// It is locked when a program was killed at a save of it. The notes can still be read.
#[test]
fn a_locked_file_doesnt_block_what_a_kill_left() {
    let rename = |lab: &Lab| SAVES[1].1(lab).is_ok();
    let first = ready();
    let (old, new) = old_and_new(&first, SAVES[1].1);
    for file in ["a.md", INDEX] {
        for steps in 0.. {
            let lab = first.copy();
            let (_, was_killed) = after(steps, Then::Dead, || rename(&lab));
            // Whichever it is then, it stays.
            let seen = locked(file, || State::of(&lab));
            assert!(seen == old || seen == new, "{file}, {steps}");
            assert_eq!(State::of(&lab), seen, "{file}, {steps}");
            if !was_killed {
                break;
            }
        }
    }
}

/// The disk is full right after a kill, or after a save that couldn't clear up.
#[test]
fn a_full_disk_doesnt_block_notes_that_are_whole() {
    let first = ready();
    let (old, new) = old_and_new(&first, SAVES[1].1);
    let own = first.notes.path().join(".aere/pending.json");
    let mut seen = 0;
    for steps in 0.. {
        let lab = first.copy();
        let (_, was_killed) = after(steps, Then::Dead, || SAVES[1].1(&lab).is_ok());
        let whole = [&old, &new].into_iter().find(|state| {
            let texts =
                ["a.md", "b.md"].map(|file| fs::read_to_string(lab.notes.path().join(file)).ok());
            let index = fs::read_to_string(lab.notes.path().join(INDEX)).ok();
            let is = |file: &str, text: &Option<String>| state.texts[state.place(file)] == *text;
            let meta = lab.notes.folder.meta().unwrap();
            let is_signed = meta.signed("a.md", texts[0].as_deref().unwrap()).is_some();
            is("a.md", &texts[0])
                && is("b.md", &texts[1])
                && state.overview.index == index
                && is_signed
        });
        let is_left = lab
            .notes
            .path()
            .join(own.strip_prefix(first.notes.path()).unwrap())
            .exists();
        if let Some(whole) = whole
            && is_left
        {
            let is_new = whole == &new;
            let look = || lab.notes.overview().is_ok();
            // Nothing is made yet: that is given up. All is made: it stays.
            assert!(after(0, Then::Full, look).0, "{steps}");
            assert_eq!(&State::of(&lab), whole, "{steps}");
            seen += if is_new { 1 } else { 100 };
        }
        if !was_killed {
            break;
        }
    }
    assert!(seen > 100 && seen % 100 > 0, "{seen}");
}

/// Two names that are one file on a Mac or on Windows.
#[test]
fn what_goes_goes_before_what_comes() {
    let first = ready();
    let text = first.text("a.md").unwrap();
    for steps in 0.. {
        let lab = first.copy();
        let folder = &lab.notes.folder;
        let changes = vec![
            Change::new("A.md", None, Some("New.")),
            Change::new("a.md", Some(&text), None),
        ];
        let meta = folder.meta().unwrap();
        let commit = || folder.commit(changes, meta, lab.now()).is_ok();
        let (_, was_killed) = after(steps, Then::Dead, commit);
        let names = files(lab.notes.path());
        let is_there = |name: &str| names.contains_key(Path::new(name));
        assert!(!(is_there("a.md") && is_there("A.md")), "{steps}");
        if !was_killed {
            break;
        }
    }
}

#[test]
fn a_save_too_big_to_write_down_is_refused_before_it_begins() {
    let lab = ready();
    let old = State::of(&lab);
    let long = "x".repeat(crate::folder::MAX_PENDING_BYTES);
    let folder = &lab.notes.folder;
    let changes = vec![Change::new("c.md", None, Some(&long))];
    refused(
        folder.commit(changes, folder.meta().unwrap(), lab.now()),
        "more than Aere can save at once",
    );
    assert!(!lab.notes.path().join("c.md").exists());
    assert_eq!(State::of(&lab), old);
}

/// Between the look and the save, the person saved in their editor.
#[test]
fn a_file_that_isnt_what_the_save_thought_stays() {
    let lab = ready();
    let mut changes = Vec::new();
    for (file, was) in [
        ("b.md", lab.text("b.md")),
        ("a.md", Some("else".to_owned())),
    ] {
        changes.push(Change::new(file, was.as_deref(), Some("New.")));
    }
    // A file that nobody knew of.
    lab.write_by_hand("c.md", "Theirs.");
    let new = Change::new("c.md", None, Some("New."));
    let old = State::of(&lab);
    let folder = &lab.notes.folder;
    for changes in [changes, vec![new]] {
        let meta = folder.meta().unwrap();
        refused(folder.commit(changes, meta, lab.now()), "changed meanwhile");
        assert_eq!(State::of(&lab), old);
    }
}

fn tidy(lab: &Lab) -> crate::Tidy {
    book(&lab.base()).tidy(OWNER)
}

fn run_tidy(lab: &Lab) -> Result<(), Refusal> {
    let run = tidy(lab).begin()?.unwrap();
    let by = Author::tidy("Claude Code");
    let notes = run.notes();
    notes.delete("b.md", &by, lab.now())?;
    notes.create("c.md", &note("Gamma", "Third", ""), &by, &[], lab.now())?;
    notes.replace("a.md", "One.", "1.", &by, &[], lab.now())?;
    assert!(matches!(run.finish(lab.now())?, Finish::Done(_)));
    Ok(())
}

fn ready_to_tidy() -> Lab {
    let lab = ready();
    tidy(&lab)
        .update_tally(|tally| tally.count("x", start()))
        .unwrap();
    lab
}

fn tidy_that_ends_at_any_step(then: Then) {
    let first = ready_to_tidy();
    let old = State::of(&first);
    let lab = first.copy();
    run_tidy(&lab).unwrap();
    let new = State::of(&lab);
    let (mut olds, mut news) = (0, 0);
    for steps in 0.. {
        let lab = first.copy();
        let (is_done, has_failed) = after(steps, then, || run_tidy(&lab).is_ok());
        let state = State::of(&lab);
        let snapshots = tidy(&lab).snapshots().unwrap();
        let kept = snapshots.len();
        if state == new {
            news += 1;
            assert_eq!(kept, 1, "{steps}");
            tidy(&lab).undo(lab.now()).unwrap();
            assert_eq!(State::of(&lab), old, "{steps}");
        } else {
            olds += 1;
            assert_eq!(state, old, "half made after {steps} steps");
            assert!(!is_done);
            let tally = tidy(&lab).tally().unwrap();
            assert_eq!(tally.chats, ["x"], "it is still due");
            if then == Then::Fine {
                assert_eq!((kept, tally.last), (0, None), "{steps}");
            } else if let Some(last) = tally.last {
                // An Undo that is offered can be done.
                let is_last = |kept: &crate::Snapshot| Some(&kept.name) == last.snapshot.as_ref();
                assert!(snapshots.iter().any(is_last), "{steps}");
            }
            run_tidy(&lab).unwrap();
        }
        if !has_failed {
            break;
        }
    }
    assert!(olds > 20 && news > 3, "{olds} old, {news} new");
}

#[test]
fn a_tidy_killed_at_any_step_can_be_undone_or_done_again() {
    tidy_that_ends_at_any_step(Then::Dead);
}

#[test]
fn a_tidy_that_fails_at_any_step_can_be_undone_or_done_again() {
    tidy_that_ends_at_any_step(Then::Fine);
}

#[test]
fn a_tidy_on_a_full_disk_can_be_undone_or_done_again() {
    tidy_that_ends_at_any_step(Then::Full);
}

fn undo_that_ends_at_any_step(then: Then) {
    let first = ready_to_tidy();
    let old = State::of(&first);
    run_tidy(&first).unwrap();
    let tidied = State::of(&first);
    let (mut before, mut done) = (0, 0);
    let mut is_half_gone = false;
    for steps in 0.. {
        let lab = first.copy();
        let now = lab.now();
        let (_, has_failed) = after(steps, then, || tidy(&lab).undo(now).is_ok());
        let state = State::of(&lab);
        is_half_gone |= tidy_folder(&lab).join("snapshots/gone").exists();
        if state == tidied {
            before += 1;
            if then == Then::Fine {
                // Nothing of a refused one stays.
                assert_eq!(tidy(&lab).snapshots().unwrap().len(), 1, "{steps}");
            }
        } else {
            assert_eq!(state, old, "half made after {steps} steps");
        }
        if tidy(&lab).tally().unwrap().last.unwrap().undone {
            done += 1;
        } else {
            tidy(&lab).undo(now).unwrap();
        }
        assert_eq!(State::of(&lab), old, "{steps}");
        if !has_failed {
            break;
        }
    }
    assert!(before > 3 && done > 1, "{before} before, {done} done");
    // It goes under another name: half of a set would pass for a whole one.
    assert!(is_half_gone || then == Then::Full);
}

#[test]
fn an_undo_killed_at_any_step_can_be_done_again() {
    undo_that_ends_at_any_step(Then::Dead);
}

#[test]
fn an_undo_that_fails_at_any_step_can_be_done_again() {
    undo_that_ends_at_any_step(Then::Fine);
}

#[test]
fn an_undo_on_a_full_disk_can_be_done_again() {
    undo_that_ends_at_any_step(Then::Full);
}

#[test]
fn forgetting_can_go_on_after_a_kill() {
    let first = ready_to_tidy();
    run_tidy(&first).unwrap();
    for steps in 0.. {
        let lab = first.copy();
        let forget = || tidy(&lab).forget(true).is_ok();
        let (_, was_killed) = after(steps, Then::Dead, forget);
        assert!(forget());
        assert!(!lab.notes.path().exists() && !tidy_folder(&lab).exists());
        if !was_killed {
            break;
        }
    }
}

/// What a power cut leaves depends on the order.
#[test]
fn a_save_is_on_the_disk_before_the_next_step_counts_on_it() {
    let file = ["remove", "write", "sync", "rename"];
    let lab = ready();
    let save = || drop(lab.replace("a.md", "One.", "Two.").unwrap());
    let expected = [
        // The version, what is about to change, the note, the signatures.
        &file[1..],
        &["sync"],
        &file[1..],
        &["sync"],
        &file[1..],
        &["sync"],
        &file[1..],
        &["sync"],
        &["remove"],
    ];
    // Windows has no way to sync the names in a folder.
    let steps = expected
        .iter()
        .filter(|steps| cfg!(unix) || ***steps != ["sync"]);
    assert_eq!(steps_of(save), steps.copied().collect::<Vec<_>>().concat());
}

#[test]
fn what_the_person_wrote_after_the_kill_stays() {
    let first = ready();
    let old = first.text("a.md");
    let mut seen = 0;
    for steps in 0.. {
        let lab = first.copy();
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
    let outside = lab.base().join("outside.md");
    let change = |file: &str, now: &str| {
        serde_json::json!({
            "changes": [{ "file": file, "was": null, "now": now }],
            "meta": { "files": {} },
            "old_meta": { "files": {} },
        })
    };
    let many: Vec<_> = (0..=2 * crate::MAX_FILES)
        .map(|number| serde_json::json!({ "file": format!("n{number}.md"), "now": "x" }))
        .collect();
    let long = "x".repeat(crate::MAX_FILE_BYTES + 1);
    for pending in [
        String::new(),
        "{".to_owned(),
        "[]".to_owned(),
        change("../outside.md", "x").to_string(),
        change(outside.to_str().unwrap(), "x").to_string(),
        change("long.md", &long).to_string(),
        serde_json::json!({ "changes": many, "meta": { "files": {} }, "old_meta": { "files": {} } }).to_string(),
        serde_json::json!({ "changes": [], "meta": { "files": { "a.md": 1 } }, "old_meta": { "files": {} } }).to_string(),
    ] {
        for place in [".aere/pending.json", ".aere/back.json"] {
            let meta = std::fs::read(lab.notes.path().join(".aere/meta.json")).unwrap();
            lab.write_by_hand(place, &pending);
            lab.notes.overview().unwrap();
            assert!(!outside.exists() && !lab.notes.path().join(place).exists());
            lab.write_by_hand(".aere/meta.json", meta);
            assert_eq!(State::of(&lab), old);
        }
    }
}
