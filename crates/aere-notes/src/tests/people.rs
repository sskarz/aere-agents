//! What the person does with the notes.

use super::*;
use crate::{Front, body, compose};

#[test]
fn a_note_isnt_written_over_one_they_havent_seen() {
    let lab = Lab::new();
    let units = |body| note("Units", "What to measure in", body);
    lab.create("units.md", &units("Metric.\n")).unwrap();
    let seen = lab.text("units.md");
    lab.replace("units.md", "Metric.", "Kelvin.").unwrap();
    let write = |seen: Option<&str>| {
        lab.notes
            .write("units.md", &units("Celsius.\n"), None, seen, lab.now())
    };
    refused(write(seen.as_deref()), "changed meanwhile");
    assert!(lab.text("units.md").unwrap().contains("Kelvin."));
    write(lab.text("units.md").as_deref()).unwrap();
    // Deleted meanwhile: theirs is kept.
    lab.notes.delete("units.md", &thread(), lab.now()).unwrap();
    write(seen.as_deref()).unwrap();
    write(None).unwrap();
    let (note, text) = lab.notes.note("units.md").unwrap().unwrap();
    assert!(text.contains("Celsius."));
    assert_eq!(note.by, Some(Author::person()));
}

#[test]
fn the_index_follows_what_they_save() {
    let lab = Lab::new();
    lab.create("a.md", &note("Alpha", "First", "")).unwrap();
    let write = |file, text: &str| lab.notes.write(file, text, None, None, lab.now()).unwrap();
    assert!(write("a.md", &note("Omega", "Last", "")).index_changed);
    assert_eq!(lab.index(), "# Project memory\n- [Omega](a.md): Last\n");
    assert!(!write("a.md", &note("Omega", "Last", "More.\n")).index_changed);
    // One that isn't named there gets a line, one with a line in other words keeps it.
    write(INDEX, "# Ours\n- [Omega](a.md): mine");
    assert!(!write("a.md", &note("Alpha", "First", "")).index_changed);
    assert!(write("by hand.md", &note("By hand", "Mine", "")).index_changed);
    assert_eq!(
        lab.index(),
        "# Ours\n- [Omega](a.md): mine\n- [By hand](by hand.md): Mine\n"
    );
    refused(
        lab.notes
            .write(INDEX, &"x\n".repeat(201), None, None, lab.now()),
        "201 lines",
    );
    refused(
        lab.notes.write("a.md", "no front", None, None, lab.now()),
        "front matter",
    );
}

#[test]
fn they_make_a_rule_and_take_it_back() {
    let lab = Lab::new();
    lab.create("a.md", &note("Alpha", "First", "Mine.\n"))
        .unwrap();
    let save = |is_rule: bool| {
        let old = lab.text("a.md").unwrap();
        let front = Front::of(&old).unwrap();
        let text = compose(
            &front.name,
            &front.description,
            is_rule,
            &body(&old),
            Some(&old),
        );
        lab.notes
            .write("a.md", &text, Some(is_rule), Some(&old), lab.now())
            .unwrap();
        assert_eq!(lab.is_rule("a.md"), is_rule);
    };
    save(true);
    refused(lab.replace("a.md", "Mine.", "Ours."), "the person's rule");
    save(false);
    lab.replace("a.md", "Mine.", "Ours.").unwrap();
}

#[test]
fn a_deleted_rule_comes_back_as_one() {
    let lab = Lab::new();
    let text = rule("Checks", "always check", "always check\n");
    lab.notes
        .write("r.md", &text, Some(true), None, lab.now())
        .unwrap();
    lab.notes
        .delete("r.md", &Author::person(), lab.now())
        .unwrap();
    let id = lab.notes.versions("r.md").unwrap()[0].id.clone();
    lab.notes.restore("r.md", &id, lab.now()).unwrap();
    assert!(lab.is_rule("r.md"));
}

#[test]
fn an_earlier_version_comes_back_and_can_be_undone() {
    let lab = Lab::new();
    lab.create("a.md", &note("Alpha", "First", "One.\n"))
        .unwrap();
    lab.replace("a.md", "One.", "Two.").unwrap();
    let newest = || lab.notes.versions("a.md").unwrap()[0].id.clone();
    lab.notes.restore("a.md", &newest(), lab.now()).unwrap();
    assert!(lab.text("a.md").unwrap().contains("One."));
    lab.notes.restore("a.md", &newest(), lab.now()).unwrap();
    assert!(lab.text("a.md").unwrap().contains("Two."));
    // Only a version of that note.
    lab.write_by_hand("stray.md", "x");
    for id in ["../../../stray.md", "stray.md", ""] {
        refused(
            lab.notes.restore("a.md", id, lab.now()),
            "isn't there any more",
        );
    }
}

#[test]
fn a_file_they_took_away_leaves_nothing_to_the_next_one() {
    let lab = Lab::new();
    lab.notes
        .write(
            "a.md",
            &note("Alpha", "First", ""),
            Some(true),
            None,
            lab.now(),
        )
        .unwrap();
    std::fs::remove_file(lab.notes.path().join("a.md")).unwrap();
    lab.create("a.md", &note("Alpha", "First", "")).unwrap();
    assert!(!lab.is_rule("a.md"));
    let record = &lab.notes.folder.meta().unwrap().files["a.md"];
    assert_eq!(record.created_by, coordinator());
}

#[test]
fn nothing_saved_yet_is_empty() {
    let lab = Lab::new();
    assert!(lab.notes.overview().unwrap().is_empty());
    assert!(!lab.notes.path().exists(), "looking makes nothing");
    lab.create("a.md", &note("Alpha", "First", "")).unwrap();
    lab.create("b.md", &note("Beta", "Second", "")).unwrap();
    let overview = lab.notes.overview().unwrap();
    assert!(!overview.is_empty());
    assert_eq!(overview.index_lines, 3);
    let files: Vec<_> = overview
        .notes
        .iter()
        .map(|note| note.file.as_str())
        .collect();
    assert_eq!(files, ["b.md", "a.md"], "newest change first");
    // Another project's are its own.
    let other = book(lab.folder.path()).notes(Uuid::from_u128(1));
    assert!(other.overview().unwrap().is_empty());
}
