// Added for Aere Agents.
//! How a project is set up, for a phone to see and change. What brings something new onto that machine (a tool, a plugin, a sign-in,
//! "always allow") stays there.

use serde::{Deserialize, Serialize};

use crate::{Id, KitGroup, KitPicture, PickOption};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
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
    /// `None`: an Aere from before it said them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_items: Option<Vec<AgentItem>>,
    /// Some of its agents are still being asked, so there may be more.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_reading_agent_items: Option<bool>,
    /// Whether its agents may change it: "ask", "alone" or "never". `None`: an Aere from before agents could. So for the next.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agents_may: Option<String>,
    /// The newest first.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub changes: Option<Vec<AgentChange>>,
}

/// Something an agent changed about its project.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentChange {
    pub id: Id,
    /// "Parcels, a tool".
    pub title: String,
    /// Who, "Claude Code in t3".
    pub by: String,
    pub date: f64,
    pub is_undone: bool,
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
    /// `None`: an Aere from before it said that.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub picture: Option<KitPicture>,
}

/// Something its agents have for every chat ("From your agents"), once for all that have it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentItem {
    pub id: String,
    pub group: KitGroup,
    pub name: String,
    pub picture: KitPicture,
    /// [`crate::Agent::kind`] of each that has it.
    pub agents: Vec<String>,
    /// Of these, the ones that go without it in this project.
    pub without: Vec<String>,
    /// `None`: none of them can leave it out of one project.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_on: Option<bool>,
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
