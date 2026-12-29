// Changed for Aere Agents: new here.
//! What the person gave a project for its agents (`crates/aere-kit`): their
//! words for every chat, folders beside its own, and skills. Only the person
//! changes any of it: no tool of an agent's reaches this.
//!
//! An agent is given it as it starts. One that runs goes on with what it had.

use crate::named_projects::{Further, further_folders};
use crate::project_files::Answers;
use crate::{Core, CoreResult, ErrorBody, ErrorCode, internal};
use aere_kit::{Copies, Held, Kit, Kits, Layout, Place, Refusal, Removed};
use loft_harness::given::{Given, Instructions, Skills, SkillsIn, Words, goes_without};
use loft_harness::{Brought, Harness};
use loft_protocol::{
    ContextChange, Event, Project, ProjectContext, ProjectFolder, ProjectId, ProjectSkill,
    Response, Thread, ThreadId,
};
use loft_store::now_ms;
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
            copies: Copies::new(paths.skills_dir(), paths.plugin_data_dir()),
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

/// What a running agent has of it, for as long as this is kept.
pub(crate) struct GivenNow {
    core: std::sync::Weak<Core>,
    thread: ThreadId,
    _copies: Vec<Held>,
}

impl Drop for GivenNow {
    fn drop(&mut self) {
        if let Some(core) = self.core.upgrade() {
            crate::lock(&core.agents_folders).remove(&self.thread);
        }
    }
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
    /// Aere's own folder.
    closed: Option<&'a Path>,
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
fn gives(kit: &Kit, copies: &Copies, to: &For, is_fine: &dyn Fn(&[Brought]) -> bool) -> Gives {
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

    let folders = kit.folders().unwrap_or_else(|why| {
        or_say(why);
        Vec::new()
    });
    // One that is on a disk that isn't there is left out without a word: the
    // list says so.
    let is_there = |folder: &aere_kit::Folder| {
        folder.is_there(to.closed).unwrap_or_else(|why| {
            or_say(why);
            false
        })
    };
    let folders: Vec<_> = folders.into_iter().filter(is_there).collect();
    if !takes.folders && !folders.is_empty() {
        without.push("folders");
    }
    for folder in folders.into_iter().filter(|_| takes.folders) {
        let brought = to.of_folder(&folder.path);
        gives.add_folder(folder.path, brought, is_fine);
    }

    let skills = kit.skills().unwrap_or_else(|why| {
        or_say(why);
        Vec::new()
    });
    let mut on = Vec::new();
    for skill in skills.into_iter().filter(|skill| skill.is_on) {
        match skill.problem {
            Some(why) => or_say(Refusal(format!("{} was left out. {why}", skill.name))),
            None => on.push((skill.id, Place::Own(skill.folder))),
        }
    }
    let layout = takes.skills.map(|skills| match skills {
        SkillsIn::Claude => Layout::Claude,
        SkillsIn::Agents => Layout::Agents,
    });
    let plugins = kit.plugins().unwrap_or_else(|why| {
        or_say(why);
        Vec::new()
    });
    // What a plugin runs by itself, the person saw before they added it.
    let mut has_skills = !on.is_empty();
    for plugin in plugins.into_iter().filter(|plugin| plugin.is_on) {
        let skills = &plugin.contents.skills;
        has_skills |= !skills.is_empty();
        let is_for_it = match takes.plugins {
            true => plugin.contents.has_files(),
            false => layout.is_some() && !skills.is_empty(),
        };
        if !is_for_it {
            continue;
        }
        let (places, held) = match copies.plugin(project, kit, &plugin) {
            Ok(copy) => copy,
            Err(why) => {
                or_say(Refusal(format!("{} was left out. {why}", plugin.name)));
                continue;
            }
        };
        gives.held.push(held);
        if takes.plugins {
            gives.given.plugins.push(places.root);
            continue;
        }
        // Of two called the same, the project's own, then the first plugin's.
        for skill in skills {
            if on.iter().all(|(id, _)| *id != skill.id) {
                let folder = match &*skill.path {
                    "" => places.root.clone(),
                    path => places.root.join(path),
                };
                let places = places.clone();
                on.push((skill.id.clone(), Place::Plugin { folder, places }));
            }
        }
    }
    gives.without.plugins = gives.given.plugins.clone();
    match layout {
        None if has_skills => without.push("skills"),
        _ if on.is_empty() => {}
        None => {}
        Some(layout) => {
            let mut give = |on: &[(String, Place)]| {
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
            closed: self.closed_home(),
        };
        let is_fine = |brought: &[Brought]| {
            let said = || self.files_answer(works_on, &harness.id(), answers, brought);
            brought.is_empty() || said() == Some(true)
        };
        let mut gives = match &self.places {
            Some(places) => gives(&places.kits.of(id), &places.copies, &to, &is_fine),
            None => Gives::default(),
        };
        if harness.takes().folders {
            for folder in further_folders(thread, &project) {
                let brought = to.of_further(&folder);
                gives.add_folder(folder.path, brought, &is_fine);
            }
        }
        gives
    }

    /// The thread's agent started with `folders`.
    pub(crate) fn agent_has(
        self: &Arc<Self>,
        thread: &ThreadId,
        folders: Vec<PathBuf>,
        copies: Vec<Held>,
    ) -> GivenNow {
        crate::lock(&self.agents_folders).insert(thread.clone(), folders);
        GivenNow {
            core: Arc::downgrade(self),
            thread: thread.clone(),
            _copies: copies,
        }
    }

    /// The folders the person gave the project beside its own, that the
    /// thread's agent was started with.
    pub(crate) fn agents_folders(&self, thread: &Thread) -> Vec<PathBuf> {
        let has = crate::lock(&self.agents_folders).get(&thread.id).cloned();
        let has = has.unwrap_or_default();
        let mut given = self.given_folders(&thread.project_id);
        given.retain(|folder| has.contains(folder));
        given
    }

    /// Aere's own folder.
    fn closed_home(&self) -> Option<&Path> {
        self.opts().paths.as_ref().map(|paths| paths.home.as_path())
    }

    /// The folders the person gave a project beside its own.
    pub(crate) fn given_folders(&self, project: &ProjectId) -> Vec<std::path::PathBuf> {
        let kit = (self.places.as_ref()).and_then(|places| Some(places.kits.of(of(project).ok()?)));
        let folders = kit.and_then(|kit| kit.folders().ok()).unwrap_or_default();
        let folders = folders.into_iter();
        let there = folders.filter(|folder| folder.is_there(self.closed_home()) == Ok(true));
        there.map(|folder| folder.path).collect()
    }

    /// The files of one of its plugins, for what starts from them.
    pub(crate) fn plugin_copy(
        &self,
        kit: &Kit,
        project: &ProjectId,
        plugin: &str,
    ) -> Result<(aere_servers::recipe::Places, Held), Refusal> {
        let gone = || Refusal("The plugin it came with is gone.".into());
        let places = self.places.as_ref().ok_or_else(gone)?;
        let plugin = kit.plugin(plugin).map_err(|_| gone())?;
        let project = of(project).map_err(|why| Refusal(why.message))?;
        places.copies.plugin(project, kit, &plugin)
    }

    /// What the programs of a plugin saved goes, once nobody has it.
    pub(crate) fn drop_plugin_data(&self, project: &ProjectId, kit: &Kit) {
        let Some((places, id)) = self.places.as_ref().zip(of(project).ok()) else {
            return;
        };
        if let Err(err) = places.copies.drop_data(id, kit) {
            tracing::warn!(%err, "what a plugin saved stays");
        }
    }

    /// The same, wherever they are now.
    pub(crate) fn kits_folders(&self, project: &ProjectId) -> Vec<PathBuf> {
        let kit = (self.places.as_ref()).and_then(|places| Some(places.kits.of(of(project).ok()?)));
        let folders = kit.and_then(|kit| kit.folders().ok()).unwrap_or_default();
        folders.into_iter().map(|folder| folder.path).collect()
    }

    /// They are the project's own now.
    pub(crate) fn forget_kits_folders(&self, project: &ProjectId, folders: &[PathBuf]) {
        let kit = (self.places.as_ref()).and_then(|places| Some(places.kits.of(of(project).ok()?)));
        for folder in folders {
            if let Some(Err(why)) = kit.as_ref().map(|kit| kit.remove_folder(folder)) {
                tracing::warn!(why = %why.0, "a folder that is the project's own stays given");
            }
        }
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
        let closed = self.closed_home().map(Path::to_owned);
        let core = self.clone();
        let context = self.with_kit(project, move |kit| {
            // What can't be read leaves the rest.
            let mut problems = Vec::new();
            let mut or_say = |why: Refusal| problems.push(why.0);
            let folders = kit.folders().unwrap_or_else(|why| {
                or_say(why);
                Vec::new()
            });
            let folders = folders.into_iter().map(|folder| ProjectFolder {
                is_there: folder.is_there(closed.as_deref()) == Ok(true),
                path: folder.path.to_string_lossy().into_owned(),
                added_at_ms: folder.added_at_ms,
            });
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
            let plugins = kit.plugins().unwrap_or_else(|why| {
                or_say(why);
                Vec::new()
            });
            // (The folders and which skills are off stand in one file.)
            problems.dedup();
            Ok(ProjectContext {
                instructions,
                folders: folders.collect(),
                skills: skills.collect(),
                tools: (tools.into_iter().map(|tool| core.shown_tool(tool))).collect(),
                plugins: core.shown_plugins(plugins),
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
                | ContextChange::RemovePlugin { .. }
                | ContextChange::TurnPlugin { is_on: false, .. }
        );
        self.change_context(&of, change).await?;
        self.context_changed(&of, takes_away).await?;
        self.project_context(project).await
    }

    /// Something was saved. `takes_away`: agents aren't given some of it any
    /// more.
    pub(crate) async fn context_changed(
        self: &Arc<Self>,
        of: &Project,
        takes_away: bool,
    ) -> CoreResult<()> {
        let project = &of.id;
        if self.project(project).is_err() {
            // It was removed while this was being saved.
            self.forget_context(of).await?;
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
        Ok(())
    }

    async fn change_context(
        self: &Arc<Self>,
        of: &Project,
        change: ContextChange,
    ) -> CoreResult<()> {
        let own = std::path::PathBuf::from(&of.root_path);
        let closed = self.closed_home().map(Path::to_owned);
        let private = self.opts().paths.as_ref().map(|paths| paths.private_dir());
        let project = &of.id;
        // The tools' own ways: their services have to hear of some of it.
        match change {
            ContextChange::SaveTool { draft } => return self.save_tool(project, draft).await,
            ContextChange::RemoveTool { id } => return self.remove_tool(project, &id).await,
            ContextChange::SignOutOfTool { id } => {
                return self.sign_out_of_tool(project, &id).await;
            }
            ContextChange::TurnPlugin { id, is_on } => {
                return self.turn_plugin(project, id, is_on).await;
            }
            ContextChange::RemovePlugin { id } => return self.remove_plugin(project, id).await,
            ContextChange::SavePluginKeys { id, keys } => {
                return self.save_plugin_keys(project, id, keys).await;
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
            ContextChange::AddFolder { path } => kit.add_folder(
                &crate::expand_tilde(&path),
                &own,
                closed.as_deref(),
                now_ms(),
            ),
            ContextChange::RemoveFolder { path } => kit.remove_folder(Path::new(&path)),
            ContextChange::RestoreFolder { path } => kit.put_folder_back(Path::new(&path)),
            ContextChange::AddSkill { path } => {
                let path = crate::expand_tilde(&path);
                kit.add_skill(&path, private.as_deref()).map(|_| ())
            }
            ContextChange::TurnSkill { id, is_on } => kit.turn_skill(&id, is_on),
            ContextChange::RemoveSkill { id } => kit.remove_skill(&id).map(|_| ()),
            ContextChange::RestoreSkill { id } => kit.put_back(&Removed(id)),
            ContextChange::TurnTool { id, is_on } => kit.turn_tool(tool(&id)?, is_on).map(|_| ()),
            ContextChange::RestoreTool { id } => kit.put_tool_back(tool(&id)?),
            ContextChange::RestorePlugin { id } => kit.put_plugin_back(&id),
            ContextChange::SaveTool { .. }
            | ContextChange::RemoveTool { .. }
            | ContextChange::SignOutOfTool { .. }
            | ContextChange::TurnPlugin { .. }
            | ContextChange::RemovePlugin { .. }
            | ContextChange::SavePluginKeys { .. } => Ok(()),
        });
        done.await?;
        if let Some(id) = is_turned_off.and_then(|id| Uuid::parse_str(&id).ok()) {
            self.end_tools(project, [id]);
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
        let done = (places.copies.tidy(now))
            .and(places.kits.tidy(now))
            .and(places.copies.tidy_data(&places.kits));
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
