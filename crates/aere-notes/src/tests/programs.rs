//! Several programs at the same notes.

use std::process::{Command, Stdio};

use super::*;
use crate::file;

const FOLDER: &str = "AERE_NOTES_TEST_FOLDER";
const WHO: &str = "AERE_NOTES_TEST_WHO";
const SAVES: usize = 15;

/// Not a test of its own: what each program of the test below does.
#[test]
fn another_program() {
    let (Ok(folder), Ok(who)) = (std::env::var(FOLDER), std::env::var(WHO)) else {
        return;
    };
    let notes = book(folder.as_ref()).notes(OWNER);
    let me = Author::agent(&who, "Claude Code");
    for step in 0..SAVES {
        // All of them add to one note.
        notes
            .replace(
                "all.md",
                "end",
                &format!("{who}{step} end"),
                &me,
                &[],
                start(),
            )
            .unwrap();
        let (file, name) = (format!("{who}{step}.md"), format!("{who}{step}"));
        let mine = note(&name, &format!("{who} {step} {who}{step}"), "");
        notes.create(&file, &mine, &me, &[], start()).unwrap();
        if step % 3 == 0 {
            notes.delete(&file, &me, start()).unwrap();
        }
    }
}

#[test]
fn programs_that_save_at_once_lose_nothing() {
    let lab = Lab::new();
    lab.create("all.md", &note("All", "Everybody writes here", "end\n"))
        .unwrap();
    let programs: Vec<_> = ["red", "green", "blue"]
        .map(|who| {
            Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "tests::programs::another_program"])
                .env(FOLDER, lab.folder.path())
                .env(WHO, who)
                .stdout(Stdio::null())
                .spawn()
                .unwrap()
        })
        .into();
    for mut program in programs {
        assert!(program.wait().unwrap().success());
    }
    let (all, index) = (lab.text("all.md").unwrap(), lab.index());
    for who in ["red", "green", "blue"] {
        for step in 0..SAVES {
            assert!(all.contains(&format!("{who}{step} ")), "{who}{step}: {all}");
            let is_there = step % 3 != 0;
            let line = format!("]({who}{step}.md)");
            assert_eq!(index.matches(&line).count(), usize::from(is_there));
            let found = lab.notes.note(&format!("{who}{step}.md")).unwrap();
            assert_eq!(found.is_some(), is_there);
            if let Some((note, _)) = found {
                assert_eq!(note.by.unwrap().label, who);
            }
        }
    }
}

#[test]
fn a_program_that_holds_the_notes_for_ever_is_not_waited_for() {
    let lab = Lab::new();
    lab.create("a.md", &note("Alpha", "First", "Old.\n"))
        .unwrap();
    // Reading is enough to hold it, so an agent that may only read could.
    let held = std::fs::File::open(lab.folder.path().join(".lock")).unwrap();
    held.lock().unwrap();
    let notes = Notebook::new(lab.folder.path())
        .patience(Duration::from_millis(5))
        .notes(OWNER);
    refused(
        notes.replace("a.md", "Old.", "New.", &thread(), &[], start()),
        "Another program is at the notes",
    );
    held.unlock().unwrap();
    assert!(lab.text("a.md").unwrap().contains("Old."));
    // Whoever let go of it in between was waited for.
    drop(
        file::lock(&lab.folder.path().join(".lock"), Duration::ZERO)
            .unwrap()
            .unwrap(),
    );
}
