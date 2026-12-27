mod kill;
mod names;
mod people;
mod programs;
mod recorded;
mod rules;
mod tidy;
mod words;

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tempfile::TempDir;
use uuid::Uuid;

use crate::{Author, INDEX, Notebook, Notes, Refusal, Saved};

/// A folder of one test's own, with a clock that goes on by a minute each time it is asked and isn't at a whole second.
struct Lab {
    folder: TempDir,
    notes: Notes,
    minutes: std::cell::Cell<u64>,
}

const OWNER: Uuid = Uuid::from_u128(0x0b9f_6d2e_1c54_4a6b_9e0d_3f2a_7c81_5d44);

impl Lab {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let notes = book(&folder.path().join("Project Memory")).notes(OWNER);
        Self {
            folder,
            notes,
            minutes: std::cell::Cell::new(0),
        }
    }

    /// The outer folder. It isn't there before the first call.
    fn base(&self) -> std::path::PathBuf {
        self.folder.path().join("Project Memory")
    }

    fn now(&self) -> SystemTime {
        self.minutes.set(self.minutes.get() + 1);
        start() + Duration::from_secs(60 * self.minutes.get())
    }

    fn create(&self, file: &str, text: &str) -> Result<Saved, Refusal> {
        self.notes
            .create(file, text, &coordinator(), &[], self.now())
    }

    fn replace(&self, file: &str, old: &str, new: &str) -> Result<Saved, Refusal> {
        self.notes
            .replace(file, old, new, &thread(), &[], self.now())
    }

    fn text(&self, file: &str) -> Option<String> {
        self.notes.note(file).unwrap().map(|(_, text)| text)
    }

    fn index(&self) -> String {
        self.text(INDEX).unwrap()
    }

    fn is_rule(&self, file: &str) -> bool {
        self.notes.note(file).unwrap().unwrap().0.is_rule
    }

    /// As the person does in an editor.
    fn write_by_hand(&self, file: &str, text: impl AsRef<[u8]>) {
        std::fs::create_dir_all(self.notes.path()).unwrap();
        std::fs::write(self.notes.path().join(file), text).unwrap();
    }
}

/// Where the tidy of that project keeps its files.
fn tidy_folder(lab: &Lab) -> std::path::PathBuf {
    let owner = OWNER.to_string().to_uppercase();
    lab.base().join(".tidy").join(owner)
}

/// Tests share a machine that may be busy: they wait for each other as long as it takes.
fn book(folder: &std::path::Path) -> Notebook {
    Notebook::new(folder).patience(Duration::from_secs(600))
}

fn start() -> SystemTime {
    UNIX_EPOCH + Duration::from_millis(1_797_000_000_250)
}

fn coordinator() -> Author {
    Author::agent("coordinator", "Claude Code")
}

fn thread() -> Author {
    Author::agent("t3", "Antigravity")
}

fn note(name: &str, description: &str, body: &str) -> String {
    format!("---\nname: {name}\ndescription: {description}\n---\n{body}")
}

fn rule(name: &str, source: &str, body: &str) -> String {
    format!(
        "---\nname: {name}\ndescription: What the person said about it\ntype: rule\nsource: {source}\n---\n{body}"
    )
}

/// Fails the test when nothing was refused, and when the refusal doesn't say `part`.
#[track_caller]
fn refused<T: std::fmt::Debug>(result: Result<T, Refusal>, part: &str) -> Refusal {
    let refusal = result.unwrap_err();
    assert!(
        refusal.text.contains(part),
        "{:?} doesn't say {part:?}",
        refusal.text
    );
    refusal
}
