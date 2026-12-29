// Added for Aere Agents.
//! An agent's own earlier chats: everything it keeps, also what was begun in
//! its terminal or another app (`Request::EarlierChats`).

use crate::{ThreadId, is_false};
use serde::{Deserialize, Serialize};

/// One of them, as the agent lists it. All of its words are cleaned and cut
/// where they are read (`loft_harness::earlier`).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct EarlierChat {
    /// The agent's own id for it.
    pub id: String,
    /// One line, empty when there is no name for it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    /// The agent has no name for it: `title` is how its first message begins.
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_message: bool,
    /// The folder it ran in, as the agent says it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    /// The folder was made for the chat alone and says nothing about it.
    #[serde(default, skip_serializing_if = "is_false")]
    pub own_folder: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at_ms: Option<i64>,
    /// Aere has it as this thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<ThreadId>,
}

/// Some of an agent's earlier chats, in its order.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct EarlierPage {
    pub chats: Vec<EarlierChat>,
    /// Asks for the next ones. `None`: these were the last.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<String>,
    /// The agent can delete its own copy of one that is deleted here, as far
    /// as is known. (An older daemon never asks it to.)
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub deletes_copies: bool,
}
