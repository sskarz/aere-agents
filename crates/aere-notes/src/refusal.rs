use std::{fmt, io};

/// Why nothing was saved or read, in words an agent can act on.
#[derive(Clone, PartialEq, Eq)]
pub struct Refusal {
    pub text: String,
    /// The name of the note on the same subject that is in the way.
    pub other: Option<String>,
    /// The note as it is now, when the text to replace wasn't in it. Fence it: another agent may have written it.
    pub now: Option<String>,
}

impl Refusal {
    pub(crate) fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            other: None,
            now: None,
        }
    }

    /// `text` is for agents, who have commands for it.
    pub fn for_person(&self) -> String {
        match &self.other {
            Some(other) => {
                format!("There is a note on this already: \u{201C}{other}\u{201D}. Add it there.")
            }
            None => self.text.clone(),
        }
    }
}

impl From<io::Error> for Refusal {
    fn from(error: io::Error) -> Self {
        Self::new(format!(
            "Aere couldn't get at the notes ({error}). Nothing changed."
        ))
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

/// Without the note's text: it may be the person's, and this goes into logs.
impl fmt::Debug for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Refusal({:?})", self.text)
    }
}

impl std::error::Error for Refusal {}
