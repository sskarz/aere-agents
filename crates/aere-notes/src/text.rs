//! How a note and the index are written.

use std::sync::LazyLock;

use regex::Regex;
use unicode_segmentation::UnicodeSegmentation;

use crate::{
    MAX_DESCRIPTION_CHARACTERS,
    checks::{hidden, pattern},
};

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
        let note = plain(note);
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

/// With `\n` at the end of each line and no byte order mark, also when Windows wrote it.
pub(crate) fn plain(text: &str) -> String {
    text.strip_prefix('\u{FEFF}')
        .unwrap_or(text)
        .replace("\r\n", "\n")
}

/// Every `type:` in the front matter. Also when it isn't good enough for [`Front::of`]: a person writes these by hand.
pub(crate) fn kinds(note: &str) -> Vec<String> {
    let note = plain(note);
    let mut lines = note.trim_start().lines().map(str::trim);
    if lines.next() != Some("---") {
        return Vec::new();
    }
    lines
        .take_while(|line| *line != "---")
        .filter_map(|line| line.split_once(':'))
        .filter(|(key, _)| without_quotes(key.trim()).eq_ignore_ascii_case("type"))
        .map(|(_, value)| without_quotes(value.trim()).to_lowercase())
        .collect()
}

/// Whether the note calls itself one. What agents can't change goes by it too, whoever wrote it there.
pub fn says_rule(note: &str) -> bool {
    kinds(note).iter().any(|kind| kind == "rule")
}

/// A note's text after its front matter.
pub fn body(note: &str) -> String {
    let note = plain(note);
    match parts(&note) {
        Some((_, body)) => body.to_owned(),
        None => note,
    }
}

/// A note with this name and description. Other lines of `old`'s front matter stay, such as the words a rule rests on. Not in one
/// that becomes a rule: whoever makes it one was shown its name, its description and its text.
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
    let old = old.filter(|old| !is_rule || says_rule(old)).map(plain);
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

/// Whether a description came from the text by itself, so that it follows when the text changes.
pub fn is_start_line(description: &str, body: &str) -> bool {
    let start = start_line(body);
    description == start || description == without_quotes(&start)
}

/// The same for a whole `note`, which goes by its name while it has no text.
pub(crate) fn came_from(description: &str, note: &str) -> bool {
    let text = body(note);
    if !text.trim().is_empty() {
        return is_start_line(description, &text);
    }
    Front::of(note).is_some_and(|front| is_start_line(description, &front.name))
}

/// `text` on one line, without what can't be seen, cut to `limit` characters.
pub(crate) fn one_line(text: &str, limit: usize) -> String {
    // A character can be many bytes long, but not in anything a person reads.
    let head: String = text.chars().take(limit * 16).collect();
    let mut seen = String::new();
    let mut end = 0;
    for found in hidden(&head) {
        seen += &head[end..found.start()];
        seen.push(' ');
        end = found.end();
    }
    seen += &head[end..];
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

/// Whether an index line is the one of `file`: by its first link, for a description can hold another. Names that differ only in
/// case are one file.
pub(crate) fn is_line_of(line: &str, file: &str) -> bool {
    let line = line.trim_start();
    let Some(line) = line.strip_prefix(['-', '*', '+']) else {
        return false;
    };
    let (line, file) = (line.trim_start().to_lowercase(), file.to_lowercase());
    line.starts_with('[')
        && line
            .split_once("](")
            .map(|(_, link)| link.strip_prefix("./").unwrap_or(link))
            .and_then(|link| link.strip_prefix(&file))
            .is_some_and(|rest| rest.starts_with(')'))
}

/// Whether it is a line of the index for a note, whichever.
pub(crate) fn is_entry(line: &str) -> bool {
    let line = line.trim_start().strip_prefix(['-', '*', '+']);
    line.is_some_and(|line| line.trim_start().starts_with('[') && line.contains("]("))
}

/// All lines that name `file`, in a link or not.
pub(crate) fn lines_with<'a>(index: &'a str, file: &str) -> Vec<&'a str> {
    let file = file.to_lowercase();
    let names = |line: &&str| {
        let line = line.to_lowercase();
        line.match_indices(&file).any(|(at, _)| {
            // Not the end of a longer name.
            let before = line[..at].chars().next_back();
            before.is_none_or(|c| !c.is_alphanumeric() && !"-_.".contains(c))
        })
    };
    index.split('\n').filter(names).collect()
}
