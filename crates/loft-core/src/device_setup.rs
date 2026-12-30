// Added for Aere Agents.
//! How a project is set up, for the person's iPhone to see and change
//! (`crates/aere-door`, `docs/who-may.md`): its icon, its folders, the tools,
//! skills and plugins it has, what its threads do without asking, and a new
//! start for its coordinator.
//!
//! What brings something new onto this machine (a tool, a plugin, a sign-in,
//! "always allow") has no word here. There is no Undo either: what is nowhere
//! else stays.

use crate::named_projects::is_there;
use crate::{Core, CoreResult};
use loft_protocol::agent_rows::Item;
use loft_protocol::project_kit::{Part, Setup, SetupChange, SetupFolder};
use loft_protocol::{
    ContextChange, Doomed, ErrorBody, ErrorCode, Loses, NewIcon, PickedFolder, Project, ProjectId,
    Request, Response, ThreadId, WorkFolder,
};
use std::sync::Arc;
use std::time::Duration;

/// So long a disk has to say whether a folder is there.
const FOR_A_DISK: Duration = Duration::from_secs(3);
/// How often something is tried again that somebody else changes just then.
const TRIES: usize = 5;

const NOT_THERE: &str = "The project doesn\u{2019}t have that any more.";
const NOT_THEIRS: &str = "Your agents don\u{2019}t have that any more.";
const NOT_HERE_ALONE: &str = "It can\u{2019}t be turned off for one project.";
const NO_FOLDER: &str = "That folder isn\u{2019}t in the project any more.";
const ONLY_GIT: &str = "Only a git project can have a copy for each thread.";
const NOWHERE_ELSE: &str = "It moved here from your agents. Remove it on its own computer.";
const MEANWHILE: &str = "It is being changed on that machine just now. Try it again.";

fn no(why: &str) -> ErrorBody {
    ErrorBody::new(ErrorCode::Conflict, why)
}

impl Core {
    /// One that is open, and no place for chats outside projects.
    fn set_up_project(&self, id: &ProjectId) -> CoreResult<Project> {
        let project = self.project(id)?;
        self.check_not_archived(&project)?;
        if self.is_chats(&project) {
            return Err(ErrorBody::new(ErrorCode::NotFound, "that is no project"));
        }
        Ok(project)
    }

    pub async fn device_setup(self: &Arc<Self>, id: &ProjectId) -> CoreResult<Setup> {
        self.set_up_project(id)?;
        let Response::ProjectContext { context } = self.project_context(id).await? else {
            return Err(crate::internal("no answer about a project"));
        };
        // (As they are now.)
        let folders = self.set_up_project(id)?.folders;
        let looked = folders.clone();
        let look = self.aside(move |_| {
            let is_missing = |one: &WorkFolder| !is_there(&one.path);
            Ok(looked.iter().map(is_missing).collect::<Vec<_>>())
        });
        // (A disk that doesn't answer is said to be there: nobody knows.)
        let missing = tokio::time::timeout(FOR_A_DISK, look).await;
        let missing = missing.ok().transpose()?.unwrap_or_default();
        let folders = folders.into_iter().enumerate().map(|(at, folder)| {
            let is_missing = missing.get(at) == Some(&true);
            SetupFolder { folder, is_missing }
        });
        Ok(Setup {
            context,
            folders: folders.collect(),
            allowed: self.allowed_in(id),
            agents: self.device_items().await?,
        })
    }

    pub async fn change_device_setup(
        self: &Arc<Self>,
        id: &ProjectId,
        change: SetupChange,
    ) -> CoreResult<()> {
        self.set_up_project(id)?;
        match change {
            SetupChange::Icon(stamp) => {
                let icon = Some(NewIcon::Stamp { stamp });
                self.edit_from_device(id, None, icon).await?;
                Ok(())
            }
            SetupChange::AddFolder(path) => {
                self.change_folders(id, |now| {
                    let new = PickedFolder {
                        path: path.clone(),
                        own_copy: None,
                    };
                    let is_new = now.iter().all(|one| one.path != path);
                    Ok(is_new.then(|| as_they_are(now).chain([new]).collect()))
                })
                .await
            }
            SetupChange::RemoveFolder(path) => {
                self.change_folders(id, |now| {
                    let is_in = now.iter().any(|one| one.path == path);
                    let left = as_they_are(now).filter(|one| one.path != path);
                    Ok(is_in.then(|| left.collect()))
                })
                .await
            }
            SetupChange::OwnCopy(path, on) => {
                self.change_folders(id, |now| {
                    let one = now.iter().find(|one| one.path == path);
                    let one = one.ok_or_else(|| no(NO_FOLDER))?;
                    if on && !one.is_git {
                        return Err(no(ONLY_GIT));
                    }
                    let mut all: Vec<_> = as_they_are(now).collect();
                    for one in all.iter_mut().filter(|one| one.path == path) {
                        one.own_copy = Some(on);
                    }
                    Ok((one.own_copy != on).then_some(all))
                })
                .await
            }
            SetupChange::Turn(part, is_on) => {
                if !self.has_part(id, &part).await? {
                    return Err(no(NOT_THERE));
                }
                let change = match part {
                    Part::Plugin(id) => ContextChange::TurnPlugin { id, is_on },
                    Part::Tool(id) => ContextChange::TurnTool { id, is_on },
                    Part::Skill(id) => ContextChange::TurnSkill { id, is_on },
                };
                self.change_project_context(id, change).await.map(|_| ())
            }
            SetupChange::Remove(part) => {
                // (Removed already is what was asked.)
                if !self.has_part(id, &part).await? {
                    return Ok(());
                }
                let change = match part {
                    Part::Plugin(id) => ContextChange::RemovePlugin { id },
                    Part::Tool(tool) => {
                        if self.was_moved_here(id, &tool).await? {
                            return Err(no(NOWHERE_ELSE));
                        }
                        ContextChange::RemoveTool { id: tool }
                    }
                    Part::Skill(id) => ContextChange::RemoveSkill { id },
                };
                self.change_project_context(id, change).await.map(|_| ())
            }
            SetupChange::TurnOfAgents(group, name, is_on) => {
                let all = self.device_items().await?.all;
                let is_it = |item: &&Item| item.group == group && item.name.to_lowercase() == name;
                let item = all.iter().find(is_it).ok_or_else(|| no(NOT_THEIRS))?;
                if !item.can_turn() {
                    return Err(no(NOT_HERE_ALONE));
                }
                let parts = item.parts(None);
                let change = ContextChange::TurnAgents { parts, is_on };
                self.change_project_context(id, change).await.map(|_| ())
            }
            SetupChange::Disallow(what) => self.take_back_here(id, &what),
            SetupChange::NewCoordinator(chat) => self.starts_over(id, &chat).await,
        }
    }

    /// `None`: another window changed its folders meanwhile.
    async fn edit_from_device(
        self: &Arc<Self>,
        id: &ProjectId,
        folders: Option<(Vec<PickedFolder>, Vec<WorkFolder>)>,
        icon: Option<NewIcon>,
    ) -> CoreResult<Option<()>> {
        let (folders, over) = folders.unzip();
        let edit = Request::EditProject {
            project_id: id.clone(),
            name: None,
            folders,
            over,
            icon,
        };
        let done = self.handle_named(edit).await?;
        Ok((!matches!(done, Response::ProjectChanged { .. })).then_some(()))
    }

    /// `change`: what they are after it. `None`: they are that already.
    async fn change_folders(
        self: &Arc<Self>,
        id: &ProjectId,
        change: impl Fn(&[WorkFolder]) -> CoreResult<Option<Vec<PickedFolder>>>,
    ) -> CoreResult<()> {
        for _ in 0..TRIES {
            let now = self.set_up_project(id)?.folders;
            let Some(after) = change(&now)? else {
                return Ok(());
            };
            let edit = self.edit_from_device(id, Some((after, now)), None);
            if edit.await?.is_some() {
                return Ok(());
            }
        }
        Err(no(MEANWHILE))
    }

    /// (A plugin's tools are the plugin's: they are no part of their own.)
    async fn has_part(&self, id: &ProjectId, part: &Part) -> CoreResult<bool> {
        let part = part.clone();
        self.with_kit(id, move |kit| {
            Ok(match part {
                Part::Plugin(id) => kit.plugins()?.iter().any(|one| one.id == id),
                Part::Tool(id) => (kit.tools()?.iter())
                    .any(|one| one.plugin.is_none() && one.id.to_string() == id),
                Part::Skill(id) => kit.skills()?.iter().any(|one| one.id == id),
            })
        })
        .await
    }

    async fn was_moved_here(&self, id: &ProjectId, tool: &str) -> CoreResult<bool> {
        let tool = tool.to_owned();
        self.with_kit(id, move |kit| {
            let is_it = |one: &aere_kit::Tool| one.id.to_string() == tool && one.origin.is_some();
            Ok(kit.tools()?.iter().any(is_it))
        })
        .await
    }

    /// The coordinator's chat goes, and a new one is there, as when the
    /// person deletes it here. Only its Undo isn't waited for.
    async fn starts_over(self: &Arc<Self>, id: &ProjectId, chat: &ThreadId) -> CoreResult<()> {
        let what = Doomed::Coordinator {
            project_id: id.clone(),
        };
        // (Gone already, or nothing was said in the new one yet.)
        let is_it = || {
            let now = self.coordinator_of(id).filter(|now| now == chat);
            let now = now.map(|id| self.load_thread(&id)).transpose()?;
            Ok::<_, ErrorBody>(now.is_some_and(|thread| thread.is_started()))
        };
        let mut told = Loses::default();
        for _ in 0..TRIES {
            if !is_it()? {
                return Ok(());
            }
            match self.delete(what.clone(), told, true).await? {
                Response::Deletion { deletion } => {
                    self.end_now(&deletion.id);
                    return Ok(());
                }
                Response::Takes { takes } => told = takes.loses,
                _ => return Err(crate::internal("no answer about a chat that goes")),
            }
        }
        Err(no(MEANWHILE))
    }
}

/// Each as it was, also how threads work in it.
fn as_they_are(folders: &[WorkFolder]) -> impl Iterator<Item = PickedFolder> + '_ {
    folders.iter().map(|one| PickedFolder {
        path: one.path.clone(),
        own_copy: Some(one.own_copy),
    })
}
