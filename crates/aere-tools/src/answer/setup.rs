//! What an agent hears of its project's tools, skills, instructions and models, and of a change it asked for.

use super::Answer;
use crate::call::setup_fields;
use crate::text::single_line;

/// Models named in one answer.
pub const OFFERED: usize = 30;
/// So much of a name.
const NAME: usize = 80;

/// A tool or a skill of the project's.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Thing {
    pub name: String,
    pub is_on: bool,
    pub has_problem: bool,
}

/// What the coordinator, or new threads, run on.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Runs {
    pub is_coordinator: bool,
    pub agent: String,
    /// "Automatic (Opus 5)" where nobody picked one.
    pub model: String,
    pub offers: Vec<String>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Now {
    pub tools: Vec<Thing>,
    pub skills: Vec<Thing>,
    pub runs: Vec<Runs>,
    /// The person isn't asked about each change.
    pub is_alone: bool,
    pub instructions: String,
}

/// Not what a tool runs, nor what it said when it failed: a person may have put a key into its command.
pub fn now(now: &Now) -> Answer {
    let things = |things: &[Thing]| {
        let state = |thing: &Thing| match thing {
            Thing { is_on: false, .. } => " (off)",
            Thing {
                has_problem: true, ..
            } => " (doesn't work)",
            _ => "",
        };
        let all: Vec<_> = things
            .iter()
            .map(|thing| single_line(&thing.name, NAME) + state(thing))
            .collect();
        match all.is_empty() {
            true => "none".to_owned(),
            false => all.join(", "),
        }
    };
    let mut lines = vec![
        format!("Tools: {}", things(&now.tools)),
        format!("Skills: {}", things(&now.skills)),
    ];
    lines.extend(now.runs.iter().map(|runs| {
        let who = match runs.is_coordinator {
            true => "The coordinator",
            false => "New threads",
        };
        let offers = match runs.offers.is_empty() {
            true => String::new(),
            false => format!(" It offers: {}.", offered(&runs.offers)),
        };
        let model = single_line(&runs.model, NAME);
        format!("{who}: {}, {model}.{offers}", runs.agent)
    }));
    lines.push(
        match now.is_alone {
            true => {
                "Changes: made at once; the person is asked about tools, and sees and can undo all."
            }
            false => "Changes: the person is asked about each.",
        }
        .to_owned(),
    );
    lines.push(setup_fields(None));
    // (Last: nothing in them can pass for a line of ours.)
    lines.push(match now.instructions.trim().is_empty() {
        true => "Instructions: none".to_owned(),
        false => format!("Instructions (all of them):\n{}", now.instructions),
    });
    Answer::said(lines.join("\n"))
}

/// The first of them.
pub fn offered(offers: &[String]) -> String {
    let more = if offers.len() > OFFERED { "…" } else { "" };
    let names = offers.iter().take(OFFERED);
    let names: Vec<_> = names.map(|name| single_line(name, NAME)).collect();
    names.join(", ") + more
}

pub fn unchanged() -> Answer {
    Answer::said("That is how it is already. Nothing was changed.")
}

pub fn asked(has_keys: bool) -> Answer {
    let keys = match has_keys {
        true => " They type the key on the card: never ask for it in the chat.",
        false => "",
    };
    Answer::said(format!(
        "Asked. Their answer comes as your next message.{keys}"
    ))
}

pub fn making() -> Answer {
    Answer::said("Aere is making the change. How it went comes as your next message.")
}
