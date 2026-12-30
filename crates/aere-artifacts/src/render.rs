//! The HTML that Aere itself writes to show a document, a diagram or a picture (a page is shown as it was made).
//!
//! All of an agent's text is escaped: raw HTML in a document shows as text. Links go to the web, to a mail address or to a place in the same
//! document; pictures are files of the same artifact. Mermaid (bundled, no network) draws the diagrams, at its "strict" level.

use std::collections::HashMap;
use std::iter::Peekable;

use percent_encoding::{AsciiSet, CONTROLS, percent_decode_str, utf8_percent_encode};
use pulldown_cmark::{
    Alignment, BlockQuoteKind, CodeBlockKind, Event, Options, Parser, Tag, TagEnd, TextMergeStream,
};

use serde_json::{Map, Value, json};

use crate::design::{DESIGN_FILE, Files, is_page};
use crate::payload::{Kind, extension, is_safe_name};
use crate::serve::{
    CANVAS_FILE, CANVAS_STYLE_FILE, KIT_FILE, MERMAID_FILE, SCRIPT_FILE, opens_outside,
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
    let text = String::from_utf8_lossy(data);
    // (The mark that Windows' programs put before UTF-8 is no part of it.)
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(&text);
    match kind {
        // (A design's is `canvas_html`.)
        Kind::Page | Kind::Design => text.to_owned(),
        Kind::Doc => document(
            &format!("<main class=\"doc\">\n{}</main>", doc_html(text)),
            "doc",
        ),
        Kind::Diagram if extension(entry) != "svg" => document(&mermaid_html(text), "diagram"),
        Kind::Diagram | Kind::Image => document(
            &format!(
                "<img class=\"picture\" alt=\"\" src=\"{}\">",
                escape(&encoded(entry))
            ),
            "picture",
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

/// Aere's canvas with a design on it. `state`: [`canvas_state`].
pub(crate) fn canvas_html(state: &Value) -> String {
    // ("<" can't stand in it: nothing that a page says ends the element.)
    let state = state.to_string().replace('<', "\\u003c");
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width,initial-scale=1,maximum-scale=1,viewport-fit=cover\">\n\
         <link rel=\"stylesheet\" href=\"/{KIT_FILE}\"><link rel=\"stylesheet\" href=\"/{CANVAS_STYLE_FILE}\"></head>\n\
         <body><script type=\"application/json\" id=\"aere-state\">{state}</script>\
         <script src=\"/{CANVAS_FILE}\"></script></body></html>"
    )
}

fn document(body: &str, kind: &str) -> String {
    let mermaid = if body.contains(MERMAID_BLOCK) {
        format!("<script src=\"/{MERMAID_FILE}\"></script>")
    } else {
        String::new()
    };
    let css = include_str!("../assets/view.css");
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width\">\n\
         <link rel=\"stylesheet\" href=\"/{KIT_FILE}\"><style>{css}</style></head>\n\
         <body class=\"{kind}\">{body}{mermaid}<script src=\"/{SCRIPT_FILE}\"></script></body></html>"
    )
}

fn mermaid_html(source: &str) -> String {
    format!(
        "<figure {MERMAID_BLOCK}><div class=\"drawing\"></div><p class=\"problem\" hidden></p>\
         <pre class=\"source\" hidden>{}</pre></figure>\n",
        escape(source)
    )
}

/// A document's Markdown (CommonMark with GitHub's tables, tasks, struck words and alerts) as HTML.
pub fn doc_html(markdown: &str) -> String {
    let markdown = with_nested_fences(markdown);
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_GFM;
    let mut writer = Writer::default();
    let mut events = TextMergeStream::new(Parser::new_ext(&markdown, options)).peekable();
    while let Some(event) = events.next() {
        writer.write(event, &mut events);
        if writer.out.len() > HTML_BYTES {
            writer.out.push_str(
                "\n<p class=\"problem\">The rest of this document is too long to show.</p>\n",
            );
            break;
        }
    }
    writer.out
}

#[derive(Default)]
struct Writer {
    out: String,
    /// How often each heading's anchor was given.
    anchors: HashMap<String, usize>,
    /// Where the open heading's tag ends, and its words so far.
    heading: Option<(usize, String)>,
    /// Whether each open link is one.
    links: Vec<bool>,
    alignments: Vec<Alignment>,
    cell: usize,
    in_head: bool,
}

impl Writer {
    fn write<'a>(
        &mut self,
        event: Event<'a>,
        rest: &mut Peekable<impl Iterator<Item = Event<'a>>>,
    ) {
        match event {
            Event::Start(tag) => self.open(tag, rest),
            Event::End(tag) => self.close(tag),
            Event::Text(text) => {
                self.said(&text);
                if self.links.is_empty() {
                    self.text(&text)
                } else {
                    push_escaped(&mut self.out, &text)
                }
            }
            Event::Code(text) => {
                self.said(&text);
                self.out.push_str("<code>");
                push_escaped(&mut self.out, &text);
                self.out.push_str("</code>");
            }
            // Raw HTML is what it says, not what it would do.
            Event::Html(text)
            | Event::InlineHtml(text)
            | Event::InlineMath(text)
            | Event::DisplayMath(text) => {
                self.said(&text);
                push_escaped(&mut self.out, &text);
            }
            Event::FootnoteReference(name) => push_escaped(&mut self.out, &name),
            Event::SoftBreak => {
                self.said(" ");
                self.out.push('\n');
            }
            Event::HardBreak => {
                self.said(" ");
                self.out.push_str("<br>");
            }
            Event::Rule => self.out.push_str("<hr>\n"),
            Event::TaskListMarker(is_done) => {
                self.out.push_str(if is_done {
                    "<input type=\"checkbox\" disabled checked> "
                } else {
                    "<input type=\"checkbox\" disabled> "
                });
            }
        }
    }

    fn said(&mut self, text: &str) {
        if let Some((_, words)) = &mut self.heading {
            words.push_str(text);
        }
    }

    fn open<'a>(&mut self, tag: Tag<'a>, rest: &mut Peekable<impl Iterator<Item = Event<'a>>>) {
        match tag {
            Tag::Paragraph => self.out.push_str("<p>"),
            Tag::HtmlBlock => self.out.push_str("<p>"),
            Tag::Heading { level, .. } => {
                self.out.push_str(&format!("<{level}>"));
                self.heading = Some((self.out.len() - 1, String::new()));
            }
            Tag::BlockQuote(alert) => {
                self.out.push_str("<blockquote>");
                if let Some(alert) = alert {
                    self.out
                        .push_str(&format!("<p><strong>{}</strong></p>\n", alert_name(alert)));
                }
            }
            Tag::CodeBlock(CodeBlockKind::Fenced(info)) if is_mermaid(&info) => {
                self.out.push_str(&mermaid_html(&code(rest)));
            }
            Tag::CodeBlock(_) => {
                self.out.push_str("<pre><code>");
                push_escaped(&mut self.out, &code(rest));
                self.out.push_str("</code></pre>\n");
            }
            Tag::List(None) => self.out.push_str("<ul>"),
            Tag::List(Some(1)) => self.out.push_str("<ol>"),
            Tag::List(Some(start)) => self.out.push_str(&format!("<ol start=\"{start}\">")),
            Tag::Item => {
                let is_task = matches!(rest.peek(), Some(Event::TaskListMarker(_)));
                self.out.push_str(if is_task {
                    "<li class=\"task\">"
                } else {
                    "<li>"
                });
            }
            Tag::Table(alignments) => {
                self.alignments = alignments;
                self.out.push_str("<div class=\"table\"><table>");
            }
            Tag::TableHead => {
                (self.in_head, self.cell) = (true, 0);
                self.out.push_str("<thead><tr>");
            }
            Tag::TableRow => {
                self.cell = 0;
                self.out.push_str("<tr>");
            }
            Tag::TableCell => {
                let side = match self.alignments.get(self.cell) {
                    Some(Alignment::Center) => " class=\"center\"",
                    Some(Alignment::Right) => " class=\"right\"",
                    _ => "",
                };
                self.cell += 1;
                self.out.push_str(if self.in_head { "<th" } else { "<td" });
                self.out.push_str(side);
                self.out.push('>');
            }
            Tag::Emphasis => self.out.push_str("<em>"),
            Tag::Strong => self.out.push_str("<strong>"),
            Tag::Strikethrough => self.out.push_str("<del>"),
            Tag::Link { dest_url, .. } => {
                let is_link = self.links.is_empty() && may_link(&dest_url);
                if is_link {
                    self.out.push_str("<a href=\"");
                    push_escaped(&mut self.out, &dest_url);
                    self.out.push_str("\">");
                }
                self.links.push(is_link);
            }
            Tag::Image { dest_url, .. } => self.picture(&dest_url, &label(rest)),
            // (Nothing that is turned on makes these.)
            Tag::FootnoteDefinition(_)
            | Tag::DefinitionList
            | Tag::DefinitionListTitle
            | Tag::DefinitionListDefinition
            | Tag::Superscript
            | Tag::Subscript
            | Tag::MetadataBlock(_) => {}
        }
    }

    fn close(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph | TagEnd::HtmlBlock => self.out.push_str("</p>\n"),
            TagEnd::Heading(level) => {
                if let Some((at, words)) = self.heading.take() {
                    let anchor = self.anchor(&words);
                    self.out
                        .insert_str(at, &format!(" id=\"{}\"", escape(&anchor)));
                }
                self.out.push_str(&format!("</{level}>\n"));
            }
            TagEnd::BlockQuote(_) => self.out.push_str("</blockquote>\n"),
            TagEnd::List(is_ordered) => {
                self.out
                    .push_str(if is_ordered { "</ol>\n" } else { "</ul>\n" })
            }
            TagEnd::Item => self.out.push_str("</li>"),
            TagEnd::Table => self.out.push_str("</tbody></table></div>\n"),
            TagEnd::TableHead => {
                self.in_head = false;
                self.out.push_str("</tr></thead><tbody>\n");
            }
            TagEnd::TableRow => self.out.push_str("</tr>\n"),
            TagEnd::TableCell => self
                .out
                .push_str(if self.in_head { "</th>" } else { "</td>" }),
            TagEnd::Emphasis => self.out.push_str("</em>"),
            TagEnd::Strong => self.out.push_str("</strong>"),
            TagEnd::Strikethrough => self.out.push_str("</del>"),
            TagEnd::Link => {
                if self.links.pop() == Some(true) {
                    self.out.push_str("</a>");
                }
            }
            TagEnd::CodeBlock
            | TagEnd::Image
            | TagEnd::FootnoteDefinition
            | TagEnd::DefinitionList
            | TagEnd::DefinitionListTitle
            | TagEnd::DefinitionListDefinition
            | TagEnd::Superscript
            | TagEnd::Subscript
            | TagEnd::MetadataBlock(_) => {}
        }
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

    fn picture(&mut self, target: &str, label: &str) {
        self.said(label);
        let name = percent_decode_str(target.strip_prefix("./").unwrap_or(target))
            .decode_utf8()
            .unwrap_or_default();
        // One from elsewhere isn't loaded: its address stays as a link.
        if !target.contains(':') && is_safe_name(&name) {
            self.out.push_str("<img alt=\"");
            push_escaped(&mut self.out, label);
            self.out.push_str("\" src=\"");
            push_escaped(&mut self.out, &encoded(&name));
            self.out.push_str("\">");
            return;
        }
        let label = escape(if label.is_empty() { target } else { label });
        if self.links.is_empty() && may_link(target) {
            self.out
                .push_str(&format!("<a href=\"{}\">{label}</a>", escape(target)));
        } else {
            self.out.push_str(&label);
        }
    }

    /// Text outside a link: an address in it is one.
    fn text(&mut self, mut text: &str) {
        while let Some(at) = address_start(text) {
            let (before, from) = text.split_at(at);
            push_escaped(&mut self.out, before);
            let end = from
                .find(|c: char| c.is_whitespace() || "<>\"'`".contains(c))
                .unwrap_or(from.len());
            let address = without_its_sentence(&from[..end]);
            if opens_outside(address) {
                let address = escape(address);
                self.out
                    .push_str(&format!("<a href=\"{address}\">{address}</a>"));
            } else {
                push_escaped(&mut self.out, address);
            }
            push_escaped(&mut self.out, &from[address.len()..end]);
            text = &from[end..];
        }
        push_escaped(&mut self.out, text);
    }
}

/// An address without the marks of the sentence around it. A ")" that closes one in the address is its own: ".../Rust_(language)".
fn without_its_sentence(address: &str) -> &str {
    let mut open = 0_i64;
    let mut whole = 0;
    for (at, c) in address.char_indices() {
        let is_its_own = match c {
            '(' => {
                open += 1;
                false
            }
            ')' => {
                open -= 1;
                open >= 0
            }
            c => !".,;:!?]*_".contains(c),
        };
        if is_its_own {
            whole = at + c.len_utf8();
        }
    }
    &address[..whole]
}

fn address_start(text: &str) -> Option<usize> {
    text.match_indices("http").map(|(at, _)| at).find(|at| {
        let rest = &text[*at..];
        rest.starts_with("http://") || rest.starts_with("https://")
    })
}

fn may_link(target: &str) -> bool {
    target.starts_with('#') || opens_outside(target)
}

fn alert_name(alert: BlockQuoteKind) -> &'static str {
    match alert {
        BlockQuoteKind::Note => "Note",
        BlockQuoteKind::Tip => "Tip",
        BlockQuoteKind::Important => "Important",
        BlockQuoteKind::Warning => "Warning",
        BlockQuoteKind::Caution => "Caution",
    }
}

fn is_mermaid(info: &str) -> bool {
    info.split_whitespace()
        .next()
        .is_some_and(|language| language.eq_ignore_ascii_case("mermaid"))
}

/// The text of the code block that has just begun, up to its end.
fn code<'a>(rest: &mut impl Iterator<Item = Event<'a>>) -> String {
    let mut out = String::new();
    for event in rest {
        match event {
            Event::Text(text) => out.push_str(&text),
            Event::End(TagEnd::CodeBlock) => break,
            _ => {}
        }
    }
    out
}

/// The words of the picture that has just begun, up to its end (pictures may stand in each other's words).
fn label<'a>(rest: &mut impl Iterator<Item = Event<'a>>) -> String {
    let (mut out, mut open) = (String::new(), 1);
    for event in rest {
        match event {
            Event::Text(text) | Event::Code(text) | Event::InlineHtml(text) => out.push_str(&text),
            Event::SoftBreak | Event::HardBreak => out.push(' '),
            Event::Start(Tag::Image { .. }) => open += 1,
            Event::End(TagEnd::Image) => {
                open -= 1;
                if open == 0 {
                    break;
                }
            }
            _ => {}
        }
    }
    out
}

/// Agents often put a Markdown text with code blocks of its own in a ```` ```markdown ```` block, with three marks for both. By the book the
/// inner block's end would close the outer one: the rest of the text would stand outside the box, and the outer block's own end would open a
/// new one. So in a block of Markdown, plain text or no named language, a fence with a language opens a block inside it, and the next bare
/// one closes that. Such an outer block gets longer fences here, which says the same by the book. Where the fences don't pair up by the end
/// of the text, all from that block on is left as it is.
fn with_nested_fences(markdown: &str) -> String {
    let lines: Vec<&str> = markdown.split_inclusive('\n').collect();
    let mut out = String::with_capacity(markdown.len() + 16);
    let mut at = 0;
    let mut in_list = false;
    while at < lines.len() {
        let line = lines[at];
        let start = fence_start(line, in_list);
        if !line.trim().is_empty() && (has_list_mark(line) || !line.starts_with([' ', '\t'])) {
            in_list = has_list_mark(line);
        }
        let Some((start, mut fence)) =
            start.and_then(|start| Some((start, Fence::opening(line, start)?)))
        else {
            out.push_str(lines[at]);
            at += 1;
            continue;
        };
        let end = (at + 1..lines.len()).find(|line| fence.closes(lines[*line]));
        match end {
            Some(end) if fence.longest_inner > 0 => {
                let more = fence
                    .mark
                    .to_string()
                    .repeat(fence.longest_inner.max(fence.first()) + 1 - fence.first());
                for (index, line) in lines[at..=end].iter().enumerate() {
                    if index == 0 || index == end - at {
                        let start = if index == 0 {
                            start
                        } else {
                            line.len() - line.trim_start().len()
                        };
                        out.push_str(&line[..start]);
                        out.push_str(&more);
                        out.push_str(&line[start..]);
                    } else {
                        out.push_str(line);
                    }
                }
                at = end + 1;
            }
            Some(end) => {
                out.extend(lines[at..=end].iter().copied());
                at = end + 1;
            }
            None => {
                out.extend(lines[at..].iter().copied());
                break;
            }
        }
    }
    out
}

/// Where a line's own words begin: after what makes it an item of a list ("- ", "2. "), also of one in another.
fn after_list_marks(line: &str) -> usize {
    let mut at = 0;
    loop {
        let rest = line[at..].trim_start_matches([' ', '\t']);
        let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        let mark = match rest.as_bytes().get(digits) {
            Some(b'-' | b'*' | b'+') if digits == 0 => 1,
            Some(b'.' | b')') if (1..=9).contains(&digits) => digits + 1,
            _ => return at,
        };
        if !rest[mark..].starts_with([' ', '\t']) {
            return at;
        }
        at = line.len() - rest.len() + mark;
    }
}

fn has_list_mark(line: &str) -> bool {
    after_list_marks(line) > 0
}

/// Where a code block's fence could begin in a line. None: it is so far in that the line itself is code.
fn fence_start(line: &str, in_list: bool) -> Option<usize> {
    let from = after_list_marks(line);
    let rest = &line[from..];
    let start = rest.trim_start_matches([' ', '\t']);
    let gap = &rest[..rest.len() - start.len()];
    let is_code = !in_list && from == 0 && (gap.contains('\t') || gap.len() > 3);
    (!is_code).then(|| line.len() - start.len())
}

/// How far in a line's text begins after `before`: a tab goes on to the next multiple of four.
fn width(before: &str) -> usize {
    before.chars().fold(0, |column, char| match char {
        '\t' => column / 4 * 4 + 4,
        _ => column + 1,
    })
}

#[derive(Clone, Copy)]
struct Level {
    /// How many marks it began with.
    run: usize,
    /// How far in, as `width` counts.
    column: usize,
    /// Whether others may open in it.
    nests: bool,
}

/// An open code block's fences.
struct Fence {
    mark: char,
    /// The blocks that are open, each inside the one before.
    levels: Vec<Level>,
    /// The longest fence of a block inside.
    longest_inner: usize,
}

impl Fence {
    /// The block that `line` opens, whose fence could begin at `start`.
    fn opening(line: &str, start: usize) -> Option<Self> {
        let column = width(&line[..start]);
        let line = line[start..].trim();
        let mark = line
            .chars()
            .next()
            .filter(|mark| matches!(mark, '`' | '~'))?;
        let info = line.trim_start_matches(mark);
        let run = line.len() - info.len();
        // "```rm -rf x```" on one line is code inside a sentence.
        if run < 3 || (mark == '`' && info.contains(mark)) {
            return None;
        }
        Some(Self {
            mark,
            levels: vec![Level {
                run,
                column,
                nests: Self::nests(info),
            }],
            longest_inner: 0,
        })
    }

    fn first(&self) -> usize {
        self.levels.first().map_or(0, |level| level.run).max(3)
    }

    /// Reads the block's next line. Whether it closes the block.
    fn closes(&mut self, line: &str) -> bool {
        let marks = after_list_marks(line);
        let column = width(&line[..line.len() - line[marks..].trim_start().len()]);
        let line = line[marks..].trim();
        let info = line.trim_start_matches(self.mark);
        let run = line.len() - info.len();
        let Some(level) = self
            .levels
            .last()
            .copied()
            // (Further in, it is a line of the code.)
            .filter(|level| run >= level.run && column <= level.column + 3)
        else {
            return false;
        };
        if info.is_empty() {
            // (An item of a list may begin with a block, never with a block's end.)
            if marks > 0 {
                return false;
            }
            if self.levels.len() == 1 {
                return true;
            }
            self.longest_inner = self.longest_inner.max(run);
            self.levels.pop();
        } else if level.nests && info.starts_with(char::is_alphabetic) && !info.contains(self.mark)
        {
            // "```json" opens a block in this one; "```npm i``` first" and "``` ends it" are words.
            self.longest_inner = self.longest_inner.max(run);
            self.levels.push(Level {
                run,
                column,
                nests: Self::nests(info),
            });
        }
        false
    }

    fn nests(info: &str) -> bool {
        let language = info
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        ["", "markdown", "md", "mdx", "text", "txt", "plaintext"].contains(&language.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inline(markdown: &str) -> String {
        let html = doc_html(markdown);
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
            inline("[a](https://x.test/?a=1&b=2)"),
            "<a href=\"https://x.test/?a=1&amp;b=2\">a</a>"
        );
        assert_eq!(
            inline("[up](#top) [m](mailto:a@x.test)"),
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
            assert!(!inline(&format!("[a](<{bad}>)")).contains("<a "), "{bad}");
            assert!(
                !inline(&format!("![a](<{bad}>)")).contains("<img") || bad == "other.md",
                "{bad}"
            );
            assert!(
                !inline(&format!("[a]\n\n[a]: <{bad}>")).contains("<a "),
                "{bad}"
            );
        }
        assert_eq!(
            inline("![a \"b\"](./img/one.png)"),
            "<img alt=\"a &quot;b&quot;\" src=\"img/one.png\">"
        );
        assert_eq!(
            inline("![](a%20b%23.png)"),
            "<img alt=\"\" src=\"a%20b%23.png\">"
        );
        for bad in [
            "../x.png",
            "%2e%2e/x.png",
            "/x.png",
            ".aere-view.js",
            "a//b.png",
        ] {
            assert!(!inline(&format!("![a]({bad})")).contains("<img"), "{bad}");
        }
        assert_eq!(
            inline("![a](https://x.test/p.png)"),
            "<a href=\"https://x.test/p.png\">a</a>",
            "a web picture isn't loaded"
        );
        assert!(!inline("[a](https://x.test/\"onmouseover=\"b)").contains("\"onmouseover"));
        assert!(!inline("[a](https://x.test/&quot;onmouseover=&quot;b)").contains("\"onmouseover"));
        assert_eq!(
            inline("snake_case_name and 2 * 3 * 4"),
            "snake_case_name and 2 * 3 * 4"
        );
    }

    #[test]
    fn labels_and_targets_may_nest() {
        assert_eq!(
            inline("[a [b] c](https://x.test/w_(y)) z"),
            "<a href=\"https://x.test/w_(y)\">a [b] c</a> z"
        );
        assert_eq!(
            inline("[![p](a.png)](https://x.test)"),
            "<a href=\"https://x.test\"><img alt=\"p\" src=\"a.png\"></a>"
        );
        assert_eq!(
            inline("[![p](https://y.test/a.png)](https://x.test)"),
            "<a href=\"https://x.test\">p</a>"
        );
        assert_eq!(
            inline("[**b**](<https://x.test> \"t\")"),
            "<a href=\"https://x.test\"><strong>b</strong></a>"
        );
        assert_eq!(
            inline("![a ![b](c.png) d](e.png)"),
            "<img alt=\"a b d\" src=\"e.png\">"
        );
        assert_eq!(inline("[a] (b) [c"), "[a] (b) [c");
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

    #[test]
    fn blocks() {
        assert_eq!(doc_html("a\nb  \nc"), "<p>a\nb<br>c</p>\n");
        assert_eq!(
            doc_html("- a\n  - b\n- c\n"),
            "<ul><li>a<ul><li>b</li></ul>\n</li><li>c</li></ul>\n"
        );
        assert_eq!(
            doc_html("3. a\n4. b"),
            "<ol start=\"3\"><li>a</li><li>b</li></ol>\n"
        );
        assert_eq!(
            doc_html("- [x] a\n- [ ] b"),
            "<ul><li class=\"task\"><input type=\"checkbox\" disabled checked> a</li>\
             <li class=\"task\"><input type=\"checkbox\" disabled> b</li></ul>\n"
        );
        assert_eq!(
            doc_html("> [!WARNING]\n> hot"),
            "<blockquote><p><strong>Warning</strong></p>\n<p>hot</p>\n</blockquote>\n"
        );
        assert_eq!(
            doc_html("~~a~~ *b*\n\n---"),
            "<p><del>a</del> <em>b</em></p>\n<hr>\n"
        );
        assert_eq!(
            doc_html("```rs\na<b\n```"),
            "<pre><code>a&lt;b\n</code></pre>\n"
        );
    }

    #[test]
    fn headings_have_anchors() {
        assert_eq!(
            doc_html("## Open *questions*!"),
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
        assert!(html.contains("<td class=\"right\">r300</td>"));
        assert!(!html.contains("<p>"), "no row falls out of the table");
        assert_eq!(html.matches("<td").count(), 300 * 15);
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
            let html = doc_html(&format!("a\n\n{open}\n{inner}{close}\n\nb"));
            assert_eq!(
                html,
                format!(
                    "<p>a</p>\n<pre><code>{}</code></pre>\n<p>b</p>\n",
                    escape(&inner)
                ),
                "{open}"
            );
        }
        let twice = "```md\n```md\n```js\n1\n```\n```\n```\nafter";
        assert!(
            doc_html(twice).ends_with("</code></pre>\n<p>after</p>\n"),
            "{}",
            doc_html(twice)
        );
        // They don't pair up: by the book.
        let unpaired = "```md\n```sh\nls\n```\nafter";
        assert_eq!(with_nested_fences(unpaired), unpaired);
        for as_it_is in [
            "```js\n```x\n```\n",
            "```\na\n```\n```\nb\n```",
            "```npm i``` first\n```\na\n```",
            "a\r\n```\r\nb\r\n```\r\n",
            // A block in a list, and lines that are code because of the room before them.
            "- ```js\n  a\n  ```\n\ntext\n\n```js\nb\n```\n\ntext\n\n```\nc\n```\n\n# After\n",
            "1. 2) ```\n  a\n  ```\n\n```\nc\n```\n\n```js\nd\n```\n",
            "    ```\n\n```js\na\n```\n\n```\nb\n```\n\n# After\n",
            "```python\n    ```\n    x\n    ```\n```\n\n```js\na\n```\n\n```\nb\n```\n\n# After\n",
            "```python\n\t```\n\tx\n\t```\n```\n\n```js\na\n```\n\n```\nb\n```\n\n# After\n",
            "```python\n  \t```\n```\n\n```js\na\n```\n\n```\nb\n```\n\n# After\n",
            "-\t```js\n\ta\n       ```\n\n```\nb\n```\n\n```js\nc\n```\n\n# After\n",
            "```text\n- ```\n```\n\n```\nb\n```\n\n# After\n",
            "\t```\n\n```js\na\n```\n\n```\nb\n```\n\n# After\n",
        ] {
            assert_eq!(with_nested_fences(as_it_is), as_it_is);
        }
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
    fn a_text_with_code_blocks_in_a_list() {
        let html = doc_html("- ```md\n  a\n  ```sh\n  ls\n  ```\n  b\n  ```\n\nafter");
        assert!(
            html.contains("<code>a\n```sh\nls\n```\nb\n</code>")
                && html.ends_with("<p>after</p>\n"),
            "{html}"
        );
        let html = doc_html("```md\n- ```sh\n  ls\n  ```\nb\n```\nafter");
        assert!(
            html.contains("ls\n  ```\nb\n</code>") && html.ends_with("<p>after</p>\n"),
            "{html}"
        );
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

    #[test]
    fn a_bracket_that_the_address_opened_is_its_own() {
        for (text, address) in [
            (
                "https://x.test/Rust_(language)",
                "https://x.test/Rust_(language)",
            ),
            ("(https://x.test/a)", "https://x.test/a"),
            ("(https://x.test/a_(b)).", "https://x.test/a_(b)"),
            ("https://x.test/a_(b),", "https://x.test/a_(b)"),
            ("https://x.test/a)))", "https://x.test/a"),
        ] {
            assert!(
                inline(text).contains(&format!("<a href=\"{address}\">{address}</a>")),
                "{text}: {}",
                inline(text)
            );
        }
    }
}
