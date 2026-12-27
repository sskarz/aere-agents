//! How a note and the index are written.

use std::sync::LazyLock;

use regex::Regex;
use unicode_segmentation::UnicodeSegmentation;

use crate::{MAX_DESCRIPTION_CHARACTERS, checks::pattern};

pub(crate) const FRONT_EXAMPLE: &str =
    "---\nname: Release flow\ndescription: How betas are released; read before release work\n---";
/// What an index starts with.
pub(crate) const INDEX_HEADING: &str = "# Project memory\n";

/// The lines between `---` and `---` on top of a note.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Front {
    pub name: String,
    /// One line that says when to read the note.
    pub description: String,
    pub kind: Option<String>,
    /// The person's own words that a rule rests on.
    pub source: Option<String>,
}

impl Front {
    /// `None` without a name and a description.
    pub fn of(note: &str) -> Option<Self> {
        let note = with_plain_ends(note);
        let (front, _) = parts(&note)?;
        let field = |wanted: &str| {
            front
                .iter()
                .filter_map(|line| line.split_once(':'))
                .find(|(key, _)| key.trim().to_lowercase() == wanted)
                .map(|(_, value)| without_quotes(value.trim()).to_owned())
                .filter(|value| !value.is_empty())
        };
        Some(Self {
            name: field("name")?,
            description: field("description")?,
            kind: field("type"),
            source: field("source"),
        })
    }

    /// Whether it says so. Whether it is one, only [`crate::Note::is_rule`] knows.
    pub(crate) fn claims_rule(&self) -> bool {
        self.kind
            .as_ref()
            .is_some_and(|kind| kind.to_lowercase() == "rule")
    }
}

/// The lines of the front matter and the text after it.
fn parts(note: &str) -> Option<(Vec<&str>, &str)> {
    let mut rest = note.strip_prefix("---\n")?;
    let mut front = Vec::new();
    loop {
        let (line, after) = rest.split_once('\n').unwrap_or((rest, ""));
        if line.trim() == "---" {
            return Some((front, after));
        }
        if after.is_empty() {
            return None;
        }
        front.push(line);
        rest = after;
    }
}

fn without_quotes(value: &str) -> &str {
    for mark in ['"', '\''] {
        if let Some(inside) = value
            .strip_prefix(mark)
            .and_then(|value| value.strip_suffix(mark))
        {
            return inside;
        }
    }
    value
}

/// With `\n` at the end of each line, also when Windows wrote it.
pub(crate) fn with_plain_ends(text: &str) -> String {
    text.replace("\r\n", "\n")
}

/// A note's text after its front matter.
pub fn body(note: &str) -> String {
    let note = with_plain_ends(note);
    match parts(&note) {
        Some((_, body)) => body.to_owned(),
        None => note,
    }
}

/// A note with this name and description. Other lines of `old`'s front matter stay, such as the words a rule rests on.
pub fn compose(
    name: &str,
    description: &str,
    is_rule: bool,
    body: &str,
    old: Option<&str>,
) -> String {
    let flat = |text: &str| text.replace(['\n', '\r'], " ").trim().to_owned();
    let mut note = format!(
        "---\nname: {}\ndescription: {}\n",
        flat(name),
        flat(description)
    );
    if is_rule {
        note += "type: rule\n";
    }
    let old = old.map(with_plain_ends);
    if let Some((front, _)) = old.as_deref().and_then(parts) {
        for line in front {
            let key = line
                .split(':')
                .next()
                .unwrap_or_default()
                .trim()
                .to_lowercase();
            if !line.trim().is_empty() && !["name", "description", "type"].contains(&key.as_str()) {
                note += line;
                note.push('\n');
            }
        }
    }
    note += "---\n";
    note += body;
    if !body.is_empty() && !body.ends_with('\n') {
        note.push('\n');
    }
    note
}

/// What a note starts with, without the marks of a heading or a list: its description when nobody wrote one.
pub fn start_line(body: &str) -> String {
    static MARKS: LazyLock<Regex> = LazyLock::new(|| pattern(r"^\s*(?:(?:#{1,6}|[\-*>])\s+)+"));
    let Some(first) = body.lines().find(|line| {
        !line
            .trim_matches(['#', '-', '*', '>', ' ', '\t'])
            .is_empty()
    }) else {
        return one_line(body, MAX_DESCRIPTION_CHARACTERS);
    };
    // Only marks before the words: "-18 °C" and "C#" say something.
    let line = MARKS.replace(first, "");
    let line = line.trim();
    let line = line
        .strip_prefix("**")
        .and_then(|line| line.strip_suffix("**"))
        .filter(|line| !line.is_empty())
        .unwrap_or(line);
    one_line(line, MAX_DESCRIPTION_CHARACTERS)
}

/// `text` on one line, without what can't be seen, cut to `limit` characters.
pub(crate) fn one_line(text: &str, limit: usize) -> String {
    static UNSEEN: LazyLock<Regex> = LazyLock::new(|| pattern(r"[\p{Cc}\p{Cf}\p{Zl}\p{Zp}]"));
    // A character can be many bytes long, but not in anything a person reads.
    let head: String = text.chars().take(limit * 16).collect();
    let seen = UNSEEN.replace_all(&head, " ");
    let flat = seen.split_whitespace().collect::<Vec<_>>().join(" ");
    if characters(&flat) <= limit {
        return flat;
    }
    let kept: String = flat.graphemes(true).take(limit - 1).collect();
    kept + "…"
}

/// As a person counts them.
pub(crate) fn characters(text: &str) -> usize {
    text.graphemes(true).count()
}

pub(crate) fn line_count(text: &str) -> usize {
    let text = text.strip_suffix('\n').unwrap_or(text);
    if text.is_empty() {
        0
    } else {
        text.split('\n').count()
    }
}

/// The index's line for a note.
pub(crate) fn index_line(file: &str, front: &Front) -> String {
    // Brackets in a name can't make the line point at another note.
    let name = front.name.replace('[', "(").replace(']', ")");
    format!("- [{name}]({file}): {}", front.description)
}

/// Whether an index line is the one of `file`: by its first link, for a description can hold another.
pub(crate) fn is_line_of(line: &str, file: &str) -> bool {
    line.starts_with("- [")
        && line
            .split_once("](")
            .and_then(|(_, link)| link.strip_prefix(file))
            .is_some_and(|rest| rest.starts_with(')'))
}

pub(crate) fn lines_of<'a>(index: &'a str, file: &str) -> Vec<&'a str> {
    index
        .split('\n')
        .filter(|line| is_line_of(line, file))
        .collect()
}
