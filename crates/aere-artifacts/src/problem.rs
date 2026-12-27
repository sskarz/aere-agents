use std::fmt;

/// Why something wasn't done.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Problem {
    /// Not allowed, or over a limit. The words are for the agent (or the person) as they are.
    Refused(String),
    /// An edit that doesn't fit the text. For the agent alone: it reads the text again and tries once more.
    Slip(String),
    /// The disk or the store failed. Never says that something isn't there.
    Failed(String),
}

impl Problem {
    pub(crate) fn refused<T>(words: impl Into<String>) -> Result<T, Self> {
        Err(Self::Refused(words.into()))
    }

    pub fn words(&self) -> &str {
        match self {
            Self::Refused(words) | Self::Slip(words) | Self::Failed(words) => words,
        }
    }
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.words())
    }
}

impl std::error::Error for Problem {}

impl From<rusqlite::Error> for Problem {
    fn from(error: rusqlite::Error) -> Self {
        // Its code only: a message can hold what a row says.
        let why = match error.sqlite_error_code() {
            Some(rusqlite::ErrorCode::DiskFull) => "the disk is full".to_owned(),
            Some(code) => format!("its storage failed ({code:?})"),
            None => "its storage holds something Aere can't read".to_owned(),
        };
        Self::Failed(format!("Aere couldn’t do that: {why}."))
    }
}
