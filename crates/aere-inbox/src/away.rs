//! "While you were away" in one line: "Finished redrawing the toolbar icons. Still fixing the export button. +5 more"
//!
//! How a thread stands is ours to say, from what it really does. What it worked on is a [`Phrase`], or else its title.

use aere_wire::Id;
use serde::{Deserialize, Serialize};

use crate::Phrase;

/// How a thread stands when the person comes back, in the order the line says it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Standing {
    /// It asked the person something.
    Waiting,
    Failed,
    /// Resolved: nothing is left for it.
    Finished,
    /// It reported, with no word that it is done.
    Reported,
    /// Its turn ended without a report.
    Paused,
    Working,
}

impl Standing {
    /// The bold words, and what joins them to a phrase.
    fn words(self) -> (&'static str, &'static str) {
        match self {
            Self::Waiting => ("Waiting for you", " while "),
            Self::Failed => ("Ran into a problem", " while "),
            Self::Finished => ("Finished", " "),
            Self::Reported => ("Reported back", " after "),
            Self::Paused => ("Paused", " after "),
            Self::Working => ("Still", " "),
        }
    }

    fn before_titles(self) -> String {
        match self {
            Self::Working => "Still working:".into(),
            _ => format!("{}:", self.words().0),
        }
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AwayPart {
    pub thread: Id,
    /// "t3".
    pub label: String,
    pub title: String,
    pub phrase: Option<Phrase>,
    pub standing: Standing,
}

impl AwayPart {
    fn words(&self) -> &str {
        self.phrase.as_ref().map_or(&self.title, Phrase::as_str)
    }
}

/// A piece of the line, for an app that draws it.
#[derive(Clone, PartialEq, Eq)]
pub enum Piece<'a> {
    Bold(String),
    Text(&'static str),
    /// The words of a part. They open its thread.
    Part(&'a AwayPart),
    /// "+5 more" opens the list of threads.
    More(usize),
}

impl Piece<'_> {
    pub fn words(&self) -> String {
        match self {
            Self::Bold(words) => words.clone(),
            Self::Text(words) => (*words).into(),
            Self::Part(part) => part.words().into(),
            Self::More(count) => format!("+{count} more"),
        }
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AwayLine {
    parts: Vec<AwayPart>,
    /// "10 min".
    pub away: String,
}

impl AwayLine {
    pub const MAX_PARTS: usize = 40;

    /// `parts`: the newest first. Those that need the person come to the front, and threads alike are said together.
    pub fn new(mut parts: Vec<AwayPart>, away: String) -> Self {
        parts.sort_by_key(|part| (part.standing, part.phrase.is_none()));
        parts.truncate(Self::MAX_PARTS);
        Self { parts, away }
    }

    pub fn parts(&self) -> &[AwayPart] {
        &self.parts
    }

    /// The line with its first `count` parts (at least one); the others are counted.
    pub fn pieces(&self, count: usize) -> Vec<Piece<'_>> {
        let shown = &self.parts[..count.max(1).min(self.parts.len())];
        let mut pieces = Vec::new();
        for alike in shown
            .chunk_by(|a, b| a.standing == b.standing && a.phrase.is_some() == b.phrase.is_some())
        {
            if !pieces.is_empty() {
                pieces.push(Piece::Text(" "));
            }
            let (bold, joint) = alike[0].standing.words();
            if alike[0].phrase.is_some() {
                pieces.extend([Piece::Bold(bold.into()), Piece::Text(joint)]);
            } else {
                let bold = alike[0].standing.before_titles();
                pieces.extend([Piece::Bold(bold), Piece::Text(" ")]);
            }
            for (at, part) in alike.iter().enumerate() {
                if at > 0 {
                    let is_last = at == alike.len() - 1;
                    pieces.push(Piece::Text(if is_last { " and " } else { ", " }));
                }
                pieces.push(Piece::Part(part));
            }
            // A title can end its own sentence ("Why is it slow?").
            let last = alike[alike.len() - 1].words();
            if !last.ends_with(['.', '!', '?', '\u{2026}']) {
                pieces.push(Piece::Text("."));
            }
        }
        if self.parts.len() > shown.len() {
            let more = self.parts.len() - shown.len();
            pieces.extend([Piece::Text(" "), Piece::More(more)]);
        }
        pieces
    }

    pub fn words(&self) -> String {
        self.pieces(self.parts.len())
            .iter()
            .map(Piece::words)
            .collect()
    }

    /// `None`: nothing is left once `thread` is deleted.
    pub(crate) fn without(mut self, thread: Id) -> Option<Self> {
        self.parts.retain(|part| part.thread != thread);
        (!self.parts.is_empty()).then_some(self)
    }
}

/// "1 min", "2 h", "3 days".
pub fn time_away(time: std::time::Duration) -> String {
    let minutes = (time.as_secs() / 60).max(1);
    match (minutes, minutes / 60, minutes / (24 * 60)) {
        (_, 0, _) => format!("{minutes} min"),
        (_, hours, 0) => format!("{hours} h"),
        (_, _, 1) => "1 day".into(),
        (_, _, days) => format!("{days} days"),
    }
}
