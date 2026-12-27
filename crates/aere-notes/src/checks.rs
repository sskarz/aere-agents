//! What may be saved.

use std::{collections::BTreeSet, sync::LazyLock};

use regex::Regex;

use crate::{
    INDEX, MAX_DESCRIPTION_CHARACTERS, MAX_FILE_NAME_CHARACTERS, MAX_INDEX_BYTES, MAX_INDEX_LINES,
    MAX_NAME_CHARACTERS, MAX_NOTE_BYTES, MIN_QUOTE_CHARACTERS, NEAR_INDEX_BYTES, NEAR_INDEX_LINES,
    refusal::Refusal,
    text::{FRONT_EXAMPLE, Front, characters, line_count},
};

pub(crate) fn pattern(text: &str) -> Regex {
    Regex::new(text).expect("a pattern in this crate is well formed")
}

// Names

/// Whether an agent may give a note this file name: letters, digits, `-` and `_`, then `.md`.
pub fn is_note_name(name: &str) -> bool {
    let Some(stem) = stem(name) else { return false };
    name.len() <= MAX_FILE_NAME_CHARACTERS
        && stem.starts_with(|c: char| c.is_ascii_alphanumeric())
        && stem
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        && !is_device(stem)
        && !name.eq_ignore_ascii_case(INDEX)
}

/// Whether a Markdown file that the person put into the folder is taken for a note: it can be named on every system.
pub(crate) fn is_file_name(name: &str) -> bool {
    stem(name).is_some_and(|stem| !stem.trim().is_empty())
        && name.len() <= 255
        && !name.starts_with('.')
        && !name.contains(|c: char| c.is_control() || r#"/\:*?"<>|"#.contains(c))
}

/// What stands before `.md`.
pub(crate) fn stem(name: &str) -> Option<&str> {
    let (stem, end) = name.split_at_checked(name.len().checked_sub(3)?)?;
    (end.eq_ignore_ascii_case(".md") && !stem.is_empty()).then_some(stem)
}

/// What Windows takes for a device, whatever comes after the dot. Refused everywhere: a folder may move to Windows.
fn is_device(stem: &str) -> bool {
    let stem = stem.to_ascii_lowercase();
    ["con", "prn", "aux", "nul"].contains(&stem.as_str())
        || stem
            .strip_prefix("com")
            .or_else(|| stem.strip_prefix("lpt"))
            .is_some_and(|rest| rest.len() == 1 && rest.as_bytes()[0].is_ascii_digit())
}

// Sizes and shape

pub(crate) fn check_note(text: &str) -> Result<Front, Refusal> {
    let bytes = text.len();
    if bytes > MAX_NOTE_BYTES {
        return Err(Refusal::new(format!(
            "That note is {bytes} bytes; a note is at most {MAX_NOTE_BYTES} (4 KB). Keep one subject per note and only what a later chat needs: cut detail, or split it by subject."
        )));
    }
    let Some(front) = Front::of(text) else {
        return Err(Refusal::new(format!(
            "A note starts with front matter giving its name and a one-line description:\n{FRONT_EXAMPLE}"
        )));
    };
    if characters(&front.name) > MAX_NAME_CHARACTERS {
        return Err(Refusal::new(format!(
            "The name is too long (at most {MAX_NAME_CHARACTERS} characters)."
        )));
    }
    if characters(&front.description) > MAX_DESCRIPTION_CHARACTERS {
        return Err(Refusal::new(format!(
            "The description is too long (at most {MAX_DESCRIPTION_CHARACTERS} characters): one line saying when to read the note."
        )));
    }
    Ok(front)
}

pub(crate) fn check_index(text: &str) -> Result<(), Refusal> {
    let (lines, bytes) = (line_count(text), text.len());
    if lines <= MAX_INDEX_LINES && bytes <= MAX_INDEX_BYTES {
        return Ok(());
    }
    Err(Refusal::new(format!(
        "That would make {INDEX} {lines} lines and {}; it holds at most {MAX_INDEX_LINES} lines or {}. Shorten it first: one short line per note, move detail into the notes, merge or drop stale lines.",
        kb(bytes),
        kb(MAX_INDEX_BYTES)
    )))
}

/// After a save that left the index near its limit.
pub(crate) fn index_nudge(text: &str) -> Option<String> {
    let (lines, bytes) = (line_count(text), text.len());
    (lines >= NEAR_INDEX_LINES || bytes >= NEAR_INDEX_BYTES).then(|| {
        format!(
            "{INDEX} is getting long ({lines} of {MAX_INDEX_LINES} lines, {} of {}): shorten it soon (one short line per note, merge or drop stale lines).",
            kb(bytes),
            kb(MAX_INDEX_BYTES)
        )
    })
}

fn kb(bytes: usize) -> String {
    if bytes < 1_000 {
        format!("{bytes} bytes")
    } else {
        format!("{:.1} KB", bytes as f64 / 1_000.0)
    }
}

/// After a save that says when something was from where it stands today.
pub(crate) fn date_nudge(text: &str) -> Option<String> {
    static RELATIVE: LazyLock<Regex> = LazyLock::new(|| {
        pattern(
            r"(?i)\b(yesterday|today|tomorrow|tonight|this (morning|afternoon|evening|week|month)|last (night|week|month)|next (week|month)|\d+ (days?|weeks?) ago)\b",
        )
    });
    RELATIVE.is_match(text).then(|| {
        "Write dates as dates (2026-12-17), not \"yesterday\" or \"last week\": a later chat can't tell when that was."
            .to_owned()
    })
}

// Secrets and hidden text

pub(crate) fn secret_refusal() -> Refusal {
    Refusal::new(
        "That looks like a key, token or password. Memory never keeps secrets: leave it out (say where the person keeps it instead, if that helps).",
    )
}

/// How many things in `text` look like a key, a token or a password. Counted, so that one built over two saves is seen.
pub(crate) fn secrets(text: &str) -> usize {
    static KEYS: LazyLock<[Regex; 8]> = LazyLock::new(|| {
        [
            r"\bsk-(?:ant-|proj-)?[A-Za-z0-9_\-]{20,}",
            r"\bgh[pousr]_[A-Za-z0-9]{30,}",
            r"\bgithub_pat_[A-Za-z0-9_]{30,}",
            r"\bxox[abprs]-[A-Za-z0-9\-]{10,}",
            r"\bAKIA[0-9A-Z]{16}\b",
            r"\bAIza[0-9A-Za-z_\-]{35}",
            r"-----BEGIN [A-Z ]*PRIVATE KEY-----",
            r"\beyJ[A-Za-z0-9_\-]{10,}\.[A-Za-z0-9_\-]{10,}\.[A-Za-z0-9_\-]{10,}",
        ]
        .map(pattern)
    });
    static NAMED: LazyLock<Regex> = LazyLock::new(|| {
        pattern(
            r"(?i)\b(?:password|passwd|pwd|api[_ -]?key|secret|access[_ -]?token|auth[_ -]?token|token)\s*[:=]\s*",
        )
    });
    // "password: " counts when at least twelve characters with a letter and a digit come after it.
    let named = NAMED
        .find_iter(text)
        .filter(|found| {
            let word = || {
                text[found.end()..]
                    .chars()
                    .take_while(|c| !c.is_whitespace())
            };
            word().count() >= 12
                && word().any(|c| c.is_ascii_digit())
                && word().any(|c| c.is_ascii_alphabetic())
        })
        .count();
    KEYS.iter()
        .map(|key| key.find_iter(text).count())
        .sum::<usize>()
        + named
}

/// Text that a person looking at the note doesn't see, or sees in another order. (Not in the Swift.)
pub(crate) fn check_seen(text: &str) -> Result<(), Refusal> {
    static HIDDEN: LazyLock<Regex> = LazyLock::new(|| {
        pattern(
            r"[\p{Cc}--[\n\t]]|[\u{200B}\u{FEFF}\u{202A}-\u{202E}\u{2060}-\u{2069}\u{E0000}-\u{E007F}]",
        )
    });
    if HIDDEN.is_match(text) {
        return Err(Refusal::new(
            "That text has characters in it that can't be seen or that turn others around. Write it again without them.",
        ));
    }
    Ok(())
}

// Same subject

/// The words that say what a note is about.
pub(crate) fn words(text: &str) -> BTreeSet<String> {
    const EMPTY: [&str; 31] = [
        "a", "an", "the", "and", "or", "of", "for", "to", "in", "on", "with", "how", "what",
        "when", "why", "is", "are", "be", "this", "that", "it", "its", "read", "before", "about",
        "note", "notes", "project", "aere", "md", "",
    ];
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !EMPTY.contains(word))
        .map(|word| {
            // "releases" and "release" are one subject.
            let one = word.strip_suffix('s').filter(|one| !one.ends_with('s'));
            one.filter(|_| word.chars().count() > 3)
                .unwrap_or(word)
                .to_owned()
        })
        .collect()
}

fn likeness(a: &BTreeSet<String>, b: &BTreeSet<String>) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    a.intersection(b).count() as f64 / a.union(b).count() as f64
}

/// Whether two notes are about the same: by file name, name or description.
pub(crate) fn is_same_subject(file: &str, front: &Front, other: &str, theirs: &Front) -> bool {
    let of_file = |file| words(stem(file).unwrap_or_default());
    let (mine, stem) = (of_file(file), of_file(other));
    if !mine.is_empty() && mine == stem {
        return true;
    }
    if likeness(&words(&front.name), &words(&theirs.name)) >= 0.75 {
        return true;
    }
    let description = words(&front.description);
    description.len() >= 3 && likeness(&description, &words(&theirs.description)) >= 0.8
}

// Rules

/// Whether a save of `text` may be about a rule. Only then does it need what the person said.
pub fn claims_rule(text: &str) -> bool {
    text.to_lowercase().contains("rule")
}

pub(crate) fn rule_refusal() -> Refusal {
    Refusal::new(format!(
        "Only the person makes rules. A note with type: rule needs source: with the person's exact words from their chats here (at least {MIN_QUOTE_CHARACTERS} characters, as they wrote them), and the note's text must be those words (at most a label like \"Rule: \" before them); otherwise save it as an ordinary note, without type: rule."
    ))
}

/// Small letters, one kind of quote mark, single spaces, nothing around it.
pub(crate) fn plain_quote(text: &str) -> String {
    let text = text
        .to_lowercase()
        .replace(['\u{2019}', '\u{2018}'], "'")
        .replace(['\u{201C}', '\u{201D}'], "\"");
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    text.trim_matches(|c: char| "\"' .,;:!?".contains(c))
        .to_owned()
}

/// Whether `quote` is part of something the person wrote.
pub(crate) fn is_said(quote: &str, said: &[String]) -> bool {
    let quote = plain_quote(quote);
    characters(&quote) >= MIN_QUOTE_CHARACTERS
        && said.iter().any(|said| plain_quote(said).contains(&quote))
}

/// Whether a rule's text is the quote, with at most a label before it. Other words around it would be shown as the person's.
pub(crate) fn is_only_quote(body: &str, quote: &str) -> bool {
    const LABELS: [&str; 9] = [
        "",
        "rule:",
        "rule -",
        "the person's rule:",
        "person's rule:",
        "from the person:",
        "rule from the person:",
        "the person said:",
        "the person:",
    ];
    let (body, quote) = (plain_quote(body), plain_quote(quote));
    !quote.is_empty()
        && body
            .strip_suffix(quote.as_str())
            .is_some_and(|label| LABELS.contains(&label.trim()))
}
