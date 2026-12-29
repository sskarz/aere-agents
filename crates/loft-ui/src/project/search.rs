// Changed for Aere Agents: new here.
//! What the search field and the button beside it find among a project's threads and artifacts. Every word has to appear, whatever its case and its
//! accents ("export" finds "Éxport"). No window code.

use std::ops::Range;
use unicode_normalization::UnicodeNormalization as _;
use unicode_normalization::char::is_combining_mark;

/// Longer than this nobody searches: what is pasted into the field is cut.
pub(crate) const QUERY_CHARACTERS: usize = 200;

/// One character as it is compared: small, without accents, as wide as any.
fn folded(c: char) -> impl Iterator<Item = char> {
    std::iter::once(c)
        .nfkd()
        .filter(|c| !is_combining_mark(*c))
        .flat_map(char::to_lowercase)
        // ("İ" gets its dot back as a mark when it is made small.)
        .filter(|c| !is_combining_mark(*c))
}

pub(crate) fn fold(text: &str) -> String {
    text.chars().flat_map(folded).collect()
}

/// What is looked for.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Query {
    /// As it was typed, without the space around it.
    pub typed: String,
    words: Vec<String>,
}

impl Query {
    pub fn new(typed: &str) -> Self {
        let typed: String = typed.trim().chars().take(QUERY_CHARACTERS).collect();
        let words = fold(&typed)
            .split_whitespace()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        Self { typed, words }
    }

    pub fn is_empty(&self) -> bool {
        self.typed.is_empty()
    }

    /// `folded` has every word somewhere.
    pub fn finds(&self, folded: &str) -> bool {
        self.words.iter().all(|word| folded.contains(word.as_str()))
    }

    /// One of the words is this one.
    pub fn has_word(&self, word: &str) -> bool {
        self.words.iter().any(|w| w == word)
    }

    /// Where the words stand in `text`, in order and never over each other.
    pub fn marks(&self, text: &str) -> Vec<Range<usize>> {
        if self.words.is_empty() {
            return Vec::new();
        }
        // Each byte of the folded text knows the character it came from.
        let mut all = String::with_capacity(text.len());
        let mut from = Vec::with_capacity(text.len());
        for (at, c) in text.char_indices() {
            for f in folded(c) {
                all.push(f);
                from.resize(all.len(), at..at + c.len_utf8());
            }
        }
        let mut marks: Vec<Range<usize>> = Vec::new();
        for word in &self.words {
            for (at, found) in all.match_indices(word.as_str()) {
                let end = at + found.len() - 1;
                marks.push(from[at].start..from[end].end);
            }
        }
        marks.sort_by_key(|mark| (mark.start, mark.end));
        marks.dedup_by(|next, last| {
            let touches = next.start <= last.end;
            if touches {
                last.end = last.end.max(next.end);
            }
            touches
        });
        // An accent written as a character of its own belongs to the letter before it.
        for mark in &mut marks {
            let rest = text[mark.end..].chars();
            let accents = rest.take_while(|c| is_combining_mark(*c));
            mark.end += accents.map(char::len_utf8).sum::<usize>();
        }
        marks
    }
}

/// What the list is narrowed to.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) enum Filter {
    #[default]
    Everything,
    /// It finished since the person looked at it.
    Unread,
    PullRequest,
    Artifact,
    Agent(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_word_has_to_appear_whatever_its_case_and_accents() {
        let text = fold("t3 · Éxport fix\nCodex\nclaude/export-2 #110");
        let finds = |query: &str| Query::new(query).finds(&text);
        assert!(finds("export"));
        assert!(finds("EXPÖRT codex"));
        assert!(finds("  #110 t3 "));
        assert!(finds("ｅｘｐｏｒｔ"));
        assert!(!finds("export opencode"));
        // No words: everything.
        assert!(finds("   "));
    }

    #[test]
    fn found_words_are_marked_where_they_stand() {
        let marked = |query: &str, text: &str| {
            let marks = Query::new(query).marks(text);
            marks
                .into_iter()
                .map(|m| text[m].to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(marked("export", "Fix Éxport, export"), ["Éxport", "export"]);
        // Written as two characters.
        assert_eq!(marked("e", "E\u{301}a"), ["E\u{301}"]);
        // Words that lie over each other or touch are one mark.
        assert_eq!(marked("abc bcd", "xabcdx"), ["abcd"]);
        assert_eq!(marked("", "abc"), [""; 0]);
        // One character that is several when folded is marked whole.
        assert_eq!(marked("f", "ﬁne"), ["ﬁ"]);
        assert_eq!(marked("i", "İstanbul"), ["İ"]);
    }

    #[test]
    fn marks_always_lie_between_characters() {
        let text = "ẞ İ ﬃ 日本 e\u{301}\u{301} 👩‍👩‍👧 \u{301}x";
        for query in ["s", "ss i", "f", "日", "e x", "\u{301}", "👩"] {
            for mark in Query::new(query).marks(text) {
                assert!(text.get(mark.clone()).is_some(), "{query}: {mark:?}");
            }
        }
    }

    #[test]
    fn what_is_pasted_is_cut() {
        assert_eq!(
            Query::new(&"é".repeat(5_000)).typed.chars().count(),
            QUERY_CHARACTERS
        );
        // Only an accent is no word.
        assert!(Query::new("\u{301}").finds("a"));
    }
}
