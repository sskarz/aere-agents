// Added for Aere Agents.
//! What a chat is called that nobody named: what its first message asks for,
//! in a few words. As today's app does it (`AgentChatTitle.swift`), word for
//! word, so that the same chat has the same name in both.

use loft_harness::earlier::line;

const MOST_CHARACTERS: usize = 80;
/// A message this short is its own title.
const SHORT: usize = 5;
const MOST_WORDS: usize = 9;
const MOST_OF_WORDS: usize = 60;

/// How people start a request, before what it is about. The longer of two
/// that start alike comes first.
const OPENINGS: &[&str] = &[
    "i would like you to",
    "i would like to",
    "i'd like you to",
    "i'd like to",
    "i want you to",
    "i want to",
    "i need you to",
    "i need to",
    "i need",
    "i want",
    "can you help me",
    "could you help me",
    "can you",
    "could you",
    "would you",
    "will you",
    "can we",
    "could we",
    "we need to",
    "we should",
    "you should",
    "help me to",
    "help me",
    "with this",
    "find me",
    "let's",
    "lets",
    "let us",
    "go ahead and",
    "please",
    "pls",
    "hey",
    "hi",
    "hello",
    "ok",
    "okay",
    "so",
    "and",
    "also",
    "now",
    "just",
    "to",
];

/// Words a title doesn't end with when it is cut.
const LOOSE: &[&str] = &[
    "a", "an", "the", "and", "or", "but", "of", "to", "for", "in", "on", "at", "by", "with",
    "from", "into", "that", "which", "is", "are", "my", "our", "your", "its", "this", "as", "if",
    "so", "about", "me", "it",
];

/// Words that start a part before the request: "With the shell, copy…".
const LEAD_INS: &[&str] = &[
    "with", "using", "in", "on", "at", "for", "from", "if", "when", "after", "before", "since",
];

/// The name of a chat that begins with `message`.
pub(crate) fn title(message: &str) -> String {
    // Marks of code read as noise in a title.
    let all = line(&message.replace('`', ""), 600);
    let whole = cut(&all, MOST_CHARACTERS);
    let mut words: Vec<&str> = all.split(' ').collect();
    if words.len() <= SHORT {
        return whole;
    }
    // "Can you find the best deal?" is "The best deal", no question any more.
    let mut is_asked = true;
    while let Some(opening) = OPENINGS.iter().find_map(|opening| begins(&words, opening)) {
        words.drain(..opening);
        is_asked = false;
    }
    let mut title = String::new();
    let (mut count, mut is_cut) = (0, false);
    let mut is_lead_in = LEAD_INS.contains(&words[0].to_lowercase().as_str());
    for word in &words {
        let shown = site(word);
        let length = title.chars().count() + usize::from(count > 0) + shown.chars().count();
        if count == MOST_WORDS || length > MOST_OF_WORDS {
            is_cut = true;
            break;
        }
        if count > 0 {
            title.push(' ');
        }
        title.push_str(&shown);
        count += 1;
        // One sentence, or as much of it as says something.
        let Some(end) = word.chars().last().filter(|c| ".,?!;:".contains(*c)) else {
            continue;
        };
        if count > 2 && !(is_lead_in && end == ',' && count < 5) {
            break;
        }
        is_lead_in = false;
    }
    while is_cut
        && count > 2
        && let Some((before, last)) = title.rsplit_once(' ')
        && LOOSE.contains(&last.to_lowercase().as_str())
    {
        title.truncate(before.len());
        count -= 1;
    }
    let ends = if is_asked { " .,;:!" } else { " .,;:!?" };
    let title = title.trim_matches(|c| ends.contains(c));
    if title.is_empty() {
        whole
    } else {
        capitalized(title)
    }
}

fn cut(text: &str, most: usize) -> String {
    if text.chars().count() <= most {
        return text.to_owned();
    }
    text.chars().take(most - 1).chain(['…']).collect()
}

/// How many words `opening` is, if `words` begin with it and go on with more
/// than one.
fn begins(words: &[&str], opening: &str) -> Option<usize> {
    let count = opening.split(' ').count();
    let is_same = |(word, part): (&&str, &str)| {
        let word = word.to_lowercase().replace('\u{2019}', "'");
        word.trim_matches(|c| ",.!:".contains(c)) == part
    };
    (words.len() > count + 1 && words.iter().zip(opening.split(' ')).all(is_same)).then_some(count)
}

/// "https://www.example.com/a/b" is "example.com".
fn site(word: &str) -> String {
    let host = word.split_once("://").and_then(|(_, rest)| {
        let host = rest.split(['/', '?', '#']).next()?;
        let host = host.rsplit('@').next()?.split(':').next()?;
        (!host.is_empty()).then(|| host.strip_prefix("www.").unwrap_or(host))
    });
    host.unwrap_or(word).to_owned()
}

/// "find the…" is "Find the…"; "iPhone cases", "/review the page" and "npm
/// test" stay.
fn capitalized(text: &str) -> String {
    let word = text.split(' ').next().unwrap_or_default();
    let is_plain = word
        .chars()
        .all(|c| c.is_lowercase() || "-'\u{2019}".contains(c));
    let is_word = word.chars().any(|c| "aeiouy".contains(c) || !c.is_ascii());
    let mut rest = text.chars();
    match rest.next() {
        Some(first) if is_plain && is_word => first.to_uppercase().chain(rest).collect(),
        _ => text.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::title;

    /// The same as in today's app (`AgentChatTitleUnitTests.swift`).
    #[test]
    fn the_first_words_say_what_the_message_is_about() {
        for (message, expected) in [
            ("hello", "hello"),
            ("fix the export button", "fix the export button"),
            (
                "Can you please find me the best deal on a mechanical keyboard under $100?",
                "The best deal on a mechanical keyboard under $100",
            ),
            (
                "i want you to fix the login page. it shows an error when I sign in",
                "Fix the login page",
            ),
            (
                "With the shell, copy the bell sound into this folder",
                "With the shell, copy the bell sound",
            ),
            (
                "With the shell tool, copy the bell sound into this folder",
                "With the shell tool, copy the bell sound",
            ),
            (
                "Fix the header, it is broken on phones since yesterday",
                "Fix the header",
            ),
            (
                "On mobile fix the header, it is broken since yesterday",
                "On mobile fix the header",
            ),
            (
                "npm test fails on the new branch since yesterday",
                "npm test fails on the new branch since yesterday",
            ),
            (
                "Can you please write a haiku about rain into rain.txt",
                "Write a haiku about rain into rain.txt",
            ),
        ] {
            assert_eq!(title(message), expected);
        }
        let long = "summarize https://www.example.com/news/2026/12/long-name in three short points";
        assert!(title(long).starts_with("Summarize example.com"));
        assert!(title(&"wonderful ".repeat(80)).chars().count() <= 60);
    }

    #[test]
    fn a_message_of_marks_or_one_endless_word_has_a_title_too() {
        assert_eq!(title(". . . . . . ."), ". . . . . . .");
        let endless = title(&format!("{} a b c d e f", "x".repeat(300)));
        assert_eq!(endless.chars().count(), 80);
        assert!(endless.ends_with('…'));
        assert_eq!(title(""), "");
        assert_eq!(
            title("please please please please please please"),
            "Please please"
        );
    }
}
