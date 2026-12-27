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
pub fn single_line(text: &str, limit: usize) -> String {
    let mut line = String::new();
    // Longer than any line: the rest can't be part of it, and a text may have megabytes.
    let most = limit.saturating_mul(16).saturating_add(1024);
    let mut too_long = false;
    let mut blank = false;
    for one in text.chars() {
        if line.len() > most {
            too_long = true;
            break;
        }
        if one.is_whitespace() || !shows(line.chars().next_back(), one) {
            blank = true;
            continue;
        }
        if blank && !line.is_empty() {
            line.push(' ');
        }
        blank = false;
        line.push(one);
    }
    if !too_long && fits(&line, limit) {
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
    let mut before = None;
    text.chars()
        .any(|one| !shows(before.replace(one), one) && !matches!(one, '\n' | '\t'))
}

/// Whether a person sees anything of `one`, or of what it does to the character `before` it.
fn shows(before: Option<char>, one: char) -> bool {
    match one {
        '\0'..='\u{7F}' => !one.is_ascii_control(),
        // A run of these can spell out anything. An emoji's picture sign may be followed by its joiner.
        '\u{200C}' | '\u{200D}' | '\u{FE0E}' | '\u{FE0F}' => match before {
            None | Some('\u{200C}' | '\u{200D}' | '\u{FE0E}') => false,
            Some('\u{FE0F}') => one == '\u{200D}',
            Some(_) => true,
        },
        // Letters and marks by their kind, but nothing is drawn for them.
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
        | '\u{E0000}'..='\u{E0FFF}' => false,
        _ => !matches!(
            one.general_category(),
            GeneralCategory::Control
                | GeneralCategory::Format
                | GeneralCategory::PrivateUse
                | GeneralCategory::Unassigned
                | GeneralCategory::Surrogate
                | GeneralCategory::LineSeparator
                | GeneralCategory::ParagraphSeparator
        ),
    }
}

/// `text` with every line after the first set in, so that no line in it can pass for one of the answer's own (a forged
/// "The person: …").
pub(crate) fn quoted(text: &str) -> String {
    let mut quoted = String::with_capacity(text.len());
    let mut all = text.chars().peekable();
    while let Some(one) = all.next() {
        match one {
            '\r' if all.peek() == Some(&'\n') => {}
            _ if breaks_line(one) => quoted.push_str("\n    "),
            _ => quoted.push(one),
        }
    }
    quoted
}

fn breaks_line(one: char) -> bool {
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

    pub fn are_in(&self, text: &str) -> bool {
        let text = folded(text);
        self.0.iter().all(|word| text.contains(word))
    }

    /// About 240 characters of `text` on one line, with the first of the words in it.
    pub(crate) fn snippet(&self, text: &str) -> String {
        const LENGTH: usize = 240;
        let flat = text.replace(breaks_line, " ");
        let characters: Vec<&str> = flat.graphemes(true).collect();
        if characters.len() <= LENGTH {
            return prefix(&flat, LENGTH).to_owned();
        }
        // Where the word begins, counted in characters of the text as it was.
        let word = self.0.first().map_or("", String::as_str);
        let mut seen = String::new();
        let mut starts = Vec::with_capacity(characters.len());
        for one in &characters {
            starts.push(seen.len());
            seen.push_str(&folded(one));
        }
        let at = seen.find(word).unwrap_or(0);
        let found = starts
            .partition_point(|start| *start <= at)
            .saturating_sub(1);
        let start = found
            .saturating_sub(LENGTH / 3)
            .min(characters.len() - LENGTH);
        let end = start + LENGTH;
        let middle = characters[start..end].concat();
        let before = if start == 0 { "" } else { "…" };
        let after = if end == characters.len() { "" } else { "…" };
        format!("{before}{}{after}", prefix(&middle, LENGTH))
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
pub(crate) fn listed(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

/// "1 thread", "3 threads"
pub(crate) fn counted(count: usize, one: &str) -> String {
    format!("{count} {one}{}", if count == 1 { "" } else { "s" })
}

/// "12 KB", "1.4 MB"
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
            "a\u{FE0F} b"
        );
        let long = single_line(&" a".repeat(1_000_000), 5);
        assert_eq!(long, "a a …");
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
        assert!(Words::new("cafe  PLAN").are_in("Der Plan fürs Café"));
        assert!(!Words::new("cafe plan").are_in("Café"));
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
        assert_eq!(listed(&["a", "b", "c"].map(str::to_owned)), "a, b and c");
    }
}
