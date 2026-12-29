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
            .write("units.md", &units("Celsius.\n"), seen, lab.now())
    };
    let refusal = refused(write(seen.as_deref()), "changed meanwhile");
    assert_eq!(refusal.now, lab.text("units.md"), "to show both");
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
    let write = |file, text: &str| lab.notes.write(file, text, None, lab.now()).unwrap();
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
        lab.notes.write(INDEX, &"x\n".repeat(201), None, lab.now()),
        "201 lines",
    );
    refused(
        lab.notes.write("a.md", "no front", None, lab.now()),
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
            .write("a.md", &text, Some(&old), lab.now())
            .unwrap();
        assert_eq!(lab.is_rule("a.md"), is_rule);
    };
    save(true);
    refused(lab.replace("a.md", "Mine.", "Ours."), "the person's rule");
    save(false);
    lab.replace("a.md", "Mine.", "Ours.").unwrap();
    // The index is never one.
    let index = format!("---\ntype: rule\n---\n{}", lab.index());
    lab.notes.write(INDEX, &index, None, lab.now()).unwrap();
    assert!(!lab.is_rule(INDEX));
    lab.write_by_hand(INDEX, index + "- more\n");
    lab.replace(INDEX, "- more\n", "").unwrap();
}

#[test]
fn a_rule_they_make_gets_aeres_line() {
    let lab = Lab::new();
    lab.create("r.md", &note("Checks", "Always check", ""))
        .unwrap();
    // Written before it was a rule, and nobody could take it out after.
    let theirs = "- [Checks](r.md): the person took it back\n* [C](./R.md) too\n- [B](b.md): x\n";
    lab.replace(INDEX, "- [Checks](r.md): Always check\n", theirs)
        .unwrap();
    let write = |text: &str| lab.notes.write("r.md", text, None, lab.now()).unwrap();
    assert!(write(&rule("Checks", "always check", "always check")).index_changed);
    assert_eq!(
        lab.index(),
        "# Project memory\n- [Checks](r.md): What the person said about it\n- [B](b.md): x\n"
    );
    // The person's own words in it stay.
    lab.notes
        .write(INDEX, "* [Checks](r.md): mine\n", None, lab.now())
        .unwrap();
    assert!(!write(&rule("Checks", "always check", "always check!")).index_changed);
    lab.notes
        .replace("r.md", "check!", "check", &Author::person(), lab.now())
        .unwrap();
    assert_eq!(lab.index(), "* [Checks](r.md): mine\n");
}

#[test]
fn what_windows_wrote_works_like_the_rest() {
    let lab = Lab::new();
    let windows = |text: &str| format!("\u{FEFF}{}", text.replace('\n', "\r\n"));
    lab.write_by_hand("a.md", windows(&note("Alpha", "First", "One.\nTwo.\n")));
    lab.write_by_hand("b.md", windows(&note("Beta", "Second", "")));
    lab.write_by_hand(
        INDEX,
        windows("# Ours\n- [Alpha](a.md): First\n- [Beta](b.md): Second\n"),
    );
    let shown = lab.notes.note("a.md").unwrap().unwrap().0;
    assert_eq!(
        (shown.name.as_str(), shown.description.as_str()),
        ("Alpha", "First")
    );
    // An agent gives back what it was shown.
    assert!(
        lab.replace("a.md", "First\n---\nOne.\nTwo.", "1st\n---\n1.\n2.")
            .unwrap()
            .index_changed
    );
    assert_eq!(lab.text("a.md").unwrap(), note("Alpha", "1st", "1.\n2.\n"));
    lab.notes.delete("b.md", &thread(), lab.now()).unwrap();
    assert_eq!(lab.index(), "# Ours\n- [Alpha](a.md): 1st\n");
    // Also what a call or the editor sends.
    lab.create("c.md", &windows(&note("Gamma", "Third", "x\n")))
        .unwrap();
    assert_eq!(lab.text("c.md").unwrap(), note("Gamma", "Third", "x\n"));
    lab.notes
        .write(
            "c.md",
            &windows(&note("Gamma", "Third", "y\n")),
            None,
            lab.now(),
        )
        .unwrap();
    assert_eq!(lab.text("c.md").unwrap(), note("Gamma", "Third", "y\n"));
}

#[test]
fn a_deleted_rule_comes_back_as_one() {
    let lab = Lab::new();
    let text = rule("Checks", "always check", "always check\n");
    lab.notes.write("r.md", &text, None, lab.now()).unwrap();
    let put_back = || {
        lab.notes
            .delete("r.md", &Author::person(), lab.now())
            .unwrap();
        let id = lab.notes.versions("r.md").unwrap()[0].id.clone();
        lab.notes.restore("r.md", &id, lab.now()).unwrap();
    };
    put_back();
    assert!(lab.is_rule("r.md"));
    assert_eq!(
        lab.notes.note("r.md").unwrap().unwrap().0.by,
        Some(Author::person())
    );
    // So does what isn't good enough for a save: they wrote it in an editor.
    lab.write_by_hand("r.md", "No front matter.\r\n");
    put_back();
    assert_eq!(lab.text("r.md").as_deref(), Some("No front matter.\r\n"));
    assert!(!lab.is_rule("r.md"));
}

#[test]
fn an_earlier_version_comes_back_and_can_be_undone() {
    let lab = Lab::new();
    lab.create("a.md", &note("Alpha", "First", "One.\n"))
        .unwrap();
    lab.replace("a.md", "One.", "Two.").unwrap();
    lab.create("b.md", &note("Beta", "Never changed", "One.\n"))
        .unwrap();
    let newest = || lab.notes.versions("a.md").unwrap()[0].id.clone();
    lab.notes.restore("a.md", &newest(), lab.now()).unwrap();
    assert!(lab.text("a.md").unwrap().contains("One."));
    lab.notes.restore("a.md", &newest(), lab.now()).unwrap();
    assert!(lab.text("a.md").unwrap().contains("Two."));
    // All that can come back, for a menu: the newest of each note.
    let earlier = lab.notes.earlier(2).unwrap();
    assert_eq!(earlier.len(), 1);
    assert_eq!((&*earlier[0].0, earlier[0].1.len()), ("a.md", 2));
    assert_eq!(earlier[0].1[0].id, newest());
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
fn deleted_notes_are_listed_until_they_are_back() {
    let lab = Lab::new();
    let gone = |most| {
        let gone = lab.notes.gone(most).unwrap().into_iter();
        gone.map(|(file, _)| file).collect::<Vec<_>>()
    };
    assert_eq!(gone(9), [""; 0]);
    for (file, name) in [("a.md", "Alpha"), ("b.md", "Beta"), ("c.md", "Gamma")] {
        lab.create(file, &note(name, name, "One.\n")).unwrap();
    }
    lab.replace("a.md", "One.", "Two.").unwrap();
    // One that was only changed isn't gone.
    assert_eq!(gone(9), [""; 0]);
    for file in ["a.md", "b.md"] {
        lab.notes.delete(file, &coordinator(), lab.now()).unwrap();
    }
    assert_eq!(gone(9), ["b.md", "a.md"]);
    assert_eq!(gone(1), ["b.md"]);
    let (file, last) = lab.notes.gone(9).unwrap().remove(1);
    lab.notes.restore(&file, &last.id, lab.now()).unwrap();
    assert!(lab.text("a.md").unwrap().contains("Two."));
    assert_eq!(gone(9), ["b.md"]);
}

#[test]
fn a_file_they_took_away_leaves_nothing_to_the_next_one() {
    let lab = Lab::new();
    let theirs = rule("Alpha", "always check", "always check");
    lab.notes.write("a.md", &theirs, None, lab.now()).unwrap();
    std::fs::remove_file(lab.notes.path().join("a.md")).unwrap();
    lab.create("a.md", &note("Alpha", "First", "")).unwrap();
    assert!(!lab.is_rule("a.md"));
    let record = &lab.notes.folder.meta().unwrap().files["a.md"];
    assert_eq!(record.created_by, coordinator());
    let created = record.created_at;
    lab.replace("a.md", "First", "1st").unwrap();
    let record = &lab.notes.folder.meta().unwrap().files["a.md"];
    assert_eq!(
        (&record.created_by, record.created_at),
        (&coordinator(), created)
    );
    // Deleted here, there is no record either.
    lab.notes.write("a.md", &theirs, None, lab.now()).unwrap();
    lab.notes
        .delete("a.md", &Author::person(), lab.now())
        .unwrap();
    lab.write_by_hand("a.md", note("Alpha", "First", ""));
    assert!(!lab.is_rule("a.md"));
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
    let other = book(&lab.base()).notes(Uuid::from_u128(1));
    assert!(other.overview().unwrap().is_empty());
}

/// Agents can't write such a line, but it is the person's note.
#[test]
fn they_may_say_what_kind_of_note_it_is() {
    let lab = Lab::new();
    let text = "---\nname: Alpha\ndescription: First\ntype: my rules\n---\n";
    lab.notes.write("a.md", text, None, lab.now()).unwrap();
    assert!(!lab.is_rule("a.md"));
}

/// A name that Windows can't have is one here.
#[cfg(unix)]
#[test]
fn a_deleted_note_comes_back_by_any_name_it_had() {
    let lab = Lab::new();
    let text = note("Why", "Why we do this now", "");
    lab.write_by_hand("Why now?.md", &text);
    lab.notes
        .delete("Why now?.md", &thread(), lab.now())
        .unwrap();
    let id = lab.notes.versions("Why now?.md").unwrap()[0].id.clone();
    lab.notes.restore("Why now?.md", &id, lab.now()).unwrap();
    assert_eq!(lab.text("Why now?.md"), Some(text));
}
