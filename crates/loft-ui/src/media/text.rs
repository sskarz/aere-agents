// Changed for Aere Agents: new here.
//! Takes the pictures, videos and sounds an answer names, `![words](address)`, out of its Markdown: each stands under the text it was
//! written in, neighbours together. What is left in their place is a comment that only [`read`] understands, one line in the same list
//! or quote. An agent can't write one: a number that changes with each start of the app stands in it. Where paragraphs, tables and code
//! are says the parser that the text views use.

use super::Named;
use markdown::mdast::Node;
use std::borrow::Cow;
use std::ops::Range;
use std::sync::LazyLock;

/// Of one answer; the rest stays text.
const MOST: usize = 40;
const MOST_WORDS: usize = 300;
/// A line of openers that never close isn't read to its end again and again.
const MOST_MISSED: usize = 8;
/// The parser's time grows with the square of these, so more of them in one paragraph would hold the window.
const MOST_OPENED: usize = 2_000;
const MOST_MARKS: usize = 5_000;
const MOST_COMMENTS: usize = 200;
const MOST_LINES: usize = 2_000;
/// In the whole answer.
const MOST_LINES_IN_ALL: usize = 10_000;
const FURTHEST_IN: usize = 200;
/// One block that is longer isn't read again with each word that comes.
const MOST_AT_ONCE: usize = 16 * 1024;
/// Quotes and lists in one another.
const MOST_DEEP: usize = 32;
static STARTS: LazyLock<String> =
    LazyLock::new(|| format!("<!--aere-media-{} ", uuid::Uuid::new_v4().simple()));
const ENDS: &str = "-->";

/// `text` with its pictures set apart.
pub(crate) fn set_apart(text: &str) -> Cow<'_, str> {
    match has_pictures(text) {
        true => Growing::default().read(text).into(),
        false => text.into(),
    }
}

fn has_pictures(text: &str) -> bool {
    text.contains("![") || text.contains("<img")
}

/// An answer while it is written: only its last block is read again when more comes, nothing before that can change.
#[derive(Default)]
pub(crate) struct Growing {
    /// How the answer begins, as far as it is read for good, and what is left of that.
    begins: String,
    so_far: SoFar,
    /// How long the answer was when it was last read.
    length: usize,
}

impl Growing {
    /// `text` so far, with its pictures set apart. Those of the last block come with what follows it, so that what is written goes on where
    /// it was. `None`: it stays as it was, a block this long is read again only when there is a good part more of it.
    pub(crate) fn grows<'a>(&mut self, text: &'a str) -> Option<Cow<'a, str>> {
        if !has_pictures(text) {
            return Some(text.into());
        }
        let last = text.len().saturating_sub(self.begins.len());
        if last > MOST_AT_ONCE && self.length <= text.len() && text.len() < self.length + last / 16
        {
            return None;
        }
        self.length = text.len();
        Some(self.made(text, true).into())
    }

    /// How much of `text` is read again with what comes next.
    #[cfg(test)]
    pub(super) fn last(&self, text: &str) -> usize {
        text.len() - self.begins.len()
    }

    /// `text`, which is whole.
    pub(super) fn read(&mut self, text: &str) -> String {
        self.made(text, false)
    }

    fn made(&mut self, text: &str, is_growing: bool) -> String {
        if !text.starts_with(&self.begins) {
            (self.begins, self.so_far) = Default::default();
        }
        let text = &text[self.begins.len()..];
        let mut made = Made {
            text,
            done: 0,
            so_far: self.so_far.clone(),
        };
        if has_pictures(text) && is_too_much(text) {
            made.end();
            made.so_far.out.push_str(&text.replace("![", "!\\["));
            return made.so_far.out;
        }
        if has_pictures(text) {
            let nodes = parsed(text);
            let mut last_ones = &nodes[..];
            if let [before @ .., last] = &nodes[..]
                && !before.is_empty()
                && let Some(last) = range(last)
                // (A line that isn't whole yet can still go on what stands above it: `*`, then `**so**`.)
                && text[last.start..].contains('\n')
            {
                made.blocks(before, 0);
                made.up_to_block(text[..last.start].rfind('\n').map_or(0, |end| end + 1));
                self.begins.push_str(&text[..made.done]);
                self.so_far = made.so_far.clone();
                last_ones = &nodes[before.len()..];
            }
            made.blocks(last_ones, 0);
        }
        made.up_to(text.len());
        if !is_growing {
            made.end();
        }
        made.so_far.out
    }
}

/// Whether the parser would take long over it. (No answer that somebody reads is like that.)
fn is_too_much(text: &str) -> bool {
    let (mut lines, mut opened, mut marks, mut comments) = (0, 0, 0, 0);
    text.split('\n').enumerate().any(|(n, line)| {
        if n > MOST_LINES_IN_ALL {
            return true;
        }
        let words = line.trim_start();
        if words.is_empty() {
            (lines, opened, marks, comments) = (0, 0, 0, 0);
            return false;
        }
        lines += 1;
        opened += line.bytes().filter(|c| *c == b'[').count();
        marks += line.bytes().filter(|c| matches!(c, b'*' | b'_')).count();
        comments += line.matches("<!").count() + line.matches("<?").count();
        lines > MOST_LINES
            || opened > MOST_OPENED
            || marks > MOST_MARKS
            || comments > MOST_COMMENTS
            || line.len() - words.len() > FURTHEST_IN
            || is_deep(line)
    })
}

/// Whether more quotes and lists begin in this line than anybody writes.
fn is_deep(line: &str) -> bool {
    let is_mark = |word: &str| {
        let digits = word.trim_end_matches(['.', ')']);
        matches!(word, "-" | "*" | "+")
            || word.starts_with('>')
            || digits.len() < word.len() && digits.bytes().all(|c| c.is_ascii_digit())
    };
    let marks = line
        .split_ascii_whitespace()
        .take_while(|word| is_mark(word));
    let quotes = |word: &str| word.bytes().take_while(|c| *c == b'>').count().max(1);
    marks.map(quotes).sum::<usize>() > MOST_DEEP
}

fn parsed(text: &str) -> Vec<Node> {
    match markdown::to_mdast(text, &options()) {
        Ok(Node::Root(root)) => root.children,
        _ => Vec::new(),
    }
}

/// Those of gpui-kit's text views (`parse_options` there).
fn options() -> markdown::ParseOptions {
    let mut options = markdown::ParseOptions::gfm();
    options.constructs.math_text = true;
    options.constructs.math_flow = true;
    options
}

/// Where `node` is written.
fn range(node: &Node) -> Option<Range<usize>> {
    let at = node.position()?;
    Some(at.start.offset..at.end.offset)
}

struct Made<'a> {
    text: &'a str,
    /// How much of it is written.
    done: usize,
    so_far: SoFar,
}

/// What is written.
#[derive(Clone)]
struct SoFar {
    out: String,
    waiting: Option<Waiting>,
    /// How many more may stand in the answer.
    left: usize,
    /// How many came before, in the whole answer.
    before: usize,
}

impl Default for SoFar {
    fn default() -> Self {
        Self {
            out: String::new(),
            waiting: None,
            left: MOST,
            before: 0,
        }
    }
}

/// Pictures that stand under what comes last, and before what they stand; the empty lines after it.
#[derive(Clone)]
struct Waiting {
    /// `None`: their line has begun.
    prefix: Option<String>,
    found: Vec<Named>,
    blanks: String,
    /// They would be a part of what stands above them.
    is_after_blank: bool,
}

/// A block without its pictures.
#[derive(Default)]
struct Read {
    /// Those before its first word.
    above: Vec<Named>,
    rest: String,
    under: Vec<Named>,
}

impl Made<'_> {
    fn blocks(&mut self, nodes: &[Node], depth: usize) {
        if depth > MOST_DEEP {
            return;
        }
        for node in nodes {
            match node {
                // One that is nothing but a picture is no item.
                Node::ListItem(item) if item.children.len() == 1 && item.checked.is_none() => {
                    let one = &item.children[0];
                    if !self.block(one, range(node).map(|item| item.start)) {
                        self.blocks(&item.children, depth + 1);
                    }
                }
                _ if self.block(node, None) => {}
                _ => {
                    if let Some(children) = node.children() {
                        self.blocks(children, depth + 1);
                    }
                }
            }
        }
    }

    /// Sets the pictures of `node` apart if it is a block of words; `false` if it isn't one. `item`: where the list item begins that it
    /// is all of.
    fn block(&mut self, node: &Node, item: Option<usize>) -> bool {
        let is_table = matches!(node, Node::Table(_));
        let is_heading = matches!(node, Node::Heading(_));
        let is_words = is_table || is_heading || matches!(node, Node::Paragraph(_));
        if !is_words && !matches!(node, Node::Html(_)) {
            return false;
        }
        let Some(mut at) = range(node).filter(|at| at.start >= self.done) else {
            return true;
        };
        // (A tab can belong to its list by half.)
        let own = self.text.get(at.clone()).unwrap_or_default();
        at.start += own.len() - own.trim_start_matches([' ', '\t']).len();
        let Some(own) = self.text.get(at.clone()) else {
            return true;
        };
        let read = match node {
            Node::Html(html) => only_pictures(&html.value)
                .filter(|found| found.len() <= self.so_far.left)
                .map(|above| {
                    self.so_far.left -= above.len();
                    Read {
                        above,
                        ..Read::default()
                    }
                }),
            _ => {
                let mut codes = Vec::new();
                codes_in(node, 0, &mut codes);
                let own = Own {
                    text: own,
                    at: at.start,
                    codes: &codes,
                };
                read_block(own, is_table, is_heading, &mut self.so_far.left)
            }
        };
        let Some(read) = read else {
            return true;
        };
        let line = self.text[..at.start].rfind('\n').map_or(0, |end| end + 1);
        let start = match item {
            Some(item) if read.rest.is_empty() && item >= line => item,
            _ => at.start,
        };
        let under = under(&self.text[line..start]);
        let has_words = !read.rest.is_empty();
        if !read.above.is_empty() {
            self.stands_at(start, &under, read.above);
        } else {
            self.up_to(start);
        }
        self.done = at.end;
        if has_words {
            if self.so_far.waiting.is_some() {
                self.end();
                self.so_far.out.push_str(&under);
            }
            self.so_far.out.push_str(&read.rest);
        }
        if !read.under.is_empty() {
            let is_html = |line: &str| line.trim_start_matches([' ', '\t', '>']).starts_with('<');
            self.so_far.waiting = Some(Waiting {
                prefix: Some(under),
                found: read.under,
                blanks: String::new(),
                is_after_blank: is_table || read.rest.lines().any(is_html),
            });
        }
        // The end of its line is written with them.
        if self.so_far.waiting.is_some() {
            let after = &self.text[self.done..];
            let line = after.trim_start_matches([' ', '\t', '\r']);
            if line.starts_with('\n') {
                self.done += after.len() - line.len() + 1;
            }
        }
        true
    }

    /// `found` stand in the place of the words that begin at `start`: with those that wait right above.
    fn stands_at(&mut self, start: usize, under: &str, found: Vec<Named>) {
        let between = &self.text[self.done..start];
        let (lines, line) = between.split_at(between.rfind('\n').map_or(0, |end| end + 1));
        if let Some(waiting) = &mut self.so_far.waiting
            && is_blank(between)
            && waiting.prefix.as_deref() == Some(under)
        {
            waiting.blanks.push_str(lines);
            waiting.found.extend(found);
            self.done = start;
            return;
        }
        self.up_to(start - line.len());
        self.end();
        let begins = !is_blank(line);
        if begins {
            self.so_far.out.push_str(line);
        }
        self.done = start;
        self.so_far.waiting = Some(Waiting {
            prefix: (!begins).then(|| under.to_owned()),
            found,
            blanks: String::new(),
            is_after_blank: false,
        });
    }

    fn up_to(&mut self, at: usize) {
        if at > self.done {
            self.end();
            self.so_far.out.push_str(&self.text[self.done..at]);
            self.done = at;
        }
    }

    /// The block they stand under ended.
    fn end(&mut self) {
        let Some(waiting) = self.so_far.waiting.take() else {
            return;
        };
        if let Some(prefix) = &waiting.prefix {
            if !self.so_far.out.is_empty() && !self.so_far.out.ends_with('\n') {
                self.so_far.out.push('\n');
            }
            if waiting.is_after_blank {
                self.so_far.out.push_str(prefix.trim_end());
                self.so_far.out.push('\n');
            }
            self.so_far.out.push_str(prefix);
        }
        self.so_far
            .out
            .push_str(&written(self.so_far.before, &waiting.found));
        self.so_far.before += waiting.found.len();
        self.so_far.out.push('\n');
        self.so_far.out.push_str(&waiting.blanks);
    }

    /// Up to the line at `at` that a block begins with: pictures in it can stand with those that wait.
    fn up_to_block(&mut self, at: usize) {
        let between = &self.text[self.done.min(at)..at];
        match &mut self.so_far.waiting {
            Some(waiting) if is_blank(between) => {
                waiting.blanks.push_str(between);
                self.done = self.done.max(at);
            }
            _ => self.up_to(at),
        }
    }
}

fn is_blank(text: &str) -> bool {
    text.bytes().all(|c| b" \t\r\n>".contains(&c))
}

/// Where code stands in the words of `node`.
fn codes_in(node: &Node, depth: usize, codes: &mut Vec<Range<usize>>) {
    if let Node::InlineCode(_) = node {
        codes.extend(range(node));
    } else if depth <= MOST_DEEP {
        let children = node.children().into_iter().flatten();
        children.for_each(|child| codes_in(child, depth + 1, codes));
    }
}

/// Where the code ends that `at` is in.
fn code_end(codes: &[Range<usize>], at: usize) -> Option<usize> {
    let code = codes[..codes.partition_point(|code| code.start <= at)].last()?;
    (at < code.end).then_some(code.end)
}

/// What a line under one that begins with `prefix` begins with, to stand in the same lists and quotes.
fn under(prefix: &str) -> String {
    // (The box of a task is a part of its words; a footnote's words stand four in.)
    let prefix = match prefix.rfind('[') {
        Some(note) if prefix[note..].starts_with("[^") => return " ".repeat(note + 4),
        Some(task) => &prefix[..task],
        None => prefix,
    };
    let mut under = String::new();
    for c in prefix.chars() {
        match c {
            '>' => under.push('>'),
            '\t' => under.extend(std::iter::repeat_n(' ', 4 - under.len() % 4)),
            _ => under.push(' '),
        }
    }
    under
}

/// The words of a block.
struct Own<'a> {
    text: &'a str,
    /// Where they begin.
    at: usize,
    /// Where code stands, as counted for `at`.
    codes: &'a [Range<usize>],
}

/// `None` if nothing in it changes.
fn read_block(own: Own, is_table: bool, is_heading: bool, left: &mut usize) -> Option<Read> {
    let Own {
        text: own,
        at: mut line_at,
        codes,
    } = own;
    let mut read = Read::default();
    let mut is_changed = false;
    // (The line under a heading's words.)
    let line = Some(own.trim_end().rfind('\n').map_or(0, |end| end + 1));
    let line = line.filter(|line| is_heading && *line > 0);
    let (own, line) = own.split_at(line.unwrap_or(own.len()));
    for line in own.split_inclusive('\n') {
        let words = line.trim_start_matches([' ', '\t', '>']);
        let words = if read.rest.is_empty() { line } else { words };
        let at = line.len() - words.len();
        let words = words.trim_end();
        let words_at = line_at + at;
        line_at += line.len();
        let tag = picture_tag(words).filter(|_| code_end(codes, words_at).is_none());
        let taken = match tag {
            Some(one) if *left > 0 => {
                *left -= 1;
                Some((String::new(), vec![one]))
            }
            _ => take(words, words_at, codes, left, is_table),
        };
        let is_first = read.rest.is_empty();
        // (`<br>` between pictures would begin a block of HTML, and it shows nothing.)
        if taken.is_none() && is_first && is_changed && is_only_tags(words) {
            continue;
        }
        let Some((text, found)) = taken else {
            // (What stood above it is gone.)
            match is_first && is_changed {
                true => {
                    let words = words.trim_start_matches([' ', '\t', '>']);
                    read.rest.push_str(&plainly(words));
                    read.rest
                        .push_str(&line[at + line[at..].trim_end().len()..]);
                }
                false => read.rest.push_str(line),
            }
            continue;
        };
        is_changed = true;
        if text.is_empty() {
            match is_first {
                true => read.above.extend(found),
                false => read.under.extend(found),
            }
            continue;
        }
        read.rest.push_str(&line[..at]);
        read.rest.push_str(&text);
        read.rest.push_str(&line[at + words.len()..]);
        read.under.extend(found);
    }
    if !read.rest.is_empty() {
        read.rest.push_str(line);
        let words = read.rest.trim_end_matches(['\n', '\r']).len();
        read.rest.truncate(words);
    }
    is_changed.then_some(read)
}

/// `<br>`, `</b></p>`: nothing in it shows.
fn is_only_tags(text: &str) -> bool {
    let mut left = text.trim_start();
    while let Some(tag) = left.strip_prefix('<') {
        // (`<me@example.com>` and `<https://b.com>` are links.)
        let name = tag.trim_start_matches('/');
        let after = name.trim_start_matches(|c: char| c.is_ascii_alphanumeric() || c == '-');
        let is_tag = after.len() < name.len() && after.starts_with(['>', '/', ' ', '\t']);
        let Some(end) = tag.find('>').filter(|_| is_tag) else {
            return false;
        };
        left = tag[end + 1..].trim_start();
    }
    left.is_empty()
}

/// The mark a block of code begins or ends with, and how long it is.
pub(crate) fn fence_of(text: &str) -> Option<(u8, usize)> {
    let mark = *text
        .as_bytes()
        .first()
        .filter(|c| matches!(c, b'`' | b'~'))?;
    let length = text.bytes().take_while(|c| *c == mark).count();
    let is_fence = length >= 3 && !(mark == b'`' && text[length..].contains('`'));
    is_fence.then_some((mark, length))
}

/// The pictures of a block of HTML that has nothing else to show: `<p align="center"><img …></p>`.
fn only_pictures(block: &str) -> Option<Vec<Named>> {
    if block.starts_with("<!--") {
        return None;
    }
    let (mut found, mut left) = (Vec::new(), block);
    while let Some(at) = left.find('<') {
        let end = at + left[at..].find('>')? + 1;
        if !left[..at].trim().is_empty() {
            return None;
        }
        found.extend(picture_tag(&left[at..end]));
        left = &left[end..];
    }
    (left.trim().is_empty() && !found.is_empty()).then_some(found)
}

/// `text` without its pictures, and the pictures; `None` if nothing in it is changed. Not in `code`, and not `\![escaped]`. One that can't
/// be read, or is too many, is left as it is written. In a table a cell keeps the words.
/// `text_at` and `codes` as in [`Own`].
fn take(
    text: &str,
    text_at: usize,
    codes: &[Range<usize>],
    left: &mut usize,
    keeps_words: bool,
) -> Option<(String, Vec<Named>)> {
    if !text.contains("![") {
        return None;
    }
    let (mut out, mut found) = (String::with_capacity(text.len()), Vec::new());
    let mut misses = 0;
    let bytes = text.as_bytes();
    let mut at = 0;
    while at < bytes.len() {
        if let Some(end) = code_end(codes, text_at + at) {
            let end = (end - text_at).min(text.len());
            out.push_str(&text[at..end]);
            at = end;
            continue;
        }
        let end = match bytes[at] {
            b'\\' => next_char(text, at + 1),
            b'!' | b'[' => {
                let may_be = *left > 0 && misses < MOST_MISSED;
                if let Some((one, end)) = may_be.then(|| picture_at(text, at)).flatten() {
                    *left -= 1;
                    if keeps_words {
                        out.push_str(&one.words);
                    }
                    found.push(one);
                    at = end;
                    // What stood round it alone goes too: `**![a](b)**`.
                    let marks = out
                        .bytes()
                        .rev()
                        .take_while(|c| matches!(c, b'*' | b'_'))
                        .count();
                    let marks = &out[out.len() - marks..];
                    if !keeps_words && !marks.is_empty() && text[at..].starts_with(marks) {
                        at += marks.len();
                        out.truncate(out.len() - marks.len());
                    }
                    if keeps_words {
                        continue;
                    }
                    // The spaces round it become one, and none beside a mark: `**So: ![a](b)**`.
                    let after = text[at..].trim_start_matches(['*', '_']);
                    let closes = after.len() < text.len() - at
                        && !after.starts_with(|c: char| c.is_alphanumeric());
                    if closes {
                        out.truncate(out.trim_end().len());
                    }
                    let unmarked = out.trim_end_matches(['*', '_']);
                    let opens = unmarked.is_empty()
                        || unmarked.len() < out.len() && unmarked.ends_with([' ', '\t']);
                    if opens || out.ends_with([' ', '\t']) {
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
    if keeps_words {
        return Some((out, found));
    }
    let out = out.trim();
    // A heading of nothing but pictures is none.
    if !found.is_empty() && (out.bytes().all(|c| c == b'#') || is_only_tags(out)) {
        return Some((String::new(), found));
    }
    let is_rule = out.bytes().all(|c| b"*_-= ".contains(&c));
    let is_new_start = !found.is_empty() && (is_rule || first_word(text) != first_word(out));
    Some((
        if is_new_start {
            plainly(out)
        } else {
            out.to_owned()
        },
        found,
    ))
}

fn first_word(text: &str) -> &str {
    text.split([' ', '\t']).next().unwrap_or_default()
}

/// `text`, which didn't begin its line, so that it is the start of no list, heading or line.
fn plainly(text: &str) -> String {
    let word = first_word(text);
    let is_of = |signs: &[u8]| word.bytes().all(|c| signs.contains(&c));
    let digits = word.bytes().take_while(u8::is_ascii_digit).count();
    let at = match word.as_bytes() {
        [] => return text.to_owned(),
        [b'>', ..] => 0,
        [b'-' | b'+' | b'*'] => 0,
        [b'#', ..] if word.len() <= 6 && is_of(b"#") => 0,
        [b'-', ..] if is_of(b"-") => 0,
        [b'=', ..] if is_of(b"=") => 0,
        [b'*' | b'_', ..] if text.bytes().all(|c| b"*_ ".contains(&c)) => 0,
        _ if fence_of(text).is_some() => 0,
        // `1.` is written `1\.`.
        [.., b'.' | b')'] if digits > 0 && digits + 1 == word.len() => digits,
        _ => return text.to_owned(),
    };
    format!("{}\\{}", &text[..at], &text[at..])
}

fn next_char(text: &str, at: usize) -> usize {
    let rest = text.get(at..).unwrap_or_default();
    at.min(text.len()) + rest.chars().next().map_or(0, char::len_utf8)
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
    let words = words.chars().take(MOST_WORDS).collect();
    Some((Named::new(target, words, None), end))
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
        let after = inner[close + 1..].trim_start();
        // (After it only a title.)
        let after = match after.chars().next()? {
            ')' => after,
            quote @ ('"' | '\'') => after[1..].split_once(quote)?.1.trim_start(),
            _ => return None,
        };
        let end = text.len() - after.strip_prefix(')')?.len();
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
    let words = words.trim().chars().take(MOST_WORDS).collect();
    let target = says("src").filter(|target| !target.is_empty())?;
    Some(Named::new(target, words, None))
}

/// (In JSON a sign can be written as its number, so nothing in it ends the comment.)
fn written(before: usize, found: &[Named]) -> String {
    let found = serde_json::to_string(&(before, found)).unwrap_or_default();
    let found = found.replace('-', "\\u002d").replace('>', "\\u003e");
    format!("{}{found}{ENDS}", *STARTS)
}

/// What [`set_apart`] left in the place of pictures: how many came before in the answer, and these.
pub(super) fn read(comment: &str) -> Option<(usize, Vec<Named>)> {
    let found = comment.trim().strip_prefix(&**STARTS)?;
    serde_json::from_str(found.strip_suffix(ENDS)?).ok()
}

/// An answer as the person copies it: a picture that is written into it whole is left as its words.
pub(crate) fn to_copy(text: &str) -> Cow<'_, str> {
    if !text.contains("data:") || !text.contains("![") || is_too_much(text) {
        return text.into();
    }
    let mut out = String::with_capacity(text.len());
    let done = whole(&parsed(text), text, 0, 0, &mut out);
    out.push_str(&text[done..]);
    out.into()
}

/// Goes through the blocks of words; what was written before the first is at `done`.
fn whole(nodes: &[Node], text: &str, done: usize, depth: usize, out: &mut String) -> usize {
    let mut done = done;
    for node in nodes {
        if matches!(node, Node::Paragraph(_) | Node::Heading(_) | Node::Table(_)) {
            let own = range(node).filter(|at| at.start >= done);
            if let Some((at, own)) = own.and_then(|at| Some((at.clone(), text.get(at)?))) {
                out.push_str(&text[done..at.start]);
                let mut codes = Vec::new();
                codes_in(node, 0, &mut codes);
                let mut line_at = at.start;
                for line in own.split_inclusive('\n') {
                    without_whole(line, line_at, &codes, out);
                    line_at += line.len();
                }
                done = at.end;
            }
        } else if let Some(children) = node.children().filter(|_| depth <= MOST_DEEP) {
            done = whole(children, text, done, depth + 1, out);
        }
    }
    done
}

fn without_whole(line: &str, line_at: usize, codes: &[Range<usize>], out: &mut String) {
    let bytes = line.as_bytes();
    let (mut at, mut misses) = (0, 0);
    while at < bytes.len() {
        if let Some(end) = code_end(codes, line_at + at) {
            let end = (end - line_at).min(line.len());
            out.push_str(&line[at..end]);
            at = end;
            continue;
        }
        let end = match bytes[at] {
            b'\\' => next_char(line, at + 1),
            b'!' if bytes[at..].starts_with(b"![") && misses < MOST_MISSED => {
                match picture_at(line, at) {
                    Some((one, end)) if super::is_data(&one.target) => {
                        out.push_str(&one.words);
                        at = end;
                        continue;
                    }
                    Some((_, end)) => end,
                    None => {
                        misses += 1;
                        at + 2
                    }
                }
            }
            _ => next_char(line, at),
        };
        out.push_str(&line[at..end]);
        at = end;
    }
}
