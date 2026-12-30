// Changed for Aere Agents: new here.
//! What the person gave a project for its agents (`crates/aere-kit`): their
//! words for every chat, and skills. Only the person changes any of it, or
//! says yes when an agent asks to (`project_changes.rs`). The project's further folders
//! (`named_projects.rs`) reach its agents together with it.
//!
//! An agent is given it as it starts. One that runs goes on with what it had.

use crate::named_projects::Further;
use crate::project_files::Answers;
use crate::{Core, CoreResult, ErrorBody, ErrorCode, internal};
use aere_kit::{Copies, Held, Kit, Kits, Layout, Place, Refusal, Removed};
use loft_harness::given::{
    Given, Instructions, Skills, SkillsIn, Words, goes_without, goes_without_folders,
};
use loft_harness::{Brought, Harness};
use loft_protocol::{
    AgentsMay, ContextChange, Event, HarnessId, LeftOut, LeftOutBy, PermissionMode, Project,
    ProjectContext, ProjectId, ProjectSkill, Response, Thread, ThreadId, ThreadWorkspace,
};
use std::collections::{BTreeSet, HashMap};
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

    pub(crate) fn kits(&self) -> &Kits {
        &self.kits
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
    /// The same, also in a conversation that goes on.
    pub says_now: Option<String>,
    /// The project's own MCP servers that are on: how each is called, and
    /// its number (`project_servers.rs`).
    pub tools: Vec<(String, Uuid)>,
    /// The agent's copies stay for as long as this.
    pub held: Vec<Held>,
}

/// What a running agent was started with of its project.
#[derive(Debug, Clone, Default)]
pub(crate) struct StartedWith {
    /// The further folders.
    pub folders: Vec<PathBuf>,
    /// The person said no to what is in these.
    pub left_out: Vec<PathBuf>,
    pub agent: String,
    /// The servers in the person's own settings that it hasn't.
    pub without: LeftOut,
    /// It is to start again, and isn't done.
    pub is_late: bool,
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
    let (mut on, mut called) = (Vec::new(), BTreeSet::new());
    for skill in skills.into_iter().filter(|skill| skill.is_on) {
        match skill.problem {
            Some(why) => or_say(Refusal(format!("{} was left out. {why}", skill.name))),
            None => {
                called.extend([skill.id.clone(), skill.name]);
                on.push((skill.id, Place::Own(skill.folder)));
            }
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
                called.extend([skill.id.clone(), skill.name.clone()]);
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
    if takes.without {
        let mut off = kit.off_here().unwrap_or_else(|why| {
            notices.push(why.0);
            Default::default()
        });
        let off = off.remove(&to.harness.id()).unwrap_or_default();
        gives.given.without = off;
    }
    gives.tools = Core::tools_given(kit).unwrap_or_else(|why| {
        notices.push(why.0);
        Vec::new()
    });
    // (What we give it may be called like one that is off.)
    let is_ours = |name: &String| {
        name == crate::OUR_SERVER || gives.tools.iter().any(|(ours, _)| ours == name)
    };
    gives.given.without.servers.retain(|name| !is_ours(name));
    gives
        .given
        .without
        .skills
        .retain(|name| !called.contains(name));
    gives.without.without = gives.given.without.clone();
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
        let is_new = crate::chat_folders::has_new_folders(thread);
        let (further, led_away) = self.all_folders(thread, &project);
        let kits = self.places.as_ref().filter(|_| !self.is_chats(&project));
        if kits.is_none() && further.is_empty() && led_away.is_empty() {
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
        let mut gives = match kits {
            Some(places) => gives(&places.kits.of(id), &places.copies, &further, &to, &is_fine),
            None => Gives::default(),
        };
        let takes = harness.takes().folders;
        let goes_on = thread.native_session_id.is_some();
        if !takes && !further.is_empty() && if goes_on { is_new } else { kits.is_none() } {
            let agent = crate::forks::harness_display(&harness.id());
            gives.says_now = Some(goes_without_folders(&agent));
        }
        gives.given.has_new_folders = is_new;
        gives.without.has_new_folders = is_new;
        for folder in further.into_iter().filter(|_| takes) {
            let brought = to.of_further(&folder);
            gives.add_folder(folder.path, brought, &is_fine);
        }
        gives.notices.extend(led_away);
        gives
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

    /// The thread's agent started with this. The one it had before is gone,
    /// and so is what this gave for it.
    pub(crate) fn agent_has(
        self: &Arc<Self>,
        thread: &ThreadId,
        folders: StartedWith,
        copies: Vec<Held>,
    ) -> GivenNow {
        crate::lock(&self.agents_folders).insert(thread.clone(), folders);
        GivenNow {
            core: Arc::downgrade(self),
            thread: thread.clone(),
            _copies: copies,
        }
    }

    /// The thread's agent is to start again once it is done.
    pub(crate) fn agent_is_late(&self, thread: &ThreadId) {
        if let Some(has) = crate::lock(&self.agents_folders).get_mut(thread) {
            has.is_late = true;
        }
    }

    pub(crate) fn has_late_agents(&self, threads: &[ThreadId]) -> bool {
        let all = crate::lock(&self.agents_folders);
        let is_late = |id| all.get(id).is_some_and(|has: &StartedWith| has.is_late);
        threads.iter().any(is_late)
    }

    /// The agent of a chat in `project` ended. Whoever shows what such a one
    /// still had looks again.
    pub(crate) fn late_agent_ended(&self, project: &ProjectId, given: Option<GivenNow>) {
        let Some(given) = given else { return };
        let was_late = {
            let all = crate::lock(&self.agents_folders);
            all.get(&given.thread).is_some_and(|has| has.is_late)
        };
        drop(given);
        if was_late && self.project(project).is_ok() {
            self.tools_changed(project);
        }
    }

    /// What of all that is `off` in the project its chats have still: see
    /// `ProjectContext::agents_still`.
    fn still_have(
        &self,
        project: &ProjectId,
        off: &LeftOutBy,
    ) -> CoreResult<Vec<(HarnessId, LeftOut)>> {
        if off.is_empty() {
            return Ok(Vec::new());
        }
        let threads = self.with_store(|store| store.threads_of(project))?;
        let all = crate::lock(&self.agents_folders);
        let late = threads.iter().filter_map(|thread| all.get(&thread.id));
        let still = late.filter(|has| has.is_late).filter_map(|has| {
            let agent = HarnessId(has.agent.clone());
            let mut still = off.get(&agent)?.clone();
            still.remove(&has.without);
            (!still.is_empty()).then_some((agent, still))
        });
        Ok(still.collect())
    }

    /// The folders of [`Self::given_to`], but for those with files the person
    /// was to say yes to for this thread's agent, and didn't. Blocking.
    pub(crate) fn agreed_folders(&self, thread: &Thread, project: &Project) -> Vec<PathBuf> {
        let mut given = self.given_to(thread, Some(project));
        let has = crate::lock(&self.agents_folders).get(&thread.id).cloned();
        let mut has = has.unwrap_or_default();
        // Where it works itself: without a yes to that it doesn't start, or
        // it passes over those files.
        match &thread.workspace {
            ThreadWorkspace::Workbench { parts, .. } => {
                let copied = parts.iter().filter(|part| part.copy.is_some());
                (has.folders).extend(copied.map(|part| PathBuf::from(&part.folder)));
            }
            // (One from before the project had this folder works elsewhere.)
            ThreadWorkspace::Local => {
                let its = thread.folder.as_ref().unwrap_or(&thread.cwd);
                has.folders.push(PathBuf::from(its));
            }
            ThreadWorkspace::NewWorkbench { .. } => {}
            _ => has.folders.extend(self.repo_of(thread, project)),
        }
        given.retain(|folder| {
            // (Nor one with such files in it, or among them, unless the agent
            // was told of that.)
            let is_near = |out: &PathBuf| folder.starts_with(out) || out.starts_with(folder);
            !has.left_out.contains(folder)
                && (has.folders.contains(folder) || !has.left_out.iter().any(is_near))
        });
        let is_full = thread.permission_mode == Some(PermissionMode::FullAccess);
        if is_full || given.iter().all(|folder| has.folders.contains(folder)) {
            return given;
        }
        // The others came since, or it wasn't told of them.
        let agent = self.harness(&thread.harness).zip(of(&project.id).ok());
        let Some((harness, project)) = agent else {
            given.retain(|folder| has.folders.contains(folder));
            return given;
        };
        let hcfg = crate::harness_config(&self.config(), &harness.id());
        let to = For {
            harness: &*harness,
            env: &crate::agent_env(&self.env(), &hcfg),
            args: &hcfg.extra_args,
            project,
        };
        let works_on = self.works_on(thread);
        given.retain(|folder| {
            let is_fine = |brought: Vec<Brought>| {
                let here = Answers::default();
                let said = || self.files_answer(&works_on, &harness.id(), &here, &brought);
                brought.is_empty() || said() == Some(true)
            };
            has.folders.contains(folder) || is_fine(to.of_folder(folder))
        });
        given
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
        let (core, id) = (self.clone(), project.clone());
        let context = self.with_kit(project, move |kit| {
            // What can't be read leaves the rest.
            let mut problems = Vec::new();
            let mut or_say = |why: Refusal| problems.push(why.0);
            let skills = kit.skills().unwrap_or_else(|why| {
                or_say(why);
                Vec::new()
            });
            let skills = skills.into_iter().map(|skill| ProjectSkill {
                also_in: core.has_own_skill(&skill.id),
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
            let agents_off = kit.off_here().unwrap_or_else(|why| {
                or_say(why);
                Default::default()
            });
            let still = core.still_have(&id, &agents_off);
            let agents_still = still.unwrap_or_else(|why| {
                or_say(Refusal(why.message));
                Default::default()
            });
            // (Not to be read, agents may change nothing.)
            let (agents_may, changes) = match kit.changes() {
                Ok(changes) => Core::listed_changes(&changes),
                Err(why) => {
                    or_say(why);
                    (AgentsMay::Never, Vec::new())
                }
            };
            Ok(ProjectContext {
                agents_may,
                changes,
                instructions,
                skills: skills.collect(),
                tools: (tools.into_iter().map(|tool| core.shown_tool(tool))).collect(),
                plugins: core.shown_plugins(plugins),
                agents_off,
                agents_still,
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
        self.check_may_change(&of, &change)?;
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

    /// In a project that is put away what it has is only taken out, or put
    /// back right after that.
    fn check_may_change(&self, of: &Project, change: &ContextChange) -> CoreResult<()> {
        match change {
            ContextChange::RemoveSkill { .. }
            | ContextChange::RestoreSkill { .. }
            | ContextChange::TurnSkill { is_on: false, .. }
            | ContextChange::RemoveTool { .. }
            | ContextChange::RestoreTool { .. }
            | ContextChange::SignOutOfTool { .. }
            | ContextChange::TurnTool { is_on: false, .. }
            | ContextChange::RemovePlugin { .. }
            | ContextChange::RestorePlugin { .. }
            | ContextChange::TurnPlugin { is_on: false, .. }
            | ContextChange::AgentsMay { .. }
            | ContextChange::TurnAgents { is_on: false, .. } => Ok(()),
            ContextChange::Instructions { .. }
            | ContextChange::AddSkill { .. }
            | ContextChange::TurnSkill { is_on: true, .. }
            | ContextChange::SaveTool { .. }
            | ContextChange::TurnTool { is_on: true, .. }
            | ContextChange::TurnPlugin { is_on: true, .. }
            | ContextChange::TurnAgents { is_on: true, .. }
            | ContextChange::SavePluginKeys { .. } => self.check_not_archived(of),
        }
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
            ContextChange::TurnPlugin { id, is_on } => {
                return self.turn_plugin(project, id, is_on).await;
            }
            ContextChange::RemovePlugin { id } => return self.remove_plugin(project, id).await,
            ContextChange::SavePluginKeys { id, keys } => {
                return self.save_plugin_keys(project, id, keys).await;
            }
            ContextChange::TurnAgents { parts, is_on } => {
                return self.turn_agents(project, parts, is_on).await;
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
            ContextChange::AgentsMay { may } => Self::set_agents_may(kit, may),
            ContextChange::TurnTool { id, is_on } => kit.turn_tool(tool(&id)?, is_on).map(|_| ()),
            ContextChange::RestoreTool { id } => kit.put_tool_back(tool(&id)?),
            ContextChange::RestorePlugin { id } => kit.put_plugin_back(&id),
            ContextChange::SaveTool { .. }
            | ContextChange::RemoveTool { .. }
            | ContextChange::SignOutOfTool { .. }
            | ContextChange::TurnPlugin { .. }
            | ContextChange::RemovePlugin { .. }
            | ContextChange::SavePluginKeys { .. }
            | ContextChange::TurnAgents { .. } => Ok(()),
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
