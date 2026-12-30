// Added for Aere Agents.
//! A document's Markdown as blocks: headings, paragraphs, lists, quotes, code, tables, each with the lines it is from. What today's app reads
//! ("AgentPaneMarkdownParser.swift" with `wholeTables`), since the page that the person types in (`doc.js`) writes what that reads.

use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Side {
    Left,
    Center,
    Right,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Item {
    /// What an ordered item says before its dot.
    pub number: Option<String>,
    /// How deep it is (0: the outermost).
    pub depth: usize,
    /// Whether its box is ticked, if it has one.
    pub is_ticked: Option<bool>,
    pub text: String,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Block {
    Heading(usize, String),
    Paragraph(String),
    List(Vec<Item>),
    Quote(String),
    Code {
        language: String,
        text: String,
    },
    Table {
        header: Vec<String>,
        rows: Vec<Vec<String>>,
        sides: Vec<Side>,
    },
    Rule,
}

pub(crate) type Placed = (Block, Range<usize>);

/// How deep lists may go.
const DEEPEST: usize = 20;
const LANGUAGE: usize = 24;

/// A space within a line, a tab included.
fn is_space(c: char) -> bool {
    matches!(
        c,
        '\t' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}' | '\u{202F}' | '\u{205F}' | '\u{3000}'
    )
}

fn trimmed(line: &str) -> &str {
    line.trim_matches(is_space)
}

/// What is open: only one of them ever is.
enum Open<'a> {
    Nothing,
    Paragraph(Vec<&'a str>),
    List(Vec<Item>),
    Quote(Vec<&'a str>),
}

struct Reader<'a> {
    blocks: Vec<Placed>,
    open: Open<'a>,
    begins: usize,
    ends: usize,
}

impl Reader<'_> {
    fn flush(&mut self) {
        let block = match std::mem::replace(&mut self.open, Open::Nothing) {
            Open::Nothing => return,
            Open::Paragraph(lines) => Block::Paragraph(on_one_line(&lines)),
            Open::List(items) => Block::List(items),
            Open::Quote(lines) => Block::Quote(quote(&lines)),
        };
        self.blocks.push((block, self.begins..self.ends));
    }

    /// The line `at` is one more of what is open, or the first of it.
    fn takes(&mut self, at: usize) {
        if matches!(self.open, Open::Nothing) {
            self.begins = at;
        }
        self.ends = at + 1;
    }
}

pub(crate) fn blocks(text: &str) -> Vec<Placed> {
    let lines: Vec<&str> = text
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .collect();
    let mut reader = Reader {
        blocks: Vec::new(),
        open: Open::Nothing,
        begins: 0,
        ends: 0,
    };
    let (mut at, mut by_the_book) = (0, false);
    while at < lines.len() {
        let whole = lines[at];
        let line = trimmed(whole);
        if let Some(mut fence) = Fence::opening(line, by_the_book) {
            reader.flush();
            let begins = at;
            at += 1;
            while at < lines.len() && !fence.closes(trimmed(lines[at])) {
                at += 1;
            }
            if fence.has_inner && at >= lines.len() {
                // Not a block with blocks inside after all. From here on every fence is read by the book, so a text is read again once at most.
                (by_the_book, at) = (true, begins);
                continue;
            }
            let body = &lines[begins + 1..at];
            // A block with nothing in it would be an empty box.
            if body.iter().any(|line| !line.trim().is_empty()) {
                let code = Block::Code {
                    language: fence.language.chars().take(LANGUAGE).collect(),
                    text: body.join("\n"),
                };
                (reader.blocks).push((code, begins..lines.len().min(at + 1)));
            }
            at += 1;
            continue;
        }
        if line.is_empty() {
            // A blank line in a list keeps the list open only if the next line is an item.
            let goes_on = matches!(reader.open, Open::List(_))
                && lines.get(at + 1).is_some_and(|next| item(next).is_some());
            if !goes_on {
                reader.flush();
            }
            at += 1;
            continue;
        }
        let block = if let Some((level, text)) = heading(line) {
            Some((Block::Heading(level, text.to_owned()), at + 1))
        } else if is_rule(line) {
            Some((Block::Rule, at + 1))
        } else if let Some(rest) = line.strip_prefix('>') {
            if !matches!(reader.open, Open::Quote(_)) {
                reader.flush();
            }
            reader.takes(at);
            let rest = rest.strip_prefix(' ').unwrap_or(rest);
            match &mut reader.open {
                Open::Quote(lines) => lines.push(rest),
                open => *open = Open::Quote(vec![rest]),
            }
            at += 1;
            continue;
        } else {
            table(&lines, at)
        };
        if let Some((block, ends)) = block {
            reader.flush();
            reader.blocks.push((block, at..ends));
            at = ends;
            continue;
        }
        if let Some(item) = item(whole) {
            if !matches!(reader.open, Open::List(_)) {
                reader.flush();
            }
            reader.takes(at);
            match &mut reader.open {
                Open::List(items) => items.push(item),
                open => *open = Open::List(vec![item]),
            }
            at += 1;
            continue;
        }
        // A line further in than an item goes on with it, and any line with a quote.
        let is_further_in = whole.starts_with("  ") || whole.starts_with('\t');
        if matches!(reader.open, Open::List(_)) && !is_further_in {
            reader.flush();
        }
        reader.takes(at);
        match &mut reader.open {
            Open::List(items) => {
                if let Some(last) = items.last_mut() {
                    last.text.push(' ');
                    last.text.push_str(line);
                }
            }
            Open::Quote(lines) => lines.push(line),
            Open::Paragraph(lines) => lines.push(whole),
            open @ Open::Nothing => *open = Open::Paragraph(vec![whole]),
        }
        at += 1;
    }
    reader.flush();
    reader.blocks
}

/// Line ends become spaces; one that is meant (two spaces before it, or a backslash) stays.
fn on_one_line(lines: &[&str]) -> String {
    let mut out = String::new();
    for (at, line) in lines.iter().enumerate() {
        let without = line.strip_suffix('\\');
        let is_meant = without.is_some() || line.ends_with("  ");
        out.push_str(trimmed(without.unwrap_or(line)));
        if at + 1 < lines.len() {
            out.push(if is_meant { '\n' } else { ' ' });
        }
    }
    out
}

/// GitHub's alerts ("> [!WARNING]" on a line of its own) start with their name in bold.
fn quote(lines: &[&str]) -> String {
    let name = trimmed(lines[0])
        .strip_prefix("[!")
        .and_then(|name| name.strip_suffix(']'));
    let known = ["Note", "Tip", "Important", "Warning", "Caution"];
    let name = name.and_then(|name| known.iter().find(|known| known.eq_ignore_ascii_case(name)));
    let Some(name) = name else {
        return on_one_line(lines);
    };
    let rest = on_one_line(&lines[1..]);
    match rest.trim() {
        "" => format!("**{name}**"),
        rest => format!("**{name}**\n{rest}"),
    }
}

fn heading(line: &str) -> Option<(usize, &str)> {
    let rest = line.trim_start_matches('#');
    let level = line.len() - rest.len();
    if !(1..=6).contains(&level) || !(rest.is_empty() || rest.starts_with(' ')) {
        return None;
    }
    let text = trimmed(rest);
    // ("## Title ##". The sign in "C#" is its own.)
    let words = text.trim_end_matches('#');
    let is_closed = words.is_empty() || words.ends_with(char::is_whitespace);
    Some((level, if is_closed { trimmed(words) } else { text }))
}

fn is_rule(line: &str) -> bool {
    let mut signs = line.chars().filter(|c| *c != ' ');
    let Some(first) = signs.next().filter(|sign| "-*_".contains(*sign)) else {
        return false;
    };
    let mut count = 1;
    signs.all(|sign| {
        count += 1;
        sign == first
    }) && count >= 3
}

fn item(line: &str) -> Option<Item> {
    let body = line.trim_start_matches([' ', '\t']);
    let before = &line[..line.len() - body.len()];
    let width: usize = before.chars().map(|c| if c == '\t' { 4 } else { 1 }).sum();
    let (number, rest) = match body.strip_prefix(['-', '*', '+']) {
        Some(rest) => (None, rest),
        None => {
            let rest = body.trim_start_matches(char::is_numeric);
            let number = &body[..body.len() - rest.len()];
            if !(1..=9).contains(&number.chars().count()) {
                return None;
            }
            (Some(number.to_owned()), rest.strip_prefix(['.', ')'])?)
        }
    };
    let rest = rest.strip_prefix(' ')?;
    let boxes = [("[ ] ", false), ("[x] ", true), ("[X] ", true)];
    let ticked = (boxes.into_iter()).find_map(|(sign, is)| Some((is, rest.strip_prefix(sign)?)));
    let rest = ticked.map_or(rest, |(_, rest)| rest);
    Some(Item {
        number,
        depth: DEEPEST.min(width / 2),
        is_ticked: ticked.map(|(is, _)| is),
        text: trimmed(rest).to_owned(),
    })
}

/// The table that begins at the line `at`, and the line after it: a header, and a separator with as many cells and a "|" in it, unless the header
/// has several cells (so "a | b" with a `---` under it stays a paragraph and a rule).
fn table(lines: &[&str], at: usize) -> Option<(Block, usize)> {
    let (line, next) = (trimmed(lines[at]), lines.get(at + 1)?);
    if !line.contains('|') || !is_separator(next) {
        return None;
    }
    let (header, under) = (cells(line, false), cells(next, false));
    if header.len() != under.len() || !(next.contains('|') || header.len() > 1) {
        return None;
    }
    let side = |cell: &String| match (cell.starts_with(':'), cell.ends_with(':')) {
        (true, true) => Side::Center,
        (false, true) => Side::Right,
        _ => Side::Left,
    };
    let width = header.len();
    let mut rows = Vec::new();
    let mut ends = at + 2;
    while let Some(line) = lines.get(ends).map(|line| trimmed(line))
        && line.contains('|')
    {
        let mut row = cells(line, false);
        // `ls | wc -l` in a cell: one more cell than the header has, unless its "|" is code.
        if row.len() > width {
            let whole = cells(line, true);
            if whole.len() == width {
                row = whole;
            }
        }
        // One with more of them than the header keeps its words.
        if row.len() > width {
            let rest = row.split_off(width - 1).join(" | ");
            row.push(rest);
        }
        rows.push(row);
        ends += 1;
    }
    let sides = under.iter().map(side).collect();
    let table = Block::Table {
        header,
        rows,
        sides,
    };
    Some((table, ends))
}

fn is_separator(line: &str) -> bool {
    let line = trimmed(line);
    line.contains('-') && line.chars().all(|c| "|:- ".contains(c))
}

/// `code_is_whole`: a "|" between backticks belongs to its cell.
fn cells(row: &str, code_is_whole: bool) -> Vec<String> {
    let row = trimmed(row);
    let row = row.strip_prefix('|').unwrap_or(row);
    let row = match row.strip_suffix('|') {
        Some(without) if !without.ends_with('\\') => without,
        _ => row,
    };
    let (mut out, mut begins, mut before, mut is_code) = (Vec::new(), 0, None, false);
    let mut cell = |piece: &str| out.push(trimmed(piece).replace("\\|", "|"));
    for (at, c) in row.char_indices() {
        if c == '`' {
            is_code = !is_code;
        }
        if c == '|' && before != Some('\\') && !(code_is_whole && is_code) {
            cell(&row[begins..at]);
            begins = at + 1;
        }
        before = Some(c);
    }
    cell(&row[begins..]);
    out
}

/// An open code block's fences.
///
/// Agents often put a Markdown text with code blocks of its own in a ```` ```markdown ```` block, with three marks for both. By the book the inner
/// block's end would close the outer one: the rest of the text would stand outside the box, and the outer block's own end would open a new one. So
/// in a block of Markdown, plain text or no named language, a fence with a language opens a block inside it, and the next bare one closes that.
/// Where they don't pair up by the end, all from that block on is read by the book.
struct Fence {
    mark: char,
    language: String,
    /// How long the fence of each block that is open is, and whether others may open in it.
    levels: Vec<(usize, bool)>,
    /// A block was opened inside this one.
    has_inner: bool,
}

impl Fence {
    /// The block that `line` opens. `by_the_book`: none opens inside it.
    fn opening(line: &str, by_the_book: bool) -> Option<Self> {
        let mark = line.chars().next().filter(|c| matches!(c, '`' | '~'))?;
        let info = line.trim_start_matches(mark);
        let run = line.len() - info.len();
        // "```rm -rf x```" on one line is code inside a sentence.
        if run < 3 || (mark == '`' && info.contains(mark)) {
            return None;
        }
        let language = language(info).to_owned();
        Some(Self {
            mark,
            levels: vec![(run, !by_the_book && nests(&language))],
            language,
            has_inner: false,
        })
    }

    /// Reads the block's next line. Whether it closes the block.
    fn closes(&mut self, line: &str) -> bool {
        let info = line.trim_start_matches(self.mark);
        let run = line.len() - info.len();
        let Some((_, may_nest)) = self.levels.last().copied().filter(|level| run >= level.0) else {
            return false;
        };
        if info.is_empty() {
            self.levels.pop();
            return self.levels.is_empty();
        }
        // "```json" opens a block in this one; "```npm i``` first" and "``` ends it" are words.
        if may_nest && info.starts_with(char::is_alphabetic) && !info.contains(self.mark) {
            self.has_inner = true;
            self.levels.push((run, nests(language(info))));
        }
        false
    }
}

fn language(info: &str) -> &str {
    trimmed(info).split(' ').next().unwrap_or_default()
}

fn nests(language: &str) -> bool {
    let known = ["", "markdown", "md", "mdx", "text", "txt", "plaintext"];
    known
        .iter()
        .any(|known| known.eq_ignore_ascii_case(language))
}
