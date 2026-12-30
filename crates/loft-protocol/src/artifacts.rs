// Added for Aere Agents.
//! Artifacts: finished things that agents make for the person, pages,
//! documents, diagrams and pictures, with their versions and the person's
//! comments (`crates/aere-artifacts`).
//!
//! Titles, summaries, notes and what a comment is on are the agents' words:
//! shown as text, and nothing more.

use crate::ids::{ArtifactCommentId, ArtifactId, HarnessId, ProjectId, ThreadId};
use crate::pages::PageRect;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum ArtifactKind {
    Page,
    Doc,
    Diagram,
    Image,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ArtifactInfo {
    pub id: ArtifactId,
    /// The "Chats" project for one that a chat outside projects made.
    pub project_id: ProjectId,
    /// The chat that made it, which may be gone.
    pub thread_id: ThreadId,
    /// "a4", as the project's agents call it. Never used again.
    pub handle: String,
    pub title: String,
    pub kind: ArtifactKind,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub summary: String,
    /// "coordinator", "t3", "chat" or "you".
    pub by: String,
    /// `None`: the person's copy of another.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<HarnessId>,
    /// Its latest version. `Request::ArtifactPicture` answers another picture
    /// when this is another.
    pub version: u32,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    /// What all its versions take on the disk.
    #[serde(default)]
    pub bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ArtifactVersion {
    pub version: u32,
    pub by: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<HarnessId>,
    /// What changed. Empty for the first.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
    pub bytes: u64,
    pub at_ms: i64,
    /// How it can be saved, its own files first.
    pub formats: Vec<ArtifactFormat>,
    /// Which kind of picture it is, as its file ends ("jpg"), where it can be
    /// saved as one ([`ArtifactFormat::Image`]).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub picture: String,
}

/// A way to save a version (`Request::SaveArtifact`).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum ArtifactFormat {
    Html,
    /// All its files, in a new folder.
    Folder,
    Markdown,
    Mermaid,
    Svg,
    /// The picture as it was made.
    Image,
    Pdf,
    Png,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ArtifactComment {
    pub id: ArtifactCommentId,
    /// The one it was made on.
    pub version: u32,
    /// What it is on, as the agent will read it: "On the heading “Plans”".
    pub place: String,
    /// The same for a list: "On “Plans”".
    pub short_place: String,
    pub body: String,
    pub at_ms: i64,
    /// `None`: not sent yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent: Option<ArtifactCommentSent>,
}

/// It goes when its artifact gets a new version that answers it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ArtifactCommentSent {
    /// "coordinator", "t3" or "chat".
    pub to: String,
    pub at_ms: i64,
    /// The agent hasn't answered yet. If its turn never gets to that, the
    /// comment is unsent again.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_on_its_way: bool,
}

/// What is at a point of an artifact's page, or the words between two.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ArtifactSpot {
    /// For `Request::AddArtifactComment`, as it is. Checked again there.
    pub anchor: serde_json::Value,
    /// As the agent will read it.
    pub place: String,
    /// What to outline, in the page's viewport. Empty for a point.
    pub rects: Vec<PageRect>,
}

/// Where a comment's element is now, in the page's viewport.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ArtifactPin {
    pub id: ArtifactCommentId,
    /// `None`: not on this version, or not shown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rect: Option<PageRect>,
}
