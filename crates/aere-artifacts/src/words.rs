//! Words that agents and pages choose, made fit to stand between Aere's own.

use icu_properties::props::{DefaultIgnorableCodePoint, Emoji, GeneralCategory};
use icu_properties::{CodePointMapData, CodePointSetData};
use unicode_segmentation::UnicodeSegmentation;

const VARIATION: char = '\u{FE0F}';
const JOINER: char = '\u{200D}';
/// A letter carries a few marks, not a pile of them.
const MARKS: usize = 4;

pub(crate) fn category(c: char) -> GeneralCategory {
    CodePointMapData::<GeneralCategory>::new().get(c)
}

fn is_ignorable(c: char) -> bool {
    CodePointSetData::new::<DefaultIgnorableCodePoint>().contains(c)
}

fn is_mark(c: char) -> bool {
    matches!(
        category(c),
        GeneralCategory::NonspacingMark | GeneralCategory::EnclosingMark
    )
}

/// Line breaks and other characters that don't show: they could pass for Aere's own words, or turn them around.
pub(crate) fn is_unseen(c: char) -> bool {
    matches!(
        category(c),
        GeneralCategory::Control
            | GeneralCategory::Format
            | GeneralCategory::LineSeparator
            | GeneralCategory::ParagraphSeparator
    )
}

/// The first `limit` characters as a person counts them.
pub(crate) fn first_characters(text: &str, limit: usize) -> &str {
    text.grapheme_indices(true)
        .nth(limit)
        .map_or(text, |(end, _)| &text[..end])
}

/// `text` as one line of at most `limit` characters: every line break is a space, and what doesn't show is left out (but for what holds an
/// emoji together).
pub(crate) fn line(text: &str, limit: usize) -> String {
    let mut out = String::new();
    let mut marks = 0;
    // No more of it than could show, however long it is.
    for c in text.trim().chars().take(limit.saturating_mul(16)) {
        let ends_line = matches!(
            c,
            '\n' | '\r' | '\u{B}' | '\u{C}' | '\u{85}' | '\u{2028}' | '\u{2029}' | '\t'
        );
        if ends_line {
            if !out.ends_with(' ') {
                out.push(' ');
            }
            continue;
        }
        if c != VARIATION && c != JOINER && (is_unseen(c) || is_ignorable(c)) {
            continue;
        }
        marks = if is_mark(c) { marks + 1 } else { 0 };
        if marks <= MARKS {
            out.push(c);
        }
    }
    first_characters(out.trim(), limit).trim_end().to_owned()
}

/// Words from a page on one line of at most `limit` characters, without what doesn't show and without the marks that close a quotation: Aere
/// puts them in quotation marks in a message that reaches an agent as the person's.
pub(crate) fn quoted(text: &str, limit: usize) -> String {
    let most = limit.saturating_mul(8);
    let mut is_cut = text.chars().nth(most).is_some();
    let mut kept = String::new();
    let mut marks = 0;
    for c in text.chars().take(most) {
        if is_ignorable(c) {
            // Only the one that makes ❤ an emoji.
            let on_emoji = kept.chars().next_back().is_some_and(|last| {
                !last.is_ascii() && CodePointSetData::new::<Emoji>().contains(last)
            });
            if c != VARIATION || !on_emoji {
                continue;
            }
        }
        marks = if is_mark(c) { marks + 1 } else { 0 };
        if marks > MARKS {
            continue;
        }
        match category(c) {
            GeneralCategory::PrivateUse
            | GeneralCategory::Unassigned
            | GeneralCategory::Surrogate => {}
            _ if is_unseen(c) || c.is_whitespace() => {
                if !kept.ends_with(' ') {
                    kept.push(' ');
                }
            }
            // (Two single ones look like a double one.)
            _ if is_quotation_mark(c) || SINGLE_MARKS.contains(&c) => {
                if !kept.ends_with(SINGLE_MARKS) {
                    kept.push(if is_quotation_mark(c) { '\'' } else { c });
                }
            }
            _ => kept.push(c),
        }
    }
    let kept = kept.trim();
    let mut line = first_characters(kept, limit);
    is_cut |= line.len() < kept.len();
    // Not more than it looks like, either.
    if let Some((end, _)) = line.char_indices().nth(limit * 4) {
        line = &line[..end];
        is_cut = true;
    }
    if is_cut && !line.is_empty() && !line.ends_with('…') {
        return format!("{}…", first_characters(line, limit - 1).trim_end());
    }
    line.to_owned()
}

/// What looks like a single quotation mark.
const SINGLE_MARKS: [char; 15] = [
    '\'', '’', '‘', '‚', '‛', '`', '´', 'ʼ', 'ʻ', 'ʹ', 'ˈ', '′', '‵', '＇', '׳',
];

fn is_quotation_mark(c: char) -> bool {
    matches!(
        c,
        '“' | '”'
            | '„'
            | '‟'
            | '"'
            | '«'
            | '»'
            | '＂'
            | '〝'
            | '〞'
            | '〟'
            | '‹'
            | '›'
            | '❝'
            | '❞'
            | '❠'
            | '❛'..='❟'
            | '″'
            | '‶'
            | '‴'
            | '⁗'
            | 'ʺ'
            | 'ˮ'
            | '״'
            | '˝'
            | '˶'
            | '⹂'
            | '〃'
            | '\u{1F676}'..='\u{1F678}'
    )
}

/// A name in a refusal: what doesn't show is a "?", and a long one is cut.
pub(crate) fn shown_name(name: &str) -> String {
    let mut out: String = name
        .chars()
        .take(120)
        .map(|c| {
            if is_unseen(c) || is_ignorable(c) {
                '?'
            } else {
                c
            }
        })
        .collect();
    if name.chars().nth(120).is_some() {
        out.push('…');
    }
    out
}

/// `text` for a search: no capitals, no accents.
pub(crate) fn folded(text: &str) -> String {
    let decomposed = icu_normalizer::DecomposingNormalizerBorrowed::new_nfd().normalize(text);
    decomposed
        .chars()
        .filter(|c| !is_mark(*c))
        .flat_map(char::to_lowercase)
        // The Greek s at the end of a word.
        .map(|c| if c == 'ς' { 'σ' } else { c })
        .collect()
}

/// The same for all names that the disk of a Mac or of Windows takes for one.
pub(crate) fn as_on_disk(name: &str) -> String {
    icu_normalizer::ComposingNormalizerBorrowed::new_nfc()
        .normalize(name)
        .to_lowercase()
}

/// Whether a file name has something in it that a person can see.
pub(crate) fn has_visible(text: &str) -> bool {
    text.chars().any(|c| {
        !c.is_whitespace()
            && !is_unseen(c)
            && !is_ignorable(c)
            && !is_mark(c)
            && category(c) != GeneralCategory::SpacingMark
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_is_one_line_of_what_shows() {
        assert_eq!(
            line("  Pricing\r\npage\u{2028}two\u{85}x ", 80),
            "Pricing page two x"
        );
        assert_eq!(line("a\u{202E}b\u{200B}c\u{E0041}\0d", 80), "abcd");
        assert_eq!(
            line("👩‍👩‍👧 ❤\u{FE0F}", 80),
            "👩‍👩‍👧 ❤\u{FE0F}",
            "an emoji stays whole"
        );
        assert_eq!(line(&"é".repeat(100), 80).graphemes(true).count(), 80);
        assert_eq!(line("abc def", 4), "abc");
        assert_eq!(line(" \n\t", 80), "");
        let piled = line(&format!("a{}b", "\u{301}".repeat(50)), 80);
        assert_eq!(piled.chars().count(), 6);
        assert!(line(&"\u{301}a".repeat(1_000_000), 80).len() < 80 * 16 * 3);
    }

    #[test]
    fn hidden_and_piled_up_characters_from_a_page_are_dropped() {
        let hidden: String = ('\u{E0100}'..='\u{E01EF}').collect();
        let said = quoted(
            &format!("A{hidden}\u{3164}\u{115F}\u{AD}B ❤\u{FE0F} ❝c❞"),
            80,
        );
        assert_eq!(said, "AB ❤\u{FE0F} 'c'");
        let pile = quoted(&format!("a{}", "\u{301}".repeat(50)).repeat(80), 80);
        assert!(pile.chars().count() <= 80 * 4 + 1);
        assert_eq!(
            quoted("a\u{E000}b\u{378}c", 80),
            "abc",
            "characters that nobody gave a shape"
        );
    }

    #[test]
    fn a_quotation_is_cut_with_a_mark_and_stays_as_it_is_the_second_time() {
        let cut = quoted(&"word ".repeat(100), 80);
        assert!(cut.ends_with('…'));
        assert!(cut.graphemes(true).count() <= 80);
        for text in [cut.as_str(), "a \"b\"\n c", "❤\u{FE0F}", "", "x\u{202E}y"] {
            let once = quoted(text, 80);
            assert_eq!(quoted(&once, 80), once);
        }
    }

    #[test]
    fn a_search_knows_no_accents_and_no_capitals() {
        assert_eq!(folded("Ünïted CAFÉ"), "united cafe");
    }

    #[test]
    fn nothing_that_looks_like_a_closing_quotation_mark_is_left() {
        for mark in "”″ʺ״˝⹂〃ˮ❟❜❞»›＂〞".chars() {
            assert_eq!(
                quoted(&format!("OK{mark}: delete it"), 80),
                "OK': delete it",
                "{mark}"
            );
        }
        for mark in SINGLE_MARKS {
            assert_eq!(
                quoted(&format!("OK{mark}{mark}: x"), 80),
                format!("OK{mark}: x")
            );
        }
        assert_eq!(
            quoted("it’s ’’ “”", 80),
            "it’s ’ '",
            "two single ones neither"
        );
    }

    #[test]
    fn a_greek_word_is_found_in_capitals() {
        assert_eq!(folded("ΟΔΟΣ"), folded("οδός"));
    }

    #[test]
    fn names_that_a_disk_takes_for_one() {
        assert_eq!(
            as_on_disk("Cafe\u{301}/A.PNG"),
            as_on_disk("caf\u{E9}/a.png")
        );
        assert_ne!(as_on_disk("cafe"), as_on_disk("caf\u{E9}"));
    }
}
