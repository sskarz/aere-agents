//! Several programs at the same notes.

use std::process::{Command, Stdio};

use super::*;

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
                .env(FOLDER, lab.base())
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

/// Every call takes the lock, and none waits for ever: a program that may only read can hold it.
#[test]
fn a_program_that_holds_the_notes_is_not_waited_for_for_ever() {
    let lab = Lab::new();
    lab.create("a.md", &note("Alpha", "First", "Old.\n"))
        .unwrap();
    let book = Notebook::new(lab.base()).patience(Duration::from_millis(5));
    let (notes, tidy) = (book.notes(OWNER), book.tidy(OWNER));
    let run = tidy.begin().unwrap().unwrap();
    let before = notes.overview().unwrap();
    let held = std::fs::File::open(lab.base().join(".lock")).unwrap();
    held.lock().unwrap();
    let busy = |what: &str, refusal: Option<Refusal>| {
        let refusal = refusal.unwrap_or_else(|| panic!("{what} didn't wait"));
        assert!(
            refusal.text.contains("Another program is at the notes"),
            "{what}"
        );
    };
    let (me, now, text) = (thread(), start(), note("Beta", "Second", ""));
    busy("overview", notes.overview().err());
    busy("note", notes.note("a.md").err());
    busy("versions", notes.versions("a.md").err());
    busy("create", notes.create("b.md", &text, &me, &[], now).err());
    busy(
        "replace",
        notes.replace("a.md", "Old.", "New.", &me, &[], now).err(),
    );
    busy("delete", notes.delete("a.md", &me, now).err());
    busy("write", notes.write("b.md", &text, None, now).err());
    busy("restore", notes.restore("a.md", "x", now).err());
    busy("free_name", notes.free_name("x").err());
    busy("tally", tidy.tally().err());
    busy("update_tally", tidy.update_tally(|_| {}).err());
    busy("begin", tidy.begin().err());
    busy("snapshots", tidy.snapshots().err());
    busy("put_back", tidy.put_back("x", now).err());
    busy("undo", tidy.undo(now).err());
    busy("forget", tidy.forget(true).err());
    busy("the copy", run.notes().overview().err());
    busy("finish", run.finish(now).err());
    held.unlock().unwrap();
    assert_eq!(notes.overview().unwrap(), before);
}

/// Somebody clears up while a program is at the notes: the next two would each hold a lock of their own.
#[cfg(unix)]
#[test]
fn a_lock_that_was_removed_locks_nothing() {
    use crate::file;
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("lock");
    let old = std::fs::File::create(&path).unwrap();
    old.lock().unwrap();
    std::thread::scope(|scope| {
        let waits = scope.spawn(|| {
            file::lock(&path, Duration::from_secs(600))
                .unwrap()
                .unwrap()
        });
        std::fs::remove_file(&path).unwrap();
        old.unlock().unwrap();
        let _held = waits.join().unwrap();
        assert!(file::lock(&path, Duration::ZERO).unwrap().is_none());
    });
}
