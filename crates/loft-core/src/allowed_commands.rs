// Added for Aere Agents.
//! Commands a project's own config names (`[[verify]]` checks and
//! `[[actions]]`) that the person allowed. They run outside any sandbox, and
//! that file comes with a cloned repository and can be edited by an agent:
//! none runs before the person has seen that very command and said yes, once
//! per project and folder: a project's folders are picked and changed by the
//! person, and what they said about one folder's files is no word on another's.

use crate::{Core, CoreResult, internal};
use loft_protocol::{ErrorBody, ErrorCode, Project, ProjectId, Thread, ThreadId, ThreadWorkspace};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

/// Per project and its folders ([`Core::works_on`]), the commands allowed, to
/// the letter. What an agent
/// may take from a project's own files is kept here too, by the project and
/// the agent (`project_files.rs`), and git's filters by themselves
/// (`git_filters.rs`): no command can pass for it.
type Commands = HashMap<String, BTreeSet<String>>;

/// `None` until the file was read.
#[derive(Default)]
pub(crate) struct AllowedCommands(Option<Commands>);

/// Whether what is kept under `key` is about `project`: [`works_on`], after an
/// agent and a `/` if it is about that one.
fn is_of(key: &str, project: &ProjectId) -> bool {
    // (What comes after it are folders, called whatever they are.)
    let first = key.lines().next().unwrap_or_default();
    let of = first.rsplit_once('/').map_or(first, |(_, project)| project);
    of == project.as_str()
}

impl AllowedCommands {
    /// What was saved, read once. A file that is missing or can't be read
    /// allows nothing: the person is asked again.
    fn saved(&mut self, file: Option<&Path>) -> &mut Commands {
        self.0.get_or_insert_with(|| {
            file.and_then(|file| std::fs::read(file).ok())
                .and_then(|json| serde_json::from_slice(&json).ok())
                .unwrap_or_default()
        })
    }
}

/// (No id has a line in it, and a folder's name that has one can't pass for
/// two: each stands with its length.)
pub(crate) fn works_on(project: &ProjectId, folders: &[&str]) -> String {
    let folders = folders.iter().map(|f| format!("\n{} {f}", f.len()));
    project.as_str().to_owned() + &folders.collect::<String>()
}

impl Core {
    fn allowed_commands_file(&self) -> Option<PathBuf> {
        let private = self.opts().paths.as_ref()?.private_dir();
        Some(private.join("commands-allowed.json"))
    }

    /// What the answers about the files of `thread`'s folders are kept under:
    /// its project and those folders, whether it works right in them or in
    /// copies.
    pub(crate) fn works_on(&self, thread: &Thread) -> String {
        let folders: Vec<&str> = match (&thread.workspace, &thread.folder) {
            (ThreadWorkspace::Workbench { parts, .. }, _) => {
                parts.iter().map(|part| part.folder.as_str()).collect()
            }
            (ThreadWorkspace::NewWorkbench { parts }, _) => {
                parts.iter().map(|part| part.path.as_str()).collect()
            }
            (_, Some(folder)) => vec![folder],
            // One of its own.
            (_, None) => vec![&thread.cwd],
        };
        works_on(&thread.project_id, &folders)
    }

    /// The same for what runs in the project's own (first) folder.
    pub(crate) fn works_on_root(project: &Project) -> String {
        works_on(&project.id, &[&project.root_path])
    }

    /// Whether `what` was allowed under `key`.
    pub(crate) fn is_allowed(&self, key: &str, what: &str) -> bool {
        let file = self.allowed_commands_file();
        crate::lock(&self.allowed_commands)
            .saved(file.as_deref())
            .get(key)
            .is_some_and(|allowed| allowed.contains(what))
    }

    /// All that was allowed under `key`.
    pub(crate) fn allowed_under(&self, key: &str) -> BTreeSet<String> {
        let file = self.allowed_commands_file();
        let mut allowed = crate::lock(&self.allowed_commands);
        let saved = allowed.saved(file.as_deref());
        saved.get(key).cloned().unwrap_or_default()
    }

    /// The person allowed `commands` in `project` (`Request::AllowCommands`),
    /// for the folders that `thread` works on, else for the project's own.
    pub(crate) fn allow_commands(
        &self,
        project: &ProjectId,
        thread: Option<&ThreadId>,
        commands: Vec<String>,
    ) -> CoreResult<()> {
        let project = self.project(project)?;
        let key = match thread {
            Some(thread) => {
                let thread = self.with_store(|s| s.thread(thread))?;
                let thread = thread.filter(|t| t.project_id == project.id);
                let thread = thread
                    .ok_or_else(|| ErrorBody::new(ErrorCode::NotFound, "thread not found"))?;
                self.works_on(&thread)
            }
            None => Self::works_on_root(&project),
        };
        self.allow(&key, commands)
    }

    /// How much was allowed in `project`: commands, and what its agents may
    /// take from its files.
    pub(crate) fn count_allowed(&self, project: &ProjectId) -> u32 {
        let file = self.allowed_commands_file();
        let mut allowed = crate::lock(&self.allowed_commands);
        let its = allowed.saved(file.as_deref()).iter();
        let its = its.filter(|(key, _)| is_of(key, project));
        let commands: u32 = its.map(|(_, what)| what.len() as u32).sum();
        let mut setups = crate::lock(&self.setup_approved);
        let setups = self.saved_setups(&mut setups).keys();
        commands + setups.filter(|key| is_of(key, project)).count() as u32
    }

    /// The project is deleted: nothing is allowed there any more.
    pub(crate) fn forget_allowed(&self, project: &ProjectId) {
        let file = self.allowed_commands_file();
        let mut allowed = crate::lock(&self.allowed_commands);
        let saved = allowed.saved(file.as_deref());
        let before = saved.len();
        saved.retain(|key, _| !is_of(key, project));
        if saved.len() != before
            && let Some(file) = file
            && let Err(err) = serde_json::to_vec_pretty(saved)
                .map_err(std::io::Error::other)
                .and_then(|json| loft_config::replace_private(&file, &json))
        {
            tracing::warn!(%err, "a deleted project's allowed commands stay");
        }
        let mut setups = crate::lock(&self.setup_approved);
        let setups = self.saved_setups(&mut setups);
        let before = setups.len();
        setups.retain(|key, _| !is_of(key, project));
        if setups.len() != before {
            self.save_setups(setups);
        }
    }

    /// The person allowed `what` under `key`.
    pub(crate) fn allow(&self, key: &str, what: Vec<String>) -> CoreResult<()> {
        let file = self.allowed_commands_file();
        let mut allowed = crate::lock(&self.allowed_commands);
        let saved = allowed.saved(file.as_deref());
        saved.entry(key.to_owned()).or_default().extend(what);
        // Not saved is still allowed until the daemon stops.
        if let Some(file) = file
            && let Err(err) = loft_config::replace_private(
                &file,
                &serde_json::to_vec_pretty(saved).map_err(internal)?,
            )
        {
            tracing::warn!(%err, "couldn't save which commands are allowed");
        }
        Ok(())
    }
}
