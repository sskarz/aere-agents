//! Text that agents wrote, made safe to stand in a line, a card or an answer.

use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;
use unicode_properties::{GeneralCategory, UnicodeGeneralCategory};
use unicode_segmentation::UnicodeSegmentation;

/// The first `limit` characters of `text`, as people count them. One character can go on for megabytes (a letter with a
/// million accents), so there is a limit on the bytes too, one that no real text comes to.
pub(crate) fn prefix(text: &str, limit: usize) -> &str {
    if text.len() <= limit {
        return text;
    }
    let most = limit.saturating_mul(12).saturating_add(256);
    let mut characters = text.grapheme_indices(true).enumerate();
    match characters.find(|(count, (start, one))| *count == limit || start + one.len() > most) {
        Some((_, (end, _))) => &text[..end],
        None => text,
    }
}

/// The same, and whether anything was cut off.
pub(crate) fn cut(text: &str, limit: usize) -> (&str, bool) {
    let head = prefix(text, limit);
    (head, head.len() < text.len())
}

/// Whether `text` has at most `limit` characters.
pub(crate) fn fits(text: &str, limit: usize) -> bool {
    !cut(text, limit).1
}

/// The number of characters, or more when they are longer than those of any real text.
pub(crate) fn length(text: &str) -> usize {
    text.graphemes(true).count().max(text.len().div_ceil(12))
}

/// `text` on one line, without characters that don't show, runs of blanks as one, at most `limit` characters.
pub(crate) fn single_line(text: &str, limit: usize) -> String {
    let mut line = String::new();
    // Longer than any line: the rest can't be part of it, and a text may have megabytes.
    let most = limit.saturating_mul(16).saturating_add(1024);
    let mut blank = false;
    let mut seen = Seen::default();
    for one in text.chars() {
        if line.len() > most {
            break;
        }
        if one.is_whitespace() || one.is_control() {
            blank = true;
            seen = Seen::default();
        } else if seen.shows(one) {
            if blank && !line.is_empty() {
                line.push(' ');
            }
            blank = false;
            line.push(one);
        }
    }
    if fits(&line, limit) {
        return line;
    }
    let mut short = prefix(&line, limit.saturating_sub(1)).to_owned();
    short.push('…');
    short
}

/// Whether `text` has characters that a card doesn't show (controls, private ones, Unicode's tag characters, fillers), so
/// that an agent would read what the person can't see. What emoji and scripts like Persian join letters with is fine
/// where it joins something.
pub fn hides_text(text: &str) -> bool {
    hidden(text).is_some()
}

/// The first character that doesn't show.
pub(crate) fn hidden(text: &str) -> Option<char> {
    let mut seen = Seen::default();
    text.chars()
        .find(|one| !matches!(one, '\n' | '\t') && !seen.shows(*one))
}

/// What was shown last, to tell whether a person sees anything of the next character.
#[derive(Default)]
struct Seen {
    last: Option<char>,
    /// Marks on the last letter.
    marks: usize,
}

impl Seen {
    /// Marks on one letter: no script has as many, and hundreds are painted over the lines around it.
    const MARKS: usize = 10;

    fn shows(&mut self, one: char) -> bool {
        let shows = match one {
            '\0'..='\u{7F}' => {
                self.marks = 0;
                !one.is_ascii_control()
            }
            // A run of these can spell out anything, so they need something to join, and an emoji's picture sign a symbol.
            '\u{200C}' | '\u{200D}' => match self.last {
                Some('\u{FE0F}') => one == '\u{200D}',
                Some('\u{200C}' | '\u{200D}' | '\u{FE0E}') | None => false,
                Some(last) => last >= '\u{590}',
            },
            '\u{FE0E}' | '\u{FE0F}' => match self.last {
                Some('\u{200C}' | '\u{200D}' | '\u{FE0E}' | '\u{FE0F}') | None => false,
                Some(last) => {
                    matches!(last, '#' | '*' | '0'..='9' | '©' | '®') || last >= '\u{2000}'
                }
            },
            // Which form of a letter is meant, in Mongolian and in Japanese names.
            '\u{180B}'..='\u{180F}' if matches!(self.last, Some('\u{1820}'..='\u{18AA}')) => true,
            '\u{E0100}'..='\u{E01EF}'
                if matches!(
                    self.last,
                    Some('\u{3400}'..='\u{9FFF}' | '\u{20000}'..='\u{3FFFF}')
                ) =>
            {
                true
            }
            // Letters, marks and signs by their kind, but nothing is drawn for them.
            '\u{034F}'
            | '\u{115F}'
            | '\u{1160}'
            | '\u{17B4}'
            | '\u{17B5}'
            | '\u{180B}'..='\u{180F}'
            | '\u{2800}'
            | '\u{3164}'
            | '\u{FE00}'..='\u{FE0D}'
            | '\u{FFA0}'
            | '\u{13441}'
            | '\u{13442}'
            | '\u{16FE4}'
            | '\u{1D159}'
            | '\u{E0000}'..='\u{E0FFF}' => false,
            // The other way round: Arabic, Syriac and Kaithi signs drawn around numbers.
            '\u{600}'..='\u{605}'
            | '\u{6DD}'
            | '\u{70F}'
            | '\u{890}'
            | '\u{891}'
            | '\u{8E2}'
            | '\u{110BD}'
            | '\u{110CD}' => true,
            _ => match one.general_category() {
                GeneralCategory::Control
                | GeneralCategory::Format
                | GeneralCategory::PrivateUse
                | GeneralCategory::Unassigned
                | GeneralCategory::Surrogate
                | GeneralCategory::LineSeparator
                | GeneralCategory::ParagraphSeparator => false,
                GeneralCategory::NonspacingMark
                | GeneralCategory::EnclosingMark
                | GeneralCategory::SpacingMark => {
                    self.marks += 1;
                    self.marks <= Self::MARKS
                }
                _ => {
                    self.marks = 0;
                    true
                }
            },
        };
        if shows {
            self.last = Some(one);
        }
        shows
    }
}

/// `text` without what doesn't show in it, and every line after the first set in, so that no line in it can pass for one of
/// the answer's own (a forged "The person: …").
pub(crate) fn quoted(text: &str) -> String {
    written(text, "\n    ")
}

/// `text` without what doesn't show in it.
pub(crate) fn shown(text: &str) -> String {
    written(text, "\n")
}

pub(crate) fn written(text: &str, new_line: &str) -> String {
    let mut written = String::with_capacity(text.len());
    let mut seen = Seen::default();
    let mut all = text.chars().peekable();
    while let Some(one) = all.next() {
        match one {
            '\r' if all.peek() == Some(&'\n') => {}
            _ if breaks_line(one) => {
                seen = Seen::default();
                written.push_str(new_line);
            }
            '\t' => written.push(one),
            _ if seen.shows(one) => written.push(one),
            _ => {}
        }
    }
    written
}

/// `text` without the long gaps that would push the rest of it out of a card's sight.
pub(crate) fn closed_up(text: &str) -> String {
    const BLANKS: usize = 20;
    let (mut lines, mut blanks) = (0, 0);
    let keep = |one: &char| match one {
        '\n' => {
            lines += 1;
            if lines <= 2 {
                blanks = 0;
            }
            lines <= 2
        }
        one if one.is_whitespace() => {
            blanks += 1;
            blanks <= BLANKS
        }
        _ => {
            (lines, blanks) = (0, 0);
            true
        }
    };
    text.chars().filter(keep).collect()
}

pub(crate) fn breaks_line(one: char) -> bool {
    matches!(
        one,
        '\n' | '\r' | '\u{0B}' | '\u{0C}' | '\u{85}' | '\u{2028}' | '\u{2029}'
    )
}

/// Lower case and without accents, for finding words.
pub(crate) fn folded(text: &str) -> String {
    text.nfd()
        .filter(|one| !is_combining_mark(*one))
        .flat_map(char::to_lowercase)
        .collect()
}

/// Words to find in a text, all of them, whatever their case and accents.
#[derive(Clone, Eq, PartialEq)]
pub struct Words(Vec<String>);

impl Words {
    pub fn new(query: &str) -> Self {
        Self(
            folded(query)
                .split_whitespace()
                .map(str::to_owned)
                .collect(),
        )
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Each of them is in one of the two texts.
    pub fn are_in(&self, text: &str, or_in: &str) -> bool {
        let (text, other) = (folded(text), folded(or_in));
        let is_there = |word: &String| text.contains(word) || other.contains(word);
        self.0.iter().all(is_there)
    }

    /// The first of them is in `text`.
    pub(crate) fn begin_in(&self, text: &str) -> bool {
        self.0
            .first()
            .is_none_or(|word| folded(text).contains(word))
    }

    /// About 240 characters of `text` on one line, with the first of the words in it.
    pub(crate) fn snippet(&self, text: &str) -> String {
        const LENGTH: usize = 240;
        const BEFORE: usize = LENGTH / 3;
        /// Bytes on each side that are looked at: `text` may have megabytes.
        const NEAR: usize = LENGTH * 16;
        let at = self.first_in(text);
        let from = text.floor_char_boundary(at.saturating_sub(NEAR));
        let to = text.ceil_char_boundary(at + NEAR);
        // Each side by itself: cleaned and cut together, the word could be what is cut off.
        let mut before = single_line(&text[from..at], usize::MAX);
        if text[..at].ends_with(char::is_whitespace) && !before.is_empty() {
            before.push(' ');
        }
        let after = single_line(&text[at..to], usize::MAX);
        let before: Vec<_> = before.graphemes(true).collect();
        let after: Vec<_> = after.graphemes(true).collect();
        let start = LENGTH.saturating_sub(after.len()).max(BEFORE);
        let start = before.len().saturating_sub(start);
        let end = after.len().min(LENGTH - (before.len() - start));
        let whole = end == after.len();
        let (before, after) = (before[start..].concat(), after[..end].concat());
        let head = if from + start == 0 { "" } else { "…" };
        let tail = if to == text.len() && whole { "" } else { "…" };
        format!("{head}{}{after}{tail}", before.trim_start())
    }

    /// Where in `text` the first word begins.
    fn first_in(&self, text: &str) -> usize {
        let word = self.0.first().map_or("", String::as_str);
        let Some(at) = folded(text).find(word) else {
            return 0;
        };
        let mut seen = 0;
        let found = text.char_indices().find(|(_, one)| {
            seen += folded(one.encode_utf8(&mut [0; 4])).len();
            seen > at
        });
        found.map_or(0, |(index, _)| index)
    }
}

/// "5m ago", from a number of seconds.
pub(crate) fn ago(seconds: u64) -> String {
    match seconds {
        0..60 => "just now".to_owned(),
        60..3_600 => format!("{}m ago", seconds / 60),
        3_600..86_400 => format!("{}h ago", seconds / 3_600),
        _ => format!("{}d ago", seconds / 86_400),
    }
}

/// "a, b and c"
pub(crate) fn listed(names: &[impl ToString]) -> String {
    let names: Vec<_> = names.iter().map(ToString::to_string).collect();
    match names.as_slice() {
        [first @ .., last] if !first.is_empty() => format!("{} and {last}", first.join(", ")),
        names => names.concat(),
    }
}

/// "1 thread", "3 threads"
pub(crate) fn counted(count: usize, one: &str) -> String {
    format!("{count} {one}{}", if count == 1 { "" } else { "s" })
}

/// "12.0 KB", "1.4 MB"
pub(crate) fn size(bytes: u64) -> String {
    let bytes = bytes as f64;
    match bytes {
        ..1_000.0 => format!("{bytes} bytes"),
        ..1_000_000.0 => format!("{:.1} KB", bytes / 1_000.0),
        _ => format!("{:.1} MB", bytes / 1_000_000.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_is_cut_between_characters() {
        assert_eq!(prefix("ab👩‍👩‍👧c", 3), "ab👩‍👩‍👧");
        assert_eq!(prefix("abc", 3), "abc");
        assert_eq!(prefix("abc", 0), "");
        assert_eq!(cut("éé", 2), ("éé", false));
        assert_eq!(cut("ééé", 2), ("éé", true));
        // An accent on an accent on an accent.
        let endless = "ab".to_owned() + &"\u{301}".repeat(100_000);
        assert_eq!(prefix(&endless, 10), "a");
        // 12 bytes a character and 256 more, here with 10.
        let marks = |count| "a".to_owned() + &"\u{301}".repeat(count);
        assert!(fits(&marks(187), 10) && !fits(&marks(188), 10));
        assert!(!fits(&endless, 10));
        assert!(length(&endless) > 10_000);
        assert_eq!(length("né👩‍👩‍👧"), 3);
    }

    #[test]
    fn a_line_is_one_line() {
        assert_eq!(
            single_line(" a\r\n\tb\u{2028}\u{202E}c\u{0}  ", 10),
            "a b c"
        );
        assert_eq!(single_line("👩‍👩‍👧 می‌خواهم", 20), "👩‍👩‍👧 می‌خواهم");
        assert_eq!(single_line("abcdef", 6), "abcdef");
        assert_eq!(single_line("abcdefg", 6), "abcde…");
        assert_eq!(single_line("\n\n", 6), "");
        // A joiner that joins nothing, and what is drawn as nothing.
        assert_eq!(
            single_line("\u{200D}a\u{FE0F}\u{FE0F}\u{3164}b\u{E0041}", 9),
            "ab"
        );
        assert_eq!(
            single_line("1\u{FE0F}\u{20E3} so\u{AD}ft", 9),
            "1\u{FE0F}\u{20E3} soft"
        );
        let long = single_line(&" a".repeat(1_000_000), 5);
        assert_eq!(long, "a a …");
    }

    #[test]
    fn what_does_not_show_is_known() {
        for hides in [
            "\0",
            "\r",
            "\u{1B}",
            "\u{7F}",
            "\u{85}",
            "\u{AD}",
            "\u{034F}",
            "\u{115F}",
            "\u{1160}",
            "\u{17B4}",
            "\u{17B5}",
            "\u{180B}",
            "\u{180F}",
            "\u{200B}",
            "\u{200C}",
            "\u{200D}",
            "\u{200F}",
            "\u{2028}",
            "\u{2029}",
            "\u{202E}",
            "\u{2800}",
            "\u{3164}",
            "\u{E000}",
            "\u{FE00}",
            "\u{FE0D}",
            "\u{FE0E}",
            "\u{FE0F}",
            "\u{FEFF}",
            "\u{FFA0}",
            "\u{FFFF}",
            "\u{13441}",
            "\u{13442}",
            "\u{16FE4}",
            "\u{1D159}",
            "\u{E0041}",
            "\u{E0100}",
            "\u{E0FFF}",
        ] {
            assert!(hides_text(&format!("a{hides}b")), "{hides:?}");
            assert_eq!(shown(&format!("a{hides}")).trim_end(), "a", "{hides:?}");
        }
        // Joiners with nothing to join, or one after the other.
        for hides in [
            "☎\u{FE0F}\u{FE0F}",
            "☎\u{FE0F}\u{200C}",
            "☎\u{FE0E}\u{200D}",
            "☎\u{FE0E}\u{FE0F}",
            "ی\u{200C}\u{200C}",
            "ی\u{200D}\u{200D}",
            "ی\u{200D}\u{FE0F}",
            "葛\u{E0100}\u{E0101}",
            "ᠠ\u{180B}\u{180B}",
        ] {
            assert!(hides_text(hides), "{hides:?}");
        }
        for shows in [
            "a\tb\nc",
            "👩‍👩‍👧 ❤️‍🔥 1️⃣ ©️ ☎︎",
            "می‌خواهم",
            "क्‍ष ক্ষ",
            "שָׁלוֹם",
            "٣\u{6DD} \u{600}١",
            "བོད་སྐད",
            "ភាសាខ្មែរ",
            "葛\u{E0100}城",
            "ᠠ\u{180B}ᠨ\u{180E}ᠠ",
            "e\u{301}\u{302}",
        ] {
            assert_eq!(hidden(shows), None, "{shows}");
            assert_eq!(shown(shows), shows);
        }
        // Ten marks on a letter, and on the next one, but not eleven.
        let marked = |marks| format!("e{}", "\u{301}".repeat(marks));
        assert!(!hides_text(&(marked(10) + &marked(10))));
        assert!(hides_text(&marked(11)));
        assert_eq!(shown(&(marked(500) + "x")), marked(10) + "x");
    }

    #[test]
    fn every_kind_of_line_break_is_set_in() {
        assert_eq!(
            quoted("a\r\nb\rc\nd\u{B}e\u{C}f\u{85}g\u{2028}h\u{2029}i"),
            "a\n    b\n    c\n    d\n    e\n    f\n    g\n    h\n    i"
        );
        assert_eq!(quoted("a\r"), "a\n    ");
    }

    #[test]
    fn a_word_is_found_whatever_its_case_and_accents() {
        assert!(Words::new("cafe  PLAN").are_in("Der Plan fürs Café", ""));
        assert!(!Words::new("cafe plan").are_in("Café", "Pla"));
        assert!(Words::new("cafe plan").are_in("Café", "Plan"));
        assert!(Words::new(" ").is_empty());
        // Capitals and accents before the word change how long the folded text is, not where the word is.
        let text = "İé".repeat(400) + "NEEDLE" + &" x".repeat(400);
        let snippet = Words::new("needle").snippet(&text);
        assert!(snippet.starts_with('…') && snippet.ends_with('…'));
        assert!(snippet.contains("NEEDLE"));
        assert_eq!(snippet.graphemes(true).count(), 242);
        assert_eq!(Words::new("b").snippet("a\nb"), "a b");
        // At the very end.
        let snippet = Words::new("needle").snippet(&("x ".repeat(400) + "needle"));
        assert!(snippet.starts_with('…') && snippet.ends_with("needle"));
    }

    #[test]
    fn a_long_text_is_searched_around_the_word() {
        let find = |text: &str| Words::new("needle").snippet(text);
        // Enough before it, and the more the less there is after it.
        let text = "a".repeat(300) + "needle" + &"b".repeat(300);
        let (before, after) = ("a".repeat(80), "b".repeat(154));
        assert_eq!(find(&text), format!("…{before}needle{after}…"));
        let text = "a".repeat(300) + "needle";
        assert_eq!(find(&text), format!("…{}needle", "a".repeat(234)));
        let text = "needle".to_owned() + &"b".repeat(300);
        assert_eq!(find(&text), format!("needle{}…", "b".repeat(234)));
        let text = "needle".to_owned() + &"b".repeat(234);
        assert_eq!(find(&text), text);
        assert_eq!(find("a\u{202E}\u{2028}needle"), "a needle");
        assert_eq!(find(&("\n".repeat(400) + "needle")), "needle");
        // Characters of many bytes each don't push the word out.
        let text = "👩‍👩‍👧‍👦".repeat(400) + "needle";
        assert!(find(&text).ends_with("👦needle"));
    }

    #[test]
    fn a_card_has_no_long_gaps() {
        let gap = ("\n".to_owned() + &" ".repeat(20)).repeat(40);
        assert_eq!(closed_up(&format!("a{gap}b")).len(), 2 + 2 + 40);
        assert_eq!(closed_up("a\n\n\n \n\nb\n\nc\n  d"), "a\n\n b\n\nc\n  d");
        assert_eq!(
            closed_up(&format!("a{}b", " ".repeat(90))),
            format!("a{}b", " ".repeat(20))
        );
    }

    #[test]
    fn numbers_are_said_as_people_say_them() {
        let said = [0, 59, 60, 3_599, 3_600, 86_399, 86_400, 864_000].map(ago);
        assert_eq!(
            said,
            [
                "just now", "just now", "1m ago", "59m ago", "1h ago", "23h ago", "1d ago",
                "10d ago"
            ]
        );
        assert_eq!(size(999), "999 bytes");
        assert_eq!(size(1_000), "1.0 KB");
        assert_eq!(size(2_000_000), "2.0 MB");
        assert_eq!(counted(1, "edit"), "1 edit");
        assert_eq!(counted(0, "edit"), "0 edits");
        assert_eq!(listed(&["a", "b", "c"]), "a, b and c");
    }
}
