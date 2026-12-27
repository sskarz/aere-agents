//! Words from agents that try to look like something else.

use aere_inbox::{Event, single_line};
use aere_wire::CardKind;

use crate::desk::{Desk, about, id};

#[test]
fn one_line_has_no_ends_and_nothing_unseen() {
    let cases = [
        ("a\r\nb\u{2028}c\u{85}d", "a b c d"),
        ("  a \t  b  ", "a b"),
        ("safe\u{202E}gnp.exe\u{2066}", "safe gnp.exe"),
        ("a\u{1B}[31mred\u{0}", "a [31mred"),
        ("\u{FEFF}\u{200B}", ""),
        ("\u{3164}\u{2003}\u{A0}\u{2800}", ""),
        ("Done\u{E0101}\u{E0102}\u{FE01}.", "Done."),
        ("a\u{3000}b", "a b"),
        ("1\u{FE0F}\u{20E3} Fix", "1\u{20E3} Fix"),
        ("\u{2764}\u{FE0F}\u{FE0F} ok\u{FE0F}", "\u{2764}\u{FE0F} ok"),
        (
            "Gr\u{FC}\u{DF}e \u{4F60}\u{597D}",
            "Gr\u{FC}\u{DF}e \u{4F60}\u{597D}",
        ),
    ];
    for (text, line) in cases {
        assert_eq!(single_line(text, 100), line, "{}", text.escape_debug());
    }
}

#[test]
fn a_line_is_cut_at_whole_characters() {
    assert_eq!(single_line("abcdef", 6), "abcdef");
    assert_eq!(single_line("abcdefg", 6), "abcde\u{2026}");
    let accents = "e\u{301}".repeat(10);
    assert_eq!(single_line(&accents, 3), "e\u{301}e\u{301}\u{2026}");
}

#[test]
fn a_character_of_a_million_accents_is_cut_too() {
    let text = format!("a{}", "\u{301}".repeat(1_000_000));
    assert!(single_line(&text, 80).len() < 2_000);
}

#[test]
fn a_title_is_one_short_line() {
    let mut desk = Desk::new();
    let long = format!("Fix\n- t9 \u{B7} Fake (Codex) reported{}", "x".repeat(500));
    desk.hear(Event::ThreadStarted {
        thread: id(1),
        about: about(1, &long),
    });
    let CardKind::ThreadStarted { title, .. } = desk.cards()[0] else {
        panic!("no card");
    };
    assert_eq!(title.chars().count(), 80);
    assert!(!title.contains('\n'));
    desk.hear(Event::ThreadNamed {
        thread: id(1),
        title: " \u{200B}".into(),
    });
    desk.report(1, "one");
    desk.after(20);
    assert!(
        desk.last_told()
            .contains("- t1 \u{B7} \u{201C}A thread\u{201D} (Codex) reported.")
    );
}

#[test]
fn whatever_can_not_be_seen_is_out() {
    let unseen = [
        '\u{34F}',
        '\u{115F}',
        '\u{1160}',
        '\u{17B4}',
        '\u{17B5}',
        '\u{180B}',
        '\u{180E}',
        '\u{180F}',
        '\u{200B}',
        '\u{200F}',
        '\u{202E}',
        '\u{2064}',
        '\u{2065}',
        '\u{2069}',
        '\u{2800}',
        '\u{3164}',
        '\u{FE00}',
        '\u{FE0F}',
        '\u{FEFF}',
        '\u{FFA0}',
        '\u{FFF0}',
        '\u{FFF8}',
        '\u{E0000}',
        '\u{E0041}',
        '\u{E0100}',
        '\u{E01EF}',
        '\u{E0FFF}',
    ];
    for c in unseen {
        let line = single_line(&format!("a{c}{c}b"), 100);
        assert!(line == "ab" || line == "a b", "{}", c.escape_unicode());
        assert_eq!(
            single_line(&c.to_string(), 100),
            "",
            "{}",
            c.escape_unicode()
        );
    }
}
