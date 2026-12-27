//! What a thread worked on, as a small model said it ("comparing the three repos"): what the model reads, and which answers are
//! good enough to show. The model itself is somebody else's.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::text::single_line;

/// What the model reads about one thread. Each piece is cut, so a request stays small however long the chat is. All of it is data.
#[derive(Clone, PartialEq, Eq)]
pub struct PhraseInput {
    pub title: String,
    pub first_ask: String,
    /// When it isn't the first one.
    pub latest_ask: Option<String>,
    /// The start of the thread's last report or answer.
    pub last_words: Option<String>,
}

impl PhraseInput {
    pub const TITLE_CHARACTERS: usize = 80;
    pub const FIRST_ASK_CHARACTERS: usize = 500;
    pub const LATEST_ASK_CHARACTERS: usize = 300;
    pub const LAST_WORDS_CHARACTERS: usize = 700;

    /// `asks`: what the thread was asked, the oldest first. `None`: nothing to go by.
    pub fn new(title: &str, asks: &[&str], last_words: Option<&str>) -> Option<Self> {
        let first = asks
            .iter()
            .position(|ask| !clean(ask, Self::FIRST_ASK_CHARACTERS).is_empty())?;
        let first_ask = clean(asks[first], Self::FIRST_ASK_CHARACTERS);
        let latest_ask = asks[first + 1..]
            .last()
            .filter(|ask| clean(ask, Self::FIRST_ASK_CHARACTERS) != first_ask)
            .map(|ask| clean(ask, Self::LATEST_ASK_CHARACTERS));
        Some(Self {
            title: clean(title, Self::TITLE_CHARACTERS),
            first_ask,
            latest_ask: latest_ask.filter(|ask| !ask.is_empty()),
            last_words: last_words
                .map(|words| clean(words, Self::LAST_WORDS_CHARACTERS))
                .filter(|words| !words.is_empty()),
        })
    }

    /// Each piece with its name, for the request.
    pub fn blocks(&self) -> impl Iterator<Item = (&'static str, &str)> {
        [
            ("title", Some(&self.title)),
            ("first request", Some(&self.first_ask)),
            ("latest request", self.latest_ask.as_ref()),
            ("last message", self.last_words.as_ref()),
        ]
        .into_iter()
        .filter_map(|(name, text)| Some((name, text?.as_str())))
        .filter(|(_, text)| !text.is_empty())
    }
}

/// One line without Markdown's marks.
fn clean(text: &str, limit: usize) -> String {
    let line = single_line(text, limit * 2)
        .replace('`', "")
        .replace("**", "");
    single_line(&line, limit)
}

/// An answer that passed.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Phrase(String);

/// First words that aren't the work: no verbs, or how it stands, which isn't the model's to say.
const NOT_VERBS: [&str; 15] = [
    "nothing",
    "something",
    "anything",
    "everything",
    "during",
    "morning",
    "evening",
    "being",
    "bring",
    "string",
    "spring",
    "finishing",
    "completing",
    "waiting",
    "failing",
];
/// Words that say how it stands further on ("fixing the login, which is done").
const STANDING: [&str; 6] = [
    "done",
    "finished",
    "completed",
    "failed",
    "still",
    "unfinished",
];

impl Phrase {
    const MAX_CHARACTERS: usize = 90;

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// `None`: the thread's title is better. An answer has to be one short phrase that starts with an "-ing" word, name nothing
    /// that the thread didn't, and share a word with it.
    pub fn accept(answer: &str, input: &PhraseInput) -> Option<Self> {
        let line = single_line(answer, Self::MAX_CHARACTERS * 2);
        let line = line.trim_matches([
            ' ', '.', '!', '\u{2026}', '"', '\'', '\u{201C}', '\u{201D}', '\u{2018}', '\u{2019}',
        ]);
        if line.chars().count() > Self::MAX_CHARACTERS
            || line.contains([
                ',', '`', '/', '\\', '<', '>', '{', '}', '[', ']', '|', '*', '_', '#', ':', ';',
            ])
            || [". ", "? ", "! "].iter().any(|end| line.contains(end))
        {
            return None;
        }
        let mut words: Vec<String> = line.split(' ').map(str::to_owned).collect();
        if !(2..=12).contains(&words.len()) {
            return None;
        }
        words[0] = words[0].to_lowercase();
        let verb = words[0].as_str();
        if verb.len() < 5
            || !verb.ends_with("ing")
            || !verb.bytes().all(|b| b.is_ascii_alphabetic())
            || NOT_VERBS.contains(&verb)
            || words
                .iter()
                .any(|word| STANDING.contains(&word.to_lowercase().as_str()))
        {
            return None;
        }
        let known: HashSet<String> = input
            .blocks()
            .flat_map(|(_, text)| parts(&text.to_lowercase()))
            .collect();
        let stems: HashSet<String> = known.iter().filter_map(|word| stem(word)).collect();
        // "beta45", "GitHub", "README": what a made-up detail looks like.
        let is_made_up = |part: &String| {
            part.chars().any(|c| c.is_numeric() || c.is_uppercase())
                && !known.contains(&part.to_lowercase())
        };
        if words[1..]
            .iter()
            .flat_map(|word| parts(word))
            .any(|part| is_made_up(&part))
        {
            return None;
        }
        words
            .iter()
            .flat_map(|word| parts(&word.to_lowercase()))
            .filter_map(|part| stem(&part))
            .any(|stem| stems.contains(&stem))
            .then(|| Self(words.join(" ")))
    }
}

fn parts(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|part| !part.is_empty())
        .map(str::to_owned)
        .collect()
}

/// "compare", "comparing" and "compared" alike. `None` for short words ("the", "with").
fn stem(word: &str) -> Option<String> {
    match word.chars().count() {
        0..=3 => None,
        4 if ["with", "from", "that", "this", "into", "have", "what"].contains(&word) => None,
        _ => Some(word.chars().take(5).collect()),
    }
}
