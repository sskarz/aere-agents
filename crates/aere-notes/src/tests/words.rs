//! How a note is read and written.

use crate::{
    Front, body, compose, start_line,
    text::{is_line_of, line_count, one_line},
};

#[test]
fn front_matter() {
    let front = Front::of(
        "---\r\nName : \"Release: flow\"\r\ndescription: 'How'\r\nname: later\r\ntype:\r\nsource: x\r\n --- \r\nText",
    )
    .unwrap();
    assert_eq!(
        (front.name.as_str(), front.description.as_str()),
        ("Release: flow", "How")
    );
    assert_eq!((front.kind, front.source.as_deref()), (None, Some("x")));
    for bad in [
        "",
        "Text",
        "---",
        "---\n",
        "---\nname: A\n---\n",
        "---\nname: A\ndescription:\n---\n",
        "---\nname: A\ndescription: B\n",
        "\n---\nname: A\ndescription: B\n---\n",
    ] {
        assert_eq!(Front::of(bad), None, "{bad:?}");
    }
    assert!(Front::of("---\nname: A\ndescription: B\n---").is_some());
}

#[test]
fn the_text_after_it() {
    assert_eq!(
        body("---\nname: A\n---\nOne\r\n---\nTwo\n"),
        "One\n---\nTwo\n"
    );
    assert_eq!(body("---\nname: A\n---"), "");
    assert_eq!(body("No front\r\n"), "No front\n");
    assert_eq!(body("---\nnever closed"), "---\nnever closed");
}

#[test]
fn a_note_put_together_keeps_what_the_editor_doesnt_show() {
    let old =
        "---\nname: A\ndescription: B\ntype: rule\nsource: as they said\n\nseen: 2\n---\nOld\n";
    assert_eq!(
        compose(" New\nname ", "Line", true, "Text", Some(old)),
        "---\nname: New name\ndescription: Line\ntype: rule\nsource: as they said\nseen: 2\n---\nText\n"
    );
    assert_eq!(
        compose("A", "B", false, "", None),
        "---\nname: A\ndescription: B\n---\n"
    );
}

#[test]
fn a_notes_first_words_without_marks() {
    for (text, line) in [
        ("# Metric units\nNever inches.", "Metric units"),
        ("- > Metric", "Metric"),
        ("---\n\n**Metric.**", "Metric."),
        ("Write examples in C#", "Write examples in C#"),
        ("-18 °C for the freezer", "-18 °C for the freezer"),
        ("****", "****"),
        ("", ""),
    ] {
        assert_eq!(start_line(text), line, "{text:?}");
    }
}

#[test]
fn one_line_holds_no_more_than_it_may() {
    assert_eq!(one_line("a\u{202E}\u{2028} b\n\tc", 10), "a b c");
    assert_eq!(one_line("abcdef", 6), "abcdef");
    assert_eq!(one_line("abcdefg", 6), "abcde…");
    // One "character" with a million marks on it.
    let tall = format!("e{}", "\u{301}".repeat(1_000_000));
    assert!(one_line(&tall, 60).len() < 5_000);
}

#[test]
fn lines_of_the_index() {
    for (text, count) in [
        ("", 0),
        ("\n", 0),
        ("a", 1),
        ("a\n", 1),
        ("a\n\n", 2),
        ("a\nb", 2),
    ] {
        assert_eq!(line_count(text), count, "{text:?}");
    }
    assert!(is_line_of("- [A](a.md): goes with [b](b.md)", "a.md"));
    for other in [
        "- [A](a.md): goes with [b](b.md)",
        "- [B](b.mdx)",
        "[B](b.md)",
        "- [B]",
    ] {
        assert!(!is_line_of(other, "b.md"), "{other:?}");
    }
}
