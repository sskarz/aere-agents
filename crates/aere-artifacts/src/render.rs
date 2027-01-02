//! The HTML that Aere itself writes to show a document, a diagram or a picture (a page is shown as it was made).
//!
//! All of an agent's text is escaped: raw HTML in a document shows as text. Links go to the web, to a mail address or to a place in the same
//! document; pictures are files of the same artifact. Mermaid (bundled, no network) draws the diagrams, at its "strict" level.

use std::borrow::Cow;
use std::collections::HashMap;

use percent_encoding::{AsciiSet, CONTROLS, percent_decode_str, utf8_percent_encode};
use serde_json::{Map, Value, json};

use crate::design::{DESIGN_FILE, Files, is_page};
use crate::markdown::{self, Block, Item, Side};
use crate::payload::{Kind, extension, is_safe_name};
use crate::serve::{
    CANVAS_FILE, CANVAS_STYLE_FILE, DOC_FILE, KIT_FILE, MERMAID_FILE, SCRIPT_FILE, opens_outside,
};

/// What a path may not hold as it is. (":" could make its first part look like a scheme.)
const PATH: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'%')
    .add(b':')
    .add(b'<')
    .add(b'>')
    .add(b'?')
    .add(b'\\')
    .add(b'^')
    .add(b'`')
    .add(b'{')
    .add(b'|')
    .add(b'}');

/// The HTML for a document stops here. A real one is never so long; one that is made of tables or marks could be.
const HTML_BYTES: usize = 32 * 1_024 * 1_024;
/// How much text the searches for closing marks in one document may go through: plenty for any real one.
const SEARCHED: usize = 24_000_000;

const MERMAID_BLOCK: &str = "class=\"aere-mermaid\"";

pub(crate) fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    push_escaped(&mut out, text);
    out
}

fn push_escaped(out: &mut String, text: &str) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
}

pub(crate) fn encoded(path: &str) -> String {
    utf8_percent_encode(path, PATH).to_string()
}

/// Aere's view of an artifact whose own file `entry` holds `data`. A page's is the page itself.
pub fn view_html(kind: Kind, entry: &str, data: &[u8]) -> String {
    if kind == Kind::Video {
        return document(
            &format!(
                "<video class=\"video\" controls playsinline preload=\"metadata\" src=\"{}\"></video>",
                escape(&encoded(entry))
            ),
            "video",
            "",
        );
    }
    if kind == Kind::Image {
        return document(
            &format!(
                "<img class=\"picture\" alt=\"\" src=\"{}\">",
                escape(&encoded(entry))
            ),
            "picture",
            "",
        );
    }
    let text = text_of(data);
    let text = &*text;
    match kind {
        // (A design's is `canvas_html`.)
        Kind::Page | Kind::Design | Kind::Slides => text.to_owned(),
        Kind::Doc => {
            let blocks = doc_html(text);
            // (Its script does nothing until the engine says that the document may be typed in.)
            let state = state_html(&json!({"design": text, "file": entry}));
            let typed = format!("{state}<script src=\"/{DOC_FILE}\"></script>");
            document(
                &format!("<main class=\"doc\">\n{blocks}</main>"),
                "doc",
                &typed,
            )
        }
        Kind::Diagram if extension(entry) != "svg" => {
            document(&mermaid_html(text, ""), "diagram", "")
        }
        Kind::Diagram | Kind::Image | Kind::Video => document(
            &format!(
                "<img class=\"picture\" alt=\"\" src=\"{}\">",
                escape(&encoded(entry))
            ),
            "picture",
            "",
        ),
    }
}

/// What a design's canvas begins with: its pages as text (each as `page` has it), and its `design.json`. The host makes it one that can be
/// changed; whatever else loads that page, for a small picture or a file, only looks.
pub(crate) fn canvas_state(files: &Files, page: impl Fn(&[u8]) -> String) -> Value {
    let pages: Map<String, Value> = (files.iter())
        .filter(|(name, _)| is_page(name))
        .map(|(name, data)| (name.clone(), page(data).into()))
        .collect();
    let design = files
        .get(DESIGN_FILE)
        .map(|data| String::from_utf8_lossy(data));
    json!({
        "files": pages,
        "design": design.unwrap_or_default(),
        "canEdit": false,
        "isStill": true,
    })
}

/// A document's text, without the mark that Windows' programs put before UTF-8.
pub fn text_of(data: &[u8]) -> Cow<'_, str> {
    let text = String::from_utf8_lossy(data.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(data));
    if text.starts_with('\u{FEFF}') {
        return text.trim_start_matches('\u{FEFF}').to_owned().into();
    }
    text
}

/// What the page of a document shows now, for `aereCanvas.load`: `{"design": text, "html": its blocks, "canEdit": true}`. One that isn't whole
/// on the page, or no text, can't be typed in: the rest would be gone from the file.
pub fn doc_state(data: &[u8]) -> Value {
    let text = text_of(data);
    let (html, is_whole) = written(&text);
    let can_edit = is_whole && std::str::from_utf8(data).is_ok();
    json!({"design": text, "html": html, "canEdit": can_edit})
}

/// What one of Aere's own pages begins with. ("<" can't stand in it: nothing that a page or a document says ends the element.)
fn state_html(state: &Value) -> String {
    let state = state.to_string().replace('<', "\\u003c");
    format!("<script type=\"application/json\" id=\"aere-state\">{state}</script>")
}

/// Aere's canvas with a design on it. `state`: [`canvas_state`].
pub(crate) fn canvas_html(state: &Value) -> String {
    let state = state_html(state);
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width,initial-scale=1,maximum-scale=1,viewport-fit=cover\">\n\
         <link rel=\"stylesheet\" href=\"/{KIT_FILE}\"><link rel=\"stylesheet\" href=\"/{CANVAS_STYLE_FILE}\"></head>\n\
         <body>{state}\
         <script src=\"/{CANVAS_FILE}\"></script></body></html>"
    )
}

fn document(body: &str, kind: &str, then: &str) -> String {
    let mermaid = if body.contains(MERMAID_BLOCK) {
        format!("<script src=\"/{MERMAID_FILE}\"></script>")
    } else {
        String::new()
    };
    let css = include_str!("../assets/view.css");
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width\">\n\
         <link rel=\"stylesheet\" href=\"/{KIT_FILE}\"><style>{css}</style></head>\n\
         <body class=\"{kind}\">{body}{mermaid}<script src=\"/{SCRIPT_FILE}\"></script>{then}</body></html>"
    )
}

fn mermaid_html(source: &str, at: &str) -> String {
    format!(
        "<figure{at} {MERMAID_BLOCK}><div class=\"drawing\"></div><p class=\"problem\" hidden></p>\
         <pre class=\"source\" hidden>{}</pre></figure>\n",
        escape(source)
    )
}

/// A document's Markdown as the blocks of its page, each with the lines it is from (`data-at="3-5"`, the last one not in it), and a link or picture
/// with what stood behind its words where HTML has no place for that (`data-md`). So what the person doesn't touch on the page stays in the file as
/// it was written. (aere-browser's "ArtifactDocHTML.swift".)
pub fn doc_html(markdown: &str) -> String {
    written(markdown).0
}

/// [`doc_html`], and whether all of the document is in it.
pub(crate) fn written(markdown: &str) -> (String, bool) {
    let mut writer = Writer {
        out: String::new(),
        // (That name is the page's own.)
        anchors: HashMap::from([("aere-state".to_owned(), 1)]),
        left: SEARCHED,
    };
    for (block, lines) in markdown::blocks(markdown) {
        writer.block(
            &block,
            &format!(" data-at=\"{}-{}\"", lines.start, lines.end),
        );
        if writer.out.len() > HTML_BYTES {
            writer.out.push_str(
                "\n<p class=\"problem\">The rest of this document is too long to show.</p>\n",
            );
            return (writer.out, false);
        }
    }
    (writer.out, true)
}

struct Writer {
    out: String,
    /// How often each heading's anchor was given.
    anchors: HashMap<String, usize>,
    /// How much text the searches for closing marks may still go through. One long paragraph of marks that never close would otherwise be
    /// searched to its end from each of them. Once it is used up, the rest shows as plain text.
    left: usize,
}

/// Where words stand: how deep in other marks, and whether they are a link's, in which there is no other one.
#[derive(Clone, Copy, Default)]
struct Within {
    depth: usize,
    is_label: bool,
}

impl Within {
    fn deeper(self) -> Self {
        Self {
            depth: self.depth + 1,
            ..self
        }
    }
}

impl Writer {
    fn block(&mut self, block: &Block, at: &str) {
        match block {
            Block::Heading(level, text) => {
                let id = escape(&self.anchor(text));
                self.out.push_str(&format!("<h{level}{at} id=\"{id}\">"));
                self.inline(text, Within::default());
                self.out.push_str(&format!("</h{level}>\n"));
            }
            Block::Paragraph(text) => {
                self.out.push_str(&format!("<p{at}>"));
                self.inline(text, Within::default());
                self.out.push_str("</p>\n");
            }
            Block::Quote(text) => {
                self.out.push_str(&format!("<blockquote{at}>"));
                self.inline(text, Within::default());
                self.out.push_str("</blockquote>\n");
            }
            Block::Rule => self.out.push_str(&format!("<hr{at}>\n")),
            Block::Code { language, text } if language.eq_ignore_ascii_case("mermaid") => {
                self.out.push_str(&mermaid_html(text, at));
            }
            Block::Code { text, .. } => {
                self.out.push_str(&format!("<pre{at}><code>"));
                push_escaped(&mut self.out, text);
                self.out.push_str("</code></pre>\n");
            }
            Block::List(items) => self.list(items, at),
            Block::Table {
                header,
                rows,
                sides,
            } => {
                self.out
                    .push_str(&format!("<div{at} class=\"table\"><table><thead>"));
                self.row(header, sides, "th");
                self.out.push_str("</thead><tbody>");
                for row in rows {
                    self.row(row, sides, "td");
                    if self.out.len() > HTML_BYTES {
                        break;
                    }
                }
                self.out.push_str("</tbody></table></div>\n");
            }
        }
    }

    fn row(&mut self, cells: &[String], sides: &[Side], tag: &str) {
        self.out.push_str("<tr>");
        for (cell, side) in cells.iter().zip(sides) {
            let side = match side {
                Side::Left => "left",
                Side::Center => "center",
                Side::Right => "right",
            };
            self.out
                .push_str(&format!("<{tag} style=\"text-align:{side}\">"));
            self.inline(cell, Within::default());
            self.out.push_str(&format!("</{tag}>"));
        }
        if cells.len() < sides.len() {
            let missing = (sides.len() - cells.len()).min(1_000);
            self.out
                .push_str(&format!("<{tag} colspan=\"{missing}\"></{tag}>"));
        }
        self.out.push_str("</tr>\n");
    }

    fn list(&mut self, items: &[Item], at: &str) {
        let mut open: Vec<(usize, &str)> = Vec::new();
        let begins = self.out.len();
        for item in items {
            let tag = if item.number.is_none() { "ul" } else { "ol" };
            while let Some((depth, last)) = open.last().copied()
                && (depth > item.depth || (depth == item.depth && last != tag))
            {
                self.out.push_str(&format!("</li></{last}>"));
                open.pop();
            }
            if open.last().is_some_and(|(depth, _)| *depth == item.depth) {
                self.out.push_str("</li>");
            } else {
                let start = item.number.as_ref().and_then(|number| number.parse().ok());
                let at = if self.out.len() == begins { at } else { "" };
                self.out.push_str(&match start.unwrap_or(1_u32) {
                    1 => format!("<{tag}{at}>"),
                    start => format!("<{tag}{at} start=\"{start}\">"),
                });
                open.push((item.depth, tag));
            }
            self.out.push_str(match item.is_ticked {
                None => "<li>",
                Some(false) => "<li class=\"task\"><input type=\"checkbox\" disabled> ",
                Some(true) => "<li class=\"task\"><input type=\"checkbox\" disabled checked> ",
            });
            self.inline(&item.text, Within::default());
        }
        for (_, tag) in open.into_iter().rev() {
            self.out.push_str(&format!("</li></{tag}>"));
        }
        self.out.push('\n');
    }

    /// "Open questions!" is "open-questions", and the second of that name "open-questions-1".
    fn anchor(&mut self, words: &str) -> String {
        let kept: String = words
            .to_lowercase()
            .chars()
            .filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
            .collect();
        let name = kept.split_whitespace().collect::<Vec<_>>().join("-");
        let seen = self.anchors.entry(name.clone()).or_default();
        *seen += 1;
        if *seen == 1 {
            name
        } else {
            format!("{name}-{}", *seen - 1)
        }
    }

    fn spend(&mut self, bytes: usize) {
        self.left = self.left.saturating_sub(bytes + 1);
    }

    /// Where the first `mark` in `text` is.
    fn find(&mut self, mark: &str, text: &str) -> Option<usize> {
        let found = text.find(mark);
        self.spend(found.unwrap_or(text.len()));
        found
    }

    /// Words with their marks: `code`, pictures, links, bare addresses, **bold**, *italic*, ~~struck~~.
    fn inline(&mut self, text: &str, within: Within) {
        if within.depth >= 8 {
            return push_escaped(&mut self.out, text);
        }
        self.spend(text.len());
        // What stands from `plain` to `at` isn't written yet.
        let (mut plain, mut at) = (0, 0);
        while let Some(first) = text[at..].chars().next() {
            if self.left == 0 {
                break;
            }
            let rest = &text[at..];
            let next = at + first.len_utf8();
            match first {
                '\n' => {
                    push_escaped(&mut self.out, &text[plain..at]);
                    self.out.push_str("<br>");
                    (plain, at) = (next, next);
                    continue;
                }
                '\\' => {
                    let sign = rest[1..].chars().next();
                    if let Some(sign) = sign.filter(|c| "\\`*_{}[]()#+-.!~|<>".contains(*c)) {
                        push_escaped(&mut self.out, &text[plain..at]);
                        // (It is written with what comes after it.)
                        plain = next;
                        at = next + sign.len_utf8();
                        continue;
                    }
                }
                '`' => {
                    let after = rest.trim_start_matches('`');
                    let fence = &rest[..rest.len() - after.len()];
                    let begins = at + fence.len();
                    if let Some(end) = self.find(fence, after) {
                        push_escaped(&mut self.out, &text[plain..at]);
                        self.out.push_str("<code>");
                        push_escaped(&mut self.out, &after[..end]);
                        self.out.push_str("</code>");
                        at = begins + end + fence.len();
                        plain = at;
                    } else {
                        at = begins;
                    }
                    continue;
                }
                '!' | '[' if first == '!' || !within.is_label => {
                    if let Some(found) = self.link_parts(rest) {
                        push_escaped(&mut self.out, &text[plain..at]);
                        if first == '!' {
                            self.picture(&found, within.is_label);
                        } else {
                            self.link(&found, within);
                        }
                        at += found.length;
                        plain = at;
                        continue;
                    }
                }
                'h' | '<' if !within.is_label => {
                    if let Some((address, length)) = address(rest) {
                        push_escaped(&mut self.out, &text[plain..at]);
                        let shown = escape(address);
                        if may_link(address) {
                            self.out
                                .push_str(&format!("<a href=\"{shown}\">{shown}</a>"));
                        } else {
                            self.out.push_str(&shown);
                        }
                        at += length;
                        plain = at;
                        continue;
                    }
                }
                '*' | '_' | '~' => {
                    const MARKS: [(&str, &str); 5] = [
                        ("**", "strong"),
                        ("__", "strong"),
                        ("~~", "del"),
                        ("*", "em"),
                        ("_", "em"),
                    ];
                    if let Some((mark, tag)) = MARKS.iter().find(|(mark, _)| rest.starts_with(mark))
                    {
                        let after = &rest[mark.len()..];
                        let follows_word = text[..at].chars().next_back().is_some_and(is_of_a_word)
                            && first == '_';
                        let opens =
                            !follows_word && after.starts_with(|c: char| !c.is_whitespace());
                        let end = if opens { self.find(mark, after) } else { None };
                        let end =
                            end.filter(|end| after[..*end].ends_with(|c: char| !c.is_whitespace()));
                        at += mark.len();
                        if let Some(end) = end {
                            push_escaped(&mut self.out, &text[plain..at - mark.len()]);
                            self.out.push_str(&format!("<{tag}>"));
                            self.inline(&after[..end], within.deeper());
                            self.out.push_str(&format!("</{tag}>"));
                            at += end + mark.len();
                            plain = at;
                        }
                        continue;
                    }
                }
                _ => {}
            }
            at = next;
        }
        push_escaped(&mut self.out, &text[plain..]);
    }

    /// The link or picture that `text` starts with, `[label](target "title")`: brackets in the label and parentheses in the target may nest. Read
    /// once, left to right, and a label or a target ends somewhere.
    fn link_parts<'a>(&mut self, text: &'a str) -> Option<Link<'a>> {
        let mut reads = Reads {
            text,
            at: 0,
            steps: 0,
        };
        let found = reads.link();
        self.spend(reads.steps);
        found
    }

    fn link(&mut self, link: &Link<'_>, within: Within) {
        let within = Within {
            is_label: true,
            ..within.deeper()
        };
        let target = link.target;
        let is_link = may_link(target);
        let mark = if is_link && link.behind == format!("({target})") {
            String::new()
        } else {
            format!(" data-md=\"{}\"", escape(link.behind))
        };
        if is_link {
            self.out
                .push_str(&format!("<a href=\"{}\"{mark}>", escape(target)));
            self.inline(link.label, within);
            self.out.push_str("</a>");
        } else {
            self.out.push_str(&format!("<span{mark}>"));
            self.inline(link.label, within);
            self.out.push_str("</span>");
        }
    }

    fn picture(&mut self, link: &Link<'_>, is_label: bool) {
        let target = link.target;
        let name = percent_decode_str(target.strip_prefix("./").unwrap_or(target))
            .decode_utf8()
            .unwrap_or_default();
        let mark = format!(" data-md=\"!{}\"", escape(link.behind));
        if !name.contains(':') && is_safe_name(&name) {
            let (label, source) = (escape(link.label), escape(&encoded(&name)));
            self.out
                .push_str(&format!("<img alt=\"{label}\" src=\"{source}\"{mark}>"));
            return;
        }
        // One from elsewhere isn't loaded: its address stays as a link.
        let label = if link.label.is_empty() {
            target
        } else {
            link.label
        };
        let label = escape(label);
        self.out.push_str(&if !is_label && may_link(target) {
            format!("<a href=\"{}\"{mark}>{label}</a>", escape(target))
        } else {
            format!("<span{mark}>{label}</span>")
        });
    }
}

struct Link<'a> {
    label: &'a str,
    target: &'a str,
    /// "(target)" as it was written.
    behind: &'a str,
    /// All of it.
    length: usize,
}

/// How long a label or target may be.
const LINK: usize = 4_000;

struct Reads<'a> {
    text: &'a str,
    at: usize,
    steps: usize,
}

impl<'a> Reads<'a> {
    fn sees(&self) -> Option<char> {
        self.text[self.at..].chars().next()
    }

    fn next(&mut self) {
        self.at += self.sees().map_or(0, char::len_utf8);
        self.steps += 1;
    }

    fn takes(&mut self, sign: char) -> Option<()> {
        (self.sees() == Some(sign)).then(|| self.next())
    }

    fn skips_space(&mut self) {
        while self.sees().is_some_and(char::is_whitespace) && self.steps < 3 * LINK {
            self.next();
        }
    }

    fn link(&mut self) -> Option<Link<'a>> {
        let text = self.text;
        let _ = self.takes('!');
        self.takes('[')?;
        let begins = self.at;
        let mut open = 1;
        while let Some(c) = self.sees()
            && self.steps < LINK
        {
            match c {
                '\\' => self.next(),
                '[' => open += 1,
                ']' => open -= 1,
                _ => {}
            }
            if open == 0 {
                break;
            }
            self.next();
        }
        let label = &text[begins..self.at];
        self.takes(']').filter(|()| open == 0)?;
        let behind = self.at;
        self.takes('(')?;
        self.skips_space();
        // ("[Open](</Users/me/My Files/a.html>)")
        let is_bracketed = self.takes('<').is_some();
        let begins = self.at;
        let mut open = 0;
        while let Some(c) = self.sees()
            && self.steps < 2 * LINK
        {
            let is_line_end = matches!(
                c,
                '\n' | '\u{B}' | '\u{C}' | '\r' | '\u{85}' | '\u{2028}' | '\u{2029}'
            );
            if matches!(c, '<' | '>') || is_line_end {
                break;
            }
            if !is_bracketed {
                match c {
                    ')' if open == 0 => break,
                    '(' => open += 1,
                    ')' => open -= 1,
                    c if c.is_whitespace() => break,
                    _ => {}
                }
            }
            self.next();
        }
        if open != 0 {
            return None;
        }
        let target = &text[begins..self.at];
        let _ = self.takes('>');
        let ends = self.at;
        self.skips_space();
        if self.at > ends && matches!(self.sees(), Some('"' | '\'')) {
            // A title: read over.
            self.next();
            while !matches!(self.sees()?, '"' | '\'') && self.steps < 3 * LINK {
                self.next();
            }
            self.next();
            self.skips_space();
        }
        self.takes(')')?;
        Some(Link {
            label,
            target,
            behind: &text[behind..self.at],
            length: self.at,
        })
    }
}

fn is_of_a_word(c: char) -> bool {
    c.is_alphabetic() || c.is_numeric()
}

/// The address that `text` starts with, also between "<" and ">", and how much of `text` it is. (`doc.js` knows it by the same rule.)
fn address(text: &str) -> Option<(&str, usize)> {
    let from = text.strip_prefix('<').unwrap_or(text);
    let rest = (from.strip_prefix("https://")).or_else(|| from.strip_prefix("http://"))?;
    let scheme = from.len() - rest.len();
    let end = rest.find(|c: char| c.is_whitespace() || "<>\"'`".contains(c));
    let own = rest[..end.unwrap_or(rest.len())].trim_end_matches(|c| ".,;:!?)]*_".contains(c));
    if own.is_empty() {
        return None;
    }
    let address = &from[..scheme + own.len()];
    let closes = usize::from(from[address.len()..].starts_with('>'));
    Some((address, text.len() - from.len() + address.len() + closes))
}

fn may_link(target: &str) -> bool {
    target.starts_with('#') || opens_outside(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The blocks without the lines they are from.
    fn unplaced(markdown: &str) -> String {
        let html = doc_html(markdown);
        let mut parts = html.split(" data-at=\"");
        let mut out = parts.next().unwrap().to_owned();
        for part in parts {
            out.push_str(part.split_once('"').unwrap().1);
        }
        out
    }

    /// Without what stands beside a link either.
    fn bare(markdown: &str) -> String {
        let html = inline(markdown);
        let mut parts = html.split(" data-md=\"");
        let mut out = parts.next().unwrap().to_owned();
        for part in parts {
            out.push_str(part.split_once('"').unwrap().1);
        }
        out
    }

    fn inline(markdown: &str) -> String {
        let html = unplaced(markdown);
        html.trim_end()
            .strip_prefix("<p>")
            .and_then(|html| html.strip_suffix("</p>"))
            .unwrap_or(&html)
            .to_owned()
    }

    #[test]
    fn raw_html_shows_as_text() {
        let html = doc_html(
            "# <img src=x onerror=a()>\n\
             <script>b()</script>\n\n**bold <i>** `<b>` <script>b()</script>\n\n\
             - <iframe src=x>\n\
             > <svg onload=c()>\n\n\
             | <td> | b |\n|---|---|\n| <u>x</u> | \"q\" |\n\n\
             <div onclick=\"e()\">\nblock\n</div>\n\n\
             <!-- a --> <?php ?> <![CDATA[x]]> &lt;b&gt; &#60;b&#62;\n\n\
             ```html\n</code></pre><script>d()</script>\n```\n\
             ```mermaid\n</pre><script>e()</script>\n```\n",
        );
        for tag in [
            "<script", "<img", "<iframe", "<svg", "<i>", "<b>", "<u>", "<div o", "<!--", "<?",
            "<![",
        ] {
            assert!(!html.contains(tag), "{tag} in {html}");
        }
        assert!(html.contains("<strong>bold &lt;i&gt;</strong>"), "{html}");
        assert!(html.contains(MERMAID_BLOCK));
    }

    #[test]
    fn links_and_pictures() {
        assert_eq!(
            bare("[a](https://x.test/?a=1&b=2)"),
            "<a href=\"https://x.test/?a=1&amp;b=2\">a</a>"
        );
        assert_eq!(
            bare("[up](#top) [m](mailto:a@x.test)"),
            "<a href=\"#top\">up</a> <a href=\"mailto:a@x.test\">m</a>"
        );
        for bad in [
            "javascript:a()",
            "JaVaScRiPt:a()",
            "java&#10;script:a()",
            "&#1;javascript:a()",
            "data:text/html,x",
            "file:///etc/passwd",
            "aere://x",
            "//x.test/a",
            "vbscript:x",
            "https:x.test",
            "other.md",
        ] {
            assert!(!bare(&format!("[a](<{bad}>)")).contains("<a "), "{bad}");
            assert!(
                !bare(&format!("![a](<{bad}>)")).contains("<img") || bad == "other.md",
                "{bad}"
            );
            assert!(
                !bare(&format!("[a]\n\n[a]: <{bad}>")).contains("<a "),
                "{bad}"
            );
        }
        assert_eq!(
            bare("![a \"b\"](./img/one.png)"),
            "<img alt=\"a &quot;b&quot;\" src=\"img/one.png\">"
        );
        assert_eq!(
            bare("![](a%20b%23.png)"),
            "<img alt=\"\" src=\"a%20b%23.png\">"
        );
        for bad in [
            "../x.png",
            "%2e%2e/x.png",
            "/x.png",
            ".aere-view.js",
            "a//b.png",
        ] {
            assert!(!bare(&format!("![a]({bad})")).contains("<img"), "{bad}");
        }
        assert_eq!(
            bare("![a](https://x.test/p.png)"),
            "<a href=\"https://x.test/p.png\">a</a>",
            "a web picture isn't loaded"
        );
        assert!(!bare("[a](https://x.test/\"onmouseover=\"b)").contains("\"onmouseover"));
        assert!(!bare("[a](https://x.test/&quot;onmouseover=&quot;b)").contains("\"onmouseover"));
        assert_eq!(
            bare("snake_case_name and 2 * 3 * 4"),
            "snake_case_name and 2 * 3 * 4"
        );
    }

    #[test]
    fn labels_and_targets_may_nest() {
        assert_eq!(
            bare("[a [b] c](https://x.test/w_(y)) z"),
            "<a href=\"https://x.test/w_(y)\">a [b] c</a> z"
        );
        assert_eq!(
            bare("[![p](a.png)](https://x.test)"),
            "<a href=\"https://x.test\"><img alt=\"p\" src=\"a.png\"></a>"
        );
        assert_eq!(
            bare("[![p](https://y.test/a.png)](https://x.test)"),
            "<a href=\"https://x.test\"><span>p</span></a>"
        );
        assert_eq!(
            bare("[**b**](<https://x.test> \"t\")"),
            "<a href=\"https://x.test\"><strong>b</strong></a>"
        );
        assert_eq!(
            bare("![a ![b](c.png) d](e.png)"),
            "<img alt=\"a ![b](c.png) d\" src=\"e.png\">"
        );
        assert_eq!(bare("[a] (b) [c"), "[a] (b) [c");
    }

    #[test]
    fn an_address_in_the_text_is_a_link() {
        assert_eq!(
            inline("see https://x.test/a. <https://y.test>"),
            "see <a href=\"https://x.test/a\">https://x.test/a</a>. <a href=\"https://y.test\">https://y.test</a>"
        );
        assert_eq!(
            inline("https://x.test/a_b_c?x=1&y=2)"),
            "<a href=\"https://x.test/a_b_c?x=1&amp;y=2\">https://x.test/a_b_c?x=1&amp;y=2</a>)"
        );
        assert_eq!(inline("http:// https:// httpx"), "http:// https:// httpx");
        assert_eq!(inline("`https://x.test`"), "<code>https://x.test</code>");
        assert_eq!(
            inline("[https://x.test](https://y.test)"),
            "<a href=\"https://y.test\">https://x.test</a>",
            "never one in another"
        );
    }

    /// The page that aere-browser's `tools/canvas/doc.test.mjs` types in: its `doc.md`, and the `doc.html` that the Mac's Aere writes of it.
    #[test]
    fn the_same_page_as_the_mac_s() {
        assert_eq!(
            doc_html(include_str!("testdata/doc.md")),
            include_str!("testdata/doc.html")
        );
    }

    /// For aere-browser's `tools/canvas/doc.test.mjs --fuzz`: every .md in the folder `AERE_DOCS` as the page has it, beside it.
    #[test]
    #[ignore = "makes files for another test"]
    fn makes_pages() {
        let folder = std::env::var("AERE_DOCS").expect("AERE_DOCS names no folder");
        for file in std::fs::read_dir(folder).unwrap() {
            let file = file.unwrap().path();
            if file.extension().is_some_and(|name| name == "md") {
                let text = std::fs::read_to_string(&file).unwrap();
                std::fs::write(file.with_extension("html"), doc_html(&text)).unwrap();
            }
        }
    }

    #[test]
    fn blocks() {
        for (text, html) in [
            ("a\nb  \nc", "<p>a b<br>c</p>\n"),
            (
                "- a\n  - b\n- c\n",
                "<ul><li>a<ul><li>b</li></ul></li><li>c</li></ul>\n",
            ),
            ("3. a\n4. b", "<ol start=\"3\"><li>a</li><li>b</li></ol>\n"),
            (
                "- [x] a\n- [ ] b",
                "<ul><li class=\"task\"><input type=\"checkbox\" disabled checked> a</li>\
                 <li class=\"task\"><input type=\"checkbox\" disabled> b</li></ul>\n",
            ),
            (
                "> [!WARNING]\n> hot",
                "<blockquote><strong>Warning</strong><br>hot</blockquote>\n",
            ),
            ("~~a~~ *b*\n\n---", "<p><del>a</del> <em>b</em></p>\n<hr>\n"),
            ("```rs\na<b\n```", "<pre><code>a&lt;b</code></pre>\n"),
            (
                "# C#\n# Aere state\n# #",
                "<h1 id=\"c\">C#</h1>\n<h1 id=\"aere-state-1\">Aere state</h1>\n<h1 id=\"\"></h1>\n",
            ),
        ] {
            assert_eq!(unplaced(text), html, "{text}");
        }
        let deep: Vec<_> = (0..7).map(|n| format!("{}- {n}", "  ".repeat(n))).collect();
        let html: String = (0..7).map(|n| format!("<ul><li>{n}")).collect();
        assert_eq!(
            unplaced(&deep.join("\n")),
            format!("{html}{}\n", "</li></ul>".repeat(7))
        );
    }

    /// The Mac's own cases ("ArtifactDocHTMLTests.swift").
    #[test]
    fn what_html_cant_hold_of_a_link_stands_beside_it() {
        for (text, html) in [
            (
                "[a](https://x.test \"t\")",
                "<a href=\"https://x.test\" data-md=\"(https://x.test &quot;t&quot;)\">a</a>",
            ),
            ("[a](notes.md)", "<span data-md=\"(notes.md)\">a</span>"),
            (
                "![a](https://x.test/p.png)",
                "<a href=\"https://x.test/p.png\" data-md=\"!(https://x.test/p.png)\">a</a>",
            ),
            (
                "![a](<p 1.png>)",
                "<img alt=\"a\" src=\"p%201.png\" data-md=\"!(&lt;p 1.png&gt;)\">",
            ),
            (
                "[a](javascript:b())",
                "<span data-md=\"(javascript:b())\">a</span>",
            ),
            (
                "[![a](https://x.test/p.png)](https://y.test)",
                "<a href=\"https://y.test\"><span data-md=\"!(https://x.test/p.png)\">a</span></a>",
            ),
        ] {
            assert_eq!(inline(text), html, "{text}");
        }
    }

    #[test]
    fn a_document_that_is_not_all_there_is_not_typed_in() {
        let is_typed = |data: &[u8]| doc_state(data)["canEdit"] == true;
        assert!(is_typed(b"\xEF\xBB\xBF# Plan"));
        assert_eq!(doc_state(b"\xEF\xBB\xBF# Plan")["design"], "# Plan");
        let endless = "&&&&&&&& &&&&&&&&\n\n".repeat(600_000);
        for data in [b"# Caf\xE9", endless.as_bytes()] {
            assert!(!is_typed(data));
        }
    }

    #[test]
    fn headings_have_anchors() {
        assert_eq!(
            unplaced("## Open *questions*!"),
            "<h2 id=\"open-questions\">Open <em>questions</em>!</h2>\n"
        );
        let html = doc_html("# A\n# a\n# \"><b>\n# Größe 2");
        for id in ["\"a\"", "\"a-1\"", "\"b\"", "\"größe-2\""] {
            assert!(html.contains(&format!("id={id}")), "{id} in {html}");
        }
    }

    #[test]
    fn a_table_is_kept_whole() {
        let columns: Vec<_> = (1..=15).map(|n| format!("c{n}")).collect();
        let rows: Vec<_> = (1..=300).map(|n| format!("| r{n} |")).collect();
        let html = doc_html(&format!(
            "|{}|\n|{}\n{}",
            columns.join("|"),
            "-:|".repeat(15),
            rows.join("\n")
        ));
        assert!(html.contains(">c15</th>"));
        assert!(html.contains("<td style=\"text-align:right\">r300</td>"));
        assert!(!html.contains("<p>"), "no row falls out of the table");
        assert_eq!(html.matches("<td colspan=\"14\">").count(), 300);
    }

    #[test]
    fn a_text_with_code_blocks_in_a_code_block() {
        let inner = "Run:\n```sh\nls\n```\nThen stop.\n";
        for (open, close) in [("```markdown", "```"), ("```", "```"), ("~~~~md", "~~~~")] {
            let inner = if open.starts_with('~') {
                inner.replace("```", "~~~~")
            } else {
                inner.to_owned()
            };
            let html = unplaced(&format!("a\n\n{open}\n{inner}{close}\n\nb"));
            assert_eq!(
                html,
                format!(
                    "<p>a</p>\n<pre><code>{}</code></pre>\n<p>b</p>\n",
                    escape(inner.trim_end())
                ),
                "{open}"
            );
        }
        let twice = "```md\n```md\n```js\n1\n```\n```\n```\nafter";
        assert!(
            unplaced(twice).ends_with("</code></pre>\n<p>after</p>\n"),
            "{}",
            doc_html(twice)
        );
    }

    #[test]
    fn views_hold_only_what_is_escaped() {
        let hostile = "</pre></figure></main><script>evil()</script>";
        for (kind, entry) in [(Kind::Doc, "doc.md"), (Kind::Diagram, "diagram.mmd")] {
            let html = view_html(kind, entry, hostile.as_bytes());
            assert!(!html.contains("<script>evil"), "{html}");
            assert!(html.contains("<script src=\"/.aere-view.js\">"));
            assert_eq!(html.contains(".aere-mermaid.js"), kind == Kind::Diagram);
        }
        let picture = view_html(Kind::Image, "image.png", b"\x89PNG");
        assert!(picture.contains("<img class=\"picture\" alt=\"\" src=\"image.png\">"));
        let video = view_html(Kind::Video, "video.mp4", b"\x00\x00\x00\x10ftypisom");
        assert!(video.contains("<body class=\"video\">"), "{video}");
        assert!(
            video.contains(
                "<video class=\"video\" controls playsinline preload=\"metadata\" src=\"video.mp4\"></video>"
            ),
            "{video}"
        );
        assert!(view_html(Kind::Diagram, "diagram.svg", b"<svg/>").contains("src=\"diagram.svg\""));
        assert_eq!(view_html(Kind::Page, "index.html", b"<p>"), "<p>");
    }

    /// What an agent hands over is drawn without anyone asking, so nothing it writes may take long. (If one of these took a time that grows
    /// with the square of its size, this would not end.)
    #[test]
    fn no_text_makes_it_slow() {
        let fill = |piece: &str| piece.repeat(1_000_000 / piece.len());
        let mut texts: Vec<String> = [
            "[",
            "]",
            "[a](b) ",
            "[a](",
            "![a](b \"",
            "![",
            "*a ",
            "**a",
            "*a_",
            "_a*b~~c`",
            "` `` ``` ",
            "[[a]",
            "\\[",
            "http://",
            "http://.",
            "<",
            "<a ",
            "<!--",
            "&",
            "&#",
            "a",
            "|a|b|\n|-|-|\n",
            "> ",
            "- ",
            "1. ",
            "# a\n",
            "```\n",
            "```md\n",
            "```md\n```sh\n",
            "~~~\n",
            "[a]: b\n",
            "[a][",
            "a\n",
            "\n",
            "* * ",
            "  - a\n",
            "<?",
            "<![CDATA[",
            "~",
            "~~",
            "$",
            "- [x] a\n",
            "> [!NOTE]\n",
            "`",
            "a`",
            "(",
            "\t",
        ]
        .map(fill)
        .into();
        texts.push(format!("[{}", fill("[a](b) ")));
        texts.push(format!("|{}\n|", fill("a|")));
        texts.push(format!(
            "{}|\n{}|\n{}",
            "|a".repeat(200_000),
            "|-".repeat(200_000),
            "|\n".repeat(200_000)
        ));
        texts.push(
            (0..5_000)
                .map(|n| format!("{}- a\n", " ".repeat(n % 500)))
                .collect(),
        );
        texts.push((1..1_400).map(|n| "`".repeat(n) + " ").collect());
        for text in &texts {
            assert!(doc_html(text).len() < HTML_BYTES + 10_000_000);
        }
    }

    #[test]
    fn a_document_that_would_be_endless_is_cut_with_words() {
        let html = doc_html(&"&&&&&&&& &&&&&&&&\n\n".repeat(600_000));
        assert!(html.len() < HTML_BYTES + 1_000);
        assert!(html.trim_end().ends_with("too long to show.</p>"));
    }

    #[test]
    fn the_mark_before_a_text_is_no_part_of_it() {
        let html = view_html(Kind::Doc, "doc.md", "\u{FEFF}# Title".as_bytes());
        assert!(html.contains(">Title</h1>"));
        assert!(
            !view_html(Kind::Diagram, "diagram.mmd", "\u{FEFF}graph TD".as_bytes())
                .contains('\u{FEFF}')
        );
    }
}
