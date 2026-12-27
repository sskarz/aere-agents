//! The crate as a program uses it, with every write really brought to the disk (the other tests only note that).

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use aere_notes::{Author, Finish, Notebook};
use uuid::Uuid;

fn at(minute: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_797_000_000 + 60 * minute)
}

#[test]
fn a_note_is_made_changed_tidied_and_put_back() {
    let folder = tempfile::tempdir().unwrap();
    let book = Notebook::new(folder.path().join("a folder/Project Memory"));
    let project = Uuid::from_u128(7);
    let (notes, tidy) = (book.notes(project), book.tidy(project));
    let (agent, tidier) = (Author::agent("t1", "Codex"), Author::tidy("Codex"));
    let text = "---\nname: Units\ndescription: What to measure in\n---\nMetric.\n";
    notes.create("units.md", text, &agent, &[], at(1)).unwrap();
    notes
        .replace("units.md", "Metric.", "Kelvin.", &agent, &[], at(2))
        .unwrap();

    let run = tidy.begin().unwrap().unwrap();
    run.notes().delete("units.md", &tidier, at(3)).unwrap();
    assert!(matches!(run.finish(at(4)).unwrap(), Finish::Done(_)));
    assert_eq!(notes.note("units.md").unwrap(), None);
    tidy.undo(at(5)).unwrap();
    let (note, now) = notes.note("units.md").unwrap().unwrap();
    assert_eq!(
        (now, note.by),
        (text.replace("Metric", "Kelvin"), Some(agent))
    );

    tidy.forget(true).unwrap();
    assert!(notes.overview().unwrap().is_empty());
}
