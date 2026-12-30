// Changed for Aere Agents: new here.
use super::*;

fn words_of(text: &str) -> Vec<Part> {
    parts(text)
}

fn w(words: &str) -> Part {
    Part::Words(words.into())
}
