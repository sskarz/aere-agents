//! What may be saved.

use std::{collections::BTreeSet, iter, sync::LazyLock};

use regex::Regex;

use crate::{
    INDEX, MAX_DESCRIPTION_CHARACTERS, MAX_FILE_NAME_CHARACTERS, MAX_INDEX_BYTES, MAX_INDEX_LINES,
    MAX_NAME_CHARACTERS, MAX_NOTE_BYTES, MIN_QUOTE_CHARACTERS, NEAR_INDEX_BYTES, NEAR_INDEX_LINES,
    refusal::Refusal,
    text::{FRONT_EXAMPLE, Front, characters, kinds, line_count},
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

/// Whether a Markdown file that is in the folder is taken for a note: its name is one file there and nothing else.
pub(crate) fn is_file_name(name: &str) -> bool {
    stem(name).is_some_and(|stem| !stem.trim().is_empty())
        && name.len() <= 255
        && !name.starts_with('.')
        && !name.contains(|c: char| c.is_control() || c == '/' || c == '\\')
        && !(cfg!(windows) && name.contains(NOT_ON_WINDOWS))
}

/// Whether the person may give a new note this file name: one that works on every system, for a folder may move.
pub(crate) fn is_new_file_name(name: &str) -> bool {
    is_file_name(name)
        && !name.contains(NOT_ON_WINDOWS)
        && stem(name).is_some_and(|stem| !is_device(stem))
}

const NOT_ON_WINDOWS: [char; 7] = [':', '*', '?', '"', '<', '>', '|'];

/// What stands before `.md`.
pub(crate) fn stem(name: &str) -> Option<&str> {
    let (stem, end) = name.split_at_checked(name.len().checked_sub(3)?)?;
    (end.eq_ignore_ascii_case(".md") && !stem.is_empty()).then_some(stem)
}

/// What Windows takes for a device, whatever comes after the dot.
fn is_device(stem: &str) -> bool {
    let stem = stem.split('.').next().unwrap_or_default().trim_end();
    let stem = stem.to_ascii_lowercase();
    ["con", "prn", "aux", "nul"].contains(&stem.as_str())
        || stem
            .strip_prefix("com")
            .or_else(|| stem.strip_prefix("lpt"))
            .is_some_and(|rest| rest.len() == 1 && rest.as_bytes()[0].is_ascii_digit())
}

// Sizes and shape

/// The new text of a note or the index, whoever saves it. `was` is what it takes the place of: what the person put there by hand
/// doesn't stop other edits. `None` for the index.
pub(crate) fn check_text(
    is_index: bool,
    was: Option<&str>,
    text: &str,
    is_person: bool,
) -> Result<Option<Front>, Refusal> {
    let front = if is_index {
        check_index(text, was)?;
        None
    } else {
        Some(check_note(text)?)
    };
    let was = was.unwrap_or_default();
    let was_hidden: BTreeSet<_> = hidden(was).map(|found| found.as_str()).collect();
    if !is_person && hidden(text).any(|found| !was_hidden.contains(found.as_str())) {
        return Err(Refusal::new(
            "That text has characters in it that can't be seen or that turn others around. Write it again without them.",
        ));
    }
    // On the whole text, so that a key can't be put together over two saves.
    if !secrets(text).is_subset(&secrets(was)) {
        return Err(Refusal::new(
            "That looks like a key, token or password. Memory never keeps secrets: leave it out (say where the person keeps it instead, if that helps).",
        ));
    }
    if !is_person && front.is_some() {
        check_kind(text)?;
    }
    Ok(front)
}

/// What reads as a rule has to be one: `type:` is there once at most, and says "rule" or something else altogether.
fn check_kind(text: &str) -> Result<(), Refusal> {
    match kinds(text).as_slice() {
        [] => Ok(()),
        [kind] if kind == "rule" || !kind.contains("rule") => Ok(()),
        _ => Err(Refusal::new(
            "The front matter says type: more than once, or something like a rule. Only type: rule makes a rule; leave type: out otherwise.",
        )),
    }
}

fn check_note(text: &str) -> Result<Front, Refusal> {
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

/// One that was too long by hand may stay so while it gets shorter.
pub(crate) fn check_index(text: &str, was: Option<&str>) -> Result<(), Refusal> {
    let (lines, bytes) = (line_count(text), text.len());
    if was.is_some_and(|was| lines <= line_count(was) && bytes <= was.len()) {
        return Ok(());
    }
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

/// What in `text` looks like a key, a token or a password.
pub(crate) fn secrets(text: &str) -> BTreeSet<String> {
    static KEYS: LazyLock<[Regex; 14]> = LazyLock::new(|| {
        [
            r"\bsk-(?:ant-|proj-)?[A-Za-z0-9_\-]{20,}",
            r"\b[rs]k_(?:live|test)_[A-Za-z0-9]{16,}",
            r"\bgh[pousr]_[A-Za-z0-9]{30,}",
            r"\bgithub_pat_[A-Za-z0-9_]{30,}",
            r"\bglpat-[A-Za-z0-9_\-]{20,}",
            r"\bnpm_[A-Za-z0-9]{30,}",
            r"\bhf_[A-Za-z0-9]{30,}",
            r"\bxox[abprs]-[A-Za-z0-9\-]{10,}",
            r"\bAKIA[0-9A-Z]{16}\b",
            r"\bAIza[0-9A-Za-z_\-]{35}",
            r"-----BEGIN [A-Z ]*PRIVATE KEY-----",
            r"\beyJ[A-Za-z0-9_\-]{10,}\.[A-Za-z0-9_\-]{10,}\.[A-Za-z0-9_\-]{10,}",
            r"(?i)\bbearer\s+[A-Za-z0-9._~+/=\-]{20,}",
            // postgres://user:password@host
            r"\b[A-Za-z][A-Za-z0-9+.\-]*://[^\s/:@]+:[^\s/@]+@",
        ]
        .map(pattern)
    });
    // Also DB_PASSWORD=, "password": and **Password:**
    static NAMED: LazyLock<Regex> = LazyLock::new(|| {
        pattern(
            r#"(?i)(?:password|passwd|pwd|secret|token|(?:api|access|secret|private)[_ -]?key)["'`*]*\s*[:=]["'`*\s]*"#,
        )
    });
    // It counts when at least twelve characters with a letter and a digit come after the name. Not all of a long word is looked
    // at: each name in it would start again.
    let named = NAMED.find_iter(text).filter_map(|found| {
        let value: String = text[found.end()..]
            .chars()
            .take_while(|c| !c.is_whitespace())
            .take(200)
            .collect();
        let has = |kind: fn(&char) -> bool| value.chars().any(|c| kind(&c));
        (value.chars().count() >= 12 && has(char::is_ascii_digit) && has(char::is_ascii_alphabetic))
            .then_some(value)
    });
    KEYS.iter()
        .flat_map(|key| key.find_iter(text).map(|found| found.as_str().to_owned()))
        .chain(named)
        .collect()
}

/// What a person looking at `text` doesn't see, or what turns the letters around it. (Not in the Swift.)
pub(crate) fn hidden(text: &str) -> impl Iterator<Item = regex::Match<'_>> {
    static HIDDEN: LazyLock<Regex> = LazyLock::new(|| {
        pattern(r"[\p{Cc}\p{Default_Ignorable_Code_Point}\p{Zl}\p{Zp}\u{FFF9}-\u{FFFB}--[\n\t]]+")
    });
    // Joined emoji, and Persian and Indian letters, have one between two that are seen.
    let is_joiner = move |found: &regex::Match<'_>| {
        let before = text[..found.start()].chars().next_back();
        let after = text[found.end()..].chars().next();
        match found.as_str() {
            "\u{200C}" | "\u{200D}" | "\u{FE0F}\u{200D}" => {
                before.is_some_and(|c| !c.is_ascii()) && after.is_some_and(|c| !c.is_ascii())
            }
            // 1️⃣
            "\u{FE0F}" if after == Some('\u{20E3}') => true,
            "\u{FE0E}" | "\u{FE0F}" => before.is_some_and(|c| !c.is_ascii()),
            _ => false,
        }
    };
    HIDDEN
        .find_iter(text)
        .filter(move |found| !is_joiner(found))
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
        "Only the person makes rules. A note with type: rule needs source: with the person's exact words from their chats here (one or more whole sentences as they wrote them, at least {MIN_QUOTE_CHARACTERS} characters, no question; after a heading, a list, a colon or a line without a full stop, quote from the start of their message or ask them to say it in a message of its own), and the note's text must be those words (at most a label like \"Rule: \" before them); otherwise save it as an ordinary note, without type: rule."
    ))
}

/// Small letters, one kind of quote mark, single spaces, nothing around it.
pub(crate) fn plain_quote(text: &str) -> String {
    let text = text
        .to_lowercase()
        .replace(['\u{2019}', '\u{2018}'], "'")
        .replace(['\u{201C}', '\u{201D}'], "\"");
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    text.trim_matches(|c: char| "\"' .,;:!?。！？*_`".contains(c))
        .to_owned()
}

/// A sentence of the person's, or a line without an end.
struct Sentence<'a> {
    text: &'a str,
    /// Something before it in the message may turn what it says.
    leans_on_others: bool,
    /// What comes right before it isn't whole without it.
    goes_on: bool,
    is_question: bool,
}

/// By itself, a sentence says what the person meant only when everything before it in the message is whole sentences too. After
/// a heading, a colon, a list, code, an open quote or a line without an end it may say the opposite ("Never do these"), and nobody
/// can tell where that ends. So from there on nothing counts by itself. Only the entries of a list that the message begins with
/// do. In doubt a rule is refused, not bent: the person can always say it in a message of its own.
fn sentences(said: &str) -> Vec<Sentence<'_>> {
    static END: LazyLock<Regex> =
        LazyLock::new(|| pattern(r#"[.!?…]+["'”’)*_`]*\s+|[。！？]+["'”’」)*_`]*\s*"#));
    static ENTRY: LazyLock<Regex> = LazyLock::new(|| {
        pattern(r"^\s*(?:[-*+•–—◦▪‣·]|\(?(?:[0-9]{1,3}|[A-Za-z]|[ivxIVX]{1,4})[.)])\s+")
    });
    static SHORT: LazyLock<Regex> = LazyLock::new(|| {
        pattern(
            r"(?i)(?:\b\w|\b(?:etc|vs|dr|mr|mrs|ms|st|no|nr|approx|incl|excl|esp|cf|ca|min|max))\.$",
        )
    });
    // Not `10:30` and not `:)`.
    static COLON: LazyLock<Regex> = LazyLock::new(|| pattern(r#":["'”’*_`]*(?:\s|$)|："#));
    const AROUND: [char; 10] = ['"', '\'', '”', '’', '」', ')', '*', '_', '`', '»'];
    // Not `;`, which Greek has for it too: most write it for something else.
    const OTHER_QUESTIONS: [char; 9] = ['؟', '\u{37E}', '՞', '⸮', '❓', '❔', '⁇', '⁈', '⁉'];
    let is_open = |text: &str| {
        let text = text.trim_end().trim_end_matches(AROUND);
        text.ends_with("..") || text.ends_with('…')
    };
    let mut sentences: Vec<Sentence<'_>> = Vec::new();
    let mut leans = false;
    // How far in the entries are, while there is nothing else.
    let mut only_list = None;
    let mut last_entry = None;
    let mut goes_on = false;
    let mut ends_in_colon = false;
    let (mut quotes, mut brackets) = (0_usize, 0_usize);
    for line in said.lines() {
        if line.trim().is_empty() {
            goes_on = ends_in_colon;
            continue;
        }
        let start_of_line = line.trim_start();
        let depth = line.len() - start_of_line.len();
        let entry = ENTRY.find(line);
        let is_more = match (entry, last_entry) {
            // One below another isn't about it, unless it stands further in.
            (Some(_), Some(last)) => depth > last,
            (Some(_), None) => !sentences.is_empty(),
            (None, _) => goes_on,
        };
        let is_first_line = sentences.is_empty();
        if entry.is_some() && (is_first_line || only_list == Some(depth)) {
            only_list = Some(depth);
            leans = false;
        } else if entry.is_some() {
            leans = true;
        } else {
            // What goes on below an entry, or comes after the list, isn't one.
            leans |= only_list.take().is_some();
        }
        // The words of others, and what isn't words.
        leans |= ["```", "~~~", ">", "|"]
            .iter()
            .any(|mark| start_of_line.starts_with(mark));
        leans |= start_of_line.starts_with('#') && !is_first_line;
        // The mark of an entry that stands for itself isn't part of what it says.
        let text = match entry {
            Some(mark) if !leans => &line[mark.end()..],
            _ => line,
        };
        let ends = END.find_iter(text).map(|end| end.end()).filter(|end| {
            let before = text[..*end].trim_end();
            // The longest of them is shorter than this.
            !SHORT.is_match(&before[before.floor_char_boundary(before.len().saturating_sub(16))..])
        });
        let mut start = 0;
        let mut is_more = is_more;
        for end in ends.chain(iter::once(text.len())) {
            let sentence = text[start..end].trim();
            start = end;
            let is_inside = quotes % 2 == 1 || brackets > 0;
            for c in sentence.chars() {
                match c {
                    '"' => quotes += 1,
                    '“' | '„' | '«' | '「' | '『' | '(' => brackets += 1,
                    '”' | '»' | '」' | '』' | ')' => brackets = brackets.saturating_sub(1),
                    _ => {}
                }
            }
            if !plain_quote(sentence).is_empty() {
                let after = sentence.trim_end_matches(|c: char| !c.is_alphanumeric());
                sentences.push(Sentence {
                    text: sentence,
                    leans_on_others: leans || is_inside,
                    goes_on: is_more,
                    is_question: sentence[after.len()..].contains(['?', '？'])
                        || sentence.contains(OTHER_QUESTIONS),
                });
            }
            // "Push it... but only on Mondays"
            is_more = is_open(sentence);
            leans |= is_more || COLON.is_match(sentence);
        }
        let end = line.trim_end().trim_end_matches(AROUND);
        ends_in_colon = end.ends_with([':', '：']);
        goes_on = is_open(end) || !end.ends_with(['.', '!', '?', '。', '！', '？']);
        // The entries of one list have no ends.
        leans |= goes_on && entry.is_none() || start_of_line.starts_with('#');
        if leans {
            only_list = None;
        }
        last_entry = entry.map(|_| depth);
    }
    sentences
}

/// What the person wrote that `quote` is, in their own spelling. It has to be whole: a part of a sentence may say the opposite,
/// and a question says nothing.
pub(crate) fn said_words(quote: &str, said: &[String]) -> Option<String> {
    let quote = plain_quote(quote);
    if characters(&quote) < MIN_QUOTE_CHARACTERS {
        return None;
    }
    said.iter().find_map(|said| {
        let sentences = sentences(said);
        (0..sentences.len()).find_map(|start| {
            if sentences[start].leans_on_others {
                return None;
            }
            let mut whole = String::new();
            for (at, sentence) in sentences.iter().enumerate().skip(start) {
                if sentence.is_question {
                    return None;
                }
                if !whole.is_empty() {
                    whole.push(' ');
                }
                whole += sentence.text;
                let so_far = plain_quote(&whole);
                if so_far == quote {
                    let is_whole = sentences.get(at + 1).is_none_or(|next| !next.goes_on);
                    return is_whole.then_some(whole);
                }
                if !quote.starts_with(&so_far) {
                    return None;
                }
            }
            None
        })
    })
}

/// Whether a rule's text is the quote, with at most a label before it.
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
            .is_some_and(|label| LABELS.contains(&label.trim_end_matches(['"', ' '])))
}
