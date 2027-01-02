// Changed for Aere Agents: new here.
//! What checking for a newer Aere Agents found (`Request::CheckForUpdates`).

use serde::{Deserialize, Serialize};

/// The result of one update check, or the one kept from the last check.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum UpdateCheck {
    /// No check has run since the engine started.
    #[default]
    NotChecked,
    /// This is already the newest version in the signed feed, as of the
    /// feed's signed date (`YYYY-MM-DD`).
    UpToDate { version: String, as_of: String },
    /// The signed feed has a newer version, as of its signed date.
    Available { version: String, as_of: String },
    /// Nothing could be checked, in words the person can read.
    Unavailable { message: String },
}
