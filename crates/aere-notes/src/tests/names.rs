//! No name leads out of the folder, and nothing but a plain file is opened.

use super::*;
use crate::{MAX_FILE_BYTES, MAX_FILES, is_note_name};

const BAD: [&str; 29] = [
    "",
    ".md",
    "..md",
    "../a.md",
    "a/b.md",
    "a\\b.md",
    "/etc/passwd.md",
    "C:a.md",
    "C:\\a.md",
    "a.md:stream.md",
    "a:b.md",
    ".hidden.md",
    "-a.md",
    "a b.md",
    "a.b.md",
    "a.txt",
    "a",
    "a.md ",
    "a.md.",
    "a\0.md",
    "a\n.md",
    "é.md",
    "con.md",
    "NUL.md",
    "Aux.MD",
    "com1.md",
    "LPT9.md",
    "日本.md",
    "a\u{202E}.md",
];

#[test]
fn an_agents_name_is_one_plain_file() {
    let lab = Lab::new();
    for bad in BAD {
        assert!(!is_note_name(bad), "{bad:?}");
        refused(
            lab.create(bad, &note("Alpha", "First", "Text.\n")),
            "A note's file name is",
        );
        refused(lab.replace(bad, "a", "b"), "There's no /memories/");
        refused(
            lab.notes.delete(bad, &coordinator(), lab.now()),
            "There's no /memories/",
        );
        assert_eq!(lab.notes.note(bad).unwrap(), None, "{bad:?}");
        assert_eq!(lab.notes.versions(bad).unwrap(), [], "{bad:?}");
    }
    let longest = format!("{}.md", "a".repeat(61));
    assert!(is_note_name(&longest));
    assert!(!is_note_name(&format!("a{longest}")));
    for good in [
        "a.md",
        "release-flow.md",
        "R_2.MD",
        "com10.md",
        "console.md",
    ] {
        assert!(is_note_name(good), "{good:?}");
    }
    // Nothing was made, in the folder or beside it.
    assert!(!lab.notes.path().exists());
    let beside: Vec<_> = std::fs::read_dir(lab.folder.path()).unwrap().collect();
    assert_eq!(beside.len(), 1, "only the lock: {beside:?}");
}

#[test]
fn the_person_cant_write_out_of_the_folder_either() {
    let lab = Lab::new();
    let text = note("Alpha", "First", "Text.\n");
    for bad in [
        "../a.md", "a/b.md", "a\\b.md", "C:a.md", ".a.md", "a.txt", "a\0.md", "",
    ] {
        refused(
            lab.notes.write(bad, &text, None, None, lab.now()),
            "can't have that file name",
        );
        refused(lab.notes.restore(bad, "x", lab.now()), "isn't there");
    }
}

#[test]
fn names_that_differ_only_in_case_are_one_note() {
    let lab = Lab::new();
    lab.create(
        "Release-Flow.md",
        &note("Release flow", "How it ships", "Weekly.\n"),
    )
    .unwrap();
    refused(
        lab.create("release-flow.md", &note("Other", "Something else", "")),
        "/memories/Release-Flow.md already exists",
    );
    lab.replace("RELEASE-FLOW.md", "Weekly.", "Daily.").unwrap();
    assert!(lab.text("release-flow.md").unwrap().contains("Daily."));
    assert_eq!(lab.notes.overview().unwrap().notes.len(), 1);
    // The index too, however it is written.
    assert_eq!(lab.text("memory.md"), Some(lab.index()));
    refused(lab.create("memory.md", "# Mine\n"), "already exists");
}

#[test]
fn an_exact_name_comes_before_one_in_another_case() {
    let lab = Lab::new();
    lab.write_by_hand("A.md", "big");
    lab.write_by_hand("a.md", "small");
    // One file on a system that doesn't tell them apart.
    let files = std::fs::read_dir(lab.notes.path()).unwrap().count();
    assert_eq!(lab.text("a.md").unwrap(), "small");
    assert_eq!(
        lab.text("A.md").unwrap(),
        if files == 2 { "big" } else { "small" }
    );
}

#[test]
fn a_folder_with_a_notes_name_is_left_alone() {
    let lab = Lab::new();
    lab.create("a.md", &note("Alpha", "First", "")).unwrap();
    std::fs::create_dir(lab.notes.path().join("plans.md")).unwrap();
    assert_eq!(lab.notes.note("plans.md").unwrap(), None);
    refused(
        lab.create("Plans.md", &note("Plans", "What comes next", "")),
        "something else in the folder has that name",
    );
    assert_eq!(lab.notes.overview().unwrap().notes.len(), 1);
}

#[cfg(unix)]
#[test]
fn a_link_is_never_followed() {
    use std::os::unix::fs::symlink;
    let lab = Lab::new();
    lab.create("a.md", &note("Alpha", "First", "")).unwrap();
    let outside = lab.folder.path().join("outside.md");
    let theirs = note("Outside", "Not in the folder", "Private.\n");
    std::fs::write(&outside, &theirs).unwrap();
    symlink(&outside, lab.notes.path().join("link.md")).unwrap();
    symlink("/nowhere", lab.notes.path().join("dangling.md")).unwrap();

    assert_eq!(lab.notes.note("link.md").unwrap(), None);
    assert_eq!(lab.notes.overview().unwrap().notes.len(), 1);
    refused(lab.replace("link.md", "Private.", "Mine."), "There's no");
    for name in ["link.md", "dangling.md"] {
        refused(
            lab.create(name, &note("Link", "Something new here", "")),
            "something else in the folder has that name",
        );
        refused(
            lab.notes
                .write(name, &note("Link", "New", ""), None, None, lab.now()),
            "something else in the folder has that name",
        );
    }
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), theirs);

    // Swapped in after the folder was listed: opening it is refused too.
    assert!(crate::file::read(&lab.notes.path().join("link.md"), 100).is_err());
}

#[cfg(unix)]
#[test]
fn folders_that_are_links_arent_used() {
    use std::os::unix::fs::symlink;
    let elsewhere = tempfile::tempdir().unwrap();
    // The folder of notes itself.
    let lab = Lab::new();
    lab.notes.overview().unwrap();
    symlink(elsewhere.path(), lab.notes.path()).unwrap();
    refused(
        lab.create("a.md", &note("Alpha", "First", "")),
        "isn't a folder",
    );
    refused(lab.notes.overview(), "isn't a folder");
    // Aere's own folders in it.
    for link in [".aere", ".aere/history", ".aere/history/a.md"] {
        let lab = Lab::new();
        lab.write_by_hand("a.md", note("Alpha", "First", "Old.\n"));
        let link = lab.notes.path().join(link);
        std::fs::create_dir_all(link.parent().unwrap()).unwrap();
        symlink(elsewhere.path(), link).unwrap();
        refused(lab.replace("a.md", "Old.", "New."), "isn't a folder");
        assert!(lab.notes.path().join("a.md").exists());
    }
    // The tidy's.
    let lab = Lab::new();
    lab.create("a.md", &note("Alpha", "First", "")).unwrap();
    symlink(elsewhere.path(), lab.folder.path().join(".tidy")).unwrap();
    let tidy = book(lab.folder.path()).tidy(OWNER);
    assert!(tidy.begin().is_err());
    assert!(tidy.update_tally(|_| {}).is_err());
    assert_eq!(std::fs::read_dir(elsewhere.path()).unwrap().count(), 0);
}

#[cfg(unix)]
#[test]
fn a_pipe_doesnt_hold_anything_up() {
    let lab = Lab::new();
    lab.create("a.md", &note("Alpha", "First", "")).unwrap();
    let pipe = lab.notes.path().join("pipe.md");
    let made = std::process::Command::new("mkfifo").arg(&pipe).status();
    assert!(made.unwrap().success());
    assert_eq!(lab.notes.overview().unwrap().notes.len(), 1);
    // Swapped in after the folder was listed.
    assert!(crate::file::read(&pipe, 100).is_err());
}

#[cfg(unix)]
#[test]
fn only_the_persons_account_can_read_them() {
    use std::os::unix::fs::PermissionsExt;
    let lab = Lab::new();
    lab.create("a.md", &note("Alpha", "First", "Old.\n"))
        .unwrap();
    lab.replace("a.md", "Old.", "New.").unwrap();
    let tidy = book(lab.folder.path()).tidy(OWNER);
    let run = tidy.begin().unwrap().unwrap();
    let mut seen = 0;
    let mut folders = vec![lab.notes.path().to_owned(), lab.folder.path().join(".tidy")];
    while let Some(folder) = folders.pop() {
        let mode = |path: &std::path::Path| path.metadata().unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&folder), 0o700, "{}", folder.display());
        for entry in std::fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else {
                assert_eq!(mode(&path), 0o600, "{}", path.display());
                seen += 1;
            }
        }
    }
    assert!(seen >= 8, "{seen}");
    drop(run);
}

#[test]
fn what_cant_be_read_is_listed_and_left_alone() {
    let lab = Lab::new();
    lab.create("a.md", &note("Alpha", "First", "")).unwrap();
    let long = "x".repeat(MAX_FILE_BYTES + 1);
    lab.write_by_hand("long.md", &long);
    lab.write_by_hand("fits.md", &long[1..]);
    lab.write_by_hand("binary.md", [0xff, 0xfe, 0x00, 0x41]);
    let notes = lab.notes.overview().unwrap().notes;
    let of = |file| notes.iter().find(|note| note.file == file).unwrap();
    assert_eq!(of("long.md").bytes, long.len() as u64);
    assert_eq!(of("long.md").name, "long");
    assert_eq!(of("binary.md").by, None);
    refused(lab.notes.note("long.md"), "too long to read here");
    assert!(lab.text("fits.md").is_some());
    refused(lab.replace("binary.md", "A", "B"), "isn't plain text");
    refused(
        lab.notes.delete("long.md", &coordinator(), lab.now()),
        "too long",
    );
    // A new note goes on beside them.
    lab.create("b.md", &note("Beta", "Second", "")).unwrap();
    // An index like that isn't taken for an empty one.
    lab.write_by_hand(INDEX, &long);
    let overview = lab.notes.overview().unwrap();
    assert_eq!(
        (overview.index, overview.index_bytes),
        (None, long.len() as u64)
    );
    refused(
        lab.create("c.md", &note("Gamma", "Third", "")),
        "MEMORY.md is too long",
    );
    lab.notes
        .write("d.md", &note("Delta", "Fourth", ""), None, None, lab.now())
        .unwrap();
}

#[test]
fn a_folder_with_too_many_files_is_refused_not_read() {
    let lab = Lab::new();
    for number in 0..MAX_FILES {
        lab.write_by_hand(&format!("n{number}.md"), "");
    }
    lab.notes.overview().unwrap();
    refused(
        lab.notes.write(
            "new.md",
            &note("New", "One more", ""),
            None,
            None,
            lab.now(),
        ),
        "the folder is full",
    );
    lab.write_by_hand("one-more.md", "");
    refused(lab.notes.overview(), "more than 500 Markdown files");
}

#[test]
fn a_new_notes_file_name_is_free() {
    let lab = Lab::new();
    let free = |name| lab.notes.free_name(name).unwrap();
    assert_eq!(free("Release flow!"), "release-flow.md");
    lab.create("release-flow.md", &note("Release flow", "How it ships", ""))
        .unwrap();
    assert_eq!(free("Release  flow"), "release-flow-2.md");
    assert_eq!(free("Memory"), "memory-2.md");
    assert_eq!(free("✨"), "note.md");
    assert_eq!(free("CON"), "con-2.md");
    let long = free(&"word ".repeat(40));
    assert!(is_note_name(&long) && !long.contains("-."), "{long}");
}
