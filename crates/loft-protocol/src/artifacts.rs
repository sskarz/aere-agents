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
    /// HTML frames on a canvas, which the person changes by hand.
    Design,
    /// The same, one after another.
    Slides,
    Doc,
    Diagram,
    Image,
    Video,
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
    /// How often its latest version was written: all of one sitting at a
    /// design, or of one turn of an agent's, is one version.
    #[serde(default = "once", skip_serializing_if = "is_once")]
    pub saves: u32,
}

fn once() -> u32 {
    1
}

fn is_once(saves: &u32) -> bool {
    *saves == 1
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
    /// Which kind of video it is, as its file ends ("mp4", "mov", "webm"),
    /// where it can be saved as one ([`ArtifactFormat::Video`]).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub video: String,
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
    /// The video as it was made.
    Video,
    Pdf,
    Png,
    /// A PNG of each of a design's frames, or of the slides, in a new folder.
    Frames,
    /// What `Folder` has, in one file.
    Zip,
    /// Slides', whose words can be changed there.
    PowerPoint,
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

/// A frame of a design.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DesignFrame {
    pub name: String,
    /// Its page.
    pub file: String,
    pub width: u32,
}

/// Something on a design: a frame, a note, or one thing on a frame. Its words
/// are an agent's.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DesignPart {
    /// "Button on Checkout"
    pub name: String,
    /// The page of its frame. `None`: a note.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// What that frame is called.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame: Option<String>,
    /// What an agent reads with the person's message.
    pub line: String,
}

/// Active interaction mode for the unified design canvas (`Interact` is default for non-slides).
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CanvasMode {
    #[default]
    Interact,
    Edit,
    Comment,
}

impl CanvasMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Interact => "interact",
            Self::Edit => "edit",
            Self::Comment => "comment",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "interact" => Some(Self::Interact),
            "edit" => Some(Self::Edit),
            "comment" => Some(Self::Comment),
            _ => None,
        }
    }
}

/// What a design's canvas says to whoever used it last.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "what", rename_all = "snake_case")]
pub enum CanvasSaid {
    /// `None`: nothing is picked any more.
    Picked {
        part: Option<DesignPart>,
    },
    /// The person took a tool in hand.
    Tool {
        is_comment: bool,
    },
    /// The canvas switched between Interact, Edit, and Comment modes.
    Mode {
        mode: CanvasMode,
    },
    /// The canvas reported its `design.json` page tabs and/or active page.
    Page {
        page: Option<String>,
        pages: Vec<String>,
    },
    /// The canvas zoom factor changed (`1.0` = `100%`).
    Zoom {
        zoom: f32,
    },
    /// How many dials the design defines.
    Dials {
        count: usize,
    },
    /// Whether the canvas has a change to undo or redo.
    History {
        can_undo: bool,
        can_redo: bool,
    },
    /// They pressed Escape, and the canvas had no use for it.
    Escape,
    /// They want to see this frame as the page it is
    /// (`Request::ArtifactOpen`'s `play`), or slides from this one on, on the
    /// whole screen.
    Play {
        file: String,
        width: u32,
    },
    /// While a design is played: it went to this frame.
    Plays {
        file: String,
    },
    /// Their words for its chat. `None`: they want to write some.
    Ask {
        part: Option<DesignPart>,
        text: Option<String>,
    },
    /// They commented on a place there (`Request::AddArtifactComment`).
    Comment {
        anchor: serde_json::Value,
        text: String,
    },
    ResolveComment {
        id: ArtifactCommentId,
    },
    /// Once more: it didn't get there.
    SendComment {
        id: ArtifactCommentId,
    },
    /// A change couldn't be saved. It is saved with the next one.
    Problem {
        text: String,
    },
}

/// Something for a design's canvas (`Request::ArtifactCanvas`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum CanvasAsk {
    /// Nothing is picked any more.
    DropPick,
    /// Larger (more than 0), smaller, or all of it (0).
    Zoom {
        by: i32,
    },
    /// Zoom to a preset percentage (`50`, `100`, `200`).
    ZoomTo {
        percent: u32,
    },
    /// Open the dials panel.
    Dials,
    /// Play the frame that is picked, or else the first, or slides from the one
    /// that is shown ([`CanvasSaid::Play`]).
    Play,
    /// Show the slide with this page.
    Slide {
        file: String,
    },
    /// Switch the canvas between Interact, Edit, and Comment modes.
    Mode {
        mode: CanvasMode,
    },
    /// Switch the active `design.json` page tab.
    Page {
        page: String,
    },
    Tool {
        is_comment: bool,
    },
    /// Copy what is picked, to paste it on the canvas itself, and take it away
    /// if it `is_cut`.
    Copy {
        is_cut: bool,
    },
    Paste,
    /// Undo the last change on the canvas.
    Undo,
    /// Redo the last undone change on the canvas.
    Redo,
    /// The person's keys go elsewhere: what they were typing is done.
    Rest,
    /// What is picked, and which tool it has, for a window that has it open
    /// from now on ([`Response::CanvasSaid`](crate::Response::CanvasSaid)).
    Say,
}
