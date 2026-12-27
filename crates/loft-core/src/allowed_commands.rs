//! Commands a project's own config names (`[[verify]]` checks and
//! `[[actions]]`) that the person allowed. They run outside any sandbox, and
//! that file comes with a cloned repository and can be edited by an agent:
//! none runs before the person has seen that very command and said yes, once
//! per project.

use crate::{Core, CoreResult, internal};
use loft_protocol::{ErrorBody, ErrorCode, ProjectId};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

/// Per project (by id), the commands allowed, to the letter.
type Commands = HashMap<String, BTreeSet<String>>;

/// `None` until the file was read.
#[derive(Default)]
pub(crate) struct AllowedCommands(Option<Commands>);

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
        let file = self.allowed_commands_file();
        crate::lock(&self.allowed_commands)
            .saved(file.as_deref())
            .get(project.as_str())
            .is_some_and(|allowed| allowed.contains(command))
    }

    /// The person allowed `commands` in `project` (`Request::AllowCommands`).
    pub(crate) fn allow_commands(
        &self,
        project: &ProjectId,
        commands: Vec<String>,
    ) -> CoreResult<()> {
        self.with_store(|s| s.project(project))?
            .ok_or_else(|| ErrorBody::new(ErrorCode::NotFound, "project not found"))?;
        let file = self.allowed_commands_file();
        let mut allowed = crate::lock(&self.allowed_commands);
        let saved = allowed.saved(file.as_deref());
        saved
            .entry(project.as_str().to_owned())
            .or_default()
            .extend(commands);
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
