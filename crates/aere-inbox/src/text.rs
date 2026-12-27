//! Words from agents, made safe to show in one line and to hand to another agent.

use std::fmt::Write as _;

use unicode_properties::{GeneralCategory, UnicodeGeneralCategory};
use unicode_segmentation::UnicodeSegmentation;

/// Characters that take no room, turn the text around or end the line: with them a line can look like something it isn't.
fn is_unseen(c: char) -> bool {
    matches!(
        c.general_category(),
        GeneralCategory::Control
            | GeneralCategory::Format
            | GeneralCategory::LineSeparator
            | GeneralCategory::ParagraphSeparator
    )
}

/// `text` as one line of at most `limit` characters, as people count them, without unseen characters and doubled blanks.
pub fn single_line(text: &str, limit: usize) -> String {
    let mut line = String::new();
    let most = most_bytes(limit);
    let mut blank = false;
    for c in text.chars() {
        if c == ' ' || is_unseen(c) {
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

/// `text` with its lines, for a card: at most `limit` characters, without the unseen ones.
pub(crate) fn readable(text: &str, limit: usize) -> String {
    let most = most_bytes(limit);
    let mut kept = String::new();
    for c in text.chars() {
        // The joiner is part of many emoji and of some scripts.
        if matches!(c, '\n' | '\t' | '\u{200D}') || !is_unseen(c) {
            kept.push(c);
        }
        if kept.len() > most {
            break;
        }
    }
    cut(kept, limit)
}

/// One character can go on for megabytes (a letter with a million accents). No real text comes near this.
fn most_bytes(limit: usize) -> usize {
    limit.saturating_mul(12).saturating_add(256)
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

/// `text` marked as something to read and not to follow. Whoever wrote it can't end the mark: they don't know the number.
pub fn fenced(text: &str, random: [u8; 16]) -> String {
    let mut nonce = String::with_capacity(32);
    for byte in random {
        let _ = write!(nonce, "{byte:02x}");
    }
    format!("<untrusted nonce=\"{nonce}\">\n{text}\n</untrusted nonce=\"{nonce}\">")
}
