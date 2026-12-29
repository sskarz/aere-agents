//! A new line in the box goes on with the list the caret is in, as in Google Docs:
//!
//! ```text
//! 1. first⇧↩     →  2.          also 1) a. a) A. i. i) I. and the bullets - * •
//! 2. (empty)⇧↩   →  the list ends; an empty item under a parent goes back up to the parent's next number
//! in the middle  →  the items after it are renumbered
//! ```
//!
//! Text in, one change out, so that one undo takes it back. The words stay plain text: the agent reads "2. …".

use std::ops::Range;

/// What a new line does: `text` takes the place of `range`, and the caret goes to `caret` (bytes, in the text after it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewLine {
    pub range: Range<usize>,
    pub text: String,
    pub caret: usize,
}

/// The change a new line at `selection` (bytes) makes in `text`. `None` when the caret isn't in a list item: the new line
/// is a plain one then.
pub fn new_line(text: &str, selection: Range<usize>) -> Option<NewLine> {
    if selection.start > selection.end || text.get(selection.clone()).is_none() {
        return None;
    }
    let line = Line::at(selection.start, text);
    let item = Item::read(line, text)?;
    let words = line.start + item.prefix().len();
    if selection.start < words || is_in_code(line, text) {
        return None;
    }

    // An empty item: the list ends here (the items after it count on from the one before), or goes back up to the list
    // around it.
    if selection.is_empty() && text[words..line.end].chars().all(char::is_whitespace) {
        let whole = line.start..line.end;
        return Some(match item.parent(line, text).and_then(|up| up.next()) {
            Some(up) => change(text, whole, up.prefix(), Some(up.clone()), up.next()),
            None => change(text, whole, String::new(), item.next(), Some(item)),
        });
    }

    let next = item.next()?;
    // A selection over several items: the ones after it follow the last one it took. One that ends in front of an item's
    // words takes that item's number too, so the new number isn't doubled.
    let mut range = selection.clone();
    let mut last_taken = item.clone();
    let mut taken = line;
    while let Some(below) = taken
        .below(text)
        .filter(|below| below.start <= selection.end)
    {
        taken = below;
        let Some(raw) = Raw::read(taken, text) else {
            continue;
        };
        if let Some(other) = item.sibling(&raw) {
            last_taken = other;
        }
        range.end = range.end.max(taken.start + raw.prefix_len());
    }
    let new = format!("\n{}", next.prefix());
    Some(change(text, range, new, last_taken.next(), next.next()))
}

/// `new` in the place of `range`; the items below it that count on from `old` count on from `now` instead.
fn change(
    text: &str,
    range: Range<usize>,
    new: String,
    mut old: Option<Item>,
    mut now: Option<Item>,
) -> NewLine {
    let caret = range.start + new.len();
    let mut out = new;
    let mut end = range.end;
    let mut line = Line::at(range.end, text);
    while let (Some(from), Some(to)) = (&old, &now) {
        let (is, will) = (from.marker(), to.marker());
        if is == will {
            break;
        }
        let Some(below) = line.below(text) else {
            break;
        };
        line = below;
        let words = line.text(text);
        if words.chars().all(char::is_whitespace) {
            continue;
        }
        let within = width(indent(words));
        if within < from.width() {
            break;
        }
        if within > from.width() {
            continue;
        }
        let Some(raw) = Raw::read(line, text).filter(|raw| raw.marker() == is) else {
            break;
        };
        let at = line.start + raw.indent.len();
        out.push_str(&text[end..at]);
        out.push_str(&will);
        end = at + is.len();
        (old, now) = (from.next(), to.next());
    }
    NewLine {
        range: range.start..end,
        text: out,
        caret,
    }
}

/// Between ``` fences a "- " or "1. " is code, not a list.
fn is_in_code(line: Line, text: &str) -> bool {
    let fences = text[..line.start]
        .split_inclusive('\n')
        .filter(|above| {
            let above = above.trim_end_matches(['\n', '\r']);
            let above = above.trim_start_matches([' ', '\t']);
            // "```ls``` lists files" is code within a line, not a fence.
            above.starts_with("```") && !above.trim_start_matches('`').contains('`')
        })
        .count();
    fences % 2 == 1
}

/// How far in an indent goes: a tab counts as four spaces.
fn width(indent: &str) -> usize {
    indent.chars().map(|c| if c == '\t' { 4 } else { 1 }).sum()
}

fn indent(line: &str) -> &str {
    &line[..line.len() - line.trim_start_matches([' ', '\t']).len()]
}

/// One line of the text, without its line break.
#[derive(Clone, Copy)]
struct Line {
    start: usize,
    end: usize,
}

impl Line {
    fn at(at: usize, text: &str) -> Line {
        let start = text[..at].rfind('\n').map_or(0, |n| n + 1);
        let end = text[at..].find('\n').map_or(text.len(), |n| at + n);
        Line { start, end }
    }

    fn text(self, text: &str) -> &str {
        &text[self.start..self.end]
    }

    fn above(self, text: &str) -> Option<Line> {
        (self.start > 0).then(|| Line::at(self.start - 1, text))
    }

    fn below(self, text: &str) -> Option<Line> {
        (self.end + 1 < text.len()).then(|| Line::at(self.end + 1, text))
    }
}

/// A line that looks like a list item: its indent, "2" and "." (or a bullet), and the blanks after them.
struct Raw<'a> {
    indent: &'a str,
    /// "2", "b", "iv", or the bullet itself.
    label: &'a str,
    /// "." or ")"; empty for a bullet.
    delimiter: &'a str,
    gap: &'a str,
}

impl<'a> Raw<'a> {
    fn read(line: Line, text: &'a str) -> Option<Raw<'a>> {
        let line = line.text(text);
        let indent = indent(line);
        let rest = &line[indent.len()..];
        let (label, delimiter) = match rest.chars().next()? {
            bullet @ ('-' | '*' | '•') => (&rest[..bullet.len_utf8()], ""),
            _ => {
                let label = &rest[..rest.find(['.', ')'])?];
                let is_number = matches!(label.len(), 1..=3)
                    && label.bytes().all(|b| b.is_ascii_digit())
                    && (label == "0" || !label.starts_with('0'));
                let is_letters =
                    matches!(label.len(), 1..=6) && label.bytes().all(|b| b.is_ascii_alphabetic());
                if !is_number && !is_letters {
                    return None;
                }
                (label, &rest[label.len()..label.len() + 1])
            }
        };
        let after = &rest[label.len() + delimiter.len()..];
        let gap = &after[..after.len() - after.trim_start_matches([' ', '\t', '\u{a0}']).len()];
        (!gap.is_empty()).then_some(Raw {
            indent,
            label,
            delimiter,
            gap,
        })
    }

    fn marker(&self) -> String {
        format!("{}{}", self.label, self.delimiter)
    }

    fn prefix_len(&self) -> usize {
        self.indent.len() + self.label.len() + self.delimiter.len() + self.gap.len()
    }
}

/// A list item whose place in its list is known.
#[derive(Clone)]
struct Item {
    indent: String,
    kind: Kind,
    gap: String,
}

#[derive(Clone)]
enum Kind {
    Bullet(String),
    Counted(Numbering, u32, String),
}

impl Item {
    /// Any number is an item. A letter or a roman number is one only as the first ("a.", "i.") or right after the one
    /// before it, so "etc. " or "J. Smith" isn't a list, and "i." after "h." is a letter.
    fn read(line: Line, text: &str) -> Option<Item> {
        let raw = Raw::read(line, text)?;
        let kind = if raw.delimiter.is_empty() {
            Kind::Bullet(raw.label.to_owned())
        } else {
            let mut readings = Numbering::ALL
                .into_iter()
                .filter_map(|numbering| Some((numbering, numbering.ordinal(raw.label)?)));
            let readings: Vec<_> = readings.by_ref().collect();
            let before = markers_before(&raw, line, text);
            let follows = |&&(numbering, ordinal): &&(Numbering, u32)| {
                numbering == Numbering::Number
                    || ordinal
                        .checked_sub(1)
                        .and_then(|before| numbering.label(before))
                        .is_some_and(|label| before.contains(&format!("{label}{}", raw.delimiter)))
            };
            let &(numbering, ordinal) = readings
                .iter()
                .find(follows)
                .or_else(|| readings.iter().find(|(_, ordinal)| *ordinal == 1))?;
            Kind::Counted(numbering, ordinal, raw.delimiter.to_owned())
        };
        Some(Item {
            indent: raw.indent.to_owned(),
            kind,
            gap: raw.gap.to_owned(),
        })
    }

    fn marker(&self) -> String {
        match &self.kind {
            Kind::Bullet(bullet) => bullet.clone(),
            Kind::Counted(numbering, ordinal, delimiter) => {
                numbering.label(*ordinal).unwrap_or_default() + delimiter
            }
        }
    }

    fn prefix(&self) -> String {
        format!("{}{}{}", self.indent, self.marker(), self.gap)
    }

    fn width(&self) -> usize {
        width(&self.indent)
    }

    /// The item after this one; `None` past the last one that is counted to ("z.").
    fn next(&self) -> Option<Item> {
        let kind = match &self.kind {
            Kind::Bullet(_) => self.kind.clone(),
            Kind::Counted(numbering, ordinal, delimiter) => {
                numbering.label(ordinal + 1)?;
                Kind::Counted(*numbering, ordinal + 1, delimiter.clone())
            }
        };
        Some(Item {
            kind,
            ..self.clone()
        })
    }

    /// `raw` as an item of this one's own list (same place, same kind of number); `None` when it isn't.
    fn sibling(&self, raw: &Raw) -> Option<Item> {
        let Kind::Counted(numbering, _, delimiter) = &self.kind else {
            return None;
        };
        if width(raw.indent) != self.width() || raw.delimiter != delimiter {
            return None;
        }
        let ordinal = numbering.ordinal(raw.label)?;
        Some(Item {
            indent: raw.indent.to_owned(),
            kind: Kind::Counted(*numbering, ordinal, delimiter.clone()),
            gap: raw.gap.to_owned(),
        })
    }

    /// The item this one sits under: the nearest one above that is less far in, unless other text comes between.
    fn parent(&self, mut line: Line, text: &str) -> Option<Item> {
        while self.width() > 0 {
            line = line.above(text)?;
            match Raw::read(line, text) {
                Some(raw) if width(raw.indent) < self.width() => return Item::read(line, text),
                Some(_) => {}
                None => {
                    let words = line.text(text);
                    let is_blank = words.chars().all(char::is_whitespace);
                    if !is_blank && indent(words).is_empty() {
                        return None;
                    }
                }
            }
        }
        None
    }
}

/// The markers above `line` that sit as far in, up to the item around them. More than the nearest one: people write "1."
/// under "a." without an indent, and "b." still follows.
fn markers_before(raw: &Raw, mut line: Line, text: &str) -> Vec<String> {
    let mut markers = Vec::new();
    if !raw.label.starts_with(|c: char| c.is_ascii_alphabetic()) {
        return markers;
    }
    while let Some(above) = line.above(text) {
        line = above;
        let Some(other) = Raw::read(line, text) else {
            continue;
        };
        match width(other.indent).cmp(&width(raw.indent)) {
            std::cmp::Ordering::Greater => {}
            std::cmp::Ordering::Equal => markers.push(other.marker()),
            std::cmp::Ordering::Less => break,
        }
    }
    markers
}

/// 1 2 3, i ii iii, I II III, a b c, A B C.
#[derive(Clone, Copy, PartialEq)]
enum Numbering {
    Number,
    LowerRoman,
    UpperRoman,
    LowerLetter,
    UpperLetter,
}

impl Numbering {
    /// Roman comes before letters: "i." starts a roman list, as in Google Docs.
    const ALL: [Numbering; 5] = [
        Numbering::Number,
        Numbering::LowerRoman,
        Numbering::UpperRoman,
        Numbering::LowerLetter,
        Numbering::UpperLetter,
    ];

    /// How `ordinal` is written; `None` where this numbering doesn't count.
    fn label(self, ordinal: u32) -> Option<String> {
        match self {
            Numbering::Number => (ordinal <= 999).then(|| ordinal.to_string()),
            Numbering::LowerRoman => {
                const ONES: [&str; 10] =
                    ["", "i", "ii", "iii", "iv", "v", "vi", "vii", "viii", "ix"];
                (1..=39).contains(&ordinal).then(|| {
                    let ordinal = ordinal as usize;
                    "x".repeat(ordinal / 10) + ONES[ordinal % 10]
                })
            }
            Numbering::LowerLetter => (1..=26)
                .contains(&ordinal)
                .then(|| char::from(b'a' + (ordinal - 1) as u8).to_string()),
            Numbering::UpperRoman => {
                Some(Numbering::LowerRoman.label(ordinal)?.to_ascii_uppercase())
            }
            Numbering::UpperLetter => {
                Some(Numbering::LowerLetter.label(ordinal)?.to_ascii_uppercase())
            }
        }
    }

    fn ordinal(self, label: &str) -> Option<u32> {
        if self == Numbering::Number {
            return label.parse().ok();
        }
        (1..=39).find(|&ordinal| self.label(ordinal).as_deref() == Some(label))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `text` after a new line at its "|" ("<…>" a selection); `None` when the new line is a plain one.
    fn after(text: &str) -> Option<String> {
        let selection = match text.find('<') {
            Some(start) => start..text.find('>').unwrap() - 1,
            None => {
                let at = text.find('|').unwrap();
                at..at
            }
        };
        let mut plain = text.replace(['<', '>', '|'], "");
        let new = new_line(&plain, selection)?;
        plain.replace_range(new.range, &new.text);
        plain.insert(new.caret, '|');
        Some(plain)
    }

    #[track_caller]
    fn becomes(text: &str, then: &str) {
        assert_eq!(after(text).as_deref(), Some(then), "{text:?}");
    }

    #[test]
    fn a_new_line_adds_the_next_number() {
        becomes(
            "1. aere bot is already in server|",
            "1. aere bot is already in server\n2. |",
        );
        becomes("Do these:\n1. a\n2. b|", "Do these:\n1. a\n2. b\n3. |");
        becomes("9) a|", "9) a\n10) |");
        // The indent and the gap stay.
        becomes("  1.  a|", "  1.  a\n  2.  |");
        // ⌥Space after the dot.
        becomes("1.\u{a0}a|", "1.\u{a0}a\n2.\u{a0}|");
        assert_eq!(after("999. a|"), None);
        becomes("1. 👩‍👩‍👧 é|", "1. 👩‍👩‍👧 é\n2. |");
    }

    #[test]
    fn letters_roman_numbers_and_bullets() {
        becomes("a. x|", "a. x\nb. |");
        becomes("A) x\nB) y|", "A) x\nB) y\nC) |");
        becomes("i. x|", "i. x\nii. |");
        becomes("i. x\nii. y\niii. z|", "i. x\nii. y\niii. z\niv. |");
        becomes("I. x\nII. y|", "I. x\nII. y\nIII. |");
        becomes("viii. x\nix. y|", "viii. x\nix. y\nx. |");
        // i after h is a letter.
        becomes("h. x\ni. y|", "h. x\ni. y\nj. |");
        // Numbers under a letter, no indent.
        becomes("a. x\n1. y\n2. z\nb. w|", "a. x\n1. y\n2. z\nb. w\nc. |");
        becomes("- x|", "- x\n- |");
        becomes("\t• x|", "\t• x\n\t• |");
    }

    #[test]
    fn plain_text_stays_plain() {
        for text in [
            "hello|",
            "|",
            "1.5 is a number|",
            "1.|",
            "in 2026. ok|",
            "2026. A year|",
            "etc. and so on|",
            "J. Smith wrote|",
            "ok. sure|",
            "mix. it|",
            "1. a\n|",
            "|1. a",
            "1|. a",
            "-5 degrees|",
            "y. x\nz. y|",
            "```\n- x|",
            "1. a\n\n```yaml\n- x|",
            "01. a|",
            "é. a|",
        ] {
            assert_eq!(after(text), None, "{text:?}");
        }
        // After the code block it is a list again.
        becomes("```\ncode\n```\n- x|", "```\ncode\n```\n- x\n- |");
        // Code within a line isn't a block.
        becomes("```ls``` lists\n1. x|", "```ls``` lists\n1. x\n2. |");
    }

    #[test]
    fn an_empty_item_ends_the_list() {
        becomes("1. a\n2. |", "1. a\n|");
        becomes("- a\n- |", "- a\n|");
        becomes("1. a\n2. |\n\nmore", "1. a\n|\n\nmore");
        // Back up to the list around it.
        becomes("1. a\n\ta. b\n\tb. |", "1. a\n\ta. b\n2. |");
        becomes("1. a\n   - b\n   - |\n2. c", "1. a\n   - b\n2. |\n3. c");
        // A change of mind gives the numbers back.
        becomes("1. a\n2. |\n3. b\n4. c", "1. a\n|\n2. b\n3. c");
        // A list further up isn't around it.
        becomes(
            "1. a\n\nOther text.\n\n  - x\n  - |",
            "1. a\n\nOther text.\n\n  - x\n|",
        );
        // No list around it.
        becomes("\t1. a\n\t2. |", "\t1. a\n|");
    }

    #[test]
    fn the_items_after_it_are_renumbered() {
        becomes("1. a|\n2. b\n3. c", "1. a\n2. |\n3. b\n4. c");
        becomes(
            "1. a|\n\tx. deeper\n\n2. b\nend\n3. c",
            "1. a\n2. |\n\tx. deeper\n\n3. b\nend\n3. c",
        );
        // An item's second line.
        becomes(
            "1. a|\n   more on a\n2. b",
            "1. a\n2. |\n   more on a\n3. b",
        );
        // Another list.
        becomes("1. a|\n1. b", "1. a\n2. |\n1. b");
        becomes("9. a|\n10. b\n11. c\n", "9. a\n10. |\n11. b\n12. c\n");
        becomes("a. a|\nb. b", "a. a\nb. |\nc. b");
    }

    #[test]
    fn in_the_middle_and_over_a_selection() {
        becomes("1. one|two", "1. one\n2. |two");
        becomes("1. one<gone>two\n2. b", "1. one\n2. |two\n3. b");
        becomes("1. a<b\n2. c>d\n3. e", "1. a\n2. |d\n3. e");
        becomes("1. a<b\n2. c\n3. d>e\n4. f", "1. a\n2. |e\n3. f");
        // The number isn't doubled.
        becomes("1. a<b\n>2. c\n3. d", "1. a\n2. |c\n3. d");
        becomes("1. a<b\n2>. c\n3. d", "1. a\n2. |c\n3. d");
    }

    #[test]
    fn selections_outside_the_text_are_refused() {
        assert_eq!(new_line("1. a", 9..9), None);
        assert_eq!(new_line("1. é", 4..4), None, "in the middle of a letter");
        #[expect(clippy::reversed_empty_ranges)]
        let backwards = 4..3;
        assert_eq!(new_line("1. a", backwards), None);
    }

    /// The change covers what it changes and nothing more, so that one undo takes back this step alone.
    #[test]
    fn it_is_one_change() {
        let new = new_line("x\n1. a\n2. b\nend", 6..6).unwrap();
        assert_eq!(new.range, 6..9);
        assert_eq!(new.text, "\n2. \n3.");
        assert_eq!(new.caret, 10);
    }
}
