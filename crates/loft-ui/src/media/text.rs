// Changed for Aere Agents: new here.
//! Takes the pictures, videos and sounds an answer names, `![words](address)`, out of its Markdown: each stands under the text it was
//! written in, neighbours together. What is left in their place is a comment that only [`read`] understands, one line in the same list
//! or quote.

use super::Named;
use std::borrow::Cow;

/// Of one answer; the rest stays text.
const MOST: usize = 40;
const MOST_WORDS: usize = 300;
/// A line of openers that never close isn't read to its end again and again.
const MOST_MISSED: usize = 8;
const STARTS: &str = "<!--aere-media ";
const ENDS: &str = "-->";

/// `text` with its pictures set apart.
pub(crate) fn set_apart(text: &str) -> Cow<'_, str> {
    if !text.contains("![") && !text.contains("<img") {
        return text.into();
    }
    let mut made = Made::default();
    let mut left = MOST;
    // The mark a block of code began with.
    let mut fence: Option<(u8, usize)> = None;
    let (mut is_paragraph, mut is_table, mut is_list) = (false, false, false);
    let mut lines = text.split_inclusive('\n').peekable();
    while let Some(line) = lines.next() {
        let place = Place::of(line);
        let rest = &line[place.at..];
        let words = rest.trim_end();
        let mark = fence_of(words);
        if let Some((mark, length)) = fence {
            let closes =
                |(other, long): (u8, usize)| other == mark && long >= length && words.len() == long;
            fence = fence.filter(|_| !fence_of(words).is_some_and(closes));
            made.push(line);
            continue;
        }
        if words.is_empty() && !place.is_item {
            made.blank(line);
            (is_paragraph, is_table) = (false, false);
            continue;
        }
        let indent = line.len() - line.trim_start().len();
        is_list = place.is_item || (is_list && (is_paragraph || indent >= 2));
        let is_code = !is_list && !is_paragraph && indent >= 4;
        let goes_on = is_paragraph && !place.is_item && !starts_block(words);
        if mark.is_some() || is_code {
            fence = mark.filter(|_| !is_code);
            is_paragraph = false;
            made.end();
            made.push(line);
            continue;
        }
        if !goes_on {
            let below = lines.peek().map(|below| &below[Place::of(below).at..]);
            is_table = words.contains('|') && below.is_some_and(is_table_line);
        }
        let taken = match picture_tag(words) {
            Some(one) if left > 0 => {
                left -= 1;
                Some((String::new(), vec![one]))
            }
            _ => take(words, &mut left, is_table),
        };
        is_paragraph = !words.starts_with('#');
        match taken {
            None => {
                if !goes_on {
                    made.end();
                }
                made.push(line);
            }
            // Nothing else: it stands in the place of the line, with what stands above it.
            Some((text, found)) if text.is_empty() && !found.is_empty() => {
                let prefix = if goes_on { place.under } else { place.beside };
                made.add(prefix, found);
                is_paragraph = goes_on;
            }
            Some((text, found)) => {
                if !goes_on {
                    made.end();
                }
                made.push(&line[..place.at]);
                made.push(&text);
                made.push(&line[place.at + words.len()..]);
                if !found.is_empty() {
                    made.is_under_table |= is_table;
                    made.add(place.under, found);
                }
            }
        }
    }
    made.end();
    made.out.into()
}

/// What is written so far.
#[derive(Default)]
struct Made {
    out: String,
    /// Pictures that stand under what comes last, and before what they stand; the empty lines after it.
    waiting: Option<(String, Vec<Named>)>,
    blanks: String,
    is_under_table: bool,
}

impl Made {
    fn push(&mut self, text: &str) {
        self.out.push_str(text);
    }

    fn blank(&mut self, line: &str) {
        let to = match self.waiting {
            Some(_) => &mut self.blanks,
            None => &mut self.out,
        };
        to.push_str(line);
    }

    fn add(&mut self, prefix: String, found: Vec<Named>) {
        let (_, all) = self.waiting.get_or_insert_with(|| (prefix, Vec::new()));
        all.extend(found);
    }

    /// The block they stand under ended.
    fn end(&mut self) {
        let is_under_table = std::mem::take(&mut self.is_under_table);
        let Some((prefix, found)) = self.waiting.take() else {
            return;
        };
        if !self.out.is_empty() && !self.out.ends_with('\n') {
            self.out.push('\n');
        }
        if is_under_table {
            // (Else it would be one more row.)
            self.out.push_str(prefix.trim_end());
            self.out.push('\n');
        }
        self.out.push_str(&prefix);
        self.out.push_str(&written(&found));
        self.out.push('\n');
        self.out.push_str(&std::mem::take(&mut self.blanks));
    }
}

/// The lists and quotes a line stands in.
struct Place {
    /// Where its own text begins.
    at: usize,
    /// What a block under this line begins with, and one that stands instead of its list item.
    under: String,
    beside: String,
    is_item: bool,
}

impl Place {
    fn of(line: &str) -> Self {
        let bytes = line.trim_end_matches(['\n', '\r']).as_bytes();
        let mut place = Self {
            at: 0,
            under: String::new(),
            beside: String::new(),
            is_item: false,
        };
        loop {
            let from = place.at;
            while matches!(bytes.get(place.at), Some(b' ' | b'\t')) {
                place.at += 1;
            }
            place.under.push_str(&line[from..place.at]);
            let rest = &bytes[place.at..];
            if rest.first() == Some(&b'>') {
                place.under.push('>');
                place.at += 1;
                if rest.get(1) == Some(&b' ') {
                    place.under.push(' ');
                    place.at += 1;
                }
                if !place.is_item {
                    place.beside.clone_from(&place.under);
                }
                continue;
            }
            if !place.is_item {
                place.beside.clone_from(&place.under);
            }
            let Some(mark) = item_mark(rest) else {
                return place;
            };
            place.is_item = true;
            place.under.extend(std::iter::repeat_n(' ', mark));
            place.at += mark;
        }
    }
}

/// How long the mark of a list item is that `text` begins with, with the space after it.
fn item_mark(text: &[u8]) -> Option<usize> {
    let digits = text.iter().take_while(|c| c.is_ascii_digit()).count();
    let mark = match (digits, text.get(digits)?) {
        (0, b'-' | b'*' | b'+') => 1,
        (1..=9, b'.' | b')') => digits + 1,
        _ => return None,
    };
    let rest = &text[mark..];
    let is_rule = digits == 0 && rest.iter().all(|c| [text[0], b' '].contains(c));
    let has_text = matches!(rest.first(), Some(b' ')) && !rest.trim_ascii().is_empty();
    (has_text && !is_rule).then_some(mark + 1)
}

fn fence_of(text: &str) -> Option<(u8, usize)> {
    let mark = *text
        .as_bytes()
        .first()
        .filter(|c| matches!(c, b'`' | b'~'))?;
    let length = text.bytes().take_while(|c| *c == mark).count();
    let is_fence = length >= 3 && !(mark == b'`' && text[length..].contains('`'));
    is_fence.then_some((mark, length))
}

/// Whether a line with this text ends the paragraph above it.
fn starts_block(text: &str) -> bool {
    text.starts_with(['#', '<'])
        || (text.len() >= 3 && text.bytes().all(|c| matches!(c, b'*' | b'_')))
}

/// The line under a table's first: `|---|:-:|`.
fn is_table_line(text: &str) -> bool {
    let text = text.trim();
    text.contains('-') && text.bytes().all(|c| matches!(c, b'|' | b'-' | b':' | b' '))
}

/// `text` without its pictures, and the pictures; `None` if nothing in it is changed. Not in `code`, and not `\![escaped]`. One that can't
/// be read, or is too many, is left as it is written. In a table a cell keeps the words.
fn take(text: &str, left: &mut usize, keeps_words: bool) -> Option<(String, Vec<Named>)> {
    if !text.contains("![") {
        return None;
    }
    let (mut out, mut found) = (String::with_capacity(text.len()), Vec::new());
    let mut misses = 0;
    let bytes = text.as_bytes();
    let mut at = 0;
    while at < bytes.len() {
        let end = match bytes[at] {
            b'\\' => next_char(text, at + 1),
            b'`' => after_code(bytes, at),
            b'!' | b'[' => {
                let may_be = *left > 0 && misses < MOST_MISSED;
                if let Some((one, end)) = may_be.then(|| picture_at(text, at)).flatten() {
                    *left -= 1;
                    if keeps_words {
                        out.push_str(&one.words);
                    }
                    found.push(one);
                    at = end;
                    // The spaces round it become one.
                    if !keeps_words && (out.is_empty() || out.ends_with([' ', '\t'])) {
                        at += bytes[at..].iter().take_while(|c| **c == b' ').count();
                    }
                    continue;
                }
                if bytes[at..].starts_with(b"![") {
                    misses += 1;
                    out.push_str("!\\[");
                    at += 2;
                    continue;
                }
                at + 1
            }
            _ => next_char(text, at),
        };
        out.push_str(&text[at..end]);
        at = end;
    }
    let out = if keeps_words { &out } else { out.trim() };
    Some((out.to_owned(), found))
}

fn next_char(text: &str, at: usize) -> usize {
    let rest = text.get(at..).unwrap_or_default();
    at.min(text.len()) + rest.chars().next().map_or(0, char::len_utf8)
}

/// Where the code that begins at `at` ends; without an end only its marks count.
fn after_code(bytes: &[u8], at: usize) -> usize {
    let run = |at: usize| bytes[at..].iter().take_while(|c| **c == b'`').count();
    let length = run(at);
    let mut end = at + length;
    while end < bytes.len() {
        match run(end) {
            0 => end += 1,
            here if here == length => return end + here,
            here => end += here,
        }
    }
    at + length
}

/// `![words](address "title")` or `[![words](picture)](address)` at `at`, and the place after it.
fn picture_at(text: &str, at: usize) -> Option<(Named, usize)> {
    let bytes = text.as_bytes();
    if bytes[at..].starts_with(b"[![") {
        let (mut one, end) = picture_at(text, at + 1)?;
        let end = (bytes.get(end) == Some(&b']')).then_some(end + 1)?;
        let (link, end) = address(text, end)?;
        one.link = Some(link);
        return Some((one, end));
    }
    if !bytes[at..].starts_with(b"![") {
        return None;
    }
    let close = closing(bytes, at + 1, b'[', b']')?;
    let (target, end) = address(text, close + 1)?;
    let words = text[at + 2..close].trim();
    let one = Named {
        target,
        words: words.chars().take(MOST_WORDS).collect(),
        link: None,
    };
    Some((one, end))
}

/// The address in the brackets at `at`, without its title, and the place after them.
fn address(text: &str, at: usize) -> Option<(String, usize)> {
    let bytes = text.as_bytes();
    if bytes.get(at) != Some(&b'(') {
        return None;
    }
    let inner = text[at + 1..].trim_start_matches(' ');
    // Codex writes a path between `<` and `>`, so that it can have spaces.
    if let Some(inner) = inner.strip_prefix('<') {
        let close = inner.find('>')?;
        let bracket = close + inner[close..].find(')')?;
        let end = text.len() - inner.len() + bracket + 1;
        return Some((inner[..close].to_owned(), end)).filter(|(found, _)| !found.is_empty());
    }
    let close = closing(bytes, at, b'(', b')')?;
    let mut found = text[at + 1..close].trim();
    for quote in ['"', '\''] {
        let titled = found.strip_suffix(quote);
        let start = titled.and_then(|t| t.rfind(&format!(" {quote}")));
        if let Some(start) = start {
            found = found[..start].trim();
            break;
        }
    }
    (!found.is_empty()).then(|| (found.to_owned(), close + 1))
}

/// The bracket that closes the one at `at`.
fn closing(bytes: &[u8], at: usize, open: u8, close: u8) -> Option<usize> {
    let mut depth = 0;
    let mut at = at;
    while let Some(&here) = bytes.get(at) {
        if here == b'\\' {
            at += 1;
        } else if here == open {
            depth += 1;
        } else if here == close {
            depth -= 1;
            if depth == 0 {
                return Some(at);
            }
        }
        at += 1;
    }
    None
}

/// A line that is one `<img …>` tag.
fn picture_tag(text: &str) -> Option<Named> {
    let lower = text.to_ascii_lowercase();
    if !lower.starts_with("<img ") || !text.ends_with('>') || text[1..].contains('<') {
        return None;
    }
    let says = |name: &str| {
        let at = lower.find(&format!(" {name}="))? + name.len() + 2;
        let rest = &text[at..];
        let quote = rest.chars().next().filter(|c| matches!(c, '"' | '\''))?;
        let said = &rest[1..1 + rest[1..].find(quote)?];
        Some(said.replace("&quot;", "\"").replace("&amp;", "&"))
    };
    let words = says("alt").unwrap_or_default();
    Some(Named {
        target: says("src").filter(|target| !target.is_empty())?,
        words: words.trim().chars().take(MOST_WORDS).collect(),
        link: None,
    })
}

/// (In JSON a sign can be written as its number, so nothing in it ends the comment.)
fn written(found: &[Named]) -> String {
    let found = serde_json::to_string(found).unwrap_or_default();
    let found = found.replace('-', "\\u002d").replace('>', "\\u003e");
    format!("{STARTS}{found}{ENDS}")
}

/// What [`set_apart`] left in the place of pictures.
pub(super) fn read(comment: &str) -> Option<Vec<Named>> {
    let found = comment.trim().strip_prefix(STARTS)?.strip_suffix(ENDS)?;
    let mut found: Vec<Named> = serde_json::from_str(found).ok()?;
    found.truncate(MOST);
    Some(found)
}

/// An answer as the person copies it: a picture that is written into it whole is left as its words.
pub(crate) fn to_copy(text: &str) -> Cow<'_, str> {
    if !text.contains("](data:") {
        return text.into();
    }
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find("![") {
        let is_whole = |(one, _): &(Named, usize)| super::is_data(&one.target);
        // (One line of it: a picture's address has no other.)
        let line = &rest[at..rest[at..].find('\n').map_or(rest.len(), |end| at + end)];
        let (words, end) = match picture_at(line, 0).filter(is_whole) {
            Some((one, end)) => (one.words, end),
            None => ("![".to_owned(), 2),
        };
        out.push_str(&rest[..at]);
        out.push_str(&words);
        rest = &rest[at + end..];
    }
    out.push_str(rest);
    out.into()
}
