// Added for Aere Agents.
//! The filters of a repository's own settings: programs that git starts for the
//! files it reads and writes (`.git/config`, git-crypt for one). The engine
//! asks git all the time, also in a folder that somebody else packed, so they
//! run only once the person said yes. They are asked with what the project's
//! files bring (`project_files.rs`), before the agent starts.
//!
//! A yes is for a repository and these very words, whatever project or chat it
//! was given in: git is asked for many things that belong to no chat. One given
//! on another machine counts until the engine ends, and full access while git
//! works for the chat that has it.

use crate::chat_folders::copies_added;
use crate::deleting::OwnCopy;
use crate::{Core, lock};
use loft_git::{Driver, Lets};
use loft_harness::Brought;
use loft_protocol::{PermissionMode, Thread, ThreadStatus, ThreadWorkspace};
use std::path::{Path, PathBuf};

/// What the answers are kept under, beside those for projects.
const KEY: &str = "git";

/// More than this of a command isn't shown.
const MAX_SHOWN: usize = 2_000;

/// One of them, and how it is asked about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Filter {
    pub driver: Driver,
    pub brought: [Brought; 1],
}

/// Where git works for this chat, and what each is called.
fn folders(thread: &Thread) -> Vec<(Option<String>, PathBuf)> {
    let mut all = Vec::new();
    match &thread.workspace {
        ThreadWorkspace::Workbench { path, parts } => {
            for part in parts {
                let at = match &part.copy {
                    Some(_) => Path::new(path).join(&part.name),
                    None => PathBuf::from(&part.folder),
                };
                all.push((Some(part.name.clone()), at));
            }
        }
        _ => all.push((None, PathBuf::from(&thread.cwd))),
    }
    for folder in &thread.added {
        let at = folder.copy.as_ref().map_or(&folder.path, |copy| &copy.path);
        let name = loft_protocol::folder_name(&folder.path).to_owned();
        all.push((Some(name), PathBuf::from(at)));
    }
    all
}

impl Core {
    /// What the person said yes to before holds from the start.
    pub(crate) fn remember_filters(&self) {
        let lets = (self.allowed_under(KEY).iter())
            .map(|print| loft_git::let_run(print))
            .collect();
        *lock(&self.filters) = lets;
    }

    /// Every copy that belongs to this chat.
    pub(crate) fn all_copies(&self, thread: &Thread) -> Vec<OwnCopy> {
        let project = self.with_store(|s| s.project_even_aside(&thread.project_id));
        let mut copies = self.own_copies(thread, project.ok().flatten().as_ref());
        copies.extend(copies_added(thread));
        copies
    }

    /// [`by_mode`], for whoever isn't at work on a thread of its own.
    pub(crate) async fn filters_by_mode(&self, thread: &Thread) -> Vec<Lets> {
        let thread = thread.clone();
        let found = tokio::task::spawn_blocking(move || by_mode(&thread)).await;
        found.unwrap_or_default()
    }

    /// The person said yes, for good (`is_kept`) or until the engine ends.
    pub(crate) fn allow_filter(&self, driver: &Driver, is_kept: bool) {
        lock(&self.filters).push(driver.let_run());
        if !is_kept {
            return;
        }
        if let Err(err) = self.allow(KEY, vec![driver.print()]) {
            tracing::warn!(err = %err.message, "couldn't keep the approval of a filter");
        }
    }
}

/// The filters that git would start for this chat's folders. Blocking.
pub(crate) fn of(thread: &Thread) -> Vec<Filter> {
    let mut all: Vec<Filter> = Vec::new();
    for (name, dir) in folders(thread) {
        let drivers = match loft_git::programs(&dir) {
            Ok(drivers) => drivers,
            Err(err) => {
                // Then git does nothing there at all.
                tracing::warn!(dir = %dir.display(), "a repository's settings: {err:#}");
                continue;
            }
        };
        for driver in drivers {
            if all.iter().any(|filter| filter.driver == driver) {
                continue;
            }
            let brought = [brought(name.as_deref(), &driver)];
            all.push(Filter { driver, brought });
        }
    }
    all
}

/// With full access nobody is asked: held while git works for such a chat, they
/// run. Blocking.
pub(crate) fn by_mode(thread: &Thread) -> Vec<Lets> {
    if thread.permission_mode != Some(PermissionMode::FullAccess)
        || thread.status == ThreadStatus::Archived
    {
        return Vec::new();
    }
    of(thread).iter().map(|f| f.driver.let_run()).collect()
}

/// This chat's `copies`, made while a filter might not run, get their files as
/// they should be once it may. What went wrong, if something did. Blocking.
pub(crate) fn fill_in(copies: &[OwnCopy]) -> Option<String> {
    let mut why = None;
    for copy in copies {
        if let Err(err) = loft_git::fill_in(&copy.repo, &copy.dir) {
            tracing::warn!(dir = %copy.dir.display(), "a copy's files stay as git keeps them: {err:#}");
            why = Some(format!(
                "Some files in {} are as git keeps them: a filter failed.",
                copy.dir.display()
            ));
        }
    }
    why
}

fn brought(folder: Option<&str>, driver: &Driver) -> Brought {
    let file = match folder {
        Some(name) => format!("{name}/.git/config"),
        None => ".git/config".to_owned(),
    };
    let own = format!("filter.{}.", driver.name);
    let lines: Vec<String> = (driver.settings.iter())
        .map(|(key, value)| {
            // (A line of it mustn't pass for another setting.)
            let value = value.replace('\n', "\\n");
            format!("{} = {value}", key.strip_prefix(&own).unwrap_or(key))
        })
        .collect();
    let all = lines.join("\n");
    let what: String = all.chars().take(MAX_SHOWN).collect();
    Brought {
        file,
        name: format!("filter {}", driver.name),
        is_cut: what.len() < all.len(),
        what,
        whole: Some(driver.print()),
    }
}
