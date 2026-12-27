mod kill;
mod names;
mod people;
mod programs;
mod recorded;
mod rules;
mod tidy;
mod words;

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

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

    /// Another one like it, for much less work on the disk than making it again.
    fn copy(&self) -> Self {
        let copy = Self::copy_of(&self.base());
        copy.minutes.set(self.minutes.get());
        copy
    }

    fn copy_of(folder: &Path) -> Self {
        let lab = Self::new();
        for (file, bytes) in files(folder) {
            let to = lab.base().join(file);
            fs::create_dir_all(to.parent().unwrap()).unwrap();
            fs::write(to, bytes).unwrap();
        }
        lab
    }

    /// The outer folder. It isn't there before the first call.
    fn base(&self) -> PathBuf {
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
        fs::create_dir_all(self.notes.path()).unwrap();
        fs::write(self.notes.path().join(file), text).unwrap();
    }
}

/// Everything in a folder.
fn files(folder: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut files = BTreeMap::new();
    let mut folders = vec![folder.to_owned()];
    while let Some(next) = folders.pop() {
        for entry in fs::read_dir(next).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else {
                files.insert(
                    path.strip_prefix(folder).unwrap().to_owned(),
                    fs::read(path).unwrap(),
                );
            }
        }
    }
    files
}

/// Where the tidy of that project keeps its files.
fn tidy_folder(lab: &Lab) -> PathBuf {
    let owner = OWNER.to_string().to_uppercase();
    lab.base().join(".tidy").join(owner)
}

/// Tests share a machine that may be busy: they wait for each other as long as it takes.
fn book(folder: &Path) -> Notebook {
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
