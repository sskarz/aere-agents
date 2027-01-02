//! The words of artifacts. Why a file or a folder can't be one is said by whoever reads it.

use super::{Answer, Nonce, line, plain};
use crate::text::{ago, counted, size};
use crate::{Agent, ArtifactId, ArtifactKind, Refusal, limits};

/// An artifact at one of its versions.
#[derive(Clone)]
pub struct Version {
    pub artifact: ArtifactId,
    pub kind: ArtifactKind,
    pub title: String,
    pub version: usize,
    pub bytes: Option<u64>,
    /// The frames that nobody gave a width.
    pub widthless: Vec<String>,
    /// "a1 v2" when this version was copied or overlaid from another artifact.
    pub based_on: Option<String>,
}

impl Version {
    /// How wide the frames are that nobody gave a width. (A page that is narrow only in its CSS stands in the middle of a wide one.)
    fn widths(&self) -> String {
        const MOST: usize = 12;
        let names = &self.widthless;
        if names.is_empty() {
            return String::new();
        }
        let shown = names[..names.len().min(MOST)].join(", ");
        let more = match names.len().saturating_sub(MOST) {
            0 => String::new(),
            more => format!(" and {more} more"),
        };
        format!(
            " Shown 1280 wide, as neither design.json nor the page's viewport gives a width: {shown}{more}."
        )
    }

    fn title(&self) -> String {
        plain(&self.title, limits::ARTIFACT_TITLE)
    }
}

/// `in_project`: it is on the project's shelf. `kept_closed`: the agent wanted it open, but the person has something else
/// in front.
pub fn created(new: &Version, in_project: bool, kept_closed: bool) -> Answer {
    let id = new.artifact;
    let place = if in_project {
        "in the project's Artifacts"
    } else {
        "in Library › Artifacts"
    };
    let bytes = new
        .bytes
        .map_or_else(String::new, |bytes| format!(", {}", size(bytes)));
    let origin = new
        .based_on
        .as_deref()
        .map(|of| format!(", based on {of}"))
        .unwrap_or_default();
    let mut said = format!(
        "Saved {id} · \"{}\" ({}, v{}{bytes}{origin}). The person sees it as a card in your chat and {place}. Refer to it as {id}.",
        new.title(),
        new.kind.name(),
        new.version
    );
    said.push_str(&new.widths());
    if kept_closed {
        said.push_str(
            " It isn't opened beside the chat, because the person has something else in front; the card has Open.",
        );
    }
    Answer::said(said)
}

/// `note`: what changed, as the agent said.
pub fn updated(new: &Version, note: &str) -> Answer {
    Answer::said(format!(
        "Saved {} · \"{}\" v{} ({}). The person's open views show it now.{}",
        new.artifact,
        new.title(),
        new.version,
        plain(note, limits::ARTIFACT_NOTE),
        new.widths()
    ))
}

pub fn edited(new: &Version, edits: usize, note: &str) -> Answer {
    Answer::said(format!(
        "Saved {} v{} ({}: {}).",
        new.artifact,
        new.version,
        counted(edits, "edit"),
        plain(note, limits::ARTIFACT_NOTE)
    ))
}

/// What an update did that made no new version.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kept {
    Renamed,
    NewSummary,
    NoChange,
}

pub fn kept(now: &Version, what: Kept) -> Answer {
    let (id, version) = (now.artifact, now.version);
    Answer::said(match what {
        Kept::Renamed => format!("Renamed {id} to \"{}\" (still v{version}).", now.title()),
        Kept::NewSummary => format!("Saved {id}'s new summary (still v{version})."),
        Kept::NoChange => format!("No change: {id} is already this (v{version})."),
    })
}

/// An artifact as `list_artifacts` shows it.
#[derive(Clone)]
pub struct Row {
    pub artifact: ArtifactId,
    pub title: String,
    pub kind: ArtifactKind,
    /// The latest one.
    pub version: usize,
    /// "coordinator", "t3"
    pub made_by: String,
    pub agent: Agent,
    pub seconds_ago: u64,
    pub summary: String,
    pub pinned: bool,
    /// "based on a1 v2" when it came from another artifact.
    pub lineage: Option<String>,
}

/// `rows`: what the call's words and maker leave, newest first, of which the first `last` ones are shown.
pub fn list(rows: &[Row], last: usize, nonce: Nonce) -> Answer {
    list_with_header(rows, last, None, nonce)
}

/// The same with a factual header (project spec and pinned bases) above the list.
pub fn list_with_header(rows: &[Row], last: usize, header: Option<&str>, nonce: Nonce) -> Answer {
    let prefix = header.map_or_else(String::new, |header| format!("{header}\n\n"));
    let shown = &rows[..rows.len().min(last).min(limits::LISTED_ARTIFACTS)];
    if shown.is_empty() {
        return Answer::said(format!(
            "{prefix}No artifacts here. Make one with create_artifact."
        ));
    }
    let rows = shown.iter().map(|row| {
        let pin = if row.pinned { " · [pinned]" } else { "" };
        let mut said = format!(
            "{} · {}{pin} · {} · v{} · by {} ({}) · updated {}",
            row.artifact,
            line(&row.title),
            row.kind.name(),
            row.version,
            line(&row.made_by),
            row.agent.title(),
            ago(row.seconds_ago)
        );
        if let Some(lineage) = &row.lineage {
            said.push_str(&format!(" · {}", line(lineage)));
        }
        if !row.summary.is_empty() {
            said.push_str(&format!(" · \"{}\"", line(&row.summary)));
        }
        said
    });
    let rows: Vec<_> = rows.collect();
    let has_pinned = shown.iter().any(|row| row.pinned);
    let order = if has_pinned {
        "pinned first, then newest first"
    } else {
        "newest first"
    };
    Answer::said(format!(
        "{prefix}{}, {order}:\n{}",
        counted(shown.len(), "artifact"),
        nonce.fence(&rows.join("\n"))
    ))
}

/// An artifact that `read_artifact` shows.
pub struct Read {
    /// The version that is read.
    pub version: Version,
    pub latest: usize,
    pub file: String,
    pub body: Body,
    pub files: Vec<(String, u64)>,
    /// Newest first.
    pub history: Vec<Past>,
    /// What the page said went wrong in the person's view of this version.
    pub page_errors: Vec<String>,
}

pub enum Body {
    Text {
        text: String,
        /// 0-based character offset of this slice.
        offset: usize,
        /// 0-based exclusive end of this slice.
        end: usize,
        /// The whole file's characters.
        total: usize,
    },
    /// A PNG, in Base64.
    Picture(String),
    /// A binary file (e.g. video) whose files and versions are listed without raw bytes.
    Binary,
}

pub struct Past {
    pub version: usize,
    pub made_by: String,
    pub seconds_ago: u64,
    pub note: String,
}

pub fn read(read: Read, nonce: Nonce) -> Answer {
    const ERRORS: usize = 20;
    const FILES: usize = 200;
    const PAST: usize = 50;
    let mut said = format!(
        "{} · {} · v{} of {}",
        read.version.artifact,
        read.version.kind.name(),
        read.version.version,
        read.latest
    );
    if !read.page_errors.is_empty() {
        let errors = read.page_errors.iter().take(ERRORS);
        let errors: Vec<_> = errors.map(|error| line(error)).collect();
        said.push_str(&format!(
            "\nPage errors the person's view saw ({}):\n{}",
            read.page_errors.len(),
            nonce.fence(&errors.join("\n"))
        ));
    }
    let picture = match read.body {
        Body::Picture(picture) => Some(picture),
        Body::Binary => None,
        Body::Text {
            text,
            offset,
            end,
            total,
        } => {
            let shown = if end < total {
                format!("{text}\n… chars {offset}..{end} of {total}; pass offset: {end} for more")
            } else if offset > 0 {
                format!("{text}\n… chars {offset}..{end} of {total} (end)")
            } else {
                text
            };
            said.push_str("\n\n");
            said.push_str(&nonce.fence(&shown));
            None
        }
    };
    let mut about = vec![
        format!("{} · {}", line(&read.version.title), line(&read.file)),
        "\nFiles:".to_owned(),
    ];
    let files = read.files.iter().take(FILES);
    about.extend(files.map(|(path, bytes)| format!("{} ({})", line(path), size(*bytes))));
    about.extend(and_more(read.files.len(), FILES));
    about.push("\nVersions:".to_owned());
    about.extend(read.history.iter().take(PAST).map(|past| {
        let note = if past.note.is_empty() {
            String::new()
        } else {
            format!(" · {}", line(&past.note))
        };
        format!(
            "v{} · by {} · {}{note}",
            past.version,
            line(&past.made_by),
            ago(past.seconds_ago)
        )
    }));
    about.extend(and_more(read.history.len(), PAST));
    said.push_str(&format!(
        "\n\nTitle, files and versions:\n{}",
        nonce.fence(&about.join("\n"))
    ));
    Answer {
        picture,
        ..Answer::said(said)
    }
}

/// An artifact as it looks.
pub struct Looks {
    pub version: Version,
    /// A design's page.
    pub file: Option<String>,
    /// A PNG, in Base64.
    pub picture: String,
    /// `None`: it is a design's whole canvas, on which nothing is checked.
    pub wrong: Option<Vec<String>>,
    /// All of a design's pages, and those that aren't there yet.
    pub frames: Vec<String>,
    pub missing: Vec<String>,
}

pub fn looks(looks: Looks, nonce: Nonce) -> Answer {
    let mut said = format!("{} v{}", looks.version.artifact, looks.version.version);
    if let Some(file) = &looks.file {
        said.push_str(&format!(" · {}", plain(file, 200)));
    }
    said.push_str(" as it looks.");
    let names = |files: &[String]| {
        const SHOWN: usize = 60;
        let names = files.iter().take(SHOWN).map(|file| plain(file, 200));
        let mut names: Vec<_> = names.collect();
        names.extend(and_more(files.len(), SHOWN));
        names.join(", ")
    };
    let thing = match looks.version.kind {
        ArtifactKind::Slides => "slide",
        _ => "frame",
    };
    match looks.wrong {
        None => {
            said.push_str(&format!(
                " {}: {}. Give file for one of them, in full and checked.",
                counted(looks.frames.len(), thing),
                names(&looks.frames)
            ));
            if !looks.missing.is_empty() {
                said.push_str(&format!(" Without a page yet: {}.", names(&looks.missing)));
            }
        }
        Some(wrong) if wrong.is_empty() => said.push_str(" Nothing is plainly wrong."),
        Some(wrong) => {
            let wrong: Vec<_> = wrong.iter().map(|one| line(one)).collect();
            said.push_str(&format!(
                " What is wrong:\n{}",
                nonce.fence(&wrong.join("\n"))
            ));
        }
    }
    Answer {
        picture: Some(looks.picture),
        ..Answer::said(said)
    }
}

fn and_more(all: usize, shown: usize) -> Option<String> {
    (all > shown).then(|| format!("and {} more", all - shown))
}

/// Why an artifact can't be had, or not be changed as asked.
#[derive(Clone, Eq, PartialEq)]
pub enum Problem {
    /// As the agent named it.
    NoSuchArtifact(String),
    Deleted(ArtifactId),
    /// A chat outside projects has only its own.
    OtherChats(ArtifactId),
    NoSuchVersion {
        artifact: ArtifactId,
        version: usize,
        /// Oldest first.
        kept: Vec<usize>,
    },
    NoSuchFile {
        artifact: ArtifactId,
        version: usize,
        file: String,
    },
    NotText(String),
    /// Why its picture couldn't be made.
    NotDrawn {
        artifact: ArtifactId,
        why: String,
    },
    /// Only its file can be replaced.
    IsImage(ArtifactId),
    /// Only its file can be replaced.
    IsVideo(ArtifactId),
    /// The latest version has no such file, or it isn't text.
    NoTextFile {
        artifact: ArtifactId,
        version: usize,
        file: String,
    },
    /// The `old_text` of the edit with this number (the first is 1) isn't in the latest version, with the edits before it done.
    NotThere {
        edit: usize,
        artifact: ArtifactId,
        version: usize,
    },
    /// It is there more than once, overlapping ones counted too. Counting may stop past 100.
    ThereTwice {
        edit: usize,
        times: usize,
        artifact: ArtifactId,
        version: usize,
    },
}

impl From<Problem> for Refusal {
    fn from(problem: Problem) -> Self {
        Self(match problem {
            Problem::NoSuchArtifact(name) => format!(
                "No artifact {} here. list_artifacts shows them.",
                plain(&name, limits::ECHO)
            ),
            Problem::Deleted(id) => format!("{id} was deleted by the person."),
            Problem::OtherChats(id) => format!(
                "{id} was made in another chat; a chat outside projects can only use its own."
            ),
            Problem::NoSuchVersion {
                artifact,
                version,
                kept,
            } => {
                const SHOWN: usize = 20;
                let last = &kept[kept.len().saturating_sub(SHOWN)..];
                let last: Vec<_> = last.iter().map(|version| format!("v{version}")).collect();
                let older = if kept.len() > SHOWN { "…, " } else { "" };
                format!(
                    "{artifact} has no v{version} (kept: {older}{}).",
                    last.join(", ")
                )
            }
            Problem::NoSuchFile {
                artifact,
                version,
                file,
            } => format!("{artifact} v{version} has no file {}.", plain(&file, 200)),
            Problem::NotDrawn { artifact, why } => {
                format!("{artifact} couldn't be drawn: {}", plain(&why, 300))
            }
            Problem::NotText(file) => format!("{} isn't text.", plain(&file, 200)),
            Problem::IsImage(id) => {
                format!("{id} is an image; replace it with update_artifact and path.")
            }
            Problem::IsVideo(id) => {
                format!("{id} is a video; replace it with update_artifact and path.")
            }
            Problem::NoTextFile {
                artifact,
                version,
                file,
            } => format!(
                "{artifact} v{version} has no text file {}.",
                plain(&file, 200)
            ),
            Problem::NotThere {
                edit,
                artifact,
                version,
            } => format!(
                "Edit {edit}: old_text isn't in {artifact} v{version} (the latest). Read it again with read_artifact."
            ),
            Problem::ThereTwice {
                edit,
                times,
                artifact,
                version,
            } => {
                let times = match times {
                    ..=100 => times.to_string(),
                    _ => "over 100".to_owned(),
                };
                format!(
                    "Edit {edit}: old_text appears {times} times in {artifact} v{version}; include more around it."
                )
            }
        })
    }
}

impl From<Problem> for Answer {
    fn from(problem: Problem) -> Self {
        Refusal::from(problem).into()
    }
}
