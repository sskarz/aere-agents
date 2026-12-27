// Changed for Aere Agents: new here.
//! What the person gave a project for its agents (`crates/aere-kit`): their
//! words for every chat, folders beside its own, and skills. Only the person
//! changes any of it: no tool of an agent's reaches this.
//!
//! An agent is given it as it starts. One that runs goes on with what it had.

use crate::{Core, CoreResult, ErrorBody, ErrorCode, internal};
use aere_kit::{Copies, Kit, Kits, Layout, Refusal, Removed};
use loft_harness::given::{Given, Instructions, Skills, SkillsIn, Words, goes_without};
use loft_harness::{Harness, Takes};
use loft_protocol::{
    ContextChange, Event, Project, ProjectContext, ProjectFolder, ProjectId, ProjectSkill, Response,
};
use loft_store::now_ms;
use std::path::Path;
use uuid::Uuid;

/// Where it all is.
pub(crate) struct Places {
    kits: Kits,
    copies: Copies,
}

impl Places {
    pub(crate) fn of(paths: &loft_config::Paths) -> Self {
        Self {
            kits: Kits::new(paths.kits_dir()),
            copies: Copies::new(paths.skills_dir()),
        }
    }
}

fn of(project: &ProjectId) -> CoreResult<Uuid> {
    Uuid::parse_str(project.as_str()).map_err(internal)
}

fn refused(why: Refusal) -> ErrorBody {
    ErrorBody::new(ErrorCode::Conflict, why.0)
}

/// What an agent starts with, and what the person should know of it.
#[derive(Debug, Default)]
pub(crate) struct Gives {
    pub given: Given,
    pub notices: Vec<String>,
}

fn gives(kit: &Kit, copies: &Copies, project: Uuid, agent: &str, takes: Takes) -> Gives {
    let mut gives = Gives::default();
    let mut without = Vec::new();
    // What can't be read never stops a chat. It is said instead.
    let mut notices = Vec::new();
    let mut or_say = |why: Refusal| notices.push(why.0);

    let text = kit.instructions().unwrap_or_else(|why| {
        or_say(why);
        String::new()
    });
    match takes.instructions {
        _ if text.is_empty() => {}
        None => without.push("instructions"),
        Some(words) => {
            let file = match words {
                Words::Text => Ok(None),
                Words::File => copies.instructions(project, &text).map(Some),
            };
            match file {
                Ok(file) => gives.given.instructions = Some(Instructions { text, file }),
                Err(why) => or_say(why),
            }
        }
    }

    let folders = kit.folders().unwrap_or_else(|why| {
        or_say(why);
        Vec::new()
    });
    // One that is on a disk that isn't there is left out without a word: the
    // list says so.
    let folders = folders.into_iter().map(|folder| folder.path);
    let folders: Vec<_> = folders.filter(|path| path.is_dir()).collect();
    if takes.folders {
        gives.given.folders = folders;
    } else if !folders.is_empty() {
        without.push("folders");
    }

    let skills = kit.skills().unwrap_or_else(|why| {
        or_say(why);
        Vec::new()
    });
    let mut on = Vec::new();
    for skill in skills.into_iter().filter(|skill| skill.is_on) {
        match skill.problem {
            Some(why) => or_say(Refusal(format!("{} was left out. {why}", skill.name))),
            None => on.push((skill.id, skill.folder)),
        }
    }
    let layout = takes.skills.map(|skills| match skills {
        SkillsIn::Claude => Layout::Claude,
        SkillsIn::Agents => Layout::Agents,
    });
    match layout {
        _ if on.is_empty() => {}
        None => without.push("skills"),
        Some(layout) => match copies.skills(project, &on, layout) {
            Ok(made) => {
                for (name, why) in made.left_out {
                    or_say(Refusal(format!("{name} was left out. {why}")));
                }
                gives.given.skills = made.copy.map(|copy| Skills {
                    root: copy.root,
                    folder: copy.skills,
                });
            }
            Err(why) => or_say(why),
        },
    }
    notices.extend(goes_without(agent, &without));
    gives.notices = notices;
    gives
}

impl Core {
    /// What an agent that starts in `project` is given. Blocking.
    pub(crate) fn given(&self, harness: &dyn Harness, project: &ProjectId) -> Gives {
        let has_none = |project: &Project| self.is_chats(project);
        let Some(places) = &self.places else {
            return Gives::default();
        };
        if self.project(project).as_ref().map_or(true, has_none) {
            return Gives::default();
        }
        let Ok(id) = of(project) else {
            return Gives::default();
        };
        let agent = crate::forks::harness_display(&harness.id());
        let kit = places.kits.of(id);
        gives(&kit, &places.copies, id, &agent, harness.takes())
    }

    /// The folders the person gave a project beside its own.
    pub(crate) fn given_folders(&self, project: &ProjectId) -> Vec<std::path::PathBuf> {
        let kit = (self.places.as_ref()).and_then(|places| Some(places.kits.of(of(project).ok()?)));
        let folders = kit.and_then(|kit| kit.folders().ok()).unwrap_or_default();
        folders.into_iter().map(|folder| folder.path).collect()
    }

    async fn with_kit<T: Send + 'static>(
        &self,
        project: &ProjectId,
        work: impl FnOnce(&Kit) -> Result<T, Refusal> + Send + 'static,
    ) -> CoreResult<T> {
        let places = self.places.as_ref();
        let places = places.ok_or_else(|| internal("there is no place for it"))?;
        let kit = places.kits.of(of(project)?);
        let done = tokio::task::spawn_blocking(move || work(&kit)).await;
        done.map_err(internal)?.map_err(refused)
    }

    pub(crate) async fn project_context(&self, project: &ProjectId) -> CoreResult<Response> {
        let of = self.project(project)?;
        if self.is_chats(&of) {
            return Err(not_for_chats());
        }
        let context = self.with_kit(project, |kit| {
            let folders = kit.folders()?.into_iter().map(|folder| ProjectFolder {
                is_there: folder.path.is_dir(),
                path: folder.path.to_string_lossy().into_owned(),
                added_at_ms: folder.added_at_ms,
            });
            let skills = kit.skills()?.into_iter().map(|skill| ProjectSkill {
                id: skill.id,
                name: skill.name,
                description: skill.description,
                is_on: skill.is_on,
                problem: skill.problem,
                path: skill.folder.to_string_lossy().into_owned(),
            });
            Ok(ProjectContext {
                instructions: kit.instructions()?,
                folders: folders.collect(),
                skills: skills.collect(),
            })
        });
        Ok(Response::ProjectContext {
            context: context.await?,
        })
    }

    pub(crate) async fn change_project_context(
        &self,
        project: &ProjectId,
        change: ContextChange,
    ) -> CoreResult<Response> {
        let of = self.project(project)?;
        if self.is_chats(&of) {
            return Err(not_for_chats());
        }
        let own = std::path::PathBuf::from(&of.root_path);
        let closed = self.opts().paths.as_ref().map(|paths| paths.home.clone());
        let done = self.with_kit(project, move |kit| match change {
            ContextChange::Instructions { text, over } => kit.save_instructions(&text, &over),
            ContextChange::AddFolder { path } => kit.add_folder(
                &crate::expand_tilde(&path),
                &own,
                closed.as_deref(),
                now_ms(),
            ),
            ContextChange::RemoveFolder { path } => kit.remove_folder(Path::new(&path)),
            ContextChange::AddSkill { path } => {
                kit.add_skill(&crate::expand_tilde(&path)).map(|_| ())
            }
            ContextChange::TurnSkill { id, is_on } => kit.turn_skill(&id, is_on),
            ContextChange::RemoveSkill { id } => kit.remove_skill(&id).map(|_| ()),
            ContextChange::RestoreSkill { id } => kit.put_back(&Removed(id)),
        });
        done.await?;
        if self.project(project).is_err() {
            // It was removed while this was being saved.
            self.forget_context(&of).await?;
            return Err(ErrorBody::new(ErrorCode::NotFound, "the project is gone"));
        }
        self.commit(vec![Event::ProjectContextChanged {
            project_id: project.clone(),
        }])?;
        self.project_context(project).await
    }

    /// The project is being removed, and its chats are gone already.
    pub(crate) async fn forget_context(&self, project: &Project) -> CoreResult<()> {
        let Some(places) = self.places.as_ref().filter(|_| !self.is_chats(project)) else {
            return Ok(());
        };
        let id = of(&project.id)?;
        let (kit, copies) = (places.kits.of(id), places.copies.clone());
        let forget = move || kit.forget().and_then(|()| copies.forget(id));
        let done = tokio::task::spawn_blocking(forget).await;
        done.map_err(internal)?.map_err(internal)
    }

    /// Copies for agents that no chat started with for a while go. Blocking.
    pub(crate) fn tidy_copies(&self) {
        let now = std::time::SystemTime::now();
        if let Some(Err(err)) = self.places.as_ref().map(|places| places.copies.tidy(now)) {
            tracing::warn!(%err, "old copies of skills stay");
        }
    }
}

fn not_for_chats() -> ErrorBody {
    ErrorBody::new(
        ErrorCode::BadRequest,
        "Chats outside projects have no context of their own",
    )
}
