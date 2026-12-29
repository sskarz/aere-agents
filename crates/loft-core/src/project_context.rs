// Changed for Aere Agents: new here.
//! What the person gave a project for its agents (`crates/aere-kit`): their
//! words for every chat, and skills. Only the person changes any of it: no
//! tool of an agent's reaches this. The project's further folders
//! (`named_projects.rs`) reach its agents together with it.
//!
//! An agent is given it as it starts. One that runs goes on with what it had.

use crate::named_projects::{Further, further_folders};
use crate::project_files::Answers;
use crate::{Core, CoreResult, ErrorBody, ErrorCode, internal};
use aere_kit::{Copies, Held, Kit, Kits, Layout, Refusal, Removed};
use loft_harness::given::{Given, Instructions, Skills, SkillsIn, Words, goes_without};
use loft_harness::{Brought, Harness};
use loft_protocol::{
    ContextChange, Event, Project, ProjectContext, ProjectId, ProjectSkill, Response, Thread,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use uuid::Uuid;

// (The app counts what the person writes.)
const _: () = assert!(aere_kit::MAX_INSTRUCTIONS == loft_protocol::MAX_INSTRUCTIONS);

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
    /// What the agent would start or allow by itself because of it, but for
    /// what the person agreed to: a list for each folder and each skill.
    pub brings: Vec<Vec<Brought>>,
    /// What it gets when they say no: all but those.
    pub without: Given,
    pub notices: Vec<String>,
    /// The project's own MCP servers that are on: how each is called, and
    /// its number (`project_servers.rs`).
    pub tools: Vec<(String, Uuid)>,
    /// The agent's copies stay for as long as this.
    pub held: Vec<Held>,
}

/// Stands for a project's instructions.
pub(crate) fn print_of(text: &str) -> String {
    use sha2::Digest as _;
    format!("{:x}", sha2::Sha256::digest(text))
}

/// Who it is for.
struct For<'a> {
    harness: &'a dyn Harness,
    env: &'a HashMap<String, String>,
    /// The person's own for this agent.
    args: &'a [String],
    project: Uuid,
}

impl For<'_> {
    /// What the agent takes from a folder the person gave.
    fn of_folder(&self, folder: &Path) -> Vec<Brought> {
        let mut brought = self.harness.folder_files(folder, self.env, self.args);
        for b in &mut brought {
            b.file = folder.join(&b.file).to_string_lossy().into_owned();
        }
        brought
    }

    /// The same of a folder that is the thread's own to work in. What the
    /// agent comes upon in one that is linked into where it starts was asked
    /// about already (`Core::project_files`).
    fn of_further(&self, folder: &Further) -> Vec<Brought> {
        let mut brought = self.of_folder(&folder.path);
        if folder.is_linked && !brought.is_empty() {
            let known = self.harness.project_files(&folder.path, self.env);
            for known in known.into_iter().filter(crate::project_files::is_in_it) {
                let file = folder.path.join(&known.file).to_string_lossy().into_owned();
                let known = Brought { file, ..known };
                brought.retain(|b| *b != known);
            }
        }
        brought
    }

    /// The same of a copy of skills, by the skill it is in. One without a
    /// name is about all of them.
    fn of_skills(&self, skills: &Skills) -> Vec<(String, Vec<Brought>)> {
        let within = skills.folder.strip_prefix(&skills.root);
        let within = within.unwrap_or(&skills.folder).components();
        let within: String = within
            .map(|part| part.as_os_str().to_string_lossy() + "/")
            .collect();
        let named = |file: &str| match file.strip_prefix(&within) {
            Some(file) => format!("skills/{file}"),
            None => file.to_owned(),
        };
        let mut by_skill: Vec<(String, Vec<Brought>)> = Vec::new();
        for mut brought in self.harness.skill_files(&skills.root, self.env) {
            brought.file = named(&brought.file);
            let file = brought.file.strip_prefix("skills/");
            let skill = file.and_then(|file| file.split_once('/'));
            let skill = skill.map(|(id, _)| id).unwrap_or_default();
            match by_skill.iter_mut().find(|(id, _)| id == skill) {
                Some((_, list)) => list.push(brought),
                None => by_skill.push((skill.to_owned(), vec![brought])),
            }
        }
        by_skill
    }
}

impl Gives {
    /// `is_fine`: what the person agreed to already.
    fn add_folder(
        &mut self,
        path: PathBuf,
        brought: Vec<Brought>,
        is_fine: &dyn Fn(&[Brought]) -> bool,
    ) {
        if self.given.folders.contains(&path) {
            return;
        }
        if is_fine(&brought) {
            self.without.folders.push(path.clone());
        } else {
            self.brings.push(brought);
        }
        self.given.folders.push(path);
    }
}

/// `is_fine`: what the person agreed to already.
fn gives(
    kit: &Kit,
    copies: &Copies,
    further: &[Further],
    to: &For,
    is_fine: &dyn Fn(&[Brought]) -> bool,
) -> Gives {
    let (takes, project) = (to.harness.takes(), to.project);
    let agent = crate::forks::harness_display(&to.harness.id());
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
                Words::File => copies.instructions(project, &text).map(|(file, held)| {
                    gives.held.push(held);
                    Some(file)
                }),
            };
            match file {
                Ok(file) => gives.given.instructions = Some(Instructions { text, file }),
                Err(why) => or_say(why),
            }
        }
    }
    gives.without.instructions = gives.given.instructions.clone();

    if !takes.folders && !further.is_empty() {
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
        Some(layout) => {
            let mut give = |on: &[(String, PathBuf)]| {
                let made = copies.skills(project, on, layout)?;
                let left_out = made.left_out.into_iter();
                let left_out = left_out.map(|(name, why)| format!("{name} was left out. {why}"));
                let skills = made.copy.map(|copy| {
                    gives.held.push(copy.held);
                    Skills {
                        root: copy.root,
                        folder: copy.skills,
                    }
                });
                Ok((skills, left_out.collect::<Vec<_>>()))
            };
            match give(&on) {
                Ok((skills, left_out)) => {
                    left_out.into_iter().for_each(|why| or_say(Refusal(why)));
                    let brings = (skills.as_ref()).map(|skills| to.of_skills(skills));
                    let mut brings = brings.unwrap_or_default();
                    brings.retain(|(_, brought)| !is_fine(brought));
                    // Asked for only what is left when the person says no.
                    if !brings.is_empty() {
                        on.retain(|(id, _)| {
                            brings.iter().all(|(of, _)| of != id && !of.is_empty())
                        });
                        let (skills, _) = give(&on).unwrap_or_default();
                        gives.without.skills = skills;
                    } else {
                        gives.without.skills = skills.clone();
                    }
                    let brings = brings.into_iter().map(|(_, brought)| brought);
                    gives.brings.extend(brings);
                    gives.given.skills = skills;
                }
                Err(why) => or_say(why),
            }
        }
    }
    gives.tools = Core::tools_given(kit).unwrap_or_else(|why| {
        notices.push(why.0);
        Vec::new()
    });
    notices.extend(goes_without(&agent, &without));
    gives.notices = notices;
    gives
}

impl Core {
    /// What an agent that starts in `thread` is given of its project, after
    /// what the person said in its chat, or for good for what it `works_on`.
    /// Blocking.
    pub(crate) fn given(
        &self,
        harness: &dyn Harness,
        thread: &Thread,
        works_on: &str,
        answers: &Answers,
    ) -> Gives {
        let Ok(project) = self.project(&thread.project_id) else {
            return Gives::default();
        };
        let Ok(id) = of(&project.id) else {
            return Gives::default();
        };
        if self.is_chats(&project) {
            return Gives::default();
        }
        let hcfg = crate::harness_config(&self.config(), &harness.id());
        let to = For {
            harness,
            env: &crate::agent_env(&self.env(), &hcfg),
            args: &hcfg.extra_args,
            project: id,
        };
        let is_fine = |brought: &[Brought]| {
            let said = || self.files_answer(works_on, &harness.id(), answers, brought);
            brought.is_empty() || said() == Some(true)
        };
        let (further, led_away) = further_folders(thread, &project);
        let mut gives = match &self.places {
            Some(places) => gives(&places.kits.of(id), &places.copies, &further, &to, &is_fine),
            None => Gives::default(),
        };
        for folder in further.into_iter().filter(|_| harness.takes().folders) {
            let brought = to.of_further(&folder);
            gives.add_folder(folder.path, brought, &is_fine);
        }
        gives.notices.extend(led_away);
        gives
    }

    /// What the person gave the project.
    pub(crate) fn kit_of(&self, project: &ProjectId) -> CoreResult<Kit> {
        if self.is_chats(&self.project(project)?) {
            return Err(not_for_chats());
        }
        let places = self.places.as_ref();
        let places = places.ok_or_else(|| internal("there is no place for it"))?;
        Ok(places.kits.of(of(project)?))
    }

    pub(crate) async fn with_kit<T: Send + 'static>(
        &self,
        project: &ProjectId,
        work: impl FnOnce(&Kit) -> Result<T, Refusal> + Send + 'static,
    ) -> CoreResult<T> {
        let kit = self.kit_of(project)?;
        let done = tokio::task::spawn_blocking(move || work(&kit)).await;
        done.map_err(internal)?.map_err(refused)
    }

    pub(crate) async fn project_context(
        self: &Arc<Self>,
        project: &ProjectId,
    ) -> CoreResult<Response> {
        let of = self.project(project)?;
        if self.is_chats(&of) {
            return Err(not_for_chats());
        }
        let core = self.clone();
        let context = self.with_kit(project, move |kit| {
            // What can't be read leaves the rest.
            let mut problems = Vec::new();
            let mut or_say = |why: Refusal| problems.push(why.0);
            let skills = kit.skills().unwrap_or_else(|why| {
                or_say(why);
                Vec::new()
            });
            let skills = skills.into_iter().map(|skill| ProjectSkill {
                id: skill.id,
                name: skill.name,
                description: skill.description,
                is_on: skill.is_on,
                problem: skill.problem,
                path: skill.folder.to_string_lossy().into_owned(),
            });
            let instructions = kit.instructions().unwrap_or_else(|why| {
                or_say(why);
                String::new()
            });
            let tools = kit.tools().unwrap_or_else(|why| {
                or_say(why);
                Vec::new()
            });
            Ok(ProjectContext {
                instructions,
                skills: skills.collect(),
                tools: (tools.into_iter().map(|tool| core.shown_tool(tool))).collect(),
                problem: (!problems.is_empty()).then(|| problems.join(" ")),
            })
        });
        Ok(Response::ProjectContext {
            context: context.await?,
        })
    }

    pub(crate) async fn change_project_context(
        self: &Arc<Self>,
        project: &ProjectId,
        change: ContextChange,
    ) -> CoreResult<Response> {
        let of = self.project(project)?;
        if self.is_chats(&of) {
            return Err(not_for_chats());
        }
        // What isn't given any more isn't left for agents to read either.
        let takes_away = matches!(
            &change,
            ContextChange::Instructions { .. }
                | ContextChange::RemoveSkill { .. }
                | ContextChange::TurnSkill { is_on: false, .. }
        );
        self.change_context(&of, change).await?;
        if self.project(project).is_err() {
            // It was removed while this was being saved.
            self.forget_context(&of).await?;
            return Err(ErrorBody::new(ErrorCode::NotFound, "the project is gone"));
        }
        if takes_away && let Some(places) = &self.places {
            let (copies, id) = (places.copies.clone(), self::of(project)?);
            let drop = tokio::task::spawn_blocking(move || copies.drop_unused(id));
            if let Ok(Err(err)) = drop.await {
                tracing::warn!(%err, "a copy that isn't given any more stays");
            }
        }
        self.commit(vec![Event::ProjectContextChanged {
            project_id: project.clone(),
        }])?;
        self.project_context(project).await
    }

    async fn change_context(
        self: &Arc<Self>,
        of: &Project,
        change: ContextChange,
    ) -> CoreResult<()> {
        let private = self.opts().paths.as_ref().map(|paths| paths.private_dir());
        let project = &of.id;
        // The tools' own ways: their services have to hear of some of it.
        match change {
            ContextChange::SaveTool { draft } => return self.save_tool(project, draft).await,
            ContextChange::RemoveTool { id } => return self.remove_tool(project, &id).await,
            ContextChange::SignOutOfTool { id } => {
                return self.sign_out_of_tool(project, &id).await;
            }
            _ => {}
        }
        let is_turned_off = match &change {
            ContextChange::TurnTool { id, is_on: false } => Some(id.clone()),
            _ => None,
        };
        let tool = |id: &str| Uuid::parse_str(id).map_err(|err| Refusal(err.to_string()));
        let done = self.with_kit(project, move |kit| match change {
            ContextChange::Instructions { text, over } => kit.save_instructions(&text, &over),
            ContextChange::AddSkill { path } => {
                let path = crate::expand_tilde(&path);
                kit.add_skill(&path, private.as_deref()).map(|_| ())
            }
            ContextChange::TurnSkill { id, is_on } => kit.turn_skill(&id, is_on),
            ContextChange::RemoveSkill { id } => kit.remove_skill(&id).map(|_| ()),
            ContextChange::RestoreSkill { id } => kit.put_back(&Removed(id)),
            ContextChange::TurnTool { id, is_on } => kit.turn_tool(tool(&id)?, is_on).map(|_| ()),
            ContextChange::RestoreTool { id } => kit.put_tool_back(tool(&id)?),
            ContextChange::SaveTool { .. }
            | ContextChange::RemoveTool { .. }
            | ContextChange::SignOutOfTool { .. } => Ok(()),
        });
        done.await?;
        if let Some(id) = is_turned_off.and_then(|id| Uuid::parse_str(&id).ok()) {
            self.stop_check(project, id);
            self.close_tool(id);
        }
        Ok(())
    }

    /// The project is being removed, and its chats are gone already.
    pub(crate) async fn forget_context(&self, project: &Project) -> CoreResult<()> {
        let Some(places) = self.places.as_ref().filter(|_| !self.is_chats(project)) else {
            return Ok(());
        };
        let id = of(&project.id)?;
        let (kit, copies) = (places.kits.of(id), places.copies.clone());
        self.forget_tools(&project.id, &kit);
        let forget = move || kit.forget().and_then(|()| copies.forget(id));
        let done = tokio::task::spawn_blocking(forget).await;
        done.map_err(internal)?.map_err(internal)
    }

    /// Copies for agents that no chat started with for a while go. Blocking.
    pub(crate) fn tidy_copies(&self) {
        let now = std::time::SystemTime::now();
        let Some(places) = &self.places else { return };
        let done = places.copies.tidy(now).and(places.kits.tidy(now));
        if let Err(err) = done {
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
