//! What an agent does now, as one line that changes instead of a list that grows ("Searching the web for “ink trails” 16s"). Sanskar asked
//! for it and picked it from a playable mockup; the Mac browser and the iPhone app have the same (`docs/features/agent-step-line.md` in
//! aere-browser has the rules).
//!
//! No window code: whoever shows the line passes on the time and the steps that run.

mod line;
mod many;
mod place;
mod playful;
mod shell;
mod words;

pub use line::{Line, Running, Shown};
pub use many::{OURS, many_actions};
pub use playful::Playful;
pub use words::{Kind, Step, Words, server, words};

#[cfg(test)]
mod line_tests;
#[cfg(test)]
mod words_tests;
