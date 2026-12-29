// Added for Aere Agents.
//! Commands a project's own config names (`[[verify]]` checks and
//! `[[actions]]`) that the person allowed. They run outside any sandbox, and
//! that file comes with a cloned repository and can be edited by an agent:
//! none runs before the person has seen that very command and said yes, once
//! per project.

use crate::{Core, CoreResult, internal};
use loft_protocol::{ErrorBody, ErrorCode, FsRoot, Project, ProjectId, ThreadId};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

/// Per project (by id), the commands allowed, to the letter. What an agent
/// may take from a project's own files is kept here too, by the project and
/// the agent (`project_files.rs`): no command can pass for it.
type Commands = HashMap<String, BTreeSet<String>>;

/// `None` until the file was read.
#[derive(Default)]
pub(crate) struct AllowedCommands(Option<Commands>);

/// Whether what is kept under `key` is about `project`: its commands, or one
/// of its agents.
fn is_of(key: &str, project: &ProjectId) -> bool {
    let rest = key.strip_prefix(project.as_str());
    rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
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

impl Core {
    fn allowed_commands_file(&self) -> Option<PathBuf> {
        let private = self.opts().paths.as_ref()?.private_dir();
        Some(private.join("commands-allowed.json"))
    }

    /// Whether the person allowed exactly `command` in `project`.
    pub(crate) fn command_allowed(&self, project: &ProjectId, command: &str) -> bool {
        self.is_allowed(project.as_str(), command)
    }

    /// Whether `what` was allowed under `key`.
    pub(crate) fn is_allowed(&self, key: &str, what: &str) -> bool {
        let file = self.allowed_commands_file();
        crate::lock(&self.allowed_commands)
            .saved(file.as_deref())
            .get(key)
            .is_some_and(|allowed| allowed.contains(what))
    }

    /// The person allowed `commands` in `project` (`Request::AllowCommands`).
    pub(crate) fn allow_commands(
        &self,
        project: &ProjectId,
        commands: Vec<String>,
        thread: Option<&ThreadId>,
    ) -> CoreResult<()> {
        let project = self
            .with_store(|s| s.project(project))?
            .ok_or_else(|| ErrorBody::new(ErrorCode::NotFound, "project not found"))?;
        let cwd = match thread {
            Some(thread) if self.is_chats(&project) => {
                Some(self.root_dir(&FsRoot::Thread(thread.clone()))?)
            }
            _ => None,
        };
        self.allow(&self.checks_key(&project, cwd.as_deref()), commands)
    }

    /// What a yes to the checks of a thread in `cwd` is kept under. Chats
    /// outside projects have nothing in common but that: a yes in one folder
    /// is none in another.
    pub(crate) fn checks_key(&self, project: &Project, cwd: Option<&Path>) -> String {
        match cwd {
            Some(cwd) if self.is_chats(project) => format!("{} {}", project.id, cwd.display()),
            _ => project.id.to_string(),
        }
    }

    /// How much was allowed in `project`: commands, and what its agents may
    /// take from its files.
    pub(crate) fn count_allowed(&self, project: &ProjectId) -> u32 {
        let file = self.allowed_commands_file();
        let mut allowed = crate::lock(&self.allowed_commands);
        let its = allowed.saved(file.as_deref()).iter();
        let its = its.filter(|(key, _)| is_of(key, project));
        its.map(|(_, what)| what.len() as u32).sum()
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
