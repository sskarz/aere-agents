// Added for Aere Agents.
//! How a project is set up, for a phone to see and change. What brings something new onto that machine (a tool, a plugin, a sign-in,
//! "always allow") stays there.

use serde::{Deserialize, Serialize};

use crate::PickOption;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectSettings {
    /// "": none.
    pub instructions: String,
    /// The longest they can be.
    pub most: i64,
    /// The model its coordinator uses, and the one its threads start with, for each agent there. "": what it uses by itself.
    pub models: Vec<PickOption>,
    /// `None`: an older Aere. So for the next two.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folders: Option<Vec<ProjectFolder>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parts: Option<Vec<ProjectPart>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allowed: Option<Vec<AllowedRule>>,
}

/// One of the folders its agents work in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectFolder {
    /// The whole path. What it is known by.
    pub path: String,
    pub name: String,
    /// Where it is, "~/code".
    pub line: String,
    /// Each thread has its own copy of it. `None`: it is no git project, and threads always share it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub own_copy: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_missing: Option<bool>,
}

/// Something only this project's chats load.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectPart {
    /// "tool.…", "skill.…", "plugin.…".
    pub id: String,
    /// "plugin", "tool" or "skill".
    pub kind: String,
    pub name: String,
    /// What it is, or why it doesn't work.
    pub line: String,
    pub is_on: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_problem: Option<bool>,
}

/// Something its threads do without asking.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AllowedRule {
    pub id: String,
    /// "Edit files".
    pub name: String,
}

/// The folder itself is never touched.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FolderChange {
    Add {},
    Remove {},
    /// Each thread has its own copy of it, or all share it.
    OwnCopy {
        #[serde(rename = "_0")]
        on: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PartChange {
    Turn { on: bool },
    Remove {},
}
