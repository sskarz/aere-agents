//! A folder that today's Aere wrote (`tools/record-notes`).

use std::{collections::BTreeMap, fs, path::Path};

use super::*;
use crate::{Outcome, Version, meta::Meta};

/// The recorded folder, copied to where this test may write.
fn recorded() -> Lab {
    let lab = Lab::new();
    let from = Path::new(env!("CARGO_MANIFEST_DIR")).join("recorded");
    for (file, bytes) in files(&from) {
        let to = lab.folder.path().join(file);
        fs::create_dir_all(to.parent().unwrap()).unwrap();
        fs::write(to, bytes).unwrap();
    }
    lab
}

/// Everything in a folder.
fn files(folder: &Path) -> BTreeMap<std::path::PathBuf, Vec<u8>> {
    let mut files = BTreeMap::new();
    let mut folders = vec![folder.to_owned()];
    while let Some(next) = folders.pop() {
        for entry in fs::read_dir(next).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else {
                files.insert(
                    path.strip_prefix(folder).unwrap().to_owned(),
                    fs::read(path).unwrap(),
                );
            }
        }
    }
    files
}

fn at(millis: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_millis(millis)
}

#[test]
fn it_is_read_as_it_was_meant() {
    let lab = recorded();
    let overview = lab.notes.overview().unwrap();
    assert_eq!((overview.index_lines, overview.index_bytes), (4, 230));
    let of = |file| {
        let mut notes = overview.notes.iter();
        notes.find(|note| note.file == file).unwrap().clone()
    };
    assert_eq!(overview.notes.len(), 4);
    let units = of("Units.md");
    assert_eq!(units.name, "Größen & Maße");
    assert_eq!(units.description, "In Kelvin, never Celsius 🌡️");
    assert_eq!(units.by, Some(Author::tidy("Claude Code")));
    assert_eq!(units.at, Some(at(1_797_000_553_000)));
    assert_eq!(of("release-flow.md").by, Some(thread()));
    assert_eq!(
        (of("review.md").is_rule, of("review.md").by),
        (true, Some(thread()))
    );
    assert_eq!(
        (of("by hand.md").by, of("by hand.md").name.as_str()),
        (None, "by hand")
    );

    let version = |id: &str, millis, by: &str| Version {
        id: id.to_owned(),
        at: at(millis),
        by: by.to_owned(),
    };
    assert_eq!(
        lab.notes.versions("Units.md").unwrap(),
        [version(
            "20261211T144913.750Z~t3.md",
            1_797_000_553_750,
            "t3"
        )]
    );
    // Of a note that is gone.
    assert_eq!(lab.notes.versions("old-plan.md").unwrap().len(), 1);

    let tidy = book(lab.folder.path()).tidy(OWNER);
    let tally = tidy.tally().unwrap();
    assert_eq!(tally.last_tidy_at, Some(at(1_797_000_615_000)));
    assert_eq!(
        tally.last,
        Some(Outcome {
            at: at(1_797_000_615_000),
            added: vec![],
            updated: vec!["Größen & Maße".to_owned()],
            removed: vec![],
            snapshot: Some("2026-12-11T14_50_15.250Z".to_owned()),
            undone: false,
        })
    );
    assert_eq!(tidy.snapshots().unwrap()[0].at, at(1_797_000_615_250));
}

#[test]
fn reading_it_changes_no_byte() {
    let lab = recorded();
    let before = files(lab.folder.path());
    lab.notes.overview().unwrap();
    lab.text("Units.md").unwrap();
    lab.notes.versions("Units.md").unwrap();
    let tidy = book(lab.folder.path()).tidy(OWNER);
    tidy.tally().unwrap();
    tidy.snapshots().unwrap();
    let mut after = files(lab.folder.path());
    assert_eq!(after.remove(Path::new(".lock")), Some(vec![]));
    assert_eq!(before, after);
}

#[test]
fn a_save_and_its_undo_leave_the_notes_as_they_were() {
    let lab = recorded();
    let notes = |lab: &Lab| {
        let mut files = files(lab.notes.path());
        files.retain(|file, _| !file.starts_with(".aere"));
        files
    };
    let meta = |lab: &Lab| Meta::read(&fs::read(lab.notes.path().join(".aere/meta.json")).unwrap());
    let (before, signed) = (notes(&lab), meta(&lab));
    lab.replace("release-flow.md", "name: Release flow", "name: Betas")
        .unwrap();
    assert_ne!(notes(&lab), before);
    lab.replace("release-flow.md", "name: Betas", "name: Release flow")
        .unwrap();
    assert_eq!(notes(&lab), before);
    let now = meta(&lab);
    for file in ["Units.md", "review.md"] {
        assert_eq!(now.files[file], signed.files[file]);
    }
    assert_eq!(now.files["release-flow.md"].created_by, coordinator());
    assert_eq!(
        now.files["release-flow.md"].digest,
        signed.files["release-flow.md"].digest
    );
}

#[test]
fn its_records_are_written_as_today() {
    let value = |bytes: &[u8]| serde_json::from_slice::<serde_json::Value>(bytes).unwrap();
    let lab = recorded();
    let meta = fs::read(lab.notes.path().join(".aere/meta.json")).unwrap();
    let ours = serde_json::to_vec(&Meta::read(&meta)).unwrap();
    assert_eq!(value(&ours), value(&meta));
    let own = OWNER.to_string().to_uppercase();
    let tally = fs::read(lab.folder.path().join(".tidy").join(own).join("tally.json")).unwrap();
    let ours: crate::Tally = serde_json::from_slice(&tally).unwrap();
    assert_eq!(value(&serde_json::to_vec(&ours).unwrap()), value(&tally));
}

#[test]
fn its_tidy_can_be_undone_here() {
    let lab = recorded();
    let tidy = book(lab.folder.path()).tidy(OWNER);
    assert!(lab.text("Units.md").unwrap().contains("since 2026-12-01"));
    tidy.undo(lab.now()).unwrap();
    assert!(!lab.text("Units.md").unwrap().contains("since"));
    let note = lab.notes.note("Units.md").unwrap().unwrap().0;
    assert_eq!(note.by, Some(thread()));
    assert!(lab.is_rule("review.md"));
}
