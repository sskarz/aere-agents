//! The words of artifacts and of a thread's status line. Why a file or a folder can't be one is said by whoever reads it.

use serde::Serialize;

use super::{Answer, Nonce, line, plain};
use crate::text::{ago, counted, cut, size};
use crate::{Agent, ArtifactId, ArtifactKind, Refusal, limits};

/// An artifact at one of its versions.
#[derive(Clone)]
pub struct Version {
    pub artifact: ArtifactId,
    pub kind: ArtifactKind,
    pub title: String,
    pub version: usize,
    pub bytes: Option<u64>,
    /// Where the app opens it.
    pub url: Option<String>,
}

/// What a call saved, for a program.
#[derive(Clone, Eq, PartialEq, Serialize)]
pub struct Saved {
    artifact: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    bytes: Option<u64>,
    kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    url: Option<String>,
    version: usize,
}

impl Version {
    fn saved(&self, text: String) -> Answer {
        Answer {
            saved: Some(Saved {
                artifact: self.artifact.to_string(),
                bytes: self.bytes,
                kind: self.kind.name(),
                url: self.url.clone(),
                version: self.version,
            }),
            ..Answer::said(text)
        }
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
    let mut said = format!(
        "Saved {id} · \"{}\" ({}, v{}{bytes}). The person sees it as a card in your chat and {place}. Refer to it as {id}.",
        new.title(),
        new.kind.name(),
        new.version
    );
    if kept_closed {
        said.push_str(
            " It isn't opened beside the chat, because the person has something else in front; the card has Open.",
        );
    }
    new.saved(said)
}

/// `note`: what changed, as the agent said.
pub fn updated(new: &Version, note: &str) -> Answer {
    new.saved(format!(
        "Saved {} · \"{}\" v{} ({}). The person's open views show it now.",
        new.artifact,
        new.title(),
        new.version,
        plain(note, limits::ARTIFACT_NOTE)
    ))
}

pub fn edited(new: &Version, edits: usize, note: &str) -> Answer {
    new.saved(format!(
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
    now.saved(match what {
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
}

/// `rows`: what the call's words and maker leave, newest first, of which the first `last` ones are shown.
pub fn list(rows: &[Row], last: usize, nonce: Nonce) -> Answer {
    let shown = &rows[..rows.len().min(last).min(limits::LISTED_ARTIFACTS)];
    if shown.is_empty() {
        return Answer::said("No artifacts here. Make one with create_artifact.");
    }
    let rows = shown.iter().map(|row| {
        let mut said = format!(
            "{} · {} · {} · v{} · by {} ({}) · updated {}",
            row.artifact,
            line(&row.title),
            row.kind.name(),
            row.version,
            line(&row.made_by),
            row.agent.title(),
            ago(row.seconds_ago)
        );
        if !row.summary.is_empty() {
            said.push_str(&format!(" · \"{}\"", line(&row.summary)));
        }
        said
    });
    let rows: Vec<_> = rows.collect();
    Answer::said(format!(
        "{}, newest first:\n{}",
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
    /// The whole text: it is cut here.
    Text(String),
    /// A PNG, in Base64.
    Picture(String),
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
        Body::Text(text) => {
            let shown = match cut(&text, limits::READ_ARTIFACT) {
                (all, false) => all.to_owned(),
                (head, true) => format!(
                    "{head}\n… cut: the first {} of {} bytes",
                    head.len(),
                    text.len()
                ),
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
    about.push("\nVersions:".to_owned());
    about.extend(read.history.iter().map(|past| {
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
    said.push_str(&format!(
        "\n\nTitle, files and versions:\n{}",
        nonce.fence(&about.join("\n"))
    ));
    Answer {
        picture,
        ..Answer::said(said)
    }
}

/// Why an artifact can't be had.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Problem {
    /// As the agent named it.
    NoSuchArtifact(String),
    Deleted(ArtifactId),
    /// A chat outside projects has only its own.
    OtherChats(ArtifactId),
    NoSuchVersion {
        artifact: ArtifactId,
        version: usize,
        kept: Vec<usize>,
    },
    NoSuchFile {
        artifact: ArtifactId,
        version: usize,
        file: String,
    },
    NotText(String),
    /// Only its file can be replaced.
    IsImage(ArtifactId),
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
                let kept: Vec<_> = kept.iter().map(|version| format!("v{version}")).collect();
                format!("{artifact} has no v{version} (kept: {}).", kept.join(", "))
            }
            Problem::NoSuchFile {
                artifact,
                version,
                file,
            } => format!("{artifact} v{version} has no file {}.", plain(&file, 200)),
            Problem::NotText(file) => format!("{} isn't text.", plain(&file, 200)),
            Problem::IsImage(id) => {
                format!("{id} is an image; replace it with update_artifact and path.")
            }
        })
    }
}

impl From<Problem> for Answer {
    fn from(problem: Problem) -> Self {
        Refusal::from(problem).into()
    }
}

pub fn status_set() -> Answer {
    Answer::said("Status set. The person sees it under your thread in the threads panel.")
}

/// The last one is less than [`limits::STATUS_EVERY`] seconds old.
pub fn status_kept(try_again_in: u64) -> Answer {
    Answer::said(format!(
        "Kept the last status; try again in {} s.",
        try_again_in.max(1)
    ))
}
