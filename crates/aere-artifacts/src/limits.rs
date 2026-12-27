//! How much an agent may make. Each refusal names the limit it hit.

/// UTF-8 bytes of `content`.
pub const CONTENT_BYTES: usize = 2_000_000;
pub const VERSION_BYTES: usize = 25 * 1_024 * 1_024;
pub const FILES_PER_VERSION: usize = 200;
pub const FILE_BYTES: usize = 20 * 1_024 * 1_024;
pub const SVG_BYTES: usize = 2 * 1_024 * 1_024;
/// A document or a diagram's text, which is read whole to be drawn.
pub const TEXT_BYTES: usize = 2 * 1_024 * 1_024;
/// The first version always stays; of the others the oldest go first.
pub const VERSIONS_KEPT: usize = 50;
/// In a project, or in all chats outside projects together.
pub const PER_PLACE: usize = 500;
/// By one chat. The person's own copies don't count.
pub const CREATES_PER_MINUTE: usize = 20;
/// Of one artifact.
pub const VERSIONS_PER_MINUTE: usize = 10;
/// All versions of all artifacts together.
pub const STORE_BYTES: u64 = 2 * 1_024 * 1_024 * 1_024;

pub const TITLE_CHARACTERS: usize = 80;
pub const SUMMARY_CHARACTERS: usize = 200;
pub const NOTE_CHARACTERS: usize = 140;
/// Who made it: "t3", "claude".
pub const MAKER_CHARACTERS: usize = 80;
/// What an agent gets of a file it reads.
pub const READ_CHARACTERS: usize = 60_000;
pub const EDITS: usize = 50;
/// A small picture of an artifact, for lists.
pub const PICTURE_BYTES: usize = 1_024 * 1_024;

/// A file's name with its folders.
pub const NAME_BYTES: usize = 1_024;
/// The address of a file or folder that an agent names.
pub const PATH_BYTES: usize = 4_096;
/// Things looked at in a folder that an agent hands over, those that are skipped too.
pub const FOLDER_ENTRIES: usize = 10_000;
pub const FOLDER_DEPTH: usize = 32;

/// Unsent comments on one artifact. The host asks [`crate::Artifacts::room_for_comments`] before a note opens.
pub const COMMENTS: usize = 50;
/// What the store itself takes: a note that was open already is never refused.
pub(crate) const COMMENTS_AT_MOST: usize = 2 * COMMENTS;
pub const COMMENT_CHARACTERS: usize = 2_000;
/// Words of an element that a comment quotes.
pub const ANCHOR_CHARACTERS: usize = 80;
/// Words that the person selected.
pub const QUOTE_CHARACTERS: usize = 200;
