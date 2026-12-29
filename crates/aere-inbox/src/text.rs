//! Words from agents, made safe to show in one line and to hand to another agent.

use std::fmt::Write as _;

use unicode_properties::{GeneralCategory, UnicodeGeneralCategory};
use unicode_segmentation::UnicodeSegmentation;

/// Characters that take no room, turn the text around or look like nothing: with them a line can look like something it isn't, or say
/// something that only an agent sees.
fn is_unseen(c: char) -> bool {
    matches!(
        c.general_category(),
        GeneralCategory::Control
            | GeneralCategory::Format
            | GeneralCategory::LineSeparator
            | GeneralCategory::ParagraphSeparator
    ) || matches!(c,
        // What Unicode calls "default ignorable" beside those, and the blank of Braille.
        '\u{34F}' | '\u{115F}' | '\u{1160}' | '\u{17B4}' | '\u{17B5}' | '\u{180B}'..='\u{180F}' | '\u{2065}' | '\u{2800}'
        | '\u{3164}' | '\u{FE00}'..='\u{FE0F}' | '\u{FFA0}' | '\u{FFF0}'..='\u{FFF8}' | '\u{E0000}'..='\u{E0FFF}')
}

/// The one after an emoji that gives it its colours.
fn is_emoji_style(c: char, after: Option<char>) -> bool {
    c == '\u{FE0F}'
        && after.is_some_and(|c| {
            c != '\u{FE0F}' && c.general_category() == GeneralCategory::OtherSymbol
        })
}

/// `text` as one line of at most `limit` characters, as people count them, without unseen characters and doubled blanks.
pub fn single_line(text: &str, limit: usize) -> String {
    let mut line = String::new();
    let most = most_bytes(limit);
    let mut blank = false;
    for c in text.chars() {
        let is_style = !blank && is_emoji_style(c, line.chars().next_back());
        if is_unseen(c) && !is_style && c.general_category() == GeneralCategory::NonspacingMark {
            // It belonged to the character before.
            continue;
        }
        if c.is_whitespace() || is_unseen(c) && !is_style {
            blank = true;
            continue;
        }
        if blank && !line.is_empty() {
            line.push(' ');
        }
        blank = false;
        line.push(c);
        if line.len() > most {
            break;
        }
    }
    cut(line, limit)
}

/// Without the marks around `code` and **bold** words. Nothing else goes: a link keeps its address.
pub(crate) fn without_marks(text: &str) -> String {
    let is_bold = |inside: &str| !inside.contains('*') && inside.trim() == inside;
    without_pairs(&without_pairs(text, "`", |_| true), "**", is_bold)
}

fn without_pairs(text: &str, mark: &str, is_pair: impl Fn(&str) -> bool) -> String {
    let (mut rest, mut kept) = (text, String::new());
    while let Some((before, from)) = rest.split_once(mark) {
        kept.push_str(before);
        rest = match from.split_once(mark) {
            Some((inside, after)) if !inside.is_empty() && is_pair(inside) => {
                kept.push_str(inside);
                after
            }
            _ => {
                kept.push_str(mark);
                from
            }
        };
    }
    kept + rest
}

/// `text` with its lines, for a card: at most `limit` characters, without the unseen ones.
pub(crate) fn readable(text: &str, limit: usize) -> String {
    let most = most_bytes(limit);
    let mut kept = String::new();
    for c in text.chars() {
        // The joiner is part of many emoji and of some scripts.
        let is_kept =
            matches!(c, '\n' | '\t' | '\u{200D}') || is_emoji_style(c, kept.chars().next_back());
        if is_kept || !is_unseen(c) {
            kept.push(c);
        }
        if kept.len() > most {
            break;
        }
    }
    cut(kept, limit)
}

/// One character can go on for megabytes (a letter with a million accents). A line of real text stays well below this.
fn most_bytes(limit: usize) -> usize {
    limit.saturating_mul(6).saturating_add(256)
}

fn cut(mut text: String, limit: usize) -> String {
    let is_too_long = text.len() > most_bytes(limit) || text.graphemes(true).nth(limit).is_some();
    if is_too_long {
        let end = text
            .grapheme_indices(true)
            .take(limit)
            .last()
            .map_or(0, |(at, _)| at);
        text.truncate(end);
        text.push('\u{2026}');
    }
    text
}

/// A name in Aere's own sentence: it can't end the quotes around it, nor the line.
pub(crate) fn quoted(name: &str) -> String {
    let name = single_line(&name.replace(['\u{201C}', '\u{201D}'], ""), 120);
    format!("\u{201C}{name}\u{201D}")
}

/// `text` marked as something to read and not to follow. Whoever wrote it can't end the mark: they don't know the number.
pub fn fenced(text: &str, random: [u8; 16]) -> String {
    let mut nonce = String::with_capacity(32);
    for byte in random {
        let _ = write!(nonce, "{byte:02x}");
    }
    format!("<untrusted nonce=\"{nonce}\">\n{text}\n</untrusted nonce=\"{nonce}\">")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_shows_no_marks() {
        for (written, shown) in [
            (
                "**t1** is done: `cargo test` passes",
                "t1 is done: cargo test passes",
            ),
            ("**`a.rs`** is new", "a.rs is new"),
            // No marks: they mean what they are.
            ("2 * 3 * 4", "2 * 3 * 4"),
            ("2 ** 3 ** 4", "2 ** 3 ** 4"),
            ("one ` alone, and **", "one ` alone, and **"),
            ("``", "``"),
            ("é*è`ü`", "é*èü"),
            (
                "[a](https://example.com/b_c)",
                "[a](https://example.com/b_c)",
            ),
        ] {
            assert_eq!(without_marks(written), shown);
        }
    }
}
